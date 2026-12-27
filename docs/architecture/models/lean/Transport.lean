import Std

namespace Forge.Transport

inductive Method where
  | get | delete | post | other
  deriving DecidableEq

structure Counts where
  rateLimited : Nat
  unavailable : Nat
  deriving DecidableEq

inductive Decision where
  | retry (next : Counts)
  | exhausted429
  | exhausted5xx
  | readBody
  deriving DecidableEq

def retryEligible (method : Method) : Bool :=
  match method with
  | .get | .delete => true
  | _ => false

def retryDecision (method : Method) (status : Nat) (counts : Counts) : Decision :=
  if status = 429 ∧ retryEligible method = true then
    if counts.rateLimited ≥ 3 then .exhausted429
    else .retry { counts with rateLimited := counts.rateLimited + 1 }
  else if (status = 502 ∨ status = 503) ∧ retryEligible method = true then
    if counts.unavailable ≥ 2 then .exhausted5xx
    else .retry { counts with unavailable := counts.unavailable + 1 }
  else .readBody

theorem retry_decisions (method : Method) (status : Nat) (counts : Counts) :
    (∀ next, retryDecision method status counts = .retry next ↔
      (method = .get ∨ method = .delete) ∧
        ((status = 429 ∧ counts.rateLimited < 3 ∧
            next = ⟨counts.rateLimited + 1, counts.unavailable⟩) ∨
         ((status = 502 ∨ status = 503) ∧ counts.unavailable < 2 ∧
            next = ⟨counts.rateLimited, counts.unavailable + 1⟩))) ∧
    (retryDecision method status counts = .exhausted429 ↔
      (method = .get ∨ method = .delete) ∧ status = 429 ∧ 3 ≤ counts.rateLimited) ∧
    (retryDecision method status counts = .exhausted5xx ↔
      (method = .get ∨ method = .delete) ∧
        (status = 502 ∨ status = 503) ∧ 2 ≤ counts.unavailable) ∧
    (retryDecision method status counts = .readBody ↔
      (method = .post ∨ method = .other) ∨
        (status ≠ 429 ∧ status ≠ 502 ∧ status ≠ 503)) := by
  cases method <;>
    by_cases h429 : status = 429 <;>
    by_cases h502 : status = 502 <;>
    by_cases h503 : status = 503 <;>
    simp_all [retryDecision, retryEligible] <;>
    by_cases rate : 3 ≤ counts.rateLimited <;>
    by_cases service : 2 ≤ counts.unavailable <;>
    simp only [rate, service, ite_true, ite_false] <;>
    simp_all [Nat.not_le, eq_comm]

def withinBudget (counts : Counts) : Prop :=
  counts.rateLimited ≤ 3 ∧ counts.unavailable ≤ 2

def remainingRetries (counts : Counts) : Nat :=
  5 - counts.rateLimited - counts.unavailable

theorem retry_spends_one {method : Method} {status : Nat} {before after : Counts}
    (within : withinBudget before)
    (step : retryDecision method status before = .retry after) :
    withinBudget after ∧ remainingRetries after + 1 = remainingRetries before := by
  rcases ((retry_decisions method status before).1 after).1 step with ⟨_, rate | service⟩
  · rcases rate with ⟨_, _, rfl⟩
    simp_all [withinBudget, remainingRetries]
    omega
  · rcases service with ⟨_, _, rfl⟩
    simp_all [withinBudget, remainingRetries]
    omega

inductive RetryTrace (method : Method) : Counts → List Nat → Counts → Prop where
  | nil (state : Counts) : RetryTrace method state [] state
  | cons {before next after : Counts} {status : Nat} {statuses : List Nat} :
      retryDecision method status before = .retry next →
      RetryTrace method next statuses after →
      RetryTrace method before (status :: statuses) after

theorem trace_budget {method : Method} {before after : Counts} {statuses : List Nat}
    (trace : RetryTrace method before statuses after) (within : withinBudget before) :
    withinBudget after ∧ statuses.length + remainingRetries after = remainingRetries before := by
  induction trace with
  | nil => simp [within]
  | cons step _ ih =>
    obtain ⟨nextWithin, spent⟩ := retry_spends_one within step
    obtain ⟨afterWithin, total⟩ := ih nextWithin
    refine ⟨afterWithin, ?_⟩
    simp only [List.length_cons]
    omega

theorem trace_bound {method : Method} {after : Counts} {statuses : List Nat}
    (trace : RetryTrace method ⟨0, 0⟩ statuses after) : statuses.length ≤ 5 := by
  have total := (trace_budget trace (by simp [withinBudget])).2
  change statuses.length + remainingRetries after = 5 at total
  omega

theorem get_reaches_five :
    RetryTrace .get ⟨0, 0⟩ [429, 429, 429, 502, 502] ⟨3, 2⟩ := by
  exact .cons (next := ⟨1, 0⟩) rfl
    (.cons (next := ⟨2, 0⟩) rfl
      (.cons (next := ⟨3, 0⟩) rfl
        (.cons (next := ⟨3, 1⟩) rfl
          (.cons rfl (.nil ⟨3, 2⟩)))))

theorem post_rate_limit_does_not_retry (counts : Counts) :
    retryDecision .post 429 counts = .readBody := rfl

inductive ProviderClass where
  | credentials | rateLimit | unavailable | requestRejected | internal
  deriving DecidableEq

def classify (status : Nat) : ProviderClass :=
  if status = 401 ∨ status = 403 then .credentials
  else if status = 429 then .rateLimit
  else if status = 408 ∨ (500 ≤ status ∧ status ≤ 599) then .unavailable
  else if 400 ≤ status ∧ status ≤ 499 then .requestRejected
  else .internal

