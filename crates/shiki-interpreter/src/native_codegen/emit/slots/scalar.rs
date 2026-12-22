//! Hybrid Slots lowering. The verifier gives each ValueId one closed type.
//! Cranelift inserts the required phi parameters (including unwind edges).
use super::*;
use crate::ir::{core::Compare, intrinsic::Intrinsic};
use cranelift_codegen::ir::{condcodes::FloatCC, immediates::Ieee64};
use cranelift_frontend::Variable;

// ABI 3, private slot layout 3. Checked at C compile time in memory.c.
// Native-endian loads and stores, including the bit pattern of a double.
const SLOTS: i64 = 32;
const STRIDE: i64 = 48;
const KIND: i32 = 8;
const BORROWED: i32 = 12;
const CAPACITY: i32 = 24;
const FIELDS: i32 = 56;
const LANE_WIDTH: i32 = 64;
const FLOAT32: i64 = 122;
const OWNER: i32 = 24;
const PTR: i32 = 32;
const LEN: i32 = 40;

#[derive(Clone, Copy)]
pub(super) struct Register {
    var: Variable,
    ty: Type,
    kind: i64,
}

pub(super) fn registers(
    b: &mut FunctionBuilder<'_>,
    plan: &abi::Frame,
) -> BTreeMap<ValueId, Register> {
    plan.values
        .iter()
        .filter_map(|(&id, repr)| {
            let (ty, kind) = match repr {
                Repr::Unit => (I64, 0),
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
                    var: b.declare_var(ty),
                    ty,
                    kind,
                },
            ))
        })
        .collect()
}

// Compute the closed subset of functions which can run without a Slot
// frame. Propagate exclusions to callers, retaining recursive SCCs. Dynamic
// methods and closures must always accept the uniform indirect-call ABI.
pub(in crate::native_codegen) fn scalar_calls(funcs: &[Function]) -> Vec<bool> {
    use Intrinsic::*;
    let scalar = |ty: &IrTy| {
        matches!(
            ty,
            IrTy::Unit | IrTy::Int | IrTy::Bool | IrTy::F64 | IrTy::Char
        )
    };
    let mut callers = vec![vec![]; funcs.len()];
    let mut exclude = Vec::new();
    for (n, f) in funcs.iter().enumerate() {
        let mut eligible = f.declaration.is_none()
            && f.lifted.is_none()
            && !f.parallel_leaf()
            && scalar(&f.signature.result)
            && f.signature.effects.operations.is_empty();
        for block in &f.blocks {
            eligible &= block.params.iter().all(|p| scalar(&p.ty))
                && match &block.terminator.as_ref().unwrap().kind {
                    Exit::Jump(_)
                    | Exit::Branch { .. }
                    | Exit::Return(_)
                    | Exit::Resume
                    | Exit::Unreachable => true,
                    Exit::Trap { code, .. } => code == "SHK-R001",
                    _ => false,
                };
            for i in &block.instructions {
                let inline = match &i.op {
                    Op::MakeDyn { methods, .. } => {
                        exclude.extend(methods.iter().map(|id| id.0));
                        false
                    }
                    Op::Call {
                        target: Callee::Direct(id),
                        ..
                    } => {
                        callers[id.0].push(n);
                        true
                    }
                    Op::Literal(_)
                    | Op::Not(_)
                    | Op::Compare(..)
                    | Op::CheckedAdd(..)
                    | Op::CheckedSub(..)
                    | Op::CheckedMul(..)
                    | Op::CheckedDiv(..)
                    | Op::CheckedRem(..)
                    | Op::CheckedNeg(_)
                    | Op::Intrinsic(
                        CharCode | F64Bits | F64FromBits | F64Neg | F64Abs | F64Sqrt | IntToF64
                        | F64ToInt | F64IsNan | IntShl | IntShr | IntBitAnd | IntBitOr | IntBitXor
                        | F64Add | F64Sub | F64Mul | F64Div,
                        _,
                    ) => true,
                    _ => false,
                };
                eligible &= inline && scalar(&i.result.ty);
            }
        }
        if !eligible {
            exclude.push(n);
        }
    }
    let mut fast = vec![true; funcs.len()];
    while let Some(id) = exclude.pop() {
        if std::mem::take(&mut fast[id]) {
            exclude.extend_from_slice(&callers[id]);
        }
    }
    fast
}

