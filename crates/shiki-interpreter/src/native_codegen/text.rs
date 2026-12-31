//! Fold single-use text producers into their consuming concat (ADR 0442)
//! and collect a direct array iterator in one UTF-8 buffer.
//! Keep the producers of all leaves in place, including calls and checked
//! arithmetic. Fold only total displays and private intermediates.
use crate::ir::{
    FnId, IrTy, Program, ValueId,
    core::{Callee, Definition, Exit, Function, Instruction, Op},
    intrinsic::Intrinsic,
    opt::{
        bounds::predecessors, clone_program, compact_function, visit_exit_values, visit_op_values,
    },
};

fn pure_unary(op: &Op) -> Option<(FnId, ValueId)> {
    let Op::Call {
        target: Callee::Direct(id),
        args,
        effects,
    } = op
    else {
        return None;
    };
    let [arg] = args.as_slice() else { return None };
    (*effects == Default::default()).then_some((*id, *arg))
}

// Match only the prelude's pure UTF-8 encoder. The caller also checks
// char.code on the input and str.from_bytes on the result.
fn utf8(p: &Program<Function>, op: &Op) -> Option<ValueId> {
    let (id, code) = pure_unary(op)?;
    let f = &p.functions[id.0];
    (matches!(f.prelude_item(), Some((_, "utf8")))
        && matches!(&f.signature.result, IrTy::Array(e) if **e == IrTy::Int))
    .then_some(code)
}

// A direct array iterator has no user callback. Don't bypass map, filter,
// partially consumed iterators or a shared iterator producer.
fn collection(
    p: &Program<Function>,
    op: &Op,
    defs: &[Option<&Op>],
) -> Option<(FnId, ValueId, ValueId)> {
    let (collect, it) = pure_unary(op)?;
    let (module, "iter_collect_string") = p.functions[collect.0].prelude_item()? else {
        return None;
    };
    let (iter, xs) = pure_unary(defs[it.0]?)?;
    let iter = &p.functions[iter.0];
    (iter.prelude_item() == Some((module, "array_iter"))
        && p.functions[collect.0].signature.result == IrTy::String
        && matches!(&iter.signature.params[0].ty, IrTy::Array(e) if **e == IrTy::Char)
        && matches!(&iter.signature.result, IrTy::Adt(id, ts)
            if p.adts[id.0].item.name == format!("{module}::WgIter") && ts == &[IrTy::Char]))
    .then_some((collect, it, xs))
}

// The self-hosted frontend can keep a prelude wrapper where the Rust
// frontend emits the intrinsic. Check its entire body, not just its name.
fn display_wrapper(p: &Program<Function>, f: &Function) -> bool {
    let [b] = f.blocks.as_slice() else {
        return false;
    };
    if let ([param], [code, bytes, text]) = (b.params.as_slice(), b.instructions.as_slice()) {
        return matches!(f.prelude_item(), Some((_, "char_to_string")))
            && param.ty == IrTy::Char
            && matches!(&code.op, Op::Intrinsic(Intrinsic::CharCode, args) if args == &[param.id])
            && utf8(p, &bytes.op) == Some(code.result.id)
            && matches!(&text.op, Op::Intrinsic(Intrinsic::StrFromBytes, args) if args == &[bytes.result.id])
            && matches!(b.terminator.as_ref().map(|t| &t.kind), Some(Exit::Return(v)) if *v == text.result.id);
    }
    let ([param], [i]) = (b.params.as_slice(), b.instructions.as_slice()) else {
        return false;
    };
    matches!(
        f.prelude_item(),
        Some((
            _,
            "int_to_string" | "f64_to_string" | "f32_to_string" | "char_to_string"
        ))
    ) && matches!(&i.op, Op::Intrinsic(Intrinsic::ValueText | Intrinsic::F64Text, args)
            if args == &[param.id])
        && matches!(b.terminator.as_ref().map(|t| &t.kind), Some(Exit::Return(v)) if *v == i.result.id)
}

// Runs of blocks that always follow each other. The inliner leaves such runs
// around the body of a display (issue #1140).
fn runs(f: &Function) -> Vec<Vec<usize>> {
    let preds = predecessors(f);
    let next = |b: usize| match f.blocks[b].terminator.as_ref().map(|t| &t.kind) {
        Some(Exit::Jump(e))
            if e.target.0 != 0
                && f.blocks[e.target.0].unwind == f.blocks[b].unwind
                && f.blocks[e.target.0].params.is_empty()
                && preds[e.target.0].len() == 1 =>
        {
            Some(e.target.0)
        }
        _ => None,
    };
    let mut inner = vec![false; f.blocks.len()];
    for b in 0..f.blocks.len() {
        if let Some(t) = next(b) {
            inner[t] = true;
        }
    }
    (0..f.blocks.len())
        .filter(|&b| !inner[b])
        .map(|b| std::iter::successors(Some(b), |&b| next(b)).collect())
        .collect()
}

