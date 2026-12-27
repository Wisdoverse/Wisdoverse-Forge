import Std

namespace Forge.Framing

def maxBufferBytes : Nat := 4 * 1024 * 1024

inductive Event where
  | frame (normalized : List UInt8)
  | overflow
  deriving DecidableEq

structure State where
  bufferRev : Option (List UInt8)
  eventsRev : List Event
  deriving DecidableEq

def initial : State := ⟨some [], []⟩

def endsFrame : List UInt8 → Bool
  | a :: b :: _ => a == 10 && b == 10
  | _ => false

def step (limit : Nat) (state : State) (byte : UInt8) : State :=
  match state.bufferRev with
  | none => state
  | some buffer =>
    if byte = 13 then state
    else if buffer.length = limit then ⟨none, .overflow :: state.eventsRev⟩
    else
      let pushed := byte :: buffer
      if endsFrame pushed then ⟨some [], .frame pushed.reverse :: state.eventsRev⟩
      else ⟨some pushed, state.eventsRev⟩

def feed (limit : Nat) (state : State) (bytes : List UInt8) : State :=
  bytes.foldl (step limit) state

def feedChunks (limit : Nat) (state : State) (chunks : List (List UInt8)) : State :=
  chunks.foldl (feed limit) state

theorem feed_append (limit : Nat) (state : State) (left right : List UInt8) :
    feed limit state (left ++ right) = feed limit (feed limit state left) right := by
  simp [feed, List.foldl_append]

theorem partition (limit : Nat) (state : State) (chunks : List (List UInt8)) :
    feedChunks limit state chunks = feed limit state chunks.flatten := by
  induction chunks generalizing state with
  | nil => rfl
  | cons chunk chunks ih =>
    change feedChunks limit (feed limit state chunk) chunks =
      feed limit state (chunk ++ chunks.flatten)
    rw [ih, feed_append]

def payloads (decode : List UInt8 → List α) (state : State) : List (Except Unit α) :=
  state.eventsRev.reverse.flatMap fun
    | .frame bytes => (decode bytes).map Except.ok
    | .overflow => [Except.error ()]

theorem payload_partition (limit : Nat) (state : State) (chunks : List (List UInt8))
    (decode : List UInt8 → List α) :
    payloads decode (feedChunks limit state chunks) =
      payloads decode (feed limit state chunks.flatten) := by
  rw [partition]

theorem cr_skipped (limit : Nat) (state : State) : step limit state 13 = state := by
  cases state with
  | mk buffer events =>
    cases buffer <;> simp [step]

theorem normalize_cr (limit : Nat) (state : State) (bytes : List UInt8) :
    feed limit state (bytes.filter (· != 13)) = feed limit state bytes := by
  induction bytes generalizing state with
  | nil => rfl
  | cons byte bytes ih =>
    by_cases cr : byte = 13
    · subst byte
      simpa [List.filter_cons, feed, cr_skipped] using ih state
    · have h : (byte != (13 : UInt8)) = true := by simpa using cr
      simpa [List.filter_cons, h, feed] using ih (step limit state byte)

theorem push_pending (limit : Nat) (buffer : List UInt8) (events : List Event) (byte : UInt8)
    (notCR : byte ≠ 13) (below : buffer.length < limit) (pending : endsFrame (byte :: buffer) = false) :
    step limit ⟨some buffer, events⟩ byte = ⟨some (byte :: buffer), events⟩ := by
  simp [step, notCR, Nat.ne_of_lt below, pending]

theorem second_lf (limit : Nat) (buffer : List UInt8) (events : List Event)
    (below : (10 :: buffer).length < limit) :
    step limit ⟨some (10 :: buffer), events⟩ 10 =
      ⟨some [], .frame (buffer.reverse ++ [10, 10]) :: events⟩ := by
  have within := Nat.ne_of_lt below
  simp only [List.length_cons] at within
  simp [step, within, endsFrame, List.reverse_cons, List.append_assoc]

def bounded (limit : Nat) (state : State) : Prop :=
  match state.bufferRev with
  | none => True
  | some buffer => buffer.length ≤ limit

theorem step_bounded (limit : Nat) (state : State) (byte : UInt8)
    (within : bounded limit state) : bounded limit (step limit state byte) := by
  cases state with
  | mk buffer events =>
    cases buffer with
    | none => trivial
    | some buffer =>
      have within : buffer.length ≤ limit := within
      by_cases cr : byte = 13
      · simpa [cr_skipped, cr, bounded] using within
      by_cases full : buffer.length = limit
      · simp [step, cr, full, bounded]
      cases ending : endsFrame (byte :: buffer)
      · simp [step, cr, full, ending, bounded]
        omega
      · simp [step, cr, full, ending, bounded]

theorem feed_bounded (limit : Nat) (state : State) (bytes : List UInt8)
    (within : bounded limit state) : bounded limit (feed limit state bytes) := by
  induction bytes generalizing state with
  | nil => exact within
  | cons byte bytes ih =>
    exact ih (step limit state byte) (step_bounded limit state byte within)

theorem stopped (limit : Nat) (events : List Event) (bytes : List UInt8) :
    feed limit ⟨none, events⟩ bytes = ⟨none, events⟩ := by
  induction bytes with
  | nil => rfl
  | cons byte bytes ih => exact ih

