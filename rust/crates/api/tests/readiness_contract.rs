use std::time::Duration;

use agentforge_api::{create_router, test_support::app_state_with_mock_provider};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use serde_json::Value;
use sqlx::{PgPool, postgres::PgPoolOptions};
use tower::ServiceExt;

async fn probe(app: &Router, path: &str) -> (StatusCode, Value) {
    let response = app.clone().oneshot(Request::builder().uri(path).body(Body::empty()).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, 4096).await.unwrap();
    (parts.status, serde_json::from_slice(&body).unwrap())
}

#[sqlx::test(migrations = "../db/migrations")]
async fn prop_concurrency_timing_readiness_is_bounded_when_database_pool_stalls(pool: PgPool) {
    let mut state = app_state_with_mock_provider(pool.clone(), "mock", "unused").await;
    let constrained_pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(30))
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    state.pool = constrained_pool.clone();
    let app = create_router(state);
    assert_eq!(probe(&app, "/api/health").await.0, StatusCode::OK);

    let held = constrained_pool.acquire().await.unwrap();
    assert_eq!(probe(&app, "/health").await.0, StatusCode::OK);
    let (status, body) = tokio::time::timeout(Duration::from_secs(4), probe(&app, "/api/health"))
        .await
        .expect("readiness must respond before the default five-second Compose probe timeout");
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["status"], "degraded");
    assert_eq!(body["checks"]["database"], false);

    drop(held);
    let (status, body) = probe(&app, "/api/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["checks"]["database"], true);
}
