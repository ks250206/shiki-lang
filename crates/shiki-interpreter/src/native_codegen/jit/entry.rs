//! ADR 0114. The JIT slot ABI returns only a word to Rust and releases
//! the owning slot on exit. Inspect a fallible main inside Core instead,
//! where the normal variant, display and cleanup rules still apply.
use crate::ir::{
    self, FnId, IrTy, Literal, Program, VariantId,
    core::{Callee, Edge, Exit, Function, Op, SwitchCase},
    intrinsic::Intrinsic,
};

pub(super) fn adapter(p: &Program<Function>) -> Option<(FnId, Function)> {
    let main = ["main", "@::main"].into_iter().find_map(|name| {
        p.functions
            .iter()
            .position(|f| f.signature.item.name == name)
            .map(FnId)
    })?;
    let sig = &p.functions[main.0].signature;
    if !sig.params.is_empty() {
        return None;
    }
    let IrTy::Adt(id, args) = &sig.result else {
        return None;
    };
    let span = sig.item.span;
    let (variant, payload) = match (p.adts[id.0].item.name.as_str(), args.as_slice()) {
        ("Result", [_, error]) => (VariantId(1), Some((span, error.clone()))),
        ("Option", [_]) => (VariantId(0), None),
        _ => return None,
    };
    let mut f = Function::new(ir::Signature {
        item: ir::Named {
            name: "#entry".into(),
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
            target: Callee::Direct(main),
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
        let error = f.param(failed, 0);
        let text = f.emit(
            failed,
            span,
            IrTy::String,
            Op::Intrinsic(Intrinsic::ValueText, vec![error]),
        );
        let prefix = f.emit(failed, span, IrTy::String, Op::Text("SHK-R011 ".into()));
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
    Some((main, f))
}
