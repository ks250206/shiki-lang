//! Lean 4 statements for verification conditions outside the linear
//! fragment (ADR 0095). The query `decls ∧ assertions` is unsatisfiable
//! exactly when the emitted proposition holds:
//!
//! * `declare-const`/`declare-fun` become universally quantified variables,
//! * nullary and parametric `define-fun` become `let` bindings,
//! * `define-funs-rec` become quantified functions together with their
//!   defining equations as hypotheses,
//! * each assertion becomes a hypothesis and `check-sat` becomes `False`.
//!
//! SMT-LIB Bool is Lean `Prop`, Int is `Int`, `(Array I E)` is the total
//! function type `I → E` (extensional like SMT arrays), and each datatype
//! is an `inductive`. Underspecified SMT-LIB values stay underspecified:
//! a selector applied to the wrong constructor, and division or remainder
//! by zero, are arbitrary functions quantified by the theorem. Only
//! generated identifiers and validated numerals reach Lean source.
use super::entail::Logic;
use super::script::{Command, Script, Sort, Symbol};
use super::sexp::{Id, Node};
use std::{collections::HashMap, fmt::Write};

type Result<T> = std::result::Result<T, &'static str>;
const UNSUPPORTED: &str = "outside the Lean translation";

#[derive(Clone)]
pub struct Theorem {
    /// `noViolationN` or `noViolationN_K` for obligation K.
    pub name: String,
    /// The complete proposition.
    pub statement: String,
    /// `intro` names for every binder of the statement, in order.
    pub intros: Vec<String>,
    /// Facts for nonlinear goals: `have` steps, tried before the tactics.
    pub hints: Vec<String>,
}

#[derive(Clone)]
pub struct Export {
    /// Inductive types, testers and selectors used by the statements.
    pub prelude: String,
    pub theorems: Vec<Theorem>,
}

struct Translator<'a, 's> {
    logic: &'a mut Logic<'s>,
    names: HashMap<Id, String>,
    scopes: Vec<HashMap<Id, String>>,
    fresh: usize,
    /// Selector default functions and the division-by-zero functions.
    defaults: Vec<(String, String)>,
    selectors: HashMap<(usize, usize, usize), String>,
    division: Option<(String, String)>,
    products: Vec<(String, String)>,
    bounds: Vec<(String, i128, bool)>,
}

