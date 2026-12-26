//! Worker bridge: consume orchestration assignments from NATS, invoke the
//! wrapped CLI as a subprocess, and publish the result back over JetStream so
//! the backend turns it into a DB complete/fail even across a short restart.
//!
//! Assignments arrive on `orchestration.assigned.<agent_id>`. Results leave on
//! `orchestration.result.<agent_id>` as an HMAC-signed envelope so the backend
//! consumer can trust the payload. Each assignment is handled in its own
//! spawned task so a long-running CLI does not block subsequent dispatches;
//! callers that want strict serialization should assign one-at-a-time from the
//! dispatcher side instead.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use agentforge_core::CliToolKind;
use agentforge_core::RuntimeKind;
use agentforge_core::orchestration_protocol::{
    ORCHESTRATION_ASSIGNMENTS_STREAM, RESULT_SUBJECT_PREFIX, SignedEnvelope, TaskAssignment, TaskOutcome, TaskResult,
    assign_subject_kind, assignment_consumer_name, container_generation_fingerprint,
};
use anyhow::{Context, Result};
use async_nats::Client;
use async_nats::jetstream::consumer::{self, PullConsumer, pull};
use async_nats::jetstream::{self, AckKind};
use chrono::Utc;
use futures::StreamExt;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Mutex;
use tracing::Instrument;

const ASSIGNMENT_FETCH_TIMEOUT_MS: u64 = 500;
const ASSIGNMENT_FETCH_BATCH_SIZE: usize = 1;
const ASSIGNMENT_ACK_WAIT_SECS: u64 = 300;
const ASSIGNMENT_MAX_DELIVER: i64 = 20;
const ASSIGNMENT_REPLAY_INTERVAL_SECS: u64 = 5;
const COMPLETED_TOMBSTONE_MAX_AGE_SECS: u64 = 24 * 60 * 60;
const DEFAULT_CLI_TIMEOUT_SECS: u64 = 15 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispatchAction {
    Ack,
    Nak,
    Term,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AssignmentInboxState {
    Accepted,
    Pending,
    Completed,
}

#[derive(Clone, Debug)]
struct AssignmentInbox {
    pending_dir: PathBuf,
    results_dir: PathBuf,
    completed_dir: PathBuf,
}

impl AssignmentInbox {
    fn new(wal_path: Option<&str>) -> Self {
        let root = PathBuf::from(wal_path.unwrap_or("/tmp/agentforge-wal")).join("orchestration-inbox");
        Self {
            pending_dir: root.join("pending"),
            results_dir: root.join("results"),
            completed_dir: root.join("completed"),
        }
    }

    async fn accept(&self, assignment: &TaskAssignment) -> Result<AssignmentInboxState> {
        let delivery_id = assignment.delivery_id.context("assignment missing delivery_id")?;
        self.ensure_dirs().await?;

        let completed = self.completed_path(delivery_id);
        if path_exists(&completed).await? {
            return Ok(AssignmentInboxState::Completed);
        }

        let pending = self.pending_path(delivery_id);
        if path_exists(&pending).await? {
            return Ok(AssignmentInboxState::Pending);
        }

        let temp = self.temp_path(delivery_id);
        if path_exists(&temp).await? {
            fs::remove_file(&temp)
                .await
                .with_context(|| format!("remove stale assignment inbox temp file {}", temp.display()))?;
        }

        let bytes = serde_json::to_vec(assignment).context("serialize assignment inbox payload")?;
        let mut file = crate::durable_fs::create_file_async(temp.clone()).await?;
        file.write_all(&bytes).await.context("write assignment inbox payload")?;
        file.flush().await.context("flush assignment inbox payload")?;
        file.sync_data().await.context("sync assignment inbox payload")?;
        drop(file);

        match move_file(temp.clone(), pending.clone(), false).await {
            Ok(()) => Ok(AssignmentInboxState::Accepted),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&temp).await;
                Ok(AssignmentInboxState::Pending)
            }
            Err(err) => {
                Err(err).with_context(|| format!("rename assignment inbox {} -> {}", temp.display(), pending.display()))
            }
        }
    }

    async fn pending_assignments(&self) -> Result<Vec<TaskAssignment>> {
        if !path_exists(&self.pending_dir).await? {
            return Ok(Vec::new());
        }

        let mut paths = Vec::new();
        let mut dir = fs::read_dir(&self.pending_dir).await.context("read assignment inbox pending dir")?;
        while let Some(entry) = dir.next_entry().await.context("iterate assignment inbox pending dir")? {
            if entry.path().extension().is_some_and(|ext| ext == "json") {
                paths.push(entry.path());
            }
        }
        paths.sort();

        let mut out = Vec::with_capacity(paths.len());
        for path in paths {
            if let Some(delivery_id) =
                path.file_stem().and_then(|stem| stem.to_str()).and_then(|stem| uuid::Uuid::parse_str(stem).ok())
                && path_exists(&self.completed_path(delivery_id)).await?
            {
                self.mark_completed(delivery_id).await?;
                continue;
            }
            let bytes = fs::read(&path)
                .await
                .with_context(|| format!("read pending orchestration assignment {}", path.display()))?;
            let assignment = serde_json::from_slice(&bytes)
                .with_context(|| format!("decode pending orchestration assignment {}", path.display()))?;
            out.push(assignment);
        }
        Ok(out)
    }

    async fn store_result(&self, result: &TaskResult) -> Result<()> {
        let delivery_id = result.delivery_id.context("result missing delivery_id")?;
        self.ensure_dirs().await?;

        if path_exists(&self.completed_path(delivery_id)).await? || path_exists(&self.result_path(delivery_id)).await? {
            return Ok(());
        }

        let temp = self.result_temp_path(delivery_id);
        if path_exists(&temp).await? {
            fs::remove_file(&temp)
                .await
                .with_context(|| format!("remove stale orchestration result temp file {}", temp.display()))?;
        }

        let bytes = serde_json::to_vec(result).context("serialize orchestration result outbox payload")?;
        let mut file = crate::durable_fs::create_file_async(temp.clone()).await?;
        file.write_all(&bytes).await.context("write orchestration result outbox payload")?;
        file.flush().await.context("flush orchestration result outbox payload")?;
        file.sync_data().await.context("sync orchestration result outbox payload")?;
        drop(file);

        let result_path = self.result_path(delivery_id);
        match move_file(temp.clone(), result_path.clone(), false).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&temp).await;
                Ok(())
            }
            Err(err) => Err(err).with_context(|| {
                format!("rename orchestration result {} -> {}", temp.display(), result_path.display())
            }),
        }
    }

    async fn pending_result(&self, delivery_id: uuid::Uuid) -> Result<Option<TaskResult>> {
        let path = self.result_path(delivery_id);
        if !path_exists(&path).await? {
            return Ok(None);
        }
        let bytes =
            fs::read(&path).await.with_context(|| format!("read pending orchestration result {}", path.display()))?;
        let result = serde_json::from_slice(&bytes)
            .with_context(|| format!("decode pending orchestration result {}", path.display()))?;
        Ok(Some(result))
    }

    async fn pending_results(&self) -> Result<Vec<TaskResult>> {
        if !path_exists(&self.results_dir).await? {
            return Ok(Vec::new());
        }

        let mut paths = Vec::new();
        let mut dir = fs::read_dir(&self.results_dir).await.context("read orchestration result outbox dir")?;
        while let Some(entry) = dir.next_entry().await.context("iterate orchestration result outbox dir")? {
            if entry.path().extension().is_some_and(|ext| ext == "json") {
                paths.push(entry.path());
            }
        }
        paths.sort();

        let mut out = Vec::with_capacity(paths.len());
        for path in paths {
            if let Some(delivery_id) =
                path.file_stem().and_then(|stem| stem.to_str()).and_then(|stem| uuid::Uuid::parse_str(stem).ok())
                && path_exists(&self.completed_path(delivery_id)).await?
            {
                self.mark_completed(delivery_id).await?;
                continue;
            }
            let bytes = fs::read(&path)
                .await
                .with_context(|| format!("read pending orchestration result {}", path.display()))?;
            let result = serde_json::from_slice(&bytes)
                .with_context(|| format!("decode pending orchestration result {}", path.display()))?;
            out.push(result);
        }
        Ok(out)
    }

    async fn mark_completed(&self, delivery_id: uuid::Uuid) -> Result<()> {
        self.ensure_dirs().await?;
        let pending = self.pending_path(delivery_id);
        let result = self.result_path(delivery_id);
        let completed = self.completed_path(delivery_id);

        // Commit the deduplication marker BEFORE removing the cached outcome.
        // A restart at either cut must never turn a finished delivery into a
        // fresh CLI invocation. Publication cannot overwrite another marker.
        if !path_exists(&completed).await? {
            if path_exists(&pending).await? {
                match move_file(pending.clone(), completed.clone(), false).await {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(err).context("commit completed assignment marker"),
                }
            } else {
                let temp = completed.with_extension(format!("{}.tmp", uuid::Uuid::now_v7()));
                let mut file = crate::durable_fs::create_file_async(temp.clone()).await?;
                file.write_all(b"{}").await?;
                file.flush().await?;
                file.sync_data().await?;
                drop(file);
                match move_file(temp.clone(), completed.clone(), false).await {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                        remove_if_present(&temp).await?;
                    }
                    Err(err) => return Err(err).context("commit completed assignment tombstone"),
                }
            }
        }
        remove_if_present(&pending).await?;
        remove_if_present(&result).await?;
        Ok(())
    }

    async fn purge_completed_older_than(&self, max_age: Duration) -> Result<usize> {
        if !path_exists(&self.completed_dir).await? {
            return Ok(0);
        }

        let cutoff = SystemTime::now().checked_sub(max_age).unwrap_or(SystemTime::UNIX_EPOCH);
        let mut purged = 0;
        let mut dir = fs::read_dir(&self.completed_dir).await.context("read completed assignment inbox dir")?;
        while let Some(entry) = dir.next_entry().await.context("iterate completed assignment inbox dir")? {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let modified = entry
                .metadata()
                .await
                .with_context(|| format!("stat completed assignment tombstone {}", path.display()))?
                .modified()
                .with_context(|| format!("read mtime for completed assignment tombstone {}", path.display()))?;
            if modified <= cutoff {
                if let Some(delivery_id) =
                    path.file_stem().and_then(|stem| stem.to_str()).and_then(|stem| uuid::Uuid::parse_str(stem).ok())
                {
                    self.mark_completed(delivery_id).await?;
                }
                fs::remove_file(&path)
                    .await
                    .with_context(|| format!("remove expired completed assignment tombstone {}", path.display()))?;
                purged += 1;
            }
        }

        if purged > 0 {
            sync_dir(self.completed_dir.clone()).await?;
        }
        Ok(purged)
    }

    #[cfg(test)]
    async fn pending_count(&self) -> Result<usize> {
        if !path_exists(&self.pending_dir).await? {
            return Ok(0);
        }

        let mut count = 0;
        let mut dir = fs::read_dir(&self.pending_dir).await.context("read assignment inbox pending dir")?;
        while let Some(entry) = dir.next_entry().await.context("iterate assignment inbox pending dir")? {
            if entry.path().extension().is_some_and(|ext| ext == "json") {
                count += 1;
            }
        }
        Ok(count)
    }

    #[cfg(test)]
    async fn is_completed(&self, delivery_id: uuid::Uuid) -> Result<bool> {
        path_exists(&self.completed_path(delivery_id)).await.map_err(Into::into)
    }

    fn pending_path(&self, delivery_id: uuid::Uuid) -> PathBuf {
        self.pending_dir.join(format!("{delivery_id}.json"))
    }

    fn completed_path(&self, delivery_id: uuid::Uuid) -> PathBuf {
        self.completed_dir.join(format!("{delivery_id}.json"))
    }

    fn temp_path(&self, delivery_id: uuid::Uuid) -> PathBuf {
        self.pending_dir.join(format!("{delivery_id}.json.tmp"))
    }

    fn result_path(&self, delivery_id: uuid::Uuid) -> PathBuf {
        self.results_dir.join(format!("{delivery_id}.json"))
    }

    fn result_temp_path(&self, delivery_id: uuid::Uuid) -> PathBuf {
        self.results_dir.join(format!("{delivery_id}.json.tmp"))
    }

    async fn ensure_dirs(&self) -> Result<()> {
        crate::durable_fs::create_dirs(self.pending_dir.clone())
            .await
            .with_context(|| format!("create assignment inbox dir {}", self.pending_dir.display()))?;
        crate::durable_fs::create_dirs(self.results_dir.clone())
            .await
            .with_context(|| format!("create orchestration result outbox dir {}", self.results_dir.display()))?;
        crate::durable_fs::create_dirs(self.completed_dir.clone())
            .await
            .with_context(|| format!("create assignment inbox dir {}", self.completed_dir.display()))?;
        Ok(())
    }
}

