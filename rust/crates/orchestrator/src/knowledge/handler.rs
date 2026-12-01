use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::auth;
use crate::state::AppState;

use super::errors::KnowledgeError;
use super::model::{
    CreateKnowledgeRequest, EmbeddingStatus, EntryType, KnowledgeEntry, KnowledgeFilter, SearchMode, SearchRequest,
    UpdateKnowledgeRequest,
};

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/", axum::routing::get(list).post(create))
        .route("/search", axum::routing::post(search))
        .route("/bulk-index", axum::routing::post(bulk_index))
        .route("/{id}", axum::routing::get(get).patch(update).delete(delete))
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(json!({
            "ok": false,
            "error": message.into(),
        })),
    )
        .into_response()
}

/// Upper bound for a provider-supplied `Retry-After` passed on to callers (as on the API prompt path).
const PROVIDER_RETRY_AFTER_MAX_SECS: u64 = 300;

/// Map a search failure to a response. Embedding provider failures follow the
/// API prompt path's rule (#1318), chosen by who can fix them:
/// - provider 401/403 -> 422 `provider_credentials_rejected` (operator fixes the key;
///   not 401/403, which callers read as their own sign-in/access failure);
/// - provider 429 -> 429 `provider_rate_limited`, Retry-After clamped to 1..=300 s;
/// - provider 408, provider 5xx or a transport error -> 503 `provider_unavailable`;
/// - every other provider 4xx -> 422 `provider_request_rejected` (model, size, account);
/// - anything else -> 500 "search failed", as before.
///
/// Messages are fixed text; the provider body is never read, returned or logged.
fn search_error(err: KnowledgeError) -> Response {
    let (status, code, message, retry_after_secs) = match &err {
        KnowledgeError::EmbeddingProviderStatus { status: 401 | 403, .. } => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "provider_credentials_rejected",
            "Check the embedding provider API key (ORCHESTRATOR_EMBEDDING_API_KEY), then retry the search. \
             The embedding provider rejected the credentials.",
            None,
        ),
        KnowledgeError::EmbeddingProviderStatus { status: 429, retry_after_secs } => (
            StatusCode::TOO_MANY_REQUESTS,
            "provider_rate_limited",
            "Wait a moment, then retry the search. The embedding provider is rate limiting requests.",
            retry_after_secs.map(|secs| secs.clamp(1, PROVIDER_RETRY_AFTER_MAX_SECS)),
        ),
        KnowledgeError::EmbeddingProviderUnreachable(_)
        | KnowledgeError::EmbeddingProviderStatus { status: 408 | 500..=599, .. } => (
            StatusCode::SERVICE_UNAVAILABLE,
            "provider_unavailable",
            "Retry the search in a moment. The embedding provider could not be reached or had a server error.",
            None,
        ),
        KnowledgeError::EmbeddingProviderStatus { status: 400..=499, .. } => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "provider_request_rejected",
            "Check the embedding model name (ORCHESTRATOR_EMBEDDING_MODEL), the query size, and the embedding \
             provider account, then retry the search. The embedding provider refused the request.",
            None,
        ),
        _ => return error(StatusCode::INTERNAL_SERVER_ERROR, "search failed"),
    };
    // `err` displays only the provider status or a URL-free transport error.
    tracing::warn!(error = %err, code, "knowledge search embedding request failed");
    let mut response = (status, Json(json!({"ok": false, "code": code, "error": message}))).into_response();
    if let Some(secs) = retry_after_secs {
        response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(secs));
    }
    response
}

async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut req): Json<CreateKnowledgeRequest>,
) -> Response {
    let identity = match auth::require_request_identity(&state, &headers).await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    let Some(service) = state.knowledge.as_ref() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "knowledge service not configured");
    };
    if req.title.trim().is_empty() {
        return error(StatusCode::BAD_REQUEST, "title is required");
    }
    if req.content.trim().is_empty() {
        return error(StatusCode::BAD_REQUEST, "content is required");
    }

    let mut entry = KnowledgeEntry {
        id: String::new(),
        entry_type: req.entry_type.unwrap_or(EntryType::Document),
        title: req.title,
        content: req.content,
        source_id: req.source_id,
        source_type: req.source_type,
        source_ref: req.source_ref,
        tags: std::mem::take(&mut req.tags),
        org_id: identity.org_id,
        created_by: identity.user_id,
        embedding_status: EmbeddingStatus::Pending,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    };

    match service.create(&mut entry).await {
        Ok(()) => (
            StatusCode::CREATED,
            Json(json!({
                "ok": true,
                "entry": entry,
            })),
        )
            .into_response(),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "failed to create entry"),
    }
}

async fn get(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let org_id = match auth::require_org_context(&state, &headers) {
        Ok(org_id) => org_id,
        Err(response) => return response,
    };
    let Some(service) = state.knowledge.as_ref() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "knowledge service not configured");
    };
    match service.get_by_id(&id, &org_id).await {
        Ok(entry) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "entry": entry,
            })),
        )
            .into_response(),
        Err(KnowledgeError::NotFound) => error(StatusCode::NOT_FOUND, "entry not found"),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    }
}