pub fn translate(smt: &str, index: usize) -> Result<Export> {
    let mut script = Script::parse(smt)?;
    let mut logic = Logic::new(&mut script)?;
    let mut t = Translator {
        logic: &mut logic,
        names: HashMap::new(),
        scopes: vec![],
        fresh: 0,
        defaults: vec![],
        selectors: HashMap::new(),
        division: None,
        products: vec![],
        bounds: vec![],
    };
    let prelude = t.datatypes()?;
    let commands = std::mem::take(&mut t.logic.s.commands);
    // Split the final disjunction of obligations into one theorem each.
    let obligations = match commands.last() {
        Some(Command::Assert(f)) => t.obligations(*f),
        _ => None,
    };
    let mut theorems = vec![];
    let goals: Vec<(String, Option<Id>)> = match &obligations {
        Some(list) if list.len() > 1 => list
            .iter()
            .enumerate()
            .map(|(k, id)| (format!("noViolation{index}_{k}"), Some(*id)))
            .collect(),
        _ => vec![(format!("noViolation{index}"), None)],
    };
    for (name, goal) in goals {
        t.defaults.clear();
        t.selectors.clear();
        t.division = None;
        t.products.clear();
        t.bounds.clear();
        let mut body = String::new();
        let mut intros = vec![];
        let mut hyp = 0;
        let last = commands.len() - 1;
        for (i, c) in commands.iter().enumerate() {
            match c {
                Command::DeclareConst(n, sort) => {
                    let x = t.name(*n, 'x');
                    let ty = t.sort(sort)?;
                    writeln!(body, "    ∀ ({x} : {ty}),").unwrap();
                    intros.push(x);
                }
                Command::DeclareFun(n, params, result) => {
                    let x = t.name(*n, 'x');
                    let ty = t.arrow(params, result)?;
                    writeln!(body, "    ∀ ({x} : {ty}),").unwrap();
                    intros.push(x);
                }
                Command::DefineFun(n, params, result, e) => {
                    let x = t.name(*n, 'x');
                    let ty = t.arrow(
                        &params.iter().map(|p| p.1.clone()).collect::<Vec<_>>(),
                        result,
                    )?;
                    let value = t.lambda(params, *e)?;
                    writeln!(body, "    let {x} : {ty} := {value};").unwrap();
                    intros.push(x);
                }
                Command::DefineFunsRec(funs) => {
                    let mut eqs = vec![];
                    for (n, params, result, _) in funs {
                        let x = t.name(*n, 'x');
                        let ty = t.arrow(
                            &params.iter().map(|p| p.1.clone()).collect::<Vec<_>>(),
                            result,
                        )?;
                        writeln!(body, "    ∀ ({x} : {ty}),").unwrap();
                        intros.push(x);
                    }
                    for (n, params, _, e) in funs {
                        let f = t.names[n].clone();
                        t.scopes.push(HashMap::new());
                        let mut binders = String::new();
                        let mut args = String::new();
                        for (p, s) in params {
                            let y = t.bound(*p);
                            write!(binders, " ({y} : {})", t.sort(s)?).unwrap();
                            write!(args, " {y}").unwrap();
                        }
                        let rhs = t.term(*e)?;
                        t.scopes.pop();
                        eqs.push(if params.is_empty() {
                            format!("{f} = {rhs}")
                        } else {
                            format!("∀{binders}, {f}{args} = {rhs}")
                        });
                    }
                    for eq in eqs {
                        writeln!(body, "    ({eq}) →").unwrap();
                        intros.push(format!("h{hyp}"));
                        hyp += 1;
                    }
                }
                Command::Datatype => {}
                Command::Assert(f) => {
                    let f = if i == last { goal.unwrap_or(*f) } else { *f };
                    let p = t.formula(f)?;
                    writeln!(body, "    {p} →").unwrap();
                    intros.push(format!("h{hyp}"));
                    hyp += 1;
                }
            }
        }
        body.push_str("    False");
        // Arbitrary values where SMT-LIB leaves a result unspecified.
        let mut statement = String::new();
        for (x, ty) in &t.defaults {
            write!(statement, "∀ ({x} : {ty}), ").unwrap();
        }
        let mut all_intros: Vec<String> = t.defaults.iter().map(|(x, _)| x.clone()).collect();
        all_intros.extend(intros);
        statement.push('\n');
        statement.push_str(&body);
        let hints = t.hints();
        theorems.push(Theorem {
            name,
            statement,
            intros: all_intros,
            hints,
        });
    }
    Ok(Export { prelude, theorems })
}

impl Translator<'_, '_> {
    fn name(&mut self, id: Id, prefix: char) -> String {
        if let Some(n) = self.names.get(&id) {
            return n.clone();
        }
        let n = format!("{prefix}{}", self.fresh);
        self.fresh += 1;
        self.names.insert(id, n.clone());
        n
    }

    fn bound(&mut self, id: Id) -> String {
        let n = format!("y{}", self.fresh);
        self.fresh += 1;
        self.scopes.last_mut().unwrap().insert(id, n.clone());
        n
    }

    fn lookup(&self, id: Id) -> Option<String> {
        for scope in self.scopes.iter().rev() {
            if let Some(n) = scope.get(&id) {
                return Some(n.clone());
            }
        }
        self.names.get(&id).cloned()
    }

