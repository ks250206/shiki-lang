//! Uniqueness inference (ADR 0105): which reads of a local are its last use.
//!
//! Every compound value is reference counted and written with copy-on-write,
//! so an update happens in place exactly when nothing else refers to the
//! value. A read that is the last use of its binding on every path *moves*
//! the value out of the binding instead of adding a reference. The consumer
//! (a method receiver, an argument, a struct update base, another binding)
//! then holds the only reference unless the value is genuinely shared.
//!
//! The analysis decides only when a binding gives up its reference. The
//! reference count still decides every write, so a shared value is never
//! updated in place whatever this module concludes, and value semantics
//! cannot change. A wrong "last use" would read a moved-out binding, so the
//! analysis is conservative: loops keep every outer binding they mention
//! live, `defer` bodies and postconditions pin what they read, contracts and
//! captured bindings never move, and the REPL keeps all of its bindings.
//! The checker then keeps only the moves of plain data
//! (`Globals::plain_data`): releasing a closure, iterator, task or host
//! resource at its last use instead of at scope exit would be observable.
//!
//! Evaluation order matters. A method whose receiver is a plain variable and
//! whose arguments cannot assign a local reads the receiver *after* the
//! arguments (see [`late_receiver`]); every evaluator and backend does so
//! whenever that receiver moves. An index with a plain variable base reads
//! the base after the index in the same way, and a call of a function of
//! the program reads its plain variable arguments after the others (see
//! [`late_arguments`]; the analysis records those calls in
//! [`Moves::late_calls`]). `x = x.push(v)` and `s = s + t` update the target
//! where it is stored after evaluating the rest of the right-hand side, so
//! no read in it moves.
use crate::eval::cannot_assign;
use crate::types::SpanState;
use shiki_syntax::*;
use std::collections::{HashMap, HashSet};

/// A local binding, identified by the span of its declaring name.
type Binding = Span;

/// Why a binding is still live after a point: its next read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Use(Span),
    /// Read by a later iteration of the enclosing loop, first at this span.
    Iteration(Span),
}

/// The bindings live after a point, with their next read. A live binding
/// whose value is a record or tuple may also have fields that no later read
/// reaches before they are assigned again or replaced by a struct update
/// (ADR 0228): reading such a field moves it out of the binding.
#[derive(Clone, Default)]
struct Live {
    next: HashMap<Binding, Next>,
    /// The fields of a binding in `next` whose current value is read
    /// again. A binding without an entry may have every field read.
    fields: HashMap<Binding, Fields>,
}

/// Which fields of a live binding are read again (ADR 0228).
#[derive(Clone, Debug, PartialEq)]
enum Fields {
    /// Every field except these.
    Except(Vec<String>),
    /// Only these fields; the binding is not read as a whole.
    Only(Vec<String>),
}

impl Fields {
    fn read(&self, f: &str) -> bool {
        match self {
            Self::Except(dead) => !dead.iter().any(|g| g == f),
            Self::Only(read) => read.iter().any(|g| g == f),
        }
    }
}

impl Live {
    fn new() -> Self {
        Self::default()
    }

    fn get(&self, b: &Binding) -> Option<&Next> {
        self.next.get(b)
    }

    /// A read of the whole binding at `next`.
    fn insert(&mut self, b: Binding, next: Next) {
        self.next.insert(b, next);
        self.fields.remove(&b);
    }

    fn remove(&mut self, b: &Binding) {
        self.next.remove(b);
        self.fields.remove(b);
    }

    /// Whether field `f` of the live binding `b` is never read again.
    fn dead_field(&self, b: Binding, f: &str) -> bool {
        self.fields.get(&b).is_some_and(|fields| !fields.read(f))
    }

    /// A read of field `f` of `b` at `next`: every other field stays as it
    /// was after the read.
    fn read_field(&mut self, b: Binding, f: &str, next: Next) {
        if self.next.insert(b, next).is_none() {
            self.fields.insert(b, Fields::Only(vec![f.to_owned()]));
            return;
        }
        match self.fields.get_mut(&b) {
            Some(Fields::Except(dead)) => {
                dead.retain(|g| g != f);
                if dead.is_empty() {
                    self.fields.remove(&b);
                }
            }
            Some(Fields::Only(read)) if !read.iter().any(|g| g == f) => read.push(f.to_owned()),
            _ => {}
        }
    }

    /// `b.f = ..` at `next`: the old value of `f` is never read, the other
    /// fields of `b` stay as they were after the assignment.
    fn assign_field(&mut self, b: Binding, f: &str, next: Next) {
        if self.next.insert(b, next).is_none() {
            self.fields.insert(b, Fields::Only(vec![]));
            return;
        }
        match self.fields.get_mut(&b) {
            None => {
                self.fields.insert(b, Fields::Except(vec![f.to_owned()]));
            }
            Some(Fields::Except(dead)) if !dead.iter().any(|g| g == f) => dead.push(f.to_owned()),
            Some(Fields::Only(read)) => read.retain(|g| g != f),
            _ => {}
        }
    }
}

/// The fields read on either of two paths on which `b` is live.
fn join_fields(a: Option<Fields>, b: Option<Fields>) -> Option<Fields> {
    let keep = |dead: Vec<String>, read: &dyn Fn(&str) -> bool| {
        let dead: Vec<String> = dead.into_iter().filter(|f| !read(f)).collect();
        (!dead.is_empty()).then_some(Fields::Except(dead))
    };
    match (a?, b?) {
        (Fields::Only(mut x), Fields::Only(y)) => {
            for f in y {
                if !x.contains(&f) {
                    x.push(f);
                }
            }
            Some(Fields::Only(x))
        }
        (Fields::Except(x), other) | (other, Fields::Except(x)) => keep(x, &|f| other.read(f)),
    }
}

/// Why a read of a local keeps its reference instead of moving it.
#[derive(Clone, Copy, Debug)]
enum Why {
    Live(Next),
    /// Read later by the `defer` body or postcondition at this span.
    Pinned(Span, bool),
    /// A captured binding read inside the closure at this span.
    Captured(Span),
    Contract,
    Ambiguous,
}

/// Collection methods that return an updated receiver. They update a
/// uniquely owned receiver in place and copy a shared one once.
pub(crate) const CONSUMING: &[&str] = &[
    "push",
    "concat",
    "extend",
    "insert",
    "remove",
    "remove_at",
    "set",
    "swap",
    "push_front",
    "push_back",
];

/// `base.m(args)` with a plain variable receiver and arguments that cannot
/// assign a local: the receiver is read after the arguments when it moves.
/// Reading a variable has no effect, so the order is unobservable; it lets
/// `m = m.insert(k, m.get(k)...)` move `m` into the update.
pub(crate) fn late_receiver(base: &Expr, args: &[Expr]) -> bool {
    matches!(base.kind, ExprKind::Var(_)) && args.iter().all(cannot_assign)
}

/// `base[i]` with a plain variable base and an index that cannot assign:
/// the index is evaluated first (the interpreter's borrowing fast path).
pub(crate) fn late_base(base: &Expr, index: &Expr) -> bool {
    matches!(base.kind, ExprKind::Var(_)) && cannot_assign(index)
}

/// Arguments that cannot assign a local, where a plain variable comes
/// before another kind of argument: a call of a function of the program
/// reads such plain variables after the other arguments, in order
/// (ADR 0240). Reading a variable has no effect and no argument can assign
/// it, so the order is unobservable; it lets `nn = connect(nn, nn.layer)`
/// move `nn` into the call. The analysis assumes this order only for calls
/// of the program's functions and records them in [`Moves::late_calls`];
/// evaluators follow that set, not this test. Reading the arguments of
/// another call in this order could read a variable after the argument
/// that moved it: in the tuple `(n, xs, n + 1)` the last use of `n` is in
/// `n + 1`.
pub(crate) fn late_arguments(args: &[Expr]) -> bool {
    let var = |a: &Expr| matches!(a.kind, ExprKind::Var(_));
    args.iter()
        .position(var)
        .is_some_and(|first| args[first..].iter().any(|a| !var(a)))
        && args.iter().all(cannot_assign)
}

/// The order in which [`late_arguments`] are evaluated: the other
/// arguments, then the plain variables, each in source order.
pub(crate) fn argument_order(args: &[Expr]) -> impl Iterator<Item = usize> + '_ {
    let var = |i: &usize| matches!(args[*i].kind, ExprKind::Var(_));
    (0..args.len())
        .filter(move |i| !var(i))
        .chain((0..args.len()).filter(move |i| var(i)))
}

/// Evaluate call arguments with `eval`, in source order or, for `late`
/// ones, in [`argument_order`], returning the values in source order.
pub(crate) fn evaluate_arguments<T, E>(
    args: &[Expr],
    late: bool,
    mut eval: impl FnMut(&Expr) -> Result<T, E>,
) -> Result<Vec<T>, E> {
    if !late {
        return args.iter().map(eval).collect();
    }
    let mut values: Vec<Option<T>> = args.iter().map(|_| None).collect();
    for i in argument_order(args) {
        values[i] = Some(eval(&args[i])?);
    }
    Ok(values
        .into_iter()
        .map(|v| v.expect("every argument is evaluated"))
        .collect())
}

/// The spans of `Var` names whose read moves the value (ADR 0105).
pub(crate) fn moves(
    program: &Program,
    definitions: &HashMap<Span, Span, SpanState>,
) -> HashSet<Span> {
    all_moves(program, definitions).moves
}

/// What [`all_moves`] finds.
pub(crate) struct Moves {
    /// The spans of `Var` names whose read moves the value.
    pub(crate) moves: HashSet<Span>,
    /// Field reads that move the field: the span of `x`, then of `x.f`
    /// (ADR 0228).
    pub(crate) fields: HashMap<Span, Span>,
    /// The spans of calls whose plain variable arguments are read after
    /// the others (ADR 0240). The moves above assume this order there, so
    /// every evaluator reads such a call's arguments in [`argument_order`]
    /// when one of the variables moves; when none does, both orders read
    /// the same values.
    pub(crate) late_calls: HashSet<Span>,
}

/// The moves of whole bindings, as [`moves`], and of fields (ADR 0228): for
/// each `Var` name whose field read `x.f` moves the field out of `x`, the
/// span of the field read.
pub(crate) fn all_moves(program: &Program, definitions: &HashMap<Span, Span, SpanState>) -> Moves {
    let mut out = HashSet::new();
    let mut fields = HashMap::new();
    let mut late_calls = HashSet::new();
    let functions = function_names(program);
    for f in runtime_functions(program) {
        // The REPL keeps every binding for later submissions.
        if f.name.text == "@session" {
            continue;
        }
        let mut pass = Liveness::new(definitions, &functions, f, false);
        pass.function(f);
        if !pass.poisoned {
            out.extend(pass.moves.into_iter().filter(|s| !s.is_synthetic()));
            fields.extend(
                pass.field_moves
                    .into_iter()
                    .filter(|(s, _)| !s.is_synthetic()),
            );
            late_calls.extend(pass.late_calls.into_iter().filter(|s| !s.is_synthetic()));
        }
    }
    Moves {
        moves: out,
        fields,
        late_calls,
    }
}

impl crate::check::Checked<'_> {
    /// Every read that is the last use of its binding on every path,
    /// whatever the type of the value (ADR 0171). The checker keeps only
    /// the moves of plain data for evaluation; a backend that tracks
    /// ownership with marks instead of reference counts may treat every
    /// one of these reads as handing over its reference.
    pub fn last_uses(&self) -> HashSet<Span> {
        let definitions = self.resolved_bindings().collect();
        moves(self.program, &definitions)
    }
}

