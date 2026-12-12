//! Symbolic execution over checked Int/Bool terms. Each obligation asks for
//! a *reachable violation*. Arithmetic uses mathematical Int plus explicit
//! machine bounds. Unknown constructs never become unconstrained successes.
use shiki_interpreter::{Checked, Ty};
use shiki_syntax::*;
use std::{collections::BTreeMap, fmt::Write};

type Result<T> = std::result::Result<T, &'static str>;
type Env = BTreeMap<String, (String, bool, bool)>; // SSA term, Bool sort, mutable

pub struct Query {
    pub smt: String,
    pub inputs: Vec<String>,
    pub obligations: Vec<(&'static str, Span)>,
}
#[derive(Clone)]
struct ArrayTerm {
    storage: String,
    len: String,
    boolean: bool,
}
struct Vc<'a> {
    f: &'a Function,
    program: &'a Program,
    arrays: BTreeMap<String, ArrayTerm>,
    callers: Vec<&'a Function>,
    calls: usize,
    checked: &'a Checked<'a>,
    query: Query,
    id: usize,
    env: Env,
    path: String,
    measure: Option<String>,
    in_spec: bool,
}
fn bounded(v: &str) -> String {
    format!("(and (<= (- 9223372036854775808) {v}) (<= {v} 9223372036854775807))")
}

