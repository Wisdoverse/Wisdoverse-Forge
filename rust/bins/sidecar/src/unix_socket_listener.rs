//! Unix-domain-socket listener for the CLI relay hook.
//!
//! `hooks/agentforge-relay-hook.cjs` is a thin node script that the wrapped CLI
//! (claude/codex/gemini/opencode) invokes for every hook event. It connects to
//! the shared [`RELAY_SOCKET_PATH`] (`/tmp/agentforge-relay.sock`), writes a
//! **4-byte big-endian length header** followed by the UTF-8 JSON event, then
//! closes. No ack is expected. The sidecar binds that same hardcoded path — the
//! entrypoint and image healthcheck poll it too — so there is no env override to
//! drift out of sync.
//!
//! Historically nothing in the Rust tree bound that socket, so every hook event
//! was silently dropped and the agent console printed
//! `Sidecar relay socket not ready after 5s — events will be lost`. This module
//! restores the listener: it binds the socket, decodes each framed event, and
//! **durably** publishes it through the same HMAC/NATS path native sidecar events
//! use. Durability is **WAL-first**: the event is written to the WAL before the
//! publish attempt and removed once JetStream acknowledges it.

#[cfg(unix)]
use std::path::Path;
#[cfg(any(unix, windows))]
use std::sync::Arc;

#[cfg(any(unix, windows))]
use tokio::io::{AsyncRead, AsyncReadExt};
#[cfg(unix)]
use tokio::net::UnixListener;
#[cfg(all(unix, test))]
use tokio::net::UnixStream;
#[cfg(unix)]
use tokio::sync::{Semaphore, watch};

use crate::publisher::EventPublisher;
use crate::wal::Wal;

/// Reject frames larger than this (DoS guard). Hook events are small JSON blobs;
/// 10 MiB is generous headroom over the hook's own 64K response truncation.
#[cfg(any(unix, windows, test))]
const MAX_FRAME_SIZE: u32 = 10 * 1024 * 1024;

const WAL_ACK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Maximum number of connection-handler tasks that may run concurrently.
///
/// Applying a bound here prevents unbounded task fan-out when a chatty CLI
/// hammers the relay socket. The accept loop itself applies backpressure —
/// `acquire_owned()` waits for a free slot instead of spawning without limit.
#[cfg(unix)]
const MAX_CONCURRENT_RELAY_CONNECTIONS: usize = 256;

/// The Unix socket the CLI relay hook (`agentforge-relay-hook.cjs`) connects to.
///
/// This is a single hardcoded source of truth shared with three other places:
/// the hook's own default (`hooks/agentforge-relay-hook.cjs`), the container
/// entrypoint (`docker/scripts/agent-entrypoint.sh`), and the image healthcheck
/// (`docker/Dockerfile.agent-base`). There is deliberately **no** env override:
/// if the sidecar bound a different path the entrypoint/healthcheck would keep
/// polling this one, report "relay socket not ready", and could mark the
/// container unhealthy.
#[cfg(any(unix, windows, test))]
pub const RELAY_SOCKET_PATH: &str = "/tmp/agentforge-relay.sock";

#[cfg(unix)]
static UMASK_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(unix)]
fn bind_relay_socket_with_owner_umask(path: &Path) -> std::io::Result<UnixListener> {
    // Hold the guard across the umask mutation + bind so a concurrent caller
    // cannot interleave and restore the wrong mask.
    let umask_guard = UMASK_GUARD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // SAFETY: `umask` is an infallible libc call that returns the previous mask.
    // It is process-global; we hold the tightened mask only across this single
    // `bind` and restore it immediately. Callers must invoke this before spawning
    // concurrent tasks (see `bind_relay_listener`) so no other task creates a file
    // during the window.
    let prev_umask = unsafe { libc::umask(0o077 as libc::mode_t) };
    let bind_result = UnixListener::bind(path);
    unsafe { libc::umask(prev_umask) };
    drop(umask_guard);
    bind_result
}

#[cfg(unix)]
fn bind_relay_socket_owner_only(path: &Path) -> std::io::Result<UnixListener> {
    let listener = bind_relay_socket_with_owner_umask(path)?;

    // Refine to the exact owner-only rw intent. Best-effort: with the umask above
    // the node is already 0o700, so a chmod failure leaves it owner-only (not a
    // world-accessible hole) — log and continue rather than fail startup.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            tracing::warn!(error = %err, "Failed to chmod relay socket to 0o600 (umask already restricts it to 0o700)");
        }
    }
    Ok(listener)
}

