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
        Intrinsic::AdGrad
            | Intrinsic::AdValueAndGrad
            | Intrinsic::AdHvp
            | Intrinsic::AdSecondDerivative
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
fn callbacks(p: &Program<Function>, scope: &mut Scope) {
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
                Op::Intrinsic(Intrinsic::TensorMap, args) => enqueue(&mut pending, (n, args[1]), 0),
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
}

// Keep the map callback inside the ordinary tracked dispatch table. Going
// through tensor.data and tensor.from_array also preserves F32 rounding.
fn tensor_map(f: &mut Function, entry: ir::BlockId, span: Span) {
    use ir::core::{Compare, Edge};
    use ir::{IrTy::*, Literal};
    let array = Array(Box::new(F64));
    let tensor = f.param(entry, 0);
    let callback = f.param(entry, 1);
    let data = f.emit(
        entry,
        span,
        array.clone(),
        Op::Intrinsic(Intrinsic::TensorData, vec![tensor]),
    );
    let len = f.emit(entry, span, Int, Op::Length(data));
    let zero = f.emit(entry, span, Int, Op::Literal(Literal::Int(0)));
    let empty = f.emit(entry, span, array.clone(), Op::Array(vec![]));
    let head = f.block(span, [(span, Int), (span, array.clone())]);
    let body = f.block(span, []);
    let done = f.block(span, []);
    f.finish(
        entry,
        span,
        Exit::Jump(Edge {
            target: head,
            args: vec![zero, empty],
        }),
    );
    let i = f.param(head, 0);
    let acc = f.param(head, 1);
    let condition = f.emit(head, span, Bool, Op::Compare(Compare::Lt, i, len));
    f.finish(
        head,
        span,
        Exit::Branch {
            condition,
            then_: Edge {
                target: body,
                args: vec![],
            },
            else_: Edge {
                target: done,
                args: vec![],
            },
        },
    );
    let x = f.emit(body, span, F64, Op::Index(data, i));
    let y = f.emit(
        body,
        span,
        F64,
        Op::Call {
            target: Callee::Closure(callback),
            args: vec![x],
            effects: Effects::default(),
        },
    );
    let next = f.emit(body, span, array, Op::Push(acc, y));
    let one = f.emit(body, span, Int, Op::Literal(Literal::Int(1)));
    let j = f.emit(body, span, Int, Op::CheckedAdd(i, one));
    f.finish(
        body,
        span,
        Exit::Jump(Edge {
            target: head,
            args: vec![j, next],
        }),
    );
    let result = f.emit(
        done,
        span,
        f.signature.result.clone(),
        Op::Intrinsic(Intrinsic::TensorFromArray, vec![acc]),
    );
    f.finish(done, span, Exit::Return(result));
}

pub(super) fn lower(
    p: &Program<Function>,
    scope: &mut Scope,
) -> Result<Option<Program<Function>>, Error> {
    if !present(p) {
        return Ok(None);
    }
    callbacks(p, scope);
    let mut core = ir::opt::clone_program(p);
    let mut extra = Vec::new();
    for (n, f) in core.functions.iter_mut().enumerate() {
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
            if !supported(*op) && *op != Intrinsic::TensorMap {
                continue;
            }
            let span = inst.result.span;
            // The Core verifier has already checked every differentiable leaf.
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
            if *op == Intrinsic::TensorMap {
                tensor_map(&mut adapter, entry, span);
                if scope.reachable.contains(&n) {
                    scope.reachable.insert(id);
                }
            } else {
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
            }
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
