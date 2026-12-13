//! Independent replay of a Z3 proof tree (ADR 0095). The tree is untrusted
//! data: every inference is re-checked against the *regenerated* query.
//! Leaves must be assertions of that query or hypotheses that a `lemma`
//! discharges. Structural rules (modus ponens, resolution, congruence,
//! transitivity, quantifier instantiation, conjunction elimination) are
//! checked syntactically. Theory steps (`rewrite`, `th-lemma`, `def-axiom`
//! and fallbacks of structural rules) are accepted only when the local
//! decision procedure in `entail` derives their conclusion from their
//! premises. Any other rule rejects the whole tree: it is then neither
//! checked nor partially trusted.
use super::entail::Logic;
use super::script::{Command, Script, Sort};
use super::sexp::{Id, Node};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    rc::Rc,
};

pub type Result<T> = std::result::Result<T, String>;

pub const MAX_PROOF_BYTES: usize = 8 * 1024 * 1024;
/// Decision-procedure steps over a whole proof.
const MAX_TOTAL_STEPS: usize = 40_000_000;

#[derive(Debug, Default)]
pub struct Outcome {
    /// Distinct inference steps checked.
    pub steps: usize,
    /// Steps discharged by the local decision procedure.
    pub theory: usize,
    pub rules: BTreeMap<String, usize>,
}

type Hyps = Rc<BTreeSet<Id>>;

struct Checker<'s> {
    logic: Logic<'s>,
    assertions: HashSet<Id>,
    raw: HashMap<Id, Id>,
    env: HashMap<Id, Id>,
    proofs: HashMap<Id, (Id, Hyps)>,
    strip: HashMap<Id, Id>,
    outcome: Outcome,
    false_: Id,
    /// Each Skolem symbol and the one `sk` step that introduced it.
    skolems: HashMap<Id, Id>,
    /// Skolem names mentioned by the formula that defines each Skolem
    /// function. Kept acyclic, so the functions can be defined in order.
    depends: HashMap<Id, Vec<Id>>,
    /// Every variable bound by a quantifier, `lambda` or `proof-bind` in
    /// the proof or the query, with its one sort. These names are disjoint
    /// from the query's symbols and the solver's declarations, so a free
    /// occurrence of one is always a parameter of a quantified proof, and
    /// every cache keyed by terms means the same thing in every scope.
    bound: HashMap<Id, Sort>,
    /// Constants the solver declared before the proof.
    declared: HashSet<Id>,
}

/// Check `proof` (the text of a Z3 `(get-proof)` response) against the
/// query `smt`. Runs on a thread with a large stack: proofs nest deeply.
pub fn check(smt: &str, proof: &str) -> Result<Outcome> {
    if proof.len() > MAX_PROOF_BYTES {
        return Err("proof tree too large".into());
    }
    let (smt, proof) = (smt.to_owned(), proof.to_owned());
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(move || run(&smt, &proof))
        .map_err(|e| e.to_string())?
        .join()
        .unwrap_or_else(|_| Err("proof tree checker failed".into()))
}

fn run(smt: &str, proof: &str) -> Result<Outcome> {
    let mut script = Script::parse(smt).map_err(str::to_owned)?;
    let mut memo = HashMap::new();
    let mut assertions = HashSet::new();
    let asserted: Vec<Id> = script
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::Assert(f) => Some(*f),
            _ => None,
        })
        .collect();
    for f in asserted {
        assertions.insert(script.expand(f, &mut memo).map_err(str::to_owned)?);
    }
    let top = script.arena.parse(proof).map_err(str::to_owned)?;
    let root = find_proof(&script, &top).ok_or("no proof term in solver output")?;
    let declared = declarations(&script, &top);
    let false_ = script.arena.atom("false").map_err(str::to_owned)?;
    let raw_assertions: Vec<Id> = assertions.iter().copied().collect();
    let mut logic = Logic::new(&mut script).map_err(str::to_owned)?;
    let mut names = HashSet::new();
    for (name, sort) in declared {
        names.insert(name);
        if logic.s.symbols.contains_key(&name) {
            return Err("solver output redeclares a query symbol".into());
        }
        if let Ok(sort) = logic.s.sort(sort) {
            logic.declare(name, sort);
        }
    }
    let mut canonical = HashSet::new();
    for a in &assertions {
        canonical.insert(logic.norm(*a).map_err(str::to_owned)?);
    }
    let mut c = Checker {
        logic,
        assertions: canonical,
        raw: HashMap::new(),
        env: HashMap::new(),
        proofs: HashMap::new(),
        strip: HashMap::new(),
        outcome: Outcome::default(),
        false_,
        skolems: HashMap::new(),
        depends: HashMap::new(),
        bound: HashMap::new(),
        declared: names,
    };
    // Annotations `(! t ...)` go first, so that an annotated head such as
    // `((! let :a 1) ..)` or `((! forall :a 1) ..)` is still a binder for
    // `let` expansion and hygiene.
    let root = c.formula(root)?;
    let root = c.expand(root)?;
    let mut seen = HashSet::new();
    for x in raw_assertions {
        c.hygiene(x, &mut seen, false)?;
    }
    c.hygiene(root, &mut seen, true)?;
    let (concl, hyps) = c.check(root)?;
    if concl != c.false_ {
        return Err("proof does not derive false".into());
    }
    if !hyps.is_empty() {
        return Err("proof leaves hypotheses open".into());
    }
    Ok(c.outcome)
}

/// `(declare-fun name () Sort)` entries that precede the proof term.
fn declarations(s: &Script, items: &[Id]) -> Vec<(Id, Id)> {
    let mut out = vec![];
    for &x in items {
        match s.arena.call(x) {
            Some(("declare-fun", [name, params, sort])) if s.arena.items(*params) == Some(&[]) => {
                out.push((*name, *sort));
            }
            Some(("proof", _)) => {}
            _ => {
                if let Some(inner) = s.arena.items(x)
                    && inner.first().is_some_and(|h| s.arena.text(*h).is_none())
                {
                    out.extend(declarations(s, inner));
                }
            }
        }
    }
    out
}

