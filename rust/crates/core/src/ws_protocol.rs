//! Unified serde model for the platform → browser WebSocket frames (MS-3 PR-B/PR-D).
//!
//! The WS gateway (`api` `gateway/ws.rs`) forwards frames to the browser three
//! ways: NATS pass-through of upstream-serialized bytes, direct-to-socket writes,
//! and out-of-band `{ok,error}` control frames. Historically each producer
//! hand-rolled its frame with a `serde_json::json!` literal or an ad-hoc struct,
//! so the wire contract lived in scattered string literals with no single source
//! of truth and no compiler check that a rename stayed in sync with the browser
//! dispatch (`shared/types/protocol.ts`) or the golden fixtures.
//!
//! [`ServerMessage`] is internally tagged on `type` — the discriminator the
//! browser dispatch switches on. Most frames carry their detail under a single
//! `payload` field; the `event` frame is FLAT (its four fields sit beside `type`),
//! which is exactly why internal tagging is used rather than adjacent
//! `content = "payload"` tagging. The golden fixtures under
//! `tests/fixtures/ws-protocol/` are round-tripped through this enum by
//! [`tests::server_message_roundtrips_every_fixture`], which is what makes the
//! `scripts/check-protocol-contract.mjs` drift gate authoritative: the enum
//! variants are the compiler-guaranteed source of truth for these `type` tags.
//!
//! Scope note (MS-3 phasing): PR-E reconciled the two divergent
//! `orchestration:task_update` producers onto one adapter
//! (`jobs::orchestration_realtime::task_summary`) and folded
//! `orchestration:task_update` + `orchestration:participant_update` into this
//! enum. #1366 folded in the frames that used to be hand-built `json!` relayed
//! over NATS (credential status, context candidate, workflow status/node status,
//! review escalation) — the enum owns EVERY live server frame.
//!
//! Byte note: internal tagging emits `type` first, then fields in declaration
//! order; some legacy `json!` producers emitted `payload` first (a
//! `serde_json::Value` object sorts keys). That difference is purely cosmetic —
//! every consumer (`JSON.parse` in the browser, the gateway's verbatim relay,
//! `serde_json::Value` equality in the round-trip test) is key-order-insensitive —
//! so the round-trip assertion uses `to_value == fixture` rather than a byte compare.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Version of the platform → browser WebSocket protocol (the `ServerMessage` /
/// client `terminal_*` contract). Bump on any breaking wire change; the drift
/// gate asserts this stays equal to `PROTOCOL_VERSION` in
/// `shared/types/protocol.ts`, and `/me` surfaces it as `protocolVersion` so a
/// browser can detect a server it no longer speaks.
pub const PROTOCOL_VERSION: u32 = 2;