impl<M: Module> Slots<'_, '_, M> {
    pub(super) fn scalar_call(
        &mut self,
        id: FuncId,
        args: &[ValueId],
        dst: ValueId,
        failure: Block,
        wrapper: bool,
    ) -> Value {
        let ctx = self.body.ctx;
        let b = &mut self.body.b;
        let slot = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        let out = b.ins().stack_addr(I64, slot, 0);
        let argv = if args.is_empty() {
            let null = b.ins().iconst(I64, 0);
            vec![ctx, null, null, out, self.counts]
        } else {
            let mut argv = vec![ctx, out];
            argv.extend(args.iter().map(|&v| self.read(v)));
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
        self.check(status, failure);
        self.body
            .b
            .ins()
            .stack_load(I64, self.regs[&dst].ty, slot, 0)
    }

    pub(super) fn read(&mut self, id: ValueId) -> Value {
        self.body.b.use_var(self.regs[&id].var)
    }

    pub(super) fn define(&mut self, id: ValueId, value: Value) {
        self.body.b.def_var(self.regs[&id].var, value);
        self.synced.remove(&id);
    }

    fn address(&mut self, id: ValueId) -> Value {
        // Use pointer arithmetic for sparse Core IDs beyond an i32 offset.
        self.body
            .b
            .ins()
            .iadd_imm_s(self.frame, SLOTS + STRIDE * id.0 as i64)
    }

    fn load(&mut self, id: ValueId, offset: i32, ty: Type) -> Value {
        let addr = self.address(id);
        self.body
            .b
            .ins()
            .load(ty, MemFlagsData::new(), addr, offset)
    }

    // Entry arguments, switch projections and successful runtime results
    // arrive in memory. No helper may move a verified scalar (Immediate).
    pub(super) fn reload(&mut self, id: ValueId) {
        if let Some(&reg) = self.regs.get(&id) {
            self.count(std::mem::offset_of!(Counts, reload_count), 1);
            let value = self.load(id, 0, reg.ty);
            self.body.b.def_var(reg.var, value);
            if reg.kind != FLOAT32 {
                self.synced.insert(id);
            }
        }
    }

    // Never assume a spill on one predecessor also happened on another.
    // The frame starts zeroed. Scalar IDs never alias an owned Slot or
    // edge scratch, so neither a release nor an owner write is required.
    pub(super) fn sync(&mut self, ids: &[ValueId]) {
        for &id in ids {
            if let Some(&reg) = self.regs.get(&id)
                && self.synced.insert(id)
            {
                self.store(id, reg);
            }
        }
    }

    fn store(&mut self, id: ValueId, reg: Register) {
        self.count(std::mem::offset_of!(Counts, sync_count), 1);
        let value = self.read(id);
        let addr = self.address(id);
        let kind = self.body.b.ins().iconst(I32, reg.kind);
        self.body.b.ins().store(MemFlagsData::new(), value, addr, 0);
        self.body
            .b
            .ins()
            .store(MemFlagsData::new(), kind, addr, KIND);
    }

    pub(super) fn tag(&mut self, id: ValueId, repr: Repr) -> Value {
        if repr == Repr::NicheOption {
            let owner = self.load(id, OWNER, I64);
            let some = self.body.b.ins().icmp_imm_s(IntCC::NotEqual, owner, 0);
            let one = self.body.b.ins().iconst(I64, 1);
            let zero = self.body.b.ins().iconst(I64, 0);
            self.body.b.ins().select(some, one, zero)
        } else if self.regs.contains_key(&id) {
            self.read(id)
        } else {
            self.load(id, 0, I64)
        }
    }

    fn cold(&mut self, bad: Value) -> Block {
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

    fn intrinsic(&mut self, op: Intrinsic, args: &[ValueId]) -> Option<Value> {
        use Intrinsic::*;
        let (&first, rest) = args.split_first()?;
        if !self.regs.contains_key(&first) {
            return None;
        }
        let x = self.read(first);
        let b = &mut self.body.b;
        Some(match op {
            CharCode => x,
            F64Bits => b.ins().bitcast(I64, MemFlagsData::new(), x),
            F64FromBits => b.ins().bitcast(F64, MemFlagsData::new(), x),
            F64Neg => b.ins().fneg(x),
            F64Abs => b.ins().fabs(x),
            F64Sqrt => b.ins().sqrt(x),
            IntToF64 => b.ins().fcvt_from_sint(F64, x),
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
                    IntBitAnd => b.ins().band(x, y),
                    IntBitOr => b.ins().bor(x, y),
                    IntBitXor => b.ins().bxor(x, y),
                    F64Add | F64Sub | F64Mul | F64Div => {
                        let r = match op {
                            F64Add => b.ins().fadd(x, y),
                            F64Sub => b.ins().fsub(x, y),
                            F64Mul => b.ins().fmul(x, y),
                            F64Div => b.ins().fdiv(x, y),
                            _ => unreachable!(),
                        };
                        canonical_nan(b, r, self.lane.is_some())
                    }
                    _ => return None,
                }
            }
        })
    }