theorem overflow_stops (limit : Nat) (buffer : List UInt8) (events : List Event)
    (byte : UInt8) (rest : List UInt8) (notCR : byte ≠ 13) (full : buffer.length = limit) :
    feed limit ⟨some buffer, events⟩ (byte :: rest) = ⟨none, .overflow :: events⟩ := by
  change feed limit (step limit ⟨some buffer, events⟩ byte) rest = _
  rw [show step limit ⟨some buffer, events⟩ byte = ⟨none, .overflow :: events⟩ by
    simp [step, notCR, full]]
  exact stopped limit (.overflow :: events) rest

theorem repeated_body (limit n : Nat) (buffer : List UInt8) (events : List Event)
    (within : n + buffer.length ≤ limit) :
    feed limit ⟨some buffer, events⟩ (List.replicate n (120 : UInt8)) =
      ⟨some (List.replicate n (120 : UInt8) ++ buffer), events⟩ := by
  induction n generalizing buffer with
  | zero => rfl
  | succ n ih =>
    have below : buffer.length < limit := by omega
    have pending : endsFrame (120 :: buffer) = false := by cases buffer <;> rfl
    change feed limit (step limit ⟨some buffer, events⟩ 120) (List.replicate n 120) = _
    rw [push_pending limit buffer events 120 (by decide) below pending, ih]
    · rw [List.replicate_succ']
      simp
    · simp only [List.length_cons]
      omega

theorem cap_witness (limit : Nat) (rest : List UInt8) :
    feed limit initial (List.replicate limit (120 : UInt8)) =
      ⟨some (List.replicate limit 120), []⟩ ∧
    feed limit initial (List.replicate limit (120 : UInt8) ++ 13 :: 10 :: rest) =
      ⟨none, [.overflow]⟩ := by
  have full := repeated_body limit limit [] [] (by simp)
  have first : feed limit initial (List.replicate limit (120 : UInt8)) =
      ⟨some (List.replicate limit 120), []⟩ := by simpa [initial] using full
  refine ⟨first, ?_⟩
  rw [feed_append, first]
  change feed limit (step limit ⟨some (List.replicate limit 120), []⟩ 13)
    (10 :: rest) = _
  rw [cr_skipped]
  exact overflow_stops limit _ [] 10 rest (by decide) (by simp)

theorem production_cap (rest : List UInt8) :
    feed maxBufferBytes initial (List.replicate 4194304 (120 : UInt8)) =
      ⟨some (List.replicate 4194304 120), []⟩ ∧
    feed maxBufferBytes initial (List.replicate 4194304 (120 : UInt8) ++ 13 :: 10 :: rest) =
      ⟨none, [.overflow]⟩ :=
  cap_witness maxBufferBytes rest

theorem wire_fixtures :
    feedChunks maxBufferBytes initial [[100, 97, 116, 97, 58, 195], [169, 13, 10], [], [13], [10]] =
      ⟨some [], [.frame [100, 97, 116, 97, 58, 195, 169, 10, 10]]⟩ ∧
    feed maxBufferBytes initial [100, 97, 116, 97, 58, 120, 10, 10, 58, 10, 10] =
      ⟨some [], [.frame [58, 10, 10], .frame [100, 97, 116, 97, 58, 120, 10, 10]]⟩ ∧
    feed maxBufferBytes initial [100, 97, 116, 97, 58, 120, 13, 10, 10] =
      ⟨some [], [.frame [100, 97, 116, 97, 58, 120, 10, 10]]⟩ ∧
    feed maxBufferBytes initial [100, 97, 116, 97, 58, 120, 13, 10] =
      ⟨some [10, 120, 58, 97, 116, 97, 100], []⟩ := by decide

theorem boundary_fixtures :
    feed 8 initial [100, 97, 116, 97, 58, 120, 120] =
      ⟨some [120, 120, 58, 97, 116, 97, 100], []⟩ ∧
    feed 8 initial [100, 97, 116, 97, 58, 10, 10] =
      ⟨some [], [.frame [100, 97, 116, 97, 58, 10, 10]]⟩ ∧
    feed 8 initial [100, 97, 116, 97, 58, 13, 10, 13, 10] =
      ⟨some [], [.frame [100, 97, 116, 97, 58, 10, 10]]⟩ ∧
    feed 8 initial [100, 97, 116, 97, 58, 120, 120, 120] =
      ⟨some [120, 120, 120, 58, 97, 116, 97, 100], []⟩ ∧
    feed 8 initial [100, 97, 116, 97, 58, 120, 10, 10] =
      ⟨some [], [.frame [100, 97, 116, 97, 58, 120, 10, 10]]⟩ ∧
    feed 8 initial [100, 97, 116, 97, 58, 120, 13, 10, 13, 10] =
      ⟨some [], [.frame [100, 97, 116, 97, 58, 120, 10, 10]]⟩ ∧
    feed 8 initial [100, 97, 116, 97, 58, 120, 120, 120, 120] =
      ⟨none, [.overflow]⟩ ∧
    feed 8 initial [100, 97, 116, 97, 58, 120, 120, 10, 10] =
      ⟨none, [.overflow]⟩ ∧
    feed 8 initial [100, 97, 116, 97, 58, 120, 120, 13, 10, 13, 10] =
      ⟨none, [.overflow]⟩ := by decide

end Forge.Framing
