//! Prelude functions that a native target computes with one operation
//! (ADR 0486). A method such as `sqrt` is an operation in Core from the
//! start. These two are calls, because the other targets have no such
//! operation, and a call would hide them from the loop optimizations.
use crate::ir::{
    IrTy, Literal, Program, ValueId,
    core::{Callee, Definition, Function, Instruction, Op},
    intrinsic::Intrinsic::{self, *},
};

fn operation(f: &Function) -> Option<Intrinsic> {
    let (_, name) = f.prelude_item()?;
    let (op, arity) = match name {
        "f64_mul_add" => (F64MulAdd, 3),
        // 2 ** x by definition (ADR 0135), so C `exp2` may differ.
        "f64_exp2" => (F64Pow, 1),
        _ => return None,
    };
    let s = &f.signature;
    (s.params.len() == arity && s.params.iter().all(|p| p.ty == IrTy::F64) && s.result == IrTy::F64)
        .then_some(op)
}

/// Differentiated values carry a tape index, which only the original steps
/// of the prelude know how to combine.
fn differentiates(p: &Program<Function>) -> bool {
    p.functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
        .any(|i| {
            matches!(
                i.op,
                Op::Intrinsic(AdGrad | AdValueAndGrad | AdHvp | AdSecondDerivative, _)
            )
        })
}

pub(super) fn run(p: &mut Program<Function>) -> bool {
    let operations: Vec<_> = p.functions.iter().map(operation).collect();
    if operations.iter().all(Option::is_none) || differentiates(p) {
        return false;
    }
    let mut changed = false;
    for f in &mut p.functions {
        let mut next = f
            .blocks
            .iter()
            .flat_map(|b| {
                b.params
                    .iter()
                    .chain(b.instructions.iter().map(|i| &i.result))
            })
            .map(|d| d.id.0 + 1)
            .max()
            .unwrap_or(0);
        let mut edited = false;
        for b in &mut f.blocks {
            let mut out = Vec::with_capacity(b.instructions.len());
            for mut i in std::mem::take(&mut b.instructions) {
                if let Op::Call {
                    target: Callee::Direct(id),
                    args,
                    ..
                } = &mut i.op
                    && let Some(op) = operations[id.0]
                {
                    let mut args = std::mem::take(args);
                    if op == F64Pow {
                        let base = ValueId(next);
                        next += 1;
                        out.push(Instruction {
                            result: Definition {
                                id: base,
                                ty: IrTy::F64,
                                span: i.result.span,
                            },
                            op: Op::Literal(Literal::F64(2.0_f64.to_bits())),
                        });
                        args.insert(0, base);
                    }
                    i.op = Op::Intrinsic(op, args);
                    edited = true;
                }
                out.push(i);
            }
            b.instructions = out;
        }
        if edited {
            super::compact_function(f);
            changed = true;
        }
    }
    changed
}
