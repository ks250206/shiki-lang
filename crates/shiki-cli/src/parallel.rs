//! ADR 0327. The frozen parser represents Parallel.map(xs, f) as a
//! method on an unresolved namespace. Normalize only this syntax, keeping
//! the original call, receiver and argument spans. The ordinary method
//! resolver handles every receiver (including user-defined par_map).
use shiki_syntax::{Expr, ExprKind, Fallible, Function, Place, Program, Statement};
use std::sync::Arc;

pub fn prepare(
    program: &mut Program,
    sources: &mut Vec<(String, String)>,
    full_prelude: bool,
) -> Fallible<()> {
    use shiki_interpreter::ir::prelude;
    if !sources
        .iter()
        .any(|(_, s)| s.contains("par_") || s.contains("Parallel"))
    {
        return Ok(());
    }
    // Program.consts contains only folded literals. Their uses and deferred
    // comptime expressions are already present in the expression trees.
    // The linker has already qualified imported types and converted known
    // associated functions to calls. An unknown member of a declared type
    // must still be diagnosed, even if a builtin has the same name.
    let declared: std::collections::HashSet<_> = program
        .type_names()
        .filter(|n| n.text.rsplit("::").next() == Some("Parallel"))
        .map(|n| n.span.file)
        .collect();
    // Only the bundled implementation can become a parallel leaf. Leave
    // overrides and independent source emitters on the serial body.
    const COLLECT: &str = "std::collections::collect_chunks";
    let chunks = program.functions.iter().find_map(|f| {
        let file = f.name.span.file;
        (f.name.text == COLLECT
            && sources[file].1 == shiki_interpreter::standard_module("std.collections").unwrap()
            && sources
                .iter()
                .enumerate()
                .any(|(id, (_, text))| id != file && text.contains("par_flat_map_chunks")))
        .then_some(file)
    });
    let mut used = false;
    for f in functions(program) {
        if chunks == Some(f.name.span.file) && f.name.text == COLLECT {
            f.name.text = prelude::CHUNK_LEAF.into();
        }
        let shadowed = declared.contains(&f.name.span.file)
            || f.params.iter().any(|(n, _)| n.text == "Parallel");
        for root in std::iter::once(&mut f.body)
            .chain(&mut f.requires)
            .chain(&mut f.ensures)
            .chain(&mut f.decreases)
        {
            visit("Parallel", root, shadowed, &mut |e, shadowed| {
                if chunks.is_some() {
                    match &mut e.kind {
                        ExprKind::Call(n, _)
                            if chunks == Some(e.span.file) && n.name.text == COLLECT =>
                        {
                            n.name.text = prelude::CHUNK_LEAF.into();
                        }
                        ExprKind::Var(n) if n.text == prelude::CHUNK_API => {
                            return Err(shiki_syntax::Diagnostic::new(
                                "SHK-T007",
                                n.span,
                                "collections.par_flat_map_chunks needs a direct call to check Send captures",
                            ));
                        }
                        _ => {}
                    }
                }
                if let ExprKind::Method(receiver, name, args) = &mut e.kind {
                    if !shadowed
                        && matches!(&receiver.kind, ExprKind::Var(v) if v.text == "Parallel")
                        && matches!(name.text.as_str(), "map" | "filter" | "reduce")
                    {
                        if args.is_empty() {
                            return Err(shiki_syntax::Diagnostic::new(
                                "SHK-T002",
                                name.span,
                                "parallel operation requires an array",
                            ));
                        }
                        **receiver = args.remove(0);
                        name.text.insert_str(0, "par_");
                    }
                    used |= matches!(name.text.as_str(), "par_map" | "par_filter" | "par_reduce");
                }
                Ok(())
            })?;
        }
    }
    if used && !full_prelude {
        // Give the four generic declarations their own file and the same
        // qualified names as the full hidden prelude. No user bytes move.
        let text = prelude::beside(prelude::PARALLEL, &sources[0].1).into_owned();
        let mut module = shiki_syntax::parse_file(&text, sources.len())?;
        sources.push((format!("<{}>", prelude::MODULE), text));
        for f in &mut module.functions {
            f.name.text = prelude::function(&f.name.text);
            visit("Parallel", &mut f.body, false, &mut |e, _| {
                if let ExprKind::Call(callee, _) = &mut e.kind
                    && callee.name.text == "array_par_partials"
                {
                    callee.name.text = prelude::function(&callee.name.text);
                }
                Ok(())
            })?;
        }
        program.functions.extend(module.functions);
    }
    Ok(())
}

