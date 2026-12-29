//! Host adapter for deferred blocks containing closures. Check each block as
//! a pure, immediately applied closure, disallow captures from the enclosing
//! function, then use the same bounded evaluator as other deferred constants.
use crate::simd::{all_functions_mut, walk};
use shiki_syntax::{Closure, Diagnostic, Expr, ExprKind as E, Fallible, Program, Span};

fn visit(program: &mut Program, mut f: impl FnMut(&mut Expr)) {
    for fun in all_functions_mut(program) {
        for root in std::iter::once(&mut fun.body)
            .chain(&mut fun.requires)
            .chain(&mut fun.ensures)
            .chain(&mut fun.decreases)
        {
            walk(root, &mut f);
        }
    }
}

// Keep the seed's restrictions on direct control flow. A callback has
// its own return, loop and effect scope, checked as an ordinary function.
fn forbidden_directly(e: &Expr) -> Option<Span> {
    match &e.kind {
        E::Closure(_) => None,
        E::Return(_) | E::Try(_) => Some(e.span),
        E::Unary(op, _) if matches!(op.as_str(), "await" | "yield" | "defer" | "errdefer") => {
            Some(e.span)
        }
        _ => crate::check::expr_children(e)
            .into_iter()
            .find_map(forbidden_directly),
    }
}

pub fn prepare(program: &mut Program) -> Fallible<()> {
    if program.deferred_comptime.is_empty() {
        return Ok(());
    }
    let pending = std::mem::take(&mut program.deferred_comptime);
    let mut forbidden = None;
    visit(program, |e| {
        if !pending.contains(&e.span)
            || !matches!(e.kind, E::Block(..))
            || !e.any(&mut |node| matches!(node.kind, E::Closure(_)))
        {
            return;
        }
        let span = e.span;
        forbidden = forbidden.or_else(|| forbidden_directly(e));
        // The opening brace is distinct from all expressions in the body.
        let wrapper = Span {
            end: span.start + 1,
            ..span
        };
        let body = Expr {
            kind: std::mem::replace(&mut e.kind, E::Return(None)),
            span: Span {
                start: span.start + 1,
                ..span
            },
        };
        let function = Expr {
            span: wrapper,
            kind: E::Closure(
                Closure {
                    effects: Default::default(),
                    params: vec![],
                    result: None,
                    body,
                    from_use: false,
                }
                .into(),
            ),
        };
        e.kind = E::Apply(Box::new(function), vec![]);
    });
    program.deferred_comptime = pending;
    if let Some(span) = forbidden {
        return Err(Diagnostic::new(
            "SHK-C001",
            span,
            "this construct is not allowed inside a comptime block",
        ));
    }
    Ok(())
}

pub(crate) fn diagnostic(program: &Program, mut d: Diagnostic) -> Diagnostic {
    if matches!(d.code, "SHK-E001" | "SHK-E002" | "SHK-N001" | "SHK-T004")
        && program
            .deferred_comptime
            .iter()
            .any(|s| s.file == d.span.file && s.start <= d.span.start && s.end >= d.span.end)
    {
        d.code = "SHK-C001";
    }
    d
}

// Keep the evaluator's typed rewrites. Re-parsing an empty literal would
// discard the element type inferred from the iterator.
pub(crate) fn evaluate(checked: &mut crate::Checked<'_>) -> Fallible<()> {
    let pending = &checked.program.deferred_comptime;
    if pending.is_empty() {
        return Ok(());
    }
    let mut sites = Vec::new();
    for fun in crate::simd::all_functions(checked.program) {
        for root in std::iter::once(&fun.body)
            .chain(&fun.requires)
            .chain(&fun.ensures)
            .chain(&fun.decreases)
        {
            root.any(&mut |e| {
                if pending.contains(&e.span)
                    && let E::Apply(f, _) = &e.kind
                {
                    sites.push((e.span, std::ptr::from_ref(e) as usize, f.span));
                }
                false
            });
        }
    }
    let mut work = Vec::new();
    for (span, site, wrapper) in sites {
        if checked.closure_captures(wrapper).next().is_some() {
            return Err(Diagnostic::new(
                "SHK-C001",
                span,
                "comptime cannot capture runtime locals",
            ));
        }
        let ty = checked
            .type_at(span)
            .ok_or_else(|| Diagnostic::new("SHK-C001", span, "cannot infer comptime result"))?;
        let mut generic = false;
        let ty = ty.substitute(&mut |t| {
            generic |= matches!(
                t,
                crate::Ty::Param(_) | crate::Ty::ConstParam(_) | crate::Ty::Projection(..)
            );
            None
        });
        if generic {
            return Err(Diagnostic::new(
                "SHK-C001",
                span,
                "comptime expression cannot depend on generic type parameters",
            ));
        }
        work.push((site, span, ty));
    }
    checked.evaluate_deferred_comptime(&work)
}