def ProviderClass.matches (category : ProviderClass) (status : Nat) : Prop :=
  match category with
  | .credentials => status = 401 ∨ status = 403
  | .rateLimit => status = 429
  | .unavailable => status = 408 ∨ (500 ≤ status ∧ status ≤ 599)
  | .requestRejected =>
      400 ≤ status ∧ status ≤ 499 ∧ status ≠ 401 ∧ status ≠ 403 ∧
        status ≠ 408 ∧ status ≠ 429
  | .internal => status < 400 ∨ 599 < status

theorem provider_classification (status : Nat) (category : ProviderClass) :
    classify status = category ↔ category.matches status := by
  cases category <;> unfold classify ProviderClass.matches <;>
    split <;> (try split) <;> (try split) <;> (try split) <;> simp_all <;> omega

inductive Policy where
  | prompt | knowledge
  deriving DecidableEq

inductive CodePath where
  | errorCode | topLevelCode
  deriving DecidableEq

structure ProviderResponse where
  status : Nat
  code : Option (CodePath × String)
  retryAfter : Option Nat
  deriving DecidableEq

def clampedHint (seconds : Nat) : Nat := min 300 (max 1 seconds)

def responseFor (policy : Policy) (category : ProviderClass) (hint : Option Nat) : ProviderResponse :=
  let path := match policy with
    | .prompt => CodePath.errorCode
    | .knowledge => CodePath.topLevelCode
  match category with
  | .credentials => ⟨422, some (path, "provider_credentials_rejected"), none⟩
  | .rateLimit => ⟨429, some (path, "provider_rate_limited"), hint.map clampedHint⟩
  | .unavailable =>
      let code := match policy with
        | .prompt => "SERVICE_UNAVAILABLE"
        | .knowledge => "provider_unavailable"
      ⟨503, some (path, code), none⟩
  | .requestRejected => ⟨422, some (path, "provider_request_rejected"), none⟩
  | .internal =>
      let code := match policy with
        | .prompt => some (path, "INTERNAL_ERROR")
        | .knowledge => none
      ⟨500, code, none⟩

def providerResponse (policy : Policy) (status : Nat) (hint : Option Nat) : ProviderResponse :=
  responseFor policy (classify status) hint

theorem provider_response_by_case (policy : Policy) (status : Nat) (hint : Option Nat)
    (category : ProviderClass) (inCase : category.matches status) :
    providerResponse policy status hint = responseFor policy category hint := by
  unfold providerResponse
  rw [(provider_classification status category).2 inCase]

theorem hint_clamp_spec (seconds : Nat) :
    clampedHint seconds = if seconds < 1 then 1 else if 300 < seconds then 300 else seconds := by
  unfold clampedHint
  split
  · rw [Nat.max_eq_left (by omega)]
    decide
  · rw [Nat.max_eq_right (by omega)]
    split
    · exact Nat.min_eq_left (by omega)
    · exact Nat.min_eq_right (by omega)

theorem hint_bounds (seconds : Nat) : 1 ≤ clampedHint seconds ∧ clampedHint seconds ≤ 300 := by
  rw [hint_clamp_spec]
  split <;> (try split) <;> omega

theorem provider_header (policy : Policy) (status : Nat) (hint : Option Nat) :
    (providerResponse policy status hint).retryAfter =
      if status = 429 then hint.map clampedHint else none := by
  have rate := provider_classification status .rateLimit
  cases hc : classify status <;>
    simp_all [providerResponse, responseFor, ProviderClass.matches]

theorem provider_header_presence (policy : Policy) (status : Nat) (hint : Option Nat) :
    (providerResponse policy status hint).retryAfter.isSome = true ↔
      status = 429 ∧ hint.isSome = true := by
  rw [provider_header]
  by_cases rate : status = 429 <;> cases hint <;> simp [rate]

theorem provider_hint_fixtures (policy : Policy) :
    ([none, some 0, some 1, some 120, some 300, some 301, some 18446744073709551615,
       some 11, some 200].map fun hint => (providerResponse policy 429 hint).retryAfter) =
      [none, some 1, some 1, some 120, some 300, some 300, some 300, some 11, some 200] := by
  cases policy <;> rfl

theorem provider_response_fixtures :
    providerResponse .prompt 401 (some 11) = ⟨422, some (.errorCode, "provider_credentials_rejected"), none⟩ ∧
    providerResponse .knowledge 403 (some 200) = ⟨422, some (.topLevelCode, "provider_credentials_rejected"), none⟩ ∧
    providerResponse .prompt 429 (some 11) = ⟨429, some (.errorCode, "provider_rate_limited"), some 11⟩ ∧
    providerResponse .knowledge 429 (some 200) = ⟨429, some (.topLevelCode, "provider_rate_limited"), some 200⟩ ∧
    providerResponse .prompt 408 (some 200) = ⟨503, some (.errorCode, "SERVICE_UNAVAILABLE"), none⟩ ∧
    providerResponse .knowledge 599 (some 11) = ⟨503, some (.topLevelCode, "provider_unavailable"), none⟩ ∧
    providerResponse .prompt 499 none = ⟨422, some (.errorCode, "provider_request_rejected"), none⟩ ∧
    providerResponse .knowledge 400 none = ⟨422, some (.topLevelCode, "provider_request_rejected"), none⟩ ∧
    providerResponse .prompt 302 none = ⟨500, some (.errorCode, "INTERNAL_ERROR"), none⟩ ∧
    providerResponse .knowledge 999 none = ⟨500, none, none⟩ := by
  decide

end Forge.Transport
