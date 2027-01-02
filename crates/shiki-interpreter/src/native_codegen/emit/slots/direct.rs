//! Private direct calls without a Slot frame (ADR 0333, Issue #610).
//!
//! [`DirectCall`] is the only description of this convention. The CLIF
//! signature, the entry and the return of the callee, and every caller derive
//! their lanes from it. A function without one uses the ordinary Slot frame.
//!
//! ADR 0425 adds owner/view lanes and status-first register returns.
//! Only uniform entries and wide bundles need an output pointer.
use super::*;
use crate::ir::{core::BasicBlock, intrinsic::Intrinsic, seq};
use cranelift_frontend::Variable;
use scalar::{BORROWED, KIND, LEN, OWNER, PTR};
use std::cell::LazyCell;

const INLINE: i64 = 11;
const TAG: i64 = 10;
const INNER: i32 = 16;
/// Shares the offset of a sequence length (`Slot.u`).
const PAYLOAD: i32 = LEN;

/// How one value crosses a direct call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_codegen) enum Pass {
    /// One register. Its type alone restores the kind of a Slot.
    Scalar(Type),
    /// Discriminant, then the payload word unless that is `Unit`. `None` has
    /// a zero payload. `kind` is the Slot kind of the payload: `Repr::words`
    /// does not record it, but the static type does.
    Option {
        kind: i64,
        payload: bool,
    },
    /// A `NicheOption` argument of which the callee only asks whether it is
    /// `Some`. The caller keeps the Slot and its reference. The interior
    /// pointer, length and inner kind do not follow from the owner, so any
    /// other use of such an option needs the Slot itself.
    Presence,
    /// Row variants also need a tag independent of the array owner.
    RowVariant,
    /// Ordinary variants need only the owner. Records carry the row pointer and arity.
    Boxed(i64),
    /// Owner, interior pointer and logical length. 16 denotes an Int
    /// sequence which may be backed by an Octets allocation.
    View(i64),
    /// Closure environment owner and function index.
    Closure,
    Result([i64; 2]),
    /// A `NicheOption` of a box which its owner describes completely, here
    /// with the Slot kind of that box. Null is `None` ([`heap::pass`]).
    Niche(i64),
    /// Owner of a container of the prelude or of a cell. These records carry
    /// neither a tag nor an inner kind, and their fields and arity are in the
    /// header. The Slot of a cell has no length.
    Handle {
        len: bool,
    },
    /// Owner, pointer, length, word, and the two kinds of any other Slot.
    Slot,
    /// Closed records and tuples, in declaration order.
    Fields(fields::Fields),
}

impl Pass {
    pub(super) fn of(ty: &IrTy, repr: Option<Repr>, composite: bool) -> Option<Self> {
        Some(match (ty, repr) {
            (IrTy::Unit | IrTy::Int | IrTy::Bool | IrTy::Char, _) => Self::Scalar(I64),
            // An F32 register holds the F64 of the same value, as its Slot does.
            (IrTy::F64 | IrTy::F32, _) => Self::Scalar(F64),
            (_, Some(Repr::EnumTag)) => Self::Scalar(I64),
            (_, Some(Repr::InlineOption(lane))) if composite => {
                let kind = match lane {
                    None => 0,
                    Some(Scalar::I64) => 1,
                    Some(Scalar::U8) => 2,
                    Some(Scalar::U32) => 35,
                    Some(Scalar::F64) => 79,
                    Some(Scalar::F32) => 122,
                    _ => return None,
                };
                Self::Option {
                    kind,
                    payload: lane.is_some(),
                }
            }
            _ => return None,
        })
    }

    pub fn lanes(self) -> impl Iterator<Item = Type> {
        let (ty, n) = match self {
            Self::Scalar(ty) => (ty, 1),
            Self::Option { payload, .. } => (I64, 1 + usize::from(payload)),
            Self::Boxed(5) => (I64, 3),
            Self::RowVariant => (I64, 4),
            Self::Presence | Self::Boxed(_) | Self::Niche(_) | Self::Handle { .. } => (I64, 1),
            Self::Slot => (I64, 5),
            Self::Result(_) | Self::Closure => (I64, 2),
            Self::View(_) => (I64, 3),
            Self::Fields(shape) => (I64, shape.live().count()),
        };
        (0..n).map(move |i| match self {
            Self::Fields(shape) => shape.lane(shape.live().nth(i).unwrap()),
            _ => ty,
        })
    }

    /// The lanes with a reference.
    pub(super) fn owner_lanes(self) -> Vec<usize> {
        match self {
            Self::Fields(shape) => shape.owner_lanes().collect(),
            _ => self.owner().then_some(0).into_iter().collect(),
        }
    }
    /// Whether the original plan has an ownership action for this operand.
    pub(super) fn owner(self) -> bool {
        matches!(
            self,
            Self::Boxed(_)
                | Self::RowVariant
                | Self::View(_)
                | Self::Closure
                | Self::Niche(_)
                | Self::Handle { .. }
                | Self::Slot
                | Self::Fields(_)
        )
    }
    pub(super) fn is_composite(self) -> bool {
        !matches!(self, Self::Scalar(_))
    }
}

/// The calling convention of one function, shared by both sides of a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::native_codegen) struct DirectCall {
    pub params: Vec<Pass>,
    pub result: Pass,
    /// Some value in the body or the signature is not a scalar.
    pub composite: bool,
    pub(super) borrowed: Vec<bool>,
    pub(super) heap: Option<std::sync::Arc<heap::Layout>>,
    pub registers: bool,
    /// Only the boundary is private: the body has a Slot frame all the same,
    /// for the reason given here, and finds its arguments there ([`boundary`]).
    pub(in crate::native_codegen) framed: Option<Exclusion>,
}

impl DirectCall {
    /// Zero-argument functions keep the five uniform pointers, because the
    /// JIT and the program entry may call them from outside.
    pub fn prefix(&self) -> usize {
        1 + usize::from(self.has_parent()) + usize::from(!self.registers)
    }
    /// Whether the callee receives the frame of its caller.
    pub(super) fn has_parent(&self) -> bool {
        self.heap.is_some() || self.framed.is_some()
    }
    pub fn uniform(&self) -> bool {
        self.params.is_empty()
    }
    /// Whether records of scalars may leave their boxes here.
    pub(super) fn accepts_fields(&self) -> bool {
        self.framed.is_some() || self.heap.as_ref().is_some_and(|h| !h.needs_fields)
    }

    /// Whether some record crosses without its box.
    fn unboxes(&self) -> bool {
        let mut all = self.params.iter().chain([&self.result]);
        all.any(|p| matches!(p, Pass::Fields(_)))
    }

    pub fn lanes(&self) -> impl Iterator<Item = Type> + '_ {
        self.params.iter().flat_map(|p| p.lanes())
    }
}

/// Why a function needs the Slot boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exclusion {
    /// A property of the function itself, with the representation at fault.
    Root(&'static str, Option<Repr>),
    /// Eligible on its own, but it calls this excluded function directly.
    Callee(String),
}

impl Exclusion {
    /// Explain the frame of the function that [`refusal`] is looking at.
    pub(in crate::native_codegen) fn report(&self) {
        refusal::working();
        let reason = match self {
            Self::Root(why, _) => *why,
            Self::Callee(_) => "framed-callee",
        };
        refusal::refuse(refusal::Pass::DirectCall, reason, || {
            let subject = match self {
                Self::Root(_, repr) => repr.map(|r| format!("{r:?}")).unwrap_or_default(),
                Self::Callee(name) => name.clone(),
            };
            (false, subject)
        });
    }
}

impl std::fmt::Display for Exclusion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Root(why, None) => write!(f, "root:{why}"),
            Self::Root(why, Some(repr)) => {
                let name = format!("{repr:?}");
                write!(f, "root:{why}/{}", name.split('(').next().unwrap())
            }
            Self::Callee(name) => write!(f, "callee:{name}"),
        }
    }
}

fn is_option(repr: Option<Repr>) -> bool {
    matches!(repr, Some(Repr::InlineOption(_) | Repr::NicheOption))
}

