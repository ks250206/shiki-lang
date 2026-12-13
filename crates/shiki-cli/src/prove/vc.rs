//! Symbolic execution over checked scalar and algebraic terms. Each obligation asks for
//! a *reachable violation*. Arithmetic uses mathematical Int plus explicit
//! machine bounds. Unknown constructs never become unconstrained successes.
mod adt;
mod arrays;
mod ghost;
mod ground;
mod ieee;
use adt::{Data, Sort};
use arrays::{ArrayTerm, Arrays, Bound, Value};
use shiki_interpreter::{Checked, Ty};
use shiki_syntax::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

type Result<T> = std::result::Result<T, &'static str>;
/// Trait objects hide the value's type and implementation (ADR 0080).
const TRAIT_OBJECTS: &str = "trait objects (dyn) are outside the verification subset";
const DYNAMIC_DISPATCH: &str =
    "dynamic dispatch through a trait object (dyn) is outside the verification subset";
type Env = BTreeMap<String, (String, Sort, bool)>; // SSA term, sort, mutable

pub struct Query {
    pub smt: String,
    divisions: Vec<(std::ops::Range<usize>, String)>,
    ghost_rewrites: Vec<(std::ops::Range<usize>, String)>,
    ghost_unfoldings: Vec<String>,
    pub ground: Vec<String>,
    pub dependencies: BTreeSet<String>,
    pub admissible: Option<String>,
    pub inputs: Vec<String>,
    pub constructors: BTreeMap<String, String>,
    pub obligations: Vec<(&'static str, Span)>,
    /// Ghost calls outside quantifiers: function, call site and SMT term,
    /// whose model values accompany a counterexample (ADR 0074).
    pub calls: Vec<(String, Span, String)>,
    /// The query reasons about multisets of arrays (ADR 0083): if the
    /// disjunction of all obligations stalls, check them one at a time.
    split: bool,
}
impl Query {
    /// One query per obligation: the same assertions with `badK` asserted
    /// instead of the disjunction. The disjunction is UNSAT exactly when
    /// every one of these is, and a model of one is a model of the
    /// disjunction, so both answers carry over unchanged (ADR 0083).
    pub fn split_queries(&self) -> Vec<String> {
        let Some(at) = self.smt.rfind("(assert (or") else {
            return vec![];
        };
        if !self.split || self.obligations.len() < 2 {
            return vec![];
        }
        (0..self.obligations.len())
            .map(|i| format!("{}(assert bad{i})\n(check-sat)\n", &self.smt[..at]))
            .collect()
    }
    // Retain all IEEE comparisons, special values and rounding semantics.
    // Only relax the result of division, leaving extra possible values. Thus
    // UNSAT proves the original property, but a SAT result needs exact replay.
    pub fn interval_query(&self) -> Option<String> {
        if self.divisions.is_empty() {
            return None;
        }
        let mut relaxed = String::new();
        let mut next = 0;
        for (range, replacement) in &self.divisions {
            relaxed.push_str(&self.smt[next..range.start]);
            relaxed.push_str(replacement);
            next = range.end;
        }
        relaxed.push_str(&self.smt[next..]);
        Some(relaxed)
    }
    // Same query with recursive ghost definitions replaced by uninterpreted
    // declarations plus one-step unfolding equations at each ground call site,
    // and without postcondition axioms. Every unfolding is an instance of the
    // definition and dropping axioms only weakens hypotheses, so UNSAT proves
    // the original query in pure QF_AUFLIA without recfun/axiom divergence.
    pub fn unfolded_query(&self) -> Option<String> {
        if self.ghost_rewrites.is_empty() || self.ghost_unfoldings.is_empty() {
            return None;
        }
        let check = self.smt.rfind("(check-sat)")?;
        let mut out = String::with_capacity(self.smt.len() + 256);
        let mut next = 0;
        for (range, replacement) in &self.ghost_rewrites {
            out.push_str(&self.smt[next..range.start]);
            out.push_str(replacement);
            next = range.end;
        }
        out.push_str(&self.smt[next..check]);
        for unfolding in &self.ghost_unfoldings {
            out.push_str(unfolding);
            out.push('\n');
        }
        out.push_str(&self.smt[check..]);
        Some(out)
    }
}
pub struct Unsupported {
    pub reason: &'static str,
    pub span: Span,
}
/// A quantifier being translated: its SMT variable, and the obligations and
/// trigger terms met in its body (closed over the variable afterwards).
struct Frame {
    var: String,
    obligations: Vec<(&'static str, Span, String, String)>,
    patterns: Vec<String>,
}

struct Vc<'a> {
    failure: Option<Span>,
    // The function being verified; `f` changes while inlining.
    root: &'a Function,
    f: &'a Function,
    program: &'a Program,
    arrays: Arrays,
    data: Vec<Data>,
    callers: Vec<&'a Function>,
    calls: usize,
    edges: BTreeMap<String, BTreeSet<String>>,
    checked: &'a Checked<'a>,
    query: Query,
    id: usize,
    env: Env,
    path: String,
    measure: Option<String>,
    in_spec: bool,
    strict: bool,
    terms: bool,
    // Parameters, for postconditions at an early return.
    params: Env,
    param_arrays: Arrays,
    // Open quantifiers, innermost last; terms inside are inlined.
    frames: Vec<Frame>,
    // Environments and paths at each break of the enclosing loops.
    breaks: Vec<Vec<(Env, Arrays, String)>>,
    // A quantifier was translated: Z3 cannot evaluate quantified
    // definitions in a model, so later obligations become constants that
    // imply their violation. Some obligation must hold (final assert), and a
    // true one is a real violation; an equation would be eliminated again.
    quantified: bool,
    // Ghost fns declared in this query, by name (ADR 0074).
    ghosts: BTreeMap<String, ghost::Ghost>,
    // Translating a ghost definition or postcondition axiom to one closed
    // term: no global definitions, assumptions or obligations.
    defining: bool,
    // The program uses is_permutation_of: arrays carry multisets (ADR 0083).
    bags: bool,
    // Ground prefix-multiset terms (Bool elements, storage, length), each
    // with one definitional unfolding before the final query.
    prefixes: BTreeSet<(bool, String, String)>,
    // Whether ms.Int and ms.Bool are declared.
    multisets: (bool, bool),
    // Assuming the postconditions of a callee that is verified on its own
    // (recursive or early return). Its own proof shows that evaluating them
    // cannot fail, so their internal checks are facts here (ADR 0083).
    summary: bool,
}
fn integer(n: i64) -> String {
    if n < 0 {
        format!("(- {})", n.unsigned_abs())
    } else {
        n.to_string()
    }
}

// UTF-8 hex is injective and never contains SMT escapes. Only equality,
// disequality and patterns can observe a string in the verification subset.
fn text_literal(value: &str) -> String {
    let mut term = String::from("\"");
    for b in value.as_bytes() {
        write!(term, "{b:02x}").unwrap();
    }
    term.push('"');
    term
}

fn finite(v: &str) -> String {
    format!("(not (or (fp.isNaN {v}) (fp.isInfinite {v})))")
}

fn bounded(v: &str) -> String {
    format!("(and (<= (- 9223372036854775808) {v}) (<= {v} 9223372036854775807))")
}

pub fn generate(
    f: &Function,
    program: &Program,
    checked: &Checked<'_>,
    strict: bool,
    terms: bool,
) -> std::result::Result<Query, Unsupported> {
    let mut v = Vc {
        failure: None,
        root: f,
        f,
        strict,
        terms,
        program,
        arrays: BTreeMap::new(),
        data: vec![],
        callers: vec![],
        calls: 0,
        edges: BTreeMap::new(),
        checked,
        query: Query {
            smt: String::new(),
            divisions: vec![],
            ghost_rewrites: vec![],
            ghost_unfoldings: vec![],
            ground: vec![],
            dependencies: BTreeSet::new(),
            admissible: None,
            inputs: vec![],
            constructors: BTreeMap::new(),
            obligations: vec![],
            calls: vec![],
            split: false,
        },
        id: 0,
        env: Env::new(),
        path: "true".into(),
        measure: None,
        in_spec: true,
        params: Env::new(),
        param_arrays: Arrays::new(),
        frames: vec![],
        breaks: vec![],
        quantified: false,
        ghosts: BTreeMap::new(),
        defining: false,
        bags: !terms && arrays::uses_permutations(program),
        prefixes: BTreeSet::new(),
        multisets: (false, false),
        summary: false,
    };
    build(&mut v).map_err(|reason| Unsupported {
        reason,
        span: v.failure.unwrap_or(f.name.span),
    })?;
    Ok(v.query)
}

fn build(v: &mut Vc<'_>) -> Result<()> {
    let (f, checked, strict) = (v.f, v.checked, v.strict);
    if f.asynchronous || !f.effects.is_empty() || !f.generics.is_empty() {
        return Err("requires a pure monomorphic function");
    }
    if f.ghost && v.terms {
        return Err("ghost functions are unsupported in proof terms");
    }
    // A declared trait object in the signature hides the value's type,
    // also when every path returns early (ADR 0080).
    if let Some(Ty::Function(params, result, _)) = checked.type_at(f.name.span)
        && params.iter().chain([result.as_ref()]).any(Ty::mentions_dyn)
    {
        return Err(TRAIT_OBJECTS);
    }
    // The guard and the measure of a ghost definition must not depend on
    // the function being defined (ADR 0074).
    if f.ghost && v.contract_recursion(f) {
        return Err("requires and decreases of a ghost fn cannot call its own recursive component");
    }
    // A ghost fn is a mathematical function: its postconditions become
    // axioms over every value, so prove them without machine bounds.
    let input = |v: &mut Vc<'_>, sort| {
        if f.ghost {
            v.unbounded(sort)
        } else {
            v.fresh(sort)
        }
    };
    for (n, _) in &f.params {
        if let Some(sort) = v.array_sort(n.span) {
            let sort = sort?;
            let len = input(v, Sort::Int);
            v.assume(&format!("(>= {len} 0)"));
            v.query.inputs.push(format!("{}.len={len}", n.text));
            let storage = format!("a{}", v.id);
            v.id += 1;
            writeln!(
                v.query.smt,
                "(declare-const {storage} (Array Int {}))",
                sort.name()
            )
            .unwrap();
            let array = v.parameter_array(sort, len, storage, true);
            v.arrays.insert(n.text.clone(), (array, false));
            continue;
        }
        let sort = v.sort(n.span)?;
        let term = input(v, sort);
        v.query.inputs.push(format!("{}={term}", n.text));
        v.env.insert(n.text.clone(), (term, sort, false));
    }
    for e in &f.requires {
        let t = v.expr(e)?;
        v.assume(&t);
    }
    if strict && !f.requires.is_empty() {
        v.query.admissible = Some(format!(
            "{}{}(assert {})\n(check-sat)\n",
            v.query.smt,
            v.prefix_equations(),
            v.path
        ));
    }
    if let Some(m) = &f.decreases {
        let term = v.expr(m)?;
        v.require(format!("(>= {term} 0)"), m.span, "nonnegative measure");
        v.measure = Some(term);
    }
    let params = v.env.clone();
    let inputs = v.arrays.clone();
    v.params = params.clone();
    v.param_arrays = inputs.clone();
    v.erased(f)?;
    v.in_spec = false;
    let never = checked.type_at(f.body.span) == Some(&Ty::Never);
    let result = if never {
        Value::Scalar(v.expr(&f.body)?)
    } else {
        v.value(&f.body)?
    };
    v.in_spec = true;
    v.env = params;
    v.arrays = inputs;
    // A body that always returns early has checked its postconditions there.
    if !never {
        v.bind_result(result, f.body.span)?;
        for e in &f.ensures {
            let term = v.expr(e)?;
            v.require(term, e.span, "postcondition");
        }
    }
    if v.query.ground.len() > 256 {
        return Err("closed IEEE evidence limit");
    }
    if (strict || f.ghost) && v.query.obligations.is_empty() {
        // Every node was lowered successfully and no operation could trap.
        let kind = if f.ghost {
            "ghost definition"
        } else {
            "total expression"
        };
        v.require("true".into(), f.body.span, kind);
    }
    if v.query.obligations.is_empty() {
        return Err("no proof obligations");
    }
    let equations = v.prefix_equations();
    v.query.smt.push_str(&equations);
    v.query.split = v.multisets != (false, false);
    v.query.smt.push_str("(assert (or");
    for i in 0..v.query.obligations.len() {
        write!(v.query.smt, " bad{i}").unwrap();
    }
    v.query.smt.push_str("))\n(check-sat)\n");
    Ok(())
}
impl<'a> Vc<'a> {
    // Expression types are recorded before each coercion, so a body can
    // look concrete although it binds or builds a trait object (also a
    // discarded one, or inside a nested type or an alias). The checker
    // records every function that mentions one (ADR 0080).
    fn erased(&self, f: &Function) -> Result<()> {
        if !self.checked.uses_trait_objects(f.name.span) {
            return Ok(());
        }
        let dispatch = f.body.any(&mut |n| {
            matches!(&n.kind, ExprKind::Method(base, _, _)
                if matches!(self.checked.type_at(base.span), Some(Ty::Dyn(..))))
        });
        Err(if dispatch {
            DYNAMIC_DISPATCH
        } else {
            TRAIT_OBJECTS
        })
    }
    fn result_sort(&mut self, span: Span) -> Result<Sort> {
        // An empty block returns the unique Unit value, encoded as true.
        if self.checked.type_at(span) == Some(&Ty::Unit) {
            Ok(Sort::Bool)
        } else {
            self.sort(span)
        }
    }
    fn fresh(&mut self, sort: Sort) -> String {
        let term = self.unbounded(sort);
        if let Some(test) = sort.domain(&term) {
            writeln!(self.query.smt, "(assert {test})").unwrap();
        }
        term
    }
    fn unbounded(&mut self, sort: Sort) -> String {
        let term = format!("v{}", self.id);
        self.id += 1;
        writeln!(self.query.smt, "(declare-const {term} {})", sort.name()).unwrap();
        term
    }
    // Ghost terms use mathematical integers: quantifier bodies (ADR 0073),
    // ghost fns and their definitions (ADR 0074).
    fn mathematical(&self) -> bool {
        !self.frames.is_empty() || self.defining || self.f.ghost
    }
    // Inside a quantifier a term may mention the bound variable, so it
    // cannot become a global definition. Neither can a term of a ghost
    // definition, which mentions its formal parameters.
    fn inline(&self) -> bool {
        !self.frames.is_empty() || self.defining
    }
    fn define(&mut self, expr: String, sort: Sort) -> String {
        if self.inline() {
            return expr;
        }
        let term = format!("v{}", self.id);
        self.id += 1;
        writeln!(
            self.query.smt,
            "(define-fun {term} () {} {expr})",
            sort.name()
        )
        .unwrap();
        term
    }
    fn assume(&mut self, t: &str) {
        if self.defining {
            return;
        }
        self.path = self.define(format!("(and {} {t})", self.path), Sort::Bool);
    }
    fn require(&mut self, term: String, s: Span, desc: &'static str) {
        // A definition's obligations belong to the ghost fn's own proof.
        if self.defining {
            return;
        }
        if self.summary {
            self.assume(&term);
            return;
        }
        if let Some(frame) = self.frames.last_mut() {
            frame
                .obligations
                .push((desc, s, self.path.clone(), term.clone()));
            self.assume(&term);
            return;
        }
        let index = self.query.obligations.len();
        if self.quantified {
            writeln!(
                self.query.smt,
                "(declare-const bad{index} Bool)\n(assert (=> bad{index} (and {} (not {term}))))",
                self.path
            )
        } else {
            writeln!(
                self.query.smt,
                "(define-fun bad{index} () Bool (and {} (not {term})))",
                self.path
            )
        }
        .unwrap();
        self.query.obligations.push((desc, s));
        self.assume(&term);
    }
    // Use IEEE equality (NaN != NaN and -0 == +0), never SMT structural
    // equality. Nested data containing floats is excluded by data_sort.
    fn float(&mut self, op: &str, a: &str, b: &str, span: Span) -> Result<String> {
        if self.terms
            && let Some(value) = self.ground_binary(op, a, b)
        {
            return Ok(value);
        }
        let operator = match op {
            "==" | "!=" => "eq",
            ">" => "gt",
            ">=" => "geq",
            "<" => "lt",
            "<=" => "leq",
            "+" => "add",
            "-" => "sub",
            "*" => "mul",
            "/" => "div",
            "%" => "rem",
            _ => return Err("unsupported IEEE 754 operation"),
        };
        if !matches!(op, "+" | "-" | "*" | "/" | "%") {
            let predicate = format!("(fp.{operator} {a} {b})");
            return Ok(self.define(
                if op == "!=" {
                    format!("(not {predicate})")
                } else {
                    predicate
                },
                Sort::Bool,
            ));
        }
        let result = if op == "%" {
            self.remainder(a, b)
        } else {
            let start = self.query.smt.len();
            let result = self.define(format!("(fp.{operator} RNE {a} {b})"), Sort::F64);
            // An inline quotient is no constant: the interval relaxation
            // below would declare the term itself.
            if op == "/" && !self.terms && !self.inline() {
                // 0 <= a <= b and finite b > 0 imply a/b in [0,1], including
                // underflow and signed zero. RNE is monotone and fixes both
                // endpoints. Never apply this lemma to infinity / infinity.
                let zero = "(_ +zero 11 53)";
                let one = "((_ to_fp 11 53) #x3ff0000000000000)";
                let guard = format!(
                    "(and {} (fp.gt {b} {zero}) (fp.geq {a} {zero}) (fp.leq {a} {b}))",
                    finite(b)
                );
                let bounds = format!("(and (fp.geq {result} {zero}) (fp.leq {result} {one}))");
                let decl = format!(
                    "(declare-const {result} (_ FloatingPoint 11 53))\n(assert (=> {guard} {bounds}))\n"
                );
                self.query
                    .divisions
                    .push((start..self.query.smt.len(), decl));
            }
            result
        };
        if self.strict {
            if matches!(op, "/" | "%") {
                self.require(
                    format!("(not (fp.isZero {b}))"),
                    span,
                    "floating zero divisor",
                );
            }
            for x in [a, b, &result] {
                self.require(finite(x), span, "non-finite floating value");
            }
            // A zero product/quotient must be exact. For addition and
            // subtraction all finite inputs are integral multiples of 2^-1074.
            let exact_zero = match op {
                "*" => format!("(or (fp.isZero {a}) (fp.isZero {b}))"),
                "/" => format!("(fp.isZero {a})"),
                _ => "true".into(),
            };
            self.require(
                format!(
                    "(and (not (fp.isSubnormal {result})) (=> (fp.isZero {result}) {exact_zero}))"
                ),
                span,
                "floating underflow",
            );
        }
        Ok(result)
    }
    fn arithmetic(&mut self, op: &str, l: &str, r: &str, s: Span) -> Result<String> {
        let value = match op {
            "+" | "-" | "*" => format!("({op} {l} {r})"),
            "/" | "%" => {
                self.require(format!("(not (= {r} 0))"), s, "zero divisor");
                // SMT div rounds down for positive divisors. Shiki truncates toward zero.
                let q = self.define(
                    format!("(* (ite (= (< {l} 0) (< {r} 0)) 1 (- 1)) (div (abs {l}) (abs {r})))"),
                    Sort::Int,
                );
                if op == "%" {
                    if !self.mathematical() {
                        self.require(bounded(&q), s, "overflow");
                    }
                    format!("(- {l} (* {r} {q}))")
                } else {
                    q
                }
            }
            _ => return Err("unsupported arithmetic"),
        };
        let t = self.define(value, Sort::Int);
        // Quantified bodies and ghost fns: their arithmetic is mathematical.
        if !self.mathematical() {
            self.require(bounded(&t), s, "overflow");
        }
        Ok(t)
    }
    fn bind_result(&mut self, result: Value, span: Span) -> Result<()> {
        match result {
            Value::Scalar(term) => {
                let sort = self.result_sort(span)?;
                self.arrays.remove("result");
                self.env.insert("result".into(), (term, sort, false));
            }
            Value::Array(array) => {
                self.env.remove("result");
                self.arrays.insert("result".into(), (array, false));
            }
        }
        Ok(())
    }
    fn branch(&mut self, e: &Expr, path: &str) -> Result<String> {
        self.branch_with(e, path, |v, e| v.expr(e))
    }
    fn branch_with<T>(
        &mut self,
        e: &Expr,
        path: &str,
        arm: impl FnOnce(&mut Self, &Expr) -> Result<T>,
    ) -> Result<T> {
        let before = self.env.clone();
        let arrays = self.arrays.clone();
        let old = self.path.clone();
        self.assume(path);
        let active = self.path.clone();
        let value = arm(self, e)?;
        self.join_arrays(&arrays, path);
        // Merge *only* mutable bindings that were visible before this arm.
        // Later guards and the fallback arm see these guarded updates, so
        // side effects in a failed guard survive into the following arm.
        for (name, (old, sort, mutable)) in before {
            if mutable {
                let now = &self.env[&name].0;
                if *now != old {
                    let joined = self.define(format!("(ite {path} {now} {old})"), sort);
                    self.env.insert(name, (joined, sort, true));
                }
            }
        }
        // A recursive result is constrained by its contract only on the
        // branch where it was called. Keep that implication across the join.
        self.path = if self.path == active {
            old
        } else {
            self.define(format!("(and {old} (=> {path} {}))", self.path), Sort::Bool)
        };
        Ok(value)
    }
    fn block(&mut self, stmts: &[Statement], tail: Option<&Expr>) -> Result<String> {
        match tail {
            Some(e) => self.block_with(stmts, e, |v, e| v.expr(e)),
            None => self.block_with(stmts, &(), |_, _| Ok("true".to_string())),
        }
    }
    fn block_with<E: ?Sized, T: Bound>(
        &mut self,
        stmts: &[Statement],
        tail: &E,
        value: impl FnOnce(&mut Self, &E) -> Result<T>,
    ) -> Result<T> {
        let outer = self.env.clone();
        let outer_arrays = self.arrays.clone();
        let mut lets = vec![];
        for st in stmts {
            match st {
                Statement::Bind(pattern, _, value) => self.destructure(pattern, value)?,
                Statement::Let {
                    name,
                    value,
                    mutable,
                    ..
                } if self.array_sort(value.span).is_some() => {
                    let array = self.array(value)?;
                    if name.text != "_" {
                        if self.env.contains_key(&name.text) || self.arrays.contains_key(&name.text)
                        {
                            return Err("shadowing in verification scope");
                        }
                        self.arrays.insert(name.text.clone(), (array, *mutable));
                    }
                }
                Statement::Let {
                    name,
                    value,
                    mutable,
                    ..
                } => {
                    let term = self.expr(value)?;
                    if name.text != "_" {
                        if self.env.contains_key(&name.text) || self.arrays.contains_key(&name.text)
                        {
                            return Err("shadowing in verification scope");
                        }
                        let sort = self.sort(value.span)?;
                        if self.defining && self.frames.is_empty() {
                            // Bind locals with SMT `let` in ghost definitions so
                            // recursive calls are not duplicated across branches.
                            let local = format!("l{}", self.id);
                            self.id += 1;
                            lets.push((local.clone(), term));
                            self.env.insert(name.text.clone(), (local, sort, *mutable));
                        } else {
                            self.env.insert(name.text.clone(), (term, sort, *mutable));
                        }
                    }
                }
                Statement::Assign(n, path, op, rhs)
                    if !self.in_spec
                        && self.arrays.contains_key(&n.text)
                        && let Some(index) = Place::element(path) =>
                {
                    self.assign_array(n, index, op, rhs)?;
                }
                // `xs[i] = v` keeps its own reason below.
                Statement::Assign(n, path, op, rhs)
                    if !self.in_spec && Place::element(path).is_none() =>
                {
                    self.assign_fields(n, path, op, rhs)?;
                }
                Statement::Assign(n, path, op, rhs) if !self.in_spec && path.is_empty() => {
                    let (old, b, m) = self.env.get(&n.text).cloned().ok_or("unbound assignment")?;
                    let mut new = self.expr(rhs)?;
                    if op != "=" {
                        new = match b {
                            Sort::Int => self.arithmetic(&op[..1], &old, &new, n.span)?,
                            Sort::F64 => self.float(&op[..1], &old, &new, n.span)?,
                            _ => return Err("compound assignments require Int or F64"),
                        };
                    }
                    self.env.insert(n.text.clone(), (new, b, m));
                }
                Statement::Assert(e) => {
                    let t = self.expr(e)?;
                    self.require(t, e.span, "assertion");
                }
                Statement::Discard(e) => {
                    self.value(e)?;
                }
                _ => return Err("unsupported statement"),
            }
        }
        let mut result = value(self, tail)?;
        for (local, term) in lets.into_iter().rev() {
            result = result.wrap(&local, &term);
        }
        self.env.retain(|k, _| outer.contains_key(k));
        self.arrays.retain(|k, _| outer_arrays.contains_key(k));
        Ok(result)
    }
    fn loop_vc(&mut self, cond: &Expr, spec: &LoopSpec, body: &Expr) -> Result<String> {
        if self.strict && spec.decreases.is_none() {
            return Err("strict verification requires a loop decreases clause");
        }
        if spec.invariants.is_empty() {
            return Err("while requires a loop invariant");
        }
        self.in_spec = true;
        for inv in &spec.invariants {
            let t = self.expr(inv)?;
            self.require(t, inv.span, "invariant initialization");
        }
        // Havoc every mutable binding, preserving outer assumptions about the old SSA names.
        for (key, (_, sort, mutable)) in self.env.clone() {
            if mutable {
                let t = self.fresh(sort);
                self.env.insert(key, (t, sort, true));
            }
        }
        self.havoc_arrays();
        for inv in &spec.invariants {
            let t = self.expr(inv)?;
            self.assume(&t);
        }
        let test = self.expr(cond)?;
        let head = (self.env.clone(), self.arrays.clone(), self.path.clone());
        self.assume(&test);
        let prev = if let Some(m) = &spec.decreases {
            let t = self.expr(m)?;
            self.require(format!("(>= {t} 0)"), m.span, "nonnegative measure");
            Some(t)
        } else {
            None
        };
        self.in_spec = false;
        self.breaks.push(vec![]);
        let body = self.expr(body);
        let breaks = self.breaks.pop().unwrap_or_default();
        body?;
        self.in_spec = true;
        for inv in &spec.invariants {
            let t = self.expr(inv)?;
            self.require(t, inv.span, "invariant preservation");
        }
        if let (Some(m), Some(prev)) = (&spec.decreases, prev) {
            let t = self.expr(m)?;
            self.require(
                format!("(and (>= {t} 0) (< {t} {prev}))"),
                m.span,
                "loop decreases",
            );
        }
        (self.env, self.arrays, self.path) = head;
        self.assume(&format!("(not {test})"));
        self.exits(breaks);
        self.in_spec = false;
        Ok("true".into())
    }

