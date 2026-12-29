//! #1324: by-id repository writes carry the organization in their own SQL.
//!
//! Every case seeds one row per organization, calls the write for organization
//! A's row with organization B's scope, and asserts that:
//! - the result is exactly what an id that does not exist produces, and
//! - neither organization's row changed (compared as `to_jsonb(row)::text`).
//!
//! It then calls the same write with organization A's scope and asserts that it
//! succeeds, so the predicate does not break legitimate callers.
//!
//! The license case also covers the by-key lookup behind
//! `POST /licenses/validate` (#1430).

use std::collections::BTreeMap;

use agentforge_api::repositories::agent::AgentRepository;
use agentforge_api::repositories::context_candidate::{
    ContextCandidateRepository, ContextFeedbackRepository, CreateContextFeedbackRecord,
};
use agentforge_api::repositories::identity::GroupRepository;
use agentforge_api::repositories::license::LicenseRepository;
use agentforge_api::repositories::memory::{MemoryRepository, UpdateMemoryRecord};
use agentforge_api::repositories::orchestration::TaskRunRepository;
use agentforge_api::repositories::plugin::PluginRepository;
use agentforge_api::repositories::skill::{SkillRepository, SkillSnapshot, UpdateSkillRecord};
use agentforge_api::repositories::user::UserRepository;
use agentforge_api::test_support::tenant_scope_for_ids_with_axes;
use agentforge_core::{
    AgentId, AppResult, ErrorKind, GroupId, MemoryItemId, ProjectId, ScopedRead, ScopedWrite, TenantScope, UserId,
    WorkspaceId,
};
use agentforge_db::entities::{OrchestrationTask, Skill};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Clone, Copy)]
struct Tenant {
    org: Uuid,
    user: Uuid,
}

impl Tenant {
    /// The organization's default workspace shares the organization id.
    fn ws(self) -> Uuid {
        self.org
    }

    fn scope(self) -> TenantScope {
        tenant_scope_for_ids_with_axes(self.org, self.user, Some(self.ws()), None, None)
    }

    fn proof(self) -> ScopedRead {
        ScopedRead::from_validated_memberships(
            self.org.into(),
            UserId::from(self.user),
            [WorkspaceId::from(self.ws())],
            [],
            [],
        )
    }
}

async fn exec(pool: &PgPool, sql: &str, binds: &[Uuid]) {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    query.execute(pool).await.unwrap_or_else(|err| panic!("seed failed: {sql}: {err}"));
}

async fn seed_tenant(pool: &PgPool) -> Tenant {
    let org = Uuid::new_v4();
    let user = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
        .bind(org)
        .bind(format!("Org {org}"))
        .bind(format!("org-{org}"))
        .execute(pool)
        .await
        .expect("seed org");
    exec(pool, "INSERT INTO workspaces (id, organization_id, name) VALUES ($1, $1, 'Default')", &[org]).await;
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
        .bind(user)
        .bind(format!("u-{user}@example.com"))
        .execute(pool)
        .await
        .expect("seed user");
    exec(
        pool,
        "INSERT INTO organization_members (organization_id, user_id, role) VALUES ($1, $2, 'member')",
        &[org, user],
    )
    .await;
    Tenant { org, user }
}

async fn tenants(pool: &PgPool) -> (Tenant, Tenant) {
    (seed_tenant(pool).await, seed_tenant(pool).await)
}

/// The full row as JSON text; `None` when the row is gone.
async fn row(pool: &PgPool, table: &str, key: &str, id: Uuid) -> Option<String> {
    sqlx::query_scalar::<_, String>(&format!("SELECT to_jsonb(t)::text FROM {table} t WHERE t.{key} = $1"))
        .bind(id)
        .fetch_optional(pool)
        .await
        .expect("read row snapshot")
}

/// Error text with the target id masked, so "foreign id" and "unknown id"
/// errors compare equal exactly when they are the same error.
fn shape<T: std::fmt::Debug>(result: &AppResult<T>, id: Uuid) -> String {
    match result {
        Ok(value) => format!("Ok({value:?})"),
        Err(err) => format!("Err({})", err.to_string().replace(&id.to_string(), "<id>")),
    }
}

/// Asserts the cross-organization call behaves like an unknown id and leaves
/// both rows untouched.
async fn assert_foreign_is_unknown(
    pool: &PgPool,
    rows: (&str, &str, Uuid, Uuid),
    foreign: String,
    unknown: String,
    before: (Option<String>, Option<String>),
) {
    let (table, key, a_id, b_id) = rows;
    assert_eq!(foreign, unknown, "{table}: a foreign id must look exactly like an unknown id");
    assert_eq!(row(pool, table, key, a_id).await, before.0, "{table}: organization A's row changed");
    assert_eq!(row(pool, table, key, b_id).await, before.1, "{table}: organization B's row changed");
}

