/- Support for Lean statements exported from general verification
   conditions (ADR 0095). SMT-LIB arrays are total functions, `store`
   updates one point, and `shiki_auto` is the tactic pipeline tried on
   every exported obligation before it is reported as closed. Nothing here
   is assumed: every lemma is proved. -/
namespace Shiki.Core

/-- SMT-LIB `(store a i v)` on the function reading of arrays. -/
def store {α β : Type} [DecidableEq α] (a : α → β) (i : α) (v : β) : α → β :=
  fun j => if j = i then v else a j

@[simp] theorem store_same {α β : Type} [DecidableEq α] (a : α → β) (i : α) (v : β) :
    store a i v i = v := by
  simp [store]

@[simp] theorem store_other {α β : Type} [DecidableEq α] (a : α → β) {i j : α} (v : β)
    (h : j ≠ i) : store a i v j = a j := by
  simp [store, h]

theorem sq_nonneg (a : Int) : 0 ≤ a * a := by
  rcases Int.le_total 0 a with h | h
  · exact Int.mul_nonneg h h
  · exact Int.mul_nonneg_of_nonpos_of_nonpos h h

/-- A product hint: both factors nonnegative gives a nonnegative product. -/
theorem mul_nonneg_of (a b : Int) : 0 ≤ a → 0 ≤ b → 0 ≤ a * b :=
  fun ha hb => Int.mul_nonneg ha hb

/-- Linear integer arithmetic, then simplification, then `grind` (with its
    congruence closure, case splits and commutative ring normalisation). -/
syntax "shiki_auto" : tactic
macro_rules
  | `(tactic| shiki_auto) =>
    `(tactic| first
      | omega
      | (simp_all; done)
      | (simp_all; omega)
      | grind)

example (x : Int) (h : 0 ≤ x) (h2 : x ≤ 1000) : x * x ≤ 1000000 := by
  have p := mul_nonneg_of (1000 - x) x (by omega) (by omega)
  simp only [Int.sub_mul] at p
  omega

example (a : Int → Int) : store a 3 7 3 = 7 := by simp

end Shiki.Core
