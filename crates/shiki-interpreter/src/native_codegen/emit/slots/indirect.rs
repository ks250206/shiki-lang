//! Scalar leaves keep the uniform five-pointer entry (also used by the JIT).
//! The caller pins the dispatch operand through both continuations. Read its
//! fields in place and load the explicit scalars before writing any result.
use super::*;
use shiki_rt::layout::{FIELDS, SLOTS, STRIDE};

pub(super) fn leaf(
    f: &Function,
    plan: &abi::Frame,
    regs: &BTreeMap<ValueId, scalar::Register>,
) -> bool {
    let Some(receiver) = f.blocks.first().and_then(|b| b.params.first()) else {
        return false;
    };
    let env = receiver.id;
    let projection_only = matches!(
        (f.lifted, plan.values[&env]),
        (Some(LiftedKind::Lambda), Repr::Environment) | (None, Repr::BoxedAdt)
    );
    // Explicit heap arguments may be read in place only when they never
    // escape, including through an edge, return, or an unwind handler.
    let pinned = |v: ValueId| {
        f.lifted == Some(LiftedKind::Lambda)
            && f.blocks.len() == 1
            && f.blocks[0].unwind.is_none()
            && f.blocks[0].params.iter().skip(1).any(|d| d.id == v)
            && matches!(plan.values[&v], Repr::BoxedAdt | Repr::Array | Repr::String)
    };
    if !projection_only
        || !plan.values.iter().all(|(&v, r)| {
            v == env
                || pinned(v)
                || matches!(
                    r,
                    Repr::Unit | Repr::Number(Scalar::I64 | Scalar::U8 | Scalar::U32 | Scalar::F64)
                )
        })
    {
        return false;
    }
    f.blocks.iter().zip(&plan.blocks).all(|(b, bp)| {
        let exit = &b.terminator.as_ref().unwrap().kind;
        matches!(exit, Exit::Jump(_) | Exit::Branch { .. } | Exit::Return(_))
            && ir::seq::exit_uses(exit)
                .iter()
                .all(|v| *v != env && !pinned(*v))
            && b.instructions.iter().zip(&bp.steps).all(|(i, step)| {
                step.acquire.is_none()
                    && scalar::inlined(i, plan, regs)
                    && match &i.op {
                        Op::Capture(v, _) => *v == env,
                        Op::Field(v, _) => *v == env || pinned(*v),
                        Op::Length(v) | Op::ByteLength(v) => pinned(*v),
                        Op::Literal(_)
                        | Op::Not(_)
                        | Op::Compare(..)
                        | Op::CheckedAdd(..)
                        | Op::CheckedSub(..)
                        | Op::CheckedMul(..)
                        | Op::CheckedDiv(..)
                        | Op::CheckedRem(..)
                        | Op::CheckedNeg(_)
                        | Op::Intrinsic(..) => ir::seq::operands(&i.op)
                            .iter()
                            .all(|v| regs.contains_key(v)),
                        _ => false,
                    }
            })
    })
}

impl<M: Module> Slots<'_, '_, M> {
    // Site layout is shared with Body::site and checked in memory.c.
    fn caller_slot(&mut self, parent: Value, call: Value, offset: i32) -> Value {
        let b = &mut self.body.b;
        let id = b.ins().uload32(MemFlagsData::new(), call, offset);
        let delta = b.ins().imul_imm_s(id, i64::from(STRIDE));
        let slots = b.ins().iadd_imm_s(parent, i64::from(SLOTS));
        b.ins().iadd(slots, delta)
    }

    pub(super) fn indirect_entry(
        &mut self,
        parent: Value,
        call: Value,
        params: &[ValueId],
        dyn_method: bool,
    ) {
        for (i, &id) in params.iter().enumerate() {
            let mut at = self.caller_slot(parent, call, 28 + 4 * i as i32);
            let flags = MemFlagsData::new();
            if i == 0 {
                if dyn_method {
                    let b = &mut self.body.b;
                    let owner = b.ins().load(I64, flags, at, scalar::OWNER);
                    at = b.ins().load(I64, flags, owner, FIELDS);
                }
                self.pinned_args.insert(id, at);
            } else if !self.regs.contains_key(&id) {
                self.pinned_args.insert(id, at);
            } else {
                let reg = self.regs[&id];
                let value = self.body.b.ins().load(reg.ty, flags, at, 0);
                self.define(id, value);
            }
        }
    }

    // Ordinary closure callers can also transfer ownership. Consume those
    // slots exactly once on either continuation, after the last projection
    // but before a scalar result can overwrite the caller's argument.
    pub(super) fn finish_args(&mut self, call: Value, params: &[ValueId]) {
        for (i, id) in params.iter().enumerate().skip(1).rev() {
            let Some(&at) = self.pinned_args.get(id) else {
                continue;
            };
            let flags = MemFlagsData::new();
            let b = &mut self.body.b;
            let mode = b
                .ins()
                .uload8(I32, flags, call, 28 + (4 * params.len() + i) as i32);
            let moved = b.ins().icmp_imm_s(IntCC::Equal, mode, 1);
            let drop = b.create_block();
            let next = b.create_block();
            b.ins().brif(moved, drop, &[], next, &[]);
            b.switch_to_block(drop);
            let owner = b.ins().load(I64, flags, at, scalar::OWNER);
            let zero = b.ins().iconst(I64, 0);
            let borrowed = b.ins().load(I32, flags, at, scalar::BORROWED);
            let owner = b.ins().select(borrowed, zero, owner);
            b.ins().store(flags, zero, at, scalar::OWNER);
            self.body.helper("shiki_rt_release", &[self.counts, owner]);
            self.body.b.ins().jump(next, &[]);
            self.body.b.switch_to_block(next);
        }
    }

    pub(super) fn indirect_return(&mut self, parent: Value, call: Value, id: ValueId) {
        let at = self.caller_slot(parent, call, 20);
        self.store_scalar(at, id);
    }
}