/// A platform → browser WebSocket frame, internally tagged on `type`. Each
/// variant's serde rename is the exact `type` discriminator on the wire and in
/// `shared/types/protocol.ts`.
// large_enum_variant: `TaskSummary` makes OrchestrationTaskUpdate ~600B, but
// frames are transient (built → serialized → dropped, never collected), so
// boxing would only add producer noise.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ServerMessage {
    /// A relayed agent activity event — the most-trafficked frame. FLAT on the
    /// wire: `eventType`/`eventData`/`agentId`/`orgId` sit beside `type`, with no
    /// `payload` wrapper. `event_data` is the normalized event object
    /// (`normalize_event_data` in `jobs::event_consumer` guarantees injected
    /// `type`/`orgId`/`sessionId`/`timestamp`/`id` fields). `agent_id` carries the
    /// CLI session id when known, else the agent UUID.
    #[serde(rename = "event")]
    Event {
        #[serde(rename = "eventType")]
        event_type: String,
        #[serde(rename = "eventData")]
        event_data: Value,
        #[serde(rename = "agentId")]
        agent_id: String,
        #[serde(rename = "orgId")]
        org_id: String,
    },
    /// Invalidates the browser's cached turn projection for an agent after a
    /// persisted event lands. Producer: `jobs::event_consumer`, published right
    /// after the `event` frame for persistable events.
    #[serde(rename = "turn_invalidate")]
    TurnInvalidate { payload: TurnInvalidatePayload },
    /// Admin-only CLI agent-image auto-updater toast, delivered on the global
    /// `broadcast.admin.cli_image` subject. Producer: `jobs::cli_image_updater`.
    #[serde(rename = "cli_image.updated")]
    CliImageUpdated { payload: CliImageUpdatedPayload },
    /// Project git-clone status transition. Producer: `api` `domain::project_clone`.
    #[serde(rename = "project_clone:status_update")]
    ProjectCloneStatusUpdate { payload: ProjectCloneStatusPayload },
    /// A chunk of terminal output for an attached agent container. Producer:
    /// `api` `domain::gateway`, written straight to the socket.
    #[serde(rename = "terminal_output")]
    TerminalOutput { payload: TerminalOutputPayload },
    /// A terminal attach/input failure for an agent container. Producer: `api`
    /// `domain::gateway`, written straight to the socket.
    #[serde(rename = "terminal_error")]
    TerminalError { payload: TerminalErrorPayload },
    /// A kanban task changed (created/assigned/completed/…). Producers:
    /// `api` `domain::orchestration::task_update_broadcast_payload` and
    /// `jobs::orchestration_realtime::publish_task_update` — both build the
    /// `task` through the same `jobs` row adapter since PR-E.
    #[serde(rename = "orchestration:task_update")]
    OrchestrationTaskUpdate { payload: OrchestrationTaskUpdatePayload },
    /// A participant's liveness/claim status changed. Producer:
    /// `jobs::participant_liveness::publish_participant_update`.
    #[serde(rename = "orchestration:participant_update")]
    OrchestrationParticipantUpdate { payload: OrchestrationParticipantUpdatePayload },
    /// A member's CLI credential was revoked. Producer:
    /// `api` `domain::cli_auth_proxy::RevokedCliCredential::status_update_frame`,
    /// published on the owner's user subject in each of the owner's organizations.
    #[serde(rename = "credential:status_update")]
    CredentialStatusUpdate { payload: CredentialStatusPayload },
    /// A context candidate was proposed. FLAT on the wire like `event`. Producer:
    /// `api` `domain::context::ContextCandidateBroadcast`, published on the
    /// candidate workspace's subject (`broadcast.{org}.scope.workspace.{id}`).
    #[serde(rename = "context_candidate.created")]
    ContextCandidateCreated(ContextCandidateFrame),
    /// A context candidate was approved (same producer and subject rule).
    #[serde(rename = "context_candidate.approved")]
    ContextCandidateApproved(ContextCandidateFrame),
    /// A context candidate was rejected (same producer and subject rule).
    #[serde(rename = "context_candidate.rejected")]
    ContextCandidateRejected(ContextCandidateFrame),
    /// A workflow reached a final status. Producer: the orchestrator's
    /// `WorkflowActivities::emit_workflow_status`, relayed on `broadcast.{org}`.
    #[serde(rename = "workflow:status")]
    WorkflowStatus {
        #[serde(rename = "orgId")]
        org_id: String,
        payload: WorkflowStatusPayload,
    },
    /// A workflow node changed status. Producer: the orchestrator's
    /// `WorkflowActivities::emit_node_status`, relayed on `broadcast.{org}`.
    #[serde(rename = "workflow:node_status")]
    WorkflowNodeStatus {
        #[serde(rename = "orgId")]
        org_id: String,
        payload: WorkflowNodeStatusPayload,
    },
    /// A review passed its deadline. Producer: the orchestrator's
    /// `review_escalation_reaper`, relayed on `broadcast.{org}`.
    #[serde(rename = "review.escalated")]
    ReviewEscalated {
        #[serde(rename = "orgId")]
        org_id: String,
        payload: ReviewEscalatedPayload,
    },
}

impl ServerMessage {
    /// Serialize to the exact JSON string the gateway forwards to the browser.
    /// Serializing a fixed-shape struct is infallible in practice; the `Result`
    /// is surfaced so callers keep their existing error path rather than panic.
    pub fn to_frame_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Serialize to a `serde_json::Value` for producers that build a `Value`
    /// (e.g. the project-clone worker, which later `to_vec`s it).
    pub fn to_frame_value(&self) -> Result<Value, serde_json::Error> {
        serde_json::to_value(self)
    }
}

/// Payload of [`ServerMessage::TurnInvalidate`]. `agent_id` is a string (the
/// agent UUID rendered as text) and `timestamp` is unix milliseconds — both
/// mirror the legacy `TurnInvalidateMessage` wire shape exactly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnInvalidatePayload {
    #[serde(rename = "agentId")]
    pub agent_id: String,
    pub timestamp: i64,
}

