//! Runtime calls on the cold side of a hot loop. An ordinary call clobbers
//! about half of the registers, and the allocator then spills live values
//! around the loop even if the call never runs. These local functions save
//! every register they touch, so a check that passes costs only its test.
//! They make the same runtime calls in the same order. Such a function cannot
//! return a value, so the status comes back in a stack slot of the caller.

use super::super::{Error, FuncId, Linkage, Module, Runtime, import};
use super::Body;
use cranelift_codegen::ir::{
    AbiParam, InstBuilder, MemFlagsData, Signature, StackSlotData, StackSlotKind, UserFuncName,
    Value,
    types::{I32, I64, Type},
};
use cranelift_codegen::isa::CallConv;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};

#[derive(Default)]
pub(in crate::native_codegen) struct Stubs {
    poll: Option<FuncId>,
    check: Option<FuncId>,
    enter: Option<FuncId>,
    leave: Option<FuncId>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Poll,
    Check,
    Enter,
    Leave,
}

/// The parameters are the context, the address of the status and `extra`.
fn declare(m: &mut impl Module, name: &str, extra: &[Type]) -> Result<FuncId, Error> {
    let conv = match m.isa().triple().architecture.to_string().as_str() {
        "x86_64" | "aarch64" => CallConv::PreserveAll,
        _ => m.isa().default_call_conv(),
    };
    let mut sig = Signature::new(conv);
    let ptr = m.isa().pointer_type();
    let params = [ptr, ptr].into_iter().chain(extra.iter().copied());
    sig.params.extend(params.map(AbiParam::new));
    Ok(m.declare_function(name, Linkage::Local, &sig)?)
}

impl<M: Module> Body<'_, '_, M> {
    fn stub(&mut self, id: FuncId, extra: &[Value]) -> Value {
        let slot = *self.status_slot.get_or_insert_with(|| {
            let data = StackSlotData::new(StackSlotKind::ExplicitSlot, 4, 2);
            self.b.create_sized_stack_slot(data)
        });
        let stub = self.m.declare_func_in_func(id, self.b.func);
        let out = self.b.ins().stack_addr(self.ptr, slot, 0);
        let args: Vec<_> = [self.ctx, out]
            .into_iter()
            .chain(extra.iter().copied())
            .collect();
        self.b.ins().call(stub, &args);
        self.b.ins().stack_load(self.ptr, I32, slot, 0)
    }

    /// The status of `shiki_rt_poll`. The root of the call stack publishes a
    /// depth limit only if it has neither a cancellation request to watch nor
    /// a deadline, and then a poll has nothing to do.
    pub(super) fn cold_poll(&mut self) -> Result<Value, Error> {
        let id = match self.rt.stubs.poll {
            Some(id) => id,
            None => *self
                .rt
                .stubs
                .poll
                .insert(declare(self.m, "shiki_stub_poll", &[])?),
        };
        let flags = MemFlagsData::new();
        let limit = self
            .b
            .ins()
            .load(I32, flags, self.ctx, shiki_rt::layout::LIMIT_OFFSET);
        let idle = self.b.ins().iconst(I32, 0);
        let [call, done] = [(); 2].map(|()| {
            let block = self.b.create_block();
            self.b.set_cold_block(block);
            block
        });
        let status = self.b.append_block_param(done, I32);
        self.b.ins().brif(limit, done, &[idle.into()], call, &[]);
        self.b.switch_to_block(call);
        let polled = self.stub(id, &[]);
        self.b.ins().jump(done, &[polled.into()]);
        self.b.switch_to_block(done);
        Ok(status)
    }

    /// Enter and leave `callee` from `frame`, both indices of the frame
    /// table. The caller has stored the call site in the context. A nonzero
    /// status means that the entry failed, and nothing is left to leave.
    pub(super) fn cold_check(&mut self, callee: usize, frame: usize) -> Result<Value, Error> {
        let id = match self.rt.stubs.check {
            Some(id) => id,
            None => *self
                .rt
                .stubs
                .check
                .insert(declare(self.m, "shiki_stub_check", &[I64])?),
        };
        let ids = callee as i64 | (frame as i64) << 32;
        let ids = self.b.ins().iconst(I64, ids);
        Ok(self.stub(id, &[ids]))
    }

