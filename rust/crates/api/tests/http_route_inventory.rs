use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use agentforge_api::create_router;
use agentforge_api::services::mcp_agent::{CreateSessionRequest, CreateSessionResult, McpAgentTools, SessionStatus};
use agentforge_api::test_support::{app_state_with_mock_provider, test_app_config};
use agentforge_core::AppResult;
use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::{MatchedPath, Request};
use axum::http::{StatusCode, header};
use axum::middleware::{Next, from_fn};
use axum::response::IntoResponse;
use regex::Regex;
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const GOLDEN: &str = include_str!("fixtures/http-route-inventory.txt");

fn inventory_router(router: Router) -> Router {
    // At the Router level Axum layers the method fallback for matched paths.
    // The fallback still receives Allow from MethodRouter after this layer returns.
    router.route_layer(from_fn(|request: Request, _next: Next| async move {
        let path = request.extensions().get::<MatchedPath>().expect("matched route");
        let mut response = StatusCode::METHOD_NOT_ALLOWED.into_response();
        response.extensions_mut().insert(path.clone());
        response
    }))
}

async fn probe(app: &Router, path: &str) -> Option<(String, BTreeSet<String>)> {
    let path = path
        .split('/')
        .map(|segment| if segment.starts_with('{') { "route-inventory-capture" } else { segment })
        .collect::<Vec<_>>()
        .join("/");
    let request = Request::builder().method("INVENTORY").uri(&path).body(Body::empty()).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let template = response.extensions().get::<MatchedPath>()?;
    let allow = response.headers().get(header::ALLOW).unwrap_or_else(|| panic!("missing Allow for {template:?}"));
    let methods = allow.to_str().unwrap().split(',').map(|method| method.trim().to_owned()).collect();
    Some((template.as_str().to_owned(), methods))
}

#[tokio::test]
async fn inventory_probe_distinguishes_method_sets_path_templates_and_fallbacks() {
    use axum::routing::{get, post};

    async fn unreachable() -> &'static str {
        panic!("inventory must never run a handler")
    }
    let router = inventory_router(
        Router::new()
            .nest("/api", Router::new().route("/fixed", get(unreachable)).route("/{id}", post(unreachable)))
            .fallback(|| async { "fallback" }),
    );
    let (path, methods) = probe(&router, "/api/fixed").await.unwrap();
    assert_eq!(path, "/api/fixed");
    assert_eq!(methods, BTreeSet::from(["GET".to_owned(), "HEAD".to_owned()]));
    let (path, methods) = probe(&router, "/api/formerly-fixed").await.unwrap();
    assert_eq!(path, "/api/{id}");
    assert_eq!(methods, BTreeSet::from(["POST".to_owned()]));
    // Router fallbacks sit outside route_layer and retain their own response.
    assert_eq!(probe(&router, "/unknown").await, None);
}

#[sqlx::test(migrations = "../db/migrations")]
async fn production_http_route_inventory(pool: PgPool) {
    let mut state = app_state_with_mock_provider(pool, "mock", "unused").await;
    let mut expected = BTreeMap::new();
    for line in GOLDEN.lines() {
        let (template, methods) = line.split_once(' ').expect("template followed by comma-separated methods");
        let methods: BTreeSet<_> = methods.split(',').map(str::to_owned).collect();
        assert!(expected.insert(template, methods).is_none(), "duplicate route template {template}");
    }

    state.mcp_internal_token = Some("inventory-test-token".to_owned());
    state.mcp_tools = Some(Arc::new(UnusedMcpTools));
    let with_mcp = inventory_router(create_router(state.clone()));
    let candidates = route_literal_candidates();
    assert_matches_inventory(&with_mcp, &expected, &candidates).await;

    state.mcp_internal_token = None;
    state.mcp_tools = None;
    let base = inventory_router(create_router(state.clone()));
    expected.remove("/mcp").expect("inventory must include the optional MCP route");
    assert_eq!(probe(&base, "/mcp").await, None, "MCP must be opt-in");
    assert_matches_inventory(&base, &expected, &candidates).await;

    let mut config = test_app_config("postgres://localhost/agentforge_test");
    config.static_dir = Some(env!("CARGO_MANIFEST_DIR").to_owned());
    state.config = Arc::new(config);
    let with_spa = inventory_router(create_router(state));
    assert_eq!(probe(&with_spa, "/route-inventory-unregistered").await, None);
}

async fn assert_matches_inventory(
    app: &Router,
    expected: &BTreeMap<&str, BTreeSet<String>>,
    candidates: &BTreeSet<String>,
) {
    for (template, methods) in expected {
        let matched = probe(app, template).await.unwrap_or_else(|| panic!("registered route missing: {template}"));
        assert_eq!(&matched.0, template, "route template changed for {template}");
        assert_eq!(&matched.1, methods, "allowed methods changed for {template}");
    }
    for candidate in candidates {
        if let Some((template, _)) = probe(app, candidate).await {
            assert!(expected.contains_key(template.as_str()), "registered route absent from inventory: {template}");
        }
    }
}

fn route_literal_candidates() -> BTreeSet<String> {
    // Check literal candidates under each current mount. Only Axum matches count.
    // This also covers literal arguments to helpers such as the two API key mounts.
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = std::fs::read_dir(src.join("routes"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .chain([src.join("router.rs"), src.join("mcp.rs")]);
    let literal = Regex::new(r#""(/[a-zA-Z0-9._~{}*/-]*)""#).unwrap();
    let mut candidates = BTreeSet::new();
    for file in files {
        let source = std::fs::read_to_string(file).unwrap();
        for capture in literal.captures_iter(&source) {
            for prefix in ["", "/api/v1", "/api/billing"] {
                candidates.insert(format!("{prefix}{}", &capture[1]));
            }
        }
    }
    candidates
}

struct UnusedMcpTools;

#[async_trait]
impl McpAgentTools for UnusedMcpTools {
    async fn create_session(&self, _: CreateSessionRequest) -> AppResult<CreateSessionResult> {
        panic!("inventory must never run an MCP tool")
    }

    async fn send_prompt(&self, _: Uuid, _: Uuid, _: Uuid, _: &str) -> AppResult<()> {
        panic!("inventory must never run an MCP tool")
    }

    async fn destroy_session(&self, _: Uuid, _: Uuid, _: Uuid) -> AppResult<()> {
        panic!("inventory must never run an MCP tool")
    }

    async fn session_status(&self, _: Uuid, _: Uuid, _: Uuid) -> AppResult<SessionStatus> {
        panic!("inventory must never run an MCP tool")
    }
}