#[derive(Clone, Default, Debug)]
struct AssignmentExecutionGate {
    active: Arc<Mutex<HashSet<uuid::Uuid>>>,
}

impl AssignmentExecutionGate {
    async fn try_start(&self, delivery_id: uuid::Uuid) -> bool {
        self.active.lock().await.insert(delivery_id)
    }

    async fn finish(&self, delivery_id: uuid::Uuid) {
        self.active.lock().await.remove(&delivery_id);
    }
}

async fn path_exists(path: &Path) -> std::io::Result<bool> {
    match fs::metadata(path).await {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

async fn move_file(source: PathBuf, target: PathBuf, replace: bool) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || crate::durable_fs::move_file(&source, &target, replace))
        .await
        .map_err(std::io::Error::other)?
}

async fn remove_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path).await {
        Ok(()) => sync_dir(path.parent().unwrap_or_else(|| Path::new(".")).to_path_buf()).await,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).context("clean completed assignment state"),
    }
}

async fn sync_dir(path: PathBuf) -> Result<()> {
    tokio::task::spawn_blocking(move || -> std::io::Result<()> { crate::durable_fs::sync_dir(&path) })
        .await
        .context("join assignment inbox directory sync task")?
        .context("sync assignment inbox directory")
}

/// Drives the `orchestration.assigned.<agent_id>` subscription.
pub struct OrchestrationSubscriber {
    client: Client,
    agent_id: String,
    hmac_key: Vec<u8>,
    cli_tool: String,
    cli_model: Option<String>,
    inbox: AssignmentInbox,
    execution_gate: AssignmentExecutionGate,
    result_subject_prefix: String,
    /// Container-only generation identity derived from the secret injected at
    /// this sidecar's creation. It is compared before durable inbox admission
    /// and again on replay so a replacement cannot execute its predecessor's
    /// assignment or WAL entry.
    container_generation_fingerprint: Option<String>,
    /// This agent's runtime kind, used to bind the per-agent assignment durable
    /// to the #457 kind-namespaced filter `orchestration.assigned.<kind>.<uuid>`.
    runtime_kind: RuntimeKind,
}

impl OrchestrationSubscriber {
    pub fn new(
        client: Client,
        agent_id: String,
        hmac_secret: &str,
        cli_tool: String,
        cli_model: Option<String>,
        wal_path: Option<&str>,
        runtime_kind: RuntimeKind,
    ) -> Self {
        Self {
            client,
            agent_id,
            hmac_key: hmac_secret.as_bytes().to_vec(),
            cli_tool,
            cli_model,
            inbox: AssignmentInbox::new(wal_path),
            execution_gate: AssignmentExecutionGate::default(),
            // #457 phase 1b: publish results on the kind-namespaced subject only.
            // prefix `orchestration.result.<kind>` + ".<uuid>" (appended by
            // result_subject_for) == orchestration_protocol::result_subject_kind.
            // The platform consumer accepts both shapes; the callout still grants
            // the legacy subject so this is forward-compatible. Namespaced-only
            // (no dual-publish): results have delivery_id dedup, and the durable
            // result outbox retries any publish that fails before the platform
            // stream is widened, so a result is delayed-not-lost on deploy-order
            // skew — cleaner than emitting two WorkQueue messages per result.
            result_subject_prefix: namespaced_result_prefix(runtime_kind),
            container_generation_fingerprint: (runtime_kind == RuntimeKind::Container)
                .then(|| container_generation_fingerprint(hmac_secret.as_bytes())),
            runtime_kind,
        }
    }

    #[cfg(test)]
    fn with_result_subject_prefix(mut self, prefix: &str) -> Self {
        self.result_subject_prefix = prefix.to_string();
        self
    }