/// Reads that rename their binding (ADR 0164): `let y = x` or
/// `let S { a, b } = x` in the block that declares `x` (the function body
/// for a parameter), where the pattern binds every part of the value. When
/// such a read is the last use of `x`, the value moves to the new names,
/// which live exactly as long as `x` would have. Nothing is released before
/// the block ends that the program could not release by binding the value
/// to the new names in the first place, so the move is unobservable
/// whatever the type, including a type parameter.
///
/// The value is `true` for `let mut y = x`: overwriting `y` releases the
/// value before the block ends, which the checker accepts only for data
/// whose release is unobservable.
pub(crate) fn renames(
    program: &Program,
    definitions: &HashMap<Span, Span, SpanState>,
) -> HashMap<Span, bool> {
    let mut out = HashMap::new();
    for f in runtime_functions(program) {
        let params: HashSet<Binding> = f.params.iter().map(|(n, _)| n.span).collect();
        let body = &f.body;
        body.any(&mut |x| {
            let ExprKind::Block(stmts, _) = &x.kind else {
                return false;
            };
            let mut declared: HashSet<Binding> = if std::ptr::eq(x, body) {
                params.clone()
            } else {
                HashSet::new()
            };
            for s in stmts {
                let (value, total, mutable) = match s {
                    Statement::Let {
                        name,
                        value,
                        mutable,
                        ..
                    } => (value, name.text != "_", *mutable),
                    Statement::Bind(p, _, value) => (value, binds_all(p), false),
                    _ => continue,
                };
                if total
                    && let ExprKind::Var(v) = &value.kind
                    && definitions
                        .get(&v.span)
                        .is_some_and(|d| declared.contains(d))
                {
                    out.insert(v.span, mutable);
                }
                match s {
                    Statement::Let { name, .. } => {
                        declared.insert(name.span);
                    }
                    Statement::Bind(p, ..) => declared.extend(decls(p)),
                    _ => {}
                }
            }
            false
        });
    }
    out
}

/// A pattern that binds every part of the value it matches: nothing it
/// matches is dropped by the binding itself.
fn binds_all(p: &Pattern) -> bool {
    match &p.kind {
        PatKind::Bind(n) => n.text != "_",
        PatKind::At(_, inner) => binds_all(inner),
        PatKind::Struct(_, fields, rest) => !rest && fields.iter().all(|(_, q)| binds_all(q)),
        PatKind::Variant(n, items) => n.text == TUPLE && items.iter().all(binds_all),
        _ => false,
    }
}

/// The parameter names of each runtime function, by the span of its name.
pub(crate) fn parameter_names(
    program: &Program,
) -> crate::types::SpanMap<std::sync::Arc<[String]>> {
    runtime_functions(program)
        .map(|f| {
            let names: Vec<String> = f.params.iter().map(|(n, _)| n.text.clone()).collect();
            (f.name.span, names.into())
        })
        .collect()
}

/// The names of the program's functions, whose calls read plain variable
/// arguments late (ADR 0240).
fn function_names(program: &Program) -> HashSet<&str> {
    program
        .functions
        .iter()
        .map(|f| f.name.text.as_str())
        .collect()
}

fn runtime_functions(program: &Program) -> impl Iterator<Item = &Function> {
    program
        .functions
        .iter()
        .chain(
            program
                .impls
                .iter()
                .filter(|i| !i.derived)
                .flat_map(|i| &i.methods),
        )
        .filter(|f| !f.ghost && !f.extern_c && !generated(f))
}

/// Code the parser writes rather than the programmer: layout conversions
/// (synthetic spans), `@derive` bodies, whose every node shares the span of
/// the attribute argument (ADR 0104), and the helpers that evaluate struct
/// default field values (ADR 0111). A move inferred from a span shared by
/// several reads would move at the first one, and `build --explain` must
/// not point at them, so they keep every binding.
fn generated(f: &Function) -> bool {
    f.name.span.is_synthetic() || f.name.text.contains("@default$")
}

/// Every name read or written in `e`, including closure bodies, contracts
/// and assignment targets.
fn each_name(e: &Expr, f: &mut impl FnMut(&Name)) {
    e.any(&mut |x| {
        match &x.kind {
            ExprKind::Var(n) => f(n),
            ExprKind::Call(n, _) => f(&n.name),
            ExprKind::Block(stmts, _) => {
                for s in stmts {
                    if let Statement::Assign(n, ..) = s {
                        f(n);
                    }
                }
            }
            _ => {}
        }
        false
    });
}

/// Every name a pattern binds, in every alternative of an or-pattern.
fn pattern_names<'p>(p: &'p Pattern, out: &mut Vec<&'p Name>) {
    match &p.kind {
        PatKind::Bind(n) if n.text != "_" => out.push(n),
        PatKind::Or(alts) => alts.iter().for_each(|q| pattern_names(q, out)),
        PatKind::At(n, inner) => {
            out.push(n);
            pattern_names(inner, out);
        }
        _ => p.children().into_iter().for_each(|q| pattern_names(q, out)),
    }
}

fn decls(p: &Pattern) -> Vec<Binding> {
    let mut names = vec![];
    pattern_names(p, &mut names);
    names.iter().map(|n| n.span).collect()
}

/// Every binding declared in `e`, including closure parameters.
fn each_decl(e: &Expr, f: &mut impl FnMut(&Name)) {
    let bind = |p: &Pattern, f: &mut dyn FnMut(&Name)| {
        let mut names = vec![];
        pattern_names(p, &mut names);
        names.into_iter().for_each(f);
    };
    e.any(&mut |x| {
        match &x.kind {
            ExprKind::Block(stmts, _) => {
                for s in stmts {
                    match s {
                        Statement::Let { name, .. } if name.text != "_" => f(name),
                        Statement::Bind(p, ..) => bind(p, f),
                        _ => {}
                    }
                }
            }
            ExprKind::For(p, ..) => bind(p, f),
            ExprKind::Match(_, arms) => arms.iter().for_each(|a| bind(&a.pattern, f)),
            ExprKind::Closure(c) => c.params.iter().for_each(|(n, _)| f(n)),
            _ => {}
        }
        false
    });
}

fn contains(outer: Span, inner: Span) -> bool {
    outer.file == inner.file && outer.start <= inner.start && inner.end <= outer.end
}

fn union(mut a: Live, mut b: Live) -> Live {
    // A field is dead after a branch point only if it is dead on every
    // path on which its binding is live.
    let mut fields = HashMap::new();
    for (k, mine) in std::mem::take(&mut a.fields) {
        let joined = if b.next.contains_key(&k) {
            join_fields(Some(mine), b.fields.remove(&k))
        } else {
            Some(mine)
        };
        if let Some(joined) = joined {
            fields.insert(k, joined);
        }
    }
    for (k, theirs) in b.fields {
        if !a.next.contains_key(&k) {
            fields.insert(k, theirs);
        }
    }
    for (k, v) in b.next {
        a.next.entry(k).or_insert(v);
    }
    a.fields = fields;
    a
}

struct Loop {
    label: Option<String>,
    after: Live,
    back: Live,
}

/// Where a consuming update or a place assignment reads its operand.
#[derive(Clone)]
struct Site {
    /// The update expression or assignment target.
    span: Span,
    /// The operand's read (a `Var` span) or the assignment target.
    read: Span,
    binding: Binding,
    variable: String,
    update: String,
    /// A place assignment never moves its target.
    place: bool,
    /// The steps of an assigned place, and how many of the first ones
    /// lead to values the update changes in place rather than replaces:
    /// `p.items[_] = ..` replaces an element of `p.items`, which it
    /// changes, as it changes `p` (ADR 0232).
    path: Vec<Option<String>>,
    changed: usize,
    /// Bindings live after the update, with their next read.
    after: Live,
}

/// Backward liveness over one function and its closures.
struct Liveness<'a> {
    definitions: &'a HashMap<Span, Span, SpanState>,
    /// The program's functions (ADR 0240).
    functions: &'a HashSet<&'a str>,
    locals: HashSet<Binding>,
    pinned: HashMap<Binding, (Span, bool)>,
    moves: HashSet<Span>,
    /// Field reads `x.f` that move the field: the span of `x`, then of
    /// `x.f` (ADR 0228).
    field_moves: HashMap<Span, Span>,
    /// Calls whose plain variable arguments are read after the others
    /// (ADR 0240).
    late_calls: HashSet<Span>,
    why: HashMap<Span, Why>,
    loops: Vec<Loop>,
    closures: Vec<Span>,
    contract: usize,
    poisoned: bool,
    record: bool,
    sites: Vec<Site>,
    /// The right-hand side of `x = x.push(v)`, which updates `x` where it
    /// is stored.
    in_place: Option<Span>,
}

impl<'a> Liveness<'a> {
    fn new(
        definitions: &'a HashMap<Span, Span, SpanState>,
        functions: &'a HashSet<&'a str>,
        f: &Function,
        record: bool,
    ) -> Self {
        let mut locals: HashSet<Binding> = f.params.iter().map(|(n, _)| n.span).collect();
        let mut pinned = HashMap::new();
        for e in f
            .requires
            .iter()
            .chain(&f.ensures)
            .chain(&f.decreases)
            .chain([&f.body])
        {
            each_decl(e, &mut |n| {
                locals.insert(n.span);
            });
        }
        // Postconditions read the parameters after the body returns.
        for e in &f.ensures {
            each_name(e, &mut |n| {
                if let Some(&d) = definitions.get(&n.span) {
                    pinned.entry(d).or_insert((e.span, false));
                }
            });
        }
        // A `defer`/`errdefer` body runs when its scope ends.
        f.body.any(&mut |x| {
            if let ExprKind::Unary(op, body) = &x.kind
                && matches!(op.as_str(), "defer" | "errdefer")
            {
                each_name(body, &mut |n| {
                    if let Some(&d) = definitions.get(&n.span) {
                        pinned.entry(d).or_insert((x.span, true));
                    }
                });
            }
            false
        });
        Self {
            definitions,
            functions,
            locals,
            pinned,
            moves: HashSet::new(),
            field_moves: HashMap::new(),
            late_calls: HashSet::new(),
            why: HashMap::new(),
            loops: vec![],
            closures: vec![],
            contract: 0,
            poisoned: false,
            record,
            sites: vec![],
            in_place: None,
        }
    }

    fn local(&self, n: &Name) -> Option<Binding> {
        self.definitions
            .get(&n.span)
            .copied()
            .filter(|d| self.locals.contains(d))
    }

    fn function(&mut self, f: &Function) {
        let live = self.expr(&f.body, Live::new());
        let live = f.decreases.iter().fold(live, |l, m| self.contract(m, l));
        f.requires
            .iter()
            .rev()
            .fold(live, |l, r| self.contract(r, l));
    }

    fn contract(&mut self, e: &Expr, live: Live) -> Live {
        self.contract += 1;
        let live = self.expr(e, live);
        self.contract -= 1;
        live
    }

    /// The closure, if any, that captures this binding at the current point.
    fn captured(&self, b: Binding) -> Option<Span> {
        self.closures.last().copied().filter(|c| !contains(*c, b))
    }