#[sqlx::test(migrations = "../db/migrations")]
async fn profile_writes_require_membership_in_the_scoped_organization(pool: PgPool) {
    let (a, b) = tenants(&pool).await;
    let repo = UserRepository::new(pool.clone());
    let a_scope = a.scope();
    let b_scope = b.scope();
    let user_id = UserId::from(a.user);
    let unknown_id = Uuid::new_v4();
    let before = (row(&pool, "users", "id", a.user).await, row(&pool, "users", "id", b.user).await);

    let foreign = repo.update_profile(&b_scope, user_id, Some("Foreign")).await;
    let unknown = repo.update_profile(&b_scope, unknown_id.into(), Some("Unknown")).await;
    assert!(matches!(&unknown, Err(error) if matches!(&error.kind, ErrorKind::NotFound(_))));
    assert_foreign_is_unknown(
        &pool,
        ("users", "id", a.user, b.user),
        shape(&foreign, a.user),
        shape(&unknown, unknown_id),
        before,
    )
    .await;

    let updated = repo.update_profile(&a_scope, user_id, Some("Renamed")).await.expect("rename member");
    assert_eq!(updated.id, user_id);
    assert_eq!(updated.display_name.as_deref(), Some("Renamed"));

    exec(
        &pool,
        "INSERT INTO organization_members (organization_id, user_id, role) VALUES ($1, $2, 'member')",
        &[b.org, a.user],
    )
    .await;
    let other_scope = Tenant { org: b.org, user: a.user }.scope();
    let unchanged = repo.update_profile(&other_scope, user_id, None).await.expect("keep shared display name");
    assert_eq!(unchanged.display_name.as_deref(), Some("Renamed"));
    let updated = repo.update_profile(&other_scope, user_id, Some("Shared")).await.expect("rename shared profile");
    assert_eq!(updated.display_name.as_deref(), Some("Shared"));
    let stored = repo.find_by_id(&a_scope, user_id).await.expect("read shared profile from first organization");
    assert_eq!(stored.display_name.as_deref(), Some("Shared"));

    exec(&pool, "UPDATE users SET deleted_at = NOW() WHERE id = $1", &[a.user]).await;
    let before = row(&pool, "users", "id", a.user).await;
    let deleted = repo.update_profile(&a_scope, user_id, Some("Deleted")).await;
    assert_eq!(shape(&deleted, a.user), shape(&unknown, unknown_id));
    assert_eq!(row(&pool, "users", "id", a.user).await, before, "deleted user changed");
}

// --------------------------------------------------------------- license ----

async fn seed_license(pool: &PgPool, t: Tenant, license_key: &str) -> Uuid {
    let id = Uuid::new_v4();
    let seeded = sqlx::query(
        "INSERT INTO licenses (id, organization_id, license_key, plan_name, is_active)
         VALUES ($1, $2, $3, 'team', false)",
    )
    .bind(id)
    .bind(t.org)
    .bind(license_key)
    .execute(pool)
    .await;
    // A database error's detail can quote the key, so never print it.
    assert!(seeded.is_ok(), "seed license");
    id
}

/// Rows and results here carry keys, so every comparison is a boolean with a
/// fixed message: a failure never prints a key.
#[sqlx::test(migrations = "../db/migrations")]
async fn license_key_lookups_are_constrained_by_organization(pool: PgPool) {
    let (a, b) = tenants(&pool).await;
    let a_key = format!("LIC-TEST-{}", Uuid::new_v4());
    let unknown_key = format!("LIC-TEST-{}", Uuid::new_v4());
    let a_id = seed_license(&pool, a, &a_key).await;
    let b_id = seed_license(&pool, b, &format!("LIC-TEST-{}", Uuid::new_v4())).await;
    let repo = LicenseRepository::new(pool.clone());
    let before = (row(&pool, "licenses", "id", a_id).await, row(&pool, "licenses", "id", b_id).await);

    // `POST /licenses/validate` reports a missing row as `unknown_key`.
    let foreign_lookup = repo.find_by_key(&b.scope(), &a_key).await;
    assert!(
        foreign_lookup.is_ok_and(|license| license.is_none()),
        "validate: a key from another organization must look unknown"
    );

    let foreign = repo.activate(&b.scope(), &a_key).await.map(|license| license.id);
    let missing = repo.activate(&b.scope(), &unknown_key).await.map(|license| license.id);
    assert!(foreign.is_err(), "activate: a key from another organization must fail");
    assert!(shape(&foreign, a_id) == shape(&missing, a_id), "activate: a foreign key must look like an unknown key");
    assert!(row(&pool, "licenses", "id", a_id).await == before.0, "organization A's license changed");
    assert!(row(&pool, "licenses", "id", b_id).await == before.1, "organization B's license changed");

    let own_lookup = repo.find_by_key(&a.scope(), &a_key).await;
    assert!(own_lookup.is_ok_and(|license| license.is_some()), "validate: the organization's own key must be found");
    let own_activation = repo.activate(&a.scope(), &a_key).await;
    assert!(
        own_activation.is_ok_and(|license| license.is_active),
        "activate: the organization's own key must activate"
    );
}

// ---------------------------------------------------------------- memory ----

async fn seed_memory(pool: &PgPool, t: Tenant) -> Uuid {
    let id = Uuid::new_v4();
    exec(
        pool,
        "INSERT INTO memory_items (id, organization_id, workspace_id, owner_user_id, scope_kind, scope_id, title, content)
         VALUES ($1, $2, $2, $3, 'user', $3, 'title', 'content')",
        &[id, t.org, t.user],
    )
    .await;
    id
}

