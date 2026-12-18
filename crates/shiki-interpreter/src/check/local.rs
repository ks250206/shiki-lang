//! Non-escaping `local` bindings (ADR 0252). A `local` parameter or a
//! `let local` binding promises that its value, and every value borrowed
//! from it, stays within the scope that declares it: it is not returned,
//! not stored where the scope cannot see it end, and not handed to code
//! that could keep it. A backend can then keep such a value on the stack
//! or pass it by reference instead of sharing it.
//!
//! The analysis runs on the checked AST after inference, as the
//! allocation analysis does (ADR 0106). Each expression has a mode:
//! `Global`, or `Local` with the region (block depth) of the local binding
//! it borrows from. A value whose type holds no borrow (a number, a
//! `String`, an `Array[Int]`) is always global, so `v.len()` and
//! `v.to_string()` leave the local behind. Calls of source functions
//! return global values: a function cannot return its `local` parameters.
use super::*;
use std::rc::Rc;

/// The local binding a value borrows from: the depth of the block that
/// declares it (0 for a parameter), its name, and whether the value is the
/// binding itself rather than one borrowed from it.
#[derive(Clone)]
struct Origin {
    region: usize,
    name: Rc<str>,
    direct: bool,
}

#[derive(Clone, Default)]
struct Mode(Option<Origin>);

impl Mode {
    fn local(region: usize, name: &str) -> Self {
        Self(Some(Origin {
            region,
            name: name.into(),
            direct: true,
        }))
    }

    /// The shorter-lived of two modes.
    fn join(self, other: Self) -> Self {
        match (self.0, other.0) {
            (Some(a), Some(b)) => Self(Some(if b.region > a.region { b } else { a })),
            (a, b) => Self(a.or(b)),
        }
    }

    /// The mode of a value derived from this one.
    fn derived(self) -> Self {
        Self(self.0.map(|o| Origin { direct: false, ..o }))
    }

    fn region(&self) -> Option<usize> {
        self.0.as_ref().map(|o| o.region)
    }

    /// `local 'v'` or `a value borrowed from local 'v'`.
    fn subject(&self) -> String {
        match &self.0 {
            Some(o) if o.direct => format!("local '{}'", o.name),
            Some(o) => format!("a value borrowed from local '{}'", o.name),
            None => "a value".into(),
        }
    }
}

/// What a call site needs of a source function or method.
struct Callee {
    shown: String,
    params: Vec<String>,
    local: Vec<usize>,
}

impl Callee {
    fn has_self(&self) -> bool {
        self.params.first().is_some_and(|p| p == "self")
    }
}

struct Context<'a> {
    globals: &'a Globals<'a>,
    types: &'a HashMap<Span, Ty, SpanState>,
    definitions: &'a HashMap<Span, Span, SpanState>,
    rewrites: &'a HashMap<usize, Expr>,
    source_calls: &'a HashMap<usize, Option<String>>,
    callees: HashMap<Span, Callee>,
    /// Trait methods by name, for calls through a bound or a trait object.
    trait_methods: HashMap<&'a str, Vec<Span>>,
    operations: HashSet<Span>,
}

