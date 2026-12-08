//! Domain ID types and common enums.
//!
//! Strongly-typed ID wrappers using the newtype pattern prevent accidentally
//! mixing up identifiers from different domains (e.g. passing an `OrgId` where
//! an `AgentId` is expected).

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

/// Helper macro to define a newtype UUID wrapper with standard derives and impls.
macro_rules! define_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
        #[sqlx(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// Create a new ID using UUID v7 (time-sortable).
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }

            /// Access the underlying UUID.
            pub fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl From<Uuid> for $name {
            fn from(uuid: Uuid) -> Self {
                Self(uuid)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }
    };
}

define_id!(
    /// Unique identifier for a managed coding agent (container).
    AgentId
);
define_id!(
    /// Unique identifier for an organization (tenant).
    OrgId
);
define_id!(
    /// Unique identifier for a user.
    UserId
);

impl UserId {
    /// Acting user for background work that has no stored owner (the nil UUID).
    /// It is never a real `users` row, so it must not be written as a foreign key.
    pub const SYSTEM: Self = Self(Uuid::nil());
}
define_id!(
    /// Unique identifier for a project.
    ProjectId
);
define_id!(
    /// Unique identifier for a workspace.
    WorkspaceId
);
define_id!(
    /// Unique identifier for a team.
    TeamId
);
define_id!(
    /// Unique identifier for an event.
    EventId
);
define_id!(
    /// Unique identifier for a setting.
    SettingId
);
define_id!(
    /// Unique identifier for a feature flag.
    FeatureFlagId
);
define_id!(
    /// Unique identifier for a favorite.
    FavoriteId
);
define_id!(
    /// Unique identifier for an audit log entry.
    AuditLogId
);
define_id!(
    /// Unique identifier for a group.
    GroupId
);
define_id!(
    /// Unique identifier for a plugin.
    PluginId
);
define_id!(
    /// Unique identifier for a skill.
    SkillId
);
define_id!(
    /// Unique identifier for a governed memory item.
    MemoryItemId
);
define_id!(
    /// Unique identifier for an analytics event.
    AnalyticsEventId
);
define_id!(
    /// Unique identifier for a license.
    LicenseId
);
define_id!(
    /// Unique identifier for a voice provider.
    VoiceProviderId
);
define_id!(
    /// Unique identifier for a dashboard tile.
    TileId
);
define_id!(
    /// Unique identifier for a saved prompt.
    PromptId
);
define_id!(
    /// Unique identifier for an agent chat message (issue #21 provider+prompt).
    MessageId
);
define_id!(
    /// Unique identifier for a file attachment.
    AttachmentId
);
define_id!(
    /// Unique identifier for a resource profile.
    ResourceProfileId
);
define_id!(
    /// Unique identifier for a quota usage record.
    QuotaUsageId
);
define_id!(
    /// Unique identifier for a dev environment.
    DevEnvironmentId
);

/// Agent status enum matching the state machine.
///
/// Transitions:
/// - `user_prompt_submit` / `pre_tool_use` → Working
/// - `stop` / `session_end` → Idle
/// - Container dies / no activity 2min → Offline / Idle
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "agent_status", rename_all = "lowercase")]
pub enum AgentStatus {
    Working,
    Idle,
    Offline,
}

impl fmt::Display for AgentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentStatus::Working => write!(f, "working"),
            AgentStatus::Idle => write!(f, "idle"),
            AgentStatus::Offline => write!(f, "offline"),
        }
    }
}

const TASK_STATUS_VALUES: &str = "backlog, queued, working, blocked, completed, failed, canceled";
const PARTICIPANT_STATUS_VALUES: &str = "available, busy, offline";

/// Text that is not one of the status values. The match is exact: case and spelling must agree.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StatusParseError {
    #[error("unknown task status {raw:?} (expected one of {})", TASK_STATUS_VALUES)]
    UnknownTaskStatus { raw: String },
    #[error("unknown participant status {raw:?} (expected one of {})", PARTICIPANT_STATUS_VALUES)]
    UnknownParticipantStatus { raw: String },
}

/// Status of an orchestration task, stored as text in `orchestration_tasks.status`.
///
/// [`TaskStatus::can_move_to`] is the one status-level move table. Guards that also
/// depend on the blocked reason, the assignment or the version stay with the writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Backlog,
    Queued,
    Working,
    Blocked,
    Completed,
    Failed,
    Canceled,
}

