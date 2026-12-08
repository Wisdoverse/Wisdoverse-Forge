//! #1430: a malformed body on the production license POST routes gets one
//! fixed error and never echoes the body, which can carry a license key.
//!
//! Uses the full router because building an `AppState` needs a database (the
//! runtime capability registry is loaded from it); the body is rejected before
//! any license query runs.

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use agentforge_api::test_support::{mint_test_jwt, test_app_with_mock_provider};

const MARKER: &str = "LIC-MARKER-7f3a9c";

async fn seed_member(pool: &PgPool) -> (Uuid, Uuid) {
    let (org, user) = (Uuid::new_v4(), Uuid::new_v4());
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
    sqlx::query("INSERT INTO organization_members (organization_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(org)
        .bind(user)
        .execute(pool)
        .await
        .expect("seed membership");
    (org, user)
}

#[sqlx::test(migrations = "../db/migrations")]
async fn malformed_license_bodies_get_a_fixed_error_on_both_routes(pool: PgPool) {
    let (org, user) = seed_member(&pool).await;
    let jwt = mint_test_jwt(org, user, "member");
    let app = test_app_with_mock_provider(pool, "mock", "ok").await;
    let expected = json!({
        "ok": false,
        "error": {
            "code": "VALIDATION_ERROR",
            "message": "validation error: request body must be a JSON object with a license_key string",
        },
    });

    for route in ["/api/v1/licenses/validate", "/api/v1/licenses/activate"] {
        // A key sent as a bare JSON string, and an unterminated object.
        for body in [format!("\"{MARKER}\""), format!("{{\"license_key\": \"{MARKER}\"")] {
            let request = Request::builder()
                .method("POST")
                .uri(route)
                .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .expect("request");
            let response = app.clone().oneshot(request).await.expect("response");
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 64 * 1024).await.expect("response body");
            // Fixed messages only: a failure must not print the response, which
            // is exactly what could carry the key.
            assert!(!String::from_utf8_lossy(&bytes).contains(MARKER), "{route}: the response echoes the request body");
            assert!(status == StatusCode::BAD_REQUEST, "{route}: a malformed body must get HTTP 400");
            assert!(
                serde_json::from_slice::<Value>(&bytes).is_ok_and(|value| value == expected),
                "{route}: a malformed body must get the fixed validation error envelope"
            );
        }
    }
}
