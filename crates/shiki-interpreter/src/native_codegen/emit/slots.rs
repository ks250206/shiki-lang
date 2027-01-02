//! Internal slot convention for programs requiring aggregate values.
//! Each site describes operands only. CLIF performs calls, selects edges,
//! polls loops and dispatches failures directly to the lexical handler.
use super::*;
use crate::ir::opt::refusal::{self, Pass};
use crate::ir::{
    Program, Shape,
    core::{Instruction, LiftedKind},
};
use crate::native_codegen::jit::Counts;
use abi::Action;
use cranelift_frontend::Switch;
use cranelift_module::FuncOrDataId;

mod chains;
mod chunks;
mod depth;
mod diamond;
mod direct;
mod early;
mod fields;
pub(in crate::native_codegen) use fields::Shapes;
mod flow;
mod frames;
mod general;
mod heap;
mod hoist;
mod indirect;
mod invariant;
mod keyed;
mod map;
mod payload;
mod probes;
mod project;
mod reach;
mod scalar;
mod split;
mod stack;
pub(in crate::native_codegen) use split::split;
mod stores;
mod version;
pub use direct::Exclusion;
pub(in crate::native_codegen) use direct::{DirectCall, conventions, direct_calls};
pub use general::MODULE_BUDGET as LOOP_COPIES;
pub use map::SlotStats;
pub(in crate::native_codegen) use map::report;
use map::{Copies, Facts, SlotId, SlotMap};
use project::Route;

pub(in crate::native_codegen) fn imports(
    m: &mut impl Module,
    value_ops: bool,
    p: &Program<Function>,
) -> Result<(), Error> {
    if value_ops && p.functions.iter().any(|f| keyed::edit(p, f).is_some()) {
        import(m, "shiki_rt_heap")?;
    }
    for name in [
        "shiki_rt_effect",
        "shiki_rt_retain",
        "shiki_rt_field",
        "shiki_rt_index",
        "shiki_rt_release",
        "shiki_rt_frame",
        "shiki_rt_finish",
        "shiki_rt_word",
        "shiki_rt_value",
        "shiki_rt_edge",
        "shiki_rt_simd",
    ] {
        import(m, name)?;
    }
    if value_ops {
        import(m, "shiki_rt_project")?;
        import(m, "shiki_rt_detach")?;
        import(m, "shiki_rt_text_eq")?;
    }
    Ok(())
}

/// Return reverse postorder and the edges that close a cycle in a depth-first
/// walk from the entry. The cycle-closing edges are
/// the ones to poll. The order of the blocks says less: the resume states of a
/// coroutine enter their loops from later blocks, before the cleanups of the
/// loop are active again (ADR 0352). Its `Start` state is walked first.
fn control_flow(f: &Function) -> (BTreeSet<(usize, usize)>, Vec<usize>) {
    let mut order = Vec::with_capacity(f.blocks.len());
    let mut edges = BTreeSet::new();
    // Not reached, on the path to the current block, or done.
    let mut state = vec![0u8; f.blocks.len()];
    let next = |b: usize| crate::ir::successors(&f.blocks[b]).into_iter();
    let mut path = vec![(0, next(0))];
    state[0] = 1;
    while let Some((b, targets)) = path.last_mut() {
        match targets.next().map(|t| t.0) {
            None => {
                order.push(*b);
                state[*b] = 2;
                path.pop();
            }
            Some(t) if state[t] == 0 => {
                state[t] = 1;
                path.push((t, next(t)));
            }
            Some(t) if state[t] == 1 => {
                edges.insert((*b, t));
            }
            Some(_) => {}
        }
    }
    order.reverse();
    (edges, order)
}

/// #617, as in memory.c. An edge whose dying owners become reuse tokens, and
/// a value operation with a trailing token word before its descriptor.
const REUSE_EDGE: usize = 1 << 31;
const REUSE: usize = 512;
/// Move the child out of its container (`TAKE_VALUE` in memory.c, #659).
const TAKE: usize = 1024;
/// Read a result under a proven parent pin (BORROW_VALUE in memory.c).
const BORROW: usize = 32768;
/// Release the children of a unique owner and keep its storage in the slot.
const DETACH: usize = 259;

/// The bytes of `Evidence` and `GroupEvidence` in crates/shiki-rt/c/memory.c.
const EVIDENCE: u32 = 32;
const GROUP_EVIDENCE: u32 = 56;

/// `shiki_rt_simd`: no packed result, run the portable kernel body.
const SIMD_FALLBACK: u32 = 0xffff_fff0;

/// Facts certified on the final verified Core of one function (Issue #607).
/// Empty when `SHIKI_OPT_DISABLE` includes `bce`.
#[derive(Default)]
pub(in crate::native_codegen) struct Proofs {
    pub enabled: bool,
    /// Access results whose offset is below the length of the same sequence.
    pub in_bounds: BTreeSet<ValueId>,
    /// Checked arithmetic that cannot trap: loop increments, and results of
    /// the interval analysis. A division here has a nonzero divisor.
    pub no_overflow: BTreeSet<ValueId>,
    /// Both ends of the `Int` values that are never negative.
    pub spans: BTreeMap<ValueId, (i64, i64)>,
}

/// The entry test of a `NativeCallCheck`, for later checks of the same
/// straight-line region (Issue #896). `slow` is false only while the context
/// has a published limit above the current depth, so nothing can cancel, time
/// out or overflow. It selects the path of a later check but never replaces
/// one: if it is true, every check still makes its own runtime entry.
#[derive(Clone, Copy)]
struct SharedEntry {
    slow: Value,
    /// The callee is in `std.ffi`, whose entries are no cancellation points.
    /// Such a test never covers the check of another callee.
    ffi: bool,
}

/// Most values which an edge copies in place, see [`Slots::copy_immediates`].
const MAX_COPIED: usize = 4;

/// Whether the inline code of `op` leaves the logical depth and the limit
/// alone. Its only runtime calls are cold traps, which do not come back.
fn keeps_entry(op: &Op) -> bool {
    matches!(
        op,
        Op::Literal(_)
            | Op::Not(_)
            | Op::Compare(..)
            | Op::CheckedAdd(..)
            | Op::CheckedSub(..)
            | Op::CheckedMul(..)
            | Op::CheckedDiv(..)
            | Op::CheckedRem(..)
            | Op::CheckedNeg(_)
            | Op::Intrinsic(..)
    )
}

/// The blocks entered only by the plain jump of one predecessor, in the same
/// logical frame. No back-edge, join or unwind edge leads there. `order` holds
/// the reachable blocks. Only these have a first block to start from: an
/// unreachable cycle can consist of such jumps alone.
fn straight_line(f: &Function, order: &[usize]) -> BTreeSet<usize> {
    let mut entries = vec![0usize; f.blocks.len()];
    let mut out = BTreeSet::new();
    entries[0] = 1;
    // An edge from an unreachable block counts too, which only splits a chain.
    for t in f.blocks.iter().flat_map(crate::ir::successors) {
        entries[t.0] += 1;
    }
    for &bi in order {
        if let Exit::Jump(e) = &f.blocks[bi].terminator.as_ref().unwrap().kind
            && f.inline_path(bi) == f.inline_path(e.target.0)
        {
            out.insert(e.target.0);
        }
    }
    out.retain(|&t| entries[t] == 1);
    out
}

/// The blocks on a cycle, given its closing edges from `control_flow`.
fn cyclic(f: &Function, polled: &BTreeSet<(usize, usize)>) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    if polled.is_empty() {
        return out;
    }
    let preds = crate::ir::opt::bounds::predecessors(f);
    for &(latch, header) in polled {
        let mut seen = BTreeSet::from([header]);
        let mut work = vec![latch];
        while let Some(b) = work.pop() {
            if seen.insert(b) {
                work.extend(&preds[b]);
            }
        }
        out.extend(seen);
    }
    out
}

/// Whether a block neither calls nor observes the context, unless it traps. A
/// trap reports through [`Slots::operation`], which a pure block reaches in no
/// other way. With `leaves`, it may also have operations on registers with a
/// call on their cold path, which returns at the same depth: to push to a full
/// array, or to reject a `Char`.
#[allow(clippy::too_many_arguments)]
fn pure(
    f: &Function,
    plan: &abi::Frame,
    bi: usize,
    regs: &BTreeMap<ValueId, scalar::Register>,
    direct: Option<&direct::DirectCall>,
    routed: bool,
    trees: &BTreeSet<ValueId>,
    leaves: bool,
) -> bool {
    let block = &f.blocks[bi];
    let exit = &block.terminator.as_ref().unwrap().kind;
    let fields = direct.is_some_and(|c| matches!(c.result, direct::Pass::Fields(_)));
    let mut steps = block.instructions.iter().zip(&plan.blocks[bi].steps);
    steps.all(|(i, step)| {
        let d = i.result.id;
        step.acquire.is_none()
            && match &i.op {
                Op::NativeCallCheck(_) => true,
                Op::Push(_, v) => leaves && regs.contains_key(v),
                Op::Intrinsic(ir::intrinsic::Intrinsic::CharFrom, args) => {
                    leaves && args.iter().all(|v| regs.contains_key(v))
                }
                // In a pair of registers, or written to its Slot in place.
                Op::Variant(_, args)
                    if matches!(
                        plan.values[&d],
                        Repr::InlineOption(_) | Repr::InlineResult(_)
                    ) =>
                {
                    direct.map_or(routed, |c| c.composite)
                        && args.iter().all(|v| regs.contains_key(v))
                }
                // The fields return in registers.
                Op::Record(_) => fields && matches!(exit, Exit::Return(v) if *v == d),
                _ => scalar::inlined(i, plan, regs),
            }
    }) && match exit {
        Exit::Jump(_) | Exit::Branch { .. } | Exit::Return(_) | Exit::Trap { .. } => true,
        // The index of a sorted tree is made by the runtime.
        Exit::Switch { value, .. } => !trees.contains(value),
        Exit::TailJump(_) | Exit::Resume | Exit::Unreachable => false,
    }
}

/// The row of the frame table for the inlined call that block `bi` makes.
fn call_row(
    callers: &mut BTreeMap<usize, usize>,
    out: &mut Generated,
    f: &Function,
    root: usize,
    bi: usize,
) -> usize {
    *callers.entry(bi).or_insert_with(|| {
        let logical = f.inline_path(bi).last().map_or(root, |id| id.0);
        out.frames.push(Frame {
            function: ir::FnId(logical),
            name: out.frames[logical].name.clone(),
            span: f.blocks[bi].terminator.as_ref().unwrap().span,
        });
        out.frames.len() - 1
    })
}

/// A further emission of a block, and the loop copy to which it belongs.
type Emission<'a> = (
    usize,
    Block,
    Option<(version::Version<'a>, version::Promotion)>,
);

struct Slots<'a, 'b, M> {
    body: Body<'a, 'b, M>,
    stage_row: bool,
    row_target: Option<(ValueId, ValueId)>,
    row_slot: Option<cranelift_codegen::ir::StackSlot>,
    field_slot: Option<cranelift_codegen::ir::StackSlot>,
    /// The fields of a heap item, and the instruction that moves it (#1246).
    item_slot: Option<cranelift_codegen::ir::StackSlot>,
    heap_at: usize,
    /// What the fast edge of that instruction finds in the Slots.
    heap_synced: Option<BTreeSet<ValueId>>,
    frame: Value,
    pinned_args: BTreeMap<ValueId, Value>,
    counts: Value,
    rc: bool,
    option_repr: bool,
    regs: BTreeMap<ValueId, scalar::Register>,
    tag_names: BTreeMap<ValueId, i64>,
    deferred: BTreeSet<ValueId>,
    integers: BTreeMap<ValueId, i64>,
    rotations: BTreeMap<ValueId, (ValueId, i64)>,
    /// Values computed in 32 bits, see [`scalar::narrow`].
    narrow: BTreeSet<ValueId>,
    /// The low words defined so far in the block being emitted. Its copies
    /// (loop versions) define their own.
    words: BTreeMap<ValueId, Value>,
    /// Options kept in registers. Empty in a function with a Slot frame.
    pairs: BTreeMap<ValueId, direct::Pair>,
    heap: Option<heap::Bundles>,
    loans: BTreeSet<ValueId>,
    /// Borrowed boxed enum headers in framed functions. Never stored in
    /// owner Slots, so cleanup cannot release a descendant of the pin.
    cursors: BTreeMap<ValueId, cranelift_frontend::Variable>,
    /// Text literals. Their owner is static, so no copy of one is counted.
    literals: BTreeSet<ValueId>,
    /// Immediate words of indexed tuples used only by equality.
    tuple_cache: BTreeMap<ValueId, Vec<Value>>,
    fields: fields::Variables,
    /// What the constructors of these records look at, see [`depth`].
    depths: depth::Checks,
    returns: Vec<cranelift_frontend::Variable>,
    /// Size of the area that all direct calls of this body share for their
    /// results. `None` gives each call its own, as before #610.
    shared_lanes: Option<usize>,
    /// That area, from the first direct call on.
    result_area: Option<cranelift_codegen::ir::StackSlot>,
    /// The only translation from a value to its Slot (#609).
    map: SlotMap,
    /// Scalars of which the Slot holds the current value at this point.
    synced: BTreeSet<ValueId>,
    /// The scalar each Slot was last written with in the current block. A
    /// Slot without an entry is as the block found it.
    occupant: BTreeMap<SlotId, ValueId>,
    /// The region of [`SlotMap::written`] that is being emitted.
    region: usize,
    /// Stores of dominating blocks. None with the `slot-sync` pass disabled.
    flow: Option<flow::Flow>,
    elided_syncs: usize,
    complex: BTreeSet<ValueId>,
    /// Values of the types in [`super::packed_records`].
    packed: BTreeSet<ValueId>,
    proofs: Proofs,
    promoted: version::Promotion,
    /// Emitted (bounds, overflow) checks actually omitted.
    elided: (usize, usize),
    /// Collects the overflow flags of an arm that may not be taken, instead of
    /// a trap for each.
    overflow: Option<Vec<Value>>,
    /// The entry test that still holds at this point.
    entry: Option<SharedEntry>,
    /// The entry tests of the whole activation, see [`Slots::entry_tests`].
    tests: BTreeMap<usize, Value>,
    /// Whether the virtual frames of this activation stay virtual, see
    /// [`frames`]. `None` if it has none.
    room: Option<frames::Room>,
    /// The virtual frames around the current block.
    frames: frames::Virtual,
}
impl Runtime {
    fn indirect(&self, n: usize, ordinary: FuncId) -> Option<FuncId> {
        if self.direct[n].is_some() {
            self.vtable.get(&n).copied()
        } else {
            self.target(n, ordinary)
        }
    }
    /// A missing tracked target is never a license to call the primal.
    fn target(&self, n: usize, ordinary: FuncId) -> Option<FuncId> {
        if self.tracked.is_empty() {
            Some(ordinary)
        } else {
            self.tracked.get(&n).copied()
        }
    }
}
impl<M: Module> Body<'_, '_, M> {
    fn count(&mut self, counts: Value, offset: usize, amount: i64) {
        if !self.rt.instrument {
            return;
        }
        let b = &mut self.b;
        let add = b.create_block();
        let done = b.create_block();
        b.ins().brif(counts, add, &[], done, &[]);
        b.switch_to_block(add);
        let flags = MemFlagsData::new();
        let value = b.ins().load(I64, flags, counts, offset as i32);
        let next = b.ins().iadd_imm_s(value, amount);
        b.ins().store(flags, next, counts, offset as i32);
        b.ins().jump(done, &[]);
        b.switch_to_block(done);
    }

