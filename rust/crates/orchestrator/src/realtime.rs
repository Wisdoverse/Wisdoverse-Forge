use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agentforge_core::ws_protocol::ServerMessage;
use axum::Router;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::auth::{self, AuthContext};
use crate::state::AppState;

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(rename = "orgId", default, skip_serializing_if = "String::is_empty")]
    pub org_id: String,
    pub payload: Value,
}

impl Event {
    /// Wraps a typed `{type, orgId, payload}` protocol frame, so the tag and
    /// payload shape come from `ServerMessage` rather than a local literal.
    pub fn from_frame(frame: &ServerMessage) -> Self {
        // Serializing a fixed-shape frame cannot fail.
        let mut value = frame.to_frame_value().expect("ServerMessage serialization is infallible");
        let text_field = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        let kind = text_field("type");
        let org_id = text_field("orgId");
        let payload = value.get_mut("payload").map(Value::take).unwrap_or(Value::Null);
        Self { kind, org_id, payload }
    }
}

struct Client {
    org_id: String,
    tx: mpsc::Sender<Event>,
}

/// The NATS subject a `Broadcaster` event is relayed on. Mirrors VERBATIM the
/// `broadcast.{org_uuid}` subject the main API/jobs publishers use and the main
/// API's `/ws` forwarder relays to browser clients, so a relayed orchestrator
/// event reaches the existing browser socket with no main-API change.
fn broadcast_subject(org_id: &str) -> String {
    format!("broadcast.{org_id}")
}

/// Metric names for the NATS relay; `docs/guides/configuration.md` lists them.
const RELAY_CONNECTED: &str = "orchestrator_realtime_relay_connected";
const RELAY_STATE_CHANGES: &str = "orchestrator_realtime_relay_state_changes_total";
const RELAY_DROPPED: &str = "orchestrator_realtime_relay_dropped_total";

/// The numbers behind the relay's NATS connection; `docs/guides/configuration.md` quotes them.
///
/// Recovery is async-nats' own (0.53.0): with `retry_on_initial_connect` the client is
/// returned at once and connects in the background (`lib.rs:1087-1127`), and a connected
/// client reconnects by itself after a loss (`lib.rs:985-995`), both forever while
/// `max_reconnects` stays unset (`options.rs:134`, `connector.rs:804-834`).
#[derive(Clone, Copy, Debug)]
struct RelayTimings {
    /// One TCP connect plus handshake to one resolved address (crate default 5 s). The crate
    /// resolves DNS outside it and applies it per address (`connector.rs:978-1004`); with TLS
    /// each address may wait once more for an INFO after the first PONG, inside the same
    /// per-address loop (`connector.rs:996-1004`, `:1492`).
    connect_timeout: Duration,
    /// Delay before the second retry; doubles per failed attempt up to `backoff_max`.
    backoff_min: Duration,
    backoff_max: Duration,
    /// A silent connection is dropped after three unanswered PINGs (`lib.rs:235`, `:520-534`).
    ping_interval: Duration,
    /// Everything one publish may take.
    publish_timeout: Duration,
    /// Longest gap between two samples of the live state, in case the client's event channel
    /// (128 slots, full = dropped, `lib.rs:1048`) lost the event that would have woken one.
    reconcile_interval: Duration,
}

impl RelayTimings {
    const DEFAULT: Self = Self {
        connect_timeout: Duration::from_secs(2),
        backoff_min: Duration::from_millis(250),
        backoff_max: Duration::from_secs(4),
        ping_interval: Duration::from_secs(5),
        publish_timeout: Duration::from_secs(1),
        reconcile_interval: Duration::from_secs(5),
    };

    /// Longest time from "NATS is reachable" to "the relay is connected", once the old
    /// connection is known to be gone, for one configured server whose name resolves to
    /// `addresses` addresses, DNS resolution not included: an attempt that started just
    /// before may still fail, then one backoff wait, then an attempt that succeeds. Each
    /// attempt tries every address with its own timeout, and with TLS each address may wait
    /// one more timeout for the INFO after the first PONG.
    #[cfg(test)]
    fn recovery_bound(&self, addresses: u32, tls: bool) -> Duration {
        let per_address = self.connect_timeout * (1 + u32::from(tls));
        per_address * addresses * 2 + self.backoff_max
    }

    /// Longest time for a connection that stops answering without closing to be dropped.
    #[cfg(test)]
    fn silent_detection_bound(&self) -> Duration {
        self.ping_interval * 3
    }

    /// Delay before connection attempt `attempts` (1-based, reset on every success). The first
    /// is immediate; later ones use equal jitter (half fixed, half random) up to `backoff_max`.
    fn backoff(&self, attempts: usize) -> Duration {
        if attempts <= 1 {
            return Duration::ZERO;
        }
        let ceiling = self.backoff_min.saturating_mul(1 << (attempts - 2).min(16)).min(self.backoff_max);
        ceiling.mul_f64(0.5 + rand::random::<f64>() / 2.0)
    }
}

/// The relay state last recorded by [`relay_monitor`].
const UNKNOWN: u8 = 0;
const CONNECTED: u8 = 1;
const UNAVAILABLE: u8 = 2;

/// Shared by the client's event callback and [`relay_monitor`].
#[derive(Default)]
struct RelayState {
    /// Wakes the monitor; a wake while it is busy is kept as a permit.
    wake: tokio::sync::Notify,
    /// The last failed connection attempt's error, for the next "unavailable" line.
    last_error: Mutex<Option<String>>,
    /// The state the latest connection event implies (`UNKNOWN` once the monitor took it).
    implied: std::sync::atomic::AtomicU8,
    /// Test hook: behave as if the client's event channel dropped every event.
    #[cfg(test)]
    ignore_events: std::sync::atomic::AtomicBool,
}

