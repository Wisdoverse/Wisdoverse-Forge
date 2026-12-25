//! JetStream consumer that turns sidecar-emitted task results into DB
//! complete/fail.
//!
//! The flow is: sidecar executes the wrapped CLI → publishes a signed envelope
//! to `orchestration.result.<agent_id>` → JetStream persists it → this durable
//! consumer verifies the envelope signature against the per-agent HMAC secret
//! stored at spawn time → resolves `agent_id → organization_id` via the
//! `participants` table → applies the result to `orchestration_tasks` and
//! releases the participant.
//!
//! Issue #39: signature verification is enforced here. Any envelope that
//! fails verification (bad key, tampered payload, missing agent row, or
//! timestamp outside the ±5 min replay window) is dropped and bumps
//! `orchestration_result_unauthorized_total{reason=…}` so operators can
//! spot forgery attempts on their dashboards without reading per-message
//! logs.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use async_nats::Client;
use async_nats::jetstream::consumer::{self, PullConsumer, pull};
use async_nats::jetstream::{self, AckKind};
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::watch;
use uuid::Uuid;

use crate::dead_events::{DeadEvent, DeadEventRecorder, payload_excerpt};

use agentforge_core::orchestration_protocol::{
    RESULT_SUBJECT_PREFIX, SignedEnvelope, TaskOutcome, TaskResult, parse_result_subject_with_prefix,
    result_subject_wildcard,
};
use agentforge_core::{CompletionVerifier, ExpectedResult};
use agentforge_db::entities::OrchestrationTask;
use agentforge_db::inbox_notifications::{TaskOwnerNotificationKind, upsert_task_owner_lifecycle_notification_in_tx};

use crate::orchestration_realtime::publish_task_update;
use crate::release_task_dependents_in_tx;

// Replay window (skew tolerance, ±5 min): the shared single source of truth and
// its deterministic boundary test live in `crate::replay_window`. The window is
// narrower than the 15-min JWT window because these messages are produced by a
// sidecar we just spawned — the tolerance only absorbs NTP drift + one
// scheduling lag. (`TIMESTAMP_REPLAY_WINDOW_SECS` itself is imported only where
// the tests reference it, to avoid a non-test unused-import.)
use crate::replay_window::within_replay_window;
pub const ORCHESTRATION_RESULTS_STREAM: &str = "ORCHESTRATION_RESULTS";
pub const ORCHESTRATION_RESULTS_DURABLE: &str = "orchestration-result-handler";
const FETCH_BATCH_SIZE: usize = 8;
const FETCH_TIMEOUT_MS: u64 = 500;
const ACK_WAIT_SECS: u64 = 30;
const MAX_DELIVER: i64 = 5;

/// Filter subject for the orchestration-result consumer. Must stay aligned
/// with the result stream subject set.
pub fn results_filter() -> String {
    result_subject_wildcard()
}

/// Build a wildcard filter for a custom result subject prefix. Used by
/// integration tests to isolate their JetStream stream from the shared
/// production `orchestration.result.>` work queue. Multi-token (`.>`) to mirror
/// production and capture the #457 namespaced 4-token shape under the prefix.
pub fn results_filter_for(subject_prefix: &str) -> String {
    format!("{subject_prefix}.>")
}

#[derive(Debug, Clone)]
pub struct OrchestrationResultConsumerConfig {
    pub stream_name: String,
    pub durable_name: String,
    pub filter_subject: String,
    pub subject_prefix: String,
}

impl Default for OrchestrationResultConsumerConfig {
    fn default() -> Self {
        Self::production()
    }
}

impl OrchestrationResultConsumerConfig {
    pub fn production() -> Self {
        Self {
            stream_name: ORCHESTRATION_RESULTS_STREAM.to_string(),
            durable_name: ORCHESTRATION_RESULTS_DURABLE.to_string(),
            filter_subject: results_filter(),
            subject_prefix: RESULT_SUBJECT_PREFIX.to_string(),
        }
    }
}

/// Typed error returned by `handle_message`. The variant determines how the
/// caller ACKs the JetStream message.
#[derive(Debug)]
pub enum HandleError {
    /// Security-relevant rejection. Ack with Term — redelivery won't help.
    Unauthorized { reason: &'static str, detail: String },
    /// Transient infra failure (DB, network). Nak so JetStream can redeliver.
    Transient(anyhow::Error),
}

impl std::fmt::Display for HandleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unauthorized { reason, detail } => write!(f, "unauthorized ({reason}): {detail}"),
            Self::Transient(err) => write!(f, "transient: {err}"),
        }
    }
}

impl std::error::Error for HandleError {}

/// Resolves `agent_id → organization_id` via the `participants` table. Modeled
/// as a trait so the integration test can swap in a deterministic in-memory
/// implementation without a Postgres dependency.
#[async_trait]
pub trait ParticipantLookup: Clone + Send + Sync + 'static {
    async fn find_org(&self, agent_id: Uuid) -> Result<Option<Uuid>>;
}

/// Applies a task outcome (completion or failure) and releases the
/// participant so the auto-dispatcher can hand them the next task.
#[async_trait]
pub trait TaskWriter: Clone + Send + Sync + 'static {
    async fn apply(&self, organization_id: Uuid, result: TaskResult) -> Result<()>;
}

/// Fetches the per-agent HMAC secret persisted at spawn time. Modeled as a
/// trait so tests can inject fixed keys without a DB. Not tenant-scoped —
/// the consumer runs in a worker context without `TenantScope`, and the
/// `agent_id` comes from the NATS subject which is already the identity we
/// verify against. Returning `Ok(None)` for an unknown agent is the
/// expected path for forged subjects and for agents spawned before
/// migration 025; the consumer treats it as a verification failure.
#[async_trait]
pub trait HmacSecretLookup: Clone + Send + Sync + 'static {
    async fn find_secret(&self, agent_id: Uuid) -> Result<Option<String>>;
}

pub struct OrchestrationResultWorker<L, W, H> {
    consumer: PullConsumer,
    lookup: L,
    writer: W,
    hmac: H,
    config: OrchestrationResultConsumerConfig,
    /// Optional dead-letter recorder. Defaulted `None` so every existing
    /// construction site (tests, the free `handle_message*` path) compiles
    /// unchanged; production wiring installs a `SqlxDeadEventRecorder` via
    /// [`Self::with_dead_event_recorder`].
    dead_events: Option<Arc<dyn DeadEventRecorder>>,
}

