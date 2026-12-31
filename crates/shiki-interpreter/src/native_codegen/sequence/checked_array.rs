//! Recognize the verified std.octets loop, including its private predicate.
//! Check data flow as well as control flow, both before inlining (to keep
//! this call intact) and after dead Unit values have been removed.
use super::{Function, IrTy, Program, abi, ir};
use ir::core::{BasicBlock, Callee, Compare, Edge, Exit, Instruction, Op};
use ir::intrinsic::Intrinsic;
use ir::{BlockId, FieldId, Literal, ValueId, VariantId};

fn exit(b: &BasicBlock) -> &Exit {
    &b.terminator.as_ref().expect("verified block").kind
}

fn edge(e: &Edge, target: usize, args: &[ValueId]) -> bool {
    e.target == BlockId(target) && e.args == args
}

fn jump(b: &BasicBlock, target: usize, args: &[ValueId]) -> bool {
    matches!(exit(b), Exit::Jump(e) if edge(e, target, args))
}

fn branch(b: &BasicBlock, test: ValueId, yes: usize, no: usize, otherwise: &[ValueId]) -> bool {
    matches!(exit(b), Exit::Branch { condition, then_, else_ }
        if *condition == test && edge(then_, yes, &[]) && edge(else_, no, otherwise))
}

fn returns(b: &BasicBlock, value: ValueId) -> bool {
    matches!(exit(b), Exit::Return(v) if *v == value)
}

fn plain(f: &Function) -> bool {
    f.signature.effects == ir::Effects::default()
        && f.blocks.iter().all(|b| b.unwind.is_none())
        && f.inline_paths.is_empty()
        && f.captures.is_empty()
        && f.lifted.is_none()
        && !f.direct_lambda
}

fn valid(f: &Function) -> bool {
    let [lo, hi, done] = f.blocks.as_slice() else {
        return false;
    };
    let ([byte], [zero, ge], [max, le], [answer]) = (
        lo.params.as_slice(),
        lo.instructions.as_slice(),
        hi.instructions.as_slice(),
        done.params.as_slice(),
    ) else {
        return false;
    };
    plain(f)
        && f.signature.item.name == "std.octets::valid"
        && byte.ty == IrTy::Int
        && f.signature.result == IrTy::Bool
        && matches!(zero.op, Op::Literal(Literal::Int(0)))
        && matches!(ge.op, Op::Compare(Compare::Ge, x, y) if x == byte.id && y == zero.result.id)
        && branch(lo, ge.result.id, 1, 2, &[ge.result.id])
        && matches!(max.op, Op::Literal(Literal::Int(255)))
        && matches!(le.op, Op::Compare(Compare::Le, x, y) if x == byte.id && y == max.result.id)
        && jump(hi, 2, &[le.result.id])
        && done.instructions.is_empty()
        && returns(done, answer.id)
}

fn packs(b: &BasicBlock, xs: ValueId) -> bool {
    let ops = match b.instructions.as_slice() {
        [
            Instruction {
                op: Op::Literal(Literal::Unit),
                ..
            },
            rest @ ..,
        ] => rest,
        ops => ops,
    };
    let [pack, bytes, ok] = ops else { return false };
    matches!(&pack.op, Op::Intrinsic(Intrinsic::DensePack, args) if args == &[xs])
        && matches!(&bytes.op, Op::Record(fields) if fields == &[(FieldId(0), pack.result.id)])
        && matches!(&ok.op, Op::Variant(VariantId(0), args) if args == &[bytes.result.id])
        && returns(b, ok.result.id)
}

pub(super) fn matches(p: &Program<Function>, f: &Function) -> bool {
    let IrTy::Adt(id, args) = &f.signature.result else {
        return false;
    };
    let [bytes, IrTy::String] = args.as_slice() else {
        return false;
    };
    if !plain(f)
        || !abi::is_builtin_result_adt(&p.adts[id.0])
        || !matches!(super::super::columnar::record(p, bytes, "std.octets::Bytes"),
            Some([raw]) if raw.item.name == "raw" && raw.ty == IrTy::Octets)
    {
        return false;
    }
    let [entry, head, body, ok, check, err, next, join, step] = f.blocks.as_slice() else {
        return false;
    };
    let ([xs], [zero, len], [i], [lt], [index], [item, call, not], [msg, fail], [one, inc]) = (
        entry.params.as_slice(),
        entry.instructions.as_slice(),
        head.params.as_slice(),
        head.instructions.as_slice(),
        check.params.as_slice(),
        check.instructions.as_slice(),
        err.instructions.as_slice(),
        step.instructions.as_slice(),
    ) else {
        return false;
    };
    let Op::Call {
        target: Callee::Direct(callee),
        args,
        effects,
    } = &call.op
    else {
        return false;
    };
    matches!(&xs.ty, IrTy::Array(t) if **t == IrTy::Int)
        && matches!(zero.op, Op::Literal(Literal::Int(0)))
        && matches!(len.op, Op::Length(x) if x == xs.id)
        && jump(entry, 1, &[zero.result.id])
        && matches!(lt.op, Op::Compare(Compare::Lt, x, y) if x == i.id && y == len.result.id)
        && branch(head, lt.result.id, 2, 3, &[])
        && body.instructions.is_empty()
        && jump(body, 4, &[i.id])
        && packs(ok, xs.id)
        && matches!(item.op, Op::Index(x, j) if x == xs.id && j == index.id)
        && args == &[item.result.id]
        && *effects == ir::Effects::default()
        && valid(&p.functions[callee.0])
        && matches!(not.op, Op::Not(x) if x == call.result.id)
        && branch(check, not.result.id, 5, 6, &[])
        && matches!(&msg.op, Op::Text(s) if s == "byte outside 0..255")
        && matches!(&fail.op, Op::Variant(VariantId(1), args) if args == &[msg.result.id])
        && returns(err, fail.result.id)
        && match next.instructions.as_slice() {
            [] => jump(next, 7, &[]),
            [unit] if matches!(unit.op, Op::Literal(Literal::Unit)) => {
                jump(next, 7, &[unit.result.id])
            }
            _ => false,
        }
        && join.instructions.is_empty()
        && jump(join, 8, &[])
        && matches!(one.op, Op::Literal(Literal::Int(1)))
        && matches!(inc.op, Op::CheckedAdd(x, y) if x == i.id && y == one.result.id)
        && jump(step, 1, &[inc.result.id])
}