/// Diagnostics for every value that escapes the scope of a `local`
/// binding, and for `local` parameters a function cannot have, sorted by
/// position. Empty when the program declares nothing `local`.
pub(super) fn check(
    program: &Program,
    globals: &Globals<'_>,
    types: &HashMap<Span, Ty, SpanState>,
    definitions: &HashMap<Span, Span, SpanState>,
    rewrites: &HashMap<usize, Expr>,
    source_calls: &HashMap<usize, Option<String>>,
) -> Vec<Diagnostic> {
    let functions = || {
        program
            .functions
            .iter()
            .chain(program.impls.iter().flat_map(|i| &i.methods))
            .chain(program.traits.iter().flat_map(|t| &t.defaults))
    };
    if !functions().any(|f| !f.local_params.is_empty() || declares_local(&f.body))
        && !program
            .traits
            .iter()
            .any(|t| t.methods.iter().any(|m| !m.local_params.is_empty()))
    {
        return vec![];
    }
    let mut errors = vec![];
    let callee = |shown: String, params: &[(Name, Type)], local: &[usize]| Callee {
        shown,
        params: params.iter().map(|(n, _)| n.text.clone()).collect(),
        local: local.to_vec(),
    };
    let mut callees = HashMap::new();
    let mut trait_methods: HashMap<&str, Vec<Span>> = HashMap::new();
    for f in &program.functions {
        callees.insert(
            f.name.span,
            callee(display_name(&f.name.text), &f.params, &f.local_params),
        );
    }
    for i in &program.impls {
        for m in &i.methods {
            let shown = format!("{}.{}", display_name(&i.target.text), m.name.text);
            callees.insert(m.name.span, callee(shown, &m.params, &m.local_params));
        }
    }
    for t in &program.traits {
        for m in &t.methods {
            let shown = format!("{}.{}", display_name(&t.name.text), m.name.text);
            callees.insert(m.name.span, callee(shown, &m.params, &m.local_params));
            trait_methods
                .entry(m.name.text.as_str())
                .or_default()
                .push(m.name.span);
        }
        for d in &t.defaults {
            let shown = format!("{}.{}", display_name(&t.name.text), d.name.text);
            callees.insert(d.name.span, callee(shown, &d.params, &d.local_params));
        }
    }
    // An implementation keeps every `local` parameter of the trait method
    // it implements, so a call through the trait can rely on it.
    let traits: HashMap<&str, &Trait> = program
        .traits
        .iter()
        .map(|t| (t.name.text.as_str(), t))
        .collect();
    for i in &program.impls {
        let Some(interface) = &i.interface else {
            continue;
        };
        for m in &i.methods {
            let Some(required) = trait_method(&traits, &interface.text, &m.name.text) else {
                continue;
            };
            for &p in &required.local_params {
                if !m.is_local_param(p)
                    && let Some((name, _)) = m.params.get(p)
                {
                    errors.push(Diagnostic::new(
                        "SHK-T016",
                        name.span,
                        format!(
                            "method '{}.{}' implements '{}.{}', whose parameter '{}' is local, so it must be declared `local {}` too",
                            display_name(&i.target.text),
                            m.name.text,
                            display_name(&interface.text),
                            m.name.text,
                            name.text,
                            name.text
                        ),
                    ));
                }
            }
        }
    }
    let cx = Context {
        globals,
        types,
        definitions,
        rewrites,
        source_calls,
        callees,
        trait_methods,
        operations: globals.operations.values().map(|(s, _)| *s).collect(),
    };
    for (f, shown) in program
        .functions
        .iter()
        .map(|f| (f, display_name(&f.name.text)))
        .chain(program.impls.iter().flat_map(|i| {
            i.methods.iter().map(|m| {
                (
                    m,
                    format!("{}.{}", display_name(&i.target.text), m.name.text),
                )
            })
        }))
        .chain(program.traits.iter().flat_map(|t| {
            t.defaults
                .iter()
                .map(|d| (d, format!("{}.{}", display_name(&t.name.text), d.name.text)))
        }))
    {
        let kind = if f.asynchronous {
            Some("async function")
        } else if f.generator {
            Some("generator")
        } else if f.extern_c {
            Some("foreign function")
        } else {
            None
        };
        if let Some(kind) = kind {
            for &p in &f.local_params {
                let name = &f.params[p].0;
                errors.push(Diagnostic::new(
                    "SHK-T016",
                    name.span,
                    format!(
                        "parameter '{}' of {kind} '{shown}' cannot be local: the {} outlives the call",
                        name.text,
                        if f.generator { "generator" } else if f.extern_c { "foreign code" } else { "task" }
                    ),
                ));
            }
        }
        if f.ghost || f.extern_c {
            continue;
        }
        let mut walk = Walk {
            cx: &cx,
            shown: &shown,
            modes: HashMap::new(),
            depths: HashMap::new(),
            depth: 0,
            frames: vec![],
            loops: vec![],
            errors: vec![],
        };
        for (i, (name, _)) in f.params.iter().enumerate() {
            walk.depths.insert(name.span, 0);
            if f.is_local_param(i) {
                walk.modes.insert(name.span, Mode::local(0, &name.text));
            }
        }
        let result = walk.body(&f.body);
        walk.leave_function(&f.body, result);
        errors.extend(walk.errors);
    }
    errors.sort_by_key(|d| d.span);
    errors.dedup_by(|a, b| a.span == b.span && a.message == b.message);
    errors
}

