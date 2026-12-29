//! ADR 0114. The JIT slot ABI returns only a word to Rust and releases
//! the owning slot on exit. Inspect fallible entries inside Core,
//! where the normal variant, display and cleanup rules still apply.
use crate::ir::{
    self, FnId, IrTy, Literal, Program, VariantId,
    core::{Callee, Edge, Exit, Function, Op, SwitchCase},
    intrinsic::Intrinsic,
};

pub(super) fn adapters(
    p: &Program<Function>,
    tests: Option<&crate::Checked<'_>>,
) -> Vec<(FnId, Function)> {
    if let Some(checked) = tests {
        let spans: std::collections::HashSet<_> = checked
            .program
            .functions
            .iter()
            .filter(|f| f.test)
            .map(|f| f.name.span)
            .collect();
        return p
            .functions
            .iter()
            .enumerate()
            .filter(|(_, f)| spans.contains(&f.signature.item.span))
            .filter_map(|(i, _)| adapter(p, FnId(i), true))
            .collect();
    }
    ["main", "@::main"]
        .into_iter()
        .find_map(|name| {
            p.functions
                .iter()
                .position(|f| f.signature.item.name == name)
                .map(FnId)
        })
        .and_then(|main| adapter(p, main, false))
        .into_iter()
        .collect()
}

fn adapter(p: &Program<Function>, target: FnId, test: bool) -> Option<(FnId, Function)> {
    let sig = &p.functions[target.0].signature;
    if !sig.params.is_empty() {
        return None;
    }
    let IrTy::Adt(id, args) = &sig.result else {
        return None;
    };
    let span = sig.item.span;
    let (variant, payload) = match (test, p.adts[id.0].item.name.as_str(), args.as_slice()) {
        (true, "Result", [IrTy::Unit, IrTy::String]) => (VariantId(1), Some((span, IrTy::String))),
        (false, "Result", [_, error]) => (VariantId(1), Some((span, error.clone()))),
        (false, "Option", [_]) => (VariantId(0), None),
        _ => return None,
    };
    let mut f = Function::new(ir::Signature {
        item: ir::Named {
            name: if test {
                format!("#test{}", target.0)
            } else {
                "#entry".into()
            },
            span,
        },
        result: IrTy::Unit,
        ..sig.clone()
    });
    let start = f.block(span, []);
    let failed = f.block(span, payload);
    let success = f.block(span, []);
    let result = f.emit(
        start,
        span,
        sig.result.clone(),
        Op::Call {
            target: Callee::Direct(target),
            args: vec![],
            effects: sig.effects.clone(),
        },
    );
    let edge = |target| Edge {
        target,
        args: vec![],
    };
    f.finish(
        start,
        span,
        Exit::Switch {
            value: result,
            cases: vec![SwitchCase {
                variant,
                edge: edge(failed),
            }],
            default: Some(edge(success)),
        },
    );
    let unit = f.emit(success, span, IrTy::Unit, Op::Literal(Literal::Unit));
    f.finish(success, span, Exit::Return(unit));

    // Like computed traps in the test dispatcher, carry the code and
    // dynamic message through trap.text, followed by its required exit.
    let message = if variant == VariantId(1) {
        // Tests render the whole Err (including quotes on nested strings).
        // Main reports just the error payload (ADR 0114).
        let error = if test { result } else { f.param(failed, 0) };
        let text = f.emit(
            failed,
            span,
            IrTy::String,
            Op::Intrinsic(Intrinsic::ValueText, vec![error]),
        );
        let prefix = if test {
            "SHK-R011 the test returned "
        } else {
            "SHK-R011 "
        };
        let prefix = f.emit(failed, span, IrTy::String, Op::Text(prefix.into()));
        f.emit(failed, span, IrTy::String, Op::Concat(prefix, text))
    } else {
        f.emit(
            failed,
            span,
            IrTy::String,
            Op::Text("SHK-R011 main returned None".into()),
        )
    };
    f.emit(
        failed,
        span,
        IrTy::Unit,
        Op::Intrinsic(Intrinsic::TrapText, vec![message]),
    );
    f.finish(
        failed,
        span,
        Exit::Trap {
            code: "SHK-R012".into(),
            message: "computed".into(),
        },
    );
    Some((target, f))
}
