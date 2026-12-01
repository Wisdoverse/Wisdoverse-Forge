//! Wisdoverse Forge Jobs — PostgreSQL-backed job queue using `FOR UPDATE SKIP LOCKED`.
//!
//! Provides a reliable, transactional job queue for background task processing
//! including cleanup, email, webhook delivery, and scheduled cron jobs.
//!
//! # Architecture
//!
//! - **Queue operations** (`queue` module): enqueue, dequeue, complete, fail, stale lock release
//! - **Worker** (`worker` module): background loop with a 1s polling interval (no notify-driven wake-up)
//!
//! # Concurrency Model
//!
//! Multiple workers can safely process jobs from the same queue. The `FOR UPDATE SKIP LOCKED`
//! pattern ensures each job is claimed by exactly one worker without blocking other workers.
//!
//! # Retry Strategy
//!
//! Failed jobs are retried with exponential backoff (2^attempts seconds). After `max_attempts`
//! failures, the job moves to `dead` status for manual inspection.
//!
//! # Required Migration
//!
//! The `job_queue` table is created by the `001_init.sql` migration in `agentforge-db`.
//! A partial unique index for `unique_key` deduplication should be added:
//!
//! ```sql
//! CREATE UNIQUE INDEX idx_job_queue_unique_key
//!     ON job_queue(unique_key) WHERE unique_key IS NOT NULL;
//! ```

pub mod auth_lookup;
pub mod blocked_task_reaper;
pub mod cli_image_updater;
pub mod credential_consumer;
pub mod dead_events;
pub mod dependency_reconcile;
pub mod event_consumer;
pub mod orchestration_metrics;
pub mod orchestration_outbox_publisher;
pub mod orchestration_realtime;
pub mod orchestration_result_consumer;
pub mod participant_liveness;
pub mod presence_store;
pub mod queue;
pub mod replay_window;
pub mod self_fix_review_reaper;
pub mod stale_job_lock_reaper;
pub mod task_images_cleanup;
pub mod worker;

pub use auth_lookup::{AgentNatsIdentity, NatsConnectPasswordLookup, SqlxNatsConnectPasswordLookup};
pub use cli_image_updater::{
    CLAUDE_NPM_PACKAGE, CLAUDE_OVERLAY_DOCKERFILE, CLAUDE_VERSION_LABEL, ClaudeBuildContext, ClaudeBuildSlot,
    CliImagePruneSummary, CliImageUpdateStatus, CliImageUpdater, CliToolImageState,
    DEFAULT_INTERVAL as CLI_IMAGE_UPDATE_DEFAULT_INTERVAL, DEFAULT_NPM_REGISTRY, UPDATE_MODE_LOCAL_BUILD,
    UPDATE_MODE_REGISTRY, build_claude_overlay, configured_image_tag, configured_registry, effective_interval_secs,
    execute_claude_build, fetch_claude_latest_version, pollable_tool_names, reported_tool_names, update_mode_for,
};
pub use credential_consumer::{
    AgentOwner, AgentOwnerLookup, CredentialStreamWorker, CredentialWriter, HandleError as CredentialHandleError,
    SqlxAgentOwnerLookup, SqlxHmacSecretLookup as SqlxCredentialHmacSecretLookup, credentials_filter,
};
pub use dead_events::{
    DEAD_EVENT_PAYLOAD_MAX_BYTES, DeadEvent, DeadEventRecorder, SqlxDeadEventRecorder, payload_excerpt,
};
pub use dependency_reconcile::{
    DEFAULT_INTERVAL as DEPENDENCY_RECONCILE_DEFAULT_INTERVAL, DependencyReconcileWorker, RELEASE_TASK_DEPENDENTS_SQL,
    release_task_dependents_in_tx,
};
pub use event_consumer::{
    AgentDirectory, AgentTarget, BroadcastBus, EVENTS_FILTER, EVENTS_STREAM, EventConsumer, EventStore,
    EventStreamWorker, PersistedEvent, SignedEventEnvelope, SignedEventPayload,
};
pub use orchestration_metrics::{
    DEFAULT_CONTROL_PLANE_METRICS_INTERVAL, OrchestrationControlPlaneSnapshot, OrchestrationMetricsWorker,
    collect_control_plane_snapshot,
};
pub use orchestration_outbox_publisher::{
    OrchestrationOutboxPublisher, commit_assignment_outbox, insert_assignment_outbox_in_tx, relay_next_clone_outbox,
};
pub use orchestration_result_consumer::{
    HandleError as OrchestrationResultHandleError, HmacSecretLookup, ORCHESTRATION_RESULTS_DURABLE,
    ORCHESTRATION_RESULTS_STREAM, OrchestrationResultConsumerConfig, OrchestrationResultWorker, ParticipantLookup,
    SqlxHmacSecretLookup, SqlxParticipantLookup, SqlxTaskWriter, TaskWriter, handle_message,
    handle_message_with_subject_prefix, results_filter, results_filter_for,
};
pub use participant_liveness::{
    DEFAULT_STALE_AFTER as PARTICIPANT_DEFAULT_STALE_AFTER,
    DEFAULT_STALE_SWEEP_INTERVAL as PARTICIPANT_DEFAULT_STALE_SWEEP_INTERVAL, ExpiredLeaseOutcome,
    ParticipantLivenessWorker, apply_heartbeat as apply_participant_heartbeat, expire_working_leases,
    handle_heartbeat as handle_participant_heartbeat, mark_stale_offline as mark_stale_participants_offline,
    parse_heartbeat_agent_id, reconcile_orphaned_busy as reconcile_orphaned_busy_participants,
    reconcile_orphaned_busy_rows as reconcile_orphaned_busy_participant_rows,
    sweep_offline as sweep_participants_offline,
};
pub use presence_store::{PresenceBackend, RedisRecord};
pub use queue::{JobEntry, complete, dequeue, enqueue, enqueue_in_tx, fail, release_stale_locks};
pub use self_fix_review_reaper::{
    DEFAULT_INTERVAL as SELF_FIX_REVIEW_REAPER_DEFAULT_INTERVAL, SelfFixReviewReaperWorker,
};
pub use stale_job_lock_reaper::StaleJobLockReaperWorker;
pub use task_images_cleanup::TaskImagesCleanupWorker;
pub use worker::Worker;

/// Crate version for health checks and diagnostics.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn register_metrics() {
    blocked_task_reaper::register_metrics();
    cli_image_updater::register_metrics();
    credential_consumer::register_metrics();
    dead_events::register_metrics();
    dependency_reconcile::register_metrics();
    event_consumer::register_metrics();
    orchestration_metrics::register_metrics();
    orchestration_outbox_publisher::register_metrics();
    orchestration_result_consumer::register_metrics();
    participant_liveness::register_metrics();
    presence_store::register_metrics();
    self_fix_review_reaper::register_metrics();
    stale_job_lock_reaper::register_metrics();
    task_images_cleanup::register_metrics();
}
