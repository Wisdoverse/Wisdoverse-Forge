import Std

namespace Forge.Delivery

def insertIndexed [DecidableEq Key] (project : Row → Option Key)
    (row : Row) (rows : List Row) : List Row :=
  match project row with
  | none => row :: rows
  | some key => if key ∈ rows.filterMap project then rows else row :: rows

theorem insert_preserves_unique [DecidableEq Key] (project : Row → Option Key)
    (row : Row) (rows : List Row) (unique : (rows.filterMap project).Nodup) :
    ((insertIndexed project row rows).filterMap project).Nodup := by
  cases h : project row with
  | none => simpa [insertIndexed, h] using unique
  | some key =>
    by_cases present : key ∈ rows.filterMap project
    · simpa [insertIndexed, h, present] using unique
    · simp [insertIndexed, h, present, unique]

inductive DispatchStatus where
  | queued | starting | started | failed
  deriving DecidableEq

structure Dispatch where
  task : Nat
  status : DispatchStatus
  deriving DecidableEq

def dispatchKey (r : Dispatch) : Option Nat :=
  match r.status with
  | .queued | .starting | .started => some r.task
  | .failed => none

theorem active_dispatch_unique (row : Dispatch) (rows : List Dispatch)
    (unique : (rows.filterMap dispatchKey).Nodup) :
    ((insertIndexed dispatchKey row rows).filterMap dispatchKey).Nodup :=
  insert_preserves_unique dispatchKey row rows unique

theorem active_dispatch_examples :
    insertIndexed dispatchKey ⟨7, .started⟩ [⟨7, .queued⟩] = [⟨7, .queued⟩] ∧
    insertIndexed dispatchKey ⟨7, .starting⟩ [⟨7, .failed⟩] =
      [⟨7, .starting⟩, ⟨7, .failed⟩] ∧
    insertIndexed dispatchKey ⟨7, .failed⟩ [⟨7, .started⟩] =
      [⟨7, .failed⟩, ⟨7, .started⟩] := by decide

def fingerprintValid (fp : String) : Bool :=
  fp.length == 64 && fp.toList.all (fun c =>
    ('0' ≤ c && c ≤ '9') || ('a' ≤ c && c ≤ 'f'))

def fingerprintOfLength (length : Nat) (c : Char := 'a') : String :=
  String.ofList (List.replicate length c)

abbrev ReceiptKey := Nat × String × String

structure Receipt where
  agent : Nat
  eventId : Option String
  generation : Option String
  sequence : Option Int
  applied : Option Bool
  deriving DecidableEq

def receiptFieldsValid (r : Receipt) (id : String) : Bool :=
  id.toList.any (· != ' ') && decide (id.length ≤ 256) &&
  r.sequence.all (fun n => decide (0 < n ∧ n ≤ 9223372036854775807)) && r.applied.isSome

def receiptAllowed095 (r : Receipt) : Bool :=
  match r.eventId with
  | none => r.generation.isNone && r.sequence.isNone && r.applied.isNone
  | some id => receiptFieldsValid r id && r.generation.all fingerprintValid

def receiptAllowed098 (r : Receipt) : Bool :=
  receiptAllowed095 r && (r.eventId.isNone || r.generation.isSome)

def receiptKey (r : Receipt) : Option ReceiptKey :=
  match r.eventId, r.generation with
  | some id, some generation => some (r.agent, generation, id)
  | _, _ => none

def insertReceipt (r : Receipt) (rows : List Receipt) : List Receipt :=
  if receiptAllowed098 r then insertIndexed receiptKey r rows else rows

theorem effective_receipts_have_key (r : Receipt)
    (allowed : receiptAllowed098 r = true) (indexed : r.eventId.isSome = true) :
    (receiptKey r).isSome = true := by
  cases r with
  | mk agent id generation sequence applied =>
    cases id <;> cases generation <;>
      simp_all [receiptAllowed098, receiptKey]

theorem receipt_unique (row : Receipt) (rows : List Receipt)
    (unique : (rows.filterMap receiptKey).Nodup) :
    ((insertReceipt row rows).filterMap receiptKey).Nodup := by
  unfold insertReceipt
  split
  · exact insert_preserves_unique receiptKey row rows unique
  · exact unique

def legacy : Receipt := ⟨1, none, none, none, none⟩
def incomplete : Receipt := ⟨1, some "event", none, none, some false⟩
def complete : Receipt := { incomplete with generation := some (fingerprintOfLength 64) }

theorem receipt_null_examples :
    receiptAllowed095 incomplete = true ∧
    receiptAllowed098 incomplete = false ∧
    insertIndexed receiptKey incomplete [incomplete] = [incomplete, incomplete] ∧
    insertReceipt incomplete [] = [] ∧
    insertReceipt legacy [legacy] = [legacy, legacy] ∧
    insertReceipt complete [] = [complete] ∧
    insertReceipt complete [complete] = [complete] ∧
    insertReceipt { complete with agent := 2 } [complete] =
      [{ complete with agent := 2 }, complete] ∧
    insertReceipt { complete with generation := some (fingerprintOfLength 64 'b') } [complete] =
      [{ complete with generation := some (fingerprintOfLength 64 'b') }, complete] ∧
    insertReceipt { complete with eventId := some "other" } [complete] =
      [{ complete with eventId := some "other" }, complete] := by decide

structure EventState where
  receipts : List ReceiptKey
  effects : Nat
  deriving DecidableEq

def commitEvent (s : EventState) (key : ReceiptKey) (applied committed : Bool) : EventState :=
  if committed && decide (key ∉ s.receipts)
  then ⟨key :: s.receipts, s.effects + if applied then 1 else 0⟩
  else s