/// Remove any stale socket and bind the relay listener **owner-only**. Call this
/// from the main task **before spawning any other task**, so the brief
/// process-global umask change in [`bind_relay_socket_owner_only`] runs while the
/// process is effectively single-threaded and cannot affect concurrent file
/// creation (F062/F065). The returned listener is then served by [`run`].
#[cfg(unix)]
pub fn bind_relay_listener(socket_path: &str) -> anyhow::Result<UnixListener> {
    let path = Path::new(socket_path);

    // Remove a stale socket left by a previous (possibly SIGKILLed) sidecar so
    // bind() doesn't fail with EADDRINUSE.
    if path.exists()
        && let Err(err) = std::fs::remove_file(path)
    {
        tracing::warn!(error = %err, socket = %socket_path, "Failed to remove stale relay socket");
    }

    let listener = bind_relay_socket_owner_only(path)?;
    tracing::info!(socket = %socket_path, "Relay socket listener bound");
    Ok(listener)
}

/// Serve framed hook events on a pre-bound relay listener until shutdown.
///
/// Accepts connections on the pre-bound `listener` in a loop; each connection is
/// handled on its own task so a slow or malformed peer cannot stall the listener.
/// On shutdown the socket file at `socket_path` is removed. The socket is bound
/// owner-only by [`bind_relay_listener`] before any task spawns.
#[cfg(unix)]
pub async fn run(
    listener: UnixListener,
    socket_path: &str,
    publisher: Arc<EventPublisher>,
    wal: Arc<Wal>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let path = Path::new(socket_path);

    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_RELAY_CONNECTIONS));

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                // Sender dropped or shutdown signalled — either way, stop.
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _addr)) => {
                        let publisher = publisher.clone();
                        let wal = wal.clone();
                        // Acquire a permit before spawning; the accept loop
                        // blocks here when MAX_CONCURRENT_RELAY_CONNECTIONS tasks
                        // are already running, bounding fan-out.
                        let permit = match semaphore.clone().acquire_owned().await {
                            Ok(permit) => permit,
                            Err(err) => {
                                // The semaphore is never closed in this loop, so this is
                                // unreachable in practice — degrade gracefully instead of
                                // panicking the whole listener task if it ever is.
                                tracing::warn!(error = %err, "Relay connection semaphore closed; skipping connection");
                                continue;
                            }
                        };
                        tokio::spawn(async move {
                            // Permit is held for the lifetime of this task and
                            // released automatically when the task completes.
                            let _permit = permit;
                            if let Err(err) = handle_connection(stream, publisher, wal).await {
                                tracing::warn!(error = %err, "Relay connection handling failed");
                            }
                        });
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "Relay socket accept failed");
                    }
                }
            }
        }
    }

    // Best-effort cleanup so a restart binds cleanly.
    if let Err(err) = std::fs::remove_file(path) {
        tracing::debug!(error = %err, socket = %socket_path, "Relay socket already removed on shutdown");
    }
    tracing::info!("Relay socket listener stopped");
    Ok(())
}

/// Read one length-prefixed frame from `stream`, decode it, and durably publish.
#[cfg(any(unix, windows))]
pub(crate) async fn handle_connection<S: AsyncRead + Unpin>(
    mut stream: S,
    publisher: Arc<EventPublisher>,
    wal: Arc<Wal>,
) -> anyhow::Result<()> {
    // 4-byte big-endian length header.
    let mut header = [0u8; 4];
    tokio::time::timeout(std::time::Duration::from_secs(2), stream.read_exact(&mut header)).await??;
    let len = u32::from_be_bytes(header);

    if len > MAX_FRAME_SIZE {
        anyhow::bail!("relay frame too large: {len} bytes (max {MAX_FRAME_SIZE})");
    }

    let mut buf = vec![0u8; len as usize];
    tokio::time::timeout(std::time::Duration::from_secs(2), stream.read_exact(&mut buf)).await??;

    let value = match decode_frame(&buf) {
        Ok(value) => value,
        Err(err) => {
            // Malformed JSON: log and drop this connection only — the listener
            // survives so a single bad hook payload can't take down event relay.
            tracing::warn!(error = %err, "Discarding malformed relay frame");
            return Ok(());
        }
    };

    let event_type = value.get("type").and_then(|t| t.as_str()).unwrap_or("unknown").to_string();

    durably_publish(&publisher, &wal, &event_type, value).await;
    Ok(())
}

/// Decode a frame body into a JSON value. Pure and exhaustively unit-tested.
#[cfg(any(unix, windows, test))]
fn decode_frame(body: &[u8]) -> Result<serde_json::Value, serde_json::Error> {
    serde_json::from_slice(body)
}