    // Only AOT contexts without polling obligations publish a nonzero limit:
    // the root, and a task that nothing can cancel. The slow path also owns
    // JIT callers and all other tasks.
    fn fast_entry(&mut self) -> (Value, Value) {
        use shiki_rt::layout::*;
        let b = &mut self.b;
        let flags = MemFlagsData::new();
        let depth = b.ins().load(I32, flags, self.ctx, DEPTH_OFFSET);
        let limit = b.ins().load(I32, flags, self.ctx, LIMIT_OFFSET);
        let valid = b.ins().icmp(IntCC::UnsignedLessThan, depth, limit);
        let nested = b.ins().icmp_imm_s(IntCC::NotEqual, depth, 0);
        (depth, b.ins().band(valid, nested))
    }
    fn enter_frame(&mut self, id: Value) -> Value {
        use shiki_rt::layout::*;
        let (depth, valid) = self.fast_entry();
        let b = &mut self.b;
        let flags = MemFlagsData::new();
        let fast = b.create_block();
        let slow = b.create_block();
        let done = b.create_block();
        let result = b.append_block_param(done, I32);
        b.ins().brif(valid, fast, &[], slow, &[]);
        b.switch_to_block(fast);
        let callers = b.ins().load(I64, flags, self.ctx, CALLERS);
        let prev = b.ins().load(I32, flags, self.ctx, FRAME_OFFSET);
        let offset = b.ins().uextend(I64, depth);
        let offset = b.ins().ishl_imm_u(offset, 2);
        let dest = b.ins().iadd(callers, offset);
        b.ins().store(flags, prev, dest, -4);
        let next = b.ins().iadd_imm_s(depth, 1);
        b.ins().store(flags, next, self.ctx, DEPTH_OFFSET);
        b.ins().store(flags, id, self.ctx, FRAME_OFFSET);
        let zero = b.ins().iconst(I32, 0);
        b.ins().jump(done, &[zero.into()]);
        b.switch_to_block(slow);
        let status = self.status(self.rt.enter, &[self.ctx, id]);
        self.b.ins().jump(done, &[status.into()]);
        self.b.switch_to_block(done);
        result
    }
    fn leave_frame(&mut self, previous: Value) {
        use shiki_rt::layout::*;
        let b = &mut self.b;
        let flags = MemFlagsData::new();
        let limit = b.ins().load(I32, flags, self.ctx, LIMIT_OFFSET);
        let fast = b.create_block();
        let slow = b.create_block();
        let done = b.create_block();
        b.ins().brif(limit, fast, &[], slow, &[]);
        b.switch_to_block(fast);
        let depth = b.ins().load(I32, flags, self.ctx, DEPTH_OFFSET);
        let next = b.ins().iadd_imm_s(depth, -1);
        b.ins().store(flags, next, self.ctx, DEPTH_OFFSET);
        b.ins().store(flags, previous, self.ctx, FRAME_OFFSET);
        b.ins().jump(done, &[]);
        b.switch_to_block(slow);
        let leave = self.m.declare_func_in_func(self.rt.leave, b.func);
        b.ins().call(leave, &[self.ctx, previous]);
        b.ins().jump(done, &[]);
        b.switch_to_block(done);
    }
    fn helper(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let Some(FuncOrDataId::Func(id)) = self.m.get_name(name) else {
            unreachable!()
        };
        let r = self.m.declare_func_in_func(id, self.b.func);
        let call = self.b.ins().call(r, args);
        self.b.inst_results(call).first().copied()
    }
    fn data(&mut self, bytes: Vec<u8>) -> Result<Value, Error> {
        let offset = self.intern(&bytes)?;
        Ok(self.constant(offset))
    }
    /// The two variant names a printed option refers to, eight bytes apart.
    fn option_names(&mut self) -> Result<Value, Error> {
        let offset = match self.rt.option_names {
            Some(offset) => offset,
            None => {
                let offset = self.intern(b"None\0\0\0\0Some\0")?;
                *self.rt.option_names.insert(offset)
            }
        };
        Ok(self.constant(offset))
    }
    fn intern(&mut self, bytes: &[u8]) -> Result<i64, Error> {
        let (_, buf) = match &mut self.rt.slot_pool {
            Some(pool) => pool,
            None => self
                .rt
                .slot_pool
                .insert((self.m.declare_anonymous_data(false, false)?, Vec::new())),
        };
        while !buf.len().is_multiple_of(8) {
            buf.push(0);
        }
        let offset = i64::try_from(buf.len())
            .map_err(|_| reject(Span::default(), "native slot data size"))?;
        buf.extend_from_slice(bytes);
        Ok(offset)
    }
    fn constant(&mut self, offset: i64) -> Value {
        let (id, _) = self.rt.slot_pool.as_ref().unwrap();
        let g = self.m.declare_data_in_func(*id, self.b.func);
        let base = self.b.ins().symbol_value(self.ptr, g);
        if offset == 0 {
            base
        } else {
            self.b.ins().iadd_imm_s(base, offset)
        }
    }
    // PIC func_addr also creates a COFF .refptr per indirect-call candidate.
    // Put those relocations in one table on MSVC. Mach-O requires the original
    // text references because its linker cannot patch read-only data this way.
    fn function_table(&mut self, functions: &[FuncId]) -> Result<Option<Value>, Error> {
        if self.m.isa().triple() != &X64_MSVC.parse().unwrap() {
            return Ok(None);
        }
        let id = match self.rt.function_table {
            Some(id) => id,
            None => {
                let size = functions
                    .len()
                    .checked_mul(8)
                    .filter(|&size| i32::try_from(size).is_ok())
                    .ok_or_else(|| reject(Span::default(), "native function table size"))?;
                let id = self.m.declare_anonymous_data(false, false)?;
                let mut data = DataDescription::new();
                data.define(vec![0; size].into_boxed_slice());
                data.set_align(8);
                for (j, &ordinary) in functions.iter().enumerate() {
                    let Some(function) = self.rt.indirect(j, ordinary) else {
                        continue;
                    };
                    let r = self.m.declare_func_in_data(function, &mut data);
                    data.write_function_addr((j * 8) as u32, r);
                }
                self.m.define_data(id, &data)?;
                self.rt.function_table = Some(id);
                id
            }
        };
        let g = self.m.declare_data_in_func(id, self.b.func);
        Ok(Some(self.b.ins().symbol_value(self.ptr, g)))
    }
    fn callback_address(
        &mut self,
        p: &Program<Function>,
        functions: &[FuncId],
        index: Value,
        arity: usize,
        closure: bool,
    ) -> Result<(Value, bool), Error> {
        let table = self.function_table(functions)?;
        let b = &mut self.b;
        let mut callee = b.ins().iconst(self.ptr, 0);
        for (j, &ordinary) in functions.iter().enumerate() {
            let Some(id) = self.rt.indirect(j, ordinary) else {
                continue;
            };
            let candidate = &p.functions[j];
            if candidate.declaration.is_some()
                || candidate.lifted.is_some() != closure
                || candidate.signature.params.len() != arity
            {
                continue;
            }
            let address = if let Some(base) = table {
                b.ins().iadd_imm_s(base, (j * 8) as i64)
            } else {
                let r = self.m.declare_func_in_func(id, b.func);
                b.ins().func_addr(self.ptr, r)
            };
            let hit = b.ins().icmp_imm_s(IntCC::Equal, index, j as i64);
            callee = b.ins().select(hit, address, callee);
        }
        Ok((callee, table.is_some()))
    }
    /// `words` are physical Slots, except for the reuse pairs of an edge.
    fn site(
        &mut self,
        span: Span,
        dst: usize,
        imm: i64,
        words: &[u32],
        extra: &[u8],
    ) -> Result<Value, Error> {
        let mut bytes = imm.to_ne_bytes().to_vec();
        for n in [span.file, span.start, span.end, dst, words.len()] {
            bytes.extend(
                u32::try_from(n)
                    .map_err(|_| reject(span, "native slot width"))?
                    .to_ne_bytes(),
            );
        }
        bytes.extend(words.iter().flat_map(|w| w.to_ne_bytes()));
        bytes.extend(extra);
        bytes.push(0);
        self.data(bytes)
    }
    pub(super) fn number(&mut self, n: usize) -> Value {
        self.b.ins().iconst(I32, n as u32 as i64)
    }
    /// The distance of a shared descriptor from the next Site. It keeps both
    /// position independent, in the JIT and in object files.
    fn describe(&mut self, shape: &[u8]) -> Result<i64, Error> {
        let offset = if let Some(&offset) = self.rt.shapes.get(shape) {
            offset
        } else {
            let offset = self.intern(shape)?;
            self.rt.shapes.insert(shape.to_vec(), offset);
            offset
        };
        let (_, pool) = self.rt.slot_pool.as_ref().unwrap();
        Ok(offset - pool.len().next_multiple_of(8) as i64)
    }
}
impl<M: Module> Slots<'_, '_, M> {
    // The temporary holds one expanded child until the immediate load or retain.
    fn field_address(&mut self, source: ValueId, index: usize) -> Value {
        let owner = self.load(source, scalar::OWNER, I64);
        let ptr = self.load(source, scalar::PTR, I64);
        let b = &mut self.body.b;
        let slot = self.field_slot.get_or_insert_with(|| {
            b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                shiki_rt::layout::STRIDE as u32,
                3,
            ))
        });
        let tmp = b.ins().stack_addr(I64, *slot, 0);
        let index = self.body.number(index);
        self.body
            .helper("shiki_rt_field", &[tmp, owner, ptr, index])
            .unwrap()
    }
    /// A Site whose result and operands are Slots of this frame.
    fn site(
        &mut self,
        span: Span,
        dst: SlotId,
        imm: i64,
        ids: &[ValueId],
        extra: &[u8],
    ) -> Result<Value, Error> {
        self.raw_site(span, dst.0 as usize, imm, ids, extra)
    }
    /// `dst` is not a Slot of a Core value here: the payload count of an
    /// edge, the extra result Slot of a kernel, or zero for a trap.
    fn raw_site(
        &mut self,
        span: Span,
        dst: usize,
        imm: i64,
        ids: &[ValueId],
        extra: &[u8],
    ) -> Result<Value, Error> {
        let ids: Vec<_> = ids.iter().map(|&v| self.map.slot(v).0).collect();
        self.body.site(span, dst, imm, &ids, extra)
    }
    /// ADR 0420, #1147. The header and the bytes of a text literal are in the
    /// read-only pool, so its three words are constants.
    fn text_literal(&mut self, id: ValueId, text: &str) -> Result<(), Error> {
        let mut data = literal_header(true, 0, text.as_bytes(), true);
        data.push(0);
        let offset = match self.body.rt.shapes.get(&data) {
            Some(&offset) => offset,
            None => {
                let offset = self.body.intern(&data)?;
                self.body.rt.shapes.insert(data, offset);
                offset
            }
        };
        let owner = self.body.constant(offset);
        let b = &mut self.body.b;
        let ptr = b
            .ins()
            .iadd_imm_s(owner, i64::from(shiki_rt::layout::BUFFER_SIZE));
        let len = b.ins().iconst(I64, text.len() as i64);
        let pass = direct::Pass::View(3);
        if self.heap.is_some() {
            self.bind(id, pass, &[owner, ptr, len]);
            return Ok(());
        }
        let at = self.address(id);
        self.materialize(at, pass, &[owner, ptr, len])
    }
    /// Empty the Slots of dying literals here. The runtime would only find
    /// that their owner is static. `dead` must name the actual occupants.
    fn forget_literals(&mut self, dead: &mut Vec<ValueId>) {
        dead.retain(|v| {
            let literal = self.literals.contains(v);
            if literal {
                self.forget(*v);
            }
            !literal
        });
    }
    fn slot_number(&mut self, v: ValueId) -> Value {
        let slot = self.map.slot(v);
        self.body.number(slot.0 as usize)
    }

    // No added CLIF instructions in a timing build. Even instrumented
    // objects may be invoked with a null pointer (including by the JIT).
    fn count(&mut self, offset: usize, amount: i64) {
        self.body.count(self.counts, offset, amount);
    }

    /// Evaluate the entry test of each `NativeCallCheck` once per activation,
    /// if a loop would repeat one. A test only asks whether the context has a
    /// published limit above the current depth. The root of the call stack
    /// publishes the limit, and it stays until that root returns. The depth
    /// returns to its value after every call, whether that fails or not. Tail
    /// jumps are the exception, so the caller excludes them. The key is the
    /// number of inlined calls around the check, each of which adds a level.
    ///
    /// As with [`SharedEntry`], the test selects the path of a check and never
    /// replaces one. Without a limit, every check still enters the runtime.
    fn entry_tests(&mut self, f: &Function, polled: &BTreeSet<(usize, usize)>) {
        use shiki_rt::layout::*;
        let checks = |b: usize| {
            let mut ops = f.blocks[b].instructions.iter();
            ops.any(|i| matches!(i.op, Op::NativeCallCheck(_)))
        };
        if !cyclic(f, polled).into_iter().any(checks) {
            return;
        }
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        let depth = b.ins().load(I32, flags, self.body.ctx, DEPTH_OFFSET);
        let limit = b.ins().load(I32, flags, self.body.ctx, LIMIT_OFFSET);
        let nested = b.ins().icmp_imm_s(IntCC::NotEqual, depth, 0);
        let levels = (0..f.blocks.len()).filter(|&b| checks(b));
        for level in levels.map(|b| f.inline_path(b).len()) {
            self.tests.entry(level).or_insert_with(|| {
                let at = b.ins().iadd_imm_s(depth, level as i64);
                let below = b.ins().icmp(IntCC::UnsignedLessThan, at, limit);
                let valid = b.ins().band(below, nested);
                // Keep the outcome in one register. A plain `band` moves
                // into each test, and then both of its operands stay live.
                let done = b.create_block();
                let outcome = b.append_block_param(done, I8);
                let [yes, no] = [1, 0].map(|v| b.ins().iconst(I8, v));
                b.ins().brif(valid, done, &[yes.into()], done, &[no.into()]);
                b.switch_to_block(done);
                outcome
            });
        }
    }

    fn poll(&mut self, failure: Block) -> Result<(), Error> {
        let code = self.body.cold_poll()?;
        self.check_cold(code, failure);
        Ok(())
    }
    fn word(&mut self, v: ValueId, method: u32) -> Value {
        let id = self.slot_number(v);
        let k = self.body.number(method as usize);
        self.body
            .helper("shiki_rt_word", &[self.frame, id, k])
            .unwrap()
    }
    fn emit_simd_sum_prologue(
        &mut self,
        cand: &simd::SimdSumLoop,
        failure: Block,
    ) -> Result<(), Error> {
        let normal_header = self.body.b.create_block();
        let i0 = self.read(cand.param_i);
        let acc0 = self.read(cand.param_acc);
        let seq_fn = match self.body.rt.seq {
            Some(id) => id,
            None => *self
                .body
                .rt
                .seq
                .insert(import(self.body.m, "shiki_rt_seq")?),
        };
        let ptr = self.body.ptr;
        let align = ptr.bytes().ilog2() as u8;
        let len_slot = self.body.b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            ptr.bytes(),
            align,
        ));
        let stride_slot = self.body.b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            ptr.bytes(),
            align,
        ));
        let len_addr = self.body.b.ins().stack_addr(ptr, len_slot, 0);
        let stride_addr = self.body.b.ins().stack_addr(ptr, stride_slot, 0);
        let seq_arg = self.slot_number(cand.seq_id);
        let seq_ref = self.body.m.declare_func_in_func(seq_fn, self.body.b.func);
        let seq_call = self
            .body
            .b
            .ins()
            .call(seq_ref, &[self.frame, seq_arg, len_addr, stride_addr]);
        let base_ptr = self.body.b.inst_results(seq_call)[0];
        let raw_len = self.body.b.ins().stack_load(ptr, ptr, len_slot, 0);
        let stride = self.body.b.ins().stack_load(ptr, ptr, stride_slot, 0);
        let len64 = if ptr == I64 {
            raw_len
        } else {
            self.body.b.ins().uextend(I64, raw_len)
        };

        let vec_loop = self.body.b.create_block();
        let cur_i = self.body.b.append_block_param(vec_loop, I64);
        let cur_acc = self.body.b.append_block_param(vec_loop, I64);
        let vec_done = self.body.b.create_block();
        let out_i = self.body.b.append_block_param(vec_done, I64);
        let out_acc = self.body.b.append_block_param(vec_done, I64);

        let non_neg = self
            .body
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, i0, 0);
        let len_minus_1 = self.body.b.ins().iadd_imm_s(len64, -1);
        let has_pair = self
            .body
            .b
            .ins()
            .icmp(IntCC::SignedLessThan, i0, len_minus_1);
        let can_vec = self.body.b.ins().band(non_neg, has_pair);
        self.body.b.ins().brif(
            can_vec,
            vec_loop,
            &[i0.into(), acc0.into()],
            normal_header,
            &[],
        );

        let poll_check = self.body.b.create_block();
        let do_poll = self.body.b.create_block();
        let vec_abort = self.body.b.create_block();
        let vec_body = self.body.b.create_block();
        let vec_step = self.body.b.create_block();
        let vec_ovf = self.body.b.create_block();

        self.body.b.switch_to_block(vec_loop);
        let more_pairs = self
            .body
            .b
            .ins()
            .icmp(IntCC::SignedLessThan, cur_i, len_minus_1);
        self.body.b.ins().brif(
            more_pairs,
            poll_check,
            &[],
            vec_done,
            &[cur_i.into(), cur_acc.into()],
        );

        self.body.b.switch_to_block(poll_check);
        let low_bits = self.body.b.ins().band_imm_u(cur_i, 1022);
        let need_poll = self.body.b.ins().icmp_imm_s(IntCC::Equal, low_bits, 0);
        self.body
            .b
            .ins()
            .brif(need_poll, do_poll, &[], vec_body, &[]);

        self.body.b.switch_to_block(do_poll);
        let poll_status = self.body.cold_poll()?;
        self.body
            .b
            .ins()
            .brif(poll_status, vec_abort, &[], vec_body, &[]);

        self.body.b.switch_to_block(vec_abort);
        self.define(cand.param_i, cur_i);
        self.define(cand.param_acc, cur_acc);
        self.body.b.ins().jump(failure, &[]);

        self.body.b.switch_to_block(vec_body);
        self.count(std::mem::offset_of!(Counts, vector_checks_elided), 2);
        let idx_ptr = if ptr == I64 {
            cur_i
        } else {
            self.body.b.ins().ireduce(ptr, cur_i)
        };
        let byte_off = self.body.b.ins().imul(idx_ptr, stride);
        let p0 = self.body.b.ins().iadd(base_ptr, byte_off);
        let p1 = self.body.b.ins().iadd(p0, stride);
        let x0 = self.body.b.ins().load(I64, MemFlagsData::new(), p0, 0);
        let x1 = self.body.b.ins().load(I64, MemFlagsData::new(), p1, 0);

        let v_x0 = self.body.b.ins().scalar_to_vector(I64X2, x0);
        let rhs_vec = self.body.b.ins().insertlane(v_x0, x1, 1);
        let x01 = self.body.b.ins().iadd(x0, x1);
        let prefix_rhs = self.body.b.ins().insertlane(v_x0, x01, 1);
        let acc_splat = self.body.b.ins().splat(I64X2, cur_acc);
        let sum_vec = self.body.b.ins().iadd(acc_splat, prefix_rhs);
        let s0 = self.body.b.ins().extractlane(sum_vec, 0);
        let lhs_vec = self.body.b.ins().insertlane(acc_splat, s0, 1);
        let xor1 = self.body.b.ins().bxor(lhs_vec, sum_vec);
        let xor2 = self.body.b.ins().bxor(rhs_vec, sum_vec);
        let ovf_vec = self.body.b.ins().band(xor1, xor2);
        let ovf_mask = self.body.b.ins().vhigh_bits(I32, ovf_vec);
        self.body
            .b
            .ins()
            .brif(ovf_mask, vec_ovf, &[], vec_step, &[]);

        self.body.b.switch_to_block(vec_step);
        let s1 = self.body.b.ins().extractlane(sum_vec, 1);
        let next_i = self.body.b.ins().iadd_imm_s(cur_i, 2);
        self.body
            .b
            .ins()
            .jump(vec_loop, &[next_i.into(), s1.into()]);

        self.body.b.switch_to_block(vec_ovf);
        let lane0_bit = self.body.b.ins().band_imm_u(ovf_mask, 1);
        let lane0_bad = self.body.b.ins().icmp_imm_s(IntCC::NotEqual, lane0_bit, 0);
        let cur_i_plus_1 = self.body.b.ins().iadd_imm_s(cur_i, 1);
        let fail_i = self.body.b.ins().select(lane0_bad, cur_i, cur_i_plus_1);
        let fail_acc = self.body.b.ins().select(lane0_bad, cur_acc, s0);
        self.body
            .b
            .ins()
            .jump(vec_done, &[fail_i.into(), fail_acc.into()]);

        self.body.b.switch_to_block(vec_done);
        self.define(cand.param_i, out_i);
        self.define(cand.param_acc, out_acc);
        self.body.b.ins().jump(normal_header, &[]);

        self.body.b.switch_to_block(normal_header);
        Ok(())
    }
    fn emit_scalar_sum_prologue(
        &mut self,
        cand: &simd::SimdSumLoop,
        failure: Block,
    ) -> Result<(), Error> {
        let normal_header = self.body.b.create_block();
        let i0 = self.read(cand.param_i);
        let acc0 = self.read(cand.param_acc);
        let seq_fn = match self.body.rt.seq {
            Some(id) => id,
            None => *self
                .body
                .rt
                .seq
                .insert(import(self.body.m, "shiki_rt_seq")?),
        };
        let ptr = self.body.ptr;
        let align = ptr.bytes().ilog2() as u8;
        let len_slot = self.body.b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            ptr.bytes(),
            align,
        ));
        let stride_slot = self.body.b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            ptr.bytes(),
            align,
        ));
        let len_addr = self.body.b.ins().stack_addr(ptr, len_slot, 0);
        let stride_addr = self.body.b.ins().stack_addr(ptr, stride_slot, 0);
        let seq_arg = self.slot_number(cand.seq_id);
        let seq_ref = self.body.m.declare_func_in_func(seq_fn, self.body.b.func);
        let seq_call = self
            .body
            .b
            .ins()
            .call(seq_ref, &[self.frame, seq_arg, len_addr, stride_addr]);
        let base_ptr = self.body.b.inst_results(seq_call)[0];
        let raw_len = self.body.b.ins().stack_load(ptr, ptr, len_slot, 0);
        let stride = self.body.b.ins().stack_load(ptr, ptr, stride_slot, 0);
        let len64 = if ptr == I64 {
            raw_len
        } else {
            self.body.b.ins().uextend(I64, raw_len)
        };

        let sc_loop = self.body.b.create_block();
        let cur_i = self.body.b.append_block_param(sc_loop, I64);
        let cur_acc = self.body.b.append_block_param(sc_loop, I64);
        let sc_done = self.body.b.create_block();
        let out_i = self.body.b.append_block_param(sc_done, I64);
        let out_acc = self.body.b.append_block_param(sc_done, I64);

        let non_neg = self
            .body
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, i0, 0);
        let has_elem = self.body.b.ins().icmp(IntCC::SignedLessThan, i0, len64);
        let can_fast = self.body.b.ins().band(non_neg, has_elem);
        self.body.b.ins().brif(
            can_fast,
            sc_loop,
            &[i0.into(), acc0.into()],
            normal_header,
            &[],
        );

        let poll_check = self.body.b.create_block();
        let do_poll = self.body.b.create_block();
        let sc_abort = self.body.b.create_block();
        let sc_body = self.body.b.create_block();
        let sc_step = self.body.b.create_block();

        self.body.b.switch_to_block(sc_loop);
        let more = self.body.b.ins().icmp(IntCC::SignedLessThan, cur_i, len64);
        self.body.b.ins().brif(
            more,
            poll_check,
            &[],
            sc_done,
            &[cur_i.into(), cur_acc.into()],
        );

        self.body.b.switch_to_block(poll_check);
        let low_bits = self.body.b.ins().band_imm_u(cur_i, 1023);
        let need_poll = self.body.b.ins().icmp_imm_s(IntCC::Equal, low_bits, 0);
        self.body
            .b
            .ins()
            .brif(need_poll, do_poll, &[], sc_body, &[]);

        self.body.b.switch_to_block(do_poll);
        let poll_status = self.body.cold_poll()?;
        self.body
            .b
            .ins()
            .brif(poll_status, sc_abort, &[], sc_body, &[]);

        self.body.b.switch_to_block(sc_abort);
        self.define(cand.param_i, cur_i);
        self.define(cand.param_acc, cur_acc);
        self.body.b.ins().jump(failure, &[]);

        self.body.b.switch_to_block(sc_body);
        let idx_ptr = if ptr == I64 {
            cur_i
        } else {
            self.body.b.ins().ireduce(ptr, cur_i)
        };
        let byte_off = self.body.b.ins().imul(idx_ptr, stride);
        let p0 = self.body.b.ins().iadd(base_ptr, byte_off);
        let x0 = self.body.b.ins().load(I64, MemFlagsData::new(), p0, 0);
        let (sum, bad) = self.body.b.ins().sadd_overflow(cur_acc, x0);
        self.body
            .b
            .ins()
            .brif(bad, sc_done, &[cur_i.into(), cur_acc.into()], sc_step, &[]);

        self.body.b.switch_to_block(sc_step);
        let next_i = self.body.b.ins().iadd_imm_s(cur_i, 1);
        self.body
            .b
            .ins()
            .jump(sc_loop, &[next_i.into(), sum.into()]);

        self.body.b.switch_to_block(sc_done);
        self.define(cand.param_i, out_i);
        self.define(cand.param_acc, out_acc);
        self.body.b.ins().jump(normal_header, &[]);

        self.body.b.switch_to_block(normal_header);
        Ok(())
    }
    /// Choose between the copies of a loop on its first taken edge, and queue
    /// them for emission.
    fn version<'l>(
        &mut self,
        l: &'l version::Loop,
        budget: cranelift_frontend::Variable,
        clones: &mut Vec<Emission<'l>>,
    ) {
        let promotion = self.dispatch(l, budget);
        if let Some(generic) = l.generic {
            clones.push((l.header, generic, None));
        }
        clones.extend(l.blocks.iter().map(|(&i, &dest)| {
            let version = (version::Version::Counted(l), promotion.clone());
            (i, dest, Some(version))
        }));
    }

    /// Leaving a clone (including propagation past several cleanup scopes)
    /// must pop the runtime caller list, even when no physical Frame exists.
    fn leave_inline(&mut self, root: usize, path: &[ir::FnId], keep: usize) {
        for depth in (keep..path.len()).rev() {
            let parent = path[..depth].last().map_or(root, |id| id.0);
            let frame = self.body.number(parent);
            self.body.leave_frame(frame);
        }
    }

    fn check(&mut self, status: Value, fail: Block) {
        let b = &mut self.body.b;
        let ok = b.create_block();
        b.ins().brif(status, fail, &[], ok, &[]);
        b.switch_to_block(ok);
    }
    /// The same check on a path which seldom runs.
    fn check_cold(&mut self, status: Value, fail: Block) {
        self.check(status, fail);
        let ok = self.body.b.current_block().unwrap();
        self.body.b.set_cold_block(ok);
    }
    fn define_edge(&mut self, id: ValueId, value: Value) {
        if let Some(&var) = self.cursors.get(&id) {
            self.body.b.def_var(var, value);
        } else {
            self.define(id, value);
        }
    }

    fn transfer(
        &mut self,
        src: &[ValueId],
        dst: &[ValueId],
        payload: usize,
        dead: &[ValueId],
        moves: &[u8],
        acquire: &[abi::Token],
    ) -> Result<(), Error> {
        self.transfer_records(src, dst, payload, dead, moves, acquire, &[])
    }
    /// The same with the further owners of virtual records, which follow the
    /// other values of the edge ([`Copies::add_further`]).
    #[allow(clippy::too_many_arguments)]
    fn transfer_records(
        &mut self,
        src: &[ValueId],
        dst: &[ValueId],
        payload: usize,
        dead: &[ValueId],
        moves: &[u8],
        acquire: &[abi::Token],
        further: &[(SlotId, SlotId, u8)],
    ) -> Result<(), Error> {
        if src.is_empty() && dead.is_empty() && acquire.is_empty() {
            return Ok(());
        }
        let slots = |ids: &[ValueId]| -> Vec<u32> {
            let slots = ids.iter().map(|&v| self.map.slot(v).0);
            slots.collect()
        };
        let mut words = slots(src);
        words.extend(further.iter().map(|(from, ..)| from.0));
        words.extend(slots(dst));
        words.extend(further.iter().map(|(_, to, _)| to.0));
        words.extend(slots(dead));
        for &v in dead {
            words.extend(self.map.siblings(v));
        }
        let mut payload = payload;
        // The bridge between the two layouts is the flag in the payload
        // count: (slot, fields) pairs and their number end the word list.
        // Only the first word of a pair names a Slot (#609).
        if !acquire.is_empty() {
            payload |= REUSE_EDGE;
            let count = |n: usize| {
                u32::try_from(n).map_err(|_| reject(Span::default(), "native slot width"))
            };
            for t in acquire {
                words.extend([self.map.slot(t.slot).0, count(t.fields)?]);
            }
            words.push(count(acquire.len())?);
        }
        let site = self.body.site(
            Span::default(),
            payload,
            (src.len() + further.len()) as i64,
            &words,
            moves,
        )?;
        self.body.helper("shiki_rt_edge", &[self.frame, site]);
        Ok(())
    }
    /// `shiki_rt_edge` for values without an owner, such as an `Option[Char]`
    /// from two branches: read all sources before the first write. The runtime
    /// still takes the edge if a target holds an earlier owner. Emit that call
    /// next, and then a jump to the returned block.
    fn copy_immediates(&mut self, src: &[ValueId], dst: &[ValueId]) -> Block {
        use scalar::{BORROWED, INNER, KIND, LEN, OWNER, PTR};
        // The fields as they were stored, so that the loads need not wait.
        const FIELDS: [(Type, i32); 5] =
            [(I64, 0), (I32, KIND), (I32, INNER), (I64, PTR), (I64, LEN)];
        let flags = MemFlagsData::trusted();
        let targets: Vec<_> = dst.iter().map(|&v| self.address(v)).collect();
        let sources: Vec<_> = src.iter().map(|&v| self.address(v)).collect();
        let b = &mut self.body.b;
        let owners: Vec<_> = targets
            .iter()
            .map(|&at| b.ins().load(I64, flags, at, OWNER))
            .collect();
        let owner = owners.into_iter().reduce(|a, c| b.ins().bor(a, c)).unwrap();
        let [fast, slow, done] = [(); 3].map(|()| b.create_block());
        b.set_cold_block(slow);
        b.ins().brif(owner, slow, &[], fast, &[]);
        b.switch_to_block(fast);
        let values: Vec<_> = sources
            .iter()
            .map(|&at| FIELDS.map(|(ty, offset)| b.ins().load(ty, flags, at, offset)))
            .collect();
        let none = b.ins().iconst(I32, 0);
        for (&at, values) in targets.iter().zip(values) {
            for ((_, offset), value) in FIELDS.into_iter().zip(values) {
                b.ins().store(flags, value, at, offset);
            }
            b.ins().store(flags, none, at, BORROWED);
        }
        b.ins().jump(done, &[]);
        b.switch_to_block(slow);
        done
    }
    fn operation(&mut self, site: Value, op: usize) -> Value {
        // Only a trap can be the first runtime operation in a virtual frame.
        self.materialize_frames();
        // Static traps also serve frameless functions. There is no
        // Frame from which the runtime can load the counter pointer.
        if op == 30 {
            self.count(std::mem::offset_of!(Counts, opcode_count), 1);
        }
        let code = self.body.number(op);
        self.body
            .helper("shiki_rt_value", &[self.body.ctx, self.frame, site, code])
            .unwrap()
    }
    fn value(
        &mut self,
        p: &Program<Function>,
        i: &Instruction,
        step: &abi::Step,
        repr: Repr,
        mut args: Vec<ValueId>,
    ) -> Result<Value, Error> {
        let mut data = vec![];
        let mut imm = 0;
        let op = match &i.op {
            // The verifier fixes the dimensions at this site. Keep this
            // descriptor with the slot, independent of the shared data owner.
            Op::Intrinsic(op, _) if op.name().starts_with("tensor.") => {
                data.extend(&op.name().as_bytes()["tensor.".len()..]);
                data.push(0);
                if let IrTy::Tensor(dtype, axes) = &i.result.ty {
                    let axes = axes
                        .iter()
                        .map(usize::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    data.extend(format!("Tensor[{dtype}, {axes}]\0").as_bytes());
                }
                121
            }
            Op::Intrinsic(ir::intrinsic::Intrinsic::CharIsXidStart, _) => 80,
            Op::Intrinsic(ir::intrinsic::Intrinsic::CharIsXidContinue, _) => 81,
            Op::Intrinsic(ir::intrinsic::Intrinsic::CharIsAlphabetic, _) => 54,
            Op::Intrinsic(ir::intrinsic::Intrinsic::CharIsNumeric, _) => 55,
            Op::Intrinsic(ir::intrinsic::Intrinsic::CharIsAlphanumeric, _) => 56,
            Op::Intrinsic(ir::intrinsic::Intrinsic::CharIsUppercase, _) => 57,
            Op::Intrinsic(ir::intrinsic::Intrinsic::CharIsLowercase, _) => 58,
            Op::Intrinsic(ir::intrinsic::Intrinsic::IntUnsignedText, _) => 59,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseFilled, _) => 109,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseNew, _) => 110,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseLen, _) => 111,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseAt, _) => 112,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseSlice, _) => 113,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DensePush, _) => 114,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseExtend, _) => 115,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseUtf8, _) => 116,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseValidUtf8, _) => 263,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseText, _) => 117,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseArray, _) => 118,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DensePack, _) => 119,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseExchange, _) => 120,
            Op::Intrinsic(ir::intrinsic::Intrinsic::ExactBinary, _) => 108,
            Op::Intrinsic(ir::intrinsic::Intrinsic::ProviderCall, _) => 107,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64ToF32, _) => 62,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64ToF16, _) => 63,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64ToBF16, _) => 64,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64IsInfinite, _) => 65,
            // AD modules preserve the tape index beside every F64 word.
            Op::Literal(Literal::F64(bits)) => {
                imm = *bits as i64;
                79
            }
            Op::Intrinsic(ir::intrinsic::Intrinsic::AdStopGradient, _) => 265,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Bits, _) => 60,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64FromBits, _) => 61,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Add, _) => 66,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Sub, _) => 67,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Mul, _) => 68,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Div, _) => 69,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Neg, _) => 71,
            Op::Intrinsic(ir::intrinsic::Intrinsic::IntToF64, _) => 76,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64ToInt, _) => 77,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64IsNan, _) => 78,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Abs, _) => 82,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Sqrt, _) => 83,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Rem, _) => 70,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Floor, _) => 84,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Ceil, _) => 85,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Round, _) => 86,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Trunc, _) => 87,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Min, _) => 88,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Max, _) => 89,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Powi, _) => 90,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Atan2, _) => 91,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Hypot, _) => 92,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Sin, _) => 93,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Cos, _) => 94,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Tan, _) => 95,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Asin, _) => 96,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Acos, _) => 97,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Atan, _) => 98,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Exp, _) => 99,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Ln, _) => 100,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Log10, _) => 101,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Log2, _) => 102,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Sinh, _) => 103,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Cosh, _) => 104,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Tanh, _) => 105,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Cbrt, _) => 106,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Pow, _) => 72,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64IsFinite, _) => 73,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Parse, _) => 74,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Parses, _) => 75,
            Op::Intrinsic(ir::intrinsic::Intrinsic::CharFrom, _) => 37,
            Op::Intrinsic(ir::intrinsic::Intrinsic::CharIsWhitespace, _) => 38,
            Op::Intrinsic(ir::intrinsic::Intrinsic::ValueEq, _) => 42,
            Op::Intrinsic(ir::intrinsic::Intrinsic::ValueCmp, _) => 43,
            Op::Intrinsic(
                ir::intrinsic::Intrinsic::ValueText | ir::intrinsic::Intrinsic::F64Text,
                _,
            ) => 48,
            Op::Intrinsic(ir::intrinsic::Intrinsic::ConsoleText, _) => {
                imm = 1;
                48
            }
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Fixed, _) => 123,
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64ExpFixed, _) => {
                imm = 1;
                123
            }
            Op::Intrinsic(ir::intrinsic::Intrinsic::StrUpper, _) => 49,
            Op::Intrinsic(ir::intrinsic::Intrinsic::StrLower, _) => 50,
            Op::Intrinsic(ir::intrinsic::Intrinsic::ValueNests, _) => 44,
            Op::Intrinsic(ir::intrinsic::Intrinsic::TrapText, _) => 45,
            Op::Intrinsic(ir::intrinsic::Intrinsic::ArrayFlatten, _) => 260,
            Op::Intrinsic(ir::intrinsic::Intrinsic::StrBytes, _) => 46,
            Op::Intrinsic(ir::intrinsic::Intrinsic::StrFromBytes, _) => 47,
            Op::Handle(..) | Op::HandleGroup(..) => unreachable!("indirect body call"),
            Op::Intrinsic(..) => {
                return Err(crate::native_codegen::Error::Unsupported(ir::Unsupported {
                    span: i.result.span,
                    feature: "native operation",
                }));
            }
            Op::Text(x) => {
                data.extend(x.as_bytes());
                imm = data.len() as i64;
                3
            }
            Op::Array(_) => 4,
            Op::Record(fields) => {
                let IrTy::Adt(id, _) = i.result.ty else {
                    unreachable!()
                };
                let adt = &p.adts[id.0];
                let Shape::Record(names) = &adt.shape else {
                    unreachable!()
                };
                data = record_descriptor(adt);
                for (field, v) in fields {
                    args[field.0] = *v;
                }
                if names
                    .iter()
                    .map(|f| f.item.name.as_str())
                    .min()
                    .is_some_and(|first| matches!(first, "0" | "@inner"))
                {
                    6
                } else {
                    5
                }
            }
            Op::Variant(tag, _) => {
                let IrTy::Adt(id, _) = i.result.ty else {
                    unreachable!()
                };
                imm = tag.0 as i64;
                let adt = &p.adts[id.0];
                if adt.named_variants.contains(&tag.0) {
                    let Shape::Enum(vs) = &adt.shape else {
                        unreachable!()
                    };
                    // A leading colon cannot occur in a source identifier.
                    data.push(b':');
                    data.extend(variant_name(p, id, tag.0));
                    field_names(&mut data, &vs[tag.0].1);
                } else {
                    data.extend(variant_name(p, id, tag.0));
                }
                if repr == Repr::EnumTag {
                    10
                } else if repr == Repr::NicheOption {
                    // Slot.inner distinguishes Some from None.
                    data.clear();
                    33
                } else if repr.is_unboxed_option_or_result()
                    // An AD module plans its float options as boxed. They still
                    // fit in the private Slot payload where nothing is tracked.
                    || (self.option_repr && abi::is_builtin_option_adt(&p.adts[id.0])
                        && matches!(&i.result.ty, IrTy::Adt(_, args) if args.as_slice() == [IrTy::F64]))
                {
                    32
                } else {
                    6
                }
            }
            Op::Environment(..) => 7,
            Op::Closure(id, _) => {
                imm = id.0 as i64;
                8
            }
            Op::MakeDyn { methods, .. } => {
                for id in methods {
                    data.extend((id.0 as u32).to_ne_bytes());
                }
                9
            }
            Op::Field(_, k) | Op::Capture(_, k) => {
                imm = k.0 as i64;
                // A dead tuple must not keep both arrays shared throughout
                // the next recursive call (e.g. merge sort).
                if self.rc && step.last_projection {
                    data.extend([1, 0, 0, 0]);
                    11 | 128
                } else {
                    11
                }
            }
            Op::Length(_) => 13,
            Op::Index(..) => 15,
            Op::View { .. } => 16,
            Op::Update { source, .. } | Op::Push(source, _) => {
                imm = i64::from(step.args.first() == Some(&Action::Move(*source)));
                if matches!(i.op, Op::Push(..)) { 18 } else { 17 }
            }
            Op::Perform(k, _) if p.operations[k.0].item.name.starts_with("$c.") => {
                // Perform selectors 0..3 belong to the console and $dbg.
                // The low bit selects the existing unboxed Result convention.
                imm = 4 + 2 * k.0 as i64 + i64::from(repr.is_unboxed_option_or_result());
                19
            }
            Op::Perform(k, _) if p.operations[k.0].item.name == "$cell.get" => 256,
            Op::Perform(k, _) if p.operations[k.0].item.name == "$cell.set" => 257,
            Op::Perform(k, _) if p.operations[k.0].item.name == "$cell.take" => 258,
            Op::Perform(k, _) if let Some(first) = ir::routed(p, *k) => {
                let dst = self.map.slot(i.result.id);
                let site = self.site(i.result.span, dst, first.0 as i64, &args, &[])?;
                let none = self.body.b.ins().iconst(I64, 0);
                let action = self.body.number(4);
                return Ok(self
                    .body
                    .helper(
                        "shiki_rt_effect",
                        &[self.body.ctx, self.frame, site, none, action],
                    )
                    .unwrap());
            }
            Op::Perform(k, _) => {
                let name = &p.operations[k.0].item.name;
                if self.body.m.get_name("shiki_rt_perform").is_some()
                    && (crate::native_codegen::USER_HOST.contains(&name.as_str())
                        || crate::native_codegen::net::contains(name))
                {
                    let data = crate::native_codegen::net::site_data(
                        p,
                        name,
                        &i.result.ty,
                        record_descriptor,
                    );
                    let site = self.site(
                        i.result.span,
                        self.map.slot(i.result.id),
                        i64::from(repr.is_unboxed_option_or_result()),
                        &args,
                        &data,
                    )?;
                    return Ok(self
                        .body
                        .helper("shiki_rt_perform", &[self.body.ctx, self.frame, site])
                        .unwrap());
                }
                if self.body.m.get_name("shiki_rt_task").is_some()
                    && let Some(index) = crate::native_codegen::TASK_HOST
                        .iter()
                        .position(|x| x == name)
                {
                    let dst = self.map.slot(i.result.id);
                    let site = self.site(i.result.span, dst, index as i64, &args, &[])?;
                    return Ok(self
                        .body
                        .helper("shiki_rt_task", &[self.body.ctx, self.frame, site])
                        .unwrap());
                }
                if let Some(index) = crate::native_codegen::COMPILER_HOST
                    .iter()
                    .position(|x| x == name)
                {
                    let dst = self.map.slot(i.result.id);
                    let site = self.site(i.result.span, dst, 0, &args, &[])?;
                    let op = self.body.number(index);
                    return Ok(self
                        .body
                        .helper(
                            "shiki_host_v1_perform",
                            &[self.body.ctx, self.frame, site, op],
                        )
                        .unwrap());
                }
                imm = ir::CONSOLE
                    .iter()
                    .chain(["$dbg"].iter())
                    .position(|s| *s == p.operations[k.0].item.name)
                    .unwrap() as i64;
                19
            }
            Op::NativeCallCheck(_) => unreachable!("inline depth check"),
            Op::NativeText(parts) => {
                imm = i64::from(step.args.contains(&Action::Move(parts[0])));
                264
            }
            Op::Concat(left, _) => {
                // A duplicate operand moves on its last occurrence.
                imm = i64::from(step.args.contains(&Action::Move(*left)));
                20
            }
            Op::Own(..) => 21,
            Op::Literal(_)
            | Op::IsVariant(..)
            | Op::ByteLength(_)
            | Op::CheckedAdd(..)
            | Op::CheckedSub(..)
            | Op::CheckedMul(..)
            | Op::CheckedDiv(..)
            | Op::CheckedRem(..)
            | Op::CheckedNeg(..)
            | Op::Not(..)
            | Op::Compare(..) => unreachable!("inline scalar"),
            Op::Call { .. } => unreachable!(),
        };
        // Only boxed, payload-less variants need an owner. The immediate
        // and null-niche representations above keep their existing tags.
        let op = if op == 3 || (op == 6 && args.is_empty() && matches!(i.op, Op::Variant(..))) {
            let text = op == 3;
            data = literal_header(text, imm, &data, step.consume.is_some());
            if !text && let Some(schema) = enum_layout(p, &i.result.ty) {
                // Preserve the immortal Header even in an enum with payloads.
                // Its embedded Buffer descriptor identifies the trailing table.
                use shiki_rt::layout::{DESC_KINDS, LANE_WIDTH};
                let start = if step.consume.is_some() { 0 } else { 4 };
                data[start + (LANE_WIDTH + DESC_KINDS) as usize + 7] = ENUM_ROW;
                data.push(0);
                data.extend(schema);
            }
            if text { 261 } else { 262 }
        } else {
            op
        };
        // The pool is read-only. A relative offset keeps each Site and
        // descriptor position independent in both JIT and object files.
        let shape = if matches!(op, 5 | 6) {
            descriptor(p, i, &data)
        } else {
            None
        };
        let scalar_shape = shape
            .as_ref()
            .is_some_and(|d| d[shiki_rt::layout::DESC_REFS as usize] == 0);
        if let Some(shape) = &shape {
            data = self.body.describe(shape)?.to_ne_bytes().to_vec();
        }
        // Move flags precede descriptor bytes. Pad for the Dyn method table.
        // Use physical field order (record fields can be reordered).
        let op = if self.rc
            && matches!(op, 4..=9 | 17 | 18 | 20 | 21)
            && step.args.iter().any(|a| matches!(a, Action::Move(_)))
        {
            let mut flags: Vec<_> = args
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    u8::from(step.args.contains(&Action::Move(*v)) && !args[i + 1..].contains(v))
                })
                .collect();
            flags.resize(flags.len().next_multiple_of(4), 0);
            flags.append(&mut data);
            data = flags;
            op | 128
        } else {
            op
        };
        // The token word follows the move flags. A field read hands over its
        // source and names the field count. A constructor takes the token of
        // the named physical Slot (#609).
        // A frameless call only admits virtual token sources. Their
        // projections never detached storage, so the token is empty.
        let word = if self.heap.is_some() {
            None
        } else if let Some(v) = step.consume {
            debug_assert!(matches!(op & 127, 5 | 6));
            Some(self.map.slot(v).0)
        } else {
            step.acquire
                .map(|t| u32::try_from(t.fields))
                .transpose()
                .map_err(|_| reject(i.result.span, "native slot width"))?
        };
        let op = if let Some(word) = word {
            let at = if op & 128 == 0 {
                0
            } else {
                args.len().next_multiple_of(4)
            };
            data.splice(at..at, word.to_ne_bytes());
            op | REUSE
        } else {
            op
        };
        debug_assert!(!step.take || matches!(op, 11 | 15 | 16));
        let op = if step.take { op | TAKE } else { op };
        let site = if self.heap.is_some() {
            let operands = ir::seq::operands(&i.op);
            let words: Vec<_> = args
                .iter()
                .map(|v| 1 + operands.iter().rposition(|w| w == v).unwrap() as u32)
                .collect();
            self.body.site(i.result.span, 0, imm, &words, &data)?
        } else {
            let dst = self.map.slot(i.result.id);
            self.site(i.result.span, dst, imm, &args, &data)?
        };
        if matches!(op, 256 | 257) {
            let payload = if op == 256 { i.result.id } else { args[1] };
            if self
                .regs
                .get(&payload)
                .is_some_and(|r| matches!(r.kind, 1 | 2 | 35 | 79))
            {
                return Ok(self.scalar_cell(site, op, args[0], payload, i.result.id));
            }
        }
        let mut code = op;
        if self.loans.contains(&i.result.id) {
            code |= BORROW;
        }
        if shape.is_some() {
            code |= shiki_rt::layout::STATIC_DESC as usize;
        }
        if matches!(op & !(128 | REUSE | TAKE), 4..=6 | 17 | 18) {
            code |= shiki_rt::layout::TYPED_VALUE as usize;
        }
        if self.stage_row {
            // A row can be consumed directly from this stack block.
            // C boxes it on a layout mismatch before publishing the new array.
            let dst = self.address(i.result.id);
            let b = &mut self.body.b;
            let slot = self.row_slot.get_or_insert_with(|| {
                b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    (shiki_rt::layout::FIXED_SIZE + shiki_rt::layout::MAX_ROW) as u32,
                    3,
                ))
            });
            let ptr = b.ins().stack_addr(I64, *slot, 0);
            b.ins().store(MemFlagsData::new(), ptr, dst, scalar::PTR);
            code |= shiki_rt::layout::STAGE_ROW as usize;
            // If this is a consuming scalar replacement the constructor
            // can pack straight into the unique destination. The adjacent
            // update still owns the bounds diagnostic and CoW fallback.
            if scalar_shape && let Some((source, index)) = self.row_target {
                let src = self.address(source);
                let at = self.read(index);
                let b = &mut self.body.b;
                b.ins().store(MemFlagsData::new(), src, dst, 0);
                b.ins().store(MemFlagsData::new(), at, dst, scalar::LEN);
                code |= shiki_rt::layout::DIRECT_ROW as usize;
            }
        }
        Ok(self.operation(site, code))
    }
}