    // After a loop: the normal exit (current state) or any break.
    fn exits(&mut self, breaks: Vec<(Env, Arrays, String)>) {
        if breaks.is_empty() {
            return;
        }
        let mut paths = vec![self.path.clone()];
        paths.extend(breaks.iter().map(|(_, _, p)| p.clone()));
        for (name, (now, sort, mutable)) in self.env.clone() {
            if !mutable {
                continue;
            }
            let mut value = now;
            for (env, _, path) in &breaks {
                if let Some((then, _, _)) = env.get(&name)
                    && *then != value
                {
                    value = self.define(format!("(ite {path} {then} {value})"), sort);
                }
            }
            self.env.insert(name, (value, sort, true));
        }
        for (name, (now, mutable)) in self.arrays.clone() {
            if !mutable {
                continue;
            }
            let mut value = now;
            for (_, arrays, path) in &breaks {
                if let Some((then, _)) = arrays.get(&name) {
                    value = self.choose(path, then.clone(), value);
                }
            }
            self.arrays.insert(name, (value, true));
        }
        self.path = self.define(format!("(or {})", paths.join(" ")), Sort::Bool);
    }

    // Bind the loop pattern to the index k (ranges) or to a[k] and k (arrays).
    fn bind_loop(&mut self, pattern: &Pattern, k: &str, array: Option<&ArrayTerm>) -> Result<()> {
        let bind = |v: &mut Self, p: &Pattern, term: String, sort: Sort| -> Result<()> {
            match &p.kind {
                PatKind::Wild => Ok(()),
                PatKind::Bind(n) => {
                    if v.env.contains_key(&n.text) || v.arrays.contains_key(&n.text) {
                        return Err("shadowing in verification scope");
                    }
                    v.env.insert(n.text.clone(), (term, sort, false));
                    Ok(())
                }
                _ => Err("unsupported for loop pattern"),
            }
        };
        match array {
            None => bind(self, pattern, k.to_string(), Sort::Int),
            Some(a) => {
                let element = self.define(format!("(select {} {k})", a.storage), a.sort);
                match &pattern.kind {
                    PatKind::Variant(n, items) if n.text == TUPLE && items.len() == 2 => {
                        bind(self, &items[0], k.to_string(), Sort::Int)?;
                        bind(self, &items[1], element, a.sort)
                    }
                    _ => bind(self, pattern, element, a.sort),
                }
            }
        }
    }

