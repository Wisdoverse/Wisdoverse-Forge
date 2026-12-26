//! Contract tests for the dispatch TTL reaper (issue #868).
//!
//! Seeds four `task_dispatches` rows and verifies that only the two stale
//! non-terminal ones (queued + starting, both 2 h old) are timed out by
//! `DispatchReaperWorker::tick`. The fresh queued row and the terminal
//! `started` row must be left untouched.
//!
//! Additional tests pin:
//! - `failed` rows are never touched even if stale (fix #3 race guard)
//! - TTL boundary: 59-minute-old rows survive, 61-minute-old rows are reaped
//! - Multi-org sweep: the reaper is global (not tenant-scoped)

use agentforge_orchestrator::dispatch_reaper::DispatchReaperWorker;
use agentforge_orchestrator::task::{PgTaskStore, Store, TaskError};
use sqlx::PgPool;

#[sqlx::test(migrations = "./migrations")]
async fn reaps_only_stale_non_terminal_dispatches(pool: sqlx::PgPool) {
    // Seed A: stale queued — should be reaped.
    sqlx::query(
        "INSERT INTO task_dispatches (task_id, org_id, status, updated_at)
         VALUES ('task-a', 'org-test', 'queued', NOW() - INTERVAL '2 hours')",
    )
    .execute(&pool)
    .await
    .expect("seed dispatch A");

    // Seed B: fresh queued — should NOT be reaped.
    sqlx::query(
        "INSERT INTO task_dispatches (task_id, org_id, status, updated_at)
         VALUES ('task-b', 'org-test', 'queued', NOW())",
    )
    .execute(&pool)
    .await
    .expect("seed dispatch B");

    // Seed C: stale started (terminal) — should NOT be reaped.
    sqlx::query(
        "INSERT INTO task_dispatches (task_id, org_id, status, updated_at)
         VALUES ('task-c', 'org-test', 'started', NOW() - INTERVAL '2 hours')",
    )
    .execute(&pool)
    .await
    .expect("seed dispatch C");

    // Seed D: stale starting — should be reaped.
    sqlx::query(
        "INSERT INTO task_dispatches (task_id, org_id, status, updated_at)
         VALUES ('task-d', 'org-test', 'starting', NOW() - INTERVAL '2 hours')",
    )
    .execute(&pool)
    .await
    .expect("seed dispatch D");

    // Run the reaper with a 3600s TTL.
    let reaped = DispatchReaperWorker::tick(&pool, 3600).await.expect("tick should succeed");
    assert_eq!(reaped.dispatches_reaped, 2, "expected exactly 2 dispatches reaped (A and D)");

    // A must now be 'failed' with last_error = 'dispatch_timeout'.
    let (status_a, err_a): (String, Option<String>) =
        sqlx::query_as("SELECT status, last_error FROM task_dispatches WHERE task_id = 'task-a'")
            .fetch_one(&pool)
            .await
            .expect("fetch dispatch A");
    assert_eq!(status_a, "failed", "dispatch A should be failed");
    assert_eq!(err_a.as_deref(), Some("dispatch_timeout"), "dispatch A last_error should be dispatch_timeout");

    // B must still be 'queued'.
    let status_b: String = sqlx::query_scalar("SELECT status FROM task_dispatches WHERE task_id = 'task-b'")
        .fetch_one(&pool)
        .await
        .expect("fetch dispatch B");
    assert_eq!(status_b, "queued", "dispatch B should still be queued");

    // C must still be 'started'.
    let status_c: String = sqlx::query_scalar("SELECT status FROM task_dispatches WHERE task_id = 'task-c'")
        .fetch_one(&pool)
        .await
        .expect("fetch dispatch C");
    assert_eq!(status_c, "started", "dispatch C should still be started");

    // D must now be 'failed' with last_error = 'dispatch_timeout'.
    let (status_d, err_d): (String, Option<String>) =
        sqlx::query_as("SELECT status, last_error FROM task_dispatches WHERE task_id = 'task-d'")
            .fetch_one(&pool)
            .await
            .expect("fetch dispatch D");
    assert_eq!(status_d, "failed", "dispatch D should be failed");
    assert_eq!(err_d.as_deref(), Some("dispatch_timeout"), "dispatch D last_error should be dispatch_timeout");
}

