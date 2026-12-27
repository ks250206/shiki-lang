//! Version small counted loops at the first taken header edge.
//! Keep Core IDs, poll placement and failure handling intact.
use super::*;
use crate::ir::opt::bounds;
use cranelift_frontend::Variable;

mod ranges;
pub(super) use ranges::{Argument, Offset, Operation};

/// A lane is selected by the verified element type AND exact runtime stride.
#[derive(Clone, Copy)]
pub(super) enum Lane {
    Int,
    Bool,
    F64,
    F32,
    Row(Row),
}

impl Lane {
    pub(super) fn width(self) -> i64 {
        match self {
            Self::Int | Self::F64 => 8,
            Self::F32 => 4,
            Self::Bool => 1,
            Self::Row(row) => row.stride(true),
        }
    }
}

/// ABI v4 scalar-only records have eight-byte fields. A six-word row
/// skips the reserved Slot width. Detached records have no such padding.
#[derive(Clone, Copy)]
pub(super) struct Row {
    pub kinds: [u8; 8],
    pub count: usize,
    pub refs: u8,
}

impl Row {
    pub fn stride(self, embedded: bool) -> i64 {
        // Array fields store their owner in the prefix, ptr/len in the
        // tail, plus one shared depth word for a dynamic embedded row.
        let bytes = self.count as i64 * 8
            + i64::from(self.refs.count_ones()) * 16
            + if embedded && self.refs != 0 { 8 } else { 0 };
        if embedded && bytes == scalar::STRIDE {
            bytes + 8
        } else {
            bytes
        }
    }

    pub(super) fn of(p: &Program<Function>, ty: &IrTy) -> Option<Self> {
        let IrTy::Adt(id, _) = ty else { return None };
        let adt = &p.adts[id.0];
        let Shape::Record(fields) = &adt.shape else {
            return None;
        };
        if fields.is_empty() || fields.len() > 8 || adt.item.name == "@Complex" {
            return None;
        }
        let mut kinds = [0; 8];
        let mut refs = 0;
        for (k, f) in fields.iter().enumerate() {
            // Tuple and wrapper layouts can use a different representation.
            if matches!(f.item.name.as_str(), "0" | "@inner") {
                return None;
            }
            kinds[k] = match f.ty {
                IrTy::Array(_) => {
                    refs |= 1 << k;
                    4
                }
                IrTy::Int => 1,
                IrTy::Bool => 2,
                IrTy::Char => 35,
                IrTy::F64 => 79,
                IrTy::F32 => 122,
                _ => return None,
            };
        }
        Some(Self {
            kinds,
            count: fields.len(),
            refs,
        })
    }
}

pub(super) struct Loop {
    pub axpy: Option<simd::Axpy>,
    pub counter: ValueId,
    pub dynamic_start: bool,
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
    /// An inclusive loop needs both positivity and final-addition guards.
    pub inclusive_stride: Option<Argument>,
    pub lanes: BTreeMap<ValueId, Lane>,
    /// The header parameter whose physical Slot stays live through the clone.
    pub write: Option<ValueId>,
    /// Index and Update sites covered by the entry length guards.
    pub guarded: BTreeSet<ValueId>,
    pub offsets: Vec<(ValueId, Offset)>,
    pub safe: BTreeSet<ValueId>,
    pub rows: BTreeMap<ValueId, Row>,
    pub carried: Option<(ValueId, ValueId)>,
    pub invariants: BTreeMap<ValueId, (ValueId, Argument)>,
    /// Borrowed array fields of an invariant record pinned outside the clone.
    pub projections: BTreeMap<ValueId, (ValueId, usize)>,
    pub indirect: BTreeSet<ValueId>,
}

// Bound both clone size and total work per function (ADR 0445).
const MAX_BLOCKS: usize = 8;
const MAX_OPS: usize = 96;
const MAX_BUFFERS: usize = 8;
const MAX_COPIES: usize = 6;
const FUNCTION_BUDGET: usize = 256;

