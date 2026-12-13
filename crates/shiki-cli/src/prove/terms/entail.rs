//! A small, self-contained decision procedure for the *local* steps of a
//! solver proof (ADR 0095). It refutes `premises ∧ ¬goal` by case splitting
//! over Boolean structure. Each branch is closed by complementary literals,
//! congruence closure with constructor reasoning, or integer arithmetic:
//! Fourier–Motzkin elimination over monomials with integer tightening,
//! after adding pairwise products of the branch's inequalities when it
//! contains a nonlinear monomial. Every derived fact is implied by its
//! inputs, so a closed tableau is a proof. Failing to close one proves
//! nothing: the step is simply not accepted. Quantified formulas are
//! opaque atoms.
use super::script::{Script, Sort, Symbol};
use super::sexp::{Id, Node, Result};
use std::collections::{BTreeMap, HashMap, HashSet};

/// A disjunction of conjunctions of signed formulas.
type Cases = Vec<Vec<(Id, bool)>>;

const BUDGET: &str = "entailment budget exceeded";
const ROW_LIMIT: usize = 4096;
const PRODUCT_ROWS: usize = 16;

type Monomial = Vec<Id>;
type Poly = BTreeMap<Monomial, i128>;

enum Expansion {
    All(Vec<(Id, bool)>),
    Any(Cases),
}

#[derive(Clone, Default)]
struct Branch {
    /// Every signed formula already expanded on this branch.
    known: HashMap<Id, bool>,
    /// Choices not yet split.
    pending: Vec<Cases>,
    /// Boolean atoms with their polarity.
    atoms: HashMap<Id, bool>,
    /// Arithmetic literals `p ≤ 0` over Int terms (unnormalized terms).
    le: Vec<(Id, Id, i128)>,
    /// Equalities `a = b` of any sort, and disequalities.
    eq: Vec<(Id, Id)>,
    ne: Vec<(Id, Id)>,
}

pub struct Logic<'s> {
    pub s: &'s mut Script,
    steps: usize,
    norm_memo: HashMap<Id, Id>,
    /// Declared sorts of symbols the query does not declare (`None` after a
    /// conflicting redeclaration).
    sorts: HashMap<Id, Option<Sort>>,
    /// Inferred sorts of terms; cleared when a declaration is added.
    cache: HashMap<Id, Option<Sort>>,
    /// Solver-introduced functions (Skolem functions): arity and result.
    funs: HashMap<Id, (usize, Sort)>,
    defs: HashMap<Id, (Vec<Id>, Id)>,
    /// The last `entails` call ran out of budget.
    pub exhausted: bool,
    /// Steps over all calls; callers bound the work of a whole check.
    pub total: usize,
    t: Id,
    f: Id,
}

impl<'s> Logic<'s> {
    pub fn new(s: &'s mut Script) -> Result<Self> {
        let t = s.arena.atom("true")?;
        let f = s.arena.atom("false")?;
        let mut defs = HashMap::new();
        for c in &s.commands {
            if let super::script::Command::DefineFunsRec(funs) = c {
                for (name, params, _, body) in funs {
                    defs.insert(*name, (params.iter().map(|(p, _)| *p).collect(), *body));
                }
            }
        }
        Ok(Self {
            defs,
            exhausted: false,
            total: 0,
            s,
            steps: 0,
            norm_memo: HashMap::new(),
            sorts: HashMap::new(),
            cache: HashMap::new(),
            funs: HashMap::new(),
            t,
            f,
        })
    }

    /// Whether `premises ⊨ goal`. Exceeding the budget answers `false`.
    pub fn entails(&mut self, premises: &[Id], goal: Id) -> bool {
        self.steps = 0;
        let mut todo: Vec<(Id, bool)> = premises.iter().map(|p| (*p, true)).collect();
        todo.push((goal, false));
        // One unfolding of each recursive function applied in the step:
        // every model of the query satisfies its defining equation.
        let mut calls = vec![];
        for (f, _) in &todo {
            match self.norm(*f) {
                Ok(f) => self.recursive_calls(f, &mut calls),
                Err(_) => return false,
            }
        }
        calls.sort_unstable();
        calls.dedup();
        for call in calls.into_iter().take(32) {
            match self.unfold(call) {
                Ok(Some(eq)) => todo.insert(0, (eq, true)),
                Ok(None) => {}
                Err(_) => return false,
            }
        }
        let r = self.refute(todo, Branch::default(), 0);
        self.exhausted = r.is_err();
        matches!(r, Ok(true))
    }

    fn recursive_calls(&self, f: Id, out: &mut Vec<Id>) {
        let Some(items) = self.s.arena.items(f) else {
            return;
        };
        let Some(&head) = items.first() else { return };
        if self.binder(head) {
            return;
        }
        if self.defs.contains_key(&head) {
            out.push(f);
        }
        for x in &items[1..] {
            self.recursive_calls(*x, out);
        }
    }

    fn unfold(&mut self, call: Id) -> Result<Option<Id>> {
        let Some(items) = self.s.arena.items(call).map(<[Id]>::to_vec) else {
            return Ok(None);
        };
        let Some((params, body)) = items.first().and_then(|h| self.defs.get(h)).cloned() else {
            return Ok(None);
        };
        if params.len() + 1 != items.len() {
            return Ok(None);
        }
        let map = params.into_iter().zip(items[1..].iter().copied()).collect();
        let body = self.s.arena.substitute(body, &map)?;
        Ok(Some(self.s.arena.app("=", &[call, body])?))
    }

    /// Record the sort of a symbol the query does not declare: a bound
    /// variable or a solver-introduced constant. A conflicting second
    /// declaration makes the sort unknown, which only weakens reasoning.
    pub fn declare(&mut self, name: Id, sort: Sort) {
        if self.s.symbols.contains_key(&name) {
            return;
        }
        if !self.sorts.contains_key(&name) {
            self.cache.clear();
        }
        match self.sorts.get(&name) {
            Some(Some(s)) if *s == sort => {}
            Some(_) => {
                self.cache.clear();
                self.sorts.insert(name, None);
            }
            None => {
                self.sorts.insert(name, Some(sort));
            }
        }
    }

    /// Declare the variables of a binder list `((x Int) ...)`. Answers
    /// whether every variable was declared with its sort: a binder that
    /// shadows a query symbol or reuses a name at another sort is not, and
    /// callers must then treat the bound formula as opaque.
    pub fn bind(&mut self, binders: Id) -> bool {
        let Some(items) = self.s.arena.items(binders).map(<[Id]>::to_vec) else {
            return false;
        };
        let mut ok = true;
        for b in items {
            match self.s.arena.items(b).map(<[Id]>::to_vec).as_deref() {
                Some([name, sort]) => match self.s.sort(*sort) {
                    Ok(sort)
                        if !self.s.symbols.contains_key(name) && !self.funs.contains_key(name) =>
                    {
                        self.declare(*name, sort.clone());
                        ok &= self.sorts.get(name) == Some(&Some(sort));
                    }
                    _ => ok = false,
                },
                _ => ok = false,
            }
        }
        ok
    }

    /// A head that binds variables in its arguments.
    fn binder(&self, head: Id) -> bool {
        matches!(
            self.s.arena.text(head),
            Some("forall" | "exists" | "lambda" | "let")
        )
    }

    /// The declared sort of a symbol outside the query, if any.
    pub fn declared(&self, name: Id) -> Option<Option<Sort>> {
        self.sorts.get(&name).cloned()
    }

    /// Declare a solver-introduced function of `arity` arguments. Answers
    /// false if the name is a query symbol or was declared differently.
    pub fn declare_fun(&mut self, head: Id, arity: usize, sort: Sort) -> bool {
        if self.s.symbols.contains_key(&head) || self.sorts.contains_key(&head) {
            return false;
        }
        match self.funs.get(&head) {
            Some(f) => *f == (arity, sort),
            None => {
                self.cache.clear();
                self.funs.insert(head, (arity, sort));
                true
            }
        }
    }

    /// Declare a `let` or `lambda` variable for sort inference. Like
    /// `bind`, a name that shadows a query symbol or a solver function, or
    /// is used at another sort, has no sort, so nothing using it does.
    fn local(&mut self, name: Id, sort: Sort) -> bool {
        if self.s.symbols.contains_key(&name) || self.funs.contains_key(&name) {
            return false;
        }
        self.declare(name, sort.clone());
        self.sorts.get(&name) == Some(&Some(sort))
    }