    /// Subscribe and dispatch until shutdown. Unparseable payloads are logged
    /// and dropped; a message that cannot even be logged is never retried
    /// because the platform emits assignments at-most-once and retrying a
    /// malformed payload would just spam.
    pub async fn run(self, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        let agent_id = match uuid_from_agent(&self.agent_id) {
            Some(id) => id,
            None => {
                tracing::error!(agent_id = %self.agent_id, "Agent ID is not a valid UUID; orchestration subscriber disabled");
                return;
            }
        };
        // #457 phase 1c: bind the per-agent durable to the kind-namespaced
        // assignment subject. SINGLE filter_subject (NOT filter_subjects plural)
        // — the singular form keeps the filter token inside the
        // $JS.API.CONSUMER.CREATE subject, which is the security boundary that
        // pins this consumer to the agent's OWN subject (the callout grants
        // exactly that string). create_consumer_on_stream is CreateOrUpdate and
        // swaps an existing durable's legacy filter to the namespaced one IN
        // PLACE on nats-server 2.10+ (no delete/recreate; in-flight un-acked
        // assignments survive). The platform dual-publishes both shapes during
        // the drain, so an as-yet-unrestarted sidecar still on the legacy filter
        // keeps receiving the legacy copy.
        let subject = assign_subject_kind(self.runtime_kind, agent_id);
        let durable = assignment_consumer_name(agent_id);
        let jetstream = jetstream::new(self.client.clone());

        let consumer: PullConsumer = match jetstream
            .create_consumer_on_stream(
                pull::Config {
                    durable_name: Some(durable.clone()),
                    name: Some(durable.clone()),
                    ack_policy: consumer::AckPolicy::Explicit,
                    ack_wait: Duration::from_secs(ASSIGNMENT_ACK_WAIT_SECS),
                    max_deliver: ASSIGNMENT_MAX_DELIVER,
                    filter_subject: subject.clone(),
                    ..Default::default()
                },
                ORCHESTRATION_ASSIGNMENTS_STREAM,
            )
            .await
        {
            Ok(consumer) => consumer,
            Err(err) => {
                tracing::error!(error = %err, durable = %durable, subject = %subject, "Failed to bind durable orchestration assignment consumer");
                return;
            }
        };

        tracing::info!(subject = %subject, durable = %durable, cli_tool = %self.cli_tool, "Orchestration subscriber listening");

        let handler = self.handler();
        if let Err(err) = handler.replay_pending().await {
            tracing::warn!(error = %err, durable = %durable, "Failed to replay pending orchestration assignments");
        }
        let mut replay_tick = tokio::time::interval(Duration::from_secs(ASSIGNMENT_REPLAY_INTERVAL_SECS));
        replay_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        replay_tick.tick().await;

        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        tracing::info!("Orchestration subscriber shutting down");
                        break;
                    }
                }
                _ = replay_tick.tick() => {
                    if let Err(err) = handler.replay_pending().await {
                        tracing::warn!(error = %err, durable = %durable, "Failed to replay pending orchestration assignments");
                    }
                }
                batch = consumer.fetch().max_messages(ASSIGNMENT_FETCH_BATCH_SIZE).expires(Duration::from_millis(ASSIGNMENT_FETCH_TIMEOUT_MS)).messages() => {
                    match batch {
                        Ok(mut messages) => {
                            while let Some(message) = messages.next().await {
                                let Ok(message) = message else { break; };
                                let payload = message.payload.to_vec();
                                let reply_subject = message.reply.as_ref().map(|s| s.to_string());
                                match handler.dispatch(payload).await {
                                    DispatchAction::Ack => {
                                        if let Err(err) = message.ack().await {
                                            tracing::warn!(error = %err, reply_subject = ?reply_subject, "Failed to ack orchestration assignment");
                                        }
                                    }
                                    DispatchAction::Term => {
                                        tracing::warn!(reply_subject = ?reply_subject, "Dropping invalid orchestration assignment");
                                        let _ = message.ack_with(AckKind::Term).await;
                                    }
                                    DispatchAction::Nak => {
                                        tracing::warn!(reply_subject = ?reply_subject, "Retrying orchestration assignment after transient durable intake failure");
                                        let _ = message.ack_with(AckKind::Nak(None)).await;
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, durable = %durable, "Failed to fetch orchestration assignments");
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                    }
                }
            }
        }
    }

    fn handler(&self) -> AssignmentHandler {
        AssignmentHandler {
            client: self.client.clone(),
            agent_id: self.agent_id.clone(),
            hmac_key: self.hmac_key.clone(),
            cli_tool: self.cli_tool.clone(),
            cli_model: self.cli_model.clone(),
            inbox: self.inbox.clone(),
            execution_gate: self.execution_gate.clone(),
            result_subject_prefix: self.result_subject_prefix.clone(),
            container_generation_fingerprint: self.container_generation_fingerprint.clone(),
        }
    }
}

/// Self-contained handler cloned into each spawned task.
#[derive(Clone)]
struct AssignmentHandler {
    client: Client,
    agent_id: String,
    hmac_key: Vec<u8>,
    cli_tool: String,
    cli_model: Option<String>,
    inbox: AssignmentInbox,
    execution_gate: AssignmentExecutionGate,
    result_subject_prefix: String,
    container_generation_fingerprint: Option<String>,
}

/// Decode an inbound assignment payload. Container sidecars require a signed
/// envelope; non-container runtimes may still accept the legacy raw shape.
///
/// A [`SignedEnvelope`] is verified with this agent's `hmac_key` and its
/// `payload` decoded; a payload that parses as an envelope but fails
/// verification is rejected (a tampered/forged assignment). A payload that is
/// not an envelope (the legacy unsigned shape — `TaskAssignment` has no
/// `signature` field) is accepted only when `require_signature` is false.
/// Returns the assignment or a human-readable rejection reason.
fn decode_assignment_payload(
    payload: &[u8],
    hmac_key: &[u8],
    require_signature: bool,
) -> Result<TaskAssignment, String> {
    if let Ok(envelope) = serde_json::from_slice::<SignedEnvelope>(payload) {
        if !envelope.verify(hmac_key) {
            return Err("assignment envelope signature did not verify".to_string());
        }
        return serde_json::from_value::<TaskAssignment>(envelope.payload)
            .map_err(|err| format!("signed assignment payload undecodable: {err}"));
    }
    if require_signature {
        return Err("unsigned container assignment rejected".to_string());
    }
    serde_json::from_slice::<TaskAssignment>(payload).map_err(|err| format!("malformed assignment: {err}"))
}

impl AssignmentHandler {
    async fn dispatch(&self, payload: Vec<u8>) -> DispatchAction {
        // Container assignments run with --dangerously-skip-permissions and
        // carry a non-secret generation fingerprint, so both authentication and
        // the exact generation match are mandatory before durable intake.
        // Non-container runtimes retain unsigned compatibility.
        let assignment = match decode_assignment_payload(
            &payload,
            &self.hmac_key,
            self.container_generation_fingerprint.is_some(),
        ) {
            Ok(assignment) => assignment,
            Err(reason) => {
                tracing::warn!(%reason, "Dropping orchestration assignment");
                return DispatchAction::Term;
            }
        };

        // Cross-check the assigned agent_id matches this sidecar so a stray
        // subject wildcard can't hand another container's work to us.
        if assignment.agent_id.to_string() != self.agent_id {
            tracing::warn!(
                expected_agent_id = %self.agent_id,
                actual_agent_id = %assignment.agent_id,
                task_id = %assignment.task_id,
                "Dropping orchestration assignment addressed to a different agent"
            );
            return DispatchAction::Term;
        }

        if let Err(reason) =
            validate_container_generation(&assignment, self.container_generation_fingerprint.as_deref())
        {
            tracing::warn!(
                task_id = %assignment.task_id,
                delivery_id = ?assignment.delivery_id,
                %reason,
                "Dropping orchestration assignment for a different container generation"
            );
            return DispatchAction::Term;
        }

        if let Err(reason) = validate_durable_assignment(&assignment) {
            tracing::warn!(
                task_id = %assignment.task_id,
                %reason,
                "Dropping orchestration assignment that is missing durable delivery metadata"
            );
            return DispatchAction::Term;
        }

        match self.inbox.accept(&assignment).await {
            Ok(AssignmentInboxState::Accepted) => {
                tracing::info!(
                    task_id = %assignment.task_id,
                    delivery_id = ?assignment.delivery_id,
                    "Accepted orchestration assignment into durable inbox"
                );
                self.schedule_assignment(assignment).await;
                DispatchAction::Ack
            }
            Ok(AssignmentInboxState::Pending) => {
                tracing::info!(
                    task_id = %assignment.task_id,
                    delivery_id = ?assignment.delivery_id,
                    "Orchestration assignment already durably accepted; ensuring replay is scheduled"
                );
                self.schedule_assignment(assignment).await;
                DispatchAction::Ack
            }
            Ok(AssignmentInboxState::Completed) => {
                tracing::info!(
                    task_id = %assignment.task_id,
                    delivery_id = ?assignment.delivery_id,
                    "Ignoring duplicate orchestration assignment after completed tombstone"
                );
                DispatchAction::Ack
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    task_id = %assignment.task_id,
                    delivery_id = ?assignment.delivery_id,
                    "Failed to persist orchestration assignment intake"
                );
                DispatchAction::Nak
            }
        }
    }

    async fn replay_pending(&self) -> Result<()> {
        self.replay_ready_results().await?;

        let pending = self.inbox.pending_assignments().await?;
        if !pending.is_empty() {
            tracing::info!(count = pending.len(), "Replaying pending orchestration assignments from durable inbox");
        }
        for assignment in pending {
            if assignment.agent_id.to_string() != self.agent_id {
                tracing::warn!(
                    expected_agent_id = %self.agent_id,
                    actual_agent_id = %assignment.agent_id,
                    task_id = %assignment.task_id,
                    delivery_id = ?assignment.delivery_id,
                    "Skipping pending orchestration assignment for a different agent"
                );
                continue;
            }
            if let Err(reason) =
                validate_container_generation(&assignment, self.container_generation_fingerprint.as_deref())
            {
                tracing::warn!(
                    task_id = %assignment.task_id,
                    delivery_id = ?assignment.delivery_id,
                    %reason,
                    "Dropping pending orchestration assignment for a different container generation"
                );
                if let Some(delivery_id) = assignment.delivery_id
                    && let Err(err) = self.inbox.mark_completed(delivery_id).await
                {
                    tracing::warn!(
                        error = %err,
                        %delivery_id,
                        "Failed to tombstone stale pending orchestration assignment"
                    );
                }
                continue;
            }
            if let Err(reason) = validate_durable_assignment(&assignment) {
                tracing::warn!(
                    task_id = %assignment.task_id,
                    delivery_id = ?assignment.delivery_id,
                    %reason,
                    "Dropping pending orchestration assignment that is missing durable delivery metadata"
                );
                if let Some(delivery_id) = assignment.delivery_id
                    && let Err(err) = self.inbox.mark_completed(delivery_id).await
                {
                    tracing::warn!(
                        error = %err,
                        %delivery_id,
                        "Failed to tombstone invalid pending orchestration assignment"
                    );
                }
                continue;
            }
            self.schedule_assignment(assignment).await;
        }

        let purged =
            self.inbox.purge_completed_older_than(Duration::from_secs(COMPLETED_TOMBSTONE_MAX_AGE_SECS)).await?;
        if purged > 0 {
            tracing::info!(purged, "Purged expired completed orchestration assignment tombstones");
        }
        Ok(())
    }

    async fn replay_ready_results(&self) -> Result<()> {
        let results = self.inbox.pending_results().await?;
        if !results.is_empty() {
            tracing::info!(count = results.len(), "Replaying pending orchestration results from durable outbox");
        }
        for result in results {
            self.schedule_stored_result(result).await;
        }
        Ok(())
    }

    async fn schedule_stored_result(&self, result: TaskResult) {
        let Some(delivery_id) = result.delivery_id else {
            tracing::warn!(task_id = %result.task_id, "Skipping persisted orchestration result without delivery_id");
            return;
        };
        if !self.execution_gate.try_start(delivery_id).await {
            tracing::debug!(%delivery_id, task_id = %result.task_id, "Orchestration result already being published");
            return;
        }

        let handler = self.clone();
        tokio::spawn(async move {
            if let Err(err) = handler.publish_stored_result(result.clone()).await {
                tracing::warn!(
                    error = %err,
                    task_id = %result.task_id,
                    delivery_id = ?result.delivery_id,
                    "Orchestration result publish will rely on durable outbox replay"
                );
            }
            handler.execution_gate.finish(delivery_id).await;
        });
    }

    async fn schedule_assignment(&self, assignment: TaskAssignment) {
        let delivery_id = assignment.delivery_id;
        if let Some(delivery_id) = delivery_id
            && !self.execution_gate.try_start(delivery_id).await
        {
            tracing::debug!(%delivery_id, task_id = %assignment.task_id, "Orchestration assignment already running");
            return;
        }

        let handler = self.clone();
        tokio::spawn(async move {
            let result = match delivery_id {
                Some(delivery_id) => match handler.inbox.pending_result(delivery_id).await {
                    Ok(Some(result)) => handler.publish_stored_result(result).await,
                    Ok(None) => handler.execute_assignment(assignment.clone()).await,
                    Err(err) => Err(err),
                },
                None => Err(anyhow::anyhow!("orchestration assignment missing delivery_id")),
            };
            if let Err(err) = result {
                tracing::warn!(
                    error = %err,
                    task_id = %assignment.task_id,
                    delivery_id = ?assignment.delivery_id,
                    "Orchestration assignment execution will rely on durable inbox replay"
                );
            }
            if let Some(delivery_id) = delivery_id {
                handler.execution_gate.finish(delivery_id).await;
            }
        });
    }

    async fn execute_assignment(&self, assignment: TaskAssignment) -> Result<()> {
        // CN-4: continue the producer's trace across the NATS hop. The work span
        // is created here, inside the spawned task, and adopts the assignment's
        // `traceparent` as its remote parent, so the CLI-execution spans nest
        // under the API/auto-dispatch trace that enqueued this assignment. When
        // tracing is disabled (no propagator/layer) this is inert.
        let span = tracing::info_span!(
            "sidecar.execute_assignment",
            task_id = %assignment.task_id,
            delivery_id = ?assignment.delivery_id,
        );
        agentforge_telemetry::set_remote_parent(&span, assignment.trace_context.as_deref());
        self.execute_assignment_inner(assignment).instrument(span).await
    }

    async fn execute_assignment_inner(&self, assignment: TaskAssignment) -> Result<()> {
        tracing::info!(task_id = %assignment.task_id, delivery_id = ?assignment.delivery_id, "Running orchestration task");

        let outcome = run_cli(&self.cli_tool, self.cli_model.as_deref(), &assignment).await;
        let result = TaskResult {
            delivery_id: assignment.delivery_id,
            attempt: assignment.attempt,
            task_id: assignment.task_id,
            agent_id: assignment.agent_id,
            outcome,
        };

        result.delivery_id.context("orchestration result missing delivery_id")?;
        self.inbox.store_result(&result).await?;
        self.publish_stored_result(result).await?;

        Ok(())
    }

    async fn publish_stored_result(&self, result: TaskResult) -> Result<()> {
        let delivery_id = result.delivery_id.context("stored orchestration result missing delivery_id")?;
        self.publish_result(result).await?;
        self.inbox.mark_completed(delivery_id).await?;
        Ok(())
    }

    async fn publish_result(&self, result: TaskResult) -> Result<()> {
        let subject = result_subject_for(&self.result_subject_prefix, result.agent_id);
        let timestamp = Utc::now().timestamp();
        let envelope = SignedEnvelope::sign(&self.hmac_key, &self.agent_id, timestamp, &result)
            .context("sign orchestration result envelope")?;
        let bytes = serde_json::to_vec(&envelope).context("serialize orchestration result envelope")?;
        let jetstream = jetstream::new(self.client.clone());
        jetstream
            .publish(subject.clone(), bytes.into())
            .await
            .with_context(|| format!("publish orchestration result {} to {subject}", result.task_id))?
            .await
            .with_context(|| format!("await orchestration result ack {} on {subject}", result.task_id))?;
        Ok(())
    }
}

