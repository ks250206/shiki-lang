//! Symbolic execution over checked scalar and algebraic terms. Each obligation asks for
//! a *reachable violation*. Arithmetic uses mathematical Int plus explicit
//! machine bounds. Unknown constructs never become unconstrained successes.
mod adt;
use adt::{Data, Sort};
use shiki_interpreter::{Checked, Ty};
use shiki_syntax::*;
use std::{collections::BTreeMap, fmt::Write};

type Result<T> = std::result::Result<T, &'static str>;
type Env = BTreeMap<String, (String, Sort, bool)>; // SSA term, sort, mutable

pub struct Query {
    pub smt: String,
    pub admissible: Option<String>,
    pub inputs: Vec<String>,
    pub constructors: BTreeMap<String, String>,
    pub obligations: Vec<(&'static str, Span)>,
}
#[derive(Clone)]
struct ArrayTerm {
    storage: String,
    len: String,
    sort: Sort,
}
struct Vc<'a> {
    f: &'a Function,
    program: &'a Program,
    arrays: BTreeMap<String, ArrayTerm>,
    data: Vec<Data>,
    callers: Vec<&'a Function>,
    calls: usize,
    checked: &'a Checked<'a>,
    query: Query,
    id: usize,
    env: Env,
    path: String,
    measure: Option<String>,
    in_spec: bool,
    strict: bool,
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
) -> Result<Query> {
    if f.asynchronous || !f.effects.is_empty() || !f.generics.is_empty() {
        return Err("requires a pure monomorphic function");
    }
    let mut v = Vc {
        f,
        strict,
        program,
        arrays: BTreeMap::new(),
        data: vec![],
        callers: vec![],
        calls: 0,
        checked,
        query: Query {
            smt: String::new(),
            admissible: None,
            inputs: vec![],
            constructors: BTreeMap::new(),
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
            let sort = match element.as_ref() {
                Ty::Int => Sort::Int,
                Ty::Bool => Sort::Bool,
                _ => return Err("only immutable Int/Bool array parameters are supported"),
            };
            let len = v.fresh(Sort::Int);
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
            v.arrays
                .insert(n.text.clone(), ArrayTerm { storage, len, sort });
            continue;
        }
        let sort = v.sort(n.span)?;
        let term = v.fresh(sort);
        v.query.inputs.push(format!("{}={term}", n.text));
        v.env.insert(n.text.clone(), (term, sort, false));
    }
    for e in &f.requires {
        let t = v.expr(e)?;
        v.assume(&t);
    }
    if strict && !f.requires.is_empty() {
        v.query.admissible = Some(format!("{}(assert {})\n(check-sat)\n", v.query.smt, v.path));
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
    let sort = v.result_sort(f.body.span)?;
    v.env.insert("result".into(), (result, sort, false));
    for e in &f.ensures {
        let term = v.expr(e)?;
        v.require(term, e.span, "postcondition");
    }
    if strict && v.query.obligations.is_empty() {
        // Every node was lowered successfully and no operation could trap.
        v.require("true".into(), f.body.span, "total expression");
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
    fn result_sort(&mut self, span: Span) -> Result<Sort> {
        // An empty block returns the unique Unit value, encoded as true.
        if self.checked.type_at(span) == Some(&Ty::Unit) {
            Ok(Sort::Bool)
        } else {
            self.sort(span)
        }
    }
    fn fresh(&mut self, sort: Sort) -> String {
        let term = format!("v{}", self.id);
        self.id += 1;
        writeln!(self.query.smt, "(declare-const {term} {})", sort.name()).unwrap();
        if let Some(test) = sort.domain(&term) {
            writeln!(self.query.smt, "(assert {test})").unwrap();
        }
        term
    }
    fn define(&mut self, expr: String, sort: Sort) -> String {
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
        self.path = self.define(format!("(and {} {t})", self.path), Sort::Bool);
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
    // Use IEEE equality (NaN != NaN and -0 == +0), never SMT structural
    // equality. Nested data containing floats is excluded by data_sort.
    fn float(&mut self, op: &str, a: &str, b: &str, span: Span) -> Result<String> {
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
            _ => return Err("unsupported IEEE 754 operation"),
        };
        if !matches!(op, "+" | "-" | "*" | "/") {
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
        let result = self.define(format!("(fp.{operator} RNE {a} {b})"), Sort::F64);
        if self.strict {
            if op == "/" {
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
                    self.require(bounded(&q), s, "overflow");
                    format!("(- {l} (* {r} {q}))")
                } else {
                    q
                }
            }
            _ => return Err("unsupported arithmetic"),
        };
        let t = self.define(value, Sort::Int);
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
        self.path = self.define(format!("(and {old} (=> {path} {}))", self.path), Sort::Bool);
        Ok(value)
    }
    fn block(&mut self, stmts: &[Statement], tail: Option<&Expr>) -> Result<String> {
        let outer = self.env.clone();
        for st in stmts {
            match st {
                Statement::Bind(pattern, _, value) => self.destructure(pattern, value)?,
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
                        self.env.insert(name.text.clone(), (term, sort, *mutable));
                    }
                }
                Statement::Assign(n, None, op, rhs) if !self.in_spec => {
                    let (old, b, m) = self.env.get(&n.text).cloned().ok_or("unbound assignment")?;
                    let mut new = self.expr(rhs)?;
                    if op != "=" {
                        if b != Sort::Int {
                            return Err("compound assignments require Int");
                        }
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
        if !matches!(self.checked.type_at(e.span), Some(Ty::Array(_)))
            || self.env.contains_key(&name.text)
        {
            return Err("expected an unshadowed array parameter");
        }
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
        {
            return Err("expected a nonrecursive pure call");
        }
        let output = self.result_sort(site)?;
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
            self.require(term, site, "callee precondition");
        }
        let initial = self.env.clone();
        self.in_spec = false;
        let result = self.expr(&callee.body)?;
        self.in_spec = true;
        self.env = initial;
        self.env
            .insert("result".into(), (result.clone(), output, false));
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
            next.insert(param.text.clone(), (value, self.sort(arg.span)?, false));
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
        let sort = self.sort(s)?;
        let result = self.fresh(sort);
        self.env
            .insert("result".into(), (result.clone(), sort, false));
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
            Lit(Literal::Int(i)) => Ok(integer(*i)),
            Lit(Literal::Float(x)) => Ok(format!("((_ to_fp 11 53) #x{:016x})", x.to_bits())),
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
            Unary(op, x) => {
                let t = self.expr(x)?;
                if self.checked.type_at(x.span) == Some(&Ty::F64) && op == "-" {
                    return Ok(self.define(format!("(fp.neg {t})"), Sort::F64));
                }
                if op == "!" {
                    Ok(self.define(format!("(not {t})"), Sort::Bool))
                } else {
                    self.arithmetic("-", "0", &t, e.span)
                }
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
                let sort = self.result_sort(e.span)?;
                Ok(self.define(format!("(ite {test} {a} {b})"), sort))
            }
            While(c, spec, b) if !self.in_spec => self.loop_vc(c, spec, b),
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
                if name.text == "is_finite"
                    && args.is_empty()
                    && self.checked.type_at(base.span) == Some(&Ty::F64) =>
            {
                let t = self.expr(base)?;
                Ok(self.define(finite(&t), Sort::Bool))
            }
            Struct(_, fields) => self.record(e.span, fields),
            Match(base, arms) => self.alternatives(e.span, base, arms),
            Field(base, name) => self.projection(base, name),
            Method(base, name, args) if name.text == "unwrap_or" && args.len() == 1 => {
                self.unwrap_or(base, &args[0])
            }
            Method(base, name, args) if args.is_empty() => self.inspect_tag(base, &name.text),
            Index(base, index) => {
                let array = self.array(base)?;
                let i = self.expr(index)?;
                self.require(
                    format!("(and (<= 0 {i}) (< {i} {}))", array.len),
                    index.span,
                    "array bounds",
                );
                let value = self.define(format!("(select {} {i})", array.storage), array.sort);
                if array.sort == Sort::Int {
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
            Call(n, args) if self.program.functions.iter().any(|f| f.name.text == n.text) => {
                self.invoke(n, args, e.span)
            }
            Call(n, args) => self.construct(e.span, n, args),
            _ => Err("outside the supported verification subset"),
        }
    }
}
