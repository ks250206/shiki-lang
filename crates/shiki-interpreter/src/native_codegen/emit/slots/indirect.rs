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
    if !projection_only
        || !plan.values.iter().all(|(&v, r)| {
            v == env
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
            && !ir::seq::exit_uses(exit).contains(&env)
            && b.instructions.iter().zip(&bp.steps).all(|(i, step)| {
                step.acquire.is_none()
                    && scalar::inlined(i, plan, regs)
                    && match &i.op {
                        Op::Capture(v, _) | Op::Field(v, _) => *v == env,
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
                self.receiver = Some((id, at));
            } else {
                let reg = self.regs[&id];
                let value = self.body.b.ins().load(reg.ty, flags, at, 0);
                self.define(id, value);
            }
        }
    }

    pub(super) fn indirect_return(&mut self, parent: Value, call: Value, id: ValueId) {
        let at = self.caller_slot(parent, call, 20);
        self.store_scalar(at, id);
    }
}
