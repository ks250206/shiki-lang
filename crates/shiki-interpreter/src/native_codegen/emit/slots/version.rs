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

/// ABI v4 compact records have an eight-byte prefix word per field. A six-word row
/// skips the reserved Slot width. Detached records have no such padding.
#[derive(Clone, Copy)]
pub(super) struct Row {
    pub kinds: [u8; 8],
    pub count: usize,
    pub refs: u8,
}

impl Row {
    pub fn stride(self, embedded: bool) -> i64 {
        // View fields store their owner in the prefix, ptr/len in the
        // tail, plus one shared depth word for a dynamic embedded row.
        let bytes = self.count as i64 * 8
            + i64::from(self.refs.count_ones()) * 16
            + if embedded && self.dynamic_depth() {
                8
            } else {
                0
            };
        if embedded && bytes == scalar::STRIDE {
            bytes + 8
        } else {
            bytes
        }
    }

    pub(super) fn dynamic_depth(self) -> bool {
        self.refs != 0 && self.kinds.iter().any(|k| matches!(k, 4 | 5))
    }

    pub(super) fn of(p: &Program<Function>, ty: &IrTy) -> Option<Self> {
        Self::layout(p, ty, false)
    }

    pub(super) fn layout(p: &Program<Function>, ty: &IrTy, store: bool) -> Option<Self> {
        let IrTy::Adt(id, args) = ty else { return None };
        let adt = &p.adts[id.0];
        let Shape::Record(fields) = &adt.shape else {
            return None;
        };
        let tuple = adt.item.name == shiki_syntax::TUPLE;
        if fields.is_empty()
            || fields.len() > 8
            || (store && tuple)
            || (!tuple && adt.has_reserved_name())
        {
            return None;
        }
        let mut kinds = [0; 8];
        let mut refs = 0;
        for (k, f) in fields.iter().enumerate() {
            if f.item.name == "@inner" || (f.item.name == "0" && !tuple) {
                return None;
            }
            let ty = if tuple {
                ir::subst(&f.ty, args)
            } else {
                f.ty.clone()
            };
            kinds[k] = match ty {
                IrTy::String if store => {
                    refs |= 1 << k;
                    3
                }
                IrTy::Adt(id, _)
                    if store
                        && !p.adts[id.0].has_reserved_name()
                        && matches!(p.adts[id.0].shape, Shape::Record(_)) =>
                {
                    refs |= 1 << k;
                    5
                }
                IrTy::Array(_) if !tuple => {
                    refs |= 1 << k;
                    4
                }
                IrTy::Unit if tuple => 0,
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
    pub header: usize,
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
    /// Without one, the latch counts down to the next poll, see [`chunks`].
    pub chunk: Option<chunks::Chunk>,
}

#[derive(Default)]
pub(super) struct Arrays {
    /// An inclusive loop needs both positivity and final-addition guards.
    pub inclusive_stride: Option<Argument>,
    pub lanes: BTreeMap<ValueId, Lane>,
    /// Header parameters whose physical Slots stay live through the clone.
    pub write: BTreeSet<ValueId>,
    /// Successive SSA names of a moved scalar-row buffer. Dispatch guards
    /// only the header owner, never the not-yet-defined Update results.
    pub row_names: BTreeMap<ValueId, ValueId>,
    /// Index and Update sites covered by the entry length guards.
    pub guarded: BTreeSet<ValueId>,
    pub offsets: Vec<(ValueId, Offset)>,
    pub safe: BTreeSet<ValueId>,
    pub rows: BTreeMap<ValueId, Row>,
    pub carried: BTreeMap<ValueId, ValueId>,
    pub invariants: BTreeMap<ValueId, (ValueId, Argument)>,
    /// Borrowed array fields of an invariant record pinned outside the clone.
    pub projections: BTreeMap<ValueId, (ValueId, usize)>,
    pub indirect: BTreeSet<ValueId>,
}

impl Arrays {
    /// A copy which only reads scalars out of its buffers owns nothing, so it
    /// needs no Slot either.
    fn scalar_reads(&self) -> bool {
        self.write.is_empty()
            && self.carried.is_empty()
            && self.rows.is_empty()
            && self.projections.is_empty()
    }
}

/// Whether every loop of a small function is a counted loop over scalar arrays
/// that it only reads, and which `analyze` versions without a Slot frame.
pub(super) fn reads_only(p: &Program<Function>, f: &Function, plan: &abi::Frame) -> bool {
    const SMALL: usize = 48;
    let instructions = || f.blocks.iter().flat_map(|b| &b.instructions);
    if instructions().count() > SMALL
        || instructions().any(|i| {
            matches!(i.op, Op::Call { .. } | Op::Perform(..))
                || matches!(i.result.ty, IrTy::Array(_) | IrTy::Slice(_))
        })
    {
        return false;
    }
    let regs = scalar::phantoms(plan);
    let literals = instructions()
        .filter_map(|i| match i.op {
            Op::Literal(ir::Literal::Int(n)) => Some((i.result.id, n)),
            _ => None,
        })
        .collect();
    let proofs = Proofs {
        enabled: true,
        ..Default::default()
    };
    let preds = bounds::predecessors(f);
    let loops = bounds::loop_headers(f, &preds, true);
    control_flow(f).0.iter().all(|&(_, header)| {
        simd::dot(f, header).is_none()
            && loops.iter().any(|l| {
                l.header == header
                    && !l.byte_bound
                    && candidate(p, f, l, &preds, &regs, plan, &proofs, &literals)
                        .is_some_and(|(_, arrays)| arrays.scalar_reads())
            })
    })
}

// Bound both clone size and total work per function (ADR 0445).
const MAX_BLOCKS: usize = 8;
const MAX_OPS: usize = 96;
const MAX_BUFFERS: usize = 8;
pub(super) const MAX_COPIES: usize = 6;
pub(super) const FUNCTION_BUDGET: usize = 256;

/// What one copy takes from [`FUNCTION_BUDGET`], for either kind of loop:
/// its instructions, the fields of its virtual records, four for each guard
/// beyond those of a plain buffer and two for each buffer (ADR 0445).
pub(super) fn cost(
    f: &Function,
    blocks: impl IntoIterator<Item = usize>,
    fields: usize,
    guards: usize,
    buffers: usize,
) -> usize {
    let ops = blocks.into_iter().map(|i| f.blocks[i].instructions.len());
    ops.sum::<usize>() + fields + guards * 4 + buffers * 2
}

/// `budget` keeps what the copies found here leave for general loops.
#[allow(clippy::too_many_arguments)]
pub(super) fn analyze(
    budget: &mut usize,
    literals: &BTreeMap<ValueId, i64>,
    p: &Program<Function>,
    f: &Function,
    b: &mut FunctionBuilder<'_>,
    regs: &BTreeMap<ValueId, scalar::Register>,
    dots: &BTreeMap<usize, simd::Dot>,
    vectorize: bool,
    frameless: bool,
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
    for l in bounds::loop_headers(f, &preds, proofs.enabled) {
        if l.byte_bound || dots.contains_key(&l.header) {
            continue;
        }
        let Some((chain, arrays)) = candidate(p, f, &l, &preds, regs, plan, proofs, literals)
        else {
            continue;
        };
        if frameless && !arrays.scalar_reads() {
            continue;
        }
        let cost = cost(
            f,
            chain.iter().copied(),
            arrays.rows.values().map(|r| r.count).sum(),
            arrays.offsets.len(),
            arrays.lanes.len(),
        );
        if cost > *budget {
            continue;
        }
        *budget -= cost;
        let accesses = chain
            .iter()
            .flat_map(|&b| &f.blocks[b].instructions)
            .filter(|i| matches!(i.op, Op::Index(..) | Op::Update { .. }))
            .count();
        let axpy = if vectorize
            && arrays.guarded.len() == accesses
            && arrays.lanes.values().all(|lane| matches!(lane, Lane::F64))
        {
            simd::axpy(f, &chain)
        } else {
            None
        };
        let latch = *chain.last().unwrap();
        // An AXPY loop enters its copy through the header.
        let chunk = if axpy.is_some() {
            None
        } else {
            let inclusive = arrays.inclusive_stride;
            let range = chunks::Range {
                counter: l.counter,
                bound: l.bound,
                inclusive: inclusive.is_some(),
                step: inclusive.unwrap_or(Argument::Literal(1)),
                entered: true,
            };
            let blocks = chain.iter().copied().collect();
            chunks::Chunk::new(f, b, l.header, &[latch], blocks, range)
        };
        found.insert(
            l.header,
            Loop {
                header: l.header,
                axpy,
                counter: l.counter,
                dynamic_start: l.dynamic_start,
                bound: l.bound,
                exact: l.array,
                first: l.body,
                latch,
                generic: arrays.write.is_empty().then(|| b.create_block()),
                blocks: chain.iter().map(|&i| (i, b.create_block())).collect(),
                arrays,
                chunk,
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
    // The upper bound must be invariant once dispatch succeeds. Each
    // mutable array is updated in place, preserving its length.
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
            // Enum switches use the exclusive, unit-stride length proof.
            // Inclusive loops need the Bool-specific guards below.
            return (proofs.enabled && matches!(cmp.op, Op::Compare(ir::core::Compare::Lt, ..)))
                .then(|| switch_loop(p, f, l, regs, plan, chain))?;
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
    let mut targets = BTreeSet::new();
    for d in h.params.iter().filter(|p| !regs.contains_key(&p.id)) {
        if !plan.rc_elision {
            return None;
        }
        if let Some(row) = Row::of(p, &d.ty) {
            if row.refs != 0 || arrays.carried.len() == MAX_BUFFERS {
                return None;
            }
            arrays.carried.insert(d.id, incoming(d.id)?);
            arrays.rows.insert(d.id, row);
        } else if matches!(d.ty, IrTy::Array(_)) && targets.len() < MAX_BUFFERS {
            targets.insert(d.id);
        } else {
            return None;
        }
    }
    // Track each Move chain separately. A back-edge permutation would
    // require swapping physical Slots, so require the same root at the latch.
    let mut current: BTreeMap<_, _> = targets.iter().map(|&v| (v, v)).collect();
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
                    && !current.contains_key(&p.id)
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
                    let root = current.remove(&source)?;
                    if (source != root && arrays.row_names.get(&source) != Some(&root))
                        || step.args.first() != Some(&Action::Move(source))
                        || !(regs.contains_key(&value) || arrays.rows.contains_key(&value))
                        || !ranges.guard(root, index, d, &mut arrays)
                    {
                        return None;
                    }
                    let IrTy::Array(ty) = &i.result.ty else {
                        return None;
                    };
                    let lane = lane(p, ty)?;
                    if let Lane::Row(row) = lane {
                        if row.refs != 0 {
                            return None;
                        }
                        arrays.row_names.insert(d, root);
                    }
                    arrays.write.insert(root);
                    arrays.lanes.insert(root, lane);
                    current.insert(d, root);
                }
                &Op::Index(a, k) => {
                    // A read after a store must use the current Move result.
                    // Use its root for bounds and never hoist such a read.
                    let a = if let Some(&root) = arrays.row_names.get(&a) {
                        if current.get(&a) != Some(&root) || step.last_borrows.contains(&a) {
                            return None;
                        }
                        root
                    } else {
                        if (!arrays.projections.contains_key(&a)
                            && (locals.contains(&a) || step.last_borrows.contains(&a)))
                            || arrays.write.contains(&a)
                        {
                            return None;
                        }
                        a
                    };
                    let lane = lane(p, &i.result.ty)?;
                    let guarded = ranges.guard(a, k, d, &mut arrays);
                    if let Lane::Row(row) = lane {
                        if !guarded {
                            if !targets.is_empty() || !arrays.carried.is_empty() {
                                return None;
                            }
                            arrays.indirect.insert(d);
                        }
                        if row.refs != 0 && targets.contains(&a) {
                            return None;
                        }
                        arrays.rows.insert(d, row);
                        if !targets.contains(&a)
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
                        && targets.is_empty()
                        && arrays.carried.is_empty() =>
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
                // Only the depth check of an inlined leaf call. A failure
                // leaves the loop like a failed poll.
                Op::NativeCallCheck(_) => {}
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
        let mut forwarded = Vec::new();
        for (&arg, param) in e.args.iter().zip(&f.blocks[e.target.0].params) {
            if regs.contains_key(&param.id) {
                ranges.forward(arg, param.id);
                continue;
            }
            if !bp.exits[0].args.contains(&Action::Move(arg)) {
                return None;
            }
            if arrays.carried.get(&param.id) == Some(&arg) && arrays.rows.contains_key(&arg) {
                continue;
            }
            forwarded.push((param.id, current.remove(&arg)?));
        }
        current.extend(forwarded);
    }
    // The header edge releases dead Slots *before* dispatch. A record
    // overwritten unconditionally may be live only on the zero-trip exit.
    // Check every owner dispatch will load, including the parent Slot of a
    // projected view (the view itself is defined inside the loop).
    let inputs = &plan.blocks[l.body].inputs;
    if arrays.carried.keys().any(|id| !inputs.contains(id))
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
        || targets != arrays.write
        || targets.iter().any(|v| current.get(v) != Some(v))
        || arrays.guarded.is_empty()
        || arrays
            .carried
            .values()
            .any(|arg| !arrays.rows.contains_key(arg))
    {
        return None;
    }
    if arrays.inclusive_stride.is_some()
        && (targets.len() != 1
            || arrays.lanes.len() != 1
            || !matches!(arrays.lanes.get(targets.first()?), Some(Lane::Bool)))
    {
        return None;
    }
    let original = targets.is_empty()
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

// A single read-only match can fan out to scalar arms and rejoin at
// the latch. Require a closed acyclic region, with no other owners,
// cleanups or calls. No range facts flow from one arm into another.
fn switch_loop(
    p: &Program<Function>,
    f: &Function,
    l: &bounds::CountedLoop,
    regs: &BTreeMap<ValueId, scalar::Register>,
    plan: &abi::Frame,
    mut chain: Vec<usize>,
) -> Option<(Vec<usize>, Arrays)> {
    let switch = *chain.last()?;
    let Exit::Switch { value, .. } = f.blocks[switch].terminator.as_ref()?.kind else {
        return None;
    };
    let mut arrays = Arrays::default();
    let mut counters = BTreeSet::from([l.counter]);
    let mut work = BTreeSet::new();
    let mut latch = None;
    let mut ops = 0;
    let mut pos = 0;
    loop {
        let bi = chain[pos];
        let b = &f.blocks[bi];
        let bp = &plan.blocks[bi];
        ops += b.instructions.len();
        if ops > MAX_OPS
            || b.unwind.is_some()
            || !bp.tokens.is_empty()
            || bp.exits.iter().any(|e| !e.acquire.is_empty())
            || b.params.len() > 12
            || b.params.iter().any(|d| !regs.contains_key(&d.id))
        {
            return None;
        }
        if bi != l.header {
            for (i, step) in b.instructions.iter().zip(&bp.steps) {
                if step.consume.is_some() || step.acquire.is_some() {
                    return None;
                }
                if let Op::Index(a, k) = i.op {
                    if bi != switch
                        || i.result.id != value
                        || !counters.contains(&k)
                        || !plan.blocks[l.body].inputs.contains(&a)
                    {
                        return None;
                    }
                    let layout = enum_layout(p, &i.result.ty)?;
                    let mut kinds = [0; 8];
                    kinds[0] = ENUM_ROW;
                    let row = Row {
                        kinds,
                        count: 1 + usize::from(layout[2]),
                        refs: 0,
                    };
                    arrays.lanes.insert(a, Lane::Row(row));
                    arrays.rows.insert(value, row);
                    arrays.guarded.insert(value);
                } else if !scalar::inlined(i, plan, regs)
                    || !ir::seq::operands(&i.op)
                        .iter()
                        .all(|v| regs.contains_key(v))
                {
                    return None;
                }
            }
            match &b.terminator.as_ref()?.kind {
                Exit::Jump(e) if e.target.0 == l.header => {
                    let k = f.blocks[l.header]
                        .params
                        .iter()
                        .position(|d| d.id == l.counter)?;
                    let inc = *e.args.get(k)?;
                    if !l.increments.iter().any(|&(id, _)| id == inc) || latch.replace(bi).is_some()
                    {
                        return None;
                    }
                    arrays.safe.insert(inc);
                }
                Exit::Jump(e) if bi != switch => {
                    if bi < switch {
                        for (v, d) in e.args.iter().zip(&f.blocks[e.target.0].params) {
                            if counters.contains(v) {
                                counters.insert(d.id);
                            }
                        }
                    } else if e.target.0 > bi {
                        work.insert(e.target.0);
                    } else {
                        return None;
                    }
                }
                Exit::Switch { cases, default, .. } if bi == switch => {
                    for e in cases.iter().map(|c| &c.edge).chain(default) {
                        if e.target.0 <= bi {
                            return None;
                        }
                        work.insert(e.target.0);
                    }
                }
                _ => return None,
            }
        }
        pos += 1;
        if pos == chain.len() {
            let Some(next) = work.pop_first() else { break };
            if chain.len() >= 20 {
                return None;
            }
            chain.push(next);
        }
    }
    if !arrays.rows.contains_key(&value) || latch? != *chain.last()? {
        return None;
    }
    Some((chain, arrays))
}

pub(super) fn lane(p: &Program<Function>, ty: &IrTy) -> Option<Lane> {
    Some(match ty {
        IrTy::Int => Lane::Int,
        IrTy::Bool => Lane::Bool,
        IrTy::F64 => Lane::F64,
        IrTy::F32 => Lane::F32,
        _ => Lane::Row(Row::of(p, ty)?),
    })
}

/// The copy of a loop to which an emitted block belongs.
#[derive(Clone, Copy)]
pub(super) enum Version<'a> {
    Counted(&'a Loop),
    General(&'a general::Region),
}

impl<'a> Version<'a> {
    pub fn blocks(self) -> &'a BTreeMap<usize, Block> {
        match self {
            Self::Counted(l) => &l.blocks,
            Self::General(r) => &r.blocks,
        }
    }

    pub fn counted(self) -> Option<&'a Loop> {
        match self {
            Self::Counted(l) => Some(l),
            Self::General(_) => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Buffer {
    pub lane: Lane,
    pub owner: Value,
    pub data: Value,
    pub len: Value,
}

#[derive(Clone, Default)]
pub(super) struct Promotion {
    pub buffers: BTreeMap<ValueId, Buffer>,
    /// Names of an array whose reference stays in the Slot of another value
    /// throughout this copy (see [`general`]).
    pub names: BTreeMap<ValueId, ValueId>,
    pub guarded: BTreeSet<ValueId>,
    pub safe: BTreeSet<ValueId>,
    pub rows: BTreeMap<ValueId, Vec<(Variable, Type)>>,
    /// Whether AXPY may take pairs, tested in the cloned header.
    pub pairs: Option<Value>,
    pub writeback: Vec<(ValueId, Value)>,
    pub invariants: BTreeSet<ValueId>,
    pub indirect: BTreeSet<ValueId>,
    pub fallback: Option<Block>,
}

impl Promotion {
    /// The value whose Slot holds the array `v` in this copy.
    pub fn root(&self, v: ValueId) -> ValueId {
        self.names.get(&v).copied().unwrap_or(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_handles_and_their_wrappers_keep_their_owners() {
        let ast = shiki_syntax::parse(
            "struct Reader { handle: Int }
             struct Child { handle: Reader }
             fn copy(r: Reader) -> Child {
               let readers = [r, r]
               let child = Child { handle: readers[0] }
               let copies = [child, child]
               copies[0]
             }",
        )
        .unwrap();
        let checked = crate::check(&ast).unwrap();
        let lower = || ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
        let mut p = lower();
        let id = |name| ir::AdtId(p.adts.iter().position(|a| a.item.name == name).unwrap());
        let reader = id("Reader");
        let child = id("Child");
        let ty = IrTy::Adt(reader, vec![]);
        let config = ir::opt::OptConfig::all();
        // The same shapes are eligible for compact storage and flattening
        // when the leaf really is a user-defined scalar record.
        let mut ordinary = lower();
        ordinary.adts[reader.0].item.name = "@::Reader".into();
        ordinary.adts[child.0].item.name = "@::Child".into();
        assert!(Row::of(&ordinary, &ty).is_some());
        ir::opt::verify_aot(&mut ordinary, &config).unwrap();
        assert!(
            ordinary
                .adts
                .iter()
                .any(|a| a.item.name.starts_with("FlatRow"))
        );

        p.adts[reader.0].item.name = "@host::FileReader".into();
        assert!(Row::of(&p, &ty).is_none());
        assert!(Row::of(&p, &IrTy::Adt(child, vec![])).is_none());
        assert!(heap::pass(&p, &ty, Repr::BoxedAdt).is_none());
        ir::opt::verify_aot(&mut p, &config).unwrap();
        assert!(!p.adts.iter().any(|a| a.item.name.starts_with("FlatRow")));
    }
}