    fn unbind_loop(&mut self, pattern: &Pattern) {
        match &pattern.kind {
            PatKind::Bind(n) => {
                self.env.remove(&n.text);
            }
            PatKind::Variant(_, items) => {
                for p in items {
                    self.unbind_loop(p);
                }
            }
            _ => {}
        }
    }

    // for over lo..<hi, lo..=hi, an array parameter, a.iter() or
    // a.iter().enumerate(). The invariant holds at the start of every
    // iteration and once more after the last one, with the loop variable (or
    // the index of enumerate) equal to the count of finished iterations.
    fn for_vc(
        &mut self,
        pattern: &Pattern,
        items: &Expr,
        spec: &LoopSpec,
        body: &Expr,
    ) -> Result<String> {
        use ExprKind::*;
        let (lo, hi, array) = match &items.kind {
            Binary(op, l, r) if op == "..<" || op == "..=" => {
                let lo = self.expr(l)?;
                let hi = self.expr(r)?;
                let hi = if op == "..=" {
                    format!("(+ {hi} 1)")
                } else {
                    hi
                };
                (lo, self.define(hi, Sort::Int), None)
            }
            Method(base, name, args) if name.text == "enumerate" && args.is_empty() => {
                let Method(inner, iter, none) = &base.kind else {
                    return Err("unsupported for loop source");
                };
                if iter.text != "iter" || !none.is_empty() {
                    return Err("unsupported for loop source");
                }
                let a = self.array(inner)?;
                ("0".to_string(), a.len.clone(), Some(a))
            }
            Method(base, name, args) if name.text == "iter" && args.is_empty() => {
                let a = self.array(base)?;
                ("0".to_string(), a.len.clone(), Some(a))
            }
            _ if self.array_sort(items.span).is_some() => {
                let a = self.array(items)?;
                ("0".to_string(), a.len.clone(), Some(a))
            }
            _ => return Err("unsupported for loop source"),
        };
        if array.is_none() && !matches!(pattern.kind, PatKind::Bind(_) | PatKind::Wild) {
            return Err("unsupported for loop pattern");
        }
        let guard = self.define(format!("(< {lo} {hi})"), Sort::Bool);
        let before = self.env.clone();
        let before_arrays = self.arrays.clone();
        let outer = self.path.clone();
        self.assume(&guard);
        let active = self.path.clone();
        self.in_spec = true;
        self.bind_loop(pattern, &lo, array.as_ref())?;
        for inv in &spec.invariants {
            let t = self.expr(inv)?;
            self.require(t, inv.span, "invariant initialization");
        }
        self.unbind_loop(pattern);
        for (key, (_, sort, mutable)) in self.env.clone() {
            if mutable {
                let t = self.fresh(sort);
                self.env.insert(key, (t, sort, true));
            }
        }
        self.havoc_arrays();
        let k = self.fresh(Sort::Int);
        self.assume(&format!("(and (<= {lo} {k}) (<= {k} {hi}))"));
        self.bind_loop(pattern, &k, array.as_ref())?;
        for inv in &spec.invariants {
            let t = self.expr(inv)?;
            self.assume(&t);
        }
        self.unbind_loop(pattern);
        let head = (self.env.clone(), self.arrays.clone(), self.path.clone());
        self.assume(&format!("(< {k} {hi})"));
        self.bind_loop(pattern, &k, array.as_ref())?;
        if let Some(a) = &array
            && a.sort == Sort::Int
        {
            let element = format!("(select {} {k})", a.storage);
            self.assume(&bounded(&element));
        }
        let prev = if let Some(m) = &spec.decreases {
            let t = self.expr(m)?;
            self.require(format!("(>= {t} 0)"), m.span, "nonnegative measure");
            Some(t)
        } else {
            None
        };
        self.in_spec = false;
        self.breaks.push(vec![]);
        let done = self.expr(body);
        let breaks = self.breaks.pop().unwrap_or_default();
        done?;
        self.in_spec = true;
        self.unbind_loop(pattern);
        let next = self.define(format!("(+ {k} 1)"), Sort::Int);
        self.bind_loop(pattern, &next, array.as_ref())?;
        for inv in &spec.invariants {
            let t = self.expr(inv)?;
            self.require(t, inv.span, "invariant preservation");
        }
        if let (Some(m), Some(prev)) = (&spec.decreases, prev) {
            // The measure is compared at the start of the next iteration.
            let t = self.expr(m)?;
            self.require(
                format!("(=> (< {next} {hi}) (and (>= {t} 0) (< {t} {prev})))"),
                m.span,
                "loop decreases",
            );
        }
        self.unbind_loop(pattern);
        (self.env, self.arrays, self.path) = head;
        self.assume(&format!("(= {k} {hi})"));
        self.exits(breaks);
        // Without iterations the loop changes nothing.
        self.join_arrays(&before_arrays, &guard);
        for (name, (old, sort, mutable)) in before {
            if mutable {
                let now = self.env[&name].0.clone();
                if now != old {
                    let joined = self.define(format!("(ite {guard} {now} {old})"), sort);
                    self.env.insert(name, (joined, sort, true));
                }
            }
        }
        self.path = if self.path == active {
            outer
        } else {
            self.define(
                format!("(and {outer} (=> {guard} {}))", self.path),
                Sort::Bool,
            )
        };
        self.in_spec = false;
        Ok("true".into())
    }

