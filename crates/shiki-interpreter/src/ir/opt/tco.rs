//! Single-site countdown loops with a logical call-depth check (ADR 0281).
use super::*;
use crate::ir::{
    FnId, Literal,
    core::{Compare, Function},
};

fn op(b: &BasicBlock, v: ValueId) -> Option<&Op> {
    b.instructions
        .iter()
        .find(|i| i.result.id == v)
        .map(|i| &i.op)
}
fn exit(b: &BasicBlock) -> &Exit {
    &b.terminator.as_ref().unwrap().kind
}

// The expression form of 'if' lowers through an empty result join.
fn returns(f: &Function, b: &BasicBlock, v: ValueId) -> bool {
    match exit(b) {
        Exit::Return(r) => *r == v,
        Exit::Jump(e) if e.args == [v] => {
            let join = &f.blocks[e.target.0];
            join.instructions.is_empty()
                && matches!(exit(join),Exit::Return(r) if *r==join.params[0].id)
        }
        _ => false,
    }
}

fn candidate(f: &Function, id: FnId) -> Option<usize> {
    if !f.inline_paths.is_empty()
        || f.lifted.is_some()
        || f.signature.effects.tail.is_some()
        || !f.signature.effects.operations.is_empty()
        || f.signature.params.iter().any(|p| p.local)
        || f.blocks.iter().any(|b| {
            b.unwind.is_some()
                || matches!(
                    exit(b),
                    Exit::Trap { .. } | Exit::Resume | Exit::TailJump(_)
                )
        })
    {
        return None;
    }
    let entry = f.blocks.first()?;
    let n = entry.params.first()?.id;
    let Exit::Branch {
        condition, else_, ..
    } = exit(entry)
    else {
        return None;
    };
    let Op::Compare(Compare::Le, x, z) = op(entry, *condition)? else {
        return None;
    };
    if *x != n || !matches!(op(entry, *z), Some(Op::Literal(Literal::Int(0)))) {
        return None;
    }
    let body = &f.blocks[else_.target.0];
    let last = body.instructions.last()?;
    let Op::Call {
        target: Callee::Direct(g),
        args,
        ..
    } = &last.op
    else {
        return None;
    };
    if *g != id || !returns(f, body, last.result.id) {
        return None;
    }
    let Op::CheckedSub(x, one) = op(body, args[0])? else {
        return None;
    };
    if *x != n || !matches!(op(body, *one), Some(Op::Literal(Literal::Int(1)))) {
        return None;
    }
    if f.blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| {
            matches!(
                i.op,
                Op::Call { .. }
                    | Op::Perform(..)
                    | Op::Handle(..)
                    | Op::HandleGroup(..)
                    | Op::Intrinsic(..)
            )
        })
        .count()
        != 1
    {
        return None;
    }
    single_use(f, last.result.id).then_some(else_.target.0)
}

fn convert(f: &mut Function, site: usize, physical: bool) {
    let b = &mut f.blocks[site];
    let call = b.instructions.pop().unwrap();
    let Op::Call { args, .. } = call.op else {
        unreachable!()
    };
    // Shift existing blocks by one. No original edge targets entry.
    let remap: Vec<_> = (1..=f.blocks.len()).map(|i| Some(BlockId(i))).collect();
    for b in &mut f.blocks {
        dce::remap_exit_targets(&mut b.terminator.as_mut().unwrap().kind, &remap);
    }
    let edge = Edge {
        target: BlockId(1),
        args,
    };
    f.blocks[site].terminator = Some(Terminator {
        span: call.result.span,
        kind: if physical {
            Exit::Jump(edge)
        } else {
            Exit::TailJump(edge)
        },
    });
    let next = f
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
    let entry = &f.blocks[0];
    let span = entry.span;
    let params: Vec<_> = entry
        .params
        .iter()
        .enumerate()
        .map(|(i, d)| Definition {
            id: ValueId(next + i),
            ty: d.ty.clone(),
            span: d.span,
        })
        .collect();
    let args = params.iter().map(|d| d.id).collect();
    f.blocks.push(BasicBlock {
        span,
        params,
        instructions: Vec::new(),
        terminator: Some(Terminator {
            span,
            kind: Exit::Jump(Edge {
                target: BlockId(1),
                args,
            }),
        }),
        unwind: None,
    });
    f.blocks.rotate_right(1);
    if !f.inline_paths.is_empty() {
        f.inline_paths.insert(0, Vec::new());
    }
    compact_function(f);
}

pub(super) fn run(p: &mut Program<Function>) -> bool {
    // Static policy for known callers. Runtime entry through Executable::call
    // still needs the logical depth guard, even for a known small argument.
    let mut bounded = vec![None; p.functions.len()];
    for (idx, f) in p.functions.iter().enumerate() {
        for b in &f.blocks {
            for i in &b.instructions {
                if let Op::Call {
                    target: Callee::Direct(g),
                    args,
                    ..
                } = &i.op
                    && g.0 != idx
                {
                    let small = args.first().is_some_and(|v| {
                        matches!(op(b, *v), Some(Op::Literal(Literal::Int(0..=499))))
                    });
                    *bounded[g.0].get_or_insert(true) &= small;
                }
            }
        }
    }
    let mut changed = false;
    for (idx, f) in p.functions.iter_mut().enumerate() {
        if bounded[idx] == Some(true)
            && let Some(site) = candidate(f, FnId(idx))
        {
            convert(f, site, false);
            changed = true;
        }
    }
    changed
}

