//! Specification-only functions (ADR 0074). A ghost fn is pure, closed over
//! other ghost fns and never executed: every clause that calls one is
//! skipped at run time, like a quantifier (ADR 0073).
use super::*;

/// Ghost declarations referenced by `e`, resolved through the checker's
/// definition map so that a local binding with the same name never counts.
fn references(
    e: &Expr,
    ghosts: &HashSet<Span>,
    definitions: &HashMap<Span, Span, SpanState>,
) -> bool {
    e.any(&mut |node| match &node.kind {
        ExprKind::Call(name, _) => definitions
            .get(&name.span)
            .is_some_and(|decl| ghosts.contains(decl)),
        ExprKind::Var(name) => definitions
            .get(&name.span)
            .is_some_and(|decl| ghosts.contains(decl)),
        _ => false,
    })
}

fn declarations(program: &Program) -> HashSet<Span> {
    program
        .functions
        .iter()
        .filter(|f| f.ghost)
        .map(|f| f.name.span)
        .collect()
}

/// Functions and methods that run: neither ghost fns nor lemmas.
fn runtime(program: &Program) -> impl Iterator<Item = &Function> {
    program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        .filter(|f| !f.ghost)
}

/// Spans of runtime clauses (`requires`, `ensures`, loop `invariant` and
/// `assert`) that call a ghost fn, and of runtime measures that are enum
/// values (ADR 0089). Execution and code generation skip them.
pub(super) fn clauses(
    program: &Program,
    definitions: &HashMap<Span, Span, SpanState>,
    types: &HashMap<Span, Ty, SpanState>,
    enums: &HashMap<String, Vec<String>>,
) -> HashSet<Span> {
    let mut erased = HashSet::new();
    // A structural measure counts constructors. Only `shiki prove` checks
    // that it decreases; run time cannot compare it in constant time.
    for f in runtime(program) {
        if let Some(m) = &f.decreases
            && matches!(types.get(&m.span), Some(Ty::Named(name, _)) if enums.contains_key(name))
        {
            erased.insert(m.span);
        }
    }
    let ghosts = declarations(program);
    if ghosts.is_empty() {
        return erased;
    }
    let mut keep = |e: &Expr| {
        if references(e, &ghosts, definitions) {
            erased.insert(e.span);
        }
    };
    for f in runtime(program) {
        for clause in f.requires.iter().chain(&f.ensures) {
            keep(clause);
        }
        f.body.any(&mut |node| {
            match &node.kind {
                ExprKind::Block(stmts, _) => {
                    for stmt in stmts {
                        if let Statement::Assert(e) = stmt {
                            keep(e);
                        }
                    }
                }
                ExprKind::While(_, spec, _) | ExprKind::For(_, _, spec, _) => {
                    for inv in &spec.invariants {
                        keep(inv);
                    }
                }
                _ => {}
            }
            false
        });
    }
    erased
}

/// Spans of lemma calls in runtime bodies (ADR 0089). Each is a proof step
/// that execution and code generation replace by Unit.
pub(super) fn lemma_calls(
    program: &Program,
    definitions: &HashMap<Span, Span, SpanState>,
) -> HashSet<Span> {
    let lemmas: HashSet<Span> = program
        .functions
        .iter()
        .filter(|f| f.lemma)
        .map(|f| f.name.span)
        .collect();
    let mut calls = HashSet::new();
    if lemmas.is_empty() {
        return calls;
    }
    for f in runtime(program) {
        f.body.any(&mut |node| {
            if let ExprKind::Call(name, _) = &node.kind
                && definitions
                    .get(&name.span)
                    .is_some_and(|decl| lemmas.contains(decl))
            {
                calls.insert(node.span);
            }
            false
        });
    }
    calls
}

/// A ghost fn on a call cycle must declare a measure, so that its SMT
/// definition denotes a total function on its precondition.
pub(super) fn recursion(
    program: &Program,
    definitions: &HashMap<Span, Span, SpanState>,
) -> Fallible<()> {
    let ghosts: Vec<&Function> = program.functions.iter().filter(|f| f.ghost).collect();
    if ghosts.is_empty() {
        return Ok(());
    }
    let index: HashMap<Span, usize> = ghosts
        .iter()
        .enumerate()
        .map(|(i, f)| (f.name.span, i))
        .collect();
    let edges: Vec<HashSet<usize>> = ghosts
        .iter()
        .map(|f| {
            let mut targets = HashSet::new();
            for e in f
                .requires
                .iter()
                .chain(&f.ensures)
                .chain(&f.decreases)
                .chain([&f.body])
            {
                e.any(&mut |node| {
                    let name = match &node.kind {
                        ExprKind::Call(callee, _) => &callee.name,
                        ExprKind::Var(name) => name,
                        _ => return false,
                    };
                    if let Some(&target) = definitions.get(&name.span).and_then(|d| index.get(d)) {
                        targets.insert(target);
                    }
                    false
                });
            }
            targets
        })
        .collect();
    for (start, f) in ghosts.iter().enumerate() {
        if f.decreases.is_some() {
            continue;
        }
        let mut seen = HashSet::new();
        let mut todo: Vec<usize> = edges[start].iter().copied().collect();
        while let Some(next) = todo.pop() {
            if next == start {
                return Err(Diagnostic::new(
                    "SHK-T005",
                    f.name.span,
                    format!(
                        "recursive {} '{}' requires decreases",
                        if f.lemma { "lemma" } else { "ghost function" },
                        display_name(&f.name.text)
                    ),
                ));
            }
            if seen.insert(next) {
                todo.extend(edges[next].iter().copied());
            }
        }
    }
    Ok(())
}

