//! Scalarize Native EnumSets. Unknown producers force heap representation
//! downstream. At a cold escape of a loop result, rebuild the set locally.
mod materialize;
mod share;
use super::*;
use crate::ir::{IrTy, Literal, core::Compare, intrinsic::Intrinsic::*};
use materialize::Helpers;

fn small(ty: &IrTy, adts: &[Adt]) -> bool {
    let IrTy::Adt(id, args) = ty else {
        return false;
    };
    adts[id.0].item.name == "<prelude>::WgEnumSet"
        && matches!(args.as_slice(), [key] if sroa::unit_enum_len(key, adts).is_some_and(|n| n <= 64))
}

pub(super) fn run(p: &mut Program<core::Function>) -> bool {
    if !p.adts.iter().any(|a| a.item.name == "<prelude>::WgEnumSet") {
        return false;
    }
    let names: Vec<_> = p
        .functions
        .iter()
        .map(|f| {
            let sig = &f.signature;
            if sig.effects.tail.is_some()
                || !sig.effects.operations.is_empty()
                || f.lifted.is_some()
            {
                return "";
            }
            // Validate arity before indexing the operands in the rewrite.
            match (f.prelude_item(), sig.params.len()) {
                (Some(("<prelude>", "enumset_empty")), 0) => "empty",
                (Some(("<prelude>", "enumset_single")), 1) => "single",
                (Some(("<prelude>", "enumset_from_array")), 1) => "from_array",
                (Some(("<prelude>", "enumset_len")), 1) => "len",
                (Some(("<prelude>", "enumset_is_empty")), 1) => "is_empty",
                (Some(("<prelude>", "enumset_insert")), 2) => "insert",
                (Some(("<prelude>", "enumset_remove")), 2) => "remove",
                (Some(("<prelude>", "enumset_contains")), 2) => "contains",
                (Some(("<prelude>", "enumset_union")), 2) => "union",
                (Some(("<prelude>", "enumset_intersection")), 2) => "intersection",
                (Some(("<prelude>", "enumset_difference")), 2) => "difference",
                (Some(("<prelude>", "enumset_symmetric_difference")), 2) => "symmetric_difference",
                (Some(("<prelude>", "enumset_is_subset")), 2) => "is_subset",
                (Some(("<prelude>", "enumset_is_superset")), 2) => "is_superset",
                _ => "",
            }
        })
        .collect();
    let mut helpers = Helpers::new(&p.adts, &p.functions, &names);
    let mut changed = false;
    for f in &mut p.functions {
        changed |= specialize(f, &p.adts, &names, &mut helpers);
    }
    p.functions.extend(helpers.functions);
    changed
}

fn propagate(links: &[Vec<ValueId>], mut work: Vec<ValueId>) -> Vec<bool> {
    let mut seen = vec![false; links.len()];
    while let Some(v) = work.pop() {
        if !std::mem::replace(&mut seen[v.0], true) {
            work.extend(&links[v.0]);
        }
    }
    seen
}

