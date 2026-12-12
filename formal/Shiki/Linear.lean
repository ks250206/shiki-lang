import Std

/- The rules used for linear arithmetic certificates. The generated Lean
   proofs instantiate these rules with the actual rows and multipliers.
   The compiler and SMT-LIB translation remain outside this model. -/
namespace Shiki.Linear

theorem boolInput (b : Bool) : ∃ x : Int, (x ≤ 0 ↔ b = true) := by
  cases b
  · exact ⟨1, by decide⟩
  · exact ⟨0, by decide⟩

theorem splitChoice (p : Prop) [Decidable p] (x a b : Int) :
    x = (if p then a else b) ↔ (p ∧ x = a) ∨ (¬ p ∧ x = b) := by
  by_cases h : p <;> simp [h]

theorem strict (x y : Int) : x < y ↔ x - y + 1 ≤ 0 := by omega

theorem complement (x : Int) : ¬ (x ≤ 0) ↔ 1 - x ≤ 0 := by omega

theorem combine {a b : Int} (n : Nat) (left : a ≤ 0) (right : b ≤ 0) :
    (n : Int) * a + b ≤ 0 := by
  have := Int.mul_nonpos_of_nonneg_of_nonpos (Int.ofNat_nonneg n) left
  omega

-- An arbitrary nonnegative linear combination of valid inequalities.
def weighted : List (Nat × Int) → Int
  | [] => 0
  | (n, a) :: tail => n * a + weighted tail

theorem refutation (rows : List (Nat × Int))
    (positive : 0 < weighted rows) : ¬ ∀ p ∈ rows, p.2 ≤ 0 := by
  intro valid
  suffices weighted rows ≤ 0 by omega
  clear positive
  induction rows with
  | nil => exact Int.le_refl _
  | cons row tail ih =>
    obtain ⟨n, a⟩ := row
    apply combine
    · exact valid (n, a) (by simp)
    · exact ih (fun p h => valid p (by simp [h]))

end Shiki.Linear
