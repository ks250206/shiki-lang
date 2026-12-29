use super::*;
use crate::ir::{
    Literal, ValueId,
    core::{Edge, Function},
};
use cranelift_codegen::ir::{
    Block, BlockArg, InstBuilder, MemFlagsData, StackSlot, StackSlotData, StackSlotKind, Value,
    condcodes::IntCC,
};
use cranelift_module::DataDescription;
use std::collections::BTreeSet;

pub(super) struct RuntimeLayout {
    depth_offset: i32,
    frame_offset: i32,
    trap: abi::Layout,
}

impl RuntimeLayout {
    pub(super) fn new(width: PointerWidth) -> Self {
        use Scalar::{Ptr, U32};
        let context = width.layout(&[U32, Ptr, U32]);
        Self {
            depth_offset: context.offsets[0] as i32,
            frame_offset: context.offsets[2] as i32,
            trap: width.layout(&[U32, U32, U32, U32, Ptr, Ptr, U32]),
        }
    }
}

#[test]
fn host_runtime_layout() {
    use abi::{RtContext, Trap};
    use std::mem::{offset_of, size_of};
    let layout = RuntimeLayout::new(PointerWidth::host());
    assert_eq!(layout.depth_offset as usize, offset_of!(RtContext, depth));
    assert_eq!(layout.frame_offset as usize, offset_of!(RtContext, frame));
    assert_eq!(layout.trap.size as usize, size_of::<Trap>());
    assert_eq!(layout.trap.offsets[4] as usize, offset_of!(Trap, message));
    assert_eq!(layout.trap.offsets[5] as usize, offset_of!(Trap, len));
    assert_eq!(layout.trap.offsets[6] as usize, offset_of!(Trap, frame));
}

fn ty(t: &IrTy) -> Option<Type> {
    match t {
        IrTy::Int => Some(I64),
        IrTy::Bool => Some(I8),
        IrTy::Unit => None,
        _ => unreachable!(),
    }
}

// A dominating instruction can reside in a higher numbered block.
fn order(f: &Function) -> Vec<usize> {
    let mut seen = vec![false; f.blocks.len()];
    let mut work = vec![0];
    let mut result = vec![];
    while let Some(i) = work.pop() {
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        result.push(i);
        match &f.blocks[i].terminator.as_ref().unwrap().kind {
            Exit::Jump(e) => work.push(e.target.0),
            Exit::Branch { then_, else_, .. } => work.extend([else_.target.0, then_.target.0]),
            _ => (),
        }
    }
    result
}