    fn obligations(&self, f: Id) -> Option<Vec<Id>> {
        let a = &self.logic.s.arena;
        let parts: Vec<Id> = match a.call(f) {
            Some(("or", args)) => args.to_vec(),
            _ => vec![f],
        };
        parts
            .iter()
            .all(|p| a.text(*p).is_some_and(|t| t.starts_with("bad")))
            .then_some(parts)
    }

    fn datatypes(&mut self) -> Result<String> {
        let mut out = String::new();
        for d in 0..self.logic.s.datatypes.len() {
            let ty = format!("T{d}");
            writeln!(out, "inductive {ty} where").unwrap();
            let ctors: Vec<(Id, Vec<Sort>)> = self.logic.s.datatypes[d]
                .constructors
                .iter()
                .map(|c| (c.name, c.fields.iter().map(|f| f.sort.clone()).collect()))
                .collect();
            for (c, (name, fields)) in ctors.iter().enumerate() {
                self.names.insert(*name, format!("{ty}.k{c}"));
                write!(out, "  | k{c}").unwrap();
                for (i, s) in fields.iter().enumerate() {
                    write!(out, " (f{i} : {})", self.sort(s)?).unwrap();
                }
                out.push('\n');
            }
            // Testers.
            for (c, _) in ctors.iter().enumerate() {
                writeln!(out, "def {ty}.is{c} (x : {ty}) : Prop :=\n  match x with").unwrap();
                for (j, (_, fields)) in ctors.iter().enumerate() {
                    let blanks = " _".repeat(fields.len());
                    writeln!(
                        out,
                        "  | .k{j}{blanks} => {}",
                        if j == c { "True" } else { "False" }
                    )
                    .unwrap();
                }
            }
            // Selectors with an arbitrary value on other constructors.
            for (c, (_, fields)) in ctors.iter().enumerate() {
                for (i, s) in fields.iter().enumerate() {
                    let field = self.sort(s)?;
                    let mut pattern = String::new();
                    for j in 0..fields.len() {
                        write!(pattern, " {}", if j == i { "v" } else { "_" }).unwrap();
                    }
                    writeln!(
                        out,
                        "def {ty}.s{c}_{i} (d : {ty} → {field}) (x : {ty}) : {field} :=\n  match x with\n  | .k{c}{pattern} => v"
                    )
                    .unwrap();
                    if ctors.len() > 1 {
                        out.push_str("  | _ => d x\n");
                    }
                }
            }
            out.push('\n');
        }
        Ok(out)
    }

    fn sort(&self, s: &Sort) -> Result<String> {
        Ok(match s {
            Sort::Int => "Int".into(),
            Sort::Bool => "Prop".into(),
            Sort::Array(i, e) => format!("({} → {})", self.sort(i)?, self.sort(e)?),
            Sort::Data(d) => format!("T{d}"),
            Sort::Other(_) => return Err(UNSUPPORTED),
        })
    }

    fn arrow(&self, params: &[Sort], result: &Sort) -> Result<String> {
        let mut out = String::new();
        for p in params {
            write!(out, "{} → ", self.sort(p)?).unwrap();
        }
        out.push_str(&self.sort(result)?);
        Ok(out)
    }

    fn lambda(&mut self, params: &[(Id, Sort)], body: Id) -> Result<String> {
        if params.is_empty() {
            return self.term(body);
        }
        self.scopes.push(HashMap::new());
        let mut binders = String::new();
        for (p, s) in params {
            let y = self.bound(*p);
            write!(binders, " ({y} : {})", self.sort(s)?).unwrap();
        }
        let e = self.term(body);
        self.scopes.pop();
        Ok(format!("fun{binders} => {}", e?))
    }

    fn formula(&mut self, f: Id) -> Result<String> {
        self.term(f)
    }

    fn sort_of(&mut self, x: Id) -> Option<Sort> {
        self.logic.sort_of(x)
    }