    // `return v`: the postconditions must hold here; later code on this
    // path is unreachable.
    fn early_return(&mut self, value: Option<&Expr>) -> Result<String> {
        if !self.callers.is_empty() {
            return Err("early return in an inlined call");
        }
        let f = self.f;
        // The returned value has the declared result type; the body
        // itself may be Never when every path returns.
        let v = match value {
            Some(x) => Some((self.value(x)?, x.span)),
            None => None,
        };
        let saved = std::mem::replace(&mut self.env, self.params.clone());
        let arrays = std::mem::replace(&mut self.arrays, self.param_arrays.clone());
        match v {
            Some((v, span)) => self.bind_result(v, span)?,
            None => {
                self.env
                    .insert("result".into(), ("true".into(), Sort::Bool, false));
            }
        }
        let was = std::mem::replace(&mut self.in_spec, true);
        for e in &f.ensures {
            let term = self.expr(e)?;
            self.require(term, e.span, "postcondition");
        }
        self.in_spec = was;
        self.env = saved;
        self.arrays = arrays;
        self.assume("false");
        Ok("true".into())
    }

    fn quantifier(
        &mut self,
        universal: bool,
        name: &Name,
        ty: &Type,
        body: &Expr,
    ) -> Result<String> {
        if self.terms {
            return Err("quantifiers are unsupported in proof terms");
        }
        let sort = match ty {
            Type::Named(n, args) if args.is_empty() && n.text == "Int" => Sort::Int,
            Type::Named(n, args) if args.is_empty() && n.text == "Bool" => Sort::Bool,
            _ => return Err("quantified variables must be Int or Bool"),
        };
        if self.env.contains_key(&name.text) || self.arrays.contains_key(&name.text) {
            return Err("shadowing in verification scope");
        }
        self.quantified = true;
        let var = format!("q{}", self.id);
        self.id += 1;
        let outer = std::mem::replace(&mut self.path, "true".into());
        self.frames.push(Frame {
            var: var.clone(),
            obligations: vec![],
            patterns: vec![],
        });
        self.env
            .insert(name.text.clone(), (var.clone(), sort, false));
        let inner = self.expr(body);
        self.env.remove(&name.text);
        let frame = self.frames.pop().expect("open quantifier");
        self.path = outer;
        let inner = inner?;
        let binder = format!("(({var} {}))", sort.name());
        // Operations in the body (array bounds, division) must be defined
        // for every value of the variable that reaches them.
        for (desc, span, path, term) in frame.obligations {
            self.require(format!("(forall {binder} (=> {path} {term}))"), span, desc);
        }
        let mut triggers = String::new();
        for p in &frame.patterns {
            write!(triggers, " :pattern ({p})").unwrap();
        }
        let annotated = if triggers.is_empty() {
            inner
        } else {
            format!("(! {inner}{triggers})")
        };
        let q = if universal { "forall" } else { "exists" };
        Ok(self.define(format!("({q} {binder} {annotated})"), Sort::Bool))
    }
    // An edge caller -> callee belongs to a recursive component exactly
    // when callee can reach caller. Include contracts, guards and nested
    // statements so that recursion through a specification cannot escape.
    fn reaches(&mut self, callee: &Function) -> bool {
        let target = self.f.name.text.clone();
        self.reaches_name(&callee.name.text, &target)
    }

