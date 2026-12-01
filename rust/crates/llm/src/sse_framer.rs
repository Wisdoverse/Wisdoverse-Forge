//! Shared SSE framer: byte stream → stream of `data:` payloads.
//!
//! Fixes the UTF-8 corruption bug that afflicted the per-provider parsers:
//! `String::from_utf8_lossy` on each raw chunk replaces half-codepoints with
//! U+FFFD when a multi-byte character spans chunk boundaries. This framer
//! buffers bytes, splits on the ASCII-safe `\n\n` frame terminator, and only
//! decodes each complete frame — where by construction the terminator is at
//! a codepoint boundary.
//!
//! Provider-specific JSON interpretation lives in each `{anthropic,openai,gemini}.rs`
//! — this module only carves frames and extracts `data:` payload lines.

use bytes::Bytes;
use futures::stream::{Stream, StreamExt};

use crate::provider::LlmError;

/// Yield each `data: <payload>` line (stripped, trimmed) from an SSE byte
/// stream, buffering across chunk boundaries. Non-`data:` SSE lines
/// (`event:`, `retry:`, comments starting with `:`) are discarded — all
/// three LLM providers today rely only on `data:` lines.
///
/// CRLF (`\r\n\r\n`) frame terminators are handled (F027): `\r` (ASCII 0x0D,
/// never part of a multi-byte UTF-8 sequence) is stripped at the byte level so a
/// strict-CRLF SSE server's frames are still carved by the `\n\n` scan. The
/// buffer is bounded (F026): an upstream that never terminates a frame yields a
/// `Parse` error instead of growing memory without limit.
pub fn sse_data_payloads(
    bytes: impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
) -> impl Stream<Item = Result<String, LlmError>> + Send + 'static {
    async_stream::stream! {
        futures::pin_mut!(bytes);
        let mut buf = Vec::with_capacity(4096);
        while let Some(chunk) = bytes.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    yield Err(LlmError::from(error));
                    return;
                }
            };
            for byte in chunk.iter().copied().filter(|&byte| byte != b'\r') {
                if buf.len() == MAX_SSE_BUFFER_BYTES {
                    yield Err(LlmError::Parse("SSE frame exceeded maximum buffer size".into()));
                    return;
                }
                buf.push(byte);
                if buf.ends_with(b"\n\n") {
                    // Decode only complete frames, preserving split UTF-8.
                    let frame = String::from_utf8_lossy(&buf);
                    for line in frame.lines() {
                        if let Some(payload) = line.strip_prefix("data:") {
                            yield Ok(payload.trim().to_string());
                        }
                    }
                    buf.clear();
                }
            }
        }
    }
}