struct Body<'a, 'b, M> {
    m: &'a mut M,
    b: FunctionBuilder<'b>,
    ctx: Value,
    exit: Block,
    ptr: Type,
    rt: &'a mut Runtime,
    frame: Value,
    /// The status of a stub, see [`stubs`].
    status_slot: Option<StackSlot>,
}
impl<M: Module> Body<'_, '_, M> {
    fn status(&mut self, id: FuncId, args: &[Value]) -> Value {
        let r = self.m.declare_func_in_func(id, self.b.func);
        let call = self.b.ins().call(r, args);
        self.b.inst_results(call)[0]
    }
    fn guard(&mut self, bad: Value, code: abi::TrapCode, span: Span) -> Result<(), Error> {
        let msg = match code {
            abi::TrapCode::Overflow => "integer overflow",
            abi::TrapCode::DivideByZero => "division by zero",
            _ => unreachable!(),
        };
        let fail = self.b.create_block();
        let ok = self.b.create_block();
        self.b.ins().brif(bad, fail, &[], ok, &[]);
        self.b.switch_to_block(fail);
        self.trap(code, msg, span)?;
        self.b.switch_to_block(ok);
        Ok(())
    }
    /// Report a trap from the current block, which this terminates.
    fn trap(&mut self, code: abi::TrapCode, msg: &str, span: Span) -> Result<(), Error> {
        let data = match self.rt.messages.get(msg) {
            Some(id) => *id,
            None => {
                let id = self.m.declare_anonymous_data(false, false)?;
                let mut desc = DataDescription::new();
                desc.define(msg.as_bytes().into());
                self.m.define_data(id, &desc)?;
                self.rt.messages.insert(msg.to_owned(), id);
                id
            }
        };
        let global = self.m.declare_data_in_func(data, self.b.func);
        let b = &mut self.b;
        // repr(C) Trap: four u32s, message pointer, usize length, u32 frame.
        let trap = &self.rt.layout.trap;
        let slot = b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            trap.size as u32,
            self.ptr.bytes().ilog2() as u8,
        ));
        for (i, v) in [
            code as u32,
            span.file as u32,
            span.start as u32,
            span.end as u32,
        ]
        .into_iter()
        .enumerate()
        {
            let word = b.ins().iconst(I32, i64::from(v));
            b.ins()
                .stack_store(self.ptr, word, slot, trap.offsets[i] as i32);
        }
        let addr = b.ins().symbol_value(self.ptr, global);
        let len = b.ins().iconst(self.ptr, msg.len() as i64);
        b.ins()
            .stack_store(self.ptr, addr, slot, trap.offsets[4] as i32);
        b.ins()
            .stack_store(self.ptr, len, slot, trap.offsets[5] as i32);
        b.ins()
            .stack_store(self.ptr, self.frame, slot, trap.offsets[6] as i32);
        let record = b.ins().stack_addr(self.ptr, slot, 0);
        let status = self.status(self.rt.trap, &[self.ctx, record]);
        // Even a faulty callback must not signal success with an unwritten out slot.
        let zero = self.b.ins().icmp_imm_s(IntCC::Equal, status, 0);
        let one = self.b.ins().iconst(I32, 1);
        let status = self.b.ins().select(zero, one, status);
        self.b.ins().jump(self.exit, &[status.into()]);
        Ok(())
    }
    /// Before an edge that can close a cycle: ask the runtime whether to
    /// stop (ADR 0274), so a loop never spins past a test timeout.
    fn poll(&mut self) -> Result<(), Error> {
        let id = match self.rt.poll {
            Some(id) => id,
            None => *self.rt.poll.insert(import(self.m, "shiki_rt_poll")?),
        };
        let status = self.status(id, &[self.ctx]);
        let ok = self.b.create_block();
        self.b
            .ins()
            .brif(status, self.exit, &[status.into()], ok, &[]);
        self.b.switch_to_block(ok);
        Ok(())
    }
    fn call(
        &mut self,
        id: FuncId,
        args: impl Iterator<Item = Value>,
        result: &IrTy,
        site: usize,
        offset: i32,
    ) -> Option<Value> {
        let b = &mut self.b;
        let mut params = vec![self.ctx];
        for v in args {
            params.push(if b.func.dfg.value_type(v) == I8 {
                b.ins().uextend(I32, v)
            } else {
                v
            });
        }
        let output = ty(result).map(|t| {
            let slot = b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                t.bytes(),
                t.bytes().ilog2() as u8,
            ));
            params.push(b.ins().stack_addr(self.ptr, slot, 0));
            (t, slot)
        });
        let caller = b.ins().iconst(I32, site as i64);
        b.ins().store(MemFlagsData::new(), caller, self.ctx, offset);
        let status = self.status(id, &params);
        let b = &mut self.b;
        let ok = b.create_block();
        b.ins().brif(status, self.exit, &[status.into()], ok, &[]);
        b.switch_to_block(ok);
        b.ins()
            .store(MemFlagsData::new(), self.frame, self.ctx, offset);
        output.map(|(t, slot)| b.ins().stack_load(self.ptr, t, slot, 0))
    }
}