/// ADR 0420. The aligned read-only Site pool is owned by the object or
/// JITModule. No relocations: literal bytes follow the Buffer prefix.
/// A reuse token, if any, will occupy the four bytes of alignment padding.
fn literal_header(text: bool, imm: i64, bytes: &[u8], token: bool) -> Vec<u8> {
    let mut data = vec![0; if token { 0 } else { 4 }];
    let tag = if text { 0 } else { imm as u32 };
    let depth = u32::from(!text && !matches!(bytes, b"@tree" | b"@braun" | b"@result"));
    let layout = if cfg!(target_endian = "little") {
        (3 << 24) | depth
    } else {
        (depth << 8) | 3
    };
    let len = if text { bytes.len() as u64 } else { 0 };
    let prefix = if text {
        bytes.iter().take_while(|b| b.is_ascii()).count() as u64
    } else {
        0
    };
    data.extend(u64::MAX.to_ne_bytes());
    data.extend(tag.to_ne_bytes());
    data.extend(layout.to_ne_bytes());
    const TEXT_BLOCK: usize = 256;
    let indexed = bytes.len() > TEXT_BLOCK && prefix < len;
    let nul_and_padding = 8 - bytes.len() % 8;
    // Older v3 objects have capacity == text_len and no trailing index.
    let capacity = if indexed {
        len + nul_and_padding as u64 + 8 * (1 + len / TEXT_BLOCK as u64)
    } else {
        len
    };
    use shiki_rt::layout::*;
    let start = data.len() - H_LEN as usize;
    data.resize(start + BUFFER_SIZE as usize, 0);
    let stride = if text { 1 } else { STRIDE as u16 };
    let at = start + LANE_WIDTH as usize;
    data[at..at + 2].copy_from_slice(&stride.to_ne_bytes());
    let at = start + CAPACITY as usize;
    for (i, word) in [capacity, len, prefix].into_iter().enumerate() {
        data[at + 8 * i..at + 8 * i + 8].copy_from_slice(&word.to_ne_bytes());
    }
    data.extend(bytes);
    // utf8.c uses a read-only rank directory after the NUL for long,
    // non-ASCII literals. Align relative to the payload, not the Site prefix.
    if indexed {
        data.resize(data.len() + nul_and_padding, 0);
        let mut rank = 0u64;
        data.extend(rank.to_ne_bytes());
        for block in bytes.as_chunks::<TEXT_BLOCK>().0 {
            // Count starts even if the last scalar crosses a block boundary.
            rank += block.iter().filter(|&&b| b & 0xc0 != 0x80).count() as u64;
            data.extend(rank.to_ne_bytes());
        }
    }
    data
}