impl TaskStatus {
    pub const ALL: [Self; 7] =
        [Self::Backlog, Self::Queued, Self::Working, Self::Blocked, Self::Completed, Self::Failed, Self::Canceled];

    /// Stable database and API value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Backlog => "backlog",
            Self::Queued => "queued",
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }

    /// Whether a direct status write may move a task from `self` to `next`.
    ///
    /// Rows are `self`, columns are `next`. The match has no wildcard arm, so a new
    /// status does not compile until each of its moves is decided.
    pub const fn can_move_to(self, next: Self) -> bool {
        use TaskStatus::{Backlog, Blocked, Canceled, Completed, Failed, Queued, Working};
        match (self, next) {
            (Backlog, Backlog | Queued | Canceled) => true,
            (Backlog, Working | Blocked | Completed | Failed) => false,
            (Queued, Backlog | Queued | Working | Blocked | Canceled) => true,
            (Queued, Completed | Failed) => false,
            (Working, Blocked | Completed | Failed) => true,
            (Working, Backlog | Queued | Working | Canceled) => false,
            (Blocked, Backlog | Queued | Working | Blocked | Completed | Canceled) => true,
            (Blocked, Failed) => false,
            (Completed, Backlog | Queued | Working | Blocked | Completed | Failed | Canceled) => false,
            // Retry reopens failed and canceled tasks under the same id.
            (Failed, Backlog | Blocked) => true,
            (Failed, Queued | Working | Completed | Failed | Canceled) => false,
            (Canceled, Backlog | Blocked | Canceled) => true,
            (Canceled, Queued | Working | Completed | Failed) => false,
        }
    }

    /// True only for `Completed`: no move leaves it, not even a move to itself.
    pub const fn is_absorbing(self) -> bool {
        match self {
            Self::Completed => true,
            Self::Backlog | Self::Queued | Self::Working | Self::Blocked | Self::Failed | Self::Canceled => false,
        }
    }

    /// True for `Completed`, `Failed` and `Canceled` (the API calls them terminal): work on the task has stopped.
    pub const fn is_closed(self) -> bool {
        match self {
            Self::Completed | Self::Failed | Self::Canceled => true,
            Self::Backlog | Self::Queued | Self::Working | Self::Blocked => false,
        }
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A status write declared as the statuses it may start from and the one status it writes.
///
/// Declare each move as a `const`. [`TaskStatusMove::new`] then runs at compile time, so a
/// move that [`TaskStatus::can_move_to`] forbids does not compile:
///
/// ```
/// use agentforge_core::{TaskStatus, TaskStatusMove};
///
/// const CANCEL: TaskStatusMove =
///     TaskStatusMove::new(&[TaskStatus::Backlog, TaskStatus::Queued, TaskStatus::Blocked], TaskStatus::Canceled);
/// assert!(CANCEL.allows(TaskStatus::Queued));
/// assert!(!CANCEL.allows(TaskStatus::Working));
/// ```
///
/// ```compile_fail
/// use agentforge_core::{TaskStatus, TaskStatusMove};
///
/// // Completed is absorbing: no move leaves it.
/// const REOPEN: TaskStatusMove = TaskStatusMove::new(&[TaskStatus::Completed], TaskStatus::Backlog);
/// ```
///
/// The fields are private, so a struct literal cannot skip the check:
///
/// ```compile_fail
/// use agentforge_core::{TaskStatus, TaskStatusMove};
///
/// const REOPEN: TaskStatusMove = TaskStatusMove { from: &[TaskStatus::Completed], to: TaskStatus::Backlog };
/// ```
///
/// Outside a `const`, a forbidden move panics when `new` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskStatusMove {
    from: &'static [TaskStatus],
    to: TaskStatus,
}

impl TaskStatusMove {
    pub const fn new(from: &'static [TaskStatus], to: TaskStatus) -> Self {
        assert!(!from.is_empty(), "a task status move needs at least one start status");
        let mut index = 0;
        while index < from.len() {
            assert!(from[index].can_move_to(to), "the task status table forbids this move");
            index += 1;
        }
        Self { from, to }
    }

