//! WebSocket handler with NATS-backed event broadcast.
//!
//! Clients connect to `/ws?token=<jwt>`. The JWT is verified, and the
//! connection subscribes to the tenant broadcast root plus active scoped
//! subjects on NATS. Messages from NATS are forwarded to the WebSocket client
//! in real time.
//!
//! If NATS is unavailable, the WebSocket still upgrades but sends a warning
//! message until the relay establishes its subscriptions.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{Query, State, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use bollard::query_parameters::{AttachContainerOptions, ResizeContainerTTYOptions};
use futures::{SinkExt, StreamExt, future, stream};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};
use uuid::Uuid;

use agentforge_core::{AppError, OrgId, ProjectId, TeamId, TenantScope, UserId, WorkspaceId};
use agentforge_platform::DockerClient;

use crate::domain::gateway::{
    ClientMessage, GatewayTerminalAttachTarget, WebSocketOriginPolicy, WebSocketOriginRejection,
    admin_subscription_subjects, docker_unavailable_message, parse_gateway_client_message, realtime_disconnected_frame,
    realtime_ready_frame, realtime_unavailable_frame, subscription_subjects, terminal_error_frame,
    terminal_output_frame, websocket_unauthorized_error,
};
use crate::health::AppState;

/// Query parameters for the WebSocket upgrade request.
#[derive(Debug, Deserialize)]
pub struct WsQuery {
    /// JWT token (WebSocket cannot use Authorization header).
    pub token: String,
}

/// Bounded queue capacities so a slow or stuck client cannot grow API process
/// memory without limit (F058). A producer that fills the queue is treated as a
/// dead-slow client and its connection is dropped rather than buffered forever.
const OUTBOUND_CHANNEL_CAP: usize = 1024;
/// Per-terminal stdin queue. Kept small and paired with a per-message byte cap so
/// the worst-case buffered memory is bounded: CAP * MAX_TERMINAL_INPUT_BYTES *
/// MAX_TERMINAL_SESSIONS (16 * 64 KiB * 8 = 8 MiB) rather than message-count only.
const TERMINAL_INPUT_CHANNEL_CAP: usize = 16;
/// Max bytes accepted in a single terminal stdin payload (a generous paste);
/// larger payloads are rejected rather than queued.
const MAX_TERMINAL_INPUT_BYTES: usize = 64 * 1024;
/// Max time to write one frame to the client socket before treating it as dead.
const WS_SEND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const WS_AUTH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const WS_AUTH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(25);
const REALTIME_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const REALTIME_CHECK_INTERVAL: Duration = Duration::from_secs(1);
const REALTIME_RETRY_MAX: Duration = Duration::from_secs(10);

/// Max concurrent terminal attach sessions per WebSocket connection (F061), so a
/// single client cannot exhaust Docker connections / fds / tokio tasks.
const MAX_TERMINAL_SESSIONS: usize = 8;

/// Inbound WebSocket size caps applied at the protocol layer (F059), bounding
/// client-supplied control/terminal payloads before they are buffered.
const MAX_WS_MESSAGE_BYTES: usize = 256 * 1024;
/// Equal to the message cap so per-frame fragmentation never rejects a valid
/// message whose JSON-wrapped terminal payload approaches MAX_TERMINAL_INPUT_BYTES
/// (the message cap, not the frame cap, is the real inbound bound).
const MAX_WS_FRAME_BYTES: usize = MAX_WS_MESSAGE_BYTES;
const _: () = assert!(MAX_TERMINAL_INPUT_BYTES <= MAX_WS_MESSAGE_BYTES);

struct TerminalSession {
    container_id: String,
    input_tx: mpsc::Sender<Vec<u8>>,
    task: JoinHandle<()>,
}

/// Bounded outbound sender. `send` is non-blocking: `Err` means the client is
/// gone OR too slow to drain the bounded queue. On failure it also fires `close`
/// so the main loop tears the whole connection down (rather than only ending the
/// one producer that hit backpressure, which would leave the client "connected"
/// but with realtime/terminal output silently stopped). Keeping the
/// `send(..) -> Result` shape lets every existing call site stay unchanged (F058).
#[derive(Clone)]
struct OutboundTx {
    tx: mpsc::Sender<String>,
    close: Arc<tokio::sync::Notify>,
}