fn result_subject_for(prefix: &str, agent_id: uuid::Uuid) -> String {
    format!("{prefix}.{agent_id}")
}

/// #457 phase 1b: the per-kind result subject prefix this sidecar publishes
/// under, e.g. `orchestration.result.cli`. Composed with `.<uuid>` (via
/// `result_subject_for`) it equals `orchestration_protocol::result_subject_kind`.
fn namespaced_result_prefix(kind: RuntimeKind) -> String {
    format!("{RESULT_SUBJECT_PREFIX}.{}", kind.as_str())
}

/// Construct the CLI command for a tool. Non-interactive print modes are used
/// so the process exits once the task is complete.
///
/// Returns `None` when the tool is unsupported so the caller can fail the task
/// with a useful stderr instead of panicking.
fn cli_command(cli_tool: &str, cli_model: Option<&str>, prompt: &str, image_paths: &[String]) -> Option<Command> {
    let kind = CliToolKind::parse_legacy(cli_tool).ok()?;

    // Codex takes real image files via repeated `-i <file>` flags (`codex exec
    // -i ...`). Claude Code, Gemini, and opencode have no image flag, so the
    // workspace paths are referenced inline in the prompt (`@<path>`), which their
    // file-mention handling reads from /workspace.
    let inline_images = !image_paths.is_empty() && !matches!(kind, CliToolKind::Codex);
    let prompt = if inline_images {
        let refs = image_paths.iter().map(|p| format!("@{p}")).collect::<Vec<_>>().join(" ");
        format!("{prompt}\n\nAttached images: {refs}")
    } else {
        prompt.to_string()
    };
    let prompt = prompt.as_str();

    let mut cmd = match kind {
        CliToolKind::Claude => {
            let mut c = Command::new("claude");
            c.args(["-p", prompt, "--dangerously-skip-permissions"]);
            if let Some(model) = cli_model {
                c.args(["--model", model]);
            }
            c
        }
        CliToolKind::Codex => {
            let mut c = Command::new("codex");
            c.args([
                "exec",
                "--dangerously-bypass-approvals-and-sandbox",
                "--skip-git-repo-check",
                "--ephemeral",
                "--ignore-user-config",
                "--ignore-rules",
                "--color",
                "never",
            ]);
            if let Some(model) = cli_model {
                c.args(["--model", model]);
            }
            for path in image_paths {
                c.args(["-i", path]);
            }
            c.arg(prompt);
            c
        }
        CliToolKind::Gemini => {
            let mut c = Command::new("gemini");
            c.args(["-p", prompt]);
            // An OAuth consent prompt can exit zero on stdin EOF without running a task.
            c.env("NO_BROWSER", "true");
            // Honor the configured model like the claude/codex arms; without this a
            // Gemini agent silently runs the gemini CLI default model. (Images ride
            // the shared inline `@<path>` prompt reference above, which gemini-cli
            // headless `-p` expands into an inlineData image part.)
            if let Some(model) = cli_model {
                c.args(["--model", model]);
            }
            c
        }
        CliToolKind::Opencode => {
            let mut c = Command::new("opencode");
            c.args(["run", prompt]);
            c
        }
    };
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null());
    Some(cmd)
}

/// Assemble the prompt the CLI sees from an assignment. The structured
/// `task`/`message` pair is flattened because all four wrapped CLIs take a
/// single prompt argument.
fn build_prompt(assignment: &TaskAssignment) -> String {
    if assignment.message.is_empty() {
        assignment.task.clone()
    } else {
        format!("{}\n\n{}", assignment.task, assignment.message)
    }
}

/// Max bytes of stdout/stderr carried back in a TaskOutcome. NATS's default
/// `max_payload` is 1 MiB; a verbose CLI can blow past that and the publish
/// silently fails, leaving the task stuck at `working`. 256 KiB leaves
/// headroom for the envelope, signature, and protocol fields.
const MAX_OUTPUT_BYTES: usize = 256 * 1024;

fn truncate_output(s: String) -> String {
    if s.len() <= MAX_OUTPUT_BYTES {
        return s;
    }
    // Trim to the nearest char boundary at or below the limit to avoid
    // slicing a multi-byte UTF-8 sequence.
    let mut end = MAX_OUTPUT_BYTES;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = s[..end].to_string();
    out.push_str("\n... [truncated — output exceeded 256KB]");
    out
}

fn failure_output(output: &std::process::Output, cli_tool: &str) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        return truncate_output(stderr.into_owned());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.trim().is_empty() {
        return truncate_output(stdout.into_owned());
    }
    format!("cli_tool '{cli_tool}' exited with {} without diagnostic output", output.status)
}