/// The display name of a variant, or a marker for a representation which the
/// runtime treats specially. Empty for a tuple. Without the terminating NUL.
fn variant_name(p: &Program<Function>, id: ir::AdtId, tag: usize) -> &[u8] {
    let ir::Shape::Enum(cases) = &p.adts[id.0].shape else {
        unreachable!()
    };
    let name = &cases[tag].0.name;
    let owner = &p.adts[id.0].item.name;
    if matches!(
        owner.as_str(),
        "std::wasmgc_prelude::WgTree" | "<prelude>::WgTree"
    ) {
        b"@tree"
    } else if matches!(
        owner.as_str(),
        "std::wasmgc_prelude::WgBraun" | "<prelude>::WgBraun"
    ) {
        b"@braun"
    } else if matches!(
        owner.as_str(),
        "std::wasmgc_prelude::WgOr" | "<prelude>::WgOr"
    ) {
        b"@result"
    } else if let [field] = cases[tag].1.as_slice()
        && let IrTy::Adt(payload, _) = field.ty
        && p.adts[payload.0].item.name == format!("{owner}@{}", shiki_syntax::variant_name(name))
    {
        // ADR 0120. The generated record already has the variant name.
        b"@record"
    } else if name != shiki_syntax::TUPLE {
        shiki_syntax::variant_name(name).as_bytes()
    } else {
        b""
    }
}

/// The display name of a record, then the storage index and name of each
/// field, sorted by name.
pub fn record_descriptor(adt: &ir::Adt) -> Vec<u8> {
    let mut data = Vec::new();
    let full = adt.item.name.as_str();
    let name = full.rsplit("::").next().unwrap_or(full);
    let name = name.rsplit('@').next().unwrap_or(name);
    let Shape::Record(fields) = &adt.shape else {
        unreachable!("checked record")
    };
    // `show` prints these by kind, not by their private fields.
    if (matches!(name, "WgMap" | "WgSet" | "WgEnumSet" | "WgU64") && fields.len() == 1
        || matches!(name, "WgEnumMap" | "WgI128" | "WgU128") && fields.len() == 2
        || name == "WgDeque" && matches!(fields.as_slice(), [root] if root.item.name == "root")
        || name == "WgKeyHeap" && fields.len() == 5
        || name == "WgIter")
        && (full.starts_with("std::wasmgc_prelude::") || full.starts_with("<prelude>::"))
    {
        data.push(b'@');
    }
    if full == "std.exact::BigInt" {
        // Numeric structural order also applies inside aggregate keys (ADR 0440).
        data.extend(b"@bigint");
    } else if matches!(
        full,
        "std.exact::Rational" | "std.exact::Decimal" | "std.exact::BigFloat"
    ) {
        // The runtime also renders exact numbers inside aggregates.
        data.extend(b"@exact");
    } else if full == "@Complex" {
        data.extend(b"@Complex");
    } else if full != shiki_syntax::TUPLE {
        data.extend(name.as_bytes());
    }
    field_names(&mut data, fields);
    data
}

fn field_names(data: &mut Vec<u8>, fields: &[ir::Field]) {
    data.push(0);
    let names = fields.iter().enumerate();
    let mut names: Vec<_> = names.map(|(j, f)| (f.item.name.as_str(), j)).collect();
    names.sort();
    for (name, j) in names {
        data.extend(format!("{j}\0{name}\0").as_bytes());
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_codegen) enum LoopMode {
    SlotBaseline,
    ScalarClif,
    DotF64x2,
    SimdI64x2,
}

// Only the linked prelude has this private WgTree representation. The
// ordinary call transfer mask also describes the helper's consumed inputs.
fn is_tree(p: &Program<Function>, ty: &IrTy) -> bool {
    matches!(ty, IrTy::Adt(id, _) if matches!(p.adts[id.0].item.name.as_str(),
        "<prelude>::WgTree" | "std::wasmgc_prelude::WgTree"))
}

/// Reads the tree through the record of a `Map`, see `get_tree` in maps.c.
const THROUGH_MAP: i64 = 64;
const MAP_GET_NICHE: i64 = 33 + THROUGH_MAP;
const MAP_CONTAINS: i64 = 35 + THROUGH_MAP;
const MAP_GET_OR: i64 = 36 + THROUGH_MAP;

// Stage 2 selects tree_*_named for keys whose canonical order differs
// from the native table's order (including unsigned keys). Only replace
// a wrapper when its actual specialization calls the ordinary primitive.
fn prelude_call<'a>(p: &'a Program<Function>, f: &Function, name: &str) -> Option<&'a Function> {
    f.blocks.iter().flat_map(|b| &b.instructions).find_map(|i| {
        let Op::Call {
            target: Callee::Direct(id),
            ..
        } = &i.op
        else {
            return None;
        };
        let target = &p.functions[id.0];
        (target.prelude_item()?.1 == name).then_some(target)
    })
}

// The text functions of the prelude whose result owns its bytes (#1247).
fn text_kernel(name: &str, params: &[ir::Param], result: &IrTy, repr: Repr) -> Option<i64> {
    let of = |t: &IrTy, item| matches!(t, IrTy::Array(t) if **t == item);
    let option = |item| matches!(result, IrTy::Adt(_, ts) if ts.as_slice() == [item]);
    match (name, params) {
        (_, [s, ..]) if s.ty != IrTy::String => None,
        ("string_split_whitespace", [_]) if of(result, IrTy::String) => Some(48),
        ("string_trim", [_]) if *result == IrTy::String => Some(49),
        ("string_trim_start", [_]) if *result == IrTy::String => Some(50),
        ("string_trim_end", [_]) if *result == IrTy::String => Some(51),
        ("char_list", [_]) if of(result, IrTy::Char) => Some(52),
        ("string_get", [_, k])
            if k.ty == IrTy::Int && option(IrTy::Char) && matches!(repr, Repr::InlineOption(_)) =>
        {
            Some(53)
        }
        ("string_substring", [_, a, b])
            if a.ty == IrTy::Int
                && b.ty == IrTy::Int
                && option(IrTy::String)
                && repr == Repr::NicheOption =>
        {
            Some(54)
        }
        _ => None,
    }
}

fn prelude_kernel(p: &Program<Function>, callee: &Function, repr: Repr) -> Option<i64> {
    let sig = &callee.signature;
    if repr == Repr::UnboxedResult
        && sig.effects == ir::Effects::default()
        && let [input] = sig.params.as_slice()
        && let IrTy::Adt(id, types) = &sig.result
        && abi::is_builtin_result_adt(&p.adts[id.0])
        && let [output, IrTy::String] = types.as_slice()
    {
        match (sig.item.name.as_str(), &input.ty, output) {
            ("std.bytes::hex", IrTy::Array(t), IrTy::String) if **t == IrTy::Int => {
                return Some(40);
            }
            ("std.bytes::from_hex", IrTy::String, IrTy::Array(t)) if **t == IrTy::Int => {
                return Some(41);
            }
            _ => {}
        }
    }
    let (_, name) = callee.prelude_item()?;
    let args = sig.params.as_slice();
    if name == "collect_buffer"
        && matches!(args, [lo, hi] if lo.ty == IrTy::Int && hi.ty == IrTy::Int)
    {
        let IrTy::Array(item) = &sig.result else {
            return None;
        };
        return Some(match **item {
            IrTy::Int => 14,
            IrTy::F64 => 15,
            IrTy::F32 => 16,
            IrTy::Bool => 17,
            IrTy::Char => 19,
            _ => return None,
        });
    }
    if name == "char_offset" {
        return matches!(args, [s, k] if s.ty == IrTy::String && k.ty == IrTy::Int && sig.result == IrTy::Int).then_some(4);
    }
    if let Some(kernel) = text_kernel(name, args, &sig.result, repr) {
        return Some(kernel);
    }
    let root = &args.first()?.ty;
    let get = || match repr {
        Repr::NicheOption => Some(33),
        Repr::InlineOption(_) => Some(32),
        Repr::BoxedAdt => Some(6),
        _ => None,
    };
    let primitive = |f: &Function, op| prelude_call(p, f, op).is_some();
    if *root == IrTy::StrView {
        return match (name, args.len()) {
            ("view_piece", 3)
                if args[1].ty == IrTy::Int
                    && args[2].ty == IrTy::Int
                    && sig.result == IrTy::StrView =>
            {
                Some(47)
            }
            ("view_share", 1) if sig.result == IrTy::StrView => Some(46),
            ("view_byte", 2) if args[1].ty == IrTy::Int && sig.result == IrTy::Int => Some(42),
            ("view_trim", 3)
                if args[1].ty == IrTy::Bool
                    && args[2].ty == IrTy::Bool
                    && sig.result == IrTy::StrView =>
            {
                Some(45)
            }
            ("view_match", 3)
                if args[1].ty == IrTy::String
                    && args[2].ty == IrTy::Int
                    && sig.result == IrTy::Bool =>
            {
                Some(43)
            }
            ("view_search", 3)
                if args[1].ty == IrTy::String
                    && args[2].ty == IrTy::Bool
                    && sig.result == IrTy::Int =>
            {
                Some(44)
            }
            _ => None,
        };
    }
    if matches!(root, IrTy::Adt(id, _) if matches!(p.adts[id.0].item.name.as_str(),
        "<prelude>::WgDeque" | "std::wasmgc_prelude::WgDeque"))
    {
        return Some(match (name, args.len()) {
            ("deque_push_back", 2) => 20,
            ("deque_push_front", 2) => 21,
            ("deque_pop_back" | "deque_pop_front", 1) => {
                let base = if repr == Repr::NicheOption { 22 } else { 24 };
                base + i64::from(name.ends_with("_front"))
            }
            ("deque_len", 1) => 26,
            ("deque_get", 2) => match get()? {
                6 => 27,
                32 => 28,
                _ => 29,
            },
            ("deque_window", 3) => 30,
            _ => return None,
        });
    }
    if abi::is_map(p, root) {
        // ADR 0464: the wrapper may already be fused. In either form
        // require the ordinary primitive, never tree_get_named/tree_put_named.
        let ordinary = |wrapper, tree| {
            primitive(callee, tree)
                || prelude_call(p, callee, wrapper).is_some_and(|f| primitive(f, tree))
        };
        return Some(match (name, args.len()) {
            ("map_get", 2) if primitive(callee, "tree_get") => get()? + THROUGH_MAP,
            ("map_put", 3) if *root == sig.result && primitive(callee, "tree_put") => 5,
            ("map_contains_key", 2)
                if sig.result == IrTy::Bool && ordinary("map_get", "tree_get") =>
            {
                MAP_CONTAINS
            }
            ("map_get_or", 3) if args[2].ty == sig.result && ordinary("map_get", "tree_get") => {
                MAP_GET_OR
            }
            ("map_insert", 3)
                if matches!(&sig.result, IrTy::Adt(id, args)
                if matches!(p.adts[id.0].item.name.as_str(), "<prelude>::WgOr" | "std::wasmgc_prelude::WgOr")
                    && matches!(args.as_slice(), [ty] if ty == root)) =>
            {
                ordinary("map_put", "tree_put").then_some(7)?
            }
            ("map_remove", 2) if *root == sig.result && primitive(callee, "tree_remove") => 8,
            _ => return None,
        });
    }
    if matches!(root, IrTy::Adt(id, _) if matches!(p.adts[id.0].item.name.as_str(),
        "<prelude>::WgSet" | "std::wasmgc_prelude::WgSet"))
        && args.len() == 2
    {
        let same = *root == sig.result;
        return match name {
            // A Set is the record of its tree, like a Map.
            "set_contains" if sig.result == IrTy::Bool && primitive(callee, "tree_get") => {
                Some(MAP_CONTAINS)
            }
            "set_insert" if same && primitive(callee, "tree_put") => Some(9),
            "set_remove" if same && primitive(callee, "tree_remove") => Some(8),
            _ => None,
        };
    }
    if !is_tree(p, root) {
        return None;
    }
    Some(match (name, args.len()) {
        ("tree_put", 3) if *root == sig.result => 1,
        ("tree_remove", 2) if *root == sig.result => 2,
        ("size", 1) if sig.result == IrTy::Int => 3,
        ("tree_get", 2) => get()?,
        _ => return None,
    })
}