impl<L, W, H> OrchestrationResultWorker<L, W, H>
where
    L: ParticipantLookup,
    W: TaskWriter,
    H: HmacSecretLookup,
{
    pub async fn connect(client: Client, lookup: L, writer: W, hmac: H) -> Result<Self> {
        Self::connect_with_config(client, lookup, writer, hmac, OrchestrationResultConsumerConfig::production()).await
    }

    pub async fn connect_with_config(
        client: Client,
        lookup: L,
        writer: W,
        hmac: H,
        config: OrchestrationResultConsumerConfig,
    ) -> Result<Self> {
        let jetstream = jetstream::new(client);
        let stream = jetstream
            .get_stream(&config.stream_name)
            .await
            .with_context(|| format!("failed to open JetStream stream {}", config.stream_name))?;

        let pull_config = || pull::Config {
            durable_name: Some(config.durable_name.clone()),
            ack_policy: consumer::AckPolicy::Explicit,
            ack_wait: Duration::from_secs(ACK_WAIT_SECS),
            max_deliver: MAX_DELIVER,
            filter_subject: config.filter_subject.clone(),
            ..Default::default()
        };

        // Bind the durable. get_or_create CREATES it (with our filter) when
        // absent and RETURNS THE EXISTING ONE UNCHANGED when present — it does
        // NOT reconcile the filter (confirmed against async-nats 0.47 +
        // nats-server 2.12). A transient/broker error surfaces here via `?` and
        // fails the bootstrap loudly (the worker is retried on the next process
        // start; WorkQueue retention holds messages meanwhile) — it is NEVER
        // mistaken for "consumer absent" and silently skipped.
        let mut consumer: PullConsumer = stream
            .get_or_create_consumer(&config.durable_name, pull_config())
            .await
            .context("failed to create orchestration result consumer")?;

        // #457 phase 1b: if the bound durable carries a stale pre-#457 filter
        // (e.g. `orchestration.result.*`), it would silently DROP every
        // namespaced 4-token result — tasks stuck in `working` forever. Widening
        // the filter requires delete + recreate (get_or_create won't update it).
        // Safe on this WorkQueue stream: it is the single shared platform
        // consumer (NOT per-agent), recreated once at deploy; unacked messages
        // remain in the stream for redelivery to the recreated consumer.
        let bound_filter = consumer.cached_info().config.filter_subject.clone();
        if bound_filter != config.filter_subject {
            tracing::info!(
                durable = %config.durable_name,
                old_filter = %bound_filter,
                new_filter = %config.filter_subject,
                "migrating orchestration result consumer filter (delete + recreate)"
            );
            stream
                .delete_consumer(&config.durable_name)
                .await
                .with_context(|| format!("delete stale durable {} for #457 filter migration", config.durable_name))?;
            consumer = stream
                .get_or_create_consumer(&config.durable_name, pull_config())
                .await
                .context("recreate orchestration result consumer after #457 filter migration")?;
        }

        // Post-condition: refuse to start bound to the wrong filter rather than
        // silently black-holing namespaced results. delayed-and-loud > silent.
        let final_filter = consumer.cached_info().config.filter_subject.clone();
        if final_filter != config.filter_subject {
            return Err(anyhow::anyhow!(
                "orchestration result consumer bound filter {final_filter:?} != expected {:?}; \
                 #457 filter migration did not take effect — refusing to start",
                config.filter_subject
            ));
        }

        Ok(Self { consumer, lookup, writer, hmac, config, dead_events: None })
    }

    /// Install a dead-letter recorder. Builder so production wiring opts in
    /// without changing the `connect*` signatures (and their test sites).
    pub fn with_dead_event_recorder(mut self, recorder: Arc<dyn DeadEventRecorder>) -> Self {
        self.dead_events = Some(recorder);
        self
    }

    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_ok() && *shutdown.borrow() {
                        tracing::info!(durable = %self.config.durable_name, "Orchestration result worker shutting down");
                        break;
                    }
                }
                batch = self.consumer.fetch().max_messages(FETCH_BATCH_SIZE).expires(Duration::from_millis(FETCH_TIMEOUT_MS)).messages() => {
                    match batch {
                        Ok(mut messages) => {
                            while let Some(message) = messages.next().await {
                                let Ok(message) = message else { break; };
                                let subject = message.subject.to_string();
                                let payload = message.payload.to_vec();
                                match self.handle(&subject, &payload).await {
                                    Ok(()) => {
                                        if let Err(err) = message.ack().await {
                                            metrics::counter!(
                                                "agentforge_orchestration_result_ack_errors_total",
                                                "kind" => "success"
                                            )
                                            .increment(1);
                                            metrics::counter!("orchestration_result_ack_errors_total", "kind" => "success").increment(1);
                                            tracing::warn!(error = %err, %subject, "orchestration result ack failed; will redeliver");
                                        }
                                    }
                                    Err(HandleError::Unauthorized { reason, detail }) => {
                                        tracing::warn!(%reason, %detail, %subject, "orchestration result rejected");
                                        // Dead-letter the permanently-dropped message before the
                                        // Term ack so an operator has a durable record. Best-effort:
                                        // `record` logs its own failures and never blocks the ack.
                                        // org_id/delivery_id are NULL here — these drops are pre-lookup.
                                        if let Some(recorder) = &self.dead_events {
                                            recorder
                                                .record(DeadEvent {
                                                    source: "orchestration.result",
                                                    reason: reason.to_string(),
                                                    subject: subject.clone(),
                                                    detail: Some(detail),
                                                    delivery_id: None,
                                                    org_id: None,
                                                    payload_excerpt: payload_excerpt(&payload),
                                                })
                                                .await;
                                        }
                                        let _ = message.ack_with(AckKind::Term).await;
                                    }
                                    Err(HandleError::Transient(err)) => {
                                        tracing::warn!(error = %err, %subject, "orchestration result transient error; will redeliver");
                                        let _ = message.ack_with(AckKind::Nak(None)).await;
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "orchestration result batch fetch failed");
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                    }
                }
            }
        }
    }

    async fn handle(&self, subject: &str, payload: &[u8]) -> Result<(), HandleError> {
        handle_message_with_subject_prefix(
            &self.lookup,
            &self.writer,
            &self.hmac,
            &self.config.subject_prefix,
            subject,
            payload,
        )
        .await
    }
}

/// Bump `orchestration_result_unauthorized_total{reason}` and return an Err
/// carrying the same reason — one helper so the metric label and the log
/// message can't drift apart.
fn reject_unauthorized<T>(reason: &'static str, detail: impl std::fmt::Display) -> Result<T, HandleError> {
    metrics::counter!("agentforge_orchestration_result_unauthorized_total", "reason" => reason).increment(1);
    metrics::counter!("orchestration_result_unauthorized_total", "reason" => reason).increment(1);
    Err(HandleError::Unauthorized { reason, detail: detail.to_string() })
}

/// Pure handler logic extracted so tests can exercise it without a live NATS
/// client. All validation happens here: subject parsing, payload decode,
/// envelope signature verification (issue #39), agent cross-check,
/// participant lookup, result apply.
pub async fn handle_message<L, W, H>(
    lookup: &L,
    writer: &W,
    hmac: &H,
    subject: &str,
    payload: &[u8],
) -> Result<(), HandleError>
where
    L: ParticipantLookup,
    W: TaskWriter,
    H: HmacSecretLookup,
{
    handle_message_with_subject_prefix(lookup, writer, hmac, RESULT_SUBJECT_PREFIX, subject, payload).await
}