fn memory_update() -> UpdateMemoryRecord<'static> {
    UpdateMemoryRecord {
        title: Some("changed"),
        content: None,
        content_redacted: None,
        sensitivity: None,
        provenance: None,
        visibility: None,
        confidence: None,
        last_verified_at: None,
    }
}

#[sqlx::test(migrations = "../db/migrations")]
async fn memory_writes_are_constrained_by_organization(pool: PgPool) {
    let (a, b) = tenants(&pool).await;
    let ttl = Some(Utc::now() + Duration::days(7));

    for op in ["update", "extend_ttl", "revoke", "reclassify"] {
        let a_id = seed_memory(&pool, a).await;
        let b_id = seed_memory(&pool, b).await;
        let unknown = Uuid::new_v4();
        let before = (row(&pool, "memory_items", "id", a_id).await, row(&pool, "memory_items", "id", b_id).await);

        let call = |proof: ScopedRead, id: Uuid| {
            let pool = pool.clone();
            async move {
                let mut tx = pool.begin().await.expect("begin");
                let id = MemoryItemId::from(id);
                let result = match op {
                    "update" => MemoryRepository::update_in_tx(&mut tx, &proof, id, memory_update()).await,
                    "extend_ttl" => MemoryRepository::extend_ttl_in_tx(&mut tx, &proof, id, ttl).await,
                    "revoke" => MemoryRepository::revoke_in_tx(&mut tx, &proof, id).await,
                    _ => {
                        // A different target than the seeded user scope, so the row really changes.
                        let project = ProjectId::new();
                        let widened = ScopedRead::from_validated_memberships(
                            proof.org_id(),
                            proof.user_id(),
                            proof.workspace_ids().to_vec(),
                            [],
                            [project],
                        );
                        let target = ScopedWrite::for_project(project, widened).expect("project write scope");
                        MemoryRepository::reclassify_scope_in_tx(&mut tx, &proof, id, &target).await
                    }
                };
                tx.commit().await.expect("commit");
                result.map(|item| item.id)
            }
        };

        let foreign = call(b.proof(), a_id).await;
        let missing = call(b.proof(), unknown).await;
        assert!(foreign.is_err(), "memory {op}: foreign write must fail");
        assert_foreign_is_unknown(
            &pool,
            ("memory_items", "id", a_id, b_id),
            shape(&foreign, a_id),
            shape(&missing, unknown),
            before.clone(),
        )
        .await;

        let own = call(a.proof(), a_id).await.unwrap_or_else(|err| panic!("memory {op}: own write failed: {err}"));
        assert_eq!(own.as_uuid(), a_id);
        assert_ne!(row(&pool, "memory_items", "id", a_id).await, before.0, "memory {op}: own write changed nothing");
        assert_eq!(row(&pool, "memory_items", "id", b_id).await, before.1, "memory {op}: B's row changed");
    }
}

// ----------------------------------------------------------------- skill ----

async fn seed_skill(pool: &PgPool, t: Tenant, state: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO skills (id, organization_id, workspace_id, scope_kind, scope_id, owner_user_id, name, content, state)
         VALUES ($1, $2, $2, 'user', $3, $3, $4, 'content', $5)",
    )
    .bind(id)
    .bind(t.org)
    .bind(t.user)
    .bind(format!("skill-{id}"))
    .bind(state)
    .execute(pool)
    .await
    .expect("seed skill");
    id
}

async fn load_skill(pool: &PgPool, id: Uuid) -> Skill {
    sqlx::query_as::<_, Skill>("SELECT * FROM skills WHERE id = $1").bind(id).fetch_one(pool).await.expect("load skill")
}

fn skill_update() -> UpdateSkillRecord<'static> {
    UpdateSkillRecord {
        name: Some("renamed"),
        description: None,
        trigger_pattern: None,
        content: None,
        enabled: None,
        state: None,
        sensitivity: None,
    }
}

#[sqlx::test(migrations = "../db/migrations")]
async fn skill_writes_are_constrained_by_organization(pool: PgPool) {
    let (a, b) = tenants(&pool).await;

    for op in ["update", "revoke", "restore", "promote"] {
        let state = if op == "promote" { "candidate" } else { "active" };
        let a_id = seed_skill(&pool, a, state).await;
        let b_id = seed_skill(&pool, b, state).await;
        let unknown = Uuid::new_v4();
        let snapshot = SkillSnapshot::from(&load_skill(&pool, a_id).await);
        let before = (row(&pool, "skills", "id", a_id).await, row(&pool, "skills", "id", b_id).await);

        let call = |scope: TenantScope, id: Uuid| {
            let pool = pool.clone();
            let snapshot = snapshot.clone();
            async move {
                let mut tx = pool.begin().await.expect("begin");
                let result = match op {
                    "update" => SkillRepository::update_in_tx(&mut tx, &scope, id, skill_update()).await,
                    "revoke" => SkillRepository::revoke_in_tx(&mut tx, &scope, id).await,
                    "restore" => SkillRepository::restore_from_snapshot_in_tx(&mut tx, &scope, id, &snapshot, 7).await,
                    _ => {
                        SkillRepository::promote_candidate_in_tx(
                            &mut tx,
                            &scope,
                            id,
                            "user",
                            scope.user_id().as_uuid(),
                            None,
                            "internal",
                        )
                        .await
                    }
                };
                tx.commit().await.expect("commit");
                result.map(|skill| skill.id.as_uuid())
            }
        };

        let foreign = call(b.scope(), a_id).await;
        let missing = call(b.scope(), unknown).await;
        assert!(foreign.is_err(), "skill {op}: foreign write must fail");
        assert_foreign_is_unknown(
            &pool,
            ("skills", "id", a_id, b_id),
            shape(&foreign, a_id),
            shape(&missing, unknown),
            before.clone(),
        )
        .await;

        call(a.scope(), a_id).await.unwrap_or_else(|err| panic!("skill {op}: own write failed: {err}"));
        assert_ne!(row(&pool, "skills", "id", a_id).await, before.0, "skill {op}: own write changed nothing");
        assert_eq!(row(&pool, "skills", "id", b_id).await, before.1, "skill {op}: B's row changed");
    }
}

