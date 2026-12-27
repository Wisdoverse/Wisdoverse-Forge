//! Issue #37 follow-up — integration coverage for the `complete_task`
//! transactional boundary.
//!
//! MR !528 transactionalized `set_result_in_tx` + `unblock_children_of_in_tx`
//! but deferred the full rollback proof because the Rust DB harness was
//! thought missing. The `#[sqlx::test]` harness already ships (see
//! `nav_regression_e2e_test.rs`), so this file closes the gap:
//!
//! 1. **Atomic happy path** — both statements commit together; parent goes
//!    `working → completed`, child goes `blocked/waiting_dependency → queued`.
//! 2. **Atomic rollback** — if the caller rolls back mid-tx, NEITHER change
//!    persists. This is the invariant that `complete_task` relies on to
//!    convert "unblock failed" into a safe retry instead of a permanent
//!    orphan of waiting children.
//! 3. **Cross-tenant isolation** — a sibling org's parent+child is not
//!    touched by either the tx or the rollback path.
//!
//! Tests seed against the real SQL (`SET_RESULT_SQL` / `UNBLOCK_CHILDREN_SQL`)
//! via the `_in_tx` helpers, matching exactly what `OrchestrationService::
//! complete_task` runs in production.

use agentforge_api::repositories::orchestration::{OrchestrationTaskRepository, ParticipantRepository};
use agentforge_api::services::orchestration::OrchestrationService;
use agentforge_api::test_support::tenant_scope_for_ids;
use agentforge_core::{ErrorKind, TaskStatus, TenantScope};
use agentforge_jobs::DependencyReconcileWorker;
use sqlx::{PgPool, Postgres, Transaction};
use std::time::Duration;
use uuid::Uuid;

/// Seed one org + user + agent. The agent is required because
/// `orchestration_tasks.assigned_agent_id` FKs to `agents.id`.
async fn seed_org_with_agent(pool: &PgPool) -> (Uuid, Uuid, Uuid) {
    let org_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
        .bind(org_id)
        .bind(format!("Org {org_id}"))
        .bind(format!("org-{org_id}"))
        .execute(pool)
        .await
        .expect("seed org");
    sqlx::query("INSERT INTO workspaces (id, organization_id, name) VALUES ($1, $1, 'Default')")
        .bind(org_id)
        .execute(pool)
        .await
        .expect("seed workspace");
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
        .bind(user_id)
        .bind(format!("u-{user_id}@example.com"))
        .execute(pool)
        .await
        .expect("seed user");
    let agent_id = seed_agent(pool, org_id, user_id, "test-agent").await;
    (org_id, user_id, agent_id)
}

async fn seed_agent(pool: &PgPool, org_id: Uuid, user_id: Uuid, name: &str) -> Uuid {
    let agent_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agents (id, organization_id, workspace_id, user_id, name, status) VALUES ($1, $2, $2, $3, $4, 'idle')",
    )
    .bind(agent_id)
    .bind(org_id)
    .bind(user_id)
    .bind(name)
    .execute(pool)
    .await
    .expect("seed agent");
    agent_id
}

/// Seed a parent task in `working` status assigned to `agent_id`, plus a
/// child task in `blocked/waiting_dependency` on that parent. Returns
/// `(parent_id, child_id)`.
async fn seed_parent_and_child(pool: &PgPool, org_id: Uuid, user_id: Uuid, agent_id: Uuid) -> (Uuid, Uuid) {
    let parent_id = Uuid::new_v4();
    let child_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO orchestration_tasks
               (id, organization_id, title, status, created_by, assigned_agent_id, started_at)
           VALUES ($1, $2, 'parent', 'working', $3, $4, NOW())"#,
    )
    .bind(parent_id)
    .bind(org_id)
    .bind(user_id)
    .bind(agent_id)
    .execute(pool)
    .await
    .expect("seed parent");

    sqlx::query(
        r#"INSERT INTO orchestration_tasks
               (id, organization_id, title, status, created_by, parent_task_id, blocked_reason)
           VALUES ($1, $2, 'child', 'blocked', $3, $4, 'waiting_dependency')"#,
    )
    .bind(child_id)
    .bind(org_id)
    .bind(user_id)
    .bind(parent_id)
    .execute(pool)
    .await
    .expect("seed child");

    (parent_id, child_id)
}

