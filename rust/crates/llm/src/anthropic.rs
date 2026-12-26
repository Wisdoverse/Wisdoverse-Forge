//! Anthropic Claude provider implementation.

use agentforge_core::RuntimeCapability;
use futures::stream::{BoxStream, StreamExt};
use reqwest::Client;

use crate::provider::{
    CHAT_RESPONSE_TIMEOUT, ChatMessage, ChatRequest, ChatResponse, ContentBlock, LlmError, LlmProvider, LlmStream,
    MessageContent, StreamDelta, Usage, bounded_response_json, provider_status_error, timed_client,
};

/// Anthropic Messages API provider.
pub struct AnthropicProvider {
    client: Client,
    api_key: String,
    base_url: String,
}

impl AnthropicProvider {
    /// Create a new Anthropic provider.
    ///
    /// If `base_url` is `None`, defaults to `https://api.anthropic.com`.
    pub fn new(api_key: String, base_url: Option<String>) -> Self {
        Self {
            client: timed_client(),
            api_key,
            base_url: base_url.unwrap_or_else(|| "https://api.anthropic.com".to_string()),
        }
    }
}

/// Test-only constructor that sets a custom base URL directly.
#[cfg(test)]
impl AnthropicProvider {
    pub fn with_base_url(api_key: String, base_url: String) -> Self {
        Self { client: timed_client(), api_key, base_url }
    }
}

/// Render message content to Anthropic's `content` shape: a bare string for
/// text-only, or an array of `text`/`image` blocks for multimodal input.
fn anthropic_content(content: &MessageContent) -> serde_json::Value {
    match content {
        MessageContent::Text(text) => serde_json::json!(text),
        MessageContent::Blocks(blocks) => serde_json::Value::Array(
            blocks
                .iter()
                .map(|block| match block {
                    ContentBlock::Text { text } => serde_json::json!({ "type": "text", "text": text }),
                    ContentBlock::Image { media_type, data } => serde_json::json!({
                        "type": "image",
                        "source": { "type": "base64", "media_type": media_type, "data": data },
                    }),
                })
                .collect(),
        ),
    }
}

/// Split a `ChatRequest`'s messages into an optional top-level system prompt
/// (Anthropic's expected shape) and the remaining user/assistant turns.
fn split_system(messages: &[ChatMessage]) -> (Option<String>, Vec<serde_json::Value>) {
    let mut system_text: Option<String> = None;
    let mut rest = Vec::with_capacity(messages.len());
    for m in messages {
        if m.role == "system" {
            system_text = Some(m.content.to_text_lossy());
        } else {
            rest.push(serde_json::json!({ "role": m.role, "content": anthropic_content(&m.content) }));
        }
    }
    (system_text, rest)
}

#[async_trait::async_trait]
impl LlmStream for AnthropicProvider {
    async fn stream(
        &self,
        mut request: ChatRequest,
    ) -> Result<BoxStream<'static, Result<StreamDelta, LlmError>>, LlmError> {
        request.max_tokens.get_or_insert(4_096);
        let (system_text, messages) = split_system(&request.messages);
        let mut body = serde_json::json!({
            "model": request.model,
            "messages": messages,
            "max_tokens": request.max_tokens,
            "stream": true,
        });
        if let Some(sys) = system_text {
            body["system"] = serde_json::Value::String(sys);
        }
        // Forward temperature on the streaming path too — `chat()` already does,
        // and dropping it here silently gave streamed replies the provider default
        // instead of the caller's requested value (F028).
        if let Some(temp) = request.temperature {
            body["temperature"] = serde_json::json!(temp);
        }

        let resp = self
            .client
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            return Err(provider_status_error(&resp));
        }

        let byte_stream = resp.bytes_stream();
        let sse = parse_anthropic_sse(byte_stream);
        Ok(Box::pin(sse))
    }
}