pub async fn handle_message_with_subject_prefix<L, W, H>(
    lookup: &L,
    writer: &W,
    hmac: &H,
    subject_prefix: &str,
    subject: &str,
    payload: &[u8],
) -> Result<(), HandleError>
where
    L: ParticipantLookup,
    W: TaskWriter,
    H: HmacSecretLookup,
{
    // #457 phase 1b: accept BOTH the legacy `<prefix>.<uuid>` and the
    // namespaced `<prefix>.<kind>.<uuid>` shapes. The trailing UUID is the
    // authoritative identity used by every cross-check below; the kind token is
    // observability/defense-in-depth, never the trust anchor. Route the reject
    // through reject_unauthorized so a `bad_subject` Term-drop — newly reachable
    // for the kind shape — increments the unauthorized counter and is alertable,
    // not just a warn log (a silent regression here strands results).
    let parsed = match parse_result_subject_with_prefix(subject, subject_prefix) {
        Some(parsed) => parsed,
        None => return reject_unauthorized("bad_subject", format!("subject {subject}")),
    };
    let subject_agent = parsed.agent_id;
    if parsed.is_legacy() {
        // Drain signal: count receipts on the pre-#457 un-namespaced subject so
        // the legacy-drop deploy can confirm the tail has reached zero. Shares
        // the events.ingest metric name, distinguished by the subject label.
        metrics::counter!("agentforge_nats_legacy_subject_received_total", "subject" => "orchestration.result")
            .increment(1);
    }

    let envelope: SignedEnvelope = serde_json::from_slice(payload)
        .map_err(|err| HandleError::Unauthorized { reason: "envelope_decode_failed", detail: err.to_string() })?;

    // Envelope-stated agent_id MUST match the subject's — verifying the
    // signature of the wrong agent's secret would otherwise pass for a
    // forger who controls any single agent's HMAC key.
    if envelope.agent_id != subject_agent.to_string() {
        return reject_unauthorized(
            "envelope_agent_mismatch",
            format!("subject {subject_agent} vs envelope {}", envelope.agent_id),
        );
    }

    // Replay guard: reject timestamps that drift more than ±5 min from the
    // consumer's clock. Constant window; skew tolerance, not expiry, so we
    // use the same bound on both sides of `now`.
    let now_secs = chrono::Utc::now().timestamp();
    if !within_replay_window(now_secs, envelope.timestamp) {
        return reject_unauthorized(
            "timestamp_outside_window",
            format!("envelope ts {} vs now {now_secs}", envelope.timestamp),
        );
    }

    // Secret lookup is the auth step. `Ok(None)` = row never existed / was
    // cleared on stop / migration 025 hadn't run yet; in every case the
    // right move is to refuse the message rather than fall through.
    let secret = match hmac.find_secret(subject_agent).await {
        Ok(Some(s)) => s,
        Ok(None) => return reject_unauthorized("agent_unknown", format!("no hmac_secret for agent {subject_agent}")),
        Err(err) => {
            metrics::counter!("agentforge_orchestration_result_transient_errors_total", "stage" => "hmac_lookup")
                .increment(1);
            metrics::counter!("orchestration_result_transient_errors_total", "stage" => "hmac_lookup").increment(1);
            return Err(HandleError::Transient(err));
        }
    };

    if !envelope.verify(secret.as_bytes()) {
        return reject_unauthorized("signature_mismatch", format!("agent {subject_agent}"));
    }

    // Parse the payload only after verification — prevents an attacker from
    // trivially exercising `TaskResult` deserialisation on unauthenticated
    // input, and keeps the error taxonomy clean (`bad_payload` only fires
    // for legitimately-signed-but-malformed bodies).
    let result: TaskResult = serde_json::from_value(envelope.payload)
        .map_err(|err| HandleError::Unauthorized { reason: "bad_payload", detail: err.to_string() })?;

    if result.agent_id != subject_agent {
        return reject_unauthorized(
            "payload_agent_mismatch",
            format!("subject {subject_agent} vs payload {}", result.agent_id),
        );
    }
    if result.delivery_id.is_none() {
        return reject_unauthorized("missing_delivery_id", format!("task {}", result.task_id));
    }
    if result.attempt.is_none() {
        return reject_unauthorized("missing_attempt", format!("task {}", result.task_id));
    }

    let organization_id = match lookup.find_org(result.agent_id).await {
        Ok(Some(org_id)) => org_id,
        Ok(None) => {
            return reject_unauthorized(
                "participant_missing",
                format!("no participant registered for agent {}", result.agent_id),
            );
        }
        Err(err) => {
            metrics::counter!("agentforge_orchestration_result_transient_errors_total", "stage" => "participant_lookup")
                .increment(1);
            metrics::counter!("orchestration_result_transient_errors_total", "stage" => "participant_lookup")
                .increment(1);
            return Err(HandleError::Transient(err));
        }
    };

    let apply_started = Instant::now();
    match writer.apply(organization_id, result).await {
        Ok(()) => {
            metrics::histogram!("agentforge_orchestration_result_apply_seconds", "outcome" => "success")
                .record(apply_started.elapsed().as_secs_f64());
            Ok(())
        }
        Err(err) => {
            metrics::histogram!("agentforge_orchestration_result_apply_seconds", "outcome" => "transient_error")
                .record(apply_started.elapsed().as_secs_f64());
            metrics::counter!("agentforge_orchestration_result_transient_errors_total", "stage" => "writer_apply")
                .increment(1);
            metrics::counter!("orchestration_result_transient_errors_total", "stage" => "writer_apply").increment(1);
            Err(HandleError::Transient(err))
        }
    }
}

/// Production `ParticipantLookup` backed by the `participants` table.
#[derive(Clone)]
pub struct SqlxParticipantLookup {
    pool: PgPool,
}

pub fn register_metrics() {
    metrics::describe_counter!(
        "agentforge_orchestration_result_unauthorized_total",
        "Orchestration result envelopes rejected as unauthorized; label = reason"
    );
    metrics::describe_counter!(
        "agentforge_orchestration_result_transient_errors_total",
        "Transient orchestration result consumer failures that should be redelivered; label = stage"
    );
    metrics::describe_counter!(
        "agentforge_orchestration_result_ack_errors_total",
        "JetStream ack send failures for orchestration results; label = kind"
    );
    metrics::describe_counter!(
        "agentforge_orchestration_inbox_duplicate_total",
        "Duplicate orchestration result deliveries deduped by delivery_id"
    );
    metrics::describe_histogram!(
        "agentforge_orchestration_result_apply_seconds",
        "Time spent applying one verified orchestration result to the database"
    );
    metrics::describe_counter!(
        "agentforge_nats_legacy_subject_received_total",
        "Count of messages received on a pre-#457 un-namespaced subject; label = subject. \
         The legacy-drop deploy is gated on the relevant series holding at zero."
    );
    metrics::describe_counter!(
        "agentforge_orchestration_completion_verification_held_total",
        "#793/#875 completed results held in blocked/waiting_verification because they \
         failed their opt-in params.expectedResult contract"
    );

    metrics::counter!("agentforge_orchestration_result_unauthorized_total", "reason" => "none").increment(0);
    metrics::counter!("agentforge_orchestration_result_transient_errors_total", "stage" => "none").increment(0);
    metrics::counter!("agentforge_orchestration_result_ack_errors_total", "kind" => "none").increment(0);
    metrics::counter!("agentforge_orchestration_inbox_duplicate_total").increment(0);
    // #793/#875: prime the held series at zero so it exists at startup (matches the
    // prime-at-zero convention every other counter here follows).
    metrics::counter!("agentforge_orchestration_completion_verification_held_total").increment(0);
    metrics::histogram!("agentforge_orchestration_result_apply_seconds", "outcome" => "success").record(0.0);
    // Materialise the orchestration.result drain series at 0 so the legacy-drop
    // gate distinguishes a true zero from an absent ("no data") series.
    metrics::counter!("agentforge_nats_legacy_subject_received_total", "subject" => "orchestration.result")
        .increment(0);
}

impl SqlxParticipantLookup {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl ParticipantLookup for SqlxParticipantLookup {
    async fn find_org(&self, agent_id: Uuid) -> Result<Option<Uuid>> {
        let row: Option<(Uuid,)> = sqlx::query_as(
            r#"SELECT organization_id
               FROM participants
               WHERE agent_id = $1
               LIMIT 1"#,
        )
        .bind(agent_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| r.0))
    }
}

/// Production `HmacSecretLookup` backed by `agents.hmac_secret`. The row is
/// nullable — we treat "missing row" and "row with NULL secret" the same,
/// returning `Ok(None)` so the caller can emit a uniform
/// `reason=agent_unknown` rejection.
#[derive(Clone)]
pub struct SqlxHmacSecretLookup {
    pool: PgPool,
}

impl SqlxHmacSecretLookup {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl HmacSecretLookup for SqlxHmacSecretLookup {
    async fn find_secret(&self, agent_id: Uuid) -> Result<Option<String>> {
        let row: Option<(Option<String>,)> = sqlx::query_as(r#"SELECT hmac_secret FROM agents WHERE id = $1 LIMIT 1"#)
            .bind(agent_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.and_then(|r| r.0))
    }
}

/// Production `TaskWriter` that mirrors the HTTP `complete_task` / `fail_task`
/// service logic directly against the DB. Reimplementing instead of calling
/// back into the HTTP handlers keeps this worker dependency-free and avoids a
/// loopback authenticated HTTP call from inside the same process.
#[derive(Clone)]
pub struct SqlxTaskWriter {
    pool: PgPool,
    realtime_client: Option<Client>,
}

impl SqlxTaskWriter {
    pub fn new(pool: PgPool) -> Self {
        Self { pool, realtime_client: None }
    }