    fn term(&mut self, id: Id) -> Result<String> {
        let a = &self.logic.s.arena;
        match a.node(id).clone() {
            Node::Atom(text) => {
                if let Some(n) = a.numeral(id) {
                    return Ok(format!("({n} : Int)"));
                }
                match &*text {
                    "true" => return Ok("True".into()),
                    "false" => return Ok("False".into()),
                    _ => {}
                }
                if let Some(Symbol::Constructor(d, c)) = self.logic.s.symbols.get(&id) {
                    return Ok(format!("T{d}.k{c}"));
                }
                self.lookup(id).ok_or(UNSUPPORTED)
            }
            Node::List(items) => {
                let Some(&head) = items.first() else {
                    return Err(UNSUPPORTED);
                };
                let args = &items[1..];
                if let Some((d, c)) = self.logic.s.tester(head) {
                    let [x] = args else { return Err(UNSUPPORTED) };
                    return Ok(format!("(T{d}.is{c} {})", self.term(*x)?));
                }
                if let Some(h) = a.items(head) {
                    let h = h.to_vec();
                    if h.len() == 3 && a.text(h[0]) == Some("as") && a.text(h[1]) == Some("const") {
                        let [v] = args else { return Err(UNSUPPORTED) };
                        return Ok(format!("(fun _ => {})", self.term(*v)?));
                    }
                    if h.len() == 3 && a.text(h[0]) == Some("_") && a.text(h[1]) == Some("map") {
                        return self.map(h[2], args);
                    }
                    return Err(UNSUPPORTED);
                }
                let name = a.text(head).ok_or(UNSUPPORTED)?.to_owned();
                let args = args.to_vec();
                self.apply(head, &name, &args)
            }
        }
    }

    fn map(&mut self, op: Id, args: &[Id]) -> Result<String> {
        // (_ map f) a b is the array i ↦ f (a i) (b i).
        let a = &mut self.logic.s.arena;
        let op = match a.node(op).clone() {
            Node::Atom(_) => op,
            Node::List(items) => *items.first().ok_or(UNSUPPORTED)?,
        };
        let index = a.atom("ι").map_err(|_| UNSUPPORTED)?;
        let mut call = vec![op];
        for x in args {
            call.push(a.app("select", &[*x, index]).map_err(|_| UNSUPPORTED)?);
        }
        let body = a.list(call).map_err(|_| UNSUPPORTED)?;
        let int = a.atom("Int").map_err(|_| UNSUPPORTED)?;
        let binder = a.list(vec![index, int]).map_err(|_| UNSUPPORTED)?;
        let binders = a.list(vec![binder]).map_err(|_| UNSUPPORTED)?;
        let lambda = a.app("lambda", &[binders, body]).map_err(|_| UNSUPPORTED)?;
        self.logic.declare(index, Sort::Int);
        self.term(lambda)
    }

    fn join(&mut self, args: &[Id], sep: &str) -> Result<String> {
        let parts = args
            .iter()
            .map(|x| self.term(*x))
            .collect::<Result<Vec<_>>>()?;
        Ok(format!("({})", parts.join(sep)))
    }

