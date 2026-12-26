//! Version small counted loops at the first taken header edge.
//! Keep Core IDs, poll placement and failure handling intact.
use super::*;
use crate::ir::opt::bounds;

/// A lane is selected by the verified element type AND exact runtime stride.
#[derive(Clone, Copy)]
pub(super) enum Lane {
    Int,
    Bool,
    F64,
    F32,
}

impl Lane {
    pub(super) fn width(self) -> i64 {
        match self {
            Self::Int | Self::F64 => 8,
            Self::F32 => 4,
            Self::Bool => 1,
        }
    }
}

pub(super) struct Loop {
    pub arrays: Arrays,
    pub bound: ValueId,
    pub exact: Option<ValueId>,
    pub first: usize,
    pub latch: usize,
    pub generic: Option<Block>,
    pub blocks: BTreeMap<usize, Block>,
}

#[derive(Default)]
pub(super) struct Arrays {
    pub lanes: BTreeMap<ValueId, Lane>,
    /// The header parameter whose physical Slot stays live through the clone.
    pub write: Option<ValueId>,
    /// Index and Update sites covered by the entry length guards.
    pub guarded: BTreeSet<ValueId>,
}

// Bound both the size of an individual clone and total growth per function.
// See ADR 0333 for the checked sum measurements.
const MAX_BLOCKS: usize = 4;
const MAX_OPS: usize = 8;
const MAX_BUFFER_OPS: usize = 24;
const MAX_BUFFERS: usize = 3;
const MAX_COPIES: usize = 2;