    /// The status of an entry of `callee`, an index of the frame table.
    pub(super) fn cold_enter(&mut self, callee: usize) -> Result<Value, Error> {
        let id = match self.rt.stubs.enter {
            Some(id) => id,
            None => *self
                .rt
                .stubs
                .enter
                .insert(declare(self.m, "shiki_stub_enter", &[I32])?),
        };
        let callee = self.number(callee);
        Ok(self.stub(id, &[callee]))
    }

    /// Leave the current logical frame and return to `previous`.
    pub(super) fn cold_leave(&mut self, previous: usize) -> Result<(), Error> {
        let id = match self.rt.stubs.leave {
            Some(id) => id,
            None => *self
                .rt
                .stubs
                .leave
                .insert(declare(self.m, "shiki_stub_leave", &[I32])?),
        };
        let previous = self.number(previous);
        self.stub(id, &[previous]);
        Ok(())
    }
}

/// Define the stubs that the functions of this module call.
pub(in crate::native_codegen) fn define<M: Module>(
    m: &mut M,
    rt: &mut Runtime,
) -> Result<(), Error> {
    let mut ctx = m.make_context();
    let mut fb = FunctionBuilderContext::new();
    for (id, kind) in [
        (rt.stubs.poll, Kind::Poll),
        (rt.stubs.check, Kind::Check),
        (rt.stubs.enter, Kind::Enter),
        (rt.stubs.leave, Kind::Leave),
    ] {
        let Some(id) = id else { continue };
        ctx.func.signature = m.declarations().get_function_decl(id).signature.clone();
        ctx.func.name = UserFuncName::user(0, id.as_u32());
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fb);
        let block = b.create_block();
        b.append_block_params_for_function_params(block);
        b.switch_to_block(block);
        let args = b.block_params(block).to_vec();
        let flags = MemFlagsData::trusted();
        if kind == Kind::Check {
            let callee = b.ins().ireduce(I32, args[2]);
            let enter = m.declare_func_in_func(rt.enter, b.func);
            let call = b.ins().call(enter, &[args[0], callee]);
            let status = b.inst_results(call)[0];
            b.ins().store(flags, status, args[1], 0);
            let failed = b.create_block();
            let entered = b.create_block();
            b.ins().brif(status, failed, &[], entered, &[]);
            b.switch_to_block(failed);
            b.ins().return_(&[]);
            b.switch_to_block(entered);
            let frame = b.ins().ushr_imm_u(args[2], 32);
            let frame = b.ins().ireduce(I32, frame);
            let leave = m.declare_func_in_func(rt.leave, b.func);
            b.ins().call(leave, &[args[0], frame]);
        } else if kind == Kind::Enter {
            let enter = m.declare_func_in_func(rt.enter, b.func);
            let call = b.ins().call(enter, &[args[0], args[2]]);
            let status = b.inst_results(call)[0];
            b.ins().store(flags, status, args[1], 0);
        } else if kind == Kind::Leave {
            let leave = m.declare_func_in_func(rt.leave, b.func);
            b.ins().call(leave, &[args[0], args[2]]);
            let status = b.ins().iconst(I32, 0);
            b.ins().store(flags, status, args[1], 0);
        } else {
            let poll = match rt.poll {
                Some(id) => id,
                None => *rt.poll.insert(import(m, "shiki_rt_poll")?),
            };
            let poll = m.declare_func_in_func(poll, b.func);
            let call = b.ins().call(poll, &args[..1]);
            let status = b.inst_results(call)[0];
            b.ins().store(flags, status, args[1], 0);
        }
        b.ins().return_(&[]);
        b.seal_all_blocks();
        b.finalize(m.target_config());
        m.define_function(id, &mut ctx)?;
        m.clear_context(&mut ctx);
    }
    Ok(())
}