    // Called only on the first taken edge, after the original guard and
    // edge transfers. The same view pointer dominates every specialized load.
    pub(super) fn dispatch(&mut self, l: &version::Loop) -> Value {
        let data = self.load(l.source, PTR, I64);
        let owner = self.load(l.source, OWNER, I64);
        let b = &mut self.body.b;
        let width = b.ins().load(I64, MemFlagsData::new(), owner, LANE_WIDTH);
        for v in &l.versions {
            let hit = b.ins().icmp_imm_s(IntCC::Equal, width, v.lane.width());
            let next = b.create_block();
            b.ins().brif(hit, v.blocks[&l.first], &[], next, &[]);
            b.switch_to_block(next);
        }
        data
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
        let at = self.read(index);
        // Issue #607: the final Core proved 0 <= index < len for this very
        // Index of this sequence. Omit only the comparison and its cold
        // diagnostic edge. Never apply the fact to a StrByte.
        if !bytes
            && matches!(i.op, Op::Index(a, k) if a == source && k == index)
            && self.proofs.in_bounds.contains(&i.result.id)
        {
            self.elided.0 += 1;
        } else {
            let len = self.load(source, LEN, I64);
            let bad = self
                .body
                .b
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, at, len);
            let ok = self.cold(bad);
            // Only the error path needs the index Slot for the formatted diagnostic.
            // Do not mark it synchronized on the success path.
            if !self.synced.contains(&index) {
                self.store(index, self.regs[&index]);
            }
            let site = self
                .body
                .site(i.result.span, i.result.id.0, 0, &[source, index], &[])?;
            self.operation(site, if bytes { 41 } else { 15 });
            self.body.b.ins().jump(failure, &[]);
            self.body.b.switch_to_block(ok);
        }