/// Whether the body only asks which variant the parameter `v` is. `used`
/// holds every operand of the function.
fn inspected(f: &Function, v: ValueId, used: &BTreeSet<ValueId>) -> bool {
    f.blocks.iter().all(|b| {
        let kind = &b.terminator.as_ref().unwrap().kind;
        b.instructions
            .iter()
            .all(|i| matches!(i.op, Op::IsVariant(..)) || !seq::operands(&i.op).contains(&v))
            && !matches!(kind, Exit::Return(x) if *x == v)
            && map::edges(kind).iter().all(|(e, selector)| {
                let params = &f.blocks[e.target.0].params;
                let payload = &params[..params.len() - e.args.len()];
                !e.args.contains(&v)
                    && (*selector != Some(v) || payload.iter().all(|d| !used.contains(&d.id)))
            })
    })
}

/// The first property of `f` alone that requires a Slot frame.
fn convention(
    f: &Function,
    plan: &abi::Frame,
    composite: bool,
    adapter: bool,
) -> Result<DirectCall, (&'static str, Option<Repr>)> {
    use Intrinsic::*;
    let repr = |v: &ValueId| plan.values.get(v).copied();
    let mut mixed = false;
    if adapter {
        return Err(("ad-adapter", None));
    }
    if f.declaration.is_some() {
        return Err(("declaration", None));
    }
    if f.lifted.is_some() {
        return Err(("closure", None));
    }
    if f.parallel_leaf() {
        return Err(("parallel-leaf", None));
    }
    if !f.signature.effects.operations.is_empty() {
        return Err(("effects", None));
    }
    let mut used = BTreeSet::new();
    for b in &f.blocks {
        used.extend(b.instructions.iter().flat_map(|i| seq::operands(&i.op)));
        used.extend(seq::exit_uses(&b.terminator.as_ref().unwrap().kind));
    }
    let params = f.blocks[0]
        .params
        .iter()
        .map(|d| {
            if composite && repr(&d.id) == Some(Repr::NicheOption) && inspected(f, d.id, &used) {
                mixed = true;
                return Ok(Pass::Presence);
            }
            let p = Pass::of(&d.ty, repr(&d.id), composite).ok_or(("parameter", repr(&d.id)))?;
            mixed |= p.is_composite();
            Ok(p)
        })
        .collect::<Result<Vec<_>, _>>()?;
    // A function that never returns has no value of its result type.
    let returned = f
        .blocks
        .iter()
        .find_map(|b| match b.terminator.as_ref().unwrap().kind {
            Exit::Return(v) => Some(v),
            _ => None,
        });
    let mut pass = |why, id: &ValueId, ty: &IrTy| {
        let p = Pass::of(ty, repr(id), composite).ok_or((why, repr(id)))?;
        mixed |= p.is_composite();
        Ok(p)
    };
    let result = match returned {
        Some(v) => pass("result", &v, &f.signature.result)?,
        None => Pass::of(&f.signature.result, None, composite).ok_or(("result", None))?,
    };
    // An outside caller supplies eight bytes for the result.
    if params.is_empty() && result.is_composite() {
        return Err(("external-entry", None));
    }
    for (n, block) in f.blocks.iter().enumerate() {
        for d in block.params.iter().filter(|_| n > 0) {
            // The payload of an inspected option. Nothing reads it, and no
            // other owner exists in this function, so it has no lane.
            if composite
                && !used.contains(&d.id)
                && repr(&d.id).is_some_and(|r| r.mode(false) == abi::PassMode::Own)
            {
                continue;
            }
            pass("block-parameter", &d.id, &d.ty)?;
        }
        for i in &block.instructions {
            pass("local", &i.result.id, &i.result.ty)?;
            let inline = match &i.op {
                Op::Literal(_)
                | Op::Not(_)
                | Op::Compare(..)
                | Op::CheckedAdd(..)
                | Op::CheckedSub(..)
                | Op::CheckedMul(..)
                | Op::CheckedDiv(..)
                | Op::CheckedRem(..)
                | Op::CheckedNeg(_)
                // Touches only the context and a Unit register (#897).
                | Op::NativeCallCheck(_)
                | Op::Call {
                    target: Callee::Direct(_),
                    ..
                } => true,
                Op::Intrinsic(op, _) if scalar::inline_intrinsic(*op) => true,
                Op::Variant(..) => {
                    repr(&i.result.id) == Some(Repr::EnumTag)
                        || composite && matches!(repr(&i.result.id), Some(Repr::InlineOption(_)))
                }
                Op::IsVariant(v, _) => {
                    repr(v) == Some(Repr::EnumTag) || composite && is_option(repr(v))
                }
                Op::Intrinsic(ValueEq | ValueCmp, args) => {
                    args.iter().all(|v| repr(v) == Some(Repr::EnumTag))
                }
                _ => false,
            };
            if !inline {
                return Err(("operation", None));
            }
        }
        match &block.terminator.as_ref().unwrap().kind {
            Exit::Jump(_)
            | Exit::TailJump(_)
            | Exit::Branch { .. }
            | Exit::Return(_)
            | Exit::Resume
            | Exit::Unreachable => {}
            Exit::Trap { code, .. } if code == "SHK-R001" => {}
            Exit::Switch { value, .. }
                if repr(value) == Some(Repr::EnumTag) || composite && is_option(repr(value)) => {}
            Exit::Trap { .. } => return Err(("trap", None)),
            Exit::Switch { value, .. } => return Err(("switch", repr(value))),
        }
    }
    Ok(DirectCall {
        borrowed: vec![true; params.len()],
        heap: None,
        registers: false,
        framed: None,
        params,
        result,
        composite: mixed,
    })
}

/// The private boundary of a function that keeps its Slot frame (#1254).
///
/// Loop copies, stores into rows and the kernels of the containers all work on
/// Slots, so a body with those is better off with a frame. Its callers still
/// need no box for a record which they only pass through: the entry puts each
/// argument into its Slot, a record without a box gives away its owners one by
/// one, and the exit releases whatever the body still has.
fn boundary(p: &Program<Function>, n: usize, plan: &abi::Frame) -> Option<DirectCall> {
    let f = &p.functions[n];
    if !plan.rc_elision
        || f.lifted.is_some()
        || f.declaration.is_some()
        || !plan.boundaries.is_empty()
        || f.signature.params.is_empty()
        || f.signature.params.iter().any(|p| p.local)
        // These have kernels, which read the Slots of a whole frame.
        || f.prelude_item().is_some()
        || crate::simd::native_kernel(&f.signature.item.name, f.signature.params.len()).is_some()
        || crate::native_codegen::columnar::kernel(p, f).is_some()
        || crate::native_codegen::sequence::kernel(p, f, true).is_some()
    {
        return None;
    }
    let mut result = None;
    for b in &f.blocks {
        let exit = &b.terminator.as_ref()?.kind;
        // The entry fills the Slots of its parameters only once.
        if matches!(exit, Exit::TailJump(_))
            || map::edges(exit).iter().any(|(e, _)| e.target.0 == 0)
        {
            return None;
        }
        if let Exit::Return(_) = exit {
            result = Some(fields::slot(p, &f.signature.result)?);
        }
    }
    let params = &f.blocks[0].params;
    let record = |ty: &IrTy| fields::Fields::of(p, ty).is_ok();
    let array = |d: &ir::core::Definition| matches!(d.ty, IrTy::Array(_));
    if !params.iter().any(|d| record(&d.ty) || array(d)) && !record(&f.signature.result) {
        return None;
    }
    Some(DirectCall {
        params: params
            .iter()
            .map(|d| fields::slot(p, &d.ty))
            .collect::<Option<_>>()?,
        result: result?,
        composite: true,
        borrowed: params.iter().map(|d| plan.accepts_pin(d.id)).collect(),
        heap: None,
        registers: false,
        framed: Some(Exclusion::Root("unboxed-boundary", None)),
    })
}

/// Give every other function its [`boundary`], if it can have one. `calls` are
/// closed already, so no function without a frame calls any of these.
fn bound(
    p: &Program<Function>,
    plans: &[abi::Frame],
    dynamic: &BTreeSet<usize>,
    calls: &mut [Result<DirectCall, Exclusion>],
) {
    for (n, call) in calls.iter_mut().enumerate() {
        // The uniform entry of a method shares its records with the body.
        if let Err(why) = call
            && !dynamic.contains(&n)
            && let Some(mut boundary) = boundary(p, n, &plans[n])
        {
            boundary.framed = Some(why.clone());
            *call = Ok(boundary);
        }
    }
}