/// Fix #5: A dispatch row already in `failed` must never be overwritten by a
/// reaper tick, even if its `updated_at` is past the TTL. This guards the
/// race-condition where a late-completing spawn might reset a reaper-set
/// failure verdict.
#[sqlx::test(migrations = "./migrations")]
async fn failed_dispatch_is_not_reaped(pool: sqlx::PgPool) {
    // Seed E: stale failed with a sentinel last_error.
    sqlx::query(
        "INSERT INTO task_dispatches (task_id, org_id, status, last_error, updated_at)
         VALUES ('task-e', 'org-test', 'failed', 'oom_killed', NOW() - INTERVAL '2 hours')",
    )
    .execute(&pool)
    .await
    .expect("seed dispatch E");

    let reaped = DispatchReaperWorker::tick(&pool, 3600).await.expect("tick should succeed");
    assert_eq!(reaped.dispatches_reaped, 0, "no dispatches should be reaped when only failed rows are present");

    // E must still be 'failed' with its original last_error sentinel.
    let (status_e, err_e): (String, Option<String>) =
        sqlx::query_as("SELECT status, last_error FROM task_dispatches WHERE task_id = 'task-e'")
            .fetch_one(&pool)
            .await
            .expect("fetch dispatch E");
    assert_eq!(status_e, "failed", "dispatch E should still be failed");
    assert_eq!(err_e.as_deref(), Some("oom_killed"), "dispatch E last_error must not be overwritten");
}

/// Fix #6: TTL boundary test. At TTL=3600 s (60 min):
/// - A row 59 minutes old must survive (not yet expired).
/// - A row 61 minutes old must be reaped (past TTL).
///
/// This pins the `<` direction of the timestamp predicate and verifies that
/// the `make_interval(secs => $1)` bind treats the value as seconds.
#[sqlx::test(migrations = "./migrations")]
async fn ttl_boundary_respected(pool: sqlx::PgPool) {
    // Seed F: 59 minutes old — must survive at TTL=3600 s.
    sqlx::query(
        "INSERT INTO task_dispatches (task_id, org_id, status, updated_at)
         VALUES ('task-f', 'org-boundary', 'queued', NOW() - INTERVAL '59 minutes')",
    )
    .execute(&pool)
    .await
    .expect("seed dispatch F");

    // Seed G: 61 minutes old — must be reaped at TTL=3600 s.
    sqlx::query(
        "INSERT INTO task_dispatches (task_id, org_id, status, updated_at)
         VALUES ('task-g', 'org-boundary', 'queued', NOW() - INTERVAL '61 minutes')",
    )
    .execute(&pool)
    .await
    .expect("seed dispatch G");

    let reaped = DispatchReaperWorker::tick(&pool, 3600).await.expect("tick should succeed");
    assert_eq!(reaped.dispatches_reaped, 1, "only the 61-minute-old dispatch should be reaped");

    // F must still be 'queued'.
    let status_f: String = sqlx::query_scalar("SELECT status FROM task_dispatches WHERE task_id = 'task-f'")
        .fetch_one(&pool)
        .await
        .expect("fetch dispatch F");
    assert_eq!(status_f, "queued", "dispatch F (59 min old) must survive TTL=3600");

    // G must now be 'failed'.
    let status_g: String = sqlx::query_scalar("SELECT status FROM task_dispatches WHERE task_id = 'task-g'")
        .fetch_one(&pool)
        .await
        .expect("fetch dispatch G");
    assert_eq!(status_g, "failed", "dispatch G (61 min old) must be reaped at TTL=3600");
}

/// Fix #7: Multi-org sweep. The reaper is deliberately global (not
/// tenant-scoped). Two stale queued rows from different org_ids must both be
/// reaped in a single tick.
#[sqlx::test(migrations = "./migrations")]
async fn multi_org_sweep(pool: sqlx::PgPool) {
    // Seed H: stale queued under org-alpha.
    sqlx::query(
        "INSERT INTO task_dispatches (task_id, org_id, status, updated_at)
         VALUES ('task-h', 'org-alpha', 'queued', NOW() - INTERVAL '2 hours')",
    )
    .execute(&pool)
    .await
    .expect("seed dispatch H");

    // Seed I: stale queued under org-beta.
    sqlx::query(
        "INSERT INTO task_dispatches (task_id, org_id, status, updated_at)
         VALUES ('task-i', 'org-beta', 'queued', NOW() - INTERVAL '2 hours')",
    )
    .execute(&pool)
    .await
    .expect("seed dispatch I");

    let reaped = DispatchReaperWorker::tick(&pool, 3600).await.expect("tick should succeed");
    assert_eq!(reaped.dispatches_reaped, 2, "both cross-org stale dispatches should be reaped in one pass");

    // H must be 'failed'.
    let status_h: String = sqlx::query_scalar("SELECT status FROM task_dispatches WHERE task_id = 'task-h'")
        .fetch_one(&pool)
        .await
        .expect("fetch dispatch H");
    assert_eq!(status_h, "failed", "dispatch H (org-alpha) should be reaped");

    // I must be 'failed'.
    let status_i: String = sqlx::query_scalar("SELECT status FROM task_dispatches WHERE task_id = 'task-i'")
        .fetch_one(&pool)
        .await
        .expect("fetch dispatch I");
    assert_eq!(status_i, "failed", "dispatch I (org-beta) should be reaped");
}

