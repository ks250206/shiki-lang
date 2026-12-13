import Shiki.Linear
import Shiki.Core
import Shiki.Arrays
import Shiki.Semantics

/- A starting model of the pure, simply typed core. Contexts use de Bruijn
   indices. Both endpoints of a Step carry the same type by construction. -/
namespace Shiki

inductive Ty where
  | bool
  | arrow (arg res : Ty)

abbrev Ctx := List Ty

inductive Var : Ctx → Ty → Type where
  | here : Var (a :: Γ) a
  | there : Var Γ a → Var (b :: Γ) a

inductive Term : Ctx → Ty → Type where
  | lit : Bool → Term Γ .bool
  | var : Var Γ a → Term Γ a
  | lam : Term (a :: Γ) b → Term Γ (.arrow a b)
  | app : Term Γ (.arrow a b) → Term Γ a → Term Γ b

abbrev Ren (Γ Δ : Ctx) := ∀ {a}, Var Γ a → Var Δ a
abbrev Sub (Γ Δ : Ctx) := ∀ {a}, Var Γ a → Term Δ a

def liftRen (ρ : Ren Γ Δ) : Ren (b :: Γ) (b :: Δ)
  | _, .here => .here
  | _, .there x => .there (ρ x)

def rename (ρ : Ren Γ Δ) : Term Γ a → Term Δ a
  | .lit v => .lit v
  | .var x => .var (ρ x)
  | .lam body => .lam (rename (liftRen ρ) body)
  | .app f x => .app (rename ρ f) (rename ρ x)

def liftSub (σ : Sub Γ Δ) : Sub (b :: Γ) (b :: Δ)
  | _, .here => .var .here
  | _, .there x => rename (fun v => .there v) (σ x)

def subst (σ : Sub Γ Δ) : Term Γ a → Term Δ a
  | .lit v => .lit v
  | .var x => σ x
  | .lam body => .lam (subst (liftSub σ) body)
  | .app f x => .app (subst σ f) (subst σ x)

def single (v : Term Γ a) : Sub (a :: Γ) Γ
  | _, .here => v
  | _, .there x => .var x

inductive Value : Term Γ a → Prop where
  | lit : Value (.lit b)
  | lam : Value (.lam body)

inductive Step : Term Γ a → Term Γ a → Prop where
  | left : Step f g → Step (.app f x) (.app g x)
  | right : Value f → Step x y → Step (.app f x) (.app f y)
  | beta : Value x → Step (.app (.lam body) x) (subst (single x) body)

theorem progress (t : Term [] a) : Value t ∨ ∃ u, Step t u := by
  generalize h : ([] : Ctx) = Γ at t
  induction t with
  | var x => cases h; cases x
  | lit => exact .inl .lit
  | lam => exact .inl .lam
  | app f x ihf ihx =>
    rcases ihf h with vf | ⟨g, fg⟩
    · rcases ihx h with vx | ⟨y, xy⟩
      · cases vf
        exact .inr ⟨_, .beta vx⟩
      · exact .inr ⟨_, .right vf xy⟩
    · exact .inr ⟨_, .left fg⟩

example : Step (.app (.lam (.var .here)) (.lit true)) (.lit true : Term [] .bool) :=
  .beta .lit

end Shiki

namespace Shiki.Contracts

-- The proof obligation generated for the back edge of a while loop.
inductive Runs {σ : Type} (guard : σ → Bool) (body : σ → σ) : σ → σ → Prop where
  | stop {s} : guard s = false → Runs guard body s s
  | step {s t} : guard s = true → Runs guard body (body s) t → Runs guard body s t

theorem invariant_at_exit {σ : Type} {guard : σ → Bool} {body : σ → σ}
    (inv : σ → Prop) (preserves : ∀ s, inv s → guard s = true → inv (body s))
    {s t} (run : Runs guard body s t) (init : inv s) : inv t ∧ guard t = false := by
  induction run with
  | stop h => exact ⟨init, h⟩
  | step h _ ih => exact ih (preserves _ init h)

theorem decreases_terminates {σ : Type} (guard : σ → Bool) (body : σ → σ)
    (measure : σ → Nat) (dec : ∀ s, guard s = true → measure (body s) < measure s)
    (s : σ) : ∃ t, Runs guard body s t := by
  cases h : guard s with
  | false => exact ⟨s, .stop h⟩
  | true =>
    obtain ⟨t, ht⟩ := decreases_terminates guard body measure dec (body s)
    exact ⟨t, .step h ht⟩
termination_by measure s
decreasing_by exact dec s h

def checkedAdd (a b : Int) : Option Int :=
  if -9223372036854775808 ≤ a+b ∧ a+b ≤ 9223372036854775807 then some (a+b) else none

theorem checkedAdd_spec (a b : Int) :
    checkedAdd a b = some (a+b) ↔ -9223372036854775808 ≤ a+b ∧ a+b ≤ 9223372036854775807 := by
  unfold checkedAdd
  split <;> simp_all

end Shiki.Contracts

namespace Shiki.Kernel

-- A goal is interpreted in an environment assigning a natural to every variable.
inductive Expr where
  | lit : Nat → Expr
  | var : Nat → Expr
  | add : Expr → Expr → Expr

