import Std

namespace Forge.Events

inductive Storage where
  | file | memory
  deriving DecidableEq, Repr

inductive Retention where
  | limits | workQueue | interest
  deriving DecidableEq, Repr

inductive Discard where
  | old | new
  deriving DecidableEq, Repr

structure Config where
  name : String
  subjects : List String
  retention : Retention
  maxAgeSeconds : Nat
  storage : Storage
  discard : Discard
  maxMessagesPerSubject : Int
  deriving DecidableEq, Repr

def desired : Config :=
  ⟨"EVENTS", ["events.ingest.>"], .limits, 86400, .file, .old, -1⟩

structure Record where
  sequence : Nat
  subject : String
  payload : List UInt8
  deriving DecidableEq, Repr

structure Stream where
  config : Config
  records : List Record
  lastSequence : Nat
  deriving DecidableEq, Repr

def emptyEvents : Stream := ⟨desired, [], 0⟩

def ensureEvents (current : Option Stream) : Except String Unit × Option Stream :=
  match current with
  | none => (.ok (), some emptyEvents)
  | some stream =>
    match stream.config.storage with
    | .file => (.ok (), some { stream with config := desired })
    | .memory => (.error "create or update EVENTS stream", current)

def appendAccepted (stream : Stream) (subject : String) (payload : List UInt8) :
    Stream :=
  let sequence := stream.lastSequence + 1
  ⟨stream.config, stream.records ++ [⟨sequence, subject, payload⟩], sequence⟩

def ensurePublishEnsure (subject : String) (payload : List UInt8) :
    Except String Unit × Option Stream :=
  match ensureEvents none with
  | (.ok (), some stream) => ensureEvents (some (appendAccepted stream subject payload))
  | result => result

theorem absentCreates :
    ensureEvents none =
      (.ok (), some ⟨⟨"EVENTS", ["events.ingest.>"], .limits, 86400, .file, .old, -1⟩,
        [], 0⟩) := rfl

theorem compatiblePreserves (stream : Stream) (storage : stream.config.storage = .file) :
    ensureEvents (some stream) =
      (.ok (), some ⟨desired, stream.records, stream.lastSequence⟩) := by
  simp [ensureEvents, storage]

theorem desiredIsIdempotent (stream : Stream) (config : stream.config = desired) :
    ensureEvents (some stream) = (.ok (), some stream) := by
  cases stream with
  | mk actual records sequence =>
    change actual = desired at config
    subst actual
    rfl

theorem memoryRejected (stream : Stream) (storage : stream.config.storage = .memory) :
    ensureEvents (some stream) =
      (.error "create or update EVENTS stream", some stream) := by
  simp [ensureEvents, storage]

theorem publishAndReensure (subject : String) (payload : List UInt8) :
    ensurePublishEnsure subject payload =
      (.ok (), some ⟨desired, [⟨1, subject, payload⟩], 1⟩) := rfl

theorem publishedRecordWitness :
    ensurePublishEnsure "events.ingest.agent-a" [102, 105, 114, 115, 116] =
      (.ok (), some ⟨desired,
        [⟨1, "events.ingest.agent-a", [102, 105, 114, 115, 116]⟩], 1⟩) := rfl

inductive StartupStep where
  | abortDisconnected | skipWorker | abortEnsure | warnThenConnect | connectWorker
  deriving DecidableEq, Repr

def startupStep (production orchestrationRequiresNats : Bool)
    (ensureResult : Option (Except String Unit)) : StartupStep :=
  let required := production && orchestrationRequiresNats
  match ensureResult with
  | none => if required then .abortDisconnected else .skipWorker
  | some (.error _) => if required then .abortEnsure else .warnThenConnect
  | some (.ok ()) => .connectWorker

theorem successfulEnsureBeforeConnect (production required : Bool) :
    startupStep production required (some (.ok ())) = .connectWorker := rfl

theorem failedEnsureStartup (production required : Bool) (error : String) :
    startupStep production required (some (.error error)) =
      (if production && required then .abortEnsure else .warnThenConnect) := rfl

structure Backlog where
  pending : Nat
  ackPending : Nat
  sampledAtMillis : Nat
  deriving DecidableEq, Repr

inductive InfoResult where
  | ok (pending ackPending : Nat)
  | brokerError
  | timeout
  deriving DecidableEq, Repr

def sampleBacklog (previous : Option Backlog) (nowMillis : Nat) :
    InfoResult → Option Backlog
  | .ok pending ackPending => some ⟨pending, ackPending, nowMillis⟩
  | .brokerError | .timeout => previous

def fresh (nowMillis toleranceMillis : Nat) : Option Backlog → Prop
  | none => False
  | some sample =>
    sample.sampledAtMillis ≤ nowMillis ∧ nowMillis ≤ sample.sampledAtMillis + toleranceMillis

theorem successRefreshes (previous : Option Backlog)
    (nowMillis pending ackPending toleranceMillis : Nat) :
    sampleBacklog previous nowMillis (.ok pending ackPending) =
        some ⟨pending, ackPending, nowMillis⟩ ∧
      fresh nowMillis toleranceMillis (sampleBacklog previous nowMillis (.ok pending ackPending)) := by
  exact ⟨rfl, Nat.le_refl _, Nat.le_add_right _ _⟩

theorem failedSamplePreserves (previous : Option Backlog) (nowMillis : Nat) :
    sampleBacklog previous nowMillis .brokerError = previous ∧
      sampleBacklog previous nowMillis .timeout = previous := ⟨rfl, rfl⟩

theorem failedSampleCannotRenew (sample : Backlog) (nowMillis toleranceMillis : Nat)
    (expired : sample.sampledAtMillis + toleranceMillis < nowMillis) :
    ¬ fresh nowMillis toleranceMillis (sampleBacklog (some sample) nowMillis .timeout) := by
  intro valid
  exact Nat.not_le_of_lt expired valid.2

theorem zeroBacklogVersusNoSample :
    sampleBacklog none 1000 (.ok 0 0) = some ⟨0, 0, 1000⟩ ∧
      sampleBacklog none 1000 .timeout = none := ⟨rfl, rfl⟩

end Forge.Events