// -------------------------------------------------------------- feedback ----

#[sqlx::test(migrations = "../db/migrations")]
async fn context_feedback_item_writes_are_constrained_by_organization(pool: PgPool) {
    let (a, b) = tenants(&pool).await;

    for op in ["memory_useful", "memory_stale", "memory_needs_review", "memory_revoke", "skill_revoke"] {
        let (table, a_id, b_id) = if op == "skill_revoke" {
            ("skills", seed_skill(&pool, a, "active").await, seed_skill(&pool, b, "active").await)
        } else {
            ("memory_items", seed_memory(&pool, a).await, seed_memory(&pool, b).await)
        };
        if op == "memory_stale" {
            for id in [a_id, b_id] {
                exec(&pool, "UPDATE memory_items SET last_verified_at = now() WHERE id = $1", &[id]).await;
            }
        }
        let unknown = Uuid::new_v4();
        let before = (row(&pool, table, "id", a_id).await, row(&pool, table, "id", b_id).await);

        let call = |proof: ScopedRead, id: Uuid| {
            let pool = pool.clone();
            async move {
                let mut tx = pool.begin().await.expect("begin");
                let result: AppResult<Option<Uuid>> = match op {
                    "memory_useful" => ContextFeedbackRepository::mark_memory_useful_in_tx(&mut tx, &proof, id)
                        .await
                        .map(|m| Some(m.id.as_uuid())),
                    "memory_stale" => ContextFeedbackRepository::mark_memory_stale_in_tx(&mut tx, &proof, id)
                        .await
                        .map(|m| Some(m.id.as_uuid())),
                    "memory_needs_review" => {
                        ContextFeedbackRepository::mark_memory_needs_review_in_tx(&mut tx, &proof, id)
                            .await
                            .map(|m| Some(m.id.as_uuid()))
                    }
                    "memory_revoke" => ContextFeedbackRepository::revoke_memory_if_active_in_tx(&mut tx, &proof, id)
                        .await
                        .map(|m| m.map(|m| m.id.as_uuid())),
                    _ => ContextFeedbackRepository::revoke_skill_if_active_in_tx(&mut tx, &proof, id)
                        .await
                        .map(|s| s.map(|s| s.id.as_uuid())),
                };
                tx.commit().await.expect("commit");
                result
            }
        };

        let foreign = call(b.proof(), a_id).await;
        let missing = call(b.proof(), unknown).await;
        assert!(!matches!(foreign, Ok(Some(_))), "feedback {op}: foreign write must not report a changed row");
        assert_foreign_is_unknown(
            &pool,
            (table, "id", a_id, b_id),
            shape(&foreign, a_id),
            shape(&missing, unknown),
            before.clone(),
        )
        .await;

        let own = call(a.proof(), a_id).await.unwrap_or_else(|err| panic!("feedback {op}: own write failed: {err}"));
        assert_eq!(own, Some(a_id), "feedback {op}: own write must return the row");
        assert_ne!(row(&pool, table, "id", a_id).await, before.0, "feedback {op}: own write changed nothing");
        assert_eq!(row(&pool, table, "id", b_id).await, before.1, "feedback {op}: B's row changed");
    }
}

/// Agent + task + run for one tenant; returns `(agent_id, task_id, run_id)`.
async fn seed_run(pool: &PgPool, t: Tenant, idempotency_key: &str) -> (Uuid, Uuid, Uuid) {
    let (agent, task, run) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    exec(
        pool,
        "INSERT INTO agents (id, organization_id, workspace_id, user_id, name, status) VALUES ($1, $2, $2, $3, 'agent', 'idle')",
        &[agent, t.org, t.user],
    )
    .await;
    exec(
        pool,
        "INSERT INTO orchestration_tasks (id, organization_id, title, status, created_by)
         VALUES ($1, $2, 'task', 'queued', $3)",
        &[task, t.org, t.user],
    )
    .await;
    sqlx::query(
        "INSERT INTO task_runs (id, organization_id, workspace_id, orchestration_task_id, agent_id, idempotency_key, status, started_at)
         VALUES ($1, $2, $2, $3, $4, $5, 'working', now())",
    )
    .bind(run)
    .bind(t.org)
    .bind(task)
    .bind(agent)
    .bind(idempotency_key)
    .execute(pool)
    .await
    .expect("seed task run");
    (agent, task, run)
}

