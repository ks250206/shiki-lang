import Shiki.Core

/- Arrays as the Lean export reads them (ADR 0095): an SMT-LIB array is a
   total function, a Shiki array value is such a function with a length,
   and the multiset of the first `n` cells is counted pointwise. These are
   the definitions behind `store`, constant arrays, pointwise maps and the
   `ms.Int` permutation encoding, with their basic laws proved. -/
namespace Shiki.Arrays

open Shiki.Core

/-- `((as const (Array I E)) v)`. -/
def const {α β : Type} (v : β) : α → β := fun _ => v

/-- `((_ map f) a b)`. -/
def map2 {α β γ δ : Type} (f : β → γ → δ) (a : α → β) (b : α → γ) : α → δ :=
  fun i => f (a i) (b i)

@[simp] theorem const_apply {α β : Type} (v : β) (i : α) : const v i = v := rfl

@[simp] theorem map2_apply {α β γ δ : Type} (f : β → γ → δ) (a : α → β) (b : α → γ) (i : α) :
    map2 f a b i = f (a i) (b i) := rfl

theorem store_store {α β : Type} [DecidableEq α] (a : α → β) (i : α) (v w : β) :
    store (store a i v) i w = store a i w := by
  funext j
  by_cases h : j = i <;> simp [store, h]

theorem store_comm {α β : Type} [DecidableEq α] (a : α → β) {i j : α} (v w : β) (h : i ≠ j) :
    store (store a i v) j w = store (store a j w) i v := by
  funext k
  by_cases hi : k = i
  · have hj : k ≠ j := fun e => h (hi ▸ e)
    simp [store, hi, hj, h]
  · by_cases hj : k = j
    · have hji : j ≠ i := fun e => h e.symm
      simp [store, hi, hj, hji]
    · simp [store, hi, hj]

theorem store_self {α β : Type} [DecidableEq α] (a : α → β) (i : α) : store a i (a i) = a := by
  funext j
  by_cases h : j = i <;> simp [store, h]

/-- Occurrences of `v` among the cells `0 … n-1` of `a`: the export's
    reading of the multiset `ms.Int a n`. -/
def count (a : Int → Int) : Nat → Int → Int
  | 0, _ => 0
  | n + 1, v => count a n v + if a n = v then 1 else 0

theorem count_nonneg (a : Int → Int) (n : Nat) (v : Int) : 0 ≤ count a n v := by
  induction n with
  | zero => simp [count]
  | succ n ih =>
    simp only [count]
    split <;> omega

/-- Cells at or beyond `n` do not change the count of the prefix. -/
theorem count_store_outside (a : Int → Int) (n : Nat) (i x v : Int) (h : (n : Int) ≤ i) :
    count (store a i x) n v = count a n v := by
  induction n with
  | zero => simp [count]
  | succ n ih =>
    have hi : (n : Int) ≠ i := by omega
    have : store a i x n = a n := store_other a x hi
    simp only [count, this, ih (by omega)]

/-- Same elements with the same multiplicities in the first `n` cells. -/
def Perm (a b : Int → Int) (n : Nat) : Prop := ∀ v, count a n v = count b n v

theorem Perm.refl (a : Int → Int) (n : Nat) : Perm a a n := fun _ => rfl

theorem Perm.symm {a b : Int → Int} {n : Nat} (h : Perm a b n) : Perm b a n :=
  fun v => (h v).symm

theorem Perm.trans {a b c : Int → Int} {n : Nat} (h₁ : Perm a b n) (h₂ : Perm b c n) :
    Perm a c n :=
  fun v => (h₁ v).trans (h₂ v)

/-- Arrays equal on the prefix have the same counts. -/
theorem count_congr {a b : Int → Int} {n : Nat} (h : ∀ i : Nat, i < n → a i = b i) (v : Int) :
    count a n v = count b n v := by
  induction n with
  | zero => rfl
  | succ n ih =>
    simp only [count, h n (by omega), ih (fun i hi => h i (by omega))]

/-- Appending one cell extends a permutation. -/
theorem Perm.push {a b : Int → Int} {n : Nat} (h : Perm a b n) (e : a n = b n) :
    Perm a b (n + 1) := by
  intro v
  simp only [count, h v, e]

example : count (store (const 0) 0 5) 1 5 = 1 := by decide

end Shiki.Arrays
