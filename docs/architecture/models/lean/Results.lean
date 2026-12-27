import Std

namespace Forge.Results

structure Case where
  skipped : Bool
  failure : Bool
  error : Bool
  deriving DecidableEq

def ignored (inventory : List Bool) : Nat :=
  (inventory.filter id).length

def selected (inventory : List Bool) : Nat :=
  inventory.length - ignored inventory

def completed (cases : List Case) : List Case :=
  cases.filter fun c => !c.skipped

def failed (cases : List Case) : Nat :=
  ((completed cases).filter fun c => c.failure || c.error).length

def passed (cases : List Case) : Nat :=
  (completed cases).length - failed cases

def notRun (inventory : List Bool) (cases : List Case) : Nat :=
  selected inventory - (completed cases).length

def accepts (inventory : List Bool) (cases : List Case) : Prop :=
  passed cases ≠ 0 ∧ failed cases = 0 ∧ (completed cases).length = selected inventory

theorem filter_bound {α : Type} (keep : α → Bool) (xs : List α) :
    (xs.filter keep).length ≤ xs.length := by
  induction xs with
  | nil => simp
  | cons x rest ih =>
    cases h : keep x <;> simp [h] at * <;> omega

theorem selected_counts_nonignored (inventory : List Bool) :
    selected inventory = (inventory.filter fun b => !b).length := by
  induction inventory with
  | nil => rfl
  | cons b rest ih =>
    have bound := filter_bound id rest
    cases b <;> simp [selected, ignored] at * <;> omega

theorem inventory_partition (inventory : List Bool) :
    selected inventory + ignored inventory = inventory.length := by
  have bound := filter_bound id inventory
  unfold selected ignored
  omega

theorem completed_partition (cases : List Case) :
    passed cases + failed cases = (completed cases).length := by
  have bound := filter_bound (fun c : Case => c.failure || c.error) (completed cases)
  unfold passed failed
  omega

theorem selected_accounting (inventory : List Bool) (cases : List Case) :
    passed cases + failed cases + notRun inventory cases =
      max (selected inventory) (completed cases).length := by
  rw [completed_partition]
  unfold notRun
  omega

theorem selected_partition_iff (inventory : List Bool) (cases : List Case) :
    passed cases + failed cases + notRun inventory cases = selected inventory ↔
      (completed cases).length ≤ selected inventory := by
  rw [selected_accounting]
  omega

theorem inventory_partition_iff (inventory : List Bool) (cases : List Case) :
    passed cases + failed cases + ignored inventory + notRun inventory cases =
      inventory.length ↔ (completed cases).length ≤ selected inventory := by
  have inv := inventory_partition inventory
  have chosen := selected_partition_iff inventory cases
  constructor
  · intro h
    apply chosen.mp
    omega
  · intro h
    have eq := chosen.mpr h
    omega

theorem missing_count_iff (inventory : List Bool) (cases : List Case) :
    0 < notRun inventory cases ↔ (completed cases).length < selected inventory := by
  unfold notRun
  omega

theorem accepts_iff (inventory : List Bool) (cases : List Case) :
    accepts inventory cases ↔
      0 < selected inventory ∧ failed cases = 0 ∧ passed cases = selected inventory := by
  have done := completed_partition cases
  unfold accepts
  omega

theorem mismatch_rejected (inventory : List Bool) (cases : List Case)
    (mismatch : (completed cases).length ≠ selected inventory) :
    ¬ accepts inventory cases := by
  exact fun h => mismatch h.2.2

theorem skipped_case_has_no_effect (c : Case) (rest : List Case) (h : c.skipped = true) :
    completed (c :: rest) = completed rest := by
  simp [completed, h]

theorem failure_and_error_count_once (rest : List Case) :
    failed (⟨false, true, true⟩ :: rest) = failed rest + 1 := by
  simp [failed, completed]

theorem ignore_flag_increases_ignored_only (inventory : List Bool) :
    ignored (true :: inventory) = ignored inventory + 1 ∧
      selected (true :: inventory) = selected inventory := by
  have bound := filter_bound id inventory
  simp [selected, ignored]

theorem undercount_witness :
    ignored [true, false, false] = 1 ∧
    passed [⟨false, false, false⟩, ⟨true, false, false⟩] = 1 ∧
    notRun [true, false, false] [⟨false, false, false⟩, ⟨true, false, false⟩] = 1 ∧
    ¬ accepts [true, false, false] [⟨false, false, false⟩, ⟨true, false, false⟩] := by
  unfold accepts
  decide