    pub fn sort_of(&mut self, id: Id) -> Option<Sort> {
        if let Some(s) = self.sorts.get(&id) {
            return s.clone();
        }
        if let Some(s) = self.cache.get(&id) {
            return s.clone();
        }
        let sort = self.infer(id);
        self.cache.insert(id, sort.clone());
        sort
    }

    fn infer(&mut self, id: Id) -> Option<Sort> {
        let a = &self.s.arena;
        match a.node(id).clone() {
            Node::Atom(text) => {
                if a.numeral(id).is_some() {
                    return Some(Sort::Int);
                }
                if matches!(&*text, "true" | "false") {
                    return Some(Sort::Bool);
                }
                match self.s.symbols.get(&id)? {
                    Symbol::Const(s) => Some(s.clone()),
                    Symbol::Macro(p, s, _) if p.is_empty() => Some(s.clone()),
                    Symbol::Constructor(d, c)
                        if self.s.datatypes[*d].constructors[*c].fields.is_empty() =>
                    {
                        Some(Sort::Data(*d))
                    }
                    _ => None,
                }
            }
            Node::List(items) => {
                let &head = items.first()?;
                if self.s.tester(head).is_some() {
                    return Some(Sort::Bool);
                }
                if let Some(h) = a.items(head)
                    && h.len() == 3
                    && a.text(h[0]) == Some("as")
                    && a.text(h[1]) == Some("const")
                {
                    return self.s.sort(h[2]).ok();
                }
                if let Some(h) = a.items(head)
                    && h.len() == 3
                    && a.text(h[0]) == Some("_")
                    && a.text(h[1]) == Some("map")
                {
                    // Pointwise arithmetic keeps the element sort.
                    let op = a
                        .items(h[2])
                        .and_then(|o| o.first().copied())
                        .unwrap_or(h[2]);
                    let arith = matches!(a.text(op), Some("+" | "-" | "*" | "div" | "mod"));
                    return match self.sort_of(*items.get(1)?)? {
                        Sort::Array(i, e) if arith => Some(Sort::Array(i, e)),
                        Sort::Array(i, _) => Some(Sort::Array(i, Box::new(Sort::Bool))),
                        _ => None,
                    };
                }
                let name = a.text(head)?.to_owned();
                if name == "let" {
                    let [bindings, body] = items[1..] else {
                        return None;
                    };
                    for b in a.items(bindings)?.to_vec() {
                        let [v, e] = self.s.arena.items(b)?[..] else {
                            return None;
                        };
                        let sort = self.sort_of(e)?;
                        if !self.local(v, sort) {
                            return None;
                        }
                    }
                    return self.sort_of(body);
                }
                if name == "lambda" {
                    let [binders, body] = items[1..] else {
                        return None;
                    };
                    let mut params = vec![];
                    for b in a.items(binders)?.to_vec() {
                        let [v, s] = self.s.arena.items(b)?[..] else {
                            return None;
                        };
                        let sort = self.s.sort(s).ok()?;
                        if !self.local(v, sort.clone()) {
                            return None;
                        }
                        params.push(sort);
                    }
                    let [index] = &params[..] else { return None };
                    return Some(Sort::Array(
                        Box::new(index.clone()),
                        Box::new(self.sort_of(body)?),
                    ));
                }
                // Only well-sorted applications have a sort.
                let args = items[1..].to_vec();
                let all = |l: &mut Self, s: Sort| {
                    !args.is_empty() && args.iter().all(|x| l.sort_of(*x) == Some(s.clone()))
                };
                match name.as_str() {
                    "+" | "-" | "*" | "div" | "mod" | "abs" => {
                        all(self, Sort::Int).then_some(Sort::Int)
                    }
                    "<=" | "<" | ">=" | ">" => {
                        (args.len() == 2 && all(self, Sort::Int)).then_some(Sort::Bool)
                    }
                    "and" | "or" | "not" | "=>" | "xor" | "iff" => {
                        all(self, Sort::Bool).then_some(Sort::Bool)
                    }
                    "=" | "distinct" | "~" => {
                        let first = self.sort_of(*args.first()?)?;
                        (args.len() >= 2 && all(self, first)).then_some(Sort::Bool)
                    }
                    "forall" | "exists" => Some(Sort::Bool),
                    "ite" => {
                        let [c, x, y] = args[..] else { return None };
                        if self.sort_of(c) != Some(Sort::Bool) {
                            return None;
                        }
                        let s = self.sort_of(x)?;
                        (self.sort_of(y) == Some(s.clone())).then_some(s)
                    }
                    "select" => {
                        let [arr, i] = args[..] else { return None };
                        match self.sort_of(arr)? {
                            Sort::Array(k, e) if self.sort_of(i).as_ref() == Some(&*k) => Some(*e),
                            _ => None,
                        }
                    }
                    "store" => {
                        let [arr, i, v] = args[..] else { return None };
                        let sort = self.sort_of(arr)?;
                        match &sort {
                            Sort::Array(k, e)
                                if self.sort_of(i).as_ref() == Some(&**k)
                                    && self.sort_of(v).as_ref() == Some(&**e) =>
                            {
                                Some(sort)
                            }
                            _ => None,
                        }
                    }
                    _ if self.funs.get(&head).is_some_and(|f| f.0 == args.len()) => {
                        Some(self.funs[&head].1.clone())
                    }
                    _ => match self.s.symbols.get(&head)? {
                        Symbol::Fun(r) | Symbol::Macro(_, r, _) | Symbol::Recursive(r) => {
                            Some(r.clone())
                        }
                        Symbol::Constructor(d, _) => Some(Sort::Data(*d)),
                        Symbol::Selector(d, c, f) => Some(
                            self.s.datatypes[*d].constructors[*c].fields[*f]
                                .sort
                                .clone(),
                        ),
                        Symbol::Const(_) => None,
                    },
                }
            }
        }
    }

    /// Theory rewrites that are equalities in every model: reads through
    /// stores, constant and lambda arrays, pointwise maps, constructor
    /// tests and selections, absolute value and decided conditionals.
    pub fn norm(&mut self, id: Id) -> Result<Id> {
        if let Some(&r) = self.norm_memo.get(&id) {
            return Ok(r);
        }
        self.tick()?;
        let r = match self.s.arena.node(id).clone() {
            Node::Atom(_) => id,
            Node::List(items) if items.is_empty() => id,
            Node::List(items) if self.s.arena.text(items[0]) == Some("let") => {
                // `(let ((x a)) b)` is b[a/x] (capture-avoiding).
                let [_, pairs, body] = items[..] else {
                    return Err("malformed let");
                };
                let mut map = HashMap::new();
                for p in self.s.arena.items(pairs).ok_or("malformed let")?.to_vec() {
                    let [x, v] = self.s.arena.items(p).ok_or("malformed let")?[..] else {
                        return Err("malformed let");
                    };
                    if self.s.arena.text(x).is_none() || map.insert(x, v).is_some() {
                        return Err("malformed let");
                    }
                }
                let inlined = self.s.arena.substitute(body, &map)?;
                self.norm(inlined)?
            }
            Node::List(items) => {
                let head = items[0];
                if matches!(
                    self.s.arena.text(head),
                    Some("forall" | "exists" | "lambda")
                ) && items.len() == 3
                {
                    // Bound variables are opaque symbols to every rewrite.
                    // A binder that shadows a query symbol, or reuses a
                    // name at another sort, keeps its body unrewritten.
                    if !self.bind(items[1]) {
                        self.norm_memo.insert(id, id);
                        return Ok(id);
                    }
                    let body = self.norm(items[2])?;
                    let vars = self.s.arena.binders(items[1])?;
                    let quantifier = self.s.arena.text(head) != Some("lambda");
                    // Every sort is inhabited: a quantifier over variables
                    // its body does not mention is its body.
                    if quantifier && !vars.iter().any(|v| self.s.arena.mentions(body, *v)) {
                        body
                    } else if quantifier
                        && let Some((k, [inner_bs, inner_body])) = self.s.arena.call(body)
                        && Some(k) == self.s.arena.text(head)
                        && !self
                            .s
                            .arena
                            .binders(*inner_bs)?
                            .iter()
                            .any(|v| vars.contains(v))
                    {
                        // ∀x ∀y A is ∀x y A.
                        let (inner_bs, inner_body) = (*inner_bs, *inner_body);
                        let mut all = self.s.arena.items(items[1]).unwrap().to_vec();
                        all.extend_from_slice(self.s.arena.items(inner_bs).unwrap());
                        let bs = self.s.arena.list(all)?;
                        self.s.arena.list(vec![head, bs, inner_body])?
                    } else {
                        self.s.arena.list(vec![items[0], items[1], body])?
                    }
                } else {
                    let mut args = vec![];
                    for x in &items[1..] {
                        args.push(self.norm(*x)?);
                    }
                    self.rewrite(head, args)?
                }
            }
        };
        self.norm_memo.insert(id, r);
        Ok(r)
    }

