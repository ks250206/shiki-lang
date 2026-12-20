//! Hybrid Slots lowering. The verifier gives each ValueId one closed type.
//! Cranelift inserts the required phi parameters (including unwind edges).
use super::*;
use crate::ir::{core::Compare, intrinsic::Intrinsic};
use cranelift_codegen::ir::{condcodes::FloatCC, immediates::Ieee64};
use cranelift_frontend::Variable;

// ABI 3, private slot layout 2. Checked at C compile time in memory.c.
// Native-endian loads and stores, including the bit pattern of a double.
const SLOTS: i64 = 32;
const STRIDE: i64 = 48;
const KIND: i32 = 8;
const BYTE_ARRAY: i64 = 16;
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

impl<M: Module> Slots<'_, '_, M> {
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
                    F64Add => b.ins().fadd(x, y),
                    F64Sub => b.ins().fsub(x, y),
                    F64Mul => b.ins().fmul(x, y),
                    F64Div => b.ins().fdiv(x, y),
                    _ => return None,
                }
            }
        })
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
        let len = self.load(source, LEN, I64);
        let at = self.read(index);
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

        // A slice points into the array. Never use owner->fields as its base.
        let data = self.load(source, PTR, I64);
        if bytes {
            let b = &mut self.body.b;
            let elem = b.ins().iadd(data, at);
            return Ok(b.ins().uload8(I64, MemFlagsData::new(), elem, 0));
        }
        // Both Array[Int] and Slice[Int] may retain a packed byte buffer.
        // Branch before loading: a speculative word read could cross the end.
        let merge = if i.result.ty == ir::IrTy::Int {
            let kind = self.load(source, KIND, I32);
            let b = &mut self.body.b;
            let packed = b.ins().icmp_imm_s(IntCC::Equal, kind, BYTE_ARRAY);
            let byte = b.create_block();
            let wide = b.create_block();
            let join = b.create_block();
            b.append_block_param(join, I64);
            b.ins().brif(packed, byte, &[], wide, &[]);
            b.switch_to_block(byte);
            let addr = b.ins().iadd(data, at);
            let value = b.ins().uload8(I64, MemFlagsData::new(), addr, 0);
            b.ins().jump(join, &[value.into()]);
            b.switch_to_block(wide);
            Some(join)
        } else {
            None
        };
        let b = &mut self.body.b;
        let off = b.ins().imul_imm_s(at, STRIDE);
        let elem = b.ins().iadd(data, off);
        let value = b.ins().load(ty, MemFlagsData::new(), elem, 0);
        if let Some(join) = merge {
            b.ins().jump(join, &[value.into()]);
            b.switch_to_block(join);
            Ok(b.block_params(join)[0])
        } else {
            Ok(value)
        }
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
                let (x, y) = (self.read(x), self.read(y));
                self.compare(c, x, y)
            }
            // Float buffers may use a four- or eight-byte physical stride.
            Op::Index(..) if reg.ty == F64 => return Ok(None),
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