/// Compute the closed subset of functions that can run without a Slot frame.
/// Exclusions propagate to callers, so a recursive group stays or falls as a
/// whole. Mixed-use methods get a separate uniform entry for the vtable.
/// `loops` tells whether array loops have versioned copies in this module.
///
/// This is the first step, with every record still in its box.
pub(in crate::native_codegen) fn conventions(
    p: &Program<Function>,
    heap_calls: bool,
    plans: &[abi::Frame],
    composite: bool,
    loops: bool,
    is_adapter: impl Fn(usize) -> bool,
) -> Vec<Result<DirectCall, Exclusion>> {
    let funcs = &p.functions;
    let callers = callers(p);
    let mut out: Vec<_> = funcs
        .iter()
        .zip(plans)
        .enumerate()
        .map(|(n, (f, plan))| {
            let adapter = is_adapter(n);
            convention(f, plan, composite, adapter).or_else(|(why, r)| {
                if heap_calls
                    && composite
                    && let Some(call) = heap::convention(p, n, plan, adapter, loops)
                {
                    return Ok(call);
                }
                Err(Exclusion::Root(why, r))
            })
        })
        .collect();
    let mut dynamic = BTreeSet::new();
    for f in funcs {
        for i in f.blocks.iter().flat_map(|b| &b.instructions) {
            if let Op::MakeDyn { methods, .. } = &i.op {
                dynamic.extend(methods.iter().map(|id| id.0));
            }
        }
    }
    // Carry the parent chunk through the whole component, including
    // functions which only forward scalar and immediate arguments.
    let mut heap_work: Vec<_> = (0..funcs.len())
        .filter(|&id| out[id].as_ref().is_ok_and(|c| c.heap.is_some()))
        .collect();
    while let Some(id) = heap_work.pop() {
        for &n in &callers[id] {
            if out[n].as_ref().is_ok_and(|c| c.heap.is_none()) {
                out[n] = heap::convention(p, n, &plans[n], is_adapter(n), loops)
                    .ok_or_else(|| Exclusion::Callee(funcs[id].signature.item.name.clone()));
                if out[n].is_ok() {
                    heap_work.push(n);
                }
            }
        }
    }
    // Mixed-use methods also have a uniform vtable entry. That body
    // receives real boxes and must return real boxes, so never share a
    // virtual parameter or result with it.
    for &id in &dynamic {
        if callers[id].is_empty() || out[id].as_ref().is_ok_and(|c| c.heap.is_some()) {
            out[id] = Err(Exclusion::Root("dynamic-method", None));
        }
    }
    propagate(funcs, &callers, &mut out);
    if heap_calls && composite && !(0..funcs.len()).any(is_adapter) {
        bound(p, plans, &dynamic, &mut out);
    }
    out
}

fn callers(p: &Program<Function>) -> Vec<Vec<usize>> {
    let mut callers = vec![vec![]; p.functions.len()];
    for (n, f) in p.functions.iter().enumerate() {
        for i in f.blocks.iter().flat_map(|b| &b.instructions) {
            if let Op::Call {
                target: Callee::Direct(id),
                ..
            } = i.op
            {
                callers[id.0].push(n);
            }
        }
    }
    callers
}

fn propagate(
    funcs: &[Function],
    callers: &[Vec<usize>],
    out: &mut [Result<DirectCall, Exclusion>],
) {
    let mut work: Vec<_> = (0..funcs.len()).filter(|&n| out[n].is_err()).collect();
    while let Some(id) = work.pop() {
        for &n in &callers[id] {
            if out[n].is_ok() {
                out[n] = Err(Exclusion::Callee(funcs[id].signature.item.name.clone()));
                work.push(n);
            }
        }
    }
}

/// The functions of closures, handlers and trait objects.
pub(super) fn indirect<'a>(blocks: impl Iterator<Item = &'a BasicBlock>) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    for i in blocks.flat_map(|b| &b.instructions) {
        match &i.op {
            Op::Closure(id, _) => {
                out.insert(id.0);
            }
            Op::MakeDyn { methods, .. } => out.extend(methods.iter().map(|id| id.0)),
            _ => {}
        }
    }
    out
}

/// Whether an operation may run closures of the program before it returns. Only
/// handlers and the host can: these kernels just move a value or read a clock,
/// and no handler can take their place. Anything unknown counts.
fn calls_back(op: &ir::Operation) -> bool {
    let kernels = [
        "$cell.get",
        "$cell.set",
        "$cell.take",
        "Clock.monotonic_nanos",
        "Clock.now_millis",
    ];
    op.handleable() || !kernels.contains(&op.item.name.as_str())
}

/// Whether more than one activation of `n` can exist at a time.
fn recurs(p: &Program<Function>, indirect: &BTreeSet<usize>, n: usize) -> bool {
    let mut seen = BTreeSet::new();
    let mut work = vec![n];
    while let Some(k) = work.pop() {
        for i in p.functions[k].blocks.iter().flat_map(|b| &b.instructions) {
            let next = match &i.op {
                Op::Call {
                    target: Callee::Direct(id),
                    ..
                } => vec![id.0],
                Op::Perform(op, _) if !calls_back(&p.operations[op.0]) => continue,
                // Runtime operations also call closures.
                Op::Call { .. } | Op::Handle(..) | Op::HandleGroup(..) | Op::Perform(..) => {
                    indirect.iter().copied().collect()
                }
                _ => continue,
            };
            if next.contains(&n) {
                return true;
            }
            work.extend(next.into_iter().filter(|&k| seen.insert(k)));
        }
    }
    false
}

/// The stack of every framed function beyond the budget of a recursion.
pub(super) fn crowded(
    p: &Program<Function>,
    calls: &[Result<DirectCall, Exclusion>],
    shapes: &[fields::Shapes],
) -> BTreeMap<usize, usize> {
    let funcs = &p.functions;
    let mut out = BTreeMap::new();
    let indirect = LazyCell::new(|| indirect(funcs.iter().flat_map(|f| &f.blocks)));
    for (n, f) in funcs.iter().enumerate() {
        if calls[n].as_ref().map_or(true, |c| c.framed.is_some()) {
            let own = calls[n].as_ref().ok();
            let bytes = heap::framed_stack(f, own, &shapes[n], calls);
            if heap::over_budget(bytes) && recurs(p, &indirect, n) {
                out.insert(n, bytes);
            }
        }
    }
    out
}

/// What [`direct_calls`] selects: the conventions, the unboxed records of each
/// function, and the functions which have no stack for wide ones.
pub(in crate::native_codegen) type Selection = (
    Vec<Result<DirectCall, Exclusion>>,
    Vec<fields::Shapes>,
    BTreeSet<usize>,
);