    pub fn with_realtime(mut self, client: Client) -> Self {
        self.realtime_client = Some(client);
        self
    }
}

#[async_trait]
impl TaskWriter for SqlxTaskWriter {
    async fn apply(&self, organization_id: Uuid, result: TaskResult) -> Result<()> {
        let delivery_id = result.delivery_id.context("orchestration result missing delivery_id")?;
        let attempt = result.attempt.context("orchestration result missing attempt")?;
        let task_id = result.task_id;
        let agent_id = result.agent_id;
        let (status, body) = match result.outcome {
            TaskOutcome::Completed { stdout } => ("completed", json!({ "stdout": stdout })),
            TaskOutcome::Failed { stderr, exit_code } => {
                ("failed", json!({ "message": stderr, "exit_code": exit_code }))
            }
        };
        let mut tx = self.pool.begin().await?;
        // Quarantine holds this guard while invalidating work and clearing the
        // Agent through a separate connection. Take it before any row locks.
        agentforge_db::lock_agent_lifecycle_in_tx(&mut tx, agent_id).await?;

        let inserted = sqlx::query(
            r#"INSERT INTO orchestration_inbox
               (delivery_id, organization_id, task_id, message_type)
               VALUES ($1, $2, $3, 'result')
               ON CONFLICT (delivery_id) DO NOTHING"#,
        )
        .bind(delivery_id)
        .bind(organization_id)
        .bind(task_id)
        .execute(&mut *tx)
        .await?;

        if inserted.rows_affected() == 0 {
            metrics::counter!("agentforge_orchestration_inbox_duplicate_total").increment(1);
            tx.commit().await?;
            return Ok(());
        }

        // Match the claim/re-registration lock order before touching the task.
        // Some legacy rows may already violate single ownership; the release
        // below must still derive availability from all current working tasks.
        sqlx::query_scalar::<_, Uuid>(
            r#"SELECT participant.id
                 FROM participants participant
                 JOIN agents agent
                   ON agent.id = participant.agent_id
                  AND agent.organization_id = participant.organization_id
                WHERE participant.organization_id = $1
                  AND participant.agent_id = $2
                FOR UPDATE OF participant, agent"#,
        )
        .bind(organization_id)
        .bind(agent_id)
        .fetch_optional(&mut *tx)
        .await?;

        // #793/#875 completion verifier (NATS path, opt-in): a `Completed` result
        // for a task that carries a `params.expectedResult` contract is checked
        // against that contract BEFORE the status write. On a miss we hold the task
        // in `blocked / waiting_verification` instead of `completed` so an operator
        // reviews the suspect result rather than trusting a silent false success.
        // `Failed` outcomes are already failures and are never re-verified; tasks
        // with no contract take the existing completed path byte-for-byte. The dedup
        // INSERT above runs at most once per delivery, so this SELECT is off the
        // duplicate hot path.
        let verification_failure: Option<String> = if status == "completed" {
            // The column is nullable JSONB, so the scalar is `Option<Value>`; one
            // `flatten` collapses "no row matched" and "row with NULL params".
            let params: Option<serde_json::Value> = sqlx::query_scalar::<_, Option<serde_json::Value>>(
                r#"SELECT params FROM orchestration_tasks WHERE id = $1 AND organization_id = $2"#,
            )
            .bind(task_id)
            .bind(organization_id)
            .fetch_optional(&mut *tx)
            .await?
            .flatten();

            match ExpectedResult::from_params(params.as_ref()) {
                Some(expected) => CompletionVerifier::verify(&expected, &body).err(),
                None => None,
            }
        } else {
            None
        };

        let updated = if let Some(reason) = verification_failure.as_deref() {
            // Held write: a NEW parallel query that carries the SAME working-state
            // and assignment guards as the completed UPDATE below, but transitions
            // `working -> blocked / waiting_verification` and stores the agent's
            // result so the operator can see what was rejected. Deliberately does
            // NOT set completed_at, progress=100, or retryable — the task did not
            // complete. The hot completed UPDATE is left untouched.
            //
            // #793/#875 FIX 5: the held counter is NOT incremented here. A stale
            // assignment can make this guarded UPDATE match 0 rows; counting before
            // confirming the row would over-count. We increment after the
            // `updated.is_some()` check below instead.
            tracing::info!(
                task_id = %task_id,
                delivery_id = ?delivery_id,
                attempt,
                %organization_id,
                reason,
                "Completed result failed its expectedResult contract; holding for verification",
            );
            sqlx::query_as::<_, OrchestrationTask>(
                r#"UPDATE orchestration_tasks
                   SET status = 'blocked',
                       blocked_reason = 'waiting_verification',
                       result = $3,
                       assigned_agent_id = NULL,
                       lease_expires_at = NULL,
                       updated_at = NOW()
                   WHERE id = $1
                     AND organization_id = $2
                     AND status = 'working'
                     AND last_assignment_id = $4
                     AND attempt = $5
                   RETURNING *"#,
            )
            .bind(task_id)
            .bind(organization_id)
            .bind(&body)
            .bind(delivery_id)
            .bind(attempt)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            // A single UPDATE enforces three invariants at once: tenant scope,
            // working-state guard (transitions from any other status silently no-op),
            // and the result/error column pick. We also stamp completed_at and
            // progress the same way `set_result` does on the HTTP path so the UI
            // renders identically whether the task was completed via the kanban or
            // the worker bridge.
            sqlx::query_as::<_, OrchestrationTask>(
                r#"UPDATE orchestration_tasks
                   SET status = $3,
                       result = CASE WHEN $3 = 'completed' THEN $4 ELSE result END,
                       error  = CASE WHEN $3 = 'failed'    THEN $4 ELSE error  END,
                       progress = CASE WHEN $3 = 'completed' THEN 100 ELSE progress END,
                       lease_expires_at = NULL,
                       retryable = FALSE,
                       completed_at = NOW(),
                       updated_at = NOW()
                   WHERE id = $1
                     AND organization_id = $2
                     AND status = 'working'
                     AND last_assignment_id = $5
                     AND attempt = $6
                   RETURNING *"#,
            )
            .bind(task_id)
            .bind(organization_id)
            .bind(status)
            .bind(&body)
            .bind(delivery_id)
            .bind(attempt)
            .fetch_optional(&mut *tx)
            .await?
        };

        // Effective TASK status that the rest of the flow keys off: a held task is
        // `blocked`, not `completed`. This gates the self-fix enqueue (skipped on a
        // hold), the failure-notification branch, and the broadcast action mapping.
        //
        // The RUN status is tracked separately: a held task's execution attempt
        // genuinely finished (the agent ran and returned a result), so the
        // `task_runs` row is `completed`. The verification verdict is a task-level
        // concern, and `task_runs.status` has a CHECK that only permits
        // queued/working/completed/failed/canceled — `blocked` would violate it.
        let held = verification_failure.is_some();
        let status = if held { "blocked" } else { status };
        let run_status = if held { "completed" } else { status };

        let Some(updated_task) = updated else {
            tracing::warn!(
                task_id = %task_id,
                delivery_id = ?delivery_id,
                attempt,
                %organization_id,
                %status,
                "No working task matched the result; sidecar likely reported for a task that was already canceled or completed",
            );
            tx.commit().await?;
            return Ok(());
        };

        // #793/#875 FIX 5: only now that the held UPDATE confirmably matched a row
        // (a stale assignment would have no-op'd to None above) do we count the
        // hold. This keeps the metric one-per-real-hold rather than one-per-attempt.
        if held {
            metrics::counter!("agentforge_orchestration_completion_verification_held_total").increment(1);
        }

        let released_dependents = if status == "completed" {
            release_task_dependents_in_tx(&mut tx, organization_id, task_id).await?
        } else {
            Vec::new()
        };
        if !released_dependents.is_empty() {
            tracing::info!(task_id = %task_id, released = released_dependents.len(), "Released completed task dependents");
        }

        sqlx::query(
            r#"UPDATE task_runs
                  SET status = $3,
                      finished_at = COALESCE(finished_at, NOW()),
                      updated_at = NOW()
                WHERE organization_id = $1
                  AND orchestration_task_id = $2
                  AND idempotency_key = $4
                  AND finished_at IS NULL"#,
        )
        .bind(organization_id)
        .bind(task_id)
        .bind(run_status)
        .bind(delivery_id.to_string())
        .execute(&mut *tx)
        .await?;

        let assigned_agent_name: Option<String> = sqlx::query_scalar(
            r#"SELECT name
               FROM participants
               WHERE organization_id = $1 AND agent_id = $2
               LIMIT 1"#,
        )
        .bind(organization_id)
        .bind(agent_id)
        .fetch_optional(&mut *tx)
        .await?;

        sqlx::query(
            r#"UPDATE participants
               SET status = CASE WHEN status = 'offline' THEN 'offline' ELSE 'available' END
               WHERE organization_id = $1
                 AND agent_id = $2
                 AND NOT EXISTS (
                       SELECT 1
                         FROM orchestration_tasks task
                        WHERE task.organization_id = participants.organization_id
                          AND task.assigned_agent_id = participants.agent_id
                          AND task.status = 'working'
                     )"#,
        )
        .bind(organization_id)
        .bind(agent_id)
        .execute(&mut *tx)
        .await?;

        if status == "failed" {
            upsert_task_owner_lifecycle_notification_in_tx(
                &mut tx,
                &updated_task,
                assigned_agent_name.as_deref(),
                TaskOwnerNotificationKind::Failed,
            )
            .await?;
        }

        // #793/#875 FIX 3: a verification hold must leave a DURABLE inbox row, not
        // just an ephemeral WS broadcast, so the task owner sees it even if they
        // were not watching the live feed. Mirrors the `failed` branch above and
        // the HTTP quota-block path. Same tx → commits atomically with the held
        // UPDATE and rolls back if anything below fails. The upsert is idempotent
        // (keyed on task_owner_notification_id) and lifecycle_detail renders the
        // `waiting_verification` blocked_reason. Gated strictly on `held`.
        if held {
            upsert_task_owner_lifecycle_notification_in_tx(
                &mut tx,
                &updated_task,
                assigned_agent_name.as_deref(),
                TaskOwnerNotificationKind::Blocked,
            )
            .await?;
        }

        // Loop-engineering Tier 1.1: a self-fix task that completes via the
        // NATS result path (the path agent-executed tasks actually use) must
        // enqueue its PR-bridge job in the SAME transaction as the completion,
        // exactly as the HTTP complete_task path does. unique_key = task_id makes
        // this idempotent and dedupes against the HTTP path if both ever fire.
        if status == "completed" && updated_task.self_fix {
            let payload = serde_json::to_value(agentforge_core::SelfFixPrJob { task_id, org_id: organization_id })?;
            crate::queue::enqueue_in_tx(
                &mut tx,
                agentforge_core::SELF_FIX_PR_QUEUE,
                payload,
                0,
                None,
                Some(&task_id.to_string()),
                5,
            )
            .await?;
        }

        tx.commit().await?;
        self.broadcast_task_result(&updated_task, assigned_agent_name.as_deref(), status).await;
        for dependent in &released_dependents {
            self.broadcast_task_result(dependent, None, "updated").await;
        }
        Ok(())
    }
}

impl SqlxTaskWriter {
    async fn broadcast_task_result(
        &self,
        task: &OrchestrationTask,
        assigned_agent_name: Option<&str>,
        status: &'static str,
    ) {
        let Some(client) = self.realtime_client.as_ref() else {
            return;
        };
        let action = match status {
            "completed" => "task.completed",
            "failed" => "task.failed",
            // A verification hold transitions to `blocked`; surface it as a
            // needs-action `task.blocked` (the frontend ActivityFeed treats
            // `task.blocked` as needs-action), never as `task.completed`.
            "blocked" => "task.blocked",
            _ => "task.updated",
        };
        if let Err(err) = publish_task_update(client, task, assigned_agent_name, action).await {
            tracing::warn!(error = %err, task_id = %task.id, %action, "Failed to broadcast orchestration result task update");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay_window::TIMESTAMP_REPLAY_WINDOW_SECS;
    use agentforge_core::orchestration_protocol::{SignedEnvelope, assign_subject, result_subject};
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    const TEST_HMAC: &str = "hmac-unit-test-key";

    #[derive(Clone, Default)]
    struct FakeLookup {
        by_agent: Arc<HashMap<Uuid, Uuid>>,
    }

    #[async_trait]
    impl ParticipantLookup for FakeLookup {
        async fn find_org(&self, agent_id: Uuid) -> Result<Option<Uuid>> {
            Ok(self.by_agent.get(&agent_id).copied())
        }
    }

    #[derive(Clone, Default)]
    struct FakeWriter {
        applied: Arc<Mutex<Vec<(Uuid, TaskResult)>>>,
    }

    #[async_trait]
    impl TaskWriter for FakeWriter {
        async fn apply(&self, organization_id: Uuid, result: TaskResult) -> Result<()> {
            self.applied.lock().await.push((organization_id, result));
            Ok(())
        }
    }

    /// Static HMAC map: every agent in the map verifies against `TEST_HMAC`;
    /// any agent missing from the map is `Ok(None)` (unknown — treated as
    /// unauthorised by the handler).
    #[derive(Clone, Default)]
    struct FakeHmac {
        by_agent: Arc<HashMap<Uuid, String>>,
    }

    impl FakeHmac {
        fn with(agent_id: Uuid, secret: &str) -> Self {
            Self { by_agent: Arc::new(HashMap::from([(agent_id, secret.to_string())])) }
        }
    }

    #[async_trait]
    impl HmacSecretLookup for FakeHmac {
        async fn find_secret(&self, agent_id: Uuid) -> Result<Option<String>> {
            Ok(self.by_agent.get(&agent_id).cloned())
        }
    }

    /// Build an envelope signed with `secret` and a fresh timestamp so the
    /// replay guard doesn't trip.
    fn envelope_with(secret: &str, result: &TaskResult) -> Vec<u8> {
        let env = SignedEnvelope::sign(
            secret.as_bytes(),
            &result.agent_id.to_string(),
            chrono::Utc::now().timestamp(),
            result,
        )
        .expect("sign envelope");
        serde_json::to_vec(&env).unwrap()
    }

    fn envelope(result: &TaskResult) -> Vec<u8> {
        envelope_with(TEST_HMAC, result)
    }

    fn result_for(agent_id: Uuid, outcome: TaskOutcome) -> TaskResult {
        TaskResult { delivery_id: Some(Uuid::now_v7()), attempt: Some(1), task_id: Uuid::now_v7(), agent_id, outcome }
    }

    #[tokio::test]
    async fn handle_rejects_unknown_agent() {
        let writer = FakeWriter::default();
        let lookup = FakeLookup::default();
        let agent_id = Uuid::now_v7();
        let hmac = FakeHmac::with(agent_id, TEST_HMAC);
        let result = result_for(agent_id, TaskOutcome::Completed { stdout: "ok".into() });
        let payload = envelope(&result);
        let err =
            handle_message(&lookup, &writer, &hmac, &result_subject(result.agent_id), &payload).await.unwrap_err();
        assert!(err.to_string().contains("no participant registered"), "err = {err}");
        assert!(writer.applied.lock().await.is_empty());
    }

    #[tokio::test]
    async fn handle_routes_completed_result_to_writer() {
        let agent_id = Uuid::now_v7();
        let org_id = Uuid::now_v7();
        let lookup = FakeLookup { by_agent: Arc::new(HashMap::from([(agent_id, org_id)])) };
        let writer = FakeWriter::default();
        let hmac = FakeHmac::with(agent_id, TEST_HMAC);
        let result = result_for(agent_id, TaskOutcome::Completed { stdout: "all done".into() });
        handle_message(&lookup, &writer, &hmac, &result_subject(agent_id), &envelope(&result)).await.unwrap();
        let applied = writer.applied.lock().await;
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].0, org_id);
        assert_eq!(applied[0].1, result);
    }