/// A feedback row stored under organization `owner_org`, keyed by `t.user`.
async fn seed_feedback(pool: &PgPool, owner_org: Uuid, t: Tenant, run: Uuid, item: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO context_feedback (organization_id, workspace_id, run_id, item_id, item_kind, label, user_id)
         VALUES ($1, $1, $2, $3, 'memory', 'useful', $4) RETURNING id",
    )
    .bind(owner_org)
    .bind(run)
    .bind(item)
    .bind(t.user)
    .fetch_one(pool)
    .await
    .expect("seed feedback")
}

async fn upsert_feedback(pool: &PgPool, proof: ScopedRead, run: Uuid, item: Uuid, item_kind: &str) -> AppResult<Uuid> {
    let mut tx = pool.begin().await.expect("begin");
    let result = ContextFeedbackRepository::upsert_in_tx(
        &mut tx,
        &proof,
        CreateContextFeedbackRecord {
            workspace_id: proof.workspace_ids()[0],
            run_id: run,
            item_id: item,
            item_kind,
            label: "stale",
            note: Some("changed"),
        },
    )
    .await;
    tx.commit().await.expect("commit");
    result.map(|feedback| feedback.id)
}

async fn feedback_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM context_feedback").fetch_one(pool).await.unwrap()
}

async fn feedback_state(pool: &PgPool) -> BTreeMap<Uuid, Value> {
    sqlx::query_as("SELECT id, to_jsonb(f) FROM context_feedback f")
        .fetch_all(pool)
        .await
        .expect("read feedback state")
        .into_iter()
        .collect()
}

#[sqlx::test(migrations = "../db/migrations")]
async fn prop_error_classification_feedback_requires_existing_run_and_item(pool: PgPool) {
    let tenant = seed_tenant(&pool).await;
    let (_, _, run) = seed_run(&pool, tenant, "feedback-matrix").await;
    let items = [("memory", seed_memory(&pool, tenant).await), ("skill", seed_skill(&pool, tenant, "active").await)];
    let missing_run = Uuid::new_v4();
    let missing_item = Uuid::new_v4();

    for (kind, item) in items {
        for (run_exists, item_exists) in [(true, false), (false, true), (false, false), (true, true)] {
            let case = format!("{kind}, run exists: {run_exists}, item exists: {item_exists}");
            let run = if run_exists { run } else { missing_run };
            let item = if item_exists { item } else { missing_item };
            let mut expected = feedback_state(&pool).await;
            let result = upsert_feedback(&pool, tenant.proof(), run, item, kind).await;
            let stored = feedback_state(&pool).await;

            if !run_exists || !item_exists {
                assert_eq!(stored, expected, "{case}: absent target changed feedback state");
                let error = result.expect_err(&case);
                assert!(matches!(error.kind, ErrorKind::Forbidden(_)), "{case}: unexpected error: {error}");
                continue;
            }

            let id = result.unwrap_or_else(|error| panic!("{case}: {error}"));
            let row = stored.get(&id).expect("new feedback row must exist");
            let previous = expected.insert(
                id,
                json!({
                    "id": id,
                    "organization_id": tenant.org,
                    "workspace_id": tenant.ws(),
                    "run_id": run,
                    "item_id": item,
                    "item_kind": kind,
                    "label": "stale",
                    "note": "changed",
                    "user_id": tenant.user,
                    "created_at": row["created_at"],
                    "updated_at": row["updated_at"],
                }),
            );
            assert!(previous.is_none(), "{case}: first write must create feedback");
            assert_eq!(stored, expected, "{case}: first write must store exactly one new row");

            let repeat_id = upsert_feedback(&pool, tenant.proof(), run, item, kind).await.expect("repeat feedback");
            assert_eq!(repeat_id, id, "{case}: repeat write changed feedback identity");
            let repeated = feedback_state(&pool).await;
            expected.get_mut(&id).unwrap()["updated_at"] = repeated[&id]["updated_at"].clone();
            assert_eq!(repeated, expected, "{case}: repeat write changed saved feedback");
        }
    }
}

/// The upsert's source must be the caller's own run and item: an unknown and a
/// foreign run or item produce the same inaccessible-target error, and nothing
/// is written.
#[sqlx::test(migrations = "../db/migrations")]
async fn context_feedback_upsert_source_is_constrained_by_organization(pool: PgPool) {
    let (a, b) = tenants(&pool).await;
    let (_, _, a_run) = seed_run(&pool, a, "feedback").await;
    let (_, _, b_run) = seed_run(&pool, b, "feedback").await;
    let a_item = seed_memory(&pool, a).await;
    let b_item = seed_memory(&pool, b).await;
    let count = feedback_count(&pool).await;
    let unknown = Uuid::new_v4();

    let unknown_run = upsert_feedback(&pool, b.proof(), unknown, b_item, "memory").await;
    let unknown_item = upsert_feedback(&pool, b.proof(), b_run, unknown, "memory").await;
    let foreign_run = upsert_feedback(&pool, b.proof(), a_run, b_item, "memory").await;
    let foreign_item = upsert_feedback(&pool, b.proof(), b_run, a_item, "memory").await;
    for (label, result, id) in [
        ("unknown run", &unknown_run, unknown),
        ("unknown item", &unknown_item, unknown),
        ("foreign run", &foreign_run, a_run),
        ("foreign item", &foreign_item, a_item),
    ] {
        let err = result.as_ref().expect_err(label);
        assert!(matches!(err.kind, agentforge_core::ErrorKind::Forbidden(_)), "{label}: unexpected error: {err}");
        assert_eq!(shape(result, id), shape(&unknown_run, unknown), "{label}: must look like an unknown run");
    }
    assert_eq!(feedback_count(&pool).await, count, "a refused upsert must not insert");

    upsert_feedback(&pool, b.proof(), b_run, b_item, "memory").await.expect("own insert");
    assert_eq!(feedback_count(&pool).await, count + 1);
}