pub(super) fn analyze(
    f: &Function,
    b: &mut FunctionBuilder<'_>,
    regs: &BTreeMap<ValueId, scalar::Register>,
    dots: &BTreeMap<usize, simd::Dot>,
    plan: &abi::Frame,
    proofs: &Proofs,
) -> BTreeMap<usize, Loop> {
    let mut found = BTreeMap::new();
    if !f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .any(|i| matches!(i.op, Op::Index(..) | Op::Update { .. }))
    {
        return found;
    }
    let preds = bounds::predecessors(f);
    for l in bounds::counted_loops(f, &preds) {
        if l.byte_bound || dots.contains_key(&l.header) {
            continue;
        }
        let Some((chain, arrays)) = candidate(f, &l, &preds, regs, plan, proofs) else {
            continue;
        };
        found.insert(
            l.header,
            Loop {
                bound: l.bound,
                exact: l.array,
                first: l.body,
                latch: *chain.last().unwrap(),
                generic: arrays.write.is_none().then(|| b.create_block()),
                blocks: chain.iter().map(|&i| (i, b.create_block())).collect(),
                arrays,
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
    plan: &abi::Frame,
    proofs: &Proofs,
) -> Option<(Vec<usize>, Arrays)> {
    let h = &f.blocks[l.header];
    let Exit::Branch {
        condition, then_, ..
    } = &h.terminator.as_ref()?.kind
    else {
        return None;
    };
    // The upper bound must be invariant once dispatch succeeds. The only
    // mutable array we allow is updated in place, preserving its length.
    let (cmp, rest) = h.instructions.split_last()?;
    let invariant = match rest {
        [] => true,
        [i] if i.result.id == l.bound => match i.op {
            Op::Literal(ir::Literal::Int(_)) => true,
            Op::Length(a) => Some(a) == l.array,
            _ => false,
        },
        _ => false,
    };
    if !invariant
        || cmp.result.id != *condition
        || !then_.args.is_empty()
        || h.params.iter().any(|p| p.id == l.bound)
        || !regs.contains_key(&l.bound)
    {
        return None;
    }
    // The unique-predecessor chain includes exceptional edges. No edge inside
    // it can close a cycle, so nothing polls before the first Index, and the
    // edge back to the header always does (`loop_edges`).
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
    // Offset indices retain their own checks and diagnostic edges.
    let binding = match &f.blocks[l.body].terminator.as_ref()?.kind {
        Exit::Jump(edge) if edge.args == [l.counter] && edge.target.0 != l.header => {
            Some(f.blocks[edge.target.0].params.first()?.id)
        }
        _ => None,
    };
    let induction = |k| k == l.counter || Some(k) == binding;
    let mut arrays = Arrays::default();
    let mut carried = h.params.iter().filter(|p| !regs.contains_key(&p.id));
    let target = carried.next().map(|p| p.id);
    if carried.next().is_some() || target.is_some() && !plan.rc_elision {
        return None;
    }
    // Track exactly one linear move chain, from the header through Update
    // and forwarding block parameters back to the same header position.
    let mut current = target;
    let locals: BTreeSet<_> = chain
        .iter()
        .skip(1)
        .flat_map(|&bi| {
            let b = &f.blocks[bi];
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
                .map(|d| d.id)
        })
        .collect();
    let mut ops = 0;
    for &bi in &chain {
        let block = &f.blocks[bi];
        let bp = &plan.blocks[bi];
        ops += block.instructions.len();
        if block.unwind.is_some()
            || block.params.len() > 4
            || !bp.tokens.is_empty()
            || bp.exits.iter().any(|e| !e.acquire.is_empty())
            || block
                .params
                .iter()
                .any(|p| !regs.contains_key(&p.id) && Some(p.id) != current)
        {
            return None;
        }
        if bi == l.header {
            continue;
        }
        for (i, step) in block.instructions.iter().zip(&bp.steps) {
            if step.acquire.is_some() || step.consume.is_some() {
                return None;
            }
            match i.op {
                Op::Update {
                    source,
                    index,
                    value,
                } => {
                    if Some(source) != target
                        || current != target
                        || arrays.write.is_some()
                        || !induction(index)
                        || !regs.contains_key(&value)
                        || step.args.first() != Some(&Action::Move(source))
                    {
                        return None;
                    }
                    let IrTy::Array(ty) = &i.result.ty else {
                        return None;
                    };
                    arrays.lanes.insert(source, lane(ty)?);
                    arrays.write = Some(source);
                    arrays.guarded.insert(i.result.id);
                    current = Some(i.result.id);
                }
                Op::Index(a, k) => {
                    // No intermediate array can be named. All other arrays
                    // dominate the header and remain live across the latch.
                    if !regs.contains_key(&i.result.id)
                        || locals.contains(&a)
                        || Some(a) == target && arrays.write.is_some()
                        || step.last_borrows.contains(&a)
                    {
                        return None;
                    }
                    arrays.lanes.insert(a, lane(&i.result.ty)?);
                    if induction(k) {
                        arrays.guarded.insert(i.result.id);
                    }
                }
                Op::Literal(_)
                | Op::CheckedAdd(..)
                | Op::CheckedSub(..)
                | Op::CheckedMul(..)
                | Op::CheckedDiv(..)
                | Op::CheckedRem(..)
                | Op::CheckedNeg(_)
                | Op::Not(_)
                | Op::Compare(..)
                | Op::Intrinsic(..)
                    if scalar::inlined(i, plan, regs)
                        && ir::seq::operands(&i.op)
                            .iter()
                            .all(|v| regs.contains_key(v)) =>
                {
                    if target.is_none()
                        && arrays.lanes.is_empty()
                        && !matches!(i.op, Op::Literal(_))
                    {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        let Exit::Jump(e) = &block.terminator.as_ref()?.kind else {
            return None;
        };
        let mut forwarded = None;
        for (&arg, p) in e.args.iter().zip(&f.blocks[e.target.0].params) {
            if regs.contains_key(&p.id) {
                continue;
            }
            if Some(arg) != current
                || forwarded.is_some()
                || !bp.exits[0].args.contains(&Action::Move(arg))
            {
                return None;
            }
            forwarded = Some(p.id);
        }
        if forwarded.is_some() {
            current = forwarded;
        }
    }
    if arrays.lanes.is_empty()
        || arrays.lanes.len() > MAX_BUFFERS
        || target != arrays.write
        || current != target
        || arrays.guarded.is_empty()
    {
        return None;
    }
    let original = target.is_none()
        && arrays.lanes.len() == 1
        && l.array.is_some_and(|a| arrays.lanes.contains_key(&a));
    let budget = if original { MAX_OPS } else { MAX_BUFFER_OPS };
    if ops > budget {
        return None;
    }
    if !proofs.enabled {
        if !original {
            return None;
        }
        arrays.guarded.clear();
    }
    Some((chain, arrays))
}

fn lane(ty: &IrTy) -> Option<Lane> {
    Some(match ty {
        IrTy::Int => Lane::Int,
        IrTy::Bool => Lane::Bool,
        IrTy::F64 => Lane::F64,
        IrTy::F32 => Lane::F32,
        _ => return None,
    })
}

#[derive(Clone, Copy)]
pub(super) struct Buffer {
    pub lane: Lane,
    pub data: Value,
    pub len: Value,
}

#[derive(Clone, Default)]
pub(super) struct Promotion {
    pub buffers: BTreeMap<ValueId, Buffer>,
    pub guarded: BTreeSet<ValueId>,
}