async fn task_status(pool: &PgPool, task_id: Uuid) -> String {
    sqlx::query_scalar::<_, String>("SELECT status FROM orchestration_tasks WHERE id = $1")
        .bind(task_id)
        .fetch_one(pool)
        .await
        .expect("query task status")
}

async fn task_blocked_reason(pool: &PgPool, task_id: Uuid) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>("SELECT blocked_reason FROM orchestration_tasks WHERE id = $1")
        .bind(task_id)
        .fetch_one(pool)
        .await
        .expect("query blocked_reason")
}

fn scope_for(org_id: Uuid, user_id: Uuid) -> TenantScope {
    tenant_scope_for_ids(org_id, user_id)
}

// ---------------------------------------------------------------------------
// Happy path: tx commit flips parent + child together.
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../db/migrations")]
async fn complete_task_tx_commits_parent_and_children_atomically(pool: PgPool) {
    let (org_id, user_id, agent_id) = seed_org_with_agent(&pool).await;
    let (parent_id, child_id) = seed_parent_and_child(&pool, org_id, user_id, agent_id).await;
    let scope = scope_for(org_id, user_id);

    let mut tx = pool.begin().await.expect("begin tx");
    let updated_parent = OrchestrationTaskRepository::set_result_in_tx(
        &mut tx,
        &scope,
        parent_id,
        0,
        TaskStatus::Completed,
        serde_json::json!({"stdout": "ok"}),
    )
    .await
    .expect("set_result_in_tx");
    let unblocked = OrchestrationTaskRepository::unblock_children_of_in_tx(&mut tx, &scope, parent_id)
        .await
        .expect("unblock_children_of_in_tx");
    tx.commit().await.expect("commit");

    assert_eq!(updated_parent.status, "completed", "tx return: parent status");
    assert_eq!(unblocked.len(), 1, "expected the single child to be unblocked");
    assert_eq!(unblocked[0].id, child_id, "child id preserved in returning *");

    assert_eq!(task_status(&pool, parent_id).await, "completed", "parent persisted as completed");
    assert_eq!(task_status(&pool, child_id).await, "queued", "child persisted as queued");
    assert_eq!(task_blocked_reason(&pool, child_id).await, None, "child blocked_reason cleared");
}

#[sqlx::test(migrations = "../db/migrations")]
async fn prop_concurrency_timing_prerequisites_release_on_last_visible_completion(pool: PgPool) {
    for with_parent in [true, false] {
        for reverse_commit_order in [false, true] {
            for overlap in [false, true] {
                tokio::time::timeout(
                    Duration::from_secs(10),
                    assert_dependency_release(&pool, with_parent, reverse_commit_order, overlap),
                )
                .await
                .expect("prerequisite completion and reconciliation must finish");
            }
        }
    }
}

async fn finish_prerequisite(pool: &PgPool, scope: &TenantScope, id: Uuid) -> Transaction<'static, Postgres> {
    let mut tx = pool.begin().await.expect("begin prerequisite completion");
    OrchestrationTaskRepository::set_result_in_tx(
        &mut tx,
        scope,
        id,
        0,
        TaskStatus::Completed,
        serde_json::json!({ "ok": true }),
    )
    .await
    .expect("complete prerequisite");
    tx
}