enum TerminalDiagnostic<'a> {
    DockerUnavailable,
    AttachRejected(&'a str),
    AttachFailed { container_id: &'a str, error: &'a dyn Display },
    InputFailed(&'a dyn Display),
    OutputFailed(&'a dyn Display),
}

impl OutboundTx {
    fn send(&self, msg: String) -> Result<(), ()> {
        match self.tx.try_send(msg) {
            Ok(()) => Ok(()),
            Err(error) => {
                if matches!(error, mpsc::error::TrySendError::Full(_)) {
                    metrics::counter!("agentforge_ws_outbound_shed_total").increment(1);
                }
                self.close.notify_one();
                Err(())
            }
        }
    }

    fn terminal_diagnostic(&self, agent_id: Uuid, diagnostic: TerminalDiagnostic<'_>) {
        let message = match diagnostic {
            TerminalDiagnostic::DockerUnavailable => {
                tracing::warn!(agent_id = %agent_id, "terminal attach rejected: docker unavailable");
                docker_unavailable_message()
            }
            TerminalDiagnostic::AttachRejected(reason) => {
                tracing::warn!(agent_id = %agent_id, reason = %reason, "terminal attach rejected");
                reason
            }
            TerminalDiagnostic::AttachFailed { container_id, error } => {
                tracing::warn!(agent_id = %agent_id, container_id = %container_id, error = %error, "terminal attach failed");
                "terminal attach failed"
            }
            TerminalDiagnostic::InputFailed(error) => {
                tracing::warn!(agent_id = %agent_id, error = %error, "terminal input failed");
                "terminal input failed"
            }
            TerminalDiagnostic::OutputFailed(error) => {
                tracing::warn!(agent_id = %agent_id, error = %error, "terminal output failed");
                "terminal output failed"
            }
        };
        let _ = self.send(terminal_error_frame(agent_id, message));
    }
}

/// Register the outbound queue counter after installing the recorder.
pub fn register_metrics() {
    metrics::describe_counter!(
        "agentforge_ws_outbound_shed_total",
        "WebSocket outbound frames rejected because the connection queue was full."
    );
    metrics::counter!("agentforge_ws_outbound_shed_total").increment(0);
}

/// `GET /ws?token=<jwt>` — upgrade to WebSocket with JWT authentication.
///
/// Verifies the JWT from the query parameter, extracts the org_id for
/// tenant-scoped NATS subscription, and upgrades the connection.
pub async fn ws_handler(
    State(state): State<AppState>,
    Query(query): Query<WsQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, AppError> {
    let origin = headers.get(axum::http::header::ORIGIN).and_then(|value| value.to_str().ok());
    if let Err(rejection) =
        WebSocketOriginPolicy::validate(origin, state.config.cors_origin.as_deref(), state.config.is_production())
    {
        match &rejection {
            WebSocketOriginRejection::Disallowed(origin) => {
                tracing::warn!(origin, "WebSocket origin rejected");
            }
            WebSocketOriginRejection::MissingInProduction => {
                tracing::warn!("WebSocket missing Origin header in production");
            }
            WebSocketOriginRejection::MissingConfiguration => {
                tracing::warn!("WebSocket Origin requires configured CORS_ORIGIN");
            }
        }
        return Err(rejection.into_app_error());
    }

    // Verify JWT from query param
    let claims = state.jwt.verify_token(&query.token).map_err(|_| websocket_unauthorized_error())?;

    let scope = TenantScope::with_axes(
        OrgId::from(claims.org),
        UserId::from(claims.sub),
        claims.workspace_id.map(WorkspaceId::from),
        claims.team_id.map(TeamId::from),
        claims.project_id.map(ProjectId::from),
    );

    if !websocket_session_valid(&state, &scope, &claims).await {
        return Err(websocket_unauthorized_error());
    }

    // Role drives the audience-scoped admin subscriptions (e.g. the CLI image
    // toast). Captured here from the verified JWT, never from client input.

    // Upgrade connection — authentication is done, hand off to async handler.
    // Bound inbound message/frame size so a client cannot push an arbitrarily
    // large control/terminal payload into process memory (F059).
    Ok(ws
        .max_message_size(MAX_WS_MESSAGE_BYTES)
        .max_frame_size(MAX_WS_FRAME_BYTES)
        .on_upgrade(move |socket| handle_ws(socket, state, scope, claims)))
}

/// Handle an established WebSocket connection.
///
/// Subscribes to `broadcast.{org_id}` on NATS and forwards messages
/// to the client. Handles ping/pong and graceful disconnect.
async fn handle_ws(socket: WebSocket, state: AppState, scope: TenantScope, claims: agentforge_auth::Claims) {
    // Recheck after the upgrade, before subscribing or sending any tenant data.
    if !websocket_session_valid(&state, &scope, &claims).await {
        return;
    }
    let role = claims.role.clone();
    let org_id = scope.org_id().as_uuid();
    tracing::info!(org_id = %org_id, "WebSocket connected");

    let (mut ws_tx, mut ws_rx) = socket.split();
    let (outbound_tx, mut outbound_rx) = mpsc::channel::<String>(OUTBOUND_CHANNEL_CAP);
    // Fired when a producer hits outbound backpressure (bounded queue full); it
    // tears down the whole connection so the client reconnects with fresh state.
    let close = Arc::new(tokio::sync::Notify::new());
    let outbound_tx = OutboundTx { tx: outbound_tx, close: close.clone() };
    let subjects = subscription_subjects(&scope).into_iter().chain(admin_subscription_subjects(&role)).collect();
    let mut nats_relay = JoinSet::new();
    nats_relay.spawn(relay_nats(state.nats.client().cloned(), subjects, outbound_tx.clone()));
    let mut terminals: HashMap<Uuid, TerminalSession> = HashMap::new();
    let remaining = claims.exp.saturating_mul(1000).saturating_sub(chrono::Utc::now().timestamp_millis().max(0) as u64);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(remaining);
    // These futures race the entire receive loop, so blocked Docker/DB/socket
    // I/O cannot postpone expiration or withdrawal of authorization. Child
    // handles stay outside the cancelled future for unconditional cleanup.
    tokio::select! {
    biased;
    _ = tokio::time::sleep_until(deadline) => {},
    _ = monitor_websocket_authorization(&state, &scope, &claims, WS_AUTH_INTERVAL) => {},
    _ = async {
    loop {
        tokio::select! {
            _ = close.notified() => {
                tracing::warn!(org_id = %org_id, "WebSocket closing: outbound backpressure (slow client)");
                break;
            }
            outbound = outbound_rx.recv() => {
                let Some(text) = outbound else {
                    break;
                };
                // Bound the socket write: a client that stops reading applies TCP
                // backpressure that would otherwise leave this `.await` pending
                // forever (starving the close branch) and pin the task + socket.
                match tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Text(text.into()))).await {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) | Err(_) => {
                        tracing::warn!(org_id = %org_id, "WebSocket closing: outbound write failed or timed out");
                        break;
                    }
                }
            }
            msg = ws_rx.next() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Ping(data))) => {
                        let pong_sent = tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Pong(data))).await;
                        if !matches!(pong_sent, Ok(Ok(()))) {
                            tracing::debug!(org_id = %org_id, "Pong send failed or timed out, connection dead");
                            break;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        handle_client_message(&state, &scope, &outbound_tx, &mut terminals, &text).await;
                    }
                    Some(Err(e)) => {
                        tracing::debug!(error = %e, org_id = %org_id, "WebSocket receive error");
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    } => {},
    }

    drop(nats_relay);
    for (_, session) in terminals {
        session.task.abort();
    }

    tracing::info!(org_id = %org_id, "WebSocket disconnected");
}

async fn websocket_session_valid(state: &AppState, scope: &TenantScope, claims: &agentforge_auth::Claims) -> bool {
    matches!(
        tokio::time::timeout(WS_AUTH_TIMEOUT, state.user_service().websocket_session_valid(scope, claims)).await,
        Ok(Ok(true))
    )
}

/// Returns when authority or any subscribed scope axis is lost; the caller then
/// drops the whole connection (no per-subject unsubscribe) and the browser
/// reconnects through the upgrade-time check with its current token.
async fn monitor_websocket_authorization(
    state: &AppState,
    scope: &TenantScope,
    claims: &agentforge_auth::Claims,
    interval: Duration,
) {
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    loop {
        tick.tick().await;
        if !websocket_session_valid(state, scope, claims).await {
            return;
        }
    }
}

async fn relay_nats(client: Option<async_nats::Client>, subjects: Vec<String>, outbound_tx: OutboundTx) {
    let Some(client) = client else {
        let _ = outbound_tx.send(realtime_unavailable_frame());
        return;
    };
    let mut first_attempt = true;
    let mut retry = REALTIME_CHECK_INTERVAL;

    loop {
        let subscriptions = tokio::time::timeout(REALTIME_PROBE_TIMEOUT, subscribe_nats(&client, &subjects)).await;
        if let Ok(Some((generation, subscribers))) = subscriptions {
            if outbound_tx.send(realtime_ready_frame()).is_err() {
                return;
            }

            // An individual subscription can end while the other subjects keep delivering messages.
            let mut messages = stream::select_all(
                subscribers.into_iter().map(|subscriber| subscriber.map(Some).chain(stream::once(future::ready(None)))),
            );
            let mut check = tokio::time::interval(REALTIME_CHECK_INTERVAL);
            check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    _ = check.tick() => {
                        if nats_generation(&client) != Some(generation) {
                            break;
                        }
                    }
                    message = messages.next() => {
                        let Some(Some(message)) = message else {
                            break;
                        };
                        let text = String::from_utf8_lossy(&message.payload).into_owned();
                        if outbound_tx.send(text).is_err() {
                            return;
                        }
                    }
                }
            }
            drop(messages);
            if outbound_tx.send(realtime_disconnected_frame()).is_err() {
                return;
            }
            retry = REALTIME_CHECK_INTERVAL;
        } else if first_attempt && outbound_tx.send(realtime_unavailable_frame()).is_err() {
            return;
        }
        first_attempt = false;
        tokio::time::sleep(retry).await;
        retry = (retry * 2).min(REALTIME_RETRY_MAX);
    }
}

fn nats_generation(client: &async_nats::Client) -> Option<u64> {
    if client.connection_state() != async_nats::connection::State::Connected {
        return None;
    }
    // The count also changes if a short outage ends between checks.
    Some(client.statistics().connects.load(Ordering::Relaxed))
}