#[allow(clippy::too_many_arguments)]
pub(super) fn analyze(
    literals: &BTreeMap<ValueId, i64>,
    p: &Program<Function>,
    f: &Function,
    b: &mut FunctionBuilder<'_>,
    regs: &BTreeMap<ValueId, scalar::Register>,
    dots: &BTreeMap<usize, simd::Dot>,
    vectorize: bool,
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
    let mut budget = FUNCTION_BUDGET;
    for l in bounds::loop_headers(f, &preds, proofs.enabled) {
        if l.byte_bound || dots.contains_key(&l.header) {
            continue;
        }
        let Some((chain, arrays)) = candidate(p, f, &l, &preds, regs, plan, proofs, literals)
        else {
            continue;
        };
        let cost = chain
            .iter()
            .map(|&i| f.blocks[i].instructions.len())
            .sum::<usize>()
            + arrays.rows.values().map(|r| r.count).sum::<usize>()
            + arrays.offsets.len() * 4
            + arrays.lanes.len() * 2;
        if cost > budget {
            continue;
        }
        budget -= cost;
        let axpy = if vectorize
            && arrays.guarded.len() == 4
            && arrays.lanes.values().all(|lane| matches!(lane, Lane::F64))
        {
            simd::axpy(f, &chain)
        } else {
            None
        };
        found.insert(
            l.header,
            Loop {
                axpy,
                counter: l.counter,
                dynamic_start: l.dynamic_start,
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

#[allow(clippy::too_many_arguments)]
fn candidate(
    p: &Program<Function>,
    f: &Function,
    l: &bounds::CountedLoop,
    preds: &[Vec<usize>],
    regs: &BTreeMap<ValueId, scalar::Register>,
    plan: &abi::Frame,
    proofs: &Proofs,
    literals: &BTreeMap<ValueId, i64>,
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
    // edge back to the header always does (`control_flow`).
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
    let Exit::Jump(back) = &f.blocks[*chain.last()?].terminator.as_ref()?.kind else {
        return None;
    };
    let incoming = |id| {
        back.args
            .get(h.params.iter().position(|p| p.id == id)?)
            .copied()
    };
    let increment = incoming(l.counter)?;
    let &(_, stride) = l.increments.iter().find(|(id, _)| *id == increment)?;
    let mut arrays = Arrays::default();
    arrays.safe.insert(increment);
    let mut target = None;
    for d in h.params.iter().filter(|p| !regs.contains_key(&p.id)) {
        if !plan.rc_elision {
            return None;
        }
        if let Some(row) = Row::of(p, &d.ty) {
            if row.refs != 0 || arrays.carried.replace((d.id, incoming(d.id)?)).is_some() {
                return None;
            }
            arrays.rows.insert(d.id, row);
        } else if target.replace(d.id).is_some() {
            return None;
        }
    }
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
    let mut ranges = ranges::Ranges::new(l, h, &locals, literals);
    if matches!(cmp.op, Op::Compare(ir::core::Compare::Le, ..)) {
        // Never read a body definition before it is available, or treat
        // another loop-carried parameter as an invariant step.
        arrays.inclusive_stride = Some(ranges.argument(stride)?);
    }
    let mut ops = 0;
    for &bi in &chain {
        let block = &f.blocks[bi];
        let bp = &plan.blocks[bi];
        ops += block.instructions.len();
        if ops > MAX_OPS
            || block.unwind.is_some()
            || block.params.len() > 12
            || !bp.tokens.is_empty()
            || bp.exits.iter().any(|e| !e.acquire.is_empty())
            || block.params.iter().any(|p| {
                !regs.contains_key(&p.id)
                    && Some(p.id) != current
                    && !arrays.rows.contains_key(&p.id)
            })
        {
            return None;
        }
        if bi == l.header {
            continue;
        }
        for (i, step) in block.instructions.iter().zip(&bp.steps) {
            let d = i.result.id;
            // Only virtual owners can supply or consume an elided token.
            if step
                .acquire
                .is_some_and(|t| !arrays.rows.contains_key(&t.slot))
                || step.consume.is_some_and(|v| !arrays.rows.contains_key(&v))
            {
                return None;
            }
            match &i.op {
                &Op::Update {
                    source,
                    index,
                    value,
                } => {
                    if Some(source) != target
                        || current != target
                        || arrays.write.is_some()
                        || step.args.first() != Some(&Action::Move(source))
                        || !(regs.contains_key(&value) || arrays.rows.contains_key(&value))
                        || !ranges.guard(source, index, d, &mut arrays)
                    {
                        return None;
                    }
                    let IrTy::Array(ty) = &i.result.ty else {
                        return None;
                    };
                    let lane = lane(p, ty)?;
                    if matches!(lane, Lane::Row(row) if row.refs != 0) {
                        return None;
                    }
                    arrays.lanes.insert(source, lane);
                    arrays.write = Some(source);
                    current = Some(d);
                }
                &Op::Index(a, k) => {
                    if (!arrays.projections.contains_key(&a)
                        && (locals.contains(&a) || step.last_borrows.contains(&a)))
                        || Some(a) == target && arrays.write.is_some()
                    {
                        return None;
                    }
                    let lane = lane(p, &i.result.ty)?;
                    let guarded = ranges.guard(a, k, d, &mut arrays);
                    if let Lane::Row(row) = lane {
                        if !guarded {
                            if target.is_some() || arrays.carried.is_some() {
                                return None;
                            }
                            arrays.indirect.insert(d);
                        }
                        if row.refs != 0 && Some(a) == target {
                            return None;
                        }
                        arrays.rows.insert(d, row);
                        if Some(a) != target
                            && let Some(arg) = ranges.argument(k)
                        {
                            arrays.invariants.insert(d, (a, arg));
                        }
                    } else if !regs.contains_key(&d)
                        || (!guarded && arrays.projections.contains_key(&a))
                    {
                        // A hoisted view has no physical Slot to pass to the
                        // scalar diagnostic helper on a failed dynamic index.
                        return None;
                    }
                    arrays.lanes.insert(a, lane);
                }
                Op::Field(x, _) if arrays.rows.contains_key(x) && regs.contains_key(&d) => {}
                Op::Field(x, k)
                    if matches!(i.result.ty, IrTy::Array(_))
                        && plan.values[x] == Repr::BoxedAdt
                        && !locals.contains(x)
                        && !h.params.iter().any(|param| param.id == *x)
                        && !step.take
                        && !step.last_projection
                        && target.is_none()
                        && arrays.carried.is_none() =>
                {
                    arrays.projections.insert(d, (*x, k.0));
                }
                Op::Record(fields) if fields.iter().all(|(_, v)| regs.contains_key(v)) => {
                    let row = Row::of(p, &i.result.ty)?;
                    if row.refs != 0 {
                        return None;
                    }
                    arrays.rows.insert(d, row);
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
                    ranges.arithmetic(i, &mut arrays);
                }
                _ => return None,
            }
        }
        let Exit::Jump(e) = &block.terminator.as_ref()?.kind else {
            return None;
        };
        let mut forwarded = None;
        for (&arg, param) in e.args.iter().zip(&f.blocks[e.target.0].params) {
            if regs.contains_key(&param.id) {
                ranges.forward(arg, param.id);
                continue;
            }
            if !bp.exits[0].args.contains(&Action::Move(arg)) {
                return None;
            }
            if arrays.carried == Some((param.id, arg)) && arrays.rows.contains_key(&arg) {
                continue;
            }
            if Some(arg) != current || forwarded.is_some() {
                return None;
            }
            forwarded = Some(param.id);
        }
        if forwarded.is_some() {
            current = forwarded;
        }
    }
    // The header edge releases dead Slots *before* dispatch. A record
    // overwritten unconditionally may be live only on the zero-trip exit.
    // Check every owner dispatch will load, including the parent Slot of a
    // projected view (the view itself is defined inside the loop).
    let inputs = &plan.blocks[l.body].inputs;
    if arrays.carried.is_some_and(|(id, _)| !inputs.contains(&id))
        || arrays.lanes.keys().any(|source| {
            let owner = arrays
                .projections
                .get(source)
                .map_or(source, |(parent, _)| parent);
            !inputs.contains(owner)
        })
    {
        return None;
    }
    if arrays
        .projections
        .keys()
        .any(|v| !arrays.lanes.contains_key(v))
        || arrays.lanes.is_empty()
        || arrays.lanes.len() > MAX_BUFFERS
        || target != arrays.write
        || current != target
        || arrays.guarded.is_empty()
        || arrays
            .carried
            .is_some_and(|(_, arg)| !arrays.rows.contains_key(&arg))
    {
        return None;
    }
    if arrays.inclusive_stride.is_some()
        && (arrays.lanes.len() != 1 || !matches!(arrays.lanes.get(&target?), Some(Lane::Bool)))
    {
        return None;
    }
    let original = target.is_none()
        && arrays.lanes.len() == 1
        && l.array.is_some_and(|a| arrays.lanes.contains_key(&a));
    if !proofs.enabled {
        if !original || !arrays.rows.is_empty() || !arrays.offsets.is_empty() {
            return None;
        }
        arrays.guarded.clear();
        arrays.safe.clear();
    }
    Some((chain, arrays))
}

fn lane(p: &Program<Function>, ty: &IrTy) -> Option<Lane> {
    Some(match ty {
        IrTy::Int => Lane::Int,
        IrTy::Bool => Lane::Bool,
        IrTy::F64 => Lane::F64,
        IrTy::F32 => Lane::F32,
        _ => Lane::Row(Row::of(p, ty)?),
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
    pub safe: BTreeSet<ValueId>,
    pub rows: BTreeMap<ValueId, Vec<(Variable, Type)>>,
    pub writeback: Option<(ValueId, Value)>,
    pub invariants: BTreeSet<ValueId>,
    pub indirect: BTreeSet<ValueId>,
    pub fallback: Option<Block>,
}