/// Choose the records that leave their boxes, for the [`conventions`] of `p`.
/// `value_ops` lets framed functions edit keyed heaps in place.
pub(in crate::native_codegen) fn direct_calls(
    p: &Program<Function>,
    mut out: Vec<Result<DirectCall, Exclusion>>,
    max_results: usize,
    plans: &[abi::Frame],
    composite: bool,
    heap_calls: bool,
    value_ops: bool,
) -> Selection {
    let funcs = &p.functions;
    let callers = callers(p);
    // Rejecting an oversized layout can invalidate callers and other
    // field flows. Re-solve from boxed conventions until the set is closed.
    // A function without the stack for wide records first falls back to those
    // that fit the registers, then its callees do, and only then it gets a
    // frame: that would exclude its callers as well.
    let (mut narrow, mut callees) = (BTreeSet::new(), BTreeSet::new());
    let indirect = LazyCell::new(|| indirect(funcs.iter().flat_map(|f| &f.blocks)));
    let mut shed = BTreeMap::new();
    let mut single = BTreeMap::new();
    // Keep the private boundaries apart: for its callers, a function with one
    // has a frame like any other.
    let mut boundaries = BTreeMap::new();
    for (n, call) in out.iter_mut().enumerate() {
        if let Ok(framed) = call
            && let Some(why) = framed.framed.clone()
        {
            boundaries.extend(std::mem::replace(call, Err(why)).ok().map(|c| (n, c)));
        }
    }
    loop {
        // Only the last round splits fields, and it can skip `fields::select`.
        // What an earlier round left in a box stays there.
        refusal::withdraw(refusal::Pass::Fields);
        propagate(funcs, &callers, &mut out);
        let mut selected = out.clone();
        // So has one that lost its own convention in an earlier round.
        for (&n, boundary) in &boundaries {
            if let Err(why) = &selected[n] {
                let framed = Some(why.clone());
                selected[n] = Ok(DirectCall {
                    framed,
                    ..boundary.clone()
                });
            }
        }
        // Joins and heap items of framed functions need no direct call.
        let shapes = if heap_calls && composite {
            let narrow = |n| narrow.contains(&n) || callees.contains(&n);
            fields::select(p, plans, &mut selected, value_ops, narrow, &shed)
        } else {
            vec![fields::Shapes::new(); funcs.len()]
        };
        for call in &mut selected {
            // Without an unboxed record or an array it has nothing to offer.
            if let Ok(c) = call
                && !c.unboxes()
                && !c.params.iter().any(|p| matches!(p, Pass::View(4 | 16)))
                && let Some(why) = c.framed.take()
            {
                *call = Err(why);
            }
        }
        for call in selected.iter_mut().flatten() {
            call.registers =
                composite && !call.uniform() && call.result.lanes().count() <= max_results;
        }
        let mut changed = false;
        let mut failed = BTreeSet::new();
        for (id, call) in selected.iter_mut().enumerate() {
            if let Ok(call) = call
                && let Some(layout) = &mut call.heap
                && !std::sync::Arc::make_mut(layout).finish(&plans[id], call.result)
            {
                changed = true;
                failed.insert(id);
                // The boxes of a caller without the stack for wide records can
                // be at fault. It would lose its convention with this function.
                let mut blamed = false;
                for &n in &callers[id] {
                    if out[n].is_ok() && narrow.remove(&n) {
                        out[n] = Err(Exclusion::Root("stack-budget", None));
                        blamed = true;
                    }
                }
                if blamed {
                    callees.clear();
                } else {
                    out[id] = Err(Exclusion::Root("aggregate-layout", None));
                }
            }
        }
        for (id, f) in funcs.iter().enumerate() {
            // The stack of a function without a layout means nothing.
            if !failed.contains(&id)
                && out[id].is_ok()
                && let Ok(call) = &selected[id]
                && let Some(layout) = &call.heap
                && !layout.fits_stack(f, &plans[id], &call.params, &selected, heap::BUDGET)
                && !(*single
                    .entry(id)
                    .or_insert_with(|| !recurs(p, &indirect, id))
                    && layout.fits_stack(
                        f,
                        &plans[id],
                        &call.params,
                        &selected,
                        heap::SINGLE_BUDGET,
                    ))
            {
                changed = true;
                if narrow.insert(id) {
                    continue;
                }
                let mut wide = false;
                for i in f.blocks.iter().flat_map(|b| &b.instructions) {
                    if let Op::Call {
                        target: Callee::Direct(callee),
                        ..
                    } = i.op
                    {
                        wide |= callees.insert(callee.0);
                    }
                }
                if !wide {
                    out[id] = Err(Exclusion::Root("stack-budget", None));
                    narrow.remove(&id);
                    // That did not help, so the callees need not suffer.
                    callees.clear();
                }
            }
        }
        if !changed {
            // Boxes of a framed function are in its Slots, as before.
            for n in crowded(p, &selected, &shapes).into_keys() {
                let wide = shapes[n].values().any(|s| s.len() > fields::REGISTER_WORDS);
                if wide && narrow.insert(n) {
                    changed = true;
                    continue;
                }
                // Then its private calls may not cost any stack either. Those
                // which only save the Slots of arrays go first.
                let calls = funcs[n].blocks.iter().flat_map(|b| &b.instructions);
                let callees = calls.filter_map(|i| match i.op {
                    Op::Call {
                        target: Callee::Direct(id),
                        ..
                    } => Some(id.0),
                    _ => None,
                });
                let all: BTreeSet<_> = callees.chain([n]).collect();
                let mut dropped = false;
                for records in [false, true] {
                    for k in &all {
                        let framed = selected[*k]
                            .as_ref()
                            .is_ok_and(|c| c.framed.is_some() && c.unboxes() == records);
                        dropped |= framed && boundaries.remove(k).is_some();
                    }
                    if dropped {
                        break;
                    }
                }
                // What is left are records of its own, each of them narrow.
                // Those with several owners go back to their boxes: first the
                // joins, then also what it builds or gets from a callee.
                if !dropped {
                    let joins = funcs[n].blocks.iter().skip(1).flat_map(|b| &b.params);
                    let joins: BTreeSet<_> = joins.map(|d| d.id).collect();
                    let shared = shapes[n].iter().filter(|(_, s)| s.shared());
                    let shared: Vec<_> = shared.map(|(v, _)| v).collect();
                    let next = match shed.get(&n) {
                        _ if shared.is_empty() => None,
                        None if shared.iter().any(|v| joins.contains(v)) => {
                            Some(fields::Shed::Joins)
                        }
                        Some(fields::Shed::All) => None,
                        _ => Some(fields::Shed::All),
                    };
                    dropped = next.is_some();
                    shed.extend(next.map(|s| (n, s)));
                }
                changed |= dropped;
            }
        }
        if !changed {
            narrow.extend(callees);
            return (selected, shapes, narrow);
        }
    }
}

/// An option in the registers of a frameless function. An inspected
/// `NicheOption` has no payload here.
#[derive(Clone, Copy)]
pub(super) struct Pair {
    tag: Variable,
    pub(super) payload: Option<Variable>,
}

pub(super) fn pairs(
    b: &mut FunctionBuilder<'_>,
    plan: &abi::Frame,
    layout: Option<&heap::Layout>,
) -> BTreeMap<ValueId, Pair> {
    let mut out = BTreeMap::new();
    for (&id, repr) in &plan.values {
        let lane = match repr {
            // Its owner is the tag.
            Repr::NicheOption if layout.is_some() => continue,
            Repr::InlineOption(lane) => lane.is_some(),
            Repr::NicheOption => false,
            Repr::InlineResult(_) => true,
            _ => continue,
        };
        let tag = b.declare_var(I64);
        let payload = lane.then(|| b.declare_var(I64));
        out.insert(id, Pair { tag, payload });
    }
    out
}

/// The most result lanes of any direct call in `f`.
pub(super) fn result_lanes(f: &Function, direct: &[Option<DirectCall>]) -> usize {
    let calls = f.blocks.iter().flat_map(|b| &b.instructions);
    let lanes = calls.filter_map(|i| match &i.op {
        Op::Call {
            target: Callee::Direct(id),
            ..
        } => Some(
            direct[id.0]
                .as_ref()
                .filter(|c| !c.registers)?
                .result
                .lanes()
                .count(),
        ),
        _ => None,
    });
    lanes.max().unwrap_or(0)
}

/// The lanes of one value, in the order of [`Pass::lanes`].
type Lanes = (Value, Option<Value>);

impl<M: Module> Slots<'_, '_, M> {
    pub(super) fn lanes(&mut self, id: ValueId, pass: Pass) -> Vec<Value> {
        match pass {
            Pass::Scalar(_) => vec![self.read(id)],
            // `inner != 0`, from the Slot of a caller with a frame.
            Pass::Presence => vec![self.tag(id, Repr::NicheOption)],
            Pass::Option { .. } | Pass::Result(_) => {
                if let Some(p) = self.pairs.get(&id).copied() {
                    let b = &mut self.body.b;
                    let mut values = vec![b.use_var(p.tag)];
                    values.extend(p.payload.map(|v| b.use_var(v)));
                    values
                } else {
                    self.unpack_slot(id, pass)
                }
            }
            Pass::Fields(shape) => self.field_lanes(id, shape),
            _ => self.bundle(id, pass),
        }
    }

    pub(super) fn define_pair(&mut self, id: ValueId, (tag, payload): Lanes) {
        let p = self.pairs[&id];
        self.body.b.def_var(p.tag, tag);
        if let Some(var) = p.payload {
            self.body.b.def_var(var, payload.unwrap());
        }
    }

    pub(super) fn pair_tag(&mut self, id: ValueId) -> Option<Value> {
        let p = self.pairs.get(&id)?;
        Some(self.body.b.use_var(p.tag))
    }

    /// The payload word of an option or result which holds `id`.
    fn bits(&mut self, id: ValueId) -> Value {
        let value = self.read(id);
        let b = &mut self.body.b;
        if b.func.dfg.value_type(value) == F64 {
            b.ins().bitcast(I64, MemFlagsData::new(), value)
        } else {
            value
        }
    }

