//! Lower differentiation to private callback adapters before ABI planning.
//! Captures, moves and unwind edges follow the normal typed call convention.
//! Only appended IDs get a tape prologue and epilogue, never user names.
use super::*;
use ir::{Effects, FnId, Named, Param, Program, ValueId, core::Function, intrinsic::Intrinsic};

#[derive(Default)]
pub(super) struct Scope {
    pub adapters: BTreeMap<usize, Intrinsic>,
    pub reachable: std::collections::BTreeSet<usize>,
}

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

/// Check the original call graph before replacing AD sites with adapters.
/// Known closures have a single target. For parameters, captures, block
/// arguments and projections, consider every matching constructor in this
/// closed program. A closure uses slot zero, a trait object its method slot.
fn callbacks(p: &Program<Function>, scope: &mut Scope) -> Result<(), Error> {
    let mut types = BTreeMap::new();
    let mut known = BTreeMap::new();
    let mut possible = BTreeMap::<(&IrTy, usize), Vec<FnId>>::new();
    let mut roots = Vec::new();
    for (n, f) in p.functions.iter().enumerate() {
        for b in &f.blocks {
            for d in b
                .params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
            {
                if matches!(d.ty, IrTy::Function(..) | IrTy::Dyn(..)) {
                    types.insert((n, d.id), &d.ty);
                }
            }
            for inst in &b.instructions {
                let targets = match &inst.op {
                    Op::Closure(id, _) => std::slice::from_ref(id),
                    Op::MakeDyn { methods, .. } => methods.as_slice(),
                    Op::Intrinsic(op, args) if supported(*op) => {
                        roots.push((n, args[1]));
                        continue;
                    }
                    _ => continue,
                };
                known.insert((n, inst.result.id), targets);
                for (slot, &id) in targets.iter().enumerate() {
                    possible
                        .entry((&inst.result.ty, slot))
                        .or_default()
                        .push(id);
                }
            }
        }
    }

    let mut pending = Vec::new();
    let mut enqueue = |pending: &mut Vec<FnId>, key: (usize, ValueId), slot: usize| {
        if let Some(targets) = known.get(&key) {
            pending.push(targets[slot]);
        } else if let Some(ids) = possible.remove(&(types[&key], slot)) {
            // All roots share one traversal. Expand each indirect set once.
            pending.extend(ids);
        }
    };
    for key in roots {
        enqueue(&mut pending, key, 0);
    }
    while let Some(FnId(n)) = pending.pop() {
        if !scope.reachable.insert(n) {
            continue;
        }
        for inst in p.functions[n].blocks.iter().flat_map(|b| &b.instructions) {
            match &inst.op {
                Op::Intrinsic(op, _) if op.name().starts_with("ad.") => {
                    return Err(reject(inst.result.span, "nested differentiation"));
                }
                Op::Intrinsic(op, _) if op.name().starts_with("tensor.") => {
                    return Err(reject(inst.result.span, "tensor operation in AD callback"));
                }
                // Evidence dispatch calls a closure through a scratch Slot.
                // Callbacks are pure, so any performed, handled operation
                // must be bound within this same dynamic extent.
                Op::Handle(_, body, handler) => {
                    enqueue(&mut pending, (n, *body), 0);
                    enqueue(&mut pending, (n, *handler), 0);
                }
                Op::HandleGroup(_, body, clauses) => {
                    enqueue(&mut pending, (n, *body), 0);
                    for (_, handler) in clauses {
                        enqueue(&mut pending, (n, *handler), 0);
                    }
                }
                Op::Call { target, .. } => match target {
                    Callee::Direct(id) => pending.push(*id),
                    Callee::Closure(v) => enqueue(&mut pending, (n, *v), 0),
                    Callee::Dyn { receiver, method } => {
                        let (_, slot) = p.functions[method.0].declaration.unwrap();
                        enqueue(&mut pending, (n, *receiver), slot);
                    }
                },
                _ => {}
            }
        }
    }
    Ok(())
}

pub(super) fn lower(
    p: &Program<Function>,
    scope: &mut Scope,
) -> Result<Option<Program<Function>>, Error> {
    if !present(p) {
        return Ok(None);
    }
    callbacks(p, scope)?;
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
            scope.adapters.insert(id, *op);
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
