//! Eliminate a single-use eager map before a map or filter (ADR 0282).
use super::*;
use crate::ir::{
    FnId, Literal,
    core::{Behavior, Compare, Function},
};
use std::collections::BTreeSet;

fn total(f: &Function) -> bool {
    let [b] = f.blocks.as_slice() else {
        return false;
    };
    f.signature.effects == Default::default()
        && b.unwind.is_none()
        && matches!(exit(b), Some(Exit::Return(_)))
        && b.instructions
            .iter()
            .all(|i| i.op.behavior() == Behavior::Total)
}

fn exit(b: &BasicBlock) -> Option<&Exit> {
    Some(&b.terminator.as_ref()?.kind)
}

struct Plan {
    pre: usize,
    h: usize,
    body: usize,
    bridge: usize,
    consumer: usize,
    source: ValueId,
    mapped: Instruction,
    input_ty: crate::ir::IrTy,
}

fn recognize(
    f: &Function,
    pre: usize,
    reachable: &[bool],
    preds: &[Vec<usize>],
    uses: &[usize],
    pure: &BTreeSet<FnId>,
) -> Option<Plan> {
    if !reachable.get(pre).copied().unwrap_or(false) {
        return None;
    }
    let blocks = &f.blocks;
    let start = &blocks[pre];
    let [.., len, zero, empty] = start.instructions.as_slice() else {
        return None;
    };
    let (Op::Length(source), Op::Literal(Literal::Int(0)), Op::Array(xs)) =
        (&len.op, &zero.op, &empty.op)
    else {
        return None;
    };
    let Exit::Jump(entry) = exit(start)? else {
        return None;
    };
    let h = entry.target.0;
    let header = &blocks[h];
    let [i, acc] = header.params.as_slice() else {
        return None;
    };
    let [cmp] = header.instructions.as_slice() else {
        return None;
    };
    let Exit::Branch {
        condition,
        then_,
        else_,
    } = exit(header)?
    else {
        return None;
    };
    let body = then_.target.0;
    let bridge = else_.target.0;
    let b = &blocks[body];
    let [index, map, one, next, push] = b.instructions.as_slice() else {
        return None;
    };
    let Exit::Jump(back) = exit(b)? else {
        return None;
    };
    if !xs.is_empty()
        || entry.args != [zero.result.id, empty.result.id]
        || !matches!(cmp.op,Op::Compare(Compare::Lt,x,y) if x==i.id && y==len.result.id)
        || *condition != cmp.result.id
        || !then_.args.is_empty()
        || !else_.args.is_empty()
        || !matches!(index.op,Op::Index(a,k) if a==*source && k==i.id)
        || !matches!(one.op, Op::Literal(Literal::Int(1)))
        || !matches!(next.op,Op::CheckedAdd(x,y) if x==i.id && y==one.result.id)
        || !matches!(push.op,Op::Push(a,x) if a==acc.id && x==map.result.id)
        || back.target != entry.target
        || back.args != [next.result.id, push.result.id]
        || [h, body, bridge].contains(&0)
        || preds[h].len() != 2
        || preds[body] != [h]
        || preds[bridge] != [h]
        || [start, header, b, &blocks[bridge]]
            .iter()
            .any(|b| b.unwind.is_some())
    {
        return None;
    }
    // Account for every use of every removed definition. In particular the
    // prefix must occur only in Push, the next Length and the next Index.
    if uses[i.id.0] != 3
        || uses[acc.id.0] != 3
        || [len, zero, empty, cmp, index, map, one, next, push]
            .iter()
            .any(|x| uses[x.result.id.0] != 1)
    {
        return None;
    }
    let [env, closure, len2, ..] = blocks[bridge].instructions.as_slice() else {
        return None;
    };
    if !matches!(len2.op,Op::Length(a) if a==acc.id) || !matches!(env.op, Op::Environment(..)) {
        return None;
    }
    let Exit::Jump(second) = exit(&blocks[bridge])? else {
        return None;
    };
    let second_header = second.target.0;
    let Exit::Branch { then_: run, .. } = exit(&blocks[second_header])? else {
        return None;
    };
    let consumer = run.target.0;
    let matched = [pre, h, body, bridge, second_header, consumer];
    if matched
        .iter()
        .any(|&idx| !reachable.get(idx).copied().unwrap_or(false))
        || BTreeSet::from(matched).len() != matched.len()
    {
        return None;
    }
    let [read, call, ..] = blocks[consumer].instructions.as_slice() else {
        return None;
    };
    if !matches!(read.op,Op::Index(a,_) if a==acc.id) {
        return None;
    }
    let safe = |inst: &Instruction, x: ValueId, defs: &[Instruction]| {
        let Op::Call {
            target: Callee::Closure(c),
            args,
            effects,
        } = &inst.op
        else {
            return false;
        };
        args == &[x]
            && *effects == Default::default()
            && defs.iter().any(|d| {
                d.result.id == *c && matches!(d.op,Op::Closure(id,_) if pure.contains(&id))
            })
    };
    if !safe(map, index.result.id, &start.instructions)
        || !safe(call, read.result.id, std::slice::from_ref(closure))
    {
        return None;
    }
    Some(Plan {
        pre,
        h,
        body,
        bridge,
        consumer,
        source: *source,
        mapped: clone_instruction(map),
        input_ty: index.result.ty.clone(),
    })
}

