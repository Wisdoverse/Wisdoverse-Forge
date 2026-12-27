import Std

namespace Forge.Schema

def sqlIn (words : List String) (value : Option String) : Option Bool :=
  value.map words.contains

def checkPasses (result : Option Bool) : Bool := result.getD true

def requiredStatus (words : List String) (value : Option String) : Bool :=
  value.isSome && checkPasses (sqlIn words value)

def taskSql : List String :=
  ["backlog", "queued", "working", "blocked", "completed", "failed", "canceled"]

inductive TaskStatus where
  | backlog | queued | working | blocked | completed | failed | canceled

def taskText : TaskStatus → String
  | .backlog => "backlog"
  | .queued => "queued"
  | .working => "working"
  | .blocked => "blocked"
  | .completed => "completed"
  | .failed => "failed"
  | .canceled => "canceled"

def taskRust : List TaskStatus :=
  [.backlog, .queued, .working, .blocked, .completed, .failed, .canceled]

theorem taskVocabulary (status : Option String) :
    requiredStatus taskSql status = (status.map (taskRust.map taskText).contains).getD false := by
  cases status <;> simp [requiredStatus, checkPasses, sqlIn, taskSql, taskRust, taskText]

def taskDefault : String := "backlog"

def createStatus (assigned missing approval parentBlocked prerequisites : Bool) : TaskStatus :=
  if assigned then .queued
  else if missing || approval || parentBlocked || prerequisites then .blocked
  else .backlog

theorem taskAdmission (a m h p d : Bool) :
    requiredStatus taskSql (some taskDefault) = true ∧
    requiredStatus taskSql (some (taskText (createStatus a m h p d))) = true ∧
    requiredStatus taskSql (some "pending") = false := by
  cases a <;> cases m <;> cases h <;> cases p <;> cases d <;> decide

theorem taskInsertChoices (status : String) :
    (∃ a m h p d, taskText (createStatus a m h p d) = status) ↔
      status ∈ (["backlog", "blocked", "queued"] : List String) := by
  constructor
  · rintro ⟨a, m, h, p, d, rfl⟩
    cases a <;> cases m <;> cases h <;> cases p <;> cases d <;> decide
  · simp only [List.mem_cons, List.not_mem_nil, or_false]
    rintro (rfl | rfl | rfl)
    · exact ⟨false, false, false, false, false, rfl⟩
    · exact ⟨false, true, false, false, false, rfl⟩
    · exact ⟨true, false, false, false, false, rfl⟩

def participantSql : List String := ["available", "busy", "offline"]

inductive ParticipantStatus where
  | available | busy | offline

def participantText : ParticipantStatus → String
  | .available => "available"
  | .busy => "busy"
  | .offline => "offline"

def participantRust : List ParticipantStatus := [.available, .busy, .offline]

theorem participantVocabulary (status : Option String) :
    requiredStatus participantSql status =
      (status.map (participantRust.map participantText).contains).getD false := by
  cases status <;> simp [requiredStatus, checkPasses, sqlIn, participantSql,
    participantRust, participantText]

def jobSql : List String := ["pending", "running", "dead"]

inductive QueueOperation where
  | enqueue | claim | fail (exhausted : Bool) | release | complete

def queueWrite : QueueOperation → Option String
  | .enqueue => some "pending"
  | .claim => some "running"
  | .fail true => some "dead"
  | .fail false => some "pending"
  | .release => some "pending"
  | .complete => none

theorem queueVocabulary (status : String) :
    requiredStatus jobSql (some status) = true ↔ ∃ op, queueWrite op = some status := by
  constructor
  · simp only [requiredStatus, jobSql, sqlIn, Option.isSome_some, Option.map_some,
      checkPasses, Bool.true_and, Option.getD_some,
      List.contains_iff_mem, List.mem_cons, List.not_mem_nil, or_false]
    rintro (rfl | rfl | rfl)
    · exact ⟨.enqueue, rfl⟩
    · exact ⟨.claim, rfl⟩
    · exact ⟨.fail true, rfl⟩
  · rintro ⟨op, h⟩
    cases op with
    | fail exhausted => cases exhausted <;> cases h <;> decide
    | complete => contradiction
    | _ => cases h <;> decide

theorem completionIsDeletion :
    queueWrite .complete = none ∧
    requiredStatus jobSql (some "completed") = false ∧
    requiredStatus jobSql none = false := by decide

def runtimeSql (kind : Option String) (tool containerId : Bool) : Bool :=
  requiredStatus ["container", "cli", "api"] kind &&
    (kind == some "container" && tool
      || kind == some "cli" && tool && !containerId
      || kind == some "api" && !tool && !containerId)

def runtimeMatrix (kind : Option String) (tool containerId : Bool) : Bool :=
  match kind, tool, containerId with
  | some "container", true, _ => true
  | some "cli", true, false => true
  | some "api", false, false => true
  | _, _, _ => false

theorem runtimeAdmission (kind : Option String) (tool containerId : Bool) :
    runtimeSql kind tool containerId = runtimeMatrix kind tool containerId := by
  cases kind with
  | none => cases tool <;> cases containerId <;> decide
  | some kind =>
    by_cases h₁ : kind = "container"
    · subst kind
      cases tool <;> cases containerId <;> decide
    by_cases h₂ : kind = "cli"
    · subst kind
      cases tool <;> cases containerId <;> decide
    by_cases h₃ : kind = "api"
    · subst kind
      cases tool <;> cases containerId <;> decide
    cases tool <;> cases containerId <;>
      simp [runtimeSql, runtimeMatrix, requiredStatus, sqlIn, checkPasses,
        h₁, h₂, h₃]