/// Payload of [`ServerMessage::CliImageUpdated`]. `Option` fields serialize as
/// `null` (not omitted) to match the legacy `json!` producer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CliImageUpdatedPayload {
    pub tool: String,
    pub state: String,
    #[serde(rename = "localDigest")]
    pub local_digest: Option<String>,
    #[serde(rename = "remoteDigest")]
    pub remote_digest: Option<String>,
    #[serde(rename = "localVersion")]
    pub local_version: Option<String>,
    #[serde(rename = "remoteVersion")]
    pub remote_version: Option<String>,
    #[serde(rename = "lastError")]
    pub last_error: Option<String>,
    #[serde(rename = "eventId")]
    pub event_id: String,
    pub unix: i64,
}

/// Payload of [`ServerMessage::ProjectCloneStatusUpdate`]. `details` is an opaque
/// snake_case audit object passed through verbatim from the clone worker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectCloneStatusPayload {
    pub action: String,
    #[serde(rename = "eventId")]
    pub event_id: Uuid,
    #[serde(rename = "projectId")]
    pub project_id: Uuid,
    #[serde(rename = "cloneStatus")]
    pub clone_status: String,
    pub details: Value,
}

/// Payload of [`ServerMessage::TerminalOutput`]. `data` is standard-alphabet
/// base64 (with `=` padding) of the raw PTY bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalOutputPayload {
    #[serde(rename = "agentId")]
    pub agent_id: Uuid,
    pub data: String,
}

/// Payload of [`ServerMessage::TerminalError`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalErrorPayload {
    #[serde(rename = "agentId")]
    pub agent_id: Uuid,
    pub message: String,
}

/// Payload of [`ServerMessage::OrchestrationTaskUpdate`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrchestrationTaskUpdatePayload {
    pub action: String,
    #[serde(rename = "eventId")]
    pub event_id: Uuid,
    pub task: TaskSummary,
}

/// Payload of [`ServerMessage::OrchestrationParticipantUpdate`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrchestrationParticipantUpdatePayload {
    pub action: String,
    #[serde(rename = "eventId")]
    pub event_id: Uuid,
    pub participant: OrchestrationParticipantBrief,
}

/// The participant snapshot inside [`OrchestrationParticipantUpdatePayload`].
/// `status` is the WS vocabulary (`online`/`busy`/`offline`), NOT the
/// `participants.status` column vocabulary (`available` maps to `online`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrchestrationParticipantBrief {
    pub id: Uuid,
    #[serde(rename = "agentId")]
    pub agent_id: Uuid,
    pub name: String,
    pub status: String,
}

/// Kanban task projection for `orchestration:task_update` frames and the REST
/// task endpoints. Mirrors `TaskSummary` in `shared/types/agent.ts`. Timestamps
/// are RFC3339 strings (the row → projection adapters format them; keeping
/// them as strings keeps this crate's wire model chrono-free).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskSummary {
    pub id: Uuid,
    #[serde(rename = "groupId")]
    pub group_id: Option<Uuid>,
    pub state: String,
    pub method: String,
    pub params: TaskParams,
    pub priority: String,
    pub progress: i16,
    #[serde(rename = "createdBy")]
    pub created_by: Uuid,
    #[serde(rename = "assignedTo", skip_serializing_if = "Option::is_none")]
    pub assigned_to: Option<Uuid>,
    #[serde(rename = "assignedAgentName", skip_serializing_if = "Option::is_none")]
    pub assigned_agent_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(rename = "blockedReason", skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(rename = "blockedHint", skip_serializing_if = "Option::is_none")]
    pub blocked_hint: Option<String>,
    #[serde(rename = "blockedMetadata", skip_serializing_if = "Option::is_none")]
    pub blocked_metadata: Option<Value>,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
    /// Database-owned monotonic revision used to reject stale REST/WS snapshots.
    #[serde(rename = "rowVersion", default, skip_serializing_if = "Option::is_none")]
    pub row_version: Option<i64>,
    #[serde(rename = "completedAt", skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    /// True when this is a self-fix task (drives the in-platform PR Review tab).
    #[serde(rename = "selfFix")]
    pub self_fix: bool,
    #[serde(rename = "prNumber", skip_serializing_if = "Option::is_none")]
    pub pr_number: Option<i32>,
    #[serde(rename = "prUrl", skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
    #[serde(rename = "prHeadSha", skip_serializing_if = "Option::is_none")]
    pub pr_head_sha: Option<String>,
    #[serde(rename = "reviewStatus", skip_serializing_if = "Option::is_none")]
    pub review_status: Option<String>,
    #[serde(rename = "contextCounts")]
    pub context_counts: TaskContextCounts,
    /// Current attempt number (1-based; incremented on each retry).
    pub attempt: i32,
    #[serde(rename = "leaseExpiresAt", skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<String>,
    /// Queued-time dispatch prediction for a waiting task (`state == "queued"`).
    /// Absent for terminal/working/backlog/blocked tasks. Mirrors
    /// `TaskWaitEstimate` in `shared/types/...` and the API client type.
    #[serde(rename = "waitEstimate", skip_serializing_if = "Option::is_none")]
    pub wait_estimate: Option<TaskWaitEstimate>,
}

