//! The knowledge search log line for an embedding provider failure carries no
//! provider body, API key or provider URL.
//!
//! Its own test binary with a single test: the capturing subscriber is the
//! global default before any callsite registers, so no other test can cache the
//! warning callsite's interest as `never` first.

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::IntoResponse;
use serde_json::Value;
use tower::ServiceExt;

use agentforge_orchestrator::knowledge::{EmbeddingClient, KnowledgeService};
use agentforge_orchestrator::state::AppState;

const PROVIDER_BODY: &str = "provider-body-secret: invalid key sk-echoed-in-body";
const API_KEY: &str = "sk-test-embedding-key-1339";

#[derive(Clone)]
struct BufWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for BufWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for BufWriter {
    type Writer = BufWriter;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

/// Semantic search through the router against an embedding provider at `base_url`.
async fn search(base_url: String) -> (StatusCode, Value) {
    let mut state = AppState::test_internal_token("secret-token");
    let embedder = EmbeddingClient::new(base_url, API_KEY.to_string(), "text-embedding-3-small".to_string()).unwrap();
    state.knowledge = Some(Arc::new(KnowledgeService::test_with_embedder(embedder)));
    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/knowledge/search")
        .header(header::AUTHORIZATION, "Bearer secret-token")
        .header("X-Org-ID", "org-alpha")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"query":"deploy","mode":"semantic"}"#))
        .unwrap();
    let response = state.router().oneshot(request).await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn provider_failure_log_line_carries_no_body_key_or_url() {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::fmt().with_writer(BufWriter(buf.clone())).with_ansi(false).finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();

    // A provider that rejects the key and echoes secrets in its body.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let provider = axum::Router::new().route(
        "/v1/embeddings",
        axum::routing::post(|| async { (StatusCode::UNAUTHORIZED, PROVIDER_BODY).into_response() }),
    );
    tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let (status, body) = search(format!("http://{addr}")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "provider_credentials_rejected");

    // A provider that cannot be reached, configured with credentials in its URL.
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = closed.local_addr().unwrap();
    drop(closed);
    let (status, body) = search(format!("http://user:urlsecret@{closed_addr}")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["code"], "provider_unavailable");

    let log = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
    assert!(log.contains("provider_credentials_rejected") && log.contains("HTTP 401"), "{log}");
    assert!(log.contains("provider_unavailable"), "{log}");
    // Failure messages name the marker by label only, never by value.
    let markers = [
        ("provider body", "provider-body-secret"),
        ("echoed key", "sk-echoed-in-body"),
        ("api key", API_KEY),
        ("provider address", "127.0.0.1"),
        ("url secret", "urlsecret"),
    ];
    for (label, marker) in markers {
        assert!(!log.contains(marker), "the {label} marker leaked into the log");
    }
}