pub fn generate(f: &Function, program: &Program, checked: &Checked<'_>) -> Result<Query> {
    if !f.effects.is_empty() || !f.generics.is_empty() {
        return Err("requires a pure monomorphic function");
    }
    let mut v = Vc {
        f,
        program,
        arrays: BTreeMap::new(),
        callers: vec![],
        calls: 0,
        checked,
        query: Query {
            smt: String::new(),
            inputs: vec![],
            obligations: vec![],
        },
        id: 0,
        env: Env::new(),
        path: "true".into(),
        measure: None,
        in_spec: true,
    };
    for (n, _) in &f.params {
        if let Some(Ty::Array(element)) = checked.type_at(n.span) {
            let boolean = match element.as_ref() {
                Ty::Int => false,
                Ty::Bool => true,
                _ => return Err("only immutable Int/Bool array parameters are supported"),
            };
            let len = v.fresh(false);
            v.assume(&format!("(>= {len} 0)"));
            v.query.inputs.push(format!("{}.len={len}", n.text));
            let storage = format!("a{}", v.id);
            v.id += 1;
            let sort = if boolean { "Bool" } else { "Int" };
            writeln!(v.query.smt, "(declare-const {storage} (Array Int {sort}))").unwrap();
            v.arrays.insert(
                n.text.clone(),
                ArrayTerm {
                    storage,
                    len,
                    boolean,
                },
            );
            continue;
        }
        let boolean = v.boolean(n.span)?;
        let term = v.fresh(boolean);
        v.query.inputs.push(format!("{}={term}", n.text));
        v.env.insert(n.text.clone(), (term, boolean, false));
    }
    for e in &f.requires {
        let t = v.expr(e)?;
        v.assume(&t);
    }
    if let Some(m) = &f.decreases {
        let term = v.expr(m)?;
        v.require(format!("(>= {term} 0)"), m.span, "nonnegative measure");
        v.measure = Some(term);
    }
    let params = v.env.clone();
    v.in_spec = false;
    let result = v.expr(&f.body)?;
    v.in_spec = true;
    v.env = params;
    v.env.insert("result".into(), (result, false, false));
    for e in &f.ensures {
        let term = v.expr(e)?;
        v.require(term, e.span, "postcondition");
    }
    if v.query.obligations.is_empty() {
        return Err("no proof obligations");
    }
    v.query.smt.push_str("(assert (or");
    for i in 0..v.query.obligations.len() {
        write!(v.query.smt, " bad{i}").unwrap();
    }
    v.query.smt.push_str("))\n(check-sat)\n");
    Ok(v.query)
}
impl<'a> Vc<'a> {
    fn boolean(&self, s: Span) -> Result<bool> {
        match self.checked.type_at(s) {
            Some(Ty::Bool) => Ok(true),
            Some(Ty::Int) => Ok(false),
            _ => Err("expected Int or Bool"),
        }
    }
    fn fresh(&mut self, boolean: bool) -> String {
        let term = format!("v{}", self.id);
        self.id += 1;
        writeln!(
            self.query.smt,
            "(declare-const {term} {})",
            if boolean { "Bool" } else { "Int" }
        )
        .unwrap();
        if !boolean {
            writeln!(self.query.smt, "(assert {})", bounded(&term)).unwrap();
        }
        term
    }
    fn define(&mut self, expr: String, boolean: bool) -> String {
        let term = format!("v{}", self.id);
        self.id += 1;
        writeln!(
            self.query.smt,
            "(define-fun {term} () {} {expr})",
            if boolean { "Bool" } else { "Int" }
        )
        .unwrap();
        term
    }
    fn assume(&mut self, t: &str) {
        self.path = self.define(format!("(and {} {t})", self.path), true);
    }
    fn require(&mut self, term: String, s: Span, desc: &'static str) {
        let index = self.query.obligations.len();
        writeln!(
            self.query.smt,
            "(define-fun bad{index} () Bool (and {} (not {term})))",
            self.path
        )
        .unwrap();
        self.query.obligations.push((desc, s));
        self.assume(&term);
    }
    fn arithmetic(&mut self, op: &str, l: &str, r: &str, s: Span) -> Result<String> {
        let value = match op {
            "+" | "-" | "*" => format!("({op} {l} {r})"),
            "/" | "%" => {
                self.require(format!("(not (= {r} 0))"), s, "zero divisor");
                // SMT div rounds down for positive divisors. Shiki truncates toward zero.
                let q = self.define(
                    format!("(* (ite (= (< {l} 0) (< {r} 0)) 1 (- 1)) (div (abs {l}) (abs {r})))"),
                    false,
                );
                if op == "%" {
                    self.require(bounded(&q), s, "overflow");
                    format!("(- {l} (* {r} {q}))")
                } else {
                    q
                }
            }
            _ => return Err("unsupported arithmetic"),
        };
        let t = self.define(value, false);
        self.require(bounded(&t), s, "overflow");
        Ok(t)
    }
    fn branch(&mut self, e: &Expr, path: &str) -> Result<String> {
        let before = self.env.clone();
        let old = self.path.clone();
        self.assume(path);
        let value = self.expr(e)?;
        if self.env != before {
            return Err("branch mutation is unsupported");
        }
        // A recursive result is constrained by its contract only on the
        // branch where it was called. Keep that implication across the join.
        self.path = self.define(format!("(and {old} (=> {path} {}))", self.path), true);
        Ok(value)
    }
    fn block(&mut self, stmts: &[Statement], tail: Option<&Expr>) -> Result<String> {
        let outer = self.env.clone();
        for st in stmts {
            match st {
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
                        self.env.insert(
                            name.text.clone(),
                            (term, self.boolean(value.span)?, *mutable),
                        );
                    }
                }
                Statement::Assign(n, None, op, rhs) if !self.in_spec => {
                    let (old, b, m) = self.env.get(&n.text).cloned().ok_or("unbound assignment")?;
                    let mut new = self.expr(rhs)?;
                    if op != "=" {
                        new = self.arithmetic(&op[..1], &old, &new, n.span)?;
                    }
                    self.env.insert(n.text.clone(), (new, b, m));
                }
                Statement::Assert(e) => {
                    let t = self.expr(e)?;
                    self.require(t, e.span, "assertion");
                }
                Statement::Discard(e) => {
                    self.expr(e)?;
                }
                _ => return Err("unsupported statement"),
            }
        }
        let result = if let Some(e) = tail {
            self.expr(e)?
        } else {
            "true".into()
        };
        self.env.retain(|k, _| outer.contains_key(k));
        Ok(result)
    }
    fn loop_vc(&mut self, cond: &Expr, spec: &LoopSpec, body: &Expr) -> Result<String> {
        if spec.invariants.is_empty() {
            return Err("while requires a loop invariant");
        }
        self.in_spec = true;
        for inv in &spec.invariants {
            let t = self.expr(inv)?;
            self.require(t, inv.span, "invariant initialization");
        }
        // Havoc every mutable binding, preserving outer assumptions about the old SSA names.
        for (key, (_, boolean, mutable)) in self.env.clone() {
            if mutable {
                let t = self.fresh(boolean);
                self.env.insert(key, (t, boolean, true));
            }
        }
        for inv in &spec.invariants {
            let t = self.expr(inv)?;
            self.assume(&t);
        }
        let test = self.expr(cond)?;
        let head = (self.env.clone(), self.path.clone());
        self.assume(&test);
        let prev = if let Some(m) = &spec.decreases {
            let t = self.expr(m)?;
            self.require(format!("(>= {t} 0)"), m.span, "nonnegative measure");
            Some(t)
        } else {
            None
        };
        self.in_spec = false;
        self.expr(body)?;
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
        (self.env, self.path) = head;
        self.assume(&format!("(not {test})"));
        self.in_spec = false;
        Ok("true".into())
    }
    fn array(&self, e: &Expr) -> Result<ArrayTerm> {
        let ExprKind::Var(name) = &e.kind else {
            return Err("array access requires an immutable array parameter");
        };
        self.arrays
            .get(&name.text)
            .cloned()
            .ok_or("unsupported array reference")
    }

    // Inline direct, nonrecursive calls. Require the preconditions at the
    // call site, check the actual body, and verify all claimed postconditions.
    fn invoke(&mut self, name: &Name, args: &[Expr], site: Span) -> Result<String> {
        let callee = self
            .program
            .functions
            .iter()
            .find(|f| f.name.text == name.text)
            .ok_or("unsupported call")?;
        if !callee.generics.is_empty()
            || !callee.effects.is_empty()
            || callee.asynchronous
            || callee.decreases.is_some()
            || !matches!(
                self.checked.type_at(site),
                Some(Ty::Bool | Ty::Int | Ty::Unit)
            )
        {
            return Err("expected a nonrecursive pure call returning Int, Bool or Unit");
        }
        if self.callers.len() >= 16 || self.calls >= 128 {
            return Err("verification call limit");
        }
        if std::ptr::eq(self.f, callee) || self.callers.iter().any(|f| std::ptr::eq(*f, callee)) {
            return Err("cyclic calls are unsupported");
        }
        self.calls += 1;
        let mut next = Env::new();
        let mut arrays = BTreeMap::new();
        for ((param, _), arg) in callee.params.iter().zip(args) {
            if matches!(self.checked.type_at(param.span), Some(Ty::Array(_))) {
                arrays.insert(param.text.clone(), self.array(arg)?);
            } else {
                let term = self.expr(arg)?;
                next.insert(param.text.clone(), (term, self.boolean(param.span)?, false));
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
            self.require(term, site, "callee precondition");
        }
        let initial = self.env.clone();
        self.in_spec = false;
        let result = self.expr(&callee.body)?;
        self.in_spec = true;
        self.env = initial;
        self.env
            .insert("result".into(), (result.clone(), false, false));
        for post in &callee.ensures {
            let term = self.expr(post)?;
            self.require(term, post.span, "callee postcondition");
        }
        self.env = outer;
        self.arrays = outer_arrays;
        self.f = self.callers.pop().unwrap();
        self.in_spec = was_spec;
        self.measure = caller_measure;
        Ok(result)
    }

    fn recurse(&mut self, args: &[Expr], s: Span) -> Result<String> {
        let f = self.f;
        let measure = f
            .decreases
            .as_ref()
            .ok_or("recursive call requires decreases")?;
        let mut next = Env::new();
        for ((param, _), arg) in f.params.iter().zip(args) {
            let value = self.expr(arg)?;
            next.insert(param.text.clone(), (value, self.boolean(arg.span)?, false));
        }
        let caller = std::mem::replace(&mut self.env, next);
        self.in_spec = true;
        for pre in &f.requires {
            let t = self.expr(pre)?;
            self.require(t, s, "recursive precondition");
        }
        let m = self.expr(measure)?;
        self.require(
            format!(
                "(and (>= {m} 0) (< {m} {}))",
                self.measure.as_ref().unwrap()
            ),
            s,
            "recursive decreases",
        );
        let boolean = self.boolean(s)?;
        let result = self.fresh(boolean);
        self.env
            .insert("result".into(), (result.clone(), boolean, false));
        for post in &f.ensures {
            let t = self.expr(post)?;
            self.assume(&t);
        }
        self.env = caller;
        self.in_spec = false;
        Ok(result)
    }
    fn expr(&mut self, e: &Expr) -> Result<String> {
        use ExprKind::*;
        if self.id > 20000 {
            return Err("verification term limit");
        }
        match &e.kind {
            Lit(Literal::Bool(b)) => Ok(b.to_string()),
            Lit(Literal::Int(i)) => Ok(if *i < 0 {
                format!("(- {})", i.unsigned_abs())
            } else {
                i.to_string()
            }),
            Var(n) => match n.text.as_str() {
                "Int.MIN" | "I64.MIN" => Ok("(- 9223372036854775808)".into()),
                "Int.MAX" | "I64.MAX" => Ok("9223372036854775807".into()),
                _ => self
                    .env
                    .get(&n.text)
                    .map(|x| x.0.clone())
                    .ok_or("unsupported reference"),
            },
            Block(stmts, tail) => self.block(stmts, tail.as_deref()),
            Unary(op, x) => {
                let t = self.expr(x)?;
                if op == "!" {
                    Ok(self.define(format!("(not {t})"), true))
                } else {
                    self.arithmetic("-", "0", &t, e.span)
                }
            }
            Binary(op, l, r) => {
                let a = self.expr(l)?;
                if op == "&&" || op == "||" {
                    let (guard, op) = if op == "&&" {
                        (a.clone(), "and")
                    } else {
                        (format!("(not {a})"), "or")
                    };
                    let b = self.branch(r, &guard)?;
                    return Ok(self.define(format!("({op} {a} {b})"), true));
                }
                let b = self.expr(r)?;
                let op = match op.as_str() {
                    "==" => "=",
                    "!=" => "distinct",
                    "<" | "<=" | ">" | ">=" => op.as_str(),
                    _ => return self.arithmetic(op, &a, &b, e.span),
                };
                Ok(self.define(format!("({op} {a} {b})"), true))
            }
            If(c, y, n) => {
                let test = self.expr(c)?;
                let a = self.branch(y, &test)?;
                let b = if let Some(n) = n {
                    self.branch(n, &format!("(not {test})"))?
                } else {
                    "true".into()
                };
                let boolean = matches!(self.checked.type_at(e.span), Some(Ty::Bool | Ty::Unit));
                Ok(self.define(format!("(ite {test} {a} {b})"), boolean))
            }
            While(c, spec, b) if !self.in_spec => self.loop_vc(c, spec, b),
            Method(base, name, args)
                if args.is_empty() && matches!(name.text.as_str(), "len" | "is_empty") =>
            {
                let array = self.array(base)?;
                if name.text == "len" {
                    Ok(array.len)
                } else {
                    Ok(self.define(format!("(= {} 0)", array.len), true))
                }
            }
            Index(base, index) => {
                let array = self.array(base)?;
                let i = self.expr(index)?;
                self.require(
                    format!("(and (<= 0 {i}) (< {i} {}))", array.len),
                    index.span,
                    "array bounds",
                );
                let value = self.define(format!("(select {} {i})", array.storage), array.boolean);
                if !array.boolean {
                    self.assume(&bounded(&value));
                }
                Ok(value)
            }
            Call(n, args)
                if !self.in_spec
                    && n.text == self.f.name.text
                    && self
                        .program
                        .functions
                        .iter()
                        .any(|f| std::ptr::eq(f, self.f)) =>
            {
                self.recurse(args, e.span)
            }
            Call(n, args) => self.invoke(n, args, e.span),
            _ => Err("outside the supported Int/Bool verification subset"),
        }
    }
}