theorem runtimeWitnesses :
    runtimeSql (some "container") true false = true ∧
    runtimeSql (some "api") true false = false := by decide

def cloneProjectSql : List String := ["none", "queued", "cloning", "ready", "failed"]
def cloneAttemptSql : List String := ["queued", "cloning", "ready", "failed", "cancelled"]

inductive AttemptStatus where
  | queued | cloning | ready | failed | cancelled

def attemptText : AttemptStatus → String
  | .queued => "queued"
  | .cloning => "cloning"
  | .ready => "ready"
  | .failed => "failed"
  | .cancelled => "cancelled"

def cloneProjection : Option AttemptStatus → String
  | none | some .cancelled => "none"
  | some .queued => "queued"
  | some .cloning => "cloning"
  | some .ready => "ready"
  | some .failed => "failed"

def cloneProjectionSql (latest : Option String) : String :=
  if latest = some "cancelled" then "none" else latest.getD "none"

theorem cloneProjectionAdmission (latest : Option AttemptStatus) :
    cloneProjection latest = cloneProjectionSql (latest.map attemptText) ∧
    requiredStatus cloneProjectSql (some (cloneProjection latest)) = true ∧
    (latest.isSome → requiredStatus cloneAttemptSql (latest.map attemptText) = true) := by
  cases latest with
  | none => decide
  | some latest => cases latest <;> decide

def cloneAttempts : List AttemptStatus := [.queued, .cloning, .ready, .failed, .cancelled]

theorem cloneVocabularies :
    cloneAttemptSql = cloneAttempts.map attemptText ∧
    cloneProjectSql = ((none :: cloneAttempts.map some).map cloneProjection).eraseDups := by
  decide

structure DirectoryRow where
  workspace : Nat
  directory : String
  deletedAt : Option Nat

def indexKey (row : DirectoryRow) : Option (Nat × String) :=
  if row.deletedAt.isNone then some (row.workspace, row.directory) else none

def indexConflict (first second : DirectoryRow) : Prop :=
  ∃ key, indexKey first = some key ∧ indexKey second = some key

theorem directoryConflict (first second : DirectoryRow) :
    indexConflict first second ↔
      first.deletedAt = none ∧ second.deletedAt = none ∧
      first.workspace = second.workspace ∧ first.directory = second.directory := by
  rcases first with ⟨w₁, d₁, deleted₁⟩
  rcases second with ⟨w₂, d₂, deleted₂⟩
  cases deleted₁ <;> cases deleted₂ <;> simp [indexConflict, indexKey, Prod.ext_iff]

theorem directoryWitnesses :
    indexConflict ⟨1, "repo", none⟩ ⟨1, "repo", none⟩ ∧
    ¬ indexConflict ⟨1, "repo", none⟩ ⟨1, "repo", some 2⟩ ∧
    ¬ indexConflict ⟨1, "repo", none⟩ ⟨2, "repo", none⟩ := by
  rw [directoryConflict, directoryConflict, directoryConflict]
  decide

def reviewSql : List String :=
  ["pending", "in_review", "approved", "changes_requested", "rejected", "merged", "sensitive_blocked"]

def reviewCheck (value : Option String) : Bool :=
  checkPasses (if value.isNone then some true else sqlIn reviewSql value)

def reviewOrchestrator : List String :=
  ["pending", "in_review", "approved", "changes_requested", "rejected"]

def reviewApiExtras : List String := ["merged", "sensitive_blocked"]

theorem nullableReview (value : Option String) :
    reviewCheck value = true ↔ value = none ∨
      ∃ s, value = some s ∧ (s ∈ reviewOrchestrator ∨ s ∈ reviewApiExtras) := by
  cases value <;> simp [reviewCheck, sqlIn, checkPasses,
    reviewSql, reviewOrchestrator, reviewApiExtras, or_assoc]

def lowercaseHex (c : Char) : Bool :=
  ('0' <= c && c <= '9') || ('a' <= c && c <= 'f')

def fingerprint (chars : List Char) : Bool :=
  chars.length == 64 && chars.all lowercaseHex

def receiptCheck (sequence : Int) (value : Option String) : Bool :=
  0 <= sequence && (value.map fun s => fingerprint s.toList).getD true

theorem receiptFormat (sequence : Int) (value : Option String) :
    receiptCheck sequence value = true ↔ 0 ≤ sequence ∧
      (value = none ∨ ∃ s, value = some s ∧ s.toList.length = 64 ∧
        ∀ c ∈ s.toList, ('0' ≤ c ∧ c ≤ '9') ∨ ('a' ≤ c ∧ c ≤ 'f')) := by
  cases value <;> simp [receiptCheck, fingerprint, lowercaseHex, List.all_eq_true]

theorem receiptBoundaries :
    receiptCheck (-1) none = false ∧ receiptCheck 0 none = true ∧
    receiptCheck 0 (some (String.ofList (List.replicate 63 'a'))) = false ∧
    receiptCheck 0 (some (String.ofList (List.replicate 64 'a'))) = true ∧
    receiptCheck 0 (some (String.ofList (List.replicate 65 'a'))) = false ∧
    receiptCheck 0 (some (String.ofList ('F' :: List.replicate 63 '0'))) = false := by decide

end Forge.Schema