    fn read(&mut self, n: &Name, live: &mut Live) {
        let Some(b) = self.local(n) else { return };
        let why = if self.why.contains_key(&n.span) || self.moves.contains(&n.span) {
            // Two nodes share a span: neither may move.
            self.moves.remove(&n.span);
            self.field_moves.remove(&n.span);
            Some(Why::Ambiguous)
        } else if self.contract > 0 {
            Some(Why::Contract)
        } else if let Some(&(at, defer)) = self.pinned.get(&b) {
            Some(Why::Pinned(at, defer))
        } else if let Some(c) = self.captured(b) {
            Some(Why::Captured(c))
        } else {
            live.get(&b).map(|next| Why::Live(*next))
        };
        match why {
            Some(why) => {
                self.why.insert(n.span, why);
            }
            None => {
                self.moves.insert(n.span);
            }
        }
        live.insert(b, Next::Use(n.span));
    }

    /// The read of field `f` of `n` in the expression at `at`. When `n` is
    /// read again but no later read reaches the current value of the field,
    /// the field moves out of `n`, which keeps its other fields (ADR 0228).
    /// When `n` is not read again, the read moves `n` as a whole.
    fn read_field(&mut self, at: Span, n: &Name, f: &str, live: &mut Live) {
        let Some(b) = self.local(n) else { return };
        let Some(&next) = live.get(&b) else {
            // The last read moves `n`, of which only `f` is used.
            self.read(n, live);
            live.fields.insert(b, Fields::Only(vec![f.to_owned()]));
            return;
        };
        let why = if self.why.contains_key(&n.span) || self.moves.contains(&n.span) {
            self.moves.remove(&n.span);
            self.field_moves.remove(&n.span);
            Why::Ambiguous
        } else if self.contract > 0 {
            Why::Contract
        } else if let Some(&(at, defer)) = self.pinned.get(&b) {
            Why::Pinned(at, defer)
        } else if let Some(c) = self.captured(b) {
            Why::Captured(c)
        } else {
            if live.dead_field(b, f) {
                self.field_moves.insert(n.span, at);
            }
            Why::Live(next)
        };
        self.why.insert(n.span, why);
        live.read_field(b, f, Next::Use(n.span));
    }

    /// Bindings declared outside `scope` that `parts` mention: a loop keeps
    /// them all live across its back edge (a sound over-approximation of the
    /// fixpoint, computed in one pass).
    fn outer_uses<'e>(&self, scope: Span, parts: impl IntoIterator<Item = &'e Expr>) -> Live {
        let mut live = Live::new();
        for e in parts {
            each_name(e, &mut |n| {
                if let Some(b) = self.local(n)
                    && !contains(scope, b)
                {
                    match live.get(&b) {
                        Some(Next::Iteration(s)) if s.start <= n.span.start => {}
                        _ => {
                            live.insert(b, Next::Iteration(n.span));
                        }
                    }
                }
            });
        }
        live
    }

    fn target(&mut self, label: &Option<Name>) -> Option<&Loop> {
        let found = match label {
            Some(l) => self
                .loops
                .iter()
                .rposition(|lp| lp.label.as_deref() == Some(l.text.as_str())),
            None => self.loops.len().checked_sub(1),
        };
        if found.is_none() {
            self.poisoned = true;
        }
        found.map(|i| &self.loops[i])
    }

    fn site(&mut self, span: Span, read: &Name, update: String, place: bool, after: &Live) {
        if !self.record || self.contract > 0 {
            return;
        }
        if let Some(binding) = self.local(read) {
            self.sites.push(Site {
                span,
                read: read.span,
                binding,
                variable: read.text.clone(),
                update,
                place,
                path: vec![],
                changed: 0,
                after: after.clone(),
            });
        }
    }

    fn expr(&mut self, e: &Expr, live: Live) -> Live {
        stacker::maybe_grow(256 * 1024, 2 * 1024 * 1024, || self.eval(e, live))
    }

    fn eval(&mut self, e: &Expr, mut live: Live) -> Live {
        use ExprKind::*;
        match &e.kind {
            Lit(_) | Quantifier(..) => live,
            Var(n) => {
                self.read(n, &mut live);
                live
            }
            Field(v, f) if let Var(n) = &v.kind => {
                self.read_field(e.span, n, &f.text, &mut live);
                live
            }
            Construct(_, v, _) | Field(v, _) | Try(v) => self.expr(v, live),
            // Registering a cleanup reads nothing; its body is pinned.
            Unary(op, _) if matches!(op.as_str(), "defer" | "errdefer") => live,
            Unary(_, v) => self.expr(v, live),
            // A lemma call is never evaluated (ADR 0089). Treating it as a
            // call only keeps more bindings live; a move it marks never runs
            // and leaves the binding in place.
            Call(n, args) => {
                match self.local(n) {
                    None if self.functions.contains(n.text.as_str()) && late_arguments(args) => {
                        // Plain variables are read after the other
                        // arguments (ADR 0240).
                        self.late_calls.insert(e.span);
                        let order: Vec<usize> = argument_order(args).collect();
                        for &i in order.iter().rev() {
                            live = self.expr(&args[i], live);
                        }
                    }
                    _ => {
                        for a in args.iter().rev() {
                            live = self.expr(a, live);
                        }
                    }
                }
                if let Some(b) = self.local(n) {
                    live.insert(b, Next::Use(n.span));
                }
                live
            }
            Apply(f, args) => {
                for a in args.iter().rev() {
                    live = self.expr(a, live);
                }
                self.expr(f, live)
            }
            Array(items) => {
                for a in items.iter().rev() {
                    live = self.expr(a, live);
                }
                live
            }
            Index(base, i) if late_base(base, i) => {
                live = self.expr(base, live);
                self.expr(i, live)
            }
            Index(base, i) => {
                live = self.expr(i, live);
                self.expr(base, live)
            }
            Method(base, name, args) => {
                if let Var(v) = &base.kind
                    && CONSUMING.contains(&name.text.as_str())
                {
                    let update = format!("{}.{}(..)", v.text, name.text);
                    self.site(e.span, v, update, self.in_place == Some(e.span), &live);
                }
                if late_receiver(base, args) {
                    live = self.expr(base, live);
                    for a in args.iter().rev() {
                        live = self.expr(a, live);
                    }
                    live
                } else {
                    for a in args.iter().rev() {
                        live = self.expr(a, live);
                    }
                    self.expr(base, live)
                }
            }
            Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
                for (_, v) in fields.iter().rev() {
                    live = self.expr(v, live);
                }
                live
            }
            Update(name, fields, base) => {
                if let Var(v) = &base.kind {
                    let update = format!(
                        "{} {{ ..{} }}",
                        crate::types::display_name(&name.text),
                        v.text
                    );
                    self.site(e.span, v, update, false, &live);
                }
                // The update replaces the fields it sets, so their current
                // values are dead before it unless read after it.
                let before = match &base.kind {
                    Var(v) => self
                        .local(v)
                        .map(|b| (b, live.get(&b).is_some(), live.fields.get(&b).cloned())),
                    _ => None,
                };
                live = self.expr(base, live);
                if let Some((b, was_live, after)) = before
                    && live.get(&b).is_some()
                {
                    let replaced: Vec<String> = fields
                        .iter()
                        .map(|(n, _)| n.text.clone())
                        .filter(|f| !was_live || after.as_ref().is_some_and(|a| !a.read(f)))
                        .collect();
                    if !replaced.is_empty() {
                        live.fields.insert(b, Fields::Except(replaced));
                    }
                }
                for (_, v) in fields.iter().rev() {
                    live = self.expr(v, live);
                }
                live
            }
            Binary(op, l, r) if op == "&&" || op == "||" => {
                let right = self.expr(r, live.clone());
                self.expr(l, union(right, live))
            }
            Binary(_, l, r) => {
                live = self.expr(r, live);
                self.expr(l, live)
            }
            Block(stmts, tail) => {
                if let Some(t) = tail {
                    live = self.expr(t, live);
                }
                for s in stmts.iter().rev() {
                    live = self.statement(s, live);
                }
                live
            }
            If(c, yes, no) => {
                let a = self.expr(yes, live.clone());
                let b = match no {
                    Some(no) => self.expr(no, live),
                    None => live,
                };
                self.expr(c, union(a, b))
            }
            While(c, spec, body) => {
                let after = live;
                let mut parts = vec![&**c, &**body];
                parts.extend(&spec.invariants);
                parts.extend(&spec.decreases);
                let back = union(after.clone(), self.outer_uses(e.span, parts));
                self.loops.push(Loop {
                    label: spec.label.as_ref().map(|l| l.text.clone()),
                    after: after.clone(),
                    back: back.clone(),
                });
                let mut body_in = self.expr(body, back);
                if let Some(m) = &spec.decreases {
                    body_in = self.contract(m, body_in);
                }
                self.loops.pop();
                let mut head = self.expr(c, union(body_in, after));
                for clause in &spec.invariants {
                    head = self.contract(clause, head);
                }
                head
            }
            For(p, items, spec, body) => {
                let after = live;
                let mut parts = vec![&**body];
                parts.extend(&spec.invariants);
                parts.extend(&spec.decreases);
                let back = union(after.clone(), self.outer_uses(e.span, parts));
                self.loops.push(Loop {
                    label: spec.label.as_ref().map(|l| l.text.clone()),
                    after: after.clone(),
                    back: back.clone(),
                });
                let mut body_in = self.expr(body, back);
                for clause in spec.invariants.iter().chain(&spec.decreases) {
                    body_in = self.contract(clause, body_in);
                }
                self.loops.pop();
                for b in decls(p) {
                    body_in.remove(&b);
                }
                self.expr(items, union(body_in, after))
            }
            Match(v, arms) => {
                let mut next = Live::new();
                for arm in arms.iter().rev() {
                    let body = self.expr(&arm.body, live.clone());
                    let mut arm_in = match &arm.guard {
                        Some(g) => self.expr(g, union(body, next.clone())),
                        None => body,
                    };
                    for b in decls(&arm.pattern) {
                        arm_in.remove(&b);
                    }
                    next = union(arm_in, next);
                }
                self.expr(v, next)
            }
            Return(x) => match x {
                Some(x) => self.expr(x, Live::new()),
                None => Live::new(),
            },
            Break(label, v) => {
                let after = self
                    .target(label)
                    .map(|l| l.after.clone())
                    .unwrap_or_default();
                match v {
                    Some(v) => self.expr(v, after),
                    None => after,
                }
            }
            Continue(label) => self
                .target(label)
                .map(|l| l.back.clone())
                .unwrap_or_default(),
            Closure(c) => {
                let loops = std::mem::take(&mut self.loops);
                self.closures.push(e.span);
                self.expr(&c.body, Live::new());
                self.closures.pop();
                self.loops = loops;
                // Creating the closure copies every captured binding.
                let mut captured = vec![];
                each_name(&c.body, &mut |n| {
                    if let Some(b) = self.local(n)
                        && !contains(e.span, b)
                    {
                        captured.push(b);
                    }
                });
                for b in captured {
                    live.insert(b, Next::Use(e.span));
                }
                live
            }
        }
    }

    fn statement(&mut self, s: &Statement, mut live: Live) -> Live {
        match s {
            Statement::Let { name, value, .. } => {
                live.remove(&name.span);
                self.expr(value, live)
            }
            Statement::Bind(p, _, value) => {
                for b in decls(p) {
                    live.remove(&b);
                }
                self.expr(value, live)
            }
            Statement::Assign(n, path, op, rhs) if path.is_empty() && op == "=" => {
                let b = self.local(n);
                if let Some(b) = b {
                    live.remove(&b);
                }
                // `x = x.push(v)` and `s = s + t` evaluate the arguments,
                // then update the target where it is stored
                // (`Vm::mutate_in_place`), so no read in them moves.
                if crate::eval::self_mutate(n, rhs).is_some() {
                    if let Some(b) = b {
                        live.insert(b, Next::Use(n.span));
                    }
                    self.in_place = Some(rhs.span);
                }
                self.expr(rhs, live)
            }
            // `x.f = v` writes the field after the right-hand side, which
            // cannot read the old value of the field unless it reads it
            // (ADR 0228). `x.f = x.f.push(..)` updates the field in place
            // after its arguments, so it reads the field last.
            Statement::Assign(n, path, op, rhs)
                if op == "="
                    && let [Place::Field(f)] = path.as_slice()
                    && let Some(b) = self.local(n)
                    && crate::eval::place_mutate(n, path, rhs).is_none() =>
            {
                let place = format!("{}.{}", n.text, f.text);
                self.site(n.span, n, format!("{place} = .."), true, &live);
                live.assign_field(b, &f.text, Next::Use(n.span));
                self.expr(rhs, live)
            }
            // A compound or place assignment reads and writes the target
            // after its right-hand side, and checks it after each index.
            Statement::Assign(n, path, op, rhs) => {
                let b = self.local(n);
                if !path.is_empty() {
                    let mut place = n.text.clone();
                    for step in path {
                        match step {
                            Place::Field(f) => {
                                place.push('.');
                                place.push_str(&f.text);
                            }
                            Place::Index(_) => place.push_str("[_]"),
                        }
                    }
                    self.site(n.span, n, format!("{place} {op} .."), true, &live);
                    if let Some(site) = self.sites.last_mut()
                        && site.span == n.span
                    {
                        site.path = path
                            .iter()
                            .map(|step| match step {
                                Place::Field(f) => Some(f.text.clone()),
                                Place::Index(_) => None,
                            })
                            .collect();
                        // `x.f = x.f.push(v)` also changes the last place.
                        site.changed = if crate::eval::place_mutate(n, path, rhs).is_some() {
                            path.len()
                        } else {
                            path.len() - 1
                        };
                    }
                }
                if let Some(b) = b {
                    live.insert(b, Next::Use(n.span));
                }
                live = self.expr(rhs, live);
                for step in path.iter().rev() {
                    if let Place::Index(i) = step {
                        if let Some(b) = b {
                            live.insert(b, Next::Use(n.span));
                        }
                        live = self.expr(i, live);
                    }
                }
                if let Some(b) = b {
                    live.insert(b, Next::Use(n.span));
                }
                live
            }
            Statement::Assert(e) => self.contract(e, live),
            Statement::Discard(e) => self.expr(e, live),
        }
    }
}