#[allow(clippy::too_many_arguments)]
pub(in crate::native_codegen) fn translate<M: Module>(
    m: &mut M,
    mut b: FunctionBuilder<'_>,
    rt: &mut Runtime,
    out: &mut Generated,
    n: usize,
    p: &Program<Function>,
    plan: &abi::Frame,
    loop_mode: LoopMode,
    config: NativeOptConfig,
    proofs: Proofs,
    compress: bool,
    indirect_entry: bool,
) -> Result<(), Error> {
    let option_repr = config.option_repr;
    let f = &p.functions[n];
    let ptr = m.isa().pointer_type();
    if ptr != I64 {
        return Err(reject(f.signature.item.span, "64-bit slot layout required"));
    }
    let offset = rt.layout.frame_offset;
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    // The caller and this body read the same plan (#610).
    let convention = if indirect_entry {
        None
    } else {
        rt.direct[n].clone()
    };
    let (direct, boundary) = match convention {
        Some(c) if c.framed.is_some() => (None, Some(c)),
        c => (c, None),
    };
    let private = direct.as_ref().or(boundary.as_ref());
    let mut regs = scalar::registers(&mut b, plan);
    let indirect = private.is_none()
        && (indirect_entry || rt.indirect_only[n])
        && rt.tracked.is_empty()
        && !rt.adapters.contains_key(&n)
        && plan.rc_elision;
    let leaf = indirect && indirect::leaf(f, plan, &regs);
    let frameless = direct.is_some() || leaf;
    let layout = direct.as_ref().and_then(|c| c.heap.as_ref());
    let mut returns = vec![];
    let mut zeros = vec![];
    if let Some(c) = private.filter(|c| c.registers) {
        for ty in c.result.lanes() {
            let var = b.declare_var(ty);
            let zero = if ty == F64 {
                b.ins().f64const(0.0)
            } else {
                b.ins().iconst(ty, 0)
            };
            b.def_var(var, zero);
            zeros.push(zero);
            returns.push(var);
        }
    }
    let incoming = b.block_params(start).to_vec();
    let ctx = incoming[0];
    let null = b.ins().iconst(ptr, 0);
    let (parent, call, result, counts) = if let Some(c) = private.filter(|c| !c.uniform()) {
        let counts = if rt.instrument {
            *incoming.last().unwrap()
        } else if c.has_parent() {
            // Runtime RC counters can be requested independently of CLIF
            // instrumentation, including by the JIT.
            b.ins().load(I64, MemFlagsData::new(), incoming[1], 16)
        } else {
            null
        };
        let parent = if c.has_parent() { incoming[1] } else { null };
        let dst = if c.registers {
            null
        } else {
            incoming[c.prefix() - 1]
        };
        (parent, null, dst, counts)
    } else {
        (incoming[1], incoming[2], incoming[3], incoming[4])
    };
    if f.declaration.is_some() {
        let one = b.ins().iconst(I32, 1);
        b.ins().return_(&[one]);
        b.seal_all_blocks();
        b.finalize(m.target_config());
        return Ok(());
    }
    let adapter = rt.adapters.get(&n).copied();
    // Both the early domain error and normal return must use the
    // caller's Result layout. Bit 2 is AD_UNBOXED in collections.c.
    let result_flag = if matches!(adapter, Some((_, true))) {
        4
    } else {
        0
    };
    let tracking = !rt.tracked.is_empty();
    let wrapper = f.lifted == Some(LiftedKind::FunctionItem) || adapter.is_some();
    let previous = b.ins().load(I32, MemFlagsData::new(), ctx, offset);
    let frame = b.ins().iconst(I32, n as i64);
    let blocks: Vec<_> = f.blocks.iter().map(|_| b.create_block()).collect();
    let exit = b.create_block();
    let status = b.append_block_param(exit, I32);
    let ret = b.append_block_param(exit, I32);
    let move_ret = b.append_block_param(exit, I32);
    let mut body = Body {
        m,
        b,
        ctx,
        ptr,
        frame,
        exit,
        rt,
        status_slot: None,
    };
    let one = body.number(1);
    let none = body.number(u32::MAX as usize);
    let trees: BTreeSet<_> = f
        .blocks
        .iter()
        .flat_map(|b| {
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        })
        .filter_map(|d| is_tree(p, &d.ty).then_some(d.id))
        .collect();
    let tails = f
        .blocks
        .iter()
        .any(|b| matches!(b.terminator.as_ref().unwrap().kind, Exit::TailJump(_)));
    let frames = if body.rt.limits && !wrapper && !tracking {
        frames::plan(f, frameless, |bi| {
            let routed = config.value_ops && !frameless;
            pure(f, plan, bi, &regs, direct.as_ref(), routed, &trees, false)
        })
    } else {
        None
    };
    let own = frames.as_ref().is_some_and(|v| v.own);
    let mut room = None;
    if let Some(v) = frames.as_ref().filter(|v| v.own) {
        // Without room, the entry below takes place as for any function.
        let valid = body.room(v.levels, false);
        let b = &mut body.b;
        let slow = b.create_block();
        b.set_cold_block(slow);
        let begin = b.create_block();
        let outcome = b.append_block_param(begin, I8);
        let yes = b.ins().iconst(I8, 1);
        b.ins().brif(valid, begin, &[yes.into()], slow, &[]);
        b.switch_to_block(slow);
        room = Some((begin, outcome));
    }
    // The arguments that this activation has to release, in reverse.
    let mut owned = vec![];
    if let Some(c) = private {
        let mut k = c.prefix();
        for (&pass, &pin) in c.params.iter().zip(&c.borrowed) {
            if !pin {
                owned.extend(pass.owner_lanes().into_iter().map(|i| incoming[k + i]));
            }
            k += pass.lanes().count();
        }
        owned.reverse();
    }
    if !wrapper {
        let entered = if own {
            body.cold_enter(n)?
        } else {
            body.enter_frame(frame)
        };
        let bad = body.b.create_block();
        let ok = body.b.create_block();
        body.b.ins().brif(entered, bad, &[], ok, &[]);
        body.b.switch_to_block(bad);
        // Owned arguments were transferred before the depth check.
        for &owner in &owned {
            body.helper("shiki_rt_release", &[counts, owner]);
        }
        let mut failed = vec![entered];
        failed.extend(&zeros);
        body.b.ins().return_(&failed);
        body.b.switch_to_block(ok);
    }
    let room = room.map(|(begin, outcome)| {
        let no = body.b.ins().iconst(I8, 0);
        body.b.ins().jump(begin, &[no.into()]);
        body.b.switch_to_block(begin);
        outcome
    });
    // ADR 0281 contract 1 (#587). Each `tail_jump` enters one more logical
    // frame in this physical frame. Remember the depth of the first entry
    // so the common exit can leave every repeated frame, after a return or
    // a trap alike, before leaving its own.
    if tails && wrapper {
        return Err(reject(f.signature.item.span, "native tail jump"));
    }
    let entry_depth = tails.then(|| {
        let at = body.rt.layout.depth_offset;
        body.b.ins().load(I32, MemFlagsData::new(), ctx, at)
    });
    // Calls never overlap within a single activation. Reserve one scratch
    // closure before the edge staging area and one scoped evidence record.
    // The closure has a logical ID above every Core value.
    let evidence = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|i| match i.op {
            Op::Handle(..) => Some(EVIDENCE),
            Op::HandleGroup(..) => Some(GROUP_EVIDENCE),
            Op::Perform(id, _) => p.operations[id.0].handleable().then_some(EVIDENCE),
            _ => None,
        })
        .max()
        .map(|bytes| {
            let slot = body.b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                bytes,
                3,
            ));
            body.b.ins().stack_addr(ptr, slot, 0)
        });
    let scratch = ValueId(plan.values.keys().map(|v| v.0 + 1).max().unwrap_or(1));
    let simd_candidates = if !frameless
        && !tracking
        && matches!(loop_mode, LoopMode::SimdI64x2 | LoopMode::ScalarClif)
    {
        simd::analyze_and_verify(f, plan).map_err(Error::Plan)?
    } else {
        BTreeMap::new()
    };
    if tracking {
        regs.retain(|id, _| plan.values[id] != Repr::Number(Scalar::F64));
    }
    let params: Vec<_> = f.blocks[0].params.iter().map(|d| d.id).collect();
    // Verified entry borrows (ADR 0287). The frame elides the retain only
    // when the call site also passes that argument as a caller-pinned Borrow.
    let borrows: Vec<_> = params
        .iter()
        .map(|v| u8::from(plan.accepts_pin(*v)))
        .collect();
    // The trusted prelude implements sorted maps and sets by inserting into
    // immutable arrays. Fuse the two range copies and concatenation only in
    // compiler builds. Keep the ordinary argument and result ownership ABI.
    let insert = body.m.get_name("shiki_host_v1_insert").is_some()
        && f.signature.item.name == "<prelude>::insert_at"
        && f.blocks.len() == 1
        && matches!(f.blocks[0].params.as_slice(), [xs, at, x]
            if xs.ty == f.signature.result && at.ty == ir::IrTy::Int
            && matches!(&xs.ty, ir::IrTy::Array(item) if **item == x.ty));
    // ADR 0328: a portable lane kernel first tries the packed runtime
    // lanes. Its verified body runs only when a lane would trap.
    let kernel = if insert || tracking {
        None
    } else {
        option_repr
            .then(|| crate::native_codegen::columnar::kernel(p, f))
            .flatten()
            .or_else(|| sequence::kernel(p, f, option_repr))
            // A tracked callback can capture a heap built outside AD. Its
            // portable operations need the AVL tree, so let heap_key_direction
            // return zero in the ordinary pass too whenever adapters exist.
            .filter(|&op| op != sequence::HEAP_KEY_DIRECTION || body.rt.adapters.is_empty())
            .or_else(|| crate::simd::native_kernel(&f.signature.item.name, params.len()))
    };
    let callback = kernel.is_some_and(crate::native_codegen::sequence::callback);
    let extra = insert || kernel.is_some() || adapter.is_some();
    // The failure path of a block enters its handler. A vectorized header
    // also polls on behalf of the protected body it replaces.
    let handlers: Vec<_> = f
        .blocks
        .iter()
        .enumerate()
        .map(|(bi, block)| {
            block.unwind.or_else(|| {
                simd_candidates
                    .get(&bi)
                    .and_then(|c| f.blocks[c.first_body].unwind)
            })
        })
        .collect();
    let comparisons = map::comparisons(f);
    let complex: BTreeSet<_> = f
        .blocks
        .iter()
        .flat_map(|b| {
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        })
        .filter_map(|d| {
            matches!(&d.ty, IrTy::Adt(id, _) if p.adts[id.0].item.name == "@Complex")
                .then_some(d.id)
        })
        .collect();
    let packed: BTreeSet<_> = f
        .blocks
        .iter()
        .flat_map(|b| {
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        })
        .filter_map(|d| {
            matches!(&d.ty, IrTy::Adt(id, _) if body.rt.packed.contains(id)).then_some(d.id)
        })
        .collect();
    let routes = if config.value_ops && !frameless {
        project::routes(p, f, plan, &regs, &complex)
    } else {
        vec![]
    };
    let early = if frameless {
        vec![]
    } else {
        early::plan(f, plan)
    };
    // Use exactly the kernels selected for this call site. A user method
    // with the same name, or a call using the direct ABI, cannot opt in.
    let mut kernels = BTreeMap::new();
    if !frameless {
        for i in f.blocks.iter().flat_map(|b| &b.instructions) {
            if let Op::Call {
                target: Callee::Direct(id),
                ..
            } = i.op
                && body.rt.direct[id.0].is_none()
            {
                let dst = i.result.id;
                let callee = &p.functions[id.0];
                // These two prelude matches observe only the key/value of
                // extreme. Other callers may need the original subtrees.
                if matches!(f.prelude_item(), Some((_, "extreme_key" | "extreme_item")))
                    && matches!(callee.prelude_item(), Some((_, "extreme")))
                    && matches!(callee.signature.params.as_slice(), [tree, first]
                        if is_tree(p, &tree.ty) && tree.ty == callee.signature.result
                            && first.ty == IrTy::Bool)
                {
                    kernels.insert(dst, 18);
                } else if let Some(kernel) = prelude_kernel(p, callee, plan.values[&dst]) {
                    kernels.insert(dst, kernel);
                }
            }
        }
    }
    let (polled, order) = control_flow(f);
    let probes = probes::Probes::analyze(p, f, plan, &kernels, evidence.is_none(), &order);
    if !frameless && !probes.slices.is_empty() {
        for i in f.blocks.iter().flat_map(|b| &b.instructions) {
            if let Some(&kernel) = probes.slices.get(&i.result.id)
                && let Op::Call {
                    target: Callee::Direct(id),
                    ..
                } = i.op
                && body.rt.direct[id.0].is_none()
            {
                kernels.insert(i.result.id, kernel);
            }
        }
    }
    let returned = if tracking || layout.is_some() || !config.value_ops {
        BTreeSet::new()
    } else {
        stores::returned(p, f)
    };
    let mut loans = plan.local_borrows(
        f,
        &probes.chains,
        !tracking && config.value_ops,
        &returned,
        |d| {
            matches!(
                kernels.get(&d).copied(),
                Some(10 | 12 | 13 | 57..=59 | MAP_GET_NICHE)
            )
        },
        |d, k| match kernels.get(&d).copied() {
            Some(10 | 11 | 57..=59) => k == 0,
            // Map and Set edits detach compact row keys on insertion.
            Some(5 | 7 | 8 | 9) => k == 1,
            // Boxed / inline / niche get, contains_key and get_or. A
            // default or an inserted value must retain its own reference.
            Some(6 | 32 | 33 | 70 | 96 | MAP_GET_NICHE | MAP_CONTAINS | MAP_GET_OR) => k < 2,
            _ => false,
        },
    );
    if let Some(layout) = layout {
        loans.extend(layout.pins.iter().copied());
    }
    // The caller holds every owner of a borrowed record until we are back.
    if let Some(c) = &boundary {
        let passes = c.params.iter().zip(&c.borrowed);
        loans.extend(
            params
                .iter()
                .zip(passes)
                .filter(|&(_, (pass, &pin))| pin && matches!(pass, direct::Pass::Fields(_)))
                .map(|(&v, _)| v),
        );
    }
    if !tracking {
        loans.extend(fields::lent(
            f,
            plan,
            &body.rt.fields[n],
            &body.rt.direct,
            |b, at, v| early.get(b).is_some_and(|e| e[at].arrays.contains(&v)),
        ));
    }
    let payloads = payload::Payloads::new(
        p,
        f,
        plan,
        &regs,
        plan.rc_elision && !tracking && !extra && !tails && handlers.iter().all(Option::is_none),
    );
    let facts = Facts {
        f,
        payloads: &payloads,
        plan,
        early: &early,
        regs: &regs,
        direct: &body.rt.direct,
        proofs: &proofs,
        comparisons: &comparisons,
        routes: &routes,
        handlers: &handlers,
        scratch: (evidence.is_some() || !probes.paired.is_empty()).then_some(scratch),
    };
    // The differentiation adapters and the fused compiler insertion access
    // their parameter Slots outside the Core instructions. They are tiny.
    let mut identity = if !compress {
        Some("disabled")
    } else if adapter.is_some() {
        Some("differentiation adapter")
    } else if insert {
        Some("fused insertion")
    } else {
        None
    };
    let mut map = match identity {
        Some(_) => SlotMap::identity(&facts),
        None => SlotMap::compressed(&facts).unwrap_or_else(|why| {
            identity = Some(why);
            SlotMap::identity(&facts)
        }),
    };
    if !frameless && !tracking {
        let unread = depth::unread(f);
        let shapes = body.rt.fields[n].iter();
        let shapes = shapes.filter(|(v, _)| !(unread.contains(v) && loans.contains(v)));
        map.reserve(&facts, shapes.map(|(&v, s)| (v, s.owners().count())));
    }
    out.slot_frames.push(map.stats(
        &facts,
        &f.signature.item.name,
        frameless.then(|| direct.as_ref().is_some_and(|c| c.composite)),
        if indirect_entry {
            Some(Exclusion::Root("dynamic-method", None))
        } else {
            body.rt.exclusions[n].clone()
        },
        identity,
    ));
    let size = map.size;
    let ready = body.b.create_block();
    let (local, spec) = if let Some(layout) = layout {
        let local = if layout.scratch == 0 {
            parent
        } else {
            // Only the operands and destination of one helper are ever live.
            // This stack buffer neither pushes the chunk nor owns references.
            let slot = body.b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                layout.scratch_bytes() as u32,
                3,
            ));
            let at = body.b.ins().stack_addr(I64, slot, 0);
            let flags = MemFlagsData::new();
            let chunk = body.b.ins().load(I64, flags, parent, 8);
            let len = body.b.ins().iconst(I64, layout.scratch as i64);
            for (v, off) in [(parent, 0), (chunk, 8), (counts, 16), (len, 24)] {
                body.b.ins().store(flags, v, at, off);
            }
            at
        };
        body.b.ins().jump(ready, &[]);
        (local, null)
    } else if frameless {
        body.b.ins().jump(ready, &[]);
        (null, null)
    } else {
        // The arguments of a private boundary are not in the frame of the
        // caller, so the frame starts without them.
        let slots: Vec<_> = params.iter().map(|&v| map.slot(v).0).collect();
        let (slots, borrows) = match boundary {
            Some(_) => (&[][..], &[][..]),
            None => (&slots[..], &borrows[..]),
        };
        let spec = body.site(
            f.signature.item.span,
            if extra { size } else { 0 },
            (size + usize::from(extra) + 2 * usize::from(callback)) as i64,
            slots,
            borrows,
        )?;
        if indirect && let Some(cell) = indirect::cell_leaf(p, f, &regs) {
            body.cell_entry(cell, parent, call, counts, previous);
        }
        let local = body
            .helper("shiki_rt_frame", &[ctx, parent, call, counts, spec])
            .unwrap();
        let oom = body.b.create_block();
        // The frame already contains the caller's synchronized operands.
        // Only the portable path needs to load them into SSA registers.
        let entry = if kernel.is_some() {
            body.b.create_block()
        } else {
            ready
        };
        body.b.ins().brif(local, entry, &[], oom, &[]);
        body.b.switch_to_block(oom);
        for &owner in &owned {
            body.helper("shiki_rt_release", &[counts, owner]);
        }
        if !wrapper {
            body.leave_frame(previous);
        }
        let mut failed = vec![one];
        failed.extend(&zeros);
        body.b.ins().return_(&failed);
        if let Some(code) = kernel {
            body.b.switch_to_block(entry);
            type Describe = fn(&ir::core::Function, &IrTy) -> Option<i64>;
            let described: Option<(usize, Describe)> = match code {
                sequence::HEAP_KEY_DIRECTION => Some((0, sequence::heap_key)),
                sequence::SORTED_BY_LOOKUP => Some((1, sequence::lookup_key)),
                _ => None,
            };
            if let Some((closure, describe)) = described {
                // Pass the proven projection (or zero for the portable body)
                // in the result scratch word, as sort_by does below.
                use shiki_rt::layout::{SLOTS, STRIDE};
                let flags = MemFlagsData::new();
                let at = |i: usize| i64::from(SLOTS) + i as i64 * i64::from(STRIDE);
                let arg = body
                    .b
                    .ins()
                    .iadd_imm_s(local, at(map.slot(params[closure]).0 as usize));
                let id = body.b.ins().load(ptr, flags, arg, 0);
                let mut key = null;
                for (i, candidate) in p.functions.iter().enumerate() {
                    if let Some(column) = describe(candidate, &f.signature.params[closure].ty) {
                        let hit = body.b.ins().icmp_imm_s(IntCC::Equal, id, i as i64);
                        let column = body.b.ins().iconst(ptr, column);
                        key = body.b.ins().select(hit, column, key);
                    }
                }
                let dst = body.b.ins().iadd_imm_s(local, at(size));
                body.b.ins().store(flags, key, dst, 0);
            }
            if code == sequence::RESERVE_ARRAY {
                use shiki_rt::layout::{SLOTS, STRIDE};
                let IrTy::Array(item) = &f.signature.result else {
                    unreachable!("checked by the kernel")
                };
                let layout = body.b.ins().iconst(ptr, reserved_layout(p, item));
                let at = SLOTS + size as i32 * STRIDE;
                body.b.ins().store(MemFlagsData::new(), layout, local, at);
            }
            if callback {
                use shiki_rt::layout::{SLOTS, STRIDE};
                let flags = MemFlagsData::new();
                let arg = map.slot(params[1]).0 as i64;
                let at = body
                    .b
                    .ins()
                    .iadd_imm_s(local, i64::from(SLOTS) + arg * i64::from(STRIDE));
                let index = body.b.ins().load(ptr, flags, at, 0);
                let IrTy::Function(args, ..) = &f.signature.params[1].ty else {
                    unreachable!()
                };
                let (address, table) =
                    body.callback_address(p, &out.functions, index, args.len() + 1, true)?;
                let found = body.b.create_block();
                body.b.ins().brif(address, found, &[], ready, &[]);
                body.b.switch_to_block(found);
                let address = if table {
                    body.b.ins().load(ptr, flags, address, 0)
                } else {
                    address
                };
                let dst = body
                    .b
                    .ins()
                    .iadd_imm_s(local, i64::from(SLOTS) + size as i64 * i64::from(STRIDE));
                body.b.ins().store(flags, address, dst, 0);
                if code == 0x1110 {
                    let mut key = null;
                    for (id, candidate) in p.functions.iter().enumerate() {
                        if let Some(field) = crate::native_codegen::sequence::sort_key(candidate) {
                            let hit = body.b.ins().icmp_imm_s(IntCC::Equal, index, id as i64);
                            let column = body.b.ins().iconst(ptr, field);
                            key = body.b.ins().select(hit, column, key);
                        }
                    }
                    body.b.ins().store(flags, key, dst, STRIDE);
                }
                // A trapping callback must see the same caller span as
                // the indirect call in the portable loop.
                let span = f
                    .blocks
                    .iter()
                    .flat_map(|block| &block.instructions)
                    .find(|inst| {
                        matches!(
                            inst.op,
                            Op::Call {
                                target: Callee::Closure(_),
                                ..
                            }
                        )
                    })
                    .map_or(f.signature.item.span, |inst| inst.result.span);
                let caller = body.number(out.frames.len());
                out.frames.push(Frame {
                    function: ir::FnId(n),
                    name: out.frames[n].name.clone(),
                    span,
                });
                body.b.ins().store(flags, caller, ctx, offset);
            }
            let op = body.number(code as usize);
            let status = body
                .helper("shiki_rt_simd", &[ctx, local, spec, op])
                .unwrap();
            if callback {
                body.b
                    .ins()
                    .store(MemFlagsData::new(), body.frame, ctx, offset);
            }
            let fallback = body
                .b
                .ins()
                .icmp_imm_s(IntCC::Equal, status, SIMD_FALLBACK as i64);
            let packed = body.b.create_block();
            body.b.ins().brif(fallback, ready, &[], packed, &[]);
            body.b.switch_to_block(packed);
            let dst = body.number(size);
            let zero = body.number(0);
            body.b.ins().brif(
                status,
                exit,
                &[status.into(), none.into(), zero.into()],
                exit,
                &[status.into(), dst.into(), one.into()],
            );
        }
        (local, spec)
    };
    let pairs = if direct.as_ref().is_some_and(|d| d.composite) {
        direct::pairs(&mut body.b, plan, layout.map(|l| &**l))
    } else {
        BTreeMap::new()
    };
    let shared_lanes = body
        .rt
        .share_results
        .then(|| direct::result_lanes(f, &body.rt.direct));
    let flow = (config.slot_sync && !frameless)
        .then(|| flow::Flow::new(f, &map, &handlers, boundary.is_none()));
    // Relative offsets keep the table position independent and linear in
    // the total length of the names. Pure direct functions never spill.
    let mut tag_names = BTreeMap::new();
    if !frameless || layout.is_some() {
        let mut tables = BTreeMap::new();
        for d in f.blocks.iter().flat_map(|b| {
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        }) {
            if plan.values[&d.id] != Repr::EnumTag {
                continue;
            }
            let IrTy::Adt(id, _) = d.ty else {
                unreachable!()
            };
            let offset = match tables.entry(id) {
                std::collections::btree_map::Entry::Occupied(e) => *e.get(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    let Shape::Enum(vs) = &p.adts[id.0].shape else {
                        unreachable!()
                    };
                    let mut bytes = vec![0; vs.len() * 8];
                    for k in 0..vs.len() {
                        let delta = bytes.len() as i64;
                        bytes[k * 8..][..8].copy_from_slice(&delta.to_ne_bytes());
                        bytes.extend(variant_name(p, id, k));
                        if p.adts[id.0].named_variants.contains(&k) {
                            bytes.extend(b" {}");
                        }
                        bytes.push(0);
                    }
                    *e.insert(body.intern(&bytes)?)
                }
            };
            tag_names.insert(d.id, offset);
        }
    }
    let integers: BTreeMap<_, _> = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|i| match i.op {
            Op::Literal(Literal::Int(n)) => Some((i.result.id, n)),
            _ => None,
        })
        .collect();
    let rotations = scalar::rotations(f);
    let mut s = Slots {
        narrow: scalar::narrow(f, &integers, &rotations, &proofs.no_overflow),
        words: BTreeMap::new(),
        rotations,
        tag_names,
        field_slot: None,
        item_slot: None,
        heap_at: 0,
        heap_synced: None,
        row_slot: None,
        stage_row: false,
        row_target: None,
        integers,
        deferred: if tracking {
            BTreeSet::new()
        } else {
            scalar::deferred(f)
        },
        regs,
        cursors: payloads
            .cursors
            .iter()
            .filter(|_| !frameless)
            .map(|&v| (v, body.b.declare_var(I64)))
            .collect(),
        loans: loans.clone(),
        literals: f
            .blocks
            .iter()
            .zip(&plan.blocks)
            .flat_map(|(b, x)| b.instructions.iter().zip(&x.steps))
            .filter(|(i, step)| matches!(i.op, Op::Text(_)) && step.consume.is_none())
            .map(|(i, _)| i.result.id)
            .collect(),
        heap: layout.map(|l| {
            let mut h = l.declare(&mut body.b);
            h.pins.extend(loans);
            h.pins.extend(&payloads.cursors);
            // Omitted parameters have no reference on any cleanup path.
            h.pins.extend(&payloads.unused);
            h
        }),
        tuple_cache: BTreeMap::new(),
        fields: if tracking {
            BTreeMap::new()
        } else {
            fields::declare(&mut body.b, &body.rt.fields[n])
        },
        depths: if tracking {
            BTreeMap::new()
        } else {
            depth::of(p, f, &body.rt.fields[n])
        },
        returns,
        pairs,
        shared_lanes,
        result_area: None,
        map,
        flow,
        occupant: BTreeMap::new(),
        synced: BTreeSet::new(),
        region: map::frame_region(f),
        elided_syncs: 0,
        complex,
        packed,
        body,
        frame: local,
        pinned_args: BTreeMap::new(),
        counts,
        rc: plan.rc_elision,
        // Option[F64] normally steals Slot.inner for the payload kind.
        // Tracked constructors need it for the tape index instead.
        option_repr: option_repr && !tracking,
        proofs,
        promoted: Default::default(),
        elided: (0, 0),
        overflow: None,
        entry: None,
        tests: BTreeMap::new(),
        room: room.map(frames::Room::Fixed),
        frames: Default::default(),
    };
    s.body.b.switch_to_block(ready);
    if frameless {
        s.count(std::mem::offset_of!(Counts, frameless_count), 1);
    }
    if leaf {
        s.indirect_entry(parent, call, &params, f.lifted.is_none());
    } else if let Some(call) = &direct {
        s.direct_entry(call, &params, &incoming[call.prefix()..]);
    } else if let Some(call) = &boundary {
        s.framed_entry(call, &params, &incoming[call.prefix()..])?;
    } else {
        for &id in &params {
            s.reload(id);
        }
    }
    if let Some(v) = &frames {
        // This test also covers every `NativeCallCheck` of the activation.
        if !v.own {
            if tails {
                s.room = Some(frames::Room::Moving(s.body.b.declare_var(I8)));
            }
            s.test_room(v.levels);
        }
    } else if entry_depth.is_none() {
        s.entry_tests(f, &polled);
    }
    // The success of a virtual activation has no frame to leave.
    let quick = own.then(|| s.body.b.create_block());
    // The caller rows of inlined calls, by the block that makes the call.
    let mut callers = BTreeMap::<usize, usize>::new();
    // One budget per activation, shared across nested loops and versions.
    let budget = s.body.b.declare_var(I32);
    let interval = s.body.b.ins().iconst(I32, chunks::POLL_INTERVAL);
    s.body.b.def_var(budget, interval);
    s.body.b.ins().jump(blocks[0], &[]);
    // The Stage 2 user bridge enables dot products. Reserve those headers
    // before selecting scalar array loops in the same function.
    let mut dots = BTreeMap::new();
    if !frameless && !tracking && matches!(loop_mode, LoopMode::SimdI64x2 | LoopMode::DotF64x2) {
        for bi in 0..f.blocks.len() {
            if let Some(dot) = simd::dot(f, bi) {
                dots.insert(bi, dot);
            }
        }
    }
    // Counted and general loops share one budget for their copies.
    let mut copying = version::FUNCTION_BUDGET;
    for pass in [Pass::CountedLoop, Pass::GeneralLoop] {
        refusal::enter(pass, n, &f.signature.item.name);
    }
    let facts = std::cell::LazyCell::new(|| reach::Facts::new(f, &s.integers, &s.proofs));
    let tested = !s.tests.is_empty();
    let need =
        |blocks: &mut dyn Iterator<Item = usize>| hoist::need(f, frames.as_ref(), tested, blocks);
    let mut later = BTreeSet::new();
    let version = |b: &mut FunctionBuilder<'_>, budget: &mut usize, turn: version::Turn<'_>| {
        version::analyze(
            budget,
            &s.integers,
            p,
            f,
            b,
            &s.regs,
            &dots,
            matches!(loop_mode, LoopMode::DotF64x2),
            frameless,
            plan,
            &s.proofs,
            |blocks| need(&mut blocks.iter().copied()),
            &facts,
            turn,
        )
    };
    let mut loops = if (!frameless || layout.is_some())
        && !tracking
        && matches!(loop_mode, LoopMode::SlotBaseline | LoopMode::DotF64x2)
    {
        let turn = version::Turn::First(&mut later);
        version(&mut s.body.b, &mut copying, turn)
    } else {
        let reason = if frameless { "frameless" } else { "loop-mode" };
        version::refuse_all(f, Pass::CountedLoop, reason, |h| dots.contains_key(&h));
        BTreeMap::new()
    };
    // Other loops that access a dense array through one unchanged buffer. The
    // `bce` switch disables them together with every other range fact.
    let context = general::Context {
        p,
        f,
        plan,
        regs: &s.regs,
        early: &early,
        map: &s.map,
        polled: &polled,
        order: &order,
        pins: s.heap.as_ref().map(|h| &h.pins),
        integers: &s.integers,
        proofs: &s.proofs,
        facts: &facts,
    };
    let (regions, refused) = if (!frameless || layout.is_some())
        && !tracking
        && s.proofs.enabled
        && matches!(loop_mode, LoopMode::SlotBaseline | LoopMode::DotF64x2)
    {
        general::analyze(
            &context,
            &mut s.body.b,
            &mut copying,
            &mut s.body.rt.loop_copies,
            loops.len(),
            |b| dots.contains_key(&b) || loops.values().any(|l| l.blocks.contains_key(&b)),
            |blocks| need(&mut blocks.iter().copied()),
        )
    } else {
        let reason = if frameless { "frameless" } else { "loop-mode" };
        version::refuse_all(f, Pass::GeneralLoop, reason, |h| {
            dots.contains_key(&h) || loops.contains_key(&h)
        });
        Default::default()
    };
    out.general_copies += regions.len();
    if !later.is_empty() {
        let taken = |b| regions.values().any(|r| r.blocks.contains_key(&b));
        let turn = version::Turn::Second(&later, loops.len() + regions.len(), &taken);
        loops.extend(version(&mut s.body.b, &mut copying, turn));
    }
    let mut versioned: BTreeSet<_> = loops
        .values()
        .flat_map(|l| l.blocks.keys().copied())
        .chain(regions.values().flat_map(|r| r.blocks.keys().copied()))
        .collect();
    let light = |b: usize| {
        let routed = config.value_ops && !frameless;
        pure(f, plan, b, &s.regs, direct.as_ref(), routed, &trees, true)
    };
    // What is left only keeps the buffers of arrays that it does not change.
    let pinned = {
        let edits = keyed::edits(p, f);
        let apart = |b| {
            versioned.contains(&b)
                || edits.contains(&b)
                || dots.contains_key(&b)
                || simd_candidates.contains_key(&b)
        };
        let context = invariant::Context {
            general: &context,
            virtual_records: &s.fields.keys().copied().collect(),
            apart: &apart,
            pure: &light,
            need: &|blocks| need(&mut blocks.iter().copied()),
        };
        invariant::analyze(
            &context,
            &mut s.body.b,
            &mut copying,
            &mut s.body.rt.loop_copies,
            loops.len() + regions.len(),
            refused,
        )
    };
    out.invariant_copies += pinned.len();
    // Such a copy is a twin of its loop: it does the same with every register
    // and Slot. What holds for the blocks of one holds for those of the other.
    let twins: BTreeMap<_, _> = pinned
        .values()
        .flat_map(|c| c.blocks.keys().map(move |&b| (b, c.header)))
        .collect();
    // Counted loops which stay as they are only move their polls and tests. The
    // original of a twin leaves for the copy where its chunk may not end.
    let counted = chunks::plain(f, &mut s.body.b, &polled, &s.integers, |b| {
        versioned.contains(&b)
            || twins.contains_key(&b)
            || dots.contains_key(&b)
            || simd_candidates.contains_key(&b)
    });
    let counted_blocks: BTreeMap<_, _> = counted
        .values()
        .flat_map(|c| c.blocks.iter().map(move |&b| (b, c)))
        .collect();
    let mut hoisted = if tracking {
        BTreeMap::new()
    } else {
        hoist::analyze(
            f,
            &mut s.body.b,
            frames.as_ref(),
            tested,
            &polled,
            &order,
            &s.integers,
            light,
            |b| {
                versioned.contains(&b)
                    || twins.contains_key(&b)
                    || dots.contains_key(&b)
                    || simd_candidates.contains_key(&b)
            },
        )
    };
    versioned.extend(hoisted.values().flat_map(|c| c.blocks.keys()));
    hoisted.extend(pinned);
    // All copies share the same poll budget. A generic write retries
    // dispatch at the original header after CoW. Read-only fallbacks
    // stay generic because their layout cannot change.
    let row_reads = if (!frameless || layout.is_some()) && !tracking {
        project::projections(p, f, &s.regs)
    } else {
        project::Reads::default()
    };
    let stores = if (!frameless || layout.is_some()) && !tracking && s.rc && config.value_ops {
        stores::analyze(p, f, plan, &s.regs, &row_reads, &early, layout.is_some())
    } else {
        BTreeMap::new()
    };
    let cuts = if (!frameless || layout.is_some()) && !tracking && s.rc && config.value_ops {
        stack::analyze(p, f, plan, &s.regs, &s.integers)
    } else {
        BTreeMap::new()
    };
    let heaps = if frameless || tracking || !s.rc || !config.value_ops {
        keyed::Matches::default()
    } else {
        let context = keyed::Context {
            p,
            f,
            plan,
            early: &early,
            payloads: &payloads,
            reads: &row_reads,
        };
        context.matches(&mut s, |from, to| {
            !polled.contains(&(from, to))
                && [from, to].iter().all(|b| {
                    !versioned.contains(b)
                        && !twins.contains_key(b)
                        && !counted_blocks.contains_key(b)
                        && !loops.contains_key(b)
                        && !regions.contains_key(b)
                        && !dots.contains_key(b)
                        && !simd_candidates.contains_key(b)
                })
                && f.inline_path(from) == f.inline_path(to)
        })
    };
    // Entry tests carried along plain jumps, by target. A target emitted
    // before its predecessor finds none and tests again.
    let chained = straight_line(f, &order);
    let batches = hoist::batches(
        f,
        plan,
        &chained,
        &s.regs,
        &s.integers,
        &s.proofs,
        |(b, at)| early.get(b).is_some_and(|e| !e[at].arrays.is_empty()),
        |id| out.frames[id].name.starts_with("std.ffi."),
    );
    let mut entries = BTreeMap::new();
    // The skipped tests of a chain stay in place without a predecessor. Their
    // edges to the arms start in blocks that the first test can also enter.
    let chains = chains::analyze(f, |from, to| {
        let t = &plan.blocks[from].exits[1];
        let chunk = |b| chunks::around(&hoisted.get(twins.get(&b)?)?.chunks, b).map(|c| c.header);
        !versioned.contains(&from)
            && !versioned.contains(&to)
            && twins.get(&from) == twins.get(&to)
            // An edge out of a counted loop closes its chunk, so it stays.
            && counted_blocks.get(&from).map(|c| c.header)
                == counted_blocks.get(&to).map(|c| c.header)
            && chunk(from) == chunk(to)
            && !polled.contains(&(from, to))
            && t.args.iter().all(|a| matches!(a, Action::Move(_)))
            && t.cleanup.is_empty()
            && t.acquire.is_empty()
            && t.abandon.is_empty()
            && f.inline_path(from) == f.inline_path(to)
            // The head can define only registers. F64 has none under AD.
            && f.blocks[to].instructions.iter().all(|i| {
                !matches!(i.op, Op::Literal(_)) || s.regs.contains_key(&i.result.id)
            })
            && (frameless || s.map.dead(plan, f, from, ir::BlockId(to), false).is_empty())
    });
    let diamonds = if tracking
        || !s.proofs.enabled
        || !matches!(loop_mode, LoopMode::SlotBaseline | LoopMode::DotF64x2)
    {
        BTreeMap::new()
    } else {
        diamond::analyze(&diamond::Context {
            f,
            plan,
            regs: &s.regs,
            integers: &s.integers,
            early: &early,
            map: (!frameless).then_some(&s.map),
            polled: &polled,
        })
    };
    let mut arms = BTreeMap::new();
    for (&head, chain) in &chains {
        for twin in [false, true] {
            if twin && !twins.contains_key(&head) {
                continue;
            }
            for &(_, b) in &chain.cases {
                arms.insert((b, true, twin), s.body.b.create_block());
            }
            if chain.last != head {
                arms.insert((chain.last, false, twin), s.body.b.create_block());
            }
        }
    }
    let mut clones = Vec::new();
    for r in regions.values() {
        let promotion = s.promote(r, blocks[r.header]);
        clones.extend(r.blocks.iter().map(|(&i, &dest)| {
            let version = (version::Version::General(r), promotion.clone());
            (i, dest, Some(version))
        }));
    }
    for c in hoisted.values() {
        s.body.b.switch_to_block(c.entry);
        let room = s.require_room(c.need, blocks[c.header]);
        let promotion = version::Promotion {
            room,
            ..s.pin_arrays(c, blocks[c.header])
        };
        s.body.b.ins().jump(c.blocks[&c.header], &[]);
        // A twin takes over what its predecessor knows, so that one comes first.
        clones.extend(c.blocks.iter().rev().map(|(&i, &dest)| {
            let version = (version::Version::Hoisted(c), promotion.clone());
            (i, dest, Some(version))
        }));
    }
    let mut originals = blocks
        .iter()
        .enumerate()
        .map(|(i, &block)| (i, block, None));
    while let Some((bi, emitted, version)) = originals.next().or_else(|| clones.pop()) {
        let block = &f.blocks[bi];
        s.synced.clear();
        s.occupant.clear();
        s.words.clear();
        s.region = bi;
        let twin = version.is_some() && twins.contains_key(&bi);
        s.entry = entries.remove(&(bi, twin));
        if let Some(flow) = &mut s.flow {
            let delivered = flow.enter(bi);
            let shared = s.map.is_compressed();
            for d in &block.params[..delivered] {
                if !payloads.scalars.contains(&d.id)
                    && !payloads.unused.contains(&d.id)
                    && s.regs.get(&d.id).is_some_and(|r| r.reloads(shared))
                    && let Some(slot) = s.map.get(d.id)
                {
                    s.occupant.insert(slot, d.id);
                    s.synced.insert(d.id);
                }
            }
        }
        s.body.b.switch_to_block(emitted);
        let path = f.inline_path(bi);
        let logical = path.last().map_or(n, |id| id.0);
        s.body.frame = if logical == n {
            frame
        } else {
            s.body.number(logical)
        };
        let real = frames.as_ref().map_or(path.len(), |v| v.real[bi]);
        s.frames = frames.as_ref().map_or_else(Default::default, |v| {
            let calls = (real..path.len()).map(|k| {
                let site = v.sites[bi][k];
                (call_row(&mut callers, out, f, n, site), path[k].0)
            });
            frames::Virtual {
                own: own.then_some(n),
                calls: calls.collect(),
            }
        });
        let active = version.map(
            |(v, promotion): (version::Version<'_>, version::Promotion)| {
                s.promoted = promotion;
                v
            },
        );
        if active.is_none() {
            s.promoted = Default::default();
        }
        // Such a copy has only the destinations of its edges in common with
        // the others.
        let (active, free) = match active {
            Some(version::Version::Hoisted(c)) => (None, Some(c)),
            _ => (active, None),
        };
        if insert {
            let code = s
                .body
                .helper("shiki_host_v1_insert", &[ctx, local, spec])
                .unwrap();
            let dst = s.body.number(size);
            let zero = s.body.number(0);
            s.body.b.ins().brif(
                code,
                exit,
                &[code.into(), none.into(), zero.into()],
                exit,
                &[code.into(), dst.into(), one.into()],
            );
            continue;
        }
        // Cold, so that the blocks which split its incoming edges do not sit
        // in the middle of a loop.
        let failure = s.body.b.create_block();
        s.body.b.set_cold_block(failure);
        if let Some((op, _)) = adapter {
            use ir::intrinsic::Intrinsic::*;
            let mode = match op {
                AdGrad => 1,
                AdValueAndGrad => 2,
                AdHvp | AdSecondDerivative => 3,
                _ => unreachable!(),
            };
            let start = s.raw_site(block.span, size, mode | result_flag, &params, &[])?;
            let status = s.operation(start, 126);
            // Domain errors return Err and skip the callback.
            let early = s.body.b.ins().icmp_imm_s(IntCC::Equal, status, 2);
            let next = s.body.b.create_block();
            let zero = s.body.number(0);
            let dst = s.body.number(size);
            s.body.b.ins().brif(
                early,
                exit,
                &[zero.into(), dst.into(), one.into()],
                next,
                &[],
            );
            s.body.b.switch_to_block(next);
            s.check(status, failure);
        }
        if let Some(l) = active.and_then(version::Version::counted)
            && let Some(a) = &l.axpy
            && a.header == bi
        {
            s.axpy(a, budget, l.blocks[&l.latch]);
            out.simd_loops += 1;
        }
        if let Some(dot) = dots.remove(&bi) {
            s.dot(dot, failure)?;
            out.simd_loops += 1;
        }
        if let Some(cand) = simd_candidates.get(&bi) {
            match loop_mode {
                LoopMode::SimdI64x2 => {
                    s.emit_simd_sum_prologue(cand, failure)?;
                    out.simd_loops += 1;
                }
                LoopMode::ScalarClif => {
                    s.emit_scalar_sum_prologue(cand, failure)?;
                }
                LoopMode::SlotBaseline | LoopMode::DotF64x2 => unreachable!(),
            }
        }
        let bp = &plan.blocks[bi];
        s.tuple_cache.clear();
        // Each failure edge sees exactly the owners acquired so far. Reset
        // block-local owner lanes on re-entry, including loop iterations.
        if let Some(layout) = layout {
            for step in &bp.steps {
                if layout.values[&step.result].owner() {
                    s.forget(step.result);
                }
            }
        }
        let mut store_join = None;
        for (at, (inst, step)) in block.instructions.iter().zip(&bp.steps).enumerate() {
            let d = &inst.result;
            s.join_heap(&heaps, bi, at);
            if active.is_none()
                && let Some(store) = stores.get(&d.id)
                && !s.pinned(store.source)
            {
                debug_assert!(store_join.is_none());
                store_join = Some(s.direct_store(store)?);
            }
            if active.is_none()
                && let Some(cut) = cuts.get(&d.id)
            {
                debug_assert!(store_join.is_none());
                store_join = s.truncate(cut);
            }
            // Every operation drops the entry test, unless it proves below
            // that it can neither call nor change the context.
            let entry = s.entry.take();
            if let Some(version) = active
                && s.promoted_row(inst, version.counted().is_none(), failure)?
            {
                continue;
            }
            s.stage_row = layout.is_none() && s.rc && matches!(inst.op, Op::Record(_))
                && block.instructions.get(at + 1).is_some_and(|next|
                    matches!(next.op, Op::Update { value, .. } | Op::Push(_, value) if value == d.id)
                    && bp.steps[at + 1].args.contains(&Action::Move(d.id)));
            if layout.is_none()
                && s.rc
                && !tracking
                && matches!(&inst.op, Op::Variant(_, args) if !args.is_empty())
                && enum_layout(p, &d.ty).is_some()
                && staged_variant(f, plan, bi, at, d.id)
            {
                s.stage_row = true;
            }
            s.row_target = if s.stage_row
                && matches!(inst.op, Op::Record(_))
                && !tracking
                && let Op::Update { source, index, .. } = block.instructions[at + 1].op
                && bp.steps[at + 1].args.first() == Some(&Action::Move(source))
                && s.regs.contains_key(&index)
            {
                Some((source, index))
            } else {
                None
            };
            if let Op::Update {
                source,
                index,
                value,
            } = inst.op
                && let Some(version) = active
            {
                match version {
                    version::Version::General(_) => {
                        let at = s.checked_index(inst, source, index, false, failure)?;
                        s.promoted_store(source, at, value, stores.get(&value));
                        if layout.is_some() {
                            s.pass_along(source, d.id);
                        }
                        continue;
                    }
                    version::Version::Counted(v)
                        if v.arrays.write.contains(&source)
                            || v.arrays.row_names.contains_key(&source) =>
                    {
                        s.elided.0 += 1;
                        let at = s.read(index);
                        s.promoted_store(source, at, value, stores.get(&value));
                        continue;
                    }
                    version::Version::Counted(_) | version::Version::Hoisted(_) => {}
                }
            }
            let early = early.get(bi).map(|steps| &steps[at]);
            // Arrays which a later write in this block must find unshared.
            let unread = early.map_or(&[][..], |e| &e.arrays);
            if let Op::NativeCallCheck(id) = inst.op
                && (s.promoted.room || batches.at((bi, at), &(id.0, d.span)).is_none())
            {
                if s.promoted.room {
                    out.hoisted_call_checks += 1;
                } else {
                    out.shared_call_checks += 1;
                }
                let unit = s.body.b.ins().iconst(I64, 0);
                s.define(d.id, unit);
                s.entry = entry.filter(|_| unread.is_empty());
                s.transfer(&[], &[], 0, unread, &[], &[])?;
                continue;
            }
            if !s.fields.is_empty() && s.field_op(p, inst, step, failure)? {
                if layout.is_none() {
                    if s.regs.contains_key(&d.id) && !early::inlined(inst, plan, &s.regs, early) {
                        s.sync(&[d.id]);
                    }
                    s.transfer(&[], &[], 0, unread, &[], &[])?;
                }
                continue;
            }
            if s.pair_variant(inst) {
                continue;
            }
            if let Op::Index(source, index) = inst.op
                && (row_reads.scalar.contains_key(&d.id)
                    || row_reads.views.contains_key(&d.id)
                    || row_reads.tuples.contains_key(&d.id))
            {
                let offset = s.checked_index(inst, source, index, false, failure)?;
                if let Some(&n) = row_reads.tuples.get(&d.id) {
                    s.tuple_words(d.id, source, offset, n);
                } else if let Some(&n) = row_reads.views.get(&d.id) {
                    s.row_view(d.id, source, offset, n);
                } else {
                    s.row_snapshot(d.id, source, offset, &row_reads);
                }
                if layout.is_some() {
                    s.release_last(inst, step);
                } else {
                    s.transfer(&[], &[], 0, unread, &[], &[])?;
                }
                continue;
            }
            if row_reads.loaded.contains(&d.id) {
                if let Op::Intrinsic(ir::intrinsic::Intrinsic::ValueEq, args) = &inst.op {
                    let value = s.tuple_equal(args);
                    s.define(d.id, value);
                } else {
                    s.synced.remove(&d.id);
                }
                if layout.is_none() {
                    // Match the memory state planned for a last projection.
                    // No row was retained, so any reuse token stays empty.
                    if !early::inlined(inst, plan, &s.regs, early) {
                        s.sync(&[d.id]);
                    }
                    s.transfer(&[], &[], 0, unread, &[], &[])?;
                }
                continue;
            }
            let value = if early.is_some_and(|e| e.record) {
                None
            } else {
                s.inline(inst, plan, failure)?
            };
            debug_assert_eq!(value.is_some(), early::inlined(inst, plan, &s.regs, early));
            if let Some(value) = value {
                // Scalar operations consume only immediates and borrowed projections.
                debug_assert!(!step.args.iter().any(|a| matches!(a, Action::Move(_))));
                s.define(d.id, value);
                // An inline scalar read leaves its last-used source in place.
                if let Some(t) = step.acquire {
                    let site = s.raw_site(d.span, 0, t.fields as i64, &[t.slot], &[])?;
                    s.operation(site, DETACH);
                } else if unread.is_empty()
                    && keeps_entry(&inst.op)
                    && ir::seq::operands(&inst.op)
                        .iter()
                        .all(|v| s.regs.contains_key(v))
                {
                    s.entry = entry;
                }
                if layout.is_some() {
                    s.release_last(inst, step);
                } else {
                    s.transfer(&[], &[], 0, unread, &[], &[])?;
                }
                continue;
            }
            if layout.is_none()
                && !tracking
                && config.value_ops
                && let Some(edit) = keyed::called(p, &inst.op)
            {
                s.heap_at = at;
                s.heap_edit(p, f, plan, bi, edit, &heaps, &blocks, failure)?;
            }
            let effect = match inst.op {
                Op::Handle(id, ..) => Some((id, 0)),
                Op::HandleGroup(g, ..) => Some((p.groups[g.0].first, 3)),
                Op::Perform(id, _)
                    if p.operations[id.0].handleable() && ir::routed(p, id).is_none() =>
                {
                    Some((id, 1))
                }
                _ => None,
            };
            if effect.is_some() || matches!(inst.op, Op::Call { .. } | Op::NativeCallCheck(_)) {
                // For an entry-only check there is no work between push and
                // pop. The fast path proves depth and absence of polling;
                // only the slow path needs a caller row and runtime entry.
                let own: hoist::Check;
                let mut checks = &[][..];
                let checked = if let Op::NativeCallCheck(id) = inst.op {
                    // The same name decides in `bridges_c` of startup.c.
                    let ffi = out.frames[id.0].name.starts_with("std.ffi.");
                    own = (id.0, d.span);
                    checks = batches.at((bi, at), &own).unwrap();
                    let room = s.current_room();
                    if let Some(valid) = room.or_else(|| s.tests.get(&path.len()).copied()) {
                        out.shared_call_checks += 1;
                        let b = &mut s.body.b;
                        let runtime = b.create_block();
                        b.set_cold_block(runtime);
                        let done = b.create_block();
                        b.ins().brif(valid, done, &[], runtime, &[]);
                        b.switch_to_block(runtime);
                        Some((done, false))
                    } else if let Some(shared) = entry.filter(|e| ffi || !e.ffi) {
                        out.shared_call_checks += 1;
                        s.entry = Some(shared);
                        Some((s.cold(shared.slow), false))
                    } else {
                        // The entry of this function only proved one level
                        // less than the callee needs. Name the outcome by the
                        // path taken, which keeps one register live instead of
                        // both operands of the test.
                        out.call_checks += 1;
                        let (_, valid) = s.body.fast_entry();
                        let b = &mut s.body.b;
                        let runtime = b.create_block();
                        b.set_cold_block(runtime);
                        let done = b.create_block();
                        let slow = b.append_block_param(done, I8);
                        let fast = b.ins().iconst(I8, 0);
                        b.ins().brif(valid, done, &[fast.into()], runtime, &[]);
                        b.switch_to_block(runtime);
                        s.entry = Some(SharedEntry { slow, ffi });
                        Some((done, true))
                    }
                } else {
                    None
                };
                let call_site = |s: &mut Slots<'_, '_, M>, out: &mut Generated, span| {
                    if wrapper {
                        return;
                    }
                    let caller = s.body.number(out.frames.len());
                    out.frames.push(Frame {
                        function: ir::FnId(logical),
                        name: out.frames[logical].name.clone(),
                        span,
                    });
                    let b = &mut s.body.b;
                    b.ins().store(MemFlagsData::new(), caller, ctx, offset);
                };
                if checks.is_empty() {
                    call_site(&mut s, out, d.span);
                }
                if let Some((done, own)) = checked {
                    // ADR 0422. Even when the text is produced later, a
                    // failed entry still belongs to this exact call span.
                    for &(id, span) in checks {
                        call_site(&mut s, out, span);
                        let code = s.body.cold_check(id, logical)?;
                        s.check_cold(code, failure);
                    }
                    if own {
                        let slow = s.body.b.ins().iconst(I8, 1);
                        s.body.b.ins().jump(done, &[slow.into()]);
                    } else {
                        s.body.b.ins().jump(done, &[]);
                    }
                    s.body.b.switch_to_block(done);
                    let unit = s.body.b.ins().iconst(I64, 0);
                    s.define(d.id, unit);
                    if !unread.is_empty() {
                        s.entry = None;
                    }
                    s.transfer(&[], &[], 0, unread, &[], &[])?;
                    continue;
                }
                if let Op::Call {
                    target: Callee::Direct(id),
                    ..
                } = &inst.op
                    && let Some(call) = s.body.rt.direct[id.0].clone()
                {
                    let callee = out.functions[id.0];
                    s.direct_call(callee, &call, inst, step, failure, wrapper)?;
                    if layout.is_some() {
                        s.release_last(inst, step);
                    } else {
                        s.transfer(&[], &[], 0, unread, &[], &[])?;
                    }
                    continue;
                }
            }
            if let Op::Text(text) = &inst.op
                && s.literals.contains(&d.id)
            {
                s.text_literal(d.id, text)?;
                if layout.is_none() {
                    s.transfer(&[], &[], 0, unread, &[], &[])?;
                }
                continue;
            }
            if layout.is_some() && !matches!(inst.op, Op::Call { .. }) {
                s.heap_value(p, inst, step, plan.values[&d.id], failure)?;
                s.release_last(inst, step);
                if matches!(inst.op, Op::Own(_) | Op::Update { .. } | Op::Push(..))
                    && let Some(join) = store_join.take()
                {
                    s.body.b.ins().jump(join, &[]);
                    s.body.b.switch_to_block(join);
                }
                continue;
            }
            debug_assert!(
                !frameless || layout.is_some(),
                "frameless operation needs a slot"
            );
            if !frameless && config.value_ops && s.dedicated(p, inst, step, plan, failure)? {
                s.transfer(&[], &[], 0, unread, &[], &[])?;
                continue;
            }
            let mut args = ir::seq::operands(&inst.op);
            // Fused collect already has scalar bounds. Encode the bounded
            // capacity directly in the value operation so neither bound
            // needs a Slot store. Non-scalar plans use the normal kernel.
            if layout.is_none()
                && let Some(&kernel @ (14..=17 | 19)) = kernels.get(&d.id)
                && let [lo, hi] = args.as_slice()
                && s.regs.contains_key(lo)
                && s.regs.contains_key(hi)
            {
                let lo = s.read(*lo);
                let hi = s.read(*hi);
                let site = s.site(d.span, s.map.slot(d.id), kernel, &[], &[])?;
                let b = &mut s.body.b;
                let count = b.ins().isub(hi, lo);
                let valid = b
                    .ins()
                    .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, count, 1 << 24);
                let forward = b.ins().icmp(IntCC::SignedGreaterThan, hi, lo);
                let valid = b.ins().band(valid, forward);
                let size = b.ins().ireduce(I32, count);
                let zero = b.ins().iconst(I32, 0);
                let cap = b.ins().select(valid, size, zero);
                let code = b.ins().iadd_imm_s(cap, i64::from(i32::MIN));
                let status = s
                    .body
                    .helper("shiki_rt_value", &[ctx, local, site, code])
                    .unwrap();
                s.check(status, failure);
                s.transfer(&[], &[], 0, unread, &[], &[])?;
                continue;
            }
            let update = s.dense_update(inst, step);
            if layout.is_some() {
                s.stage(&args)?;
            } else if update.is_none() {
                s.sync(&args);
            }
            let mut scope = None;
            let target = if let Some((id, action)) = effect {
                let record = evidence.unwrap();
                let message = format!("unhandled operation {}", p.operations[id.0].item.name);
                let closure = s.map.slot(scratch);
                let site = s.site(d.span, closure, id.0 as i64, &args, message.as_bytes())?;
                let perform = action == 1;
                let action = s.body.number(action);
                let status = s
                    .body
                    .helper("shiki_rt_effect", &[ctx, local, site, record, action])
                    .unwrap();
                s.check(status, failure);
                scope = Some((site, record));
                if !perform {
                    args.clear();
                }
                args.insert(0, scratch);
                Some(&Callee::Closure(scratch))
            } else if let Op::Call { target, .. } = &inst.op {
                Some(target)
            } else {
                None
            };
            let code = if let Some(target) = target {
                // Per-argument caller transfer: 0 retains, 1 moves the slot
                // (only its last occurrence), 2 is a Borrow pinned by the
                // caller for the whole call. The dispatch pin precedes the
                // receiver in the plan, and immediates have no plan action.
                let mut actions = step
                    .args
                    .iter()
                    .skip(usize::from(matches!(target, Callee::Dyn { .. })));
                // Evidence pins the clause until action 2 restores the scope.
                // As with dyn dispatch, a framed callee still has to opt in.
                let mut moves: Vec<u8> = if scope.is_some() {
                    // The caller keeps every perform operand alive across
                    // the call. Escaping parameters still retain on entry.
                    vec![2; args.len()]
                } else {
                    args.iter()
                        .enumerate()
                        .map(|(j, v)| {
                            if plan.values[v].mode(false) != abi::PassMode::Own {
                                return 0;
                            }
                            match actions.next() {
                                Some(Action::Move(w)) if w == v => 1,
                                Some(Action::Borrow(w)) if w == v => 2,
                                Some(Action::Retain(w)) if w == v => {
                                    if j == 0 && matches!(target, Callee::Dyn { .. }) {
                                        2
                                    } else {
                                        0
                                    }
                                }
                                _ => unreachable!("verified call transfer"),
                            }
                        })
                        // The box of a virtual item exists for this call only.
                        .zip(&args)
                        .map(|(code, v)| if s.fields.contains_key(v) { 1 } else { code })
                        .collect()
                };
                let kernel = kernels.get(&d.id).map(|&op| {
                    let mut op = op;
                    // The loan pins the original Map slot here. Use the existing
                    // through-Map kernel so sole() checks that owner. Keep the
                    // projected root as a cleanup-only operand with its original
                    // transfer, including on failure.
                    if let Some(m) = step.take_map
                        && matches!(op, 6 | 33)
                        && s.loans.contains(&args[0])
                        && layout.is_none()
                    {
                        args.push(args[0]);
                        moves.push(moves[0]);
                        args[0] = m;
                        moves[0] = 0;
                        op += THROUGH_MAP;
                    }
                    // Low byte is the kernel. Above it, a one-based
                    // scratch index for a statically paired get/edit.
                    if probes.paired.contains(&d.id) {
                        op | ((i64::from(s.map.slot(scratch).0) + 1) << 8)
                    } else {
                        op
                    }
                });
                let spec = if layout.is_some() {
                    let ids: Vec<_> = (1..=args.len() as u32).collect();
                    s.body.site(d.span, 0, 0, &ids, &moves)?
                } else {
                    s.site(
                        d.span,
                        s.map.slot(d.id),
                        kernel.unwrap_or(match target {
                            Callee::Dyn { .. } => 2,
                            // parallel.c splits a map or filter at any element,
                            // the leaves of a reduction only every 256 (#614).
                            Callee::Direct(id) if p.functions[id.0].parallel_elements() => 1,
                            _ => 0,
                        }),
                        &args,
                        &moves,
                    )?
                };
                let argv = [ctx, local, spec, result, counts];
                let code = match target {
                    Callee::Direct(id) if kernel.is_some() => {
                        let flag = if s.loans.contains(&d.id) {
                            BORROW
                        } else if step.take {
                            TAKE
                        } else {
                            0
                        };
                        let status = s.operation(spec, 124 | flag);
                        if matches!(kernel, Some(12 | 13)) {
                            // The byte probe returns nonzero without touching
                            // any Slot when the ordinary decoder is needed.
                            let b = &mut s.body.b;
                            let slow = b.create_block();
                            let done = b.create_block();
                            let result = b.append_block_param(done, I32);
                            b.ins().brif(status, slow, &[], done, &[status.into()]);
                            b.switch_to_block(slow);
                            let callee = s
                                .body
                                .rt
                                .target(id.0, out.functions[id.0])
                                .ok_or_else(|| reject(d.span, "missing UTF-8 decoder"))?;
                            let status = s.body.status(callee, &argv);
                            s.body.b.ins().jump(done, &[status.into()]);
                            s.body.b.switch_to_block(done);
                            result
                        } else {
                            status
                        }
                    }
                    Callee::Direct(id)
                        if !tracking
                            && p.functions[id.0].parallel_leaf()
                            && s.body.m.get_name("shiki_rt_parallel").is_some() =>
                    {
                        let leaf = s
                            .body
                            .m
                            .declare_func_in_func(out.functions[id.0], s.body.b.func);
                        let address = s.body.b.ins().func_addr(ptr, leaf);
                        s.body
                            .helper("shiki_rt_parallel", &[ctx, local, spec, address, counts])
                            .unwrap()
                    }
                    Callee::Direct(id) => {
                        let callee = s
                            .body
                            .rt
                            .target(id.0, out.functions[id.0])
                            .ok_or_else(|| reject(d.span, "missing AD call target"))?;
                        s.body.status(callee, &argv)
                    }
                    _ => {
                        let index = match target {
                            Callee::Dyn { method, .. } => {
                                let slot = p.functions[method.0].declaration.unwrap().1 as u32;
                                s.word(args[0], slot)
                            }
                            _ => s.tag(args[0], Repr::Closure),
                        };
                        let (callee, table) = s.body.callback_address(
                            p,
                            &out.functions,
                            index,
                            args.len(),
                            matches!(target, Callee::Closure(_)),
                        )?;
                        let b = &mut s.body.b;
                        let mut signature = s.body.m.make_signature();
                        signature.params.extend([AbiParam::new(ptr); 5]);
                        signature.returns.push(AbiParam::new(I32));
                        let sig = b.func.import_signature(signature);
                        let ready = b.create_block();
                        // A verified closure always has a table entry. Even
                        // a failed lookup must first restore dynamic scope.
                        if let Some((site, record)) = scope {
                            let bad = b.create_block();
                            b.ins().brif(callee, ready, &[], bad, &[]);
                            b.switch_to_block(bad);
                            let restore = s.body.number(2);
                            s.body
                                .helper("shiki_rt_effect", &[ctx, local, site, record, restore]);
                            s.body.b.ins().jump(failure, &[]);
                        } else {
                            b.ins().brif(callee, ready, &[], failure, &[]);
                        }
                        let b = &mut s.body.b;
                        b.switch_to_block(ready);
                        let callee = if table {
                            b.ins().load(ptr, MemFlagsData::new(), callee, 0)
                        } else {
                            callee
                        };
                        let call = b.ins().call_indirect(sig, callee, &argv);
                        b.inst_results(call)[0]
                    }
                };
                if layout.is_some() {
                    // Entry failure leaves the staged owner with the caller.
                    // Successful entry consumes it even if the body traps.
                    for (j, &v) in args.iter().enumerate() {
                        if moves[j] == 1 {
                            s.refresh_move(v, j + 1);
                        }
                    }
                }
                if let Some((site, record)) = scope {
                    let restore = s.body.number(2);
                    s.body
                        .helper("shiki_rt_effect", &[ctx, local, site, record, restore]);
                }
                if !wrapper {
                    s.body
                        .b
                        .ins()
                        .store(MemFlagsData::new(), s.body.frame, ctx, offset);
                }
                code
            } else {
                s.value(p, inst, step, plan.values[&d.id], args)?
            };
            s.check(code, failure);
            if layout.is_some() {
                s.staged_result(d.id);
                s.release_last(inst, step);
                continue;
            }
            s.reload(d.id);
            // Calls and masked aggregates already cleared every moved slot.
            // Push and Update keep the drop: their copy fallback leaves the
            // consumed source in place.
            let taken = matches!(inst.op, Op::Call { .. })
                || (s.rc
                    && matches!(
                        inst.op,
                        Op::Array(_)
                            | Op::Record(_)
                            | Op::Variant(..)
                            | Op::Environment(..)
                            | Op::Closure(..)
                            | Op::MakeDyn { .. }
                    ));
            if taken {
                s.transfer(&[], &[], 0, unread, &[], &[])?;
                continue;
            }
            let mut moved: Vec<_> = step
                .args
                .iter()
                .filter_map(|a| {
                    if let Action::Move(v) = a {
                        Some(*v)
                    } else {
                        None
                    }
                })
                .collect();
            s.forget_literals(&mut moved);
            s.transfer(&[], &[], 0, &moved, &[], &[])?;
            if matches!(inst.op, Op::Update { .. } | Op::Push(..) | Op::Own(_))
                && let Some(join) = store_join.take()
            {
                // Spills in the fallback do not dominate the join. Keep the
                // occupant map to mask any overwritten incoming Slot.
                s.synced.clear();
                s.body.b.ins().jump(join, &[]);
                s.body.b.switch_to_block(join);
            }
            if let Some(join) = update {
                s.body.b.ins().jump(join, &[]);
                s.body.b.switch_to_block(join);
            }
            s.transfer(&[], &[], 0, unread, &[], &[])?;
        }
        s.join_heap(&heaps, bi, block.instructions.len());
        let t = block.terminator.as_ref().unwrap();
        // The fast edge of a heap leaves before the stores of the slow path.
        if let Some(synced) = s.heap_synced.take() {
            s.synced.retain(|v| synced.contains(v));
        }
        // A versioned loop emits its blocks more than once, and only some
        // copies need a store (#612). Do not rely on the stores of any copy.
        if let Some(flow) = &mut s.flow
            && !versioned.contains(&bi)
        {
            if twin {
                debug_assert!(flow.left(bi).all(|v| s.synced.contains(&v)));
            } else {
                flow.leave(&s.synced);
            }
        }
        let mut edges = vec![];
        let chunk = match (active, free) {
            (Some(version::Version::General(r)), _) => chunks::around(&r.chunks, bi),
            (Some(version), _) => version.counted().and_then(|l| l.chunk.as_ref()),
            (_, Some(c)) => chunks::around(&c.chunks, bi),
            _ => counted_blocks.get(&bi).copied(),
        };
        match &t.kind {
            Exit::Return(v) if frameless => {
                if let Some(direct) = &direct {
                    s.direct_return(direct, *v, result);
                } else {
                    s.finish_args(call, &params);
                    s.indirect_return(parent, call, *v);
                }
                if layout.is_some() {
                    let call = direct.as_ref().unwrap();
                    let t = &bp.exits[0];
                    if t.args.contains(&Action::Retain(*v)) && !s.literals.contains(v) {
                        let owners = call.result.owner_lanes();
                        if !owners.is_empty() {
                            let lanes = s.lanes(*v, call.result);
                            for i in owners {
                                s.retain_owner(lanes[i]);
                            }
                        }
                    }
                    s.cleanup(&t.cleanup);
                }
                let zero = s.body.number(0);
                let done = [zero.into(), none.into(), none.into()];
                if let Some(quick) = quick {
                    let room = s.current_room().unwrap();
                    s.body.b.ins().brif(room, quick, &[], exit, &done);
                } else {
                    s.body.b.ins().jump(exit, &done);
                }
            }
            Exit::Return(v) if let Some(call) = &boundary => {
                let moved = bp.exits[0].args.contains(&Action::Move(*v));
                s.framed_return(call, *v, result, moved);
                let zero = s.body.number(0);
                let done = [zero.into(), none.into(), zero.into()];
                s.body.b.ins().jump(exit, &done);
            }
            Exit::Return(v) => {
                s.sync(&[*v]);
                let zero = s.body.number(0);
                let id = s.slot_number(*v);
                let take = s
                    .body
                    .number(usize::from(bp.exits[0].args.contains(&Action::Move(*v))));
                s.body
                    .b
                    .ins()
                    .jump(exit, &[zero.into(), id.into(), take.into()]);
            }
            Exit::Trap { code, message } => {
                s.body.b.set_cold_block(blocks[bi]);
                // A comparison assertion displays the two already evaluated
                // scalar operands. A plain assertion still uses its static message.
                if let Some((k, x, y)) = comparisons[bi] {
                    let site = if layout.is_some() {
                        s.stage(&[x, y])?;
                        s.body.site(t.span, 0, k as i64, &[1, 2], &[])?
                    } else {
                        s.sync(&[x, y]);
                        s.raw_site(t.span, 0, k as i64, &[x, y], &[])?
                    };
                    s.operation(site, 31);
                } else {
                    let site = s.body.site(
                        t.span,
                        0,
                        match code.as_str() {
                            "SHK-R001" => abi::TrapCode::Overflow,
                            "SHK-R002" => abi::TrapCode::DivideByZero,
                            EXPLICIT_TRAP => abi::TrapCode::Explicit,
                            _ => abi::TrapCode::Contract,
                        } as i64,
                        &[],
                        message.as_bytes(),
                    )?;
                    s.operation(site, 30);
                }
                s.body.b.ins().jump(failure, &[]);
            }
            Exit::Unreachable if adapter.is_some() => {
                let root = block.instructions[0].result.id;
                let end = s.raw_site(block.span, size, result_flag, &[root], &[])?;
                s.poll(failure)?;
                let status = s.operation(end, 127);
                s.check(status, failure);
                s.poll(failure)?;
                let zero = s.body.number(0);
                let dst = s.body.number(size);
                s.body
                    .b
                    .ins()
                    .jump(exit, &[zero.into(), dst.into(), one.into()]);
            }
            Exit::Resume | Exit::Unreachable => {
                s.body.b.ins().jump(failure, &[]);
            }
            Exit::Jump(e) | Exit::TailJump(e) => {
                let dest = s.body.b.create_block();
                edges.push((dest, e, None));
                s.body.b.ins().jump(dest, &[]);
            }
            Exit::Branch {
                condition,
                then_,
                else_,
            } => {
                let head = chunk.filter(|c| c.header == bi);
                let mut arm = |yes| {
                    let known = arms.get(&(bi, yes, twin)).copied();
                    known.unwrap_or_else(|| s.body.b.create_block())
                };
                let a = head.map_or_else(|| arm(true), |c| c.again);
                let b = arm(false);
                edges.extend([(a, then_, None), (b, else_, None)]);
                if let Some(c) = head {
                    s.chunk_header(c, *condition, budget, b, failure)?;
                } else if let Some(chain) = chains.get(&bi) {
                    for &(block, k) in &chain.literals {
                        let inst = &f.blocks[block].instructions[k];
                        let value = s.inline(inst, plan, failure)?.expect("inline literal");
                        s.define(inst.result.id, value);
                    }
                    let value = s.read(chain.value);
                    let mut switch = Switch::new();
                    for &(key, block) in &chain.cases {
                        switch.set_entry(u128::from(key), arms[&(block, true, twin)]);
                    }
                    switch.emit(&mut s.body.b, value, arms[&(chain.last, false, twin)]);
                } else if let Some(d) = diamonds.get(&bi)
                    && chunk.is_none_or(|c| d.blocks().all(|b| c.blocks.contains(&b)))
                    && let Some(dest) = match (active.map(|v| v.blocks()), free) {
                        (Some(copy), _) | (None, Some(hoist::Copy { blocks: copy, .. })) => d
                            .blocks()
                            .all(|b| copy.contains_key(&b))
                            .then(|| copy[&d.join]),
                        // Another loop may start with guards, in front of the
                        // join or behind this block.
                        _ => (![bi, d.join].iter().any(|b| {
                            loops.contains_key(b)
                                || regions.contains_key(b)
                                || hoisted.contains_key(b)
                                || dots.contains_key(b)
                                || simd_candidates.contains_key(b)
                        }))
                        .then(|| blocks[d.join]),
                    }
                {
                    out.selected_branches += 1;
                    s.select_arms(f, plan, bi, d, [a, b], dest, failure)?;
                } else {
                    let cond = s.read(*condition);
                    s.body.b.ins().brif(cond, a, &[], b, &[]);
                }
            }
            Exit::Switch {
                value,
                cases,
                default,
            } => {
                if trees.contains(value) {
                    // Tree projections in shiki_rt_edge cannot trap.
                    // Prepare the sorted index before branching.
                    let site = s.raw_site(t.span, 0, 0, &[*value], &[])?;
                    let status = s.operation(site, 125);
                    s.check(status, failure);
                }
                let tag = if let Some(vars) = s.promoted.rows.get(value) {
                    s.body.b.use_var(vars[0].0)
                } else {
                    s.tag(*value, plan.values[value])
                };
                let table = cases.len() >= 3;
                let mut switch = Switch::new();
                for case in cases {
                    let yes = s.body.b.create_block();
                    edges.push((yes, &case.edge, Some(*value)));
                    if table {
                        switch.set_entry(case.variant.0 as u128, yes);
                        continue;
                    }
                    let no = s.body.b.create_block();
                    let test = s
                        .body
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, case.variant.0 as i64);
                    s.body.b.ins().brif(test, yes, &[], no, &[]);
                    s.body.b.switch_to_block(no);
                }
                let mut other = failure;
                if let Some(e) = default {
                    other = s.body.b.create_block();
                    edges.push((other, e, None));
                }
                let b = &mut s.body.b;
                if table {
                    // Every tag is a variant number. One word needs one test.
                    let tag = match b.func.dfg.value_type(tag) {
                        I64 => b.ins().ireduce(I32, tag),
                        _ => tag,
                    };
                    switch.emit(b, tag, other);
                } else {
                    b.ins().jump(other, &[]);
                }
            }
        }
        // A versioned block can have several copies, so its target may have
        // more predecessors than in Core.
        let shared = s.entry.take().filter(|_| {
            matches!(&t.kind, Exit::Jump(e) if chained.contains(&e.target.0)
                && !versioned.contains(&e.target.0)
                && twins.get(&bi) == twins.get(&e.target.0))
                && !versioned.contains(&bi)
                && !loops.contains_key(&bi)
        });
        for ((start, e, selector), transfer) in edges.into_iter().zip(&bp.exits) {
            s.body.b.switch_to_block(start);
            // Inside such a loop its counter counts the polls.
            let chunked = chunk.is_some_and(|c| c.blocks.contains(&e.target.0));
            if let Some(c) = chunk.filter(|_| !chunked) {
                s.close_chunk(c, budget);
            }
            let next = chunk.filter(|c| c.header == e.target.0);
            if matches!(t.kind, Exit::TailJump(_)) {
                // As a direct call at the original call span: record the
                // call-site row, then poll, check the logical depth limit
                // and push the caller row. All of this precedes the parallel
                // copy, so a failure still sees (and releases) the old
                // arguments exactly once.
                let caller = s.body.number(out.frames.len());
                out.frames.push(Frame {
                    function: ir::FnId(n),
                    name: out.frames[n].name.clone(),
                    span: t.span,
                });
                s.body
                    .b
                    .ins()
                    .store(MemFlagsData::new(), caller, ctx, offset);
                let code = s.body.enter_frame(frame);
                s.check(code, failure);
                if let Some(v) = &frames {
                    s.test_room(v.levels);
                }
            } else if !chunked && polled.contains(&(bi, e.target.0)) {
                let remaining = s.body.b.use_var(budget);
                let remaining = s.body.b.ins().iadd_imm_s(remaining, -1);
                s.body.b.def_var(budget, remaining);
                let due = s.body.b.ins().icmp_imm_s(IntCC::Equal, remaining, 0);
                let resume = s.cold(due);
                s.poll(failure)?;
                let interval = s.body.b.ins().iconst(I32, chunks::POLL_INTERVAL);
                s.body.b.def_var(budget, interval);
                s.body.b.ins().jump(resume, &[]);
                s.body.b.switch_to_block(resume);
            }
            let target_path = f.inline_path(e.target.0);
            if target_path.len() > path.len() {
                // Check only on a taken call, after argument evaluation and
                // before transferring ownership. Failed entry has no pop.
                let row = call_row(&mut callers, out, f, n, bi);
                let callee = target_path[path.len()].0;
                if frames
                    .as_ref()
                    .is_some_and(|v| v.real[e.target.0] <= path.len())
                {
                    s.enter_virtual(row, callee, failure)?;
                } else {
                    let caller = s.body.number(row);
                    s.body
                        .b
                        .ins()
                        .store(MemFlagsData::new(), caller, ctx, offset);
                    let callee = s.body.number(callee);
                    let code = s.body.enter_frame(callee);
                    s.check(code, failure);
                }
            } else {
                s.leave_virtual(n, path, target_path.len(), real)?;
            }
            if frameless {
                if layout.is_some() {
                    s.heap_edge(f, e, selector, transfer, &payloads.unused);
                } else {
                    s.direct_edge(f, e, selector, &payloads.unused);
                    entries.extend(shared.map(|entry| ((e.target.0, twin), entry)));
                }
                if let Some(c) = next {
                    s.next_in_chunk(c);
                    continue;
                }
                let target = e.target.0;
                let inside = active
                    .and_then(|v| v.blocks().get(&target))
                    .or_else(|| free.and_then(|c| c.blocks.get(&target)));
                let dest = if let Some(&dest) = inside {
                    dest
                } else if let Some(c) = hoisted.get(&target).filter(|c| c.retried(bi)) {
                    c.entry
                } else if let Some(r) = regions.get(&target).filter(|r| r.retried(bi)) {
                    r.entry
                } else if let Some(l) = loops
                    .get(&target)
                    .filter(|l| active.is_none() && l.latch == bi)
                {
                    l.generic.unwrap_or(blocks[target])
                } else {
                    if active.is_none()
                        && let Some(l) = loops
                            .get(&bi)
                            .filter(|l| emitted == blocks[bi] && target == l.first)
                    {
                        s.version(l, budget, &mut clones);
                    }
                    blocks[target]
                };
                s.body.b.ins().jump(dest, &[]);
                continue;
            }
            let mut abandoned = vec![];
            let stripped = s.virtual_tokens(transfer, &mut abandoned);
            let transfer = stripped.as_ref().unwrap_or(transfer);
            let mut edge = Copies::new(f, e, selector, transfer, &s.regs, &payloads);
            let mut copies: Vec<_> = edge
                .regs
                .iter()
                .map(|&(param, v)| {
                    (
                        param,
                        if s.cursors.contains_key(&param) {
                            s.load(v, scalar::OWNER, I64)
                        } else {
                            s.edge_value(param, v)
                        },
                    )
                })
                .collect();
            // Keep the owners in their original header Slots. Virtual records
            // have no runtime owners, tokens or cleanup until the normal exit.
            if let Some(v) = active {
                if let Some(&dest) = v.blocks().get(&e.target.0) {
                    if let Some(src) = selector {
                        for (dst, k) in edge
                            .loads
                            .iter()
                            .copied()
                            .chain(edge.dst.iter().copied().zip(edge.fields.iter().copied()))
                        {
                            let bits = s.body.b.use_var(s.promoted.rows[&src][1 + k].0);
                            let value = if s.regs[&dst].ty == F64 {
                                s.body.b.ins().bitcast(F64, MemFlagsData::new(), bits)
                            } else {
                                bits
                            };
                            s.define(dst, value);
                        }
                    }
                    if let Some(v) = v.counted().filter(|v| bi == v.latch) {
                        let mut lanes = Vec::new();
                        for (&dst, &src) in &v.arrays.carried {
                            for ((to, _), (from, _)) in
                                s.promoted.rows[&dst].iter().zip(&s.promoted.rows[&src])
                            {
                                lanes.push((*to, s.body.b.use_var(*from)));
                            }
                        }
                        for (to, value) in lanes {
                            s.body.b.def_var(to, value);
                        }
                    }
                    for (id, value) in copies {
                        s.define_edge(id, value);
                    }
                    // A copy carries its virtual records in its own registers.
                    debug_assert!(f.blocks[e.target.0].params.iter().all(|d| {
                        !s.fields.contains_key(&d.id) || s.promoted.rows.contains_key(&d.id)
                    }));
                    if let Some(c) = next {
                        s.next_in_chunk(c);
                    } else {
                        s.body.b.ins().jump(dest, &[]);
                    }
                    continue;
                }
                for (id, ptr) in s.promoted.writeback.clone() {
                    if let Some(ptr) = ptr {
                        s.store_row(id, ptr);
                    } else {
                        s.restore_fields(id);
                    }
                }
                if let version::Version::General(r) = v {
                    s.settle(&r.displaced[&bi]);
                }
            }
            // The records of a copy are back in their own registers and boxes
            // only now. Before, they have the values from before the loop.
            let records = s.edge_records(f, e, &mut edge, &mut abandoned);
            // Stage every register source before the first move, release or
            // phi definition. Even a dying selector can alias a destination.
            for &(dst, k) in &edge.loads {
                let pass = if s.cursors.contains_key(&dst) {
                    direct::Pass::Boxed(6)
                } else {
                    direct::Pass::Scalar(s.regs[&dst].ty)
                };
                let value = s.heap_field(selector.unwrap(), k, pass)[0];
                copies.push((dst, value));
            }
            let kept = edge.keep_in_place(&s.map, transfer);
            let owners = |v| {
                s.fields
                    .get(&v)
                    .map_or(0, |(shape, _)| shape.owners().count())
            };
            edge.add_further(&s.map, owners);
            let mut dead = s.map.dead(plan, f, bi, e.target, false);
            dead.extend(abandoned);
            dead.retain(|v| {
                !kept.contains(v)
                    && !s.cursors.contains_key(v)
                    && !payloads.unused.contains(v)
                    && s.fields.get(v).is_none_or(|(shape, _)| !shape.scalar())
            });
            // These never had an owner in their Slots.
            dead.retain(|v| !s.promoted.unowned.contains(v));
            if edge.src.is_empty() && transfer.acquire.is_empty() {
                s.forget_literals(&mut dead);
            }
            // A dying niche wrapper owns exactly the payload reference.
            // Transfer it only if no other input needs this selector.
            if plan.rc_elision
                && edge.fields == [0]
                && transfer.acquire.is_empty()
                && dead.contains(&edge.src[0])
                && !edge.src[1..].contains(&edge.src[0])
            {
                edge.moves[0] = if s.loans.contains(&edge.dst[0]) { 3 } else { 2 };
            }
            // A collect loop usually carries just one moved owner besides
            // its scalar registers. Keep those registers live across the
            // backedge. An occupied destination still needs the runtime's
            // drop ordering, as do parallel moves and reuse tokens.
            let mut joined = None;
            if edge.src.is_empty() && dead.is_empty() && transfer.acquire.is_empty() {
                // No runtime call on this edge, see `Slots::transfer`.
                entries.extend(shared.map(|entry| ((e.target.0, twin), entry)));
            }
            if polled.contains(&(bi, e.target.0))
                && edge.fields.is_empty()
                && edge.further.is_empty()
                && edge.moves == [1]
                && transfer.acquire.is_empty()
                && dead.iter().all(|&v| v == edge.src[0])
                && s.map.slot(edge.src[0]) != s.map.slot(edge.dst[0])
            {
                let src = s.address(edge.src[0]);
                let dst = s.address(edge.dst[0]);
                let b = &mut s.body.b;
                let flags = MemFlagsData::trusted();
                let owner = b.ins().load(I64, flags, dst, scalar::OWNER);
                let fast = b.create_block();
                let slow = b.create_block();
                let done = b.create_block();
                b.ins().brif(owner, slow, &[], fast, &[]);
                b.switch_to_block(fast);
                let zero = b.ins().iconst(I64, 0);
                for offset in (0..scalar::STRIDE as i32).step_by(8) {
                    let word = b.ins().load(I64, flags, src, offset);
                    b.ins().store(flags, word, dst, offset);
                    b.ins().store(flags, zero, src, offset);
                }
                b.ins().jump(done, &[]);
                b.switch_to_block(slow);
                joined = Some(done);
            } else if edge.fields.is_empty() && transfer.acquire.is_empty() {
                let immediate = |v: &ValueId| plan.values[v].mode(true) == abi::PassMode::Immediate;
                let mut all = edge.src.iter().chain(&edge.dst).chain(&dead);
                if (1..=MAX_COPIED).contains(&edge.src.len()) && all.all(immediate) {
                    joined = Some(s.copy_immediates(&edge.src, &edge.dst));
                }
            }
            edge.encode_fields()?;
            s.transfer_records(
                &edge.src,
                &edge.dst,
                edge.fields.len(),
                &dead,
                &edge.moves,
                &transfer.acquire,
                &edge.further,
            )?;
            if let Some(done) = joined {
                s.body.b.ins().jump(done, &[]);
                s.body.b.switch_to_block(done);
            }
            s.region = map::edge_region(f, e.target.0);
            for &id in &edge.dst[..edge.fields.len()] {
                s.reload(id);
            }
            for (id, value) in copies {
                s.define_edge(id, value);
            }
            for (id, lanes) in records {
                s.define_fields(id, &lanes);
            }
            if let Some(c) = next {
                s.next_in_chunk(c);
                continue;
            }
            let target = e.target.0;
            // Inside a copy, `continue` above has taken every inner edge. The
            // latch of an original loop may also ask again.
            let dest = if let Some(&dest) = free.and_then(|c| c.blocks.get(&target)) {
                dest
            } else if let Some(c) = hoisted.get(&target).filter(|c| c.retried(bi)) {
                c.entry
            } else if let Some(r) = regions.get(&target).filter(|r| r.retried(bi)) {
                r.entry
            } else if active.is_some() {
                blocks[target]
            } else if let Some(l) = loops.get(&target).filter(|l| l.latch == bi) {
                l.generic.unwrap_or(blocks[target])
            } else {
                if let Some(l) = loops
                    .get(&bi)
                    .filter(|l| emitted == blocks[bi] && target == l.first)
                {
                    s.version(l, budget, &mut clones);
                }
                blocks[target]
            };
            s.body.b.ins().jump(dest, &[]);
        }
        s.body.b.switch_to_block(failure);
        if leaf {
            s.finish_args(call, &params);
        }
        let keep = handlers[bi].map_or(0, |h| f.inline_path(h.0).len());
        s.leave_inline(n, path, keep);
        if let Some(layout) = layout {
            let keep = handlers[bi].map_or(&[][..], |h| plan.blocks[h.0].inputs.as_slice());
            for v in bp
                .inputs
                .iter()
                .copied()
                .chain(bp.steps.iter().map(|step| step.result))
                .rev()
            {
                if layout.values[&v].owner() && !keep.contains(&v) {
                    s.drop_owner(v);
                }
            }
        }
        if let Some(h) = handlers[bi] {
            let dead = if frameless {
                vec![]
            } else {
                s.map.dead(plan, f, bi, h, true)
            };
            s.transfer(&[], &[], 0, &dead, &[], &[])?;
            s.body.b.ins().jump(blocks[h.0], &[]);
        } else {
            // Constants of this block, or they would stay live in every loop.
            let one = s.body.number(1);
            let none = s.body.number(u32::MAX as usize);
            s.body
                .b
                .ins()
                .jump(exit, &[one.into(), none.into(), none.into()]);
        }
    }
    out.elided_bounds_checks += s.elided.0;
    out.elided_overflow_checks += s.elided.1;
    out.elided_syncs += s.elided_syncs;
    let mut body = s.body;
    if let Some(quick) = quick {
        body.b.switch_to_block(quick);
        let mut values = vec![body.number(0)];
        values.extend(s.returns.iter().map(|&var| body.b.use_var(var)));
        body.b.ins().return_(&values);
        body.b.set_cold_block(exit);
    }
    body.b.switch_to_block(exit);
    if let Some(depth) = entry_depth {
        // Leave the frames entered by tail edges, innermost first. The JIT
        // runtime pops its caller list on each leave.
        let test = body.b.create_block();
        let pop = body.b.create_block();
        let done = body.b.create_block();
        // With a published limit there is no such list, and every leave would
        // only store the depth and this same frame.
        let limit = body.b.ins().load(
            I32,
            MemFlagsData::new(),
            ctx,
            shiki_rt::layout::LIMIT_OFFSET,
        );
        let quick = body.b.create_block();
        body.b.ins().brif(limit, quick, &[], test, &[]);
        body.b.switch_to_block(quick);
        let at = body.rt.layout.depth_offset;
        body.b.ins().store(MemFlagsData::new(), depth, ctx, at);
        let at = body.rt.layout.frame_offset;
        body.b.ins().store(MemFlagsData::new(), frame, ctx, at);
        body.b.ins().jump(done, &[]);
        body.b.switch_to_block(test);
        let at = body.rt.layout.depth_offset;
        let current = body.b.ins().load(I32, MemFlagsData::new(), ctx, at);
        let extra = body
            .b
            .ins()
            .icmp(IntCC::UnsignedGreaterThan, current, depth);
        body.b.ins().brif(extra, pop, &[], done, &[]);
        body.b.switch_to_block(pop);
        body.leave_frame(frame);
        body.b.ins().jump(test, &[]);
        body.b.switch_to_block(done);
    }
    if !frameless {
        body.helper(
            "shiki_rt_finish",
            &[local, parent, call, result, ret, move_ret],
        );
    }
    if !wrapper {
        body.leave_frame(previous);
    }
    let mut values = vec![status];
    values.extend(s.returns.into_iter().map(|var| body.b.use_var(var)));
    body.b.ins().return_(&values);
    body.b.seal_all_blocks();
    body.b.finalize(body.m.target_config());
    Ok(())
}

