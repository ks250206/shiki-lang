//! Closed lambda environments (ADR 0284). Work on original SSA IDs until
//! every caller and callee has been rewritten, including nested lambdas.
use super::{compact_function, visit_exit_values, visit_op_values};
use crate::ir::{
    BlockId, FnId, IrTy, Param, Program, Shape, ValueId,
    core::{Callee, Exit, Function, LiftedKind, Op},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Uses {
    total: usize,
    calls: usize,
}

fn uses(f: &Function) -> BTreeMap<ValueId, Uses> {
    let mut map = BTreeMap::<ValueId, Uses>::new();
    for b in &f.blocks {
        for i in &b.instructions {
            visit_op_values(&i.op, |v| map.entry(v).or_default().total += 1);
            if let Op::Call {
                target: Callee::Closure(v),
                ..
            } = i.op
            {
                map.entry(v).or_default().calls += 1;
            }
        }
        visit_exit_values(&b.terminator.as_ref().unwrap().kind, |v| {
            map.entry(v).or_default().total += 1
        });
    }
    map
}

// Only promote the canonical entry projections. An environment used by
// any other instruction (including in a cleanup block) must stay intact.
fn promotable(f: &Function) -> bool {
    if f.lifted != Some(LiftedKind::Lambda) || f.blocks.is_empty() {
        return false;
    }
    // Native ENV checks 1 + max(field depth). Retain that check for
    // potentially deep captures, even when the closure never escapes.
    if !f
        .captures
        .iter()
        .all(|t| matches!(t, IrTy::Int | IrTy::Bool | IrTy::Unit))
    {
        return false;
    }
    let entry = &f.blocks[0];
    let env = entry.params[0].id;
    let n = f.captures.len();
    uses(f).get(&env).map_or(0, |u| u.total) == n
        && entry.instructions.get(..n).is_some_and(|prefix| {
            prefix
                .iter()
                .enumerate()
                .all(|(k, i)| matches!(i.op, Op::Capture(v, field) if v == env && field.0 == k))
        })
}

fn promote(f: &mut Function) {
    let entry = &mut f.blocks[0];
    let fields: Vec<_> = entry
        .instructions
        .drain(..f.captures.len())
        .map(|i| i.result)
        .collect();
    f.signature.params.splice(
        ..1,
        fields.iter().enumerate().map(|(k, d)| {
            let mut item = f.signature.item.clone();
            item.name = format!("$capture{k}");
            item.span = d.span;
            Param {
                item,
                ty: d.ty.clone(),
                local: false,
            }
        }),
    );
    entry.params.splice(..1, fields);
    f.captures.clear();
    f.lifted = None;
    f.direct_lambda = true;
}

// Hand-built verified IR can name the private environment type in other
// signatures, aggregates or block parameters. Keep its original ABI there.
fn protect(ty: &IrTy, shared: &mut BTreeSet<FnId>) {
    match ty {
        IrTy::Environment(id) => {
            shared.insert(*id);
        }
        IrTy::Array(t) | IrTy::Slice(t) => protect(t, shared),
        IrTy::Adt(_, args) | IrTy::Dyn(_, args) => {
            for t in args {
                protect(t, shared)
            }
        }
        IrTy::Function(args, ret, _) => {
            protect(ret, shared);
            for t in args {
                protect(t, shared)
            }
        }
        _ => {}
    }
}

fn shared_targets(p: &Program<Function>) -> BTreeSet<FnId> {
    let mut constructors = BTreeSet::new();
    let mut shared = BTreeSet::new();
    for adt in &p.adts {
        match &adt.shape {
            Shape::Record(fields) => {
                for field in fields {
                    protect(&field.ty, &mut shared)
                }
            }
            Shape::Enum(variants) => {
                for (_, fields) in variants {
                    for field in fields {
                        protect(&field.ty, &mut shared)
                    }
                }
            }
        }
    }
    for (idx, f) in p.functions.iter().enumerate() {
        protect(&f.signature.result, &mut shared);
        for t in &f.captures {
            protect(t, &mut shared)
        }
        if let Some(instance) = &f.instance {
            for t in &instance.types {
                protect(t, &mut shared);
            }
        }
        for (n, param) in f.signature.params.iter().enumerate() {
            if n != 0 || param.ty != IrTy::Environment(FnId(idx)) {
                protect(&param.ty, &mut shared)
            }
        }
        for (bi, b) in f.blocks.iter().enumerate() {
            // Entry definitions mirror the signature.
            if bi != 0 {
                for param in &b.params {
                    protect(&param.ty, &mut shared)
                }
            }
            for i in &b.instructions {
                if let Op::Environment(id, _) = i.op {
                    if !constructors.insert(id) {
                        shared.insert(id);
                    }
                    continue;
                }
                protect(&i.result.ty, &mut shared);
                match &i.op {
                    Op::Call {
                        target: Callee::Direct(id),
                        ..
                    } => {
                        shared.insert(*id);
                    }
                    Op::MakeDyn { methods, .. } => shared.extend(methods),
                    _ => {}
                }
            }
        }
    }
    shared
}

fn reachable_blocks(f: &Function) -> Vec<bool> {
    let n = f.blocks.len();
    let mut reachable = vec![false; n];
    if f.declaration.is_some() || n == 0 {
        return reachable;
    }
    let mut stack = vec![0usize];
    reachable[0] = true;
    while let Some(bi) = stack.pop() {
        let b = &f.blocks[bi];
        let mut push = |target: BlockId| {
            if target.0 < n && !reachable[target.0] {
                reachable[target.0] = true;
                stack.push(target.0);
            }
        };
        if let Some(h) = b.unwind {
            push(h);
        }
        if let Some(term) = &b.terminator {
            match &term.kind {
                Exit::Jump(edge) | Exit::TailJump(edge) => push(edge.target),
                Exit::Branch { then_, else_, .. } => {
                    push(then_.target);
                    push(else_.target);
                }
                Exit::Switch { cases, default, .. } => {
                    for case in cases {
                        push(case.edge.target);
                    }
                    if let Some(edge) = default {
                        push(edge.target);
                    }
                }
                Exit::Return(_) | Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => {}
            }
        }
    }
    reachable
}

pub(super) fn localize(p: &mut Program<Function>) -> bool {
    let shared = shared_targets(p);
    let mut targets = BTreeSet::<FnId>::new();
    let mut changed = BTreeSet::new();
    for caller in 0..p.functions.len() {
        let f = &p.functions[caller];
        let reachable = reachable_blocks(f);
        let mut envs = BTreeMap::new();
        for (bi, b) in f.blocks.iter().enumerate() {
            if !reachable[bi] {
                continue;
            }
            for i in &b.instructions {
                if let Op::Environment(id, fields) = &i.op
                    && !shared.contains(id)
                {
                    envs.insert(i.result.id, (*id, fields));
                }
            }
        }
        if envs.is_empty() {
            continue;
        }
        let counts = uses(f);
        let mut calls = BTreeMap::new();
        let mut remove = BTreeSet::new();
        for i in f.blocks.iter().flat_map(|b| &b.instructions) {
            let c = i.result.id;
            if let Op::Closure(id, env) = i.op
                && let Some(&(owner, fields)) = envs.get(&env)
                && owner == id
                && counts[&env].total == 1
                && counts.get(&c).is_some_and(|u| u.calls == u.total)
                && promotable(&p.functions[id.0])
            {
                calls.insert(c, (id, fields.clone()));
                remove.extend([env, c]);
                targets.insert(id);
            }
        }
        if calls.is_empty() {
            continue;
        }
        changed.insert(caller);
        for b in &mut p.functions[caller].blocks {
            b.instructions.retain(|i| !remove.contains(&i.result.id));
            for i in &mut b.instructions {
                if let Op::Call { target, args, .. } = &mut i.op
                    && let Callee::Closure(v) = target
                    && let Some((id, fields)) = calls.get(v)
                {
                    *target = Callee::Direct(*id);
                    args.splice(..0, fields.iter().copied());
                }
            }
        }
    }
    for id in targets {
        promote(&mut p.functions[id.0]);
        changed.insert(id.0);
    }
    for &id in &changed {
        compact_function(&mut p.functions[id]);
    }
    !changed.is_empty()
}