/// Whether a body declares a `let local` binding anywhere, closures
/// included.
fn declares_local(body: &Expr) -> bool {
    body.any(&mut |e| match &e.kind {
        ExprKind::Block(stmts, _) => stmts
            .iter()
            .any(|s| matches!(s, Statement::Let { local: true, .. })),
        _ => false,
    })
}

fn trait_method<'a>(
    traits: &HashMap<&str, &'a Trait>,
    interface: &str,
    method: &str,
) -> Option<&'a Prototype> {
    let mut stack = vec![interface.to_owned()];
    let mut seen = HashSet::new();
    while let Some(name) = stack.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let Some(t) = traits.get(name.as_str()) else {
            continue;
        };
        if let Some(m) = t.methods.iter().find(|m| m.name.text == method) {
            return Some(m);
        }
        stack.extend(t.supertraits.iter().map(|p| p.text.clone()));
    }
    None
}

/// Where a `return` or the tail of a body goes: out of the function, or
/// out of a closure that starts at this depth.
struct Frame {
    depth: usize,
}

struct Walk<'c, 'a> {
    cx: &'c Context<'a>,
    shown: &'c str,
    /// The mode of each binding with a local origin, by declaration span.
    modes: HashMap<Span, Mode>,
    /// The block depth that declares each binding.
    depths: HashMap<Span, usize>,
    depth: usize,
    /// The closures entered, innermost last.
    frames: Vec<Frame>,
    /// The depth outside each loop entered, and its `break` values.
    loops: Vec<(usize, Mode)>,
    errors: Vec<Diagnostic>,
}

impl Walk<'_, '_> {
    fn error(&mut self, span: Span, message: String) {
        self.errors.push(Diagnostic::new("SHK-T016", span, message));
    }

    fn ty(&self, span: Span) -> Option<&Ty> {
        self.cx.types.get(&span)
    }

    /// The mode of a value of the type at `span`: a type that holds no
    /// borrow makes any value global.
    fn typed(&self, span: Span, mode: Mode) -> Mode {
        match self.ty(span) {
            Some(ty) if !self.may_borrow(ty, &mut HashSet::new()) => Mode::default(),
            _ => mode,
        }
    }