impl Plan {
    fn apply(mut self, f: &mut Function) {
        let pre = &mut f.blocks[self.pre];
        pre.instructions.truncate(pre.instructions.len() - 3);
        pre.terminator.as_mut().unwrap().kind = Exit::Jump(Edge {
            target: BlockId(self.bridge),
            args: vec![],
        });
        f.blocks[self.bridge].instructions[2].op = Op::Length(self.source);
        let instructions = &mut f.blocks[self.consumer].instructions;
        let read = &mut instructions[0];
        let Op::Index(_, k) = read.op else {
            unreachable!()
        };
        read.op = Op::Index(self.source, k);
        // Keep the consumer's original result id for all downstream uses.
        std::mem::swap(&mut read.result.id, &mut self.mapped.result.id);
        read.result.ty = self.input_ty;
        let Op::Call { args, .. } = &mut self.mapped.op else {
            unreachable!()
        };
        args[0] = read.result.id;
        instructions.insert(1, self.mapped);
        let mut keep = vec![true; f.blocks.len()];
        keep[self.h] = false;
        keep[self.body] = false;
        dce::retain_blocks(f, &keep);
    }
}

pub(super) fn run(p: &mut Program<Function>) -> bool {
    let pure = p
        .functions
        .iter()
        .enumerate()
        .filter_map(|(n, f)| total(f).then_some(FnId(n)))
        .collect();
    let mut changed = false;
    for f in &mut p.functions {
        if f.declaration.is_some()
            || !f
                .blocks
                .iter()
                .flat_map(|b| &b.instructions)
                .any(|i| matches!(i.op, Op::Push(..)))
        {
            continue;
        }
        loop {
            let reachable = dce::reachable_blocks(f);
            let preds = bounds::predecessors(f);
            let uses = dce::compute_use_counts(&f.blocks);
            let Some(plan) = (0..f.blocks.len())
                .find_map(|pre| recognize(f, pre, &reachable, &preds, &uses, &pure))
            else {
                break;
            };
            plan.apply(f);
            changed = true;
        }
    }
    changed
}

// ADR 0341. Only adjacent, singly consumed instructions in one block.
// Do not skip a call, a trap, a cleanup edge, or an observation of the
// producer. Scalar broadcasts use the original rounding and AD path.
pub(super) fn tensors(program: &mut Program<Function>) {
    use crate::ir::{IrTy, intrinsic::Intrinsic::*};
    for f in &mut program.functions {
        let uses = dce::compute_use_counts(&f.blocks);
        let tensors: BTreeSet<_> = f
            .blocks
            .iter()
            .flat_map(|b| {
                b.params
                    .iter()
                    .chain(b.instructions.iter().map(|i| &i.result))
            })
            .filter(|v| matches!(&v.ty, IrTy::Tensor(..)))
            .map(|v| v.id)
            .collect();
        for b in &mut f.blocks {
            let mut out: Vec<Instruction> = Vec::with_capacity(b.instructions.len());
            for mut i in std::mem::take(&mut b.instructions) {
                if let Some(prev) = out.last()
                    && let (Op::Intrinsic(first, x), Op::Intrinsic(next, y)) = (&prev.op, &i.op)
                    && y.first() == Some(&prev.result.id)
                    && uses[prev.result.id.0] == 1
                    && x.iter().chain(y).all(|v| tensors.contains(v))
                {
                    let fused = match (first, next) {
                        (TensorMatmul, TensorAddBias) => Some(TensorMatmulBias),
                        (TensorMatmulBias, TensorRelu) => Some(TensorMatmulBiasRelu),
                        (TensorMatmulBias, TensorTanh) => Some(TensorMatmulBiasTanh),
                        (TensorAdd, TensorRelu) => Some(TensorAddRelu),
                        (TensorAdd, TensorTanh) => Some(TensorAddTanh),
                        (TensorMul, TensorAdd) => Some(TensorMulAdd),
                        (TensorMulAdd, TensorRelu) => Some(TensorMulAddRelu),
                        _ => None,
                    };
                    if let Some(op) = fused {
                        i.op = Op::Intrinsic(op, x.iter().chain(&y[1..]).copied().collect());
                        out.pop();
                    }
                }
                out.push(i);
            }
            b.instructions = out;
        }
        super::compact_function(f);
    }
}