pub(super) fn lower(p: &Program<Function>) -> Option<Program<Function>> {
    let wrappers: Vec<_> = p.functions.iter().map(|f| display_wrapper(p, f)).collect();
    let mut lowered = None;
    for (index, f) in p.functions.iter().enumerate() {
        if !f.blocks.iter().flat_map(|b| &b.instructions).any(|i| {
            matches!(i.op, Op::Concat(..))
                || matches!(i.op, Op::Call { target: Callee::Direct(id), .. }
                    if matches!(p.functions[id.0].prelude_item(), Some((_, "iter_collect_string"))))
        }) {
            continue;
        }
        let n = f
            .blocks
            .iter()
            .map(|b| b.params.len() + b.instructions.len())
            .sum();
        let mut uses = vec![0usize; n];
        let mut scalar = vec![false; n];
        for b in &f.blocks {
            for d in b
                .params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
            {
                scalar[d.id.0] = matches!(d.ty, IrTy::Int | IrTy::F32 | IrTy::F64 | IrTy::Char);
            }
            for i in &b.instructions {
                visit_op_values(&i.op, |v| uses[v.0] += 1);
            }
            visit_exit_values(&b.terminator.as_ref().expect("verified").kind, |v| {
                uses[v.0] += 1
            });
        }

        let mut removed = vec![false; n];
        let mut defs = vec![None; n];
        let mut changed = false;
        let mut checks = std::collections::BTreeMap::new();
        for run in runs(f) {
            let items = || {
                run.iter().flat_map(|&b| {
                    f.blocks[b]
                        .instructions
                        .iter()
                        .enumerate()
                        .map(move |i| (b, i))
                })
            };
            for (_, (_, i)) in items() {
                if uses[i.result.id.0] == 1 {
                    defs[i.result.id.0] = Some(&i.op);
                }
            }
            // Visit roots first, without recursion or repeatedly copying a
            // growing left spine. Never move a value past a branch or a join.
            for (bi, (at, i)) in items().collect::<Vec<_>>().into_iter().rev() {
                if let Some((id, it, xs)) = collection(p, &i.op, &defs) {
                    removed[it.0] = true;
                    checks.insert(i.result.id, id);
                    let core = lowered.get_or_insert_with(|| clone_program(p));
                    core.functions[index].blocks[bi].instructions[at].op = Op::NativeText(vec![xs]);
                    changed = true;
                    continue;
                }
                let Op::Concat(a, b) = i.op else { continue };
                if removed[i.result.id.0] {
                    continue;
                }
                let mut stack = vec![b, a];
                let mut parts = Vec::<ValueId>::new();
                let mut fused = false;
                while let Some(v) = stack.pop() {
                    match defs[v.0] {
                        Some(Op::Concat(x, y)) => stack.extend([*y, *x]),
                        Some(Op::Intrinsic(Intrinsic::ValueText | Intrinsic::F64Text, args))
                            if scalar[args[0].0] =>
                        {
                            parts.push(args[0])
                        }
                        // Inlined char_to_string. Keep the call check on utf8
                        // at its original position, just like a display wrapper.
                        Some(Op::Intrinsic(Intrinsic::StrFromBytes, bytes))
                            if let Some(code) = defs[bytes[0].0].and_then(|op| utf8(p, op))
                                && let Some(Op::Intrinsic(Intrinsic::CharCode, chars)) =
                                    defs[code.0] =>
                        {
                            removed[bytes[0].0] = true;
                            removed[code.0] = true;
                            parts.push(chars[0]);
                        }
                        Some(Op::Call {
                            target: Callee::Direct(id),
                            args,
                            ..
                        }) if wrappers[id.0] && scalar[args[0].0] => parts.push(args[0]),
                        _ => {
                            parts.push(v);
                            continue;
                        }
                    }
                    removed[v.0] = true;
                    fused = true;
                }
                if fused {
                    let core = lowered.get_or_insert_with(|| clone_program(p));
                    core.functions[index].blocks[bi].instructions[at].op = Op::NativeText(parts);
                    changed = true;
                }
            }
            for (_, (_, i)) in items() {
                defs[i.result.id.0] = None;
            }
        }
        if changed {
            let f = &mut lowered.as_mut().unwrap().functions[index];
            let mut next = n;
            for b in &mut f.blocks {
                b.instructions.retain_mut(|i| {
                    if !removed[i.result.id.0] {
                        return true;
                    }
                    if let Op::Call {
                        target: Callee::Direct(id),
                        ..
                    } = i.op
                    {
                        i.op = Op::NativeCallCheck(id);
                        i.result.ty = IrTy::Unit;
                        return true;
                    }
                    false
                });
                // A collection keeps its result as well as its entry check.
                if !checks.is_empty()
                    && b.instructions
                        .iter()
                        .any(|i| checks.contains_key(&i.result.id))
                {
                    let old = std::mem::take(&mut b.instructions);
                    for i in old {
                        if let Some(id) = checks.remove(&i.result.id) {
                            b.instructions.push(Instruction {
                                result: Definition {
                                    id: ValueId(next),
                                    ty: IrTy::Unit,
                                    span: i.result.span,
                                },
                                op: Op::NativeCallCheck(id),
                            });
                            next += 1;
                        }
                        b.instructions.push(i);
                    }
                }
            }
            compact_function(f);
        }
    }
    lowered
}
