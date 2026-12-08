//! Migrations 110-113 make the database hold only known status words (#1409).
//!
//! - `orchestration_tasks.status` is one of `TaskStatus::ALL`, default `backlog`.
//! - `participants.status` is one of `ParticipantStatus::ALL`.
//! - `job_queue.status` is one of the words the job queue writes. No Rust type
//!   names that list, so its test is behavioural only.
//!
//! Migration 110 repairs legacy `pending` tasks to `backlog` and refuses to run,
//! changing nothing, while any other unknown status is stored.
//!
//! ```text
//! cargo test -p agentforge-db --test status_vocabulary_contract
//! ```

use std::collections::BTreeSet;

use agentforge_core::types::{ParticipantStatus, TaskStatus};
use sqlx::PgPool;
use uuid::Uuid;

/// Postgres SQLSTATE for `check_violation`.
const SQLSTATE_CHECK_VIOLATION: &str = "23514";

/// Every status `rust/crates/jobs/src/queue.rs` writes. A finished job is deleted, not stored.
const JOB_STATUSES: [&str; 3] = ["pending", "running", "dead"];

const MIGRATION_110: &str = include_str!("../migrations/110_status_vocabulary_checks.sql");

struct Seed {
    org: Uuid,
    user: Uuid,
}

async fn seed(pool: &PgPool) -> Seed {
    let (org, user) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, 'Example', $2)")
        .bind(org)
        .bind(org.to_string())
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, 'dev@example.com')").bind(user).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO workspaces (id, organization_id, name) VALUES ($1, $1, 'Example')")
        .bind(org)
        .execute(pool)
        .await
        .unwrap();
    Seed { org, user }
}

/// Insert one row with `status` into `table`. A participant gets its own agent.
async fn insert(pool: &PgPool, seed: &Seed, table: &str, status: &str) -> Result<(), sqlx::Error> {
    match table {
        "orchestration_tasks" => {
            sqlx::query("INSERT INTO orchestration_tasks (organization_id, title, created_by, status) VALUES ($1, 'Status contract', $2, $3)")
                .bind(seed.org)
                .bind(seed.user)
                .bind(status)
                .execute(pool)
                .await?;
        }
        "participants" => {
            let agent = Uuid::new_v4();
            sqlx::query("INSERT INTO agents (id, organization_id, workspace_id, user_id, status) VALUES ($1, $2, $2, $3, 'idle')")
                .bind(agent)
                .bind(seed.org)
                .bind(seed.user)
                .execute(pool)
                .await?;
            sqlx::query("INSERT INTO participants (organization_id, agent_id, name, status) VALUES ($1, $2, 'Status contract', $3)")
                .bind(seed.org)
                .bind(agent)
                .bind(status)
                .execute(pool)
                .await?;
        }
        "job_queue" => {
            sqlx::query("INSERT INTO job_queue (queue, status) VALUES ('status-contract', $1)")
                .bind(status)
                .execute(pool)
                .await?;
        }
        other => panic!("no insert for table {other}"),
    }
    Ok(())
}

/// The quoted words in the constraint definition, read back from the database.
async fn check_words(pool: &PgPool, table: &str, constraint: &str) -> BTreeSet<String> {
    let def: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint WHERE conname = $1 AND conrelid = $2::regclass",
    )
    .bind(constraint)
    .bind(table)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|e| panic!("{constraint} must exist on {table}: {e}"));
    // CHECK ((status = ANY (ARRAY['backlog'::text, ...]))): the quoted parts are the odd pieces.
    def.split('\'').skip(1).step_by(2).map(str::to_string).collect()
}

