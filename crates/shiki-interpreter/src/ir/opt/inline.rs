//! Straight-line leaf expansion. No call instruction can be in a leaf,
//! which excludes every recursive SCC without building a call graph.
use super::*;
use crate::ir::core::{Behavior, Function, TrapClass};

fn leaf(f: &Function, physical: bool) -> Option<BasicBlock> {
    // Backends attach the optimization barrier to the identity function itself.
    if matches!(
        f.signature.item.name.as_str(),
        "std::bench::black_box" | "std.bench::black_box" | "std.data::pack_nullable"
    ) {
        return None;
    }
    let [b] = f.blocks.as_slice() else {
        return None;
    };
    if f.lifted.is_some()
        || f.signature.effects.tail.is_some()
        || !f.signature.effects.operations.is_empty()
        || f.signature.params.iter().any(|p| p.local)
        || b.unwind.is_some()
        || b.instructions.len() > 16
        || !matches!(b.terminator.as_ref()?.kind, Exit::Return(_))
        || !b.instructions.iter().all(|i| {
            !matches!(i.op, Op::Environment(..))
                && (i.op.behavior() == Behavior::Total
                    || (!physical && i.op.behavior() == Behavior::MayTrap(TrapClass::Resource)))
        })
    {
        return None;
    }
    Some(clone_block(b))
}

pub(super) fn run(p: &mut Program<Function>, physical: bool) -> bool {
    let leaves: Vec<_> = p.functions.iter().map(|f| leaf(f, physical)).collect();
    let mut changed = false;
    // A leaf call from an arbitrarily deep recursive caller could still
    // fail on entry. Restrict expansion to callers entered only as roots.
    let mut referenced = vec![false; p.functions.len()];
    for i in p
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
    {
        match &i.op {
            Op::Call {
                target: Callee::Direct(id),
                ..
            }
            | Op::Closure(id, _)
            | Op::Environment(id, _) => referenced[id.0] = true,
            Op::MakeDyn { methods, .. } => {
                for id in methods {
                    referenced[id.0] = true
                }
            }
            _ => {}
        }
    }
    for (f, used) in p.functions.iter_mut().zip(referenced) {
        if used || f.blocks.is_empty() {
            continue;
        }
        if f.lifted.is_some() || f.signature.params.iter().any(|p| p.local) {
            continue;
        }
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
        let mut aliases = BTreeMap::new();
        // Unreachable blocks need not satisfy SSA dominance.
        let reachable = dce::reachable_blocks(f);
        for (b, live) in f.blocks.iter_mut().zip(reachable) {
            if !live {
                continue;
            }
            for inst in std::mem::take(&mut b.instructions) {
                if let Op::Call {
                    target: Callee::Direct(id),
                    args,
                    ..
                } = &inst.op
                    && inst.op.behavior() != Behavior::Effectful
                    && let Some(body) = &leaves[id.0]
                {
                    let mut ids: BTreeMap<_, _> = body
                        .params
                        .iter()
                        .zip(args)
                        .map(|(d, v)| (d.id, *v))
                        .collect();
                    for i in &body.instructions {
                        let mut copy = clone_instruction(i);
                        visit_op_values_mut(&mut copy.op, |v| *v = ids[v]);
                        copy.result.id = ValueId(next);
                        next += 1;
                        ids.insert(i.result.id, copy.result.id);
                        b.instructions.push(copy);
                    }
                    let Exit::Return(v) = body.terminator.as_ref().unwrap().kind else {
                        unreachable!()
                    };
                    aliases.insert(inst.result.id, ids[&v]);
                } else {
                    b.instructions.push(inst)
                }
            }
        }
        if aliases.is_empty() {
            continue;
        }
        // A returned argument can itself be a replaced call in a dominating
        // block. Block storage order need not be dominance order.
        let resolve = |v: &mut ValueId| {
            while let Some(&id) = aliases.get(v) {
                *v = id
            }
        };
        for b in &mut f.blocks {
            for i in &mut b.instructions {
                visit_op_values_mut(&mut i.op, resolve)
            }
            visit_exit_values_mut(&mut b.terminator.as_mut().unwrap().kind, resolve);
        }
        compact_function(f);
        changed = true;
    }
    changed
}