theorem overcount_witness :
    notRun [false] [⟨false, false, false⟩, ⟨false, false, false⟩] = 0 ∧
    passed [⟨false, false, false⟩, ⟨false, false, false⟩] = 2 ∧
    ¬ accepts [false] [⟨false, false, false⟩, ⟨false, false, false⟩] := by
  unfold accepts
  decide

theorem empty_selection_rejected : ¬ accepts [true] [] := by
  unfold accepts
  decide

abbrev CaseId := Option String × Option String

section Identity

variable (inventory : List ((String × String) × Bool)) (junit : List (CaseId × Case))

def selectedIds : List CaseId :=
  (inventory.filter fun row => !row.2).map fun row => (some row.1.1, some row.1.2)

def completedIds : List CaseId :=
  (junit.filter fun row => !row.2.skipped).map Prod.fst

def acceptsByIdentity : Prop :=
  passed (junit.map Prod.snd) ≠ 0 ∧ failed (junit.map Prod.snd) = 0 ∧
    ∀ id, (selectedIds inventory).count id - (completedIds junit).count id = 0 ∧
      (completedIds junit).count id - (selectedIds inventory).count id = 0

theorem acceptsByIdentity_iff :
    acceptsByIdentity inventory junit ↔
      passed (junit.map Prod.snd) ≠ 0 ∧ failed (junit.map Prod.snd) = 0 ∧
        (selectedIds inventory).Perm (completedIds junit) := by
  simp only [acceptsByIdentity, List.perm_iff_count]
  constructor <;> rintro ⟨hp, hf, h⟩ <;> refine ⟨hp, hf, fun id => ?_⟩
  · have := h id
    omega
  · simp [h id]

theorem acceptsByIdentity_preserves_counts (h : acceptsByIdentity inventory junit) :
    0 < selected (inventory.map Prod.snd) ∧
      passed (junit.map Prod.snd) = selected (inventory.map Prod.snd) := by
  obtain ⟨hp, hf, ids⟩ := (acceptsByIdentity_iff inventory junit).mp h
  have lengths := ids.length_eq
  simp [selectedIds, completedIds] at lengths
  have old : accepts (inventory.map Prod.snd) (junit.map Prod.snd) := by
    refine ⟨hp, hf, ?_⟩
    rw [selected_counts_nonignored]
    simpa [completed, List.filter_map, Function.comp_def] using lengths.symm
  obtain ⟨nonempty, _, totals⟩ := (accepts_iff _ _).mp old
  exact ⟨nonempty, totals⟩

theorem acceptsByIdentity_order_independent {otherInventory otherJunit}
    (hi : inventory.Perm otherInventory) (hj : junit.Perm otherJunit) :
    acceptsByIdentity inventory junit ↔ acceptsByIdentity otherInventory otherJunit := by
  have chosen : (selectedIds inventory).Perm (selectedIds otherInventory) := by
    unfold selectedIds
    exact (hi.filter _).map _
  have observed : (completedIds junit).Perm (completedIds otherJunit) := by
    unfold completedIds
    exact (hj.filter _).map _
  have done := (hj.map Prod.snd).filter fun c => !c.skipped
  have hf : failed (junit.map Prod.snd) = failed (otherJunit.map Prod.snd) := by
    unfold failed
    exact (done.filter _).length_eq
  have hp : passed (junit.map Prod.snd) = passed (otherJunit.map Prod.snd) := by
    simp only [passed, completed, hf, done.length_eq]
  rw [acceptsByIdentity_iff, acceptsByIdentity_iff, hp, hf]
  constructor <;> rintro ⟨p, f, ids⟩ <;> refine ⟨p, f, ?_⟩
  · exact chosen.symm.trans (ids.trans observed)
  · exact chosen.trans (ids.trans observed.symm)

end Identity

theorem label_mismatch_witness :
    let inventory := [(("suite", "selected"), false), (("suite", "ignored"), true)]
    let junit := [((some "suite", some "ignored"), (⟨false, false, false⟩ : Case))]
    accepts (inventory.map Prod.snd) (junit.map Prod.snd) ∧
      ¬ acceptsByIdentity inventory junit := by
  dsimp
  constructor
  · unfold accepts
    decide
  · intro h
    have missing := (h.2.2 (some "suite", some "selected")).1
    exact (by decide : ¬ (1 : Nat) = 0) missing

end Forge.Results