/// Prediction that a waiting task's agent will start it, in dispatch order.
/// `typicalSeconds == 0` means the org has no completed-task history yet, and
/// the estimate is a declared rough guess.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskWaitEstimate {
    /// 1-based position in the effective queue (same agent, else shared pool).
    pub position: u32,
    /// Median duration of recently completed tasks in this org, seconds.
    #[serde(rename = "typicalSeconds")]
    pub typical_seconds: u32,
    /// Predicted seconds until the agent starts this task.
    #[serde(rename = "estimatedSeconds")]
    pub estimated_seconds: u32,
}

/// Applied context-injection counts on a [`TaskSummary`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskContextCounts {
    #[serde(rename = "appliedMemories")]
    pub applied_memories: i64,
    #[serde(rename = "appliedSkills")]
    pub applied_skills: i64,
    pub total: i64,
}

impl TaskContextCounts {
    pub fn new(applied_memories: i64, applied_skills: i64) -> Self {
        Self { applied_memories, applied_skills, total: applied_memories + applied_skills }
    }
}

/// Payload of [`ServerMessage::CredentialStatusUpdate`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CredentialStatusPayload {
    pub action: String,
    #[serde(rename = "eventId")]
    pub event_id: Uuid,
    pub credential: CredentialStatus,
}

/// The credential snapshot inside [`CredentialStatusPayload`]. `revoked_at` is
/// RFC3339 text, formatted by the producer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CredentialStatus {
    #[serde(rename = "ownerUserId")]
    pub owner_user_id: Uuid,
    #[serde(rename = "cliTool")]
    pub cli_tool: String,
    pub status: String,
    pub reason: String,
    #[serde(rename = "revokedAt")]
    pub revoked_at: String,
}

/// Body of the three `context_candidate.*` frames: a queue-change signal for
/// every reader of the candidate's workspace, so it carries only fields that
/// queue already shows them. `timestamp` is the candidate's RFC3339 `updated_at`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextCandidateFrame {
    #[serde(rename = "candidateId")]
    pub candidate_id: Uuid,
    #[serde(rename = "itemKind")]
    pub item_kind: String,
    pub state: String,
    pub timestamp: String,
}

/// Payload of [`ServerMessage::WorkflowStatus`]. `status` is the orchestrator's
/// snake_case `WorkflowStatus`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowStatusPayload {
    #[serde(rename = "workflowId")]
    pub workflow_id: String,
    pub status: String,
}

/// Payload of [`ServerMessage::WorkflowNodeStatus`]. `workflow_id` names the
/// workflow the node belongs to, so the browser groups nodes by workflow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowNodeStatusPayload {
    #[serde(rename = "workflowId")]
    pub workflow_id: String,
    #[serde(rename = "nodeId")]
    pub node_id: String,
    #[serde(rename = "nodeName")]
    pub node_name: String,
    pub status: String,
    pub detail: Option<String>,
}

/// Payload of [`ServerMessage::ReviewEscalated`]. `due_at` is RFC3339 text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewEscalatedPayload {
    #[serde(rename = "reviewId")]
    pub review_id: Uuid,
    #[serde(rename = "taskId")]
    pub task_id: Uuid,
    #[serde(rename = "dueAt")]
    pub due_at: Option<String>,
    #[serde(rename = "overdueSecs")]
    pub overdue_secs: Option<i64>,
}