async fn run_cli(cli_tool: &str, cli_model: Option<&str>, assignment: &TaskAssignment) -> TaskOutcome {
    if let Err(err) = apply_context_envelope(cli_tool, assignment).await {
        tracing::warn!(
            error = %err,
            task_id = %assignment.task_id,
            delivery_id = ?assignment.delivery_id,
            "Context envelope adapter failed; continuing without injected context"
        );
    }

    let prompt = build_prompt(assignment);
    let Some(mut cmd) = cli_command(cli_tool, cli_model, &prompt, &assignment.image_paths) else {
        return TaskOutcome::Failed { stderr: format!("unsupported cli_tool '{cli_tool}'"), exit_code: None };
    };
    let Some(timeout) = cli_timeout_for_assignment(assignment) else {
        return TaskOutcome::Failed {
            stderr: "assignment lease expired before CLI execution started".to_string(),
            exit_code: None,
        };
    };
    cmd.env("AGENTFORGE_AGENT_ID", assignment.agent_id.to_string());
    cmd.env("AGENTFORGE_CLI_TOOL", cli_tool);
    cmd.kill_on_drop(true);

    match tokio::time::timeout(timeout, cmd.output()).await {
        Ok(Ok(output)) if output.status.success() => {
            TaskOutcome::Completed { stdout: truncate_output(String::from_utf8_lossy(&output.stdout).into_owned()) }
        }
        Ok(Ok(output)) => {
            TaskOutcome::Failed { stderr: failure_output(&output, cli_tool), exit_code: output.status.code() }
        }
        Ok(Err(err)) => TaskOutcome::Failed { stderr: format!("failed to spawn {cli_tool}: {err}"), exit_code: None },
        Err(_) => TaskOutcome::Failed {
            stderr: format!("cli_tool '{cli_tool}' exceeded assignment lease timeout ({}s)", timeout.as_secs()),
            exit_code: None,
        },
    }
}

async fn apply_context_envelope(cli_tool: &str, assignment: &TaskAssignment) -> Result<()> {
    if !context_injection_enabled(std::env::var("AGENTFORGE_CONTEXT_INJECTION_ENABLED").ok().as_deref()) {
        return Ok(());
    }
    let Some(envelope) = &assignment.context_envelope else {
        return Ok(());
    };
    let Some(adapter) = context_adapter_for_cli_tool(cli_tool) else {
        return Ok(());
    };

    let context_dir = PathBuf::from("/tmp/agentforge-context");
    fs::create_dir_all(&context_dir).await.context("create context envelope temp dir")?;
    let stem = assignment.delivery_id.unwrap_or(assignment.task_id);
    let envelope_path = context_dir.join(format!("{stem}.json"));
    let report_path = context_dir.join(format!("{stem}.report.json"));
    let bytes = serde_json::to_vec(envelope).context("serialize context envelope")?;
    fs::write(&envelope_path, bytes)
        .await
        .with_context(|| format!("write context envelope {}", envelope_path.display()))?;

    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/agent".to_string());
    let envelope_arg = envelope_path.to_string_lossy().into_owned();
    let report_arg = report_path.to_string_lossy().into_owned();
    let mut cmd = Command::new("agent-context-helper");
    cmd.args([
        "--adapter",
        adapter,
        "--envelope",
        envelope_arg.as_str(),
        "--home",
        home.as_str(),
        "--report",
        report_arg.as_str(),
    ]);

    let output = tokio::time::timeout(Duration::from_secs(10), cmd.output())
        .await
        .context("context helper timed out")?
        .context("spawn context helper")?;
    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(anyhow::anyhow!("context helper exited with {}: {}", output.status, stderr.trim()))
}

fn context_injection_enabled(raw: Option<&str>) -> bool {
    matches!(raw.map(str::trim).map(str::to_ascii_lowercase).as_deref(), Some("1" | "true" | "yes" | "on"))
}

fn context_adapter_for_cli_tool(cli_tool: &str) -> Option<&'static str> {
    match CliToolKind::parse_legacy(cli_tool).ok()? {
        CliToolKind::Claude => Some("claude"),
        CliToolKind::Codex => Some("codex"),
        CliToolKind::Gemini => Some("gemini"),
        CliToolKind::Opencode => Some("opencode"),
    }
}

fn cli_timeout_for_assignment(assignment: &TaskAssignment) -> Option<Duration> {
    let Some(deadline) = assignment.lease_expires_at else {
        return Some(Duration::from_secs(DEFAULT_CLI_TIMEOUT_SECS));
    };
    let remaining = deadline.signed_duration_since(Utc::now());
    remaining.to_std().ok().filter(|duration| !duration.is_zero())
}

fn validate_durable_assignment(assignment: &TaskAssignment) -> Result<(), &'static str> {
    if assignment.delivery_id.is_none() {
        return Err("missing_delivery_id");
    }
    if assignment.attempt.is_none() {
        return Err("missing_attempt");
    }
    if assignment.lease_expires_at.is_none() {
        return Err("missing_lease_expires_at");
    }
    Ok(())
}

fn validate_container_generation(
    assignment: &TaskAssignment,
    expected_fingerprint: Option<&str>,
) -> Result<(), &'static str> {
    let Some(expected_fingerprint) = expected_fingerprint else {
        return Ok(());
    };
    match assignment.container_generation_fingerprint.as_deref() {
        Some(actual_fingerprint) if actual_fingerprint == expected_fingerprint => Ok(()),
        Some(_) => Err("stale_container_generation"),
        None => Err("missing_container_generation_fingerprint"),
    }
}

fn uuid_from_agent(agent_id: &str) -> Option<uuid::Uuid> {
    uuid::Uuid::parse_str(agent_id).ok()
}

#[cfg(test)]
#[path = "../../../tests/support/nats.rs"]
mod test_nats;

#[cfg(test)]
mod tests {
    use super::*;
    use agentforge_core::orchestration_protocol::assign_subject_wildcard;
    use async_nats::jetstream::stream;
    use tokio::sync::watch;
    use tokio::time::timeout;
    use uuid::Uuid;

    const TEST_HMAC: &str = "sidecar-assignment-contract-hmac";

    #[test]
    fn namespaced_result_prefix_composes_to_core_builder() {
        // The subject the sidecar publishes (kind prefix + ".<uuid>") must be
        // byte-identical to the canonical core builder the platform parser
        // round-trips against — else a result would be Term-acked as bad_subject.
        use agentforge_core::orchestration_protocol::result_subject_kind;
        let id = Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap();
        for kind in [RuntimeKind::Container, RuntimeKind::Cli, RuntimeKind::Api] {
            assert_eq!(
                result_subject_for(&namespaced_result_prefix(kind), id),
                result_subject_kind(kind, id),
                "mismatch for {kind:?}",
            );
        }
    }

    fn sample_assignment() -> TaskAssignment {
        TaskAssignment {
            delivery_id: Some(Uuid::now_v7()),
            attempt: Some(1),
            lease_expires_at: Some(Utc::now()),
            task_id: Uuid::now_v7(),
            agent_id: Uuid::now_v7(),
            title: "Sweep".into(),
            task: "Do a thing".into(),
            message: String::new(),
            priority: "normal".into(),
            context_envelope: None,
            runtime_kind: Some(RuntimeKind::Container),
            container_generation_fingerprint: Some(container_generation_fingerprint(TEST_HMAC.as_bytes())),
            image_paths: Vec::new(),
            trace_context: None,
        }
    }

    #[test]
    fn decode_assignment_requires_signatures_only_for_containers() {
        let key = Uuid::new_v4();
        let secret = key.as_bytes();
        let mut wrong_secret = *secret;
        wrong_secret[0] ^= 1;
        let assignment = sample_assignment();

        // A SignedEnvelope signed with this agent's secret verifies and unwraps.
        let envelope =
            SignedEnvelope::sign(secret, &assignment.agent_id.to_string(), Utc::now().timestamp(), &assignment)
                .unwrap();
        let signed_bytes = serde_json::to_vec(&envelope).unwrap();
        let decoded = decode_assignment_payload(&signed_bytes, secret, true)
            .expect("signed container assignment must verify + decode");
        assert_eq!(decoded.task_id, assignment.task_id);

        // Verifying with the wrong key is rejected (compromised-NATS forgery).
        assert!(
            decode_assignment_payload(&signed_bytes, &wrong_secret, true).is_err(),
            "forged signer must be rejected"
        );

        // A tampered signature is rejected.
        let mut tampered = envelope.clone();
        tampered.signature = "00".repeat(32);
        let tampered_bytes = serde_json::to_vec(&tampered).unwrap();
        assert!(
            decode_assignment_payload(&tampered_bytes, secret, true).is_err(),
            "tampered signature must be rejected"
        );

        // The same raw assignment is rejected for a container but remains
        // compatible for Host CLI/API runtimes.
        let raw_bytes = serde_json::to_vec(&assignment).unwrap();
        assert!(decode_assignment_payload(&raw_bytes, secret, true).is_err());
        let decoded_raw = decode_assignment_payload(&raw_bytes, secret, false)
            .expect("legacy unsigned non-container assignment must be accepted");
        assert_eq!(decoded_raw.task_id, assignment.task_id);

        // Garbage is rejected.
        assert!(decode_assignment_payload(b"not json", secret, true).is_err());
        assert!(decode_assignment_payload(b"not json", secret, false).is_err());
    }