fn find_proof(s: &Script, items: &[Id]) -> Option<Id> {
    for &x in items {
        if let Some(("proof", [p])) = s.arena.call(x) {
            return Some(*p);
        }
        if let Some(inner) = s.arena.items(x)
            && inner.first().is_some_and(|h| s.arena.text(*h).is_none())
            && let Some(p) = find_proof(s, inner)
        {
            return Some(p);
        }
    }
    None
}

impl Checker<'_> {
    fn a(&mut self) -> &mut super::sexp::Arena {
        &mut self.logic.s.arena
    }

    /// Inline `let` bindings. Results are memoized only outside any `let`
    /// scope, so shadowed names never leak between scopes.
    fn expand(&mut self, id: Id) -> Result<Id> {
        let mut id = id;
        let mut bound = vec![];
        while let Some(("let", [pairs, body])) = self.logic.s.arena.call(id) {
            let (pairs, body) = (*pairs, *body);
            let pairs = self
                .logic
                .s
                .arena
                .items(pairs)
                .ok_or("malformed let")?
                .to_vec();
            let mut values = vec![];
            for p in pairs {
                let [name, value] = self.logic.s.arena.items(p).ok_or("malformed let")?[..] else {
                    return Err("malformed let".into());
                };
                values.push((name, self.expand(value)?));
            }
            for (name, value) in values {
                let old = self.env.insert(name, value);
                bound.push((name, old));
            }
            id = body;
        }
        let result = self.expand_term(id)?;
        for (name, old) in bound.into_iter().rev() {
            match old {
                Some(v) => self.env.insert(name, v),
                None => self.env.remove(&name),
            };
        }
        Ok(result)
    }

    fn expand_term(&mut self, id: Id) -> Result<Id> {
        if let Some(&v) = self.env.get(&id) {
            return Ok(v);
        }
        if let Some(&r) = self.raw.get(&id) {
            return Ok(r);
        }
        let r = match self.logic.s.arena.node(id).clone() {
            Node::Atom(_) => id,
            Node::List(items) => {
                let Some(&head) = items.first() else {
                    return Err("empty application in proof".into());
                };
                if self.logic.s.arena.text(head) == Some("let") {
                    // `expand` inlines `(let pairs body)`; any other shape
                    // would come straight back here.
                    if items.len() != 3 {
                        return Err("malformed let".into());
                    }
                    return self.expand(id);
                }
                let mut out = vec![];
                for x in items.iter() {
                    out.push(self.expand_term(*x)?);
                }
                // Z3 prints a declared function `g` applied as `((_ g 0) x)`.
                if let Some([u, name, zero]) = self.logic.s.arena.items(out[0])
                    && self.logic.s.arena.text(*u) == Some("_")
                    && self.logic.s.arena.text(*zero) == Some("0")
                    && self.logic.s.symbols.contains_key(name)
                {
                    out[0] = *name;
                }
                self.a().list(out).map_err(str::to_owned)?
            }
        };
        // Only memoize terms without free let names of an enclosing scope.
        if self.env.is_empty() {
            self.raw.insert(id, r);
        }
        Ok(r)
    }

    fn formula(&mut self, id: Id) -> Result<Id> {
        let mut memo = std::mem::take(&mut self.strip);
        let r = self.a().strip(id, &mut memo).map_err(str::to_owned);
        self.strip = memo;
        r
    }

    fn rule(&self, head: Id) -> Option<String> {
        let a = &self.logic.s.arena;
        match a.node(head) {
            Node::Atom(t) => Some(t.to_string()),
            Node::List(items) => match &items[..] {
                [u, name, ..] if a.text(*u) == Some("_") => a.text(*name).map(str::to_owned),
                _ => None,
            },
        }
    }

    fn check(&mut self, p: Id) -> Result<(Id, Hyps)> {
        if let Some(r) = self.proofs.get(&p) {
            return Ok(r.clone());
        }
        let items = self
            .logic
            .s
            .arena
            .items(p)
            .ok_or("proof step expected")?
            .to_vec();
        let rule = items
            .first()
            .and_then(|h| self.rule(*h))
            .ok_or("unknown proof rule")?;
        let (&concl, premises) = items[1..]
            .split_last()
            .ok_or("proof step without conclusion")?;
        let concl = self.formula(concl)?;
        let mut concls = vec![];
        let mut hyps: Hyps = Rc::new(BTreeSet::new());
        for q in premises {
            if self.logic.s.arena.is(*q, "proof-bind") {
                continue;
            }
            let (c, h) = self.check(*q)?;
            concls.push(c);
            if !h.is_empty() {
                if hyps.is_empty() {
                    hyps = h;
                } else {
                    Rc::make_mut(&mut hyps).extend(h.iter().copied());
                }
            }
        }
        self.outcome.steps += 1;
        *self.outcome.rules.entry(rule.clone()).or_default() += 1;
        let ok = match rule.as_str() {
            "asserted" => {
                // A bound variable free in an assertion would read the
                // query's statement as a claim about every value.
                premises.is_empty() && !self.mentions_bound(concl) && {
                    let canon = self.logic.norm(concl).map_err(str::to_owned)?;
                    self.assertions.contains(&canon)
                }
            }
            "hypothesis" => {
                if !premises.is_empty() {
                    return Err("malformed hypothesis".into());
                }
                hyps = Rc::new(BTreeSet::from([concl]));
                true
            }
            "lemma" => {
                if concls != [self.false_] {
                    return Err("lemma premise must derive false".into());
                }
                // The clause as a whole, or any of its literals.
                let mut lits = self.disjuncts(concl);
                lits.push(concl);
                let mut negated = HashSet::new();
                for l in &lits {
                    let n = self.a().app("not", &[*l]).map_err(str::to_owned)?;
                    negated.insert(self.logic.norm(n).map_err(str::to_owned)?);
                }
                let mut open = (*hyps).clone();
                let mut keep = BTreeSet::new();
                for h in open.iter().copied() {
                    let canon = self.logic.norm(h).map_err(str::to_owned)?;
                    if !lits.iter().any(|l| self.complementary(h, *l)) && !negated.contains(&canon)
                    {
                        keep.insert(h);
                    }
                }
                open = keep;
                hyps = Rc::new(open);
                true
            }
            "mp" | "mp~" => match (
                &concls[..],
                self.logic
                    .s
                    .arena
                    .call(concls.get(1).copied().unwrap_or(concl)),
            ) {
                ([a, _], Some(("=" | "iff" | "=>" | "~", [x, y]))) => *x == *a && *y == concl,
                _ => false,
            },
            "refl" => {
                matches!(self.logic.s.arena.call(concl), Some(("=" | "iff" | "~", [x, y])) if x == y)
            }
            // Only the symmetric relations may be flipped.
            "symm" => match (&concls[..], self.logic.s.arena.call(concl)) {
                ([c], Some((r @ ("=" | "iff" | "~"), [x, y]))) => {
                    matches!(self.logic.s.arena.call(*c), Some((r2, [a, b])) if r2 == r && a == y && b == x)
                }
                _ => false,
            },
            "trans" | "trans*" => self.chain(&concls, concl) || self.theory(&concls, concl),
            "monotonicity" => self.congruent(&concls, concl) || self.theory(&concls, concl),
            "and-elim" => match &concls[..] {
                [c] => {
                    self.logic.s.arena.is(*c, "and")
                        && self.logic.s.arena.items(*c).unwrap()[1..].contains(&concl)
                }
                _ => false,
            },
            "not-or-elim" => match (
                &concls[..],
                self.logic
                    .s
                    .arena
                    .call(concls.first().copied().unwrap_or(concl)),
            ) {
                ([_], Some(("not", [or]))) => match self.logic.s.arena.call(*or) {
                    Some(("or", args)) => {
                        let args = args.to_vec();
                        args.iter().any(|a| self.complementary(*a, concl))
                    }
                    _ => false,
                },
                _ => false,
            },
            "unit-resolution" => self.resolve(&concls, concl) || self.theory(&concls, concl),
            "quant-inst" => premises.is_empty() && self.instance(concl)?,
            "quant-intro" | "nnf-pos" | "nnf-neg"
                if self.quantified_congruence(premises, concl)? =>
            {
                true
            }
            "nnf-pos" | "nnf-neg" => self.theory(&concls, concl),
            "sk" => premises.is_empty() && self.skolemize(p, concl)?,
            "proof-bind" => return Err("proof-bind outside a quantifier step".into()),
            "rewrite" | "rewrite*" => {
                self.theory(&concls, concl)
                    || concls.is_empty() && self.quantifier_rewrite(concl)?
            }
            "th-lemma" | "def-axiom" | "commutativity" | "iff-true" | "iff-false"
            | "true-axiom" => self.theory(&concls, concl),
            "elim-unused" => {
                concls.is_empty() && (self.theory(&concls, concl) || self.unused(concl))
            }
            other => return Err(format!("unsupported proof rule {other}")),
        };
        if self.logic.total > MAX_TOTAL_STEPS {
            return Err("proof tree exceeds the checking budget".into());
        }
        if !ok && self.logic.exhausted {
            return Err(format!("{rule} step exceeds the local checking budget"));
        }
        if !ok {
            let shown: String = self.logic.s.arena.render(concl).chars().take(200).collect();
            return Err(format!("rejected {rule} step concluding {shown}"));
        }
        self.proofs.insert(p, (concl, hyps.clone()));
        Ok((concl, hyps))
    }

    /// The proof of a parametric premise: `(proof-bind (lambda (xs) P))`,
    /// or a plain proof whose free variables are the bound ones.
    fn bound_premise(&mut self, q: Id) -> Result<(Option<Id>, Id, Hyps)> {
        if let Some(("proof-bind", [lambda])) = self.logic.s.arena.call(q)
            && let Some(("lambda", [binders, body])) = self.logic.s.arena.call(*lambda)
        {
            let (binders, body) = (*binders, *body);
            // Hygiene gave every bound name one sort; declaring it cannot
            // shadow anything.
            if !self.logic.bind(binders) {
                return Err("proof-bind binder rejected".into());
            }
            let (c, h) = self.check(body)?;
            return Ok((Some(binders), c, h));
        }
        let (c, h) = self.check(q)?;
        Ok((None, c, h))
    }

    /// `(R (Q xs A) (Q xs B))` from a hypothesis-free proof of `(R' A B)`
    /// for arbitrary xs; also `(~ (not (Q xs A)) (Q' xs B))` with Q' the
    /// dual quantifier from a proof of `(~ (not A) B)` (negation normal form).
    fn quantified_congruence(&mut self, premises: &[Id], concl: Id) -> Result<bool> {
        let [q] = premises else { return Ok(false) };
        let (binders, c, h) = self.bound_premise(*q)?;
        if !h.is_empty() {
            return Ok(false);
        }
        let Some((left, right)) = self.relation(concl) else {
            return Ok(false);
        };
        let Some((a, b)) = self.relation(c) else {
            return Ok(false);
        };
        let arena = &self.logic.s.arena;
        let quant = |x: Id| match arena.call(x) {
            Some((k @ ("forall" | "exists"), [bs, body])) => Some((k == "forall", *bs, *body)),
            _ => None,
        };
        let (Some((k2, bs2, b2)), true) = (quant(right), true) else {
            return Ok(false);
        };
        if let Some((k1, bs1, b1)) = quant(left) {
            let ok =
                k1 == k2 && bs1 == bs2 && b1 == a && b2 == b && binders.is_none_or(|bs| bs == bs1);
            return Ok(ok);
        }
        if let Some(("not", [inner])) = arena.call(left)
            && let Some((k1, bs1, b1)) = quant(*inner)
            && k1 != k2
            && bs1 == bs2
            && b2 == b
            && binders.is_none_or(|bs| bs == bs1)
            && matches!(arena.call(a), Some(("not", [x])) if *x == b1)
        {
            return Ok(true);
        }
        Ok(false)
    }

    /// `(R (Q xs A) (Q xs B))` where `A ↔ B` holds for arbitrary xs.
    fn quantifier_rewrite(&mut self, concl: Id) -> Result<bool> {
        let Some((left, right)) = self.relation(concl) else {
            return Ok(false);
        };
        let a = &self.logic.s.arena;
        let (Some((k1, [bs1, b1])), Some((k2, [bs2, b2]))) = (a.call(left), a.call(right)) else {
            return Ok(false);
        };
        if k1 != k2 || !matches!(k1, "forall" | "exists") || bs1 != bs2 {
            return Ok(false);
        }
        let (bs, b1, b2) = (*bs1, *b1, *b2);
        if !self.logic.bind(bs) {
            return Ok(false);
        }
        let eq = self.a().app("=", &[b1, b2]).map_err(str::to_owned)?;
        Ok(self.theory(&[], eq))
    }

    /// `(= (Q xs A) (Q ys A))` where ys ⊆ xs and the dropped variables do
    /// not occur in A (every sort is inhabited).
    fn unused(&self, concl: Id) -> bool {
        let Some((left, right)) = self.relation(concl) else {
            return false;
        };
        let a = &self.logic.s.arena;
        let Some((k, [bs, body])) = a.call(left) else {
            return false;
        };
        if !matches!(k, "forall" | "exists") {
            return false;
        }
        let Ok(all) = a.binders(*bs) else {
            return false;
        };
        let (kept, body2) = match a.call(right) {
            Some((k2, [bs2, b2])) if k2 == k => match a.binders(*bs2) {
                Ok(v) => (v, *b2),
                Err(_) => return false,
            },
            _ => (vec![], right),
        };
        let kept_items = a.items(*bs).map(|items| {
            items
                .iter()
                .copied()
                .filter(|b| a.items(*b).is_some_and(|p| kept.contains(&p[0])))
                .collect::<Vec<_>>()
        });
        if !kept.is_empty()
            && a.call(right)
                .map(|(_, x)| a.items(x[0]).map(<[Id]>::to_vec))
                != Some(kept_items)
        {
            return false;
        }
        *body == body2
            && all
                .iter()
                .all(|v| kept.contains(v) || !a.mentions(*body, *v))
    }

    /// Skolemization `(~ (not (forall xs A)) (not A[ks]))` or
    /// `(~ (exists xs A) A[ks])`. Each witness is a fresh Skolem function
    /// `(k p1 .. pn)` applied to exactly the parameters free in the
    /// quantified formula: `k` is a solver name (with `!`), not a query
    /// symbol, built-in or bound variable, absent from the formula, and
    /// introduced by this step only, with the sort of its variable. Read
    /// as a choice function, the step is then an equivalence.
    fn skolemize(&mut self, step: Id, concl: Id) -> Result<bool> {
        let Some(("~", [left, right])) = self.logic.s.arena.call(concl) else {
            return Ok(false);
        };
        let (left, right) = (*left, *right);
        let a = &self.logic.s.arena;
        let (q, inst, negated) = match (a.call(left), a.call(right)) {
            (Some(("not", [q])), Some(("not", [inst]))) => (*q, *inst, true),
            _ => (left, right, false),
        };
        let Some((kind, [bs, body])) = a.call(q) else {
            return Ok(false);
        };
        if (kind == "forall") != negated || !matches!(kind, "forall" | "exists") {
            return Ok(false);
        }
        let (bs, body) = (*bs, *body);
        let vars = a.binders(bs).map_err(str::to_owned)?;
        let mut sigma = HashMap::new();
        if !self.matches(body, inst, &vars, &mut sigma) || sigma.len() != vars.len() {
            return Ok(false);
        }
        let mut params: Vec<Id> = self
            .bound
            .keys()
            .copied()
            .filter(|x| self.logic.s.arena.free_in(q, *x))
            .collect();
        params.sort_unstable();
        let deps = self.skolem_names(q);
        let mut heads = HashSet::new();
        for v in &vars {
            let t = sigma[v];
            let (head, args) = match self.logic.s.arena.items(t) {
                Some(items) if !items.is_empty() => (items[0], items[1..].to_vec()),
                Some(_) => return Ok(false),
                None => (t, vec![]),
            };
            let mut sorted = args.clone();
            sorted.sort_unstable();
            sorted.dedup();
            if sorted.len() != args.len() || sorted != params {
                return Ok(false);
            }
            if !self.fresh_skolem(head, q) || !heads.insert(head) {
                return Ok(false);
            }
            match self.skolems.get(&head) {
                Some(&s) if s != step => return Ok(false),
                Some(_) => {}
                None => {
                    // `k` defined from a formula about `k'` while `k'` is
                    // (transitively) defined from one about `k` is circular.
                    if self.reaches(&deps, head) {
                        return Ok(false);
                    }
                    self.skolems.insert(head, step);
                    self.depends.insert(head, deps.clone());
                }
            }
            let sort = self
                .bound
                .get(v)
                .cloned()
                .ok_or("unbound Skolem variable")?;
            let ok = if args.is_empty() {
                match self.logic.declared(head) {
                    Some(declared) => declared == Some(sort),
                    None => {
                        self.logic.declare(head, sort.clone());
                        self.logic.declared(head) == Some(Some(sort))
                    }
                }
            } else {
                self.logic.declare_fun(head, args.len(), sort)
            };
            if !ok {
                return Ok(false);
            }
        }
        let r = self.a().substitute(body, &sigma).map_err(str::to_owned)?;
        Ok(r == inst)
    }

    /// The names in `f` that are or may become Skolem functions.
    fn skolem_names(&self, f: Id) -> Vec<Id> {
        let a = &self.logic.s.arena;
        let mut out = vec![];
        let mut stack = vec![f];
        let mut seen = HashSet::new();
        while let Some(x) = stack.pop() {
            if !seen.insert(x) {
                continue;
            }
            match a.items(x) {
                Some(items) => stack.extend_from_slice(items),
                None => {
                    if a.text(x).is_some_and(|t| t.contains('!'))
                        && !self.logic.s.symbols.contains_key(&x)
                    {
                        out.push(x);
                    }
                }
            }
        }
        out
    }

    /// Whether the Skolem dependencies lead from `from` to `target`.
    fn reaches(&self, from: &[Id], target: Id) -> bool {
        let mut stack = from.to_vec();
        let mut seen = HashSet::new();
        while let Some(x) = stack.pop() {
            if x == target {
                return true;
            }
            if seen.insert(x)
                && let Some(next) = self.depends.get(&x)
            {
                stack.extend_from_slice(next);
            }
        }
        false
    }

    /// A name usable for a new Skolem function.
    fn fresh_skolem(&self, head: Id, q: Id) -> bool {
        let a = &self.logic.s.arena;
        let Some(text) = a.text(head) else {
            return false;
        };
        text.contains('!')
            && !reserved(text)
            && !self.logic.s.symbols.contains_key(&head)
            && !self.bound.contains_key(&head)
            && !a.mentions(q, head)
    }

    /// Whether a bound variable occurs free in `f`.
    fn mentions_bound(&self, f: Id) -> bool {
        let a = &self.logic.s.arena;
        self.bound
            .keys()
            .any(|x| a.mentions(f, *x) && a.free_in(f, *x))
    }

    /// Validate every binder below `id` (see `bound`) and reject empty
    /// applications.
    fn hygiene(&mut self, id: Id, seen: &mut HashSet<Id>, proof: bool) -> Result<()> {
        let mut stack = vec![id];
        while let Some(x) = stack.pop() {
            if !seen.insert(x) {
                continue;
            }
            let Some(items) = self.logic.s.arena.items(x).map(<[Id]>::to_vec) else {
                continue;
            };
            let Some(&head) = items.first() else {
                return Err("empty application in proof".into());
            };
            let text = self.logic.s.arena.text(head);
            // The proof has its `let`s inlined and annotations stripped;
            // one left over is malformed and would escape these checks.
            if proof && matches!(text, Some("let" | "!")) {
                return Err(format!("unexpected {} in proof", text.unwrap_or_default()));
            }
            if matches!(text, Some("forall" | "exists" | "lambda")) {
                if items.len() != 3 {
                    return Err("malformed binder".into());
                }
                let pairs = self
                    .logic
                    .s
                    .arena
                    .items(items[1])
                    .ok_or("malformed binder")?
                    .to_vec();
                if pairs.is_empty() {
                    return Err("malformed binder".into());
                }
                for p in pairs {
                    let [name, sort] = self.logic.s.arena.items(p).ok_or("malformed binder")?[..]
                    else {
                        return Err("malformed binder".into());
                    };
                    let text = self.logic.s.arena.text(name).ok_or("malformed binder")?;
                    if reserved(text)
                        || self.logic.s.symbols.contains_key(&name)
                        || self.declared.contains(&name)
                    {
                        return Err(format!("binder shadows the symbol {text}"));
                    }
                    let sort = self.logic.s.sort(sort).map_err(str::to_owned)?;
                    match self.bound.get(&name) {
                        Some(s) if *s != sort => {
                            return Err(format!("bound variable {text} used at two sorts"));
                        }
                        Some(_) => {}
                        None => {
                            self.bound.insert(name, sort);
                        }
                    }
                }
            }
            stack.extend(items);
        }
        Ok(())
    }

    fn theory(&mut self, premises: &[Id], concl: Id) -> bool {
        self.outcome.theory += 1;
        self.logic.entails(premises, concl)
    }

    fn disjuncts(&self, f: Id) -> Vec<Id> {
        match self.logic.s.arena.call(f) {
            Some(("or", args)) => args.to_vec(),
            _ if f == self.false_ => vec![],
            _ => vec![f],
        }
    }

    fn complementary(&self, a: Id, b: Id) -> bool {
        let neg =
            |x: Id, y: Id| matches!(self.logic.s.arena.call(x), Some(("not", [z])) if *z == y);
        neg(a, b) || neg(b, a)
    }

    /// Unit resolution: remove from the clause every literal whose
    /// complement is one of the unit premises.
    fn resolve(&mut self, concls: &[Id], concl: Id) -> bool {
        let Some((&clause, units)) = concls.split_first() else {
            return false;
        };
        let mut lits = self.disjuncts(clause);
        lits.retain(|l| !units.iter().any(|u| self.complementary(*l, *u)));
        let want = self.disjuncts(concl);
        let (a, b): (BTreeSet<Id>, BTreeSet<Id>) =
            (lits.into_iter().collect(), want.into_iter().collect());
        a == b
    }

    fn relation(&self, f: Id) -> Option<(Id, Id)> {
        match self.logic.s.arena.call(f) {
            Some(("=" | "iff" | "~", [x, y])) => Some((*x, *y)),
            _ => None,
        }
    }

    /// Equivalence chains: the premises connect both sides of the goal.
    fn chain(&self, concls: &[Id], concl: Id) -> bool {
        let Some((x, y)) = self.relation(concl) else {
            return false;
        };
        let mut uf: HashMap<Id, Id> = HashMap::new();
        fn find(uf: &mut HashMap<Id, Id>, x: Id) -> Id {
            let p = *uf.get(&x).unwrap_or(&x);
            if p == x {
                return x;
            }
            let r = find(uf, p);
            uf.insert(x, r);
            r
        }
        for c in concls {
            let Some((a, b)) = self.relation(*c) else {
                return false;
            };
            let (ra, rb) = (find(&mut uf, a), find(&mut uf, b));
            uf.insert(ra, rb);
        }
        find(&mut uf, x) == find(&mut uf, y)
    }

    /// `(R (f a..) (f b..))` with each pair equal or related by a premise.
    fn congruent(&self, concls: &[Id], concl: Id) -> bool {
        let Some((x, y)) = self.relation(concl) else {
            return false;
        };
        let a = &self.logic.s.arena;
        let (Some(xs), Some(ys)) = (a.items(x), a.items(y)) else {
            return false;
        };
        if xs.len() != ys.len() || xs[0] != ys[0] {
            return false;
        }
        if matches!(a.text(xs[0]), Some("forall" | "exists" | "lambda")) {
            return false;
        }
        let pairs: Vec<(Id, Id)> = concls.iter().filter_map(|c| self.relation(*c)).collect();
        if pairs.len() != concls.len() {
            return false;
        }
        xs.iter().zip(ys).skip(1).all(|(p, q)| {
            p == q
                || pairs
                    .iter()
                    .any(|(a, b)| (a, b) == (p, q) || (a, b) == (q, p))
        })
    }

    /// `(or (not (forall (xs) body)) body[ts/xs])` for sort-correct terms.
    fn instance(&mut self, concl: Id) -> Result<bool> {
        let a = &self.logic.s.arena;
        let Some(("or", [neg, inst])) = a.call(concl) else {
            return Ok(false);
        };
        let (neg, inst) = (*neg, *inst);
        let Some(("not", [q])) = a.call(neg) else {
            return Ok(false);
        };
        let Some(("forall", [binders, body])) = a.call(*q) else {
            return Ok(false);
        };
        let (binders, body) = (*binders, *body);
        let vars = a.binders(binders).map_err(str::to_owned)?;
        let mut sigma: HashMap<Id, Id> = HashMap::new();
        if !self.matches(body, inst, &vars, &mut sigma) {
            return Ok(false);
        }
        // Every instantiated term must have the bound variable's sort.
        for b in self.logic.s.arena.items(binders).unwrap().to_vec() {
            let [name, sort] = self.logic.s.arena.items(b).unwrap()[..] else {
                return Ok(false);
            };
            if let Some(&t) = sigma.get(&name) {
                let want = self.logic.s.sort(sort).map_err(str::to_owned)?;
                if self.logic.sort_of(t) != Some(want) {
                    return Ok(false);
                }
            }
        }
        let r = self.a().substitute(body, &sigma).map_err(str::to_owned)?;
        Ok(r == inst)
    }

    fn matches(&self, pat: Id, t: Id, vars: &[Id], sigma: &mut HashMap<Id, Id>) -> bool {
        if vars.contains(&pat) {
            return match sigma.get(&pat) {
                Some(&v) => v == t,
                None => {
                    sigma.insert(pat, t);
                    true
                }
            };
        }
        if pat == t {
            return true;
        }
        let a = &self.logic.s.arena;
        match (a.items(pat), a.items(t)) {
            (Some(xs), Some(ys)) if xs.len() == ys.len() => {
                let (xs, ys) = (xs.to_vec(), ys.to_vec());
                xs.iter()
                    .zip(&ys)
                    .all(|(x, y)| self.matches(*x, *y, vars, sigma))
            }
            _ => false,
        }
    }
}