def eval (ρ : Nat → Nat) : Expr → Nat
  | .lit n => n
  | .var i => ρ i
  | .add a b => eval ρ a + eval ρ b

-- Model a proof spine with equality conversion, local evidence, flip and cut.
-- Conversion has its own obligation, separate from the structural rules.
inductive Derives (Γ : Expr → Expr → Prop) : Expr → Expr → Prop where
  | conversion {a b} : (∀ ρ, eval ρ a = eval ρ b) → Derives Γ a b
  | use {a b} : Γ a b → Derives Γ a b
  | flip {a b} : Derives Γ b a → Derives Γ a b
  | cut {a b c} : Derives Γ a b → Derives Γ b c → Derives Γ a c

theorem sound {Γ : Expr → Expr → Prop} {a b : Expr}
    (ρ : Nat → Nat) (valid : ∀ x y, Γ x y → eval ρ x = eval ρ y)
    (proof : Derives Γ a b) : eval ρ a = eval ρ b := by
  induction proof with
  | conversion h => exact h ρ
  | use h => exact valid _ _ h
  | flip _ ih => exact ih.symm
  | cut _ _ left right => exact left.trans right

example (x y : Expr) : Derives (fun _ _ => False) (.add x y) (.add y x) := by
  exact .conversion (fun ρ => Nat.add_comm (eval ρ x) (eval ρ y))

inductive Decl where
  | runtime : Expr → Decl
  | proof {x y : Expr} : Derives (fun _ _ => False) x y → Decl

def erase : List Decl → List Expr
  | [] => []
  | .runtime e :: ds => e :: erase ds
  | .proof _ :: ds => erase ds

def execute (ρ : Nat → Nat) : List Decl → List Nat
  | [] => []
  | .runtime e :: ds => eval ρ e :: execute ρ ds
  | .proof _ :: ds => execute ρ ds

theorem erasure_preserves_outputs (ρ : Nat → Nat) (ds : List Decl) :
    (erase ds).map (eval ρ) = execute ρ ds := by
  induction ds with
  | nil => rfl
  | cons d ds ih => cases d <;> simp [erase, execute, ih]

inductive Reach {α : Type} (step : α → α → Prop) (start : α) : α → Prop where
  | init : Reach step start start
  | next {s t} : Reach step start s → step s t → Reach step start t

theorem safe_reachable {α : Type} {step : α → α → Prop} {start s : α}
    (safe : α → Prop) (init : safe start)
    (preserve : ∀ a b, safe a → step a b → safe b)
    (reachable : Reach step start s) : safe s := by
  induction reachable with
  | init => exact init
  | next _ h ih => exact preserve _ _ ih h

-- Logical Matrix[Nat, rows, cols] uses separate Fin bounds for its axes.
-- The usual row-major projection preserves the total number of cells.
def cellOffset {rows cols : Nat} (i : Fin rows) (j : Fin cols) : Fin (rows * cols) :=
  ⟨i.val * cols + j.val, by
    have step := Nat.mul_le_mul_right cols i.isLt
    rw [Nat.succ_mul] at step
    exact Nat.lt_of_lt_of_le (Nat.add_lt_add_left j.isLt _) step⟩

theorem cellOffset_injective {rows cols : Nat} {i k : Fin rows} {j l : Fin cols}
    (h : cellOffset i j = cellOffset k l) : i = k ∧ j = l := by
  have eq : i.val * cols + j.val = k.val * cols + l.val := congrArg Fin.val h
  have row : i.val = k.val := by
    rcases Nat.lt_trichotomy i.val k.val with lt | same | gt
    · have bound := Nat.mul_le_mul_right cols lt
      rw [Nat.succ_mul] at bound
      omega
    · exact same
    · have bound := Nat.mul_le_mul_right cols gt
      rw [Nat.succ_mul] at bound
      omega
  rw [row] at eq
  exact ⟨Fin.ext row, Fin.ext (Nat.add_left_cancel eq)⟩

end Shiki.Kernel

namespace Shiki.Contracts

-- The recursive enum encoding checks the immediate Int payload at a root
-- and at each constructor selected by a pattern. Model this for a binary
-- tree. Child edges exist only on the matching constructor.
inductive Tree where
  | empty
  | node (value : Int) (left right : Tree)

def inRange (i : Int) := -9223372036854775808 ≤ i ∧ i ≤ 9223372036854775807

def legal : Tree → Prop
  | .empty => True
  | .node i l r => inRange i ∧ legal l ∧ legal r

inductive Child : Tree → Tree → Prop where
  | left : Child (.node i l r) l
  | right : Child (.node i l r) r

theorem observed_range {root l r : Tree} {i : Int}
    (valid : legal root)
    (observed : Kernel.Reach Child root (.node i l r)) : inRange i := by
  have preserve : ∀ a b, legal a → Child a b → legal b := by
    intro a b h edge
    cases edge with
    | left => exact h.2.1
    | right => exact h.2.2
  have h := Kernel.safe_reachable legal valid preserve observed
  exact h.1

end Shiki.Contracts