async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<UpdateKnowledgeRequest>,
) -> Response {
    let org_id = match auth::require_org_context(&state, &headers) {
        Ok(org_id) => org_id,
        Err(response) => return response,
    };
    let Some(service) = state.knowledge.as_ref() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "knowledge service not configured");
    };
    match service.update(&id, &org_id, req).await {
        Ok(entry) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "entry": entry,
            })),
        )
            .into_response(),
        Err(KnowledgeError::NotFound) => error(StatusCode::NOT_FOUND, "entry not found"),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "failed to update entry"),
    }
}

async fn delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let org_id = match auth::require_org_context(&state, &headers) {
        Ok(org_id) => org_id,
        Err(response) => return response,
    };
    let Some(service) = state.knowledge.as_ref() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "knowledge service not configured");
    };
    match service.delete(&id, &org_id).await {
        Ok(()) => (StatusCode::OK, Json(json!({"ok": true}))).into_response(),
        Err(KnowledgeError::NotFound) => error(StatusCode::NOT_FOUND, "entry not found"),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "failed to delete entry"),
    }
}

async fn list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let org_id = match auth::require_org_context(&state, &headers) {
        Ok(org_id) => org_id,
        Err(response) => return response,
    };
    let Some(service) = state.knowledge.as_ref() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "knowledge service not configured");
    };
    let filter = KnowledgeFilter { org_id, entry_type: None, tags: vec![], status: None, limit: 50, offset: 0 };
    match service.list(filter).await {
        Ok(entries) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "entries": entries,
            })),
        )
            .into_response(),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    }
}

async fn search(State(state): State<AppState>, headers: HeaderMap, Json(mut req): Json<SearchRequest>) -> Response {
    let org_id = match auth::require_org_context(&state, &headers) {
        Ok(org_id) => org_id,
        Err(response) => return response,
    };
    let Some(service) = state.knowledge.as_ref() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "knowledge service not configured");
    };
    if req.query.trim().is_empty() {
        return error(StatusCode::BAD_REQUEST, "query is required");
    }
    if matches!(req.mode, SearchMode::Keyword) && req.limit == 0 {
        req.limit = 20;
    }
    if req.limit == 0 {
        req.limit = 20;
    }
    req.org_id = Some(org_id);
    match service.search(req).await {
        Ok(resp) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "results": resp.results,
                "requestedMode": resp.requested_mode,
                "actualMode": resp.actual_mode,
                "degraded": resp.degraded,
                "degradedReason": resp.degraded_reason,
            })),
        )
            .into_response(),
        Err(err) => search_error(err),
    }
}

