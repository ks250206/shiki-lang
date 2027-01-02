//! Private register bundles and temporary C value-operation operands (ADR 0425).
use super::*;
use cranelift_frontend::Variable;
use direct::Pass;
use scalar::{INNER, KIND, LEN, OWNER, PTR};
use shiki_rt::layout::{SLOTS, STRIDE};

const MAX_OPERANDS: usize = 8;
/// `NICHE_OPT` in memory.c.
const NICHE_OPT: i64 = 12;
pub(super) const MAX_ARGUMENT_WORDS: usize = 12;

pub(super) fn pass(p: &Program<Function>, ty: &IrTy, repr: Repr) -> Option<Pass> {
    if let Some(pass) = Pass::of(ty, Some(repr), true) {
        return Some(pass);
    }
    Some(match (ty, repr) {
        (IrTy::Array(t) | IrTy::Slice(t), _) => Pass::View(if **t == IrTy::Int { 16 } else { 4 }),
        (IrTy::String | IrTy::StrView, _) => Pass::View(3),
        (IrTy::Octets, _) => Pass::View(15),
        (IrTy::Function(..), _) => Pass::Closure,
        (IrTy::Adt(_, args), Repr::InlineResult(_)) => {
            let kind = |t: &IrTy| match t {
                IrTy::Unit => 0,
                IrTy::Int => 1,
                IrTy::Bool => 2,
                IrTy::Char => 35,
                IrTy::F64 => 79,
                IrTy::F32 => 122,
                _ => unreachable!(),
            };
            Pass::Result([kind(&args[0]), kind(&args[1])])
        }
        (IrTy::Adt(_, args), Repr::NicheOption) => {
            let item = args.first()?;
            if Repr::of_core(p, item, true)? != Repr::BoxedAdt {
                return None;
            }
            match pass(p, item, Repr::BoxedAdt)? {
                Pass::Boxed(6) => Pass::Niche(6),
                Pass::Boxed(5) if !packs(p, item) => Pass::Niche(5),
                _ => return None,
            }
        }
        (IrTy::Adt(id, _), Repr::BoxedAdt) => {
            let adt = &p.adts[id.0];
            // A packed complex number, a table cursor, a Cell, a provider
            // handle and the Option[F64] of an AD module cannot be rebuilt
            // from Header.
            let name = &adt.item.name;
            if (adt.has_reserved_name() && name != shiki_syntax::TUPLE)
                || name.starts_with("std::")
                || name.starts_with("std.")
                || abi::is_builtin_option_adt(adt)
                || abi::is_builtin_result_adt(adt)
            {
                return None;
            }
            if (name == shiki_syntax::TUPLE && version::Row::of(p, ty).is_some())
                || enum_layout(p, ty).is_some()
            {
                return Some(Pass::RowVariant);
            }
            let kind = match &adt.shape {
                Shape::Record(fields)
                    if !fields
                        .iter()
                        .any(|f| matches!(f.item.name.as_str(), "0" | "@inner")) =>
                {
                    5
                }
                _ => 6,
            };
            Pass::Boxed(kind)
        }
        _ => return None,
    })
}

/// Whether an array may hold the record `ty` as a row, so that its pointer is
/// not the one in the header. The runtime packs no option with a niche
/// (`typed_desc` in memory.c), and hence no record around one.
fn packs(p: &Program<Function>, ty: &IrTy) -> bool {
    // Only the declared types: the layout of a field may ask for this one.
    let IrTy::Adt(id, args) = ty else {
        return true;
    };
    let Shape::Record(fields) = &p.adts[id.0].shape else {
        return true;
    };
    let niche =
        |f: &ir::Field| Repr::of_core(p, &ir::subst(&f.ty, args), true) == Some(Repr::NicheOption);
    !fields.iter().any(niche)
}

