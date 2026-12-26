//! Migrations 110-114 enforce known status words (#1409) and task status transitions (#1322).
//!
//! - 110: `orchestration_tasks.status` is one of `TaskStatus::ALL`; legacy `pending`
//!   rows become `backlog`, which is also the SQL default.
//! - 111: `participants.status` is one of `ParticipantStatus::ALL`.
//! - 112: `job_queue.status` is `pending`, `running` or `dead`, the words the job
//!   queue writes. No Rust type names that list, so the test spells it out.
//! - 113: validates the three CHECKs.
//! - 114: checks changed task statuses against `TaskStatus::can_move_to`.
//!
//! Each of 110-112 refuses to run, changing nothing, while its table stores an
//! unknown status, and its error never prints the stored text.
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

/// A stored value that must never reach an error message: a marker and a newline.
const PLANTED: &str = "PLANTED-7f3c\nsecond line";

const CONSTRAINTS: [&str; 3] =
    ["job_queue_status_check", "orchestration_tasks_status_check", "participants_status_check"];

const MIGRATION_110: &str = include_str!("../migrations/110_task_status_check.sql");
const MIGRATION_113: &str = include_str!("../migrations/113_validate_status_checks.sql");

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
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
        .bind(user)
        .bind(format!("status-{user}@example.com"))
        .execute(pool)
        .await
        .unwrap();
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

async fn constraint_def(pool: &PgPool, table: &str, constraint: &str) -> String {
    sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint WHERE conname = $1 AND conrelid = $2::regclass",
    )
    .bind(constraint)
    .bind(table)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|e| panic!("{constraint} must exist on {table}: {e}"))
}

/// The quoted words in the constraint definition, read back from the database.
async fn check_words(pool: &PgPool, table: &str, constraint: &str) -> BTreeSet<String> {
    // CHECK ((status = ANY (ARRAY['backlog'::text, ...]))): the quoted parts are the odd pieces.
    constraint_def(pool, table, constraint).await.split('\'').skip(1).step_by(2).map(str::to_string).collect()
}

fn word_set(words: &[&str]) -> BTreeSet<String> {
    words.iter().map(|w| w.to_string()).collect()
}

/// The three status constraints that exist, with their `convalidated` flag, by name.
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