    /// Whether a value of this type can hold a view, an iterator, a
    /// function or a value of a type parameter: anything that can borrow
    /// from a local binding.
    fn may_borrow(&self, ty: &Ty, seen: &mut HashSet<String>) -> bool {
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
            | Ty::Numeric(_)
            | Ty::Shape(..)
            | Ty::Nat(_)
            | Ty::ConstParam(_)
            | Ty::EnumSet(_) => false,
            Ty::Slice(_)
            | Ty::StrView
            | Ty::Iterator(_)
            | Ty::Function(..)
            | Ty::Param(_)
            | Ty::Var(_)
            | Ty::Dyn(..)
            | Ty::Projection(..)
            | Ty::Resource(_) => true,
            Ty::Shared(_, t)
            | Ty::Array(t)
            | Ty::Sized(t, _)
            | Ty::Set(t)
            | Ty::Deque(t)
            | Ty::BinaryHeap(t)
            | Ty::Soa(t)
            | Ty::Option(t)
            | Ty::EnumMap(_, t) => self.may_borrow(t, seen),
            Ty::Map(k, v) | Ty::Result(k, v) => {
                self.may_borrow(k, seen) || self.may_borrow(v, seen)
            }
            Ty::Named(name, args) => {
                if args.iter().any(|a| self.may_borrow(a, seen)) {
                    return true;
                }
                if !seen.insert(name.clone()) {
                    return false;
                }
                let globals = self.cx.globals;
                if name == TUPLE {
                    return false;
                }
                if let Some(fields) = globals.records.get(name) {
                    return fields.values().any(|t| self.may_borrow(t, seen));
                }
                if let Some(variants) = globals.enums.get(name) {
                    return variants.iter().any(|v| {
                        globals.variants.get(v).is_some_and(|(_, payload)| {
                            payload.iter().any(|t| self.may_borrow(t, seen))
                        })
                    });
                }
                // An opaque or standard-library type: assume it can.
                !matches!(name.as_str(), "Duration" | "Instant" | "Ordering")
            }
            #[allow(unreachable_patterns)]
            _ => true,
        }
    }

    fn bind(&mut self, name: &Name, mode: Mode) {
        self.depths.insert(name.span, self.depth);
        let mode = self.typed(name.span, mode);
        if mode.0.is_some() {
            self.modes.insert(name.span, mode);
        } else {
            self.modes.remove(&name.span);
        }
    }

    fn pattern(&mut self, pat: &Pattern, mode: &Mode) {
        match &pat.kind {
            PatKind::Wild | PatKind::Lit(_) | PatKind::Range(..) => {}
            PatKind::Bind(name) => self.bind(name, mode.clone().derived()),
            PatKind::Variant(_, fields) => fields.iter().for_each(|p| self.pattern(p, mode)),
            PatKind::Struct(_, fields, _) => fields.iter().for_each(|(_, p)| self.pattern(p, mode)),
            PatKind::Or(alts) => alts.iter().for_each(|p| self.pattern(p, mode)),
            PatKind::At(name, inner) => {
                self.bind(name, mode.clone().derived());
                self.pattern(inner, mode);
            }
            PatKind::Slice(before, rest, after) => {
                before.iter().for_each(|p| self.pattern(p, mode));
                if let Some(r) = rest {
                    self.pattern(r, mode);
                }
                after.iter().for_each(|p| self.pattern(p, mode));
            }
            PatKind::StrPrefix(_, rest) => self.pattern(rest, mode),
        }
    }

    /// The body of a function or closure: a block whose tail is checked by
    /// the caller, as a return.
    fn body(&mut self, body: &Expr) -> Mode {
        match &body.kind {
            ExprKind::Block(stmts, tail) => self.block(stmts, tail.as_deref(), false),
            _ => self.expr(body),
        }
    }

    fn leave_function(&mut self, body: &Expr, result: Mode) {
        let span = match &body.kind {
            ExprKind::Block(_, Some(tail)) => tail.span,
            _ => body.span,
        };
        self.returned(span, result);
    }

    /// A value leaving the innermost function or closure.
    fn returned(&mut self, span: Span, mode: Mode) {
        let Some(region) = mode.region() else {
            return;
        };
        match self.frames.last() {
            // A closure may return what it borrows from outside.
            Some(frame) if region < frame.depth => {}
            Some(_) => self.error(
                span,
                format!(
                    "{} cannot be returned from this closure: the closure declares it",
                    mode.subject()
                ),
            ),
            None => self.error(
                span,
                format!(
                    "{} cannot be returned from '{}': a local value must not outlive the call",
                    mode.subject(),
                    self.shown
                ),
            ),
        }
    }

    fn block(&mut self, stmts: &[Statement], tail: Option<&Expr>, exits: bool) -> Mode {
        self.depth += 1;
        self.statements(stmts);
        let result = match tail {
            Some(t) => {
                let mode = self.expr(t);
                if exits
                    && let Some(o) = &mode.0
                    && o.region >= self.depth
                {
                    let message = format!(
                        "{} escapes the block that declares '{}'",
                        mode.subject(),
                        o.name
                    );
                    self.error(t.span, message);
                }
                mode
            }
            None => Mode::default(),
        };
        self.depth -= 1;
        result
    }

    fn statements(&mut self, stmts: &[Statement]) {
        for stmt in stmts {
            match stmt {
                Statement::Bind(pattern, _, value) => {
                    let mode = self.expr(value);
                    self.pattern(pattern, &mode);
                }
                Statement::Let {
                    local, name, value, ..
                } => {
                    let mode = self.expr(value);
                    let mode = match (local, mode.0) {
                        (true, None) => Mode::local(self.depth, &name.text),
                        (true, Some(o)) => Mode(Some(Origin {
                            direct: true,
                            name: name.text.as_str().into(),
                            ..o
                        })),
                        (false, o) => Mode(o),
                    };
                    self.bind(name, mode);
                }
                Statement::Assign(name, path, _, value) => {
                    for place in path {
                        if let Place::Index(i) = place {
                            self.expr(i);
                        }
                    }
                    let mode = self.expr(value);
                    self.store(name, mode, value.span);
                }
                Statement::Assert(e) | Statement::Discard(e) => {
                    self.expr(e);
                }
            }
        }
    }

    /// `x = v`: the target must be local and live no longer than `v`'s
    /// origin.
    fn store(&mut self, target: &Name, mode: Mode, span: Span) {
        let Some(origin) = &mode.0 else {
            return;
        };
        let decl = self.cx.definitions.get(&target.span).copied();
        let held = decl
            .and_then(|d| self.modes.get(&d))
            .and_then(|m| m.region());
        match held {
            Some(region) if origin.region <= region => {}
            Some(_) => {
                let message = format!(
                    "{} cannot be stored in '{}', which outlives '{}'",
                    mode.subject(),
                    target.text,
                    origin.name
                );
                self.error(span, message);
            }
            None => {
                let message = format!(
                    "{} cannot be stored in '{}', which is not local; declare it with `let local mut {}`",
                    mode.subject(),
                    target.text,
                    target.text
                );
                self.error(span, message);
            }
        }
    }

    /// A value handed to code that may keep it.
    fn handed(&mut self, mode: &Mode, span: Span, to: impl FnOnce() -> String) {
        if mode.0.is_some() {
            let message = format!("{} is passed to {}", mode.subject(), to());
            self.error(span, message);
        }
    }

    fn exprs(&mut self, es: &[Expr]) -> Mode {
        es.iter()
            .map(|e| self.expr(e))
            .fold(Mode::default(), Mode::join)
    }

    /// The operands of an expression that a standard-trait hook elaborates
    /// (ADR 0104).
    fn operands(e: &Expr) -> Vec<&Expr> {
        use ExprKind::*;
        match &e.kind {
            Binary(_, a, b) | Index(a, b) => vec![a, b],
            Unary(_, a) | Field(a, _) | Try(a) => vec![a],
            Method(base, _, args) | Apply(base, args) => {
                std::iter::once(&**base).chain(args).collect()
            }
            Call(_, args) | Array(args) => args.iter().collect(),
            _ => vec![],
        }
    }

    /// Whether a hook on a value of this type can run a user
    /// implementation: a source struct or enum, a type parameter or a
    /// trait object, or a built-in type that holds one.
    fn user_typed(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Param(_) | Ty::Dyn(..) | Ty::Var(_) => true,
            Ty::Named(name, args) => {
                (name != TUPLE
                    && (self.cx.globals.records.contains_key(name)
                        || self.cx.globals.enums.contains_key(name)))
                    || args.iter().any(|a| self.user_typed(a))
            }
            Ty::Slice(t)
            | Ty::Array(t)
            | Ty::Option(t)
            | Ty::Set(t)
            | Ty::Deque(t)
            | Ty::BinaryHeap(t)
            | Ty::Iterator(t)
            | Ty::Sized(t, _) => self.user_typed(t),
            Ty::Map(a, b) | Ty::Result(a, b) => self.user_typed(a) || self.user_typed(b),
            _ => false,
        }
    }

    /// A value handed to a standard-trait hook: a user implementation of
    /// the trait could keep it.
    fn hooked(&mut self, operand: &Expr, mode: &Mode) {
        if self.ty(operand.span).is_some_and(|t| self.user_typed(t)) {
            self.handed(mode, operand.span, || {
                "a user implementation of a standard trait, whose parameters are not local".into()
            });
        }
    }

    fn expr(&mut self, e: &Expr) -> Mode {
        let site = std::ptr::from_ref(e) as usize;
        if !matches!(e.kind, ExprKind::DefaultStruct(..))
            && self.cx.rewrites.contains_key(&site)
            && !self.cx.source_calls.contains_key(&site)
        {
            let operands = Self::operands(e);
            if operands.is_empty() {
                let mode = self.plain(e);
                self.hooked(e, &mode);
                return mode;
            }
            let mut mode = Mode::default();
            for operand in operands {
                let found = self.expr(operand);
                self.hooked(operand, &found);
                mode = mode.join(found);
            }
            return self.typed(e.span, mode.derived());
        }
        self.plain(e)
    }

    /// The mode of an expression that no standard-trait hook elaborates.
    fn plain(&mut self, e: &Expr) -> Mode {
        use ExprKind::*;
        let mode = match &e.kind {
            Lit(_) | Continue(_) | Quantifier(..) => Mode::default(),
            Construct(_, inner, _) => {
                self.expr(inner);
                Mode::default()
            }
            Var(name) => match self.cx.definitions.get(&name.span) {
                Some(decl) => self.modes.get(decl).cloned().unwrap_or_default(),
                None => Mode::default(),
            },
            Break(_, value) => {
                if let Some(v) = value {
                    let mode = self.expr(v);
                    if let Some((outside, _)) = self.loops.last()
                        && let Some(o) = &mode.0
                        && o.region > *outside
                    {
                        let message = format!(
                            "{} escapes the loop, out of the block that declares '{}'",
                            mode.subject(),
                            o.name
                        );
                        self.error(v.span, message);
                    }
                    if let Some((_, result)) = self.loops.last_mut() {
                        *result = std::mem::take(result).join(mode);
                    }
                }
                Mode::default()
            }
            Return(value) => {
                if let Some(v) = value {
                    let mode = self.expr(v);
                    self.returned(v.span, mode);
                }
                Mode::default()
            }
            Call(callee, args) => self.call(e, &callee.name, args),
            Apply(f, args) => {
                let callee = self.expr(f);
                for arg in args {
                    let mode = self.expr(arg);
                    self.handed(&mode, arg.span, || {
                        "a function value, which cannot promise to keep it local".into()
                    });
                }
                callee.derived()
            }
            Closure(c) => self.closure(e, c, None),
            Array(items) => self.exprs(items).derived(),
            Index(base, index) => {
                let base = self.expr(base);
                self.expr(index);
                base.derived()
            }
            Method(base, name, args) => self.method(e, base, name, args),
            Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => fields
                .iter()
                .map(|(_, v)| self.expr(v))
                .fold(Mode::default(), Mode::join)
                .derived(),
            Update(_, fields, base) => {
                let fields = fields
                    .iter()
                    .map(|(_, v)| self.expr(v))
                    .fold(Mode::default(), Mode::join);
                fields.join(self.expr(base)).derived()
            }
            Field(base, _) => self.expr(base).derived(),
            Unary(op, operand) => {
                let mode = self.expr(operand);
                match op.as_str() {
                    "yield" => {
                        self.handed(&mode, operand.span, || {
                            "the generator's consumer by yield, which may keep it".into()
                        });
                        Mode::default()
                    }
                    "await" => Mode::default(),
                    _ => mode,
                }
            }
            Binary(_, a, b) => {
                let a = self.expr(a);
                a.join(self.expr(b))
            }
            Block(stmts, tail) => self.block(stmts, tail.as_deref(), true),
            If(c, then, other) => {
                self.expr(c);
                let then = self.expr(then);
                match other {
                    Some(o) => then.join(self.expr(o)),
                    None => then,
                }
            }
            While(c, spec, body) => {
                for clause in spec.invariants.iter().chain(&spec.decreases) {
                    self.expr(clause);
                }
                self.loops.push((self.depth, Mode::default()));
                self.expr(c);
                self.expr(body);
                self.loops.pop().map(|(_, m)| m).unwrap_or_default()
            }
            For(pattern, items, spec, body) => {
                let items = self.expr(items);
                for clause in spec.invariants.iter().chain(&spec.decreases) {
                    self.expr(clause);
                }
                self.loops.push((self.depth, Mode::default()));
                self.depth += 1;
                self.pattern(pattern, &items);
                self.expr(body);
                self.depth -= 1;
                self.loops.pop().map(|(_, m)| m).unwrap_or_default()
            }
            Match(scrutinee, arms) => {
                let scrutinee = self.expr(scrutinee);
                let mut result = Mode::default();
                for arm in arms {
                    self.depth += 1;
                    self.pattern(&arm.pattern, &scrutinee);
                    if let Some(g) = &arm.guard {
                        self.expr(g);
                    }
                    let body = self.expr(&arm.body);
                    self.depth -= 1;
                    result = result.join(body);
                }
                result
            }
            Try(inner) => {
                let mode = self.expr(inner);
                let error_borrows = match self.ty(inner.span) {
                    Some(Ty::Result(_, error)) => self.may_borrow(error, &mut HashSet::new()),
                    _ => false,
                };
                if error_borrows && mode.0.is_some() {
                    let to = match self.frames.last() {
                        Some(_) => "this closure".to_owned(),
                        None => format!("'{}'", self.shown),
                    };
                    let message = format!(
                        "the error of `?` holds {} and would be returned from {to}",
                        mode.subject()
                    );
                    self.error(e.span, message);
                }
                mode.derived()
            }
        };
        self.typed(e.span, mode)
    }

    /// A closure borrows every local it captures. The parameters of a
    /// callback that a builtin method passes values of a local receiver
    /// borrow from that receiver.
    fn closure(&mut self, e: &Expr, c: &Closure, items: Option<&Mode>) -> Mode {
        self.depth += 1;
        self.frames.push(Frame { depth: self.depth });
        for (name, _) in &c.params {
            match items {
                Some(mode) => self.bind(name, mode.clone().derived()),
                None => {
                    self.depths.insert(name.span, self.depth);
                    self.modes.remove(&name.span);
                }
            }
        }
        let captured = self.captured(e);
        let result = self.body(&c.body);
        self.returned(c.body.span, result.clone());
        self.frames.pop();
        self.depth -= 1;
        let result = match result.region() {
            Some(region) if region <= self.depth => result,
            _ => Mode::default(),
        };
        captured.join(result).derived()
    }

    /// The local bindings a closure captures, joined.
    fn captured(&self, closure: &Expr) -> Mode {
        let depth = self.depth;
        let mut found = Mode::default();
        closure.any(&mut |e| {
            if let ExprKind::Var(name) = &e.kind
                && let Some(decl) = self.cx.definitions.get(&name.span)
                && self.depths.get(decl).is_some_and(|&d| d < depth)
                && let Some(mode) = self.modes.get(decl)
            {
                found = std::mem::take(&mut found).join(mode.clone());
            }
            false
        });
        found
    }

    fn call(&mut self, e: &Expr, name: &Name, args: &[Expr]) -> Mode {
        let decl = self.cx.definitions.get(&name.span).copied();
        if let Some(decl) = decl
            && let Some(callee) = self.cx.callees.get(&decl)
        {
            self.arguments(callee, 0, args);
            return Mode::default();
        }
        if let Some(decl) = decl
            && self.cx.operations.contains(&decl)
        {
            for arg in args {
                let mode = self.expr(arg);
                self.handed(&mode, arg.span, || {
                    format!(
                        "effect operation '{}', whose handler may keep it",
                        display_name(&name.text)
                    )
                });
            }
            return Mode::default();
        }
        if let Some(decl) = decl {
            // A function value bound to a name.
            let callee = self.modes.get(&decl).cloned().unwrap_or_default();
            for arg in args {
                let mode = self.expr(arg);
                self.handed(&mode, arg.span, || {
                    format!(
                        "the function value '{}', which cannot promise to keep it local",
                        name.text
                    )
                });
            }
            return callee.derived();
        }
        // A builtin function or a constructor keeps nothing beyond its
        // result.
        let _ = e;
        self.exprs(args).derived()
    }

    /// The arguments of a source function: a local argument needs a local
    /// parameter.
    fn arguments(&mut self, callee: &Callee, first: usize, args: &[Expr]) {
        for (i, arg) in args.iter().enumerate() {
            let mode = self.expr(arg);
            let p = first + i;
            if mode.0.is_none() || callee.local.contains(&p) {
                continue;
            }
            let param = callee.params.get(p).cloned().unwrap_or_default();
            let shown = callee.shown.clone();
            self.handed(&mode, arg.span, || {
                format!(
                    "parameter '{param}' of '{shown}', which is not local; declare it `local {param}`"
                )
            });
        }
    }

    fn method(&mut self, e: &Expr, base: &Expr, name: &Name, args: &[Expr]) -> Mode {
        let receiver = self.ty(base.span).cloned();
        let decl = self.cx.definitions.get(&name.span).copied();
        // A source method, or a trait method through a bound or a trait
        // object, binds the receiver to `self`.
        let callee = decl.and_then(|d| self.cx.callees.get(&d)).or_else(|| {
            if !matches!(receiver, Some(Ty::Param(_) | Ty::Dyn(..))) {
                return None;
            }
            let chosen = self
                .cx
                .source_calls
                .get(&(std::ptr::from_ref(e) as usize))
                .and_then(Option::as_ref);
            let spans = self.cx.trait_methods.get(name.text.as_str())?;
            spans
                .iter()
                .filter_map(|s| self.cx.callees.get(s))
                .find(|c| {
                    chosen.is_none_or(|t| c.shown.starts_with(&format!("{}.", display_name(t))))
                })
        });
        if let Some(callee) = callee {
            if receiver.is_some() && callee.has_self() {
                let mode = self.expr(base);
                if mode.0.is_some() && !callee.local.contains(&0) {
                    let shown = callee.shown.clone();
                    self.handed(&mode, base.span, || {
                        format!("'self' of '{shown}', which is not local; declare it `local self`")
                    });
                }
                self.arguments(callee, 1, args);
            } else {
                if receiver.is_some() {
                    self.expr(base);
                }
                self.arguments(callee, 0, args);
            }
            return Mode::default();
        }
        if matches!(receiver, Some(Ty::Param(_) | Ty::Dyn(..))) {
            // A bound method this analysis cannot resolve.
            let mode = self.expr(base).join(self.exprs(args));
            self.handed(&mode, e.span, || {
                format!("'{}', which is not known to keep it local", name.text)
            });
            return Mode::default();
        }
        // A function stored in a record field.
        if let Some(Ty::Named(record, _)) = &receiver
            && self
                .cx
                .globals
                .records
                .get(record)
                .is_some_and(|fields| fields.contains_key(&name.text))
        {
            let callee = self.expr(base);
            for arg in args {
                let mode = self.expr(arg);
                self.handed(&mode, arg.span, || {
                    format!(
                        "the function in field '{}', which cannot promise to keep it local",
                        name.text
                    )
                });
            }
            return callee.derived();
        }
        let base_mode = match receiver {
            Some(_) => self.expr(base),
            None => Mode::default(),
        };
        // A shared cell or a handle outlives the scope that uses it.
        if let Some(t @ (Ty::Shared(..) | Ty::Resource(_))) = &receiver {
            let shown = t.to_string();
            for arg in args {
                let mode = self.expr(arg);
                self.handed(&mode, arg.span, || {
                    format!("'{}' of a {shown}, which may keep it", name.text)
                });
            }
            return base_mode.derived();
        }
        // A builtin method: its result can hold its receiver and arguments.
        // Callback literals see the receiver's items as borrowed values.
        let mut mode = base_mode.clone();
        for arg in args {
            let arg_mode = match &arg.kind {
                ExprKind::Closure(c) if base_mode.0.is_some() => {
                    self.closure(arg, c, Some(&base_mode))
                }
                _ => {
                    let arg_mode = self.expr(arg);
                    if base_mode.0.is_some()
                        && let Some(Ty::Function(params, ..)) = self.ty(arg.span)
                        && params
                            .iter()
                            .any(|p| self.may_borrow(p, &mut HashSet::new()))
                    {
                        let mode = base_mode.clone();
                        self.handed(&mode, arg.span, || {
                            format!(
                                "the function value given to '{}', which cannot promise to keep it local",
                                name.text
                            )
                        });
                    }
                    arg_mode
                }
            };
            mode = mode.join(arg_mode);
        }
        mode.derived()
    }
}
