//! Verified SSA range facts, recomputed after renumbering (ADR 0282).
use super::*;
use crate::ir::{
    IrTy, Literal,
    core::{Compare, Function},
};
use std::collections::BTreeSet;

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct BoundsReport {
    pub eliminated_bounds_checks: usize,
}

pub(super) fn run(p: &mut Program<Function>) -> usize {
    let mut removed = 0;
    for f in &mut p.functions {
        let ops: BTreeMap<_, _> = f
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .map(|i| (i.result.id, &i.op))
            .collect();
        let aliases: BTreeMap<_, _> = ops
            .iter()
            .filter_map(|(&id, op)| {
                let Op::Index(a, k) = op else { return None };
                let (Op::Array(xs), Op::Literal(Literal::Int(k))) = (ops.get(a)?, ops.get(k)?)
                else {
                    return None;
                };
                Some((id, *xs.get(usize::try_from(*k).ok()?)?))
            })
            .collect();
        if aliases.is_empty() {
            continue;
        }
        let resolve = |v: &mut ValueId| {
            while let Some(new) = aliases.get(v) {
                *v = *new
            }
        };
        for b in &mut f.blocks {
            b.instructions
                .retain(|i| !aliases.contains_key(&i.result.id));
            for i in &mut b.instructions {
                visit_op_values_mut(&mut i.op, resolve)
            }
            if let Some(t) = &mut b.terminator {
                visit_exit_values_mut(&mut t.kind, resolve)
            }
        }
        compact_function(f);
        removed += aliases.len();
    }
    removed
}

pub(super) fn predecessors(f: &Function) -> Vec<Vec<usize>> {
    let mut preds = vec![vec![]; f.blocks.len()];
    for (n, b) in f.blocks.iter().enumerate() {
        for to in dce::block_successors(b) {
            preds[to.0].push(n)
        }
    }
    preds
}

/// A canonical counted loop over one array or slice (ADR 0282).
///
/// `header` branches on `counter < Length(seq)` (strict, identical SSA
/// sequence) to `body`, its unique successor through the true edge. Every
/// incoming edge of `header`, exceptional predecessors included, passes a
/// nonnegative literal or `CheckedAdd(counter, 1)` as the counter, with at
/// least one literal.
struct CountedLoop {
    body: usize,
    counter: ValueId,
    seq: ValueId,
}

fn counted_loops(f: &Function, preds: &[Vec<usize>]) -> Vec<CountedLoop> {
    let mut ops = BTreeMap::new();
    let mut sequences = BTreeSet::new();
    for b in &f.blocks {
        for i in &b.instructions {
            ops.insert(i.result.id, &i.op);
        }
        for d in b
            .params
            .iter()
            .chain(b.instructions.iter().map(|i| &i.result))
        {
            if matches!(d.ty, IrTy::Array(_) | IrTy::Slice(_)) {
                sequences.insert(d.id);
            }
        }
    }
    let mut loops = Vec::new();
    for (h, b) in f.blocks.iter().enumerate().skip(1) {
        let Some(Exit::Branch {
            condition, then_, ..
        }) = b.terminator.as_ref().map(|t| &t.kind)
        else {
            continue;
        };
        let Some(Op::Compare(Compare::Lt, i, len)) = ops.get(condition) else {
            continue;
        };
        let Some(Op::Length(seq)) = ops.get(len) else {
            continue;
        };
        let body = then_.target.0;
        if body == 0
            || preds[body] != [h]
            || !sequences.contains(seq)
            || b.params.first().map(|d| d.id) != Some(*i)
        {
            continue;
        }
        let mut init = false;
        let valid = preds[h].iter().all(|&from| {
            let block = &f.blocks[from];
            if block.unwind == Some(BlockId(h)) {
                return false;
            }
            let mut valid_edge = |edge: &Edge| {
                if edge.target != BlockId(h) {
                    return true;
                }
                match edge.args.first().and_then(|v| ops.get(v)) {
                    Some(Op::Literal(Literal::Int(n))) if *n >= 0 => {
                        init = true;
                        true
                    }
                    Some(Op::CheckedAdd(x, one)) => {
                        x == i && matches!(ops.get(one), Some(Op::Literal(Literal::Int(1))))
                    }
                    _ => false,
                }
            };
            match block.terminator.as_ref().map(|t| &t.kind) {
                Some(Exit::Jump(e)) => valid_edge(e),
                Some(Exit::Branch { then_, else_, .. }) => valid_edge(then_) && valid_edge(else_),
                _ => false,
            }
        });
        if valid && init {
            loops.push(CountedLoop {
                body,
                counter: *i,
                seq: *seq,
            });
        }
    }
    loops
}

/// Follow the true edge and its unique binding jump. Every incoming counter is
/// nonnegative or the checked successor of this very parameter. Overflow
/// cannot yield a negative value: checked addition traps before transfer.
pub fn proven_in_bounds(f: &Function) -> BTreeSet<ValueId> {
    let mut facts = BTreeSet::new();
    if !f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .any(|i| matches!(i.op, Op::Index(..)))
    {
        return facts;
    }
    let preds = predecessors(f);
    for l in counted_loops(f, &preds) {
        let mut record = |block: &BasicBlock, counter: ValueId| {
            for inst in &block.instructions {
                if matches!(inst.op, Op::Index(a, k) if a == l.seq && k == counter) {
                    facts.insert(inst.result.id);
                }
            }
        };
        let run = &f.blocks[l.body];
        record(run, l.counter);
        // cfg::define gives a named for-binding its own block parameter.
        // Require a sole predecessor, including exceptional edges.
        if let Some(Exit::Jump(edge)) = run.terminator.as_ref().map(|t| &t.kind)
            && edge.target.0 != 0
            && preds[edge.target.0] == [l.body]
            && edge.args == [l.counter]
        {
            let binding = &f.blocks[edge.target.0];
            record(binding, binding.params[0].id);
        }
    }
    facts
}