async fn bulk_index(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let org_id = match auth::require_org_context(&state, &headers) {
        Ok(org_id) => org_id,
        Err(response) => return response,
    };
    let Some(service) = state.knowledge.as_ref() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "knowledge service not configured");
    };
    match service.bulk_index(&org_id).await {
        Ok(submitted) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "submitted": submitted,
            })),
        )
            .into_response(),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "bulk index failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::EmbeddingClient;

    const PROVIDER_BODY: &str = "provider-body-secret: invalid key sk-echoed-in-body";
    const API_KEY: &str = "sk-test-embedding-key-1339";

    /// Fake embedding provider answering every request with `status`, an optional
    /// raw `Retry-After` and a body that must never reach a response or a log.
    async fn fake_provider(status: u16, retry_after: Option<&'static str>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/v1/embeddings",
            axum::routing::post(move || async move {
                let mut response = (StatusCode::from_u16(status).unwrap(), PROVIDER_BODY).into_response();
                if let Some(value) = retry_after {
                    response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static(value));
                }
                response
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    async fn embed_error(base_url: String) -> KnowledgeError {
        EmbeddingClient::new(base_url, API_KEY.to_string(), "text-embedding-3-small".to_string())
            .unwrap()
            .embed("query")
            .await
            .unwrap_err()
    }

    /// Status, Retry-After and JSON body of the search response for `err`, after
    /// asserting that no provider body, key or provider address leaked into it.
    async fn search_response(err: KnowledgeError) -> (StatusCode, Option<String>, serde_json::Value) {
        let response = search_error(err);
        let status = response.status();
        let retry_after = response.headers().get(header::RETRY_AFTER).map(|value| value.to_str().unwrap().to_string());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert_no_leak(&text);
        (status, retry_after, serde_json::from_str(&text).unwrap())
    }

    fn assert_no_leak(text: &str) {
        // Failure messages name the marker by label only, never by value.
        let markers = [
            ("provider body", "provider-body-secret"),
            ("echoed key", "sk-echoed-in-body"),
            ("api key", API_KEY),
            ("provider address", "127.0.0.1"),
            ("url secret", "urlsecret"),
        ];
        for (label, marker) in markers {
            assert!(!text.contains(marker), "the {label} marker leaked into the response");
        }
    }

    async fn provider_outcome(
        status: u16,
        retry_after: Option<&'static str>,
    ) -> (StatusCode, Option<String>, serde_json::Value) {
        search_response(embed_error(fake_provider(status, retry_after).await).await).await
    }

    #[tokio::test]
    async fn prop_error_classification_knowledge_provider_status() {
        let hints = [
            (None, None),
            (Some(0), Some("1")),
            (Some(1), Some("1")),
            (Some(120), Some("120")),
            (Some(300), Some("300")),
            (Some(301), Some("300")),
            (Some(u64::MAX), Some("300")),
        ];
        for upstream in (100..=999).filter(|status| !(200..300).contains(status)) {
            let (expected_status, expected_code) = match upstream {
                401 | 403 => (422, Some("provider_credentials_rejected")),
                408 | 500..=599 => (503, Some("provider_unavailable")),
                429 => (429, Some("provider_rate_limited")),
                400..=499 => (422, Some("provider_request_rejected")),
                _ => (500, None),
            };
            for (hint, bounded_hint) in hints {
                let err = KnowledgeError::EmbeddingProviderStatus { status: upstream, retry_after_secs: hint };
                let (status, retry_after, body) = search_response(err).await;
                let case = format!("upstream {upstream}, Retry-After {hint:?}");
                assert_eq!(status.as_u16(), expected_status, "{case}");
                assert_eq!(retry_after.as_deref(), if upstream == 429 { bounded_hint } else { None }, "{case}");
                assert_eq!(body["ok"], false, "{case}");
                assert_eq!(body.get("code").map(|value| value.as_str().unwrap()), expected_code, "{case}");
            }
        }
    }

    #[tokio::test]
    async fn rejected_credentials_are_client_remediable_422() {
        for provider_status in [401, 403] {
            let (status, retry_after, body) = provider_outcome(provider_status, None).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "provider {provider_status}");
            assert_eq!(body["ok"], false);
            assert_eq!(body["code"], "provider_credentials_rejected", "provider {provider_status}");
            assert!(body["error"].as_str().unwrap().contains("ORCHESTRATOR_EMBEDDING_API_KEY"));
            assert_eq!(retry_after, None);
        }
    }

    #[tokio::test]
    async fn rejected_requests_are_client_remediable_422() {
        for provider_status in [400, 404, 422] {
            let (status, _, body) = provider_outcome(provider_status, None).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "provider {provider_status}");
            assert_eq!(body["code"], "provider_request_rejected", "provider {provider_status}");
            assert!(body["error"].as_str().unwrap().contains("ORCHESTRATOR_EMBEDDING_MODEL"));
        }
    }

    #[tokio::test]
    async fn rate_limit_is_429_with_bounded_retry_after() {
        let in_one_hour: &'static str = Box::leak(
            httpdate::fmt_http_date(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
                .into_boxed_str(),
        );
        for (raw, expected) in [
            (None, None),
            (Some("30"), Some("30")),
            (Some("0"), Some("1")),
            (Some("86400"), Some("300")),
            (Some("123456789012345678901234567890"), Some("300")),
            (Some(in_one_hour), Some("300")),
            (Some("Wed, 21 Oct 2015 07:28:00 GMT"), None), // expired date
            (Some("-1"), None),
        ] {
            let (status, retry_after, body) = provider_outcome(429, raw).await;
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "retry-after {raw:?}");
            assert_eq!(body["code"], "provider_rate_limited", "retry-after {raw:?}");
            assert_eq!(retry_after.as_deref(), expected, "retry-after {raw:?}");
        }
    }

    #[tokio::test]
    async fn provider_server_errors_are_503() {
        for provider_status in [408, 500, 502, 503] {
            let (status, retry_after, body) = provider_outcome(provider_status, Some("30")).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "provider {provider_status}");
            assert_eq!(body["code"], "provider_unavailable", "provider {provider_status}");
            assert_eq!(retry_after, None);
        }
    }

    async fn closed_port_url() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        format!("http://user:urlsecret@{addr}")
    }

    #[tokio::test]
    async fn transport_error_is_503() {
        let err = embed_error(closed_port_url().await).await;
        assert!(matches!(err, KnowledgeError::EmbeddingProviderUnreachable(_)), "{err:?}");
        let (status, _, body) = search_response(err).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["code"], "provider_unavailable");
    }

    #[tokio::test]
    async fn hung_provider_times_out_as_503() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().route("/v1/embeddings", axum::routing::post(std::future::pending::<StatusCode>));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = EmbeddingClient::with_request_timeout(
            format!("http://{addr}"),
            API_KEY.to_string(),
            "text-embedding-3-small".to_string(),
            std::time::Duration::from_millis(200),
        )
        .unwrap();

        let err = tokio::time::timeout(std::time::Duration::from_secs(5), client.embed("query"))
            .await
            .expect("a hung provider must hit the client timeout, not hang the search")
            .unwrap_err();
        assert!(matches!(err, KnowledgeError::EmbeddingProviderUnreachable(_)), "{err:?}");
        let (status, _, body) = search_response(err).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["code"], "provider_unavailable");
    }

    #[tokio::test]
    async fn non_provider_failures_stay_internal() {
        let (status, _, body) = search_response(KnowledgeError::Other("boom".to_string())).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["error"], "search failed");
    }
}
