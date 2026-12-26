//! #1313: endpoints without a real implementation must not report success.
//! They stay behind auth and return the standard error envelope with 501.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt;

use agentforge_api::test_support::{seed_provider_agent, test_app_with_mock_provider};

async fn call(app: &axum::Router, method: &str, uri: &str, jwt: Option<&str>) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(jwt) = jwt {
        builder = builder.header("authorization", format!("Bearer {jwt}"));
    }
    let response = app.clone().oneshot(builder.body(Body::empty()).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[sqlx::test(migrations = "../db/migrations")]
async fn stub_routes_return_not_implemented_behind_auth(pool: PgPool) {
    let seed = seed_provider_agent(&pool, "openai", "gpt-5.5").await;
    let app = test_app_with_mock_provider(pool.clone(), "openai", "unused").await;

    let agent_git = format!("/api/v1/agents/{}/git", seed.agent_id);
    for (method, uri) in [("POST", "/api/v1/voice/transcribe"), ("GET", agent_git.as_str())] {
        let (status, _) = call(&app, method, uri, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri} must require auth");

        let (status, body) = call(&app, method, uri, Some(&seed.jwt)).await;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{method} {uri}");
        assert_eq!(body["ok"], false, "{method} {uri} must not report success");
        assert_eq!(body["error"]["code"], "NOT_IMPLEMENTED", "{method} {uri}");
    }
}

#[sqlx::test(migrations = "../db/migrations")]
async fn prop_error_classification_deprecated_stubs_return_501_with_guidance(pool: PgPool) {
    let seed = seed_provider_agent(&pool, "openai", "gpt-5.5").await;
    let app = test_app_with_mock_provider(pool, "openai", "unused").await;
    let agent_git = format!("/api/v1/agents/{}/git", seed.agent_id);
    let voice = (
        "POST",
        "/api/v1/voice/transcribe",
        "not implemented: voice transcription is not available in this release; no audio was processed",
    );
    let git = (
        "GET",
        agent_git.as_str(),
        "not implemented: agent git status is not available in this release; open the agent terminal and run `git status`",
    );

    for (method, uri, guidance) in [voice, git, git, voice] {
        let (status, body) = call(&app, method, uri, Some(&seed.jwt)).await;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{method} {uri}");
        assert_eq!(
            body,
            serde_json::json!({
                "ok": false,
                "error": { "code": "NOT_IMPLEMENTED", "message": guidance },
            }),
            "{method} {uri}"
        );
    }
}

/// The tenant check must run before the 501: an unknown agent and another
/// organization's agent are both indistinguishable 404s.
#[sqlx::test(migrations = "../db/migrations")]
async fn agent_git_checks_tenant_before_not_implemented(pool: PgPool) {
    let seed = seed_provider_agent(&pool, "openai", "gpt-5.5").await;
    let other_org = seed_provider_agent(&pool, "openai", "gpt-5.5").await;
    assert_ne!(seed.org_id, other_org.org_id);
    let app = test_app_with_mock_provider(pool.clone(), "openai", "unused").await;

    for agent_id in [uuid::Uuid::new_v4().to_string(), other_org.agent_id.to_string()] {
        let uri = format!("/api/v1/agents/{agent_id}/git");
        let (status, body) = call(&app, "GET", &uri, Some(&seed.jwt)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(body["ok"], false, "{uri}");
        assert_eq!(body["error"]["code"], "NOT_FOUND", "{uri}");
    }
}
