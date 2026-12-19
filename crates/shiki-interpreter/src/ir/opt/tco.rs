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
    if f.lifted.is_some()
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
                Op::Call { .. } | Op::Perform(..) | Op::Handle(..) | Op::Intrinsic(..)
            )
        })
        .count()
        != 1
    {
        return None;
    }
    // Even unreachable blocks must not refer to a removed definition.
    let mut uses = 0;
    for b in &f.blocks {
        let mut count = |v| {
            if v == last.result.id {
                uses += 1
            }
        };
        for i in &b.instructions {
            visit_op_values(&i.op, &mut count)
        }
        visit_exit_values(exit(b), count);
    }
    (uses == 1).then_some(else_.target.0)
}

fn convert(f: &mut Function, site: usize) {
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
    f.blocks[site].terminator = Some(Terminator {
        span: call.result.span,
        kind: Exit::TailJump(Edge {
            target: BlockId(1),
            args,
        }),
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
            convert(f, site);
            changed = true;
        }
    }
    changed
}
