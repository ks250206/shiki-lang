/- The formal boundary of ADR 0095: a big-step operational semantics for
   the pure integer/boolean core with branching and local bindings, the
   logical reading the verification condition is stated in, and the
   soundness theorem connecting them. If the query Shiki sends to a solver
   (precondition ∧ result = body ∧ ¬postcondition) has no model, every run
   of the body from a state satisfying the precondition ends in a state
   satisfying the postcondition. Loops, calls, arrays, floats and effects
   are outside this model; see the ADR. -/
namespace Shiki.Semantics

inductive Val where
  | int (n : Int)
  | bool (b : Bool)
  deriving DecidableEq

/-- Core expressions. `letE x e b` binds `x` in `b` (SSA-style locals). -/
inductive Expr where
  | int (n : Int)
  | bool (b : Bool)
  | var (x : String)
  | add (a b : Expr)
  | sub (a b : Expr)
  | mul (a b : Expr)
  | le (a b : Expr)
  | lt (a b : Expr)
  | eq (a b : Expr)
  | and (p q : Expr)
  | or (p q : Expr)
  | not (p : Expr)
  | ite (c t e : Expr)
  | letE (x : String) (e b : Expr)

abbrev Env := String → Val

def Env.set (ρ : Env) (x : String) (v : Val) : Env := fun y => if y = x then v else ρ y

/-- Big-step evaluation. Ill-typed programs have no derivation. -/
inductive Eval : Env → Expr → Val → Prop where
  | int : Eval ρ (.int n) (.int n)
  | bool : Eval ρ (.bool b) (.bool b)
  | var : Eval ρ (.var x) (ρ x)
  | add : Eval ρ a (.int m) → Eval ρ b (.int n) → Eval ρ (.add a b) (.int (m + n))
  | sub : Eval ρ a (.int m) → Eval ρ b (.int n) → Eval ρ (.sub a b) (.int (m - n))
  | mul : Eval ρ a (.int m) → Eval ρ b (.int n) → Eval ρ (.mul a b) (.int (m * n))
  | le : Eval ρ a (.int m) → Eval ρ b (.int n) → Eval ρ (.le a b) (.bool (decide (m ≤ n)))
  | lt : Eval ρ a (.int m) → Eval ρ b (.int n) → Eval ρ (.lt a b) (.bool (decide (m < n)))
  | eq : Eval ρ a v → Eval ρ b w → Eval ρ (.eq a b) (.bool (decide (v = w)))
  | and : Eval ρ p (.bool x) → Eval ρ q (.bool y) → Eval ρ (.and p q) (.bool (x && y))
  | or : Eval ρ p (.bool x) → Eval ρ q (.bool y) → Eval ρ (.or p q) (.bool (x || y))
  | not : Eval ρ p (.bool x) → Eval ρ (.not p) (.bool (!x))
  | iteT : Eval ρ c (.bool true) → Eval ρ t v → Eval ρ (.ite c t e) v
  | iteF : Eval ρ c (.bool false) → Eval ρ e v → Eval ρ (.ite c t e) v
  | letE : Eval ρ e v → Eval (ρ.set x v) b w → Eval ρ (.letE x e b) w

def Val.toInt : Val → Int
  | .int n => n
  | .bool _ => 0

def Val.truth : Val → Bool
  | .bool b => b
  | .int _ => false

/-- The solver's reading: every term denotes, connectives are classical. -/
def denote (ρ : Env) : Expr → Val
  | .int n => .int n
  | .bool b => .bool b
  | .var x => ρ x
  | .add a b => .int ((denote ρ a).toInt + (denote ρ b).toInt)
  | .sub a b => .int ((denote ρ a).toInt - (denote ρ b).toInt)
  | .mul a b => .int ((denote ρ a).toInt * (denote ρ b).toInt)
  | .le a b => .bool (decide ((denote ρ a).toInt ≤ (denote ρ b).toInt))
  | .lt a b => .bool (decide ((denote ρ a).toInt < (denote ρ b).toInt))
  | .eq a b => .bool (decide (denote ρ a = denote ρ b))
  | .and p q => .bool ((denote ρ p).truth && (denote ρ q).truth)
  | .or p q => .bool ((denote ρ p).truth || (denote ρ q).truth)
  | .not p => .bool (!(denote ρ p).truth)
  | .ite c t e => if (denote ρ c).truth then denote ρ t else denote ρ e
  | .letE x e b => denote (ρ.set x (denote ρ e)) b

def Holds (ρ : Env) (e : Expr) : Prop := denote ρ e = .bool true

/-- Operational evaluation agrees with the logical reading. -/
theorem eval_denote {ρ : Env} {e : Expr} {v : Val} (h : Eval ρ e v) : denote ρ e = v := by
  induction h with
  | int | bool | var => rfl
  | add _ _ iha ihb | sub _ _ iha ihb | mul _ _ iha ihb | le _ _ iha ihb | lt _ _ iha ihb =>
    simp [denote, iha, ihb, Val.toInt]
  | eq _ _ iha ihb => simp [denote, iha, ihb]
  | and _ _ ihp ihq | or _ _ ihp ihq => simp [denote, ihp, ihq, Val.truth]
  | not _ ih => simp [denote, ih, Val.truth]
  | iteT _ _ ihc iht => simp [denote, ihc, iht, Val.truth]
  | iteF _ _ ihc ihe => simp [denote, ihc, ihe, Val.truth]
  | letE _ _ ihe ihb => simp [denote, ihe, ihb]

