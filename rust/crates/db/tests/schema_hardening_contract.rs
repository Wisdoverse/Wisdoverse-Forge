//! Schema-contract test for migrations 075/076 (#895 DB schema hardening).
//!
//! Asserts a fresh database carries the corrective integrity constraints and
//! indexes the hardening batch adds:
//!   - F048: a CHECK on `orchestration_tasks.review_status` pinning the canonical
//!     self-fix vocabulary (behavioural + structural).
//!   - F049: FKs from `enrollment_idempotency`/`agent_join_codes` tenant columns
//!     to `organizations(id)`/`users(id)` (structural).
//!   - F050: per-consumer partial composite indexes on `orchestration_outbox`.
//!
//! These fail loudly on a fresh DB if a later migration drops/weakens any of
//! them, instead of surfacing as a silent integrity hole.
//!
//! ```text
//! cargo test -p agentforge-db --test schema_hardening_contract
//! ```

use std::path::Path;

use sqlx::migrate::Migrator;
use sqlx::types::Uuid;
use sqlx::{PgConnection, PgPool};

/// Postgres SQLSTATE for `check_violation`.
const SQLSTATE_CHECK_VIOLATION: &str = "23514";

async fn constraint_exists(pool: &PgPool, name: &str) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = $1)")
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("query pg_constraint")
}

async fn unvalidated_constraints(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT (pg_identify_object('pg_constraint'::regclass, oid, 0)).identity
         FROM pg_constraint WHERE NOT convalidated ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .expect("list unvalidated constraints")
}

async fn index_exists(pool: &PgPool, name: &str) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM pg_indexes WHERE indexname = $1)")
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("query pg_indexes")
}

async fn seed_org_user(pool: &PgPool) -> (Uuid, Uuid) {
    let org = Uuid::new_v4();
    let user = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
        .bind(org)
        .bind(format!("Org {org}"))
        .bind(format!("org-{org}"))
        .execute(pool)
        .await
        .expect("seed org");
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
        .bind(user)
        .bind(format!("u-{user}@example.com"))
        .execute(pool)
        .await
        .expect("seed user");
    (org, user)
}