async fn status_constraints(pool: &PgPool) -> Vec<(String, bool)> {
    sqlx::query_as(
        "SELECT conname::text, convalidated FROM pg_constraint
         WHERE conname IN ('orchestration_tasks_status_check', 'participants_status_check', 'job_queue_status_check')
         ORDER BY conname",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn task_status_default(pool: &PgPool) -> String {
    sqlx::query_scalar(
        "SELECT column_default FROM information_schema.columns
         WHERE table_schema = current_schema() AND table_name = 'orchestration_tasks' AND column_name = 'status'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn task_status(pool: &PgPool, title: &str) -> String {
    sqlx::query_scalar("SELECT status FROM orchestration_tasks WHERE title = $1")
        .bind(title)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn insert_titled_task(pool: &PgPool, seed: &Seed, title: &str, status: &str) {
    sqlx::query("INSERT INTO orchestration_tasks (organization_id, title, created_by, status) VALUES ($1, $2, $3, $4)")
        .bind(seed.org)
        .bind(title)
        .bind(seed.user)
        .bind(status)
        .execute(pool)
        .await
        .unwrap();
}

/// Every word is accepted, and each of `rejected` fails with a check violation of `constraint`.
async fn assert_vocabulary(pool: &PgPool, table: &str, constraint: &str, words: &[&str], rejected: &[&str]) {
    let seed = seed(pool).await;
    for word in words {
        insert(pool, &seed, table, word).await.unwrap_or_else(|e| panic!("{table}: {word:?} must be accepted: {e}"));
    }
    for word in rejected {
        let err = insert(pool, &seed, table, word).await.expect_err("an unknown status must be rejected");
        let db = err
            .as_database_error()
            .unwrap_or_else(|| panic!("{table}: {word:?}: expected a database error, got {err:?}"));
        assert_eq!(db.code().as_deref(), Some(SQLSTATE_CHECK_VIOLATION), "{table}: {word:?}");
        assert_eq!(db.constraint(), Some(constraint), "{table}: {word:?}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn task_status_check_is_the_task_status_vocabulary(pool: PgPool) {
    let words = TaskStatus::ALL.map(TaskStatus::as_str);
    let expected: BTreeSet<String> = words.iter().map(|w| w.to_string()).collect();
    assert_eq!(check_words(&pool, "orchestration_tasks", "orchestration_tasks_status_check").await, expected);
    assert_vocabulary(
        &pool,
        "orchestration_tasks",
        "orchestration_tasks_status_check",
        &words,
        &["pending", "Backlog", "shipped"],
    )
    .await;
}

#[sqlx::test(migrations = "./migrations")]
async fn participant_status_check_is_the_participant_status_vocabulary(pool: PgPool) {
    let words = ParticipantStatus::ALL.map(ParticipantStatus::as_str);
    let expected: BTreeSet<String> = words.iter().map(|w| w.to_string()).collect();
    assert_eq!(check_words(&pool, "participants", "participants_status_check").await, expected);
    assert_vocabulary(&pool, "participants", "participants_status_check", &words, &["pending", "idle", "shipped"])
        .await;
}

#[sqlx::test(migrations = "./migrations")]
async fn job_queue_status_check_admits_only_the_job_statuses(pool: PgPool) {
    assert_vocabulary(&pool, "job_queue", "job_queue_status_check", &JOB_STATUSES, &["completed", "failed", "shipped"])
        .await;
}

#[sqlx::test(migrations = "./migrations")]
async fn status_constraints_are_validated_and_task_default_is_backlog(pool: PgPool) {
    assert_eq!(
        status_constraints(&pool).await,
        vec![
            ("job_queue_status_check".to_string(), true),
            ("orchestration_tasks_status_check".to_string(), true),
            ("participants_status_check".to_string(), true),
        ]
    );
    let seed = seed(&pool).await;
    sqlx::query("INSERT INTO orchestration_tasks (organization_id, title, created_by) VALUES ($1, 'No status', $2)")
        .bind(seed.org)
        .bind(seed.user)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(task_status(&pool, "No status").await, "backlog");
}

async fn migrate_to_109(pool: &PgPool) {
    let mut previous = sqlx::migrate!("./migrations");
    previous.migrations.to_mut().retain(|migration| migration.version <= 109);
    previous.run(pool).await.unwrap();
}

#[sqlx::test(migrations = false)]
async fn upgrade_repairs_pending_tasks(pool: PgPool) {
    migrate_to_109(&pool).await;
    let seed = seed(&pool).await;
    insert_titled_task(&pool, &seed, "Legacy one", "pending").await;
    insert_titled_task(&pool, &seed, "Legacy two", "pending").await;
    insert_titled_task(&pool, &seed, "Running work", "working").await;

    agentforge_db::run_migrations(&pool).await.unwrap();

    assert_eq!(task_status(&pool, "Legacy one").await, "backlog");
    assert_eq!(task_status(&pool, "Legacy two").await, "backlog");
    assert_eq!(task_status(&pool, "Running work").await, "working", "a known status is untouched");
    assert!(task_status_default(&pool).await.starts_with("'backlog'"));
    assert!(status_constraints(&pool).await.iter().all(|(_, validated)| *validated));
}

/// Upgrading from 109 with two unknown values in `table` fails, names the count and
/// the values, and leaves the database at 109.
async fn assert_upgrade_refuses(pool: &PgPool, table: &str, unknown: [&str; 2]) {
    migrate_to_109(pool).await;
    let seed = seed(pool).await;
    insert_titled_task(pool, &seed, "Legacy", "pending").await;
    for value in unknown {
        insert(pool, &seed, table, value).await.unwrap();
    }

    let err = agentforge_db::run_migrations(pool).await.expect_err("an unknown status must stop the upgrade");
    let message = format!("{err:?}");
    assert!(message.contains(&format!("2 {table} row(s)")), "the message must give the count: {message}");
    for value in unknown {
        assert!(message.contains(&format!("'{value}'")), "the message must name {value:?}: {message}");
    }

    let applied: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations").fetch_one(pool).await.unwrap();
    assert_eq!(applied, 109, "migration 110 must not be recorded");
    assert_eq!(task_status(pool, "Legacy").await, "pending", "nothing is repaired");
    assert!(task_status_default(pool).await.starts_with("'pending'"), "the default is unchanged");
    assert!(status_constraints(pool).await.is_empty(), "no constraint is added");
}

#[sqlx::test(migrations = false)]
async fn upgrade_refuses_unknown_task_status(pool: PgPool) {
    assert_upgrade_refuses(&pool, "orchestration_tasks", ["running", "done"]).await;
}

#[sqlx::test(migrations = false)]
async fn upgrade_refuses_unknown_participant_status(pool: PgPool) {
    assert_upgrade_refuses(&pool, "participants", ["idle", "online"]).await;
}

#[sqlx::test(migrations = false)]
async fn upgrade_refuses_unknown_job_status(pool: PgPool) {
    assert_upgrade_refuses(&pool, "job_queue", ["completed", "failed"]).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn rerun_of_110_repairs_pending_and_restores_the_task_check(pool: PgPool) {
    let seed = seed(&pool).await;
    sqlx::query("ALTER TABLE orchestration_tasks DROP CONSTRAINT orchestration_tasks_status_check")
        .execute(&pool)
        .await
        .unwrap();
    insert_titled_task(&pool, &seed, "Legacy", "pending").await;

    sqlx::raw_sql(MIGRATION_110).execute(&pool).await.expect("110 must re-run");
    assert_eq!(task_status(&pool, "Legacy").await, "backlog");
    let words = TaskStatus::ALL.map(TaskStatus::as_str).map(str::to_string);
    assert_eq!(check_words(&pool, "orchestration_tasks", "orchestration_tasks_status_check").await, words.into());

    sqlx::raw_sql(MIGRATION_110).execute(&pool).await.expect("110 must be idempotent");
    assert_eq!(status_constraints(&pool).await.len(), 3);
}

#[sqlx::test(migrations = "./migrations")]
async fn rerun_of_110_with_an_unknown_status_fails_and_changes_nothing(pool: PgPool) {
    let seed = seed(&pool).await;
    sqlx::query("ALTER TABLE orchestration_tasks DROP CONSTRAINT orchestration_tasks_status_check")
        .execute(&pool)
        .await
        .unwrap();
    insert_titled_task(&pool, &seed, "Legacy", "pending").await;
    insert_titled_task(&pool, &seed, "Made up", "shipped").await;

    let err = sqlx::raw_sql(MIGRATION_110).execute(&pool).await.expect_err("an unknown status must stop 110");
    assert!(format!("{err:?}").contains("'shipped'"), "{err:?}");
    assert_eq!(task_status(&pool, "Legacy").await, "pending", "nothing is repaired");
    assert_eq!(task_status(&pool, "Made up").await, "shipped");
    let names: Vec<String> = status_constraints(&pool).await.into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["job_queue_status_check", "participants_status_check"], "the task check is not restored");
}
