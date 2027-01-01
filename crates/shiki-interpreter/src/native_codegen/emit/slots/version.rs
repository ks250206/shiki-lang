//! Version small counted loops at the first taken header edge.
//! Keep Core IDs, poll placement and failure handling intact.
use super::*;
use crate::ir::opt::{
    bounds,
    refusal::{self, Pass, Reason},
};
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
    /// A variant without a payload. Its Slot also names it for `show`.
    Tag,
    Row(Row),
}

impl Lane {
    pub(super) fn width(self) -> i64 {
        match self {
            Self::Int | Self::F64 => 8,
            Self::F32 => 4,
            Self::Bool => 1,
            Self::Tag => scalar::STRIDE,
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

    /// The layout of an element whose scalars a loop copy may read and write.
    /// Its references never leave the row (#1245).
    pub(super) fn element(p: &Program<Function>, ty: &IrTy) -> Option<Self> {
        Self::of(p, ty).or_else(|| Self::layout(p, ty, true))
    }

    /// Whether field `k` is a reference.
    pub(super) fn owns(self, k: usize) -> bool {
        k < self.count && self.refs & (1 << k) != 0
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
    pub need: Option<hoist::Need>,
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
    /// Arrays with the counter itself as an index. They have to be as long as
    /// the bound. The guards of all other accesses name what they need.
    pub counted: BTreeSet<ValueId>,
    pub offsets: Vec<(ValueId, Offset)>,
    /// Further conditions, for an index that is no affine expression.
    pub reaches: Vec<reach::Guard>,
    pub safe: BTreeSet<ValueId>,
    pub rows: BTreeMap<ValueId, Row>,
    pub carried: BTreeMap<ValueId, ValueId>,
    /// The array and the index of an element with references, also for a new
    /// record that takes all of them from the same element. No store in a copy
    /// changes a reference, so such a record differs only in its scalars.
    pub elements: BTreeMap<ValueId, (ValueId, ValueId)>,
    /// These references, as fields of `elements`. The copy never loads them.
    pub children: BTreeMap<ValueId, ((ValueId, ValueId), usize)>,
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
    let facts = reach::Facts::new(f, &literals, &proofs);
    control_flow(f).0.iter().all(|&(_, header)| {
        simd::dot(f, header).is_none()
            && loops.iter().any(|l| {
                l.header == header
                    && !l.byte_bound
                    && candidate(p, f, l, &preds, &regs, plan, &proofs, &literals, &facts)
                        .is_ok_and(|(_, arrays)| arrays.scalar_reads())
            })
    })
}

// Bound both clone size and total work per function (ADR 0445).
const MAX_BLOCKS: usize = 8;
/// So many conditionals with their arms and joins come on top.
const MAX_JOINS: usize = 2;
const MAX_OPS: usize = 96;
const MAX_BUFFERS: usize = 8;
pub(super) const MAX_COPIES: usize = 6;
pub(super) const FUNCTION_BUDGET: usize = 256;

/// What one copy takes from [`FUNCTION_BUDGET`], for either kind of loop:
/// its instructions, the fields of its virtual records, four for each guard
/// beyond those of a plain buffer and two for each buffer (ADR 0445). Literals
/// are free: most of them become an immediate operand.
pub(super) fn cost(
    f: &Function,
    blocks: impl IntoIterator<Item = usize>,
    fields: usize,
    guards: usize,
    buffers: usize,
) -> usize {
    let ops = blocks.into_iter().flat_map(|i| &f.blocks[i].instructions);
    let ops = ops.filter(|i| !matches!(i.op, Op::Literal(_))).count();
    ops + fields + guards * 4 + buffers * 2
}

/// A conditional in an inner loop does not keep [`general`] from copying the
/// loop around it, which then saves the guards of the inner one. So a counted
/// loop like that only gets a copy of its own if the outer one has none.
pub(super) enum Turn<'a> {
    /// Before the general loops. Collects the headers for the second turn.
    First(&'a mut BTreeSet<usize>),
    /// The headers, the number of copies so far, and the blocks that have one.
    Second(&'a BTreeSet<usize>, usize, &'a dyn Fn(usize) -> bool),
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
    need: impl Fn(&[usize]) -> Option<hoist::Need>,
    facts: &reach::Facts<'_>,
    mut turn: Turn<'_>,
) -> BTreeMap<usize, Loop> {
    let mut found = BTreeMap::new();
    if !f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .any(|i| matches!(i.op, Op::Index(..) | Op::Update { .. }))
    {
        refuse_all(f, Pass::CountedLoop, "no-array-access", |_| false);
        return found;
    }
    let preds = bounds::predecessors(f);
    let headers = bounds::loop_headers(f, &preds, proofs.enabled);
    // A branch on `i < n` in a join looks like a header too, e.g. after an `if`.
    // Only a target of a back edge is a loop, and only the report has to know.
    let report = refusal::enabled();
    let looped = if report {
        loop_headers(f)
    } else {
        BTreeSet::new()
    };
    if matches!(turn, Turn::First(_)) {
        refuse_all(f, Pass::CountedLoop, "not-counted", |h| {
            dots.contains_key(&h) || headers.iter().any(|l| l.header == h)
        });
    }
    for l in &headers {
        if matches!(&turn, Turn::Second(later, ..) if !later.contains(&l.header)) {
            continue;
        }
        let refuse = |reason| {
            if looped.contains(&l.header) {
                refuse(f, Pass::CountedLoop, l.header, reason);
            }
        };
        if dots.contains_key(&l.header) {
            continue;
        }
        let others = match turn {
            Turn::First(_) => 0,
            Turn::Second(_, copies, _) => copies,
        };
        if found.len() + others == MAX_COPIES {
            if !report {
                break;
            }
            refuse("copy-limit");
            continue;
        }
        if l.byte_bound {
            refuse("byte-bound");
            continue;
        }
        let (chain, arrays) = match candidate(p, f, l, &preds, regs, plan, proofs, literals, facts)
        {
            Ok(found) => found,
            Err(reason) => {
                refuse(reason);
                continue;
            }
        };
        let branch = |b: &usize| {
            let exit = &f.blocks[*b].terminator.as_ref().unwrap().kind;
            *b != l.header && matches!(exit, Exit::Branch { .. })
        };
        match &mut turn {
            Turn::First(later) if facts.nested(l.header) && chain.iter().any(branch) => {
                later.insert(l.header);
                continue;
            }
            Turn::Second(_, _, taken) if chain.iter().any(|&b| taken(b)) => {
                refuse("general-loop-copied");
                continue;
            }
            _ => {}
        }
        if frameless && !arrays.scalar_reads() {
            refuse("frameless");
            continue;
        }
        let cost = cost(
            f,
            chain.iter().copied(),
            arrays.rows.values().map(|r| r.count).sum(),
            arrays.offsets.len() + arrays.reaches.len(),
            arrays.lanes.len(),
        );
        if cost > *budget {
            refuse("copy-budget");
            continue;
        }
        if looped.contains(&l.header) {
            refusal::accept(Pass::CountedLoop);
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
                limited: l.array.is_some() || !arrays.counted.is_empty(),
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
                need: need(&chain),
                arrays,
                chunk,
            },
        );
    }
    found
}

/// Report that the loop at `header` runs only in its original form.
pub(super) fn refuse(f: &Function, pass: Pass, header: usize, reason: Reason) {
    refusal::refuse(pass, reason, || {
        let at = f.blocks[header].span;
        (true, format!("b{header}@{}:{}", at.file, at.start))
    });
}

/// The headers of the loops that the entry reaches.
fn loop_headers(f: &Function) -> BTreeSet<usize> {
    refusal::working();
    control_flow(f).0.iter().map(|&(_, to)| to).collect()
}

/// The same for every loop header except those of `skip`.
pub(super) fn refuse_all(f: &Function, pass: Pass, reason: Reason, skip: impl Fn(usize) -> bool) {
    if refusal::enabled() {
        for header in loop_headers(f).into_iter().filter(|&h| !skip(h)) {
            refuse(f, pass, header, reason);
        }
    }
}

/// What kind of index defeats [`ranges::Ranges::guard`].
fn index_reason(f: &Function, index: ValueId) -> Reason {
    use ir::intrinsic::Intrinsic;
    refusal::explain(|| {
        let mut ops = f.blocks.iter().flat_map(|b| &b.instructions);
        match ops.find(|i| i.result.id == index).map(|i| &i.op) {
            Some(Op::CheckedRem(..) | Op::Intrinsic(Intrinsic::IntBitAnd, _)) => "modular-index",
            _ => "index-not-affine",
        }
    })
}

/// Whether a record has both scalars and references, e.g. an Int and a String.
fn mixed_row(p: &Program<Function>, ty: &IrTy) -> bool {
    refusal::working();
    Row::layout(p, ty, true).is_some_and(|row| row.refs != 0)
}

/// An update whose value is not in registers.
fn boxed_store(p: &Program<Function>, array: &IrTy) -> Reason {
    refusal::explain(|| match array {
        IrTy::Array(item) if mixed_row(p, item) => "mixed-row-write",
        _ => "boxed-store",
    })
}

/// What keeps an operation out of a copy, which has only registers.
pub(super) fn operation_reason(op: &Op) -> Reason {
    match op {
        Op::Call { .. } => "non-leaf-call",
        Op::Perform(..) | Op::Handle(..) | Op::HandleGroup(..) => "effect",
        _ => "boxed-operation",
    }
}

/// The layout of a record whose references are those of one element, each in
/// its own field, and that element.
pub(super) fn rebuilt(
    p: &Program<Function>,
    ty: &IrTy,
    fields: &[(ir::FieldId, ValueId)],
    regs: &BTreeMap<ValueId, scalar::Register>,
    children: &BTreeMap<ValueId, ((ValueId, ValueId), usize)>,
) -> Option<(Row, (ValueId, ValueId))> {
    let row = Row::element(p, ty)?;
    let mut found = None;
    for &(k, v) in fields {
        if !row.owns(k.0) {
            regs.get(&v)?;
            continue;
        }
        let &(element, field) = children.get(&v)?;
        if field != k.0 || *found.get_or_insert(element) != element {
            return None;
        }
    }
    Some((row, found?))
}

/// Whether every block of a loop holds `token`. Its storage then lies in the
/// Slot of a dead owner that no copy of the loop touches, and the edge out of
/// the loop takes or releases it like any edge.
pub(super) fn carried<'a>(
    plan: &abi::Frame,
    blocks: impl IntoIterator<Item = &'a usize>,
    token: &abi::Token,
) -> bool {
    let mut blocks = blocks.into_iter();
    blocks.all(|&b| plan.blocks[b].tokens.contains(token))
}

/// Whether the arms of a conditional and its join only define registers, and
/// nothing else leads to the join.
fn scalar_arms(
    f: &Function,
    plan: &abi::Frame,
    regs: &BTreeMap<ValueId, scalar::Register>,
    d: &diamond::Diamond,
    head: usize,
    preds: &[Vec<usize>],
) -> bool {
    let sides = d.arms.map(|arm| arm.unwrap_or(head));
    let scalar = |v: &ValueId| regs.contains_key(v);
    preds[d.join].iter().all(|b| sides.contains(b))
        && d.blocks()
            .all(|b| f.blocks[b].params.iter().all(|d| scalar(&d.id)))
        && d.arms.iter().flatten().all(|&b| {
            f.blocks[b].instructions.iter().all(|i| {
                !matches!(i.op, Op::Index(..) | Op::Field(..) | Op::Capture(..))
                    && scalar::inlined(i, plan, regs)
                    && ir::seq::operands(&i.op).iter().all(scalar)
            })
        })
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
    facts: &reach::Facts<'_>,
) -> Result<(Vec<usize>, Arrays), Reason> {
    let h = &f.blocks[l.header];
    let Exit::Branch {
        condition, then_, ..
    } = &h.terminator.as_ref().unwrap().kind
    else {
        return Err("header-shape");
    };
    // The upper bound must be invariant once dispatch succeeds. Each
    // mutable array is updated in place, preserving its length.
    let (cmp, rest) = h.instructions.split_last().ok_or("header-shape")?;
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
        return Err("bound-not-invariant");
    }
    // The unique-predecessor chain includes exceptional edges. No edge inside
    // it can close a cycle, so nothing polls before the first Index, and the
    // edge back to the header always does (`control_flow`).
    let mut chain = vec![l.header];
    let mut joins = BTreeSet::new();
    let mut next = l.body;
    while next != l.header {
        let prev = *chain.last().unwrap();
        if chain.len() >= MAX_BLOCKS + 3 * joins.len().min(MAX_JOINS) {
            return Err("too-many-blocks");
        }
        if next <= prev || (preds[next] != [prev] && !joins.contains(&next)) {
            return Err("irregular-control-flow");
        }
        chain.push(next);
        let exit = &f.blocks[next].terminator.as_ref().unwrap().kind;
        let Exit::Jump(edge) = exit else {
            // Enum switches use the exclusive, unit-stride length proof.
            // Inclusive loops need the Bool-specific guards below.
            return match exit {
                Exit::Switch { .. } => (proofs.enabled
                    && matches!(cmp.op, Op::Compare(ir::core::Compare::Lt, ..)))
                .then(|| switch_loop(p, f, l, regs, plan, chain))
                .flatten()
                .ok_or("switch-shape"),
                Exit::Branch { .. } => {
                    // Arms that compute registers. The copy may branch too, so
                    // they can also trap.
                    let d = diamond::shape(f, preds, next, |from, to| from < to);
                    let d = d.filter(|d| scalar_arms(f, plan, regs, d, next, preds));
                    let Some(d) = d else {
                        return Err("forward-branch");
                    };
                    let arms: BTreeSet<_> = d.arms.into_iter().flatten().collect();
                    chain.extend(arms);
                    joins.insert(d.join);
                    next = d.join;
                    continue;
                }
                _ => Err("early-exit"),
            };
        };
        next = edge.target.0;
    }
    let Exit::Jump(back) = &f.blocks[*chain.last().unwrap()]
        .terminator
        .as_ref()
        .unwrap()
        .kind
    else {
        return Err("header-shape");
    };
    let incoming = |id| {
        back.args
            .get(h.params.iter().position(|p| p.id == id)?)
            .copied()
    };
    let increment = incoming(l.counter).ok_or("counter-step")?;
    let &(_, stride) = l
        .increments
        .iter()
        .find(|(id, _)| *id == increment)
        .ok_or("counter-step")?;
    let mut arrays = Arrays::default();
    arrays.safe.insert(increment);
    // The first index that needs its dynamic check, for the report.
    let mut unguarded = None;
    let mut targets = BTreeSet::new();
    for d in h.params.iter().filter(|p| !regs.contains_key(&p.id)) {
        if !plan.rc_elision {
            return Err("ownership-disabled");
        }
        if let Some(row) = Row::of(p, &d.ty) {
            if row.refs != 0 {
                return Err("mixed-row-state");
            }
            if arrays.carried.len() == MAX_BUFFERS {
                return Err("buffer-limit");
            }
            let value = incoming(d.id).ok_or("boxed-loop-state")?;
            arrays.carried.insert(d.id, value);
            arrays.rows.insert(d.id, row);
        } else if matches!(d.ty, IrTy::Array(_)) && targets.len() < MAX_BUFFERS {
            targets.insert(d.id);
        } else {
            return Err("boxed-loop-state");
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
        let stride = ranges.argument(stride).ok_or("counter-step")?;
        arrays.inclusive_stride = Some(stride);
    }
    let body = chain.iter().copied().collect();
    let length = |_| None;
    let mut scope = reach::Scope::new(facts, l.header, &body, true, &length);
    let mut ops = 0;
    for &bi in &chain {
        let block = &f.blocks[bi];
        let bp = &plan.blocks[bi];
        ops += block.instructions.len();
        if ops > MAX_OPS {
            return Err("too-many-operations");
        }
        if block.unwind.is_some() {
            return Err("handler");
        }
        if block.params.len() > 12 {
            return Err("too-many-values");
        }
        if !bp.tokens.iter().all(|t| carried(plan, &chain, t))
            || bp.exits.iter().any(|e| !e.acquire.is_empty())
        {
            return Err("reuse-token");
        }
        if block.params.iter().any(|p| {
            !regs.contains_key(&p.id)
                && !current.contains_key(&p.id)
                && !arrays.rows.contains_key(&p.id)
        }) {
            return Err("boxed-loop-state");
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
                return Err("reuse-token");
            }
            match &i.op {
                &Op::Update {
                    source,
                    index,
                    value,
                } => {
                    let root = current.remove(&source).ok_or("array-from-outside")?;
                    if source != root && arrays.row_names.get(&source) != Some(&root) {
                        return Err("repeated-update");
                    }
                    if step.args.first() != Some(&Action::Move(source)) {
                        return Err("shared-update");
                    }
                    if !(regs.contains_key(&value) || arrays.rows.contains_key(&value)) {
                        return Err(boxed_store(p, &i.result.ty));
                    }
                    if !(ranges.guard(root, index, d, &mut arrays)
                        || proofs.enabled && scope.index(root, index, bi))
                    {
                        return Err(index_reason(f, index));
                    }
                    let IrTy::Array(ty) = &i.result.ty else {
                        return Err("element-type");
                    };
                    let lane = lane(p, ty).ok_or("element-type")?;
                    if let Lane::Row(row) = lane {
                        if row.refs != 0 && arrays.elements.get(&value) != Some(&(root, index)) {
                            return Err("mixed-row-write");
                        }
                        arrays.row_names.insert(d, root);
                    }
                    arrays.guarded.insert(d);
                    arrays.write.insert(root);
                    arrays.lanes.insert(root, lane);
                    current.insert(d, root);
                }
                &Op::Index(a, k) => {
                    // A read after a store must use the current Move result.
                    // Use its root for bounds and never hoist such a read.
                    let a = if let Some(&root) = arrays.row_names.get(&a) {
                        if current.get(&a) != Some(&root) || step.last_borrows.contains(&a) {
                            return Err("stale-array");
                        }
                        root
                    } else {
                        if (!arrays.projections.contains_key(&a)
                            && (locals.contains(&a) || step.last_borrows.contains(&a)))
                            || arrays.write.contains(&a)
                        {
                            return Err("loop-local-array");
                        }
                        a
                    };
                    let lane = lane(p, &i.result.ty).ok_or("boxed-element")?;
                    let guarded = ranges.guard(a, k, d, &mut arrays)
                        || proofs.enabled && scope.index(a, k, bi);
                    if guarded {
                        arrays.guarded.insert(d);
                    } else {
                        unguarded.get_or_insert(k);
                    }
                    if let Lane::Row(row) = lane {
                        if !guarded {
                            if !targets.is_empty() || !arrays.carried.is_empty() {
                                return Err(index_reason(f, k));
                            }
                            arrays.indirect.insert(d);
                        }
                        if row.refs != 0 {
                            arrays.elements.insert(d, (a, k));
                        }
                        arrays.rows.insert(d, row);
                        if !targets.contains(&a)
                            && let Some(arg) = ranges.argument(k)
                        {
                            arrays.invariants.insert(d, (a, arg));
                        }
                    } else if !regs.contains_key(&d) {
                        return Err("boxed-element");
                    } else if !guarded && arrays.projections.contains_key(&a) {
                        // A hoisted view has no physical Slot to pass to the
                        // scalar diagnostic helper on a failed dynamic index.
                        return Err(index_reason(f, k));
                    }
                    arrays.lanes.insert(a, lane);
                }
                Op::Field(x, _) if arrays.rows.contains_key(x) && regs.contains_key(&d) => {}
                Op::Field(x, k) if arrays.rows.get(x).is_some_and(|row| row.owns(k.0)) => {
                    let element = *arrays.elements.get(x).ok_or("mixed-row-read")?;
                    arrays.children.insert(d, (element, k.0));
                }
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
                    let row = Row::of(p, &i.result.ty).ok_or("element-type")?;
                    arrays.rows.insert(d, row);
                }
                Op::Record(fields) => {
                    let (row, element) = rebuilt(p, &i.result.ty, fields, regs, &arrays.children)
                        .ok_or("mixed-row-write")?;
                    arrays.rows.insert(d, row);
                    arrays.elements.insert(d, element);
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
                op => return Err(operation_reason(op)),
            }
        }
        let e = match &block.terminator.as_ref().unwrap().kind {
            Exit::Jump(e) => e,
            Exit::Branch { then_, else_, .. } => {
                for e in [then_, else_]
                    .into_iter()
                    .filter(|e| !joins.contains(&e.target.0))
                {
                    for (&arg, param) in e.args.iter().zip(&f.blocks[e.target.0].params) {
                        ranges.forward(arg, param.id);
                    }
                }
                continue;
            }
            _ => return Err("irregular-control-flow"),
        };
        // The parameters of a join have two sources. All are registers.
        if joins.contains(&e.target.0) {
            continue;
        }
        let mut forwarded = Vec::new();
        for (&arg, param) in e.args.iter().zip(&f.blocks[e.target.0].params) {
            if regs.contains_key(&param.id) {
                ranges.forward(arg, param.id);
                continue;
            }
            if !bp.exits[0].args.contains(&Action::Move(arg)) {
                return Err("shared-update");
            }
            if arrays.carried.get(&param.id) == Some(&arg) && arrays.rows.contains_key(&arg) {
                continue;
            }
            let root = current.remove(&arg).ok_or("array-permutation")?;
            forwarded.push((param.id, root));
        }
        current.extend(forwarded);
    }
    if proofs.enabled {
        scope.safe.extend(arrays.safe.iter().copied());
        scope.all_arithmetic(f, chain.iter().skip(1).copied());
    }
    arrays.reaches = scope.guards;
    arrays.safe.extend(scope.safe);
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
        return Err("dead-owner");
    }
    if arrays
        .projections
        .keys()
        .any(|v| !arrays.lanes.contains_key(v))
    {
        return Err("unread-array-field");
    }
    if arrays.lanes.is_empty() {
        return Err("no-array-access");
    }
    if arrays.lanes.len() > MAX_BUFFERS {
        return Err("buffer-limit");
    }
    if targets != arrays.write {
        return Err("array-not-updated");
    }
    if targets.iter().any(|v| current.get(v) != Some(v)) {
        return Err("array-permutation");
    }
    if arrays.guarded.is_empty() {
        return Err(unguarded.map_or("index-not-affine", |k| index_reason(f, k)));
    }
    if arrays
        .carried
        .values()
        .any(|arg| !arrays.rows.contains_key(arg))
    {
        return Err("boxed-loop-state");
    }
    if arrays.inclusive_stride.is_some()
        && (targets.len() != 1
            || arrays.lanes.len() != 1
            || !matches!(arrays.lanes.values().next(), Some(Lane::Bool)))
    {
        return Err("inclusive-bound");
    }
    let original = targets.is_empty()
        && arrays.lanes.len() == 1
        && l.array.is_some_and(|a| arrays.lanes.contains_key(&a));
    if !proofs.enabled {
        if !original || !arrays.rows.is_empty() || !arrays.offsets.is_empty() {
            return Err("bce-disabled");
        }
        arrays.guarded.clear();
        arrays.safe.clear();
    }
    Ok((chain, arrays))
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
            || !bp.tokens.iter().all(|t| carried(plan, &chain, t))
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
                    arrays.counted.insert(a);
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
        // A scalar value fills a word, too.
        IrTy::Int | IrTy::Char => Lane::Int,
        IrTy::Bool => Lane::Bool,
        IrTy::F64 => Lane::F64,
        IrTy::F32 => Lane::F32,
        _ => Lane::Row(Row::element(p, ty)?),
    })
}