    fn reaches_name(&mut self, from: &str, target: &str) -> bool {
        let mut todo = vec![from.to_owned()];
        let mut seen = BTreeSet::new();
        while let Some(name) = todo.pop() {
            if name == target {
                return true;
            }
            if !seen.insert(name.clone()) {
                continue;
            }
            todo.extend(self.callees(&name).iter().cloned());
        }
        false
    }

    // Names called anywhere in a function's contracts and body.
    fn callees(&mut self, name: &str) -> &BTreeSet<String> {
        let program = self.program;
        self.edges.entry(name.to_owned()).or_insert_with(|| {
            let mut targets = BTreeSet::new();
            if let Some(f) = program.functions.iter().find(|f| f.name.text == name) {
                for e in f
                    .requires
                    .iter()
                    .chain(&f.ensures)
                    .chain(&f.decreases)
                    .chain([&f.body])
                {
                    e.any(&mut |node| {
                        if let ExprKind::Call(n, _) = &node.kind {
                            targets.insert(n.text.clone());
                        }
                        false
                    });
                }
            }
            targets
        })
    }

    fn invoke(&mut self, name: &Name, args: &[Expr], site: Span) -> Result<Value> {
        let program = self.program;
        let callee = program
            .functions
            .iter()
            .find(|f| f.name.text == name.text)
            .ok_or("unsupported call")?;
        if !callee.generics.is_empty()
            || !callee.effects.is_empty()
            || callee.asynchronous
            || callee.generator
            || self.env.contains_key(&name.text)
        {
            return Err("expected a direct pure call");
        }
        if callee.ghost {
            return self.ghost_call(callee, args, site).map(Value::Scalar);
        }
        if self.defining {
            return Err("ghost functions can only call ghost functions");
        }
        // The element sort of an array result, or the sort of a scalar one.
        let output = match self.array_sort(site) {
            Some(element) => Err(element?),
            None => Ok(self.result_sort(site)?),
        };
        // A callee with an early return is used through its contract; it is
        // verified on its own.
        let early = callee
            .body
            .any(&mut |n| matches!(n.kind, ExprKind::Return(_)));
        let direct = std::ptr::eq(self.f, callee);
        let recursive = direct || callee.decreases.is_some() && self.reaches(callee);
        // Inside a quantifier a call is inlined into one closed term. A
        // result described only by a contract would need a fresh constant.
        if !self.frames.is_empty() && (recursive || early) {
            return Err(
                "recursive or early-return calls inside quantifiers are unsupported; use a ghost fn",
            );
        }
        if recursive {
            if self.in_spec {
                return Err("recursive calls in contracts are unsupported");
            }
            if self.measure.is_none() || callee.decreases.is_none() {
                return Err("recursive call requires decreases");
            }
            if !direct && (self.f.ensures.is_empty() || callee.ensures.is_empty()) {
                return Err("mutually recursive calls require postconditions");
            }
        } else if self.callers.iter().any(|f| std::ptr::eq(*f, callee)) {
            return Err("each recursive function requires decreases");
        } else if self.callers.len() >= 16 || self.calls >= 128 {
            return Err("verification call limit");
        } else {
            self.calls += 1;
        }
        // Arguments can mutate the caller. Evaluate them in order before
        // switching to an environment containing only the callee's parameters.
        let mut next = Env::new();
        let mut arrays = Arrays::new();
        for ((param, _), arg) in callee.params.iter().zip(args) {
            if matches!(self.checked.type_at(param.span), Some(Ty::Array(_))) {
                arrays.insert(param.text.clone(), (self.array(arg)?, false));
            } else {
                let term = self.expr(arg)?;
                next.insert(param.text.clone(), (term, self.sort(param.span)?, false));
            }
        }
        let outer = std::mem::replace(&mut self.env, next);
        let outer_arrays = std::mem::replace(&mut self.arrays, arrays);
        let was_spec = std::mem::replace(&mut self.in_spec, true);
        let caller_measure = self.measure.take();
        self.callers.push(self.f);
        self.f = callee;
        for pre in &callee.requires {
            let term = self.expr(pre)?;
            self.require(
                term,
                site,
                if recursive {
                    "recursive precondition"
                } else {
                    "callee precondition"
                },
            );
        }
        if let Some(m) = &callee.decreases {
            let next = self.expr(m)?;
            if recursive {
                let prev = caller_measure
                    .as_ref()
                    .ok_or("recursive call requires decreases")?;
                self.require(
                    format!("(and (>= {next} 0) (< {next} {prev}))"),
                    site,
                    "recursive decreases",
                );
            } else {
                self.require(format!("(>= {next} 0)"), site, "nonnegative measure");
            }
            self.measure = Some(next);
        }
        // Check whether the callee uses trait objects even when not inlined
        // (early-return or recursive callees), so `--proof-terms` and
        // solver-free verification never certify callers of dyn-using callees.
        self.erased(callee)?;
        let result = if recursive || early {
            self.query.dependencies.insert(callee.name.text.clone());
            match output {
                Ok(sort) => Value::Scalar(self.fresh(sort)),
                Err(element) => Value::Array(self.opaque(element)),
            }
        } else {
            let initial = self.env.clone();
            let initial_arrays = self.arrays.clone();
            self.in_spec = false;
            let result = self.value(&callee.body)?;
            self.in_spec = true;
            self.env = initial;
            self.arrays = initial_arrays;
            result
        };
        match &result {
            Value::Scalar(term) => {
                let sort = output.map_err(|_| "expected an array result")?;
                self.env
                    .insert("result".into(), (term.clone(), sort, false));
            }
            Value::Array(array) => {
                self.arrays.insert("result".into(), (array.clone(), false));
            }
        }
        for post in &callee.ensures {
            let summary = std::mem::replace(&mut self.summary, recursive || early);
            let term = self.expr(post);
            self.summary = summary;
            let term = term?;
            if recursive || early {
                self.assume(&term);
            } else {
                self.require(term, post.span, "callee postcondition");
            }
        }
        self.env = outer;
        self.arrays = outer_arrays;
        self.f = self.callers.pop().unwrap();
        self.in_spec = was_spec;
        self.measure = caller_measure;
        Ok(result)
    }