/// Build a WAL record in the exact shape `main.rs`'s startup/periodic replay
/// expects: `{"payload":{"event_type":..,"data":..}}`. Keeping this aligned with
/// the replay reader is load-bearing — a mismatch means the buffered event is
/// silently skipped on replay.
#[cfg(any(unix, windows, test))]
fn wal_record(event_type: &str, data: &serde_json::Value) -> Vec<u8> {
    let record = serde_json::json!({
        "payload": {
            "event_type": event_type,
            "data": data,
        }
    });
    // json!() of owned/borrowed values never fails to serialize.
    serde_json::to_vec(&record).unwrap_or_default()
}

#[derive(Debug, PartialEq, Eq)]
enum WalAction {
    Ack,
    Keep,
}

#[cfg(any(unix, windows))]
async fn durably_publish(publisher: &EventPublisher, wal: &Wal, event_type: &str, data: serde_json::Value) {
    let data = match publisher.prepare_hook_event(event_type, data) {
        Ok(data) => data,
        Err(err) => {
            tracing::warn!(error = %err, event_type, "Rejecting relay event before WAL admission");
            return;
        }
    };
    let record = wal_record(event_type, &data);
    let wal_path = match wal.append(&record).await {
        Ok(Some(path)) => path,
        Ok(None) => {
            // WAL is full — the event was already counted as dropped with a
            // warning logged by `append`; do not attempt an unbuffered publish
            // (that would undermine backpressure) and do not treat this as an error.
            return;
        }
        Err(err) => {
            // We couldn't even persist — fall back to a best-effort publish so
            // the event isn't dropped outright, but we can't guarantee delivery.
            tracing::error!(error = %err, event_type, "Failed to write relay event to WAL — attempting unbuffered publish");
            if let Err(pub_err) = publisher.publish(event_type, data).await {
                tracing::error!(error = %pub_err, event_type, "Unbuffered relay publish failed — event lost");
            }
            return;
        }
    };

    match attempt_durable_publish(publisher, event_type, data).await {
        WalAction::Ack => {
            tracing::debug!(event_type, "JetStream acknowledged relay event");
            if let Err(err) = wal.acknowledge(&wal_path).await {
                tracing::warn!(error = %err, event_type, "JetStream acknowledged relay event but WAL cleanup failed — drain will re-send the same event identity");
            }
        }
        WalAction::Keep => {
            // Record stays on disk; periodic drain retries on reconnect.
        }
    }
}

type PublishResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

trait WalPublisher {
    fn publish_and_wait_for_ack(
        &self,
        event_type: &str,
        data: serde_json::Value,
    ) -> impl std::future::Future<Output = PublishResult> + Send;
}

impl WalPublisher for EventPublisher {
    async fn publish_and_wait_for_ack(&self, event_type: &str, data: serde_json::Value) -> PublishResult {
        EventPublisher::publish_and_wait_for_ack(self, event_type, data).await
    }
}

async fn attempt_durable_publish(
    publisher: &impl WalPublisher,
    event_type: &str,
    data: serde_json::Value,
) -> WalAction {
    match tokio::time::timeout(WAL_ACK_TIMEOUT, publisher.publish_and_wait_for_ack(event_type, data)).await {
        Ok(Ok(())) => WalAction::Ack,
        Ok(Err(err)) => {
            tracing::warn!(error = %err, event_type, "JetStream publish was not acknowledged — keeping WAL record");
            WalAction::Keep
        }
        Err(_) => {
            tracing::warn!(
                event_type,
                timeout_secs = WAL_ACK_TIMEOUT.as_secs(),
                "JetStream acknowledgment timed out — keeping WAL record"
            );
            WalAction::Keep
        }
    }
}

/// Retry eligible WAL records during startup and periodic drain.
pub(crate) async fn drain_wal(wal: &Wal, publisher: &EventPublisher) {
    drain_wal_with_publisher(wal, publisher).await;
}

async fn drain_wal_with_publisher(wal: &Wal, publisher: &impl WalPublisher) {
    // Skip records younger than the confirm-handoff timeout: the live relay path
    // may still be publishing them, and re-publishing here would duplicate the
    // event (F066). A record the live path failed to confirm ages past this
    // window and is retried on a later drain.
    let entries = match wal.replay_older_than(WAL_ACK_TIMEOUT).await {
        Ok(entries) => entries,
        Err(err) => {
            tracing::warn!(error = %err, "Failed to read WAL for drain");
            return;
        }
    };
    for (path, entry) in entries {
        let msg = match serde_json::from_slice::<serde_json::Value>(&entry) {
            Ok(msg) => msg,
            Err(err) => {
                tracing::warn!(error = %err, path = %path.display(), "Failed to deserialize WAL entry, skipping");
                continue;
            }
        };
        let event_type = msg["payload"]["event_type"].as_str().unwrap_or("unknown").to_string();
        let data = msg["payload"]["data"].clone();
        match attempt_durable_publish(publisher, &event_type, data).await {
            WalAction::Ack => {
                if let Err(err) = wal.acknowledge(&path).await {
                    tracing::warn!(error = %err, path = %path.display(), "Failed to acknowledge WAL entry");
                }
            }
            WalAction::Keep => {
                tracing::debug!(path = %path.display(), "WAL entry not confirmed — keeping for next drain");
            }
        }
    }
}

