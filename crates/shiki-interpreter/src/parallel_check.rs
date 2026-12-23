//! Additional post-inference checks for ADRs 0327 and 0359 on the frozen
//! frontend.
use crate::{Checked, Ty, parallel};
use shiki_syntax::{Diagnostic, Expr, ExprKind, Fallible, Function, Program, Span, Statement};

pub fn check(program: &Program) -> Fallible<Checked<'_>> {
    let checked = crate::check::check(program)?;
    if let Some(error) = checked.extra_errors().into_iter().next() {
        return Err(error);
    }
    Ok(checked)
}

pub fn diagnostics(program: &Program) -> Vec<Diagnostic> {
    match crate::check::check(program) {
        Ok(checked) => checked.extra_errors(),
        Err(_) => crate::check::diagnostics(program),
    }
}

// The frozen recovering checker discards its type table on any error.
// For --all, omit the failed statements in this diagnostic-only AST and
// infer independent calls again. Never issue diagnostics from an untyped
// receiver, or expose the recovered program for execution.
pub fn collect_diagnostics(mut program: Program) -> Vec<Diagnostic> {
    collect_in_place(&mut program)
}

// The frozen Program is not Clone. A failed normalization can reuse the
// same diagnostic-only program while its typing stubs are still installed.
pub(crate) fn collect_in_place(program: &mut Program) -> Vec<Diagnostic> {
    let mut errors = collect_errors(program);
    crate::method_checks::explain_map_loops(program, &mut errors);
    errors
}

fn collect_errors(program: &mut Program) -> Vec<Diagnostic> {
    let mut errors = match crate::check::check(program) {
        Ok(checked) => return checked.extra_errors(),
        Err(_) => crate::check::diagnostics(program),
    };
    let kernel = crate::ir::prelude::function("array_par_map");
    if errors.is_empty() || !program.functions.iter().any(|f| f.name.text == kernel) {
        return errors;
    }
    let failed = |span: Span| {
        errors.iter().any(|e| {
            e.span.file == span.file && e.span.start >= span.start && e.span.end <= span.end
        })
    };
    let mut skipped = false;
    for f in program
        .functions
        .iter_mut()
        .chain(program.impls.iter_mut().flat_map(|i| &mut i.methods))
        .chain(
            program
                .traits
                .iter_mut()
                .chain(&mut program.templates)
                .flat_map(|t| &mut t.defaults),
        )
    {
        if let ExprKind::Block(stmts, tail) = &mut f.body.kind {
            // A failed tail must still fit the declared result type. As in
            // the checker, a diverging expression fits every result type.
            if let Some(tail) = tail
                && failed(tail.span)
            {
                let name = shiki_syntax::Name {
                    text: "unreachable".into(),
                    span: tail.span,
                    public: false,
                };
                tail.kind = ExprKind::Call(name.into(), vec![]);
                skipped = true;
            }
            stmts.retain(|stmt| {
                let (start, end) = match stmt {
                    Statement::Assert(e) | Statement::Discard(e) => (e.span, e.span),
                    Statement::Bind(p, _, e) => (p.span, e.span),
                    Statement::Let { name, value, .. } | Statement::Assign(name, _, _, value) => {
                        (name.span, value.span)
                    }
                };
                let omit = failed(Span {
                    end: end.end,
                    ..start
                });
                skipped |= omit;
                !omit
            });
        }
    }
    if skipped && let Ok(checked) = crate::check::check(program) {
        errors.extend(checked.extra_errors());
        errors.sort_by_key(|d| d.span);
        errors.dedup_by_key(|d| (d.span, d.code));
    }
    errors
}

impl Checked<'_> {
    pub fn has_parallel_arrays(&self) -> bool {
        self.visit_parallel(|_, _| true)
    }

    fn parallel_error(&self, f: &Function, cb: &Expr) -> Option<Diagnostic> {
        let validate = |t: &Ty| {
            if self.globals.is_affine(t) {
                Some(Diagnostic::new(
                    "SHK-T013",
                    cb.span,
                    "parallel values must be reusable",
                ))
            } else if !self.globals.transfer(t, "Send", &f.bounds) {
                Some(Diagnostic::new(
                    "SHK-T007",
                    cb.span,
                    "parallel values must be Send",
                ))
            } else {
                None
            }
        };
        if let Some(Ty::Function(params, result, _)) = self.type_at(cb.span)
            && let Some(d) = params.iter().chain([result.as_ref()]).find_map(validate)
        {
            return Some(d);
        }
        match &cb.kind {
            ExprKind::Var(n)
                if self
                    .globals
                    .functions
                    .get(&n.text)
                    .is_some_and(|sig| self.definition(n.span) == Some(sig.function.name.span)) =>
            {
                None
            }
            ExprKind::Closure(_) => {
                let mut error = None;
                cb.any(&mut |expr| {
                    let name = match &expr.kind {
                        ExprKind::Var(n) => n,
                        ExprKind::Call(c, _) => &c.name,
                        _ => return false,
                    };
                    if self.closure_captures(cb.span).any(|v| v == name.text)
                        && let Some(d) = self.definition(name.span)
                        && d.start < cb.span.start
                    {
                        error = self.type_at(d).and_then(validate);
                    }
                    error.is_some()
                });
                error
            }
            _ => Some(Diagnostic::new(
                "SHK-T007",
                cb.span,
                "parallel callback needs a function item or a closure with Send captures",
            )),
        }
    }

    // Inspect the inferred receiver. A user method with the same spelling
    // has its own callback signature and transfer rules.
    fn visit_parallel(&self, mut visit: impl FnMut(&Function, &Expr) -> bool) -> bool {
        for f in crate::method_checks::functions(self.program) {
            for root in std::iter::once(&f.body)
                .chain(&f.requires)
                .chain(&f.ensures)
                .chain(&f.decreases)
            {
                if root.any(&mut |e| {
                    matches!(&e.kind, ExprKind::Method(base, name, args)
                        if parallel::operation(&name.text).is_some()
                            && matches!(self.type_at(base.span), Some(Ty::Array(_)))
                            && args.last().is_some_and(|cb| visit(f, cb)))
                }) {
                    return true;
                }
            }
        }
        false
    }

    fn extra_errors(&self) -> Vec<Diagnostic> {
        let mut errors = self.check_parallel_arrays();
        errors.extend(self.check_methods());
        errors.sort_by_key(|d| d.span);
        errors
    }

    pub fn check_parallel_arrays(&self) -> Vec<Diagnostic> {
        let mut errors = vec![];
        self.visit_parallel(|f, cb| {
            if let Some(mut d) = self.parallel_error(f, cb) {
                d.span = self.program.origin(d.span);
                errors.push(d);
            }
            false
        });
        errors.sort_by_key(|d| d.span);
        errors.dedup_by_key(|d| d.span);
        errors
    }
}
