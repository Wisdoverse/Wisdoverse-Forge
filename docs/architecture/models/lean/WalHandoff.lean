import Std

namespace Forge.WalHandoff

inductive Phase
  | pending | sent | stored | confirmed
  deriving DecidableEq

structure State where
  phase : Phase
  wal : Bool
  attempts : Nat
  copies : Nat

def initial : State := ⟨.pending, true, 0, 0⟩

inductive Step (legacy : Bool) : State → State → Prop
  | send : Step legacy ⟨.pending, true, a, c⟩ ⟨.sent, true, a + 1, c⟩
  | store : Step legacy ⟨.sent, true, a, c⟩ ⟨.stored, true, a, c + 1⟩
  | receive : legacy = false →
      Step legacy ⟨.stored, true, a, c⟩ ⟨.confirmed, true, a, c⟩
  | retain : p ≠ .pending →
      Step legacy ⟨p, true, a, c⟩ ⟨.pending, true, a, c⟩
  | remove : (legacy = false ∧ p = .confirmed) ∨ (legacy = true ∧ (p = .sent ∨ p = .stored)) →
      Step legacy ⟨p, true, a, c⟩ ⟨p, false, a, c⟩
  | stutter : Step legacy s s

inductive Reachable (legacy : Bool) : State → Prop
  | start : Reachable legacy initial
  | next : Reachable legacy s → Step legacy s t → Reachable legacy t

def NoLoss (s : State) : Prop := s.wal = true ∨ 0 < s.copies

def ConfirmedRemoval (s : State) : Prop := s.wal = true ∨ s.phase = .confirmed

private def invariant (s : State) : Prop :=
  s.copies ≤ s.attempts ∧
  (s.phase = .sent → s.copies < s.attempts) ∧
  ((s.phase = .stored ∨ s.phase = .confirmed) → 0 < s.copies) ∧
  ConfirmedRemoval s

private theorem preserve (step : Step false s t) (h : invariant s) : invariant t := by
  cases step <;> simp_all [invariant, ConfirmedRemoval] <;> omega

private theorem reachableInvariant (h : Reachable false s) : invariant s := by
  induction h with
  | start => simp [initial, invariant, ConfirmedRemoval]
  | next _ step ih => exact preserve step ih

theorem noLoss (h : Reachable false s) : NoLoss s := by
  have inv := reachableInvariant h
  rcases inv.2.2.2 with wal | confirmed
  · exact Or.inl wal
  · exact Or.inr (inv.2.2.1 (Or.inr confirmed))

theorem confirmedRemoval (h : Reachable false s) : ConfirmedRemoval s :=
  (reachableInvariant h).2.2.2

theorem copiesBounded (h : Reachable false s) : s.copies ≤ s.attempts :=
  (reachableInvariant h).1

theorem copyBoundAttained (n : Nat) : Reachable false ⟨.pending, true, n, n⟩ := by
  induction n with
  | zero => exact .start
  | succ n ih => exact .next (.next (.next ih .send) .store) (.retain (by decide))

theorem duplicateAcceptance : Reachable false ⟨.stored, true, 2, 2⟩ :=
  .next (.next (copyBoundAttained 1) .send) .store

theorem healthyRemoval : Reachable false ⟨.confirmed, false, 1, 1⟩ :=
  .next (.next (.next (.next .start .send) .store) (.receive rfl)) (.remove (Or.inl ⟨rfl, rfl⟩))

theorem legacyPrematureRemoval :
    Reachable true ⟨.sent, false, 1, 0⟩ ∧ ¬ NoLoss ⟨.sent, false, 1, 0⟩ := by
  exact ⟨.next (.next .start .send) (.remove (Or.inr ⟨rfl, Or.inl rfl⟩)), by simp [NoLoss]⟩

end Forge.WalHandoff