/// The upsert's unique key `(run_id, item_id, item_kind, user_id)` has no
/// organization, so its conflict update must not touch a row stored under
/// another organization, even when the caller's own run and item match the key.
#[sqlx::test(migrations = "../db/migrations")]
async fn context_feedback_upsert_conflict_is_constrained_by_organization(pool: PgPool) {
    let (a, b) = tenants(&pool).await;
    let (_, _, a_run) = seed_run(&pool, a, "feedback").await;
    let a_item = seed_memory(&pool, a).await;
    let a_other_item = seed_memory(&pool, a).await;
    let a_fb = seed_feedback(&pool, a.org, a, a_run, a_item).await;
    // Ownership mismatch: stored under organization B, keyed by A's run, item and user.
    let mismatched = seed_feedback(&pool, b.org, a, a_run, a_other_item).await;
    let before =
        (row(&pool, "context_feedback", "id", a_fb).await, row(&pool, "context_feedback", "id", mismatched).await);

    let conflict = upsert_feedback(&pool, a.proof(), a_run, a_other_item, "memory").await;
    let unknown = Uuid::new_v4();
    let missing = upsert_feedback(&pool, a.proof(), unknown, a_other_item, "memory").await;
    let err = conflict.as_ref().expect_err("a conflicting row of another organization must not be updated");
    assert!(matches!(err.kind, agentforge_core::ErrorKind::Forbidden(_)), "unexpected error: {err}");
    assert_foreign_is_unknown(
        &pool,
        ("context_feedback", "id", a_fb, mismatched),
        shape(&conflict, a_other_item),
        shape(&missing, unknown),
        before.clone(),
    )
    .await;

    let own = upsert_feedback(&pool, a.proof(), a_run, a_item, "memory").await.expect("own conflict update");
    assert_eq!(own, a_fb, "own upsert must update the existing row");
    let label: String = sqlx::query_scalar("SELECT label FROM context_feedback WHERE id = $1")
        .bind(a_fb)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(label, "stale");
    assert_eq!(row(&pool, "context_feedback", "id", mismatched).await, before.1, "mismatched row changed");
}

// ------------------------------------------------------ context candidate ----

#[sqlx::test(migrations = "../db/migrations")]
async fn context_candidate_state_update_is_constrained_by_organization(pool: PgPool) {
    let (a, b) = tenants(&pool).await;
    let seed = |t: Tenant| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO context_candidates (organization_id, workspace_id, item_kind, proposed_content, owner_user_id)
                 VALUES ($1, $1, 'memory', '{}'::jsonb, $2) RETURNING id",
            )
            .bind(t.org)
            .bind(t.user)
            .fetch_one(&pool)
            .await
            .expect("seed candidate")
        }
    };
    let (a_id, b_id, unknown) = (seed(a).await, seed(b).await, Uuid::new_v4());
    let before =
        (row(&pool, "context_candidates", "id", a_id).await, row(&pool, "context_candidates", "id", b_id).await);
    let call = |proof: ScopedRead, id: Uuid| {
        let pool = pool.clone();
        async move {
            let mut tx = pool.begin().await.expect("begin");
            let result = ContextCandidateRepository::update_state_in_tx(&mut tx, &proof, id, "rejected").await;
            tx.commit().await.expect("commit");
            result.map(|candidate| candidate.id)
        }
    };

    let foreign = call(b.proof(), a_id).await;
    let missing = call(b.proof(), unknown).await;
    assert!(foreign.is_err());
    assert_foreign_is_unknown(
        &pool,
        ("context_candidates", "id", a_id, b_id),
        shape(&foreign, a_id),
        shape(&missing, unknown),
        before.clone(),
    )
    .await;

    call(a.proof(), a_id).await.expect("own state update");
    assert_ne!(row(&pool, "context_candidates", "id", a_id).await, before.0);
    assert_eq!(row(&pool, "context_candidates", "id", b_id).await, before.1);
}