/// The client's event callback. It only wakes [`relay_monitor`], which records the live state,
/// so an event that arrives late or never cannot make the recorded state wrong.
async fn on_relay_event(state: Arc<RelayState>, event: async_nats::Event) {
    let implied = match event {
        async_nats::Event::Connected => CONNECTED,
        async_nats::Event::Disconnected => UNAVAILABLE,
        // Raised only by a failed connection attempt (async-nats `connector.rs:819-829`).
        async_nats::Event::ClientError(err) => {
            let error = err.to_string();
            tracing::debug!(error, "orchestrator realtime NATS relay connection attempt failed");
            *state.last_error.lock().unwrap_or_else(|p| p.into_inner()) = Some(error);
            UNAVAILABLE
        }
        async_nats::Event::ServerError(err) => {
            tracing::error!(%err, "orchestrator realtime NATS relay: server error (a publish to broadcast.> may have been rejected for this credential)");
            return;
        }
        other => {
            tracing::debug!(event = ?other, "orchestrator realtime NATS relay connection event");
            return;
        }
    };
    #[cfg(test)]
    if state.ignore_events.load(Ordering::SeqCst) {
        return;
    }
    state.implied.store(implied, Ordering::SeqCst);
    state.wake.notify_one();
}

fn is_connected(client: &async_nats::Client) -> bool {
    client.connection_state() == async_nats::connection::State::Connected
}

/// One sample of the live connection state. The gauge always takes the sampled state; the
/// counter and the log line move only when it differs from the last recorded one (counter
/// first, so it never waits on the log writer). So the counter counts observed transitions;
/// a flap shorter than the sampling interval may go uncounted.
fn observe_relay_state(recorded: &mut u8, connected: bool, error: Option<&str>) {
    metrics::gauge!(RELAY_CONNECTED).set(if connected { 1.0 } else { 0.0 });
    let sampled = if connected { CONNECTED } else { UNAVAILABLE };
    if sampled == *recorded {
        return;
    }
    *recorded = sampled;
    metrics::counter!(RELAY_STATE_CHANGES, "state" => if connected { "connected" } else { "unavailable" }).increment(1);
    if connected {
        tracing::info!("orchestrator realtime NATS relay connected");
    } else {
        tracing::warn!(
            error = error.unwrap_or("connection lost"),
            "orchestrator realtime NATS relay unavailable; realtime events are dropped until it reconnects (retrying in the background)"
        );
    }
}

/// Follow-up samples after a client event the first sample disagrees with: async-nats
/// reports `Connected` just before it marks the client connected (`connector.rs:1032-1033`).
const FOLLOW_UP_DELAY: Duration = Duration::from_millis(50);
const FOLLOW_UPS: usize = 3;

/// The only writer of the relay's state-change line, counter and gauge. It samples the live
/// connection state (`sample`) on every client connection event and at least every
/// `reconcile_interval`, so a lost or late event delays the record by at most one interval.
/// When a sample disagrees with the event that woke it, it samples again up to `FOLLOW_UPS`
/// times, `FOLLOW_UP_DELAY` apart, and records only the last sample.
async fn relay_monitor(state: Arc<RelayState>, sample: impl Fn() -> bool, reconcile_interval: Duration) {
    let mut recorded = UNKNOWN;
    loop {
        // Waits first: right after startup the first connection attempt is still running.
        tokio::select! {
            () = tokio::time::sleep(reconcile_interval) => {}
            () = state.wake.notified() => {}
        }
        let implied = state.implied.swap(UNKNOWN, Ordering::SeqCst);
        let mut connected = sample();
        for _ in 0..FOLLOW_UPS {
            if implied == UNKNOWN || (implied == CONNECTED) == connected {
                break;
            }
            tokio::time::sleep(FOLLOW_UP_DELAY).await;
            connected = sample();
        }
        let error = state.last_error.lock().unwrap_or_else(|p| p.into_inner()).take();
        observe_relay_state(&mut recorded, connected, error.as_deref());
    }
}

/// Describe the relay metrics and materialise them at zero.
pub fn register_relay_metrics() {
    metrics::describe_gauge!(RELAY_CONNECTED, "1 while the realtime NATS relay is connected, else 0.");
    metrics::describe_counter!(
        RELAY_STATE_CHANGES,
        "Observed realtime NATS relay state changes, by state (connected/unavailable); the state is sampled on every connection event and at least every 5 s, so a flap shorter than the sampling interval may go uncounted."
    );
    metrics::describe_counter!(
        RELAY_DROPPED,
        "Realtime events not relayed to NATS, by reason (unavailable/publish_failed)."
    );
    metrics::gauge!(RELAY_CONNECTED).set(0.0);
    for state in ["connected", "unavailable"] {
        metrics::counter!(RELAY_STATE_CHANGES, "state" => state).increment(0);
    }
    for reason in ["unavailable", "publish_failed"] {
        metrics::counter!(RELAY_DROPPED, "reason" => reason).increment(0);
    }
}

struct Relay {
    client: async_nats::Client,
    publish_timeout: Duration,
    #[cfg(test)]
    state: Arc<RelayState>,
    monitor: tokio::task::JoinHandle<()>,
    /// Test hook: while locked, spawned publishes wait before their connection check.
    #[cfg(test)]
    publish_gate: Option<Arc<tokio::sync::Mutex<()>>>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.monitor.abort();
    }
}

pub struct Broadcaster {
    next_id: AtomicU64,
    clients: Mutex<HashMap<String, Client>>,
    /// Optional NATS relay. When `Some`, every broadcast is ALSO fire-and-forget
    /// published to `broadcast.{org_id}` so the main API forwards it to browsers
    /// (the orchestrator's own `/ws/events` is loopback-only / not browser
    /// reachable). `None` → in-process-only, today's behavior, no NATS
    /// dependency.
    nats: Option<Relay>,
}