        if let Some((lane, data)) = self.lane {
            let b = &mut self.body.b;
            let flags = MemFlagsData::new();
            let off = b.ins().imul_imm_s(at, lane.width());
            let elem = b.ins().iadd(data, off);
            return Ok(match lane {
                version::Lane::Int => b.ins().load(I64, flags, elem, 0),
                version::Lane::Bool => b.ins().uload8(I64, flags, elem, 0),
                version::Lane::CompressedF64 => {
                    let x = b.ins().load(F32, flags, elem, 0);
                    b.ins().fpromote(F64, x)
                }
                version::Lane::F64 => b.ins().load(F64, flags, elem, 0),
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
        let stride = b.ins().load(I64, flags, owner, LANE_WIDTH);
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
            IrTy::Int | IrTy::F64 => 8,
            IrTy::Bool => 1,
            _ => return None,
        };
        let src = self.address(source);
        let dst = self.address(i.result.id);
        let len = self.load(source, LEN, I64);
        let at = index.map_or(len, |id| self.read(id));
        let value = self.read(item);
        let data = self.load(source, PTR, I64);
        let owner = self.load(source, OWNER, I64);
        let borrowed = self.load(source, BORROWED, I32);
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        let limit = if index.is_some() {
            len
        } else {
            b.ins().load(I64, flags, owner, CAPACITY)
        };
        let fits = b.ins().icmp(IntCC::UnsignedLessThan, at, limit);
        let owned = b.ins().icmp_imm_s(IntCC::Equal, borrowed, 0);
        let stride = b.ins().load(I64, flags, owner, LANE_WIDTH);
        let dense = b.ins().icmp_imm_s(IntCC::Equal, stride, width);
        let base = b.ins().load(I64, flags, owner, FIELDS);
        let full = b.ins().icmp(IntCC::Equal, data, base);
        // Header.strong is atomic in programs using parallel workers.
        let strong = b.ins().atomic_load(I64, flags, owner);
        let unique = b.ins().icmp_imm_s(IntCC::Equal, strong, 1);
        let ok = b.ins().band(fits, owned);
        let ok = b.ins().band(ok, dense);
        let ok = b.ins().band(ok, full);
        let ok = b.ins().band(ok, unique);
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
        let zero = b.ins().iconst(I64, 0);
        let array = b.ins().iconst(I32, 4);
        let size = if index.is_some() {
            len
        } else {
            b.ins().iadd_imm_s(len, 1)
        };
        b.ins().store(flags, zero, src, OWNER);
        b.ins().store(flags, array, dst, KIND);
        b.ins().store(flags, owner, dst, OWNER);
        b.ins().store(flags, data, dst, PTR);
        b.ins().store(flags, size, dst, LEN);
        b.ins().jump(join, &[]);
        b.switch_to_block(slow);
        // These spills only dominate the slow path.
        for id in index.into_iter().chain([item]) {
            if !self.synced.contains(&id) {
                self.store(id, self.regs[&id]);
            }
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
            Op::Literal(ref literal) => match *literal {
                Literal::Unit => self.body.b.ins().iconst(I64, 0),
                Literal::Int(n) => self.body.b.ins().iconst(I64, n),
                Literal::Bool(v) => self.body.b.ins().iconst(I64, i64::from(v)),
                Literal::Char(c) => self.body.b.ins().iconst(I64, i64::from(u32::from(c))),
                Literal::F64(bits) => self.body.b.ins().f64const(Ieee64::with_bits(bits)),
            },
            // Issue #607: an independently proven loop increment i + 1.
            Op::CheckedAdd(x, y) if self.proofs.no_overflow.contains(&d.id) => {
                let (x, y) = (self.read(x), self.read(y));
                self.elided.1 += 1;
                self.body.b.ins().iadd(x, y)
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
            Op::CheckedNeg(x) => {
                let x = self.read(x);
                let bad = self.body.b.ins().icmp_imm_s(IntCC::Equal, x, i64::MIN);
                self.guard(bad, Overflow, d.span, failure)?;
                self.body.b.ins().ineg(x)
            }
            Op::CheckedDiv(x, y) | Op::CheckedRem(x, y) => {
                let (x, y) = (self.read(x), self.read(y));
                let zero = self.body.b.ins().icmp_imm_s(IntCC::Equal, y, 0);
                self.guard(zero, DivideByZero, d.span, failure)?;
                // Both operations trap on MIN / -1 (math.c, cases 25 and 26).
                let b = &mut self.body.b;
                let min = b.ins().icmp_imm_s(IntCC::Equal, x, i64::MIN);
                let neg = b.ins().icmp_imm_s(IntCC::Equal, y, -1);
                let bad = b.ins().band(min, neg);
                self.guard(bad, Overflow, d.span, failure)?;
                if matches!(i.op, Op::CheckedDiv(..)) {
                    self.body.b.ins().sdiv(x, y)
                } else {
                    self.body.b.ins().srem(x, y)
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
            Op::Intrinsic(op, ref args) => return Ok(self.intrinsic(op, args)),
            Op::IsVariant(x, k) => {
                let tag = self.tag(x, plan.values[&x]);
                let bit = self.body.b.ins().icmp_imm_s(IntCC::Equal, tag, k.0 as i64);
                self.body.b.ins().uextend(I64, bit)
            }
            Op::Length(x) if matches!(plan.values[&x], Repr::Array | Repr::Slice) => {
                self.load(x, LEN, I64)
            }
            Op::ByteLength(x) => self.load(x, LEN, I64),
            Op::Field(x, k) | Op::Capture(x, k) => {
                let fields = self.load(x, PTR, I64);
                let stride = if self.complex.contains(&x) { 8 } else { STRIDE };
                let field = self.body.b.ins().iadd_imm_s(fields, stride * k.0 as i64);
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
    // Vectorize only the products. Reassociation or FMA here would change
    // results. Re-enter the ordinary header for tails and all failed guards.
    pub(super) fn dot(&mut self, d: simd::Dot, failure: Block) -> Result<(), Error> {
        let poll = match self.body.rt.poll {
            Some(id) => id,
            None => *self
                .body
                .rt
                .poll
                .insert(import(self.body.m, "shiki_rt_poll")?),
        };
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
            let width = b.ins().load(I64, flags, owner, LANE_WIDTH);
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
        let status = self.body.status(poll, &[self.body.ctx]);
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
        let clean = canonical_nan(&mut self.body.b, next_sum, false);
        self.define(d.acc, clean);
        self.body.b.ins().jump(resume, &[]);
        self.body.b.switch_to_block(resume);
        Ok(())
    }
}

/// Canonicalize arithmetic NaNs to positive quiet NaN (`0x7ff8_0000_0000_0000`),
/// matching `autodiff::binary`, `eval::numeric`, and the Rust backend on x86_64
/// where `0.0 / 0.0` produces negative quiet NaN (`0xfff8_0000_0000_0000`).
fn canonical_nan(b: &mut FunctionBuilder<'_>, value: Value, specialized: bool) -> Value {
    let nan = b.ins().fcmp(FloatCC::Unordered, value, value);
    let canon = b.ins().f64const(Ieee64::with_bits(0x7ff8_0000_0000_0000));
    if !specialized {
        return b.ins().select(nan, canon, value);
    }
    // Keep arithmetic ahead of the cloned backedge poll. With a select,
    // Cranelift sinks the sum past the call and spills both operands.
    let cold = b.create_block();
    b.set_cold_block(cold);
    let join = b.create_block();
    let result = b.append_block_param(join, F64);
    b.ins().brif(nan, cold, &[], join, &[value.into()]);
    b.switch_to_block(cold);
    b.ins().jump(join, &[canon.into()]);
    b.switch_to_block(join);
    result
}