    #[tokio::test]
    async fn handle_accepts_kind_namespaced_result_subject() {
        // #457 phase 1b: a result delivered on the 4-token namespaced subject
        // (orchestration.result.cli.<uuid>) is accepted and routed identically;
        // the trailing UUID still drives the envelope/payload cross-checks.
        use agentforge_core::RuntimeKind;
        use agentforge_core::orchestration_protocol::result_subject_kind;

        let agent_id = Uuid::now_v7();
        let org_id = Uuid::now_v7();
        let lookup = FakeLookup { by_agent: Arc::new(HashMap::from([(agent_id, org_id)])) };
        let writer = FakeWriter::default();
        let hmac = FakeHmac::with(agent_id, TEST_HMAC);
        let result = result_for(agent_id, TaskOutcome::Completed { stdout: "namespaced ok".into() });
        let subject = result_subject_kind(RuntimeKind::Cli, agent_id);
        handle_message(&lookup, &writer, &hmac, &subject, &envelope(&result)).await.unwrap();
        let applied = writer.applied.lock().await;
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].1, result);
    }

    #[tokio::test]
    async fn handle_rejects_unknown_kind_token_in_subject() {
        // A bogus middle token must be rejected (Term/bad_subject), never
        // mis-attributed as a legacy uuid or a different shape.
        let agent_id = Uuid::now_v7();
        let org_id = Uuid::now_v7();
        let lookup = FakeLookup { by_agent: Arc::new(HashMap::from([(agent_id, org_id)])) };
        let writer = FakeWriter::default();
        let hmac = FakeHmac::with(agent_id, TEST_HMAC);
        let result = result_for(agent_id, TaskOutcome::Completed { stdout: "x".into() });
        let subject = format!("orchestration.result.bogus.{agent_id}");
        let err = handle_message(&lookup, &writer, &hmac, &subject, &envelope(&result)).await.unwrap_err();
        assert!(err.to_string().contains("bad_subject") || err.to_string().contains("subject"), "err = {err}");
        assert!(writer.applied.lock().await.is_empty());
    }