async fn assert_dependency_release(pool: &PgPool, with_parent: bool, reverse_commit_order: bool, overlap: bool) {
    let (org_id, user_id, agent_id) = seed_org_with_agent(pool).await;
    let second_agent = seed_agent(pool, org_id, user_id, "second-test-agent").await;
    let first_id = Uuid::new_v4();
    let second_id = Uuid::new_v4();
    for (id, title, agent_id) in
        [(first_id, "first prerequisite", agent_id), (second_id, "second prerequisite", second_agent)]
    {
        sqlx::query(
            r#"INSERT INTO orchestration_tasks
                   (id, organization_id, title, status, created_by, assigned_agent_id, started_at)
               VALUES ($1, $2, $3, 'working', $4, $5, NOW())"#,
        )
        .bind(id)
        .bind(org_id)
        .bind(title)
        .bind(user_id)
        .bind(agent_id)
        .execute(pool)
        .await
        .expect("seed prerequisite");
    }
    let parent_id = with_parent.then_some(first_id);
    let dependency_ids = if with_parent { vec![second_id] } else { vec![first_id, second_id] };
    let dependency_params = serde_json::json!({ "dependency_ids": dependency_ids });
    let dependent_id = Uuid::new_v4();
    let approval_id = Uuid::new_v4();
    let canceled_id = Uuid::new_v4();
    for (id, status, reason, requires_approval) in [
        (dependent_id, "blocked", "waiting_dependency", false),
        (approval_id, "blocked", "waiting_approval", true),
        (canceled_id, "canceled", "waiting_dependency", false),
    ] {
        sqlx::query(
            r#"INSERT INTO orchestration_tasks
                   (id, organization_id, title, status, created_by, params, blocked_reason, requires_approval, parent_task_id)
               VALUES ($1, $2, 'dependent', $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(id)
        .bind(org_id)
        .bind(status)
        .bind(user_id)
        .bind(&dependency_params)
        .bind(reason)
        .bind(requires_approval)
        .bind(parent_id)
        .execute(pool)
        .await
        .expect("seed dependent");
    }
    let scope = scope_for(org_id, user_id);

    let repo = OrchestrationTaskRepository::new(pool.clone());
    let blocked = repo.find_by_id(&scope, dependent_id).await.expect("read initial dependency block");
    let assert_still_blocked = async || {
        let task = repo.find_by_id(&scope, dependent_id).await.expect("read committed dependent");
        assert_eq!(
            (task.status.as_str(), task.blocked_reason.as_deref(), task.row_version),
            ("blocked", Some("waiting_dependency"), blocked.row_version)
        );
    };
    let (first, last) = if reverse_commit_order { (second_id, first_id) } else { (first_id, second_id) };

    let mut first_tx = finish_prerequisite(pool, &scope, first).await;
    if overlap {
        let mut last_tx = finish_prerequisite(pool, &scope, last).await;
        for (tx, id) in [(&mut first_tx, first), (&mut last_tx, last)] {
            let released = OrchestrationTaskRepository::unblock_children_of_in_tx(tx, &scope, id)
                .await
                .expect("look for ready dependents before either commit");
            assert!(released.is_empty(), "another transaction's result is still uncommitted");
        }
        first_tx.commit().await.expect("commit first prerequisite");
        last_tx.commit().await.expect("commit last prerequisite");
        assert_still_blocked().await;
        assert_eq!(DependencyReconcileWorker::tick(pool).await.expect("reconcile committed completions"), 1);
    } else {
        let released = OrchestrationTaskRepository::unblock_children_of_in_tx(&mut first_tx, &scope, first)
            .await
            .expect("look for ready dependents after the first completion");
        assert!(released.is_empty(), "one unfinished prerequisite must retain the block");
        first_tx.commit().await.expect("commit first prerequisite");
        assert_eq!(DependencyReconcileWorker::tick(pool).await.expect("reconcile after only one completion"), 0);
        assert_still_blocked().await;

        let mut last_tx = finish_prerequisite(pool, &scope, last).await;
        let released = OrchestrationTaskRepository::unblock_children_of_in_tx(&mut last_tx, &scope, last)
            .await
            .expect("release eligible dependents before rollback");
        assert_eq!(released.iter().map(|task| task.id).collect::<Vec<_>>(), vec![dependent_id]);
        assert_still_blocked().await;
        assert_eq!(task_status(pool, last).await, "working");
        last_tx.rollback().await.expect("roll back last completion");
        assert_still_blocked().await;
        assert_eq!(task_status(pool, last).await, "working");

        let mut retry = finish_prerequisite(pool, &scope, last).await;
        let released = OrchestrationTaskRepository::unblock_children_of_in_tx(&mut retry, &scope, last)
            .await
            .expect("release eligible dependents on retry");
        assert_eq!(released.iter().map(|task| task.id).collect::<Vec<_>>(), vec![dependent_id]);
        retry.commit().await.expect("commit last prerequisite on retry");
        assert_eq!(DependencyReconcileWorker::tick(pool).await.expect("reconcile successful retry"), 0);
    }
    assert_eq!(task_status(pool, first).await, "completed");
    assert_eq!(task_status(pool, last).await, "completed");
    let queued = repo.find_by_id(&scope, dependent_id).await.expect("read queued dependent");
    assert_eq!(queued.status, "queued");
    assert_eq!(queued.blocked_reason, None);
    assert_eq!(queued.row_version, blocked.row_version + 1);

    let mut replay = pool.begin().await.expect("begin release replay");
    for id in [first_id, second_id] {
        let rows = OrchestrationTaskRepository::unblock_children_of_in_tx(&mut replay, &scope, id)
            .await
            .expect("replay release");
        assert!(rows.is_empty());
    }
    replay.commit().await.expect("commit release replay");
    assert_eq!(DependencyReconcileWorker::tick(pool).await.expect("replay reconcile pass"), 0);
    let replayed = repo.find_by_id(&scope, dependent_id).await.expect("read dependent after replay");
    assert_eq!(replayed.status, "queued");
    assert_eq!(replayed.row_version, queued.row_version);

    assert_eq!(task_status(pool, approval_id).await, "blocked");
    assert_eq!(task_blocked_reason(pool, approval_id).await.as_deref(), Some("waiting_approval"));
    assert_eq!(task_status(pool, canceled_id).await, "canceled");
}

#[sqlx::test(migrations = "../db/migrations")]
async fn completion_and_cancel_are_mutually_terminal(pool: PgPool) {
    let (org_id, user_id, agent_id) = seed_org_with_agent(&pool).await;
    let canceled_id = Uuid::new_v4();
    let completed_id = Uuid::new_v4();
    for id in [canceled_id, completed_id] {
        sqlx::query(
            r#"INSERT INTO orchestration_tasks
                   (id, organization_id, title, status, blocked_reason, created_by, assigned_agent_id, started_at)
               VALUES ($1, $2, 'terminal race', 'blocked', 'waiting_verification', $3, $4, NOW())"#,
        )
        .bind(id)
        .bind(org_id)
        .bind(user_id)
        .bind(agent_id)
        .execute(&pool)
        .await
        .expect("seed verification-blocked task");
    }
    let scope = scope_for(org_id, user_id);
    let repo = OrchestrationTaskRepository::new(pool.clone());

    let canceled = repo.cancel(&scope, canceled_id).await.expect("cancel verification-blocked task");
    let mut tx = pool.begin().await.expect("begin late completion");
    let completion = OrchestrationTaskRepository::set_result_in_tx(
        &mut tx,
        &scope,
        canceled_id,
        canceled.row_version,
        TaskStatus::Completed,
        serde_json::json!({ "late": true }),
    )
    .await;
    tx.rollback().await.expect("rollback late completion");
    assert!(
        matches!(completion.map_err(|err| err.kind), Err(ErrorKind::Conflict(_))),
        "completion must not overwrite a committed cancel"
    );

    let mut tx = pool.begin().await.expect("begin completion");
    OrchestrationTaskRepository::set_result_in_tx(
        &mut tx,
        &scope,
        completed_id,
        0,
        TaskStatus::Completed,
        serde_json::json!({ "ok": true }),
    )
    .await
    .expect("complete verification-blocked task");
    tx.commit().await.expect("commit completion");
    let cancel = repo.cancel(&scope, completed_id).await;
    assert!(
        matches!(cancel.map_err(|err| err.kind), Err(ErrorKind::Conflict(_))),
        "cancel must not overwrite completion"
    );

    assert_eq!(task_status(&pool, canceled_id).await, "canceled");
    assert_eq!(task_status(&pool, completed_id).await, "completed");
}

#[sqlx::test(migrations = "../db/migrations")]
async fn cancel_refuses_working_and_failed_tasks_without_changing_them(pool: PgPool) {
    let (org_id, user_id, agent_id) = seed_org_with_agent(&pool).await;
    let scope = scope_for(org_id, user_id);
    let repo = OrchestrationTaskRepository::new(pool.clone());
    for (status, last_assignment_id) in
        [("working", Some(Uuid::now_v7())), ("working", None), ("failed", None), ("completed", None)]
    {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO orchestration_tasks
                   (id, organization_id, title, status, created_by, assigned_agent_id, last_assignment_id, started_at)
               VALUES ($1, $2, 'not cancelable', $3, $4, $5, $6, NOW())"#,
        )
        .bind(id)
        .bind(org_id)
        .bind(status)
        .bind(user_id)
        .bind(agent_id)
        .bind(last_assignment_id)
        .execute(&pool)
        .await
        .expect("seed task");
        let before = repo.find_by_id(&scope, id).await.expect("read task");

        let mut tx = pool.begin().await.expect("begin cancel");
        let result = OrchestrationTaskRepository::cancel_in_tx(&mut tx, &scope, id, before.row_version).await;
        tx.commit().await.expect("commit refused cancel");

        assert!(
            matches!(result.map_err(|err| err.kind), Err(ErrorKind::Conflict(_))),
            "{status} with delivery {last_assignment_id:?} must be a cancel conflict"
        );
        let after = repo.find_by_id(&scope, id).await.expect("reread task");
        assert_eq!(
            (after.status.as_str(), after.row_version, after.canceled_at),
            (status, before.row_version, None),
            "a refused cancel changes nothing"
        );
    }
}

#[sqlx::test(migrations = "../db/migrations")]
async fn cancel_accepts_valid_current_rows_and_rejects_stale_or_foreign_rows(pool: PgPool) {
    let (org_id, user_id, _) = seed_org_with_agent(&pool).await;
    let (other_org_id, other_user_id, _) = seed_org_with_agent(&pool).await;
    let scope = scope_for(org_id, user_id);
    let other_scope = scope_for(other_org_id, other_user_id);
    let repo = OrchestrationTaskRepository::new(pool.clone());
    for status in ["backlog", "queued", "blocked", "canceled"] {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO orchestration_tasks (id, organization_id, title, status, created_by) VALUES ($1, $2, 'cancelable', $3, $4)")
            .bind(id)
            .bind(org_id)
            .bind(status)
            .bind(user_id)
            .execute(&pool)
            .await
            .expect("seed task");
        let before = repo.find_by_id(&scope, id).await.expect("read task");
        let mut tx = pool.begin().await.expect("begin cancel");
        for (scope, row_version) in [(&scope, before.row_version + 1), (&other_scope, before.row_version)] {
            let error = OrchestrationTaskRepository::cancel_in_tx(&mut tx, scope, id, row_version)
                .await
                .expect_err("stale and foreign rows must not be canceled");
            assert!(matches!(error.kind, ErrorKind::Conflict(_)));
        }
        tx.commit().await.expect("commit refused writes");
        let unchanged = repo.find_by_id(&scope, id).await.expect("reread unchanged task");
        assert_eq!(
            (unchanged.status.as_str(), unchanged.row_version, unchanged.canceled_at),
            (status, before.row_version, None)
        );
        let canceled = repo.cancel(&scope, id).await.expect("cancel current scoped task");
        assert_eq!(canceled.status, "canceled");
        assert!(canceled.canceled_at.is_some());
        assert_eq!(canceled.row_version, before.row_version + 1);
    }
}

// ---------------------------------------------------------------------------
// Rollback: if the caller rolls back, NEITHER change persists. This is the
// invariant that converts an unblock failure from "permanent orphan" into
// "safe retry". Without this guarantee, `complete_task`'s transactional
// contract is a lie.
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../db/migrations")]
async fn complete_task_tx_rollback_leaves_parent_and_children_untouched(pool: PgPool) {
    let (org_id, user_id, agent_id) = seed_org_with_agent(&pool).await;
    let (parent_id, child_id) = seed_parent_and_child(&pool, org_id, user_id, agent_id).await;
    let scope = scope_for(org_id, user_id);

    let mut tx = pool.begin().await.expect("begin tx");
    OrchestrationTaskRepository::set_result_in_tx(
        &mut tx,
        &scope,
        parent_id,
        0,
        TaskStatus::Completed,
        serde_json::json!({"stdout": "ok"}),
    )
    .await
    .expect("set_result_in_tx inside tx");
    OrchestrationTaskRepository::unblock_children_of_in_tx(&mut tx, &scope, parent_id)
        .await
        .expect("unblock_children_of_in_tx inside tx");
    tx.rollback().await.expect("rollback");

    assert_eq!(
        task_status(&pool, parent_id).await,
        "working",
        "rollback must restore parent to working — otherwise complete_task cannot safely retry"
    );
    assert_eq!(task_status(&pool, child_id).await, "blocked", "rollback must leave child blocked");
    assert_eq!(
        task_blocked_reason(&pool, child_id).await.as_deref(),
        Some("waiting_dependency"),
        "rollback must preserve child blocked_reason"
    );
}

// ---------------------------------------------------------------------------
// Cross-tenant: org A's tx must not touch org B's parent+child.
// UNBLOCK_CHILDREN_SQL's tenant guard is the load-bearing invariant here;
// pinning this test means a future "simplification" that drops the
// `organization_id = $1` predicate shows up as a cross-org regression.
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../db/migrations")]
async fn complete_task_tx_does_not_leak_across_tenants(pool: PgPool) {
    let (org_a, user_a, agent_a) = seed_org_with_agent(&pool).await;
    let (parent_a, child_a) = seed_parent_and_child(&pool, org_a, user_a, agent_a).await;

    let (org_b, user_b, agent_b) = seed_org_with_agent(&pool).await;
    let (parent_b, child_b) = seed_parent_and_child(&pool, org_b, user_b, agent_b).await;

    let scope_a = scope_for(org_a, user_a);

    let mut tx = pool.begin().await.expect("begin tx");
    OrchestrationTaskRepository::set_result_in_tx(
        &mut tx,
        &scope_a,
        parent_a,
        0,
        TaskStatus::Completed,
        serde_json::json!({"ok": true}),
    )
    .await
    .expect("set_result_in_tx");
    let unblocked = OrchestrationTaskRepository::unblock_children_of_in_tx(&mut tx, &scope_a, parent_a)
        .await
        .expect("unblock_children_of_in_tx");
    tx.commit().await.expect("commit");

    assert_eq!(unblocked.len(), 1, "org A unblocked its own one child only");
    assert_eq!(unblocked[0].id, child_a);

    assert_eq!(task_status(&pool, parent_a).await, "completed", "org A parent committed");
    assert_eq!(task_status(&pool, child_a).await, "queued", "org A child unblocked");

    assert_eq!(task_status(&pool, parent_b).await, "working", "org B parent untouched");
    assert_eq!(task_status(&pool, child_b).await, "blocked", "org B child untouched");
    assert_eq!(
        task_blocked_reason(&pool, child_b).await.as_deref(),
        Some("waiting_dependency"),
        "org B child reason preserved"
    );

    // Also probe the reverse: try to set_result on org B's parent with
    // org A's scope. The tenant clause must reject it as NotFound, not
    // cross-tenant write.
    let mut tx = pool.begin().await.expect("begin tx");
    let cross = OrchestrationTaskRepository::set_result_in_tx(
        &mut tx,
        &scope_a,
        parent_b,
        0,
        TaskStatus::Completed,
        serde_json::json!({"stolen": true}),
    )
    .await;
    tx.rollback().await.expect("rollback");
    assert!(cross.is_err(), "scope A must not be able to terminate org B's task — got {cross:?}");
    assert_eq!(task_status(&pool, parent_b).await, "working", "org B parent still working");
}

// ---------------------------------------------------------------------------
// Self-fix PR job enqueue: completing a self_fix task must enqueue exactly one
// `self_fix_pr` job inside the same transaction. Non-self_fix tasks must not
// enqueue anything.
// ---------------------------------------------------------------------------

/// Seed org + agent + a `working` task with `self_fix = $self_fix`.
/// Returns `(OrchestrationService, TenantScope, task_id)`.
async fn seed_self_fix_task(pool: &PgPool, self_fix: bool) -> (OrchestrationService, TenantScope, Uuid) {
    let (org_id, user_id, agent_id) = seed_org_with_agent(pool).await;
    let task_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO orchestration_tasks
               (id, organization_id, title, status, created_by, assigned_agent_id, self_fix, started_at)
           VALUES ($1, $2, 't', 'working', $3, $4, $5, NOW())"#,
    )
    .bind(task_id)
    .bind(org_id)
    .bind(user_id)
    .bind(agent_id)
    .bind(self_fix)
    .execute(pool)
    .await
    .expect("seed self_fix task");

    let svc = OrchestrationService::new(
        OrchestrationTaskRepository::new(pool.clone()),
        ParticipantRepository::new(pool.clone()),
    );
    let scope = tenant_scope_for_ids(org_id, user_id);
    (svc, scope, task_id)
}