// A backend without logical frames may use an ordinary backedge only if
// every incoming call is shallow, and no trap can observe a missing frame.
// Other countdowns retain real calls (including their original trap sites).
pub(super) fn run_bounded(p: &mut Program<Function>) {
    let mut callers = vec![Vec::new(); p.functions.len()];
    let mut indirect = vec![false; p.functions.len()];
    let mut recursive = vec![false; p.functions.len()];
    for (idx, f) in p.functions.iter().enumerate() {
        for b in &f.blocks {
            for i in &b.instructions {
                match &i.op {
                    Op::Call {
                        target: Callee::Direct(g),
                        args,
                        ..
                    } if g.0 != idx => {
                        let small = args.first().is_some_and(|v| {
                            matches!(op(b, *v), Some(Op::Literal(Literal::Int(0..=499))))
                        });
                        callers[g.0].push((idx, small));
                    }
                    Op::Call {
                        target: Callee::Direct(_),
                        ..
                    } => recursive[idx] = true,
                    Op::Closure(g, _) | Op::Environment(g, _) => indirect[g.0] = true,
                    Op::MakeDyn { methods, .. } => {
                        for g in methods {
                            indirect[g.0] = true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    for (idx, f) in p.functions.iter_mut().enumerate() {
        if indirect[idx]
            || callers[idx].is_empty()
            || !callers[idx].iter().all(|&(caller, small)| {
                small && !recursive[caller] && !indirect[caller] && callers[caller].is_empty()
            })
        {
            continue;
        }
        let Some(site) = candidate(f, FnId(idx)) else {
            continue;
        };
        let body = &f.blocks[site];
        let call = body.instructions.last().unwrap();
        let Op::Call { args, .. } = &call.op else {
            unreachable!()
        };
        // n-1 is safe on the unique false edge of n <= 0.
        if bounds::predecessors(f)[site] == [0]
            && f.blocks.iter().flat_map(|b| &b.instructions).all(|i| {
                i.result.id == call.result.id
                    || i.result.id == args[0]
                    || i.op.behavior() == core::Behavior::Total
            })
        {
            convert(f, site, true);
        }
    }
}

// Even unreachable blocks must not refer to a removed definition.
fn single_use(f: &Function, result: ValueId) -> bool {
    let mut uses = 0;
    for b in &f.blocks {
        let mut count = |v| {
            if v == result {
                uses += 1
            }
        };
        for i in &b.instructions {
            visit_op_values(&i.op, &mut count)
        }
        visit_exit_values(exit(b), count);
    }
    uses == 1
}

/// The block whose final direct self-call is the function's only call and
/// is returned unchanged (#587). The verifier's tail-loop rule (one tail
/// edge, no unwind handler, `Call` or `Perform`) is checked here before the
/// rewrite instead of being discovered after it. A handler body may run
/// callbacks, so it is excluded as well. Contracts stay ordinary blocks:
/// preconditions are re-checked on every logical entry, and a postcondition
/// reads the call result, which disqualifies the site.
fn self_tail(f: &Function, id: FnId) -> Option<usize> {
    if f.lifted.is_some()
        || f.direct_lambda
        || f.declaration.is_some()
        || f.signature.params.iter().any(|p| p.local)
        || f.blocks
            .iter()
            .any(|b| b.unwind.is_some() || matches!(exit(b), Exit::Resume | Exit::TailJump(_)))
    {
        return None;
    }
    let mut site = None;
    for (index, b) in f.blocks.iter().enumerate() {
        for (k, i) in b.instructions.iter().enumerate() {
            match &i.op {
                Op::Perform(..) | Op::Handle(..) | Op::HandleGroup(..) => return None,
                Op::Call {
                    target: Callee::Direct(g),
                    ..
                } if *g == id && k + 1 == b.instructions.len() && site.is_none() => {
                    site = Some(index)
                }
                Op::Call { .. } => return None,
                _ => {}
            }
        }
    }
    let site = site?;
    let body = &f.blocks[site];
    let call = body.instructions.last()?.result.id;
    (returns(f, body, call) && single_use(f, call)).then_some(site)
}

/// AOT-only rewrite of every verified self tail call to `Exit::TailJump`
/// (#587, ADR 0281 downstream contract 1). The native code generator keeps
/// the logical frame: each tail edge polls, checks the call-depth limit and
/// records the call span exactly like a direct call, but reuses the physical
/// frame. The VM and the bootstrap compiler never see this output.
/// Programs that use AD adapters keep their calls: adapter tracking replays
/// callbacks through dedicated frames.
pub(super) fn run_self_tail(p: &mut Program<Function>) {
    use crate::ir::intrinsic::Intrinsic;
    let ad = p
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
        .any(|i| {
            matches!(
                i.op,
                Op::Intrinsic(
                    Intrinsic::AdGrad | Intrinsic::AdValueAndGrad | Intrinsic::AdHvp,
                    _
                )
            )
        });
    if ad {
        return;
    }
    for (idx, f) in p.functions.iter_mut().enumerate() {
        if let Some(site) = self_tail(f, FnId(idx)) {
            convert(f, site, false);
        }
    }
}