/// Maximum normalized bytes in one frame, including its terminator. A
/// well-behaved SSE frame is a few KB; this generous 4 MiB cap bounds memory
/// against a malicious/malfunctioning upstream that never sends `\n\n` (DoS),
/// reachable because the provider `base_url` is operator-controllable.
const MAX_SSE_BUFFER_BYTES: usize = 4 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use futures::stream;

    fn mk_stream(chunks: Vec<Vec<u8>>) -> impl Stream<Item = Result<Bytes, reqwest::Error>> + Send {
        stream::iter(chunks.into_iter().map(|c| Ok::<_, reqwest::Error>(Bytes::from(c))))
    }

    #[tokio::test]
    async fn prop_parsing_bounds_sse_frame_partition_and_size() {
        let fixtures: &[(&str, &[&str])] =
            &[("data:x\n\n:\n\n", &["x"]), ("data:é\r\n\r\n", &["é"]), ("data:x\r\n\n", &["x"]), ("data:x\r\n", &[])];
        for &(wire, expected) in fixtures {
            let bytes = wire.as_bytes();
            // The mask selects cuts from all gaps between consecutive bytes.
            for cuts in 0..1usize << (bytes.len() - 1) {
                let mut chunks = Vec::new();
                let mut start = 0;
                for end in 1..bytes.len() {
                    if cuts & (1 << (end - 1)) != 0 {
                        chunks.push(bytes[start..end].to_vec());
                        start = end;
                    }
                }
                chunks.push(bytes[start..].to_vec());
                let payloads: Vec<_> = sse_data_payloads(mk_stream(chunks)).map(|item| item.unwrap()).collect().await;
                assert_eq!(payloads, expected, "wire {wire:?}, cuts {cuts:#b}");
            }
        }

        // Count normalized frame bytes, including the two LF terminator bytes.
        const LIMIT: usize = 4 * 1024 * 1024;
        for size in [LIMIT - 1, LIMIT, LIMIT + 1] {
            for terminator in ["", "\n\n", "\r\n\r\n"] {
                let terminator_bytes = if terminator.is_empty() { 0 } else { 2 };
                let payload_len = size - b"data:".len() - terminator_bytes;
                let mut frame = b"data:".to_vec();
                frame.resize(b"data:".len() + payload_len, b'x');
                frame.extend_from_slice(terminator.as_bytes());
                let last_byte = frame.split_off(frame.len() - 1);
                let mut chunks = vec![b"data:before\n\n".to_vec(), frame, last_byte];
                if !terminator.is_empty() {
                    chunks.push(b"data:after\n\n".to_vec());
                }
                let results = sse_data_payloads(mk_stream(chunks));
                futures::pin_mut!(results);
                let case = format!("normalized size {size}, terminator {terminator:?}");
                assert_eq!(results.next().await.unwrap().unwrap(), "before", "{case}");
                match (size > LIMIT, terminator.is_empty()) {
                    (true, _) => assert!(matches!(results.next().await, Some(Err(LlmError::Parse(_)))), "{case}"),
                    (false, true) => {}
                    (false, false) => {
                        let payload = results.next().await.unwrap().unwrap();
                        assert_eq!(payload.len(), payload_len, "{case}");
                        assert!(payload.bytes().all(|byte| byte == b'x'), "{case}");
                        assert_eq!(results.next().await.unwrap().unwrap(), "after", "{case}");
                    }
                }
                assert!(results.next().await.is_none(), "{case}");
            }
        }
    }

    #[tokio::test]
    async fn parses_single_frame() {
        let chunks = vec![b"data: {\"a\":1}\n\n".to_vec()];
        let payloads: Vec<_> = sse_data_payloads(mk_stream(chunks)).map(|r| r.unwrap()).collect().await;
        assert_eq!(payloads, vec!["{\"a\":1}".to_string()]);
    }

    #[tokio::test]
    async fn splits_multiple_frames() {
        let chunks = vec![b"data: 1\n\ndata: 2\n\ndata: 3\n\n".to_vec()];
        let payloads: Vec<_> = sse_data_payloads(mk_stream(chunks)).map(|r| r.unwrap()).collect().await;
        assert_eq!(payloads, vec!["1", "2", "3"]);
    }

    #[tokio::test]
    async fn a_large_chunk_of_small_complete_frames_does_not_exceed_the_frame_budget() {
        let frame = format!("data: {}\n\n", "x".repeat(4096));
        let chunks = vec![frame.repeat(1025).into_bytes()];
        let payloads: Vec<_> = sse_data_payloads(mk_stream(chunks)).collect().await;
        assert_eq!(payloads.len(), 1025);
        assert!(payloads.into_iter().all(|payload| payload.unwrap().len() == 4096));
    }

    #[tokio::test]
    async fn buffers_across_chunk_boundary() {
        // Split "data: hello\n\n" mid-payload into two chunks.
        let chunks = vec![b"data: hel".to_vec(), b"lo\n\n".to_vec()];
        let payloads: Vec<_> = sse_data_payloads(mk_stream(chunks)).map(|r| r.unwrap()).collect().await;
        assert_eq!(payloads, vec!["hello".to_string()]);
    }

    #[tokio::test]
    async fn preserves_utf8_across_multibyte_chunk_split() {
        // "你" = 0xE4 0xBD 0xA0. Split the 3-byte codepoint across chunks.
        let mut before = b"data: ".to_vec();
        before.push(0xE4);
        before.push(0xBD);
        let mut after = vec![0xA0];
        after.extend_from_slice(b"\n\n");
        let payloads: Vec<_> = sse_data_payloads(mk_stream(vec![before, after])).map(|r| r.unwrap()).collect().await;
        assert_eq!(payloads, vec!["你".to_string()]);
    }

    #[tokio::test]
    async fn ignores_non_data_lines() {
        let chunks = vec![b": comment\nevent: delta\ndata: payload\nretry: 3\n\n".to_vec()];
        let payloads: Vec<_> = sse_data_payloads(mk_stream(chunks)).map(|r| r.unwrap()).collect().await;
        assert_eq!(payloads, vec!["payload".to_string()]);
    }

    #[tokio::test]
    async fn handles_data_prefix_without_space() {
        let chunks = vec![b"data:[DONE]\n\n".to_vec()];
        let payloads: Vec<_> = sse_data_payloads(mk_stream(chunks)).map(|r| r.unwrap()).collect().await;
        assert_eq!(payloads, vec!["[DONE]".to_string()]);
    }

    #[tokio::test]
    async fn handles_crlf_frame_terminator() {
        // F027: a strict-CRLF SSE server terminates frames with `\r\n\r\n`.
        let chunks = vec![b"data: x\r\n\r\ndata: y\r\n\r\n".to_vec()];
        let payloads: Vec<_> = sse_data_payloads(mk_stream(chunks)).map(|r| r.unwrap()).collect().await;
        assert_eq!(payloads, vec!["x".to_string(), "y".to_string()]);
    }

    #[tokio::test]
    async fn handles_crlf_split_across_chunk_boundary() {
        // F027: the `\r\n\r\n` terminator straddles a chunk split.
        let chunks = vec![b"data: hello\r\n".to_vec(), b"\r\nrest".to_vec()];
        let payloads: Vec<_> = sse_data_payloads(mk_stream(chunks)).map(|r| r.unwrap()).collect().await;
        assert_eq!(payloads, vec!["hello".to_string()]);
    }

    #[tokio::test]
    async fn bounds_buffer_on_unterminated_stream() {
        // F026: an upstream that never sends a frame terminator must yield a
        // Parse error rather than buffering without limit.
        let big = vec![b'a'; MAX_SSE_BUFFER_BYTES + 1024];
        let mut prefix = b"data: ".to_vec();
        prefix.extend_from_slice(&big); // no `\n\n` ever
        let results: Vec<_> = sse_data_payloads(mk_stream(vec![prefix])).collect().await;

        assert_eq!(results.len(), 1, "exactly one (error) item expected");
        match &results[0] {
            Err(LlmError::Parse(msg)) => assert!(msg.contains("maximum buffer size"), "unexpected message: {msg}"),
            other => panic!("expected a Parse error for an unterminated oversized stream, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn rejects_oversized_complete_frames_before_yielding_payloads() {
        let mut frame = b"data: ".to_vec();
        frame.extend(std::iter::repeat_n(b'a', MAX_SSE_BUFFER_BYTES));
        frame.extend_from_slice(b"\n\ndata: later\n\n");
        for chunks in [vec![frame.clone()], vec![frame[..1024].to_vec(), frame[1024..].to_vec()]] {
            let results: Vec<_> = sse_data_payloads(mk_stream(chunks)).collect().await;
            assert_eq!(results.len(), 1);
            assert!(matches!(&results[0], Err(LlmError::Parse(_))));
        }
    }

    #[tokio::test]
    async fn aborts_after_buffer_overflow_ignoring_further_input() {
        // After overflow, later chunks (even valid frames) are dropped — the
        // stream is poisoned and yields only the single error.
        let mut over = b"data: ".to_vec();
        over.extend_from_slice(&vec![b'a'; MAX_SSE_BUFFER_BYTES + 16]);
        let valid = b"data: ok\n\n".to_vec();
        let results: Vec<_> = sse_data_payloads(mk_stream(vec![over, valid])).collect().await;
        assert_eq!(results.len(), 1, "post-overflow input must be ignored");
        assert!(matches!(results[0], Err(LlmError::Parse(_))));
    }
}
