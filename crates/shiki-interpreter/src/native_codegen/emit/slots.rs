//! Internal slot convention for programs requiring aggregate values.
//! Each site describes operands only. CLIF performs calls, selects edges,
//! polls loops and dispatches failures directly to the lexical handler.
use super::*;
use crate::ir::{
    Program, Shape,
    core::{Instruction, LiftedKind},
};
use abi::Action;
use cranelift_module::FuncOrDataId;
pub(in crate::native_codegen) fn imports(m: &mut impl Module) -> Result<(), Error> {
    for name in [
        "shiki_rt_frame",
        "shiki_rt_finish",
        "shiki_rt_word",
        "shiki_rt_value",
        "shiki_rt_edge",
    ] {
        import(m, name)?;
    }
    Ok(())
}
struct Slots<'a, 'b, M> {
    body: Body<'a, 'b, M>,
    frame: Value,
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
        let id = self.m.declare_anonymous_data(false, false)?;
        let mut d = DataDescription::new();
        d.define(bytes.into());
        d.set_align(8);
        self.m.define_data(id, &d)?;
        let g = self.m.declare_data_in_func(id, self.b.func);
        Ok(self.b.ins().symbol_value(self.ptr, g))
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
    fn word(&mut self, v: ValueId, method: u32) -> Value {
        let id = self.body.number(v.0);
        let k = self.body.number(method as usize);
        self.body
            .helper("shiki_rt_word", &[self.frame, id, k])
            .unwrap()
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
    ) -> Result<(), Error> {
        if src.is_empty() && dead.is_empty() {
            return Ok(());
        }
        let ids = [src, dst, dead].concat();
        let site = self
            .body
            .site(Span::default(), payload, src.len() as i64, &ids, &[])?;
        self.body.helper("shiki_rt_edge", &[self.frame, site]);
        Ok(())
    }
    fn operation(&mut self, site: Value, op: usize) -> Value {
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
    ) -> Result<Value, Error> {
        let mut args = ir::seq::operands(&i.op);
        let mut data = vec![];
        let mut imm = 0;
        let op = match &i.op {
            Op::Literal(Literal::Unit) => 0,
            Op::Literal(Literal::Int(x)) => {
                imm = *x;
                1
            }
            Op::Literal(Literal::Bool(x)) => {
                imm = i64::from(*x);
                2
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
                if adt.item.name != shiki_syntax::TUPLE {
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
                if name != shiki_syntax::TUPLE {
                    data.extend(shiki_syntax::variant_name(name).as_bytes());
                }
                if repr == Repr::EnumTag { 10 } else { 6 }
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
                11
            }
            Op::IsVariant(_, k) => {
                imm = k.0 as i64;
                12
            }
            Op::Length(_) => 13,
            Op::ByteLength(_) => 14,
            Op::Index(..) => 15,
            Op::View { .. } => 16,
            Op::Update { source, .. } | Op::Push(source, _) => {
                imm = i64::from(step.args.first() == Some(&Action::Move(*source)));
                if matches!(i.op, Op::Push(..)) { 18 } else { 17 }
            }
            Op::Perform(k, _) => {
                imm = ir::CONSOLE
                    .iter()
                    .position(|s| *s == p.operations[k.0].name)
                    .unwrap() as i64;
                19
            }
            Op::Concat(..) => 20,
            Op::Own(..) => 21,
            Op::CheckedAdd(..) => 22,
            Op::CheckedSub(..) => 23,
            Op::CheckedMul(..) => 24,
            Op::CheckedDiv(..) => 25,
            Op::CheckedRem(..) => 26,
            Op::CheckedNeg(..) => 27,
            Op::Not(..) => 28,
            Op::Compare(k, ..) => {
                imm = *k as i64;
                29
            }
            Op::Call { .. } => unreachable!(),
        };
        let site = self
            .body
            .site(i.result.span, i.result.id.0, imm, &args, &data)?;
        Ok(self.operation(site, op))
    }
}

pub(in crate::native_codegen) fn translate<M: Module>(
    m: &mut M,
    mut b: FunctionBuilder<'_>,
    rt: &mut Runtime,
    out: &mut Generated,
    n: usize,
    p: &Program<Function>,
    plan: &abi::Frame,
) -> Result<(), Error> {
    let f = &p.functions[n];
    let ptr = m.isa().pointer_type();
    let offset = rt.layout.frame_offset;
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    let [ctx, parent, call, result, counts] = b.block_params(start) else {
        unreachable!()
    };
    let (ctx, parent, call, result, counts) = (*ctx, *parent, *call, *result, *counts);
    if f.declaration.is_some() {
        let one = b.ins().iconst(I32, 1);
        b.ins().return_(&[one]);
        b.seal_all_blocks();
        b.finalize(m.target_config());
        return Ok(());
    }
    let wrapper = f.lifted == Some(LiftedKind::FunctionItem);
    let previous = b.ins().load(I32, MemFlagsData::new(), ctx, offset);
    let frame = b.ins().iconst(I32, n as i64);
    let blocks: Vec<_> = f.blocks.iter().map(|_| b.create_block()).collect();
    let exit = b.create_block();
    let status = b.append_block_param(exit, I32);
    let ret = b.append_block_param(exit, I32);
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
    let size = plan.values.keys().map(|v| v.0 + 1).max().unwrap_or(1)
        + f.blocks.iter().map(|b| b.params.len()).max().unwrap_or(0);
    let params: Vec<_> = f.blocks[0].params.iter().map(|d| d.id).collect();
    let spec = body.site(f.signature.item.span, 0, size as i64, &params, &[])?;
    let local = body
        .helper("shiki_rt_frame", &[parent, call, counts, spec])
        .unwrap();
    let oom = body.b.create_block();
    body.b.ins().brif(local, blocks[0], &[], oom, &[]);
    body.b.switch_to_block(oom);
    let trap = body.number(30);
    body.helper("shiki_rt_value", &[ctx, local, spec, trap]);
    if !wrapper {
        let leave = body.m.declare_func_in_func(body.rt.leave, body.b.func);
        body.b.ins().call(leave, &[ctx, previous]);
    }
    body.b.ins().return_(&[one]);
    let mut s = Slots { body, frame: local };
    for (bi, block) in f.blocks.iter().enumerate() {
        s.body.b.switch_to_block(blocks[bi]);
        let failure = s.body.b.create_block();
        let bp = &plan.blocks[bi];
        for (inst, step) in block.instructions.iter().zip(&bp.steps) {
            let d = &inst.result;
            let code = if let Op::Call { target, .. } = &inst.op {
                let args = ir::seq::operands(&inst.op);
                // Only the last occurrence can transfer the caller slot.
                // The closure/receiver pin remains in the caller on both exits.
                let moves: Vec<u8> = args
                    .iter()
                    .enumerate()
                    .map(|(j, v)| {
                        u8::from(
                            step.args.contains(&Action::Move(*v)) && !args[j + 1..].contains(v),
                        )
                    })
                    .collect();
                let spec = s.body.site(
                    d.span,
                    d.id.0,
                    if matches!(target, Callee::Dyn { .. }) {
                        2
                    } else {
                        0
                    },
                    &args,
                    &moves,
                )?;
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
                let argv = [ctx, local, spec, result, counts];
                let code = match target {
                    Callee::Direct(id) => s.body.status(out.functions[id.0], &argv),
                    _ => {
                        let slot = match target {
                            Callee::Dyn { method, .. } => {
                                p.functions[method.0].declaration.unwrap().1 as u32
                            }
                            _ => u32::MAX,
                        };
                        let index = s.word(args[0], slot);
                        // Keep function relocations in text. In particular Mach-O
                        // linkers cannot patch absolute addresses in read-only data.
                        let b = &mut s.body.b;
                        let signature = b.func.signature.clone();
                        let sig = b.func.import_signature(signature);
                        let mut callee = b.ins().iconst(ptr, 0);
                        for (j, &id) in out.functions.iter().enumerate() {
                            let candidate = &p.functions[j];
                            if candidate.declaration.is_some()
                                || candidate.lifted.is_some()
                                    != matches!(target, Callee::Closure(_))
                                || candidate.signature.params.len() != args.len()
                            {
                                continue;
                            }
                            let r = s.body.m.declare_func_in_func(id, b.func);
                            let address = b.ins().func_addr(ptr, r);
                            let hit = b.ins().icmp_imm_s(IntCC::Equal, index, j as i64);
                            callee = b.ins().select(hit, address, callee);
                        }
                        let ready = b.create_block();
                        b.ins().brif(callee, ready, &[], failure, &[]);
                        b.switch_to_block(ready);
                        let call = b.ins().call_indirect(sig, callee, &argv);
                        b.inst_results(call)[0]
                    }
                };
                if !wrapper {
                    s.body
                        .b
                        .ins()
                        .store(MemFlagsData::new(), frame, ctx, offset);
                }
                code
            } else {
                s.value(p, inst, step, plan.values[&d.id])?
            };
            s.check(code, failure);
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
            s.transfer(&[], &[], 0, &moved)?;
        }
        let t = block.terminator.as_ref().unwrap();
        let dead = |target: ir::BlockId| {
            let live = &plan.blocks[target.0].inputs;
            bp.inputs
                .iter()
                .copied()
                .chain(block.instructions.iter().map(|i| i.result.id))
                .filter(|v| plan.values[v].mode(false) == abi::PassMode::Own && !live.contains(v))
                .collect::<Vec<_>>()
        };
        let mut edges = vec![];
        match &t.kind {
            Exit::Return(v) => {
                let zero = s.body.number(0);
                let id = s.body.number(v.0);
                s.body.b.ins().jump(exit, &[zero.into(), id.into()]);
            }
            Exit::Trap { code, message } => {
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
                    let site = s.body.site(t.span, 0, k as i64, &[x, y], &[])?;
                    s.operation(site, 31);
                } else {
                    let site = s.body.site(
                        t.span,
                        0,
                        if code == EXPLICIT_TRAP { 9 } else { 10 },
                        &[],
                        message.as_bytes(),
                    )?;
                    s.operation(site, 30);
                }
                s.body.b.ins().jump(failure, &[]);
            }
            Exit::Resume | Exit::Unreachable => {
                s.body.b.ins().jump(failure, &[]);
            }
            Exit::Jump(e) => {
                let dest = s.body.b.create_block();
                edges.push((dest, e, None));
                s.body.b.ins().jump(dest, &[]);
            }
            Exit::Branch {
                condition,
                then_,
                else_,
            } => {
                let cond = s.word(*condition, u32::MAX);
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
                let tag = s.word(*value, u32::MAX);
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
        for (start, e, selector) in edges {
            s.body.b.switch_to_block(start);
            if e.target.0 <= bi {
                let id = match s.body.rt.poll {
                    Some(id) => id,
                    None => *s.body.rt.poll.insert(import(s.body.m, "shiki_rt_poll")?),
                };
                let code = s.body.status(id, &[ctx]);
                s.check(code, failure);
            }
            let dst: Vec<_> = f.blocks[e.target.0].params.iter().map(|p| p.id).collect();
            let payload = dst.len() - e.args.len();
            let mut src = vec![selector.unwrap_or(ValueId(0)); payload];
            src.extend(&e.args);
            s.transfer(&src, &dst, payload, &dead(e.target))?;
            s.body.b.ins().jump(blocks[e.target.0], &[]);
        }
        s.body.b.switch_to_block(failure);
        if let Some(h) = block.unwind {
            s.transfer(&[], &[], 0, &dead(h))?;
            s.body.b.ins().jump(blocks[h.0], &[]);
        } else {
            s.body.b.ins().jump(exit, &[one.into(), none.into()]);
        }
    }
    let mut body = s.body;
    body.b.switch_to_block(exit);
    body.helper("shiki_rt_finish", &[local, parent, call, result, ret]);
    if !wrapper {
        let leave = body.m.declare_func_in_func(body.rt.leave, body.b.func);
        body.b.ins().call(leave, &[ctx, previous]);
    }
    body.b.ins().return_(&[status]);
    body.b.seal_all_blocks();
    body.b.finalize(body.m.target_config());
    Ok(())
}