async fn subscribe_nats(
    client: &async_nats::Client,
    subjects: &[String],
) -> Option<(u64, Vec<async_nats::Subscriber>)> {
    let generation = nats_generation(client)?;
    let mut subscribers = Vec::with_capacity(subjects.len());
    for subject in subjects {
        subscribers.push(client.subscribe(subject.clone()).await.ok()?);
    }

    // async-nats flush writes to the transport. The private inbox echo confirms that
    // the broker processed preceding SUB commands on the configured backend connection.
    let inbox = format!("{}.{}", client.new_inbox(), Uuid::new_v4().simple());
    let mut echo = client.subscribe(inbox.clone()).await.ok()?;
    client.publish(inbox, Default::default()).await.ok()?;
    echo.next().await?;

    (nats_generation(client) == Some(generation)).then_some((generation, subscribers))
}

async fn handle_client_message(
    state: &AppState,
    scope: &TenantScope,
    outbound_tx: &OutboundTx,
    terminals: &mut HashMap<Uuid, TerminalSession>,
    text: &str,
) {
    // An unparseable frame or an unknown tag yields `None` and is a silent no-op.
    match parse_gateway_client_message(text) {
        Some(ClientMessage::TerminalAttach { agent_id, cols, rows }) => {
            attach_terminal(state, scope, outbound_tx, terminals, agent_id, cols, rows).await
        }
        Some(ClientMessage::TerminalData { agent_id, data }) => {
            write_terminal_data(state, scope, outbound_tx, terminals, agent_id, &data).await
        }
        Some(ClientMessage::TerminalInput { agent_id, keys }) => {
            write_terminal_keys(state, scope, outbound_tx, terminals, agent_id, &keys).await
        }
        Some(ClientMessage::TerminalResize { agent_id, cols, rows }) => {
            resize_terminal(state, scope, outbound_tx, terminals, agent_id, cols, rows).await
        }
        Some(ClientMessage::TerminalDetach { agent_id }) => detach_terminal_by_id(terminals, agent_id),
        None => {}
    }
}

async fn attach_terminal(
    state: &AppState,
    scope: &TenantScope,
    outbound_tx: &OutboundTx,
    terminals: &mut HashMap<Uuid, TerminalSession>,
    agent_id: Uuid,
    cols: Option<u16>,
    rows: Option<u16>,
) {
    // Re-attaching the same agent detaches first (no net growth); a NEW distinct
    // agent is capped so one connection cannot open unbounded attach streams (F061).
    detach_terminal_by_id(terminals, agent_id);
    // Reap sessions whose task already ended (container exited / output closed)
    // so dead entries do not consume the cap until the client reconnects.
    reap_finished_terminals(terminals);
    if terminal_session_limit_reached(terminals.len()) {
        tracing::warn!(agent_id = %agent_id, "terminal attach rejected: too many concurrent sessions");
        let _ = outbound_tx.send(terminal_error_frame(agent_id, "too many open terminals on this connection"));
        return;
    }

    let Some(_) = state.docker.as_ref() else {
        outbound_tx.terminal_diagnostic(agent_id, TerminalDiagnostic::DockerUnavailable);
        return;
    };

    let target = state.gateway_terminal_service().attach_target(scope, agent_id).await;
    let container_id = match target {
        GatewayTerminalAttachTarget::Ready { container_id } => container_id,
        GatewayTerminalAttachTarget::Rejected { message } => {
            outbound_tx.terminal_diagnostic(agent_id, TerminalDiagnostic::AttachRejected(&message));
            return;
        }
    };

    let cols = cols.unwrap_or(80).max(1);
    let rows = rows.unwrap_or(24).max(1);
    let (input_tx, input_rx) = mpsc::channel::<Vec<u8>>(TERMINAL_INPUT_CHANNEL_CAP);
    let task = tokio::spawn(run_terminal_attach(
        state.clone(),
        scope.clone(),
        agent_id,
        container_id.clone(),
        cols,
        rows,
        input_rx,
        outbound_tx.clone(),
    ));

    terminals.insert(agent_id, TerminalSession { container_id, input_tx, task });
}

async fn write_terminal_data(
    state: &AppState,
    scope: &TenantScope,
    outbound_tx: &OutboundTx,
    terminals: &HashMap<Uuid, TerminalSession>,
    agent_id: Uuid,
    data: &str,
) {
    write_terminal_bytes(state, scope, outbound_tx, terminals, agent_id, data.as_bytes().to_vec()).await;
}

async fn write_terminal_keys(
    state: &AppState,
    scope: &TenantScope,
    outbound_tx: &OutboundTx,
    terminals: &HashMap<Uuid, TerminalSession>,
    agent_id: Uuid,
    keys: &[String],
) {
    let data = keys.concat();
    if !data.is_empty() {
        write_terminal_bytes(state, scope, outbound_tx, terminals, agent_id, data.into_bytes()).await;
    }
}

async fn write_terminal_bytes(
    state: &AppState,
    scope: &TenantScope,
    outbound_tx: &OutboundTx,
    terminals: &HashMap<Uuid, TerminalSession>,
    agent_id: Uuid,
    bytes: Vec<u8>,
) {
    if !terminal_input_size_allowed(outbound_tx, agent_id, bytes.len()) {
        return;
    }
    let Some(expected_container_id) = terminals.get(&agent_id).map(|session| session.container_id.clone()) else {
        let _ = outbound_tx.send(terminal_error_frame(agent_id, "terminal is not attached"));
        return;
    };
    match state.gateway_terminal_service().admit_input(scope, agent_id, &expected_container_id).await {
        Ok(true) => {}
        Ok(false) => {
            let _ = outbound_tx.send(terminal_error_frame(
                agent_id,
                "agent is busy or its container changed; attach the terminal again",
            ));
            return;
        }
        Err(err) => {
            tracing::warn!(error = ?err, %agent_id, "terminal input lifecycle admission failed");
            let _ = outbound_tx.send(terminal_error_frame(agent_id, "could not safely send terminal input"));
            return;
        }
    }
    match terminals.get(&agent_id) {
        Some(session) if session.container_id != expected_container_id => {
            let _ = outbound_tx.send(terminal_error_frame(agent_id, "agent container changed; attach again"));
        }
        // `try_send` fails when the input queue is full (client flooding stdin
        // faster than the container drains) or the stream is closed — both are
        // surfaced to the client rather than buffered unboundedly (F058/F059).
        Some(session) if session.input_tx.try_send(bytes).is_err() => {
            let _ = outbound_tx.send(terminal_error_frame(agent_id, "terminal input stream is closed or overloaded"));
        }
        Some(_) => {}
        None => {
            let _ = outbound_tx.send(terminal_error_frame(agent_id, "terminal is not attached"));
        }
    }
}

fn terminal_input_size_allowed(outbound_tx: &OutboundTx, agent_id: Uuid, size: usize) -> bool {
    if size > MAX_TERMINAL_INPUT_BYTES {
        let _ = outbound_tx.send(terminal_error_frame(agent_id, "terminal input payload too large"));
        return false;
    }
    true
}

async fn resize_terminal(
    state: &AppState,
    scope: &TenantScope,
    outbound_tx: &OutboundTx,
    terminals: &HashMap<Uuid, TerminalSession>,
    agent_id: Uuid,
    cols: Option<u16>,
    rows: Option<u16>,
) {
    let Some(session) = terminals.get(&agent_id) else {
        return;
    };
    if !matches!(
        state.gateway_terminal_service().current_access(scope, agent_id, &session.container_id).await,
        Ok(true)
    ) {
        let _ = outbound_tx.send(terminal_error_frame(agent_id, "terminal access is no longer available"));
        return;
    }

    let Some(docker) = state.docker.clone() else {
        let _ = outbound_tx.send(terminal_error_frame(agent_id, docker_unavailable_message()));
        return;
    };
    let cols = cols.unwrap_or(80).max(1);
    let rows = rows.unwrap_or(24).max(1);
    if let Err(err) = resize_container_tty(&docker, &session.container_id, cols, rows).await {
        tracing::debug!(error = %err, agent_id = %agent_id, "failed to resize terminal");
    }
}

