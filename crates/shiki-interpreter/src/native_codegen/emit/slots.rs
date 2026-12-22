//! Internal slot convention for programs requiring aggregate values.
//! Each site describes operands only. CLIF performs calls, selects edges,
//! polls loops and dispatches failures directly to the lexical handler.
use super::*;
use crate::ir::{
    Program, Shape,
    core::{Instruction, LiftedKind},
};
use crate::native_codegen::jit::Counts;
use abi::Action;
use cranelift_module::FuncOrDataId;

mod scalar;
mod version;
pub(in crate::native_codegen) use scalar::scalar_calls;

pub(in crate::native_codegen) fn imports(m: &mut impl Module) -> Result<(), Error> {
    for name in [
        "shiki_rt_effect",
        "shiki_rt_frame",
        "shiki_rt_finish",
        "shiki_rt_word",
        "shiki_rt_value",
        "shiki_rt_edge",
        "shiki_rt_simd",
    ] {
        import(m, name)?;
    }
    Ok(())
}

/// #617, as in memory.c. An edge whose dying owners become reuse tokens, and
/// a value operation with a trailing token word before its descriptor.
const REUSE_EDGE: usize = 1 << 31;
const REUSE: usize = 512;
/// Move the child out of its container (`TAKE_VALUE` in memory.c, #659).
const TAKE: usize = 1024;
/// Release the children of a unique owner and keep its storage in the slot.
const DETACH: usize = 259;

/// `shiki_rt_simd`: no packed result, run the portable kernel body.
const SIMD_FALLBACK: u32 = 0xffff_fff0;

/// Facts certified on the final verified Core of one function (Issue #607).
/// Empty when `SHIKI_OPT_DISABLE` includes `bce`.
#[derive(Default)]
pub(in crate::native_codegen) struct Proofs {
    /// `Index` results whose offset is below the length of the same sequence.
    pub in_bounds: BTreeSet<ValueId>,
    /// `CheckedAdd(i, 1)` loop increments that cannot overflow.
    pub no_overflow: BTreeSet<ValueId>,
}