    /// The register value of the payload `id`, from the word of its pair. A
    /// `Unit` payload has no word.
    pub(super) fn payload(&mut self, id: ValueId, pair: Pair) -> Value {
        let float = self.regs[&id].ty == F64;
        let b = &mut self.body.b;
        match pair.payload {
            Some(var) => {
                let word = b.use_var(var);
                if float {
                    b.ins().bitcast(F64, MemFlagsData::new(), word)
                } else {
                    word
                }
            }
            None => b.ins().iconst(I64, 0),
        }
    }

    /// `None` or `Some(scalar)` in registers. False for anything else.
    pub(super) fn pair_variant(&mut self, i: &Instruction) -> bool {
        let Op::Variant(tag, args) = &i.op else {
            return false;
        };
        let Some(&p) = self.pairs.get(&i.result.id) else {
            return false;
        };
        let payload = p.payload.map(|_| match args.as_slice() {
            [] => self.body.b.ins().iconst(I64, 0),
            [v] => self.bits(*v),
            _ => unreachable!("verified option"),
        });
        let tag = self.body.b.ins().iconst(I64, tag.0 as i64);
        self.define_pair(i.result.id, (tag, payload));
        true
    }

    /// Restore every field of the Slot that opcode 32 would have written.
    /// The target may still hold the bits of an earlier immediate (#609).
    fn store_option(&mut self, id: ValueId, kind: i64, (tag, payload): Lanes) -> Result<(), Error> {
        let names = self.body.option_names()?;
        let at = self.address(id);
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        let zero = b.ins().iconst(I64, 0);
        let none = b.ins().iconst(I32, 0);
        let (inline, empty) = (b.ins().iconst(I32, INLINE), b.ins().iconst(I32, TAG));
        let outer = b.ins().select(tag, inline, empty);
        let some = b.ins().iconst(I32, kind);
        let inner = b.ins().select(tag, some, none);
        let offset = b.ins().ishl_imm_u(tag, 3);
        let name = b.ins().iadd(names, offset);
        b.ins().store(flags, tag, at, 0);
        b.ins().store(flags, outer, at, KIND);
        b.ins().store(flags, none, at, BORROWED);
        b.ins().store(flags, inner, at, INNER);
        b.ins().store(flags, zero, at, OWNER);
        b.ins().store(flags, name, at, PTR);
        b.ins().store(flags, payload.unwrap_or(zero), at, PAYLOAD);
        Ok(())
    }

