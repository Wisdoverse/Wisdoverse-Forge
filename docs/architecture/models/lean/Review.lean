import Std

namespace Forge.Review

inductive ReviewState where
  | pending | inReview | approved | changesRequested

inductive Verdict where
  | approve
  | reject (actor text : String)

structure Comment where
  actor : String
  text : String
  file : Option String
  line : Option Int

structure Snapshot (TaskState : Type) where
  review : ReviewState
  task : TaskState
  comments : List Comment

inductive Outcome where
  | committed | taskUpdateFailed

def stageReview (before : Snapshot α) (verdict : Verdict) : Snapshot α :=
  { before with review := match verdict with
    | .approve => .approved
    | .reject _ _ => .changesRequested }

def stageTask (staged : Snapshot α) (nextTask : α)
    (taskUpdateAllowed : Bool) : Option (Snapshot α) :=
  if taskUpdateAllowed then some { staged with task := nextTask } else none

def stageFeedback (staged : Snapshot α) (verdict : Verdict) : Snapshot α :=
  match verdict with
  | .approve => staged
  | .reject actor text =>
    { staged with comments := staged.comments ++ [⟨actor, text, none, none⟩] }

inductive TaskState where
  | review | completed | changesRequested

def apply (before : Snapshot TaskState) (verdict : Verdict)
    (taskUpdateAllowed : Bool) : Outcome × Snapshot TaskState :=
  let nextTask := match verdict with
    | .approve => .completed
    | .reject _ _ => .changesRequested
  match stageTask (stageReview before verdict) nextTask taskUpdateAllowed with
  | none => (.taskUpdateFailed, before)
  | some staged => (.committed, stageFeedback staged verdict)

theorem approve_commits (before : Snapshot TaskState) :
    apply before .approve true = (.committed, ⟨.approved, .completed, before.comments⟩) := by
  cases before
  rfl

theorem reject_commits (before : Snapshot TaskState) (actor text : String) :
    apply before (.reject actor text) true =
      (.committed, ⟨.changesRequested, .changesRequested,
        before.comments ++ [⟨actor, text, none, none⟩]⟩) := by
  cases before
  rfl

theorem reject_adds_one (before : Snapshot TaskState) (actor text : String) :
    (apply before (.reject actor text) true).2.comments.length = before.comments.length + 1 := by
  rw [reject_commits]
  simp

theorem task_failure_rolls_back (before : Snapshot TaskState) (verdict : Verdict) :
    apply before verdict false = (.taskUpdateFailed, before) := by
  cases verdict <;> rfl

private def existing : Comment := ⟨"original actor", "existing", some "demo.rs", some 7⟩

theorem pending_rejection_commits :
    apply ⟨.pending, .review, [existing]⟩ (.reject "reviewer" "fix it") true =
      (.committed, ⟨.changesRequested, .changesRequested,
        [existing, ⟨"reviewer", "fix it", none, none⟩]⟩) := rfl

theorem in_review_rejection_fails :
    apply ⟨.inReview, .review, [existing]⟩ (.reject "reviewer" "fix it") false =
      (.taskUpdateFailed, ⟨.inReview, .review, [existing]⟩) := rfl

theorem in_review_approval_commits :
    apply ⟨.inReview, .review, [existing]⟩ .approve true =
      (.committed, ⟨.approved, .completed, [existing]⟩) := rfl

end Forge.Review