/// Forward dependencies compute the greatest set of maskable definitions,
/// including loop parameters whose initial values and backedges are masks.
/// Reverse dependencies are needed only where we cannot afford conversion.
fn heap_values(
    f: &core::Function,
    types: &[Option<IrTy>],
    operation: &impl Fn(&Op) -> &'static str,
    helpers: &Helpers,
) -> Vec<bool> {
    let successors: Vec<_> = f
        .blocks
        .iter()
        .map(|b| {
            dce::block_successors(b)
                .into_iter()
                .map(|id| id.0)
                .collect()
        })
        .collect();
    let (_, cyclic) = inline::components(&successors, &bounds::predecessors(f));
    let mut links = vec![vec![]; types.len()];
    let mut blocked = vec![];
    let mut loop_results = vec![];
    let mut uses = vec![];
    for (bi, b) in f.blocks.iter().enumerate() {
        if bi == 0 {
            blocked.extend(b.params.iter().map(|p| p.id));
        }
        for i in &b.instructions {
            let result = i.result.id;
            let known = !operation(&i.op).is_empty();
            if types[result.0].is_some() {
                if !known {
                    blocked.push(result);
                } else if cyclic[bi] && f.prelude_item().is_none() {
                    loop_results.push(result);
                }
            }
            // A predicate's result ID also represents the decision to
            // rewrite that instruction. Both operands must be masks.
            visit_op_values(&i.op, |v| {
                if types[v.0].is_some() {
                    if known {
                        links[v.0].push(result);
                    }
                    uses.push((v, known.then_some(result), cyclic[bi]));
                }
            });
        }
        let exit = &b.terminator.as_ref().unwrap().kind;
        if let Exit::Return(v) | Exit::Switch { value: v, .. } = exit
            && types[v.0].is_some()
        {
            uses.push((*v, None, cyclic[bi]));
        }
        for e in cse::edges(exit) {
            let params = &f.blocks[e.target.0].params;
            let (implicit, explicit) = params.split_at(params.len() - e.args.len());
            blocked.extend(implicit.iter().map(|p| p.id));
            for (p, &v) in explicit.iter().zip(&e.args) {
                if types[p.id.0].is_some() {
                    links[v.0].push(p.id);
                    uses.push((v, Some(p.id), cyclic[bi] && cyclic[e.target.0]));
                }
            }
        }
    }

    // Compute loop provenance before adding any reverse dependencies.
    // For a one-off constructor or an escape on each iteration, retain
    // the old closed-component rule: conversion would add work.
    let hot = propagate(&links, loop_results);
    for &(v, consumer, repeated) in &uses {
        if repeated || !hot[v.0] || !helpers.available(types[v.0].as_ref().unwrap()) {
            if let Some(result) = consumer {
                links[result.0].push(v);
            } else {
                blocked.push(v);
            }
        }
    }
    let heap = propagate(&links, blocked);
    // Trace real escapes back through post-loop edits and joins. A fork
    // needs one persistent tree at its root, so its children share AVL
    // paths. A single chain can stay scalar until its last edit.
    let mut parents = vec![vec![]; types.len()];
    let mut escapes = vec![];
    let mut direct = vec![false; types.len()];
    for &(v, consumer, repeated) in &uses {
        if repeated || heap[v.0] || !hot[v.0] {
            continue;
        }
        match consumer {
            Some(c) if !heap[c.0] => {
                if types[c.0].is_some() {
                    parents[c.0].push(v);
                }
            }
            _ => {
                direct[v.0] = true;
                escapes.push(v);
            }
        }
    }
    if escapes.len() < 2 {
        return heap;
    }
    let needed = propagate(&parents, escapes);
    let mut first = vec![None; types.len()];
    let mut boxed = vec![];
    for (child, inputs) in parents.iter().enumerate() {
        if needed[child] {
            for &v in inputs {
                let previous = *first[v.0].get_or_insert(child);
                if direct[v.0] || child != previous {
                    boxed.extend([ValueId(previous), ValueId(child)]);
                }
            }
        }
    }
    if boxed.is_empty() {
        return heap;
    }
    let derived = propagate(&links, boxed);
    heap.into_iter().zip(derived).map(|(a, b)| a || b).collect()
}