struct Slots<'a, 'b, M> {
    body: Body<'a, 'b, M>,
    frame: Value,
    counts: Value,
    rc: bool,
    option_repr: bool,
    regs: BTreeMap<ValueId, scalar::Register>,
    synced: BTreeSet<ValueId>,
    complex: BTreeSet<ValueId>,
    proofs: Proofs,
    lane: Option<(version::Lane, Value)>,
    /// Emitted (bounds, overflow) checks actually omitted.
    elided: (usize, usize),
}
impl<M: Module> Body<'_, '_, M> {
    fn helper(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let Some(FuncOrDataId::Func(id)) = self.m.get_name(name) else {
            unreachable!()
        };
        let r = self.m.declare_func_in_func(id, self.b.func);
        let call = self.b.ins().call(r, args);
        self.b.inst_results(call).first().copied()
    }
    fn data(&mut self, bytes: Vec<u8>) -> Result<Value, Error> {
        let (id, buf) = match &mut self.rt.slot_pool {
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
        buf.extend_from_slice(&bytes);
        let g = self.m.declare_data_in_func(*id, self.b.func);
        let base = self.b.ins().symbol_value(self.ptr, g);
        Ok(if offset == 0 {
            base
        } else {
            self.b.ins().iadd_imm_s(base, offset)
        })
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
                for (j, &function) in functions.iter().enumerate() {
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
    fn site(
        &mut self,
        span: Span,
        dst: usize,
        imm: i64,
        ids: &[ValueId],
        extra: &[u8],
    ) -> Result<Value, Error> {
        let mut bytes = imm.to_ne_bytes().to_vec();
        for n in [span.file, span.start, span.end, dst, ids.len()]
            .into_iter()
            .chain(ids.iter().map(|id| id.0))
        {
            bytes.extend(
                u32::try_from(n)
                    .map_err(|_| reject(span, "native slot width"))?
                    .to_ne_bytes(),
            );
        }
        bytes.extend(extra);
        bytes.push(0);
        self.data(bytes)
    }
    fn number(&mut self, n: usize) -> Value {
        self.b.ins().iconst(I32, n as u32 as i64)
    }
}
impl<M: Module> Slots<'_, '_, M> {
    // No added CLIF instructions in a timing build. Even instrumented
    // objects may be invoked with a null pointer (including by the JIT).
    fn count(&mut self, offset: usize, amount: i64) {
        if !self.body.rt.instrument {
            return;
        }
        let b = &mut self.body.b;
        let add = b.create_block();
        let done = b.create_block();
        b.ins().brif(self.counts, add, &[], done, &[]);
        b.switch_to_block(add);
        let flags = MemFlagsData::new();
        let value = b.ins().load(I64, flags, self.counts, offset as i32);
        let next = b.ins().iadd_imm_s(value, amount);
        b.ins().store(flags, next, self.counts, offset as i32);
        b.ins().jump(done, &[]);
        b.switch_to_block(done);
    }

    fn poll(&mut self, failure: Block) -> Result<(), Error> {
        let id = match self.body.rt.poll {
            Some(id) => id,
            None => *self
                .body
                .rt
                .poll
                .insert(import(self.body.m, "shiki_rt_poll")?),
        };
        let code = self.body.status(id, &[self.body.ctx]);
        self.check(code, failure);
        Ok(())
    }
    fn word(&mut self, v: ValueId, method: u32) -> Value {
        let id = self.body.number(v.0);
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
        let poll_fn = match self.body.rt.poll {
            Some(id) => id,
            None => *self
                .body
                .rt
                .poll
                .insert(import(self.body.m, "shiki_rt_poll")?),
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
        let seq_arg = self.body.number(cand.seq_id.0);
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
        let ctx = self.body.ctx;
        let poll_status = self.body.status(poll_fn, &[ctx]);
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
        let poll_fn = match self.body.rt.poll {
            Some(id) => id,
            None => *self
                .body
                .rt
                .poll
                .insert(import(self.body.m, "shiki_rt_poll")?),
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
        let seq_arg = self.body.number(cand.seq_id.0);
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
        let ctx = self.body.ctx;
        let poll_status = self.body.status(poll_fn, &[ctx]);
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
    fn check(&mut self, status: Value, fail: Block) {
        let b = &mut self.body.b;
        let ok = b.create_block();
        b.ins().brif(status, fail, &[], ok, &[]);
        b.switch_to_block(ok);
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
        if src.is_empty() && dead.is_empty() && acquire.is_empty() {
            return Ok(());
        }
        let mut ids = [src, dst, dead].concat();
        let mut payload = payload;
        // The bridge between the two layouts is the flag in the payload
        // count: (slot, fields) pairs and their number end the id list.
        if !acquire.is_empty() {
            payload |= REUSE_EDGE;
            ids.extend(acquire.iter().flat_map(|t| [t.slot, ValueId(t.fields)]));
            ids.push(ValueId(acquire.len()));
        }
        let site = self
            .body
            .site(Span::default(), payload, src.len() as i64, &ids, moves)?;
        self.body.helper("shiki_rt_edge", &[self.frame, site]);
        Ok(())
    }
    fn operation(&mut self, site: Value, op: usize) -> Value {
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
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseText, _) => 117,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseArray, _) => 118,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DensePack, _) => 119,
            Op::Intrinsic(ir::intrinsic::Intrinsic::DenseExchange, _) => 120,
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
            Op::Intrinsic(ir::intrinsic::Intrinsic::F64Fixed, _) => 123,
            Op::Intrinsic(ir::intrinsic::Intrinsic::StrUpper, _) => 49,
            Op::Intrinsic(ir::intrinsic::Intrinsic::StrLower, _) => 50,
            Op::Intrinsic(ir::intrinsic::Intrinsic::ValueNests, _) => 44,
            Op::Intrinsic(ir::intrinsic::Intrinsic::TrapText, _) => 45,
            Op::Intrinsic(ir::intrinsic::Intrinsic::StrBytes, _) => 46,
            Op::Intrinsic(ir::intrinsic::Intrinsic::StrFromBytes, _) => 47,
            Op::Handle(..) => unreachable!("indirect body call"),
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
                let name = adt
                    .item
                    .name
                    .rsplit("::")
                    .next()
                    .unwrap()
                    .rsplit('@')
                    .next()
                    .unwrap();
                if matches!(name, "WgMap" | "WgSet")
                    && names.len() == 1
                    && (adt.item.name.starts_with("std::wasmgc_prelude::")
                        || adt.item.name.starts_with("<prelude>::"))
                {
                    data.push(b'@');
                }
                if adt.item.name == "@Complex" {
                    data.extend(b"@Complex");
                } else if adt.item.name != shiki_syntax::TUPLE {
                    data.extend(name.as_bytes());
                }
                data.push(0);
                for (field, v) in fields {
                    args[field.0] = *v;
                }
                let mut names: Vec<_> = names
                    .iter()
                    .enumerate()
                    .map(|(j, f)| (f.item.name.as_str(), j))
                    .collect();
                names.sort();
                for (name, j) in &names {
                    data.extend(format!("{j}\0{name}\0").as_bytes());
                }
                if matches!(names.first(), Some(("0" | "@inner", _))) {
                    6
                } else {
                    5
                }
            }
            Op::Variant(tag, _) => {
                let IrTy::Adt(id, _) = i.result.ty else {
                    unreachable!()
                };
                let ir::Shape::Enum(cases) = &p.adts[id.0].shape else {
                    unreachable!()
                };
                imm = tag.0 as i64;
                let name = &cases[tag.0].0.name;
                let owner = &p.adts[id.0].item.name;
                if matches!(
                    owner.as_str(),
                    "std::wasmgc_prelude::WgTree" | "<prelude>::WgTree"
                ) {
                    data.extend(b"@tree");
                } else if matches!(
                    owner.as_str(),
                    "std::wasmgc_prelude::WgOr" | "<prelude>::WgOr"
                ) {
                    data.extend(b"@result");
                } else if let [field] = cases[tag.0].1.as_slice()
                    && let IrTy::Adt(payload, _) = field.ty
                    && p.adts[payload.0].item.name
                        == format!("{owner}@{}", shiki_syntax::variant_name(name))
                {
                    // ADR 0120. The generated record already has the variant name.
                    data.extend(b"@record");
                } else if name != shiki_syntax::TUPLE {
                    data.extend(shiki_syntax::variant_name(name).as_bytes());
                }
                if repr == Repr::EnumTag {
                    10
                } else if repr == Repr::NicheOption {
                    // Null-pointer niche: no discriminant word is written.
                    data.clear();
                    33
                } else if repr.is_unboxed_option_or_result()
                    // A float option fits in the private Slot payload. Keep
                    // the normal ownership plan, including for boxed parents.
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
            Op::Perform(k, _) => {
                let name = &p.operations[k.0].item.name;
                if self.body.m.get_name("shiki_rt_perform").is_some()
                    && crate::native_codegen::USER_HOST.contains(&name.as_str())
                {
                    let site = self.body.site(
                        i.result.span,
                        i.result.id.0,
                        i64::from(repr.is_unboxed_option_or_result()),
                        &args,
                        name.as_bytes(),
                    )?;
                    return Ok(self
                        .body
                        .helper("shiki_rt_perform", &[self.body.ctx, self.frame, site])
                        .unwrap());
                }
                if let Some(index) = crate::native_codegen::COMPILER_HOST
                    .iter()
                    .position(|x| x == name)
                {
                    let site = self
                        .body
                        .site(i.result.span, i.result.id.0, 0, &args, &[])?;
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
        // Move flags precede descriptor bytes. Pad for the Dyn method table.
        // Use physical field order (record fields can be reordered).
        let op = if self.rc
            && matches!(op, 4..=9 | 17 | 18 | 21)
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
        // source, a constructor takes the token of the named slot.
        let word = if let Some(slot) = step.consume {
            debug_assert!(matches!(op & 127, 5 | 6));
            Some(slot.0)
        } else {
            step.acquire.map(|t| t.fields)
        };
        let op = if let Some(word) = word {
            let word =
                u32::try_from(word).map_err(|_| reject(i.result.span, "native slot width"))?;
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
        let site = self
            .body
            .site(i.result.span, i.result.id.0, imm, &args, &data)?;
        Ok(self.operation(site, op))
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

fn is_map(p: &Program<Function>, ty: &IrTy) -> bool {
    matches!(ty, IrTy::Adt(id, _) if matches!(p.adts[id.0].item.name.as_str(),
        "<prelude>::WgMap" | "std::wasmgc_prelude::WgMap"))
}

fn prelude_kernel(p: &Program<Function>, callee: &Function, repr: Repr) -> Option<i64> {
    let sig = &callee.signature;
    let (module, name) = sig.item.name.rsplit_once("::")?;
    if !matches!(module, "<prelude>" | "std::wasmgc_prelude") {
        return None;
    }
    let args = sig.params.as_slice();
    if name == "char_offset" {
        return matches!(args, [s, k] if s.ty == IrTy::String && k.ty == IrTy::Int && sig.result == IrTy::Int).then_some(4);
    }
    let root = &args.first()?.ty;
    let get = || match repr {
        Repr::NicheOption => Some(33),
        Repr::InlineOption(_) => Some(32),
        Repr::BoxedAdt => Some(6),
        _ => None,
    };
    if is_map(p, root) {
        // A call would hand the record to a frame of its own, and only the
        // caller's slot shows whether the entry can move out.
        return ((name, args.len()) == ("map_get", 2))
            .then(get)?
            .map(|k| k + THROUGH_MAP);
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
    option_repr: bool,
    proofs: Proofs,
) -> Result<(), Error> {
    let f = &p.functions[n];
    let ptr = m.isa().pointer_type();
    if ptr != I64 {
        return Err(reject(f.signature.item.span, "64-bit slot layout required"));
    }
    let offset = rt.layout.frame_offset;
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    let scalar = rt.scalar_calls[n];
    let incoming = b.block_params(start).to_vec();
    let ctx = incoming[0];
    let null = b.ins().iconst(ptr, 0);
    let (parent, call, result, counts) = if scalar && !f.signature.params.is_empty() {
        let counts = if rt.instrument {
            *incoming.last().unwrap()
        } else {
            null
        };
        (null, null, incoming[1], counts)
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
    let tracking = !rt.adapters.is_empty();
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
    };
    let one = body.number(1);
    let none = body.number(u32::MAX as usize);
    if !wrapper {
        let entered = body.status(body.rt.enter, &[ctx, frame]);
        let bad = body.b.create_block();
        let ok = body.b.create_block();
        body.b.ins().brif(entered, bad, &[], ok, &[]);
        body.b.switch_to_block(bad);
        body.b.ins().return_(&[entered]);
        body.b.switch_to_block(ok);
    }
    // ADR 0281 contract 1 (#587). Each `tail_jump` enters one more logical
    // frame in this physical frame. Remember the depth of the first entry
    // so the common exit can leave every repeated frame, after a return or
    // a trap alike, before leaving its own.
    let tails = f
        .blocks
        .iter()
        .any(|b| matches!(b.terminator.as_ref().unwrap().kind, Exit::TailJump(_)));
    if tails && wrapper {
        return Err(reject(f.signature.item.span, "native tail jump"));
    }
    let entry_depth = tails.then(|| {
        let at = body.rt.layout.depth_offset;
        body.b.ins().load(I32, MemFlagsData::new(), ctx, at)
    });
    let values = plan.values.keys().map(|v| v.0 + 1).max().unwrap_or(1);
    let staging = f.blocks.iter().map(|b| b.params.len()).max().unwrap_or(0);
    // Calls never overlap within a single activation. Reserve one scratch
    // closure before the edge staging area and one scoped evidence record.
    let evidence = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .any(|i| match i.op {
            Op::Handle(..) => true,
            Op::Perform(id, _) => scoped_operation(&p.operations[id.0]),
            _ => false,
        })
        .then(|| {
            let slot = body.b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                32,
                3,
            ));
            body.b.ins().stack_addr(ptr, slot, 0)
        });
    let scratch = ValueId(values);
    let size = values + usize::from(evidence.is_some()) + staging;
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
            .or_else(|| crate::simd::native_kernel(&f.signature.item.name, params.len()))
    };
    let extra = insert || kernel.is_some() || adapter.is_some();
    let ready = body.b.create_block();
    let (local, spec) = if scalar {
        body.b.ins().jump(ready, &[]);
        (null, null)
    } else {
        let spec = body.site(
            f.signature.item.span,
            if extra { size } else { 0 },
            (size + usize::from(extra)) as i64,
            &params,
            &borrows,
        )?;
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
        if !wrapper {
            let leave = body.m.declare_func_in_func(body.rt.leave, body.b.func);
            body.b.ins().call(leave, &[ctx, previous]);
        }
        body.b.ins().return_(&[one]);
        if let Some(code) = kernel {
            body.b.switch_to_block(entry);
            let op = body.number(code as usize);
            let status = body
                .helper("shiki_rt_simd", &[ctx, local, spec, op])
                .unwrap();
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
    let simd_candidates = if matches!(loop_mode, LoopMode::SimdI64x2 | LoopMode::ScalarClif) {
        simd::analyze_and_verify(f, plan).map_err(Error::Plan)?
    } else {
        BTreeMap::new()
    };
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
    let mut regs = scalar::registers(&mut body.b, plan);
    if tracking {
        regs.retain(|id, _| plan.values[id] != Repr::Number(Scalar::F64));
    }
    let mut s = Slots {
        regs,
        synced: BTreeSet::new(),
        complex: f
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
            .collect(),
        body,
        frame: local,
        counts,
        rc: plan.rc_elision,
        option_repr,
        proofs,
        lane: None,
        elided: (0, 0),
    };
    s.body.b.switch_to_block(ready);
    if scalar {
        s.count(std::mem::offset_of!(Counts, frameless_count), 1);
    }
    for (j, &id) in params.iter().enumerate() {
        if scalar {
            s.define(id, incoming[2 + j]);
        } else {
            s.reload(id);
        }
    }
    s.body.b.ins().jump(blocks[0], &[]);
    // The Stage 2 user bridge enables dot products. Reserve those headers
    // before selecting scalar array loops in the same function.
    let mut dots = BTreeMap::new();
    if !tracking && matches!(loop_mode, LoopMode::SimdI64x2 | LoopMode::DotF64x2) {
        for bi in 0..f.blocks.len() {
            if let Some(dot) = simd::dot(f, bi) {
                dots.insert(bi, dot);
            }
        }
    }
    let loops = if !tracking && matches!(loop_mode, LoopMode::SlotBaseline | LoopMode::DotF64x2) {
        version::analyze(f, &mut s.body.b, &s.regs, &dots)
    } else {
        BTreeMap::new()
    };
    // The original header is the non-empty entry guard. Backedges go
    // directly to a per-version header, including the generic fallback.
    let mut clones = Vec::new();
    let mut originals = blocks
        .iter()
        .enumerate()
        .map(|(i, &block)| (i, block, None));
    while let Some((bi, emitted, version)) = originals.next().or_else(|| clones.pop()) {
        let block = &f.blocks[bi];
        s.synced.clear();
        s.body.b.switch_to_block(emitted);
        s.lane = version.map(|(v, ptr): (&version::Loop, Value)| (v.lane, ptr));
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
        let failure = s.body.b.create_block();
        if let Some(op) = adapter {
            use ir::intrinsic::Intrinsic::*;
            let mode = match op {
                AdGrad => 1,
                AdValueAndGrad => 2,
                AdHvp => 3,
                _ => unreachable!(),
            };
            let start = s.body.site(block.span, size, mode, &params, &[])?;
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
        for (inst, step) in block.instructions.iter().zip(&bp.steps) {
            let d = &inst.result;
            if let Some(value) = s.inline(inst, plan, failure)? {
                // Scalar operations consume only immediates and borrowed projections.
                debug_assert!(!step.args.iter().any(|a| matches!(a, Action::Move(_))));
                s.define(d.id, value);
                // An inline scalar read leaves its last-used source in place.
                if let Some(t) = step.acquire {
                    let site = s.body.site(d.span, 0, t.fields as i64, &[t.slot], &[])?;
                    s.operation(site, DETACH);
                }
                continue;
            }
            let effect = match inst.op {
                Op::Handle(id, ..) => Some((id, false)),
                Op::Perform(id, _) if scoped_operation(&p.operations[id.0]) => Some((id, true)),
                _ => None,
            };
            if effect.is_some() || matches!(inst.op, Op::Call { .. }) {
                if !wrapper {
                    let caller = s.body.number(out.frames.len());
                    out.frames.push(Frame {
                        function: ir::FnId(n),
                        name: out.frames[n].name.clone(),
                        span: d.span,
                    });
                    s.body
                        .b
                        .ins()
                        .store(MemFlagsData::new(), caller, ctx, offset);
                }
                if let Op::Call {
                    target: Callee::Direct(id),
                    args,
                    ..
                } = &inst.op
                    && s.body.rt.scalar_calls[id.0]
                {
                    let value = s.scalar_call(out.functions[id.0], args, d.id, failure, wrapper);
                    s.define(d.id, value);
                    continue;
                }
            }
            debug_assert!(!scalar, "frameless operation needs a slot");
            let mut args = ir::seq::operands(&inst.op);
            let update = s.dense_update(inst, step);
            if update.is_none() {
                s.sync(&args);
            }
            let mut scope = None;
            let target = if let Some((id, perform)) = effect {
                let record = evidence.unwrap();
                let message = format!("unhandled operation {}", p.operations[id.0].item.name);
                let site =
                    s.body
                        .site(d.span, scratch.0, id.0 as i64, &args, message.as_bytes())?;
                let action = s.body.number(usize::from(perform));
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
                // Evidence calls pin the operands in the caller. The callee
                // retains its own arguments, including the borrowed closure.
                let moves: Vec<u8> = if scope.is_some() {
                    vec![0; args.len()]
                } else {
                    args.iter()
                        .map(|v| {
                            if plan.values[v].mode(false) != abi::PassMode::Own {
                                return 0;
                            }
                            match actions.next() {
                                Some(Action::Move(w)) if w == v => 1,
                                Some(Action::Borrow(w)) if w == v => 2,
                                Some(Action::Retain(w)) if w == v => 0,
                                _ => unreachable!("verified call transfer"),
                            }
                        })
                        .collect()
                };
                let kernel = match target {
                    Callee::Direct(id) => prelude_kernel(p, &p.functions[id.0], plan.values[&d.id]),
                    _ => None,
                };
                let spec = s.body.site(
                    d.span,
                    d.id.0,
                    kernel.unwrap_or(if matches!(target, Callee::Dyn { .. }) {
                        2
                    } else {
                        0
                    }),
                    &args,
                    &moves,
                )?;
                let argv = [ctx, local, spec, result, counts];
                let code = match target {
                    Callee::Direct(_) if kernel.is_some() => {
                        s.operation(spec, if step.take { 124 | TAKE } else { 124 })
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
                    Callee::Direct(id) => s.body.status(out.functions[id.0], &argv),
                    _ => {
                        let index = match target {
                            Callee::Dyn { method, .. } => {
                                let slot = p.functions[method.0].declaration.unwrap().1 as u32;
                                s.word(args[0], slot)
                            }
                            _ => s.tag(args[0], Repr::Closure),
                        };
                        let table = s.body.function_table(&out.functions)?;
                        let b = &mut s.body.b;
                        let signature = b.func.signature.clone();
                        let sig = b.func.import_signature(signature);
                        let mut callee = b.ins().iconst(ptr, 0);
                        for (j, &id) in out.functions.iter().enumerate() {
                            let candidate = &p.functions[j];
                            if s.body.rt.scalar_calls[j]
                                || candidate.declaration.is_some()
                                || candidate.lifted.is_some()
                                    != matches!(target, Callee::Closure(_))
                                || candidate.signature.params.len() != args.len()
                            {
                                continue;
                            }
                            let address = if let Some(base) = table {
                                b.ins().iadd_imm_s(base, (j * 8) as i64)
                            } else {
                                let r = s.body.m.declare_func_in_func(id, b.func);
                                b.ins().func_addr(ptr, r)
                            };
                            let hit = b.ins().icmp_imm_s(IntCC::Equal, index, j as i64);
                            callee = b.ins().select(hit, address, callee);
                        }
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
                        if table.is_some() {
                            callee = b.ins().load(ptr, MemFlagsData::new(), callee, 0);
                        }
                        let call = b.ins().call_indirect(sig, callee, &argv);
                        b.inst_results(call)[0]
                    }
                };
                if let Some((site, record)) = scope {
                    let restore = s.body.number(2);
                    s.body
                        .helper("shiki_rt_effect", &[ctx, local, site, record, restore]);
                }
                if !wrapper {
                    s.body
                        .b
                        .ins()
                        .store(MemFlagsData::new(), frame, ctx, offset);
                }
                code
            } else {
                s.value(p, inst, step, plan.values[&d.id], args)?
            };
            s.check(code, failure);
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
                continue;
            }
            let moved: Vec<_> = step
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
            s.transfer(&[], &[], 0, &moved, &[], &[])?;
            if let Some(join) = update {
                s.body.b.ins().jump(join, &[]);
                s.body.b.switch_to_block(join);
            }
        }
        let t = block.terminator.as_ref().unwrap();
        let dead = |target: ir::BlockId| {
            let live = &plan.blocks[target.0].inputs;
            let held = &plan.blocks[target.0].tokens;
            bp.inputs
                .iter()
                .copied()
                .chain(block.instructions.iter().map(|i| i.result.id))
                .filter(|v| plan.values[v].mode(false) == abi::PassMode::Own && !live.contains(v))
                .filter(|v| held.iter().all(|t| t.slot != *v))
                .collect::<Vec<_>>()
        };
        // A token slot that this block did not define or receive as an input
        // is not among its dead owners.
        let abandoned = |target: ir::BlockId, slots: &[ValueId]| {
            let mut dead = dead(target);
            let new: Vec<_> = slots
                .iter()
                .copied()
                .filter(|v| !dead.contains(v))
                .collect();
            dead.extend(new);
            dead
        };
        let mut edges = vec![];
        match &t.kind {
            Exit::Return(v) if scalar => {
                let value = s.read(*v);
                s.body.b.ins().store(MemFlagsData::new(), value, result, 0);
                let zero = s.body.number(0);
                s.body
                    .b
                    .ins()
                    .jump(exit, &[zero.into(), none.into(), none.into()]);
            }
            Exit::Return(v) => {
                s.sync(&[*v]);
                let zero = s.body.number(0);
                let id = s.body.number(v.0);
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
                let comparison = f.blocks.iter().find_map(|pred| {
                    let Exit::Branch {
                        condition, else_, ..
                    } = &pred.terminator.as_ref()?.kind
                    else {
                        return None;
                    };
                    if else_.target.0 != bi || code != EXPLICIT_TRAP {
                        return None;
                    }
                    pred.instructions.iter().find_map(|i| match i.op {
                        Op::Compare(k, x, y)
                            if i.result.id == *condition && i.result.span == t.span =>
                        {
                            Some((k, x, y))
                        }
                        _ => None,
                    })
                });
                if let Some((k, x, y)) = comparison {
                    s.sync(&[x, y]);
                    let site = s.body.site(t.span, 0, k as i64, &[x, y], &[])?;
                    s.operation(site, 31);
                } else {
                    let site = s.body.site(
                        t.span,
                        0,
                        match code.as_str() {
                            "SHK-R001" => abi::TrapCode::Overflow,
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
                let end = s.body.site(block.span, size, 0, &[root], &[])?;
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
                let cond = s.read(*condition);
                let a = s.body.b.create_block();
                let b = s.body.b.create_block();
                edges.extend([(a, then_, None), (b, else_, None)]);
                s.body.b.ins().brif(cond, a, &[], b, &[]);
            }
            Exit::Switch {
                value,
                cases,
                default,
            } => {
                if trees.contains(value) {
                    // Match payloads are projected by shiki_rt_edge, which
                    // cannot trap. Prepare the sorted index before branching.
                    let site = s.body.site(t.span, 0, 0, &[*value], &[])?;
                    let status = s.operation(site, 125);
                    s.check(status, failure);
                }
                let tag = s.tag(*value, plan.values[value]);
                for case in cases {
                    let yes = s.body.b.create_block();
                    let no = s.body.b.create_block();
                    edges.push((yes, &case.edge, Some(*value)));
                    let test = s
                        .body
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, case.variant.0 as i64);
                    s.body.b.ins().brif(test, yes, &[], no, &[]);
                    s.body.b.switch_to_block(no);
                }
                if let Some(e) = default {
                    let dest = s.body.b.create_block();
                    edges.push((dest, e, None));
                    s.body.b.ins().jump(dest, &[]);
                } else {
                    s.body.b.ins().jump(failure, &[]);
                }
            }
        }
        for ((start, e, selector), transfer) in edges.into_iter().zip(&bp.exits) {
            s.body.b.switch_to_block(start);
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
                let code = s.body.status(s.body.rt.enter, &[ctx, frame]);
                s.check(code, failure);
            } else if e.target.0 <= bi {
                s.poll(failure)?;
            }
            // Keep the entire switch projection prefix in field order for
            // project(v, i). Remaining scalar arguments use SSA parallel copies.
            let params = &f.blocks[e.target.0].params;
            let payload = params.len() - e.args.len();
            let mut src = vec![selector.unwrap_or(ValueId(0)); payload];
            let mut dst: Vec<_> = params[..payload].iter().map(|p| p.id).collect();
            let mut moves = vec![0; payload];
            let mut copies = Vec::new();
            for (&v, param) in e.args.iter().zip(&params[payload..]) {
                if s.regs.contains_key(&param.id) {
                    copies.push((param.id, s.read(v)));
                } else {
                    src.push(v);
                    dst.push(param.id);
                    moves.push(u8::from(transfer.args.contains(&Action::Move(v))));
                }
            }
            s.transfer(
                &src,
                &dst,
                payload,
                &abandoned(e.target, &transfer.abandon),
                &moves,
                &transfer.acquire,
            )?;
            for &id in &dst[..payload] {
                s.reload(id);
            }
            for (id, value) in copies {
                s.define(id, value);
            }
            let target = e.target.0;
            let dest = if let Some((v, _)) = version {
                v.blocks.get(&target).copied().unwrap_or(blocks[target])
            } else if let Some(l) = loops.get(&target).filter(|l| l.latch == bi) {
                l.generic
            } else {
                if let Some(l) = loops
                    .get(&bi)
                    .filter(|l| emitted == blocks[bi] && target == l.first)
                {
                    let ptr = s.dispatch(l);
                    clones.push((bi, l.generic, None));
                    clones.extend(l.blocks.iter().map(|(&i, &dest)| (i, dest, Some((l, ptr)))));
                }
                blocks[target]
            };
            s.body.b.ins().jump(dest, &[]);
        }
        s.body.b.switch_to_block(failure);
        let unwind_handler = block.unwind.or_else(|| {
            simd_candidates
                .get(&bi)
                .and_then(|c| f.blocks[c.first_body].unwind)
        });
        if let Some(h) = unwind_handler {
            s.transfer(&[], &[], 0, &abandoned(h, &bp.abandon), &[], &[])?;
            s.body.b.ins().jump(blocks[h.0], &[]);
        } else {
            s.body
                .b
                .ins()
                .jump(exit, &[one.into(), none.into(), none.into()]);
        }
    }
    out.elided_bounds_checks += s.elided.0;
    out.elided_overflow_checks += s.elided.1;
    let mut body = s.body;
    body.b.switch_to_block(exit);
    if let Some(depth) = entry_depth {
        // Leave the frames entered by tail edges, innermost first. The JIT
        // runtime pops its caller list on each leave, so do not store the
        // depth directly.
        let test = body.b.create_block();
        let pop = body.b.create_block();
        let done = body.b.create_block();
        body.b.ins().jump(test, &[]);
        body.b.switch_to_block(test);
        let at = body.rt.layout.depth_offset;
        let current = body.b.ins().load(I32, MemFlagsData::new(), ctx, at);
        let extra = body
            .b
            .ins()
            .icmp(IntCC::UnsignedGreaterThan, current, depth);
        body.b.ins().brif(extra, pop, &[], done, &[]);
        body.b.switch_to_block(pop);
        let leave = body.m.declare_func_in_func(body.rt.leave, body.b.func);
        body.b.ins().call(leave, &[ctx, frame]);
        body.b.ins().jump(test, &[]);
        body.b.switch_to_block(done);
    }
    if !scalar {
        body.helper(
            "shiki_rt_finish",
            &[local, parent, call, result, ret, move_ret],
        );
    }
    if !wrapper {
        let leave = body.m.declare_func_in_func(body.rt.leave, body.b.func);
        body.b.ins().call(leave, &[ctx, previous]);
    }
    body.b.ins().return_(&[status]);
    body.b.seal_all_blocks();
    body.b.finalize(body.m.target_config());
    Ok(())
}