// An if-expression often forwards the constructor through one or
// more joins before Push. The temporary cannot be observed, retained,
// overwritten by another constructor, or reach a second consumer.
fn staged_variant(
    f: &Function,
    plan: &abi::Frame,
    mut bi: usize,
    at: usize,
    mut id: ValueId,
) -> bool {
    let mut pos = at + 1;
    for _ in 0..8 {
        let b = &f.blocks[bi];
        let bp = &plan.blocks[bi];
        if let Some(i) = b.instructions.get(pos) {
            return matches!(i.op, Op::Push(_, v) | Op::Update {value:v,..} if v == id)
                && bp.steps[pos].args.contains(&Action::Move(id));
        }
        let Exit::Jump(e) = &b.terminator.as_ref().unwrap().kind else {
            return false;
        };
        let Some(k) = e.args.iter().position(|&v| v == id) else {
            return false;
        };
        if e.args.iter().filter(|&&v| v == id).count() != 1
            || !bp.exits[0].args.contains(&Action::Move(id))
        {
            return false;
        }
        bi = e.target.0;
        id = f.blocks[bi].params[k].id;
        pos = 0;
    }
    false
}

// The eighth unused kind byte of a scalar variant marks a trailing
// relocation-free table. Each entry has one arity byte, seven scalar
// kinds, then the NUL-terminated variant name. See memory.c.
const ENUM_ROW: u8 = 255;