/// Built-in symbols, literals and keywords: never variables or Skolems.
fn reserved(text: &str) -> bool {
    text.is_empty()
        || text
            .starts_with(|c: char| c.is_ascii_digit() || matches!(c, ':' | '|' | '"' | '#' | '-'))
        || matches!(
            text,
            "true"
                | "false"
                | "not"
                | "and"
                | "or"
                | "=>"
                | "xor"
                | "ite"
                | "="
                | "distinct"
                | "+"
                | "-"
                | "*"
                | "/"
                | "div"
                | "mod"
                | "abs"
                | "<="
                | "<"
                | ">="
                | ">"
                | "select"
                | "store"
                | "forall"
                | "exists"
                | "lambda"
                | "let"
                | "!"
                | "_"
                | "as"
                | "iff"
                | "~"
                | "to_real"
                | "to_int"
                | "is_int"
                | "proof-bind"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    const Q: &str = "(declare-const v0 Int)\n(define-fun v1 () Bool (>= v0 0))\n\
        (define-fun v2 () Int (* v0 v0))\n(define-fun bad0 () Bool (and v1 (not (>= v2 0))))\n\
        (assert bad0)\n(check-sat)\n";

    #[test]
    fn checks_a_small_nonlinear_refutation() {
        let proof = "((proof (let (($x1 (>= v0 0)) ($x2 (>= (* v0 v0) 0)))
            (let ((@p (asserted (and $x1 (not $x2)))))
            (unit-resolution ((_ th-lemma arith) $x2) (and-elim @p (not $x2)) false)))))";
        let out = check(Q, proof).unwrap();
        assert_eq!(out.steps, 4);
        assert_eq!(out.theory, 1);
    }

    const SAT: &str =
        "(declare-const v0 Int)\n(define-fun bad0 () Bool (>= v0 0))\n(assert bad0)\n(check-sat)\n";
    const SAT_QUANT: &str = "(declare-const v0 Int)\n(assert (forall ((x Int)) (exists ((y Int)) (not (= x y)))))\n(assert (>= v0 0))\n(check-sat)\n";
    const SAT_BOOLS: &str = "(declare-const bad0 Bool)\n(declare-const bad1 Bool)\n(declare-const bad2 Bool)\n(assert (or bad0 bad1 bad2))\n(check-sat)\n";

    /// Each proof derives `false` from a satisfiable query; the checker of
    /// commit 921d71e accepted all five.
    const EXPLOITS: [(&str, &str, &str); 5] = [
        // 1. `symm` flipping an asymmetric relation.
        (
            "symm",
            SAT,
            "(proof (unit-resolution ((_ th-lemma arith) (not (> 0 1))) (symm ((_ th-lemma arith) (> 1 0)) (> 0 1)) false))",
        ),
        // 2. `sk` choosing the built-in `true` as the witness of ¬∀b. b.
        (
            "sk",
            SAT,
            "(proof (unit-resolution ((_ th-lemma arith) true) (mp~ (unit-resolution (quant-inst (or (not (forall ((b Bool)) b)) false)) ((_ th-lemma arith) (not false)) (not (forall ((b Bool)) b))) (sk (~ (not (forall ((b Bool)) b)) (not true))) (not true)) false))",
        ),
        // 3. `asserted` inside a proof-bind whose variable captures v0.
        (
            "asserted",
            SAT,
            "(proof (let ((@e (quant-intro (proof-bind (lambda ((v0 Int)) (iff-true (asserted (>= v0 0)) (= (>= v0 0) true)))) (= (forall ((v0 Int)) (>= v0 0)) (forall ((v0 Int)) true))))) (let ((@all (mp ((_ th-lemma arith) (forall ((v0 Int)) true)) (symm @e (= (forall ((v0 Int)) true) (forall ((v0 Int)) (>= v0 0)))) (forall ((v0 Int)) (>= v0 0))))) (unit-resolution ((_ th-lemma arith) (not (>= (- 1) 0))) (unit-resolution (quant-inst (or (not (forall ((v0 Int)) (>= v0 0))) (>= (- 1) 0))) @all (>= (- 1) 0)) false))))",
        ),
        // 4. `quant-inst` whose substitution captures: x := y under ∃y.
        (
            "capture",
            SAT_QUANT,
            "(proof (let ((@i (quant-inst (or (not (forall ((x Int)) (exists ((y Int)) (not (= x y))))) (exists ((y Int)) (not (= y y))))))) (unit-resolution ((_ th-lemma arith) (not (exists ((y Int)) (not (= y y))))) (unit-resolution @i (asserted (forall ((x Int)) (exists ((y Int)) (not (= x y))))) (exists ((y Int)) (not (= y y)))) false)))",
        ),
        // 5. Bound Int variables named like query Bool constants, reasoned
        //    about with the two-valued Boolean sort.
        (
            "shadow",
            SAT_BOOLS,
            "(proof (let ((@e (quant-intro (proof-bind (lambda ((bad0 Int) (bad1 Int) (bad2 Int)) ((_ th-lemma arith) (= (or (= bad0 bad1) (= bad0 bad2) (= bad1 bad2)) true)))) (= (forall ((bad0 Int) (bad1 Int) (bad2 Int)) (or (= bad0 bad1) (= bad0 bad2) (= bad1 bad2))) (forall ((bad0 Int) (bad1 Int) (bad2 Int)) true))))) (let ((@all (mp ((_ th-lemma arith) (forall ((bad0 Int) (bad1 Int) (bad2 Int)) true)) (symm @e (= (forall ((bad0 Int) (bad1 Int) (bad2 Int)) true) (forall ((bad0 Int) (bad1 Int) (bad2 Int)) (or (= bad0 bad1) (= bad0 bad2) (= bad1 bad2))))) (forall ((bad0 Int) (bad1 Int) (bad2 Int)) (or (= bad0 bad1) (= bad0 bad2) (= bad1 bad2)))))) (unit-resolution ((_ th-lemma arith) (not (or (= 0 1) (= 0 2) (= 1 2)))) (unit-resolution (quant-inst (or (not (forall ((bad0 Int) (bad1 Int) (bad2 Int)) (or (= bad0 bad1) (= bad0 bad2) (= bad1 bad2)))) (or (= 0 1) (= 0 2) (= 1 2)))) @all (or (= 0 1) (= 0 2) (= 1 2))) false))))",
        ),
    ];

    #[test]
    fn rejects_unsound_derivations_of_false() {
        // Each is stopped at the step it abuses.
        let reason = |i: usize| check(EXPLOITS[i].1, EXPLOITS[i].2).unwrap_err();
        assert!(reason(0).contains("rejected symm"), "{}", reason(0));
        assert!(reason(1).contains("rejected sk"), "{}", reason(1));
        assert!(
            reason(2).contains("binder shadows the symbol v0"),
            "{}",
            reason(2)
        );
        assert!(reason(3).contains("rejected quant-inst"), "{}", reason(3));
        assert!(
            reason(4).contains("binder shadows the symbol bad0"),
            "{}",
            reason(4)
        );
    }

    /// `(not (forall ((v Int)) body))` by refuting the hypothesis at the
    /// given instances.
    fn not_all(v: &str, body: &str, instances: &[&str]) -> String {
        let q = format!("(forall (({v} Int)) {body})");
        let steps: Vec<String> = instances
            .iter()
            .map(|t| {
                let b = body.replace(v, t);
                format!("(unit-resolution (quant-inst (or (not {q}) {b})) (hypothesis {q}) {b})")
            })
            .collect();
        format!(
            "(lemma ((_ th-lemma arith) {} false) (not {q}))",
            steps.join(" ")
        )
    }

    #[test]
    fn skolem_definitions_are_not_circular() {
        // sk!1 is a witness of x ≠ sk!2 and sk!2 one of y = sk!1: read as
        // definitions, each needs the other first. cc07f72 derived false.
        let proof = |second: &str, inst: &str| {
            let a = not_all("x", "(= x sk!2)", &["0", "1"]);
            let b = not_all("y", &format!("(not (= y {second}))"), &[second]);
            format!(
                "(declare-fun sk!1 () Int) (declare-fun sk!2 () Int) (proof ((_ th-lemma arith) \
                 (mp~ {a} (sk (~ (not (forall ((x Int)) (= x sk!2))) (not (= sk!1 sk!2)))) (not (= sk!1 sk!2))) \
                 (mp~ {b} (sk (~ (not (forall ((y Int)) (not (= y {second})))) (not (not (= sk!2 {inst}))))) (not (not (= sk!2 {inst})))) \
                 false))"
            )
        };
        let err = check(SAT, &proof("sk!1", "sk!1")).unwrap_err();
        assert!(err.contains("rejected sk"), "{err}");
        assert!(err.contains("(not (= y sk!1))"), "{err}");
        // Without the cycle both Skolem steps check; the final (false)
        // theory step does not.
        let err = check(SAT, &proof("v0", "v0")).unwrap_err();
        assert!(!err.contains("rejected sk"), "{err}");
        assert!(err.contains("rejected th-lemma"), "{err}");
    }

    #[test]
    fn annotations_do_not_hide_binders() {
        // EXPLOITS[2] with annotated quantifier heads.
        let annotated = EXPLOITS[2]
            .2
            .replace("(forall ((v0", "((! forall :a 1) ((v0");
        let err = check(SAT, &annotated).unwrap_err();
        assert!(err.contains("binder shadows the symbol v0"), "{err}");
        // An annotated `let` is still inlined, so its body is sort-checked
        // as the value it stands for: 2 is no instance of a Bool variable.
        const B: &str = "(declare-const bad0 Bool)\n(assert (forall ((b Bool)) (or (= b true) (= b false))))\n(check-sat)\n";
        let all = "(forall ((b Bool)) (or (= b true) (= b false)))";
        for l in ["((! let :a 1) ((bad0 2)) bad0)", "(let ((bad0 2)) bad0)"] {
            let inst = format!("(or (= {l} true) (= {l} false))");
            let proof = format!(
                "(proof (unit-resolution (unit-resolution (quant-inst (or (not {all}) {inst})) (asserted {all}) {inst}) ((_ th-lemma arith) (not {inst})) false))"
            );
            let err = check(B, &proof).unwrap_err();
            assert!(err.contains("rejected quant-inst"), "{l}: {err}");
        }
        // Leftover or malformed `let`s and binders are errors, not crashes.
        for bad in [
            "(proof (let))",
            "(proof (let a b c))",
            "(proof ((! let :a 1)))",
            "(proof (asserted (forall ((x Int)) true true)))",
            "(proof (asserted (!)))",
        ] {
            assert!(check(SAT, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn skolem_witnesses_are_fresh_functions_of_the_parameters() {
        const Q: &str =
            "(declare-const v0 Int)\n(assert (exists ((b Int)) (>= b v0)))\n(check-sat)\n";
        let sk = |step: &str| {
            format!(
                "(proof (unit-resolution ((_ th-lemma arith) (not false)) (mp~ (asserted (exists ((b Int)) (>= b v0))) {step} false) false))"
            )
        };
        // The shape is accepted (the derivation fails later, at mp~).
        let ok = check(Q, &sk("(sk (~ (exists ((b Int)) (>= b v0)) (>= b!0 v0)))")).unwrap_err();
        assert!(!ok.contains("rejected sk"), "{ok}");
        for bad in [
            // A query symbol, a literal, an operator applied, extra arguments.
            "(sk (~ (exists ((b Int)) (>= b v0)) (>= v0 v0)))",
            "(sk (~ (exists ((b Int)) (>= b v0)) (>= 7 v0)))",
            "(sk (~ (exists ((b Int)) (>= b v0)) (>= (+ v0 1) v0)))",
            "(sk (~ (exists ((b Int)) (>= b v0)) (>= (b!0 0) v0)))",
            // Not a solver name.
            "(sk (~ (exists ((b Int)) (>= b v0)) (>= w v0)))",
        ] {
            let err = check(Q, &sk(bad)).unwrap_err();
            assert!(err.contains("rejected sk"), "{bad}: {err}");
        }
    }

    #[test]
    fn symm_is_for_equalities_and_binders_are_well_formed() {
        const E: &str =
            "(declare-const v0 Int)\n(assert (= v0 1))\n(assert (not (= 1 v0)))\n(check-sat)\n";
        let ok = "(proof (unit-resolution (asserted (not (= 1 v0))) (symm (asserted (= v0 1)) (= 1 v0)) false))";
        check(E, ok).unwrap();
        // An ill-sorted instance term.
        const Q: &str =
            "(declare-const v0 Int)\n(assert (forall ((x Int)) (>= x 0)))\n(check-sat)\n";
        let ill = "(proof (unit-resolution (unit-resolution (quant-inst (or (not (forall ((x Int)) (>= x 0))) (>= (+ true 1) 0))) (asserted (forall ((x Int)) (>= x 0))) (>= (+ true 1) 0)) ((_ th-lemma arith) (not (>= (+ true 1) 0))) false))";
        let err = check(Q, ill).unwrap_err();
        assert!(err.contains("rejected quant-inst"), "{err}");
        // The same derivation from a well-sorted (and true) premise would
        // need `x ≥ 0` for x = -1, which the query asserts: it checks.
        let well = ill.replace("(+ true 1)", "(- 1)");
        check(Q, &well).unwrap();
        for bad in [
            "(proof (asserted ()))",
            "(proof ())",
            "(proof (quant-inst (or (not (forall ((x Int)) (forall ((x Bool)) x))) true)))",
        ] {
            assert!(check(E, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rejects_forged_trees() {
        for forged in [
            // A leaf that is not an assertion of the query.
            "(proof (asserted false))",
            // A theory lemma that does not hold.
            "(proof (let (($x2 (>= (* v0 v0) 1))) (unit-resolution ((_ th-lemma arith) $x2) (hypothesis (not $x2)) false)))",
            // An open hypothesis.
            "(proof (unit-resolution (hypothesis (>= v0 0)) (hypothesis (not (>= v0 0))) false))",
            // Unsupported rule.
            "(proof (sk (~ (not false) false)))",
            // Does not derive false.
            "(proof (asserted (and (>= v0 0) (not (>= (* v0 v0) 0)))))",
            "(proof (mp (asserted (and (>= v0 0) (not (>= (* v0 v0) 0)))) (rewrite (= (and (>= v0 0) (not (>= (* v0 v0) 0))) (>= v0 0))) (>= v0 0)))",
        ] {
            assert!(check(Q, forged).is_err(), "{forged}");
        }
    }
}