pub(super) fn convention(
    p: &Program<Function>,
    n: usize,
    plan: &abi::Frame,
    adapter: bool,
    loops: bool,
) -> Option<DirectCall> {
    let f = p.functions.get(n)?;
    if adapter
        || !plan.rc_elision
        || f.lifted.is_some()
        || f.declaration.is_some()
        || f.parallel_leaf()
        || !plan.boundaries.is_empty()
        || f.signature.params.is_empty()
        || f.signature.params.iter().any(|p| p.local)
        || f.prelude_item().is_some()
        || crate::simd::native_kernel(&f.signature.item.name, f.signature.params.len()).is_some()
        // The Slot entry invokes the columnar kernel before its portable
        // body. In particular, pack_nullable is an identity in Core.
        || crate::native_codegen::columnar::kernel(p, f).is_some()
    {
        return None;
    }
    // Keep the existing versioned/SIMD array loop ABI. Its clones share
    // owner slots, including the CoW redispatch and cold polling edges.
    // This includes read-only loops over scalar records. Otherwise the
    // frameless convention would preempt invariant field promotion. Loops that
    // only read scalars have their copies here too, and a small function then
    // spends more on its frame than on its elements (Issue #1142).
    let specialized_buffer = f.blocks.iter().any(|b| {
        b.params
            .iter()
            .chain(b.instructions.iter().map(|i| &i.result))
            .any(|d| {
                matches!(&d.ty, IrTy::Array(item) | IrTy::Slice(item)
                    if matches!(**item,IrTy::Int | IrTy::Bool | IrTy::F32 | IrTy::F64)
                    || version::Row::of(p, item).is_some_and(|row| row.refs == 0)
                    || enum_layout(p, item).is_some())
            })
    });
    let needs_fields = specialized_buffer
        && control_flow(f).0.iter().any(|(b, _)| {
            !matches!(
                f.blocks[*b].terminator.as_ref().unwrap().kind,
                Exit::TailJump(_)
            )
        })
        && !(loops && version::reads_only(p, f, plan));
    // Recursive array transformers may instead thread their owner
    // through a field result. Confirm that choice after solving call sites.
    if needs_fields
        && !f
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .any(|i| matches!(i.op, Op::Call { target: Callee::Direct(id), .. } if id.0 == n))
    {
        return None;
    }
    let mut values = BTreeMap::new();
    let mut scratch = 0;
    let mut constructors = Vec::new();
    let mut result = None;
    for (values_index, b) in f.blocks.iter().enumerate() {
        for d in b
            .params
            .iter()
            .chain(b.instructions.iter().map(|i| &i.result))
        {
            values.insert(d.id, pass(p, &d.ty, *plan.values.get(&d.id)?)?);
        }
        for (i, step) in b.instructions.iter().zip(&plan.blocks[values_index].steps) {
            match &i.op {
                Op::Handle(..)
                | Op::HandleGroup(..)
                | Op::MakeDyn { .. }
                | Op::Call {
                    target: Callee::Dyn { .. },
                    ..
                }
                | Op::Intrinsic(ir::intrinsic::Intrinsic::ProviderCall, _) => return None,
                Op::Perform(id, _)
                    if !ir::CONSOLE.contains(&p.operations[id.0].item.name.as_str()) =>
                {
                    return None;
                }
                Op::Call {
                    target: Callee::Direct(_),
                    ..
                } => (),
                Op::Record(fields) => constructors.push((i.result.id, fields.len() + 1)),
                Op::Intrinsic(op, _)
                    if matches!(values.get(&i.result.id), Some(Pass::Scalar(_)))
                        && scalar::inline_intrinsic(*op)
                        && ir::seq::operands(&i.op)
                            .iter()
                            .all(|v| matches!(values.get(v), Some(Pass::Scalar(_)))) => {}
                Op::Field(v, _) if !step.take || plan.escape.pinned.contains(v) => (),
                Op::Variant(..)
                    if matches!(
                        plan.values.get(&i.result.id),
                        Some(Repr::InlineResult(_) | Repr::InlineOption(_))
                    ) => {}
                Op::Literal(_)
                | Op::Not(_)
                | Op::Compare(..)
                | Op::CheckedAdd(..)
                | Op::CheckedSub(..)
                | Op::CheckedMul(..)
                | Op::CheckedDiv(..)
                | Op::CheckedRem(..)
                | Op::CheckedNeg(_)
                | Op::IsVariant(..)
                | Op::ByteLength(_) => (),
                _ => scratch = scratch.max(ir::seq::operands(&i.op).len() + 1),
            }
        }
        match &b.terminator.as_ref()?.kind {
            Exit::Return(v) => result = Some(*v),
            Exit::Trap { .. } => scratch = scratch.max(3),
            _ => (),
        }
    }
    if scratch > MAX_OPERANDS + 1 {
        return None;
    }
    if !values.values().any(|p| p.is_composite()) {
        return None;
    }
    let params: Vec<_> = f
        .blocks
        .first()?
        .params
        .iter()
        .map(|d| values.get(&d.id).copied())
        .collect::<Option<_>>()?;
    let result = result
        .and_then(|v| values.get(&v).copied())
        .or_else(|| Pass::of(&f.signature.result, None, true))?;
    // Records of scalars usually leave their boxes. `fits_stack` has the
    // final word once the others are known to be few.
    let boxed = f.blocks[0].params.iter().zip(&params);
    if boxed
        .filter(|(d, _)| !fields::Fields::of(p, &d.ty).is_ok_and(|s| s.scalar()))
        .map(|(_, pass)| pass.lanes().count())
        .sum::<usize>()
        > MAX_ARGUMENT_WORDS
    {
        return None;
    }
    let pins = plan.escape.pinned.clone();
    let borrowed = f.blocks[0]
        .params
        .iter()
        .map(|d| pins.contains(&d.id))
        .collect();
    Some(DirectCall {
        composite: values.values().any(|p| p.is_composite()),
        params,
        result,
        borrowed,
        registers: false,
        framed: None,
        heap: Some(
            Layout {
                values,
                pins,
                scratch,
                constructors,
                needs_fields,
            }
            .into(),
        ),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    pub values: BTreeMap<ValueId, Pass>,
    pub pins: BTreeSet<ValueId>,
    pub scratch: usize,
    constructors: Vec<(ValueId, usize)>,
    pub(super) needs_fields: bool,
}

pub(super) struct Bundles {
    pub values: BTreeMap<ValueId, Pass>,
    pub vars: BTreeMap<ValueId, (Pass, Vec<Variable>)>,
    pub pins: BTreeSet<ValueId>,
}

/// ADR 0425: 10,000 activations on an 8 MiB native stack. Reserve 320 B for
/// saves, alignment, helper temporaries and outgoing arguments.
pub(super) const BUDGET: usize = 768;
/// The same for a function of which only one activation exists at a time. Its
/// frame does not multiply with the depth of a recursion (#1245).
pub(super) const SINGLE_BUDGET: usize = 2048;
const OVERHEAD: usize = 320;

/// The words which the call `i` holds at once beside its operands: whatever it
/// loads from Slots and boxes for the arguments, or else gets as its result.
/// `width` tells how many words of a value exist anyway.
fn loaded(
    i: &Instruction,
    calls: &[Result<DirectCall, Exclusion>],
    width: impl Fn(&ValueId) -> usize,
) -> usize {
    let Op::Call {
        target: Callee::Direct(id),
        args,
        ..
    } = &i.op
    else {
        return 0;
    };
    let Some(Ok(call)) = calls.get(id.0) else {
        return 0;
    };
    let more = |(v, pass): (&ValueId, &Pass)| pass.lanes().count().saturating_sub(width(v));
    let passed: usize = args.iter().zip(&call.params).map(more).sum();
    passed.max(more((&i.result.id, &call.result)))
}

/// The native stack that one activation of a framed function may need. Its
/// boxes live in Slots, but the scalars do not, nor do unboxed records. Every
/// word which crosses a private boundary is in a register or spilled as well,
/// until the entry has stored it in a Slot, and from the Slot to the call.
pub(super) fn framed_stack(
    f: &Function,
    own: Option<&DirectCall>,
    shapes: &fields::Shapes,
    calls: &[Result<DirectCall, Exclusion>],
) -> usize {
    let mut widths = BTreeMap::new();
    let (mut area, mut outgoing) = (0, 0);
    // These only name the words of their fields once more.
    let unread = depth::unread(f);
    for b in &f.blocks {
        for d in b
            .params
            .iter()
            .chain(b.instructions.iter().map(|i| &i.result))
        {
            let words = match (&d.ty, shapes.get(&d.id)) {
                (_, Some(_)) if unread.contains(&d.id) => continue,
                (_, Some(shape)) => shape.len(),
                (IrTy::Int | IrTy::Bool | IrTy::Char | IrTy::F64 | IrTy::F32, _) => 1,
                _ => continue,
            };
            widths.insert(d.id, words);
        }
        for i in &b.instructions {
            if let Op::Call {
                target: Callee::Direct(id),
                ..
            } = i.op
                && let Some(Ok(call)) = calls.get(id.0)
            {
                let extra = call.lanes().count().saturating_sub(MAX_ARGUMENT_WORDS);
                outgoing = outgoing.max(extra);
                if !call.registers {
                    area = area.max(call.result.lanes().count());
                }
            }
        }
    }
    let width = |v: &ValueId| widths.get(v).copied().unwrap_or(0);
    // The register allocator looks at ten spill slots before it takes another
    // one. So the arguments that the entry stores in Slots do not share any
    // with the arguments of a call, although they never live at a time.
    let entry = f.blocks.first().into_iter().flat_map(|b| &b.params);
    let entry = entry.zip(own.into_iter().flat_map(|call| &call.params));
    let stored: usize = entry
        .filter(|(d, _)| width(&d.id) == 0)
        .map(|(_, pass)| pass.lanes().count())
        .sum();
    let total = |words: usize| OVERHEAD + 8 * (words + area + outgoing + stored);
    let incoming = own.map_or(0, |call| call.lanes().count()) - stored;
    let code = f.blocks.iter().flat_map(|b| &b.instructions);
    let passed = code.map(|i| loaded(i, calls, width)).max().unwrap_or(0);
    let all = total(incoming.max(widths.values().sum::<usize>() + passed));
    if all <= BUDGET {
        return all;
    }
    let live_in = ir::seq::live_in(f, |v| widths.contains_key(&v));
    let mut most = incoming;
    for block in &f.blocks {
        let mut live: BTreeSet<_> = ir::successors(block)
            .into_iter()
            .flat_map(|id| live_in[id.0].iter().copied())
            .collect();
        live.extend(ir::seq::exit_uses(&block.terminator.as_ref().unwrap().kind));
        let mut words = live.iter().map(width).sum::<usize>();
        for inst in block.instructions.iter().rev() {
            let d = inst.result.id;
            if !live.contains(&d) {
                most = most.max(words + width(&d));
            }
            for v in ir::seq::operands(&inst.op) {
                if live.insert(v) {
                    words += width(&v);
                }
            }
            most = most.max(words + loaded(inst, calls, width));
            if live.remove(&d) {
                words -= width(&d);
            }
        }
        let params = block.params.iter().filter(|d| !live.contains(&d.id));
        most = most.max(words + params.map(|d| width(&d.id)).sum::<usize>());
    }
    total(most)
}

pub(super) fn over_budget(bytes: usize) -> bool {
    bytes > BUDGET
}

impl Layout {
    /// A virtual source has no storage to donate, even to a boxed result.
    /// Otherwise keep the original Slot convention and its token protocol.
    pub(super) fn finish(&mut self, plan: &abi::Frame, result: Pass) -> bool {
        let fields = |v| matches!(self.values.get(&v), Some(Pass::Fields(_)));
        for &(id, size) in &self.constructors {
            if !fields(id) {
                self.scratch = self.scratch.max(size);
            }
        }
        self.scratch <= MAX_OPERANDS + 1
            && (!self.needs_fields || matches!(result,Pass::Fields(s) if !s.scalar()))
            && plan.blocks.iter().all(|b| {
                b.exits
                    .iter()
                    .flat_map(|e| &e.acquire)
                    .all(|t| fields(t.slot))
                    && b.steps.iter().all(|s| {
                        s.acquire.is_none_or(|t| fields(t.slot)) && s.consume.is_none_or(fields)
                    })
            })
    }
    pub(super) fn scratch_bytes(&self) -> usize {
        if self.scratch == 0 {
            0
        } else {
            SLOTS as usize + STRIDE as usize * self.scratch
        }
    }

    /// Finish selection after projection-only returns and shared result
    /// areas are known. Charge a spill for every simultaneously live lane,
    /// including owners kept for cleanup and inputs of unwind edges.
    pub(super) fn fits_stack(
        &self,
        f: &Function,
        plan: &abi::Frame,
        params: &[Pass],
        calls: &[Result<DirectCall, Exclusion>],
        budget: usize,
    ) -> bool {
        let mut area = 0;
        let mut outgoing = 0;
        // Only the words which a caller passes exist.
        let mut widths: BTreeMap<_, _> = f.blocks[0]
            .params
            .iter()
            .zip(params)
            .map(|(d, pass)| (d.id, pass.lanes().count()))
            .collect();
        for i in f.blocks.iter().flat_map(|b| &b.instructions) {
            if let Op::Call {
                target: Callee::Direct(id),
                ..
            } = i.op
                && let Some(Ok(call)) = calls.get(id.0)
            {
                // OVERHEAD covers the outgoing area of 12 arguments with any
                // number of registers. Charge each further word.
                let extra = call.lanes().count().saturating_sub(MAX_ARGUMENT_WORDS);
                outgoing = outgoing.max(extra * 8);
                let words = call.result.lanes().count();
                widths.insert(i.result.id, words);
                if !call.registers {
                    area = area.max(words * 8);
                }
            }
        }
        // These only name the words of their fields once more.
        let unread = depth::unread(f).into_iter();
        let virtuals = unread.filter(|v| matches!(self.values.get(v), Some(Pass::Fields(_))));
        widths.extend(virtuals.map(|v| (v, 0)));
        let fixed = OVERHEAD + self.scratch_bytes() + area + outgoing;
        let width = |id: &ValueId| {
            widths.get(id).copied().unwrap_or_else(|| {
                self.values
                    .get(id)
                    .map_or(MAX_ARGUMENT_WORDS + 1, |p| p.lanes().count())
            })
        };
        let code = f.blocks.iter().flat_map(|b| &b.instructions);
        let passed = code.map(|i| loaded(i, calls, width)).max().unwrap_or(0);
        let incoming: usize = params.iter().map(|p| p.lanes().count()).sum();
        if fixed + 8 * (self.values.keys().map(width).sum::<usize>() + passed) <= budget {
            return true;
        }
        // The entry keeps every argument across its own calls, read or not.
        if fixed + 8 * incoming > budget {
            return false;
        }
        let split = self.values.values().any(|p| matches!(p, Pass::Fields(_)));
        let live_in = ir::seq::live_in(f, |_| true);
        for (block, bp) in f.blocks.iter().zip(&plan.blocks) {
            let mut live: BTreeSet<_> = ir::successors(block)
                .into_iter()
                .flat_map(|id| live_in[id.0].iter().copied())
                .collect();
            live.extend(ir::seq::exit_uses(&block.terminator.as_ref().unwrap().kind));
            // Cleanup reads only the owners, not the pointer, length or
            // scalar siblings of a dead bundle. Reserve those words even on
            // failure. Charge the remaining lanes for their SSA lifetimes.
            let owned = |v: &ValueId| {
                let owners = self.values.get(v).map_or(0, |p| p.owner_lanes().len());
                owners.min(width(v))
            };
            let owners: BTreeSet<_> = bp
                .inputs
                .iter()
                .copied()
                .chain(bp.steps.iter().map(|s| s.result))
                .filter(|v| owned(v) > 0)
                .collect();
            let reserved = |v: &ValueId| {
                if !owners.contains(v) {
                    0
                } else if split {
                    owned(v)
                } else {
                    width(v)
                }
            };
            let extra = |v: &ValueId| width(v) - reserved(v);
            let mut bytes = fixed
                + 8 * (owners.iter().map(reserved).sum::<usize>()
                    + live.iter().map(extra).sum::<usize>());
            if bytes > budget {
                return false;
            }
            for inst in block.instructions.iter().rev() {
                for v in ir::seq::operands(&inst.op) {
                    if live.insert(v) {
                        bytes += 8 * extra(&v);
                    }
                }
                // Count inputs and output together, even for a dead result.
                let d = inst.result.id;
                let size = 8 * extra(&d);
                if live.remove(&d) {
                    bytes -= size;
                }
                if bytes + size.max(8 * loaded(inst, calls, width)) > budget {
                    return false;
                }
                bytes -= 8 * reserved(&d);
            }
        }
        true
    }

    pub fn declare(&self, b: &mut FunctionBuilder<'_>) -> Bundles {
        let mut vars = BTreeMap::new();
        for (&id, &pass) in &self.values {
            if pass.owner() && !matches!(pass, Pass::Fields(_)) {
                vars.insert(
                    id,
                    (pass, pass.lanes().map(|ty| b.declare_var(ty)).collect()),
                );
            }
        }
        Bundles {
            values: self.values.clone(),
            vars,
            pins: self.pins.clone(),
        }
    }
}

impl<M: Module> Slots<'_, '_, M> {
    pub(super) fn retain_owner(&mut self, owner: Value) {
        self.body.helper("shiki_rt_retain", &[self.counts, owner]);
    }
    pub(super) fn forget(&mut self, id: ValueId) {
        let zero = self.body.b.ins().iconst(I64, 0);
        if let Some(h) = &self.heap {
            if !h.pins.contains(&id) {
                for var in self.owner_vars(id) {
                    self.body.b.def_var(var, zero);
                }
            }
        } else if let Some((shape, _)) = self.fields.get(&id) {
            self.forget_fields(id, 0..shape.len());
        } else {
            let at = self.address(id);
            self.body
                .b
                .ins()
                .store(MemFlagsData::new(), zero, at, OWNER);
        }
    }
    fn owner_vars(&self, id: ValueId) -> Vec<Variable> {
        if let Some((shape, vars)) = self.fields.get(&id) {
            return shape.owners().map(|k| vars[k]).collect();
        }
        let bundle = self.heap.as_ref().and_then(|h| h.vars.get(&id));
        bundle.into_iter().map(|(_, vars)| vars[0]).collect()
    }
    pub(super) fn drop_owner(&mut self, id: ValueId) {
        let h = self.heap.as_ref().unwrap();
        let unowned = &self.promoted.unowned;
        if h.pins.contains(&id) || self.literals.contains(&id) || unowned.contains(&id) {
            return;
        }
        let vars = self.owner_vars(id);
        for &var in &vars {
            let owner = self.body.b.use_var(var);
            self.body.helper("shiki_rt_release", &[self.counts, owner]);
        }
        if !vars.is_empty() {
            self.forget(id);
        }
    }
    /// Only after a successful read, with the child already retained or
    /// copied. The ownership plan includes unwind inputs in last-use
    /// analysis. Caller pins are never dropped, and drop_owner clears
    /// the lane so neither normal nor exceptional cleanup drops it twice.
    pub(super) fn release_last(&mut self, inst: &Instruction, step: &abi::Step) {
        if step.last_projection
            && let Op::Field(source, _) = inst.op
        {
            self.drop_owner(source);
        }
        for &id in &step.last_borrows {
            self.drop_owner(id);
        }
    }

    pub(super) fn cleanup(&mut self, actions: &[Action]) {
        for a in actions {
            if let Action::Release(v) = a {
                self.drop_owner(*v);
            }
        }
    }
    pub(super) fn bundle(&mut self, id: ValueId, pass: Pass) -> Vec<Value> {
        if let Some(h) = &self.heap {
            h.vars[&id]
                .1
                .iter()
                .map(|&v| self.body.b.use_var(v))
                .collect()
        } else {
            self.unpack_slot(id, pass)
        }
    }
    pub(super) fn unpack_slot(&mut self, id: ValueId, pass: Pass) -> Vec<Value> {
        let at = self.address(id);
        self.unpack(at, pass)
    }
    fn unpack(&mut self, at: Value, pass: Pass) -> Vec<Value> {
        let b = &mut self.body.b;
        let mut load = |off| b.ins().load(I64, MemFlagsData::new(), at, off);
        match pass {
            Pass::Scalar(ty) => vec![b.ins().load(ty, MemFlagsData::new(), at, 0)],
            Pass::RowVariant => vec![load(OWNER), load(PTR), load(LEN), load(0)],
            Pass::Boxed(5) => vec![load(OWNER), load(PTR), load(LEN)],
            Pass::Boxed(_) | Pass::Niche(_) => vec![load(OWNER)],
            Pass::View(_) => vec![load(OWNER), load(PTR), load(LEN)],
            Pass::Closure => vec![load(OWNER), load(0)],
            Pass::Handle { .. } => vec![load(OWNER)],
            Pass::Slot => {
                let mut lanes = [OWNER, PTR, LEN, 0].map(&mut load).to_vec();
                let kind = b.ins().uload32(MemFlagsData::new(), at, KIND);
                let inner = b.ins().uload32(MemFlagsData::new(), at, INNER);
                let inner = b.ins().ishl_imm_u(inner, 32);
                lanes.push(b.ins().bor(kind, inner));
                lanes
            }
            Pass::Option { payload: false, .. } => vec![load(0)],
            Pass::Option { .. } | Pass::Result(_) => vec![load(0), load(LEN)],
            _ => unreachable!(),
        }
    }

    pub(super) fn heap_load(&mut self, id: ValueId, off: i32) -> Option<Value> {
        let (pass, vars) = if let Some(var) = self.cursors.get(&id) {
            (&Pass::Boxed(6), std::slice::from_ref(var))
        } else {
            let (pass, vars) = self.heap.as_ref()?.vars.get(&id)?;
            (pass, vars.as_slice())
        };
        let b = &mut self.body.b;
        let owner = b.use_var(vars[0]);
        Some(match (pass, off) {
            (_, OWNER) => owner,
            (Pass::Boxed(5) | Pass::RowVariant | Pass::View(_), PTR) | (Pass::Closure, 0) => {
                b.use_var(vars[1])
            }
            (Pass::Boxed(5) | Pass::RowVariant | Pass::View(_), LEN) => b.use_var(vars[2]),
            (Pass::RowVariant, 0) => b.use_var(vars[3]),
            (Pass::Boxed(_), 0) => {
                b.ins()
                    .uload32(MemFlagsData::new(), owner, shiki_rt::layout::H_TAG)
            }
            (Pass::Boxed(_), PTR) => {
                b.ins()
                    .load(I64, MemFlagsData::new(), owner, shiki_rt::layout::FIELDS)
            }
            _ => unreachable!("unexpected bundle read {pass:?} at {off}"),
        })
    }

    /// Materialize a complete Slot only for a C operand or a framed caller.
    pub(super) fn materialize(
        &mut self,
        at: Value,
        pass: Pass,
        lanes: &[Value],
    ) -> Result<(), Error> {
        let names = match pass {
            Pass::Option { .. } => Some(self.body.option_names()?),
            Pass::Result(_) => Some(self.body.data(b"Ok\0\0\0\0\0\0Err\0".to_vec())?),
            _ => None,
        };
        if let Pass::Niche(kind) = pass {
            self.materialize_niche(at, kind, lanes[0]);
            return Ok(());
        }
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        let z = b.ins().iconst(I64, 0);
        let none = b.ins().iconst(I32, 0);
        let x = lanes[0];
        let (word, kind, inner, owner, ptr, len) = match pass {
            Pass::RowVariant => (
                lanes[3],
                b.ins().iconst(I32, 6),
                none,
                x,
                lanes[1],
                lanes[2],
            ),
            Pass::Boxed(5) => (z, b.ins().iconst(I32, 5), none, x, lanes[1], lanes[2]),
            Pass::Boxed(_) | Pass::Closure => {
                let tag = if pass == Pass::Closure {
                    lanes[1]
                } else {
                    b.ins().uload32(flags, x, shiki_rt::layout::H_TAG)
                };
                let len = b.ins().load(I64, flags, x, shiki_rt::layout::H_LEN);
                let fields = b.ins().load(I64, flags, x, shiki_rt::layout::FIELDS);
                // A static nullary constructor stores its name after Header.
                let literal = b
                    .ins()
                    .iadd_imm_s(x, i64::from(shiki_rt::layout::BUFFER_SIZE));
                let ptr = b.ins().select(fields, fields, literal);
                let kind = b
                    .ins()
                    .iconst(I32, if let Pass::Boxed(k) = pass { k } else { 8 });
                (tag, kind, none, x, ptr, len)
            }
            Pass::Handle { len } => {
                let ptr = b.ins().load(I64, flags, x, shiki_rt::layout::FIELDS);
                let len = if len {
                    b.ins().load(I64, flags, x, shiki_rt::layout::H_LEN)
                } else {
                    z
                };
                (z, b.ins().iconst(I32, 5), none, x, ptr, len)
            }
            Pass::Slot => {
                let kind = b.ins().ireduce(I32, lanes[4]);
                let inner = b.ins().ushr_imm_u(lanes[4], 32);
                let inner = b.ins().ireduce(I32, inner);
                (lanes[3], kind, inner, x, lanes[1], lanes[2])
            }
            Pass::View(k) => {
                let mut kind = b.ins().iconst(I32, k);
                if k == 16 {
                    let width = b.ins().uload16(I64, flags, x, scalar::LANE_WIDTH);
                    let byte = b.ins().icmp_imm_s(IntCC::Equal, width, 1);
                    let array = b.ins().iconst(I32, 4);
                    kind = b.ins().select(byte, kind, array);
                }
                (z, kind, none, x, lanes[1], lanes[2])
            }
            Pass::Option { .. } | Pass::Result(_) => {
                let inline = b.ins().iconst(I32, 11);
                let (outer, inner) = match pass {
                    Pass::Option { kind, .. } => {
                        let empty = b.ins().iconst(I32, 10);
                        let some = b.ins().iconst(I32, kind);
                        (
                            b.ins().select(x, inline, empty),
                            b.ins().select(x, some, none),
                        )
                    }
                    Pass::Result([ok, err]) => {
                        let ok = b.ins().iconst(I32, ok);
                        let err = b.ins().iconst(I32, err);
                        (inline, b.ins().select(x, err, ok))
                    }
                    _ => unreachable!(),
                };
                let offset = b.ins().ishl_imm_u(x, 3);
                let ptr = b.ins().iadd(names.unwrap(), offset);
                (x, outer, inner, z, ptr, lanes.get(1).copied().unwrap_or(z))
            }
            _ => unreachable!(),
        };
        for (value, off) in [
            (word, 0),
            (kind, KIND),
            (none, scalar::BORROWED),
            (inner, INNER),
            (owner, OWNER),
            (ptr, PTR),
            (len, LEN),
        ] {
            b.ins().store(flags, value, at, off);
        }
        Ok(())
    }

    /// The Slot that opcode 33 writes: the one of the payload, whose kind moves
    /// to `inner`, or zeros for `None`.
    fn materialize_niche(&mut self, at: Value, kind: i64, owner: Value) {
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        let (some, done) = (b.create_block(), b.create_block());
        let z = b.ins().iconst(I64, 0);
        for off in [0, INNER, OWNER, PTR, LEN] {
            b.ins().store(flags, z, at, off);
        }
        let outer = b.ins().iconst(I32, NICHE_OPT);
        let owned = b.ins().iconst(I32, 0);
        b.ins().store(flags, outer, at, KIND);
        b.ins().store(flags, owned, at, scalar::BORROWED);
        b.ins().brif(owner, some, &[], done, &[]);
        b.switch_to_block(some);
        if kind == 6 {
            let tag = b.ins().uload32(flags, owner, shiki_rt::layout::H_TAG);
            b.ins().store(flags, tag, at, 0);
        }
        let inner = b.ins().iconst(I32, kind);
        let [ptr, len] = self.header_view(owner);
        let b = &mut self.body.b;
        for (value, off) in [(inner, INNER), (owner, OWNER), (ptr, PTR), (len, LEN)] {
            b.ins().store(flags, value, at, off);
        }
        b.ins().jump(done, &[]);
        b.switch_to_block(done);
    }

    /// The address and the number of the fields of a box that is no row.
    fn header_view(&mut self, owner: Value) -> [Value; 2] {
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        let len = b.ins().load(I64, flags, owner, shiki_rt::layout::H_LEN);
        let fields = b.ins().load(I64, flags, owner, shiki_rt::layout::FIELDS);
        // A static nullary constructor stores its name after Header.
        let literal = b
            .ins()
            .iadd_imm_s(owner, i64::from(shiki_rt::layout::BUFFER_SIZE));
        [b.ins().select(fields, fields, literal), len]
    }

    /// The owner of an option with a niche, if `id` is one.
    pub(super) fn niche(&mut self, id: ValueId) -> Option<Value> {
        let (pass, vars) = self.heap.as_ref()?.vars.get(&id)?;
        matches!(pass, Pass::Niche(_)).then(|| self.body.b.use_var(vars[0]))
    }

    /// `None` or `Some(box)`, like opcode 33. False for anything else.
    fn niche_variant(
        &mut self,
        inst: &Instruction,
        step: &abi::Step,
        failure: Block,
    ) -> Result<bool, Error> {
        let d = &inst.result;
        let Op::Variant(_, args) = &inst.op else {
            return Ok(false);
        };
        let pass = self.heap.as_ref().unwrap().values[&d.id];
        if !matches!(pass, Pass::Niche(_)) {
            return Ok(false);
        }
        let owner = match args.as_slice() {
            [] => self.body.b.ins().iconst(I64, 0),
            &[v] => {
                let owner = self.load(v, OWNER, I64);
                self.check_niche(d, owner, failure)?;
                let pinned = self.heap.as_ref().unwrap().pins.contains(&v);
                if step.args.first() == Some(&Action::Move(v)) && !pinned {
                    self.forget(v);
                } else {
                    self.retain_owner(owner);
                }
                owner
            }
            _ => unreachable!("verified option"),
        };
        self.bind(d.id, pass, &[owner]);
        Ok(true)
    }

    fn temp(&mut self, n: usize) -> Value {
        self.body
            .b
            .ins()
            .iadd_imm_s(self.frame, i64::from(SLOTS) + i64::from(STRIDE) * n as i64)
    }
    pub(super) fn store_scalar(&mut self, at: Value, id: ValueId) {
        let r = self.regs[&id];
        let z = self.body.b.ins().iconst(I64, 0);
        let word = self.read(id);
        let b = &mut self.body.b;
        let kind = b.ins().iconst(I32, r.kind);
        let flags = MemFlagsData::new();
        for off in [KIND, INNER, OWNER, PTR, LEN] {
            b.ins().store(flags, z, at, off);
        }
        b.ins().store(flags, kind, at, KIND);
        b.ins().store(flags, word, at, 0);
        self.store_tag_name(id, word, at);
    }

    pub(super) fn stage(&mut self, ids: &[ValueId]) -> Result<(), Error> {
        let z = self.body.b.ins().iconst(I64, 0);
        let out = self.temp(0);
        // A helper may leave Unit untouched. Other results must initially
        // have no owner. No other bytes in the buffer are read before use.
        self.body.b.ins().store(MemFlagsData::new(), z, out, 0);
        self.body.b.ins().store(MemFlagsData::new(), z, out, OWNER);
        for (j, &id) in ids.iter().enumerate() {
            let at = self.temp(j + 1);
            if self.regs.contains_key(&id) {
                self.store_scalar(at, id);
            } else {
                let pass = self.heap.as_ref().unwrap().values[&id];
                let lanes = self.lanes(id, pass);
                self.materialize(at, pass, &lanes)?;
                if self.heap.as_ref().unwrap().pins.contains(&id) {
                    let one = self.body.number(1);
                    self.body
                        .b
                        .ins()
                        .store(MemFlagsData::new(), one, at, scalar::BORROWED);
                }
            }
        }
        Ok(())
    }

    pub(super) fn refresh_move(&mut self, id: ValueId, index: usize) {
        let at = self.temp(index);
        let owner = self.body.b.ins().load(I64, MemFlagsData::new(), at, OWNER);
        self.body
            .b
            .def_var(self.heap.as_ref().unwrap().vars[&id].1[0], owner);
    }

    pub(super) fn staged_result(&mut self, dst: ValueId) {
        let pass = self.heap.as_ref().unwrap().values[&dst];
        let at = self.temp(0);
        let values = self.unpack(at, pass);
        self.bind(dst, pass, &values);
    }

    // A typed variant field is exactly one owner lane. Records and
    // views add two lanes in the tail. Read those directly, without
    // expanding a temporary Slot at every match edge.
    pub(super) fn heap_field(&mut self, source: ValueId, k: usize, pass: Pass) -> Vec<Value> {
        let ptr = self.load(source, PTR, I64);
        let flags = MemFlagsData::new();
        if let Pass::Scalar(ty) = pass
            && self.packed.contains(&source)
        {
            return vec![self.body.b.ins().load(ty, flags, ptr, 8 * k as i32)];
        }
        if k >= 8
            || !matches!(
                pass,
                Pass::Boxed(_) | Pass::RowVariant | Pass::View(_) | Pass::Scalar(_)
            )
        {
            let addr = self.body.b.ins().iadd_imm_s(ptr, scalar::STRIDE * k as i64);
            return self.unpack(addr, pass);
        }
        let owner = self.load(source, OWNER, I64);
        match pass {
            Pass::Boxed(5) | Pass::View(_) => return self.record_view(owner, ptr, k).to_vec(),
            Pass::Scalar(ty) => return vec![self.record_scalar(owner, ptr, k, ty)],
            _ => {}
        }
        let (_, typed) = self.record_storage(owner);
        let b = &mut self.body.b;
        let first = (k * 8) as i32;
        let slot = k as i32 * STRIDE;
        if pass == Pass::RowVariant {
            // A TYPED field can only hold an entire variant owner. In a
            // full Slot all four lanes may be independent (e.g. a row view).
            let (narrow, wide, join) = (b.create_block(), b.create_block(), b.create_block());
            for ty in pass.lanes() {
                b.append_block_param(join, ty);
            }
            b.ins().brif(typed, narrow, &[], wide, &[]);
            b.switch_to_block(narrow);
            let h = b.ins().load(I64, flags, ptr, first);
            let tag = b.ins().uload32(flags, h, shiki_rt::layout::H_TAG);
            let len = b.ins().load(I64, flags, h, shiki_rt::layout::H_LEN);
            let data = b.ins().load(I64, flags, h, shiki_rt::layout::FIELDS);
            let literal = b
                .ins()
                .iadd_imm_s(h, i64::from(shiki_rt::layout::BUFFER_SIZE));
            let data = b.ins().select(data, data, literal);
            b.ins()
                .jump(join, &[h.into(), data.into(), len.into(), tag.into()]);
            b.switch_to_block(wide);
            let args =
                [OWNER, PTR, LEN, 0].map(|off| b.ins().load(I64, flags, ptr, slot + off).into());
            b.ins().jump(join, &args);
            b.switch_to_block(join);
            return b.block_params(join).to_vec();
        }
        let wide = b.ins().iadd_imm_s(ptr, i64::from(slot + OWNER));
        let narrow = b.ins().iadd_imm_s(ptr, i64::from(first));
        let addr = b.ins().select(typed, narrow, wide);
        vec![b.ins().load(I64, flags, addr, 0)]
    }

    /// The descriptor of a record, and whether it has one word per field.
    fn record_storage(&mut self, owner: Value) -> (Value, Value) {
        use shiki_rt::layout::{H_DESC, ROWS, STORAGE, TYPED};
        let flags = MemFlagsData::new();
        let b = &mut self.body.b;
        let desc = b.ins().load(I64, flags, owner, H_DESC);
        let storage = b.ins().uload8(I32, flags, desc, STORAGE);
        let diff = b.ins().iadd_imm_s(storage, -i64::from(TYPED));
        let typed = b.ins().icmp_imm_s(
            IntCC::UnsignedLessThanOrEqual,
            diff,
            i64::from(ROWS - TYPED),
        );
        (desc, typed)
    }

    /// A scalar field of the record at `ptr`.
    pub(super) fn record_scalar(&mut self, owner: Value, ptr: Value, k: usize, ty: Type) -> Value {
        let flags = MemFlagsData::new();
        if k >= 8 {
            // A compact record has at most eight fields.
            let at = STRIDE * k as i32;
            return self.body.b.ins().load(ty, flags, ptr, at);
        }
        let (_, typed) = self.record_storage(owner);
        let b = &mut self.body.b;
        let wide = b.ins().iadd_imm_s(ptr, i64::from(k as i32 * STRIDE));
        let narrow = b.ins().iadd_imm_s(ptr, 8 * k as i64);
        let addr = b.ins().select(typed, narrow, wide);
        b.ins().load(ty, flags, addr, 0)
    }

    /// The owner, the pointer and the length of a field with a view.
    pub(super) fn record_view(&mut self, owner: Value, ptr: Value, k: usize) -> [Value; 3] {
        use shiki_rt::layout::{DESC_ARITY, DESC_KINDS};
        let flags = MemFlagsData::new();
        let slot = k as i32 * STRIDE;
        if k >= 8 {
            return [OWNER, PTR, LEN]
                .map(|off| self.body.b.ins().load(I64, flags, ptr, slot + off));
        }
        let (desc, typed) = self.record_storage(owner);
        let b = &mut self.body.b;
        let mut offset = b.ins().uload8(I64, flags, desc, DESC_ARITY);
        for j in 0..k {
            let kind = b.ins().uload8(I64, flags, desc, DESC_KINDS + j as i32);
            let diff = b.ins().iadd_imm_s(kind, -3);
            let view = b.ins().icmp_imm_s(IntCC::UnsignedLessThanOrEqual, diff, 2);
            let octets = b.ins().icmp_imm_s(IntCC::Equal, kind, 15);
            let bytes = b.ins().icmp_imm_s(IntCC::Equal, kind, 16);
            let other = b.ins().bor(octets, bytes);
            let view = b.ins().bor(view, other);
            let count = b.ins().uextend(I64, view);
            let extra = b.ins().ishl_imm_u(count, 1);
            offset = b.ins().iadd(offset, extra);
        }
        let tail = b.ins().ishl_imm_u(offset, 3);
        let tail = b.ins().iadd(ptr, tail);
        let wide = b.ins().iadd_imm_s(ptr, i64::from(slot + OWNER));
        let narrow = b.ins().iadd_imm_s(ptr, 8 * k as i64);
        let addr = b.ins().select(typed, narrow, wide);
        let wide_tail = b.ins().iadd_imm_s(ptr, i64::from(slot + PTR));
        let tail = b.ins().select(typed, tail, wide_tail);
        [
            b.ins().load(I64, flags, addr, 0),
            b.ins().load(I64, flags, tail, 0),
            b.ins().load(I64, flags, tail, 8),
        ]
    }

    pub(super) fn heap_value(
        &mut self,
        p: &Program<Function>,
        inst: &Instruction,
        step: &abi::Step,
        repr: Repr,
        failure: Block,
    ) -> Result<(), Error> {
        let id = inst.result.id;
        if let Op::Field(source, k) = inst.op
            && (!step.take || self.heap.as_ref().unwrap().pins.contains(&source))
        {
            let pass = self.heap.as_ref().unwrap().values[&id];
            let values = self.heap_field(source, k.0, pass);
            if pass.owner() && !self.heap.as_ref().unwrap().pins.contains(&id) {
                self.retain_owner(values[0]);
            }
            self.bind(id, pass, &values);
            return Ok(());
        }
        if self.niche_variant(inst, step, failure)? {
            return Ok(());
        }
        let args = ir::seq::operands(&inst.op);
        // Only the runtime path needs the operands and the result in Slots.
        let update = self.dense_update(inst, step);
        self.stage(&args)?;
        let code = self.value(p, inst, step, repr, args.clone())?;
        self.check(code, failure);
        self.staged_result(id);
        if step.take && matches!(inst.op, Op::View { .. }) {
            self.refresh_move(args[0], 1);
        }
        // A consuming helper either took the operand (null) or left the
        // old reference to us, e.g. on the CoW copy path.
        for a in &step.args {
            if let Action::Move(v) = *a
                && !self.literals.contains(&v)
            {
                let pos = args.iter().rposition(|&x| x == v).unwrap();
                let src = self.temp(pos + 1);
                let owner = self.body.b.ins().load(I64, MemFlagsData::new(), src, OWNER);
                self.body.helper("shiki_rt_release", &[self.counts, owner]);
                self.forget(v);
            }
        }
        if let Some(join) = update {
            self.body.b.ins().jump(join, &[]);
            self.body.b.switch_to_block(join);
        }
        Ok(())
    }

    pub(super) fn heap_edge(
        &mut self,
        f: &Function,
        e: &Edge,
        selector: Option<ValueId>,
        t: &abi::Transfer,
        unused: &BTreeSet<ValueId>,
    ) {
        let params = &f.blocks[e.target.0].params;
        let payload = params.len() - e.args.len();
        let mut copies = vec![];
        let mut actions = t.args.iter();
        for (j, d) in params.iter().enumerate() {
            let pass = self.heap.as_ref().unwrap().values[&d.id];
            let mut retain = true;
            let mut literal = false;
            let values = if j < payload {
                if unused.contains(&d.id) {
                    continue;
                }
                let src = selector.unwrap();
                if let Some(&pair) = self.pairs.get(&src) {
                    vec![self.payload(d.id, pair)]
                } else if let Some(owner) = self.niche(src) {
                    // The case of `None` has no payload.
                    let mut lanes = vec![owner];
                    if pass == Pass::Boxed(5) {
                        lanes.extend(self.header_view(owner));
                    }
                    lanes
                } else {
                    self.heap_field(src, j, pass)
                }
            } else {
                let src = e.args[j - payload];
                literal = self.literals.contains(&src);
                if pass.owner() {
                    retain = actions.next() != Some(&Action::Move(src))
                        || self.heap.as_ref().unwrap().pins.contains(&src);
                }
                if matches!(pass, Pass::Scalar(_)) {
                    vec![self.edge_value(d.id, src)]
                } else {
                    self.lanes(src, pass)
                }
            };
            if retain && !literal && !self.heap.as_ref().unwrap().pins.contains(&d.id) {
                for owner in pass.owner_lanes() {
                    self.retain_owner(values[owner]);
                }
            }
            copies.push((d.id, pass, values));
        }
        // A staged argument can simultaneously be an unchanged implicit
        // live-in. The plan then retains both copies and drops the source.
        // We retained the explicit copy above. Cancel the other retain/drop
        // pair in place so the dominating SSA value stays live.
        let through: BTreeSet<_> = actions
            .filter_map(|a| match a {
                Action::Retain(v) => Some(*v),
                _ => None,
            })
            .collect();
        for a in &t.cleanup {
            if let Action::Release(v) = a
                && !through.contains(v)
            {
                self.drop_owner(*v);
            }
        }
        for (dst, pass, values) in copies {
            self.bind(dst, pass, &values);
        }
    }
}