/// Parse Anthropic SSE bytes into a delta stream.
///
/// Uses the shared [`crate::sse_framer::sse_data_payloads`] framer so that
/// multi-byte UTF-8 codepoints split across chunk boundaries are preserved
/// correctly. Emits a terminal `Done { finish_reason: "interrupted" }` when
/// the upstream socket closes without a `message_delta` frame.
fn parse_anthropic_sse(
    bytes: impl futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send + 'static,
) -> impl futures::Stream<Item = Result<StreamDelta, LlmError>> + Send + 'static {
    use crate::sse_framer::sse_data_payloads;

    async_stream::stream! {
        let mut payloads = Box::pin(sse_data_payloads(bytes));
        let mut input_tokens: u32 = 0;
        let mut done_emitted = false;

        while let Some(payload_result) = payloads.next().await {
            let payload = match payload_result {
                Err(e) => { yield Err(e); return; }
                Ok(p) if p.is_empty() => continue,
                Ok(p) => p,
            };
            let v: serde_json::Value = match serde_json::from_str(&payload) {
                Ok(v) => v,
                Err(_) => continue,
            };
            match v.get("type").and_then(|t| t.as_str()) {
                Some("message_start") => {
                    if let Some(t) = v.pointer("/message/usage/input_tokens").and_then(|x| x.as_u64()) {
                        input_tokens = t as u32;
                    }
                }
                Some("content_block_delta") => {
                    if let Some(t) = v.pointer("/delta/text").and_then(|x| x.as_str()) {
                        yield Ok(StreamDelta::Text(t.to_string()));
                    }
                }
                Some("message_delta") => {
                    let finish = v
                        .pointer("/delta/stop_reason")
                        .and_then(|x| x.as_str())
                        .unwrap_or("stop")
                        .to_string();
                    let output_tokens =
                        v.pointer("/usage/output_tokens").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                    yield Ok(StreamDelta::Usage { input_tokens, output_tokens });
                    yield Ok(StreamDelta::Done { finish_reason: finish });
                    done_emitted = true;
                }
                _ => {}
            }
        }

        // Terminal fallback: upstream closed without `message_delta`.
        if !done_emitted {
            yield Ok(StreamDelta::Usage { input_tokens, output_tokens: 0 });
            yield Ok(StreamDelta::Done { finish_reason: "interrupted".into() });
        }
    }
}

#[async_trait::async_trait]
impl LlmProvider for AnthropicProvider {
    fn name(&self) -> &str {
        "anthropic"
    }

    fn capability_profile(&self) -> RuntimeCapability {
        // Every current Claude model is vision-capable.
        RuntimeCapability::api_provider_or_default(self.name(), 200_000).with_image_input(true)
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, LlmError> {
        let (system_text, messages) = split_system(&request.messages);

        let mut body = serde_json::json!({
            "model": request.model,
            "max_tokens": request.max_tokens.unwrap_or(4096),
            "messages": messages,
        });

        if let Some(sys) = system_text {
            body["system"] = serde_json::Value::String(sys);
        }

        if let Some(temp) = request.temperature {
            body["temperature"] = serde_json::json!(temp);
        }

        let resp = self
            .client
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&body)
            .timeout(CHAT_RESPONSE_TIMEOUT)
            .send()
            .await?;

        if resp.status().as_u16() != 200 {
            return Err(provider_status_error(&resp));
        }

        let json = bounded_response_json(resp).await?;

        let content = json["content"]
            .as_array()
            .and_then(|blocks| blocks.first())
            .and_then(|block| block["text"].as_str())
            .unwrap_or("")
            .to_string();

        if content.is_empty() {
            tracing::warn!("Anthropic response missing expected content structure");
            return Err(LlmError::Parse("response missing content".into()));
        }

        let usage = json["usage"].as_object().map(|u| Usage {
            input_tokens: u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
            output_tokens: u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        });

        Ok(ChatResponse { content, model: json["model"].as_str().unwrap_or(&request.model).to_string(), usage })
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    use futures::StreamExt;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn anthropic_content_renders_text_string_and_image_base64_source() {
        assert_eq!(anthropic_content(&MessageContent::from("hi")), serde_json::json!("hi"));

        let content = MessageContent::Blocks(vec![
            ContentBlock::Text { text: "what is this".to_string() },
            ContentBlock::Image { media_type: "image/png".to_string(), data: "QUJD".to_string() },
        ]);
        let value = anthropic_content(&content);
        assert_eq!(value[0], serde_json::json!({ "type": "text", "text": "what is this" }));
        assert_eq!(
            value[1],
            serde_json::json!({
                "type": "image",
                "source": { "type": "base64", "media_type": "image/png", "data": "QUJD" }
            })
        );
    }

    const SSE_BODY: &str = "\
event: message_start
data: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"usage\":{\"input_tokens\":10,\"output_tokens\":0}}}\n\n\
event: content_block_delta
data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hel\"}}\n\n\
event: content_block_delta
data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"lo\"}}\n\n\
event: message_delta
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n\
event: message_stop
data: {\"type\":\"message_stop\"}\n\n";

    #[tokio::test]
    async fn stream_extracts_system_message_to_top_level_field() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(wiremock::matchers::body_partial_json(serde_json::json!({
                "system": "be terse",
                "messages": [{"role": "user", "content": "hi"}]
            })))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(SSE_BODY).insert_header("content-type", "text/event-stream"),
            )
            .mount(&srv)
            .await;

        let provider = AnthropicProvider::with_base_url("test".into(), srv.uri());
        let req = ChatRequest {
            model: "claude-sonnet-4-6".into(),
            messages: vec![
                ChatMessage { role: "system".into(), content: "be terse".into() },
                ChatMessage { role: "user".into(), content: "hi".into() },
            ],
            max_tokens: Some(100),
            temperature: None,
        };
        // If `system` was NOT lifted to the top-level field, the body_partial_json
        // matcher above would fail, wiremock would return 404, and stream() would
        // return LlmError::Api. Collecting at least one Text delta proves both that
        // the mock matched AND that the SSE parser wired through.
        let mut s = provider.stream(req).await.expect("mock did not match — system likely absent from body");
        let mut got_text = false;
        while let Some(delta) = s.next().await {
            if matches!(delta.unwrap(), StreamDelta::Text(_)) {
                got_text = true;
            }
        }
        assert!(got_text, "stream produced no text deltas");
    }