pub(super) fn translate<M: Module>(
    m: &mut M,
    mut b: FunctionBuilder<'_>,
    rt: &mut Runtime,
    out: &mut Generated,
    n: usize,
    f: &Function,
) -> Result<(), Error> {
    let ptr = m.isa().pointer_type();
    let offset = rt.layout.frame_offset;
    let units = f
        .blocks
        .iter()
        .flat_map(|block| {
            block
                .params
                .iter()
                .chain(block.instructions.iter().map(|i| &i.result))
        })
        .filter(|d| d.ty == IrTy::Unit)
        .map(|d| d.id)
        .collect::<BTreeSet<_>>();
    let prologue = b.create_block();
    b.append_block_params_for_function_params(prologue);
    b.switch_to_block(prologue);
    let params = b.block_params(prologue).to_vec();
    let ctx = params[0];
    let previous = b.ins().load(I32, MemFlagsData::new(), ctx, offset);
    let frame = b.ins().iconst(I32, n as i64);
    let exit = b.create_block();
    let status = b.append_block_param(exit, I32);
    let mut values = BTreeMap::<ValueId, Value>::new();
    let blocks = f
        .blocks
        .iter()
        .map(|block| {
            let dest = b.create_block();
            for p in &block.params {
                if let Some(t) = ty(&p.ty) {
                    values.insert(p.id, b.append_block_param(dest, t));
                }
            }
            dest
        })
        .collect::<Vec<_>>();
    let entry = f.blocks[0]
        .params
        .iter()
        .filter_map(|p| ty(&p.ty))
        .zip(&params[1..])
        .map(|(t, &v)| BlockArg::Value(if t == I8 { b.ins().ireduce(I8, v) } else { v }))
        .collect::<Vec<_>>();
    let failed = b.create_block();
    let mut body = Body {
        m,
        b,
        ctx,
        exit,
        ptr,
        rt,
        frame,
        status_slot: None,
    };
    let entered = body.status(body.rt.enter, &[ctx, frame]);
    body.b.ins().brif(entered, failed, &[], blocks[0], &entry);
    body.b.switch_to_block(failed);
    body.b.ins().return_(&[entered]);
    for i in order(f) {
        body.b.switch_to_block(blocks[i]);
        let block = &f.blocks[i];
        for inst in &block.instructions {
            let d = &inst.result;
            let b = &mut body.b;
            let v = match &inst.op {
                Op::Literal(Literal::Unit) => continue,
                Op::Literal(Literal::Bool(x)) => b.ins().iconst(I8, i64::from(*x)),
                Op::Literal(Literal::Int(x)) => b.ins().iconst(I64, *x),
                Op::CheckedAdd(x, y) => {
                    let (v, bad) = b.ins().sadd_overflow(values[x], values[y]);
                    body.guard(bad, abi::TrapCode::Overflow, d.span)?;
                    v
                }
                Op::CheckedDiv(x, y) => {
                    let (x, y) = (values[x], values[y]);
                    let zero = b.ins().icmp_imm_s(IntCC::Equal, y, 0);
                    body.guard(zero, abi::TrapCode::DivideByZero, d.span)?;
                    let min = body.b.ins().icmp_imm_s(IntCC::Equal, x, i64::MIN);
                    let neg = body.b.ins().icmp_imm_s(IntCC::Equal, y, -1);
                    let bad = body.b.ins().band(min, neg);
                    body.guard(bad, abi::TrapCode::Overflow, d.span)?;
                    body.b.ins().sdiv(x, y)
                }
                Op::Call {
                    target: Callee::Direct(id),
                    args,
                    ..
                } => {
                    let site = out.frames.len();
                    out.frames.push(Frame {
                        function: ir::FnId(n),
                        name: out.frames[n].name.clone(),
                        span: d.span,
                    });
                    let Some(v) = body.call(
                        out.functions[id.0],
                        args.iter()
                            .filter(|a| !units.contains(a))
                            .map(|a| values[a]),
                        &d.ty,
                        site,
                        offset,
                    ) else {
                        continue;
                    };
                    v
                }
                _ => unreachable!(),
            };
            values.insert(d.id, v);
        }
        let edge = |e: &Edge| {
            e.args
                .iter()
                .filter(|a| !units.contains(a))
                .map(|a| BlockArg::Value(values[a]))
                .collect::<Vec<_>>()
        };
        let terminator = block.terminator.as_ref().unwrap();
        // Every cycle has an edge to a block numbered no higher than its source.
        let closes = |e: &Edge| e.target.0 <= i;
        match &terminator.kind {
            Exit::Jump(e) if closes(e) => body.poll()?,
            Exit::Branch { then_, else_, .. } if closes(then_) || closes(else_) => body.poll()?,
            Exit::Trap { message, .. } => {
                body.trap(abi::TrapCode::Explicit, message, terminator.span)?;
                continue;
            }
            _ => (),
        }
        let b = &mut body.b;
        match &terminator.kind {
            Exit::Return(v) => {
                if f.signature.result != IrTy::Unit {
                    b.ins()
                        .store(MemFlagsData::new(), values[v], *params.last().unwrap(), 0);
                }
                let ok = b.ins().iconst(I32, 0);
                b.ins().jump(exit, &[ok.into()]);
            }
            Exit::Jump(e) => {
                b.ins().jump(blocks[e.target.0], &edge(e));
            }
            Exit::Branch {
                condition,
                then_,
                else_,
            } => {
                b.ins().brif(
                    values[condition],
                    blocks[then_.target.0],
                    &edge(then_),
                    blocks[else_.target.0],
                    &edge(else_),
                );
            }
            _ => unreachable!(),
        }
    }
    let mut b = body.b;
    b.switch_to_block(exit);
    let leave = m.declare_func_in_func(rt.leave, b.func);
    b.ins().call(leave, &[ctx, previous]);
    b.ins().return_(&[status]);
    b.seal_all_blocks();
    b.finalize(m.target_config());
    Ok(())
}
pub(super) mod simd;
pub(super) mod slots;
pub(super) mod stubs;