theorem eval_deterministic {ρ : Env} {e : Expr} {v w : Val} (h₁ : Eval ρ e v) (h₂ : Eval ρ e w) :
    v = w :=
  (eval_denote h₁).symm.trans (eval_denote h₂)

/-- `x` occurs free in `e`. -/
def Free (x : String) : Expr → Bool
  | .int _ | .bool _ => false
  | .var y => y == x
  | .add a b | .sub a b | .mul a b | .le a b | .lt a b | .eq a b | .and a b | .or a b =>
    Free x a || Free x b
  | .not p => Free x p
  | .ite c t e => Free x c || Free x t || Free x e
  | .letE y e b => Free x e || (y != x && Free x b)

theorem set_comm (ρ : Env) {x y : String} (v w : Val) (h : y ≠ x) :
    (ρ.set x v).set y w = (ρ.set y w).set x v := by
  funext z
  by_cases hy : z = y
  · have hx : z ≠ x := fun e => h (hy ▸ e)
    simp [Env.set, hy, hx, h]
  · by_cases hx : z = x
    · have hxy : x ≠ y := fun e => h e.symm
      simp [Env.set, hy, hx, hxy]
    · simp [Env.set, hy, hx]

theorem set_set (ρ : Env) (x : String) (v w : Val) : (ρ.set x v).set x w = ρ.set x w := by
  funext z
  by_cases hx : z = x <;> simp [Env.set, hx]

/-- Updating a variable that does not occur free changes nothing. -/
theorem denote_set (x : String) (v : Val) :
    ∀ (e : Expr) (ρ : Env), Free x e = false → denote (ρ.set x v) e = denote ρ e := by
  intro e
  induction e with
  | int | bool => intro ρ _; rfl
  | var y =>
    intro ρ h
    have : y ≠ x := by simpa [Free] using h
    simp [denote, Env.set, this]
  | add a b iha ihb | sub a b iha ihb | mul a b iha ihb | le a b iha ihb | lt a b iha ihb
  | eq a b iha ihb | and a b iha ihb | or a b iha ihb =>
    intro ρ h
    simp only [Free, Bool.or_eq_false_iff] at h
    simp [denote, iha ρ h.1, ihb ρ h.2]
  | not p ih =>
    intro ρ h
    simp [denote, ih ρ h]
  | ite c t e ihc iht ihe =>
    intro ρ h
    simp only [Free, Bool.or_eq_false_iff] at h
    simp [denote, ihc ρ h.1.1, iht ρ h.1.2, ihe ρ h.2]
  | letE y e b ihe ihb =>
    intro ρ h
    simp only [Free, Bool.or_eq_false_iff, Bool.and_eq_false_iff, bne_eq_false_iff_eq] at h
    simp only [denote, ihe ρ h.1]
    by_cases hy : y = x
    · subst hy
      rw [set_set]
    · have hb : Free x b = false := by
        rcases h.2 with h' | h'
        · exact absurd h' hy
        · exact h'
      rw [set_comm ρ v _ (Ne.symm (Ne.symm hy)), ihb _ hb]

/-- A function contract on the core: the body computes `result`. -/
structure Contract where
  pre : Expr
  body : Expr
  post : Expr

def result : String := "result"

/-- The query Shiki gives the solver: a model is a counterexample. -/
def Contract.query (c : Contract) : Expr :=
  .and c.pre (.and (.eq (.var result) c.body) (.not c.post))

/-- The verification condition: the query has no model. -/
def Contract.Valid (c : Contract) : Prop := ∀ ρ, ¬ Holds ρ c.query

/-- Total correctness relative to the operational semantics: from an
    input where the precondition evaluates to true, every result of the
    body satisfies the postcondition. -/
def Contract.Satisfied (c : Contract) : Prop :=
  ∀ ρ v, Eval ρ c.pre (.bool true) → Eval ρ c.body v → Holds (ρ.set result v) c.post

/-- Soundness: a valid verification condition implies the contract. -/
theorem soundness (c : Contract) (hpre : Free result c.pre = false)
    (hbody : Free result c.body = false) (hvc : c.Valid) : c.Satisfied := by
  intro ρ v hp hb
  have dp : denote (ρ.set result v) c.pre = .bool true := by
    rw [denote_set result v c.pre ρ hpre]; exact eval_denote hp
  have db : denote (ρ.set result v) c.body = v := by
    rw [denote_set result v c.body ρ hbody]; exact eval_denote hb
  have hq := hvc (ρ.set result v)
  unfold Holds Contract.query at hq
  unfold Holds
  cases hpost : denote (ρ.set result v) c.post with
  | int n =>
    exfalso; apply hq
    simp [denote, dp, db, hpost, Env.set, Val.truth]
  | bool b =>
    cases b with
    | true => rfl
    | false =>
      exfalso; apply hq
      simp [denote, dp, db, hpost, Env.set, Val.truth]

/-- Example: `fn abs(x: Int) -> Int ensures result >= 0`. -/
def absContract : Contract where
  pre := .bool true
  body := .ite (.le (.int 0) (.var "x")) (.var "x") (.sub (.int 0) (.var "x"))
  post := .le (.int 0) (.var result)

theorem absContract_valid : absContract.Valid := by
  intro ρ h
  simp only [Holds, Contract.query, absContract, denote, Val.truth, result] at h
  cases hr : ρ "result" <;> cases hx : ρ "x" <;>
    split at h <;> simp_all [Val.toInt] <;> omega

theorem absContract_satisfied : absContract.Satisfied :=
  soundness absContract rfl rfl absContract_valid

end Shiki.Semantics
