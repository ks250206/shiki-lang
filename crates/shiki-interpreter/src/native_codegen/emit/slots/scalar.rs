//! Hybrid Slots lowering. The verifier gives each ValueId one closed type.
//! Cranelift inserts the required phi parameters (including unwind edges).
use super::*;
use crate::ir::{core::Compare, intrinsic::Intrinsic};
use cranelift_codegen::ir::{condcodes::FloatCC, immediates::Ieee64};
use cranelift_frontend::Variable;

pub(super) use shiki_rt::layout::{BORROWED, INNER, KIND, LANE_WIDTH, LEN, OWNER, PTR};
use shiki_rt::layout::{CAPACITY, FIELDS};
const SLOTS: i64 = shiki_rt::layout::SLOTS as i64;
pub(super) const STRIDE: i64 = shiki_rt::layout::STRIDE as i64;
const UNIT: i64 = 0;
const TAG: i64 = 10;
const FLOAT32: i64 = 122;

#[derive(Clone, Copy)]
pub(super) struct Register {
    var: Variable,
    pub(super) ty: Type,
    pub(super) kind: i64,
}

impl Register {
    /// Whether a runtime result or an edge projection leaves the Slot exactly
    /// as [`Slots::store`] would. The kind of an F32 may differ. A helper may
    /// also leave the Slot of its Unit result as it was, and only a Slot that
    /// no other value uses is known to hold zero then (#609).
    pub(super) fn reloads(self, shared: bool) -> bool {
        self.kind != FLOAT32 && !(shared && self.kind == UNIT)
    }
}

pub(super) fn registers(
    b: &mut FunctionBuilder<'_>,
    plan: &abi::Frame,
) -> BTreeMap<ValueId, Register> {
    allocate(plan, |ty| b.declare_var(ty))
}

/// The registers that the function will have, before it has a body.
pub(super) fn phantoms(plan: &abi::Frame) -> BTreeMap<ValueId, Register> {
    allocate(plan, |_| Variable::from_u32(0))
}

fn allocate(
    plan: &abi::Frame,
    mut declare: impl FnMut(Type) -> Variable,
) -> BTreeMap<ValueId, Register> {
    plan.values
        .iter()
        .filter_map(|(&id, repr)| {
            let (ty, kind) = match repr {
                Repr::Unit => (I64, UNIT),
                Repr::EnumTag => (I64, TAG),
                Repr::Number(Scalar::I64) => (I64, 1),
                Repr::Number(Scalar::U8) => (I64, 2),
                Repr::Number(Scalar::U32) => (I64, 35),
                Repr::Number(Scalar::F64) => (F64, 79),
                Repr::Number(Scalar::F32) => (F64, FLOAT32),
                _ => return None,
            };
            Some((
                id,
                Register {
                    var: declare(ty),
                    ty,
                    kind,
                },
            ))
        })
        .collect()
}

// Match the final mask only. The intermediate SSA values may have other
// uses, and all source shift guards (including their spans) remain intact.
pub(super) fn rotations(f: &Function) -> BTreeMap<ValueId, (ValueId, i64)> {
    use Intrinsic::{IntBitAnd, IntBitOr, IntShl, IntShr};
    let instructions = || f.blocks.iter().flat_map(|b| &b.instructions);
    if !instructions().any(|i| matches!(i.op, Op::Intrinsic(IntShr, _))) {
        return BTreeMap::new();
    }
    let ops: BTreeMap<_, _> = instructions().map(|i| (i.result.id, &i.op)).collect();
    let literal = |id| match ops.get(&id) {
        Some(Op::Literal(Literal::Int(n))) => Some(*n),
        _ => None,
    };
    let binary = |id, op| match ops.get(&id) {
        Some(Op::Intrinsic(kind, xs)) if *kind == op => Some((xs[0], xs[1])),
        _ => None,
    };
    let masked = |id| {
        let (x, y) = binary(id, IntBitAnd)?;
        let mask = Some(i64::from(u32::MAX));
        if literal(x) == mask {
            Some(y)
        } else {
            (literal(y) == mask).then_some(x)
        }
    };
    let rotate = |left, right| {
        let (x, k) = binary(left, IntShl)?;
        let (y, j) = binary(right, IntShr)?;
        let k = literal(k)?;
        // Arithmetic right shift is logical only on the zero-extended
        // input. High bits on the left cannot survive the result mask.
        let input = masked(y)?;
        ((1..=31).contains(&k)
            && literal(j) == Some(32 - k)
            && (x == y || x == input || masked(x) == Some(input)))
        .then_some((input, k))
    };
    instructions()
        .filter_map(|i| {
            let id = i.result.id;
            let (a, b) = binary(masked(id)?, IntBitOr)?;
            Some((id, rotate(a, b).or_else(|| rotate(b, a))?))
        })
        .collect()
}

const WORD: i64 = u32::MAX as i64;

/// The operand of `x & 0xffffffff`, in either order.
fn masked_word(op: &Op, integers: &BTreeMap<ValueId, i64>) -> Option<ValueId> {
    let Op::Intrinsic(Intrinsic::IntBitAnd, xs) = op else {
        return None;
    };
    let word = |v| integers.get(v) == Some(&WORD);
    if word(&xs[1]) {
        Some(xs[0])
    } else {
        word(&xs[0]).then_some(xs[1])
    }
}

/// Operations whose low 32 result bits depend only on the low 32 bits of
/// both operands.
fn modular(op: &Op) -> Option<(ValueId, ValueId)> {
    match op {
        Op::CheckedAdd(x, y) | Op::CheckedSub(x, y) | Op::CheckedMul(x, y) => Some((*x, *y)),
        Op::Intrinsic(Intrinsic::IntBitAnd | Intrinsic::IntBitOr | Intrinsic::IntBitXor, xs) => {
            Some((xs[0], xs[1]))
        }
        _ => None,
    }
}

/// Values computed in 32 bits (Issue #895): modular operations of which every
/// use reads the low word only, that is a 32-bit mask, a recognized rotation,
/// or another such operation. A checked one also needs its overflow proof,
/// since a mask never removes a trap. Any other use, including an edge
/// argument, a shift or a comparison, keeps the full `i64` operation.
pub(super) fn narrow(
    f: &Function,
    integers: &BTreeMap<ValueId, i64>,
    rotations: &BTreeMap<ValueId, (ValueId, i64)>,
    no_overflow: &BTreeSet<ValueId>,
) -> BTreeSet<ValueId> {
    let instructions = || f.blocks.iter().flat_map(|b| &b.instructions);
    let mask = |i: &Instruction| masked_word(&i.op, integers).is_some();
    let mut words = BTreeSet::new();
    if !instructions().any(mask) {
        return words;
    }
    let mut operands = BTreeMap::new();
    for i in instructions() {
        let checked = matches!(
            i.op,
            Op::CheckedAdd(..) | Op::CheckedSub(..) | Op::CheckedMul(..)
        );
        if let Some(xs) = modular(&i.op)
            && !mask(i)
            && (!checked || no_overflow.contains(&i.result.id))
        {
            operands.insert(i.result.id, xs);
        }
    }
    // Start from the low reads and drop whatever is also read in full.
    let mut full = Vec::new();
    for i in instructions() {
        let id = i.result.id;
        if let Some(&(input, _)) = rotations.get(&id) {
            // The absorbed shifts and OR are not read at all.
            words.insert(input);
        } else if let Some(x) = masked_word(&i.op, integers) {
            words.insert(x);
        } else if let Some(&(x, y)) = operands.get(&id) {
            words.extend([x, y]);
        } else {
            ir::opt::visit_op_values(&i.op, |v| full.push(v));
        }
    }
    for b in &f.blocks {
        let exit = &b.terminator.as_ref().unwrap().kind;
        ir::opt::visit_exit_values(exit, |v| full.push(v));
    }
    // An operation outside `words` is emitted in full and reads its operands
    // in full.
    full.extend(operands.keys().filter(|v| !words.contains(v)));
    words.retain(|v| operands.contains_key(v));
    while let Some(v) = full.pop() {
        words.remove(&v);
        if let Some((x, y)) = operands.remove(&v) {
            full.extend([x, y]);
        }
    }
    words
}

pub(super) fn inline_intrinsic(op: Intrinsic) -> bool {
    use Intrinsic::*;
    matches!(
        op,
        CharCode
            | F64Bits
            | F64FromBits
            | F64Neg
            | F64Abs
            | F64Sqrt
            | IntToF64
            | F64ToF32
            | F64ToInt
            | F64IsNan
            | F64IsFinite
            | F64IsInfinite
            | F64Floor
            | F64Ceil
            | F64Trunc
            | F64Round
            | F64Min
            | F64Max
            | IntShl
            | IntShr
            | IntWrappingAdd
            | IntWrappingSub
            | IntWrappingMul
            | IntUmulhi
            | IntUdiv
            | IntUrem
            | IntUshr
            | IntPopcnt
            | IntBitAnd
            | IntBitOr
            | IntBitXor
            | F64Add
            | F64Sub
            | F64Mul
            | F64Div
            | F64MulAdd
    )
}