    fn expr(&mut self, e: &Expr) -> Result<String> {
        self.translate(e).inspect_err(|_| {
            // Keep the innermost unsupported expression, including when a
            // caller has inlined a function from another file.
            self.failure.get_or_insert(e.span);
        })
    }
    fn translate(&mut self, e: &Expr) -> Result<String> {
        use ExprKind::*;
        if self.id > 20000 {
            return Err("verification term limit");
        }
        match &e.kind {
            Lit(Literal::Unit) => Ok("true".into()),
            Lit(Literal::Bool(b)) => Ok(b.to_string()),
            Lit(Literal::Int(_)) if matches!(self.checked.type_at(e.span), Some(Ty::Fixed(_))) => {
                Err("unsupported fixed-width integer")
            }
            Lit(Literal::Int(i)) => Ok(integer(*i)),
            Lit(Literal::Float(x)) => Ok(ground::literal(*x)),
            Lit(Literal::String(s)) => Ok(text_literal(s)),
            Var(n) => match n.text.as_str() {
                "Int.MIN" | "I64.MIN" => Ok("(- 9223372036854775808)".into()),
                "Int.MAX" | "I64.MAX" => Ok("9223372036854775807".into()),
                _ => match self.env.get(&n.text) {
                    Some(entry) => Ok(entry.0.clone()),
                    None => self.construct(e.span, n, &[]),
                },
            },
            Block(stmts, tail) => self.block(stmts, tail.as_deref()),
            Unary(op, _) if matches!(op.as_str(), "yield" | "defer") => {
                Err("unsupported generator or defer statement")
            }
            Unary(op, x) if op == "~" => {
                if self.checked.type_at(x.span) != Some(&Ty::Int) {
                    return Err("unsupported fixed-width integer");
                }
                // ~x = -1 - x for a 64-bit two's-complement Int, never overflowing.
                let t = self.expr(x)?;
                Ok(self.define(format!("(- (- 1) {t})"), Sort::Int))
            }
            Unary(op, x) => {
                let t = self.expr(x)?;
                if self.checked.type_at(x.span) == Some(&Ty::F64) && op == "-" {
                    if self.terms
                        && let Some(value) = self.ground_unary("-", &t, &[])
                    {
                        return Ok(value);
                    }
                    return Ok(self.define(format!("(fp.neg {t})"), Sort::F64));
                }
                if self.terms
                    && op == "-"
                    && let Some(n) = ground::signed(&t).and_then(i64::checked_neg)
                {
                    return Ok(integer(n));
                }
                if op == "!" {
                    Ok(self.define(format!("(not {t})"), Sort::Bool))
                } else {
                    self.arithmetic("-", "0", &t, e.span)
                }
            }
            Binary(op, _, _) if op == "**" => Err("unsupported exponentiation"),
            Binary(op, l, _) if self.array_sort(l.span).is_some() => {
                Err(if op == "==" || op == "!=" {
                    "array equality is unsupported; compare len() and elements, or use is_permutation_of"
                } else {
                    "unsupported array operation"
                })
            }
            Binary(op, l, r) => {
                if self.checked.type_at(l.span) == Some(&Ty::String)
                    && !matches!(op.as_str(), "==" | "!=")
                {
                    return Err("strings only support equality in the verifier");
                }
                let a = self.expr(l)?;
                if op == "&&" || op == "||" {
                    let (guard, op) = if op == "&&" {
                        (a.clone(), "and")
                    } else {
                        (format!("(not {a})"), "or")
                    };
                    let b = self.branch(r, &guard)?;
                    return Ok(self.define(format!("({op} {a} {b})"), Sort::Bool));
                }
                let b = self.expr(r)?;
                if self.checked.type_at(l.span) == Some(&Ty::F64) {
                    return self.float(op, &a, &b, e.span);
                }
                let op = match op.as_str() {
                    "==" => "=",
                    "!=" => "distinct",
                    "<" | "<=" | ">" | ">=" => op.as_str(),
                    _ => return self.arithmetic(op, &a, &b, e.span),
                };
                Ok(self.define(format!("({op} {a} {b})"), Sort::Bool))
            }
            If(c, y, n) => {
                let test = self.expr(c)?;
                let a = self.branch(y, &test)?;
                let b = if let Some(n) = n {
                    self.branch(n, &format!("(not {test})"))?
                } else {
                    "true".into()
                };
                // A branch that returns or breaks has no value.
                let never = |x: &Expr| self.checked.type_at(x.span) == Some(&Ty::Never);
                match (never(y), n.as_deref().is_some_and(never)) {
                    (true, true) => return Ok("true".into()),
                    (true, false) => return Ok(b),
                    (false, true) => return Ok(a),
                    _ => {}
                }
                let sort = self.result_sort(e.span)?;
                Ok(self.define(format!("(ite {test} {a} {b})"), sort))
            }
            While(_, spec, _) if spec.form == LoopForm::Loop => Err("unsupported loop expression"),
            While(_, spec, _) if spec.form == LoopForm::WhileLet => Err("unsupported while let"),
            While(..) | For(..) if !self.frames.is_empty() || self.defining => {
                Err("loops inside quantifiers are unsupported")
            }
            While(c, spec, b) if !self.in_spec => self.loop_vc(c, spec, b),
            For(pattern, items, spec, b) if !self.in_spec && self.frames.is_empty() => {
                self.for_vc(pattern, items, spec, b)
            }
            Return(value) if !self.in_spec => self.early_return(value.as_deref()),
            Break(Some(_), _) | Continue(Some(_)) => {
                Err("labeled break and continue are unsupported by the verifier")
            }
            Break(None, None) if !self.in_spec => {
                let state = (self.env.clone(), self.arrays.clone(), self.path.clone());
                self.breaks
                    .last_mut()
                    .ok_or("break outside a verified loop")?
                    .push(state);
                self.assume("false");
                Ok("true".into())
            }
            Quantifier(universal, name, ty, body) => self.quantifier(*universal, name, ty, body),
            // The implementation is chosen at run time (ADR 0080). Never
            // inline one candidate or assume a result: report `unknown`.
            Method(base, _, _) if matches!(self.checked.type_at(base.span), Some(Ty::Dyn(..))) => {
                Err(DYNAMIC_DISPATCH)
            }
            Method(base, name, _)
                if matches!(
                    self.checked.type_at(base.span),
                    Some(Ty::Option(_) | Ty::Result(..))
                ) && matches!(
                    name.text.as_str(),
                    "map"
                        | "and_then"
                        | "filter"
                        | "or_else"
                        | "unwrap_or_else"
                        | "ok"
                        | "err"
                        | "unwrap"
                        | "expect"
                ) =>
            {
                Err("unsupported Option or Result operation")
            }
            Method(base, name, args) if name.text == "is_permutation_of" && args.len() == 1 => {
                self.permutation(base, &args[0])
            }
            Method(base, name, args)
                if args.is_empty()
                    && matches!(name.text.as_str(), "is_some" | "is_none")
                    && self.is_slice(base) =>
            {
                self.slice_test(base, &name.text)
            }
            Method(..) if self.is_slice(e) => Err(
                "a slice must be unwrapped with unwrap, expect or unwrap_or, or tested with is_some or is_none",
            ),
            Method(base, name, args)
                if args.is_empty() && matches!(name.text.as_str(), "len" | "is_empty") =>
            {
                let array = self.array(base)?;
                if name.text == "len" {
                    Ok(array.len)
                } else {
                    Ok(self.define(format!("(= {} 0)", array.len), Sort::Bool))
                }
            }
            Method(base, name, args)
                if matches!(self.checked.type_at(base.span), Some(Ty::Int | Ty::F64)) =>
            {
                self.numeric_method(base, &name.text, args, e.span)
            }
            Struct(_, fields) => self.record(e.span, fields),
            Update(_, fields, base) => self.update(e.span, fields, base),
            Match(base, arms) => self.alternatives(e.span, base, arms),
            Field(base, name) => self.projection(base, name),
            Method(base, name, args) if name.text == "unwrap_or" && args.len() == 1 => {
                self.unwrap_or(base, &args[0])
            }
            Method(base, name, args) if args.is_empty() => self.inspect_tag(base, &name.text),
            Index(base, index) => {
                let array = self.array(base)?;
                let i = self.expr(index)?;
                // The quantifier binding the index, possibly an outer one.
                // Only a named storage forms a valid trigger.
                if !array.storage.contains('(')
                    && let Some(frame) = self.frames.iter_mut().rev().find(|frame| i == frame.var)
                {
                    let trigger = format!("(select {} {i})", array.storage);
                    if !frame.patterns.contains(&trigger) {
                        frame.patterns.push(trigger);
                    }
                }
                self.require(
                    format!("(and (<= 0 {i}) (< {i} {}))", array.len),
                    index.span,
                    "array bounds",
                );
                let value = self.define(format!("(select {} {i})", array.storage), array.sort);
                // Elements of real arrays are machine integers. A ghost fn's
                // array parameters are mathematical (ADR 0074).
                if array.sort == Sort::Int && !self.root.ghost {
                    self.assume(&bounded(&value));
                }
                Ok(value)
            }
            Call(n, args) if self.program.functions.iter().any(|f| f.name.text == n.text) => {
                match self.invoke(n, args, e.span)? {
                    Value::Scalar(term) => Ok(term),
                    Value::Array(_) => Err("expected a scalar result"),
                }
            }
            Call(n, args) => self.construct(e.span, n, args),
            _ => Err("outside the supported verification subset"),
        }
    }
}
