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
                .and_then(|value| parse_retry_after_secs(value, std::time::SystemTime::now()));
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

/// Parse `Retry-After` into seconds from `now`; same behavior as the llm crate
/// parser (the orchestrator does not depend on it). Optional whitespace around the
/// field value is trimmed (HTTP allows it). Delta-seconds: signs and junk give
/// None, overlong digit strings saturate at `u64::MAX`. HTTP-date (any of the
/// three HTTP forms): the whole seconds left until it; a date not in the future
/// gives None. Callers clamp to their own bound.
fn parse_retry_after_secs(value: &str, now: std::time::SystemTime) -> Option<u64> {
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        return Some(value.bytes().fold(0u64, |secs, b| secs.saturating_mul(10).saturating_add(u64::from(b - b'0'))));
    }
    let secs = httpdate::parse_http_date(value).ok()?.duration_since(now).ok()?.as_secs();
    (secs > 0).then_some(secs)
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

#[cfg(test)]
mod tests {
    use super::parse_retry_after_secs;

    // Same cases as the llm crate's copy; keep the two parsers identical in behavior.
    #[test]
    fn retry_after_accepts_delta_seconds_and_future_http_dates() {
        let now = httpdate::parse_http_date("Wed, 21 Oct 2015 07:28:00 GMT").unwrap();
        let thirty_digits = "123456789012345678901234567890";
        for (raw, expected) in [
            ("17", Some(17)),
            (" 30 ", Some(30)),
            ("0", Some(0)), // callers map 0 to their 1-second floor
            (thirty_digits, Some(u64::MAX)),
            ("+17", None),
            ("-1", None),
            ("-120", None),
            ("1.5", None),
            ("", None),
            ("   ", None),
            ("soon", None),
            ("Wed, 21 Oct 2015 07:30:00 GMT", Some(120)),
            (" Thu, 22 Oct 2015 07:28:00 GMT ", Some(86_400)), // callers clamp to their bound
            ("Wednesday, 21-Oct-15 07:30:00 GMT", Some(120)),  // obsolete RFC 850 form
            ("Wed Oct 21 07:30:00 2015", Some(120)),           // obsolete asctime form
            ("Wed, 21 Oct 2015 07:28:00 GMT", None),           // now: nothing left to wait
            ("Wed, 21 Oct 2015 07:27:00 GMT", None),           // expired
        ] {
            assert_eq!(parse_retry_after_secs(raw, now), expected, "raw {raw:?}");
        }
    }
}
