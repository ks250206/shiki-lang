//! Single-site countdown loops with a logical call-depth check (ADR 0281).
use super::accumulate::{self, Kind, Operand, Site};
use super::*;
use crate::ir::{
    FnId, IrTy, Literal,
    core::{Compare, Function},
    intrinsic::Intrinsic,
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
    let span = call.result.span;
    let mut next = next_value(f);
    enter_loop(f, &mut next, site, span, args, None, physical);
    compact_function(f);
}

fn next_value(f: &Function) -> usize {
    f.blocks
        .iter()
        .flat_map(|b| {
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        })
        .map(|d| d.id.0 + 1)
        .max()
        .unwrap_or(0)
}

/// Let `site` continue at the old entry with `args`. A fresh entry goes
/// there first, because nothing may jump to an entry. It also starts the last
/// parameter of the loop at `first`, if there is one.
fn enter_loop(
    f: &mut Function,
    next: &mut usize,
    site: usize,
    at: shiki_syntax::Span,
    args: Vec<ValueId>,
    first: Option<i64>,
    physical: bool,
) {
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
        span: at,
        kind: if physical {
            Exit::Jump(edge)
        } else {
            Exit::TailJump(edge)
        },
    });
    let entry = &f.blocks[0];
    let span = entry.span;
    let outside = entry.params.len() - usize::from(first.is_some());
    let mut define = |ty: &IrTy, span| {
        *next += 1;
        Definition {
            id: ValueId(*next - 1),
            ty: ty.clone(),
            span,
        }
    };
    let params: Vec<_> = entry.params[..outside]
        .iter()
        .map(|d| define(&d.ty, d.span))
        .collect();
    let mut args: Vec<_> = params.iter().map(|d| d.id).collect();
    let mut instructions = Vec::new();
    if let Some(n) = first {
        let result = define(&IrTy::Int, span);
        args.push(result.id);
        instructions.push(Instruction {
            result,
            op: Op::Literal(Literal::Int(n)),
        });
    }
    f.blocks.push(BasicBlock {
        span,
        params,
        instructions,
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
}

/// Turn the call of `site` into a tail edge. With an accumulator `acc` of its
/// kind, the edge passes `acc op x` for the operand `x`, and every `return v`
/// becomes `return acc op v`.
fn accumulate(f: &mut Function, site: Site) {
    let mut next = next_value(f);
    let b = &mut f.blocks[site.block];
    let behind = b.instructions.split_off(site.at);
    let mut behind: Vec<_> = behind.into_iter().map(Some).collect();
    let call = behind[0].take().unwrap();
    let kept = site.kept.iter().map(|k| behind[k - site.at].take());
    b.instructions.extend(kept.map(Option::unwrap));
    let Op::Call { mut args, .. } = call.op else {
        unreachable!("self call")
    };
    let span = call.result.span;
    let mut first = None;
    if site.kind != Kind::Plain {
        let mut define = |span| {
            next += 1;
            Definition {
                id: ValueId(next - 1),
                ty: IrTy::Int,
                span,
            }
        };
        let mut combine = |to: &mut Vec<Instruction>, span, a, x| {
            let mut push = |op| {
                let result = define(span);
                let id = result.id;
                to.push(Instruction { result, op });
                id
            };
            let x = match x {
                Operand::Value(v) => v,
                Operand::Int(n) => push(Op::Literal(Literal::Int(n))),
            };
            let out = push(Op::Intrinsic(site.kind.op(), vec![a, x]));
            let Kind::Masked(mask) = site.kind else {
                return out;
            };
            let mask = push(Op::Literal(Literal::Int(mask)));
            push(Op::Intrinsic(Intrinsic::IntBitAnd, vec![out, mask]))
        };
        let acc = ValueId(usize::MAX);
        let mut sum = acc;
        for &x in &site.operands {
            sum = combine(&mut f.blocks[site.block].instructions, span, sum, x);
        }
        args.push(sum);
        for (n, b) in f.blocks.iter_mut().enumerate() {
            let t = b.terminator.as_mut().unwrap();
            if n == site.block {
                continue;
            }
            if let Exit::Return(v) = &mut t.kind {
                *v = combine(&mut b.instructions, t.span, acc, Operand::Value(*v));
            }
        }
        let param = define(f.blocks[0].span);
        for i in f.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
            visit_op_values_mut(&mut i.op, |v| {
                if *v == acc {
                    *v = param.id;
                }
            });
        }
        f.blocks[0].params.push(param);
        first = Some(site.kind.identity());
    }
    enter_loop(f, &mut next, site.block, span, args, first, false);
    // The old path to the `return` still reads the result of the call.
    if !dce::eliminate_function_unreachable_blocks(f) {
        compact_function(f);
    }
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

/// The self call that can continue at the entry (#587, #1266). Its result is
/// returned, possibly after the operations of [`accumulate`](super::accumulate).
/// The verifier's tail-loop rule (one tail edge, no unwind handler or
/// `Perform`) is checked here before the rewrite instead of being discovered
/// after it. A handler body may run callbacks, so it is excluded as well.
/// Contracts stay ordinary blocks: preconditions are re-checked on every
/// logical entry, and a postcondition reads the call result, which
/// disqualifies the site.
///
/// The flag tells whether other calls remain. They have to be direct and free
/// of effects, so that no handler can see the repeated frames from inside.
fn self_tail(f: &Function, id: FnId) -> Option<(Site, bool)> {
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
    let mut calls = 0;
    let mut simple = true;
    for i in f.blocks.iter().flat_map(|b| &b.instructions) {
        match &i.op {
            Op::Perform(..) | Op::Handle(..) | Op::HandleGroup(..) => return None,
            Op::Call {
                target, effects, ..
            } => {
                calls += 1;
                simple &= matches!(target, Callee::Direct(_))
                    && effects.tail.is_none()
                    && effects.operations.is_empty();
            }
            _ => {}
        }
    }
    let others = calls > 1;
    // The code generator knows the recursion of the prelude by its shape.
    if others && (!simple || f.prelude_item().is_some()) {
        return None;
    }
    accumulate::site(f, id).map(|site| (site, others))
}

/// AOT-only rewrite of the last self tail call of a function to
/// `Exit::TailJump` (#587, ADR 0281 downstream contract 1). The native code
/// generator keeps the logical frame: each tail edge polls, checks the
/// call-depth limit and records the call span exactly like a direct call, but
/// reuses the physical frame. The VM and the bootstrap compiler never see this
/// output. A self edge remains in the same specialization, so even a tracked
/// callback keeps its full Slots and the adapter's tape across the jump.
pub(super) fn run_self_tail(p: &mut Program<Function>) {
    for (idx, f) in p.functions.iter_mut().enumerate() {
        if let Some((site, others)) = self_tail(f, FnId(idx)) {
            f.tail_calls = others;
            accumulate(f, site);
        }
    }
}
