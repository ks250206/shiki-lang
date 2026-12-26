//! Private direct calls without a Slot frame (ADR 0333, Issue #610).
//!
//! [`DirectCall`] is the only description of this convention. The CLIF
//! signature, the entry and the return of the callee, and every caller derive
//! their lanes from it. A function without one uses the ordinary Slot frame.
//!
//! The convention is `status(ctx, out, lanes..., [counts])`. `out` has one
//! word per lane of the result. The callee writes it only just before it
//! returns zero, and the caller reads it only after a zero status.
use super::*;
use crate::ir::{intrinsic::Intrinsic, seq};
use cranelift_frontend::Variable;
use scalar::{BORROWED, KIND, LEN, OWNER, PTR};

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
    Option { kind: i64, payload: bool },
    /// A `NicheOption` argument of which the callee only asks whether it is
    /// `Some`. The caller keeps the Slot and its reference. The interior
    /// pointer, length and inner kind do not follow from the owner, so any
    /// other use of such an option needs the Slot itself.
    Presence,
}

impl Pass {
    fn of(ty: &IrTy, repr: Option<Repr>, composite: bool) -> Option<Self> {
        Some(match (ty, repr) {
            (IrTy::Unit | IrTy::Int | IrTy::Bool | IrTy::Char, _) => Self::Scalar(I64),
            (IrTy::F64, _) => Self::Scalar(F64),
            (_, Some(Repr::InlineOption(lane))) if composite => {
                let kind = match lane {
                    None => 0,
                    Some(Scalar::I64) => 1,
                    Some(Scalar::U8) => 2,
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
        let (first, second) = match self {
            Self::Scalar(ty) => (ty, None),
            Self::Option { payload, .. } => (I64, payload.then_some(I64)),
            Self::Presence => (I64, None),
        };
        std::iter::once(first).chain(second)
    }

    fn is_composite(self) -> bool {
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
}

impl DirectCall {
    /// Zero-argument functions keep the five uniform pointers, because the
    /// JIT and the program entry may call them from outside.
    pub fn uniform(&self) -> bool {
        self.params.is_empty()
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
) -> Result<DirectCall, (&'static str, Option<Repr>)> {
    use Intrinsic::*;
    let repr = |v: &ValueId| plan.values.get(v).copied();
    let mut mixed = false;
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
                | Op::Call {
                    target: Callee::Direct(_),
                    ..
                }
                | Op::Intrinsic(
                    CharCode | F64Bits | F64FromBits | F64Neg | F64Abs | F64Sqrt | IntToF64
                    | F64ToInt | F64IsNan | IntShl | IntShr | IntBitAnd | IntBitOr | IntBitXor
                    | F64Add | F64Sub | F64Mul | F64Div,
                    _,
                ) => true,
                Op::Variant(..) => {
                    composite && matches!(repr(&i.result.id), Some(Repr::InlineOption(_)))
                }
                Op::IsVariant(v, _) => composite && is_option(repr(v)),
                _ => false,
            };
            if !inline {
                return Err(("operation", None));
            }
        }
        match &block.terminator.as_ref().unwrap().kind {
            Exit::Jump(_)
            | Exit::Branch { .. }
            | Exit::Return(_)
            | Exit::Resume
            | Exit::Unreachable => {}
            Exit::Trap { code, .. } if code == "SHK-R001" => {}
            Exit::Switch { value, .. } if composite && is_option(repr(value)) => {}
            Exit::Trap { .. } => return Err(("trap", None)),
            Exit::TailJump(_) => return Err(("tail-jump", None)),
            Exit::Switch { value, .. } => return Err(("switch", repr(value))),
        }
    }
    Ok(DirectCall {
        params,
        result,
        composite: mixed,
    })
}

/// Compute the closed subset of functions that can run without a Slot frame.
/// Exclusions propagate to callers, so a recursive group stays or falls as a
/// whole. Dynamic methods and closures always keep the uniform indirect ABI.
pub(in crate::native_codegen) fn direct_calls(
    funcs: &[Function],
    plans: &[abi::Frame],
    composite: bool,
) -> Vec<Result<DirectCall, Exclusion>> {
    let mut callers = vec![vec![]; funcs.len()];
    let mut out: Vec<_> = funcs
        .iter()
        .zip(plans)
        .map(|(f, plan)| convention(f, plan, composite).map_err(|(why, r)| Exclusion::Root(why, r)))
        .collect();
    for (n, f) in funcs.iter().enumerate() {
        for i in f.blocks.iter().flat_map(|b| &b.instructions) {
            match &i.op {
                Op::MakeDyn { methods, .. } => {
                    for id in methods {
                        out[id.0] = Err(Exclusion::Root("dynamic-method", None));
                    }
                }
                Op::Call {
                    target: Callee::Direct(id),
                    ..
                } => callers[id.0].push(n),
                _ => {}
            }
        }
    }
    let mut work: Vec<_> = (0..funcs.len()).filter(|&n| out[n].is_err()).collect();
    while let Some(id) = work.pop() {
        for &n in &callers[id] {
            if out[n].is_ok() {
                out[n] = Err(Exclusion::Callee(funcs[id].signature.item.name.clone()));
                work.push(n);
            }
        }
    }
    out
}

/// An option in the registers of a frameless function. An inspected
/// `NicheOption` has no payload here.
#[derive(Clone, Copy)]
pub(super) struct Pair {
    tag: Variable,
    payload: Option<Variable>,
}

pub(super) fn pairs(b: &mut FunctionBuilder<'_>, plan: &abi::Frame) -> BTreeMap<ValueId, Pair> {
    let mut out = BTreeMap::new();
    for (&id, repr) in &plan.values {
        let lane = match repr {
            Repr::InlineOption(lane) => lane.is_some(),
            Repr::NicheOption => false,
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
        } => Some(direct[id.0].as_ref()?.result.lanes().count()),
        _ => None,
    });
    lanes.max().unwrap_or(0)
}

/// The lanes of one value, in the order of [`Pass::lanes`].
type Lanes = (Value, Option<Value>);

impl<M: Module> Slots<'_, '_, M> {
    fn lanes(&mut self, id: ValueId, pass: Pass) -> Lanes {
        match pass {
            Pass::Scalar(_) => (self.read(id), None),
            // `owner != NULL`, from the Slot of a caller with a frame.
            Pass::Presence => (self.tag(id, Repr::NicheOption), None),
            Pass::Option { payload, .. } => {
                if let Some(p) = self.pairs.get(&id).copied() {
                    let b = &mut self.body.b;
                    (b.use_var(p.tag), p.payload.map(|v| b.use_var(v)))
                } else {
                    let tag = self.load(id, 0, I64);
                    (tag, payload.then(|| self.load(id, PAYLOAD, I64)))
                }
            }
        }
    }

    fn define_pair(&mut self, id: ValueId, (tag, payload): Lanes) {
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
            [v] => self.read(*v),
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

    /// Call `id` with the convention of `call`. The callee never owns an
    /// argument. An option that `step` moves into this call keeps its Slot and
    /// its reference meanwhile, so a failure releases it with the rest of this
    /// frame, and a success releases it here.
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
            unreachable!("direct call")
        };
        let dst = inst.result.id;
        let ctx = self.body.ctx;
        let b = &mut self.body.b;
        // Cranelift adds up all stack slots of a function, even those of
        // exclusive branches, and every activation reserves them. A result is
        // read before the next call, so one area serves all calls. Otherwise
        // the native stack could end before the logical depth limit does.
        // `composite-calls` turns this off too, for the exact code of #609.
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
        let out = b.ins().stack_addr(I64, slot, 0);
        let argv = if call.uniform() {
            let null = b.ins().iconst(I64, 0);
            vec![ctx, null, null, out, self.counts]
        } else {
            let mut argv = vec![ctx, out];
            for (&v, &pass) in args.iter().zip(&call.params) {
                let (first, second) = self.lanes(v, pass);
                argv.push(first);
                argv.extend(second);
            }
            if self.body.rt.instrument {
                argv.push(self.counts);
            }
            argv
        };
        let status = self.body.status(id, &argv);
        if !wrapper {
            self.body.b.ins().store(
                MemFlagsData::new(),
                self.body.frame,
                ctx,
                self.body.rt.layout.frame_offset,
            );
        }
        // Everything below runs only after success. The failure path never
        // sees the result area, nor a result Slot written from it.
        self.check(status, failure);
        let mut at = 0;
        let mut lanes = call.result.lanes().map(|ty| {
            let value = self.body.b.ins().stack_load(I64, ty, slot, at);
            at += 8;
            value
        });
        let result = (lanes.next().unwrap(), lanes.next());
        drop(lanes);
        match call.result {
            Pass::Scalar(_) => self.define(dst, result.0),
            Pass::Option { .. } if self.pairs.contains_key(&dst) => self.define_pair(dst, result),
            Pass::Option { kind, .. } => self.store_option(dst, kind, result)?,
            Pass::Presence => unreachable!("a result is never only inspected"),
        }
        let moved: Vec<_> = step
            .args
            .iter()
            .filter_map(|a| match a {
                Action::Move(v) => Some(*v),
                _ => None,
            })
            .collect();
        self.transfer(&[], &[], 0, &moved, &[], &[])
    }

    /// Entry of a frameless function: `lanes` follow `ctx` and `out`.
    pub(super) fn direct_entry(&mut self, call: &DirectCall, params: &[ValueId], lanes: &[Value]) {
        let mut lanes = lanes.iter().copied();
        for (&id, pass) in params.iter().zip(&call.params) {
            let mut value = pass.lanes().map(|_| lanes.next().unwrap());
            let value = (value.next().unwrap(), value.next());
            match pass {
                Pass::Scalar(_) => self.define(id, value.0),
                Pass::Option { .. } | Pass::Presence => self.define_pair(id, value),
            }
        }
    }

    pub(super) fn direct_return(&mut self, call: &DirectCall, v: ValueId, out: Value) {
        let (first, second) = self.lanes(v, call.result);
        let b = &mut self.body.b;
        b.ins().store(MemFlagsData::new(), first, out, 0);
        if let Some(value) = second {
            b.ins().store(MemFlagsData::new(), value, out, 8);
        }
    }

    /// One edge of a frameless function: a parallel copy of registers only.
    /// Read everything before the first definition, as `shiki_rt_edge` does.
    pub(super) fn direct_edge(
        &mut self,
        f: &Function,
        e: &crate::ir::core::Edge,
        selector: Option<ValueId>,
    ) {
        let params = &f.blocks[e.target.0].params;
        let payload = params.len() - e.args.len();
        let mut copies: Vec<(ValueId, Lanes)> = vec![];
        for d in params[..payload].iter() {
            // The unread payload of an inspected `NicheOption`.
            if !self.regs.contains_key(&d.id) {
                continue;
            }
            // `Some` has one field. A `Unit` payload has no lane.
            let var = self.pairs[&selector.unwrap()].payload;
            let b = &mut self.body.b;
            let value = match var {
                Some(var) => b.use_var(var),
                None => b.ins().iconst(I64, 0),
            };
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