    fn apply(&mut self, head: Id, name: &str, args: &[Id]) -> Result<String> {
        Ok(match (name, args) {
            ("not", [x]) => format!("(¬ {})", self.term(*x)?),
            ("and", _) if !args.is_empty() => self.join(args, " ∧ ")?,
            ("or", _) if !args.is_empty() => self.join(args, " ∨ ")?,
            ("=>", [x, y]) => format!("({} → {})", self.term(*x)?, self.term(*y)?),
            ("xor", [x, y]) => format!("(¬ ({} ↔ {}))", self.term(*x)?, self.term(*y)?),
            ("=", [x, y]) => {
                let op = if self.sort_of(*x) == Some(Sort::Bool)
                    || self.sort_of(*y) == Some(Sort::Bool)
                {
                    "↔"
                } else {
                    "="
                };
                format!("({} {op} {})", self.term(*x)?, self.term(*y)?)
            }
            ("distinct", _) if args.len() >= 2 => {
                let mut parts = vec![];
                for i in 0..args.len() {
                    for j in i + 1..args.len() {
                        parts.push(format!("{} ≠ {}", self.term(args[i])?, self.term(args[j])?));
                    }
                }
                format!("({})", parts.join(" ∧ "))
            }
            ("ite", [c, x, y]) => {
                format!(
                    "(if {} then {} else {})",
                    self.term(*c)?,
                    self.term(*x)?,
                    self.term(*y)?
                )
            }
            ("-", [x]) => {
                if let Some(n) = self.logic.s.arena.numeral(*x) {
                    format!("(-{n} : Int)")
                } else {
                    format!("(-{})", self.term(*x)?)
                }
            }
            ("+", _) if !args.is_empty() => self.join(args, " + ")?,
            ("-", _) if args.len() > 1 => self.join(args, " - ")?,
            ("*", _) if !args.is_empty() => {
                let parts = args
                    .iter()
                    .map(|x| self.term(*x))
                    .collect::<Result<Vec<_>>>()?;
                let symbolic: Vec<&String> = args
                    .iter()
                    .zip(&parts)
                    .filter(|(x, _)| {
                        self.logic.s.arena.numeral(**x).is_none() && !self.negative(**x)
                    })
                    .map(|(_, p)| p)
                    .collect();
                if let [a, b] = symbolic[..] {
                    self.products.push((a.clone(), b.clone()));
                }
                format!("({})", parts.join(" * "))
            }
            ("div" | "mod", [x, y]) => {
                let (lx, ly) = (self.term(*x)?, self.term(*y)?);
                let op = if name == "div" { "/" } else { "%" };
                if self.logic.s.arena.numeral(*y).is_some_and(|n| n != 0) {
                    format!("({lx} {op} {ly})")
                } else {
                    let (dz, mz) = self.zero_division();
                    let z = if name == "div" { dz } else { mz };
                    format!("(if {ly} = 0 then {z} {lx} else {lx} {op} {ly})")
                }
            }
            ("abs", [x]) => {
                let lx = self.term(*x)?;
                format!("(if {lx} < 0 then -{lx} else {lx})")
            }
            ("<=" | "<" | ">=" | ">", [x, y]) => {
                let (lx, ly) = (self.term(*x)?, self.term(*y)?);
                let op = match name {
                    "<=" => "≤",
                    "<" => "<",
                    ">=" => "≥",
                    _ => ">",
                };
                // Constant bounds of factors feed nonlinear hints.
                let (xn, yn) = (self.constant(*x), self.constant(*y));
                match (xn, yn) {
                    (None, Some(k)) => self.bounds.push((lx.clone(), k, name.starts_with('<'))),
                    (Some(k), None) => self.bounds.push((ly.clone(), k, name.starts_with('>'))),
                    _ => {}
                }
                format!("({lx} {op} {ly})")
            }
            ("select", [arr, i]) => format!("({} {})", self.term(*arr)?, self.term(*i)?),
            ("store", [arr, i, v]) => format!(
                "(Shiki.Core.store {} {} {})",
                self.term(*arr)?,
                self.term(*i)?,
                self.term(*v)?
            ),
            ("let", [bindings, body]) => {
                // Parallel let: values are read in the outer scope.
                let bindings = self
                    .logic
                    .s
                    .arena
                    .items(*bindings)
                    .ok_or(UNSUPPORTED)?
                    .to_vec();
                let mut values = vec![];
                for b in bindings {
                    let [v, e] = self.logic.s.arena.items(b).ok_or(UNSUPPORTED)?[..] else {
                        return Err(UNSUPPORTED);
                    };
                    let sort = self.sort_of(e).ok_or(UNSUPPORTED)?;
                    values.push((v, sort, self.term(e)?));
                }
                self.scopes.push(HashMap::new());
                let mut out = String::from("(");
                for (v, sort, value) in values {
                    self.logic.declare(v, sort.clone());
                    let y = self.bound(v);
                    let lean_sort = match self.sort(&sort) {
                        Ok(s) => s,
                        Err(e) => {
                            self.scopes.pop();
                            return Err(e);
                        }
                    };
                    write!(out, "let {y} : {lean_sort} := {value}; ").unwrap();
                }
                let body = self.term(*body);
                self.scopes.pop();
                out.push_str(&body?);
                out.push(')');
                out
            }
            ("forall" | "exists" | "lambda", [binders, body]) => {
                let binders = self
                    .logic
                    .s
                    .arena
                    .items(*binders)
                    .ok_or(UNSUPPORTED)?
                    .to_vec();
                self.scopes.push(HashMap::new());
                let mut vars = String::new();
                for b in binders {
                    let [v, s] = self.logic.s.arena.items(b).ok_or(UNSUPPORTED)?[..] else {
                        return Err(UNSUPPORTED);
                    };
                    let sort = self.logic.s.sort(s).map_err(|_| UNSUPPORTED)?;
                    self.logic.declare(v, sort.clone());
                    let y = self.bound(v);
                    write!(vars, " ({y} : {})", self.sort(&sort)?).unwrap();
                }
                let body = self.term(*body);
                self.scopes.pop();
                let q = match name {
                    "forall" => "∀",
                    "exists" => "∃",
                    _ => "fun",
                };
                let sep = if name == "lambda" { " =>" } else { "," };
                format!("({q}{vars}{sep} {})", body?)
            }
            _ => match self.logic.s.symbols.get(&head).cloned() {
                Some(Symbol::Constructor(d, c)) => {
                    let mut out = format!("(T{d}.k{c}");
                    for x in args {
                        write!(out, " {}", self.term(*x)?).unwrap();
                    }
                    out.push(')');
                    out
                }
                Some(Symbol::Selector(d, c, f)) => {
                    let [x] = args else { return Err(UNSUPPORTED) };
                    let default = self.selector_default(d, c, f)?;
                    format!("(T{d}.s{c}_{f} {default} {})", self.term(*x)?)
                }
                Some(Symbol::Fun(..) | Symbol::Macro(..) | Symbol::Recursive(..)) => {
                    let f = self.lookup(head).ok_or(UNSUPPORTED)?;
                    let mut out = format!("({f}");
                    for x in args {
                        write!(out, " {}", self.term(*x)?).unwrap();
                    }
                    out.push(')');
                    out
                }
                _ => return Err(UNSUPPORTED),
            },
        })
    }