fn detach_terminal_by_id(terminals: &mut HashMap<Uuid, TerminalSession>, agent_id: Uuid) {
    if let Some(session) = terminals.remove(&agent_id) {
        session.task.abort();
    }
}

async fn run_terminal_attach(
    state: AppState,
    scope: TenantScope,
    agent_id: Uuid,
    container_id: String,
    cols: u16,
    rows: u16,
    mut input_rx: mpsc::Receiver<Vec<u8>>,
    outbound_tx: OutboundTx,
) {
    let Some(docker) = state.docker.clone() else {
        return;
    };
    let access = state.gateway_terminal_service();
    if !matches!(access.current_access(&scope, agent_id, &container_id).await, Ok(true)) {
        return;
    }
    if let Err(err) = resize_container_tty(&docker, &container_id, cols, rows).await {
        tracing::debug!(error = %err, agent_id = %agent_id, "initial terminal resize failed");
    }

    let attached = docker
        .inner()
        .attach_container(
            &container_id,
            Some(AttachContainerOptions {
                stdin: true,
                stdout: true,
                stderr: true,
                stream: true,
                logs: true,
                detach_keys: None,
            }),
        )
        .await;

    let attached = match attached {
        Ok(attached) => attached,
        Err(err) => {
            outbound_tx.terminal_diagnostic(
                agent_id,
                TerminalDiagnostic::AttachFailed { container_id: &container_id, error: &err },
            );
            return;
        }
    };

    let mut output = attached.output;
    let mut input = attached.input;

    loop {
        tokio::select! {
            chunk = input_rx.recv() => {
                let Some(chunk) = chunk else {
                    break;
                };
                if !matches!(access.current_access(&scope, agent_id, &container_id).await, Ok(true)) {
                    let _ = outbound_tx.send(terminal_error_frame(agent_id, "terminal access is no longer available"));
                    break;
                }
                if let Err(err) = input.write_all(&chunk).await {
                    outbound_tx.terminal_diagnostic(agent_id, TerminalDiagnostic::InputFailed(&err));
                    break;
                }
            }
            chunk = output.next() => {
                match chunk {
                    Some(Ok(output)) => {
                        if !matches!(access.current_access(&scope, agent_id, &container_id).await, Ok(true)) {
                            let _ = outbound_tx.send(terminal_error_frame(agent_id, "terminal access is no longer available"));
                            break;
                        }
                        if outbound_tx.send(terminal_output_frame(agent_id, output.as_ref())).is_err() {
                            break;
                        }
                    }
                    Some(Err(err)) => {
                        outbound_tx.terminal_diagnostic(agent_id, TerminalDiagnostic::OutputFailed(&err));
                        break;
                    }
                    None => break,
                }
            }
        }
    }
}

/// A new distinct terminal attach is refused once this many sessions are open on
/// one connection (F061).
fn terminal_session_limit_reached(current_sessions: usize) -> bool {
    current_sessions >= MAX_TERMINAL_SESSIONS
}

/// Drop sessions whose attach task has already finished (container exited or the
/// output stream ended) so they do not count toward the F061 cap.
fn reap_finished_terminals(terminals: &mut HashMap<Uuid, TerminalSession>) {
    terminals.retain(|_, session| !session.task.is_finished());
}