/// F048: the CHECK accepts every canonical value (and NULL) and rejects anything
/// else, so a typo'd review state cannot be persisted.
#[sqlx::test(migrations = "./migrations")]
async fn review_status_check_accepts_canonical_and_rejects_unknown(pool: PgPool) {
    assert_review_status_vocabulary(pool).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn prop_migration_schema_review_status_vocabulary(pool: PgPool) {
    assert_review_status_vocabulary(pool).await;
}

async fn assert_review_status_vocabulary(pool: PgPool) {
    let (org, user) = seed_org_user(&pool).await;
    let task: Uuid = sqlx::query_scalar(
        "INSERT INTO orchestration_tasks (organization_id, title, created_by, status) VALUES ($1,$2,$3,'backlog') RETURNING id",
    )
    .bind(org)
    .bind("hardening task")
    .bind(user)
    .fetch_one(&pool)
    .await
    .expect("seed task");

    for value in ["pending", "in_review", "approved", "changes_requested", "rejected", "merged", "sensitive_blocked"] {
        sqlx::query("UPDATE orchestration_tasks SET review_status = $1 WHERE id = $2")
            .bind(value)
            .bind(task)
            .execute(&pool)
            .await
            .unwrap_or_else(|e| panic!("canonical value {value} must be accepted: {e}"));
    }
    // NULL is the resting state for non-self-fix tasks.
    sqlx::query("UPDATE orchestration_tasks SET review_status = NULL WHERE id = $1")
        .bind(task)
        .execute(&pool)
        .await
        .expect("NULL review_status must be accepted");

    // A non-canonical value (typo) must be rejected at the DB boundary.
    let err = sqlx::query("UPDATE orchestration_tasks SET review_status = 'aproved' WHERE id = $1")
        .bind(task)
        .execute(&pool)
        .await
        .expect_err("a non-canonical review_status must violate the CHECK");
    let error = err.as_database_error().expect("expected PostgreSQL error");
    assert_eq!(error.code().as_deref(), Some(SQLSTATE_CHECK_VIOLATION));
    assert_eq!(error.constraint(), Some("orchestration_tasks_review_status_check"));
    let persisted: Option<String> = sqlx::query_scalar("SELECT review_status FROM orchestration_tasks WHERE id = $1")
        .bind(task)
        .fetch_one(&pool)
        .await
        .expect("read review status after the failed write");
    assert_eq!(persisted, None);
}

/// F048/F049/F050: the corrective constraints and indexes all exist on a fresh
/// migrated database. Fails before 075/076, passes after.
#[sqlx::test(migrations = "./migrations")]
async fn hardening_constraints_and_indexes_present(pool: PgPool) {
    // F048
    assert!(
        constraint_exists(&pool, "orchestration_tasks_review_status_check").await,
        "review_status CHECK must exist"
    );
    // F049
    assert!(constraint_exists(&pool, "enrollment_idempotency_org_id_fkey").await, "enrollment org FK must exist");
    assert!(constraint_exists(&pool, "enrollment_idempotency_user_id_fkey").await, "enrollment user FK must exist");
    assert!(constraint_exists(&pool, "agent_join_codes_organization_id_fkey").await, "join-code org FK must exist");
    // F050
    assert!(
        index_exists(&pool, "idx_orchestration_outbox_event_type_unpublished").await,
        "outbox event_type partial index must exist"
    );
    assert!(
        index_exists(&pool, "idx_orchestration_outbox_aggregate_type_unpublished").await,
        "outbox aggregate_type partial index must exist"
    );

    // The fresh-schema allowlist is empty. Include constraints on domains and on every schema.
    assert_eq!(unvalidated_constraints(&pool).await, Vec::<String>::new());

    sqlx::query("ALTER TABLE organizations ADD CONSTRAINT catalog_validation_probe CHECK (id IS NOT NULL) NOT VALID")
        .execute(&pool)
        .await
        .expect("add unvalidated fixture");
    assert_eq!(unvalidated_constraints(&pool).await, ["catalog_validation_probe on public.organizations"]);
    sqlx::query("ALTER TABLE organizations VALIDATE CONSTRAINT catalog_validation_probe")
        .execute(&pool)
        .await
        .expect("validate fixture");
    assert!(unvalidated_constraints(&pool).await.is_empty());
}

#[derive(Debug)]
struct AgentShape {
    cli_tool: Option<&'static str>,
    container_id: Option<&'static str>,
    runtime_id: Option<&'static str>,
    provider: Option<&'static str>,
}

async fn insert_agent(
    conn: &mut PgConnection,
    workspace_id: Uuid,
    user_id: Uuid,
    shape: &AgentShape,
    runtime_kind: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO agents (organization_id, workspace_id, user_id, cli_tool, container_id, runtime_id, provider, runtime_kind)
         SELECT organization_id, id, $2, $3, $4, $5, $6, $7 FROM workspaces WHERE id = $1
         RETURNING id",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(shape.cli_tool)
    .bind(shape.container_id)
    .bind(shape.runtime_id)
    .bind(shape.provider)
    .bind(runtime_kind)
    .fetch_one(conn)
    .await
}

#[sqlx::test(migrations = false)]
async fn prop_migration_schema_preflight_matches_runtime_kind_check(pool: PgPool) {
    let mut prefix = Migrator::new(Path::new("migrations")).await.unwrap();
    let preflight = prefix.iter().find(|migration| migration.version == 62).unwrap().sql.clone();
    let check = prefix.iter().find(|migration| migration.version == 63).unwrap().sql.clone();
    prefix.migrations.to_mut().retain(|migration| migration.version < 62);
    prefix.run(&pool).await.unwrap();

    let (org_id, user_id) = seed_org_user(&pool).await;
    let workspace_id: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (organization_id, name) VALUES ($1, 'Migration parity') RETURNING id",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("seed workspace");

    let legacy = [
        (None, "api", None, None),
        (None, "api", None, Some("host-node")),
        (None, "api", None, Some("af-node")),
        (None, "container", Some("claude"), None),
        (None, "cli", Some("claude"), Some("host-node")),
        (None, "container", Some("claude"), Some("af-node")),
    ];
    let explicit = ["api", "cli", "container", "unknown"].into_iter().flat_map(|kind| {
        [None, Some("claude")].into_iter().flat_map(move |cli_tool| {
            [None, Some("host-node"), Some("af-node")].map(|runtime_id| (Some(kind), kind, cli_tool, runtime_id))
        })
    });

    for (stored_kind, expected_kind, cli_tool, runtime_id) in legacy.into_iter().chain(explicit) {
        for container_id in [Some("stale-container"), None] {
            for provider in [Some("openai"), None] {
                let shape = AgentShape { cli_tool, container_id, runtime_id, provider };
                let case = format!("stored kind {stored_kind:?}, final kind {expected_kind:?}, {shape:?}");

                let mut seeded = pool.begin().await.unwrap();
                sqlx::query("ALTER TABLE agents ADD COLUMN runtime_kind TEXT").execute(&mut *seeded).await.unwrap();
                let id = insert_agent(&mut seeded, workspace_id, user_id, &shape, stored_kind).await.unwrap();
                let preflight_accepts = match sqlx::raw_sql(&preflight).execute(&mut *seeded).await {
                    Ok(_) => {
                        let kind: String = sqlx::query_scalar("SELECT runtime_kind FROM agents WHERE id = $1")
                            .bind(id)
                            .fetch_one(&mut *seeded)
                            .await
                            .unwrap();
                        assert_eq!(kind, expected_kind, "{case}");
                        true
                    }
                    Err(error) => {
                        let db = error.as_database_error().expect("062 returned a database error");
                        assert!(
                            db.code().as_deref() == Some("P0001")
                                && db
                                    .message()
                                    .starts_with("Migration 062: 1 rows would violate agents_runtime_kind_invariants."),
                            "unexpected pre-flight failure for {case}: {error}"
                        );
                        false
                    }
                };
                seeded.rollback().await.unwrap();

                let mut guarded = pool.begin().await.unwrap();
                sqlx::raw_sql(&preflight).execute(&mut *guarded).await.unwrap();
                sqlx::raw_sql(&check).execute(&mut *guarded).await.unwrap();
                let check_accepts =
                    match insert_agent(&mut guarded, workspace_id, user_id, &shape, Some(expected_kind)).await {
                        Ok(_) => true,
                        Err(error) => {
                            let db = error.as_database_error().expect("guarded INSERT returned a database error");
                            assert!(
                                db.code().as_deref() == Some(SQLSTATE_CHECK_VIOLATION)
                                    && matches!(
                                        db.constraint(),
                                        Some("agents_runtime_kind_check" | "agents_runtime_kind_invariants")
                                    ),
                                "unexpected guarded INSERT failure for {case}: {error}"
                            );
                            false
                        }
                    };
                guarded.rollback().await.unwrap();

                assert_eq!(
                    preflight_accepts, check_accepts,
                    "062 pre-flight and 063 guarded INSERT disagree for {case}"
                );
                if stored_kind.is_none() && cli_tool.is_none() && container_id.is_some() && provider.is_some() {
                    assert!(!check_accepts, "the 063 CHECK must reject a provider agent with a stale container ID");
                }
            }
        }
    }
}