fn specialize(
    f: &mut core::Function,
    adts: &[Adt],
    names: &[&'static str],
    helpers: &mut Helpers,
) -> bool {
    // Lowering threads unchanged mutable variables through joins. Give
    // these aliases one identity even when the inliner did not run.
    let forwarded = f
        .blocks
        .iter()
        .skip(1)
        .any(|b| b.params.iter().any(|d| small(&d.ty, adts)))
        && !dce::reachable_blocks(f).contains(&false)
        && cse::forward_matching(f, |ty| small(ty, adts));
    let mut next = f
        .blocks
        .iter()
        .map(|b| b.params.len() + b.instructions.len())
        .sum::<usize>();
    let mut types = vec![None; next];
    let mut arrays = BTreeMap::new();
    for b in &f.blocks {
        for d in b
            .params
            .iter()
            .chain(b.instructions.iter().map(|i| &i.result))
        {
            if small(&d.ty, adts) {
                types[d.id.0] = Some(d.ty.clone());
            }
        }
        for i in &b.instructions {
            if let Op::Array(xs) = &i.op
                && xs.len() <= 64
            {
                arrays.insert(i.result.id, xs.clone());
            }
        }
    }
    if types.iter().all(Option::is_none) || dce::reachable_blocks(f).contains(&false) {
        return false;
    }
    let operation = |op: &Op| match op {
        Op::Call {
            target: Callee::Direct(id),
            args,
            ..
        } => match names[id.0] {
            "from_array" if !arrays.contains_key(&args[0]) => "",
            name => name,
        },
        Op::Intrinsic(ValueEq, _) => "eq",
        _ => "",
    };
    let heap = heap_values(f, &types, &operation, helpers);
    let mask: Vec<_> = types
        .iter()
        .zip(&heap)
        .map(|(ty, &blocked)| ty.is_some() && !blocked)
        .collect();
    if !mask.contains(&true) {
        return forwarded;
    }
    let mut folded_arrays = std::collections::BTreeSet::new();
    let original = f.blocks.len();
    let mut extra = vec![];
    let mut sites = share::Sites::default();
    let params: Vec<_> = f
        .blocks
        .iter()
        .map(|b| {
            b.params
                .iter()
                .map(|d| (d.id, d.ty.clone(), d.span))
                .collect::<Vec<_>>()
        })
        .collect();
    for (bi, b) in f.blocks.iter_mut().enumerate() {
        let mut cache = BTreeMap::new();
        let mut materialize =
            |v: &mut ValueId,
             out: &mut Vec<Instruction>,
             span,
             next: &mut usize,
             cache: &mut BTreeMap<ValueId, ValueId>| {
                if mask[v.0] {
                    *v = *cache.entry(*v).or_insert_with(|| {
                        let id = ValueId(*next);
                        *next += 1;
                        let ty = types[v.0].as_ref().unwrap();
                        out.push(Instruction {
                            result: Definition {
                                id,
                                ty: ty.clone(),
                                span,
                            },
                            op: helpers.call(ty, *v),
                        });
                        id
                    });
                }
            };
        for p in &mut b.params {
            if mask[p.id.0] {
                p.ty = IrTy::Int;
            }
        }
        let out = &mut b.instructions;
        for mut i in std::mem::take(out) {
            let mut eligible = mask[i.result.id.0];
            visit_op_values(&i.op, |v| eligible |= mask[v.0]);
            if !eligible || heap[i.result.id.0] || operation(&i.op).is_empty() {
                if eligible {
                    visit_op_values_mut(&mut i.op, |v| {
                        materialize(v, out, i.result.span, &mut next, &mut cache)
                    });
                }
                out.push(i);
                continue;
            }
            if mask[i.result.id.0] {
                i.result.ty = IrTy::Int;
            }
            let name = operation(&i.op);
            if name == "from_array" {
                let Op::Call { args, .. } = &i.op else {
                    unreachable!()
                };
                folded_arrays.insert(args[0]);
            }
            lower(name, &mut i, out, &mut next, &arrays);
            out.push(i);
        }
        let term = b.terminator.as_mut().unwrap();
        if let Exit::Return(v) | Exit::Switch { value: v, .. } = &mut term.kind {
            materialize(v, out, term.span, &mut next, &mut cache);
        }
        let conditional = matches!(term.kind, Exit::Branch { .. } | Exit::Switch { .. });
        for e in cse::edges_mut(&mut term.kind) {
            let target = &params[e.target.0];
            let (implicit, explicit) = target.split_at(target.len() - e.args.len());
            if !e
                .args
                .iter()
                .zip(explicit)
                .any(|(v, (p, _, _))| mask[v.0] && !mask[p.0])
            {
                continue;
            }
            if !conditional {
                for (v, (p, _, _)) in e.args.iter_mut().zip(explicit) {
                    if !mask[p.0] {
                        materialize(v, out, term.span, &mut next, &mut cache);
                    }
                }
                continue;
            }
            // Never speculate a call on an untaken edge. The new block
            // inherits the source frame/handler and forwards case payloads
            // before the explicit arguments, which already dominate it.
            let mut instructions = vec![];
            let mut local = BTreeMap::new();
            let mut args = vec![];
            let mut payload = vec![];
            for (_, ty, span) in implicit {
                let id = ValueId(next);
                next += 1;
                payload.push(Definition {
                    id,
                    ty: ty.clone(),
                    span: *span,
                });
                args.push(id);
            }
            for (mut v, (p, _, _)) in std::mem::take(&mut e.args).into_iter().zip(explicit) {
                if !mask[p.0] {
                    materialize(&mut v, &mut instructions, term.span, &mut next, &mut local);
                }
                args.push(v);
            }
            sites.record(original + extra.len(), local);
            let target = std::mem::replace(&mut e.target, BlockId(original + extra.len()));
            extra.push(BasicBlock {
                span: term.span,
                params: payload,
                instructions,
                terminator: Some(Terminator {
                    span: term.span,
                    kind: Exit::Jump(Edge { target, args }),
                }),
                unwind: b.unwind,
            });
            if !f.inline_paths.is_empty() {
                f.inline_paths.push(f.inline_paths[bi].clone());
            }
        }
        sites.record(bi, cache);
    }
    f.blocks.extend(extra);
    sites.merge(f);
    // Native DCE conservatively retains allocations with unknown depth.
    // These literals contain only unit tags. Keep any shared array and
    // always leave the element expressions in their original order.
    if !folded_arrays.is_empty() {
        let uses = dce::compute_use_counts(&f.blocks);
        for b in &mut f.blocks {
            b.instructions
                .retain(|i| uses[i.result.id.0] != 0 || !folded_arrays.contains(&i.result.id));
        }
    }
    compact_function(f);
    true
}

fn lower(
    name: &str,
    i: &mut Instruction,
    out: &mut Vec<Instruction>,
    next: &mut usize,
    arrays: &BTreeMap<ValueId, Vec<ValueId>>,
) {
    let mut emit = |op| {
        let id = ValueId(*next);
        *next += 1;
        out.push(Instruction {
            result: Definition {
                id,
                ty: IrTy::Int,
                span: i.result.span,
            },
            op,
        });
        id
    };
    let args = match &i.op {
        Op::Call { args, .. } | Op::Intrinsic(_, args) => args,
        _ => unreachable!(),
    };
    let bit = |v, emit: &mut dyn FnMut(Op) -> ValueId| {
        let ord = emit(Op::Intrinsic(EnumOrdinal, vec![v]));
        let one = emit(Op::Literal(Literal::Int(1)));
        Op::Intrinsic(IntShl, vec![one, ord])
    };
    i.op = match name {
        "empty" => Op::Literal(Literal::Int(0)),
        "single" => bit(args[0], &mut emit),
        "from_array" => {
            let mut bits = Op::Literal(Literal::Int(0));
            for &x in arrays.get(&args[0]).unwrap() {
                let prev = emit(bits);
                let word = bit(x, &mut emit);
                bits = Op::Intrinsic(IntBitOr, vec![prev, emit(word)]);
            }
            bits
        }
        "len" => Op::Intrinsic(IntPopcnt, args.clone()),
        "is_empty" => Op::Compare(Compare::Eq, args[0], emit(Op::Literal(Literal::Int(0)))),
        "eq" => Op::Compare(Compare::Eq, args[0], args[1]),
        "union" => Op::Intrinsic(IntBitOr, args.clone()),
        "intersection" => Op::Intrinsic(IntBitAnd, args.clone()),
        "symmetric_difference" => Op::Intrinsic(IntBitXor, args.clone()),
        "insert" | "contains" => {
            let word = bit(args[1], &mut emit);
            let pair = vec![args[0], emit(word)];
            if name == "insert" {
                Op::Intrinsic(IntBitOr, pair)
            } else {
                let intersection = emit(Op::Intrinsic(IntBitAnd, pair));
                Op::Compare(
                    Compare::Ne,
                    intersection,
                    emit(Op::Literal(Literal::Int(0))),
                )
            }
        }
        "remove" | "difference" | "is_subset" | "is_superset" => {
            let (x, y) = match name {
                "remove" => {
                    let word = bit(args[1], &mut emit);
                    (args[0], emit(word))
                }
                "is_superset" => (args[1], args[0]),
                _ => (args[0], args[1]),
            };
            let ones = emit(Op::Literal(Literal::Int(-1)));
            let inverse = emit(Op::Intrinsic(IntBitXor, vec![y, ones]));
            let diff = Op::Intrinsic(IntBitAnd, vec![x, inverse]);
            if name.starts_with("is_") {
                Op::Compare(Compare::Eq, emit(diff), emit(Op::Literal(Literal::Int(0))))
            } else {
                diff
            }
        }
        _ => unreachable!(),
    };
}

#[cfg(test)]
mod tests;