/// The copy of a loop to which an emitted block belongs.
#[derive(Clone, Copy)]
pub(super) enum Version<'a> {
    Counted(&'a Loop),
    General(&'a general::Region),
    /// No facts about arrays: [`translate`] emits these blocks like the
    /// original ones, only without depth checks.
    Hoisted(&'a hoist::Copy),
}

impl<'a> Version<'a> {
    pub fn blocks(self) -> &'a BTreeMap<usize, Block> {
        match self {
            Self::Counted(l) => &l.blocks,
            Self::General(r) => &r.blocks,
            Self::Hoisted(c) => &c.blocks,
        }
    }

    pub fn counted(self) -> Option<&'a Loop> {
        match self {
            Self::Counted(l) => Some(l),
            Self::General(_) | Self::Hoisted(_) => None,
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
    /// The values which have an owner in the original loop but none here.
    pub unowned: BTreeSet<ValueId>,
    /// Those of them which are arrays. Their Slots are empty.
    pub views: BTreeSet<ValueId>,
    /// Whether AXPY may take pairs, tested in the cloned header.
    pub pairs: Option<Value>,
    /// Carried records and their storage, if they have any.
    pub writeback: Vec<(ValueId, Option<Value>)>,
    pub invariants: BTreeSet<ValueId>,
    pub indirect: BTreeSet<ValueId>,
    pub fallback: Option<Block>,
    /// The limit has room for every inlined call of this copy, see [`hoist`].
    pub room: bool,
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
