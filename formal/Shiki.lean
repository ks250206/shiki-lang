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
