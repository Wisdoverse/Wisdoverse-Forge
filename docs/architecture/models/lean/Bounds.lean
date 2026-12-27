import Init.Omega

namespace Forge.Bounds

private theorem absDifferenceLe (a b : Int) (limit : Nat) :
    (a - b).natAbs ≤ limit ↔ b - (limit : Int) ≤ a ∧ a ≤ b + (limit : Int) := by
  rw [← Int.ofNat_le]
  by_cases h : 0 ≤ a - b
  · rw [Int.natAbs_of_nonneg h]
    omega
  · rw [Int.ofNat_natAbs_of_nonpos (by omega : a - b ≤ 0)]
    omega

theorem signed64DifferenceFitsUnsigned64 (a b : Int)
    (ha : -9223372036854775808 ≤ a ∧ a ≤ 9223372036854775807)
    (hb : -9223372036854775808 ≤ b ∧ b ≤ 9223372036854775807) :
    (a - b).natAbs ≤ 18446744073709551615 := by
  apply (absDifferenceLe a b _).2
  omega

theorem signed64DifferenceAtExtrema :
    ((9223372036854775807 : Int) - (-9223372036854775808)).natAbs =
      18446744073709551615 := by
  decide

theorem withinFiveMinutes (timestamp now : Int) :
    (now - timestamp).natAbs ≤ 300 ↔
      now - 300 ≤ timestamp ∧ timestamp ≤ now + 300 := by
  rw [absDifferenceLe]
  omega

theorem fiveMinuteEdges (now : Int) :
    (now - (now - 300)).natAbs ≤ 300 ∧ (now - (now + 300)).natAbs ≤ 300 ∧
      ¬ (now - (now - 301)).natAbs ≤ 300 ∧ ¬ (now - (now + 301)).natAbs ≤ 300 := by
  simp only [withinFiveMinutes]
  omega

theorem dockerTimeoutRepresentable (seconds : Int) :
    (∃ encoded : Int32, encoded.toInt = seconds) ↔
      -2147483648 ≤ seconds ∧ seconds ≤ 2147483647 := by
  constructor
  · rintro ⟨encoded, rfl⟩
    exact ⟨Int32.le_toInt encoded, Int32.toInt_le encoded⟩
  · intro h
    exact ⟨Int32.ofInt seconds, Int32.toInt_ofInt_of_le h.1 (by omega)⟩

theorem terminalInputByteLimit (size : Nat) :
    ¬ size > 64 * 1024 ∧ size ≤ 256 * 1024 ↔ size ≤ 65536 := by
  omega

theorem transportAllowsOversizedTerminalInput :
    65537 ≤ 256 * 1024 ∧ 65537 > 64 * 1024 := by decide

theorem gzipGrowthLimit (size baseline : Nat) :
    size * 100 ≤ baseline * (100 + 5) ↔ size ≤ baseline * 105 / 100 := by
  exact (Nat.le_div_iff_mul_le (by decide : 0 < 100)).symm

theorem gzipBudgets (entry total baseEntry baseTotal : Nat) :
    (¬ entry > 200000 ∧ ¬ total > 823500 ∧
      ¬ entry * 100 > baseEntry * (100 + 5) ∧ ¬ total * 100 > baseTotal * (100 + 5)) ↔
    (entry ≤ min 200000 (baseEntry * 105 / 100) ∧
      total ≤ min 823500 (baseTotal * 105 / 100)) := by
  simp only [Nat.not_lt, gzipGrowthLimit, Nat.le_min]
  omega

theorem absoluteBudgetSuffices (budget baseline : Nat) :
    (∀ size, size ≤ budget → size * 100 ≤ baseline * (100 + 5)) ↔
      budget ≤ baseline * 105 / 100 := by
  constructor
  · intro h
    exact (gzipGrowthLimit budget baseline).mp (h budget (Nat.le_refl budget))
  · intro h size hs
    exact (gzipGrowthLimit size baseline).mpr (Nat.le_trans hs h)

theorem gzipIntegerEdges :
    21 * 100 ≤ 20 * (100 + 5) ∧ ¬ 22 * 100 ≤ 20 * (100 + 5) ∧
      ¬ 20 * 100 ≤ 19 * (100 + 5) ∧ 19 * 100 ≤ 19 * (100 + 5) := by
  decide

theorem coverageFloor (covered total floorHundredths : Nat) (h : 0 < total) :
    floorHundredths ≤ 10000 * covered / total ↔
      floorHundredths * total ≤ 10000 * covered :=
  Nat.le_div_iff_mul_le h

def extensionFloors : List (Nat × Nat) :=
  [(7147, 7714), (7178, 7682), (6932, 7817), (7007, 7566)]

theorem passingExtensionsPassLowerFloor (ts tsTotal tsx tsxTotal low high : Nat)
    (ht : 0 < tsTotal) (hx : 0 < tsxTotal) (order : low ≤ high)
    (tsPass : low ≤ 10000 * ts / tsTotal) (tsxPass : high ≤ 10000 * tsx / tsxTotal) :
    low ≤ 10000 * (ts + tsx) / (tsTotal + tsxTotal) := by
  apply (coverageFloor _ _ _ (by omega)).mpr
  rw [Nat.mul_add, Nat.mul_add]
  exact Nat.add_le_add ((coverageFloor _ _ _ ht).mp tsPass)
    ((coverageFloor _ _ _ hx).mp (Nat.le_trans order tsxPass))

theorem pooledCoverageCanHideFailure :
    extensionFloors.all (fun (tsFloor, tsxFloor) =>
      let ts := tsFloor - 1
      decide (10000 * ts / 10000 < tsFloor ∧
        tsFloor ≤ tsxFloor ∧ tsxFloor ≤ 10000 * (ts + 10000) / 20000)) = true := by
  decide

theorem coverageFloorEdges :
    7147 ≤ 10000 * 7147 / 10000 ∧ ¬ 7147 ≤ 10000 * 71469 / 100000 ∧
      7566 ≤ 10000 * 7566 / 10000 ∧ ¬ 7566 ≤ 10000 * 75659 / 100000 := by
  decide

end Forge.Bounds