    fn negative(&self, x: Id) -> bool {
        matches!(self.logic.s.arena.call(x), Some(("-", [n])) if self.logic.s.arena.numeral(*n).is_some())
    }

    /// An integer literal `n` or `(- n)`.
    fn constant(&self, x: Id) -> Option<i128> {
        let a = &self.logic.s.arena;
        if let Some(n) = a.numeral(x) {
            return Some(n);
        }
        match a.call(x) {
            Some(("-", [n])) => a.numeral(*n).map(|n| -n),
            _ => None,
        }
    }

    fn selector_default(&mut self, d: usize, c: usize, f: usize) -> Result<String> {
        if let Some(n) = self.selectors.get(&(d, c, f)) {
            return Ok(n.clone());
        }
        let field = self.logic.s.datatypes[d].constructors[c].fields[f]
            .sort
            .clone();
        let n = format!("d{}", self.defaults.len());
        let ty = format!("T{d} → {}", self.sort(&field)?);
        self.defaults.push((n.clone(), ty));
        self.selectors.insert((d, c, f), n.clone());
        Ok(n)
    }

    fn zero_division(&mut self) -> (String, String) {
        if let Some(d) = &self.division {
            return d.clone();
        }
        let (dz, mz) = (
            format!("d{}", self.defaults.len()),
            format!("d{}", self.defaults.len() + 1),
        );
        self.defaults.push((dz.clone(), "Int → Int".into()));
        self.defaults.push((mz.clone(), "Int → Int".into()));
        self.division = Some((dz.clone(), mz.clone()));
        (dz, mz)
    }