/// Why an update copies its operand instead of writing it in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CopyReason {
    /// The operand is read again at this span.
    UsedLater(Span),
    /// A later iteration of the loop reads the operand, first at this span.
    NextIteration(Span),
    /// The `defer` block at this span reads the operand when its scope ends.
    Deferred(Span),
    /// The postcondition at this span reads the parameter.
    Postcondition(Span),
    /// The operand is captured by the closure at this span; every call of
    /// the closure shares the captured value.
    Captured(Span),
    /// The `for` loop at this span iterates over the operand's old value.
    Iterated(Span),
    /// The operand, declared at this span, holds closures, iterators, tasks
    /// or host resources, so it is released only at the end of its scope.
    Resource(Span),
    /// The operand shares its value with another binding, made to share at
    /// `at` and read again at `next`.
    Shared { with: String, at: Span, next: Span },
    /// The operand still holds a parameter's value, and the call (or task)
    /// at `call` passes `arg`, which the caller keeps for the reason given.
    Argument {
        call: Span,
        arg: String,
        task: bool,
        because: Box<CopyReason>,
    },
}

/// One update that copies its operand, for `shiki build --explain`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyNote {
    /// The update: a collection method call, a struct update or the
    /// target of a field or element assignment.
    pub span: Span,
    pub variable: String,
    /// How the update is written, such as `xs.push(..)` or `p.items[_] = ..`.
    pub update: String,
    pub reason: CopyReason,
}

impl CopyReason {
    /// A stable machine-readable name of the reason.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::UsedLater(_) => "used-later",
            Self::NextIteration(_) => "next-iteration",
            Self::Deferred(_) => "defer",
            Self::Postcondition(_) => "postcondition",
            Self::Captured(_) => "captured",
            Self::Iterated(_) => "iterated",
            Self::Resource(_) => "resource",
            Self::Shared { .. } => "shared",
            Self::Argument { task: false, .. } => "argument",
            Self::Argument { task: true, .. } => "task-argument",
        }
    }

    /// The source position the reason points at.
    pub fn related(&self) -> Span {
        match self {
            Self::UsedLater(s)
            | Self::NextIteration(s)
            | Self::Deferred(s)
            | Self::Postcondition(s)
            | Self::Captured(s)
            | Self::Iterated(s)
            | Self::Resource(s) => *s,
            Self::Shared { next, .. } => *next,
            Self::Argument { call, .. } => *call,
        }
    }

    /// Why `variable` keeps another reference, given each span's line.
    pub fn describe(&self, variable: &str, line: &dyn Fn(Span) -> usize) -> String {
        self.describe_at(variable, &|s| format!("line {}", line(s)))
    }

    /// Why `variable` keeps another reference, given where each span is,
    /// such as `line 4`, or `main.shiki:4` in another file than the
    /// update's.
    pub fn describe_at(&self, variable: &str, place: &dyn Fn(Span) -> String) -> String {
        match self {
            Self::UsedLater(s) => format!("'{variable}' is used again at {}", place(*s)),
            Self::NextIteration(s) => format!(
                "the next iteration of the loop uses '{variable}' again ({})",
                place(*s)
            ),
            Self::Deferred(s) => {
                format!("the defer block at {} reads '{variable}'", place(*s))
            }
            Self::Postcondition(s) => {
                format!("the postcondition at {} reads '{variable}'", place(*s))
            }
            Self::Captured(s) => format!(
                "'{variable}' is captured by the closure at {}, and every call shares the captured value",
                place(*s)
            ),
            Self::Iterated(s) => format!(
                "the for loop at {} still iterates over the old value of '{variable}'",
                place(*s)
            ),
            Self::Resource(s) => format!(
                "'{variable}' ({}) holds closures, iterators, tasks or host resources, which are released only at the end of its scope",
                place(*s)
            ),
            Self::Shared { with, at, next } => format!(
                "'{variable}' shares its value with '{with}' ({}), which is used again at {}",
                place(*at),
                place(*next)
            ),
            Self::Argument {
                call,
                arg,
                task,
                because,
            } => format!(
                "the {} at {} passes '{arg}', and {}",
                if *task { "task started" } else { "call" },
                place(*call),
                because.describe_at(arg, place)
            ),
        }
    }
}

impl Why {
    fn reason(self) -> Option<CopyReason> {
        Some(match self {
            Why::Live(Next::Use(s)) => CopyReason::UsedLater(s),
            Why::Live(Next::Iteration(s)) => CopyReason::NextIteration(s),
            Why::Pinned(s, true) => CopyReason::Deferred(s),
            Why::Pinned(s, false) => CopyReason::Postcondition(s),
            Why::Captured(s) => CopyReason::Captured(s),
            Why::Contract | Why::Ambiguous => return None,
        })
    }
}

/// The storage types through which two values may share storage, or
/// `None` for any (ADR 0239). A row pushed onto `c` from `a[i]` shares only
/// storage of the row's type with `a`, so an update of `c` itself, which
/// writes the outer array, does not copy.
type Limit = Option<Vec<crate::Ty>>;

/// The types both limits allow.
fn meet(a: &Limit, b: &Limit) -> Limit {
    match (a, b) {
        (None, other) | (other, None) => other.clone(),
        (Some(x), Some(y)) => Some(x.iter().filter(|t| y.contains(t)).cloned().collect()),
    }
}

/// Whether a limit allows some storage at all.
fn some_storage(limit: &Limit) -> bool {
    limit.as_ref().is_none_or(|types| !types.is_empty())
}

/// Another holder of a binding's value, and the storage types they may
/// share (ADR 0239).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Source {
    /// Shared with this binding since this span.
    Holder(Binding, Span, Limit),
    /// Still (part of) the value passed for parameter `.1` of function `.0`.
    Param(usize, usize, Limit),
}

impl Source {
    fn limit(&self) -> &Limit {
        match self {
            Self::Holder(.., limit) | Self::Param(.., limit) => limit,
        }
    }

    fn restricted(&self, to: &Limit) -> Self {
        match self {
            Self::Holder(b, at, limit) => Self::Holder(*b, *at, meet(limit, to)),
            Self::Param(f, p, limit) => Self::Param(*f, *p, meet(limit, to)),
        }
    }
}

type Sources = HashMap<Binding, Vec<Source>>;

/// The bindings whose values an expression's result may contain, each with
/// the storage types the result may share with it.
#[derive(Clone, Default)]
struct Flow {
    /// Read without moving: the result shares with these bindings.
    shared: Vec<(Binding, Limit)>,
    /// Moved in: the result takes over these bindings' sources.
    moved: Vec<(Binding, Limit)>,
    inherited: Vec<Source>,
    /// Per-element flow when this expression builds or returns a tuple (#271).
    tuple: Option<Vec<Flow>>,
}

impl Flow {
    fn join(&mut self, other: Flow) {
        self.shared.extend(other.shared);
        self.moved.extend(other.moved);
        self.inherited.extend(other.inherited);
        self.tuple = None;
    }

    /// Join flows from alternative control-flow branches, preserving per-element
    /// tuple flow when both branches produce tuples of the same arity.
    fn join_branch(&mut self, other: Flow) {
        let tuple = match (self.tuple.take(), other.tuple) {
            (Some(mut a), Some(b)) if a.len() == b.len() => {
                for (x, y) in a.iter_mut().zip(b) {
                    x.join_branch(y);
                }
                Some(a)
            }
            _ => None,
        };
        self.shared.extend(other.shared);
        self.moved.extend(other.moved);
        self.inherited.extend(other.inherited);
        self.tuple = tuple;
    }

    fn from_tuple(elems: Vec<Flow>) -> Self {
        let mut out = Flow::default();
        for elem in &elems {
            out.shared.extend(elem.shared.clone());
            out.moved.extend(elem.moved.clone());
            out.inherited.extend(elem.inherited.clone());
        }
        out.tuple = Some(elems);
        out
    }

    /// The flow of a value that can contain only storage of these types.
    fn restrict(&mut self, to: &Limit) {
        for (_, limit) in self.shared.iter_mut().chain(self.moved.iter_mut()) {
            *limit = meet(limit, to);
        }
        self.shared.retain(|(_, limit)| some_storage(limit));
        self.moved.retain(|(_, limit)| some_storage(limit));
        self.inherited = self
            .inherited
            .iter()
            .map(|s| s.restricted(to))
            .filter(|s| some_storage(s.limit()))
            .collect();
        if let Some(elems) = &mut self.tuple {
            for elem in elems {
                elem.restrict(to);
            }
        }
    }

    /// The bindings read without moving.
    fn bindings(&self) -> impl Iterator<Item = Binding> + '_ {
        self.shared.iter().map(|(b, _)| *b)
    }
}

/// For a function returning a tuple of arity `k`, `summaries[fn_idx]` is
/// `Some(elems)` where `elems[i]` lists the parameter indices whose storage may
/// reach element `i` of the returned tuple (#271).
type TupleSummaries = Vec<Option<Vec<Vec<usize>>>>;

#[derive(Clone, Default, PartialEq, Eq)]
struct ParamFlow {
    all: Vec<usize>,
    elems: Option<Vec<Vec<usize>>>,
}

