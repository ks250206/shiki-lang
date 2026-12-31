//! ADR 0343. Resolve the namespace after linking and specialize receiver
//! calls only after inference, so a user-defined exp or sqrt stays intact.
use crate::parallel::{functions, visit};
use shiki_interpreter::{
    Ty,
    ir::prelude,
    prelude::{COMPLEX_METHODS, COMPLEX_STATICS},
};
use shiki_syntax::{ExprKind as E, Fallible, Numeric, Program};
use std::collections::HashSet;

// The hidden prelude is selected before parsing. This inexpensive filter
// only controls loading. Method rewrites below still require resolved types.
pub fn needs_array_prelude(source: &str) -> bool {
    source.contains("fft(")
        || ((source.contains("F32")
            || source.contains("f32")
            || source.contains("to_f32")
            || source.contains("Complex"))
            && (source.contains(".filled(") || source.contains(".slice(")))
}

pub fn prepare(program: &mut Program, sources: &mut Vec<(String, String)>) -> Fallible<()> {
    let narrow = sources
        .iter()
        .any(|(_, s)| s.contains("F32") || s.contains("f32") || s.contains("to_f32"));
    if !narrow
        && !sources
            .iter()
            .any(|(_, s)| s.contains("Complex") || s.contains("fft"))
    {
        return Ok(());
    }
    let declared: HashSet<_> = program
        .type_names()
        .filter(|n| n.text.rsplit("::").next() == Some("Complex"))
        .map(|n| n.span.file)
        .collect();
    let mut receiver = false;
    let mut used = false;
    for f in functions(program) {
        let shadowed = declared.contains(&f.name.span.file)
            || f.params.iter().any(|(n, _)| n.text == "Complex");
        for root in std::iter::once(&mut f.body)
            .chain(&mut f.requires)
            .chain(&mut f.ensures)
            .chain(&mut f.decreases)
        {
            visit("Complex", root, shadowed, &mut |e, shadowed| {
                if let E::Call(n, _) = &e.kind
                    && n.text == "Complex"
                    && !shadowed
                {
                    used = true;
                }
                if let E::Method(base, n, args) = &mut e.kind {
                    used |= matches!(n.text.as_str(), "fft" | "rfft" | "ifft");
                    receiver |= !shadowed && COMPLEX_METHODS.contains(&n.text.as_str());
                    if !shadowed
                        && matches!(&base.kind,E::Var(v) if v.text=="Complex")
                        && COMPLEX_STATICS.contains(&n.text.as_str())
                    {
                        let mut callee = n.clone();
                        callee.text = prelude::function(&format!("complex_{}", n.text));
                        e.kind = E::Call(callee.into(), std::mem::take(args));
                        used = true;
                    }
                }
                Ok(())
            })?;
        }
    }
    // An exported function may only operate on a Complex parameter. It
    // still needs the prelude for operators, even without a constructor.
    let complex = sources.iter().any(|(_, s)| s.contains("Complex"));
    if !used && (receiver || ((narrow || complex) && declared.is_empty())) {
        used = shiki_interpreter::check(program).is_ok_and(|c| {
            c.typed_spans()
                .any(|(_, t)| matches!(t, Ty::Numeric(Numeric::Complex(None))) || matches!(t, Ty::Array(e) if matches!(e.as_ref(), Ty::Narrow(shiki_syntax::Dtype::F32))))
        });
    }
    if !used {
        return Ok(());
    }
    let text = prelude::beside(prelude::COMPLEX, &sources[0].1).into_owned();
    let mut module = shiki_syntax::parse_file(&text, sources.len())?;
    sources.push(("<complex>".into(), text));
    for f in &mut module.functions {
        f.name.text = prelude::function(&f.name.text);
        visit("Complex", &mut f.body, false, &mut |e, _| {
            if let E::Call(c, _) = &mut e.kind
                && c.text.starts_with("complex_")
            {
                c.name.text = prelude::function(&c.text);
            }
            Ok(())
        })?;
    }
    program.functions.extend(module.functions);
    if receiver {
        let checked = match shiki_interpreter::check(program) {
            Ok(c) => c,
            Err(_) => return Ok(()), // ordinary diagnostics, including --all
        };
        let complex: HashSet<_> = checked
            .typed_spans()
            .filter_map(|(s, t)| matches!(t, Ty::Numeric(Numeric::Complex(None))).then_some(s))
            .collect();
        drop(checked);
        for f in functions(program) {
            for root in std::iter::once(&mut f.body)
                .chain(&mut f.requires)
                .chain(&mut f.ensures)
                .chain(&mut f.decreases)
            {
                visit("Complex", root, false, &mut |e, _| {
                    if let E::Method(base, n, _) = &e.kind
                        && complex.contains(&base.span)
                        && COMPLEX_METHODS.contains(&n.text.as_str())
                    {
                        let E::Method(base, mut n, mut args) =
                            std::mem::replace(&mut e.kind, E::Return(None))
                        else {
                            unreachable!()
                        };
                        n.text = prelude::function(&format!("complex_{}", n.text));
                        args.insert(0, *base);
                        e.kind = E::Call(n.into(), args);
                    }
                    Ok(())
                })?;
            }
        }
    }
    Ok(())
}

/// The source-tree Native and JIT drivers also use the Shiki monomorphizer
/// for tensor linear algebra. An unrelated method of the same name stays
/// on its original route.
#[cfg(not(target_family = "wasm"))]
pub fn tensor_linear(program: &Program, checked: &shiki_interpreter::Checked<'_>) -> bool {
    program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        .chain(program.traits.iter().flat_map(|t| &t.defaults))
        .any(|f| {
            f.body.any(&mut |e| {
                matches!(&e.kind, E::Method(receiver, name, _)
                if matches!(name.text.as_str(), "solve" | "least_squares" | "determinant"
                    | "inverse" | "cholesky" | "lu" | "eigh" | "svd")
                && matches!(checked.type_at(receiver.span), Some(Ty::Numeric(Numeric::Tensor(..)))))
            })
        })
}