    pub(super) fn direct_call(
        &mut self,
        id: FuncId,
        call: &DirectCall,
        inst: &Instruction,
        step: &abi::Step,
        failure: Block,
        wrapper: bool,
    ) -> Result<(), Error> {
        let Op::Call { args, .. } = &inst.op else {
            unreachable!()
        };
        let ctx = self.body.ctx;
        let mut argv = vec![ctx];
        if call.has_parent() {
            argv.push(self.frame);
        }
        let area = if call.registers {
            None
        } else {
            let b = &mut self.body.b;
            let mut area = |lanes: usize| {
                b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8 * lanes as u32,
                    3,
                ))
            };
            let slot = match self.shared_lanes {
                Some(lanes) => *self.result_area.get_or_insert_with(|| area(lanes)),
                None => area(call.result.lanes().count()),
            };
            if call.uniform() {
                let null = b.ins().iconst(I64, 0);
                argv.extend([null, null]);
            }
            argv.push(b.ins().stack_addr(I64, slot, 0));
            Some(slot)
        };
        // Snapshot every argument before consuming even one of them.
        for (&v, &pass) in args.iter().zip(&call.params) {
            match pass {
                Pass::Fields(shape) => argv.extend(self.field_args(v, shape)),
                _ => argv.extend(self.lanes(v, pass)),
            }
        }
        if self.body.rt.instrument || call.uniform() {
            argv.push(self.counts);
        }
        let mut actions = step.args.iter();
        let mut deferred = vec![];
        let mut at = call.prefix();
        for ((&v, &pass), &pin) in args.iter().zip(&call.params).zip(&call.borrowed) {
            if pass.owner() || pass == Pass::Presence {
                let moved = actions.next() == Some(&Action::Move(v));
                let owners = pass.owner_lanes();
                if owners.is_empty() {
                    // Scalar fields and Presence need no RC. A box at the caller
                    // still owns its reference until the call has completed.
                    if moved && !self.fields.contains_key(&v) {
                        deferred.push(v);
                    }
                    at += pass.lanes().count();
                    continue;
                }
                if pin {
                    if moved && !self.loans.contains(&v) {
                        deferred.push(v);
                    }
                } else if moved
                    && args
                        .iter()
                        .zip(&call.borrowed)
                        .any(|(&other, &borrow)| other == v && borrow)
                {
                    // A sibling argument still borrows the caller's reference.
                    // The callee can consume this copy before its final read.
                    for owner in owners {
                        self.retain_owner(argv[at + owner]);
                    }
                    deferred.push(v);
                } else if moved {
                    self.forget(v);
                } else if !self.literals.contains(&v) {
                    for owner in owners {
                        self.retain_owner(argv[at + owner]);
                    }
                }
            }
            at += pass.lanes().count();
        }
        let r = self.body.m.declare_func_in_func(id, self.body.b.func);
        let invoke = self.body.b.ins().call(r, &argv);
        let values = self.body.b.inst_results(invoke).to_vec();
        if !wrapper {
            self.body.b.ins().store(
                MemFlagsData::new(),
                self.body.frame,
                ctx,
                self.body.rt.layout.frame_offset,
            );
        }
        self.check(values[0], failure);
        let values = if let Some(slot) = area {
            call.result
                .lanes()
                .enumerate()
                .map(|(i, ty)| self.body.b.ins().stack_load(I64, ty, slot, 8 * i as i32))
                .collect()
        } else {
            values[1..].to_vec()
        };
        let dst = inst.result.id;
        match call.result {
            Pass::Option { kind, .. } if !self.pairs.contains_key(&dst) => {
                self.store_option(dst, kind, (values[0], values.get(1).copied()))?;
            }
            Pass::Result(_)
            | Pass::Boxed(_)
            | Pass::RowVariant
            | Pass::View(_)
            | Pass::Closure
            | Pass::Niche(_)
            | Pass::Handle { .. }
            | Pass::Slot
                if self.heap.is_none() =>
            {
                let at = self.address(dst);
                self.materialize(at, call.result, &values)?;
            }
            _ => self.bind(dst, call.result, &values),
        }
        if self.heap.is_some() {
            for v in deferred {
                self.drop_owner(v);
            }
            Ok(())
        } else {
            self.transfer(&[], &[], 0, &deferred, &[], &[])
        }
    }

    pub(super) fn bind(&mut self, id: ValueId, pass: Pass, lanes: &[Value]) {
        match pass {
            Pass::Scalar(_) => self.define(id, lanes[0]),
            Pass::Fields(shape) => self.bind_fields(id, shape, lanes),
            Pass::Option { .. } | Pass::Result(_) | Pass::Presence => {
                self.define_pair(id, (lanes[0], lanes.get(1).copied()))
            }
            _ => {
                let (_, vars) = &self.heap.as_ref().unwrap().vars[&id];
                for (&var, &lane) in vars.iter().zip(lanes) {
                    self.body.b.def_var(var, lane);
                }
            }
        }
    }

    pub(super) fn direct_entry(
        &mut self,
        call: &DirectCall,
        params: &[ValueId],
        mut lanes: &[Value],
    ) {
        for (&id, &pass) in params.iter().zip(&call.params) {
            let (own, rest) = lanes.split_at(pass.lanes().count());
            match pass {
                Pass::Fields(shape) => self.field_entry(id, shape, own),
                _ => self.bind(id, pass, own),
            }
            lanes = rest;
        }
    }

    /// Put the arguments of a private [`boundary`] where the body of a framed
    /// function expects them. Like `shiki_rt_frame`, mark what the caller still
    /// owns. A record without a box lends its owners instead: see `loans`.
    pub(super) fn framed_entry(
        &mut self,
        call: &DirectCall,
        params: &[ValueId],
        mut lanes: &[Value],
    ) -> Result<(), Error> {
        for ((&id, &pass), &pin) in params.iter().zip(&call.params).zip(&call.borrowed) {
            let (own, rest) = lanes.split_at(pass.lanes().count());
            lanes = rest;
            match pass {
                Pass::Fields(shape) => self.field_entry(id, shape, own),
                Pass::Scalar(_) => self.define(id, own[0]),
                _ => {
                    let at = self.address(id);
                    self.materialize(at, pass, own)?;
                    if pin && pass.owner() {
                        let one = self.body.number(1);
                        let b = &mut self.body.b;
                        b.ins().store(MemFlagsData::new(), one, at, BORROWED);
                    }
                }
            }
        }
        Ok(())
    }

    /// The result of a private [`boundary`]. The exit of the frame then
    /// releases everything else, so leave it nothing that the caller gets.
    pub(super) fn framed_return(&mut self, call: &DirectCall, v: ValueId, out: Value, moved: bool) {
        self.direct_return(call, v, out);
        let owners = call.result.owner_lanes();
        if owners.is_empty() || self.literals.contains(&v) {
            return;
        }
        if moved && !self.loans.contains(&v) {
            self.forget(v);
        } else {
            let lanes = self.lanes(v, call.result);
            for i in owners {
                self.retain_owner(lanes[i]);
            }
        }
    }

    pub(super) fn direct_return(&mut self, call: &DirectCall, v: ValueId, out: Value) {
        let lanes = self.lanes(v, call.result);
        for (i, lane) in lanes.into_iter().enumerate() {
            if call.registers {
                self.body.b.def_var(self.returns[i], lane);
            } else {
                self.body
                    .b
                    .ins()
                    .store(MemFlagsData::new(), lane, out, 8 * i as i32);
            }
        }
    }

    /// One edge of a frameless function: a parallel copy of registers only.
    /// Read everything before the first definition, as `shiki_rt_edge` does.
    pub(super) fn direct_edge(
        &mut self,
        f: &Function,
        e: &crate::ir::core::Edge,
        selector: Option<ValueId>,
        unused: &BTreeSet<ValueId>,
    ) {
        let params = &f.blocks[e.target.0].params;
        let payload = params.len() - e.args.len();
        let mut copies: Vec<(ValueId, Lanes)> = vec![];
        for d in params[..payload].iter() {
            // The unread payload of an inspected `NicheOption`.
            if unused.contains(&d.id) || !self.regs.contains_key(&d.id) {
                continue;
            }
            // `Some` has one field. A `Unit` payload has no lane.
            let value = self.payload(d.id, self.pairs[&selector.unwrap()]);
            copies.push((d.id, (value, None)));
        }
        for (d, &v) in params[payload..].iter().zip(&e.args) {
            let value = if let Some(p) = self.pairs.get(&v).copied() {
                let b = &mut self.body.b;
                (b.use_var(p.tag), p.payload.map(|x| b.use_var(x)))
            } else {
                (self.edge_value(d.id, v), None)
            };
            copies.push((d.id, value));
        }
        for (id, value) in copies {
            if self.pairs.contains_key(&id) {
                self.define_pair(id, value);
            } else {
                self.define(id, value.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn direct_calls(
        p: &Program<Function>,
        heap_calls: bool,
        max_results: usize,
        plans: &[abi::Frame],
        composite: bool,
        value_ops: bool,
        loops: bool,
        is_adapter: impl Fn(usize) -> bool,
    ) -> (Vec<Result<DirectCall, Exclusion>>, Vec<fields::Shapes>) {
        let out = conventions(p, heap_calls, plans, composite, loops, is_adapter);
        let (calls, shapes, _) =
            super::direct_calls(p, out, max_results, plans, composite, heap_calls, value_ops);
        (calls, shapes)
    }

    fn core(src: &str) -> Program<Function> {
        let ast = shiki_syntax::parse(src).unwrap();
        let checked = crate::check(&ast).unwrap();
        ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap()
    }

    #[test]
    fn enum_tags_take_one_register_lane() {
        let p = core(
            r#"
enum Dir { Up, Down }
fn flip(d: Dir) -> Dir { match d { Dir.Up => Dir.Down, Dir.Down => Dir.Up } }
fn main() effects { Console } { println(flip(Dir.Up)) }
"#,
        );
        let plan = abi::lower(&ir::verify(&p).unwrap()).unwrap();
        let (calls, _) = direct_calls(&p, true, 1, &plan.functions, true, true, true, |_| false);
        let flip = p
            .functions
            .iter()
            .position(|f| f.signature.item.name == "flip")
            .unwrap();
        let call = calls[flip].as_ref().unwrap();
        assert!(call.registers);
        assert!(matches!(call.result, Pass::Scalar(I64)));
        assert!(matches!(&call.params[..], [Pass::Scalar(I64)]));
    }

    #[test]
    fn status_leaves_one_integer_result_on_both_x86_64_abis() {
        let p = core(
            r#"
fn one(x: Int) -> Int { x + 1 }
fn two(x: Int) -> Option[Int] { Some(x) }
fn four(x: Int) -> (Int,Int,Int,Int) { (x,x,x,x) }
fn five(x: Int) -> (Int,Int,Int,Int,Int) { (x,x,x,x,x) }
fn main() effects { Console } {
  let (a,b,c,d) = four(3)
  let (j,k,l,m,n) = five(4)
  println(a + b + c + d + j + k + l + m + n)
}
"#,
        );
        let plan = abi::lower(&ir::verify(&p).unwrap()).unwrap();
        for (target, limit) in [
            ("x86_64-unknown-linux-gnu", 1),
            (X64_MSVC, 1),
            ("aarch64-apple-darwin", 4),
            ("aarch64-unknown-linux-gnu", 4),
        ] {
            let (calls, _) = direct_calls(
                &p,
                true,
                direct_result_limit(target),
                &plan.functions,
                true,
                true,
                true,
                |_| false,
            );
            for (name, lanes) in [("one", 1), ("two", 2), ("four", 4), ("five", 5)] {
                let n = p
                    .functions
                    .iter()
                    .position(|f| f.signature.item.name == name)
                    .unwrap();
                let call = calls[n].as_ref().unwrap();
                assert_eq!(call.result.lanes().count(), lanes);
                assert_eq!(call.registers, lanes <= limit, "{target} {name}");
                assert_eq!(
                    call.prefix(),
                    1 + usize::from(call.heap.is_some()) + usize::from(lanes > limit)
                );
            }
        }
    }

    #[test]
    fn typed_field_layouts_are_shared_by_both_sides_and_bounded() {
        let p = core(
            r#"
struct Vec3 { x: F64, y: F64, z: F32 }
struct Ray { orig: Vec3, dir: Vec3 }
fn ray(x: F64) -> Ray {
  let v = Vec3 { x: x, y: -0.0, z: x.to_f32() }
  Ray { orig: v, dir: v }
}
fn first(r: Ray) -> Vec3 { r.orig }
fn mixed(n: Int, a: Array[Int]) -> (Int, F64, Bool, Char, Array[Int]) {
  (n, 1.0, false, 'a', a)
}
fn escapes(x: F64) -> Vec3 { Vec3 { x: x, y: 0.0, z: x.to_f32() } }
fn main() effects { Console } {
  let v = first(ray(1.0))
  let (n, x, b, c, a) = mixed(1, [7])
  println((v.x, n, x, b, c, a, escapes(2.0)))
}
"#,
        );
        let verified = ir::verify(&p).unwrap();
        let mut plan = abi::lower(&verified).unwrap();
        abi::plan_moves(&verified, &mut plan);
        abi::plan_reuse(&verified, &mut plan);
        for target in [
            "x86_64-unknown-linux-gnu",
            X64_MSVC,
            "aarch64-apple-darwin",
            "aarch64-unknown-linux-gnu",
        ] {
            let limit = direct_result_limit(target);
            let (calls, _) =
                direct_calls(&p, true, limit, &plan.functions, true, true, true, |_| {
                    false
                });
            let get = |name: &str| {
                let id = p
                    .functions
                    .iter()
                    .position(|f| f.signature.item.name == name)
                    .unwrap();
                calls[id].as_ref().unwrap()
            };
            let ray = get("ray");
            assert_eq!(ray.result.lanes().collect::<Vec<_>>(), [F64; 6]);
            assert!(!ray.registers);
            let first = get("first");
            // Only the half that `first` reads, of the same shape.
            assert_eq!(first.params[0].lanes().collect::<Vec<_>>(), [F64; 3]);
            let (Pass::Fields(part), Pass::Fields(all)) = (first.params[0], ray.result) else {
                panic!("{first:?}");
            };
            assert_eq!((part.len(), part.live().count()), (all.len(), 3));
            assert_eq!(first.result.lanes().collect::<Vec<_>>(), [F64; 3]);
            assert_eq!(first.registers, limit >= 3);
            let mixed = get("mixed");
            assert_eq!(
                mixed.result.lanes().collect::<Vec<_>>(),
                [I64, F64, I64, I64, I64, I64, I64]
            );
            assert_eq!(mixed.result.owner_lanes(), [4]);
            assert!(!mixed.registers);
            assert!(matches!(get("escapes").result, Pass::Boxed(_)));

            // Exercise actual register assignment and the area-based return
            // path on every ISA included in this Cranelift build.
            if let Ok(builder) = isa::lookup_by_name(target) {
                let isa = finish_object_isa(builder, true).unwrap();
                let bytes =
                    bridge_object_with_isa(&verified, |_, _| Ok(vec![]), None, false, true, isa)
                        .unwrap();
                assert!(!bytes.is_empty(), "{target}");
            }
        }
    }

    #[test]
    fn field_selection_passes_live_words_and_every_owner() {
        let p = core(
            r#"
struct V { x: F64, y: F64, z: F64 }
struct A { x: Array[Int], y: Array[Int] }
fn sample(a: V, b: V, c: V) -> F64 { a.x + b.y + c.z }
fn share(a: Array[Int]) -> A { A { x: a, y: a } }
fn main() effects { Console } {
  let v = V { x: 1.0, y: 2.0, z: 3.0 }
  println((sample(v, v, v), share([1]).x))
}
"#,
        );
        let verified = ir::verify(&p).unwrap();
        let mut plan = abi::lower(&verified).unwrap();
        abi::plan_moves(&verified, &mut plan);
        let (calls, _) = direct_calls(&p, true, 4, &plan.functions, true, true, true, |_| false);
        for (f, call) in p.functions.iter().zip(calls) {
            match f.signature.item.name.as_str() {
                "sample" => {
                    let call = call.unwrap();
                    assert_eq!(call.lanes().collect::<Vec<_>>(), [F64; 3]);
                    assert!(call.params.iter().all(|p| matches!(p, Pass::Fields(_))));
                }
                // One array in two fields is one owner for each of them.
                "share" => {
                    let result = call.unwrap().result;
                    assert!(matches!(result, Pass::Fields(_)));
                    assert_eq!(result.owner_lanes(), [0, 3]);
                }
                _ => {}
            }
        }
    }

    /// #1263: a loop excludes all of these from running without a frame.
    #[test]
    fn framed_functions_take_states_and_arrays_over_a_private_boundary() {
        let p = core(
            r#"
struct S { a: Array[Int], b: Array[Int], c: Array[F64], n: Int }
struct Row { x: F64, y: F64 }
fn join(s: S, t: S, k: Int) -> S {
  let mut u = s
  for i in 0..<k { u = if i % 2 == 0 { t } else { S { a: u.b, b: u.a, c: u.c, n: u.n + i } } }
  bump(u, k)
}
fn bump(s: S, k: Int) -> S {
  let mut a = s.a
  for i in 0..<a.len() { a[i] = a[i] + k }
  S { a: a, b: s.b, c: s.c, n: s.n }
}
fn rows(mut xs: Array[Row], i: Int) -> Array[Row] {
  for j in i..<xs.len() { xs[j] = Row { x: xs[j].y, y: xs[i].x } }
  xs
}
fn words(mut xs: Array[String], s: String) -> Int {
  for i in 0..<xs.len() { xs[i] = xs[i] + s }
  xs.len()
}
fn text(s: String, k: Int) -> Int effects { Console } {
  for i in 0..<k { println(s) }
  let xs = [k]
  xs[0]
}
fn main() effects { Console } {
  let s = S { a: [1], b: [2], c: [0.5], n: 3 }
  println(join(s, bump(s, 2), 4).n)
  println(rows([Row { x: 1.0, y: 2.0 }], 0).len() + words(["a"], "b") + text("c", 1))
}
"#,
        );
        let verified = ir::verify(&p).unwrap();
        let mut plan = abi::lower(&verified).unwrap();
        abi::plan_moves(&verified, &mut plan);
        abi::plan_reuse(&verified, &mut plan);
        let (calls, shapes) =
            direct_calls(&p, true, 2, &plan.functions, true, true, true, |_| false);
        let id = |name: &str| {
            let all = &mut p.functions.iter();
            all.position(|f| f.signature.item.name == name).unwrap()
        };
        let get = |name: &str| calls[id(name)].as_ref().unwrap();
        for name in ["join", "bump"] {
            let call = get(name);
            assert!(call.framed.is_some() && call.unboxes(), "{name}: {call:?}");
            // No record around the join of the loop keeps its box.
            let owners = |p: &Pass| matches!(p, Pass::Fields(_)) && p.owner_lanes().len() == 3;
            assert!(owners(&call.params[0]) && owners(&call.result), "{name}");
        }
        let joins = p.functions[id("join")].blocks[1..]
            .iter()
            .flat_map(|b| &b.params)
            .filter(|d| matches!(d.ty, IrTy::Adt(..)));
        let joins: Vec<_> = joins.map(|d| d.id).collect();
        assert!(!joins.is_empty());
        assert!(joins.iter().all(|v| shapes[id("join")].contains_key(v)));
        let call = get("rows");
        assert!(call.framed.is_some() && !call.unboxes());
        assert_eq!(call.params, [Pass::View(4), Pass::Scalar(I64)]);
        assert_eq!(call.result, Pass::View(4));
        assert!(!call.borrowed[0]);
        // These need no Slot frame, or have neither an array nor a record.
        assert!(get("words").framed.is_none());
        let text = calls[id("text")].as_ref();
        assert!(text.is_err() || text.is_ok_and(|c| c.framed.is_none()));
    }

    /// #1263: a cell or a clock below a closure does not make everything around
    /// it a recursion, but whatever a handler or the host can answer does.
    #[test]
    fn kernels_do_not_call_closures() {
        let mut p = core(
            r#"
effect Ask(n: Int) -> Int
fn ask(n: Int) -> Int effects { Ask } { Ask(n) }
fn apply(n: Int, f: fn(Int) -> Int) -> Int { f(n) }
fn main() effects { Console } {
  println(Ask.handle(fn() effects { Ask } { ask(1) }, fn(n: Int) { apply(n, fn(m: Int) { m + n }) }))
}
"#,
        );
        let indirect = indirect(p.functions.iter().flat_map(|f| &f.blocks));
        let id = |p: &Program<Function>, name: &str| {
            let all = &mut p.functions.iter();
            all.position(|f| f.signature.item.name == name).unwrap()
        };
        let (ask, apply) = (id(&p, "ask"), id(&p, "apply"));
        // The closure of the body calls `ask`, and a handler can call that.
        assert!(recurs(&p, &indirect, ask));
        assert!(recurs(&p, &indirect, apply));
        let mut code = p.functions[ask].blocks.iter().flat_map(|b| &b.instructions);
        let op = code.find_map(|i| match i.op {
            Op::Perform(op, _) => Some(op.0),
            _ => None,
        });
        let op = op.unwrap();
        for (name, signature, expected) in [
            ("Clock.monotonic_nanos", false, false),
            ("$cell.get", true, false),
            ("$cell.take", false, false),
            // Somebody else's operation of this name can have a handler.
            ("Clock.monotonic_nanos", true, true),
            ("$cell.unknown", true, true),
            ("Process.spawn", false, true),
        ] {
            let operation = &mut p.operations[op];
            operation.item.name = name.into();
            operation.signature = signature.then(|| (vec![IrTy::Int], IrTy::Int));
            assert_eq!(recurs(&p, &indirect, ask), expected, "{name}");
        }
        assert!(recurs(&p, &indirect, apply));
    }

    /// Nobody reads these fields but the constructor, for the depth of its
    /// value. A type with a bound needs no check, so only its owner crosses.
    #[test]
    fn field_selection_passes_every_lane_of_a_depth_check() {
        let p = core(
            r#"
enum List { End, More(Int, List) }
struct Whole { tree: List, unit: Unit }
struct Item { tree: List, n: Int }
struct In[T] { item: T, k: Int, unread: Int }
struct Out[T] { a: In[T], n: Int }
fn option(i: In[Option[List]], n: Int) -> Int {
  let o = Out { a: i, n: n }
  o.n + o.a.k
}
fn packed(i: In[Option[Item]], n: Int) -> Int {
  let o = Out { a: i, n: n }
  o.n + o.a.k
}
fn result(i: In[Result[List, Int]], n: Int) -> Int {
  let o = Out { a: i, n: n }
  o.n + o.a.k
}
fn record(i: In[Whole], n: Int) -> Int {
  let o = Out { a: i, n: n }
  o.n + o.a.k
}
fn owner(i: In[List], n: Int) -> Int {
  let o = Out { a: i, n: n }
  o.n + o.a.k
}
fn bounded(i: In[Option[String]], n: Int) -> Int {
  let o = Out { a: i, n: n }
  o.n + o.a.k
}
fn main() effects { Console } {
  let t = List.More(1, List.End)
  println(option(In { item: Some(t), k: 1, unread: 2 }, 3))
  println(packed(In { item: Some(Item { tree: t, n: 1 }), k: 1, unread: 2 }, 3))
  println(result(In { item: Ok(t), k: 1, unread: 2 }, 3))
  println(record(In { item: Whole { tree: t, unit: () }, k: 1, unread: 2 }, 3))
  println(owner(In { item: t, k: 1, unread: 2 }, 3))
  println(bounded(In { item: Some("a"), k: 1, unread: 2 }, 3))
}
"#,
        );
        let verified = ir::verify(&p).unwrap();
        let mut plan = abi::lower(&verified).unwrap();
        abi::plan_moves(&verified, &mut plan);
        let (calls, _) = direct_calls(&p, true, 4, &plan.functions, true, true, true, |_| false);
        let expected = BTreeMap::from([
            // The owner of a box without rows is the whole option.
            ("option", vec![0, 1]),
            ("packed", vec![0, 1, 4, 5]),
            ("result", vec![0, 1, 4, 5]),
            ("record", vec![0, 1, 3]),
            ("owner", vec![0, 1]),
            ("bounded", vec![0, 5]),
        ]);
        let mut seen = BTreeMap::new();
        for (f, call) in p.functions.iter().zip(calls) {
            if let Some((&name, _)) = expected.get_key_value(f.signature.item.name.as_str()) {
                let Pass::Fields(shape) = call.unwrap().params[0] else {
                    panic!("{name}");
                };
                seen.insert(name, shape.live().collect::<Vec<_>>());
            }
        }
        assert_eq!(seen, expected);
    }

    /// Arguments behind the registers go to the stack on every target, while
    /// a recursion that would exceed its share of the stack keeps boxes.
    #[test]
    fn wide_fields_use_stack_arguments_within_the_stack_budget() {
        // The checker descends into the long sums below.
        let run = std::thread::Builder::new().stack_size(64 << 20);
        run.spawn(wide_fields).unwrap().join().unwrap();
    }

    fn wide_fields() {
        let wide = |n: usize| {
            let all = |f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<Vec<_>>();
            let fields = all(&|i| format!("f{i}: {}", ["F64", "Int", "F32", "Bool"][i % 4]));
            let values = all(&|i| {
                let value = ["x", "k", "x.to_f32()", "k > 1"][i % 4];
                format!("f{i}: {value}")
            });
            let sum = |v: &str| {
                let terms = all(&|i| match i % 4 {
                    0 => format!("{v}.f{i}"),
                    1 => format!("{v}.f{i}.to_f64()"),
                    2 => format!("{v}.f{i}.to_f64()"),
                    _ => format!("(if {v}.f{i} {{ 1.0 }} else {{ 0.0 }})"),
                });
                terms.join(" + ")
            };
            let (fields, values) = (fields.join(", "), values.join(", "));
            format!(
                "struct W {{ {fields} }}
fn make(x: F64, k: Int) -> W {{ W {{ {values} }} }}
fn one(w: W) -> F64 {{ w.f1.to_f64() + w.f4 }}
fn all(k: Int, w: W) -> F64 {{ if k == 0 {{ {} }} else {{ all(k - 1, w) }} }}
fn deep(k: Int, a: W, b: W, c: W) -> F64 {{
  if k == 0 {{ 0.5 }} else {{ deep(k - 1, b, c, a) + {} + {} + {} }}
}}
fn main() effects {{ Console }} {{
  let w = make(1.5, 2)
  let v = other(1.5, 2)
  println(one(w) + all(3, w) + deep(3, v, v, v))
}}
fn other(x: F64, k: Int) -> W {{ W {{ {values} }} }}",
                sum("w"),
                sum("a"),
                sum("b"),
                sum("c")
            )
        };
        for n in [16, 20, 24, 32, 33] {
            let p = core(&wide(n));
            let verified = ir::verify(&p).unwrap();
            let mut plan = abi::lower(&verified).unwrap();
            abi::plan_moves(&verified, &mut plan);
            for target in [
                "x86_64-unknown-linux-gnu",
                X64_MSVC,
                "aarch64-apple-darwin",
                "aarch64-unknown-linux-gnu",
            ] {
                let limit = direct_result_limit(target);
                let (calls, _) =
                    direct_calls(&p, true, limit, &plan.functions, true, true, true, |_| {
                        false
                    });
                // `make`, `one`, `all`, `deep` in source order.
                let [make, one, all, deep] = &calls[..4] else {
                    unreachable!()
                };
                let narrow = |call: &DirectCall| {
                    let mut params = call.params.iter();
                    params.all(|p| matches!(p, Pass::Scalar(_) | Pass::Boxed(_)))
                };
                assert!(deep.as_ref().map_or(true, narrow), "{n} {deep:?}");
                if n > 32 {
                    let boxed = |c: &DirectCall| !matches!(c.result, Pass::Fields(_)) && narrow(c);
                    assert!(calls[..4].iter().flatten().all(boxed), "{calls:?}");
                    continue;
                }
                let (make, one, all) = (
                    make.as_ref().unwrap(),
                    one.as_ref().unwrap(),
                    all.as_ref().unwrap(),
                );
                let of = |i: usize| if i.is_multiple_of(2) { F64 } else { I64 };
                let words: Vec<_> = (0..n).map(of).collect();
                assert_eq!(make.result.lanes().collect::<Vec<_>>(), words);
                assert!(!make.registers);
                assert_eq!(one.lanes().collect::<Vec<_>>(), [I64, F64]);
                assert_eq!(all.lanes().skip(1).collect::<Vec<_>>(), words);
                if let Ok(builder) = isa::lookup_by_name(target) {
                    let isa = finish_object_isa(builder, true).unwrap();
                    bridge_object_with_isa(&verified, |_, _| Ok(vec![]), None, false, true, isa)
                        .unwrap();
                }
            }
        }
    }

    #[test]
    fn adapter_ids_require_frames_even_with_direct_eligible_bodies() {
        let p = core(
            r#"
fn square(x: F64) -> F64 { x * x }
fn head(xs: Array[Int]) -> Int { xs[0] }
fn main() {}
"#,
        );
        let plan = abi::lower(&ir::verify(&p).unwrap()).unwrap();
        let (calls, _) = direct_calls(&p, true, 4, &plan.functions, true, true, true, |_| false);
        assert!(calls[0].as_ref().unwrap().heap.is_none());
        assert!(calls[1].as_ref().unwrap().heap.is_some());
        let (adapters, _) = direct_calls(&p, true, 4, &plan.functions, true, true, true, |n| n < 2);
        for call in &adapters[..2] {
            assert!(matches!(call, Err(Exclusion::Root("ad-adapter", None))));
        }
    }

    #[test]
    fn both_prelude_spellings_keep_their_native_kernels() {
        let mut p = core(
            r#"
fn offset(s: String, k: Int) -> Int { s.len() + k }
fn join(xs: Array[String], sep: String) -> String { xs[0] + sep }
fn main() {}
"#,
        );
        let plan = abi::lower(&ir::verify(&p).unwrap()).unwrap();
        for module in ["user", "<prelude>", ir::prelude::PATH] {
            for (f, name) in p.functions.iter_mut().zip(["char_offset", "array_join"]) {
                f.signature.item.name = format!("{module}::{name}");
            }
            let (calls, _) =
                direct_calls(&p, true, 4, &plan.functions, true, true, true, |_| false);
            let builtin = module != "user";
            assert_eq!(
                prelude_kernel(&p, &p.functions[0], Repr::Number(Scalar::I64)),
                builtin.then_some(4)
            );
            assert_eq!(
                sequence::kernel(&p, &p.functions[1], true),
                builtin.then_some(0x1108)
            );
            for call in &calls[..2] {
                assert_eq!(call.is_err(), builtin, "{module} {call:?}");
            }
        }
    }
}