#[sqlx::test(migrations = "../db/migrations")]
async fn agent_plugin_upsert_requires_scoped_agent_and_visible_plugin(pool: PgPool) {
    let (a, b) = tenants(&pool).await;
    let repo = PluginRepository::new(pool.clone());
    let a_scope = a.scope();
    let b_scope = b.scope();
    let agent = Uuid::new_v4();
    let other_agent = Uuid::new_v4();
    let retired_agent = Uuid::new_v4();
    exec(
        &pool,
        "INSERT INTO agents (id, organization_id, workspace_id, user_id, status)
         VALUES ($1, $2, $2, $3, 'offline'), ($4, $5, $5, $6, 'idle'), ($7, $2, $2, $3, 'offline')",
        &[agent, a.org, a.user, other_agent, b.org, b.user, retired_agent],
    )
    .await;
    exec(&pool, "DELETE FROM agents WHERE id = $1", &[retired_agent]).await;

    let tenant_plugin = Uuid::new_v4();
    let other_plugin = Uuid::new_v4();
    let global_plugin = Uuid::new_v4();
    exec(
        &pool,
        "INSERT INTO plugins (id, organization_id, name, enabled)
         VALUES ($1, $2, 'Tenant plugin', false), ($3, $4, 'Other tenant plugin', true),
                ($5, NULL, 'Global plugin', true)",
        &[tenant_plugin, a.org, other_plugin, b.org, global_plugin],
    )
    .await;

    let config = serde_json::json!({"fixture": "override"});
    repo.set_for_agent(&a_scope, agent.into(), tenant_plugin, true, Some(&config)).await.unwrap();
    repo.set_for_agent(&a_scope, agent.into(), global_plugin, true, None).await.unwrap();
    repo.set_for_agent(&b_scope, other_agent.into(), global_plugin, true, None).await.unwrap();
    let override_row = |plugin| {
        sqlx::query_as::<_, (bool, Option<serde_json::Value>)>(
            "SELECT enabled, config FROM agent_plugins WHERE agent_id = $1 AND plugin_id = $2",
        )
        .bind(agent)
        .bind(plugin)
        .fetch_one(&pool)
    };
    assert_eq!(override_row(tenant_plugin).await.unwrap(), (true, Some(config.clone())));
    assert_eq!(override_row(global_plugin).await.unwrap(), (true, None));
    repo.set_for_agent(&a_scope, agent.into(), tenant_plugin, false, None).await.unwrap();
    assert_eq!(override_row(tenant_plugin).await.unwrap(), (false, None));

    let snapshot = || {
        sqlx::query_scalar::<_, String>(
            "SELECT jsonb_agg(to_jsonb(ap) ORDER BY ap.agent_id, ap.plugin_id)::text FROM agent_plugins ap",
        )
        .fetch_one(&pool)
    };
    let before = snapshot().await.unwrap();
    for (agent, plugin) in [
        (Uuid::new_v4(), tenant_plugin),
        (retired_agent, tenant_plugin),
        (other_agent, global_plugin),
        (agent, Uuid::new_v4()),
        (agent, other_plugin),
    ] {
        let error = repo.set_for_agent(&a_scope, agent.into(), plugin, true, Some(&config)).await.unwrap_err();
        assert!(matches!(error.kind, ErrorKind::NotFound(message)
            if message == format!("agent {agent} or plugin {plugin}")));
        assert_eq!(snapshot().await.unwrap(), before);
    }
}

// ---------------------------------------------- collaborators and groups ----

#[sqlx::test(migrations = "../db/migrations")]
async fn agent_collaborator_writes_are_constrained_by_organization(pool: PgPool) {
    let (a, b) = tenants(&pool).await;
    let repo = AgentRepository::new(pool.clone());

    for op in ["update", "remove"] {
        let (a_agent, _, _) = seed_run(&pool, a, &format!("collab-{op}")).await;
        let (b_agent, _, _) = seed_run(&pool, b, &format!("collab-{op}")).await;
        for (agent, t) in [(a_agent, a), (b_agent, b)] {
            exec(
                &pool,
                "INSERT INTO agent_collaborators (agent_id, user_id, permission) VALUES ($1, $2, 'view')",
                &[agent, t.user],
            )
            .await;
        }
        let unknown = Uuid::new_v4();
        let before = (
            row(&pool, "agent_collaborators", "agent_id", a_agent).await,
            row(&pool, "agent_collaborators", "agent_id", b_agent).await,
        );
        let call = |scope: TenantScope, agent: Uuid| {
            let repo = &repo;
            async move {
                match op {
                    "update" => {
                        repo.update_collaborator(&scope, AgentId::from(agent), a.user, "edit").await.map(|_| ())
                    }
                    _ => repo.remove_collaborator(&scope, AgentId::from(agent), a.user).await,
                }
            }
        };

        let foreign = call(b.scope(), a_agent).await;
        let missing = call(b.scope(), unknown).await;
        assert!(foreign.is_err(), "collaborator {op}: foreign write must fail");
        assert_foreign_is_unknown(
            &pool,
            ("agent_collaborators", "agent_id", a_agent, b_agent),
            shape(&foreign, a_agent),
            shape(&missing, unknown),
            before.clone(),
        )
        .await;

        call(a.scope(), a_agent).await.unwrap_or_else(|err| panic!("collaborator {op}: own write failed: {err}"));
        assert_ne!(row(&pool, "agent_collaborators", "agent_id", a_agent).await, before.0);
        assert_eq!(row(&pool, "agent_collaborators", "agent_id", b_agent).await, before.1);
    }
}

