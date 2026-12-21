//! Lower differentiation to private callback adapters before ABI planning.
//! Captures, moves and unwind edges follow the normal typed call convention.
//! Only appended IDs get a tape prologue and epilogue, never user names.
use super::*;
use ir::{Effects, Named, Param, Program, core::Function, intrinsic::Intrinsic};

pub(super) type Adapters = BTreeMap<usize, Intrinsic>;

fn supported(op: Intrinsic) -> bool {
    matches!(
        op,
        Intrinsic::AdGrad | Intrinsic::AdValueAndGrad | Intrinsic::AdHvp
    )
}

pub(super) fn present(p: &Program<Function>) -> bool {
    p.functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
        .any(|i| matches!(i.op, Op::Intrinsic(op, _) if supported(op)))
}

pub(super) fn lower(
    p: &Program<Function>,
    adapters: &mut Adapters,
) -> Result<Option<Program<Function>>, Error> {
    if !present(p) {
        return Ok(None);
    }
    let mut core = ir::opt::clone_program(p);
    let mut extra = Vec::new();
    for f in &mut core.functions {
        let types: BTreeMap<_, _> = f
            .blocks
            .iter()
            .flat_map(|b| {
                b.params
                    .iter()
                    .chain(b.instructions.iter().map(|i| &i.result))
            })
            .map(|v| (v.id, v.ty.clone()))
            .collect();
        for inst in f.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
            let Op::Intrinsic(op, args) = &mut inst.op else {
                continue;
            };
            if !supported(*op) {
                continue;
            }
            let span = inst.result.span;
            let ty = &types[&args[0]];
            if *ty != IrTy::F64 && !matches!(ty, IrTy::Array(t) if **t == IrTy::F64) {
                return Err(reject(
                    span,
                    "native differentiation requires F64 or Array[F64]",
                ));
            }
            let id = p.functions.len() + extra.len();
            let params: Vec<_> = args
                .iter()
                .enumerate()
                .map(|(j, v)| Param {
                    item: Named {
                        name: format!("arg{j}"),
                        span,
                    },
                    ty: types[v].clone(),
                    local: false,
                })
                .collect();
            let inputs: Vec<_> = params.iter().map(|v| (span, v.ty.clone())).collect();
            let mut adapter = Function::new(ir::Signature {
                module: f.signature.module,
                item: Named {
                    name: format!("@{}.{id}", op.name()),
                    span,
                },
                params,
                result: inst.result.ty.clone(),
                effects: Effects::default(),
            });
            let entry = adapter.block(span, inputs);
            adapter.emit(
                entry,
                span,
                IrTy::F64,
                Op::Call {
                    target: Callee::Closure(adapter.param(entry, 1)),
                    args: vec![adapter.param(entry, 0)],
                    effects: Effects::default(),
                },
            );
            // The tape epilogue returns the Result. No portable continuation.
            adapter.finish(entry, span, Exit::Unreachable);
            adapters.insert(id, *op);
            extra.push(adapter);
            inst.op = Op::Call {
                target: Callee::Direct(ir::FnId(id)),
                args: std::mem::take(args),
                effects: Effects::default(),
            };
        }
    }
    core.functions.extend(extra);
    Ok(Some(core))
}