/// The first construct of `e` that would assign, transfer control or
/// suspend if it ran. An assert that calls a ghost fn is skipped at run
/// time, so it may contain none of them.
pub(super) fn impure(e: &Expr) -> Option<(Span, &'static str)> {
    let mut found = None;
    e.any(&mut |node| {
        found = match &node.kind {
            ExprKind::Block(stmts, _) => stmts.iter().find_map(|s| match s {
                Statement::Assign(name, ..) => Some((name.span, "assign")),
                _ => None,
            }),
            ExprKind::Return(_) => Some((node.span, "return")),
            ExprKind::Break(..) | ExprKind::Continue(_) => Some((node.span, "break or continue")),
            ExprKind::Try(_) => Some((node.span, "use '?'")),
            ExprKind::Unary(op, _)
                if matches!(op.as_str(), "await" | "defer" | "errdefer" | "yield") =>
            {
                Some((node.span, "await, defer or yield"))
            }
            _ => None,
        };
        found.is_some()
    });
    found
}

impl Checker<'_> {
    /// Whether assert clause `e` calls a ghost fn, resolved like `call`: a
    /// local binding or an effect operation with the same name shadows it.
    /// Execution skips such an assert, so it is checked as a specification:
    /// it cannot assign, transfer control or perform an effect, and skipping
    /// it never drops a change of state.
    pub(super) fn ghost_assert(&self, e: &Expr) -> Fallible<bool> {
        let ghost = e.any(&mut |node| match &node.kind {
            ExprKind::Call(callee, _) => {
                let name = &callee.name.text;
                self.globals
                    .functions
                    .get(name)
                    .is_some_and(|sig| sig.function.ghost)
                    && !self.locals.iter().any(|(local, ..)| local == name)
                    && !self.globals.operations.contains_key(name)
            }
            _ => false,
        });
        if ghost && let Some((span, what)) = impure(e) {
            return Err(Diagnostic::new(
                "SHK-T005",
                span,
                format!(
                    "an assert that calls a ghost function is skipped at run time, so it cannot {what}"
                ),
            ));
        }
        Ok(ghost)
    }

    /// A user function named at a call or as a value. Ghost fns are callable
    /// only from specifications; ghost fns call only ghost fns. A lemma is a
    /// proof step in the body of a runtime function or of a lemma (ADR 0089).
    pub(super) fn ghost_reference(&self, name: &Name, f: &Function, value: bool) -> Fallible<()> {
        let shown = display_name(&name.text);
        if f.lemma {
            if value {
                return Err(Diagnostic::new(
                    "SHK-T005",
                    name.span,
                    format!("lemma '{shown}' can only be called, not used as a value"),
                ));
            }
            let runtime = !self.ghost
                && !self.contract
                && !self.asserting
                && !self.measure
                && !self.record_invariant
                && !self.in_spec_closure;
            let proof_step = self.proof && !self.asserting && !self.in_spec_closure;
            if !(proof_step || runtime) {
                return Err(Diagnostic::new(
                    "SHK-T005",
                    name.span,
                    format!(
                        "lemma '{shown}' can only be called in the body of a function or of another lemma, not in specifications or ghost functions"
                    ),
                ));
            }
            return Ok(());
        }
        if f.ghost
            && (value
                || !(self.ghost
                    || (self.contract || self.asserting)
                        && !self.record_invariant
                        && !self.measure))
        {
            let reason = if value {
                format!("ghost function '{shown}' can only be called, not used as a value")
            } else {
                format!(
                    "ghost function '{shown}' can only be used in specifications: requires, ensures, loop invariants, assert and other ghost functions"
                )
            };
            return Err(Diagnostic::new("SHK-T005", name.span, reason));
        }
        if self.ghost && !f.ghost {
            return Err(Diagnostic::new(
                "SHK-T005",
                name.span,
                format!("ghost functions can only call ghost functions, not '{shown}'"),
            ));
        }
        Ok(())
    }

    /// The arguments of a lemma call. In a runtime body the call is skipped
    /// at run time, so they are specifications like a ghost `assert`: they
    /// cannot assign, transfer control or perform an effect (ADR 0089).
    pub(super) fn lemma_arguments(&mut self, name: &Name, ty: Ty, args: &[Expr]) -> Fallible<Ty> {
        if self.proof {
            return self.apply_declared(name, ty, args);
        }
        if let Some((span, what)) = args.iter().find_map(impure) {
            return Err(Diagnostic::new(
                "SHK-T005",
                span,
                format!("a lemma call is skipped at run time, so its arguments cannot {what}"),
            ));
        }
        let contract = std::mem::replace(&mut self.contract, true);
        let result = self.apply_declared(name, ty, args).map_err(|mut d| {
            if d.code == "SHK-E001" {
                d.message = format!(
                    "a lemma call is skipped at run time, so its arguments cannot perform effects: {}",
                    d.message
                );
            }
            d
        });
        self.contract = contract;
        result
    }
}