#[sqlx::test(migrations = "../db/migrations")]
async fn completing_self_fix_task_enqueues_one_pr_job(pool: PgPool) {
    let (svc, scope, task_id) = seed_self_fix_task(&pool, true).await;
    svc.complete_task(&scope, task_id, serde_json::json!({"ok": true})).await.unwrap();

    let job = agentforge_jobs::queue::dequeue(&pool, agentforge_core::SELF_FIX_PR_QUEUE, "t").await.unwrap();
    let job = job.expect("a self_fix_pr job must be enqueued");
    let payload: agentforge_core::SelfFixPrJob = serde_json::from_value(job.payload).unwrap();
    assert_eq!(payload.task_id, task_id);
    assert!(
        agentforge_jobs::queue::dequeue(&pool, agentforge_core::SELF_FIX_PR_QUEUE, "t2").await.unwrap().is_none(),
        "exactly one job"
    );
}

#[sqlx::test(migrations = "../db/migrations")]
async fn completing_non_self_fix_task_enqueues_nothing(pool: PgPool) {
    let (svc, scope, task_id) = seed_self_fix_task(&pool, false).await;
    svc.complete_task(&scope, task_id, serde_json::json!({"ok": true})).await.unwrap();

    let job = agentforge_jobs::queue::dequeue(&pool, agentforge_core::SELF_FIX_PR_QUEUE, "t").await.unwrap();
    assert!(job.is_none(), "non-self_fix completion must not enqueue a PR job");
}