fn enum_layout(p: &Program<Function>, ty: &IrTy) -> Option<Vec<u8>> {
    let IrTy::Adt(id, args) = ty else { return None };
    let adt = &p.adts[id.0];
    let Shape::Enum(cases) = &adt.shape else {
        return None;
    };
    // The compact row table stores only variant names. Named variants
    // need the full field descriptor for display, including after indexing.
    if cases.len() > 16
        || !adt.named_variants.is_empty()
        || abi::is_builtin_option_adt(adt)
        || abi::is_builtin_result_adt(adt)
        || adt.has_reserved_name()
    {
        return None;
    }
    let mut table = vec![0u8; 3];
    for (tag, (_, fields)) in cases.iter().enumerate() {
        let name = variant_name(p, *id, tag);
        if fields.len() > 7 || matches!(name.first(), None | Some(b'@' | b'$' | b'<')) {
            return None;
        }
        table[2] = table[2].max(fields.len() as u8);
        let mut entry = [0u8; 8];
        entry[0] = fields.len() as u8;
        for (k, field) in fields.iter().enumerate() {
            entry[k + 1] = match ir::subst(&field.ty, args) {
                IrTy::Int => 1,
                IrTy::Bool => 2,
                IrTy::Char => 35,
                IrTy::F64 => 79,
                IrTy::F32 => 122,
                IrTy::Unit => 0,
                _ => return None,
            };
        }
        table.extend(entry);
        table.extend(name);
        table.push(0);
    }
    let size = u16::try_from(table.len()).ok()?;
    table[..2].copy_from_slice(&size.to_ne_bytes());
    (table[2] > 0).then_some(table)
}