async fn resize_container_tty(
    docker: &DockerClient,
    container_id: &str,
    cols: u16,
    rows: u16,
) -> Result<(), bollard::errors::Error> {
    docker
        .inner()
        .resize_container_tty(container_id, ResizeContainerTTYOptions { h: rows as i32, w: cols as i32 })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;
    use metrics_exporter_prometheus::PrometheusBuilder;
    use sqlx::PgPool;
    use tokio::io::AsyncBufReadExt;
    use tokio::net::{TcpListener, TcpStream};

    #[test]
    fn prop_other_behavioural_terminal_diagnostics_pair_warn_and_public_frame() {
        use serde_json::{Value, json};

        let attach_error = std::io::Error::other("synthetic attach detail");
        let input_error = std::io::Error::other("synthetic input detail");
        let output_error = std::io::Error::other("synthetic output detail");
        let cases = [
            (
                TerminalDiagnostic::DockerUnavailable,
                "terminal attach rejected: docker unavailable",
                "Docker is not available",
                json!({}),
            ),
            (
                TerminalDiagnostic::AttachRejected("synthetic target rejection"),
                "terminal attach rejected",
                "synthetic target rejection",
                json!({"reason": "synthetic target rejection"}),
            ),
            (
                TerminalDiagnostic::AttachFailed { container_id: "synthetic-container", error: &attach_error },
                "terminal attach failed",
                "terminal attach failed",
                json!({"container_id": "synthetic-container", "error": "synthetic attach detail"}),
            ),
            (
                TerminalDiagnostic::InputFailed(&input_error),
                "terminal input failed",
                "terminal input failed",
                json!({"error": "synthetic input detail"}),
            ),
            (
                TerminalDiagnostic::OutputFailed(&output_error),
                "terminal output failed",
                "terminal output failed",
                json!({"error": "synthetic output detail"}),
            ),
        ];

        for (index, (diagnostic, warning, public_message, mut fields)) in cases.into_iter().enumerate() {
            let agent_id = Uuid::from_u128(1 + index as u128);
            let log = tempfile::NamedTempFile::new().unwrap();
            let subscriber = tracing_subscriber::fmt().json().with_writer(log.reopen().unwrap()).finish();
            let (tx, mut rx) = mpsc::channel(2);
            let outbound = OutboundTx { tx, close: Arc::new(tokio::sync::Notify::new()) };

            tracing::subscriber::with_default(subscriber, || outbound.terminal_diagnostic(agent_id, diagnostic));

            let logged: Value = serde_json::from_str(&std::fs::read_to_string(log.path()).unwrap())
                .unwrap_or_else(|error| panic!("{warning}: expected one structured warning: {error}"));
            fields["agent_id"] = json!(agent_id.to_string());
            fields["message"] = json!(warning);
            assert_eq!(logged["level"], "WARN", "{warning}");
            assert_eq!(logged["fields"], fields, "{warning}");

            let frame = rx.try_recv().unwrap_or_else(|error| panic!("{warning}: expected one public frame: {error}"));
            assert_eq!(
                serde_json::from_str::<Value>(&frame).unwrap(),
                json!({"type": "terminal_error", "payload": {"agentId": agent_id, "message": public_message}}),
                "{warning}"
            );
            assert_eq!(rx.try_recv(), Err(mpsc::error::TryRecvError::Empty), "{warning}");
        }
    }

    async fn next_relay_frame(rx: &mut mpsc::Receiver<String>) -> String {
        tokio::time::timeout(Duration::from_secs(15), rx.recv()).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn realtime_without_initialized_client_reports_unavailable() {
        let (tx, mut rx) = mpsc::channel(4);
        let outbound = OutboundTx { tx, close: Arc::new(tokio::sync::Notify::new()) };
        relay_nats(None, vec!["broadcast.example".into()], outbound).await;
        assert_eq!(next_relay_frame(&mut rx).await, realtime_unavailable_frame());
        assert_eq!(rx.recv().await, None);
    }

    #[tokio::test]
    async fn realtime_probe_without_broker_echo_stays_unavailable() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("nats://{}", listener.local_addr().unwrap());
        let (probe_tx, probe_rx) = tokio::sync::oneshot::channel();
        let broker = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let (read, mut write) = socket.into_split();
            write.write_all(b"INFO {\"max_payload\":1024}\r\n").await.unwrap();
            let mut lines = tokio::io::BufReader::new(read).lines();
            let mut probe_tx = Some(probe_tx);
            while let Some(line) = lines.next_line().await.unwrap() {
                if line == "PING" {
                    write.write_all(b"PONG\r\n").await.unwrap();
                } else if line.starts_with("PUB _INBOX.")
                    && let Some(probe_tx) = probe_tx.take()
                {
                    probe_tx.send(()).unwrap();
                }
            }
        });
        let client = async_nats::connect(url).await.unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        let outbound = OutboundTx { tx, close: Arc::new(tokio::sync::Notify::new()) };
        let relay = tokio::spawn(relay_nats(Some(client), vec!["broadcast.example".into()], outbound));

        tokio::time::timeout(Duration::from_secs(5), probe_rx).await.unwrap().unwrap();
        tokio::time::pause();
        tokio::time::advance(REALTIME_PROBE_TIMEOUT).await;
        assert_eq!(next_relay_frame(&mut rx).await, realtime_unavailable_frame());
        assert!(rx.try_recv().is_err());
        relay.abort();
        broker.abort();
    }

    #[tokio::test]
    #[ignore = "requires an isolated NATS daemon at FORGE_WS_TEST_NATS_ADDR"]
    async fn realtime_relay_recovers_after_broker_connection_loss() {
        let broker = std::env::var("FORGE_WS_TEST_NATS_ADDR").expect("set the isolated NATS host:port");
        let publisher = async_nats::connect(format!("nats://{broker}")).await.unwrap();
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
        let url = format!("nats://{}", listener.local_addr().unwrap());
        let scope = TenantScope::with_axes(
            OrgId::from(Uuid::new_v4()),
            UserId::from(Uuid::new_v4()),
            Some(WorkspaceId::from(Uuid::new_v4())),
            Some(TeamId::from(Uuid::new_v4())),
            Some(ProjectId::from(Uuid::new_v4())),
        );
        let subjects: Vec<_> =
            subscription_subjects(&scope).into_iter().chain(admin_subscription_subjects("owner")).collect();
        let (tx, mut rx) = mpsc::channel(16);
        let outbound = OutboundTx { tx, close: Arc::new(tokio::sync::Notify::new()) };

        // The bound listener accepts only when the proxy is running. Aborting the
        // proxy drops the TCP session without disturbing the publisher or broker.
        let start_proxy = || {
            let listener = listener.clone();
            let broker = broker.clone();
            tokio::spawn(async move {
                loop {
                    let (mut downstream, _) = listener.accept().await.unwrap();
                    let mut upstream = TcpStream::connect(&broker).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut downstream, &mut upstream).await;
                }
            })
        };

        let proxy = start_proxy();
        let client = async_nats::connect(url).await.unwrap();
        proxy.abort();
        let _ = proxy.await;
        let relay = tokio::spawn(relay_nats(Some(client), subjects.clone(), outbound));
        assert_eq!(next_relay_frame(&mut rx).await, realtime_unavailable_frame());
        let proxy = start_proxy();
        assert_eq!(next_relay_frame(&mut rx).await, realtime_ready_frame());
        publisher.publish(subjects[0].clone(), "before-loss".into()).await.unwrap();
        assert_eq!(next_relay_frame(&mut rx).await, "before-loss");

        proxy.abort();
        let _ = proxy.await;
        assert_eq!(next_relay_frame(&mut rx).await, realtime_disconnected_frame());
        assert!(tokio::time::timeout(REALTIME_CHECK_INTERVAL, rx.recv()).await.is_err());
        let proxy = start_proxy();
        assert_eq!(next_relay_frame(&mut rx).await, realtime_ready_frame());
        publisher.publish("broadcast.other-tenant", "out of scope".into()).await.unwrap();
        for (index, subject) in subjects.into_iter().enumerate() {
            publisher.publish(subject, format!("after-recovery-{index}").into()).await.unwrap();
            assert_eq!(next_relay_frame(&mut rx).await, format!("after-recovery-{index}"));
        }
        relay.abort();
        proxy.abort();
    }

    /// Minimal in-process NATS broker for literal subjects: INFO/PING/SUB/PUB,
    /// delivering a PUB to every subscription whose subject is byte-identical,
    /// which is NATS matching for wildcard-free subjects. A wildcard SUB panics,
    /// so this fake cannot quietly stand in for semantics it does not model.
    async fn start_literal_nats_broker() -> String {
        type Subscriptions = Arc<std::sync::Mutex<Vec<(String, String, mpsc::UnboundedSender<Vec<u8>>)>>>;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("nats://{}", listener.local_addr().unwrap());
        let subscriptions: Subscriptions = Arc::default();
        tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let subscriptions = subscriptions.clone();
                tokio::spawn(async move {
                    let (read, mut write) = socket.into_split();
                    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
                    tokio::spawn(async move {
                        while let Some(bytes) = out_rx.recv().await {
                            if write.write_all(&bytes).await.is_err() {
                                return;
                            }
                        }
                    });
                    out_tx.send(b"INFO {\"max_payload\":1048576}\r\n".to_vec()).unwrap();
                    let mut lines = tokio::io::BufReader::new(read);
                    let mut line = String::new();
                    while lines.read_line(&mut line).await.unwrap_or(0) > 0 {
                        let parts: Vec<String> = line.split_whitespace().map(str::to_string).collect();
                        line.clear();
                        match parts.first().map(String::as_str) {
                            Some("PING") => {
                                let _ = out_tx.send(b"PONG\r\n".to_vec());
                            }
                            Some("SUB") => {
                                let (subject, sid) = (&parts[1], parts.last().unwrap());
                                assert!(!subject.contains(['*', '>']), "fake broker models literal subjects only");
                                subscriptions.lock().unwrap().push((subject.clone(), sid.clone(), out_tx.clone()));
                            }
                            Some("PUB") => {
                                let len: usize = parts.last().unwrap().parse().unwrap();
                                let mut payload = vec![0u8; len + 2];
                                tokio::io::AsyncReadExt::read_exact(&mut lines, &mut payload).await.unwrap();
                                payload.truncate(len);
                                for (subject, sid, tx) in subscriptions.lock().unwrap().iter() {
                                    if *subject == parts[1] {
                                        let mut frame = format!("MSG {subject} {sid} {len}\r\n").into_bytes();
                                        frame.extend_from_slice(&payload);
                                        frame.extend_from_slice(b"\r\n");
                                        let _ = tx.send(frame);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
        });
        url
    }

    async fn ready_relay(url: &str, scope: &TenantScope) -> mpsc::Receiver<String> {
        let (tx, mut rx) = mpsc::channel(16);
        let outbound = OutboundTx { tx, close: Arc::new(tokio::sync::Notify::new()) };
        let client = async_nats::connect(url).await.unwrap();
        tokio::spawn(relay_nats(Some(client), subscription_subjects(scope), outbound));
        assert_eq!(next_relay_frame(&mut rx).await, realtime_ready_frame());
        rx
    }

    fn session_scope(org: Uuid, user: Uuid, workspace: Uuid) -> TenantScope {
        TenantScope::with_axes(
            OrgId::from(org),
            UserId::from(user),
            Some(WorkspaceId::from(workspace)),
            Some(TeamId::from(Uuid::new_v4())),
            Some(ProjectId::from(Uuid::new_v4())),
        )
    }

    /// Asserts a session's next frame is a sentinel published after everything
    /// else on its organization root, i.e. no earlier frame reached it.
    async fn assert_received_nothing(
        publisher: &async_nats::Client,
        org: Uuid,
        session: &mut mpsc::Receiver<String>,
        label: &str,
    ) {
        let sentinel = format!("sentinel-{label}");
        publisher.publish(format!("broadcast.{org}"), sentinel.clone().into()).await.unwrap();
        assert_eq!(next_relay_frame(session).await, sentinel, "{label} received a frame meant for someone else");
    }

    /// #1366: a context candidate event reaches every session that can read the
    /// candidate queue over REST (same organization, same active workspace) and
    /// no session of another workspace or another organization.
    #[tokio::test]
    async fn context_candidate_events_reach_only_their_workspace_readers() {
        use crate::domain::context::{ContextCandidateBroadcast, ContextCandidateBroadcastEvent};

        let url = start_literal_nats_broker().await;
        let (org_a, org_b, workspace, other_workspace) =
            (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let owner = Uuid::new_v4();
        let mut owner_session = ready_relay(&url, &session_scope(org_a, owner, workspace)).await;
        let mut reader = ready_relay(&url, &session_scope(org_a, Uuid::new_v4(), workspace)).await;
        let mut other_workspace_member =
            ready_relay(&url, &session_scope(org_a, Uuid::new_v4(), other_workspace)).await;
        // Same user and workspace ids as the owner, but another organization.
        let mut other_org = ready_relay(&url, &session_scope(org_b, owner, workspace)).await;
        let publisher = async_nats::connect(&url).await.unwrap();

        let broadcast = ContextCandidateBroadcast::new(
            ContextCandidateBroadcastEvent::Created,
            Uuid::new_v4(),
            "memory",
            "pending",
            workspace,
            chrono::Utc::now(),
        );
        let frame = broadcast.payload().to_string();
        publisher.publish(broadcast.subject(org_a), frame.clone().into()).await.unwrap();

        assert_eq!(next_relay_frame(&mut owner_session).await, frame, "the proposing owner missed the event");
        assert_eq!(next_relay_frame(&mut reader).await, frame, "a second reader of the workspace missed the event");
        assert_received_nothing(&publisher, org_a, &mut other_workspace_member, "other-workspace member").await;
        assert_received_nothing(&publisher, org_b, &mut other_org, "other-organization session").await;
    }

    /// #1366: a revoked-credential frame reaches its owner's sessions and no
    /// other member of the same organization.
    #[tokio::test]
    async fn credential_status_reaches_only_its_owner() {
        use crate::domain::cli_auth_proxy::RevokedCliCredential;

        let url = start_literal_nats_broker().await;
        let (org, workspace, owner) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut owner_session = ready_relay(&url, &session_scope(org, owner, workspace)).await;
        let mut member = ready_relay(&url, &session_scope(org, Uuid::new_v4(), workspace)).await;
        let publisher = async_nats::connect(&url).await.unwrap();

        let credential = RevokedCliCredential {
            user_id: owner,
            cli_tool: "codex".to_string(),
            reason: "invalid_grant".to_string(),
            revoked_at: chrono::Utc::now(),
        };
        let frame = credential.status_update_frame(Uuid::new_v4()).to_frame_string().unwrap();
        publisher.publish(credential.status_update_subject(org), frame.clone().into()).await.unwrap();

        assert_eq!(next_relay_frame(&mut owner_session).await, frame, "the credential owner missed the frame");
        assert_received_nothing(&publisher, org, &mut member, "other member").await;
    }

    /// Short stand-in for `WS_AUTH_INTERVAL` so the #1394 tests run fast.
    const TEST_AUTH_INTERVAL: Duration = Duration::from_millis(100);

    /// A realtime session over real PostgreSQL and the literal broker, wired as
    /// `handle_ws` wires it: checked before subscribing, relay in a `JoinSet`,
    /// and the authorization monitor running beside it.
    struct AxisSession {
        org: Uuid,
        user: Uuid,
        workspace: Uuid,
        team: Uuid,
        project: Uuid,
        state: AppState,
        url: String,
        relay: JoinSet<()>,
        rx: mpsc::Receiver<String>,
        monitor: JoinHandle<()>,
        publisher: async_nats::Client,
    }

    impl AxisSession {
        fn team_subject(&self) -> String {
            format!("broadcast.{}.scope.team.{}", self.org, self.team)
        }

        fn project_subject(&self) -> String {
            format!("broadcast.{}.scope.project.{}", self.org, self.project)
        }

        fn workspace_subject(&self) -> String {
            crate::domain::gateway::workspace_broadcast_subject(self.org, self.workspace)
        }

        async fn assert_delivers(&mut self, subject: String, label: &str) {
            self.publisher.publish(subject, label.to_string().into()).await.unwrap();
            assert_eq!(next_relay_frame(&mut self.rx).await, label, "a live session missed a {label} event");
        }

        /// The monitor ends within one check, the session is torn down as
        /// `handle_ws` does, and a later event on `subject` never arrives.
        async fn assert_closed_within_one_check(&mut self, subject: String) {
            tokio::time::timeout(TEST_AUTH_INTERVAL + WS_AUTH_TIMEOUT, &mut self.monitor)
                .await
                .expect("the session outlived one authorization check after losing a scope axis")
                .unwrap();
            drop(std::mem::take(&mut self.relay));
            self.publisher.publish(subject, "after-revocation".into()).await.unwrap();
            self.publisher.flush().await.unwrap();
            let next = tokio::time::timeout(Duration::from_secs(15), self.rx.recv()).await.unwrap();
            assert_eq!(next, None, "a session that lost a scope axis received a further event");
        }

        /// Refreshes with the session's original (now possibly stale) refresh
        /// token, as the browser does, then opens a new session with the result
        /// through the gateway's own pre-subscribe check. Returns the refreshed
        /// axes and the new session's frames.
        async fn reconnect_after_refresh(
            &self,
        ) -> ((Option<Uuid>, Option<Uuid>, Option<Uuid>), mpsc::Receiver<String>) {
            let refresh = self
                .state
                .jwt
                .create_refresh_token_with_axes_and_expiry(
                    self.user,
                    self.org,
                    "member",
                    Some(self.workspace),
                    Some(self.team),
                    Some(self.project),
                    3600,
                )
                .unwrap();
            let refreshed =
                self.state.user_service().refresh_session(&refresh).await.expect("refresh after losing a scope axis");
            let claims = self.state.jwt.verify_token(refreshed.access_token()).unwrap();
            let scope = crate::test_support::tenant_scope_for_ids_with_axes(
                claims.org,
                claims.sub,
                claims.workspace_id,
                claims.team_id,
                claims.project_id,
            );
            assert!(
                websocket_session_valid(&self.state, &scope, &claims).await,
                "the gateway refused the refreshed token"
            );
            let rx = ready_relay(&self.url, &scope).await;
            ((claims.workspace_id, claims.team_id, claims.project_id), rx)
        }
    }

    async fn insert(pool: &PgPool, sql: &str, ids: &[Uuid]) {
        let mut query = sqlx::query(sql);
        for id in ids {
            query = query.bind(id);
        }
        query.execute(pool).await.unwrap_or_else(|_| panic!("seed failed: {sql}"));
    }

    /// Seeds a member who belongs to the session's team and reads the session's
    /// project only through project membership (the project sits in a team the
    /// member is not in), then opens a realtime session over all three axes.
    async fn open_axis_session(pool: PgPool) -> AxisSession {
        let [org, user, workspace, team, project_team, project] = std::array::from_fn(|_| Uuid::new_v4());
        insert(&pool, "INSERT INTO organizations (id, name, slug) VALUES ($1, 'Org', $1::text)", &[org]).await;
        insert(&pool, "INSERT INTO workspaces (id, organization_id, name) VALUES ($1, $2, 'Main')", &[workspace, org])
            .await;
        insert(&pool, "INSERT INTO users (id, email) VALUES ($1, $1::text || '@example.com')", &[user]).await;
        insert(
            &pool,
            "INSERT INTO organization_members (organization_id, user_id, role) VALUES ($1, $2, 'member')",
            &[org, user],
        )
        .await;
        for id in [team, project_team] {
            insert(
                &pool,
                "INSERT INTO teams (id, organization_id, name, slug) VALUES ($1, $2, 'T', $1::text)",
                &[id, org],
            )
            .await;
        }
        insert(&pool, "INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'maintainer')", &[team, user])
            .await;
        insert(
            &pool,
            "INSERT INTO projects (id, organization_id, workspace_id, team_id, name, slug)
             VALUES ($1, $2, $3, $4, 'P', $1::text)",
            &[project, org, workspace, project_team],
        )
        .await;
        insert(
            &pool,
            "INSERT INTO project_members (project_id, user_id, role) VALUES ($1, $2, 'maintainer')",
            &[project, user],
        )
        .await;

        let state = crate::test_support::app_state_with_mock_provider(pool, "mock", "ok").await;
        let token = crate::test_support::mint_test_jwt_with_axes(
            org,
            user,
            "member",
            Some(workspace),
            Some(team),
            Some(project),
        );
        let claims = state.jwt.verify_token(&token).unwrap();
        let scope =
            crate::test_support::tenant_scope_for_ids_with_axes(org, user, Some(workspace), Some(team), Some(project));
        assert!(websocket_session_valid(&state, &scope, &claims).await, "the pre-subscribe check rejected valid axes");

        let url = start_literal_nats_broker().await;
        let (tx, mut rx) = mpsc::channel(16);
        let outbound = OutboundTx { tx, close: Arc::new(tokio::sync::Notify::new()) };
        let mut relay = JoinSet::new();
        relay.spawn(relay_nats(
            Some(async_nats::connect(&url).await.unwrap()),
            subscription_subjects(&scope),
            outbound,
        ));
        assert_eq!(next_relay_frame(&mut rx).await, realtime_ready_frame());
        let monitor_state = state.clone();
        let monitor = tokio::spawn(async move {
            monitor_websocket_authorization(&monitor_state, &scope, &claims, TEST_AUTH_INTERVAL).await;
        });
        let publisher = async_nats::connect(&url).await.unwrap();
        let mut session =
            AxisSession { org, user, workspace, team, project, state, url, relay, rx, monitor, publisher };
        for (subject, label) in [
            (session.team_subject(), "team"),
            (session.project_subject(), "project"),
            (session.workspace_subject(), "workspace"),
        ] {
            session.assert_delivers(subject, label).await;
        }
        session
    }

    /// #1394: a session whose axes all stay valid survives repeated checks.
    #[sqlx::test(migrations = "../db/migrations")]
    async fn session_with_valid_axes_keeps_receiving_scope_events(pool: PgPool) {
        let mut session = open_axis_session(pool).await;
        tokio::time::sleep(TEST_AUTH_INTERVAL * 5).await;
        assert!(!session.monitor.is_finished(), "a session with valid axes was closed");
        for (subject, label) in [
            (session.team_subject(), "team"),
            (session.project_subject(), "project"),
            (session.workspace_subject(), "workspace"),
        ] {
            session.assert_delivers(subject, label).await;
        }
        session.monitor.abort();

        let (axes, mut rx) = session.reconnect_after_refresh().await;
        assert_eq!(
            axes,
            (Some(session.workspace), Some(session.team), Some(session.project)),
            "refresh changed valid axes"
        );
        session.publisher.publish(session.team_subject(), "team-after-refresh".into()).await.unwrap();
        assert_eq!(next_relay_frame(&mut rx).await, "team-after-refresh");
    }

    /// #1394: removing the member from the session's team closes the session;
    /// a refresh drops only the team, and the reconnect gets organization and
    /// workspace events but no team events.
    #[sqlx::test(migrations = "../db/migrations")]
    async fn session_closes_when_member_is_removed_from_team(pool: PgPool) {
        let mut session = open_axis_session(pool.clone()).await;
        insert(&pool, "DELETE FROM team_members WHERE team_id = $1 AND user_id = $2", &[session.team, session.user])
            .await;
        session.assert_closed_within_one_check(session.team_subject()).await;

        let (axes, mut rx) = session.reconnect_after_refresh().await;
        assert_eq!(axes, (Some(session.workspace), None, Some(session.project)));
        session.publisher.publish(session.team_subject(), "team-after-removal".into()).await.unwrap();
        assert_received_nothing(&session.publisher, session.org, &mut rx, "team after removal").await;
        session.publisher.publish(session.workspace_subject(), "workspace".into()).await.unwrap();
        assert_eq!(next_relay_frame(&mut rx).await, "workspace");
    }

    /// #1394: removing the member from the session's project closes the session;
    /// a refresh drops only the project.
    #[sqlx::test(migrations = "../db/migrations")]
    async fn session_closes_when_member_is_removed_from_project(pool: PgPool) {
        let mut session = open_axis_session(pool.clone()).await;
        insert(
            &pool,
            "DELETE FROM project_members WHERE project_id = $1 AND user_id = $2",
            &[session.project, session.user],
        )
        .await;
        session.assert_closed_within_one_check(session.project_subject()).await;

        let (axes, mut rx) = session.reconnect_after_refresh().await;
        assert_eq!(axes, (Some(session.workspace), Some(session.team), None));
        session.publisher.publish(session.project_subject(), "project-after-removal".into()).await.unwrap();
        assert_received_nothing(&session.publisher, session.org, &mut rx, "project after removal").await;
        session.publisher.publish(session.workspace_subject(), "workspace".into()).await.unwrap();
        assert_eq!(next_relay_frame(&mut rx).await, "workspace");
    }

    /// #1394: deleting the session's workspace closes the session; a refresh
    /// falls back to organization level (no workspace, so no project either, as
    /// login issues) and keeps the still-valid team.
    #[sqlx::test(migrations = "../db/migrations")]
    async fn session_closes_when_workspace_is_deleted(pool: PgPool) {
        let mut session = open_axis_session(pool.clone()).await;
        insert(&pool, "UPDATE workspaces SET deleted_at = NOW() WHERE id = $1", &[session.workspace]).await;
        session.assert_closed_within_one_check(session.workspace_subject()).await;

        let (axes, mut rx) = session.reconnect_after_refresh().await;
        assert_eq!(axes, (None, Some(session.team), None));
        session.publisher.publish(session.workspace_subject(), "workspace-after-delete".into()).await.unwrap();
        session.publisher.publish(session.project_subject(), "project-after-delete".into()).await.unwrap();
        assert_received_nothing(&session.publisher, session.org, &mut rx, "deleted workspace").await;
        session.publisher.publish(session.team_subject(), "team".into()).await.unwrap();
        assert_eq!(next_relay_frame(&mut rx).await, "team");
    }

    #[test]
    fn ws_query_deserializes() {
        let query: WsQuery = serde_json::from_str(r#"{"token":"eyJhbGciOiJIUzI1NiJ9.test.sig"}"#).unwrap();
        assert_eq!(query.token, "eyJhbGciOiJIUzI1NiJ9.test.sig");
    }

    #[test]
    fn ws_query_missing_token_fails() {
        let result = serde_json::from_str::<WsQuery>(r#"{}"#);
        assert!(result.is_err());
    }

    #[test]
    fn ws_query_empty_token_deserializes() {
        let query: WsQuery = serde_json::from_str(r#"{"token":""}"#).unwrap();
        assert!(query.token.is_empty());
    }

    #[test]
    fn outbound_tx_sheds_a_slow_client_instead_of_buffering_unboundedly() {
        let recorder = PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();
        let (tx, _rx) = mpsc::channel(1);
        let tx = OutboundTx { tx, close: Arc::new(tokio::sync::Notify::new()) };

        metrics::with_local_recorder(&recorder, || {
            register_metrics();
            let has_line = |expected| handle.render().lines().any(|line| line == expected);
            assert!(has_line("# TYPE agentforge_ws_outbound_shed_total counter"));
            assert!(has_line("agentforge_ws_outbound_shed_total 0"));

            assert!(tx.send("queued".into()).is_ok());
            assert!(tx.close.notified().now_or_never().is_none());
            assert!(has_line("agentforge_ws_outbound_shed_total 0"));

            assert!(tx.send("shed".into()).is_err());
            assert!(tx.close.notified().now_or_never().is_some());
            assert!(has_line("agentforge_ws_outbound_shed_total 1"));
        });
    }

    #[test]
    fn outbound_tx_errors_when_client_is_gone() {
        let recorder = PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();
        let (tx, rx) = mpsc::channel(1);
        let tx = OutboundTx { tx, close: Arc::new(tokio::sync::Notify::new()) };
        drop(rx);

        metrics::with_local_recorder(&recorder, || {
            register_metrics();
            let unchanged = || handle.render().lines().any(|line| line == "agentforge_ws_outbound_shed_total 0");
            assert!(unchanged());
            assert!(tx.send("closed".into()).is_err());
            assert!(tx.close.notified().now_or_never().is_some());
            assert!(unchanged());
        });
    }

    #[test]
    fn terminal_session_limit_caps_concurrent_attachments() {
        assert!(!terminal_session_limit_reached(MAX_TERMINAL_SESSIONS - 1));
        // The (MAX+1)-th distinct attach is refused.
        assert!(terminal_session_limit_reached(MAX_TERMINAL_SESSIONS));
        assert!(terminal_session_limit_reached(MAX_TERMINAL_SESSIONS + 1));
    }

    #[test]
    fn write_terminal_bytes_rejects_oversized_payload() {
        let (tx, mut rx) = mpsc::channel::<String>(4);
        let outbound = OutboundTx { tx, close: Arc::new(tokio::sync::Notify::new()) };
        let agent = Uuid::new_v4();
        // One byte over the cap is rejected with an error frame, never queued.
        assert!(!terminal_input_size_allowed(&outbound, agent, MAX_TERMINAL_INPUT_BYTES + 1));
        let frame = rx.try_recv().expect("an error frame should be emitted");
        assert!(frame.contains("too large"), "frame: {frame}");
    }

    #[test]
    fn prop_parsing_bounds_terminal_bytes_sessions_and_outbound_queue() {
        let agent_id = Uuid::from_u128(1);
        let (tx, mut rx) = mpsc::channel(1);
        let outbound = OutboundTx { tx, close: Arc::new(tokio::sync::Notify::new()) };
        for (size, allowed) in [
            (0, true),
            (MAX_TERMINAL_INPUT_BYTES - 1, true),
            (MAX_TERMINAL_INPUT_BYTES, true),
            (MAX_TERMINAL_INPUT_BYTES + 1, false),
            (usize::MAX, false),
        ] {
            assert_eq!(terminal_input_size_allowed(&outbound, agent_id, size), allowed, "size {size}");
            if !allowed {
                let frame: serde_json::Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
                assert_eq!(
                    frame,
                    serde_json::json!({
                        "type": "terminal_error",
                        "payload": {"agentId": agent_id, "message": "terminal input payload too large"},
                    }),
                );
            }
            assert_eq!(rx.try_recv(), Err(mpsc::error::TryRecvError::Empty));
            assert!(outbound.close.notified().now_or_never().is_none());
        }

        for (count, reached) in [
            (0, false),
            (MAX_TERMINAL_SESSIONS - 1, false),
            (MAX_TERMINAL_SESSIONS, true),
            (MAX_TERMINAL_SESSIONS + 1, true),
            (usize::MAX, true),
        ] {
            assert_eq!(terminal_session_limit_reached(count), reached, "session count {count}");
        }

        for capacity in 1..=4 {
            let (tx, mut rx) = mpsc::channel(capacity);
            let outbound = OutboundTx { tx, close: Arc::new(tokio::sync::Notify::new()) };
            for index in 0..capacity {
                assert!(outbound.send(index.to_string()).is_ok());
                assert!(outbound.close.notified().now_or_never().is_none());
            }
            assert!(outbound.send("rejected".into()).is_err());
            assert!(outbound.close.notified().now_or_never().is_some());
            assert_eq!(rx.try_recv().unwrap(), "0");

            assert!(outbound.send("refill".into()).is_ok());
            assert!(outbound.close.notified().now_or_never().is_none());
            for index in 1..capacity {
                assert_eq!(rx.try_recv().unwrap(), index.to_string());
            }
            assert_eq!(rx.try_recv().unwrap(), "refill");
            assert_eq!(rx.try_recv(), Err(mpsc::error::TryRecvError::Empty));
        }
    }

    #[tokio::test]
    async fn reap_finished_terminals_drops_completed_but_keeps_live_sessions() {
        let mut terminals: HashMap<Uuid, TerminalSession> = HashMap::new();

        // A session whose task has run to completion.
        let (signal_tx, signal_rx) = tokio::sync::oneshot::channel();
        let finished = tokio::spawn(async move {
            let _ = signal_tx.send(());
        });
        signal_rx.await.unwrap();
        while !finished.is_finished() {
            tokio::task::yield_now().await;
        }
        let (in_tx_a, _in_rx_a) = mpsc::channel::<Vec<u8>>(1);
        let dead_id = Uuid::new_v4();
        terminals.insert(dead_id, TerminalSession { container_id: "c-dead".into(), input_tx: in_tx_a, task: finished });

        // A still-running session.
        let live = tokio::spawn(async { std::future::pending::<()>().await });
        let (in_tx_b, _in_rx_b) = mpsc::channel::<Vec<u8>>(1);
        let live_id = Uuid::new_v4();
        terminals.insert(live_id, TerminalSession { container_id: "c-live".into(), input_tx: in_tx_b, task: live });

        reap_finished_terminals(&mut terminals);

        assert_eq!(terminals.len(), 1);
        assert!(terminals.contains_key(&live_id));
        assert!(!terminals.contains_key(&dead_id));

        if let Some(session) = terminals.remove(&live_id) {
            session.task.abort();
        }
    }
}
