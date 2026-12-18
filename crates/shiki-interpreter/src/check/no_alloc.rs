//! Allocation-free functions (ADR 0106). A `@no_alloc` function, and every
//! function it can call, may evaluate only operations that never create
//! heap storage: scalar arithmetic, reads of existing values, control flow
//! and calls of functions that satisfy the same rule. The analysis runs on
//! the checked AST after type inference, so `shiki check`, `shiki run` and
//! `shiki build` all reject the same programs.
//!
//! Callees without the attribute are inferred: a function allocates if its
//! own body contains an allocating operation or it calls a function that
//! allocates. Recursion takes the greatest fixed point: a cycle of
//! functions none of which allocates locally does not allocate.
use super::*;

/// Scalar values live in registers or on the stack in every backend. A
/// physical quantity is one F64 with a compile-time unit (ADR 0206).
fn scalar(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Int
            | Ty::F64
            | Ty::Bool
            | Ty::Char
            | Ty::Unit
            | Ty::Never
            | Ty::Fixed(_)
            | Ty::Narrow(_)
            | Ty::Numeric(Numeric::Quantity(_))
    )
}

/// Builtin methods that only read an existing collection or wrapper.
const READS: &[&str] = &[
    "len", "is_empty", "is_some", "is_none", "is_ok", "is_err", "byte_len",
];

/// Zero-copy views (ADR 0252): making, narrowing or trimming a view shares
/// the storage it reads, and these searches return a scalar.
fn view_method(receiver: &Ty, method: &str) -> bool {
    match receiver {
        Ty::Array(_) => matches!(method, "as_slice" | "view"),
        Ty::String => matches!(method, "as_view" | "view"),
        Ty::Slice(_) => matches!(
            method,
            "as_slice" | "view" | "contains" | "starts_with" | "ends_with"
        ),
        Ty::StrView => matches!(
            method,
            "as_view"
                | "view"
                | "trim"
                | "trim_start"
                | "trim_end"
                | "contains"
                | "starts_with"
                | "ends_with"
        ),
        _ => false,
    }
}

/// A reason that an operation allocates, located at its span.
type Site = (Span, String);

struct Unit<'a> {
    function: &'a Function,
    /// `Matrix.rows` for a method, the plain name otherwise.
    shown: String,
    /// The trait an impl method implements, if any.
    interface: Option<&'a str>,
}

struct Context<'a> {
    units: Vec<Unit<'a>>,
    fn_by_span: HashMap<Span, usize>,
    method_by_span: HashMap<Span, usize>,
    traits: HashMap<&'a str, &'a Trait>,
    operations: HashSet<Span>,
    globals: &'a Globals<'a>,
    types: &'a HashMap<Span, Ty, SpanState>,
    definitions: &'a HashMap<Span, Span, SpanState>,
    captures: &'a HashMap<Span, HashSet<String>>,
    dyn_coercions: &'a HashMap<Span, (Ty, Ty)>,
    /// Standard-trait elaborations (ADR 0104), by source expression address.
    rewrites: &'a HashMap<usize, Expr>,
    /// The rewrites that only rename a call of a source method, with the
    /// trait the checker chose for a type-parameter receiver.
    source_calls: &'a HashMap<usize, Option<String>>,
}

/// What one body does: its first allocating operation, in source order,
/// and otherwise every call of another source function.
#[derive(Default)]
struct Facts {
    local: Option<Site>,
    calls: Vec<(Span, usize)>,
}