    /// Product facts: squares are nonnegative, and for constant bounds
    /// `lo ≤ a`, `a ≤ hi` of both factors, the four McCormick products.
    fn hints(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        let distribute = "Int.sub_mul, Int.mul_sub";
        for (a, b) in &self.products {
            if a == b {
                out.push(format!("have := Shiki.Core.sq_nonneg {a}"));
            }
            // The tightest constant lower and upper bound of a factor.
            let factors = |x: &String| -> Vec<String> {
                let (mut lo, mut hi): (Option<i128>, Option<i128>) = (None, None);
                for (t, k, upper) in &self.bounds {
                    let k = *k;
                    if t != x {
                        continue;
                    }
                    if *upper {
                        hi = Some(hi.map_or(k, |h| h.min(k)));
                    } else {
                        lo = Some(lo.map_or(k, |l| l.max(k)));
                    }
                }
                let mut fs = vec![];
                if let Some(l) = lo {
                    fs.push(format!("({x} - ({l}))"));
                }
                if let Some(h) = hi {
                    fs.push(format!("(({h}) - {x})"));
                }
                fs
            };
            for fa in factors(a) {
                for fb in factors(b) {
                    let n = out.len();
                    out.push(format!(
                        "have p{n} := Shiki.Core.mul_nonneg_of {fa} {fb}; try simp only [{distribute}] at p{n}"
                    ));
                }
            }
            if out.len() >= 12 {
                break;
            }
        }
        out.truncate(12);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_datatypes_arrays_quantifiers_and_recursion() {
        let smt = "(declare-datatype D0 ((c0_0)(c0_1 (s0_1_0 Int) (s0_1_1 D0))))\n\
            (declare-const v0 D0)\n(declare-const a1 (Array Int Int))\n\
            (define-funs-rec ((g0 ((g0_0 D0)) Int)) ((ite ((_ is c0_0) g0_0) 0 (+ 1 (g0 (s0_1_1 g0_0))))))\n\
            (define-fun v2 () Int (* (s0_1_0 v0) (s0_1_0 v0)))\n\
            (declare-const bad0 Bool)\n(assert (=> bad0 (not (>= v2 0))))\n\
            (declare-const bad1 Bool)\n(assert (=> bad1 (not (forall ((q3 Int)) (! (= (select (store a1 0 q3) 0) q3) :pattern ((select a1 q3)))))))\n\
            (assert (or bad0 bad1))\n(check-sat)\n";
        let e = translate(smt, 7).unwrap();
        assert!(e.prelude.contains("inductive T0 where"));
        assert_eq!(e.theorems.len(), 2);
        assert_eq!(e.theorems[0].name, "noViolation7_0");
        let s = &e.theorems[1].statement;
        assert!(s.contains(" : T0 → Int)"), "{s}");
        assert!(s.contains("Shiki.Core.store"), "{s}");
        assert!(s.contains("(∀ (y"), "{s}");
        assert!(!e.theorems[0].hints.is_empty());
        // Negative constant bounds feed product hints too.
        let neg = "(declare-const v0 Int)\n(assert (>= v0 (- 5)))\n(assert (<= v0 (- 1)))\n\
            (define-fun bad0 () Bool (not (<= (* v0 v0) 25)))\n(assert (or bad0))\n(check-sat)\n";
        let e = translate(neg, 0).unwrap();
        let hints = e.theorems[0].hints.join("; ");
        assert!(
            hints.contains("(x0 - (-5))") && hints.contains("((-1) - x0)"),
            "{hints}"
        );
        assert!(
            translate(
                "(declare-const x (_ FloatingPoint 11 53))\n(assert true)\n(check-sat)\n",
                0
            )
            .is_err()
        );
    }
}
