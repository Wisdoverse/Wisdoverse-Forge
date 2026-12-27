import Init

namespace Forge.TaskStatus

inductive Status where
  | backlog | queued | working | blocked | completed | failed | canceled
  deriving DecidableEq

open Status

def rustCanMove (before after : Status) : Bool :=
  match before with
  | backlog => decide (after = backlog ∨ after = queued ∨ after = canceled)
  | queued => decide (after = backlog ∨ after = queued ∨ after = working ∨
      after = blocked ∨ after = canceled)
  | working => decide (after = blocked ∨ after = completed ∨ after = failed)
  | blocked => decide (after = backlog ∨ after = queued ∨ after = working ∨
      after = blocked ∨ after = completed ∨ after = canceled)
  | completed => false
  | failed => decide (after = backlog ∨ after = blocked)
  | canceled => decide (after = backlog ∨ after = blocked ∨ after = canceled)

def triggerAllows (before after : Status) : Bool :=
  match before with
  | backlog => decide (after = queued ∨ after = canceled)
  | queued => decide (after = backlog ∨ after = working ∨ after = blocked ∨ after = canceled)
  | working => decide (after = blocked ∨ after = completed ∨ after = failed)
  | blocked => decide (after = backlog ∨ after = queued ∨ after = working ∨
      after = completed ∨ after = canceled)
  | completed => false
  | failed => decide (after = backlog ∨ after = blocked)
  | canceled => decide (after = backlog ∨ after = blocked)

def dbAllows (before after : Status) : Bool :=
  decide (before = after) || triggerAllows before after

theorem distinctMovesAgree (before after : Status) :
    before ≠ after → rustCanMove before after = dbAllows before after := by
  cases before <;> cases after <;> decide

theorem writeDisagreement (before after : Status) :
    rustCanMove before after ≠ dbAllows before after ↔
      before = after ∧ (before = working ∨ before = completed ∨ before = failed) := by
  cases before <;> cases after <;> decide

theorem dbOnlyDisagreement (before after : Status) :
    rustCanMove before after = true → dbAllows before after = true := by
  cases before <;> cases after <;> decide

def Absorbing (before : Status) : Prop :=
  ∀ after, dbAllows before after = true → after = before

theorem absorbingIff (status : Status) : Absorbing status ↔ status = completed := by
  constructor
  · intro stays
    cases status
    · exact nomatch stays queued rfl
    · exact nomatch stays working rfl
    · exact nomatch stays completed rfl
    · exact nomatch stays backlog rfl
    · rfl
    · exact nomatch stays backlog rfl
    · exact nomatch stays backlog rfl
  · rintro rfl after allowed
    cases after <;> first | rfl | exact nomatch allowed

inductive Trace (start : Status) : Status → Prop where
  | empty : Trace start start
  | step : Trace start before → dbAllows before after = true → Trace start after

theorem completedTrace (trace : Trace start finish) (started : start = completed) :
    finish = completed := by
  induction trace with
  | empty => exact started
  | step _ allowed previous =>
    rw [previous] at allowed
    exact (absorbingIff completed).mpr rfl _ allowed

def isClosed (status : Status) : Bool :=
  decide (status = completed ∨ status = failed ∨ status = canceled)

theorem closedCanReopen :
    isClosed failed = true ∧ isClosed canceled = true ∧
      dbAllows failed backlog = true ∧ dbAllows canceled backlog = true ∧
      isClosed backlog = false := by decide

theorem reachableFromBacklog (status : Status) : Trace backlog status := by
  have queuedPath : Trace backlog queued := .step .empty rfl
  have workingPath : Trace backlog working := .step queuedPath rfl
  cases status
  · exact .empty
  · exact queuedPath
  · exact workingPath
  · exact .step queuedPath rfl
  · exact .step workingPath rfl
  · exact .step workingPath rfl
  · exact .step .empty rfl

inductive Reason where
  | waitingApproval | waitingVerification | other
  deriving DecidableEq

inductive Admission where
  | accepted | approvalRequired | refused
  deriving DecidableEq

def retryAdmission (status : Status) (reason : Reason) (approval retryable : Bool) : Admission :=
  if status = blocked ∧ reason = .waitingApproval ∧ approval = true then .approvalRequired
  else if status = failed ∨ status = canceled ∨
      (status = blocked ∧ (retryable = true ∨ reason = .waitingVerification)) then .accepted
  else .refused

theorem retryAdmissionExact (status : Status) (reason : Reason) (approval retryable : Bool) :
    (retryAdmission status reason approval retryable = .approvalRequired ↔
      status = blocked ∧ reason = .waitingApproval ∧ approval = true) ∧
    (retryAdmission status reason approval retryable = .accepted ↔
      status = failed ∨ status = canceled ∨
        (status = blocked ∧ (retryable = true ∨ reason = .waitingVerification) ∧
          (reason ≠ .waitingApproval ∨ approval = false))) ∧
    (retryAdmission status reason approval retryable = .refused ↔
      (status = backlog ∨ status = queued ∨ status = working ∨ status = completed) ∨
        (status = blocked ∧ retryable = false ∧ reason ≠ .waitingVerification ∧
          (reason ≠ .waitingApproval ∨ approval = false))) := by
  cases status <;> cases reason <;> cases approval <;> cases retryable <;> decide

inductive ResetLane where
  | backlog | missingInput | approval | parent | dependency
  deriving DecidableEq

def resetLane (missingInput approval unfinishedParent unfinishedDependency : Bool) : ResetLane :=
  if missingInput then .missingInput
  else if approval then .approval
  else if unfinishedParent then .parent
  else if unfinishedDependency then .dependency
  else .backlog

theorem resetLaneExact (missing approval parent dependency : Bool) :
    let lane := resetLane missing approval parent dependency
    (lane = .missingInput ↔ missing = true) ∧
    (lane = .approval ↔ missing = false ∧ approval = true) ∧
    (lane = .parent ↔ missing = false ∧ approval = false ∧ parent = true) ∧
    (lane = .dependency ↔ missing = false ∧ approval = false ∧ parent = false ∧ dependency = true) ∧
    (lane = .backlog ↔ missing = false ∧ approval = false ∧ parent = false ∧ dependency = false) := by
  cases missing <;> cases approval <;> cases parent <;> cases dependency <;> decide

def ResetLane.status (lane : ResetLane) : Status :=
  if lane = .backlog then Status.backlog else blocked

theorem admittedResetAllows (status : Status) (reason : Reason)
    (missing approval retryable parent dependency : Bool)
    (admitted : retryAdmission status reason approval retryable = .accepted) :
    let target := (resetLane missing approval parent dependency).status
    rustCanMove status target = true ∧ dbAllows status target = true := by
  rcases (retryAdmissionExact status reason approval retryable).2.1.mp admitted with
    atFailed | atCanceled | ⟨atBlocked, _⟩
  · subst status
    dsimp
    cases resetLane missing approval parent dependency <;> decide
  · subst status
    dsimp
    cases resetLane missing approval parent dependency <;> decide
  · subst status
    dsimp
    cases resetLane missing approval parent dependency <;> decide

end Forge.TaskStatus
