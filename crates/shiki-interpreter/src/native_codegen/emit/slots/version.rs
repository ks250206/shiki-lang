//! Version small read-only counted loops at the first taken header edge.
//! Keep Core IDs, edge transfers, poll placement and failure handling intact.
use super::*;
use crate::ir::opt::bounds;

/// A lane is selected by the verified element type AND exact runtime stride.
#[derive(Clone, Copy)]
pub(super) enum Lane {
    Int,
    Bool,
}

impl Lane {
    pub(super) fn width(self) -> i64 {
        match self {
            Self::Int => 8,
            Self::Bool => 1,
        }
    }
}

pub(super) struct Loop {
    pub source: ValueId,
    pub first: usize,
    pub latch: usize,
    pub generic: Block,
    pub blocks: BTreeMap<usize, Block>,
    pub lane: Lane,
}

// Bound both the size of an individual clone and total growth per function.
// See ADR 0333 for the checked sum measurements.
const MAX_BLOCKS: usize = 4;
const MAX_OPS: usize = 8;
const MAX_COPIES: usize = 2;

pub(super) fn analyze(
    f: &Function,
    b: &mut FunctionBuilder<'_>,
    regs: &BTreeMap<ValueId, scalar::Register>,
    dots: &BTreeMap<usize, simd::Dot>,
) -> BTreeMap<usize, Loop> {
    let mut found = BTreeMap::new();
    if !f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .any(|i| matches!(i.op, Op::Index(..)))
    {
        return found;
    }
    let preds = bounds::predecessors(f);
    for l in bounds::counted_loops(f, &preds) {
        let Some(seq) = l.array else { continue };
        if dots.contains_key(&l.header) {
            continue;
        }
        let Some((chain, lane)) = candidate(f, &l, &preds, regs) else {
            continue;
        };
        found.insert(
            l.header,
            Loop {
                source: seq,
                first: l.body,
                latch: *chain.last().unwrap(),
                generic: b.create_block(),
                blocks: chain.iter().map(|&i| (i, b.create_block())).collect(),
                lane,
            },
        );
        if found.len() == MAX_COPIES {
            break;
        }
    }
    found
}

fn candidate(
    f: &Function,
    l: &bounds::CountedLoop,
    preds: &[Vec<usize>],
    regs: &BTreeMap<ValueId, scalar::Register>,
) -> Option<(Vec<usize>, Lane)> {
    let h = &f.blocks[l.header];
    let Exit::Branch {
        condition, then_, ..
    } = &h.terminator.as_ref()?.kind
    else {
        return None;
    };
    // Only a pure length/compare header, with no transfer to the first body.
    let (cmp, rest) = h.instructions.split_last()?;
    if cmp.result.id != *condition
        || !then_.args.is_empty()
        || !(rest.is_empty()
            || matches!(rest, [i] if matches!(i.op, Op::Length(a) if Some(a) == l.array)))
    {
        return None;
    }
    // The unique-predecessor chain includes exceptional edges. No edge inside
    // it can close a cycle, so nothing polls before the first Index, and the
    // edge back to the header always does (`loop_edges`). Only scalar
    // parameters/results: the sequence definition must dominate the header
    // from outside and can never be rebound on an edge.
    let mut chain = vec![l.header];
    let mut next = l.body;
    while next != l.header {
        let prev = *chain.last()?;
        if chain.len() == MAX_BLOCKS || next <= prev || preds[next] != [prev] {
            return None;
        }
        chain.push(next);
        let Exit::Jump(edge) = &f.blocks[next].terminator.as_ref()?.kind else {
            return None;
        };
        next = edge.target.0;
    }
    // Match #607's exact induction variable or its sole for-binding.
    // The first access is therefore in range even with BCE disabled.
    let binding = match &f.blocks[l.body].terminator.as_ref()?.kind {
        Exit::Jump(edge) if edge.args == [l.counter] && edge.target.0 != l.header => {
            Some(f.blocks[edge.target.0].params.first()?.id)
        }
        _ => None,
    };
    let mut ops = 0;
    let mut lane = None;
    for &bi in &chain {
        let block = &f.blocks[bi];
        ops += block.instructions.len();
        if ops > MAX_OPS
            || block.unwind.is_some()
            || block.params.len() > 3
            || block.params.iter().any(|p| !regs.contains_key(&p.id))
        {
            return None;
        }
        if bi == l.header {
            continue;
        }
        for i in &block.instructions {
            if !regs.contains_key(&i.result.id) {
                return None;
            }
            // Only literals can precede the read. No calls, other arrays,
            // projections, updates (even to aliases), allocations or pushes.
            match i.op {
                Op::Literal(_) => {}
                Op::Index(a, k)
                    if Some(a) == l.array
                        && (k == l.counter || Some(k) == binding)
                        && lane.is_none() =>
                {
                    lane = Some(match i.result.ty {
                        IrTy::Int => Lane::Int,
                        IrTy::Bool => Lane::Bool,
                        // F64 needs two clones for no measured gain (ADR 0333).
                        _ => return None,
                    });
                }
                Op::CheckedAdd(..)
                | Op::CheckedSub(..)
                | Op::CheckedMul(..)
                | Op::Not(_)
                | Op::Compare(..)
                    if lane.is_some() => {}
                _ => return None,
            }
        }
    }
    Some((chain, lane?))
}