/// Diagnostics for every `@no_alloc` function or trait method that the
/// program breaks, sorted by position. Empty when nothing is annotated.
#[allow(clippy::too_many_arguments)]
pub(super) fn check(
    program: &Program,
    globals: &Globals<'_>,
    types: &HashMap<Span, Ty, SpanState>,
    definitions: &HashMap<Span, Span, SpanState>,
    captures: &HashMap<Span, HashSet<String>>,
    dyn_coercions: &HashMap<Span, (Ty, Ty)>,
    rewrites: &HashMap<usize, Expr>,
    source_calls: &HashMap<usize, Option<String>>,
) -> Vec<Diagnostic> {
    let annotated_trait = program
        .traits
        .iter()
        .any(|t| t.methods.iter().any(|m| m.no_alloc));
    let annotated = program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        .any(|f| f.no_alloc);
    if !annotated && !annotated_trait {
        return vec![];
    }
    let mut units = vec![];
    let mut fn_by_span = HashMap::new();
    let mut method_by_span = HashMap::new();
    for f in &program.functions {
        if !globals.functions.contains_key(&f.name.text) {
            continue;
        }
        let idx = units.len();
        fn_by_span.insert(f.name.span, idx);
        units.push(Unit {
            function: f,
            shown: display_name(&f.name.text),
            interface: None,
        });
    }
    for i in &program.impls {
        for m in &i.methods {
            // A trait method qualified by its trait (ADR 0160) is checked
            // like any other method; standard-trait hooks are not.
            let qualified = globals
                .hooks
                .get(&(std::ptr::from_ref(m) as usize))
                .is_some_and(|h| h.receiver && !h.name.starts_with('@'));
            if !qualified
                && globals
                    .methods
                    .get(&i.target.text)
                    .and_then(|methods| methods.get(&m.name.text))
                    .is_none()
            {
                continue;
            }
            let idx = units.len();
            method_by_span.insert(m.name.span, idx);
            units.push(Unit {
                function: m,
                shown: format!("{}.{}", display_name(&i.target.text), m.name.text),
                interface: i.interface.as_ref().map(|n| n.text.as_str()),
            });
        }
    }
    for t in &program.traits {
        for d in &t.defaults {
            let idx = units.len();
            method_by_span.insert(d.name.span, idx);
            units.push(Unit {
                function: d,
                shown: format!("{}.{}", display_name(&t.name.text), d.name.text),
                interface: None,
            });
        }
    }
    let cx = Context {
        fn_by_span,
        method_by_span,
        units,
        traits: program
            .traits
            .iter()
            .map(|t| (t.name.text.as_str(), t))
            .collect(),
        operations: globals.operations.values().map(|(s, _)| *s).collect(),
        globals,
        types,
        definitions,
        captures,
        dyn_coercions,
        rewrites,
        source_calls,
    };
    let mut errors = vec![];
    // An implementation of a `@no_alloc` trait method carries the attribute,
    // so a call through a bound or a trait object can rely on it.
    let mut roots = vec![];
    for (i, unit) in cx.units.iter().enumerate() {
        let f = unit.function;
        if let Some(interface) = unit.interface
            && let Some(required) = cx.trait_method(interface, &f.name.text)
            && required.no_alloc
            && !f.no_alloc
        {
            errors.push(Diagnostic::new(
                "SHK-T014",
                f.name.span,
                format!(
                    "method '{}' implements @no_alloc trait method '{}.{}', so it must be marked @no_alloc",
                    unit.shown,
                    display_name(interface),
                    f.name.text
                ),
            ));
        }
        if f.no_alloc {
            roots.push(i);
        }
    }
    // Analyze only the functions reachable from an annotated one.
    let mut facts: HashMap<usize, Facts> = HashMap::new();
    let mut todo = roots.clone();
    while let Some(i) = todo.pop() {
        if facts.contains_key(&i) {
            continue;
        }
        let found = cx.facts(i);
        todo.extend(found.calls.iter().map(|&(_, j)| j));
        facts.insert(i, found);
    }
    // Propagate allocation backwards along calls until nothing changes.
    // Each allocating function keeps the reason and the chain of callees
    // that leads to it.
    let mut allocating: HashMap<usize, (String, Vec<usize>)> = facts
        .iter()
        .filter_map(|(&i, f)| f.local.as_ref().map(|(_, why)| (i, (why.clone(), vec![i]))))
        .collect();
    let mut order: Vec<usize> = facts.keys().copied().collect();
    order.sort_unstable();
    loop {
        let mut changed = false;
        for &i in &order {
            if allocating.contains_key(&i) {
                continue;
            }
            if let Some((why, chain)) = facts[&i].calls.iter().find_map(|(_, j)| allocating.get(j))
            {
                let mut chain = chain.clone();
                chain.insert(0, i);
                let why = why.clone();
                allocating.insert(i, (why, chain));
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for &i in &roots {
        let unit = &cx.units[i];
        let found = &facts[&i];
        let first_call = found.calls.iter().find(|(_, j)| allocating.contains_key(j));
        let emit_local = match (&found.local, first_call) {
            (Some((local_span, _)), Some((call_span, _))) => local_span <= call_span,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if emit_local && let Some((span, why)) = &found.local {
            errors.push(Diagnostic::new(
                "SHK-T014",
                *span,
                format!("@no_alloc function '{}' may allocate: {why}", unit.shown),
            ));
            continue;
        }
        let Some(&(span, callee)) = first_call else {
            continue;
        };
        let (why, chain) = &allocating[&callee];
        let via = if chain.len() > 1 {
            let names: Vec<String> = chain
                .iter()
                .map(|&k| format!("'{}'", cx.units[k].shown))
                .collect();
            format!(" (through {})", names.join(" -> "))
        } else {
            String::new()
        };
        errors.push(Diagnostic::new(
            "SHK-T014",
            span,
            format!(
                "@no_alloc function '{}' calls '{}', which may allocate{via}: {why}",
                unit.shown, cx.units[callee].shown
            ),
        ));
    }
    errors.sort_by_key(|d| d.span);
    errors
}

impl<'a> Context<'a> {
    fn trait_method(&self, interface: &str, method: &str) -> Option<&'a Prototype> {
        let mut stack = vec![interface];
        let mut seen = HashSet::new();
        while let Some(name) = stack.pop() {
            if !seen.insert(name) {
                continue;
            }
            let Some(t) = self.traits.get(name) else {
                continue;
            };
            if let Some(m) = t.methods.iter().find(|m| m.name.text == method) {
                return Some(m);
            }
            for parent in &t.supertraits {
                stack.push(parent.text.as_str());
            }
        }
        None
    }

    fn facts(&self, i: usize) -> Facts {
        let unit = &self.units[i];
        let f = unit.function;
        let mut walk = Walk {
            cx: self,
            unit,
            facts: Facts::default(),
        };
        if f.extern_c {
            walk.fail(
                f.name.span,
                "a foreign C function cannot be verified".into(),
            );
        } else if f.asynchronous {
            walk.fail(f.name.span, "an async function allocates its task".into());
        } else if f.generator {
            walk.fail(
                f.name.span,
                "a generator allocates its suspended state".into(),
            );
        } else if f.ghost {
            // Never executed (ADR 0074).
            return walk.facts;
        }
        for clause in f.requires.iter().chain(&f.ensures).chain(&f.decreases) {
            walk.clause(clause);
        }
        walk.expr(&f.body);
        walk.facts
    }
}

struct Walk<'c, 'a> {
    cx: &'c Context<'a>,
    unit: &'c Unit<'a>,
    facts: Facts,
}

impl Walk<'_, '_> {
    fn fail(&mut self, span: Span, why: String) {
        if self.facts.local.is_none() {
            self.facts.local = Some((span, why));
        }
    }

    fn done(&self) -> bool {
        self.facts.local.is_some()
    }

    fn ty(&self, span: Span) -> Option<&Ty> {
        self.cx.types.get(&span)
    }

    fn is_scalar(&self, span: Span) -> bool {
        self.ty(span).is_some_and(scalar)
    }

    fn shown(&self, span: Span) -> String {
        self.ty(span)
            .map_or_else(|| "value".into(), ToString::to_string)
    }

    /// A runtime contract, measure, invariant or assert. Clauses that call
    /// a ghost fn and structural measures are skipped at run time.
    fn clause(&mut self, e: &Expr) {
        if !self.cx.globals.ghost_clause(e) {
            self.expr(e);
        }
    }

    fn pattern(&mut self, pat: &Pattern) {
        if self.done() {
            return;
        }
        match &pat.kind {
            PatKind::Wild | PatKind::Bind(_) | PatKind::Lit(_) | PatKind::Range(..) => {}
            PatKind::Variant(_, fields) => fields.iter().for_each(|p| self.pattern(p)),
            PatKind::Struct(_, fields, _) => fields.iter().for_each(|(_, p)| self.pattern(p)),
            PatKind::Or(alts) => alts.iter().for_each(|p| self.pattern(p)),
            PatKind::At(_, inner) => self.pattern(inner),
            PatKind::StrPrefix(_, rest) => {
                if !matches!(rest.kind, PatKind::Wild) {
                    self.fail(
                        rest.span,
                        "binding a string prefix rest pattern allocates a new String".into(),
                    );
                    return;
                }
                self.pattern(rest);
            }
            PatKind::Slice(before, rest, after) => {
                before.iter().for_each(|p| self.pattern(p));
                if let Some(r) = rest
                    && !matches!(r.kind, PatKind::Wild)
                {
                    self.fail(
                        r.span,
                        "binding a slice rest pattern allocates a new Array".into(),
                    );
                    return;
                }
                after.iter().for_each(|p| self.pattern(p));
            }
        }
    }

    fn statements(&mut self, stmts: &[Statement]) {
        for stmt in stmts {
            if self.done() {
                return;
            }
            match stmt {
                Statement::Bind(pattern, _, value) => {
                    self.expr(value);
                    self.pattern(pattern);
                }
                Statement::Discard(value) => self.expr(value),
                Statement::Let { value, .. } => self.expr(value),
                Statement::Assign(name, path, op, value) => {
                    if let Some(place) = path.first() {
                        let what = match place {
                            Place::Index(_) => "an element",
                            Place::Field(_) => "a field",
                        };
                        self.fail(
                            name.span,
                            format!(
                                "writing {what} of '{}' copies the value first if it is shared (copy-on-write)",
                                name.text
                            ),
                        );
                        return;
                    }
                    if op != "="
                        && (!self.is_scalar(value.span)
                            || self.ty(name.span).is_some_and(|t| !scalar(t)))
                    {
                        let ty = if self.ty(name.span).is_some_and(|t| !scalar(t)) {
                            self.shown(name.span)
                        } else {
                            self.shown(value.span)
                        };
                        self.fail(value.span, format!("'{op}' on {ty} builds a new {ty}"));
                        return;
                    }
                    self.expr(value);
                }
                Statement::Assert(e) => self.clause(e),
            }
        }
    }

    fn spec(&mut self, spec: &LoopSpec) {
        for clause in spec.invariants.iter().chain(&spec.decreases) {
            self.clause(clause);
        }
    }

    fn expr(&mut self, e: &Expr) {
        if self.done() {
            return;
        }
        use ExprKind::*;
        // A standard-trait use (ADR 0104) runs a user hook such as `cmp` or
        // `add` that the analysis cannot follow from the elaborated call.
        // A struct literal with defaults (ADR 0111) is rejected below.
        let site = std::ptr::from_ref(e) as usize;
        if !matches!(e.kind, DefaultStruct(..))
            && self.cx.rewrites.contains_key(&site)
            && !self.cx.source_calls.contains_key(&site)
        {
            self.fail(
                e.span,
                "a standard-trait operation calls a user implementation that is not known to be allocation-free".into(),
            );
            return;
        }
        match &e.kind {
            Break(_, value) => {
                if let Some(v) = value {
                    self.expr(v);
                }
            }
            Return(value) => {
                if let Some(v) = value {
                    self.expr(v);
                }
            }
            Continue(_) | Quantifier(..) => {}
            Lit(Literal::String(_)) => {
                self.fail(e.span, "a string literal allocates a new String".into());
            }
            Lit(_) => {}
            Construct(_, inner, _) => {
                if self.is_scalar(e.span) {
                    self.expr(inner);
                } else {
                    let ty = self.shown(e.span);
                    self.fail(e.span, format!("constructing a {ty} value allocates"));
                }
            }
            Var(name) => self.var(e, name),
            Call(callee, args) => {
                // A lemma call is a proof step, erased at run time (ADR 0089).
                if self.cx.globals.erased_call(e) {
                    return;
                }
                self.call(e, &callee.name, args);
            }
            Apply(..) => self.fail(
                e.span,
                "calling a function value is an indirect call whose target cannot be verified"
                    .into(),
            ),
            Closure(_) => {
                let mut captured: Vec<&str> = self
                    .cx
                    .captures
                    .get(&e.span)
                    .into_iter()
                    .flatten()
                    .map(String::as_str)
                    .collect();
                captured.sort_unstable();
                let why = if captured.is_empty() {
                    "creating a closure allocates its environment".into()
                } else {
                    format!(
                        "creating a closure allocates its environment, capturing {}",
                        captured
                            .iter()
                            .map(|c| format!("'{c}'"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                self.fail(e.span, why);
            }
            Array(_) => self.fail(e.span, "an array literal allocates a new Array".into()),
            Index(base, index) => {
                if matches!(
                    self.ty(base.span),
                    Some(Ty::Array(_) | Ty::Sized(..) | Ty::Slice(_) | Ty::StrView)
                ) {
                    self.expr(base);
                    self.expr(index);
                } else {
                    let ty = self.shown(base.span);
                    self.fail(
                        e.span,
                        format!("indexing {ty} is not known to be allocation-free; only Array, Vector, Slice or StrView elements can be read"),
                    );
                }
            }
            Method(base, name, args) => self.method(e, base, name, args),
            Struct(callee, _)
            | Validated(callee, _)
            | DefaultStruct(callee, _)
            | Update(callee, ..) => self.fail(
                e.span,
                format!(
                    "constructing the record '{}' allocates",
                    display_name(&callee.name.text)
                ),
            ),
            Field(base, _) => self.expr(base),
            Unary(op, operand) => match op.as_str() {
                "await" => self.fail(e.span, "await suspends into an allocated task".into()),
                "defer" | "errdefer" => {
                    self.fail(e.span, format!("{op} allocates its cleanup closure"))
                }
                "yield" => self.fail(e.span, "yield suspends a generator".into()),
                _ if self.is_scalar(e.span) && self.is_scalar(operand.span) => self.expr(operand),
                _ => {
                    let ty = self.shown(e.span);
                    self.fail(e.span, format!("'{op}' builds a new {ty}"));
                }
            },
            Binary(op, a, b) => self.binary(e, op, a, b),
            Block(stmts, tail) => {
                self.statements(stmts);
                if let Some(t) = tail {
                    self.expr(t);
                }
            }
            If(c, then, other) => {
                self.expr(c);
                self.expr(then);
                if let Some(o) = other {
                    self.expr(o);
                }
            }
            While(c, spec, body) => {
                self.spec(spec);
                self.expr(c);
                self.expr(body);
            }
            For(pattern, iterable, spec, body) => {
                self.spec(spec);
                match &iterable.kind {
                    Binary(op, lo, hi) if matches!(op.as_str(), "..<" | "..=") => {
                        self.expr(lo);
                        self.expr(hi);
                    }
                    _ if matches!(
                        self.ty(iterable.span),
                        Some(Ty::Array(_) | Ty::Sized(..) | Ty::Slice(_) | Ty::StrView)
                    ) =>
                    {
                        self.expr(iterable);
                    }
                    _ => {
                        let ty = self.shown(iterable.span);
                        self.fail(
                            iterable.span,
                            format!("iterating {ty} allocates an iterator; loop over a range, an Array or a view"),
                        );
                    }
                }
                self.pattern(pattern);
                self.expr(body);
            }
            Match(scrutinee, arms) => {
                self.expr(scrutinee);
                for arm in arms {
                    self.pattern(&arm.pattern);
                    if let Some(g) = &arm.guard {
                        self.expr(g);
                    }
                    self.expr(&arm.body);
                }
            }
            Try(inner) => self.expr(inner),
        }
        // Any concrete-to-`dyn Trait` coercion recorded during type checking
        // counts as boxing, even though Edition 2026 erases it (ADR 0080).
        if !self.done()
            && let Some((source, target)) = self.cx.dyn_coercions.get(&e.span)
        {
            self.fail(
                e.span,
                format!("converting {source} to the trait object {target} boxes the value"),
            );
        }
    }

    fn var(&mut self, e: &Expr, name: &Name) {
        let is_fn_ty = matches!(self.ty(e.span), Some(Ty::Function(..)));
        match self.cx.definitions.get(&name.span) {
            Some(decl) if is_fn_ty && self.cx.fn_by_span.contains_key(decl) => self.fail(
                e.span,
                format!(
                    "using function '{}' as a value allocates a function value",
                    display_name(&name.text)
                ),
            ),
            Some(decl) if is_fn_ty && self.cx.operations.contains(decl) => self.fail(
                e.span,
                format!(
                    "using effect operation '{}' as a value allocates a function value",
                    display_name(&name.text)
                ),
            ),
            // A parameter, local or effect handler binding.
            Some(_) => {}
            // A constant is a literal, a unit variant a constructed value.
            None if self.is_scalar(e.span) => {}
            None => {
                let ty = self.shown(e.span);
                self.fail(
                    e.span,
                    format!(
                        "constructing '{}' ({ty}) allocates",
                        display_name(&name.text)
                    ),
                );
            }
        }
    }

    fn call(&mut self, e: &Expr, name: &Name, args: &[Expr]) {
        let shown = display_name(&name.text);
        match self.cx.definitions.get(&name.span) {
            Some(decl) if let Some(&j) = self.cx.fn_by_span.get(decl) => {
                let callee = &self.cx.units[j];
                if callee.function.lemma || callee.function.ghost {
                    return;
                }
                self.facts.calls.push((name.span, j));
                for arg in args {
                    self.expr(arg);
                }
                return;
            }
            Some(decl) if self.cx.operations.contains(decl) => {
                self.fail(
                    name.span,
                    format!("effect operation '{shown}' runs a handler that cannot be verified"),
                );
                return;
            }
            Some(_) => {
                self.fail(
                    name.span,
                    format!("calling the function value '{shown}' is an indirect call whose target cannot be verified"),
                );
                return;
            }
            None => {}
        }
        let last = name.text.rsplit(['.', ':']).next().unwrap_or_default();
        let variant = matches!(last, "Some" | "None" | "Ok" | "Err")
            || self.cx.globals.variants.contains_key(&name.text);
        let why = if name.text == TUPLE {
            "constructing a tuple allocates".into()
        } else if variant {
            format!("constructing the enum variant '{shown}' allocates its payload")
        } else if last.starts_with(char::is_uppercase) {
            format!("constructing '{shown}' allocates")
        } else if matches!(name.text.as_str(), "print" | "println" | "eprintln") {
            format!("'{shown}' performs host I/O")
        } else if name.text == "format" {
            "format builds a new String".into()
        } else {
            match self.ty(e.span) {
                Some(Ty::String) => format!("'{shown}' builds a new String"),
                Some(Ty::Array(_)) => format!("'{shown}' builds a new Array"),
                _ => format!("the builtin '{shown}' is not known to be allocation-free"),
            }
        };
        self.fail(name.span, why);
    }

    fn method(&mut self, e: &Expr, base: &Expr, name: &Name, args: &[Expr]) {
        if let Some(decl) = self.cx.definitions.get(&name.span)
            && let Some(&j) = self.cx.method_by_span.get(decl)
        {
            // `A.get(p)` names the trait, which is no value (ADR 0160).
            if self.ty(base.span).is_some() {
                self.expr(base);
            }
            self.facts.calls.push((name.span, j));
            for arg in args {
                self.expr(arg);
            }
            return;
        }
        let receiver = self.ty(base.span).cloned();
        // The receiver runs first; a namespace such as `F64` has no type.
        if receiver.is_some() {
            self.expr(base);
            if self.done() {
                return;
            }
        }
        // The trait the checker chose among bounds that share the method
        // (ADR 0160), or of a trait-qualified call such as `A.get(x)`.
        let chosen = self
            .cx
            .source_calls
            .get(&(std::ptr::from_ref(e) as usize))
            .and_then(Option::as_ref);
        // `A.get(x)` with `x: T` dispatches on its first argument.
        let dispatch = match (&receiver, chosen, args.first()) {
            (None, Some(_), Some(first)) => self.ty(first.span).cloned(),
            _ => receiver.clone(),
        };
        let through = match &dispatch {
            Some(Ty::Param(param)) if let Some(t) = chosen => Some((
                format!("the type parameter {}", display_name(param)),
                self.cx.trait_method(t, &name.text).map(|m| (t, m)),
            )),
            Some(Ty::Param(param)) => {
                let found = self.unit.function.bounds.iter().find_map(|(p, t)| {
                    (p.text == *param)
                        .then(|| {
                            self.cx
                                .trait_method(&t.text, &name.text)
                                .map(|m| (&t.text, m))
                        })
                        .flatten()
                });
                Some((format!("the type parameter {}", display_name(param)), found))
            }
            // `A.get(x)` with `x: dyn B` runs `A.get`, whichever trait
            // the object names.
            Some(Ty::Dyn(interface, _)) => {
                let t = chosen.unwrap_or(interface);
                Some((
                    format!("the trait object dyn {}", display_name(interface)),
                    self.cx.trait_method(t, &name.text).map(|m| (t, m)),
                ))
            }
            _ => None,
        };
        if let Some((via, found)) = through {
            match found {
                Some((_, m)) if m.no_alloc => args.iter().for_each(|a| self.expr(a)),
                Some((interface, _)) => self.fail(
                    name.span,
                    format!(
                        "calling '{}' through {via} dispatches to an implementation chosen at run time; mark '{}.{}' @no_alloc in the trait",
                        name.text,
                        display_name(interface),
                        name.text
                    ),
                ),
                None => self.fail(
                    name.span,
                    format!(
                        "calling '{}' through {via} cannot be verified",
                        name.text
                    ),
                ),
            }
            return;
        }
        let result_scalar = self.is_scalar(e.span);
        let allowed = match &receiver {
            // Arithmetic and predicates on scalars (`x.abs()`, `n.to_f64()`).
            Some(t) if scalar(t) => result_scalar && args.iter().all(|a| self.is_scalar(a.span)),
            // A record field holding a function value.
            Some(Ty::Named(record, _))
                if self
                    .cx
                    .globals
                    .records
                    .get(record)
                    .is_some_and(|fields| fields.contains_key(&name.text)) =>
            {
                self.fail(
                    name.span,
                    format!("calling the function stored in field '{}' is an indirect call whose target cannot be verified", name.text),
                );
                return;
            }
            Some(_) if name.text == "unwrap_or" => {
                result_scalar && args.iter().all(|a| self.is_scalar(a.span))
            }
            Some(t) if view_method(t, &name.text) => true,
            Some(_) => READS.contains(&name.text.as_str()) && args.is_empty() && result_scalar,
            // A namespace such as `F64.max(a, b)`: pure scalar math only.
            None => {
                matches!(&base.kind, ExprKind::Var(ns) if matches!(ns.text.as_str(), "Int" | "F64" | "I64" | "Bool" | "Char"))
                    && result_scalar
                    && args.iter().all(|a| self.is_scalar(a.span))
            }
        };
        if allowed {
            args.iter().for_each(|a| self.expr(a));
            return;
        }
        let owner = receiver.map_or_else(
            || match &base.kind {
                ExprKind::Var(ns) => display_name(&ns.text),
                _ => "value".into(),
            },
            |t| t.to_string(),
        );
        let why = match self.ty(e.span) {
            Some(t @ (Ty::String | Ty::Array(_) | Ty::Map(..) | Ty::Set(_) | Ty::Iterator(_))) => {
                format!("'{owner}.{}' builds a new {t}", name.text)
            }
            Some(t @ (Ty::Option(_) | Ty::Result(..))) => format!(
                "'{owner}.{}' returns a new {t}, whose variant allocates",
                name.text
            ),
            _ => format!(
                "the builtin method '{owner}.{}' is not known to be allocation-free",
                name.text
            ),
        };
        self.fail(name.span, why);
    }

    fn binary(&mut self, e: &Expr, op: &str, a: &Expr, b: &Expr) {
        match op {
            "&&" | "||" | "==>" => {}
            "..<" | "..=" => {
                self.fail(
                    e.span,
                    "a range outside a for loop header allocates an iterator".into(),
                );
                return;
            }
            "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                // Views compare in place (ADR 0252).
                let plain = |s: Span| {
                    self.ty(s).is_some_and(|t| match t {
                        Ty::String | Ty::StrView => true,
                        Ty::Slice(item) => scalar(item),
                        t => scalar(t),
                    })
                };
                if !(plain(a.span) && plain(b.span)) {
                    let ty = self.shown(a.span);
                    self.fail(
                        e.span,
                        format!("comparing {ty} values is not known to be allocation-free"),
                    );
                    return;
                }
            }
            _ if self.is_scalar(e.span) && self.is_scalar(a.span) && self.is_scalar(b.span) => {}
            _ => {
                let why = if self.ty(e.span) == Some(&Ty::String) {
                    "string concatenation allocates a new String".into()
                } else {
                    let ty = self.shown(e.span);
                    format!("'{op}' builds a new {ty}")
                };
                self.fail(e.span, why);
                return;
            }
        }
        self.expr(a);
        self.expr(b);
    }
}