impl ParamFlow {
    fn single(p: usize) -> Self {
        Self {
            all: vec![p],
            elems: None,
        }
    }

    fn merge_slice(dst: &mut Vec<usize>, src: &[usize]) {
        let mut added = false;
        for &p in src {
            if !dst.contains(&p) {
                dst.push(p);
                added = true;
            }
        }
        if added {
            dst.sort_unstable();
        }
    }

    fn join(&mut self, other: &ParamFlow) {
        Self::merge_slice(&mut self.all, &other.all);
        self.elems = None;
    }

    fn join_branch(&mut self, other: &ParamFlow) {
        let elems = match (&mut self.elems, &other.elems) {
            (Some(a), Some(b)) if a.len() == b.len() => {
                for (x, y) in a.iter_mut().zip(b) {
                    Self::merge_slice(x, y);
                }
                Some(a.clone())
            }
            _ => None,
        };
        Self::merge_slice(&mut self.all, &other.all);
        self.elems = elems;
    }

    fn from_elems(elems: Vec<Vec<usize>>) -> Self {
        let mut all = Vec::new();
        for elem in &elems {
            Self::merge_slice(&mut all, elem);
        }
        Self {
            all,
            elems: Some(elems),
        }
    }
}

fn tuple_arity(f: &Function) -> Option<usize> {
    match &f.result {
        Some(Type::Named(n, args)) if n.text == TUPLE && args.len() >= 2 => Some(args.len()),
        _ => None,
    }
}

fn resolve_method_index(checked: &crate::Checked<'_>, base: &Expr, name: &Name) -> Option<usize> {
    let owner = checked.trait_owner(checked.type_at(base.span)?)?;
    let owner = owner.as_str();
    let program = checked.program;
    let globals = &checked.globals;
    let methods = globals.methods.get(owner)?;
    let sig = match methods.get(&name.text) {
        Some(sig) => sig,
        None => match globals.qualified_members(owner, &name.text).as_slice() {
            [(_, runtime)] => methods.get(runtime)?,
            _ => return None,
        },
    };
    let mut index = program.functions.len();
    for imp in &program.impls {
        for m in &imp.methods {
            if std::ptr::eq(m, sig.function) {
                return Some(index);
            }
            index += 1;
        }
    }
    None
}

