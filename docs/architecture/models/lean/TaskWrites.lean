import Std

namespace Forge.TaskWrites

inductive Status
  | backlog | queued | working | blocked | completed | failed | canceled
  deriving DecidableEq

structure RetirementRow where
  org : Nat
  group : Option Nat
  status : Status
  progress : Int
  updatedAt : Int

def eligible (org group : Nat) (cutoff : Int) (row : RetirementRow) : Bool :=
  decide (row.org = org ∧ row.group = some group ∧
    (row.status = .backlog ∨ row.status = .queued) ∧ row.progress = 0 ∧ row.updatedAt < cutoff)

def candidateIds (org group : Nat) (cutoff : Int) (cap : Nat)
    (orderedIds : List Nat) (snapshot : Nat → Option RetirementRow) : List Nat :=
  (orderedIds.filter fun id => (snapshot id).any (eligible org group cutoff)).take cap

def retiredIds (org group : Nat) (cutoff : Int) (cap : Nat)
    (orderedIds : List Nat) (snapshot locked : Nat → Option RetirementRow) : List Nat :=
  (candidateIds org group cutoff cap orderedIds snapshot).filter
    fun id => (locked id).any (eligible org group cutoff)

theorem retired_has_eligible_locked_row
    {id : Nat}
    (h : id ∈ retiredIds org group cutoff cap orderedIds snapshot locked) :
    ∃ row, locked id = some row ∧ row.org = org ∧ row.group = some group ∧
      (row.status = .backlog ∨ row.status = .queued) ∧ row.progress = 0 ∧ row.updatedAt < cutoff := by
  have recheck := (List.mem_filter.mp h).2
  cases hrow : locked id with
  | none => simp [hrow, Option.any] at recheck
  | some row => exact ⟨row, rfl, by simpa [hrow, Option.any, eligible] using recheck⟩

theorem retired_subset_and_cap (org group : Nat) (cutoff : Int) (cap : Nat)
    (orderedIds : List Nat) (snapshot locked : Nat → Option RetirementRow) :
    (∀ id ∈ retiredIds org group cutoff cap orderedIds snapshot locked,
      id ∈ candidateIds org group cutoff cap orderedIds snapshot) ∧
    (retiredIds org group cutoff cap orderedIds snapshot locked).length ≤ cap := by
  constructor
  · intro _ h
    exact (List.mem_filter.mp h).1
  · unfold retiredIds
    refine Nat.le_trans (List.length_filter_le _ _) ?_
    simpa only [candidateIds, List.length_take] using Nat.min_le_left cap _

theorem refreshed_candidate_omitted :
    let snapshot := fun _ => some (⟨1, some 2, .queued, 0, 3⟩ : RetirementRow)
    let locked := fun _ => some (⟨1, some 2, .queued, 0, 4⟩ : RetirementRow)
    candidateIds 1 2 4 1 [9] snapshot = [9] ∧ retiredIds 1 2 4 1 [9] snapshot locked = [] := by
  decide

structure PatchStamp where
  status : Status
  version : Nat

def directGuard (requestedStatus : Option Status) (clearAssignee : Bool) (read : PatchStamp) :
    Option PatchStamp :=
  if requestedStatus.isSome || clearAssignee then some read else none

inductive PatchOutcome
  | updated | conflict | notFound
  deriving DecidableEq

def patchOutcome (guard locked : Option PatchStamp) : PatchOutcome :=
  match guard, locked with
  | none, none => .notFound
  | none, some _ => .updated
  | some _, none => .conflict
  | some read, some row =>
    if row.status = read.status ∧ row.version = read.version then .updated else .conflict

theorem direct_guard_reads_stamp (requestedStatus : Option Status) (clearAssignee : Bool)
    (read : PatchStamp) (h : requestedStatus.isSome = true ∨ clearAssignee = true) :
    directGuard requestedStatus clearAssignee read = some read := by
  simp [directGuard, h]

theorem guarded_patch_compares_both (read locked : PatchStamp) :
    patchOutcome (some read) (some locked) = .updated ↔
      locked.status = read.status ∧ locked.version = read.version := by
  by_cases h : locked.status = read.status ∧ locked.version = read.version
  · simp [patchOutcome, h]
  · simp [patchOutcome, h]

theorem guarded_patch_conflicts_on_either_mismatch (read locked : PatchStamp)
    (h : locked.status ≠ read.status ∨ locked.version ≠ read.version) :
    patchOutcome (some read) (some locked) = .conflict := by
  rcases h with status | version
  · simp [patchOutcome, status]
  · simp [patchOutcome, version]

theorem metadata_patch_ignores_stamp (read locked : PatchStamp) :
    patchOutcome (directGuard none false read) (some locked) = .updated := rfl

def afterUpdates (row : PatchStamp) (statuses : List Status) : PatchStamp :=
  match statuses with
  | [] => row
  | status :: rest => afterUpdates ⟨status, row.version + 1⟩ rest

theorem version_after_updates (read : PatchStamp) (statuses : List Status) :
    (afterUpdates read statuses).version = read.version + statuses.length := by
  induction statuses generalizing read with
  | nil => rfl
  | cons status rest ih =>
    simp only [afterUpdates, ih, List.length_cons]
    omega

theorem guarded_patch_conflicts_after_updates (read : PatchStamp) (statuses : List Status)
    (h : statuses ≠ []) :
    patchOutcome (some read) (some (afterUpdates read statuses)) = .conflict := by
  apply guarded_patch_conflicts_on_either_mismatch
  right
  rw [version_after_updates]
  cases statuses with
  | nil => exact False.elim (h rfl)
  | cons status rest => simp

theorem status_only_would_miss_intervening_updates :
    let read : PatchStamp := ⟨.queued, 0⟩
    let sameStatus := afterUpdates read [.queued]
    let roundTrip := afterUpdates read [.backlog, .queued]
    sameStatus.status = read.status ∧ roundTrip.status = read.status ∧
      patchOutcome (some read) (some sameStatus) = .conflict ∧
      patchOutcome (some read) (some roundTrip) = .conflict := by
  decide

end Forge.TaskWrites