#[sqlx::test(migrations = "../db/migrations")]
async fn group_member_removal_is_constrained_by_organization(pool: PgPool) {
    let (a, b) = tenants(&pool).await;
    let repo = GroupRepository::new(pool.clone());
    let seed = |t: Tenant| {
        let pool = pool.clone();
        async move {
            let group = Uuid::new_v4();
            exec(
                &pool,
                "INSERT INTO groups (id, organization_id, name, created_by) VALUES ($1, $2, 'group', $3)",
                &[group, t.org, t.user],
            )
            .await;
            exec(&pool, "INSERT INTO group_members (group_id, user_id) VALUES ($1, $2)", &[group, t.user]).await;
            group
        }
    };
    let (a_group, b_group, unknown) = (seed(a).await, seed(b).await, Uuid::new_v4());
    let before = (
        row(&pool, "group_members", "group_id", a_group).await,
        row(&pool, "group_members", "group_id", b_group).await,
    );

    let foreign = repo.remove_member(&b.scope(), GroupId::from(a_group), a.user).await;
    let missing = repo.remove_member(&b.scope(), GroupId::from(unknown), a.user).await;
    assert!(foreign.is_err());
    assert_foreign_is_unknown(
        &pool,
        ("group_members", "group_id", a_group, b_group),
        shape(&foreign, a_group),
        shape(&missing, unknown),
        before.clone(),
    )
    .await;

    repo.remove_member(&a.scope(), GroupId::from(a_group), a.user).await.expect("own member removal");
    assert_eq!(row(&pool, "group_members", "group_id", a_group).await, None);
    assert_eq!(row(&pool, "group_members", "group_id", b_group).await, before.1);
}

// ------------------------------------------------------------- task runs ----

async fn load_task(pool: &PgPool, id: Uuid) -> OrchestrationTask {
    sqlx::query_as::<_, OrchestrationTask>("SELECT * FROM orchestration_tasks WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("load task")
}

/// The upsert's conflict key `(orchestration_task_id, idempotency_key)` has no
/// organization; the source must prove the task belongs to the scope.
#[sqlx::test(migrations = "../db/migrations")]
async fn task_run_upsert_is_constrained_by_task_organization(pool: PgPool) {
    let (a, b) = tenants(&pool).await;
    let (a_agent, a_task, a_run) = seed_run(&pool, a, "assignment").await;
    let (b_agent, _, b_run) = seed_run(&pool, b, "assignment").await;
    let repo = TaskRunRepository::new(pool.clone());
    let before = (row(&pool, "task_runs", "id", a_run).await, row(&pool, "task_runs", "id", b_run).await);

    let call_with_key = |scope: TenantScope, mut task: OrchestrationTask, agent: Uuid, key: &'static str| {
        let pool = pool.clone();
        let repo = &repo;
        async move {
            task.assigned_agent_id = Some(AgentId::from(agent));
            let mut tx = pool.begin().await.expect("begin");
            let result = repo.create_for_assignment_in_tx(&mut tx, &scope, &task, key, serde_json::json!({})).await;
            tx.commit().await.expect("commit");
            result.map(|run| run.id)
        }
    };
    let call =
        |scope: TenantScope, task: OrchestrationTask, agent: Uuid| call_with_key(scope, task, agent, "assignment");

    // Organization B with its own agent, pointed at A's task.
    let foreign = call(b.scope(), load_task(&pool, a_task).await, b_agent).await;
    let mut unknown_task = load_task(&pool, a_task).await;
    let unknown = Uuid::new_v4();
    unknown_task.id = unknown;
    let missing = call(b.scope(), unknown_task, b_agent).await;
    assert!(foreign.is_err(), "a run for another organization's task must not be written");
    assert_foreign_is_unknown(
        &pool,
        ("task_runs", "id", a_run, b_run),
        shape(&foreign, a_task),
        shape(&missing, unknown),
        before.clone(),
    )
    .await;
    let foreign_runs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM task_runs WHERE orchestration_task_id = $1 AND organization_id = $2")
            .bind(a_task)
            .bind(b.org)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(foreign_runs, 0, "no run may be inserted for another organization's task");

    let own = call(a.scope(), load_task(&pool, a_task).await, a_agent).await.expect("own conflict update");
    assert_eq!(own, a_run, "own upsert must return the existing run");
    assert_eq!(row(&pool, "task_runs", "id", b_run).await, before.1);

    // Conflict branch on its own: a run stored under organization B for A's task
    // (ownership mismatch). A's own task and agent pass the source check, so
    // only the conflict condition keeps B's row untouched.
    let mismatched = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO task_runs (id, organization_id, workspace_id, orchestration_task_id, agent_id, idempotency_key, status, started_at)
         VALUES ($1, $2, $2, $3, $4, 'mismatch', 'working', now())",
    )
    .bind(mismatched)
    .bind(b.org)
    .bind(a_task)
    .bind(b_agent)
    .execute(&pool)
    .await
    .expect("seed mismatched run");
    let before = (row(&pool, "task_runs", "id", a_run).await, row(&pool, "task_runs", "id", mismatched).await);
    let conflict = call_with_key(a.scope(), load_task(&pool, a_task).await, a_agent, "mismatch").await;
    let unknown_agent = Uuid::new_v4();
    let missing = call_with_key(a.scope(), load_task(&pool, a_task).await, unknown_agent, "mismatch").await;
    assert!(conflict.is_err(), "the conflict update must not touch another organization's run");
    assert_foreign_is_unknown(
        &pool,
        ("task_runs", "id", a_run, mismatched),
        shape(&conflict, a_agent),
        shape(&missing, unknown_agent),
        before,
    )
    .await;
}