    #[tokio::test]
    async fn handle_rejects_result_missing_delivery_metadata() {
        let agent_id = Uuid::now_v7();
        let org_id = Uuid::now_v7();
        let lookup = FakeLookup { by_agent: Arc::new(HashMap::from([(agent_id, org_id)])) };
        let writer = FakeWriter::default();
        let hmac = FakeHmac::with(agent_id, TEST_HMAC);

        let mut missing_delivery = result_for(agent_id, TaskOutcome::Completed { stdout: "ok".into() });
        missing_delivery.delivery_id = None;
        let err = handle_message(&lookup, &writer, &hmac, &result_subject(agent_id), &envelope(&missing_delivery))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("missing_delivery_id"), "err = {err}");

        let mut missing_attempt = result_for(agent_id, TaskOutcome::Completed { stdout: "ok".into() });
        missing_attempt.attempt = None;
        let err = handle_message(&lookup, &writer, &hmac, &result_subject(agent_id), &envelope(&missing_attempt))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("missing_attempt"), "err = {err}");

        assert!(writer.applied.lock().await.is_empty());
    }

    #[tokio::test]
    async fn handle_rejects_subject_agent_mismatch() {
        let subject_agent = Uuid::now_v7();
        let payload_agent = Uuid::now_v7();
        let lookup = FakeLookup { by_agent: Arc::new(HashMap::from([(subject_agent, Uuid::now_v7())])) };
        let writer = FakeWriter::default();
        let hmac = FakeHmac::with(subject_agent, TEST_HMAC);
        let result = result_for(payload_agent, TaskOutcome::Completed { stdout: String::new() });
        // Envelope signed against the payload agent's id — the `agent_id`
        // field mismatch against the subject trips the unauthorized path.
        let err = handle_message(&lookup, &writer, &hmac, &result_subject(subject_agent), &envelope(&result))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("envelope_agent_mismatch"), "err = {err}");
        assert!(writer.applied.lock().await.is_empty());
    }

    #[tokio::test]
    async fn handle_rejects_non_result_subject() {
        let writer = FakeWriter::default();
        let lookup = FakeLookup::default();
        let agent_id = Uuid::now_v7();
        let hmac = FakeHmac::with(agent_id, TEST_HMAC);
        let result = result_for(agent_id, TaskOutcome::Failed { stderr: "x".into(), exit_code: Some(1) });
        // Addressing the handler on the assignment subject (not result) must be refused.
        let err =
            handle_message(&lookup, &writer, &hmac, &assign_subject(agent_id), &envelope(&result)).await.unwrap_err();
        assert!(err.to_string().contains("bad_subject"), "err = {err}");
    }

    #[tokio::test]
    async fn handle_routes_failed_result_to_writer() {
        let agent_id = Uuid::now_v7();
        let org_id = Uuid::now_v7();
        let lookup = FakeLookup { by_agent: Arc::new(HashMap::from([(agent_id, org_id)])) };
        let writer = FakeWriter::default();
        let hmac = FakeHmac::with(agent_id, TEST_HMAC);
        let result = result_for(agent_id, TaskOutcome::Failed { stderr: "boom".into(), exit_code: Some(42) });
        handle_message(&lookup, &writer, &hmac, &result_subject(agent_id), &envelope(&result)).await.unwrap();
        let applied = writer.applied.lock().await;
        assert_eq!(applied.len(), 1);
        match &applied[0].1.outcome {
            TaskOutcome::Failed { stderr, exit_code } => {
                assert_eq!(stderr, "boom");
                assert_eq!(*exit_code, Some(42));
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    // -------------------------------------------------------------------
    // Issue #39 acceptance: verification + replay
    // -------------------------------------------------------------------

    #[tokio::test]
    async fn handle_rejects_envelope_with_wrong_hmac_key() {
        // Agent is known, but the sidecar signed with a stale key. Verify
        // must fail and the writer must not be touched — this is the
        // primary defence against a forger who snagged an old secret but
        // can't read the current row.
        let agent_id = Uuid::now_v7();
        let org_id = Uuid::now_v7();
        let lookup = FakeLookup { by_agent: Arc::new(HashMap::from([(agent_id, org_id)])) };
        let writer = FakeWriter::default();
        let hmac = FakeHmac::with(agent_id, TEST_HMAC);
        let result = result_for(agent_id, TaskOutcome::Completed { stdout: "ok".into() });
        let forged = envelope_with("different-key", &result);
        let err = handle_message(&lookup, &writer, &hmac, &result_subject(agent_id), &forged).await.unwrap_err();
        assert!(err.to_string().contains("signature_mismatch"), "err = {err}");
        assert!(writer.applied.lock().await.is_empty());
    }

    #[tokio::test]
    async fn handle_rejects_envelope_when_agent_has_no_stored_secret() {
        // Pre-migration row, or an agent that was stopped between sidecar
        // publish and backend receive. The consumer treats "no secret" the
        // same as "bad secret" — neither path lets the writer run.
        let agent_id = Uuid::now_v7();
        let lookup = FakeLookup { by_agent: Arc::new(HashMap::from([(agent_id, Uuid::now_v7())])) };
        let writer = FakeWriter::default();
        let hmac = FakeHmac::default(); // no entry for any agent
        let result = result_for(agent_id, TaskOutcome::Completed { stdout: "ok".into() });
        let err =
            handle_message(&lookup, &writer, &hmac, &result_subject(agent_id), &envelope(&result)).await.unwrap_err();
        assert!(err.to_string().contains("agent_unknown"), "err = {err}");
        assert!(writer.applied.lock().await.is_empty());
    }

    #[tokio::test]
    async fn handle_rejects_envelope_outside_replay_window() {
        // Envelope signed with the right key but stamped an hour in the
        // past. Replay guard rejects; signature alone is not enough.
        let agent_id = Uuid::now_v7();
        let lookup = FakeLookup { by_agent: Arc::new(HashMap::from([(agent_id, Uuid::now_v7())])) };
        let writer = FakeWriter::default();
        let hmac = FakeHmac::with(agent_id, TEST_HMAC);
        let result = result_for(agent_id, TaskOutcome::Completed { stdout: "ok".into() });
        let stale_ts = chrono::Utc::now().timestamp() - (TIMESTAMP_REPLAY_WINDOW_SECS + 60);
        let env = SignedEnvelope::sign(TEST_HMAC.as_bytes(), &agent_id.to_string(), stale_ts, &result).unwrap();
        let payload = serde_json::to_vec(&env).unwrap();
        let err = handle_message(&lookup, &writer, &hmac, &result_subject(agent_id), &payload).await.unwrap_err();
        assert!(err.to_string().contains("timestamp_outside_window"), "err = {err}");
        assert!(writer.applied.lock().await.is_empty());
    }

    #[tokio::test]
    async fn handle_accepts_envelope_near_window_edge() {
        // A still-old envelope, just inside the window, passes through the full
        // handle path. We stamp `WINDOW - 5s` rather than exactly `WINDOW` so the
        // few milliseconds between stamping and the consumer re-reading the clock
        // can't push it over the edge (that race made this test flaky). The EXACT
        // inclusive boundary is pinned deterministically in `crate::replay_window`.
        let agent_id = Uuid::now_v7();
        let org_id = Uuid::now_v7();
        let lookup = FakeLookup { by_agent: Arc::new(HashMap::from([(agent_id, org_id)])) };
        let writer = FakeWriter::default();
        let hmac = FakeHmac::with(agent_id, TEST_HMAC);
        let result = result_for(agent_id, TaskOutcome::Completed { stdout: "ok".into() });
        let near_edge_ts = chrono::Utc::now().timestamp() - (TIMESTAMP_REPLAY_WINDOW_SECS - 5);
        let env = SignedEnvelope::sign(TEST_HMAC.as_bytes(), &agent_id.to_string(), near_edge_ts, &result).unwrap();
        let payload = serde_json::to_vec(&env).unwrap();
        handle_message(&lookup, &writer, &hmac, &result_subject(agent_id), &payload).await.unwrap();
        assert_eq!(writer.applied.lock().await.len(), 1);
    }

    // -------------------------------------------------------------------
    // Loop-engineering Tier 1.1: SqlxTaskWriter.apply must enqueue the
    // self_fix_pr job on the NATS result path, mirroring the HTTP path.
    // -------------------------------------------------------------------

    /// Seed the minimal rows that `SqlxTaskWriter::apply` needs: org, workspace,
    /// user, agent, and a `working` self_fix task with a known delivery_id and
    /// attempt so the UPDATE predicate matches.
    async fn seed_for_result_apply(pool: &sqlx::PgPool, self_fix: bool) -> (Uuid, Uuid, Uuid, Uuid, Uuid) {
        let org_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let agent_id = Uuid::new_v4();
        let task_id = Uuid::new_v4();
        let delivery_id = Uuid::now_v7();

        sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
            .bind(org_id)
            .bind(format!("Org {org_id}"))
            .bind(format!("org-{org_id}"))
            .execute(pool)
            .await
            .expect("seed org");
        sqlx::query("INSERT INTO workspaces (id, organization_id, name) VALUES ($1, $1, 'Default')")
            .bind(org_id)
            .execute(pool)
            .await
            .expect("seed workspace");
        sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
            .bind(user_id)
            .bind(format!("u-{user_id}@example.com"))
            .execute(pool)
            .await
            .expect("seed user");
        sqlx::query(
            "INSERT INTO agents (id, organization_id, workspace_id, user_id, name, status) VALUES ($1, $2, $2, $3, 'a', 'idle')",
        )
        .bind(agent_id)
        .bind(org_id)
        .bind(user_id)
        .execute(pool)
        .await
        .expect("seed agent");
        sqlx::query(
            r#"INSERT INTO orchestration_tasks
               (id, organization_id, title, status, created_by, assigned_agent_id, self_fix, last_assignment_id, attempt, started_at)
               VALUES ($1, $2, 't', 'working', $3, $4, $5, $6, 1, NOW())"#,
        )
        .bind(task_id)
        .bind(org_id)
        .bind(user_id)
        .bind(agent_id)
        .bind(self_fix)
        .bind(delivery_id)
        .execute(pool)
        .await
        .expect("seed task");

        (org_id, agent_id, task_id, delivery_id, user_id)
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn self_fix_completion_via_result_path_enqueues_pr_job(pool: sqlx::PgPool) {
        let (org_id, agent_id, task_id, delivery_id, _) = seed_for_result_apply(&pool, true).await;

        let result = TaskResult {
            delivery_id: Some(delivery_id),
            attempt: Some(1),
            task_id,
            agent_id,
            outcome: TaskOutcome::Completed { stdout: "done".to_string() },
        };
        SqlxTaskWriter::new(pool.clone()).apply(org_id, result).await.unwrap();

        let job = crate::queue::dequeue(&pool, agentforge_core::SELF_FIX_PR_QUEUE, "t")
            .await
            .unwrap()
            .expect("self_fix_pr job must be enqueued on NATS result path");
        let payload: agentforge_core::SelfFixPrJob = serde_json::from_value(job.payload).unwrap();
        assert_eq!(payload.task_id, task_id);
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn non_self_fix_completion_via_result_path_enqueues_nothing(pool: sqlx::PgPool) {
        let (org_id, agent_id, task_id, delivery_id, _) = seed_for_result_apply(&pool, false).await;

        let result = TaskResult {
            delivery_id: Some(delivery_id),
            attempt: Some(1),
            task_id,
            agent_id,
            outcome: TaskOutcome::Completed { stdout: "done".to_string() },
        };
        SqlxTaskWriter::new(pool.clone()).apply(org_id, result).await.unwrap();

        let job = crate::queue::dequeue(&pool, agentforge_core::SELF_FIX_PR_QUEUE, "t2").await.unwrap();
        assert!(job.is_none(), "non-self_fix completion must not enqueue a PR job");
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn prop_idempotency_dedup_result_completion_enqueues_one_pr_job(pool: sqlx::PgPool) {
        use agentforge_core::{SELF_FIX_PR_QUEUE, SelfFixPrJob};

        let writer = SqlxTaskWriter::new(pool.clone());
        for (self_fix, completed, prequeued) in
            [(true, true, true), (true, true, false), (false, true, false), (true, false, false), (false, false, false)]
        {
            let (org_id, agent_id, task_id, delivery_id, _) = seed_for_result_apply(&pool, self_fix).await;
            let key = task_id.to_string();
            let payload = serde_json::to_value(SelfFixPrJob { task_id, org_id }).unwrap();
            let existing = if prequeued {
                let mut tx = pool.begin().await.unwrap();
                let id =
                    crate::queue::enqueue_in_tx(&mut tx, SELF_FIX_PR_QUEUE, payload.clone(), 0, None, Some(&key), 5)
                        .await
                        .unwrap()
                        .unwrap();
                tx.commit().await.unwrap();
                Some(id)
            } else {
                None
            };
            let result = TaskResult {
                delivery_id: Some(delivery_id),
                attempt: Some(1),
                task_id,
                agent_id,
                outcome: if completed {
                    TaskOutcome::Completed { stdout: "synthetic result".into() }
                } else {
                    TaskOutcome::Failed { stderr: "synthetic failure".into(), exit_code: Some(2) }
                },
            };
            for _ in 0..3 {
                writer.apply(org_id, result.clone()).await.unwrap();
            }

            let state: String = sqlx::query_scalar("SELECT status FROM orchestration_tasks WHERE id = $1")
                .bind(task_id)
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(state, if completed { "completed" } else { "failed" });
            let jobs: Vec<(Uuid, Option<String>, serde_json::Value)> = sqlx::query_as(
                "SELECT id, unique_key, payload FROM job_queue WHERE queue = $1 AND payload->>'task_id' = $2",
            )
            .bind(SELF_FIX_PR_QUEUE)
            .bind(&key)
            .fetch_all(&pool)
            .await
            .unwrap();
            assert_eq!(
                jobs.len(),
                usize::from(self_fix && completed),
                "PR jobs for self_fix={self_fix}, outcome={state}, prequeued={prequeued}"
            );
            if let Some((id, unique_key, queued_payload)) = jobs.first() {
                assert_eq!(unique_key.as_deref(), Some(key.as_str()));
                assert_eq!(queued_payload, &payload);
                if let Some(existing) = existing {
                    assert_eq!(*id, existing, "keep the existing job identity");
                }
            }
        }
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn completion_via_result_path_releases_ready_dependents(pool: sqlx::PgPool) {
        let (org_id, agent_id, task_id, delivery_id, user_id) = seed_for_result_apply(&pool, false).await;
        let dependent_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO orchestration_tasks
                   (id, organization_id, title, status, blocked_reason, params, created_by)
               VALUES ($1, $2, 'dependent', 'blocked', 'waiting_dependency',
                       jsonb_build_object('dependency_ids', jsonb_build_array($3::text)), $4)"#,
        )
        .bind(dependent_id)
        .bind(org_id)
        .bind(task_id)
        .bind(user_id)
        .execute(&pool)
        .await
        .expect("seed dependent");

        SqlxTaskWriter::new(pool.clone())
            .apply(
                org_id,
                TaskResult {
                    delivery_id: Some(delivery_id),
                    attempt: Some(1),
                    task_id,
                    agent_id,
                    outcome: TaskOutcome::Completed { stdout: "done".to_string() },
                },
            )
            .await
            .unwrap();

        let state: (String, Option<String>) =
            sqlx::query_as("SELECT status, blocked_reason FROM orchestration_tasks WHERE id = $1")
                .bind(dependent_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(state, ("queued".into(), None));
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn completion_keeps_participant_busy_while_another_task_is_working(pool: sqlx::PgPool) {
        let (org_id, agent_id, task_id, delivery_id, user_id) = seed_for_result_apply(&pool, false).await;
        sqlx::query(
            r#"INSERT INTO participants (organization_id, agent_id, name, status, last_heartbeat_at)
               VALUES ($1, $2, 'a', 'busy', NOW())"#,
        )
        .bind(org_id)
        .bind(agent_id)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            r#"INSERT INTO orchestration_tasks
                   (organization_id, title, status, created_by, assigned_agent_id, started_at)
               VALUES ($1, 'newer work', 'working', $2, $3, NOW())"#,
        )
        .bind(org_id)
        .bind(user_id)
        .bind(agent_id)
        .execute(&pool)
        .await
        .unwrap();

        SqlxTaskWriter::new(pool.clone())
            .apply(
                org_id,
                TaskResult {
                    delivery_id: Some(delivery_id),
                    attempt: Some(1),
                    task_id,
                    agent_id,
                    outcome: TaskOutcome::Completed { stdout: "done".into() },
                },
            )
            .await
            .unwrap();

        let status: String = sqlx::query_scalar("SELECT status FROM participants WHERE agent_id = $1")
            .bind(agent_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(status, "busy");
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn completion_does_not_resurrect_an_offline_participant(pool: sqlx::PgPool) {
        let (org_id, agent_id, task_id, delivery_id, _) = seed_for_result_apply(&pool, false).await;
        sqlx::query(
            r#"INSERT INTO participants (organization_id, agent_id, name, status, last_heartbeat_at)
               VALUES ($1, $2, 'a', 'offline', NOW())"#,
        )
        .bind(org_id)
        .bind(agent_id)
        .execute(&pool)
        .await
        .unwrap();

        SqlxTaskWriter::new(pool.clone())
            .apply(
                org_id,
                TaskResult {
                    delivery_id: Some(delivery_id),
                    attempt: Some(1),
                    task_id,
                    agent_id,
                    outcome: TaskOutcome::Completed { stdout: "done".into() },
                },
            )
            .await
            .unwrap();

        let status: String = sqlx::query_scalar("SELECT status FROM participants WHERE agent_id = $1")
            .bind(agent_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(status, "offline");
    }

    // -------------------------------------------------------------------
    // #793/#875 completion verifier (NATS path, opt-in): a Completed result
    // whose serialized form does NOT contain `params.expectedResult.contains`
    // must be held in `blocked / waiting_verification` instead of `completed`,
    // with the agent's result still stored and `completed_at` left NULL. A
    // matching one completes exactly as today.
    // -------------------------------------------------------------------

    /// Attach an `expectedResult.contains` contract to a seeded task's params.
    async fn set_expected_contains(pool: &sqlx::PgPool, task_id: Uuid, contains: &str) {
        sqlx::query("UPDATE orchestration_tasks SET params = $2 WHERE id = $1")
            .bind(task_id)
            .bind(json!({ "task": "do it", "expectedResult": { "contains": contains } }))
            .execute(pool)
            .await
            .expect("set expectedResult contract");
    }

    /// Read back the task's terminal state fields for assertions.
    async fn fetch_task_state(
        pool: &sqlx::PgPool,
        task_id: Uuid,
    ) -> (String, Option<String>, Option<serde_json::Value>, bool) {
        let row: (String, Option<String>, Option<serde_json::Value>, Option<chrono::DateTime<chrono::Utc>>) =
            sqlx::query_as(
                r#"SELECT status, blocked_reason, result, completed_at
                   FROM orchestration_tasks WHERE id = $1"#,
            )
            .bind(task_id)
            .fetch_one(pool)
            .await
            .expect("fetch task state");
        (row.0, row.1, row.2, row.3.is_some())
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn completion_failing_expected_contract_is_held_for_verification(pool: sqlx::PgPool) {
        let (org_id, agent_id, task_id, delivery_id, _) = seed_for_result_apply(&pool, false).await;
        set_expected_contains(&pool, task_id, "tests passed").await;

        // stdout does NOT contain "tests passed" -> verification miss -> hold.
        let result = TaskResult {
            delivery_id: Some(delivery_id),
            attempt: Some(1),
            task_id,
            agent_id,
            outcome: TaskOutcome::Completed { stdout: "build failed".to_string() },
        };
        SqlxTaskWriter::new(pool.clone()).apply(org_id, result).await.unwrap();

        let (status, blocked_reason, stored_result, has_completed_at) = fetch_task_state(&pool, task_id).await;
        assert_eq!(status, "blocked", "held task must be blocked, not completed");
        assert_eq!(blocked_reason.as_deref(), Some("waiting_verification"));
        assert!(!has_completed_at, "held task must not stamp completed_at");
        let stored = stored_result.expect("held task still stores the agent's result");
        assert_eq!(stored["stdout"], "build failed", "the rejected result is preserved for the operator");
        let assigned_agent_id: Option<Uuid> =
            sqlx::query_scalar("SELECT assigned_agent_id FROM orchestration_tasks WHERE id = $1")
                .bind(task_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(assigned_agent_id.is_none(), "verification hold must detach the finished Agent");
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn completion_matching_expected_contract_completes(pool: sqlx::PgPool) {
        let (org_id, agent_id, task_id, delivery_id, _) = seed_for_result_apply(&pool, false).await;
        set_expected_contains(&pool, task_id, "tests passed").await;

        // stdout DOES contain "tests passed" -> verification ok -> completed.
        let result = TaskResult {
            delivery_id: Some(delivery_id),
            attempt: Some(1),
            task_id,
            agent_id,
            outcome: TaskOutcome::Completed { stdout: "all 42 tests passed".to_string() },
        };
        SqlxTaskWriter::new(pool.clone()).apply(org_id, result).await.unwrap();

        let (status, blocked_reason, stored_result, has_completed_at) = fetch_task_state(&pool, task_id).await;
        assert_eq!(status, "completed", "matching result must complete");
        assert_eq!(blocked_reason, None);
        assert!(has_completed_at, "completed task stamps completed_at");
        assert_eq!(stored_result.expect("result stored")["stdout"], "all 42 tests passed");
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn completion_without_contract_completes_unchanged(pool: sqlx::PgPool) {
        // No expectedResult on params at all -> existing completed path, byte-for-byte.
        let (org_id, agent_id, task_id, delivery_id, _) = seed_for_result_apply(&pool, false).await;

        let result = TaskResult {
            delivery_id: Some(delivery_id),
            attempt: Some(1),
            task_id,
            agent_id,
            outcome: TaskOutcome::Completed { stdout: "whatever".to_string() },
        };
        SqlxTaskWriter::new(pool.clone()).apply(org_id, result).await.unwrap();

        let (status, blocked_reason, _, has_completed_at) = fetch_task_state(&pool, task_id).await;
        assert_eq!(status, "completed");
        assert_eq!(blocked_reason, None);
        assert!(has_completed_at);
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn failed_outcome_is_never_verified(pool: sqlx::PgPool) {
        // Even with a contract, a Failed outcome is already a failure and is not
        // held for verification.
        let (org_id, agent_id, task_id, delivery_id, _) = seed_for_result_apply(&pool, false).await;
        set_expected_contains(&pool, task_id, "tests passed").await;

        let result = TaskResult {
            delivery_id: Some(delivery_id),
            attempt: Some(1),
            task_id,
            agent_id,
            outcome: TaskOutcome::Failed { stderr: "boom".to_string(), exit_code: Some(1) },
        };
        SqlxTaskWriter::new(pool.clone()).apply(org_id, result).await.unwrap();

        let (status, blocked_reason, _, _) = fetch_task_state(&pool, task_id).await;
        assert_eq!(status, "failed", "Failed outcomes bypass verification");
        assert_eq!(blocked_reason, None);
    }

    #[sqlx::test(migrations = "../db/migrations")]
    async fn held_self_fix_completion_does_not_enqueue_pr_job(pool: sqlx::PgPool) {
        // A self-fix task that fails verification did NOT complete, so its PR
        // bridge job must not be enqueued (acceptance criterion 7).
        let (org_id, agent_id, task_id, delivery_id, _) = seed_for_result_apply(&pool, true).await;
        set_expected_contains(&pool, task_id, "tests passed").await;

        let result = TaskResult {
            delivery_id: Some(delivery_id),
            attempt: Some(1),
            task_id,
            agent_id,
            outcome: TaskOutcome::Completed { stdout: "build failed".to_string() },
        };
        SqlxTaskWriter::new(pool.clone()).apply(org_id, result).await.unwrap();

        let (status, blocked_reason, _, _) = fetch_task_state(&pool, task_id).await;
        assert_eq!(status, "blocked");
        assert_eq!(blocked_reason.as_deref(), Some("waiting_verification"));

        let job = crate::queue::dequeue(&pool, agentforge_core::SELF_FIX_PR_QUEUE, "held").await.unwrap();
        assert!(job.is_none(), "a held self-fix task must not enqueue a PR job");
    }
}