    #[tokio::test]
    async fn stream_forwards_temperature_into_request_body() {
        let srv = MockServer::start().await;
        // The matcher requires `temperature: 0.2` in the streamed request body.
        // If stream() dropped it (the F028 bug), the mock would 404 and stream()
        // would return LlmError::Api instead of a usable stream.
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(wiremock::matchers::body_partial_json(serde_json::json!({ "temperature": 0.5, "stream": true })))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(SSE_BODY).insert_header("content-type", "text/event-stream"),
            )
            .mount(&srv)
            .await;

        let provider = AnthropicProvider::with_base_url("test".into(), srv.uri());
        let req = ChatRequest {
            model: "claude-sonnet-4-6".into(),
            messages: vec![ChatMessage { role: "user".into(), content: "hi".into() }],
            max_tokens: Some(100),
            temperature: Some(0.5),
        };
        let mut s = provider.stream(req).await.expect("mock did not match — temperature likely absent from body");
        let mut got_text = false;
        while let Some(delta) = s.next().await {
            if matches!(delta.unwrap(), StreamDelta::Text(_)) {
                got_text = true;
            }
        }
        assert!(got_text, "stream produced no text deltas");
    }

    #[tokio::test]
    async fn prop_contract_drift_anthropic_temperature_matches_chat_and_stream() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(|request: &wiremock::Request| {
                let body: serde_json::Value = request.body_json().unwrap();
                if body["stream"] == true {
                    ResponseTemplate::new(200)
                        .set_body_string(SSE_BODY)
                        .insert_header("content-type", "text/event-stream")
                } else {
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({ "content": [{ "type": "text", "text": "Hello" }] }))
                }
            })
            .mount(&server)
            .await;
        let provider = AnthropicProvider::with_base_url("fixture".into(), server.uri());
        let cases = [
            (None, None, None),
            (Some(0.0), None, Some("be terse")),
            (Some(1.0), Some(100), None),
            (Some(0.125), Some(42), Some("answer plainly")),
            (Some(0.75), None, None),
        ];
        for (temperature, max_tokens, system) in cases {
            let mut messages = vec![ChatMessage { role: "user".into(), content: "hi".into() }];
            if let Some(system) = system {
                messages.insert(0, ChatMessage { role: "system".into(), content: system.into() });
            }
            let request = ChatRequest { model: "fixture-model".into(), messages, max_tokens, temperature };
            assert_eq!(provider.chat(request.clone()).await.unwrap().content, "Hello");
            let mut streamed = provider.stream(request).await.unwrap();
            let mut text = String::new();
            let mut finished = false;
            while let Some(delta) = streamed.next().await {
                match delta.unwrap() {
                    StreamDelta::Text(chunk) => text.push_str(&chunk),
                    StreamDelta::Done { finish_reason } => finished = finish_reason == "end_turn",
                    _ => {}
                }
            }
            assert_eq!(text, "Hello");
            assert!(finished);
        }

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2 * cases.len());
        for (pair, (temperature, max_tokens, system)) in requests.chunks_exact(2).zip(cases) {
            let chat: serde_json::Value = pair[0].body_json().unwrap();
            let mut streaming: serde_json::Value = pair[1].body_json().unwrap();
            assert!(chat.get("stream").is_none());
            assert_eq!(streaming.as_object_mut().unwrap().remove("stream"), Some(serde_json::Value::Bool(true)));

            let mut expected = serde_json::json!({
                "model": "fixture-model",
                "max_tokens": max_tokens.unwrap_or(4096),
                "messages": [{ "role": "user", "content": "hi" }],
            });
            if let Some(system) = system {
                expected["system"] = serde_json::json!(system);
            }
            if let Some(temperature) = temperature {
                expected["temperature"] = serde_json::json!(temperature);
            }
            assert_eq!(chat, expected, "chat request with temperature {temperature:?}");
            assert_eq!(streaming, expected, "stream request with temperature {temperature:?}");
        }
    }

    #[tokio::test]
    async fn stream_concatenates_deltas_and_emits_done() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(header("x-api-key", "test"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(SSE_BODY).insert_header("content-type", "text/event-stream"),
            )
            .mount(&srv)
            .await;

        let provider = AnthropicProvider::with_base_url("test".into(), srv.uri());
        let req = ChatRequest {
            model: "claude-sonnet-4-6".into(),
            messages: vec![ChatMessage { role: "user".into(), content: "hi".into() }],
            max_tokens: Some(100),
            temperature: None,
        };
        let mut s = provider.stream(req).await.unwrap();

        let mut text = String::new();
        let mut done = None;
        let mut usage = None;
        while let Some(delta) = s.next().await {
            match delta.unwrap() {
                StreamDelta::Text(t) => text.push_str(&t),
                StreamDelta::Usage { input_tokens, output_tokens } => usage = Some((input_tokens, output_tokens)),
                StreamDelta::Done { finish_reason } => done = Some(finish_reason),
            }
        }
        assert_eq!(text, "Hello");
        assert_eq!(done, Some("end_turn".into()));
        assert_eq!(usage, Some((10, 5)));
    }

    #[tokio::test]
    async fn emits_interrupted_done_on_truncated_stream() {
        // SSE body ends after one delta, without a message_delta frame.
        const TRUNCATED: &str = "\
event: message_start
data: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"usage\":{\"input_tokens\":7,\"output_tokens\":0}}}\n\n\
event: content_block_delta
data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hel\"}}\n\n";

        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(TRUNCATED)
                    .insert_header("content-type", "text/event-stream"),
            )
            .mount(&srv)
            .await;

        let provider = AnthropicProvider::with_base_url("test".into(), srv.uri());
        let req = ChatRequest {
            model: "claude-sonnet-4-6".into(),
            messages: vec![ChatMessage { role: "user".into(), content: "hi".into() }],
            max_tokens: Some(100),
            temperature: None,
        };
        let mut s = provider.stream(req).await.unwrap();

        let mut text = String::new();
        let mut done = None;
        let mut usage = None;
        while let Some(delta) = s.next().await {
            match delta.unwrap() {
                StreamDelta::Text(t) => text.push_str(&t),
                StreamDelta::Usage { input_tokens, output_tokens } => usage = Some((input_tokens, output_tokens)),
                StreamDelta::Done { finish_reason } => done = Some(finish_reason),
            }
        }
        assert_eq!(text, "Hel");
        assert_eq!(done, Some("interrupted".into()));
        // input_tokens was captured from message_start; output_tokens is 0 (truncated).
        assert_eq!(usage, Some((7, 0)));
    }
}