pub(crate) fn functions(program: &mut Program) -> impl Iterator<Item = &mut Function> {
    program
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
}

fn binds(namespace: &str, p: &shiki_syntax::Pattern) -> bool {
    p.bindings().iter().any(|n| n.text == namespace)
}

pub(crate) fn visit(
    namespace: &str,
    e: &mut Expr,
    shadowed: bool,
    apply: &mut impl FnMut(&mut Expr, bool) -> Fallible<()>,
) -> Fallible<()> {
    use ExprKind::*;
    apply(e, shadowed)?;
    let loop_scope = shadowed || matches!(&e.kind, For(p, ..) if binds(namespace, p));
    let mut child = |x: &mut Expr| visit(namespace, x, shadowed, apply);
    match &mut e.kind {
        Block(stmts, tail) => {
            // A binding becomes visible after its initializer, within this block.
            let mut local = shadowed;
            for stmt in stmts {
                match stmt {
                    Statement::Let { name, value, .. } => {
                        visit(namespace, value, local, apply)?;
                        local |= name.text == namespace;
                    }
                    Statement::Bind(pattern, _, value) => {
                        visit(namespace, value, local, apply)?;
                        local |= binds(namespace, pattern);
                    }
                    Statement::Assert(v) | Statement::Discard(v) => {
                        visit(namespace, v, local, apply)?
                    }
                    Statement::Assign(_, path, _, v) => {
                        for step in path {
                            if let Place::Index(i) = step {
                                visit(namespace, i, local, apply)?;
                            }
                        }
                        visit(namespace, v, local, apply)?;
                    }
                }
            }
            if let Some(v) = tail {
                visit(namespace, v, local, apply)?;
            }
        }
        While(c, spec, b) | For(_, c, spec, b) => {
            for x in spec.invariants.iter_mut().chain(&mut spec.decreases) {
                visit(namespace, x, loop_scope, apply)?;
            }
            visit(namespace, c, shadowed, apply)?;
            visit(namespace, b, loop_scope, apply)?;
        }
        If(c, y, n) => {
            child(c)?;
            child(y)?;
            if let Some(v) = n {
                child(v)?;
            }
        }
        Match(v, arms) => {
            child(v)?;
            for arm in arms {
                let local = shadowed || binds(namespace, &arm.pattern);
                if let Some(g) = &mut arm.guard {
                    visit(namespace, g, local, apply)?;
                }
                visit(namespace, &mut arm.body, local, apply)?;
            }
        }
        Struct(_, fields)
        | Validated(_, fields)
        | DefaultStruct(_, fields)
        | Update(_, fields, _) => {
            for (_, v) in fields {
                child(v)?;
            }
            if let Update(_, _, base) = &mut e.kind {
                child(base)?;
            }
        }
        Call(_, args) | Array(args) => args.iter_mut().try_for_each(child)?,
        Method(base, _, args) | Apply(base, args) => {
            child(base)?;
            args.iter_mut().try_for_each(child)?;
        }
        Index(x, y) | Binary(_, x, y) => {
            child(x)?;
            child(y)?;
        }
        Closure(c) => {
            let local = shadowed || c.params.iter().any(|(n, _)| n.text == namespace);
            visit(namespace, &mut Arc::make_mut(c).body, local, apply)?;
        }
        Quantifier(_, n, _, x) => visit(namespace, x, shadowed || n.text == namespace, apply)?,
        Construct(_, x, _)
        | Unary(_, x)
        | Field(x, _)
        | Try(x)
        | Return(Some(x))
        | Break(_, Some(x)) => child(x)?,
        Break(_, None) | Continue(_) | Lit(_) | Var(_) | Return(None) => {}
    }
    Ok(())
}
