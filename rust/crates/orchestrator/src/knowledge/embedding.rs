use std::time::Duration;

use reqwest::Client;
use serde::{Deserialize, Serialize};

use super::errors::{KnowledgeError, Result};

/// A provider that does not accept the connection within this is treated as down.
const EMBEDDING_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Bound for the whole embedding call (connect, request, response body), so a hung
/// provider fails the search with 503 instead of holding it open; matches the
/// orchestrator's outbound MCP client.
const EMBEDDING_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct EmbeddingClient {
    api_url: String,
    api_key: String,
    model: String,
    client: Client,
}

impl EmbeddingClient {
    pub fn new(api_url: String, api_key: String, model: String) -> Result<Self> {
        Self::with_request_timeout(api_url, api_key, model, EMBEDDING_REQUEST_TIMEOUT)
    }

    pub(crate) fn with_request_timeout(
        api_url: String,
        api_key: String,
        model: String,
        request_timeout: Duration,
    ) -> Result<Self> {
        let client = Client::builder()
            .connect_timeout(EMBEDDING_CONNECT_TIMEOUT)
            .timeout(request_timeout)
            .build()
            .map_err(|err| KnowledgeError::Http(err.without_url()))?;
        Ok(Self { api_url, api_key, model, client })
    }

    pub async fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let url = if self.api_url.ends_with("/v1") || self.api_url.ends_with("/v1/") {
            format!("{}/embeddings", self.api_url.trim_end_matches('/'))
        } else {
            format!("{}/v1/embeddings", self.api_url.trim_end_matches('/'))
        };
        let body = EmbeddingRequest { model: self.model.clone(), input: text.to_string() };
        let mut req = self.client.post(url).json(&body);
        if !self.api_key.is_empty() {
            req = req.bearer_auth(&self.api_key);
        }
        let resp = req.send().await.map_err(|err| KnowledgeError::EmbeddingProviderUnreachable(err.without_url()))?;
        if !resp.status().is_success() {
            // The provider body may echo the request or secrets, so it is never read.
            let retry_after_secs = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(parse_retry_after_secs);
            return Err(KnowledgeError::EmbeddingProviderStatus { status: resp.status().as_u16(), retry_after_secs });
        }
        let parsed: EmbeddingResponse = resp.json().await.map_err(|err| {
            // The overall timeout can also expire while the body is being read.
            if err.is_timeout() {
                KnowledgeError::EmbeddingProviderUnreachable(err.without_url())
            } else {
                KnowledgeError::Http(err.without_url())
            }
        })?;
        parsed
            .data
            .into_iter()
            .next()
            .map(|item| item.embedding)
            .ok_or_else(|| KnowledgeError::Other("embedding response contained no data".to_string()))
    }
}

/// Parse the delta-seconds form of `Retry-After`, like the llm crate's parser
/// (the orchestrator does not depend on it): surrounding whitespace is trimmed,
/// signs, HTTP-dates and junk give None, overlong digit strings saturate.
fn parse_retry_after_secs(value: &str) -> Option<u64> {
    let digits = value.trim();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(digits.bytes().fold(0u64, |secs, b| secs.saturating_mul(10).saturating_add(u64::from(b - b'0'))))
}

#[derive(Debug, Serialize)]
struct EmbeddingRequest {
    model: String,
    input: String,
}

#[derive(Debug, Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingItem>,
}

#[derive(Debug, Deserialize)]
struct EmbeddingItem {
    embedding: Vec<f32>,
}
