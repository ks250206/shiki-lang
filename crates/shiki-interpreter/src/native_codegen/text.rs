//! Fold single-use text producers into their consuming concat (ADR 0442).
//! Keep the producers of all leaves in place, including calls and checked
//! arithmetic. Only total scalar displays and private concatenations go away.
use crate::ir::{
    IrTy, Program, ValueId,
    core::{Callee, Exit, Function, Op},
    intrinsic::Intrinsic,
    opt::{
        bounds::predecessors, clone_program, compact_function, visit_exit_values, visit_op_values,
    },
};

// The self-hosted frontend can keep a prelude wrapper where the Rust
// frontend emits the intrinsic. Check its entire body, not just its name.
fn display_wrapper(f: &Function) -> bool {
    let [b] = f.blocks.as_slice() else {
        return false;
    };
    let ([param], [i]) = (b.params.as_slice(), b.instructions.as_slice()) else {
        return false;
    };
    matches!(
        f.prelude_item(),
        Some((_, "int_to_string" | "f64_to_string" | "f32_to_string"))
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
    let wrappers: Vec<_> = p.functions.iter().map(display_wrapper).collect();
    let mut lowered = None;
    for (index, f) in p.functions.iter().enumerate() {
        if !f
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .any(|i| matches!(i.op, Op::Concat(..)))
        {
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
                scalar[d.id.0] = matches!(d.ty, IrTy::Int | IrTy::F32 | IrTy::F64);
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
            }
            compact_function(f);
        }
    }
    lowered
}