/// F051: the bounded sweep caps each statement at 1000 rows, so a stuck backlog
/// LARGER than one batch must still be fully drained in a single `tick()` — the
/// loop runs batches until a pass returns fewer than the limit. This fails if the
/// loop is removed (only the first 1000 would be reaped) while still proving the
/// statement is bounded (asserted structurally by the SQL-pin unit test).
#[sqlx::test(migrations = "./migrations")]
async fn tick_drains_backlog_larger_than_one_batch(pool: sqlx::PgPool) {
    // Seed 1001 stale queued dispatches — one more than the 1000-row batch cap.
    sqlx::query(
        "INSERT INTO task_dispatches (task_id, org_id, status, updated_at)
         SELECT 'task-batch-' || g, 'org-batch', 'queued', NOW() - INTERVAL '2 hours'
         FROM generate_series(1, 1001) AS g",
    )
    .execute(&pool)
    .await
    .expect("seed 1001 stale dispatches");

    let outcome = DispatchReaperWorker::tick(&pool, 3600).await.expect("tick should succeed");
    assert_eq!(outcome.dispatches_reaped, 1001, "one tick must drain the whole backlog across batches");

    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM task_dispatches WHERE org_id = 'org-batch' AND status <> 'failed'")
            .fetch_one(&pool)
            .await
            .expect("count remaining");
    assert_eq!(remaining, 0, "no stuck dispatch may be left behind after a single tick");
}

const LIFECYCLE_ORG: &str = "org-lifecycle";

async fn seed_dispatch_owner(pool: &PgPool) -> String {
    sqlx::query_scalar(
        "INSERT INTO participants (type, display_name, agent_session_id, org_id)
         VALUES ('agent', 'Dispatch Agent', 'owner-session', $1) RETURNING id::text",
    )
    .bind(LIFECYCLE_ORG)
    .fetch_one(pool)
    .await
    .expect("seed dispatch owner")
}

async fn seed_dispatch_case(pool: &PgPool, owner: &str, state: &str, status: &str, age: i32) -> (String, String) {
    let task: String = sqlx::query_scalar(
        "INSERT INTO tasks (title, state, created_by, assigned_to, org_id)
         VALUES ('Dispatch work', $1, $2::uuid, $2::uuid, $3) RETURNING id::text",
    )
    .bind(state)
    .bind(owner)
    .bind(LIFECYCLE_ORG)
    .fetch_one(pool)
    .await
    .expect("seed owning task");
    let dispatch = sqlx::query_scalar(
        "INSERT INTO task_dispatches (task_id, org_id, status, last_error, session_id, updated_at)
         VALUES ($1, $2, $3, CASE WHEN $3 = 'failed' THEN 'spawn_failed' END,
                 CASE WHEN $3 = 'started' THEN 'started-session' END, NOW() - make_interval(mins => $4))
         RETURNING id::text",
    )
    .bind(&task)
    .bind(LIFECYCLE_ORG)
    .bind(status)
    .bind(age)
    .fetch_one(pool)
    .await
    .expect("seed dispatch case");
    (task, dispatch)
}

async fn lifecycle_snapshot(pool: &PgPool) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT row_to_json(t)::text, row_to_json(d)::text
         FROM tasks t JOIN task_dispatches d ON t.id::text = d.task_id AND t.org_id = d.org_id
         WHERE t.org_id = $1 ORDER BY t.id",
    )
    .bind(LIFECYCLE_ORG)
    .fetch_all(pool)
    .await
    .expect("read all task and dispatch fields")
}