/// Whether [`Slots::inline`] emits this instruction. Its operands then stay
/// in registers, except for the index of a failed range check (#609).
pub(super) fn inlined(
    i: &Instruction,
    plan: &abi::Frame,
    regs: &BTreeMap<ValueId, Register>,
) -> bool {
    regs.contains_key(&i.result.id)
        && match &i.op {
            Op::Variant(..) => plan.values[&i.result.id] == Repr::EnumTag,
            Op::Intrinsic(Intrinsic::ValueEq | Intrinsic::ValueCmp, args) => {
                args.iter().all(|x| plan.values[x] == Repr::EnumTag)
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
            | Op::Index(..)
            | Op::IsVariant(..)
            | Op::Intrinsic(Intrinsic::EnumOrdinal, _)
            | Op::ByteLength(_)
            | Op::Field(..)
            | Op::Capture(..)
            | Op::Intrinsic(Intrinsic::StrByte, _) => true,
            Op::Length(x) => matches!(plan.values[x], Repr::Array | Repr::Slice),
            Op::Intrinsic(op, args) => {
                inline_intrinsic(*op) && args.iter().all(|v| regs.contains_key(v))
            }
            _ => false,
        }
}

// The caller excludes 0 and -1. Bias negative dividends before the
// arithmetic shift to round toward zero, including when |n| is 2^63.
// The remainder has the dividend's sign for either sign of the divisor.
fn constant_division(b: &mut FunctionBuilder<'_>, x: Value, n: i64, rem: bool) -> Value {
    let magnitude = n.unsigned_abs();
    if !magnitude.is_power_of_two() {
        // Keep a literal operand for Cranelift's reciprocal multiply rules.
        let y = b.ins().iconst(I64, n);
        return if rem {
            b.ins().srem(x, y)
        } else {
            b.ins().sdiv(x, y)
        };
    }
    let mask = (magnitude - 1) as i64;
    let sign = b.ins().sshr_imm_u(x, 63);
    let bias = b.ins().band_imm_s(sign, mask);
    let biased = b.ins().iadd(x, bias);
    if rem {
        let low = b.ins().band_imm_s(biased, mask);
        b.ins().isub(low, bias)
    } else {
        let q = b
            .ins()
            .sshr_imm_u(biased, i64::from(magnitude.trailing_zeros()));
        if n < 0 { b.ins().ineg(q) } else { q }
    }
}

fn arithmetic(op: Intrinsic) -> bool {
    use Intrinsic::*;
    matches!(op, F64Add | F64Sub | F64Mul | F64Div | F64Sqrt | F64ToF32)
}

/// NaNs in these registers can only be arithmetic NaNs. Carry them through
/// loops initialized with numeric constants. At a merge with an arbitrary
/// input (including from_bits or a projected payload), clean only the
/// arithmetic predecessor. This keeps the raw input bit-exact even on a
/// zero-trip loop. Never mark the entry parameters of a tail-recursive call.
pub(super) fn deferred(f: &Function) -> BTreeSet<ValueId> {
    let mut pending = BTreeSet::new();
    let mut finite = BTreeSet::new();
    for i in f.blocks.iter().flat_map(|b| &b.instructions) {
        match i.op {
            Op::Intrinsic(op, _) if arithmetic(op) => {
                pending.insert(i.result.id);
            }
            Op::Literal(Literal::F64(bits)) if !f64::from_bits(bits).is_nan() => {
                finite.insert(i.result.id);
            }
            _ => {}
        }
    }
    if pending.is_empty() {
        return pending;
    }
    let mut users = BTreeMap::<_, Vec<_>>::new();
    let mut reject = vec![];
    for block in f.blocks.iter().skip(1) {
        for d in &block.params {
            if d.ty == IrTy::F64 {
                pending.insert(d.id);
            }
        }
    }
    for block in &f.blocks {
        for edge in ir::opt::cse::edges(&block.terminator.as_ref().unwrap().kind) {
            let params = &f.blocks[edge.target.0].params;
            let (payload, args) = params.split_at(params.len() - edge.args.len());
            reject.extend(payload.iter().map(|d| d.id));
            for (d, &v) in args.iter().zip(&edge.args) {
                if pending.contains(&d.id) && !finite.contains(&v) {
                    if pending.contains(&v) {
                        users.entry(v).or_default().push(d.id);
                    } else {
                        reject.push(d.id);
                    }
                }
            }
        }
    }
    while let Some(id) = reject.pop() {
        if pending.remove(&id)
            && let Some(next) = users.remove(&id)
        {
            reject.extend(next);
        }
    }
    pending
}

impl<M: Module> Slots<'_, '_, M> {
    fn raw(&mut self, id: ValueId) -> Value {
        self.body.b.use_var(self.regs[&id].var)
    }

    // All reads except further arithmetic and proven SSA transfers observe
    // canonical bits. This includes spills, dense stores and direct calls.
    pub(super) fn read(&mut self, id: ValueId) -> Value {
        let value = self.raw(id);
        if self.deferred.contains(&id) {
            canonical_nan(&mut self.body.b, value)
        } else {
            value
        }
    }

    /// The low 32 bits of an Int. The words of this block are at hand. A word
    /// of another block arrives zero-extended in its register.
    fn low(&mut self, id: ValueId) -> Value {
        if let Some(&word) = self.words.get(&id) {
            return word;
        }
        let x = self.read(id);
        let word = self.body.b.ins().ireduce(I32, x);
        self.words.insert(id, word);
        word
    }

    /// Define `id` as a zero-extended word, which every Slot store, edge and
    /// 64-bit operation then sees.
    fn extend(&mut self, id: ValueId, word: Value) -> Value {
        self.words.insert(id, word);
        self.body.b.ins().uextend(I64, word)
    }

    /// Emit a member of [`narrow`].
    fn narrowed(&mut self, i: &Instruction) -> Value {
        let (x, y) = modular(&i.op).expect("a modular operation");
        let (x, y) = (self.low(x), self.low(y));
        let b = &mut self.body.b;
        let word = match i.op {
            Op::CheckedAdd(..) => b.ins().iadd(x, y),
            Op::CheckedSub(..) => b.ins().isub(x, y),
            Op::CheckedMul(..) => b.ins().imul(x, y),
            Op::Intrinsic(Intrinsic::IntBitAnd, _) => b.ins().band(x, y),
            Op::Intrinsic(Intrinsic::IntBitOr, _) => b.ins().bor(x, y),
            _ => b.ins().bxor(x, y),
        };
        if self.proofs.no_overflow.contains(&i.result.id) {
            self.elided.1 += 1;
        }
        self.extend(i.result.id, word)
    }

    pub(super) fn edge_value(&mut self, dst: ValueId, src: ValueId) -> Value {
        if self.deferred.contains(&dst) {
            self.raw(src)
        } else {
            self.read(src)
        }
    }

    pub(super) fn define(&mut self, id: ValueId, value: Value) {
        self.body.b.def_var(self.regs[&id].var, value);
        self.synced.remove(&id);
    }

    /// The Slot of `id` now holds `id`. Whatever the Slot held before has to
    /// be stored again before its next use, also when a dominating block
    /// stored it (#609, #611).
    fn occupy(&mut self, id: ValueId) {
        assert!(
            self.map.may_write(self.region, id),
            "unplanned slot store of v{}",
            id.0
        );
        if let Some(old) = self.occupant.insert(self.map.slot(id), id)
            && old != id
        {
            self.synced.remove(&old);
        }
    }

    pub(super) fn address(&mut self, id: ValueId) -> Value {
        if let Some(&at) = self.pinned_args.get(&id) {
            return at;
        }
        // Use pointer arithmetic for frames beyond an i32 offset.
        self.body
            .b
            .ins()
            .iadd_imm_s(self.frame, SLOTS + STRIDE * i64::from(self.map.slot(id).0))
    }

    pub(super) fn load(&mut self, id: ValueId, offset: i32, ty: Type) -> Value {
        debug_assert!(offset != PTR || !self.fields.contains_key(&id));
        if let Some(value) = self.heap_load(id, offset) {
            return value;
        }
        let addr = self.address(id);
        self.body
            .b
            .ins()
            .load(ty, MemFlagsData::trusted(), addr, offset)
    }

    // Entry arguments, switch projections and successful runtime results
    // arrive in memory. No helper may move a verified scalar (Immediate).
    pub(super) fn reload(&mut self, id: ValueId) {
        if let Some(&reg) = self.regs.get(&id) {
            self.occupy(id);
            let shared = self.map.is_compressed();
            if shared && reg.kind == UNIT {
                let unit = self.body.b.ins().iconst(I64, 0);
                self.define(id, unit);
                return;
            }
            self.count(std::mem::offset_of!(Counts, reload_count), 1);
            let value = self.load(id, 0, reg.ty);
            self.body.b.def_var(reg.var, value);
            if reg.reloads(shared) {
                self.synced.insert(id);
            }
        }
    }

    // Never assume a spill on one predecessor also happened on another. Only
    // a store in a dominating block counts (see `flow`). The frame starts zeroed. A scalar never shares a Slot with an owner,
    // an immediate aggregate or edge scratch, so neither a release nor an
    // owner write is required.
    pub(super) fn sync(&mut self, ids: &[ValueId]) {
        for &id in ids {
            if self.regs.contains_key(&id) {
                self.spill(id);
                self.synced.insert(id);
            }
        }
    }

    // Write a stale Slot on this path only. The caller decides whether the
    // store also covers the following code: a cold diagnostic block or a
    // copy fallback must not record it for the success path.
    pub(super) fn spill(&mut self, id: ValueId) {
        if !self.synced.contains(&id) && !self.carried(id) {
            self.store(id, self.regs[&id]);
        }
    }

    /// Whether the store of a dominating block is still in the Slot. That is
    /// a fact about this whole block until another value takes the Slot, so
    /// record it like an own store, even when a cold path asks first.
    fn carried(&mut self, id: ValueId) -> bool {
        let slot = self.map.slot(id);
        if self.occupant.contains_key(&slot)
            || !self.flow.as_mut().is_some_and(|f| f.holds(id, slot))
        {
            return false;
        }
        self.occupant.insert(slot, id);
        self.synced.insert(id);
        self.elided_syncs += 1;
        true
    }

    fn store(&mut self, id: ValueId, reg: Register) {
        self.count(std::mem::offset_of!(Counts, sync_count), 1);
        self.occupy(id);
        let value = self.read(id);
        let addr = self.address(id);
        self.store_tag_name(id, value, addr);
        let kind = self.body.b.ins().iconst(I32, reg.kind);
        self.body.b.ins().store(MemFlagsData::new(), value, addr, 0);
        self.body
            .b
            .ins()
            .store(MemFlagsData::new(), kind, addr, KIND);
    }

    // The private register lane is only the discriminant. A runtime TAG
    // Slot also needs the pointer used by show(), even inside aggregates.
    pub(super) fn store_tag_name(&mut self, id: ValueId, tag: Value, addr: Value) {
        if let Some(&offset) = self.tag_names.get(&id) {
            let base = self.body.constant(offset);
            let b = &mut self.body.b;
            let index = b.ins().ishl_imm_s(tag, 3);
            let entry = b.ins().iadd(base, index);
            let delta = b.ins().load(I64, MemFlagsData::trusted(), entry, 0);
            let name = b.ins().iadd(base, delta);
            b.ins().store(MemFlagsData::new(), name, addr, PTR);
        }
    }

    pub(super) fn tag(&mut self, id: ValueId, repr: Repr) -> Value {
        if let Some(tag) = self.pair_tag(id) {
            return tag;
        }
        if let Some(owner) = self.niche(id) {
            let b = &mut self.body.b;
            let some = b.ins().icmp_imm_s(IntCC::NotEqual, owner, 0);
            return b.ins().uextend(I64, some);
        }
        if repr == Repr::NicheOption {
            let inner = self.load(id, INNER, I32);
            let some = self.body.b.ins().icmp_imm_s(IntCC::NotEqual, inner, 0);
            let one = self.body.b.ins().iconst(I64, 1);
            let zero = self.body.b.ins().iconst(I64, 0);
            self.body.b.ins().select(some, one, zero)
        } else if self.regs.contains_key(&id) {
            self.read(id)
        } else {
            self.load(id, 0, I64)
        }
    }

    pub(super) fn cold(&mut self, bad: Value) -> Block {
        let b = &mut self.body.b;
        let fail = b.create_block();
        b.set_cold_block(fail);
        let ok = b.create_block();
        b.ins().brif(bad, fail, &[], ok, &[]);
        b.switch_to_block(fail);
        ok
    }

    fn guard(
        &mut self,
        bad: Value,
        code: abi::TrapCode,
        span: Span,
        failure: Block,
    ) -> Result<(), Error> {
        if let Some(flags) = &mut self.overflow {
            debug_assert_eq!(code, abi::TrapCode::Overflow);
            flags.push(bad);
            return Ok(());
        }
        let ok = self.cold(bad);
        let message = match code {
            abi::TrapCode::Overflow => "integer overflow",
            abi::TrapCode::DivideByZero => "division by zero",
            _ => unreachable!(),
        };
        // Reuse the explicit-trap protocol: report captures ctx->frame,
        // then the lexical failure path runs cleanup and shiki_rt_finish.
        let site = self
            .body
            .site(span, 0, code as i64, &[], message.as_bytes())?;
        self.operation(site, 30);
        self.body.b.ins().jump(failure, &[]);
        self.body.b.switch_to_block(ok);
        Ok(())
    }

    fn compare(&mut self, cmp: Compare, x: Value, y: Value) -> Value {
        let b = &mut self.body.b;
        let bit = if b.func.dfg.value_type(x) == F64 {
            let cc = match cmp {
                Compare::Eq => FloatCC::Equal,
                Compare::Ne => FloatCC::NotEqual,
                Compare::Lt => FloatCC::LessThan,
                Compare::Le => FloatCC::LessThanOrEqual,
                Compare::Gt => FloatCC::GreaterThan,
                Compare::Ge => FloatCC::GreaterThanOrEqual,
            };
            b.ins().fcmp(cc, x, y)
        } else {
            let cc = match cmp {
                Compare::Eq => IntCC::Equal,
                Compare::Ne => IntCC::NotEqual,
                Compare::Lt => IntCC::SignedLessThan,
                Compare::Le => IntCC::SignedLessThanOrEqual,
                Compare::Gt => IntCC::SignedGreaterThan,
                Compare::Ge => IntCC::SignedGreaterThanOrEqual,
            };
            b.ins().icmp(cc, x, y)
        };
        b.ins().uextend(I64, bit)
    }

    /// One rounding, as in `fmath::fma`. Cranelift calls `fma` of the C
    /// library where the target has no such instruction.
    fn fused(&mut self, x: Value, y: Value, z: Value) -> Value {
        let b = &mut self.body.b;
        let value = b.ins().fma(x, y, z);
        let nan = b.ins().fcmp(FloatCC::Unordered, value, value);
        let cold = b.create_block();
        b.set_cold_block(cold);
        let done = b.create_block();
        let result = b.append_block_param(done, F64);
        b.ins().brif(nan, cold, &[], done, &[value.into()]);
        b.switch_to_block(cold);
        // With finite factors only the addend can be a NaN, and it passes
        // through with its payload. Every other NaN is arithmetic.
        let infinity = b.ins().f64const(Ieee64::with_bits(f64::INFINITY.to_bits()));
        let finite = [x, y].map(|v| {
            let magnitude = b.ins().fabs(v);
            b.ins().fcmp(FloatCC::LessThan, magnitude, infinity)
        });
        let finite = b.ins().band(finite[0], finite[1]);
        let canonical = b.ins().f64const(Ieee64::with_bits(f64::NAN.to_bits()));
        let payload = b.ins().select(finite, z, canonical);
        b.ins().jump(done, &[payload.into()]);
        b.switch_to_block(done);
        result
    }

    fn intrinsic(&mut self, op: Intrinsic, args: &[ValueId]) -> Option<Value> {
        use Intrinsic::*;
        if !inline_intrinsic(op) {
            return None;
        }
        let (&first, rest) = args.split_first()?;
        if !self.regs.contains_key(&first) {
            return None;
        }
        if op == F64MulAdd {
            let &[x, y, z] = args else { return None };
            let (x, y, z) = (self.raw(x), self.raw(y), self.read(z));
            return Some(self.fused(x, y, z));
        }
        // Classification ignores the sign and payload of arithmetic NaNs.
        let x = if arithmetic(op) || matches!(op, F64IsFinite | F64IsInfinite) {
            self.raw(first)
        } else {
            self.read(first)
        };
        let b = &mut self.body.b;
        Some(match op {
            CharCode => x,
            IntPopcnt => b.ins().popcnt(x),
            F64Bits => b.ins().bitcast(I64, MemFlagsData::new(), x),
            F64FromBits => b.ins().bitcast(F64, MemFlagsData::new(), x),
            F64Neg => b.ins().fneg(x),
            F64Abs => b.ins().fabs(x),
            F64Sqrt => b.ins().sqrt(x),
            F64IsFinite | F64IsInfinite => {
                let bits = b.ins().bitcast(I64, MemFlagsData::new(), x);
                let exponent = f64::INFINITY.to_bits() as i64;
                let (mask, cc) = if op == F64IsFinite {
                    (exponent, IntCC::NotEqual)
                } else {
                    (i64::MAX, IntCC::Equal)
                };
                let masked = b.ins().band_imm_s(bits, mask);
                let bit = b.ins().icmp_imm_s(cc, masked, exponent);
                b.ins().uextend(I64, bit)
            }
            F64Floor => b.ins().floor(x),
            F64Ceil => b.ins().ceil(x),
            F64Trunc => b.ins().trunc(x),
            F64Round => {
                // As in WasmGC, compare the exact fraction before adding.
                // nearest ties to even, and x + 0.5 can round up below a tie.
                let whole = b.ins().trunc(x);
                let fraction = b.ins().fsub(x, whole);
                let magnitude = b.ins().fabs(fraction);
                let half = b.ins().f64const(Ieee64::with_bits(0.5f64.to_bits()));
                let away = b.ins().fcmp(FloatCC::GreaterThanOrEqual, magnitude, half);
                let one = b.ins().f64const(Ieee64::with_bits(1.0f64.to_bits()));
                let step = b.ins().fcopysign(one, x);
                let rounded = b.ins().fadd(whole, step);
                b.ins().select(away, rounded, whole)
            }
            F64Min | F64Max => {
                // Select the receiver on ties (including opposite zeros)
                // and the other operand if the receiver is NaN.
                let y = self.read(rest[0]);
                let b = &mut self.body.b;
                let cc = if op == F64Min {
                    FloatCC::LessThan
                } else {
                    FloatCC::GreaterThan
                };
                let better = b.ins().fcmp(cc, y, x);
                let nan = b.ins().fcmp(FloatCC::Unordered, x, x);
                let choose_y = b.ins().bor(nan, better);
                b.ins().select(choose_y, y, x)
            }
            IntToF64 => b.ins().fcvt_from_sint(F64, x),
            // Like runtime opcode 62, round once to binary32 and observe
            // canonical NaNs through the deferred arithmetic path.
            F64ToF32 => {
                let narrow = b.ins().fdemote(cranelift_codegen::ir::types::F32, x);
                b.ins().fpromote(F64, narrow)
            }
            F64ToInt => b.ins().fcvt_to_sint_sat(I64, x),
            F64IsNan => {
                let nan = b.ins().fcmp(FloatCC::Unordered, x, x);
                b.ins().uextend(I64, nan)
            }
            _ => {
                let &[second] = rest else { return None };
                let y = b.use_var(self.regs.get(&second)?.var);
                match op {
                    // CLIF masks shift counts modulo the width, as in collections.c.
                    IntShl => b.ins().ishl(x, y),
                    IntShr => b.ins().sshr(x, y),
                    IntWrappingAdd => b.ins().iadd(x, y),
                    IntWrappingSub => b.ins().isub(x, y),
                    IntWrappingMul => b.ins().imul(x, y),
                    IntUmulhi => b.ins().umulhi(x, y),
                    IntUshr => b.ins().ushr(x, y),
                    IntUdiv | IntUrem => {
                        let zero = b.ins().icmp_imm_s(IntCC::Equal, y, 0);
                        let one = b.ins().iconst(I64, 1);
                        let divisor = b.ins().select(zero, one, y);
                        if op == IntUdiv {
                            b.ins().udiv(x, divisor)
                        } else {
                            b.ins().urem(x, divisor)
                        }
                    }
                    IntBitAnd => b.ins().band(x, y),
                    IntBitOr => b.ins().bor(x, y),
                    IntBitXor => b.ins().bxor(x, y),
                    F64Add => b.ins().fadd(x, y),
                    F64Sub => b.ins().fsub(x, y),
                    F64Mul => b.ins().fmul(x, y),
                    F64Div => b.ins().fdiv(x, y),
                    _ => return None,
                }
            }
        })
    }

    pub(super) fn require(&mut self, ok: Value, fallback: Block) {
        let b = &mut self.body.b;
        let next = b.create_block();
        b.ins().brif(ok, next, &[], fallback, &[]);
        b.switch_to_block(next);
    }

    pub(super) fn argument(&mut self, arg: version::Argument) -> Value {
        match arg {
            version::Argument::Invariant(id) => self.read(id),
            version::Argument::Literal(n) => self.body.b.ins().iconst(I64, n),
        }
    }

    fn guard_offset(
        &mut self,
        offset: &version::Offset,
        first: Value,
        bound: Value,
        len: Value,
        fallback: Block,
    ) {
        if let Some(arg) = offset.constant {
            let index = self.argument(arg);
            let fits = self.body.b.ins().icmp(IntCC::UnsignedLessThan, index, len);
            self.require(fits, fallback);
            return;
        }
        // Affine extrema occur at the endpoints, even for negative strides.
        // Check both ends after EACH operation, never just the final index.
        let last = self.body.b.ins().iadd_imm_s(bound, -1);
        for mut x in [first, last] {
            for &(_, op, arg) in &offset.steps {
                let y = self.argument(arg);
                let b = &mut self.body.b;
                let (value, overflow) = match op {
                    version::Operation::Add => b.ins().sadd_overflow(x, y),
                    version::Operation::Sub => b.ins().ssub_overflow(x, y),
                    version::Operation::Mul => b.ins().smul_overflow(x, y),
                };
                let ok = b.ins().icmp_imm_s(IntCC::Equal, overflow, 0);
                self.require(ok, fallback);
                x = value;
            }
            let fits = self.body.b.ins().icmp(IntCC::UnsignedLessThan, x, len);
            self.require(fits, fallback);
        }
    }

    // Dispatch only on a taken edge. Every guard fails into the original
    // iteration, before any speculative store or observable diagnostic.
    pub(super) fn dispatch(&mut self, l: &version::Loop, budget: Variable) -> version::Promotion {
        let mut promotion = version::Promotion {
            guarded: l.arrays.guarded.clone(),
            safe: l.arrays.safe.clone(),
            ..Default::default()
        };
        let fallback = self.body.b.create_block();
        promotion.indirect = l.arrays.indirect.clone();
        promotion.fallback = Some(fallback);
        promotion.room = self.require_room(l.need, fallback);
        let bound = self.read(l.bound);
        let first = self.read(l.counter);
        if l.dynamic_start {
            let valid = self
                .body
                .b
                .ins()
                .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, first, 0);
            self.require(valid, fallback);
        }
        // On the first taken inclusive edge 0 <= first <= bound. Prove
        // even the *last* checked increment safe before writing anything.
        // A positive step also proves bound + 1 fits, so existing exclusive
        // length and affine endpoint guards apply without changing the loop.
        let bound = if let Some(arg) = l.arrays.inclusive_stride {
            let step = self.argument(arg);
            let b = &mut self.body.b;
            let positive = b.ins().icmp_imm_s(IntCC::SignedGreaterThan, step, 0);
            let (_, overflow) = b.ins().sadd_overflow(bound, step);
            let fits = b.ins().icmp_imm_s(IntCC::Equal, overflow, 0);
            let valid = b.ins().band(positive, fits);
            self.require(valid, fallback);
            self.body.b.ins().iadd_imm_s(bound, 1)
        } else {
            bound
        };
        if let Some(chunk) = &l.chunk {
            self.open_chunk(chunk, budget);
        }
        // The copy of an iteration without the test of its header.
        let start = l.chunk.as_ref().map_or(l.blocks[&l.first], |c| c.again);
        promotion.rows = self.declare_rows(&l.arrays.rows);
        for &id in l.arrays.carried.keys() {
            if let Some(&(shape, _)) = self.fields.get(&id) {
                // Already in registers, so there is no storage to check.
                let lanes = self.field_lanes(id, shape);
                for (&(var, _), lane) in promotion.rows[&id].iter().zip(lanes) {
                    self.body.b.def_var(var, lane);
                }
                promotion.writeback.push((id, None));
                continue;
            }
            let data = self.load(id, PTR, I64);
            let owner = self.load(id, OWNER, I64);
            let borrowed = self.load(id, BORROWED, I32);
            let unique = self.unique_buffer(owner, data, borrowed);
            self.require(unique, fallback);
            self.guard_row(owner, l.arrays.rows[&id], false, fallback);
            self.load_row(&promotion.rows[&id], data);
            promotion.writeback.push((id, Some(data)));
        }
        for (pos, (&source, &lane)) in l.arrays.lanes.iter().enumerate() {
            let [owner, data, len] = if let Some(&(parent, k)) = l.arrays.projections.get(&source) {
                self.array_field(parent, k)
            } else {
                [
                    self.load(source, OWNER, I64),
                    self.load(source, PTR, I64),
                    self.load(source, LEN, I64),
                ]
            };
            // With a nonnegative start, a taken edge implies bound > 0. So an
            // array as long as the bound has a Header. Any other one may be
            // shorter, and if it is empty, there is no Header to inspect.
            if Some(source) != l.exact {
                let valid = if l.arrays.counted.contains(&source) {
                    let b = &mut self.body.b;
                    b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, len, bound)
                } else {
                    owner
                };
                self.require(valid, fallback);
            }
            for (_, offset) in l.arrays.offsets.iter().filter(|(a, _)| *a == source) {
                self.guard_offset(offset, first, bound, len, fallback);
            }
            // Borrowed views may share an owner without incrementing RC.
            // Compare owners too, before entering any mutating clone.
            for (&other, buffer) in &promotion.buffers {
                if l.arrays.write.contains(&source) || l.arrays.write.contains(&other) {
                    let distinct = self.body.b.ins().icmp(IntCC::NotEqual, owner, buffer.owner);
                    self.require(distinct, fallback);
                }
            }
            let writable = if l.arrays.write.contains(&source) {
                let borrowed = self.load(source, BORROWED, I32);
                let unique = self.unique_buffer(owner, data, borrowed);
                Some(self.writable(lane, owner, len, unique))
            } else {
                None
            };
            if let version::Lane::Row(row) = lane {
                self.guard_row(owner, row, true, fallback);
            }
            let b = &mut self.body.b;
            let width = b
                .ins()
                .uload16(I64, MemFlagsData::trusted(), owner, LANE_WIDTH);
            let hit = b.ins().icmp_imm_s(IntCC::Equal, width, lane.width());
            let hit = writable.map_or(hit, |ok| b.ins().band(hit, ok));
            let last = pos + 1 == l.arrays.lanes.len()
                && l.arrays.invariants.is_empty()
                && l.arrays.reaches.is_empty();
            if last && l.axpy.is_none() {
                b.ins().brif(hit, start, &[], fallback, &[]);
            } else {
                self.require(hit, fallback);
            }
            promotion.buffers.insert(
                source,
                version::Buffer {
                    lane,
                    owner,
                    data,
                    len,
                },
            );
        }
        for (&name, root) in &l.arrays.row_names {
            promotion.buffers.insert(name, promotion.buffers[root]);
        }
        let reaches = &l.arrays.reaches;
        self.require_reach(reaches, |a| promotion.buffers[&a].len, fallback);
        if !l.arrays.invariants.is_empty() {
            for (&id, &(source, arg)) in &l.arrays.invariants {
                let at = self.argument(arg);
                let row = self.row_address(promotion.buffers[&source], at);
                self.load_row(&promotion.rows[&id], row);
                promotion.invariants.insert(id);
            }
            self.body.b.ins().jump(start, &[]);
        } else if let Some(a) = &l.axpy {
            // AXPY consumes a prefix before the cloned header test.
            promotion.pairs = Some(self.axpy_guard(a, &promotion));
            self.body.b.ins().jump(l.blocks[&a.header], &[]);
        } else if !reaches.is_empty() {
            self.body.b.ins().jump(start, &[]);
        }
        self.body.b.switch_to_block(fallback);
        promotion
    }

    /// Header.len counts initialized children. Packed numeric lanes have none
    /// and use the Slot's length exclusively.
    pub(super) fn writable(
        &mut self,
        lane: version::Lane,
        owner: Value,
        len: Value,
        unique: Value,
    ) -> Value {
        if !matches!(lane, version::Lane::Row(_) | version::Lane::Tag) {
            return unique;
        }
        let b = &mut self.body.b;
        let flags = MemFlagsData::trusted();
        let total = b.ins().load(I64, flags, owner, shiki_rt::layout::H_LEN);
        let full = b.ins().icmp(IntCC::Equal, len, total);
        b.ins().band(unique, full)
    }

    /// A variable for every field of the records that a loop copy keeps in
    /// registers.
    fn declare_rows(
        &mut self,
        rows: &BTreeMap<ValueId, version::Row>,
    ) -> BTreeMap<ValueId, Vec<(Variable, Type)>> {
        let b = &mut self.body.b;
        let mut fields = |row: &version::Row| {
            let kinds = row.kinds[..row.count].iter().enumerate();
            kinds
                .map(|(k, kind)| match kind {
                    _ if row.owns(k) => (b.declare_var(I64), project::IN_ROW),
                    79 | 122 => (b.declare_var(F64), F64),
                    _ => (b.declare_var(I64), I64),
                })
                .collect()
        };
        rows.iter().map(|(&id, row)| (id, fields(row))).collect()
    }

    // Cell is a one-Slot record, never packed. Keep the ordinary Slot
    // plan on both paths, including the last use of the cell handle.
    pub(super) fn scalar_cell(
        &mut self,
        site: Value,
        op: usize,
        cell: ValueId,
        payload: ValueId,
        dst: ValueId,
    ) -> Value {
        let flags = MemFlagsData::trusted();
        let b = &mut self.body.b;
        let slow = b.create_block();
        let done = b.create_block();
        let status = b.append_block_param(done, I32);
        let owner = self.load(cell, OWNER, I64);
        let field = self.body.scalar_cell_field(owner, slow);
        let b = &mut self.body.b;
        let word = if op == 256 {
            b.ins().load(I64, flags, field, 0)
        } else {
            let value = self.read(payload);
            let b = &mut self.body.b;
            b.ins().store(flags, value, field, 0);
            b.ins().iconst(I64, 0)
        };
        let out = self.address(dst);
        let b = &mut self.body.b;
        let kind = b.ins().iconst(I32, self.regs[&dst].kind);
        b.ins().store(flags, word, out, 0);
        b.ins().store(flags, kind, out, KIND);
        let ok = b.ins().iconst(I32, 0);
        b.ins().jump(done, &[ok.into()]);
        b.switch_to_block(slow);
        let code = self.operation(site, op);
        self.body.b.ins().jump(done, &[code.into()]);
        self.body.b.switch_to_block(done);
        status
    }

    pub(super) fn unique_buffer(&mut self, owner: Value, data: Value, borrowed: Value) -> Value {
        let b = &mut self.body.b;
        let flags = MemFlagsData::trusted();
        let owned = b.ins().icmp_imm_s(IntCC::Equal, borrowed, 0);
        let base = b.ins().load(I64, flags, owner, FIELDS);
        let full = b.ins().icmp(IntCC::Equal, data, base);
        let strong = self.strong(owner);
        let b = &mut self.body.b;
        let unique = b.ins().icmp_imm_s(IntCC::Equal, strong, 1);
        let ok = b.ins().band(owned, full);
        b.ins().band(ok, unique)
    }

    /// The reference count of an owner.
    pub(super) fn strong(&mut self, owner: Value) -> Value {
        let b = &mut self.body.b;
        let flags = MemFlagsData::trusted();
        if let Some(flag) = self.body.rt.worker_flag {
            // The workers of memory.c: not zero while another thread may use
            // the owner. No import at all for programs without workers (#767).
            let global = self.body.m.declare_data_in_func(flag, b.func);
            let addr = b.ins().symbol_value(I64, global);
            let started = b.ins().atomic_load(I32, flags, addr);
            let serial = b.create_block();
            let shared = b.create_block();
            let join = b.create_block();
            let count = b.append_block_param(join, I64);
            b.ins().brif(started, shared, &[], serial, &[]);
            b.switch_to_block(serial);
            let plain = b.ins().load(I64, flags, owner, 0);
            b.ins().jump(join, &[plain.into()]);
            b.switch_to_block(shared);
            let atomic = b.ins().atomic_load(I64, flags, owner);
            b.ins().jump(join, &[atomic.into()]);
            b.switch_to_block(join);
            count
        } else {
            b.ins().load(I64, flags, owner, 0)
        }
    }

    /// Write an element of a buffer that the guards of this copy found to be
    /// dense and unshared. The caller has checked `at`.
    pub(super) fn promoted_store(
        &mut self,
        source: ValueId,
        at: Value,
        item: ValueId,
        store: Option<&stores::Store>,
    ) {
        let version::Buffer { lane, data, .. } = self.promoted.buffers[&source];
        if matches!(lane, version::Lane::Row(_)) {
            let ptr = self.row_address(self.promoted.buffers[&source], at);
            if let Some(store) = store {
                self.store_fields(store, ptr);
            } else {
                self.store_row(item, ptr);
            }
            return;
        }
        let value = self.read(item);
        let b = &mut self.body.b;
        let flags = MemFlagsData::trusted();
        let off = b.ins().imul_imm_s(at, lane.width());
        let elem = b.ins().iadd(data, off);
        match lane {
            version::Lane::Bool => {
                b.ins().istore8(flags, value, elem, 0);
            }
            version::Lane::F32 => {
                let single = b.ins().fdemote(F32, value);
                b.ins().store(flags, single, elem, 0);
            }
            version::Lane::Tag => {
                b.ins().store(flags, value, elem, 0);
                self.store_tag_name(item, value, elem);
            }
            _ => {
                b.ins().store(flags, value, elem, 0);
            }
        }
    }

    /// The registers of the array `from` are those of `to` from now on, which
    /// is its name after an update in place.
    pub(super) fn pass_along(&mut self, from: ValueId, to: ValueId) {
        let version::Buffer {
            owner, data, len, ..
        } = self.promoted.buffers[&from];
        self.forget(from);
        self.bind(to, direct::Pass::Boxed(5), &[owner, data, len]);
    }

    fn sequence_len(&mut self, source: ValueId) -> Value {
        match self.promoted.buffers.get(&source) {
            Some(buffer) if !self.promoted.reload => buffer.len,
            _ => self.load(self.promoted.root(source), LEN, I64),
        }
    }

    pub(super) fn array_lanes(&mut self, v: ValueId) -> [Value; 3] {
        [OWNER, PTR, LEN].map(|at| self.load(v, at, I64))
    }

    /// Whether an array starts at the first element of its owner, which has the
    /// lanes of its type.
    pub(super) fn whole_buffer(&mut self, v: version::Buffer) -> Value {
        let b = &mut self.body.b;
        let flags = MemFlagsData::trusted();
        let base = b.ins().load(I64, flags, v.owner, FIELDS);
        let whole = b.ins().icmp(IntCC::Equal, v.data, base);
        let width = b.ins().uload16(I64, flags, v.owner, LANE_WIDTH);
        let dense = b.ins().icmp_imm_s(IntCC::Equal, width, v.lane.width());
        b.ins().band(whole, dense)
    }

    /// Emit the guards of a general loop into its entry block. `original` is
    /// the untouched header. Nothing in here writes, so a failed guard leaves
    /// no trace.
    ///
    /// An array which the loop only reads may be shared, or pinned by the
    /// caller: every write to a shared buffer copies it first, and the pin
    /// outlives the frame. An array which the loop updates must hold the only
    /// reference. If it does not, the original loop copies it at the first
    /// update, if there is one. A borrowed view does not count as a reference,
    /// so no other array of the loop may have the same owner.
    ///
    /// A view with an offset shows in the data pointer and stays in the
    /// original loop. One without is accepted for reading: it only differs in
    /// the length, and the length is that of the Slot. A packed buffer records
    /// no other (ADR 0445).
    pub(super) fn promote(&mut self, r: &general::Region, original: Block) -> version::Promotion {
        self.body.b.switch_to_block(r.entry);
        let mut promotion = version::Promotion {
            // Without Slots, every name has registers of its own.
            names: match self.heap {
                Some(_) => BTreeMap::new(),
                None => r.names.clone(),
            },
            unowned: r
                .rows
                .keys()
                .chain(r.children.keys())
                .chain(r.views.keys())
                .copied()
                .collect(),
            views: r.views.keys().copied().collect(),
            guarded: r.guarded.clone(),
            safe: r.safe.clone(),
            rows: self.declare_rows(&r.rows),
            room: self.require_room(r.need, original),
            ..Default::default()
        };
        let mut owners = Vec::<(ValueId, Value)>::new();
        for (&root, &lane) in &r.lanes {
            let [owner, data, len] = if let Some(&(record, k)) = r.views.get(&root) {
                self.array_field(record, k)
            } else {
                self.array_lanes(root)
            };
            // The loop may start with an empty array, which has no Header.
            self.require(owner, original);
            let flags = MemFlagsData::trusted();
            let write = r.writes.contains(&root);
            let mut ok = if write {
                // The analysis refuses the pins of a frameless function.
                let borrowed = match self.heap {
                    Some(_) => self.body.b.ins().iconst(I32, 0),
                    None => self.load(root, BORROWED, I32),
                };
                let unique = self.unique_buffer(owner, data, borrowed);
                self.writable(lane, owner, len, unique)
            } else {
                let b = &mut self.body.b;
                let base = b.ins().load(I64, flags, owner, FIELDS);
                b.ins().icmp(IntCC::Equal, data, base)
            };
            let b = &mut self.body.b;
            let width = b.ins().uload16(I64, flags, owner, LANE_WIDTH);
            let dense = b.ins().icmp_imm_s(IntCC::Equal, width, lane.width());
            ok = b.ins().band(ok, dense);
            for &(other, base) in &owners {
                if write || r.writes.contains(&other) {
                    let distinct = b.ins().icmp(IntCC::NotEqual, owner, base);
                    ok = b.ins().band(ok, distinct);
                }
            }
            owners.push((root, owner));
            self.require(ok, original);
            if let version::Lane::Row(row) = lane {
                self.guard_row(owner, row, true, original);
            }
            let buffer = version::Buffer {
                lane,
                owner,
                data,
                len,
            };
            let names = r.names.iter().filter(|&(_, &v)| v == root);
            promotion
                .buffers
                .extend(names.map(|(&name, _)| (name, buffer)));
        }
        self.require_reach(&r.guards, |a| promotion.buffers[&a].len, original);
        self.body.b.ins().jump(r.blocks[&r.header], &[]);
        promotion
    }

    /// Leave the copy of a general loop. Move each array from the Slot of its
    /// root to the one where the original loop keeps it at this exit. Read
    /// all of them first: the Slot of one root may belong to another array.
    pub(super) fn settle(&mut self, displaced: &[(ValueId, ValueId)]) {
        let flags = MemFlagsData::trusted();
        let mut slots = Vec::new();
        for &(root, name) in displaced {
            if self.map.slot(root) == self.map.slot(name) {
                continue;
            }
            let src = self.address(root);
            let words: Vec<_> = (0..STRIDE as i32)
                .step_by(8)
                .map(|at| self.body.b.ins().load(I64, flags, src, at))
                .collect();
            slots.push((src, name, words));
        }
        if slots.is_empty() {
            return;
        }
        let zero = self.body.b.ins().iconst(I64, 0);
        for (src, _, _) in &slots {
            for at in (0..STRIDE as i32).step_by(8) {
                self.body.b.ins().store(flags, zero, *src, at);
            }
        }
        for (_, name, words) in slots {
            let dst = self.address(name);
            for (at, word) in (0..).step_by(8).zip(words) {
                self.body.b.ins().store(flags, word, dst, at);
            }
        }
    }

    pub(super) fn checked_index(
        &mut self,
        i: &Instruction,
        source: ValueId,
        index: ValueId,
        bytes: bool,
        failure: Block,
    ) -> Result<Value, Error> {
        let at = self.read(index);
        // Facts are keyed by the exact access, including the separate
        // ByteLength proof for UTF-8 byte offsets.
        if self.proofs.in_bounds.contains(&i.result.id)
            || self.promoted.guarded.contains(&i.result.id)
        {
            self.elided.0 += 1;
        } else {
            let len = self.sequence_len(source);
            let bad = self
                .body
                .b
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, at, len);
            let ok = self.cold(bad);
            // The diagnostic reads the length from the Slot with the array.
            let source = self.promoted.root(source);
            // Only the error path needs the index Slot for the formatted diagnostic.
            // Do not mark it synchronized on the success path.
            if self.heap.is_some() {
                self.stage(&[source, index])?;
                let site = self.body.site(i.result.span, 0, 0, &[1, 2], &[])?;
                self.operation(site, if bytes { 41 } else { 15 });
            } else {
                if self.promoted.views.contains(&source) {
                    let version::Buffer {
                        owner, data, len, ..
                    } = self.promoted.buffers[&source];
                    let at = self.address(source);
                    let zero = self.body.b.ins().iconst(I64, 0);
                    self.fill(at, 4, 0, zero, [owner, data, len]);
                    let one = self.body.number(1);
                    let flags = MemFlagsData::new();
                    self.body.b.ins().store(flags, one, at, BORROWED);
                }
                self.spill(index);
                // The failed check never writes a result. Its scalar destination
                // may not even have a Slot, so name the index instead. Do so
                // for an update and a record too: no loop copy uses their Slot,
                // but it may still have an array there.
                let dst = match i.op {
                    Op::Update { .. } => None,
                    _ if self.promoted.unowned.contains(&i.result.id) => None,
                    _ => self.map.get(i.result.id),
                };
                let dst = dst.unwrap_or(self.map.slot(index));
                let site = self.site(i.result.span, dst, 0, &[source, index], &[])?;
                self.operation(site, if bytes { 41 } else { 15 });
            }
            self.body.b.ins().jump(failure, &[]);
            self.body.b.switch_to_block(ok);
        }

        Ok(at)
    }

    // The array may have widened to Slots. In that case the child itself
    // may be typed or Slot-backed. Resolve both strides once per index.
    // A row of a packed type has one word per field in either case.
    fn row_data(&mut self, source: ValueId, at: Value, packed: bool) -> (Value, Value) {
        use shiki_rt::layout::{H_DESC, ROWS, STORAGE, TYPED};
        let owner = self.load(source, OWNER, I64);
        let base = self.load(source, PTR, I64);
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        let width = b.ins().uload16(I64, flags, owner, LANE_WIDTH);
        let offset = b.ins().imul(width, at);
        let row = b.ins().iadd(base, offset);
        let boxed = b.ins().icmp_imm_s(IntCC::Equal, width, STRIDE);
        let fallback = b.create_block();
        let join = b.create_block();
        let data = b.append_block_param(join, I64);
        let stride = b.append_block_param(join, I64);
        let eight = b.ins().iconst(I64, 8);
        b.ins()
            .brif(boxed, fallback, &[], join, &[row.into(), eight.into()]);
        b.switch_to_block(fallback);
        let child = b.ins().load(I64, flags, row, OWNER);
        let ptr = b.ins().load(I64, flags, row, PTR);
        if packed {
            b.ins().jump(join, &[ptr.into(), eight.into()]);
            b.switch_to_block(join);
            return (data, eight);
        }
        let desc = b.ins().load(I64, flags, child, H_DESC);
        let kind = b.ins().uload8(I32, flags, desc, STORAGE);
        let diff = b.ins().iadd_imm_s(kind, -i64::from(TYPED));
        let packed = b.ins().icmp_imm_s(
            IntCC::UnsignedLessThanOrEqual,
            diff,
            i64::from(ROWS - TYPED),
        );
        let full = b.ins().iconst(I64, STRIDE);
        let step = b.ins().select(packed, eight, full);
        b.ins().jump(join, &[ptr.into(), step.into()]);
        b.switch_to_block(join);
        (data, stride)
    }

    pub(super) fn tuple_words(&mut self, id: ValueId, source: ValueId, at: Value, n: usize) {
        let (data, stride) = self.row_data(source, at, false);
        let b = &mut self.body.b;
        let words = (0..n)
            .map(|k| {
                let off = b.ins().imul_imm_s(stride, k as i64);
                let addr = b.ins().iadd(data, off);
                b.ins().load(I64, MemFlagsData::new(), addr, 0)
            })
            .collect();
        self.tuple_cache.insert(id, words);
    }

    pub(super) fn tuple_equal(&mut self, args: &[ValueId]) -> Value {
        let b = &mut self.body.b;
        let mut equal = b.ins().iconst(I8, 1);
        for (&x, &y) in self.tuple_cache[&args[0]]
            .iter()
            .zip(&self.tuple_cache[&args[1]])
        {
            let same = b.ins().icmp(IntCC::Equal, x, y);
            equal = b.ins().band(equal, same);
        }
        b.ins().uextend(I64, equal)
    }

    pub(super) fn row_fields(
        &mut self,
        id: ValueId,
        source: ValueId,
        at: Value,
        fields: &[(ValueId, usize)],
    ) {
        let (data, stride) = self.row_data(source, at, self.packed.contains(&id));
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        for &(dst, k) in fields {
            let off = b.ins().imul_imm_s(stride, k as i64);
            let addr = b.ins().iadd(data, off);
            let value = b.ins().load(self.regs[&dst].ty, flags, addr, 0);
            b.def_var(self.regs[&dst].var, value);
        }
    }

    fn indexed(
        &mut self,
        i: &Instruction,
        source: ValueId,
        index: ValueId,
        ty: Type,
        failure: Block,
    ) -> Result<Value, Error> {
        let bytes = matches!(i.op, Op::Intrinsic(Intrinsic::StrByte, _));
        let at = self.checked_index(i, source, index, bytes, failure)?;
        if let Some(&version::Buffer { lane, mut data, .. }) = self.promoted.buffers.get(&source) {
            if self.promoted.reload {
                data = self.load(source, PTR, I64);
            }
            let b = &mut self.body.b;
            let flags = MemFlagsData::trusted();
            let off = b.ins().imul_imm_s(at, lane.width());
            let elem = b.ins().iadd(data, off);
            return Ok(match lane {
                version::Lane::Row(_) => unreachable!("handled by promoted_row"),
                version::Lane::Int | version::Lane::F64 | version::Lane::Tag => {
                    b.ins().load(ty, flags, elem, 0)
                }
                version::Lane::F32 => {
                    let v = b.ins().load(F32, flags, elem, 0);
                    b.ins().fpromote(F64, v)
                }
                version::Lane::Bool => b.ins().uload8(I64, flags, elem, 0),
            });
        }
        // A slice points into the array. Never use owner->fields as its base.
        let data = self.load(source, PTR, I64);
        if bytes {
            let b = &mut self.body.b;
            let elem = b.ins().iadd(data, at);
            return Ok(b.ins().uload8(I64, MemFlagsData::new(), elem, 0));
        }
        // The verified type determines how to interpret a narrow lane.
        // A byte view of Int and a packed Bool both zero-extend. Real lanes
        // may be losslessly compressed. Slot-backed arrays use the word at 0.
        let owner = self.load(source, OWNER, I64);
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        let stride = b.ins().uload16(I64, flags, owner, LANE_WIDTH);
        let off = b.ins().imul(at, stride);
        let elem = b.ins().iadd(data, off);
        let narrow = b.ins().icmp_imm_s(IntCC::UnsignedLessThan, stride, 8);
        let small = b.create_block();
        let wide = b.create_block();
        let join = b.create_block();
        b.append_block_param(join, ty);
        b.ins().brif(narrow, small, &[], wide, &[]);
        b.switch_to_block(small);
        let value = if ty == F64 {
            let lane = b.ins().load(F32, flags, elem, 0);
            b.ins().fpromote(F64, lane)
        } else {
            b.ins().uload8(I64, flags, elem, 0)
        };
        b.ins().jump(join, &[value.into()]);
        b.switch_to_block(wide);
        let value = b.ins().load(ty, flags, elem, 0);
        b.ins().jump(join, &[value.into()]);
        b.switch_to_block(join);
        Ok(b.block_params(join)[0])
    }

    // Commit only a verified move. Shared arrays, immutable byte views,
    // growth, widening and diagnostics all use the ordinary runtime path.
    pub(super) fn dense_update(&mut self, i: &Instruction, step: &abi::Step) -> Option<Block> {
        let (source, index, item) = match i.op {
            Op::Update {
                source,
                index,
                value,
            } => (source, Some(index), value),
            Op::Push(source, value) => (source, None, value),
            _ => return None,
        };
        if !self.regs.contains_key(&item)
            || !self.rc
            || step.args.first() != Some(&Action::Move(source))
        {
            return None;
        }
        let IrTy::Array(element) = &i.result.ty else {
            return None;
        };
        let width = match **element {
            IrTy::Int | IrTy::Char | IrTy::F64 => 8,
            IrTy::Bool => 1,
            _ => return None,
        };
        // A direct function keeps the owner, pointer and length in registers.
        // Only a caller's pin borrows there, see `stage`.
        let pinned = self.heap.as_ref().map(|h| h.pins.contains(&source));
        if pinned == Some(true) {
            return None;
        }
        let len = self.load(source, LEN, I64);
        let at = index.map_or(len, |id| self.read(id));
        let value = self.read(item);
        let data = self.load(source, PTR, I64);
        let owner = self.load(source, OWNER, I64);
        let borrowed = match pinned {
            Some(_) => self.body.number(0),
            None => self.load(source, BORROWED, I32),
        };
        let writable = self.unique_buffer(owner, data, borrowed);
        let b = &mut self.body.b;
        let flags = MemFlagsData::trusted();
        let limit = if index.is_some() {
            len
        } else {
            b.ins().load(I64, flags, owner, CAPACITY)
        };
        let fits = if index.is_some() && self.proofs.in_bounds.contains(&i.result.id) {
            self.elided.0 += 1;
            None
        } else {
            Some(b.ins().icmp(IntCC::UnsignedLessThan, at, limit))
        };
        let stride = b.ins().uload16(I64, flags, owner, LANE_WIDTH);
        let dense = b.ins().icmp_imm_s(IntCC::Equal, stride, width);
        let ok = fits.map_or(writable, |fits| b.ins().band(fits, writable));
        let ok = b.ins().band(ok, dense);
        let fast = b.create_block();
        let slow = b.create_block();
        let join = b.create_block();
        b.ins().brif(ok, fast, &[], slow, &[]);
        b.switch_to_block(fast);
        let off = b.ins().imul_imm_s(at, width);
        let elem = b.ins().iadd(data, off);
        if width == 1 {
            b.ins().istore8(flags, value, elem, 0);
        } else {
            b.ins().store(flags, value, elem, 0);
        }
        // Move the reference. The consumed SSA slot no longer owns anything.
        let size = if index.is_some() {
            len
        } else {
            b.ins().iadd_imm_s(len, 1)
        };
        if let Some(heap) = &self.heap {
            let pass = heap.values[&i.result.id];
            self.forget(source);
            self.bind(i.result.id, pass, &[owner, data, size]);
            self.body.b.ins().jump(join, &[]);
            self.body.b.switch_to_block(slow);
            return Some(join);
        }
        let (src, dst) = (self.address(source), self.address(i.result.id));
        let b = &mut self.body.b;
        let zero = b.ins().iconst(I64, 0);
        let array = b.ins().iconst(I32, 4);
        b.ins().store(flags, zero, src, OWNER);
        if self.map.is_compressed() {
            // A dead result without an owner leaves its word, inner kind and
            // borrow mark behind. Every other writer replaces a whole Slot.
            b.ins().store(flags, zero, dst, 0);
            // BORROWED is only 4-byte aligned.
            b.ins().store(MemFlagsData::new(), zero, dst, BORROWED);
        }
        b.ins().store(flags, array, dst, KIND);
        b.ins().store(flags, owner, dst, OWNER);
        b.ins().store(flags, data, dst, PTR);
        b.ins().store(flags, size, dst, LEN);
        b.ins().jump(join, &[]);
        b.switch_to_block(slow);
        // These spills only dominate the slow path.
        for id in index.into_iter().chain([item]) {
            self.spill(id);
        }
        Some(join)
    }

    pub(super) fn inline(
        &mut self,
        i: &Instruction,
        plan: &abi::Frame,
        failure: Block,
    ) -> Result<Option<Value>, Error> {
        use abi::TrapCode::{DivideByZero, Overflow};
        let d = &i.result;
        let Some(&reg) = self.regs.get(&d.id) else {
            return Ok(None);
        };
        let value = match i.op {
            _ if self.narrow.contains(&d.id) => self.narrowed(i),
            Op::Variant(tag, _) if reg.kind == TAG => self.body.b.ins().iconst(I64, tag.0 as i64),
            Op::Intrinsic(op @ (Intrinsic::ValueEq | Intrinsic::ValueCmp), ref args)
                if args.iter().all(|v| plan.values[v] == Repr::EnumTag) =>
            {
                let (x, y) = (self.read(args[0]), self.read(args[1]));
                let b = &mut self.body.b;
                if op == Intrinsic::ValueEq {
                    let eq = b.ins().icmp(IntCC::Equal, x, y);
                    b.ins().uextend(I64, eq)
                } else {
                    let lt = b.ins().icmp(IntCC::UnsignedLessThan, x, y);
                    let gt = b.ins().icmp(IntCC::UnsignedGreaterThan, x, y);
                    let lt = b.ins().uextend(I64, lt);
                    let gt = b.ins().uextend(I64, gt);
                    b.ins().isub(gt, lt)
                }
            }
            Op::Literal(ref literal) => match *literal {
                Literal::Unit => self.body.b.ins().iconst(I64, 0),
                Literal::Int(n) => self.body.b.ins().iconst(I64, n),
                Literal::Bool(v) => self.body.b.ins().iconst(I64, i64::from(v)),
                Literal::Char(c) => self.body.b.ins().iconst(I64, i64::from(u32::from(c))),
                Literal::F64(bits) => self.body.b.ins().f64const(Ieee64::with_bits(bits)),
            },
            Op::CheckedAdd(x, y) | Op::CheckedSub(x, y) | Op::CheckedMul(x, y)
                if self.proofs.no_overflow.contains(&d.id)
                    || self.promoted.safe.contains(&d.id) =>
            {
                let (x, y) = (self.read(x), self.read(y));
                self.elided.1 += 1;
                let b = &mut self.body.b;
                match i.op {
                    Op::CheckedAdd(..) => b.ins().iadd(x, y),
                    Op::CheckedSub(..) => b.ins().isub(x, y),
                    _ => b.ins().imul(x, y),
                }
            }
            Op::CheckedAdd(x, y) | Op::CheckedSub(x, y) | Op::CheckedMul(x, y) => {
                let (x, y) = (self.read(x), self.read(y));
                let b = &mut self.body.b;
                let (v, bad) = match i.op {
                    Op::CheckedAdd(..) => b.ins().sadd_overflow(x, y),
                    Op::CheckedSub(..) => b.ins().ssub_overflow(x, y),
                    _ => b.ins().smul_overflow(x, y),
                };
                self.guard(bad, Overflow, d.span, failure)?;
                v
            }
            Op::CheckedNeg(x) if self.proofs.no_overflow.contains(&d.id) => {
                let x = self.read(x);
                self.elided.1 += 1;
                self.body.b.ins().ineg(x)
            }
            Op::CheckedNeg(x) => {
                let x = self.read(x);
                let bad = self.body.b.ins().icmp_imm_s(IntCC::Equal, x, i64::MIN);
                self.guard(bad, Overflow, d.span, failure)?;
                self.body.b.ins().ineg(x)
            }
            Op::CheckedDiv(x, y) | Op::CheckedRem(x, y) => {
                let rem = matches!(i.op, Op::CheckedRem(..));
                let x = self.read(x);
                if let Some(&n) = self.integers.get(&y).filter(|&&n| n != 0 && n != -1) {
                    constant_division(&mut self.body.b, x, n, rem)
                } else if self.proofs.no_overflow.contains(&d.id)
                    || self.promoted.safe.contains(&d.id)
                {
                    let y = self.read(y);
                    self.elided.1 += 1;
                    if rem {
                        self.body.b.ins().srem(x, y)
                    } else {
                        self.body.b.ins().sdiv(x, y)
                    }
                } else {
                    let y = self.read(y);
                    let zero = self.body.b.ins().icmp_imm_s(IntCC::Equal, y, 0);
                    self.guard(zero, DivideByZero, d.span, failure)?;
                    // Both operations trap on MIN / -1 (math.c, cases 25 and 26).
                    let b = &mut self.body.b;
                    let min = b.ins().icmp_imm_s(IntCC::Equal, x, i64::MIN);
                    let neg = b.ins().icmp_imm_s(IntCC::Equal, y, -1);
                    let bad = b.ins().band(min, neg);
                    self.guard(bad, Overflow, d.span, failure)?;
                    if rem {
                        self.body.b.ins().srem(x, y)
                    } else {
                        self.body.b.ins().sdiv(x, y)
                    }
                }
            }
            Op::Not(x) => {
                let x = self.read(x);
                let bit = self.body.b.ins().icmp_imm_s(IntCC::Equal, x, 0);
                self.body.b.ins().uextend(I64, bit)
            }
            Op::Compare(c, x, y) => {
                let (x, y) = if self.regs.contains_key(&x) {
                    (self.read(x), self.read(y))
                } else {
                    (self.load(x, 0, F64), self.load(y, 0, F64))
                };
                self.compare(c, x, y)
            }
            Op::Index(x, index) => self.indexed(i, x, index, reg.ty, failure)?,
            Op::Intrinsic(Intrinsic::StrByte, ref args) => {
                self.indexed(i, args[0], args[1], reg.ty, failure)?
            }
            Op::Intrinsic(Intrinsic::IntBitAnd, _) if self.rotations.contains_key(&d.id) => {
                let (input, k) = self.rotations[&d.id];
                let word = self.low(input);
                let b = &mut self.body.b;
                let count = b.ins().iconst(I32, k);
                let rotated = b.ins().rotl(word, count);
                self.extend(d.id, rotated)
            }
            Op::Intrinsic(Intrinsic::EnumOrdinal, ref args) => {
                self.tag(args[0], plan.values[&args[0]])
            }
            Op::Intrinsic(op, ref args) => match masked_word(&i.op, &self.integers) {
                // Sound for every i64: both forms keep the low 32 bits.
                Some(x) => {
                    let word = self.low(x);
                    self.extend(d.id, word)
                }
                None => return Ok(self.intrinsic(op, args)),
            },
            Op::IsVariant(x, k) => {
                let tag = self.tag(x, plan.values[&x]);
                let bit = self.body.b.ins().icmp_imm_s(IntCC::Equal, tag, k.0 as i64);
                self.body.b.ins().uextend(I64, bit)
            }
            Op::Length(x) if matches!(plan.values[&x], Repr::Array | Repr::Slice) => {
                self.sequence_len(x)
            }
            Op::ByteLength(x) => self.load(x, LEN, I64),
            Op::Field(x, k) | Op::Capture(x, k) => {
                use shiki_rt::layout::{H_DESC, ROWS, STORAGE, TYPED};
                let fields = self.load(x, PTR, I64);
                let field = if k.0 == 0 {
                    fields
                } else if self.complex.contains(&x) || self.packed.contains(&x) {
                    self.body.b.ins().iadd_imm_s(fields, 8 * k.0 as i64)
                } else if matches!(i.op, Op::Capture(..)) {
                    self.body.b.ins().iadd_imm_s(fields, STRIDE * k.0 as i64)
                } else {
                    let owner = self.load(x, OWNER, I64);
                    let b = &mut self.body.b;
                    let flags = MemFlagsData::new();
                    let desc = b.ins().load(I64, flags, owner, H_DESC);
                    let storage = b.ins().uload8(I32, flags, desc, STORAGE);
                    let kind = b.ins().iadd_imm_s(storage, -i64::from(TYPED));
                    let typed = b.ins().icmp_imm_s(
                        IntCC::UnsignedLessThanOrEqual,
                        kind,
                        i64::from(ROWS - TYPED),
                    );
                    let packed = b.ins().iadd_imm_s(fields, 8 * k.0 as i64);
                    let slots = b.ins().iadd_imm_s(fields, STRIDE * k.0 as i64);
                    b.ins().select(typed, packed, slots)
                };
                self.body
                    .b
                    .ins()
                    .load(reg.ty, MemFlagsData::new(), field, 0)
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }
}

impl<M: Module> Slots<'_, '_, M> {
    // Decide once, on entry to the clone, whether pairs may run. The bases,
    // the bound and both buffers are invariant there, so an overlapping loop
    // pays only a test of this value on each scalar iteration.
    fn axpy_guard(&mut self, a: &simd::Axpy, promotion: &version::Promotion) -> Value {
        let bound = self.read(a.limit);
        let [(d, dst), (s, src)] = a.slices.map(|(array, base)| {
            let offset = self.read(base);
            (offset, self.axpy_start(promotion.buffers[&array], offset))
        });
        let b = &mut self.body.b;
        // A counter above zero allows a negative base, whose address is no
        // part of the buffer.
        let bases = b.ins().bor(d, s);
        let valid = b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, bases, 0);
        // Compare addresses, which include the offset of a view. A pair loads
        // both lanes before it stores them. This matches sequential execution
        // unless a store reaches a later load, that is src < dst < src + size.
        let size = b.ins().imul_imm_s(bound, 8);
        let send = b.ins().iadd(src, size);
        let behind = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, dst, src);
        let beyond = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, send, dst);
        let apart = b.ins().bor(behind, beyond);
        b.ins().band(valid, apart)
    }

    fn axpy_start(&mut self, buffer: version::Buffer, offset: Value) -> Value {
        let b = &mut self.body.b;
        let bytes = b.ins().imul_imm_s(offset, 8);
        b.ins().iadd(buffer.data, bytes)
    }

    // Run inside the versioned header, after the ownership, layout and
    // checked affine endpoint guards. The pairs end before the latch of their
    // last iteration. `latch` counts that edge and polls if it uses up the
    // shared budget, including the cleanup of a failure.
    pub(super) fn axpy(&mut self, a: &simd::Axpy, budget: Variable, latch: Block) {
        let resume = self.body.b.create_block();
        let pairs = self
            .promoted
            .pairs
            .expect("dispatch evaluates the AXPY guard");
        self.require(pairs, resume);
        let first = self.read(a.index);
        let bound = self.read(a.limit);
        let alpha = self.read(a.alpha);
        let [dst, src] = a.slices.map(|(array, base)| {
            let offset = self.read(base);
            self.axpy_start(self.promoted.buffers[&array], offset)
        });
        let b = &mut self.body.b;
        let pairs = b.create_block();
        let pos = b.append_block_param(pairs, I64);
        let seen = b.append_block_param(pairs, I64X2);
        let remaining = b.use_var(budget);
        let room = b.ins().uextend(I64, remaining);
        let len = b.ins().isub(bound, first);
        let count = b.ins().umin(room, len);
        // Two pairs in each round, so that less of the loop is its own test.
        // The second pair is read after the first is stored, as in one round
        // each.
        let count = b.ins().band_imm_s(count, -4);
        let enough = b.ins().icmp_imm_s(IntCC::NotEqual, count, 0);
        let stop = b.ins().iadd(first, count);
        let scale = b.ins().splat(F64X2, alpha);
        let zero = b.ins().iconst(I64, 0);
        let clean = b.ins().splat(I64X2, zero);
        b.ins()
            .brif(enough, pairs, &[first.into(), clean.into()], resume, &[]);
        b.switch_to_block(pairs);
        self.count(std::mem::offset_of!(Counts, vector_checks_elided), 16);
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        let off = b.ins().imul_imm_s(pos, 8);
        let to = b.ins().iadd(dst, off);
        let from = b.ins().iadd(src, off);
        let results = [0, 16].map(|at| {
            let y = b.ins().load(F64X2, flags, to, at);
            let x = b.ins().load(F64X2, flags, from, at);
            // Separate roundings.
            let product = b.ins().fmul(scale, x);
            let result = if a.subtract {
                b.ins().fsub(y, product)
            } else {
                b.ins().fadd(y, product)
            };
            b.ins().store(flags, result, to, at);
            result
        });
        // One comparison tests both pairs. No later round reads an element
        // that an earlier one stored, so the bits of a NaN can wait for the
        // end of the rounds.
        let nan = b.ins().fcmp(FloatCC::Unordered, results[0], results[1]);
        let seen = b.ins().bor(seen, nan);
        let next = b.ins().iadd_imm_s(pos, 4);
        let more = b.ins().icmp(IntCC::UnsignedLessThan, next, stop);
        let done = b.create_block();
        b.ins()
            .brif(more, pairs, &[next.into(), seen.into()], done, &[]);
        b.switch_to_block(done);
        let any = b.ins().vany_true(seen);
        let canon = b.create_block();
        let pos = b.append_block_param(canon, I64);
        let last = b.create_block();
        b.set_cold_block(canon);
        b.ins().brif(any, canon, &[first.into()], last, &[]);
        b.switch_to_block(canon);
        let off = b.ins().imul_imm_s(pos, 8);
        let to = b.ins().iadd(dst, off);
        let result = b.ins().load(F64X2, flags, to, 0);
        let nan = b.ins().fcmp(FloatCC::Unordered, result, result);
        let mask = b.ins().bitcast(F64X2, flags, nan);
        let bits = b.ins().f64const(Ieee64::NAN);
        let bits = b.ins().splat(F64X2, bits);
        let result = b.ins().bitselect(mask, bits, result);
        b.ins().store(flags, result, to, 0);
        let next = b.ins().iadd_imm_s(pos, 2);
        let more = b.ins().icmp(IntCC::UnsignedLessThan, next, stop);
        b.ins().brif(more, canon, &[next.into()], last, &[]);
        b.switch_to_block(last);
        let used = b.ins().ireduce(I32, count);
        let left = b.ins().isub(remaining, used);
        let left = b.ins().iadd_imm_s(left, 1);
        b.def_var(budget, left);
        let end = b.ins().iadd_imm_s(stop, -1);
        self.define(a.index, end);
        self.body.b.ins().jump(latch, &[]);
        self.body.b.switch_to_block(resume);
    }

    // Vectorize only the products. Reassociation or FMA here would change
    // results. Re-enter the ordinary header for tails and all failed guards.
    pub(super) fn dot(&mut self, d: simd::Dot, failure: Block) -> Result<(), Error> {
        let i = self.read(d.index);
        let acc = self.read(d.acc);
        let limit = self.read(d.limit);
        let lanes = d.arrays.map(|a| {
            (
                self.load(a, LEN, I64),
                self.load(a, OWNER, I64),
                self.load(a, PTR, I64),
            )
        });
        let b = &mut self.body.b;
        let check = b.create_block();
        let pairs = b.create_block();
        let cancel = b.create_block();
        let work = b.create_block();
        let resume = b.create_block();
        let last = b.ins().iadd_imm_s(limit, -1);
        let mut valid = b.ins().icmp_imm_s(IntCC::SignedGreaterThanOrEqual, i, 0);
        let room = b.ins().icmp(IntCC::SignedLessThan, i, last);
        valid = b.ins().band(valid, room);
        for (len, _, _) in lanes {
            let fits = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, limit, len);
            valid = b.ins().band(valid, fits);
        }
        b.ins().brif(valid, check, &[], resume, &[]);
        b.switch_to_block(check);
        let flags = MemFlagsData::new();
        let [x, y] = lanes.map(|(_, owner, _)| {
            let width = b.ins().uload16(I64, flags, owner, LANE_WIDTH);
            b.ins().icmp_imm_s(IntCC::Equal, width, 8)
        });
        let wide = b.ins().band(x, y);
        b.ins()
            .brif(wide, pairs, &[i.into(), acc.into()], resume, &[]);
        let pos = b.append_block_param(pairs, I64);
        let sum = b.append_block_param(pairs, F64);
        b.switch_to_block(pairs);
        let bits = b.ins().band_imm_u(pos, 1022);
        b.ins().brif(bits, work, &[], cancel, &[]);
        b.switch_to_block(cancel);
        let status = self.body.cold_poll()?;
        self.define(d.index, pos);
        self.define(d.acc, sum);
        let b = &mut self.body.b;
        b.ins().brif(status, failure, &[], work, &[]);
        b.switch_to_block(work);
        // Two indexed operands for each of two guarded lanes.
        self.count(std::mem::offset_of!(Counts, vector_checks_elided), 4);
        let b = &mut self.body.b;
        let offset = b.ins().imul_imm_s(pos, 8);
        let [a, bv] = lanes.map(|(_, _, ptr)| {
            let addr = b.ins().iadd(ptr, offset);
            b.ins().load(F64X2, flags, addr, 0)
        });
        let products = b.ins().fmul(a, bv);
        let p = b.ins().extractlane(products, 0);
        let q = b.ins().extractlane(products, 1);
        let first = b.ins().fadd(sum, p);
        let next_sum = b.ins().fadd(first, q);
        let next = b.ins().iadd_imm_s(pos, 2);
        let more = b.ins().icmp(IntCC::SignedLessThan, next, last);
        let done = b.create_block();
        self.define(d.index, next);
        self.define(d.acc, next_sum);
        self.body
            .b
            .ins()
            .brif(more, pairs, &[next.into(), next_sum.into()], done, &[]);
        self.body.b.switch_to_block(done);
        let clean = canonical_nan(&mut self.body.b, next_sum);
        self.define(d.acc, clean);
        self.body.b.ins().jump(resume, &[]);
        self.body.b.switch_to_block(resume);
        Ok(())
    }
}

