//! Version small read-only counted loops at the first taken header edge.
//! Keep Core IDs, edge transfers, poll placement and failure handling intact.
use super::*;
use crate::ir::{intrinsic::Intrinsic, opt::bounds};

/// A lane is selected by the verified element type AND exact runtime stride.
#[derive(Clone, Copy)]
pub(super) enum Lane {
    Int,
    Bool,
    CompressedF64,
    F64,
}

impl Lane {
    pub(super) fn width(self) -> i64 {
        match self {
            Self::Int | Self::F64 => 8,
            Self::Bool => 1,
            Self::CompressedF64 => 4,
        }
    }
}

pub(super) struct Version {
    pub blocks: BTreeMap<usize, Block>,
    pub lane: Lane,
}

pub(super) struct Loop {
    pub source: ValueId,
    pub first: usize,
    pub latch: usize,
    pub generic: Block,
    pub versions: Vec<Version>,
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
    let mut budget = MAX_COPIES;
    for l in bounds::counted_loops(f, &preds) {
        let Some((chain, lanes)) = candidate(f, &l, &preds, regs) else {
            continue;
        };
        if lanes.len() > budget {
            continue;
        }
        budget -= lanes.len();
        let versions = lanes
            .iter()
            .map(|&lane| Version {
                blocks: chain.iter().map(|&i| (i, b.create_block())).collect(),
                lane,
            })
            .collect();
        found.insert(
            l.header,
            Loop {
                source: l.seq,
                first: l.body,
                latch: *chain.last().unwrap(),
                generic: b.create_block(),
                versions,
            },
        );
        if budget == 0 {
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
) -> Option<(Vec<usize>, &'static [Lane])> {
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
        || !(rest.is_empty() || matches!(rest, [i] if matches!(i.op, Op::Length(a) if a == l.seq)))
    {
        return None;
    }
    // The unique-predecessor chain includes exceptional edges. Strictly
    // increasing block numbers exclude polls before the first Index. Only
    // scalar parameters/results: the sequence definition must dominate the
    // header from outside and can never be rebound on an edge.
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
    let mut lanes: Option<&[Lane]> = None;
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
                    if a == l.seq && (k == l.counter || Some(k) == binding) && lanes.is_none() =>
                {
                    lanes = Some(match i.result.ty {
                        IrTy::Int => &[Lane::Int],
                        IrTy::Bool => &[Lane::Bool],
                        IrTy::F64 => &[Lane::F64, Lane::CompressedF64],
                        _ => return None,
                    });
                }
                Op::CheckedAdd(..)
                | Op::CheckedSub(..)
                | Op::CheckedMul(..)
                | Op::Not(_)
                | Op::Compare(..)
                | Op::Intrinsic(Intrinsic::F64Add | Intrinsic::F64Sub | Intrinsic::F64Mul, _)
                    if lanes.is_some() => {}
                _ => return None,
            }
        }
    }
    Some((chain, lanes?))
}