theorem duplicate_leaves_state_unchanged (s : EventState) (key : ReceiptKey)
    (applied committed : Bool) (seen : key ∈ s.receipts) :
    commitEvent s key applied committed = s := by simp [commitEvent, seen]

theorem replay_after_commit (s : EventState) (key : ReceiptKey) (applied replayApplied : Bool) :
    commitEvent (commitEvent s key applied true) key replayApplied true =
      commitEvent s key applied true := by
  by_cases seen : key ∈ s.receipts <;> simp [commitEvent, seen]

theorem event_commit_examples :
    commitEvent ⟨[], 0⟩ (1, "generation", "event") true false = ⟨[], 0⟩ ∧
    commitEvent ⟨[], 0⟩ (1, "generation", "event") true true =
      ⟨[(1, "generation", "event")], 1⟩ ∧
    commitEvent ⟨[], 0⟩ (1, "generation", "event") false true =
      ⟨[(1, "generation", "event")], 0⟩ := by decide

inductive CommittedOutcome where
  | terminal | quotaBlock
  deriving DecidableEq

inductive ReleaseState where
  | busy
  | committed (atTick : Nat) (outcome : CommittedOutcome)
  | released (committedAt releasedAt : Nat) (outcome : CommittedOutcome)
  deriving DecidableEq

inductive ReleaseAction where
  | failedWrite | commit (outcome : CommittedOutcome)
  | releaseIfIdle (idle : Bool)

def releaseStep (tick : Nat) (state : ReleaseState) (action : ReleaseAction) : ReleaseState :=
  match state, action with
  | .busy, .commit outcome => .committed tick outcome
  | .committed earlier outcome, .releaseIfIdle true => .released earlier tick outcome
  | _, _ => state

inductive Reachable : Nat → ReleaseState → Prop where
  | initial : Reachable 0 .busy
  | step : Reachable tick state → Reachable (tick + 1) (releaseStep tick state action)

def ordered (now : Nat) : ReleaseState → Prop
  | .busy => True
  | .committed tick _ => tick < now
  | .released committedAt releasedAt _ => committedAt < releasedAt

theorem release_after_commit (h : Reachable tick state) : ordered tick state := by
  induction h with
  | initial => trivial
  | @step tick state action _ ih =>
    cases state with
    | busy => cases action <;> simp [releaseStep, ordered]
    | released earlier later outcome => cases action <;> exact ih
    | committed earlier outcome =>
      have prior : earlier < tick := ih
      cases action with
      | failedWrite => exact Nat.lt_succ_of_lt prior
      | commit => exact Nat.lt_succ_of_lt prior
      | releaseIfIdle idle =>
        cases idle
        · exact Nat.lt_succ_of_lt prior
        · exact prior

theorem release_examples :
    releaseStep 2 (releaseStep 1 .busy .failedWrite) (.releaseIfIdle true) = .busy ∧
    releaseStep 2 (releaseStep 1 .busy (.commit .terminal)) (.releaseIfIdle true) =
      .released 1 2 .terminal ∧
    releaseStep 2 (releaseStep 1 .busy (.commit .quotaBlock)) (.releaseIfIdle true) =
      .released 1 2 .quotaBlock ∧
    releaseStep 2 (.committed 1 .terminal) (.releaseIfIdle false) = .committed 1 .terminal := by decide

def retained (acked : Bool) (ageSeconds newerOnSubject : Nat) : Bool :=
  !acked && decide (ageSeconds < 86400 ∧ newerOnSubject < 1000)

theorem unacked_within_limits_retained (age newer : Nat)
    (withinAge : age < 86400) (withinCount : newer < 1000) :
    retained false age newer = true := by simp [retained, withinAge, withinCount]

theorem retention_boundaries :
    retained false 86399 999 = true ∧ retained true 86399 999 = false ∧
    retained false 86400 999 = false ∧ retained false 86399 1000 = false := by decide

inductive ParticipantStatus where
  | busy | available | offline
  deriving DecidableEq

def participantAfterExpiry (status : ParticipantStatus) (otherWorking heartbeatFresh : Bool) :
    ParticipantStatus :=
  if status = .offline then .offline
  else if otherWorking then .busy
  else if heartbeatFresh then .available else .offline

def recoverExpiredLease (now expiry : Nat) (committed : Bool) (status : ParticipantStatus)
    (otherWorking heartbeatFresh : Bool) : Bool × ParticipantStatus :=
  if committed && decide (expiry < now)
  then (true, participantAfterExpiry status otherWorking heartbeatFresh)
  else (false, status)

theorem committed_expiry_fails_task_and_frees_idle_participant (now expiry : Nat)
    (expired : expiry < now) (status : ParticipantStatus) (fresh : Bool) :
    (recoverExpiredLease now expiry true status false fresh).1 = true ∧
    (recoverExpiredLease now expiry true status false fresh).2 ≠ .busy := by
  cases status <;> cases fresh <;> simp [recoverExpiredLease, expired, participantAfterExpiry]

theorem expiry_examples :
    recoverExpiredLease 10 9 true .busy false true = (true, .available) ∧
    recoverExpiredLease 10 9 true .busy false false = (true, .offline) ∧
    recoverExpiredLease 10 9 true .busy true true = (true, .busy) ∧
    recoverExpiredLease 10 10 true .busy false true = (false, .busy) ∧
    recoverExpiredLease 10 9 false .busy false true = (false, .busy) := by decide

end Forge.Delivery