fn compute_tuple_summaries(
    checked: &crate::Checked<'_>,
    definitions: &HashMap<Span, Span, SpanState>,
    all: &[&Function],
    derived: &[bool],
    functions: &HashMap<&str, usize>,
) -> TupleSummaries {
    let arities: Vec<Option<usize>> = all
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if f.ghost || f.extern_c || f.name.text == "@session" || derived[i] || generated(f) {
                None
            } else {
                tuple_arity(f)
            }
        })
        .collect();
    let mut summaries: TupleSummaries = arities
        .iter()
        .map(|a| a.map(|k| vec![Vec::new(); k]))
        .collect();
    struct Walk<'a, 'c> {
        checked: &'c crate::Checked<'a>,
        definitions: &'c HashMap<Span, Span, SpanState>,
        functions: &'c HashMap<&'c str, usize>,
        summaries: &'c TupleSummaries,
        env: HashMap<Binding, ParamFlow>,
        returns: Vec<ParamFlow>,
    }
    impl Walk<'_, '_> {
        fn local(&self, n: &Name) -> Option<Binding> {
            self.definitions
                .get(&n.span)
                .copied()
                .filter(|b| self.env.contains_key(b))
        }
        fn apply_callee(&self, callee: usize, args: &[ParamFlow]) -> ParamFlow {
            if let Some(summary) = self.summaries.get(callee).and_then(|s| s.as_ref()) {
                let elems = summary
                    .iter()
                    .map(|ps| {
                        let mut out = Vec::new();
                        for &p in ps {
                            if let Some(arg) = args.get(p) {
                                ParamFlow::merge_slice(&mut out, &arg.all);
                            }
                        }
                        out
                    })
                    .collect();
                ParamFlow::from_elems(elems)
            } else {
                let mut out = ParamFlow::default();
                for arg in args {
                    out.join(arg);
                }
                out
            }
        }
        fn bind_pat(&mut self, p: &Pattern, flow: &ParamFlow) {
            if let PatKind::Variant(tag, pats) = &p.kind
                && tag.text == TUPLE
                && let Some(elems) = &flow.elems
                && elems.len() == pats.len()
            {
                for (sub, elem) in pats.iter().zip(elems) {
                    let sub_flow = ParamFlow {
                        all: elem.clone(),
                        elems: None,
                    };
                    self.bind_pat(sub, &sub_flow);
                }
                return;
            }
            for d in decls(p) {
                self.env.insert(
                    d,
                    ParamFlow {
                        all: flow.all.clone(),
                        elems: None,
                    },
                );
            }
        }
        fn merge_env(&mut self, other: HashMap<Binding, ParamFlow>) {
            for (b, pf) in other {
                self.env
                    .entry(b)
                    .and_modify(|cur| cur.join_branch(&pf))
                    .or_insert(pf);
            }
        }
        fn expr(&mut self, e: &Expr) -> ParamFlow {
            let flow = stacker::maybe_grow(256 * 1024, 2 * 1024 * 1024, || self.eval(e));
            if let Some(ty) = self.checked.type_at(e.span)
                && !holds_storage(&self.checked.globals, ty)
            {
                return ParamFlow::default();
            }
            flow
        }
        fn eval(&mut self, e: &Expr) -> ParamFlow {
            use ExprKind::*;
            match &e.kind {
                Lit(_) | Quantifier(..) | Continue(_) => ParamFlow::default(),
                Var(n) => self
                    .local(n)
                    .and_then(|b| self.env.get(&b))
                    .cloned()
                    .unwrap_or_default(),
                Field(v, f) => {
                    let base = self.expr(v);
                    if let Some(elems) = &base.elems
                        && let Ok(idx) = f.text.parse::<usize>()
                        && let Some(elem) = elems.get(idx)
                    {
                        ParamFlow {
                            all: elem.clone(),
                            elems: None,
                        }
                    } else {
                        ParamFlow {
                            all: base.all,
                            elems: None,
                        }
                    }
                }
                Try(v) => self.expr(v),
                Construct(_, v, _) => {
                    self.expr(v);
                    ParamFlow::default()
                }
                Unary(op, _) if matches!(op.as_str(), "defer" | "errdefer") => ParamFlow::default(),
                Unary(op, v) if op == "await" => self.expr(v),
                Unary(_, v) => {
                    self.expr(v);
                    ParamFlow::default()
                }
                Call(n, args) => {
                    let arg_flows: Vec<ParamFlow> = args.iter().map(|a| self.expr(a)).collect();
                    if n.text == TUPLE {
                        return ParamFlow::from_elems(
                            arg_flows.into_iter().map(|f| f.all).collect(),
                        );
                    }
                    if matches!(n.text.as_str(), "print" | "println" | "eprintln" | "format") {
                        return ParamFlow::default();
                    }
                    if let Some(b) = self.local(n) {
                        let mut out = self.env.get(&b).cloned().unwrap_or_default();
                        out.elems = None;
                        for af in &arg_flows {
                            out.join(af);
                        }
                        return out;
                    }
                    if let Some(&callee) = self.functions.get(n.text.as_str()) {
                        return self.apply_callee(callee, &arg_flows);
                    }
                    let mut out = ParamFlow::default();
                    for af in &arg_flows {
                        out.join(af);
                    }
                    out
                }
                Apply(f, args) => {
                    let mut out = self.expr(f);
                    for a in args {
                        let af = self.expr(a);
                        out.join(&af);
                    }
                    out
                }
                Array(items) => {
                    let mut out = ParamFlow::default();
                    for a in items {
                        let af = self.expr(a);
                        out.join(&af);
                    }
                    out
                }
                Index(base, i) => {
                    let b = self.expr(base);
                    self.expr(i);
                    ParamFlow {
                        all: b.all,
                        elems: None,
                    }
                }
                Method(base, name, args) => {
                    let recv = self.expr(base);
                    let arg_flows: Vec<ParamFlow> = args.iter().map(|a| self.expr(a)).collect();
                    if let Some(callee) = resolve_method_index(self.checked, base, name) {
                        let mut all_args = Vec::with_capacity(arg_flows.len() + 1);
                        all_args.push(recv);
                        all_args.extend(arg_flows);
                        return self.apply_callee(callee, &all_args);
                    }
                    let op = name.text.as_str();
                    if CONSUMING.contains(&op) {
                        let mut out = ParamFlow {
                            all: recv.all,
                            elems: None,
                        };
                        for af in &arg_flows {
                            out.join(af);
                        }
                        out
                    } else if PROJECTIONS.contains(&op) {
                        ParamFlow {
                            all: recv.all,
                            elems: None,
                        }
                    } else {
                        ParamFlow::default()
                    }
                }
                Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
                    let mut out = ParamFlow::default();
                    for (_, v) in fields {
                        let vf = self.expr(v);
                        out.join(&vf);
                    }
                    out
                }
                Update(_, fields, base) => {
                    let mut out = ParamFlow::default();
                    for (_, v) in fields {
                        let vf = self.expr(v);
                        out.join(&vf);
                    }
                    let bf = self.expr(base);
                    out.join(&bf);
                    out
                }
                Binary(_, l, r) => {
                    self.expr(l);
                    self.expr(r);
                    ParamFlow::default()
                }
                Block(stmts, tail) => {
                    for s in stmts {
                        self.statement(s);
                    }
                    tail.as_deref().map(|t| self.expr(t)).unwrap_or_default()
                }
                If(c, yes, no) => {
                    self.expr(c);
                    let before = self.env.clone();
                    let mut out = self.expr(yes);
                    let after = std::mem::replace(&mut self.env, before);
                    if let Some(no) = no {
                        let nf = self.expr(no);
                        out.join_branch(&nf);
                    }
                    self.merge_env(after);
                    out
                }
                Match(v, arms) => {
                    let scrutinee = self.expr(v);
                    let before = self.env.clone();
                    let mut out: Option<ParamFlow> = None;
                    let mut merged: HashMap<Binding, ParamFlow> = HashMap::new();
                    for arm in arms {
                        self.env = before.clone();
                        self.bind_pat(&arm.pattern, &scrutinee);
                        if let Some(g) = &arm.guard {
                            self.expr(g);
                        }
                        let af = self.expr(&arm.body);
                        match &mut out {
                            Some(cur) => cur.join_branch(&af),
                            None => out = Some(af),
                        }
                        for (b, pf) in std::mem::take(&mut self.env) {
                            merged
                                .entry(b)
                                .and_modify(|cur| cur.join_branch(&pf))
                                .or_insert(pf);
                        }
                    }
                    self.env = merged;
                    out.unwrap_or_default()
                }
                While(c, _, body) => {
                    loop {
                        let before = self.env.clone();
                        self.expr(c);
                        self.expr(body);
                        self.merge_env(before.clone());
                        if self.env == before {
                            break;
                        }
                    }
                    ParamFlow::default()
                }
                For(p, items, _, body) => {
                    let src = self.expr(items);
                    loop {
                        let before = self.env.clone();
                        self.bind_pat(p, &src);
                        self.expr(body);
                        self.merge_env(before.clone());
                        if self.env == before {
                            break;
                        }
                    }
                    ParamFlow::default()
                }
                Return(x) => {
                    if let Some(x) = x {
                        let f = self.expr(x);
                        self.returns.push(f);
                    }
                    ParamFlow::default()
                }
                Break(_, x) => {
                    if let Some(x) = x {
                        self.expr(x);
                    }
                    ParamFlow::default()
                }
                Closure(c) => {
                    let mut captured = ParamFlow::default();
                    c.body.any(&mut |node| {
                        if let Var(v) = &node.kind
                            && let Some(b) = self.local(v)
                            && let Some(pf) = self.env.get(&b)
                        {
                            captured.join(pf);
                        }
                        false
                    });
                    captured
                }
            }
        }
        fn statement(&mut self, s: &Statement) {
            match s {
                Statement::Let { name, value, .. } => {
                    let flow = self.expr(value);
                    if name.text != "_" {
                        self.env.insert(name.span, flow);
                    }
                }
                Statement::Bind(p, _, value) => {
                    let flow = self.expr(value);
                    self.bind_pat(p, &flow);
                }
                Statement::Assign(n, path, op, rhs) if path.is_empty() && op == "=" => {
                    let flow = self.expr(rhs);
                    if let Some(b) = self.local(n) {
                        self.env.insert(b, flow);
                    }
                }
                Statement::Assign(n, path, _, rhs) => {
                    for step in path {
                        if let Place::Index(i) = step {
                            self.expr(i);
                        }
                    }
                    let flow = self.expr(rhs);
                    if let Some(b) = self.local(n) {
                        self.env
                            .entry(b)
                            .and_modify(|cur| cur.join(&flow))
                            .or_insert(ParamFlow {
                                all: flow.all,
                                elems: None,
                            });
                    }
                }
                Statement::Assert(_) => {}
                Statement::Discard(e) => {
                    self.expr(e);
                }
            }
        }
    }
    loop {
        let mut changed = false;
        for (index, f) in all.iter().enumerate() {
            let Some(k) = arities[index] else {
                continue;
            };
            let mut env = HashMap::new();
            for (p, (n, _)) in f.params.iter().enumerate() {
                env.insert(n.span, ParamFlow::single(p));
            }
            let mut walk = Walk {
                checked,
                definitions,
                functions,
                summaries: &summaries,
                env,
                returns: Vec::new(),
            };
            let tail = walk.expr(&f.body);
            walk.returns.push(tail);
            let mut next = summaries[index].clone().unwrap();
            for ret in walk.returns {
                if let Some(elems) = ret.elems
                    && elems.len() == k
                {
                    for (dst, src) in next.iter_mut().zip(elems) {
                        ParamFlow::merge_slice(dst, &src);
                    }
                } else {
                    for dst in &mut next {
                        ParamFlow::merge_slice(dst, &ret.all);
                    }
                }
            }
            for dst in &mut next {
                dst.sort_unstable();
            }
            if summaries[index].as_ref() != Some(&next) {
                summaries[index] = Some(next);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    summaries
}

/// Whether a value of type `ty` can contain storage that an update writes
/// in place: a collection, a record, an enum payload, a closure, an
/// iterator or a resource. Scalars and strings cannot (ADR 0232).
fn holds_storage(globals: &crate::types::Globals<'_>, ty: &crate::Ty) -> bool {
    use crate::Ty;
    match ty {
        Ty::Unit
        | Ty::Never
        | Ty::Int
        | Ty::Fixed(_)
        | Ty::Narrow(_)
        | Ty::F64
        | Ty::Bool
        | Ty::Char
        | Ty::String
        | Ty::StrView
        | Ty::Nat(_)
        | Ty::Numeric(_) => false,
        Ty::Option(t) => holds_storage(globals, t),
        Ty::Result(t, e) => holds_storage(globals, t) || holds_storage(globals, e),
        Ty::Named(n, _) => globals.enums.get(n).is_none_or(|tags| {
            tags.iter()
                .any(|tag| globals.variants.get(tag).is_none_or(|v| !v.1.is_empty()))
        }),
        _ => true,
    }
}

/// Add the storage types that a value of type `ty` may contain, itself
/// included, to `out`. False when it may contain any: a type parameter,
/// a closure, an iterator or a trait object (ADR 0232).
fn parts(globals: &crate::types::Globals<'_>, ty: &crate::Ty, out: &mut Vec<crate::Ty>) -> bool {
    use crate::Ty;
    if !holds_storage(globals, ty) {
        return true;
    }
    if let Ty::Option(t) = ty {
        return parts(globals, t, out);
    }
    if let Ty::Result(t, e) = ty {
        return parts(globals, t, out) && parts(globals, e, out);
    }
    if out.contains(ty) {
        return true;
    }
    match ty {
        // A view shares the storage of the array it views (ADR 0252).
        Ty::Slice(t) => {
            let base = Ty::Array(t.clone());
            if !out.contains(&base) {
                out.push(base);
            }
            parts(globals, t, out)
        }
        Ty::Array(t)
        | Ty::Sized(t, _)
        | Ty::Set(t)
        | Ty::Deque(t)
        | Ty::BinaryHeap(t)
        | Ty::Soa(t)
        | Ty::EnumSet(t)
        | Ty::Shared(_, t) => {
            out.push(ty.clone());
            parts(globals, t, out)
        }
        Ty::Map(k, v) | Ty::EnumMap(k, v) => {
            out.push(ty.clone());
            parts(globals, k, out) && parts(globals, v, out)
        }
        Ty::Resource(_) => {
            out.push(ty.clone());
            true
        }
        Ty::Named(n, args) => {
            out.push(ty.clone());
            if !args.iter().all(|t| parts(globals, t, out)) {
                return false;
            }
            if n == TUPLE {
                return true;
            }
            // Field types of a generic type mention its parameters, which
            // stand for any type.
            let fields: Vec<&Ty> = if let Some(fields) = globals.records.get(n) {
                fields.values().collect()
            } else if let Some(tags) = globals.enums.get(n) {
                tags.iter()
                    .filter_map(|tag| globals.variants.get(tag))
                    .flat_map(|v| &v.1)
                    .collect()
            } else {
                return false;
            };
            fields.into_iter().all(|t| parts(globals, t, out))
        }
        _ => false,
    }
}

/// Methods whose result is part of the receiver.
const PROJECTIONS: &[&str] = &[
    "get",
    "first",
    "last",
    "unwrap",
    "unwrap_or",
    "expect",
    "iter",
    "values",
    "keys",
    "entries",
    "peek",
    "front",
    "back",
    "min",
    "max",
    "slice",
];

/// A parameter that receives a shared argument, or forwards its own, with
/// the storage types the argument may share (ADR 0239).
enum Fact {
    Direct(CopyReason, Limit),
    Forward(usize, usize, Span, String, bool, Limit),
}

/// A parameter whose value an update writes: the function and parameter,
/// and the written storage types it may share with the caller's argument.
type ParamWrite = ((usize, usize), Limit);

/// Whether a parameter's reasons already cover every type of `limit`.
fn covered(reasons: &[(CopyReason, Limit)], limit: &Limit) -> bool {
    if reasons.iter().any(|(_, l)| l.is_none()) {
        return true;
    }
    let Some(types) = limit else {
        return false;
    };
    types.iter().all(|t| {
        reasons
            .iter()
            .any(|(_, l)| l.as_ref().is_some_and(|l| l.contains(t)))
    })
}

struct Report<'a, 'c> {
    checked: &'c crate::Checked<'a>,
    /// The parameter declarations of every function, by index.
    params: &'c [Vec<Binding>],
    functions: &'c HashMap<&'c str, usize>,
    summaries: &'c TupleSummaries,
    pass: Liveness<'c>,
    sites: HashMap<Span, Site>,
    names: HashMap<Binding, String>,
    state: Sources,
    /// The bindings whose values `for` loops iterate over, with each
    /// loop and its iterated expression.
    iterated: Vec<(Binding, Span, Span)>,
    task: bool,
    notes: HashMap<Span, (CopyNote, Vec<ParamWrite>)>,
    facts: HashMap<(usize, usize), Vec<Fact>>,
}

/// The updates that copy their operand, with the reason (ADR 0105). Only
/// functions in files accepted by `include` are reported; calls from every
/// function count for parameter reasons.
pub(crate) fn report(
    checked: &crate::Checked<'_>,
    definitions: &HashMap<Span, Span, SpanState>,
    include: &dyn Fn(usize) -> bool,
) -> Vec<CopyNote> {
    let program = checked.program;
    let all: Vec<&Function> = program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        .collect();
    // Indexes stay aligned with `method`, which counts every impl method.
    let derived: Vec<bool> = program
        .functions
        .iter()
        .map(|_| false)
        .chain(
            program
                .impls
                .iter()
                .flat_map(|i| i.methods.iter().map(|_| i.derived)),
        )
        .collect();
    let functions: HashMap<&str, usize> = program
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| (f.name.text.as_str(), i))
        .collect();
    let params: Vec<Vec<Binding>> = all
        .iter()
        .map(|f| f.params.iter().map(|(n, _)| n.span).collect())
        .collect();
    let summaries = compute_tuple_summaries(checked, definitions, &all, &derived, &functions);
    let mut notes = HashMap::new();
    let mut facts: HashMap<(usize, usize), Vec<Fact>> = HashMap::new();
    let callees = function_names(program);
    for (index, f) in all.iter().enumerate() {
        if f.ghost || f.extern_c || f.name.text == "@session" || derived[index] || generated(f) {
            continue;
        }
        let mut pass = Liveness::new(definitions, &callees, f, true);
        pass.function(f);
        if pass.poisoned {
            continue;
        }
        let sites = std::mem::take(&mut pass.sites)
            .into_iter()
            .map(|s| (s.read, s))
            .collect();
        let mut names = HashMap::new();
        for (n, _) in &f.params {
            names.insert(n.span, n.text.clone());
        }
        each_decl(&f.body, &mut |n| {
            names.insert(n.span, n.text.clone());
        });
        let mut r = Report {
            checked,
            params: &params,
            functions: &functions,
            summaries: &summaries,
            pass,
            sites,
            names,
            state: Sources::new(),
            iterated: vec![],
            task: false,
            notes: HashMap::new(),
            facts: HashMap::new(),
        };
        for (i, (n, _)) in f.params.iter().enumerate() {
            if r.storage(n.span) {
                let limit = r.parts(n.span);
                r.state.insert(n.span, vec![Source::Param(index, i, limit)]);
            }
        }
        r.expr(&f.body);
        for (key, mut list) in r.facts {
            facts.entry(key).or_default().append(&mut list);
        }
        if include(f.name.span.file) {
            notes.extend(r.notes);
        }
    }
    // A parameter copies when any caller passes a shared value, directly or
    // through its own parameter, and the shared storage is of a type the
    // update writes. Each parameter keeps a reason for every type some
    // caller shares, so the search ends; keys are visited in order so the
    // reason given does not depend on hashing.
    let mut keys: Vec<(usize, usize)> = facts.keys().copied().collect();
    keys.sort_unstable();
    let mut resolved: HashMap<(usize, usize), Vec<(CopyReason, Limit)>> = HashMap::new();
    loop {
        let mut changed = false;
        for key in &keys {
            for fact in &facts[key] {
                let found: Vec<(CopyReason, Limit)> = match fact {
                    Fact::Direct(reason, limit) => vec![(reason.clone(), limit.clone())],
                    Fact::Forward(f, p, call, arg, task, limit) => resolved
                        .get(&(*f, *p))
                        .into_iter()
                        .flatten()
                        .map(|(inner, l)| {
                            let reason = CopyReason::Argument {
                                call: *call,
                                arg: arg.clone(),
                                task: *task,
                                because: Box::new(inner.clone()),
                            };
                            (reason, meet(limit, l))
                        })
                        .collect(),
                };
                for (reason, limit) in found {
                    let entry = resolved.entry(*key).or_default();
                    if some_storage(&limit) && !covered(entry, &limit) {
                        entry.push((reason, limit));
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut out: Vec<CopyNote> = notes
        .into_values()
        .filter_map(|(mut note, params)| {
            if params.is_empty() {
                return Some(note);
            }
            note.reason = params.iter().find_map(|(key, written)| {
                resolved.get(key)?.iter().find_map(|(reason, limit)| {
                    some_storage(&meet(written, limit)).then(|| reason.clone())
                })
            })?;
            Some(note)
        })
        .collect();
    out.sort_by_key(|n| (n.span.file, n.span.start, n.span.end));
    out
}

impl Report<'_, '_> {
    /// The moves the runtimes perform: last uses of plain data.
    fn moved(&self, span: Span) -> bool {
        self.checked.globals.moves.contains(&span)
    }

    fn name(&self, b: Binding) -> String {
        self.names.get(&b).cloned().unwrap_or_default()
    }

    /// The storage types a value of the binding's type may contain, itself
    /// included, or `None` for any.
    fn parts(&self, b: Binding) -> Option<Vec<crate::Ty>> {
        let ty = self.checked.type_at(b)?;
        let mut out = vec![];
        parts(&self.checked.globals, ty, &mut out).then_some(out)
    }

    /// The storage types of an expression's value, or `None` for any.
    fn limit_of(&self, e: Span) -> Limit {
        let ty = self.checked.type_at(e)?;
        let mut out = vec![];
        parts(&self.checked.globals, ty, &mut out).then_some(out)
    }

    /// The types of the values an update changes in place: the operand,
    /// and the places on the way to an assigned one. `None` when a step's
    /// type is unknown.
    fn written(&self, site: &Site) -> Option<Vec<crate::Ty>> {
        let globals = &self.checked.globals;
        let mut ty = self.checked.type_at(site.binding)?.clone();
        let mut out = vec![ty.clone()];
        for step in site.path.iter().take(site.changed) {
            ty = match (step, &ty) {
                (Some(f), crate::Ty::Named(n, args)) if n == TUPLE => {
                    args.get(f.parse::<usize>().ok()?)?.clone()
                }
                (Some(f), crate::Ty::Named(n, args)) if args.is_empty() => {
                    globals.records.get(n)?.get(f)?.clone()
                }
                (None, crate::Ty::Array(t) | crate::Ty::Sized(t, _) | crate::Ty::Soa(t))
                | (None, crate::Ty::Map(_, t)) => (**t).clone(),
                _ => return None,
            };
            out.push(ty.clone());
        }
        Some(out)
    }

    /// Whether the value of binding `h` may contain storage of one of the
    /// written types.
    fn contains_any(&self, h: Binding, written: Option<&[crate::Ty]>) -> bool {
        match (self.parts(h), written) {
            (Some(parts), Some(written)) => written.iter().any(|t| parts.contains(t)),
            _ => true,
        }
    }

    /// Whether the value of expression `e` may contain storage of one of
    /// the written types.
    fn holds(&self, e: Span, written: Option<&[crate::Ty]>) -> bool {
        let mut parts = vec![];
        match (self.checked.type_at(e), written) {
            (Some(ty), Some(written)) if self::parts(&self.checked.globals, ty, &mut parts) => {
                written.iter().any(|t| parts.contains(t))
            }
            _ => true,
        }
    }

    /// Whether a value of the binding's type can hold storage that an
    /// update writes in place, and so share it with another binding: a
    /// scalar, a string or an enum without payloads never does.
    fn storage(&self, b: Binding) -> bool {
        self.checked
            .type_at(b)
            .is_none_or(|ty| holds_storage(&self.checked.globals, ty))
    }

    /// Record that `holder` now holds (part of) the value described by `flow`.
    fn bind(&mut self, holder: Binding, flow: Flow, at: Span) {
        if !self.storage(holder) {
            // Its value cannot contain another binding's storage.
            for (old, _) in flow.moved {
                self.release(old);
            }
            self.state.insert(holder, vec![]);
            return;
        }
        // Two values share only storage of a type both may contain.
        let mine = self.parts(holder);
        let mut sources: Vec<Source> = vec![];
        for s in flow.inherited {
            let other = match s {
                Source::Param(f, p, _) => self.parts(self.params[f][p]),
                Source::Holder(b, ..) => self.parts(b),
            };
            let s = s.restricted(&meet(&mine, &other));
            if some_storage(s.limit()) {
                sources.push(s);
            }
        }
        for (old, limit) in flow.moved {
            let limit = meet(&limit, &mine);
            for list in self.state.values_mut() {
                for s in list.iter_mut() {
                    if let Source::Holder(b, _, l) = s
                        && *b == old
                    {
                        *b = holder;
                        *l = meet(l, &limit);
                    }
                }
                list.retain(|s| some_storage(s.limit()));
            }
            self.state.remove(&old);
        }
        for (other, limit) in flow.shared {
            if other == holder || !self.storage(other) {
                continue;
            }
            let limit = meet(&meet(&limit, &mine), &self.parts(other));
            if !some_storage(&limit) {
                continue;
            }
            sources.push(Source::Holder(other, at, limit.clone()));
            let list = self.state.entry(other).or_default();
            let back = Source::Holder(holder, at, limit);
            if !list.contains(&back) {
                list.push(back);
            }
        }
        sources.retain(|s| !matches!(s, Source::Holder(b, ..) if *b == holder));
        sources.dedup();
        self.state.insert(holder, sources);
    }

    /// `holder = ...`: the binding gives up its old value.
    fn release(&mut self, holder: Binding) {
        self.state.remove(&holder);
        for list in self.state.values_mut() {
            list.retain(|s| !matches!(s, Source::Holder(b, ..) if *b == holder));
        }
    }

    fn check(&mut self, read: Span) {
        let Some(site) = self.sites.get(&read).cloned() else {
            return;
        };
        if self.notes.contains_key(&site.span) {
            return;
        }
        // `r.set(v)` on a `Cell` or another shared handle writes the shared
        // state and copies nothing (ADR 0239).
        if matches!(
            self.checked.type_at(site.binding),
            Some(crate::Ty::Shared(..) | crate::Ty::Resource(_))
        ) {
            return;
        }
        if !site.place {
            match self.pass.why.get(&read).copied() {
                Some(why) => {
                    if let Some(reason) = why.reason() {
                        self.note(&site, reason, vec![]);
                    }
                    return;
                }
                None if self.moved(read) => {}
                None => {
                    // A last use that keeps a resource-holding value.
                    if self.pass.moves.contains(&read) {
                        self.note(&site, CopyReason::Resource(site.binding), vec![]);
                    }
                    return;
                }
            }
        }
        let written = self.written(&site);
        // A loop over a part of the value, such as `for s in nn.ids`, keeps
        // only that part: an update of other parts writes in place.
        if let Some(&(_, at, _)) = self
            .iterated
            .iter()
            .rev()
            .find(|(b, _, items)| *b == site.binding && self.holds(*items, written.as_deref()))
        {
            self.note(&site, CopyReason::Iterated(at), vec![]);
            return;
        }
        let sources = self.state.get(&site.binding).cloned().unwrap_or_default();
        // The update copies only storage it writes: pushing onto `c`, whose
        // rows may be rows of `a`, writes the outer array alone (ADR 0239).
        for s in &sources {
            if let Source::Holder(h, at, limit) = s
                && let Some(next) = site.after.get(h)
                && some_storage(&meet(limit, &written))
                && self.contains_any(*h, written.as_deref())
            {
                let next = match next {
                    Next::Use(s) | Next::Iteration(s) => *s,
                };
                let reason = CopyReason::Shared {
                    with: self.name(*h),
                    at: *at,
                    next,
                };
                self.note(&site, reason, vec![]);
                return;
            }
        }
        // Resolved once every caller has been seen.
        let params: Vec<ParamWrite> = sources
            .iter()
            .filter_map(|s| match s {
                Source::Param(f, p, limit) => Some(((*f, *p), meet(limit, &written))),
                Source::Holder(..) => None,
            })
            .filter(|(_, limit)| some_storage(limit))
            .collect();
        if !params.is_empty() {
            self.note(&site, CopyReason::UsedLater(site.span), params);
        }
    }

    fn note(&mut self, site: &Site, reason: CopyReason, params: Vec<ParamWrite>) {
        self.notes.insert(
            site.span,
            (
                CopyNote {
                    span: site.span,
                    variable: site.variable.clone(),
                    update: site.update.clone(),
                    reason,
                },
                params,
            ),
        );
    }

    /// A call of function `callee`: record how each argument reaches the
    /// parameter it is passed to.
    fn call(&mut self, callee: usize, args: &[&Expr]) {
        for (i, arg) in args.iter().enumerate() {
            // The argument shares at most the storage its type may contain.
            let limit = self.limit_of(arg.span);
            // A field passed while its record is read again is shared with
            // the record unless it moves out of it (ADR 0228).
            if let ExprKind::Field(base, f) = &arg.kind
                && let ExprKind::Var(y) = &base.kind
                && self.pass.local(y).is_some()
                && !self.moved(y.span)
                && !self.checked.globals.field_moves.contains(&y.span)
                && let Some(reason) = self.pass.why.get(&y.span).and_then(|w| w.reason())
            {
                let reason = CopyReason::Argument {
                    call: arg.span,
                    arg: format!("{}.{}", y.text, f.text),
                    task: self.task,
                    because: Box::new(reason),
                };
                let fact = Fact::Direct(reason, limit);
                self.facts.entry((callee, i)).or_default().push(fact);
                continue;
            }
            let ExprKind::Var(y) = &arg.kind else {
                continue;
            };
            let Some(b) = self.pass.local(y) else {
                continue;
            };
            let argument = |because| CopyReason::Argument {
                call: arg.span,
                arg: y.text.clone(),
                task: self.task,
                because: Box::new(because),
            };
            let facts = match self.pass.why.get(&y.span).and_then(|w| w.reason()) {
                Some(reason) => vec![Fact::Direct(argument(reason), limit)],
                // A moved argument forwards what its own parameter shares.
                None if self.moved(y.span) => self
                    .state
                    .get(&b)
                    .into_iter()
                    .flatten()
                    .filter_map(|s| match s {
                        Source::Param(f, p, l) => Some(Fact::Forward(
                            *f,
                            *p,
                            arg.span,
                            y.text.clone(),
                            self.task,
                            meet(l, &limit),
                        )),
                        Source::Holder(..) => None,
                    })
                    .collect(),
                None if self.pass.moves.contains(&y.span) => {
                    vec![Fact::Direct(argument(CopyReason::Resource(b)), limit)]
                }
                None => vec![],
            };
            self.facts.entry((callee, i)).or_default().extend(facts);
        }
    }

    fn merge(&mut self, other: Sources) {
        for (b, list) in other {
            let entry = self.state.entry(b).or_default();
            for s in list {
                if !entry.contains(&s) {
                    entry.push(s);
                }
            }
        }
    }

    fn expr(&mut self, e: &Expr) -> Flow {
        let mut flow = stacker::maybe_grow(256 * 1024, 2 * 1024 * 1024, || self.eval(e));
        // A value without storage, such as `xs[i]` of an `Array[Int]` or
        // `cfg.w.unwrap()`, carries no binding's storage (ADR 0232). Any
        // other value shares only storage of the types it may contain, such
        // as the rows of `a` for `a[i]` (ADR 0239).
        let limit = self.limit_of(e.span);
        if limit.is_some() {
            flow.restrict(&limit);
        }
        flow
    }

    fn eval(&mut self, e: &Expr) -> Flow {
        use ExprKind::*;
        match &e.kind {
            Lit(_) | Quantifier(..) | Continue(_) => Flow::default(),
            Var(n) => {
                let Some(b) = self.pass.local(n) else {
                    return Flow::default();
                };
                let sources = self.state.get(&b).cloned().unwrap_or_default();
                if self.moved(n.span) {
                    Flow {
                        moved: vec![(b, None)],
                        inherited: sources,
                        ..Flow::default()
                    }
                } else {
                    let mut shared = vec![(b, None)];
                    let mut inherited = vec![];
                    for s in sources {
                        match s {
                            Source::Holder(h, _, limit) => shared.push((h, limit)),
                            param @ Source::Param(..) => inherited.push(param),
                        }
                    }
                    Flow {
                        shared,
                        inherited,
                        ..Flow::default()
                    }
                }
            }
            // A field moved out of its binding (ADR 0228) is not shared.
            Field(v, _) if matches!(&v.kind, Var(n) if self.checked.globals.field_moves.contains(&n.span)) => {
                Flow::default()
            }
            Field(v, f) => {
                let flow = self.expr(v);
                if let Some(elems) = flow.tuple
                    && let Ok(idx) = f.text.parse::<usize>()
                    && let Some(elem) = elems.into_iter().nth(idx)
                {
                    return elem;
                }
                Flow {
                    tuple: None,
                    ..flow
                }
            }
            Try(v) => self.expr(v),
            Construct(_, v, _) => {
                self.expr(v);
                Flow::default()
            }
            Unary(op, _) if matches!(op.as_str(), "defer" | "errdefer") => Flow::default(),
            Unary(op, v) if op == "await" => {
                let task = std::mem::replace(&mut self.task, true);
                let flow = self.expr(v);
                self.task = task;
                flow
            }
            Unary(_, v) => {
                self.expr(v);
                Flow::default()
            }
            Call(n, args) => {
                // Only the awaited call itself starts a task: its arguments
                // are evaluated before, by the caller.
                let task = std::mem::replace(&mut self.task, false);
                let arg_flows: Vec<Flow> = args.iter().map(|a| self.expr(a)).collect();
                self.task = task;
                if n.text == TUPLE {
                    return Flow::from_tuple(arg_flows);
                }
                let mut resolved_callee = None;
                if self.pass.local(n).is_none()
                    && let Some(&callee) = self.functions.get(n.text.as_str())
                {
                    let args: Vec<&Expr> = args.iter().collect();
                    self.call(callee, &args);
                    resolved_callee = Some(callee);
                }
                if matches!(n.text.as_str(), "print" | "println" | "eprintln" | "format") {
                    return Flow::default();
                }
                if let Some(callee) = resolved_callee
                    && let Some(summary) = self.summaries.get(callee).and_then(|s| s.as_ref())
                {
                    let elems = summary
                        .iter()
                        .map(|ps| {
                            let mut f = Flow::default();
                            for &p in ps {
                                if let Some(af) = arg_flows.get(p) {
                                    f.join(af.clone());
                                }
                            }
                            f
                        })
                        .collect();
                    return Flow::from_tuple(elems);
                }
                let mut flow = Flow::default();
                for af in arg_flows {
                    flow.join(af);
                }
                flow
            }
            Apply(f, args) => {
                let mut flow = self.expr(f);
                for a in args {
                    flow.join(self.expr(a));
                }
                flow
            }
            Array(items) => {
                let mut flow = Flow::default();
                for a in items {
                    flow.join(self.expr(a));
                }
                flow
            }
            Index(base, i) => {
                let flow = self.expr(base);
                self.expr(i);
                flow
            }
            Method(base, name, args) => {
                let task = std::mem::replace(&mut self.task, false);
                let late = late_receiver(base, args);
                let mut receiver = if late {
                    Flow::default()
                } else {
                    self.expr(base)
                };
                let arg_flows: Vec<Flow> = args.iter().map(|a| self.expr(a)).collect();
                if late {
                    receiver = self.expr(base);
                }
                self.task = task;
                if let Var(v) = &base.kind {
                    self.check(v.span);
                }
                if let Some(callee) = self.method(base, name) {
                    let mut all = vec![&**base];
                    all.extend(args.iter());
                    self.call(callee, &all);
                    if let Some(summary) = self.summaries.get(callee).and_then(|s| s.as_ref()) {
                        let mut all_flows = Vec::with_capacity(arg_flows.len() + 1);
                        all_flows.push(receiver);
                        all_flows.extend(arg_flows);
                        let elems = summary
                            .iter()
                            .map(|ps| {
                                let mut f = Flow::default();
                                for &p in ps {
                                    if let Some(af) = all_flows.get(p) {
                                        f.join(af.clone());
                                    }
                                }
                                f
                            })
                            .collect();
                        return Flow::from_tuple(elems);
                    }
                    for af in arg_flows {
                        receiver.join(af);
                    }
                    return receiver;
                }
                let op = name.text.as_str();
                if CONSUMING.contains(&op) {
                    let mut values = Flow::default();
                    for af in arg_flows {
                        values.join(af);
                    }
                    values
                } else if PROJECTIONS.contains(&op) {
                    receiver
                } else {
                    Flow::default()
                }
            }
            Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
                let mut flow = Flow::default();
                for (_, v) in fields {
                    flow.join(self.expr(v));
                }
                flow
            }
            Update(_, fields, base) => {
                let mut flow = Flow::default();
                for (_, v) in fields {
                    flow.join(self.expr(v));
                }
                self.expr(base);
                if let Var(v) = &base.kind {
                    self.check(v.span);
                }
                flow
            }
            Binary(_, l, r) => {
                self.expr(l);
                self.expr(r);
                Flow::default()
            }
            Block(stmts, tail) => {
                for s in stmts {
                    self.statement(s);
                }
                tail.as_deref().map(|t| self.expr(t)).unwrap_or_default()
            }
            If(c, yes, no) => {
                self.expr(c);
                let before = self.state.clone();
                let mut flow = self.expr(yes);
                let after = std::mem::replace(&mut self.state, before);
                if let Some(no) = no {
                    flow.join_branch(self.expr(no));
                }
                self.merge(after);
                flow
            }
            Match(v, arms) => {
                let scrutinee = self.expr(v);
                let before = self.state.clone();
                let mut flow: Option<Flow> = None;
                let mut merged = Sources::new();
                for arm in arms {
                    self.state = before.clone();
                    let arm_scrutinee = Flow {
                        shared: scrutinee.shared.clone(),
                        moved: vec![],
                        inherited: scrutinee.inherited.clone(),
                        tuple: scrutinee.tuple.as_ref().map(|elems| {
                            elems
                                .iter()
                                .map(|e| Flow {
                                    shared: e.shared.clone(),
                                    moved: vec![],
                                    inherited: e.inherited.clone(),
                                    tuple: None,
                                })
                                .collect()
                        }),
                    };
                    self.bind_pattern(&arm.pattern, arm_scrutinee, arm.pattern.span);
                    if let Some(g) = &arm.guard {
                        self.expr(g);
                    }
                    let arm_flow = self.expr(&arm.body);
                    match &mut flow {
                        Some(cur) => cur.join_branch(arm_flow),
                        None => flow = Some(arm_flow),
                    }
                    let state = std::mem::take(&mut self.state);
                    for (b, list) in state {
                        let entry = merged.entry(b).or_default();
                        for s in list {
                            if !entry.contains(&s) {
                                entry.push(s);
                            }
                        }
                    }
                }
                self.state = merged;
                flow.unwrap_or_default()
            }
            While(c, _, body) => {
                for _ in 0..2 {
                    let before = self.state.clone();
                    self.expr(c);
                    self.expr(body);
                    self.merge(before);
                }
                Flow::default()
            }
            For(p, items, _, body) => {
                let source = self.expr(items);
                let pushed = source.shared.len();
                for b in source.bindings().collect::<Vec<_>>() {
                    self.iterated.push((b, e.span, items.span));
                }
                for _ in 0..2 {
                    let before = self.state.clone();
                    for d in decls(p) {
                        let part = Flow {
                            shared: source.shared.clone(),
                            moved: vec![],
                            inherited: source.inherited.clone(),
                            tuple: None,
                        };
                        self.bind(d, part, p.span);
                    }
                    self.expr(body);
                    self.merge(before);
                }
                self.iterated.truncate(self.iterated.len() - pushed);
                Flow::default()
            }
            Return(x) | Break(_, x) => {
                if let Some(x) = x {
                    self.expr(x);
                }
                Flow::default()
            }
            Closure(c) => {
                let saved = std::mem::take(&mut self.state);
                let iterated = std::mem::take(&mut self.iterated);
                self.expr(&c.body);
                self.state = saved;
                self.iterated = iterated;
                let mut shared = vec![];
                each_name(&c.body, &mut |n| {
                    if let Some(b) = self.pass.local(n)
                        && !contains(e.span, b)
                        && !shared.contains(&(b, None))
                    {
                        shared.push((b, None));
                    }
                });
                Flow {
                    shared,
                    ..Flow::default()
                }
            }
        }
    }

    /// The impl method a method call resolves to, as an index after the
    /// free functions.
    fn method(&self, base: &Expr, name: &Name) -> Option<usize> {
        resolve_method_index(self.checked, base, name)
    }

    fn bind_pattern(&mut self, p: &Pattern, flow: Flow, at: Span) {
        if let PatKind::Variant(tag, pats) = &p.kind
            && tag.text == TUPLE
            && let Some(elems) = flow.tuple
            && elems.len() == pats.len()
        {
            for (sub, elem) in pats.iter().zip(elems) {
                self.bind_pattern(sub, elem, at);
            }
            return;
        }
        for d in decls(p) {
            let part = Flow {
                shared: flow.shared.clone(),
                moved: flow.moved.clone(),
                inherited: flow.inherited.clone(),
                tuple: None,
            };
            self.bind(d, part, at);
        }
    }

    fn statement(&mut self, s: &Statement) {
        match s {
            Statement::Let { name, value, .. } => {
                let flow = self.expr(value);
                if name.text != "_" {
                    self.bind(name.span, flow, name.span);
                }
            }
            Statement::Bind(p, _, value) => {
                let flow = self.expr(value);
                self.bind_pattern(p, flow, p.span);
            }
            Statement::Assign(n, path, op, rhs) if path.is_empty() && op == "=" => {
                let flow = self.expr(rhs);
                if let Some(b) = self.pass.local(n) {
                    self.release(b);
                    self.bind(b, flow, n.span);
                }
            }
            Statement::Assign(n, path, _, rhs) => {
                for step in path {
                    if let Place::Index(i) = step {
                        self.expr(i);
                    }
                }
                let flow = self.expr(rhs);
                self.check(n.span);
                if let Some(b) = self.pass.local(n)
                    && self.storage(b)
                {
                    // The stored value now also lives inside the target.
                    let mut sources = self.state.remove(&b).unwrap_or_default();
                    for (other, limit) in flow.shared {
                        if other == b || !self.storage(other) {
                            continue;
                        }
                        let limit = meet(&meet(&limit, &self.parts(b)), &self.parts(other));
                        if some_storage(&limit) {
                            sources.push(Source::Holder(other, n.span, limit.clone()));
                            self.state
                                .entry(other)
                                .or_default()
                                .push(Source::Holder(b, n.span, limit));
                        }
                    }
                    self.state.insert(b, sources);
                }
            }
            Statement::Assert(_) => {}
            Statement::Discard(e) => {
                self.expr(e);
            }
        }
    }
}