/// Canonicalize arithmetic NaNs to positive quiet NaN (`0x7ff8_0000_0000_0000`),
/// matching `autodiff::binary`, `eval::numeric`, and the Rust backend on x86_64
/// where `0.0 / 0.0` produces negative quiet NaN (`0xfff8_0000_0000_0000`).
fn canonical_nan(b: &mut FunctionBuilder<'_>, value: Value) -> Value {
    let nan = b.ins().fcmp(FloatCC::Unordered, value, value);
    let canon = b.ins().f64const(Ieee64::with_bits(0x7ff8_0000_0000_0000));
    b.ins().select(nan, canon, value)
}

impl<M: Module> Body<'_, '_, M> {
    pub(super) fn scalar_cell_field(&mut self, owner: Value, slow: Block) -> Value {
        let flags = MemFlagsData::trusted();
        let b = &mut self.b;
        // Even though Cell is !Send, use the runtime lock for task
        // programs while workers exist. Never race a whole-Slot take.
        if let Some(flag) = self.rt.worker_flag {
            let global = self.m.declare_data_in_func(flag, b.func);
            let addr = b.ins().symbol_value(I64, global);
            let started = b.ins().atomic_load(I32, flags, addr);
            let serial = b.create_block();
            b.ins().brif(started, slow, &[], serial, &[]);
            b.switch_to_block(serial);
        }
        let b = &mut self.b;
        // A failed update leaves the field empty. Only the runtime can
        // diagnose a read or restore the entire Slot on a subsequent set.
        let empty = b.ins().load(I32, flags, owner, shiki_rt::layout::H_TAG);
        let ready = b.create_block();
        b.ins().brif(empty, slow, &[], ready, &[]);
        b.switch_to_block(ready);
        b.ins().load(I64, flags, owner, FIELDS)
    }
}