#[sqlx::test(migrations = "./migrations")]
async fn prop_state_machine_dispatch_timeout_reconciles_only_assigned_tasks(pool: PgPool) {
    let owner = seed_dispatch_owner(&pool).await;
    let store = PgTaskStore::new(pool.clone());
    let mut cases = Vec::new();
    for status in ["queued", "starting", "started", "failed"] {
        for age in [59, 61] {
            for task_state in ["assigned", "working"] {
                let (task, _) = seed_dispatch_case(&pool, &owner, task_state, status, age).await;
                cases.push((status, age, task_state, task));
            }
        }
    }

    let outcome = DispatchReaperWorker::tick(&pool, 3600).await.expect("reap dispatches");
    assert_eq!(outcome.dispatches_reaped, 4);
    for (status, age, task_state, task) in cases {
        let scenario = (status, age, task_state);
        let reaped = matches!(status, "queued" | "starting") && age == 61;
        let reset = reaped && task_state == "assigned";
        let dispatch = store.get_dispatch(&task, LIFECYCLE_ORG).await.expect("load dispatch");
        let error = if reaped { Some("dispatch_timeout") } else { (status == "failed").then_some("spawn_failed") };
        assert_eq!(dispatch.status, if reaped { "failed" } else { status }, "{scenario:?}");
        assert_eq!(dispatch.last_error.as_deref(), error, "{scenario:?}");
        assert_eq!(dispatch.session_id.as_deref(), (status == "started").then_some("started-session"), "{scenario:?}");
        assert_eq!(dispatch.attempt, 1, "{scenario:?}");

        let (state, assigned_to, title, timestamp_changed): (String, String, String, bool) = sqlx::query_as(
            "SELECT state, assigned_to::text, title, updated_at > created_at FROM tasks WHERE id = $1::uuid",
        )
        .bind(&task)
        .fetch_one(&pool)
        .await
        .expect("load task");
        assert_eq!(state, if reset { "pending" } else { task_state }, "{scenario:?}");
        assert_eq!(
            (assigned_to, title, timestamp_changed),
            (owner.clone(), "Dispatch work".to_string(), reset),
            "{scenario:?}"
        );
    }
    assert_eq!(outcome.tasks_reconciled, 2);

    let snapshot = lifecycle_snapshot(&pool).await;
    let again = DispatchReaperWorker::tick(&pool, 3600).await.expect("repeat reap");
    assert_eq!((again.dispatches_reaped, again.tasks_reconciled), (0, 0));
    assert_eq!(lifecycle_snapshot(&pool).await, snapshot);
}

#[sqlx::test(migrations = "./migrations")]
async fn prop_state_machine_timed_out_dispatch_rejects_late_start(pool: PgPool) {
    let owner = seed_dispatch_owner(&pool).await;
    let store = PgTaskStore::new(pool.clone());
    let mut expired = Vec::new();
    for status in ["queued", "starting"] {
        for task_state in ["assigned", "working"] {
            expired.push(seed_dispatch_case(&pool, &owner, task_state, status, 61).await);
        }
    }
    let (fresh_task, fresh) = seed_dispatch_case(&pool, &owner, "assigned", "starting", 59).await;
    let outcome = DispatchReaperWorker::tick(&pool, 3600).await.expect("reap dispatches");
    assert_eq!(outcome.dispatches_reaped, 4);

    store
        .update_dispatch(&fresh, LIFECYCLE_ORG, "started", None, Some("fresh-session"))
        .await
        .expect("a fresh dispatch can still finish");
    let fresh = store.get_dispatch(&fresh_task, LIFECYCLE_ORG).await.expect("load fresh dispatch");
    assert_eq!((fresh.status.as_str(), fresh.session_id.as_deref()), ("started", Some("fresh-session")));

    let snapshot = lifecycle_snapshot(&pool).await;
    for (task, id) in expired {
        let result = store.update_dispatch(&id, LIFECYCLE_ORG, "started", None, Some("late-session")).await;
        assert!(matches!(result, Err(TaskError::NotFound)), "unexpected late start result: {result:?}");
        let dispatch = store.get_dispatch(&task, LIFECYCLE_ORG).await.expect("load expired dispatch");
        assert_eq!(
            (dispatch.status.as_str(), dispatch.last_error.as_deref(), dispatch.session_id.as_deref()),
            ("failed", Some("dispatch_timeout"), None)
        );
    }
    assert_eq!(lifecycle_snapshot(&pool).await, snapshot);
}