    #[test]
    fn container_generation_requires_an_exact_match_only_for_containers() {
        let mut assignment = sample_assignment();
        let expected = container_generation_fingerprint(TEST_HMAC.as_bytes());

        assert_eq!(validate_container_generation(&assignment, Some(&expected)), Ok(()));

        assignment.container_generation_fingerprint =
            Some(container_generation_fingerprint(b"replacement-container-secret"));
        assert_eq!(validate_container_generation(&assignment, Some(&expected)), Err("stale_container_generation"));

        assignment.container_generation_fingerprint = None;
        assert_eq!(
            validate_container_generation(&assignment, Some(&expected)),
            Err("missing_container_generation_fingerprint")
        );
        assert_eq!(
            validate_container_generation(&assignment, None),
            Ok(()),
            "non-container runtimes preserve assignments without generation metadata"
        );
    }

    #[test]
    fn context_injection_flag_defaults_off() {
        assert!(!context_injection_enabled(None));
        assert!(!context_injection_enabled(Some("false")));
        assert!(!context_injection_enabled(Some("0")));
        assert!(context_injection_enabled(Some("true")));
        assert!(context_injection_enabled(Some("1")));
    }

    #[test]
    fn context_adapter_mapping_includes_codex_and_gemini_follow_ons() {
        assert_eq!(context_adapter_for_cli_tool("claude"), Some("claude"));
        assert_eq!(context_adapter_for_cli_tool("codex"), Some("codex"));
        assert_eq!(context_adapter_for_cli_tool("gemini"), Some("gemini"));
        assert_eq!(context_adapter_for_cli_tool("opencode"), Some("opencode"));
        assert_eq!(context_adapter_for_cli_tool("vim"), None);
    }

    fn completed_result_for(assignment: &TaskAssignment, stdout: &str) -> TaskResult {
        TaskResult {
            delivery_id: assignment.delivery_id,
            attempt: assignment.attempt,
            task_id: assignment.task_id,
            agent_id: assignment.agent_id,
            outcome: TaskOutcome::Completed { stdout: stdout.to_string() },
        }
    }

    fn test_result_subject_prefix() -> String {
        format!("orchestration.result.sidecar-contract.{}", Uuid::now_v7().simple())
    }

    fn test_results_stream_name(result_prefix: &str) -> String {
        let suffix = result_prefix.rsplit('.').next().unwrap_or("unknown");
        format!("ORCH_SIDECAR_RESULTS_{suffix}")
    }

    async fn ensure_live_streams(client: async_nats::Client, result_stream_name: &str, result_prefix: &str) {
        let js = jetstream::new(client);
        js.create_or_update_stream(stream::Config {
            name: ORCHESTRATION_ASSIGNMENTS_STREAM.to_string(),
            subjects: vec![assign_subject_wildcard()],
            retention: stream::RetentionPolicy::WorkQueue,
            storage: stream::StorageType::File,
            max_age: Duration::from_secs(24 * 60 * 60),
            discard: stream::DiscardPolicy::Old,
            max_messages_per_subject: 1_000,
            ..Default::default()
        })
        .await
        .expect("ensure assignments stream");
        js.create_or_update_stream(stream::Config {
            name: result_stream_name.to_string(),
            subjects: vec![format!("{result_prefix}.*")],
            retention: stream::RetentionPolicy::WorkQueue,
            storage: stream::StorageType::File,
            max_age: Duration::from_secs(24 * 60 * 60),
            discard: stream::DiscardPolicy::Old,
            max_messages_per_subject: 1_000,
            ..Default::default()
        })
        .await
        .expect("ensure results stream");
    }

    async fn cleanup_test_results_stream(client: async_nats::Client, result_stream_name: &str) {
        let js = jetstream::new(client);
        let _ = js.delete_stream(result_stream_name).await;
    }

    async fn next_result(subscriber: &mut async_nats::Subscriber, wait: Duration) -> Option<TaskResult> {
        let message = timeout(wait, subscriber.next()).await.ok()??;
        let envelope: SignedEnvelope = serde_json::from_slice(&message.payload).expect("decode result envelope");
        Some(serde_json::from_value(envelope.payload).expect("decode result payload"))
    }

