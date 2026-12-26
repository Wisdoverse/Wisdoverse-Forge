use chrono::Utc;
use sqlx::PgPool;

use agentforge_orchestrator::audit::{AuditAction, AuditLog, PgAuditStore, Store};

/// Pins the audit_logs CHECK (actor_type IN ('human','agent','system')).
///
/// Prior to the fix, `record_audit` helpers set `actor_type = "user"`, which
/// violated the CHECK and caused every human-actor audit insert to fail — making
/// workflow-signal audits (#797) silently drop and review-verdict routes (#842)
/// return 500.  This test proves that `"human"` satisfies both the schema CHECK
/// and the `WorkflowReviewApprove` action path.
#[sqlx::test(migrations = "./migrations")]
async fn human_actor_type_satisfies_check_constraint(pool: PgPool) {
    let store = PgAuditStore::new(pool);

    let result = store
        .create(&mut AuditLog {
            id: String::new(),
            action: AuditAction::WorkflowReviewApprove,
            actor_id: "user-abc123".to_string(),
            actor_type: "human".to_string(),
            resource: "workflow".to_string(),
            resource_id: Some("wf-contract-test".to_string()),
            org_id: "org-contract-test".to_string(),
            changes: None,
            ip_address: None,
            user_agent: None,
            created_at: Utc::now(),
        })
        .await;

    assert!(result.is_ok(), "human actor_type must satisfy the audit_logs CHECK: {result:?}");
}

async fn request(
    app: &axum::Router,
    method: &str,
    path: &str,
    user: &str,
    body: serde_json::Value,
) -> (axum::http::StatusCode, serde_json::Value) {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("Authorization", "Bearer secret-token")
                .header("X-Org-ID", "org-test")
                .header("X-User-ID", user)
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn actor_types(pool: &PgPool, action: &str, resource: &str, id: &str, user: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT actor_type FROM audit_logs WHERE org_id = 'org-test' AND action = $1 AND resource = $2 AND resource_id = $3 AND actor_id = $4",
    )
    .bind(action).bind(resource).bind(id).bind(user).fetch_all(pool).await.unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn prop_migration_schema_http_review_decisions_persist_human_audits(pool: PgPool) {
    use agentforge_orchestrator::state::AppState;
    use axum::http::StatusCode;
    use serde_json::json;
    use std::sync::Arc;

    let mut state = AppState::test_review_internal_token("secret-token", "org-test", "owner-user");
    state.audit_store = Some(Arc::new(PgAuditStore::new(pool.clone())));
    let app = state.router();
    let (status, task) = request(&app, "POST", "/api/v1/tasks", "owner-user", json!({"title":"Review audit"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, review) = request(
        &app,
        "POST",
        "/api/v1/reviews",
        "owner-user",
        json!({"taskId":task["task"]["id"],"sessionId":"review-audit-session"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let review_id = review["review"]["id"].as_str().unwrap();
    let (verdict_status, _) =
        request(&app, "POST", &format!("/api/v1/reviews/{review_id}/approve"), "reviewer-user", json!(null)).await;
    let verdict_audit = actor_types(&pool, "review.approve", "review", review_id, "reviewer-user").await;

    let mut state = AppState::test_workflow_internal_token("secret-token", "org-test", "flow-owner");
    state.audit_store = Some(Arc::new(PgAuditStore::new(pool.clone())));
    let app = state.router();
    let (status, flow) = request(
        &app,
        "POST",
        "/api/v1/workflows",
        "flow-owner",
        json!({"name":"Signal audit","nodes":[{"name":"review","type":"human_review"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let workflow_id = flow["workflow"]["id"].as_str().unwrap();
    let (status, _) =
        request(&app, "POST", &format!("/api/v1/workflows/{workflow_id}/run"), "flow-owner", json!(null)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (signal_status, _) = request(
        &app,
        "POST",
        &format!("/api/v1/workflows/{workflow_id}/signal"),
        "signal-reviewer",
        json!({"nodeId":flow["nodes"][0]["id"],"decision":"approve"}),
    )
    .await;
    let signal_audit = actor_types(&pool, "workflow.review.approve", "workflow", workflow_id, "signal-reviewer").await;

    assert_eq!(
        (verdict_status, verdict_audit, signal_status, signal_audit),
        (StatusCode::OK, vec![String::from("human")], StatusCode::OK, vec![String::from("human")])
    );
}
