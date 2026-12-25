#![cfg(test)]

use super::*;
use crate::test_support::tenant_scope_for_ids;
use axum::http::StatusCode;
use axum::response::IntoResponse;

fn admitted_statuses(sql: &str) -> &str {
    sql.split("status IN (").nth(1).and_then(|rest| rest.split(')').next()).expect("status list")
}

#[test]
fn cancel_sql_admits_exactly_the_table_moves() {
    for status in TaskStatus::ALL {
        assert_eq!(
            admitted_statuses(CANCEL_TASK_SQL).contains(&format!("'{status}'")),
            status.can_move_to(TaskStatus::Canceled),
            "cancel from {status}"
        );
    }
}

#[test]
fn assign_sql_admits_exactly_the_table_moves() {
    for status in TaskStatus::ALL {
        assert_eq!(
            admitted_statuses(ASSIGN_TASK_SQL).contains(&format!("'{status}'")),
            status.can_move_to(TaskStatus::Working),
            "assign from {status}"
        );
    }
}

fn error_status<T: std::fmt::Debug>(result: AppResult<T>) -> StatusCode {
    result.expect_err("the write must be refused").into_response().status()
}

struct Fixture {
    org_id: Uuid,
    user_id: Uuid,
    agent_id: Uuid,
}

async fn seed_fixture(pool: &PgPool) -> Fixture {
    let user_id = sqlx::query_scalar("INSERT INTO users (email) VALUES ('dev@example.com') RETURNING id")
        .fetch_one(pool)
        .await
        .expect("seed user");
    seed_fixture_for_user(pool, user_id).await
}

async fn seed_fixture_for_user(pool: &PgPool, user_id: Uuid) -> Fixture {
    let fixture = Fixture { org_id: Uuid::new_v4(), user_id, agent_id: Uuid::new_v4() };
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, 'Status Org', $2)")
        .bind(fixture.org_id)
        .bind(format!("status-{}", fixture.org_id))
        .execute(pool)
        .await
        .expect("seed org");
    sqlx::query("INSERT INTO workspaces (id, organization_id, name) VALUES ($1, $1, 'Default')")
        .bind(fixture.org_id)
        .execute(pool)
        .await
        .expect("seed workspace");
    sqlx::query(
        "INSERT INTO agents (id, organization_id, workspace_id, user_id, name, status) \
         VALUES ($1, $2, $2, $3, 'status-agent', 'idle')",
    )
    .bind(fixture.agent_id)
    .bind(fixture.org_id)
    .bind(fixture.user_id)
    .execute(pool)
    .await
    .expect("seed agent");
    fixture
}

async fn seed_task(pool: &PgPool, fixture: &Fixture, status: &str, blocked_reason: Option<&str>) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO orchestration_tasks (id, organization_id, title, status, blocked_reason, created_by) \
         VALUES ($1, $2, 'status write', $3, $4, $5)",
    )
    .bind(id)
    .bind(fixture.org_id)
    .bind(status)
    .bind(blocked_reason)
    .bind(fixture.user_id)
    .execute(pool)
    .await
    .expect("seed task");
    id
}

#[sqlx::test(migrations = "../db/migrations")]
async fn assignment_starts_only_from_queued_or_blocked(pool: PgPool) {
    let fixture = seed_fixture(&pool).await;
    let scope = tenant_scope_for_ids(fixture.org_id, fixture.user_id);
    let repo = OrchestrationTaskRepository::new(pool.clone());
    let assign = async |id| {
        let mut tx = pool.begin().await.expect("begin assignment");
        let result = OrchestrationTaskRepository::assign_agent_in_tx(
            &mut tx,
            &scope,
            id,
            AgentId::from(fixture.agent_id),
            Uuid::now_v7(),
            900,
        )
        .await;
        tx.commit().await.expect("commit assignment");
        result
    };

    for status in ["backlog", "completed", "failed", "canceled", "working"] {
        let id = seed_task(&pool, &fixture, status, None).await;
        let before = repo.find_by_id(&scope, id).await.expect("read");
        let result = assign(id).await;
        assert_eq!(error_status(result), StatusCode::CONFLICT, "{status} must not be assigned");
        let after = repo.find_by_id(&scope, id).await.expect("reread");
        assert_eq!(
            (after.status, after.row_version, after.assigned_agent_id, after.last_assignment_id),
            (before.status, before.row_version, None, None),
            "a refused assignment changes nothing"
        );
    }

    for (status, reason) in [("queued", None), ("blocked", Some("waiting_agent"))] {
        let id = seed_task(&pool, &fixture, status, reason).await;
        let task = assign(id).await.expect("assignable task");
        assert_eq!((task.status.as_str(), task.blocked_reason), ("working", None), "{status} is assignable");
        assert_eq!(task.assigned_agent_id, Some(AgentId::from(fixture.agent_id)));
    }

    let missing = assign(Uuid::new_v4()).await;
    assert_eq!(error_status(missing), StatusCode::NOT_FOUND, "a missing task is not found");

    let foreign = seed_fixture_for_user(&pool, fixture.user_id).await;
    let foreign_task = seed_task(&pool, &foreign, "queued", None).await;
    assert_eq!(error_status(assign(foreign_task).await), StatusCode::NOT_FOUND, "a foreign task is not found");
    let foreign_scope = tenant_scope_for_ids(foreign.org_id, foreign.user_id);
    let unchanged = repo.find_by_id(&foreign_scope, foreign_task).await.expect("read foreign task");
    assert_eq!(
        (unchanged.status.as_str(), unchanged.assigned_agent_id, unchanged.last_assignment_id),
        ("queued", None, None)
    );
}