/// `params.task` + `params.message` shape the legacy/A2A clients send.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskParams {
    pub task: String,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each golden fixture must be a lossless round-trip through `ServerMessage`:
    /// deserialize the pinned wire shape into the enum, re-serialize, and assert
    /// structural equality with the fixture. This is the authoritative proof that
    /// the enum reproduces every pinned frame — the JS drift gate
    /// (`scripts/check-protocol-contract.mjs`) relies on it. `Value` equality is
    /// key-order-insensitive, so it tolerates cosmetic key-ordering shifts (see
    /// the module byte note).
    #[test]
    fn server_message_roundtrips_every_fixture() {
        // Paths are relative to THIS source file: src → core → crates → rust → repo root.
        let fixtures: [(&str, &str); 15] = [
            ("event", include_str!("../../../../tests/fixtures/ws-protocol/event.json")),
            ("turn_invalidate", include_str!("../../../../tests/fixtures/ws-protocol/turn_invalidate.json")),
            ("cli_image.updated", include_str!("../../../../tests/fixtures/ws-protocol/cli_image.updated.json")),
            (
                "project_clone:status_update",
                include_str!("../../../../tests/fixtures/ws-protocol/project_clone_status_update.json"),
            ),
            ("terminal_output", include_str!("../../../../tests/fixtures/ws-protocol/terminal_output.json")),
            ("terminal_error", include_str!("../../../../tests/fixtures/ws-protocol/terminal_error.json")),
            (
                "orchestration:task_update",
                include_str!("../../../../tests/fixtures/ws-protocol/orchestration_task_update.json"),
            ),
            (
                "orchestration:participant_update",
                include_str!("../../../../tests/fixtures/ws-protocol/orchestration_participant_update.json"),
            ),
            (
                "credential:status_update",
                include_str!("../../../../tests/fixtures/ws-protocol/credential_status_update.json"),
            ),
            (
                "context_candidate.created",
                include_str!("../../../../tests/fixtures/ws-protocol/context_candidate.created.json"),
            ),
            (
                "context_candidate.approved",
                include_str!("../../../../tests/fixtures/ws-protocol/context_candidate.approved.json"),
            ),
            (
                "context_candidate.rejected",
                include_str!("../../../../tests/fixtures/ws-protocol/context_candidate.rejected.json"),
            ),
            ("workflow:status", include_str!("../../../../tests/fixtures/ws-protocol/workflow_status.json")),
            ("workflow:node_status", include_str!("../../../../tests/fixtures/ws-protocol/workflow_node_status.json")),
            ("review.escalated", include_str!("../../../../tests/fixtures/ws-protocol/review.escalated.json")),
        ];

        for (tag, raw) in fixtures {
            let fixture: Value =
                serde_json::from_str(raw).unwrap_or_else(|e| panic!("{tag}: fixture is not valid JSON: {e}"));
            let msg: ServerMessage = serde_json::from_value(fixture.clone())
                .unwrap_or_else(|e| panic!("{tag}: fixture does not deserialize into ServerMessage: {e}"));
            let reserialized =
                serde_json::to_value(&msg).unwrap_or_else(|e| panic!("{tag}: ServerMessage does not serialize: {e}"));
            assert_eq!(
                reserialized, fixture,
                "{tag}: ServerMessage round-trip is not structurally identical to the golden fixture"
            );
            // The re-serialized frame must carry the tag as its `type` (the browser switches on it).
            assert_eq!(
                reserialized.get("type").and_then(Value::as_str),
                Some(tag),
                "{tag}: serialized frame has the wrong `type` discriminator"
            );
        }
    }

    #[test]
    fn task_update_accepts_legacy_frames_and_emits_known_row_versions() {
        let raw = include_str!("../../../../tests/fixtures/ws-protocol/orchestration_task_update.json");
        let mut message: ServerMessage = serde_json::from_str(raw).unwrap();
        let ServerMessage::OrchestrationTaskUpdate { payload } = &mut message else {
            panic!("task fixture must deserialize as a task update");
        };
        assert_eq!(payload.task.row_version, None);
        payload.task.row_version = Some(7);
        let encoded = serde_json::to_value(message).unwrap();
        assert_eq!(encoded["payload"]["task"]["rowVersion"], 7);
    }
}