/// All three constraints exist, and each has `convalidated = validated`.
async fn assert_all_constraints(pool: &PgPool, validated: bool) {
    let expected: Vec<(String, bool)> = CONSTRAINTS.iter().map(|name| (name.to_string(), validated)).collect();
    assert_eq!(status_constraints(pool).await, expected);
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

async fn insert_titled_task(pool: &PgPool, seed: &Seed, title: &str, status: &str) -> (Uuid, i64) {
    sqlx::query_as(
        "INSERT INTO orchestration_tasks (organization_id, title, created_by, status)
         VALUES ($1, $2, $3, $4) RETURNING id, row_version",
    )
    .bind(seed.org)
    .bind(title)
    .bind(seed.user)
    .bind(status)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn applied_version(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations").fetch_one(pool).await.unwrap()
}

/// Apply only the migrations up to and including `version`.
async fn migrate_to(pool: &PgPool, version: i64) {
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.migrations.to_mut().retain(|migration| migration.version <= version);
    migrator.run(pool).await.unwrap();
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
    assert_eq!(check_words(&pool, "orchestration_tasks", "orchestration_tasks_status_check").await, word_set(&words));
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
async fn task_status_updates_match_the_core_move_table(pool: PgPool) {
    let seed = seed(&pool).await;
    for old in TaskStatus::ALL {
        for new in TaskStatus::ALL {
            let pair = format!("{old} -> {new}");
            let (id, version) = insert_titled_task(&pool, &seed, &pair, old.as_str()).await;
            let update: Result<String, _> =
                sqlx::query_scalar("UPDATE orchestration_tasks SET status = $2 WHERE id = $1 RETURNING status")
                    .bind(id)
                    .bind(new.as_str())
                    .fetch_one(&pool)
                    .await;
            let (expected_status, expected_version) = if old == new || old.can_move_to(new) {
                let status = update.unwrap_or_else(|err| panic!("{pair} must be accepted: {err}"));
                assert_eq!(status, new.as_str(), "{pair}");
                (new, version + 1)
            } else {
                let err = update.expect_err(&format!("{pair} must be rejected"));
                let db = err.as_database_error().unwrap_or_else(|| panic!("{pair}: expected a database error: {err}"));
                assert_eq!(db.code().as_deref(), Some(SQLSTATE_CHECK_VIOLATION), "{pair}");
                assert_eq!(db.constraint(), Some("orchestration_tasks_status_transition_check"), "{pair}");
                (old, version)
            };
            let (status, row_version): (String, i64) =
                sqlx::query_as("SELECT status, row_version FROM orchestration_tasks WHERE id = $1")
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(status, expected_status.as_str(), "{pair}");
            assert_eq!(row_version, expected_version, "{pair}");
        }
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn participant_status_check_is_the_participant_status_vocabulary(pool: PgPool) {
    let words = ParticipantStatus::ALL.map(ParticipantStatus::as_str);
    assert_eq!(check_words(&pool, "participants", "participants_status_check").await, word_set(&words));
    assert_vocabulary(&pool, "participants", "participants_status_check", &words, &["pending", "idle", "shipped"])
        .await;
}

#[sqlx::test(migrations = "./migrations")]
async fn job_queue_status_check_is_the_job_statuses(pool: PgPool) {
    assert_eq!(check_words(&pool, "job_queue", "job_queue_status_check").await, word_set(&JOB_STATUSES));
    assert_vocabulary(&pool, "job_queue", "job_queue_status_check", &JOB_STATUSES, &["completed", "failed", "shipped"])
        .await;
}

#[sqlx::test(migrations = "./migrations")]
async fn status_constraints_are_validated_and_task_default_is_backlog(pool: PgPool) {
    assert_all_constraints(&pool, true).await;
    let seed = seed(&pool).await;
    sqlx::query("INSERT INTO orchestration_tasks (organization_id, title, created_by) VALUES ($1, 'No status', $2)")
        .bind(seed.org)
        .bind(seed.user)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(task_status(&pool, "No status").await, "backlog");
}

#[sqlx::test(migrations = false)]
async fn upgrade_repairs_pending_tasks_and_validates_in_113(pool: PgPool) {
    migrate_to(&pool, 109).await;
    let seed = seed(&pool).await;
    insert_titled_task(&pool, &seed, "Legacy one", "pending").await;
    insert_titled_task(&pool, &seed, "Legacy two", "pending").await;
    insert_titled_task(&pool, &seed, "Running work", "working").await;

    migrate_to(&pool, 112).await;
    assert_eq!(task_status(&pool, "Legacy one").await, "backlog");
    assert_eq!(task_status(&pool, "Legacy two").await, "backlog");
    assert_eq!(task_status(&pool, "Running work").await, "working", "a known status is untouched");
    assert!(task_status_default(&pool).await.starts_with("'backlog'"));
    assert_all_constraints(&pool, false).await;

    agentforge_db::run_migrations(&pool).await.unwrap();
    assert_all_constraints(&pool, true).await;
}

/// A constraint planted under one of the canonical names, admitting anything, is replaced.
#[sqlx::test(migrations = false)]
async fn upgrade_replaces_a_planted_constraint_with_the_canonical_one(pool: PgPool) {
    migrate_to(&pool, 109).await;
    for (table, constraint) in [
        ("orchestration_tasks", "orchestration_tasks_status_check"),
        ("participants", "participants_status_check"),
        ("job_queue", "job_queue_status_check"),
    ] {
        sqlx::raw_sql(&format!("ALTER TABLE {table} ADD CONSTRAINT {constraint} CHECK (true)"))
            .execute(&pool)
            .await
            .unwrap();
    }

    agentforge_db::run_migrations(&pool).await.unwrap();

    assert_all_constraints(&pool, true).await;
    let cases = [
        ("orchestration_tasks", "orchestration_tasks_status_check", TaskStatus::ALL.map(TaskStatus::as_str).to_vec()),
        ("participants", "participants_status_check", ParticipantStatus::ALL.map(ParticipantStatus::as_str).to_vec()),
        ("job_queue", "job_queue_status_check", JOB_STATUSES.to_vec()),
    ];
    for (table, constraint, words) in cases {
        let quoted: Vec<String> = words.iter().map(|w| format!("'{w}'::text")).collect();
        let canonical = format!("CHECK ((status = ANY (ARRAY[{}])))", quoted.join(", "));
        assert_eq!(constraint_def(&pool, table, constraint).await, canonical);
        assert_vocabulary(&pool, table, constraint, &words, &["shipped"]).await;
    }
}

/// A same-name constraint that admits `pending` but rejects `backlog` must not block
/// the repair: 110 drops it before repairing.
#[sqlx::test(migrations = false)]
async fn upgrade_repairs_pending_under_a_planted_constraint_rejecting_backlog(pool: PgPool) {
    migrate_to(&pool, 109).await;
    let seed = seed(&pool).await;
    insert_titled_task(&pool, &seed, "Legacy", "pending").await;
    sqlx::query(
        "ALTER TABLE orchestration_tasks ADD CONSTRAINT orchestration_tasks_status_check CHECK (status <> 'backlog')",
    )
    .execute(&pool)
    .await
    .unwrap();

    agentforge_db::run_migrations(&pool).await.expect("the migrations must complete");

    let latest = sqlx::migrate!("./migrations").migrations.iter().map(|m| m.version).max().unwrap();
    assert_eq!(applied_version(&pool).await, latest);
    assert_eq!(task_status(&pool, "Legacy").await, "backlog");
    let quoted: Vec<String> = TaskStatus::ALL.iter().map(|s| format!("'{}'::text", s.as_str())).collect();
    assert_eq!(
        constraint_def(&pool, "orchestration_tasks", "orchestration_tasks_status_check").await,
        format!("CHECK ((status = ANY (ARRAY[{}])))", quoted.join(", "))
    );
    assert_all_constraints(&pool, true).await;
}

/// Upgrading from 109 with unknown values in `table` stops at `migration`: the message
/// gives the table, column, row count and distinct count but no stored text, and
/// the database stays at the previous version without this table's constraint.
async fn assert_upgrade_refuses(pool: &PgPool, table: &str, migration: i64, unknown: &str) {
    migrate_to(pool, 109).await;
    let seed = seed(pool).await;
    insert_titled_task(pool, &seed, "Legacy", "pending").await;
    for value in [unknown, unknown, PLANTED] {
        insert(pool, &seed, table, value).await.unwrap();
    }

    let err = agentforge_db::run_migrations(pool).await.expect_err("an unknown status must stop the upgrade");
    let message = format!("{err:?}");
    assert!(
        message.contains(&format!("{migration}: {table}.status has 3 row(s) with 2 distinct value(s)")),
        "the message must give table, column and counts: {message}"
    );
    assert!(!message.contains("PLANTED"), "stored text must not reach the message: {message}");
    assert!(!message.contains(&format!("'{unknown}'")), "stored text must not reach the message: {message}");

    assert_eq!(applied_version(pool).await, migration - 1, "migration {migration} must not be recorded");
    let names: Vec<String> = status_constraints(pool).await.into_iter().map(|(name, _)| name).collect();
    assert!(!names.iter().any(|name| name.starts_with(table)), "no {table} constraint is added: {names:?}");
}

#[sqlx::test(migrations = false)]
async fn upgrade_refuses_unknown_task_status(pool: PgPool) {
    assert_upgrade_refuses(&pool, "orchestration_tasks", 110, "running").await;
    assert_eq!(task_status(&pool, "Legacy").await, "pending", "nothing is repaired");
    assert!(task_status_default(&pool).await.starts_with("'pending'"), "the default is unchanged");
}

#[sqlx::test(migrations = false)]
async fn upgrade_refuses_unknown_participant_status(pool: PgPool) {
    assert_upgrade_refuses(&pool, "participants", 111, "idle").await;
}

#[sqlx::test(migrations = false)]
async fn upgrade_refuses_unknown_job_status(pool: PgPool) {
    assert_upgrade_refuses(&pool, "job_queue", 112, "completed").await;
}

#[sqlx::test(migrations = false)]
async fn rerun_of_110_repairs_pending_and_restores_the_task_check(pool: PgPool) {
    migrate_to(&pool, 113).await;
    let seed = seed(&pool).await;
    sqlx::query("ALTER TABLE orchestration_tasks DROP CONSTRAINT orchestration_tasks_status_check")
        .execute(&pool)
        .await
        .unwrap();
    insert_titled_task(&pool, &seed, "Legacy", "pending").await;

    sqlx::raw_sql(MIGRATION_110).execute(&pool).await.expect("110 must re-run");
    assert_eq!(task_status(&pool, "Legacy").await, "backlog");
    let words = TaskStatus::ALL.map(TaskStatus::as_str);
    assert_eq!(check_words(&pool, "orchestration_tasks", "orchestration_tasks_status_check").await, word_set(&words));
    assert_eq!(status_constraints(&pool).await[1], ("orchestration_tasks_status_check".to_string(), false));
    sqlx::raw_sql(MIGRATION_113).execute(&pool).await.expect("113 must re-run");
    assert_all_constraints(&pool, true).await;

    // Re-running on a clean database re-adds the CHECK NOT VALID; 113 validates it again.
    sqlx::raw_sql(MIGRATION_110).execute(&pool).await.expect("110 must be re-runnable");
    assert_eq!(status_constraints(&pool).await[1], ("orchestration_tasks_status_check".to_string(), false));
    sqlx::raw_sql(MIGRATION_113).execute(&pool).await.expect("113 must re-run");
    assert_all_constraints(&pool, true).await;
}

#[sqlx::test(migrations = false)]
async fn rerun_of_110_with_an_unknown_status_fails_and_changes_nothing(pool: PgPool) {
    migrate_to(&pool, 113).await;
    let seed = seed(&pool).await;
    sqlx::query("ALTER TABLE orchestration_tasks DROP CONSTRAINT orchestration_tasks_status_check")
        .execute(&pool)
        .await
        .unwrap();
    insert_titled_task(&pool, &seed, "Legacy", "pending").await;
    insert_titled_task(&pool, &seed, "Made up", PLANTED).await;

    let err = sqlx::raw_sql(MIGRATION_110).execute(&pool).await.expect_err("an unknown status must stop 110");
    let message = format!("{err:?}");
    assert!(message.contains("orchestration_tasks.status has 1 row(s) with 1 distinct value(s)"), "{message}");
    assert!(!message.contains("PLANTED"), "stored text must not reach the message: {message}");
    assert_eq!(task_status(&pool, "Legacy").await, "pending", "nothing is repaired");
    let names: Vec<String> = status_constraints(&pool).await.into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["job_queue_status_check", "participants_status_check"], "the task check is not restored");
}
