//! Integration tests for the `/metrics` Prometheus scrape endpoint.
//!
//! #889/F005: the scrape is platform-admin only, verified against the LIVE
//! `users.is_admin` column — NOT the JWT `role` claim. A caller holding a
//! forged or stale `role=admin` token whose DB row is not a platform admin
//! must receive 403, closing the cross-tenant metrics-disclosure / recon
//! vector. An actual platform admin (`is_admin=true`) still gets the
//! Prometheus exposition.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
use uuid::Uuid;

use agentforge_api::test_support::{app_state_with_mock_provider, mint_test_jwt, test_app_with_mock_provider};

/// Seed an org (+ workspace) and a user with the given platform-admin flag.
async fn seed_user(pool: &PgPool, is_admin: bool) -> (Uuid, Uuid) {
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
    sqlx::query("INSERT INTO users (id, email, is_admin) VALUES ($1, $2, $3)")
        .bind(user_id)
        .bind(format!("u-{user_id}@example.com"))
        .bind(is_admin)
        .execute(pool)
        .await
        .expect("seed user");
    (org_id, user_id)
}

async fn metrics_status(app: &axum::Router, token: Option<&str>) -> (StatusCode, String) {
    let mut request = Request::builder().uri("/metrics");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let res = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// A caller whose JWT carries `role=admin` but whose DB row is NOT a platform
/// admin must be refused — the gate keys off `users.is_admin`, not the claim.
#[sqlx::test(migrations = "../db/migrations")]
async fn metrics_rejects_forged_admin_claim_when_db_not_admin(pool: PgPool) {
    let (org_id, user_id) = seed_user(&pool, false).await;
    let app = test_app_with_mock_provider(pool, "mock", "reply").await;

    // Forged / stale elevated claim: role=admin in the token, is_admin=false in DB.
    let token = mint_test_jwt(org_id, user_id, "admin");
    let (status, body) = metrics_status(&app, Some(&token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "forged admin claim must not scrape /metrics");
    assert!(!body.contains("agentforge_db_pool_connections"));
}

/// An ordinary member is likewise refused.
#[sqlx::test(migrations = "../db/migrations")]
async fn metrics_rejects_member(pool: PgPool) {
    let (org_id, user_id) = seed_user(&pool, false).await;
    let app = test_app_with_mock_provider(pool, "mock", "reply").await;

    let token = mint_test_jwt(org_id, user_id, "member");
    let (status, body) = metrics_status(&app, Some(&token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "member must not scrape /metrics");
    assert!(!body.contains("agentforge_db_pool_connections"));

    let (status, body) = metrics_status(&app, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "a request without a token must not scrape /metrics");
    assert!(!body.contains("agentforge_db_pool_connections"));
}

/// A real platform admin (`is_admin=true`) receives the Prometheus exposition.
#[sqlx::test(migrations = "../db/migrations")]
async fn metrics_allows_platform_admin(pool: PgPool) {
    agentforge_api::testing::emit_test_counter();
    let (org_id, user_id) = seed_user(&pool, true).await;
    let api_pool = PgPoolOptions::new()
        .min_connections(3)
        .max_connections(4)
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("open capped API pool");
    let mut state = app_state_with_mock_provider(pool, "mock", "reply").await;
    state.pool = api_pool.clone();
    let app = agentforge_api::router::create_router(state);
    let _lease = api_pool.acquire().await.expect("hold an API pool connection during the scrape");

    let token = mint_test_jwt(org_id, user_id, "admin");
    let (status, body) = metrics_status(&app, Some(&token)).await;
    assert_eq!(status, StatusCode::OK, "platform admin must scrape /metrics");
    assert!(body.contains("af_test_bootstrap_total"), "body should render the test counter");
    let has_line = |expected| body.lines().any(|line| line == expected);
    assert!(has_line("# TYPE agentforge_db_pool_connections gauge"));
    assert!(has_line("# TYPE agentforge_db_pool_connections_idle gauge"));
    assert!(has_line("# TYPE agentforge_db_pool_connections_max gauge"));
    assert!(has_line("agentforge_db_pool_connections 3"), "{body}");
    // The admin check's connection can still be returning to the pool at sample time.
    assert!(
        has_line("agentforge_db_pool_connections_idle 1") || has_line("agentforge_db_pool_connections_idle 2"),
        "{body}"
    );
    assert!(has_line("agentforge_db_pool_connections_max 4"), "{body}");
}