impl Broadcaster {
    pub fn new() -> Self {
        Self { next_id: AtomicU64::new(1), clients: Mutex::new(HashMap::new()), nats: None }
    }

    /// Build a `Broadcaster` that also relays every event to NATS
    /// `broadcast.{org_id}` (best-effort) in addition to its in-process fan-out.
    /// Returns at once, also when NATS is unreachable: the client connects and
    /// reconnects in the background (see [`RelayTimings`]). Only an unusable URL
    /// falls back to in-process-only.
    pub async fn with_nats_url(url: &str) -> Self {
        Self::with_relay(url, RelayTimings::DEFAULT).await
    }

    async fn with_relay(url: &str, timings: RelayTimings) -> Self {
        let state = Arc::new(RelayState::default());
        let callback_state = state.clone();
        let options = async_nats::ConnectOptions::new()
            .retry_on_initial_connect()
            .connection_timeout(timings.connect_timeout)
            .ping_interval(timings.ping_interval)
            .reconnect_delay_callback(move |attempts| timings.backoff(attempts))
            .event_callback(move |event| on_relay_event(callback_state.clone(), event));
        match agentforge_infra::nats::connect_nats_with(url, options).await {
            Ok(client) => {
                let sampled = client.clone();
                let sample = move || is_connected(&sampled);
                let monitor = tokio::spawn(relay_monitor(state.clone(), sample, timings.reconcile_interval));
                let relay = Relay {
                    client,
                    publish_timeout: timings.publish_timeout,
                    #[cfg(test)]
                    state,
                    monitor,
                    #[cfg(test)]
                    publish_gate: None,
                };
                Self { nats: Some(relay), ..Self::new() }
            }
            Err(err) => {
                tracing::warn!(error = %err, "orchestrator realtime NATS relay disabled: NATS URL not usable; running in-process-only");
                Self::new()
            }
        }
    }

    /// `"disabled"` without a NATS URL, else `"connected"` or `"unavailable"`.
    pub fn relay_status(&self) -> &'static str {
        match &self.nats {
            None => "disabled",
            Some(relay) if is_connected(&relay.client) => "connected",
            Some(_) => "unavailable",
        }
    }

    /// Lock the client registry, recovering from a poisoned mutex instead of
    /// propagating the panic. A WS handler that panics while holding this lock
    /// must not cascade into every other caller — in particular the detached
    /// `review_escalation_reaper` calls `broadcast` from a `tokio::spawn`, where
    /// (as with the workflow activities) a panic would silently kill the task forever
    /// with no "loop exited" log. A torn client registry degrades to a dropped
    /// notification (best-effort already), never a process-wide cascade.
    fn clients(&self) -> std::sync::MutexGuard<'_, HashMap<String, Client>> {
        self.clients.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn subscribe(&self, org_id: &str) -> (String, mpsc::Receiver<Event>) {
        let client_id = format!("ws-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = mpsc::channel(64);
        self.clients().insert(client_id.clone(), Client { org_id: org_id.to_string(), tx });
        (client_id, rx)
    }

    pub fn unsubscribe(&self, client_id: &str) {
        self.clients().remove(client_id);
    }

    pub fn broadcast(&self, event: Event) {
        {
            let clients = self.clients();
            for client in clients.values() {
                if client.org_id == event.org_id {
                    // Best-effort fan-out. A closed channel is a normal disconnect
                    // (the handler loop ended and unsubscribe is pending) — silent.
                    // A FULL channel is a slow consumer dropping a real notification,
                    // which is worth a debug breadcrumb so the gap is observable.
                    if let Err(mpsc::error::TrySendError::Full(_)) = client.tx.try_send(event.clone()) {
                        tracing::debug!(
                            org_id = %event.org_id,
                            event_kind = %event.kind,
                            "realtime broadcast dropped: client channel full (slow consumer)"
                        );
                    }
                }
            }
        }

        self.relay_to_nats(&event);
    }

    /// Relay one event to NATS so the main API forwards it to browsers. Skipped
    /// when no NATS client is configured or the event has no org (a NATS subject
    /// is org-scoped and an empty `org_id` would broadcast to no one / a bogus
    /// subject). `broadcast` is a synchronous method called from the WS fan-out
    /// AND the detached reapers, so it MUST NOT await NATS: while the relay is not
    /// connected the event is dropped and counted (the client would otherwise queue
    /// it, deliver it late after a reconnect, and make `publish` wait once its
    /// 2048-command queue is full, async-nats `client.rs:443-463`, `options.rs:146`);
    /// otherwise it is published on a detached task bounded by `publish_timeout`.
    fn relay_to_nats(&self, event: &Event) {
        let Some(relay) = &self.nats else {
            return;
        };
        if event.org_id.is_empty() {
            return;
        }
        if !is_connected(&relay.client) {
            metrics::counter!(RELAY_DROPPED, "reason" => "unavailable").increment(1);
            return;
        }

        let bytes = match serde_json::to_vec(event) {
            Ok(bytes) => bytes,
            Err(err) => {
                // A serialize failure of our own `Event` is a defect, not a
                // transient gap — surface it at default verbosity. ids/error
                // only, never the payload.
                tracing::warn!(error = %err, event_kind = %event.kind, "orchestrator realtime NATS relay serialize failed");
                return;
            }
        };
        let subject = broadcast_subject(&event.org_id);
        let client = relay.client.clone();
        let publish_timeout = relay.publish_timeout;
        let event_kind = event.kind.clone();
        #[cfg(test)]
        let gate = relay.publish_gate.clone();
        tokio::spawn(async move {
            #[cfg(test)]
            if let Some(gate) = gate {
                drop(gate.lock().await);
            }
            // Checked again here: the connection may have dropped since `broadcast` checked.
            // shortcut: a loss in the microseconds between this check and the enqueue still
            // queues the event, which the client then sends after it reconnects; async-nats
            // has no send-only-while-connected call.
            if !is_connected(&client) {
                metrics::counter!(RELAY_DROPPED, "reason" => "unavailable").increment(1);
                return;
            }
            let error = match tokio::time::timeout(publish_timeout, client.publish(subject, bytes.into())).await {
                Ok(Ok(())) => return,
                Ok(Err(err)) => err.to_string(),
                Err(_) => "timed out".to_string(),
            };
            metrics::counter!(RELAY_DROPPED, "reason" => "publish_failed").increment(1);
            // Actionable: browser clients will miss this event. ids/error only,
            // never the payload. Still best-effort — no panic, no propagation.
            tracing::warn!(error, event_kind = %event_kind, "orchestrator realtime NATS relay publish failed");
        });
    }

    pub fn client_count(&self) -> usize {
        self.clients().len()
    }
}

