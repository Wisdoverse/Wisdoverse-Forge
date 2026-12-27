import Std

namespace Forge.Release

inductive Phase where
  | quiescing | snapshotting | snapshotted | migrating | starting
  | verifyingBackend | switchingFrontend | verifyingFrontend | verified
  | rollingBack | recoveryRequired | done | rolledBack
  deriving DecidableEq

open Phase

def successors : Phase → List Phase
  | quiescing => [snapshotting, rollingBack]
  | snapshotting => [snapshotted, rollingBack]
  | snapshotted => [migrating, rollingBack]
  | migrating => [starting, rollingBack]
  | starting => [verifyingBackend, rollingBack]
  | verifyingBackend => [switchingFrontend, rollingBack]
  | switchingFrontend => [verifyingFrontend, rollingBack]
  | verifyingFrontend => [verified, rollingBack]
  | verified => [done]
  | rollingBack => [rolledBack, recoveryRequired]
  | recoveryRequired => [rollingBack]
  | done | rolledBack => []

def transition (source to : Phase) : Prop :=
  source = to ∨ to ∈ successors source

def committed : Phase → Bool
  | verified | done => true
  | _ => false

def terminal : Phase → Bool
  | done | rolledBack => true
  | _ => false

theorem commit_edge (source to : Phase) (edge : transition source to)
    (pre : committed source = false) (post : committed to = true) :
    source = verifyingFrontend ∧ to = verified := by
  cases source <;> cases to <;> simp_all [transition, successors, committed]

theorem terminal_has_only_self_step (source to : Phase) (ended : terminal source = true)
    (edge : transition source to) : to = source := by
  cases source <;> simp_all [terminal, transition, successors]

theorem no_transition_uncommits (source to : Phase) (edge : transition source to)
    (post : committed source = true) : committed to = true := by
  cases source <;> cases to <;> simp_all [transition, successors, committed]

def recoveryWrites : Phase → List Phase
  | verified => [verified, done]
  | done | rolledBack => []
  | _ => [rollingBack, rolledBack]

def recoveryWrite (source to : Phase) : Prop :=
  match recoveryWrites source with
  | [] => False
  | next :: rest =>
      to = next ∨ (source = next ∧ to ∈ rest)

theorem recovery_writes_legal (source to : Phase) (edge : recoveryWrite source to) :
    transition source to := by
  cases source <;> cases to <;> simp_all [recoveryWrite, recoveryWrites, transition, successors]

theorem recovery_write_preserves_choice (source to : Phase) (edge : recoveryWrite source to) :
    committed to = committed source := by
  cases source <;> cases to <;> simp_all [recoveryWrite, recoveryWrites, committed]

inductive RecoveryPrefix : Phase → Phase → Prop where
  | pause (phase : Phase) : RecoveryPrefix phase phase
  | write {start before after : Phase} :
      RecoveryPrefix start before → recoveryWrite before after → RecoveryPrefix start after

def settled (phase : Phase) : Phase :=
  (recoveryWrites phase).getLastD phase

theorem settled_terminal (phase : Phase) : terminal (settled phase) = true := by
  cases phase <;> decide

theorem recovery_settles_legally (phase : Phase) : RecoveryPrefix phase (settled phase) := by
  cases phase
  case done => exact .pause _
  case rolledBack => exact .pause _
  case verified => exact .write (.pause _) (by simp [recoveryWrite, recoveryWrites, settled])
  case rollingBack => exact .write (.pause _) (by simp [recoveryWrite, recoveryWrites, settled])
  all_goals
    exact .write (before := rollingBack)
      (.write (.pause _) (by simp [recoveryWrite, recoveryWrites]))
      (by simp [recoveryWrite, recoveryWrites, settled])

theorem settled_by_commit_choice (phase : Phase) :
    settled phase = if committed phase then done else rolledBack := by
  cases phase <;> decide

theorem interrupted_recovery_preserves_settlement {start stopped : Phase}
    (trail : RecoveryPrefix start stopped) : settled stopped = settled start := by
  induction trail with
  | pause => rfl
  | @write before after _ edge ih =>
    rw [← ih, settled_by_commit_choice after, settled_by_commit_choice before,
      recovery_write_preserves_choice before after edge]

theorem recovered_commit_choice (phase : Phase) :
    committed (settled phase) = committed phase := by
  cases phase <;> decide

theorem settled_recovery_idempotent (phase : Phase) :
    settled (settled phase) = settled phase := by
  cases phase <;> decide

theorem no_attempt_has_no_phase_writes :
    (none : Option Phase).elim [] recoveryWrites = [] := rfl

inductive DiskRead where
  | valid (sameAttempt : Bool) (phase : Phase)
  | absent | invalid | unreadable

inductive CommitOutcome where
  | noCommit | committed | unknown
  deriving DecidableEq

def commitOutcome (attempted : Bool) (memory : Phase) (disk : DiskRead) : CommitOutcome :=
  if !attempted then .noCommit
  else if committed memory then .committed
  else
    match disk with
    | .valid true phase => if committed phase then .unknown else .noCommit
    | _ => .unknown

theorem precommit_reread_allows_rollback (memory disk : Phase)
    (hMemory : committed memory = false) (hDisk : committed disk = false) :
    commitOutcome true memory (.valid true disk) = .noCommit := by
  simp [commitOutcome, hMemory, hDisk]

theorem absent_invalid_or_foreign_reread_unknown (memory foreign : Phase)
    (hMemory : committed memory = false) :
    commitOutcome true memory .absent = .unknown ∧
    commitOutcome true memory .invalid = .unknown ∧
    commitOutcome true memory .unreadable = .unknown ∧
    commitOutcome true memory (.valid false foreign) = .unknown := by
  simp [commitOutcome, hMemory]

theorem visible_rename_is_not_confirmed_durable :
    commitOutcome true verifyingFrontend (.valid true verified) = .unknown ∧
    settled verifyingFrontend = rolledBack ∧ settled verified = done := by
  decide

def appliedRowAccepted {Checksum : Type} [DecidableEq Checksum]
    (success : Bool) (applied : Checksum) (releaseEntry : Option Checksum) : Prop :=
  success = true ∧ releaseEntry = some applied

theorem accepted_applied_row_has_same_checksum {Checksum : Type} [DecidableEq Checksum]
    {success : Bool} {applied : Checksum} {releaseEntry : Option Checksum}
    (accepted : appliedRowAccepted success applied releaseEntry) :
    releaseEntry = some applied := accepted.2

theorem missing_and_changed_applied_rows_refused :
    ¬ appliedRowAccepted true (2 : Nat) none ∧ ¬ appliedRowAccepted true (2 : Nat) (some 3) := by
  simp [appliedRowAccepted]

end Forge.Release