    fn rewrite(&mut self, head: Id, args: Vec<Id>) -> Result<Id> {
        let a = &self.s.arena;
        let name = a.text(head).map(str::to_owned);
        if let Some((d, c)) = self.s.tester(head)
            && let [x] = args[..]
            && let Some((d2, c2)) = self.constructor_of(x)
        {
            return Ok(if d == d2 && c == c2 { self.t } else { self.f });
        }
        match (name.as_deref(), &args[..]) {
            (Some("select"), [arr, j]) => {
                let (arr, j) = (*arr, *j);
                if let Some((h, inner)) = self.s.arena.call(arr) {
                    let inner = inner.to_vec();
                    match (h, &inner[..]) {
                        ("store", [b, i, v]) => {
                            let (b, i, v) = (*b, *i, *v);
                            let cond = self.s.arena.app("=", &[i, j])?;
                            let cond = self.norm(cond)?;
                            let rest = self.s.arena.app("select", &[b, j])?;
                            let rest = self.norm(rest)?;
                            return self.rewrite_ite(cond, v, rest);
                        }
                        ("lambda", [binders, body]) => {
                            let vars = self.s.arena.binders(*binders)?;
                            if let [x] = vars[..] {
                                let map = HashMap::from([(x, j)]);
                                let body = self.s.arena.substitute(*body, &map)?;
                                return self.norm(body);
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(items) = self.s.arena.items(arr).map(<[Id]>::to_vec)
                    && let Some(&h) = items.first()
                    && let Some(hs) = self.s.arena.items(h).map(<[Id]>::to_vec)
                {
                    if hs.len() == 3
                        && self.s.arena.text(hs[0]) == Some("as")
                        && self.s.arena.text(hs[1]) == Some("const")
                        && items.len() == 2
                    {
                        return Ok(items[1]);
                    }
                    if hs.len() == 3
                        && self.s.arena.text(hs[0]) == Some("_")
                        && self.s.arena.text(hs[1]) == Some("map")
                    {
                        let op = match self.s.arena.node(hs[2]).clone() {
                            Node::Atom(_) => hs[2],
                            Node::List(f) => *f.first().ok_or("malformed map")?,
                        };
                        let mut elems = vec![op];
                        for x in &items[1..] {
                            let e = self.s.arena.app("select", &[*x, j])?;
                            elems.push(self.norm(e)?);
                        }
                        let applied = self.s.arena.list(elems)?;
                        return self.norm(applied);
                    }
                }
            }
            (Some("ite"), [c, x, y]) => return self.rewrite_ite(*c, *x, *y),
            (Some("abs"), [x]) => {
                let x = *x;
                let zero = self.s.arena.atom("0")?;
                let cond = self.s.arena.app(">=", &[x, zero])?;
                let neg = self.s.arena.app("-", &[x])?;
                return self.rewrite_ite(cond, x, neg);
            }
            _ => {}
        }
        if let Some(r) = self.canonical(name.as_deref(), &args)? {
            return Ok(r);
        }
        if let Some(Symbol::Selector(d, c, f)) = self.s.symbols.get(&head).cloned()
            && let [x] = args[..]
            && let Some((d2, c2)) = self.constructor_of(x)
            && d == d2
            && c == c2
        {
            return Ok(self.s.arena.items(x).unwrap()[1 + f]);
        }
        let mut all = vec![head];
        all.extend(args);
        self.s.arena.list(all)
    }

    fn rewrite_ite(&mut self, c: Id, x: Id, y: Id) -> Result<Id> {
        if c == self.t || x == y {
            return Ok(x);
        }
        if c == self.f {
            return Ok(y);
        }
        self.s.arena.app("ite", &[c, x, y])
    }

    /// Equivalence-preserving canonical forms: polynomials for integer
    /// terms, `P ≤ 0` and `P = 0` for comparisons, and flattened, sorted,
    /// deduplicated connectives. Different spellings of one fact by the
    /// solver and by the verifier thus become the same term.
    fn canonical(&mut self, name: Option<&str>, args: &[Id]) -> Result<Option<Id>> {
        let Some(name) = name else { return Ok(None) };
        let (t, f) = (self.t, self.f);
        let r = match (name, args) {
            ("+" | "*", _) | ("-", [_, ..]) => {
                let head = self.s.arena.atom(name)?;
                let mut all = vec![head];
                all.extend_from_slice(args);
                let term = self.s.arena.list(all)?;
                match self.lin(term) {
                    Some(p) => self.render(&p)?,
                    None => return Ok(None),
                }
            }
            ("<=" | "<" | ">=" | ">", [x, y]) if self.int(*x, *y) => {
                let (l, r) = if name.starts_with('>') {
                    (*y, *x)
                } else {
                    (*x, *y)
                };
                let (Some(pl), Some(pr)) = (self.lin(l), self.lin(r)) else {
                    return Ok(None);
                };
                let Some(mut p) = add(&pl, -1, &pr) else {
                    return Ok(None);
                };
                if name.len() == 1 {
                    let Some(c) = p.get(&vec![]).copied().unwrap_or(0).checked_add(1) else {
                        return Ok(None);
                    };
                    p.insert(vec![], c);
                    p.retain(|_, k| *k != 0);
                }
                self.le_zero(p)?
            }
            ("=" | "iff" | "~", [x, y]) if self.int(*x, *y) => {
                let (Some(px), Some(py)) = (self.lin(*x), self.lin(*y)) else {
                    return Ok(None);
                };
                let Some(p) = add(&px, -1, &py) else {
                    return Ok(None);
                };
                self.eq_zero(p)?
            }
            ("=" | "iff" | "~", [x, y]) => {
                let (x, y) = (*x, *y);
                if x == y {
                    t
                } else if self.boolean(x) || self.boolean(y) {
                    if x == t {
                        y
                    } else if y == t {
                        x
                    } else if x == f {
                        self.not(y)?
                    } else if y == f {
                        self.not(x)?
                    } else {
                        self.s.arena.app("=", &[x.min(y), x.max(y)])?
                    }
                } else if self.constructor_of(x).is_some()
                    && self.constructor_of(y).is_some()
                    && self.s.arena.items(x).is_none()
                    && self.s.arena.items(y).is_none()
                {
                    // Distinct nullary constructors.
                    f
                } else {
                    self.s.arena.app("=", &[x.min(y), x.max(y)])?
                }
            }
            ("distinct", [x, y]) => {
                let e = self.s.arena.app("=", &[*x, *y])?;
                let e = self.norm(e)?;
                self.not(e)?
            }
            ("not", [x]) => self.not(*x)?,
            ("=>", [x, y]) => {
                let nx = self.not(*x)?;
                self.connective("or", vec![nx, *y])?
            }
            ("and" | "or", _) => self.connective(name, args.to_vec())?,
            _ => return Ok(None),
        };
        Ok(Some(r))
    }

    fn int(&mut self, x: Id, y: Id) -> bool {
        self.sort_of(x) == Some(Sort::Int) && self.sort_of(y) == Some(Sort::Int)
    }

    fn not(&mut self, x: Id) -> Result<Id> {
        if x == self.t {
            return Ok(self.f);
        }
        if x == self.f {
            return Ok(self.t);
        }
        if let Some(("not", [y])) = self.s.arena.call(x) {
            return Ok(*y);
        }
        // ¬(P ≤ 0) is -P + 1 ≤ 0 over the integers.
        if let Some(("<=", [p, z])) = self.s.arena.call(x)
            && self.s.arena.numeral(*z) == Some(0)
            && let Some(lp) = self.lin(*p)
            && let Some(mut n) = scale(&lp, -1)
            && let Some(c) = n.get(&vec![]).copied().unwrap_or(0).checked_add(1)
        {
            n.insert(vec![], c);
            n.retain(|_, k| *k != 0);
            return self.le_zero(n);
        }
        self.s.arena.app("not", &[x])
    }

    fn connective(&mut self, name: &str, args: Vec<Id>) -> Result<Id> {
        let and = name == "and";
        let (unit, zero) = if and {
            (self.t, self.f)
        } else {
            (self.f, self.t)
        };
        let mut flat = vec![];
        let mut stack = args;
        stack.reverse();
        while let Some(x) = stack.pop() {
            if let Some((h, inner)) = self.s.arena.call(x)
                && h == name
            {
                let mut inner = inner.to_vec();
                inner.reverse();
                stack.extend(inner);
                continue;
            }
            if x == zero {
                return Ok(zero);
            }
            if x != unit {
                flat.push(x);
            }
        }
        flat.sort_unstable();
        flat.dedup();
        for x in &flat {
            if let Some(("not", [y])) = self.s.arena.call(*x)
                && flat.binary_search(y).is_ok()
            {
                return Ok(zero);
            }
        }
        Ok(match flat.len() {
            0 => unit,
            1 => flat[0],
            _ => self.s.arena.app(name, &flat)?,
        })
    }

    fn le_zero(&mut self, p: Poly) -> Result<Id> {
        let c = p.get(&vec![]).copied().unwrap_or(0);
        if p.keys().all(Vec::is_empty) {
            return Ok(if c <= 0 { self.t } else { self.f });
        }
        let g = p
            .iter()
            .filter(|(m, _)| !m.is_empty())
            .fold(0i128, |g, (_, k)| gcd(g, k.abs()));
        let mut q: Poly = p
            .iter()
            .filter(|(m, _)| !m.is_empty())
            .map(|(m, k)| (m.clone(), k / g))
            .collect();
        let Some(c) = c.checked_add(g - 1).map(|c| c.div_euclid(g)) else {
            return self.render_le(&p);
        };
        if c != 0 {
            q.insert(vec![], c);
        }
        self.render_le(&q)
    }

    fn render_le(&mut self, p: &Poly) -> Result<Id> {
        let lhs = self.render(p)?;
        let zero = self.s.arena.atom("0")?;
        self.s.arena.app("<=", &[lhs, zero])
    }

    fn eq_zero(&mut self, p: Poly) -> Result<Id> {
        let c = p.get(&vec![]).copied().unwrap_or(0);
        if p.keys().all(Vec::is_empty) {
            return Ok(if c == 0 { self.t } else { self.f });
        }
        let g = p
            .iter()
            .filter(|(m, _)| !m.is_empty())
            .fold(0i128, |g, (_, k)| gcd(g, k.abs()));
        if c % g != 0 {
            return Ok(self.f);
        }
        let sign = p
            .iter()
            .find(|(m, _)| !m.is_empty())
            .map_or(1, |(_, k)| k.signum());
        let q: Poly = p.iter().map(|(m, k)| (m.clone(), k / g * sign)).collect();
        let lhs = self.render(&q)?;
        let zero = self.s.arena.atom("0")?;
        self.s.arena.app("=", &[lhs, zero])
    }

    /// A polynomial over atoms for an integer term (canonical arguments).
    fn lin(&mut self, t: Id) -> Option<Poly> {
        if let Some(n) = self.s.arena.numeral(t) {
            return Some(
                Poly::from([(vec![], n)])
                    .into_iter()
                    .filter(|(_, k)| *k != 0)
                    .collect(),
            );
        }
        let call = self
            .s
            .arena
            .call(t)
            .map(|(h, a)| (h.to_owned(), a.to_vec()));
        match call.as_ref().map(|(h, a)| (h.as_str(), &a[..])) {
            Some(("-", [x])) => scale(&self.lin(*x)?, -1),
            Some(("+", args)) | Some(("-", args)) if !args.is_empty() => {
                let minus = call.as_ref().unwrap().0 == "-";
                let mut acc = Poly::new();
                for (i, x) in args.iter().enumerate() {
                    let px = self.lin(*x)?;
                    acc = add(&acc, if minus && i > 0 { -1 } else { 1 }, &px)?;
                }
                Some(acc)
            }
            Some(("*", args)) if !args.is_empty() => {
                let mut acc = Poly::from([(vec![], 1)]);
                for x in args {
                    acc = mul(&acc, &self.lin(*x)?)?;
                }
                if acc.keys().any(|m| m.len() > 4) {
                    return Some(Poly::from([(vec![t], 1)]));
                }
                Some(acc)
            }
            _ => (self.sort_of(t) == Some(Sort::Int)).then(|| Poly::from([(vec![t], 1)])),
        }
    }

    fn render(&mut self, p: &Poly) -> Result<Id> {
        let mut terms = vec![];
        for (m, k) in p {
            if *k == 0 {
                continue;
            }
            let num = self.number(*k)?;
            if m.is_empty() {
                terms.push(num);
                continue;
            }
            let mut factors = vec![];
            if *k != 1 {
                factors.push(num);
            }
            factors.extend_from_slice(m);
            terms.push(if factors.len() == 1 {
                factors[0]
            } else {
                self.s.arena.app("*", &factors)?
            });
        }
        Ok(match terms.len() {
            0 => self.s.arena.atom("0")?,
            1 => terms[0],
            _ => self.s.arena.app("+", &terms)?,
        })
    }

    fn number(&mut self, k: i128) -> Result<Id> {
        let n = self.s.arena.atom(&k.unsigned_abs().to_string())?;
        if k < 0 {
            self.s.arena.app("-", &[n])
        } else {
            Ok(n)
        }
    }

    fn constructor_of(&self, x: Id) -> Option<(usize, usize)> {
        match self.s.arena.node(x) {
            Node::Atom(_) => self.s.datatype_of_constructor(x),
            Node::List(items) => self.s.datatype_of_constructor(*items.first()?),
        }
    }

    fn tick(&mut self) -> Result<()> {
        self.steps += 1;
        self.total += 1;
        if self.steps > 200_000 {
            return Err(BUDGET);
        }
        Ok(())
    }

    /// Classify a signed formula: a conjunction of signed parts, a choice
    /// between alternatives, or a literal (`None`).
    fn expand(&mut self, f: Id, p: bool) -> Result<Option<Expansion>> {
        let call = self
            .s
            .arena
            .call(f)
            .map(|(h, a)| (h.to_owned(), a.to_vec()));
        let Some((h, args)) = call else {
            return Ok(None);
        };
        let alpha = |v: Vec<(Id, bool)>| Ok(Some(Expansion::All(v)));
        let beta = |v: Cases| Ok(Some(Expansion::Any(v)));
        match (h.as_str(), &args[..]) {
            ("not", [a]) => alpha(vec![(*a, !p)]),
            ("and" | "or", _) => {
                if (h == "and") == p {
                    alpha(args.iter().map(|x| (*x, p)).collect())
                } else {
                    beta(args.iter().map(|x| vec![(*x, p)]).collect())
                }
            }
            ("=>", [x, y]) => {
                if p {
                    beta(vec![vec![(*x, false)], vec![(*y, true)]])
                } else {
                    alpha(vec![(*x, true), (*y, false)])
                }
            }
            ("xor", [x, y]) => {
                let (x, y) = (*x, *y);
                if p {
                    beta(vec![
                        vec![(x, true), (y, false)],
                        vec![(x, false), (y, true)],
                    ])
                } else {
                    beta(vec![
                        vec![(x, true), (y, true)],
                        vec![(x, false), (y, false)],
                    ])
                }
            }
            ("=" | "iff" | "~", [x, y]) if self.boolean(*x) || self.boolean(*y) => {
                let (x, y) = (*x, *y);
                if p {
                    beta(vec![
                        vec![(x, true), (y, true)],
                        vec![(x, false), (y, false)],
                    ])
                } else {
                    beta(vec![
                        vec![(x, true), (y, false)],
                        vec![(x, false), (y, true)],
                    ])
                }
            }
            ("ite", [c, x, y]) if self.boolean(*x) || self.boolean(*y) => {
                let (c, x, y) = (*c, *x, *y);
                beta(vec![vec![(c, true), (x, p)], vec![(c, false), (y, p)]])
            }
            ("distinct", _) if args.len() > 2 => {
                let mut pairs = vec![];
                for i in 0..args.len() {
                    for j in i + 1..args.len() {
                        pairs.push(self.s.arena.app("=", &[args[i], args[j]])?);
                    }
                }
                if p {
                    alpha(pairs.into_iter().map(|e| (e, false)).collect())
                } else {
                    beta(pairs.into_iter().map(|e| vec![(e, true)]).collect())
                }
            }
            ("distinct", [x, y]) => {
                let e = self.s.arena.app("=", &[*x, *y])?;
                alpha(vec![(e, !p)])
            }
            _ => {
                // A conditional inside an atom: split on its condition.
                if let Some((ite, c, x, y)) = self.find_ite(f) {
                    let fx = self.replace(f, ite, x)?;
                    let fy = self.replace(f, ite, y)?;
                    beta(vec![vec![(c, true), (fx, p)], vec![(c, false), (fy, p)]])
                } else {
                    Ok(None)
                }
            }
        }
    }

    /// Refute a branch. Conjunctive parts are expanded first; choices wait
    /// until nothing else is left, and a choice whose alternatives are
    /// already decided is resolved without splitting.
    fn refute(&mut self, mut todo: Vec<(Id, bool)>, mut b: Branch, depth: usize) -> Result<bool> {
        if depth > 512 {
            return Err(BUDGET);
        }
        loop {
            while let Some((f, p)) = todo.pop() {
                self.tick()?;
                let f = self.norm(f)?;
                if f == self.t || f == self.f {
                    if (f == self.t) != p {
                        return Ok(true);
                    }
                    continue;
                }
                match b.known.get(&f) {
                    Some(&q) if q != p => return Ok(true),
                    Some(_) => continue,
                    None => {
                        b.known.insert(f, p);
                    }
                }
                match self.expand(f, p)? {
                    Some(Expansion::All(parts)) => todo.extend(parts),
                    Some(Expansion::Any(choices)) => b.pending.push(choices),
                    None => {
                        if self.literal(f, p, &mut b, &mut todo)? {
                            return Ok(true);
                        }
                    }
                }
            }
            // Resolve choices against what the branch already decides.
            let mut best: Option<(usize, Cases)> = None;
            let mut forced = None;
            let mut i = 0;
            while i < b.pending.len() {
                let mut open = vec![];
                let mut satisfied = false;
                for alt in &b.pending[i] {
                    let mut status = Some(true); // all known true
                    for &(g, q) in alt {
                        let g = self.norm(g)?;
                        let known = if g == self.t {
                            Some(true)
                        } else if g == self.f {
                            Some(false)
                        } else {
                            b.known.get(&g).copied()
                        };
                        match known {
                            Some(k) if k != q => {
                                status = None;
                                break;
                            }
                            Some(_) => {}
                            None => {
                                if status == Some(true) {
                                    status = Some(false);
                                }
                            }
                        }
                    }
                    match status {
                        Some(true) => {
                            satisfied = true;
                            break;
                        }
                        Some(false) => open.push(alt.clone()),
                        None => {}
                    }
                }
                if satisfied {
                    b.pending.swap_remove(i);
                    continue;
                }
                match open.len() {
                    0 => return Ok(true),
                    1 => {
                        forced = Some(i);
                        b.pending[i] = open;
                        break;
                    }
                    n => {
                        if best.as_ref().is_none_or(|(_, o)| n < o.len()) {
                            best = Some((i, open));
                        }
                    }
                }
                i += 1;
            }
            if let Some(i) = forced {
                let alt = b.pending.swap_remove(i).pop().unwrap();
                todo.extend(alt);
                continue;
            }
            let Some((i, choices)) = best else {
                return self.theory(&b);
            };
            // Prune with the theories before splitting.
            if self.theory(&b)? {
                return Ok(true);
            }
            b.pending.swap_remove(i);
            for alt in choices {
                if !self.refute(alt, b.clone(), depth + 1)? {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
    }

    fn boolean(&mut self, x: Id) -> bool {
        self.sort_of(x) == Some(Sort::Bool)
    }

    /// Record a literal. Answers whether the branch closed at once.
    fn literal(
        &mut self,
        f: Id,
        p: bool,
        b: &mut Branch,
        todo: &mut Vec<(Id, bool)>,
    ) -> Result<bool> {
        let call = self
            .s
            .arena
            .call(f)
            .map(|(h, a)| (h.to_owned(), a.to_vec()));
        if let Some((h, args)) = &call
            && let [x, y] = args[..]
        {
            let int =
                |l: &mut Self| l.sort_of(x) == Some(Sort::Int) || l.sort_of(y) == Some(Sort::Int);
            match h.as_str() {
                "<=" | "<" | ">=" | ">" if int(self) => {
                    // x ≤ y is x - y ≤ 0; x < y is x - y + 1 ≤ 0.
                    let (l, r) = if h.starts_with('>') { (y, x) } else { (x, y) };
                    let strict = h.len() == 1;
                    let row = if p {
                        (l, r, i128::from(strict))
                    } else {
                        // ¬(l ≤ r) is r < l; ¬(l < r) is r ≤ l.
                        (r, l, i128::from(!strict))
                    };
                    b.le.push(row);
                    return Ok(false);
                }
                "=" if int(self) => {
                    if p {
                        b.le.push((x, y, 0));
                        b.le.push((y, x, 0));
                        b.eq.push((x, y));
                        // Canonical `a - b = 0` or `a - c = 0` equates terms.
                        if self.s.arena.numeral(y) == Some(0)
                            && let Some(p) = self.lin(x)
                            && p.len() == 2
                        {
                            let mut it = p.iter();
                            let (m1, k1) = it.next().unwrap();
                            let (m2, k2) = it.next().unwrap();
                            if m1.is_empty() && m2.len() == 1 && *k2 == 1 {
                                let c = self.number(-k1)?;
                                b.eq.push((m2[0], c));
                            } else if m1.len() == 1
                                && m2.len() == 1
                                && k1 + k2 == 0
                                && k1.abs() == 1
                            {
                                b.eq.push((m1[0], m2[0]));
                            }
                        }
                    } else {
                        let lt = self.s.arena.app("<", &[x, y])?;
                        let gt = self.s.arena.app("<", &[y, x])?;
                        let or = self.s.arena.app("or", &[lt, gt])?;
                        todo.push((or, true));
                    }
                    return Ok(false);
                }
                "=" => {
                    if x == y {
                        return Ok(!p);
                    }
                    if p {
                        b.eq.push((x, y));
                    } else {
                        b.ne.push((x, y));
                    }
                    return Ok(false);
                }
                _ => {}
            }
        }
        match b.atoms.insert(f, p) {
            Some(q) if q != p => Ok(true),
            _ => Ok(false),
        }
    }

    /// The first conditional term inside an atom, outside binders.
    fn find_ite(&self, f: Id) -> Option<(Id, Id, Id, Id)> {
        let a = &self.s.arena;
        let items = a.items(f)?;
        if self.binder(*items.first()?) {
            return None;
        }
        for &x in &items[1..] {
            if let Some(("ite", [c, y, z])) = a.call(x) {
                return Some((x, *c, *y, *z));
            }
            if let Some(found) = self.find_ite(x) {
                return Some(found);
            }
        }
        None
    }

    fn replace(&mut self, f: Id, from: Id, to: Id) -> Result<Id> {
        if f == from {
            return Ok(to);
        }
        let Some(items) = self.s.arena.items(f).map(<[Id]>::to_vec) else {
            return Ok(f);
        };
        if items.first().is_none_or(|h| self.binder(*h)) {
            return Ok(f);
        }
        let mut out = vec![];
        for x in items {
            out.push(self.replace(x, from, to)?);
        }
        self.s.arena.list(out)
    }

    /// Close a fully decomposed branch with congruence closure, constructor
    /// reasoning and integer arithmetic.
    fn theory(&mut self, b: &Branch) -> Result<bool> {
        let mut cc = Congruence::default();
        let mut terms = vec![];
        for (x, y) in b.eq.iter().chain(&b.ne) {
            terms.push(*x);
            terms.push(*y);
        }
        terms.extend(b.atoms.keys());
        for (x, y, _) in &b.le {
            terms.push(*x);
            terms.push(*y);
        }
        for t in terms {
            cc.add(self, t)?;
        }
        for (x, y) in &b.eq {
            cc.union(*x, *y);
        }
        cc.close(self)?;
        if cc.conflict {
            return Ok(true);
        }
        // Constructor tests: a value is built by exactly one constructor,
        // and `is c x` gives x = c(sel₁ x, …) (the datatype axioms).
        for _ in 0..16 {
            let mut positive: HashMap<Id, (usize, usize, Id)> = HashMap::new();
            let mut negative: HashMap<Id, (usize, HashSet<usize>, Id)> = HashMap::new();
            for (&atom, &p) in &b.atoms {
                let Some(items) = self.s.arena.items(atom).map(<[Id]>::to_vec) else {
                    continue;
                };
                let Some((d, c)) = items.first().and_then(|h| self.s.tester(*h)) else {
                    continue;
                };
                if items.len() != 2 {
                    continue;
                }
                let r = cc.find(items[1]);
                if p {
                    if let Some(&(d2, c2, _)) = positive.get(&r)
                        && (d2, c2) != (d, c)
                    {
                        return Ok(true);
                    }
                    positive.insert(r, (d, c, items[1]));
                } else {
                    negative
                        .entry(r)
                        .or_insert((d, HashSet::new(), items[1]))
                        .1
                        .insert(c);
                }
            }
            let mut builds = vec![];
            for (r, (d, c, x)) in &positive {
                if negative.get(r).is_some_and(|(_, n, _)| n.contains(c)) {
                    return Ok(true);
                }
                if !cc.constructor.contains_key(r) {
                    builds.push((*d, *c, *x));
                }
            }
            for (r, (d, n, x)) in &negative {
                let all = self.s.datatypes[*d].constructors.len();
                if n.len() >= all {
                    return Ok(true);
                }
                if n.len() + 1 == all
                    && !positive.contains_key(r)
                    && !cc.constructor.contains_key(r)
                {
                    let c = (0..all).find(|c| !n.contains(c)).unwrap();
                    builds.push((*d, c, *x));
                }
            }
            if builds.is_empty() {
                break;
            }
            for (d, c, x) in builds {
                let ctor = &self.s.datatypes[d].constructors[c];
                let name = ctor.name;
                let sels: Vec<Id> = ctor.fields.iter().map(|f| f.selector).collect();
                let term = if sels.is_empty() {
                    name
                } else {
                    let mut items = vec![name];
                    for sel in sels {
                        items.push(self.s.arena.list(vec![sel, x])?);
                    }
                    self.s.arena.list(items)?
                };
                cc.add(self, term)?;
                cc.union(term, x);
            }
            cc.close(self)?;
            if cc.conflict {
                return Ok(true);
            }
        }
        for (x, y) in &b.ne {
            if cc.find(*x) == cc.find(*y) {
                return Ok(true);
            }
        }
        if self.quantifier_clash(b)? {
            return Ok(true);
        }
        let mut seen: HashMap<Id, bool> = HashMap::new();
        for (&atom, &p) in &b.atoms {
            let r = cc.find(atom);
            if let Some(q) = seen.insert(r, p)
                && q != p
            {
                return Ok(true);
            }
            // A tester on a term whose class holds a constructor.
            if let Some(items) = self.s.arena.items(atom).map(<[Id]>::to_vec)
                && items.len() == 2
                && let Some((d, c)) = self.s.tester(items[0])
                && let r = cc.find(items[1])
                && let Some(&(d2, c2)) = cc.constructor.get(&r)
                && ((d == d2 && c == c2) != p)
            {
                return Ok(true);
            }
        }
        // Integer arithmetic over congruence classes of atoms.
        let mut rows = vec![];
        for (x, y, k) in &b.le {
            let px = self.poly(*x, &mut cc)?;
            let py = self.poly(*y, &mut cc)?;
            let (Some(px), Some(py)) = (px, py) else {
                continue;
            };
            let Some(mut row) = add(&px, -1, &py) else {
                continue;
            };
            let Some(c) = row.get(&vec![]).copied().unwrap_or(0).checked_add(*k) else {
                continue;
            };
            row.insert(vec![], c);
            rows.push(row);
        }
        // Int-sorted equal classes give equal integers.
        let classes = cc.int_classes(self);
        for members in classes {
            for pair in members.windows(2) {
                if let (Some(a), Some(c)) =
                    (self.poly(pair[0], &mut cc)?, self.poly(pair[1], &mut cc)?)
                    && let Some(d) = add(&a, -1, &c)
                {
                    rows.push(d.clone());
                    if let Some(n) = scale(&d, -1) {
                        rows.push(n);
                    }
                }
            }
        }
        rows.extend(std::mem::take(&mut cc.extra));
        Ok(farkas(rows, &mut self.steps))
    }

    /// `∀xs A` and `¬∀xs B` (or `∃xs A` and `¬∃xs B`) with `A ⊨ B` for
    /// arbitrary xs cannot both hold.
    fn quantifier_clash(&mut self, b: &Branch) -> Result<bool> {
        let mut pos = vec![];
        let mut neg = vec![];
        for (&atom, &p) in &b.atoms {
            if let Some((k @ ("forall" | "exists"), [bs, body])) = self.s.arena.call(atom) {
                let entry = (k == "forall", *bs, *body);
                if p { pos.push(entry) } else { neg.push(entry) }
            }
        }
        let mut tries = 0;
        for &(k1, bs1, a) in &pos {
            for &(k2, bs2, c) in &neg {
                if k1 != k2 || bs1 != bs2 {
                    continue;
                }
                tries += 1;
                if tries > 16 {
                    return Ok(false);
                }
                if !self.bind(bs1) {
                    continue;
                }
                if self.refute(vec![(a, true), (c, false)], Branch::default(), 1)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// The polynomial of an Int term over congruence-class atoms.
    fn poly(&mut self, t: Id, cc: &mut Congruence) -> Result<Option<Poly>> {
        self.tick()?;
        if let Some(n) = self.s.arena.numeral(t) {
            return Ok(Some(Poly::from([(vec![], n)])));
        }
        let call = self
            .s
            .arena
            .call(t)
            .map(|(h, a)| (h.to_owned(), a.to_vec()));
        let result = match call.as_ref().map(|(h, a)| (h.as_str(), &a[..])) {
            Some(("-", [x])) => self.poly(*x, cc)?.and_then(|p| scale(&p, -1)),
            Some(("+", args)) | Some(("-", args)) if !args.is_empty() => {
                let minus = call.as_ref().unwrap().0 == "-";
                let mut acc = Poly::new();
                for (i, x) in args.iter().enumerate() {
                    let Some(px) = self.poly(*x, cc)? else {
                        return Ok(None);
                    };
                    let k = if minus && i > 0 { -1 } else { 1 };
                    let Some(next) = add(&acc, k, &px) else {
                        return Ok(None);
                    };
                    acc = next;
                }
                Some(acc)
            }
            Some(("*", args)) if !args.is_empty() => {
                let mut acc = Poly::from([(vec![], 1)]);
                for x in args {
                    let Some(px) = self.poly(*x, cc)? else {
                        return Ok(None);
                    };
                    let Some(next) = mul(&acc, &px) else {
                        return Ok(None);
                    };
                    acc = next;
                }
                if acc.keys().any(|m| m.len() > 4) {
                    Some(self.atom(t, cc)?)
                } else {
                    Some(acc)
                }
            }
            Some(("div" | "mod", [x, k])) if self.s.arena.numeral(*k).is_some_and(|k| k != 0) => {
                // x = k*q + r with 0 ≤ r < |k|, for a literal k ≠ 0.
                let k = self.s.arena.numeral(*k).unwrap();
                let (x, kid) = (*x, call.as_ref().unwrap().1[1]);
                let q = self.s.arena.app("div", &[x, kid])?;
                let r = self.s.arena.app("mod", &[x, kid])?;
                let (pq, pr) = (self.atom(q, cc)?, self.atom(r, cc)?);
                if let Some(px) = self.poly(x, cc)?
                    && let Some(kq) = scale(&pq, k)
                    && let Some(s) = add(&kq, 1, &pr)
                    && let Some(d) = add(&s, -1, &px)
                {
                    cc.extra.push(d.clone());
                    if let Some(n) = scale(&d, -1) {
                        cc.extra.push(n);
                    }
                    if let Some(n) = scale(&pr, -1) {
                        cc.extra.push(n);
                    }
                    let mut upper = pr.clone();
                    *upper.entry(vec![]).or_insert(0) += 1 - k.abs();
                    cc.extra.push(upper);
                }
                Some(if call.as_ref().unwrap().0 == "div" {
                    pq
                } else {
                    pr
                })
            }
            _ => {
                if self.sort_of(t) != Some(Sort::Int) {
                    return Ok(None);
                }
                Some(self.atom(t, cc)?)
            }
        };
        Ok(result)
    }

    fn atom(&mut self, t: Id, cc: &mut Congruence) -> Result<Poly> {
        cc.add(self, t)?;
        Ok(Poly::from([(vec![cc.find(t)], 1)]))
    }
}

fn add(a: &Poly, k: i128, b: &Poly) -> Option<Poly> {
    let mut out = a.clone();
    for (m, c) in b {
        let e = out.entry(m.clone()).or_insert(0);
        *e = e.checked_add(c.checked_mul(k)?)?;
        if *e == 0 {
            out.remove(m);
        }
    }
    Some(out)
}

fn scale(a: &Poly, k: i128) -> Option<Poly> {
    a.iter()
        .map(|(m, c)| Some((m.clone(), c.checked_mul(k)?)))
        .collect()
}

fn mul(a: &Poly, b: &Poly) -> Option<Poly> {
    let mut out = Poly::new();
    for (ma, ca) in a {
        for (mb, cb) in b {
            let mut m = ma.clone();
            m.extend_from_slice(mb);
            m.sort_unstable();
            let e = out.entry(m.clone()).or_insert(0);
            *e = e.checked_add(ca.checked_mul(*cb)?)?;
            if *e == 0 {
                out.remove(&m);
            }
        }
    }
    Some(out)
}

/// Refute `row ≤ 0` for every row, over the integers.
fn farkas(mut rows: Vec<Poly>, steps: &mut usize) -> bool {
    let nonlinear = rows.iter().any(|r| r.keys().any(|m| m.len() > 1));
    if nonlinear {
        // Products of two nonpositive rows are nonnegative; squares too.
        let mut extra = vec![];
        let base: Vec<Poly> = rows.iter().take(PRODUCT_ROWS).cloned().collect();
        for i in 0..base.len() {
            for j in i..base.len() {
                if let Some(p) = mul(&base[i], &base[j]).and_then(|p| scale(&p, -1)) {
                    extra.push(p);
                }
            }
        }
        let mut squares = HashSet::new();
        for r in &rows {
            for m in r.keys() {
                if let [x, y] = m[..]
                    && x == y
                {
                    squares.insert(x);
                }
            }
        }
        for x in squares {
            extra.push(Poly::from([(vec![x, x], -1)]));
        }
        rows.extend(extra);
    }
    // Dense variable indices for the monomials.
    let mut vars: Vec<Monomial> = vec![];
    let mut index: HashMap<Monomial, usize> = HashMap::new();
    let mut dense = vec![];
    for r in rows {
        let mut row = BTreeMap::new();
        let mut c = 0i128;
        for (m, k) in r {
            if m.is_empty() {
                c = k;
            } else {
                let next = vars.len();
                let v = *index.entry(m.clone()).or_insert(next);
                if v == next {
                    vars.push(m);
                }
                row.insert(v, k);
            }
        }
        if let Some(r) = tighten(row, c) {
            dense.push(r);
        }
    }
    eliminate(dense, vars.len(), steps)
}

type Row = (BTreeMap<usize, i128>, i128);

/// Divide by the gcd of the coefficients, rounding the constant up: for
/// integer x, Σ a·x + c ≤ 0 implies Σ (a/g)·x + ⌈c/g⌉ ≤ 0.
fn tighten(row: BTreeMap<usize, i128>, c: i128) -> Option<Row> {
    let g = row
        .values()
        .fold(0i128, |g, k| gcd(g, k.checked_abs().unwrap_or(0)));
    if g <= 1 {
        return Some((row, c));
    }
    let row = row.into_iter().map(|(v, k)| (v, k / g)).collect();
    let c = c.checked_add(g - 1)?.div_euclid(g);
    Some((row, c))
}

fn gcd(a: i128, b: i128) -> i128 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Use equalities (a row together with its negation) with a unit
/// coefficient to substitute a variable exactly, which keeps integrality
/// information that Fourier–Motzkin elimination would lose.
fn substitute(mut rows: Vec<Row>, steps: &mut usize) -> Option<Vec<Row>> {
    loop {
        *steps += 1;
        let negated = |r: &Row| -> Option<Row> {
            Some((
                r.0.iter()
                    .map(|(v, k)| Some((*v, k.checked_neg()?)))
                    .collect::<Option<_>>()?,
                r.1.checked_neg()?,
            ))
        };
        let mut pick = None;
        'search: for (i, r) in rows.iter().enumerate() {
            let Some(n) = negated(r) else { continue };
            if let Some(j) = rows.iter().position(|x| *x == n) {
                // gcd test: Σ a·x = -c needs gcd(a) | c.
                let g = r.0.values().fold(0i128, |g, k| gcd(g, k.abs()));
                if g > 1 && r.1 % g != 0 {
                    return None;
                }
                for (v, k) in &r.0 {
                    if k.abs() == 1 {
                        pick = Some((i, j, *v));
                        break 'search;
                    }
                }
            }
        }
        let Some((i, j, v)) = pick else {
            return Some(rows);
        };
        let e = rows[i].clone();
        let unit = e.0[&v];
        let mut next = vec![];
        for (k, r) in rows.into_iter().enumerate() {
            if k == i || k == j {
                continue;
            }
            let Some(&a) = r.0.get(&v) else {
                next.push(r);
                continue;
            };
            // r - (a/unit)·e cancels v; unit is ±1.
            let Some(c) = combine(&r, 1, &e, -(a * unit)) else {
                continue;
            };
            let Some(c) = tighten(c.0, c.1) else { continue };
            next.push(c);
        }
        rows = next;
    }
}

fn eliminate(rows: Vec<Row>, vars: usize, steps: &mut usize) -> bool {
    if rows.iter().any(|(r, c)| r.is_empty() && *c > 0) {
        return true;
    }
    let Some(mut rows) = substitute(rows, steps) else {
        return true;
    };
    let mut alive: Vec<bool> = vec![true; vars];
    loop {
        if rows.iter().any(|(r, c)| r.is_empty() && *c > 0) {
            return true;
        }
        rows.retain(|(r, _)| !r.is_empty());
        if rows.is_empty() || rows.len() > ROW_LIMIT {
            return false;
        }
        // Eliminate the variable with the fewest combinations.
        let mut best: Option<(usize, usize)> = None;
        for (v, live) in alive.iter().enumerate() {
            if !live {
                continue;
            }
            let pos = rows
                .iter()
                .filter(|(r, _)| r.get(&v).is_some_and(|k| *k > 0))
                .count();
            let neg = rows
                .iter()
                .filter(|(r, _)| r.get(&v).is_some_and(|k| *k < 0))
                .count();
            if pos + neg == 0 {
                continue;
            }
            let cost = pos * neg;
            if best.is_none_or(|(_, c)| cost < c) {
                best = Some((v, cost));
            }
        }
        let Some((v, _)) = best else {
            return false;
        };
        alive[v] = false;
        let (with, mut rest): (Vec<Row>, Vec<Row>) =
            rows.into_iter().partition(|(r, _)| r.contains_key(&v));
        let mut seen = HashSet::new();
        for lo in with.iter().filter(|(r, _)| r[&v] < 0) {
            for hi in with.iter().filter(|(r, _)| r[&v] > 0) {
                *steps += 1;
                if *steps > 400_000 {
                    return false;
                }
                let (a, b) = (hi.0[&v], -lo.0[&v]);
                let Some(r) = combine(lo, a, hi, b) else {
                    continue;
                };
                let Some(r) = tighten(r.0, r.1) else {
                    continue;
                };
                if r.0.is_empty() && r.1 > 0 {
                    return true;
                }
                let key: Vec<(usize, i128)> = r.0.iter().map(|(k, v)| (*k, *v)).collect();
                if seen.insert((key, r.1)) {
                    rest.push(r);
                }
            }
        }
        rows = rest;
    }
}

fn combine(x: &Row, a: i128, y: &Row, b: i128) -> Option<Row> {
    let mut out = BTreeMap::new();
    for (v, k) in &x.0 {
        out.insert(*v, k.checked_mul(a)?);
    }
    for (v, k) in &y.0 {
        let e = out.entry(*v).or_insert(0i128);
        *e = e.checked_add(k.checked_mul(b)?)?;
    }
    out.retain(|_, k| *k != 0);
    let c = x.1.checked_mul(a)?.checked_add(y.1.checked_mul(b)?)?;
    Some((out, c))
}

/// Union-find with congruence over the terms of one branch.
#[derive(Default)]
struct Congruence {
    parent: HashMap<Id, Id>,
    terms: Vec<Id>,
    constructor: HashMap<Id, (usize, usize)>,
    conflict: bool,
    extra: Vec<Poly>,
}

impl Congruence {
    fn add(&mut self, l: &mut Logic<'_>, t: Id) -> Result<()> {
        if self.parent.contains_key(&t) {
            return Ok(());
        }
        l.tick()?;
        self.parent.insert(t, t);
        self.terms.push(t);
        if let Some(items) = l.s.arena.items(t).map(<[Id]>::to_vec)
            && items.first().is_some_and(|h| !l.binder(*h))
        {
            for x in &items[1..] {
                self.add(l, *x)?;
            }
        }
        Ok(())
    }

    fn find(&mut self, t: Id) -> Id {
        let p = *self.parent.get(&t).unwrap_or(&t);
        if p == t {
            return t;
        }
        let r = self.find(p);
        self.parent.insert(t, r);
        r
    }

    fn union(&mut self, a: Id, b: Id) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.parent.insert(ra.max(rb), ra.min(rb));
        }
    }

    fn close(&mut self, l: &mut Logic<'_>) -> Result<()> {
        loop {
            l.tick()?;
            let mut changed = false;
            let mut signatures: HashMap<Vec<Id>, Id> = HashMap::new();
            let mut ctor: HashMap<Id, (Id, usize, usize)> = HashMap::new();
            for t in self.terms.clone() {
                let shape = match l.s.arena.node(t).clone() {
                    Node::Atom(_) => {
                        if let Some((d, c)) = l.s.datatype_of_constructor(t) {
                            Some((t, d, c))
                        } else {
                            None
                        }
                    }
                    Node::List(items) => {
                        if items.first().is_none_or(|h| l.binder(*h)) {
                            continue;
                        }
                        let sig: Vec<Id> = items.iter().map(|x| self.find(*x)).collect();
                        if let Some(&other) = signatures.get(&sig) {
                            if self.find(other) != self.find(t) {
                                self.union(other, t);
                                changed = true;
                            }
                        } else {
                            signatures.insert(sig, t);
                        }
                        l.s.datatype_of_constructor(items[0])
                            .map(|(d, c)| (t, d, c))
                    }
                };
                if let Some((t, d, c)) = shape {
                    let r = self.find(t);
                    match ctor.get(&r) {
                        Some(&(other, d2, c2)) => {
                            if (d, c) != (d2, c2) {
                                self.conflict = true;
                                return Ok(());
                            }
                            // Constructors are injective.
                            let xs = l.s.arena.items(t).map(<[Id]>::to_vec).unwrap_or_default();
                            let ys =
                                l.s.arena
                                    .items(other)
                                    .map(<[Id]>::to_vec)
                                    .unwrap_or_default();
                            for (x, y) in xs.iter().zip(&ys).skip(1) {
                                if self.find(*x) != self.find(*y) {
                                    self.union(*x, *y);
                                    changed = true;
                                }
                            }
                        }
                        None => {
                            ctor.insert(r, (t, d, c));
                        }
                    }
                }
            }
            // Selections from a known constructor.
            for t in self.terms.clone() {
                if let Some(items) = l.s.arena.items(t).map(<[Id]>::to_vec)
                    && items.len() == 2
                    && let Some(Symbol::Selector(d, c, f)) = l.s.symbols.get(&items[0]).cloned()
                    && let Some(&(k, d2, c2)) = ctor.get(&self.find(items[1]))
                    && (d, c) == (d2, c2)
                    && let Some(fields) = l.s.arena.items(k).map(<[Id]>::to_vec)
                    && let Some(&field) = fields.get(1 + f)
                {
                    self.add(l, field)?;
                    if self.find(field) != self.find(t) {
                        self.union(field, t);
                        changed = true;
                    }
                }
            }
            let t = l.t;
            let f = l.f;
            if self.parent.contains_key(&t)
                && self.parent.contains_key(&f)
                && self.find(t) == self.find(f)
            {
                self.conflict = true;
                return Ok(());
            }
            if !changed {
                self.constructor = ctor.into_iter().map(|(r, (_, d, c))| (r, (d, c))).collect();
                return Ok(());
            }
        }
    }

    /// Classes with at least two Int-sorted members.
    fn int_classes(&mut self, l: &mut Logic<'_>) -> Vec<Vec<Id>> {
        let mut classes: BTreeMap<Id, Vec<Id>> = BTreeMap::new();
        for t in self.terms.clone() {
            if l.sort_of(t) == Some(Sort::Int) {
                let r = self.find(t);
                classes.entry(r).or_default().push(t);
            }
        }
        classes.into_values().filter(|m| m.len() > 1).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(decls: &str, premises: &[&str], goal: &str) -> bool {
        let mut s = Script::parse(&format!("{decls}\n(check-sat)")).unwrap();
        let ps: Vec<Id> = premises
            .iter()
            .map(|p| s.arena.parse(p).unwrap()[0])
            .collect();
        let g = s.arena.parse(goal).unwrap()[0];
        Logic::new(&mut s).unwrap().entails(&ps, g)
    }

    const D: &str = "(declare-const x Int)(declare-const y Int)(declare-const p Bool)(declare-const q Bool)\
        (declare-datatype L ((nil)(cons (hd Int) (tl L))))(declare-const l L)(declare-fun f (Int) Int)\
        (declare-const a (Array Int Int))";

    #[test]
    fn local_names_that_shadow_symbols_have_no_sort() {
        let mut s = Script::parse(&format!("{D}\n(check-sat)")).unwrap();
        let terms: Vec<Id> = [
            "(let ((p 2)) p)",
            "(lambda ((p Int)) p)",
            "(lambda ((f Int)) f)",
            "(let ((z 2)) z)",
            "(let ((z true)) z)",
            "(select a ())",
        ]
        .iter()
        .map(|t| s.arena.parse(t).unwrap()[0])
        .collect();
        let mut l = Logic::new(&mut s).unwrap();
        // `p` is a query Bool and `f` a query function: a local of that name
        // has no sort (cc07f72 read `(let ((p 2)) p)` as a Bool).
        assert_eq!(l.sort_of(terms[0]), None);
        assert_eq!(l.sort_of(terms[1]), None);
        assert_eq!(l.sort_of(terms[2]), None);
        assert_eq!(l.sort_of(terms[3]), Some(Sort::Int));
        // `z` cannot be read at two sorts either.
        assert_eq!(l.sort_of(terms[4]), None);
        assert_eq!(l.sort_of(terms[5]), None);
        assert!(l.norm(terms[5]).is_ok());
    }

    #[test]
    fn propositional_and_linear() {
        assert!(check(D, &[], "(or p (not p))"));
        assert!(!check(D, &[], "(or p q)"));
        assert!(check(D, &["(=> p q)", "p"], "q"));
        assert!(check(D, &["(<= x 3)"], "(not (>= x 4))"));
        assert!(!check(D, &["(<= x 3)"], "(not (>= x 3))"));
        assert!(check(D, &[], "(= (>= x 0) (not (<= x (- 1))))"));
        assert!(check(D, &["(= (* 2 x) 7)"], "false"));
        assert!(check(D, &[], "(= (+ x y) (+ y x))"));
        assert!(check(D, &[], "(=> (= x 3) (= (ite (> x 2) 1 0) 1))"));
    }

    #[test]
    fn nonlinear_by_products() {
        assert!(check(D, &[], "(>= (* x x) 0)"));
        assert!(check(
            D,
            &["(>= x 0)", "(<= x 1000)"],
            "(<= (* x x) 9223372036854775807)"
        ));
        assert!(check(
            D,
            &[],
            "(= (* (+ x 1) (+ x 1)) (+ (* x x) (* 2 x) 1))"
        ));
        assert!(!check(D, &["(>= x 0)"], "(<= (* x x) 100)"));
    }

    #[test]
    fn congruence_datatypes_and_arrays() {
        assert!(check(D, &["(= x y)"], "(= (f x) (f y))"));
        assert!(!check(D, &[], "(= (f x) (f y))"));
        assert!(check(D, &[], "(= (hd (cons 3 nil)) 3)"));
        assert!(check(D, &["(= l (cons x nil))"], "((_ is cons) l)"));
        assert!(check(D, &["(= l nil)"], "(not ((_ is cons) l))"));
        assert!(check(D, &["(= (cons x l) (cons y l))"], "(= x y)"));
        assert!(check(D, &["(not ((_ is cons) l))"], "((_ is nil) l)"));
        assert!(check(D, &["((_ is nil) l)"], "(= l nil)"));
        assert!(check(
            D,
            &["((_ is cons) l)", "(= (hd l) 3)"],
            "(= l (cons 3 (tl l)))"
        ));
        assert!(!check(D, &[], "((_ is nil) l)"));
        assert!(check(D, &[], "(= (select (store a x 5) x) 5)"));
        assert!(check(
            D,
            &["(not (= x y))"],
            "(= (select (store a x 5) y) (select a y))"
        ));
        assert!(check(
            D,
            &[],
            "(= (select ((as const (Array Int Int)) 0) x) 0)"
        ));
        assert!(check(D, &[], "(= (div x 2) (div x 2))"));
        assert!(check(D, &["(= x (+ (* 2 y) 1))"], "(= (mod x 2) 1)"));
    }
}