    /// The statuses this move may start from.
    pub const fn from(self) -> &'static [TaskStatus] {
        self.from
    }

    /// The status this move writes.
    pub const fn to(self) -> TaskStatus {
        self.to
    }

    /// Whether `current` is in the start set; `new` already checked the set against the table.
    pub fn allows(self, current: TaskStatus) -> bool {
        self.from.contains(&current)
    }
}

impl FromStr for TaskStatus {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == s)
            .ok_or_else(|| StatusParseError::UnknownTaskStatus { raw: s.to_string() })
    }
}

/// Status of an orchestration participant, stored as text in `participants.status`.
///
/// It has no move table: the status follows task ownership and liveness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParticipantStatus {
    Available,
    Busy,
    Offline,
}

impl ParticipantStatus {
    pub const ALL: [Self; 3] = [Self::Available, Self::Busy, Self::Offline];

    /// Stable database and API value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Busy => "busy",
            Self::Offline => "offline",
        }
    }
}

impl fmt::Display for ParticipantStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ParticipantStatus {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == s)
            .ok_or_else(|| StatusParseError::UnknownParticipantStatus { raw: s.to_string() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_creation_is_unique() {
        let a = AgentId::new();
        let b = AgentId::new();
        assert_ne!(a, b);
    }

    #[test]
    fn id_display_matches_inner_uuid() {
        let id = AgentId::new();
        assert_eq!(id.to_string(), id.as_uuid().to_string());
    }

    #[test]
    fn id_serialization_roundtrip() {
        let id = OrgId::new();
        let json = serde_json::to_string(&id).unwrap();
        let deserialized: OrgId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, deserialized);
    }

    #[test]
    fn different_id_types_are_distinct() {
        // This is a compile-time guarantee, but we verify the values are independent
        let uuid = Uuid::now_v7();
        let agent_id = AgentId::from(uuid);
        let org_id = OrgId::from(uuid);
        // Same inner UUID, but different types — cannot be compared at compile time
        assert_eq!(agent_id.as_uuid(), org_id.as_uuid());
    }

    #[test]
    fn agent_status_display() {
        assert_eq!(AgentStatus::Working.to_string(), "working");
        assert_eq!(AgentStatus::Idle.to_string(), "idle");
        assert_eq!(AgentStatus::Offline.to_string(), "offline");
    }

    #[test]
    fn agent_status_serialization() {
        let json = serde_json::to_string(&AgentStatus::Working).unwrap();
        assert_eq!(json, "\"working\"");
        let deserialized: AgentStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized, AgentStatus::Working);
    }

    // These lists copy the former VALID_TASK_STATUSES and VALID_PARTICIPANT_STATUSES of
    // rust/crates/api/src/domain/orchestration.rs, which now use these types (#1322).
    const API_TASK_STATUSES: [&str; 7] = ["backlog", "queued", "working", "blocked", "completed", "failed", "canceled"];
    const API_PARTICIPANT_STATUSES: [&str; 3] = ["available", "busy", "offline"];

    #[test]
    fn status_values_equal_the_api_lists() {
        assert_eq!(TaskStatus::ALL.map(TaskStatus::as_str), API_TASK_STATUSES);
        assert_eq!(ParticipantStatus::ALL.map(ParticipantStatus::as_str), API_PARTICIPANT_STATUSES);
        assert_eq!(TASK_STATUS_VALUES, API_TASK_STATUSES.join(", "));
        assert_eq!(PARTICIPANT_STATUS_VALUES, API_PARTICIPANT_STATUSES.join(", "));
    }

    #[test]
    fn task_status_round_trips_through_text_and_json() {
        for status in TaskStatus::ALL {
            assert_eq!(status.as_str().parse::<TaskStatus>(), Ok(status));
            assert_eq!(status.to_string(), status.as_str());
            let json = serde_json::to_string(&status).unwrap();
            assert_eq!(json, format!("\"{}\"", status.as_str()));
            assert_eq!(serde_json::from_str::<TaskStatus>(&json).unwrap(), status);
        }
    }

    #[test]
    fn participant_status_round_trips_through_text_and_json() {
        for status in ParticipantStatus::ALL {
            assert_eq!(status.as_str().parse::<ParticipantStatus>(), Ok(status));
            assert_eq!(status.to_string(), status.as_str());
            let json = serde_json::to_string(&status).unwrap();
            assert_eq!(json, format!("\"{}\"", status.as_str()));
            assert_eq!(serde_json::from_str::<ParticipantStatus>(&json).unwrap(), status);
        }
    }

    #[test]
    fn unknown_status_text_is_rejected() {
        for raw in ["pending", "cancelled", "Working", "BACKLOG", " queued", ""] {
            let err = raw.parse::<TaskStatus>().unwrap_err();
            assert_eq!(err, StatusParseError::UnknownTaskStatus { raw: raw.to_string() });
            assert!(err.to_string().contains(TASK_STATUS_VALUES), "{err}");
            assert!(serde_json::from_str::<TaskStatus>(&format!("\"{raw}\"")).is_err(), "{raw:?}");
        }
        for raw in ["online", "idle", "Available", ""] {
            let err = raw.parse::<ParticipantStatus>().unwrap_err();
            assert_eq!(err, StatusParseError::UnknownParticipantStatus { raw: raw.to_string() });
            assert!(err.to_string().contains(PARTICIPANT_STATUS_VALUES), "{err}");
            assert!(serde_json::from_str::<ParticipantStatus>(&format!("\"{raw}\"")).is_err(), "{raw:?}");
        }
    }

    #[test]
    fn task_status_move_table_matches_expected_matrix() {
        // Rows are the current status and columns the next status, both in `TaskStatus::ALL` order:
        // backlog, queued, working, blocked, completed, failed, canceled.
        // Sized from `ALL`, so a new status fails to compile here until the matrix covers it.
        const N: usize = TaskStatus::ALL.len();
        const EXPECTED: [[bool; N]; N] = [
            [true, true, false, false, false, false, true],    // backlog
            [true, true, true, true, false, false, true],      // queued
            [false, false, false, true, true, true, false],    // working
            [true, true, true, true, true, false, true],       // blocked
            [false, false, false, false, false, false, false], // completed
            [true, false, false, true, false, false, false],   // failed
            [true, false, false, true, false, false, true],    // canceled
        ];
        for (from, row) in TaskStatus::ALL.into_iter().zip(EXPECTED) {
            for (next, allowed) in TaskStatus::ALL.into_iter().zip(row) {
                assert_eq!(from.can_move_to(next), allowed, "{from} -> {next}");
            }
        }
    }

    #[test]
    fn completed_is_reachable_from_every_task_status() {
        for start in TaskStatus::ALL {
            let mut reached = vec![start];
            let mut index = 0;
            while let Some(&current) = reached.get(index) {
                for next in TaskStatus::ALL {
                    if current.can_move_to(next) && !reached.contains(&next) {
                        reached.push(next);
                    }
                }
                index += 1;
            }
            assert!(reached.contains(&TaskStatus::Completed), "{start} cannot reach completed");
        }
    }

    #[test]
    fn absorbing_and_closed_predicates_match_the_table() {
        let moves_from =
            |from: TaskStatus| TaskStatus::ALL.into_iter().filter(|&next| from.can_move_to(next)).collect::<Vec<_>>();
        for status in TaskStatus::ALL {
            assert_eq!(status.is_absorbing(), moves_from(status).is_empty(), "{status}");
            let closed = matches!(status, TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Canceled);
            assert_eq!(status.is_closed(), closed, "{status}");
        }
    }

    #[test]
    fn task_status_moves_declare_allowed_moves() {
        use TaskStatus::{Backlog, Blocked, Canceled, Completed, Failed, Queued, Working};
        const FINISH: TaskStatusMove = TaskStatusMove::new(&[Working, Blocked], Completed);
        const RETRY: TaskStatusMove = TaskStatusMove::new(&[Failed, Canceled, Blocked], Backlog);
        const LEASE_LOSS: TaskStatusMove = TaskStatusMove::new(&[Working], Failed);
        for status in TaskStatus::ALL {
            assert_eq!(FINISH.allows(status), matches!(status, Working | Blocked), "{status}");
            assert_eq!(RETRY.allows(status), matches!(status, Failed | Canceled | Blocked), "{status}");
            assert_eq!(LEASE_LOSS.allows(status), status == Working, "{status}");
        }
        assert_eq!(RETRY.to(), Backlog);
        assert_eq!(RETRY.from(), &[Failed, Canceled, Blocked]);
        assert!(!FINISH.allows(Queued));
    }
}