impl Default for Broadcaster {
    fn default() -> Self {
        Self::new()
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/events", get(ws_events))
}

async fn ws_events(State(state): State<AppState>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    match auth::require_api_auth(&state, &headers) {
        Err(response) => response,
        Ok(AuthContext::Session(claims)) if !claims.org_id.is_empty() => {
            let broadcaster = state.broadcaster.clone();
            let org_id = claims.org_id;
            ws.on_upgrade(move |socket| handle_ws(socket, broadcaster, org_id)).into_response()
        }
        Ok(_) => ws.on_upgrade(close_missing_org).into_response(),
    }
}

async fn close_missing_org(mut socket: WebSocket) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame { code: close_code::POLICY, reason: "authentication required".into() })))
        .await;
}

async fn handle_ws(socket: WebSocket, broadcaster: Arc<Broadcaster>, org_id: String) {
    let (client_id, mut rx) = broadcaster.subscribe(&org_id);
    let (mut sender, mut receiver) = socket.split();

    loop {
        tokio::select! {
            maybe_event = rx.recv() => match maybe_event {
                Some(event) => {
                    match serde_json::to_string(&event) {
                        Ok(message) => {
                            if sender.send(Message::Text(message.into())).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                None => break,
            },
            maybe_message = receiver.next() => match maybe_message {
                Some(Ok(Message::Close(_))) | None => break,
                Some(Ok(Message::Ping(data))) => {
                    if sender.send(Message::Pong(data)).await.is_err() {
                        break;
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(_)) => break,
            }
        }
    }

    broadcaster.unsubscribe(&client_id);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn relay_subject_matches_main_api_broadcast_format() {
        // Must equal the `broadcast.{org_uuid}` subject the jobs/api publishers
        // use and the main API's /ws forwarder relays verbatim — otherwise a
        // relayed orchestrator event never reaches the browser socket.
        let org = "11111111-2222-3333-4444-555555555555";
        assert_eq!(broadcast_subject(org), "broadcast.11111111-2222-3333-4444-555555555555");
    }

    #[test]
    fn relay_to_nats_without_client_is_noop_and_does_not_panic() {
        // The default (no-NATS) Broadcaster must relay-to-nothing without
        // panicking or requiring a tokio runtime: the in-process path must work
        // exactly as before with no NATS configured.
        let broadcaster = Broadcaster::new();
        broadcaster.relay_to_nats(&Event {
            kind: "workflow:status".to_string(),
            org_id: "org-1".to_string(),
            payload: json!({ "status": "completed" }),
        });
    }

    #[test]
    fn relayed_event_json_wire_contract_matches_browser_expectations() {
        // The relay publishes `serde_json::to_vec(event)` across the NATS
        // boundary and the browser parses it. Lock the exact JSON shape the FE
        // depends on: `kind` -> `type`, `org_id` -> `orgId`, and a `payload`
        // object. A serde rename regression here would silently break every
        // browser client while passing all behavioral tests.
        let event = Event {
            kind: "review.escalated".to_string(),
            org_id: "11111111-2222-3333-4444-555555555555".to_string(),
            payload: json!({ "reviewId": "r-1", "taskId": "t-9" }),
        };

        // `to_vec` is the EXACT serialization the relay publishes; parse it back
        // to assert the on-the-wire keys/values rather than the in-memory struct.
        let bytes = serde_json::to_vec(&event).expect("serialize event");
        let value: Value = serde_json::from_slice(&bytes).expect("parse relayed json");

        let obj = value.as_object().expect("event serializes to a json object");
        assert_eq!(
            obj.get("type").and_then(Value::as_str),
            Some("review.escalated"),
            "`kind` must serialize as `type`"
        );
        assert_eq!(
            obj.get("orgId").and_then(Value::as_str),
            Some("11111111-2222-3333-4444-555555555555"),
            "`org_id` must serialize as `orgId`"
        );
        assert_eq!(
            obj.get("payload"),
            Some(&json!({ "reviewId": "r-1", "taskId": "t-9" })),
            "`payload` passes through verbatim"
        );
        // No snake_case keys must leak across the boundary.
        assert!(obj.get("kind").is_none(), "`kind` must not appear under its rust name");
        assert!(obj.get("org_id").is_none(), "`org_id` must not appear under its rust name");
    }

    #[tokio::test]
    async fn broadcast_delivers_in_process_with_no_nats_configured() {
        let broadcaster = Broadcaster::new();
        let (_client_id, mut rx) = broadcaster.subscribe("org-1");
        broadcaster.broadcast(Event {
            kind: "review.escalated".to_string(),
            org_id: "org-1".to_string(),
            payload: json!({ "reviewId": "r-1" }),
        });
        let event = rx.try_recv().expect("in-process event delivered");
        assert_eq!(event.kind, "review.escalated");
        assert_eq!(event.org_id, "org-1");
    }

    /// An in-process stand-in for a NATS server: INFO, PONG for every PING, and a record of
    /// every PUB. It can be stopped and started again on the same address, and told to stop
    /// answering on the connections already open (a peer gone without closing the socket).
    pub(crate) mod fake_nats {
        use std::net::SocketAddr;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::{Arc, Mutex};

        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::{TcpListener, TcpStream};
        use tokio::task::{JoinHandle, JoinSet};

        #[derive(Default)]
        struct Shared {
            published: Mutex<Vec<(String, Vec<u8>)>>,
            /// Connections accepted before this generation never answer again.
            silenced_before: AtomicU64,
            accepted: AtomicU64,
        }

        pub struct FakeNats {
            addr: SocketAddr,
            shared: Arc<Shared>,
            server: Option<JoinHandle<()>>,
        }

        impl FakeNats {
            /// A local address nothing listens on (yet). Only the start-later test uses it: the
            /// port is free again once released, so binding it later retries (see `bind`).
            pub fn unused_addr() -> SocketAddr {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
                listener.local_addr().expect("addr")
            }

            pub fn url_for(addr: SocketAddr) -> String {
                format!("nats://{addr}")
            }

            /// Listen on a fresh port, keeping the listener the kernel handed out.
            pub async fn start() -> Self {
                let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind fake NATS");
                let addr = listener.local_addr().expect("addr");
                let mut fake = Self { addr, shared: Arc::default(), server: None };
                fake.serve_on(listener);
                fake
            }

            pub async fn start_at(addr: SocketAddr) -> Self {
                let mut fake = Self { addr, shared: Arc::default(), server: None };
                fake.restart().await;
                fake
            }

            pub fn url(&self) -> String {
                Self::url_for(self.addr)
            }

            /// Close the listener and every open connection.
            pub async fn stop(&mut self) {
                if let Some(server) = self.server.take() {
                    server.abort();
                    let _ = server.await;
                }
            }

            /// Listen again on the same address.
            pub async fn restart(&mut self) {
                self.stop().await;
                let listener = bind(self.addr).await;
                self.serve_on(listener);
            }

            fn serve_on(&mut self, listener: TcpListener) {
                let shared = self.shared.clone();
                self.server = Some(tokio::spawn(async move {
                    // Dropped with this task, which closes every connection.
                    let mut connections = JoinSet::new();
                    while let Ok((stream, _)) = listener.accept().await {
                        let generation = shared.accepted.fetch_add(1, Ordering::SeqCst);
                        connections.spawn(serve(stream, shared.clone(), generation));
                    }
                }));
            }

            pub fn silence_open_connections(&self) {
                self.shared.silenced_before.store(self.shared.accepted.load(Ordering::SeqCst), Ordering::SeqCst);
            }

            pub fn accepted_connections(&self) -> u64 {
                self.shared.accepted.load(Ordering::SeqCst)
            }

            /// Payloads published on `subject`, in arrival order.
            pub fn published(&self, subject: &str) -> Vec<serde_json::Value> {
                let published = self.shared.published.lock().unwrap_or_else(|p| p.into_inner());
                published
                    .iter()
                    .filter(|(s, _)| s == subject)
                    .map(|(_, payload)| serde_json::from_slice(payload).expect("json payload"))
                    .collect()
            }
        }

        impl Drop for FakeNats {
            fn drop(&mut self) {
                if let Some(server) = self.server.take() {
                    server.abort();
                }
            }
        }

        /// Bind an address this fake released (or reserved and released). Another test can take
        /// the port in between, so `EADDRINUSE` is retried for a while instead of failing at once.
        async fn bind(addr: SocketAddr) -> TcpListener {
            let start = std::time::Instant::now();
            loop {
                match TcpListener::bind(addr).await {
                    Ok(listener) => return listener,
                    Err(err) if err.kind() == std::io::ErrorKind::AddrInUse && start.elapsed().as_secs() < 5 => {
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                    Err(err) => panic!("bind fake NATS on {addr}: {err}"),
                }
            }
        }

        async fn serve(stream: TcpStream, shared: Arc<Shared>, generation: u64) {
            let silenced = || generation < shared.silenced_before.load(Ordering::SeqCst);
            let (reader, mut writer) = stream.into_split();
            let info = r#"INFO {"server_id":"fake","server_name":"fake","version":"2.10.0","proto":1,"headers":true,"max_payload":1048576}"#;
            if writer.write_all(format!("{info}\r\n").as_bytes()).await.is_err() {
                return;
            }
            let mut reader = BufReader::new(reader);
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line).await {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {}
                }
                if silenced() {
                    // Keep reading so the client never sees the socket close.
                    continue;
                }
                let text = String::from_utf8_lossy(&line);
                let mut words = text.split_whitespace();
                let io = match words.next() {
                    Some("PING") => writer.write_all(b"PONG\r\n").await,
                    Some("PUB") => {
                        let words: Vec<&str> = words.collect();
                        let size: usize = words.last().and_then(|n| n.parse().ok()).expect("PUB size");
                        let mut payload = vec![0; size + 2];
                        let read = reader.read_exact(&mut payload).await.map(drop);
                        if read.is_ok() {
                            payload.truncate(size);
                            let mut published = shared.published.lock().unwrap_or_else(|p| p.into_inner());
                            published.push((words[0].to_string(), payload));
                        }
                        read
                    }
                    _ => Ok(()), // CONNECT, PONG
                };
                if io.is_err() {
                    return;
                }
            }
        }
    }

    use fake_nats::FakeNats;
    use std::sync::Mutex as StdMutex;
    use std::time::Instant;

    /// Short timings so the recovery tests finish quickly; same structure as production.
    const FAST: RelayTimings = RelayTimings {
        connect_timeout: Duration::from_millis(300),
        backoff_min: Duration::from_millis(20),
        backoff_max: Duration::from_millis(200),
        ping_interval: Duration::from_millis(100),
        publish_timeout: Duration::from_millis(300),
        reconcile_interval: Duration::from_millis(100),
    };
    /// FAST's recovery bound for the stand-in: one address, no TLS.
    fn fast_bound() -> Duration {
        FAST.recovery_bound(1, false)
    }
    /// Scheduling headroom on a loaded CI host, added to every time bound below.
    const SLACK: Duration = Duration::from_secs(2);
    const ORG: &str = "11111111-2222-3333-4444-555555555555";
    const SUBJECT: &str = "broadcast.11111111-2222-3333-4444-555555555555";
    const CONNECTED_LINE: &str = "orchestrator realtime NATS relay connected";
    const UNAVAILABLE_LINE: &str = "orchestrator realtime NATS relay unavailable";

    #[derive(Clone, Default)]
    pub(crate) struct Logs(Arc<StdMutex<Vec<u8>>>);

    impl std::io::Write for Logs {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap_or_else(|p| p.into_inner()).extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Logs {
        /// Capture this thread's logs (current-thread runtime: the NATS client's tasks log here too).
        pub(crate) fn capture() -> (Self, (tracing::subscriber::DefaultGuard, tracing::Dispatch)) {
            // With one registered dispatch, tracing-core can cache disabled interest
            // when a subscriberless thread reaches a cold callsite first.
            let inactive_dispatch = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new());
            let logs = Self::default();
            let writer = logs.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_writer(move || writer.clone())
                .with_ansi(false)
                .finish();
            (logs, (tracing::subscriber::set_default(subscriber), inactive_dispatch))
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap_or_else(|p| p.into_inner())).into_owned()
        }

        fn count(&self, needle: &str) -> usize {
            self.text().matches(needle).count()
        }

        pub(crate) async fn wait_for_startup_recovery(&self) -> Result<(), tokio::time::error::Elapsed> {
            let timings = RelayTimings::DEFAULT;
            tokio::time::timeout(timings.recovery_bound(1, false) + timings.reconcile_interval + SLACK, async {
                while self.count(CONNECTED_LINE) == 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
        }
    }

    #[test]
    fn relay_log_capture_keeps_cold_callsites_enabled() {
        fn emit() {
            tracing::info!("cold relay capture probe");
        }

        let (logs, _guard) = Logs::capture();
        std::thread::spawn(|| tracing::dispatcher::with_default(&tracing::Dispatch::none(), emit))
            .join()
            .expect("join subscriberless emitter");
        emit();

        assert_eq!(logs.count("cold relay capture probe"), 1);
    }

    /// Wait until exactly these state-change lines were written.
    async fn expect_lines(logs: &Logs, connected: usize, unavailable: usize) {
        let start = Instant::now();
        while (logs.count(CONNECTED_LINE), logs.count(UNAVAILABLE_LINE)) != (connected, unavailable) {
            assert!(
                start.elapsed() < SLACK,
                "expected {connected} connected / {unavailable} unavailable lines:\n{}",
                logs.text()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_status(broadcaster: &Broadcaster, want: &str, limit: Duration) {
        let start = Instant::now();
        while broadcaster.relay_status() != want {
            assert!(start.elapsed() < limit, "relay did not become {want} within {limit:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn event(n: u64) -> Event {
        Event { kind: "workflow:status".to_string(), org_id: ORG.to_string(), payload: json!({ "n": n }) }
    }

    /// Broadcast `n` and wait until the fake server received it.
    async fn expect_delivered(broadcaster: &Broadcaster, fake: &FakeNats, n: u64) {
        broadcaster.broadcast(event(n));
        let start = Instant::now();
        while !fake.published(SUBJECT).iter().any(|e| e["payload"]["n"] == n) {
            assert!(start.elapsed() < SLACK, "event {n} never reached NATS");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Broadcast `numbers` under a local recorder; each call must return at once. Returns the
    /// `reason="unavailable"` drop count.
    fn broadcast_counting_drops(broadcaster: &Broadcaster, numbers: std::ops::Range<u64>) -> u64 {
        use metrics_util::debugging::{DebugValue, DebuggingRecorder};
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            for n in numbers {
                let start = Instant::now();
                broadcaster.broadcast(event(n));
                assert!(start.elapsed() < Duration::from_millis(50), "broadcast waited {:?}", start.elapsed());
            }
        });
        snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .find(|(key, ..)| {
                key.key().name() == RELAY_DROPPED
                    && key.key().labels().any(|l| l.key() == "reason" && l.value() == "unavailable")
            })
            .map(|(.., value)| match value {
                DebugValue::Counter(count) => count,
                other => panic!("unexpected metric value {other:?}"),
            })
            .unwrap_or(0)
    }

    /// Every metric this thread recorded since the last call (the recorder resets each value it
    /// reports), keyed `name{label=value}`.
    fn take_metrics(snapshotter: &metrics_util::debugging::Snapshotter) -> HashMap<String, f64> {
        use metrics_util::debugging::DebugValue;
        snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .map(|(key, _, _, value)| {
                let labels: Vec<String> = key.key().labels().map(|l| format!("{}={}", l.key(), l.value())).collect();
                let value = match value {
                    DebugValue::Counter(count) => count as f64,
                    DebugValue::Gauge(value) => value.0,
                    DebugValue::Histogram(_) => f64::NAN,
                };
                (format!("{}{{{}}}", key.key().name(), labels.join(",")), value)
            })
            .collect()
    }

    /// The numbers quoted in `docs/guides/configuration.md` and the CHANGELOG.
    const DOCUMENTED_RECOVERY_BOUND: Duration = Duration::from_secs(8);
    const DOCUMENTED_SILENT_DETECTION: Duration = Duration::from_secs(15);

    #[test]
    fn default_bounds_match_the_documentation() {
        let t = RelayTimings::DEFAULT;
        // An attempt that just failed, one capped wait, one successful attempt; each attempt
        // tries every resolved address with its own timeout, doubled per address with TLS.
        assert_eq!(t.recovery_bound(1, false), t.connect_timeout * 2 + t.backoff_max);
        assert_eq!(t.recovery_bound(1, false), DOCUMENTED_RECOVERY_BOUND, "update the documented number");
        assert_eq!(t.recovery_bound(2, false), Duration::from_secs(12), "each extra address adds 4 s");
        assert_eq!(t.recovery_bound(1, true), Duration::from_secs(12), "TLS adds 4 s per address");
        assert_eq!(t.recovery_bound(2, true), Duration::from_secs(20), "TLS time is spent per address");
        assert_eq!(t.ping_interval, Duration::from_secs(5));
        assert_eq!(t.silent_detection_bound(), DOCUMENTED_SILENT_DETECTION, "update the documented number");
        assert_eq!(t.reconcile_interval, Duration::from_secs(5));
        assert_eq!(t.backoff(1), Duration::ZERO, "the first attempt after a loss is immediate");
        for attempts in 2..80 {
            let delay = t.backoff(attempts);
            assert!(delay <= t.backoff_max, "backoff {delay:?} above the cap");
            assert!(delay >= t.backoff_min / 2, "backoff {delay:?} below half the minimum");
        }
    }

    #[tokio::test]
    async fn relay_recovers_when_nats_is_unreachable_at_startup() {
        let (logs, _guard) = Logs::capture();
        let addr = FakeNats::unused_addr();
        let broadcaster = Broadcaster::with_relay(&FakeNats::url_for(addr), FAST).await;
        assert_eq!(broadcaster.relay_status(), "unavailable");
        assert_eq!(broadcast_counting_drops(&broadcaster, 0..3), 3, "events while unreachable are dropped and counted");
        expect_lines(&logs, 0, 1).await;
        // Outlast many retries before NATS appears.
        tokio::time::sleep(fast_bound()).await;

        let fake = FakeNats::start_at(addr).await;
        wait_status(&broadcaster, "connected", fast_bound() + SLACK).await;
        expect_delivered(&broadcaster, &fake, 10).await;
        assert!(fake.published(SUBJECT).iter().all(|e| e["payload"]["n"] == 10), "dropped events are never sent");
        expect_lines(&logs, 1, 1).await;
    }

    #[tokio::test]
    async fn relay_drops_while_nats_is_gone_and_resumes_when_it_is_back() {
        let (logs, _guard) = Logs::capture();
        let mut fake = FakeNats::start().await;
        let broadcaster = Broadcaster::with_relay(&fake.url(), FAST).await;
        wait_status(&broadcaster, "connected", fast_bound() + SLACK).await;
        expect_delivered(&broadcaster, &fake, 1).await;

        for (n, outage) in [(20, Duration::ZERO), (21, fast_bound())] {
            fake.stop().await;
            wait_status(&broadcaster, "unavailable", SLACK).await;
            assert_eq!(broadcast_counting_drops(&broadcaster, 100..105), 5, "every event while down is counted");
            tokio::time::sleep(outage).await;
            fake.restart().await;
            wait_status(&broadcaster, "connected", fast_bound() + SLACK).await;
            expect_delivered(&broadcaster, &fake, n).await;
        }
        assert!(!fake.published(SUBJECT).iter().any(|e| e["payload"]["n"] == 100), "dropped events are never sent");
        expect_lines(&logs, 3, 2).await;
    }

    #[tokio::test]
    async fn relay_detects_a_silent_connection_within_three_pings() {
        let (logs, _guard) = Logs::capture();
        let timings = RelayTimings { ping_interval: Duration::from_millis(300), ..FAST };
        let fake = FakeNats::start().await;
        let broadcaster = Broadcaster::with_relay(&fake.url(), timings).await;
        wait_status(&broadcaster, "connected", fast_bound() + SLACK).await;
        expect_lines(&logs, 1, 0).await;
        let client = &broadcaster.nats.as_ref().expect("relay").client;
        let connects = client.statistics().connects.load(Ordering::SeqCst);

        // The open connection never answers again and is never closed; new ones work.
        fake.silence_open_connections();
        let silenced = Instant::now();
        let limit = timings.silent_detection_bound() + Duration::from_millis(300);
        // Detected = dropped and replaced (the reconnect itself takes milliseconds here).
        while client.statistics().connects.load(Ordering::SeqCst) == connects {
            assert!(silenced.elapsed() < limit, "silent connection not replaced within {limit:?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // No line count here: the reconnect is immediate, so the monitor may never sample the
        // gap (observed transitions only, see `observe_relay_state`).
        expect_delivered(&broadcaster, &fake, 7).await;
    }

    #[test]
    fn the_monitor_records_a_transition_only_when_the_sampled_state_changes() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let (logs, _guard) = Logs::capture();
        let mut recorded = UNKNOWN;
        metrics::with_local_recorder(&recorder, || {
            for connected in [false, false, true, true, true, false, false, false] {
                observe_relay_state(&mut recorded, connected, None);
            }
        });
        let metrics = take_metrics(&snapshotter);
        assert_eq!(metrics[&format!("{RELAY_STATE_CHANGES}{{state=connected}}")], 1.0);
        assert_eq!(metrics[&format!("{RELAY_STATE_CHANGES}{{state=unavailable}}")], 2.0);
        assert_eq!(metrics[&format!("{RELAY_CONNECTED}{{}}")], 0.0, "the gauge is the last sample");
        assert_eq!((logs.count(CONNECTED_LINE), logs.count(UNAVAILABLE_LINE)), (1, 2));
    }

    #[tokio::test]
    async fn relay_state_converges_when_connection_events_are_lost() {
        let (logs, _guard) = Logs::capture();
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        // Current-thread runtime: the relay's tasks record on this thread.
        let _metrics = metrics::set_default_local_recorder(&recorder);
        let timings = RelayTimings { reconcile_interval: Duration::from_millis(300), ..FAST };
        let mut fake = FakeNats::start().await;
        let broadcaster = Broadcaster::with_relay(&fake.url(), timings).await;
        wait_status(&broadcaster, "connected", fast_bound() + SLACK).await;
        expect_lines(&logs, 1, 0).await;
        // From here no connection event reaches the relay, as if the client's channel were full.
        broadcaster.nats.as_ref().expect("relay").state.ignore_events.store(true, Ordering::SeqCst);

        fake.stop().await;
        wait_status(&broadcaster, "unavailable", SLACK).await;
        let lost = Instant::now();
        // Within one sampling interval, without any event.
        while logs.count(UNAVAILABLE_LINE) == 0 {
            let limit = timings.reconcile_interval + Duration::from_millis(300);
            assert!(lost.elapsed() < limit, "no sample within {limit:?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        expect_lines(&logs, 1, 1).await;
        let metrics = take_metrics(&snapshotter);
        assert_eq!(metrics[&format!("{RELAY_STATE_CHANGES}{{state=connected}}")], 1.0);
        assert_eq!(metrics[&format!("{RELAY_STATE_CHANGES}{{state=unavailable}}")], 1.0);
        assert_eq!(metrics[&format!("{RELAY_CONNECTED}{{}}")], 0.0);

        fake.restart().await;
        wait_status(&broadcaster, "connected", fast_bound() + SLACK).await;
        expect_lines(&logs, 2, 1).await;
        let metrics = take_metrics(&snapshotter);
        assert_eq!(metrics[&format!("{RELAY_STATE_CHANGES}{{state=connected}}")], 1.0, "counted once");
        assert_eq!(metrics[&format!("{RELAY_STATE_CHANGES}{{state=unavailable}}")], 0.0, "nothing counted twice");
        assert_eq!(metrics[&format!("{RELAY_CONNECTED}{{}}")], 1.0);
    }

    #[tokio::test]
    async fn a_publish_racing_a_connection_loss_is_dropped_not_replayed() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        let mut fake = FakeNats::start().await;
        let mut broadcaster = Broadcaster::with_relay(&fake.url(), FAST).await;
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        broadcaster.nats.as_mut().expect("relay").publish_gate = Some(gate.clone());
        wait_status(&broadcaster, "connected", fast_bound() + SLACK).await;

        // `broadcast` sees the relay connected; its publish task waits at the gate while the
        // connection is lost, then runs.
        let held = gate.lock().await;
        broadcaster.broadcast(event(30));
        fake.stop().await;
        wait_status(&broadcaster, "unavailable", SLACK).await;
        drop(held);
        let dropped_key = format!("{RELAY_DROPPED}{{reason=unavailable}}");
        let start = Instant::now();
        let mut dropped = 0.0;
        while dropped < 1.0 {
            assert!(start.elapsed() < SLACK, "the held publish was never dropped");
            tokio::time::sleep(Duration::from_millis(5)).await;
            dropped += take_metrics(&snapshotter).get(&dropped_key).copied().unwrap_or(0.0);
        }

        fake.restart().await;
        wait_status(&broadcaster, "connected", fast_bound() + SLACK).await;
        expect_delivered(&broadcaster, &fake, 31).await;
        assert!(
            !fake.published(SUBJECT).iter().any(|e| e["payload"]["n"] == 30),
            "the event was queued during the outage and sent after the reconnect"
        );
        dropped += take_metrics(&snapshotter).get(&dropped_key).copied().unwrap_or(0.0);
        assert_eq!(dropped, 1.0, "the drop is counted once");
    }

    #[tokio::test]
    async fn a_connected_event_ahead_of_the_client_state_is_recorded_once_and_promptly() {
        assert_relay_sample_lag(true, 1).await;
    }

    #[tokio::test]
    async fn prop_concurrency_timing_relay_monitor_uses_last_bounded_sample() {
        for connected in [true, false] {
            for lag in 0..=4 {
                assert_relay_sample_lag(connected, lag).await;
            }
        }
    }

    async fn assert_relay_sample_lag(connected: bool, lag: u64) {
        let (logs, _guard) = Logs::capture();
        let state = Arc::new(RelayState::default());
        let samples = Arc::new(AtomicU64::new(0));
        let taken = samples.clone();
        let sample = move || if taken.fetch_add(1, Ordering::SeqCst) < lag { !connected } else { connected };
        let event = if connected { async_nats::Event::Connected } else { async_nats::Event::Disconnected };
        let monitor = tokio::spawn(relay_monitor(state.clone(), sample, Duration::from_secs(3600)));

        on_relay_event(state, event).await;
        let transition = tokio::time::timeout(SLACK, async {
            while logs.count(CONNECTED_LINE) + logs.count(UNAVAILABLE_LINE) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        monitor.abort();
        assert!(monitor.await.expect_err("monitor was aborted").is_cancelled());

        assert!(transition.is_ok(), "no transition for connected={connected} lag={lag}");
        let expected = if lag == 4 { !connected } else { connected };
        assert_eq!(
            (logs.count(CONNECTED_LINE), logs.count(UNAVAILABLE_LINE)),
            if expected { (1, 0) } else { (0, 1) },
            "connected={connected} lag={lag}: {}",
            logs.text(),
        );
        assert_eq!(samples.load(Ordering::SeqCst), (lag + 1).min(4), "connected={connected} lag={lag}");
    }
}