/// Decide whether the periodic WAL-drain task should attempt a drain this tick.
/// Pure so the decision can be unit-tested without a live NATS connection.
///
/// We only drain when NATS is connected **and** the WAL has pending entries.
/// Draining while disconnected would just re-buffer every record; skipping the
/// empty case avoids needless directory scans.
pub fn should_drain(nats_connected: bool, pending_wal_entries: usize) -> bool {
    nats_connected && pending_wal_entries > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_frame_happy_path() {
        let body = br#"{"type":"pre_tool_use","sessionId":"s1","id":"e1"}"#;
        let value = decode_frame(body).expect("valid JSON decodes");
        assert_eq!(value["type"], "pre_tool_use");
        assert_eq!(value["sessionId"], "s1");
    }

    #[test]
    fn decode_frame_rejects_malformed_json() {
        let body = b"{not valid json";
        assert!(decode_frame(body).is_err());
    }

    #[test]
    fn decode_frame_rejects_truncated_utf8() {
        // 0xFF is never valid UTF-8 / JSON.
        let body = &[0xff, 0xfe, 0xfd];
        assert!(decode_frame(body).is_err());
    }

    #[test]
    fn decode_frame_accepts_empty_object() {
        let value = decode_frame(b"{}").expect("empty object is valid");
        assert!(value.is_object());
        // Missing `type` → caller defaults to "unknown".
        assert!(value.get("type").is_none());
    }

    #[test]
    fn event_type_defaults_to_unknown_when_absent() {
        let value = decode_frame(b"{\"sessionId\":\"s1\"}").unwrap();
        let event_type = value.get("type").and_then(|t| t.as_str()).unwrap_or("unknown");
        assert_eq!(event_type, "unknown");
    }

    #[test]
    fn max_frame_size_is_ten_mebibytes() {
        // Pins the cap; a header over it is rejected by the length check in
        // handle_connection (this constant is the single source of truth).
        assert_eq!(MAX_FRAME_SIZE, 10 * 1024 * 1024);
    }

    #[test]
    fn wal_record_matches_replay_reader_shape() {
        // main.rs replay reads msg["payload"]["event_type"] and
        // msg["payload"]["data"] — this record MUST round-trip through that path.
        let data = serde_json::json!({"tool": "Bash", "sessionId": "s1"});
        let bytes = wal_record("pre_tool_use", &data);
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["payload"]["event_type"], "pre_tool_use");
        assert_eq!(parsed["payload"]["data"]["tool"], "Bash");
        assert_eq!(parsed["payload"]["data"]["sessionId"], "s1");
    }

    #[test]
    fn should_drain_only_when_connected_and_nonempty() {
        assert!(should_drain(true, 1));
        assert!(should_drain(true, 100));
        assert!(!should_drain(true, 0)); // connected but empty
        assert!(!should_drain(false, 5)); // entries but disconnected
        assert!(!should_drain(false, 0)); // neither
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn prop_concurrency_timing_relay_socket_is_owner_only_from_bind() {
        use std::io::ErrorKind;
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::Builder::new().permissions(std::fs::Permissions::from_mode(0o700)).tempdir().unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(tmp.path()) & 0o077, 0, "private fixture directory");

        let directory_mode = |name| {
            let _guard = UMASK_GUARD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let path = tmp.path().join(name);
            std::fs::create_dir(&path).unwrap();
            mode(&path)
        };
        let ambient_mode = directory_mode("before");

        let stale = tmp.path().join("stale.sock");
        let listener = bind_relay_socket_with_owner_umask(&stale).expect("bind before chmod");
        assert_eq!(mode(&stale), 0o700, "mode at bind");
        assert_eq!(directory_mode("after-bind"), ambient_mode, "umask after bind");
        drop(listener);

        let fresh = tmp.path().join("fresh.sock");
        for (socket, observation) in [(&fresh, "after-fresh"), (&stale, "after-stale")] {
            let _listener = bind_relay_listener(socket.to_str().unwrap()).expect("bind relay listener");
            assert_eq!(mode(socket), 0o600, "final mode {observation}");
            assert_eq!(directory_mode(observation), ambient_mode, "umask {observation}");
        }

        let missing = tmp.path().join("missing/relay.sock");
        let error = bind_relay_listener(missing.to_str().unwrap()).unwrap_err();
        let error = error.downcast_ref::<std::io::Error>().expect("listener forwards the bind error");
        assert_eq!(error.kind(), ErrorKind::NotFound);
        assert_eq!(directory_mode("after-error"), ambient_mode, "umask after bind error");
    }

    #[test]
    fn relay_socket_path_matches_shared_default() {
        // The const must equal the hardcoded path the hook, entrypoint, and
        // healthcheck all use — there is no env override to reconcile.
        assert_eq!(RELAY_SOCKET_PATH, "/tmp/agentforge-relay.sock");
    }

    #[tokio::test]
    async fn wal_buffering_round_trips_through_drain_shape() {
        let tmp = tempfile::tempdir().unwrap();
        let wal = Wal::new(Some(tmp.path().to_str().unwrap()));

        // What durably_publish() writes before a publish attempt.
        let data = serde_json::json!({"sessionId": "s1", "id": "e1"});
        let path =
            wal.append(&wal_record("session_start", &data)).await.unwrap().expect("append succeeds within capacity");
        assert!(path.exists(), "append returns the path of the written record");

        assert_eq!(wal.pending_count().await.unwrap(), 1);
        let entries = wal.replay().await.unwrap();
        // main.rs drain reads msg["payload"]["event_type"] / ["data"].
        let parsed: serde_json::Value = serde_json::from_slice(&entries[0].1).unwrap();
        assert_eq!(parsed["payload"]["event_type"], "session_start");
        assert_eq!(parsed["payload"]["data"]["sessionId"], "s1");
        assert_eq!(parsed["payload"]["data"]["id"], "e1");
    }

    #[cfg(unix)]
    async fn expire_relay_ack_timeouts(wal: &Wal, records: usize) {
        while wal.pending_cached() < records {
            tokio::task::yield_now().await;
        }

        // On the current-thread runtime, each handler starts its publish timeout in the poll that increments the count.
        tokio::time::pause();
        tokio::time::advance(WAL_ACK_TIMEOUT).await;
        tokio::time::resume();
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn handle_connection_keeps_wal_record_without_broker_ack() {
        use tokio::io::AsyncWriteExt;

        let tmp = tempfile::tempdir().unwrap();
        let wal = Arc::new(Wal::new(Some(tmp.path().to_str().unwrap())));

        let client = async_nats::ConnectOptions::new()
            .connection_timeout(std::time::Duration::from_millis(50))
            .retry_on_initial_connect()
            .connect("nats://127.0.0.1:1")
            .await
            .expect("lazy connect builds a client without contacting the server");
        let publisher = Arc::new(EventPublisher::new(
            client,
            "00000000-0000-0000-0000-000000000001".to_string(),
            "test-secret",
            Some("claude".to_string()),
            agentforge_core::RuntimeKind::Cli,
        ));

        let sock_path = tmp.path().join("relay.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let pub_clone = publisher.clone();
        let wal_clone = wal.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            handle_connection(stream, pub_clone, wal_clone).await
        });

        let mut client_stream = UnixStream::connect(&sock_path).await.unwrap();
        let event = br#"{"type":"session_start","sessionId":"s1","id":"e1"}"#;
        let header = (event.len() as u32).to_be_bytes();
        client_stream.write_all(&header).await.unwrap();
        client_stream.write_all(event).await.unwrap();
        client_stream.flush().await.unwrap();
        drop(client_stream);

        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            expire_relay_ack_timeouts(&wal, 1).await;
            assert!(server.await.unwrap().is_ok());
        })
        .await
        .expect("relay connection did not finish");
        assert_eq!(wal.pending_count().await.unwrap(), 1);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn prop_concurrency_timing_wal_drain_requires_broker_ack() {
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::sync::Notify;

        #[derive(Default)]
        struct ControlledPublisher {
            events: Mutex<Vec<(String, serde_json::Value)>>,
            publish_started: Notify,
            release_ack: Notify,
            confirm: AtomicBool,
        }

        impl WalPublisher for ControlledPublisher {
            async fn publish_and_wait_for_ack(&self, event_type: &str, data: serde_json::Value) -> PublishResult {
                self.events.lock().unwrap().push((event_type.to_owned(), data));
                self.publish_started.notify_one();
                self.release_ack.notified().await;
                if self.confirm.load(Ordering::Relaxed) {
                    Ok(())
                } else {
                    Err(std::io::Error::other("test broker did not acknowledge publish").into())
                }
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let wal = Wal::new(Some(tmp.path().to_str().unwrap()));
        let data = serde_json::json!({"sessionId": "s1", "id": "e1"});
        let record = wal_record("session_start", &data);
        let path = wal.append(&record).await.unwrap().expect("WAL has capacity");
        let timestamp = (chrono::Utc::now() - chrono::Duration::hours(1)).timestamp_nanos_opt().unwrap();
        let aged = tmp.path().join(format!("{timestamp}.json"));
        tokio::fs::rename(path, &aged).await.unwrap();
        assert_eq!(wal.replay_older_than(WAL_ACK_TIMEOUT).await.unwrap(), vec![(aged.clone(), record.clone())]);

        let publisher = ControlledPublisher::default();
        for (reply, expected_publishes) in [(None, 1), (Some(false), 2), (Some(true), 3)] {
            publisher.confirm.store(reply == Some(true), Ordering::Relaxed);
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                tokio::join!(drain_wal_with_publisher(&wal, &publisher), async {
                    publisher.publish_started.notified().await;
                    assert_eq!(
                        *publisher.events.lock().unwrap(),
                        vec![("session_start".into(), data.clone()); expected_publishes]
                    );
                    assert_eq!(tokio::fs::read(&aged).await.unwrap(), record);
                    assert_eq!((wal.pending_cached(), wal.pending_count().await.unwrap()), (1, 1));
                    if reply.is_some() {
                        publisher.release_ack.notify_one();
                    } else {
                        tokio::time::pause();
                        tokio::time::advance(std::time::Duration::from_secs(5)).await;
                        tokio::time::resume();
                    }
                });
            })
            .await
            .expect("drain must attempt the aged event");

            if reply == Some(true) {
                assert!(!tokio::fs::try_exists(&aged).await.unwrap());
                assert_eq!((wal.pending_cached(), wal.pending_count().await.unwrap()), (0, 0));
            } else {
                assert_eq!(tokio::fs::read(&aged).await.unwrap(), record);
                assert_eq!((wal.pending_cached(), wal.pending_count().await.unwrap()), (1, 1));
            }
        }

        drain_wal_with_publisher(&wal, &publisher).await;
        assert_eq!(publisher.events.lock().unwrap().len(), 3);
        assert_eq!((wal.pending_cached(), wal.pending_count().await.unwrap()), (0, 0));
    }

    #[cfg(all(feature = "nats-test", any(unix, windows)))]
    #[tokio::test]
    async fn prop_idempotency_dedup_wal_drain_defers_live_records() -> anyhow::Result<()> {
        let url = std::env::var("NATS_TEST_URL").expect("set NATS_TEST_URL to a disposable JetStream broker");
        let client = async_nats::connect(url).await?;
        let js = async_nats::jetstream::new(client.clone());
        let id = uuid::Uuid::now_v7();
        let stream_name = format!("WAL_DRAIN_{}", id.simple());
        let subject = format!("events.ingest.cli.{id}");
        let barrier = format!("test.wal-drain.{id}");
        let publisher =
            EventPublisher::new(client, id.to_string(), "test-secret", None, agentforge_core::RuntimeKind::Cli);
        let tmp = tempfile::tempdir()?;
        let wal = Wal::new(Some(tmp.path().to_str().unwrap()));
        let data = serde_json::json!({"sessionId": "s1", "id": "missing-stream"});
        let record = wal_record("session_start", &data);
        let path = wal.append(&record).await?.expect("WAL has capacity");
        let timestamp = (chrono::Utc::now() - chrono::Duration::hours(1)).timestamp_nanos_opt().unwrap();
        let aged = tmp.path().join(format!("{timestamp}.json"));
        tokio::fs::rename(path, &aged).await?;
        drain_wal(&wal, &publisher).await;
        assert_eq!((wal.pending_cached(), wal.pending_count().await?), (1, 1));
        assert_eq!(tokio::fs::read(&aged).await?, record);

        let stream = js
            .create_stream(async_nats::jetstream::stream::Config {
                name: stream_name.clone(),
                subjects: vec![subject, barrier.clone()],
                storage: async_nats::jetstream::stream::StorageType::Memory,
                ..Default::default()
            })
            .await?;
        drain_wal(&wal, &publisher).await;
        assert_eq!((wal.pending_cached(), wal.pending_count().await?), (0, 0));
        assert!(!tokio::fs::try_exists(&aged).await?);
        drain_wal(&wal, &publisher).await;
        let marker = js.publish(barrier.clone(), Default::default()).await?.await?.sequence;
        assert_eq!(marker, 2, "one accepted event before the marker");
        let message = stream.get_raw_message(1).await?;
        let event: serde_json::Value = serde_json::from_slice(&message.payload)?;
        assert_eq!(event["payload"], serde_json::json!({"event_type": "session_start", "data": data}));
        let live = serde_json::json!({"sessionId": "s1", "id": "live-path"});
        durably_publish(&publisher, &wal, "tool_result", live.clone()).await;
        assert_eq!((wal.pending_cached(), wal.pending_count().await?), (0, 0));
        let message = stream.get_raw_message(marker + 1).await?;
        let event: serde_json::Value = serde_json::from_slice(&message.payload)?;
        assert_eq!(event["payload"], serde_json::json!({"event_type": "tool_result", "data": live}));
        let next_marker = js.publish(barrier.clone(), Default::default()).await?.await?.sequence;
        assert_eq!(next_marker, marker + 2);
        let mut next_sequence = next_marker + 1;

        const RECORDS: u64 = 4;
        for mask in 0..(1 << RECORDS) {
            let tmp = tempfile::tempdir()?;
            let wal = Wal::new(Some(tmp.path().to_str().unwrap()));
            let old_nanos = (chrono::Utc::now() - chrono::Duration::hours(1)).timestamp_nanos_opt().unwrap();
            let (recent, recovered): (Vec<u64>, Vec<u64>) = (0..RECORDS).partition(|id| mask & (1 << id) != 0);
            let mut recent_paths = Vec::new();
            for id in 0..RECORDS {
                let record = wal_record("session_start", &serde_json::json!({"sessionId": "s1", "id": id.to_string()}));
                let path = wal.append(&record).await?.expect("WAL has capacity");
                let aged = tmp.path().join(format!("{}.json", old_nanos + id as i64));
                if recent.contains(&id) {
                    recent_paths.push((path, aged));
                } else {
                    tokio::fs::rename(path, aged).await?;
                }
            }

            for (phase, expected) in [(0, recovered), (1, recent), (2, Vec::new())] {
                if phase == 1 {
                    for (path, aged) in recent_paths.drain(..) {
                        tokio::fs::rename(path, aged).await?;
                    }
                }
                drain_wal(&wal, &publisher).await;

                // The broker sequences this marker after every PUB from this drain.
                let end_sequence = js.publish(barrier.clone(), Default::default()).await?.await?.sequence;
                let mut actual = Vec::new();
                for sequence in next_sequence..end_sequence {
                    let message = stream.get_raw_message(sequence).await?;
                    let event: serde_json::Value = serde_json::from_slice(&message.payload)?;
                    actual.push(event["payload"]["data"]["id"].as_str().expect("event ID").to_owned());
                }
                actual.sort_unstable();
                let expected: Vec<_> = expected.iter().map(u64::to_string).collect();
                assert_eq!(actual, expected, "recent record mask {mask:04b}, drain phase {phase}");
                next_sequence = end_sequence + 1;
            }
        }

        js.delete_stream(stream_name).await?;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn prop_contract_drift_relay_listener_persists_framed_events() -> anyhow::Result<()> {
        use tokio::io::AsyncWriteExt;

        let tmp = tempfile::tempdir()?;
        let wal = Arc::new(Wal::new(Some(tmp.path().to_str().unwrap())));
        let inactive_broker = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let client = async_nats::ConnectOptions::new()
            .connection_timeout(std::time::Duration::from_millis(50))
            .retry_on_initial_connect()
            .connect(format!("nats://{}", inactive_broker.local_addr()?))
            .await?;
        let publisher = Arc::new(EventPublisher::new(
            client,
            uuid::Uuid::now_v7().to_string(),
            "test-secret",
            None,
            agentforge_core::RuntimeKind::Cli,
        ));

        let socket = tmp.path().join("relay.sock");
        let listener = UnixListener::bind(&socket)?;
        let (shutdown, shutdown_rx) = watch::channel(false);
        let service = {
            let socket = socket.clone();
            let wal = wal.clone();
            tokio::spawn(async move { run(listener, socket.to_str().unwrap(), publisher, wal, shutdown_rx).await })
        };

        let mut expected = Vec::new();
        let mut peers = tokio::task::JoinSet::new();
        for (split, event_type, id, text) in [
            (1, "session_start", "early", "Grüße".to_owned()),
            (2, "post_tool_use", "middle", "世界".repeat(150)),
            (3, "session_start", "last", "こんにちは 🌿".to_owned()),
        ] {
            let data = serde_json::json!({"type": event_type, "sessionId": "s1", "id": id, "text": text});
            let body = serde_json::to_vec(&data)?;
            let header = (body.len() as u32).to_be_bytes();
            let utf8_split = body.iter().position(|byte| !byte.is_ascii()).unwrap() + 1;
            expected.push(serde_json::json!({"event_type": event_type, "data": data}));
            let socket = socket.clone();
            peers.spawn(async move {
                let mut stream = UnixStream::connect(socket).await?;
                stream.write_all(&header[..split]).await?;
                tokio::task::yield_now().await;
                stream.write_all(&header[split..]).await?;
                stream.write_all(&body[..utf8_split]).await?;
                tokio::task::yield_now().await;
                stream.write_all(&body[utf8_split..]).await?;
                stream.shutdown().await?;
                let mut response = Vec::new();
                stream.read_to_end(&mut response).await?;
                assert!(response.is_empty());
                Ok::<_, std::io::Error>(())
            });
        }
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            expire_relay_ack_timeouts(&wal, expected.len()).await;
            while let Some(peer) = peers.join_next().await {
                peer??;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;

        let entries = wal.replay().await?;
        let mut actual = entries
            .into_iter()
            .map(|(_, record)| {
                serde_json::from_slice::<serde_json::Value>(&record).map(|event| event["payload"].clone())
            })
            .collect::<Result<Vec<_>, _>>()?;
        actual.sort_by_key(|event| event["data"]["id"].as_str().unwrap().to_owned());
        expected.sort_by_key(|event| event["data"]["id"].as_str().unwrap().to_owned());
        assert_eq!(actual, expected);
        assert_eq!((wal.pending_cached(), wal.pending_count().await?), (3, 3));

        shutdown.send(true)?;
        tokio::time::timeout(std::time::Duration::from_secs(2), service).await???;
        assert!(!socket.exists());
        drop(inactive_broker);
        Ok(())
    }

    /// An oversize length header is rejected without reading the (unsent) body.
    #[cfg(unix)]
    #[tokio::test]
    async fn handle_connection_rejects_oversize_frame() {
        use tokio::io::AsyncWriteExt;

        let tmp = tempfile::tempdir().unwrap();
        let wal = Arc::new(Wal::new(Some(tmp.path().to_str().unwrap())));
        let client = async_nats::ConnectOptions::new()
            .connection_timeout(std::time::Duration::from_millis(50))
            .retry_on_initial_connect()
            .connect("nats://127.0.0.1:1")
            .await
            .unwrap();
        let publisher = Arc::new(EventPublisher::new(
            client,
            "00000000-0000-0000-0000-000000000001".to_string(),
            "test-secret",
            Some("claude".to_string()),
            agentforge_core::RuntimeKind::Cli,
        ));

        let sock_path = tmp.path().join("relay.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            // Expect an Err (frame too large) — handle_connection returns it.
            handle_connection(stream, publisher, wal).await
        });

        let mut client_stream = UnixStream::connect(&sock_path).await.unwrap();
        let header = (MAX_FRAME_SIZE + 1).to_be_bytes();
        client_stream.write_all(&header).await.unwrap();
        client_stream.flush().await.unwrap();
        drop(client_stream);

        let result = server.await.unwrap();
        assert!(result.is_err(), "oversize frame must be rejected");
    }

    /// A malformed JSON body is dropped (Ok, not Err) and nothing is buffered —
    /// the listener survives a bad payload.
    #[cfg(unix)]
    #[tokio::test]
    async fn handle_connection_drops_malformed_json_without_buffering() {
        use tokio::io::AsyncWriteExt;

        let tmp = tempfile::tempdir().unwrap();
        let wal = Arc::new(Wal::new(Some(tmp.path().to_str().unwrap())));
        let client = async_nats::ConnectOptions::new()
            .connection_timeout(std::time::Duration::from_millis(50))
            .retry_on_initial_connect()
            .connect("nats://127.0.0.1:1")
            .await
            .unwrap();
        let publisher = Arc::new(EventPublisher::new(
            client,
            "00000000-0000-0000-0000-000000000001".to_string(),
            "test-secret",
            Some("claude".to_string()),
            agentforge_core::RuntimeKind::Cli,
        ));

        let sock_path = tmp.path().join("relay.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let wal_check = wal.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            handle_connection(stream, publisher, wal).await
        });

        let mut client_stream = UnixStream::connect(&sock_path).await.unwrap();
        let body = b"{not json";
        let header = (body.len() as u32).to_be_bytes();
        client_stream.write_all(&header).await.unwrap();
        client_stream.write_all(body).await.unwrap();
        client_stream.flush().await.unwrap();
        drop(client_stream);

        // Malformed JSON is handled gracefully (Ok), not buffered.
        assert!(server.await.unwrap().is_ok());
        assert_eq!(wal_check.pending_count().await.unwrap(), 0);
    }
}