    async fn wait_until_completed(inbox: &AssignmentInbox, delivery_id: Uuid) {
        for _ in 0..40 {
            if inbox.pending_count().await.expect("pending count") == 0
                && inbox.is_completed(delivery_id).await.expect("completed tombstone")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("assignment inbox did not move delivery to completed");
    }

    async fn stop_live_subscriber(
        client: async_nats::Client,
        agent_id: Uuid,
        shutdown_tx: watch::Sender<bool>,
        handle: tokio::task::JoinHandle<()>,
    ) {
        let _ = shutdown_tx.send(true);
        let _ = timeout(Duration::from_secs(2), handle).await;
        if let Ok(stream) = jetstream::new(client).get_stream(ORCHESTRATION_ASSIGNMENTS_STREAM).await {
            let _ = stream.delete_consumer(&assignment_consumer_name(agent_id)).await;
        }
    }

    #[test]
    fn build_prompt_drops_empty_message() {
        let mut a = sample_assignment();
        a.message = String::new();
        assert_eq!(build_prompt(&a), "Do a thing");
    }

    #[test]
    fn build_prompt_concatenates_task_and_message() {
        let mut a = sample_assignment();
        a.message = "with context".into();
        assert_eq!(build_prompt(&a), "Do a thing\n\nwith context");
    }

    #[test]
    fn cli_command_supports_known_tools() {
        for tool in CliToolKind::ALL.map(CliToolKind::as_str) {
            assert!(cli_command(tool, Some("test-model"), "hello", &[]).is_some(), "{tool} must be supported");
        }
    }

    #[test]
    fn cli_command_returns_none_for_unknown_tool() {
        assert!(cli_command("fake-cli", None, "hello", &[]).is_none());
    }

    #[test]
    fn claude_command_references_images_inline() {
        let img = "/workspace/.task-images/t/a.png".to_string();
        let cmd = cli_command("claude", None, "look", std::slice::from_ref(&img)).expect("claude command");
        let args: Vec<String> = cmd.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        // Claude Code has no --image flag (would crash); the path is referenced in the prompt.
        assert!(args.iter().all(|a| a != "--image"), "claude must not pass --image, got {args:?}");
        assert!(
            args.iter().any(|a| a.contains(&format!("@{img}"))),
            "claude prompt must reference the workspace image path, got {args:?}"
        );
    }

    #[test]
    fn codex_command_passes_images_as_flags() {
        let img = "/workspace/.task-images/t/a.png".to_string();
        let cmd = cli_command("codex", None, "describe", std::slice::from_ref(&img)).expect("codex command");
        let args: Vec<String> = cmd.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        // Codex exec accepts real image files via -i <file>.
        assert!(args.windows(2).any(|w| w[0] == "-i" && w[1] == img), "codex must pass -i <path>, got {args:?}");
    }

    #[test]
    fn gemini_command_preserves_inputs_and_disables_browser_auth() {
        let img = "/workspace/.task-images/t/a.png".to_string();
        let cmd =
            cli_command("gemini", Some("gemini-2.5-pro"), "look", std::slice::from_ref(&img)).expect("gemini command");
        let args: Vec<String> = cmd.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(
            cmd.as_std()
                .get_envs()
                .any(|(key, value)| key == "NO_BROWSER" && value == Some(std::ffi::OsStr::new("true")))
        );
        // Gemini has no image flag; the path is referenced inline in the prompt (`@<path>`),
        // which the CLI's @-mention handling reads from /workspace and attaches as an image part
        // (verified against gemini-cli 0.46.0 headless `-p`: the request carries an inlineData
        // image/png part for both relative and absolute @paths).
        assert!(
            args.iter().any(|a| a.contains(&format!("@{img}"))),
            "gemini prompt must reference the workspace image path, got {args:?}"
        );
        // The configured model must be honored, mirroring the claude/codex arms; otherwise a
        // Gemini agent silently runs the gemini CLI default model regardless of its config.
        assert!(
            args.windows(2).any(|w| w[0] == "--model" && w[1] == "gemini-2.5-pro"),
            "gemini must pass --model <model>, got {args:?}"
        );
    }

    #[test]
    fn prop_contract_drift_gemini_command_preserves_selected_model() {
        let prompt = "Describe the images.\nUse one sentence.";
        let images = ["/workspace/.task-images/t/b.png".to_owned(), "/workspace/.task-images/t/a.png".to_owned()];
        let expected_prompts = [
            prompt,
            "Describe the images.\nUse one sentence.\n\nAttached images: @/workspace/.task-images/t/b.png",
            "Describe the images.\nUse one sentence.\n\nAttached images: @/workspace/.task-images/t/b.png @/workspace/.task-images/t/a.png",
        ];

        for model in [None, Some("gemini-2.5-pro"), Some("gemini-2.5-flash")] {
            for (image_count, expected_prompt) in expected_prompts.into_iter().enumerate() {
                let cmd = cli_command("gemini", model, prompt, &images[..image_count]).expect("gemini command");
                let cmd = cmd.as_std();
                let mut expected_args = vec!["-p", expected_prompt];
                if let Some(model) = model {
                    expected_args.extend(["--model", model]);
                }
                assert_eq!(cmd.get_program(), "gemini");
                let args: Vec<_> = cmd.get_args().collect();
                assert_eq!(args, expected_args, "model {model:?}, image count {image_count}");
            }
        }
    }

    #[tokio::test]
    async fn run_cli_reports_unsupported_tool_without_panic() {
        // Unsupported cli_tool value must turn into a Failed outcome with a
        // clear stderr rather than a panic.
        let assignment = sample_assignment();
        let outcome = run_cli("fake-cli", None, &assignment).await;
        match outcome {
            TaskOutcome::Failed { stderr, exit_code } => {
                assert!(stderr.contains("unsupported cli_tool"), "stderr = {stderr}");
                assert!(exit_code.is_none());
            }
            TaskOutcome::Completed { .. } => panic!("expected Failed"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn failure_output_keeps_nonempty_diagnostic_for_nonzero_exit() {
        for (script, expected) in [
            ("printf 'login required'; exit 7", "login required"),
            ("printf 'normal output'; printf 'provider failure\\n' >&2; exit 7", "provider failure\n"),
            ("printf 'login required'; printf '\\n\\t ' >&2; exit 7", "login required"),
            ("exit 7", "cli_tool 'claude' exited with exit status: 7 without diagnostic output"),
        ] {
            let output =
                std::process::Command::new("sh").args(["-c", script]).output().expect("run diagnostic fixture");
            assert_eq!(output.status.code(), Some(7));
            assert_eq!(failure_output(&output, "claude"), expected);
        }
    }

    #[test]
    fn truncate_output_passes_small_strings_through() {
        let s = "hello".to_string();
        assert_eq!(truncate_output(s.clone()), s);
    }

    #[test]
    fn truncate_output_caps_large_strings() {
        let s = "a".repeat(MAX_OUTPUT_BYTES + 1024);
        let out = truncate_output(s);
        assert!(out.ends_with("[truncated — output exceeded 256KB]"));
        assert!(out.len() <= MAX_OUTPUT_BYTES + 100);
    }

    #[test]
    fn truncate_output_respects_utf8_boundaries() {
        // Construct a string where the cutoff would otherwise land mid-codepoint.
        let filler = "a".repeat(MAX_OUTPUT_BYTES - 1);
        let s = format!("{filler}漢"); // '漢' is 3 bytes; cutoff at MAX lands mid-char
        let out = truncate_output(s);
        assert!(out.is_char_boundary(out.len())); // full string is valid UTF-8
        assert!(out.ends_with("[truncated — output exceeded 256KB]"));
    }

    #[tokio::test]
    async fn assignment_inbox_transitions_from_pending_to_completed() {
        let tmp = tempfile::tempdir().unwrap();
        let inbox = AssignmentInbox::new(Some(tmp.path().to_str().unwrap()));
        let assignment = sample_assignment();
        let delivery_id = assignment.delivery_id.expect("delivery_id");

        assert_eq!(inbox.accept(&assignment).await.unwrap(), AssignmentInboxState::Accepted);
        assert_eq!(inbox.pending_count().await.unwrap(), 1);

        assert_eq!(inbox.accept(&assignment).await.unwrap(), AssignmentInboxState::Pending);

        inbox.mark_completed(delivery_id).await.unwrap();
        assert_eq!(inbox.pending_count().await.unwrap(), 0);
        assert!(inbox.is_completed(delivery_id).await.unwrap());

        assert_eq!(inbox.accept(&assignment).await.unwrap(), AssignmentInboxState::Completed);
    }

    #[tokio::test]
    async fn assignment_inbox_replay_lists_only_unfinished_deliveries() {
        let tmp = tempfile::tempdir().unwrap();
        let inbox = AssignmentInbox::new(Some(tmp.path().to_str().unwrap()));
        let first = sample_assignment();
        let second = sample_assignment();

        inbox.accept(&first).await.unwrap();
        inbox.accept(&second).await.unwrap();
        inbox.mark_completed(first.delivery_id.expect("first delivery")).await.unwrap();

        let replay = inbox.pending_assignments().await.unwrap();
        assert_eq!(replay.len(), 1);
        assert_eq!(replay[0].delivery_id, second.delivery_id);
        assert_eq!(replay[0].task_id, second.task_id);
    }

    #[tokio::test]
    async fn assignment_result_outbox_is_removed_only_after_completion() {
        let tmp = tempfile::tempdir().unwrap();
        let inbox = AssignmentInbox::new(Some(tmp.path().to_str().unwrap()));
        let assignment = sample_assignment();
        let delivery_id = assignment.delivery_id.expect("delivery_id");
        let result = completed_result_for(&assignment, "cached output");

        inbox.accept(&assignment).await.unwrap();
        inbox.store_result(&result).await.unwrap();

        let pending = inbox.pending_result(delivery_id).await.unwrap().expect("pending result");
        assert_eq!(pending, result);
        assert_eq!(inbox.pending_count().await.unwrap(), 1);

        inbox.mark_completed(delivery_id).await.unwrap();

        assert!(inbox.pending_result(delivery_id).await.unwrap().is_none());
        assert_eq!(inbox.pending_count().await.unwrap(), 0);
        assert!(inbox.is_completed(delivery_id).await.unwrap());
    }

    #[tokio::test]
    async fn prop_idempotency_dedup_completed_delivery_stays_out_of_replay() {
        for (pending_left, result_left) in [(true, false), (false, true), (true, true), (false, false)] {
            let tmp = tempfile::tempdir().unwrap();
            let wal_path = tmp.path().to_str().unwrap();
            let inbox = AssignmentInbox::new(Some(wal_path));
            let finished = sample_assignment();
            let cached = sample_assignment();
            let queued = sample_assignment();
            let finished_id = finished.delivery_id.unwrap();
            let cached_result = completed_result_for(&cached, "unfinished cached result");

            for assignment in [&finished, &cached, &queued] {
                assert_eq!(inbox.accept(assignment).await.unwrap(), AssignmentInboxState::Accepted);
            }
            inbox.store_result(&cached_result).await.unwrap();
            if result_left {
                inbox.store_result(&completed_result_for(&finished, "already delivered")).await.unwrap();
            }
            let pending = inbox.pending_path(finished_id);
            let marker = inbox.completed_path(finished_id);
            let result = inbox.result_path(finished_id);
            std::fs::copy(&pending, &marker).unwrap();
            if !pending_left {
                std::fs::remove_file(&pending).unwrap();
            }
            drop(inbox);

            let mut expected = [cached.delivery_id, queued.delivery_id];
            expected.sort();
            for restart in 1..=2 {
                let inbox = AssignmentInbox::new(Some(wal_path));
                assert_eq!(inbox.accept(&finished).await.unwrap(), AssignmentInboxState::Completed);
                for assignment in [&cached, &queued] {
                    assert_eq!(inbox.accept(assignment).await.unwrap(), AssignmentInboxState::Pending);
                }
                let case = format!("pending={pending_left}, result={result_left}, restart={restart}");
                assert_eq!(
                    inbox.pending_results().await.unwrap().as_slice(),
                    std::slice::from_ref(&cached_result),
                    "{case}"
                );
                let mut actual: Vec<_> = inbox
                    .pending_assignments()
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|assignment| assignment.delivery_id)
                    .collect();
                actual.sort();
                assert_eq!(actual, expected, "{case}");
                assert!(marker.is_file() && !pending.exists() && !result.exists(), "{case}");
            }
        }
    }

    #[tokio::test]
    async fn completed_marker_survives_restart_before_outbox_cleanup() {
        let tmp = tempfile::tempdir().unwrap();
        let wal_path = tmp.path().to_str().unwrap();
        let first = AssignmentInbox::new(Some(wal_path));
        let assignment = sample_assignment();
        let delivery = assignment.delivery_id.unwrap();
        first.accept(&assignment).await.unwrap();
        first.store_result(&completed_result_for(&assignment, "saved outcome")).await.unwrap();
        // Simulate the cut after a committed completion, before result cleanup.
        move_file(first.pending_path(delivery), first.completed_path(delivery), false).await.unwrap();
        drop(first);
        let restarted = AssignmentInbox::new(Some(wal_path));
        assert_eq!(restarted.accept(&assignment).await.unwrap(), AssignmentInboxState::Completed);
        assert!(restarted.pending_results().await.unwrap().is_empty());
        assert!(restarted.pending_assignments().await.unwrap().is_empty());
        assert!(restarted.pending_result(delivery).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn completion_with_pending_alias_is_cleaned_before_replay_or_expiry() {
        let tmp = tempfile::tempdir().unwrap();
        let wal_path = tmp.path().to_str().unwrap();
        let first = AssignmentInbox::new(Some(wal_path));
        let assignment = sample_assignment();
        let delivery = assignment.delivery_id.unwrap();
        first.accept(&assignment).await.unwrap();
        first.store_result(&completed_result_for(&assignment, "saved outcome")).await.unwrap();
        // Unix no-clobber publication may expose both names before unlink;
        // Windows restarts must also honor a marker with leftover pending data.
        std::fs::copy(first.pending_path(delivery), first.completed_path(delivery)).unwrap();
        drop(first);
        let restarted = AssignmentInbox::new(Some(wal_path));
        assert!(restarted.pending_assignments().await.unwrap().is_empty());
        assert_eq!(restarted.pending_count().await.unwrap(), 0);
        assert!(restarted.pending_results().await.unwrap().is_empty());
        assert_eq!(restarted.accept(&assignment).await.unwrap(), AssignmentInboxState::Completed);
        restarted.purge_completed_older_than(Duration::ZERO).await.unwrap();
        assert!(restarted.pending_assignments().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn assignment_inbox_purges_expired_completed_tombstones() {
        let tmp = tempfile::tempdir().unwrap();
        let inbox = AssignmentInbox::new(Some(tmp.path().to_str().unwrap()));
        let assignment = sample_assignment();
        let delivery_id = assignment.delivery_id.expect("delivery_id");

        inbox.accept(&assignment).await.unwrap();
        inbox.mark_completed(delivery_id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;

        let purged = inbox.purge_completed_older_than(Duration::ZERO).await.unwrap();
        assert_eq!(purged, 1);
        assert!(!inbox.is_completed(delivery_id).await.unwrap());
    }

    #[test]
    fn cli_timeout_defaults_when_assignment_has_no_lease() {
        let mut assignment = sample_assignment();
        assignment.lease_expires_at = None;

        assert_eq!(cli_timeout_for_assignment(&assignment), Some(Duration::from_secs(DEFAULT_CLI_TIMEOUT_SECS)));
    }

    #[test]
    fn cli_timeout_rejects_expired_assignment_lease() {
        let mut assignment = sample_assignment();
        assignment.lease_expires_at = Some(Utc::now() - chrono::Duration::seconds(1));

        assert_eq!(cli_timeout_for_assignment(&assignment), None);
    }

    #[test]
    fn cli_timeout_uses_remaining_assignment_lease() {
        let mut assignment = sample_assignment();
        assignment.lease_expires_at = Some(Utc::now() + chrono::Duration::seconds(60));

        let timeout = cli_timeout_for_assignment(&assignment).expect("future lease should produce timeout");
        assert!(timeout <= Duration::from_secs(60));
        assert!(timeout > Duration::from_secs(55));
    }

    #[test]
    fn durable_assignment_validation_requires_delivery_metadata() {
        let mut assignment = sample_assignment();
        assert!(validate_durable_assignment(&assignment).is_ok());

        assignment.delivery_id = None;
        assert_eq!(validate_durable_assignment(&assignment), Err("missing_delivery_id"));

        assignment = sample_assignment();
        assignment.attempt = None;
        assert_eq!(validate_durable_assignment(&assignment), Err("missing_attempt"));

        assignment = sample_assignment();
        assignment.lease_expires_at = None;
        assert_eq!(validate_durable_assignment(&assignment), Err("missing_lease_expires_at"));
    }

    #[tokio::test]
    async fn assignment_execution_gate_allows_only_one_active_run_per_delivery() {
        let gate = AssignmentExecutionGate::default();
        let delivery_id = Uuid::now_v7();

        assert!(gate.try_start(delivery_id).await);
        assert!(!gate.try_start(delivery_id).await);

        gate.finish(delivery_id).await;
        assert!(gate.try_start(delivery_id).await);
    }

    #[tokio::test]
    #[ignore = "requires disposable JetStream at NATS_TEST_URL"]
    async fn subscriber_replays_pending_assignment_from_durable_inbox() {
        let client = test_nats::connect().await;
        let result_prefix = test_result_subject_prefix();
        let result_stream_name = test_results_stream_name(&result_prefix);
        ensure_live_streams(client.clone(), &result_stream_name, &result_prefix).await;

        let agent_id = Uuid::now_v7();
        let tmp = tempfile::tempdir().unwrap();
        let wal_path = tmp.path().to_str().unwrap().to_string();
        let inbox = AssignmentInbox::new(Some(&wal_path));
        let mut assignment = sample_assignment();
        assignment.agent_id = agent_id;
        let delivery_id = assignment.delivery_id.expect("delivery_id");

        assert_eq!(inbox.accept(&assignment).await.unwrap(), AssignmentInboxState::Accepted);

        let mut result_sub =
            client.subscribe(result_subject_for(&result_prefix, agent_id)).await.expect("subscribe results");
        tokio::time::sleep(Duration::from_millis(100)).await;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let subscriber = OrchestrationSubscriber::new(
            client.clone(),
            agent_id.to_string(),
            TEST_HMAC,
            "fake-cli".to_string(),
            None,
            Some(&wal_path),
            RuntimeKind::Container,
        )
        .with_result_subject_prefix(&result_prefix);
        let handle = tokio::spawn(async move { subscriber.run(shutdown_rx).await });

        let result = next_result(&mut result_sub, Duration::from_secs(3)).await.expect("pending assignment result");
        assert_eq!(result.delivery_id, Some(delivery_id));
        assert_eq!(result.task_id, assignment.task_id);
        match result.outcome {
            TaskOutcome::Failed { stderr, exit_code } => {
                assert!(stderr.contains("unsupported cli_tool"), "stderr = {stderr}");
                assert!(exit_code.is_none());
            }
            TaskOutcome::Completed { stdout } => panic!("expected fake-cli failure, stdout = {stdout}"),
        }
        wait_until_completed(&inbox, delivery_id).await;

        stop_live_subscriber(client.clone(), agent_id, shutdown_tx, handle).await;
        cleanup_test_results_stream(client, &result_stream_name).await;
    }

    #[tokio::test]
    #[ignore = "requires disposable JetStream at NATS_TEST_URL"]
    async fn subscriber_replays_persisted_result_without_rerunning_cli() {
        let client = test_nats::connect().await;
        let result_prefix = test_result_subject_prefix();
        let result_stream_name = test_results_stream_name(&result_prefix);
        ensure_live_streams(client.clone(), &result_stream_name, &result_prefix).await;

        let agent_id = Uuid::now_v7();
        let tmp = tempfile::tempdir().unwrap();
        let wal_path = tmp.path().to_str().unwrap().to_string();
        let inbox = AssignmentInbox::new(Some(&wal_path));
        let mut assignment = sample_assignment();
        assignment.agent_id = agent_id;
        let delivery_id = assignment.delivery_id.expect("delivery_id");
        let result = completed_result_for(&assignment, "cached result from local outbox");

        inbox.accept(&assignment).await.unwrap();
        inbox.store_result(&result).await.unwrap();

        let mut result_sub =
            client.subscribe(result_subject_for(&result_prefix, agent_id)).await.expect("subscribe results");
        tokio::time::sleep(Duration::from_millis(100)).await;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let subscriber = OrchestrationSubscriber::new(
            client.clone(),
            agent_id.to_string(),
            TEST_HMAC,
            "fake-cli".to_string(),
            None,
            Some(&wal_path),
            RuntimeKind::Container,
        )
        .with_result_subject_prefix(&result_prefix);
        let handle = tokio::spawn(async move { subscriber.run(shutdown_rx).await });

        let published =
            next_result(&mut result_sub, Duration::from_secs(3)).await.expect("persisted result should be replayed");
        assert_eq!(published.delivery_id, Some(delivery_id));
        match published.outcome {
            TaskOutcome::Completed { stdout } => assert_eq!(stdout, "cached result from local outbox"),
            TaskOutcome::Failed { stderr, .. } => panic!("result replay reran fake CLI: {stderr}"),
        }
        wait_until_completed(&inbox, delivery_id).await;

        stop_live_subscriber(client.clone(), agent_id, shutdown_tx, handle).await;
        cleanup_test_results_stream(client, &result_stream_name).await;
    }

    #[tokio::test]
    #[ignore = "requires disposable JetStream at NATS_TEST_URL"]
    async fn completed_assignment_duplicate_is_not_executed_again() {
        let client = test_nats::connect().await;
        let result_prefix = test_result_subject_prefix();
        let result_stream_name = test_results_stream_name(&result_prefix);
        ensure_live_streams(client.clone(), &result_stream_name, &result_prefix).await;

        let agent_id = Uuid::now_v7();
        let tmp = tempfile::tempdir().unwrap();
        let wal_path = tmp.path().to_str().unwrap().to_string();
        let inbox = AssignmentInbox::new(Some(&wal_path));
        let mut assignment = sample_assignment();
        assignment.agent_id = agent_id;
        let delivery_id = assignment.delivery_id.expect("delivery_id");

        inbox.accept(&assignment).await.unwrap();
        inbox.mark_completed(delivery_id).await.unwrap();

        let mut result_sub =
            client.subscribe(result_subject_for(&result_prefix, agent_id)).await.expect("subscribe results");
        tokio::time::sleep(Duration::from_millis(100)).await;

        let handler = AssignmentHandler {
            client,
            agent_id: agent_id.to_string(),
            hmac_key: TEST_HMAC.as_bytes().to_vec(),
            cli_tool: "fake-cli".to_string(),
            cli_model: None,
            inbox,
            execution_gate: AssignmentExecutionGate::default(),
            result_subject_prefix: result_prefix,
            container_generation_fingerprint: Some(container_generation_fingerprint(TEST_HMAC.as_bytes())),
        };

        let envelope = SignedEnvelope::sign(
            TEST_HMAC.as_bytes(),
            &assignment.agent_id.to_string(),
            Utc::now().timestamp(),
            &assignment,
        )
        .unwrap();
        let action = handler.dispatch(serde_json::to_vec(&envelope).unwrap()).await;
        assert_eq!(action, DispatchAction::Ack);
        assert!(
            next_result(&mut result_sub, Duration::from_millis(700)).await.is_none(),
            "completed duplicate delivery must not publish a second result"
        );
        cleanup_test_results_stream(handler.client.clone(), &result_stream_name).await;
    }
}