/// The descriptor of a record or a tuple of scalars, without an instance.
fn flat_descriptor(p: &Program<Function>, ty: &IrTy) -> Option<Vec<u8>> {
    let IrTy::Adt(id, _) = ty else { return None };
    let adt = &p.adts[id.0];
    let Shape::Record(fields) = &adt.shape else {
        return None;
    };
    let shape = describe(p, ty, fields, &record_descriptor(adt), true)?;
    (shape[shiki_rt::layout::DESC_REFS as usize] == 0).then_some(shape)
}

/// How an array will store elements of type `item`: the stride above the
/// Slot kind of a scalar, a text or a complex number, or above zero. It only
/// sizes a reservation. The first push picks the storage in any case, so a
/// wrong guess costs a reallocation and nothing else.
fn reserved_layout(p: &Program<Function>, item: &IrTy) -> i64 {
    let (kind, stride) = match item {
        IrTy::Int => (1, 8),
        IrTy::Bool => (2, 1),
        IrTy::String => (3, i64::from(shiki_rt::layout::VIEW_SIZE)),
        IrTy::Char => (35, 8),
        IrTy::F64 => (79, 8),
        IrTy::F32 => (122, 4),
        IrTy::Adt(id, _) if p.adts[id.0].item.name == "@Complex" => (6, 16),
        _ => {
            let row = version::Row::element(p, item).map(|row| row.stride(true));
            // A tag word, then the widest case (see `element_desc`).
            let cases = || {
                let words = 8 * (1 + i64::from(*enum_layout(p, item)?.get(2)?));
                Some(words + if words == scalar::STRIDE { 8 } else { 0 })
            };
            (0, row.or_else(cases).unwrap_or(scalar::STRIDE))
        }
    };
    stride << 8 | kind
}

fn descriptor(p: &Program<Function>, i: &Instruction, name: &[u8]) -> Option<Vec<u8>> {
    let IrTy::Adt(id, _) = i.result.ty else {
        return None;
    };
    let fields = match (&p.adts[id.0].shape, &i.op) {
        (Shape::Record(fields), Op::Record(_)) => fields,
        (Shape::Enum(cases), Op::Variant(tag, _)) => &cases[tag.0].1,
        _ => return None,
    };
    describe(p, &i.result.ty, fields, name, false)
}

/// A static Desc has no relocation. Its name follows its null name word.
/// The runtime verifies fields with more than one physical representation
/// (including tracked floats, byte views and unboxed variants).
/// `exact` also substitutes the type arguments of a named record.
fn describe(
    p: &Program<Function>,
    ty: &IrTy,
    fields: &[ir::Field],
    name: &[u8],
    exact: bool,
) -> Option<Vec<u8>> {
    use shiki_rt::layout::{
        DESC_ALIGN, DESC_ARITY, DESC_DEPTH, DESC_KINDS, DESC_REFS, DESC_SIZE, STORAGE, TYPED,
        VIEW_SIZE,
    };
    let IrTy::Adt(id, args) = ty else {
        return None;
    };
    let tuple = p.adts[id.0].item.name == shiki_syntax::TUPLE;
    if tuple {
        version::Row::of(p, ty)?;
    } else if p.adts[id.0].has_reserved_name()
        || matches!(name.first(), None | Some(b'@' | b'$' | b'<' | 0))
    {
        return None;
    }
    let layout = enum_layout(p, ty);
    if fields.is_empty() || fields.len() > 8 {
        return None;
    }
    let mut bytes = vec![0; DESC_SIZE as usize];
    bytes[STORAGE as usize] = TYPED as u8;
    bytes[DESC_ARITY as usize] = fields.len() as u8;
    bytes[DESC_DEPTH as usize] = 1;
    bytes[DESC_ALIGN as usize] = 8;
    let mut stride = 0u16;
    for (j, f) in fields.iter().enumerate() {
        let ty = if tuple || exact || layout.is_some() {
            ir::subst(&f.ty, args)
        } else {
            f.ty.clone()
        };
        let kind = match ty {
            IrTy::Unit => 0,
            IrTy::Int => 1,
            IrTy::Bool => 2,
            IrTy::String => 3,
            IrTy::Array(_) => 4,
            IrTy::Adt(id, _) => match p.adts[id.0].shape {
                Shape::Record(_) => 5,
                Shape::Enum(_) => 6,
            },
            IrTy::Octets => 15,
            IrTy::Char => 35,
            IrTy::F64 => 79,
            IrTy::F32 => 122,
            _ => return None,
        };
        bytes[DESC_KINDS as usize + j] = kind;
        if matches!(kind, 3..=6 | 15) {
            bytes[DESC_REFS as usize] |= 1 << j;
        }
        if matches!(kind, 4..=6) {
            bytes[DESC_DEPTH as usize] = 0;
        }
        stride += if matches!(kind, 3..=5 | 15) {
            VIEW_SIZE as u16
        } else {
            8
        };
    }
    bytes[..2].copy_from_slice(&stride.to_ne_bytes());
    bytes.extend_from_slice(name);
    bytes.push(0);
    if let Some(layout) = layout {
        bytes[DESC_KINDS as usize + 7] = ENUM_ROW;
        bytes.extend(layout);
    }
    Some(bytes)
}
