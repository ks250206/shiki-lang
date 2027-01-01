//! Native CFG expansion (ADR 0422). Backends without logical inline
//! frames retain the portable leaf-only policy of ADR 0281.
use super::refusal::{self, Pass, Reason};
use super::*;
use crate::ir::{
    FnId, IrTy,
    core::{Behavior, Function, LiftedKind, TrapClass},
};
use std::collections::BTreeSet;

fn leaf(f: &Function, physical: bool) -> Option<BasicBlock> {
    // Backends attach the optimization barrier to the identity function itself.
    if matches!(
        f.signature.item.name.as_str(),
        "std::bench::black_box" | "std.bench::black_box" | "std.data::pack_nullable"
    ) {
        return None;
    }
    let [b] = f.blocks.as_slice() else {
        return None;
    };
    if f.lifted.is_some()
        || f.signature.effects.tail.is_some()
        || !f.signature.effects.operations.is_empty()
        || f.signature.params.iter().any(|p| p.local)
        || b.unwind.is_some()
        || b.instructions.len() > 16
        || !matches!(b.terminator.as_ref()?.kind, Exit::Return(_))
        || !b.instructions.iter().all(|i| {
            !matches!(i.op, Op::Environment(..))
                && (i.op.behavior() == Behavior::Total
                    || (!physical && i.op.behavior() == Behavior::MayTrap(TrapClass::Resource)))
        })
    {
        return None;
    }
    Some(clone_block(b))
}

pub(super) fn run(p: &mut Program<Function>, physical: bool) -> bool {
    let leaves: Vec<_> = p.functions.iter().map(|f| leaf(f, physical)).collect();
    let mut changed = false;
    // A leaf call from an arbitrarily deep recursive caller could still
    // fail on entry. Restrict expansion to callers entered only as roots.
    let mut referenced = vec![false; p.functions.len()];
    for i in p
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
    {
        match &i.op {
            Op::Call {
                target: Callee::Direct(id),
                ..
            }
            | Op::Closure(id, _)
            | Op::Environment(id, _) => referenced[id.0] = true,
            Op::MakeDyn { methods, .. } => {
                for id in methods {
                    referenced[id.0] = true
                }
            }
            _ => {}
        }
    }
    for (f, used) in p.functions.iter_mut().zip(referenced) {
        if used || f.blocks.is_empty() {
            continue;
        }
        if f.lifted.is_some() || f.signature.params.iter().any(|p| p.local) {
            continue;
        }
        let mut next = f
            .blocks
            .iter()
            .flat_map(|b| {
                b.params
                    .iter()
                    .chain(b.instructions.iter().map(|i| &i.result))
            })
            .map(|d| d.id.0 + 1)
            .max()
            .unwrap_or(0);
        let mut aliases = BTreeMap::new();
        // Unreachable blocks need not satisfy SSA dominance.
        let reachable = dce::reachable_blocks(f);
        for (b, live) in f.blocks.iter_mut().zip(reachable) {
            if !live {
                continue;
            }
            for inst in std::mem::take(&mut b.instructions) {
                if let Op::Call {
                    target: Callee::Direct(id),
                    args,
                    ..
                } = &inst.op
                    && inst.op.behavior() != Behavior::Effectful
                    && let Some(body) = &leaves[id.0]
                {
                    let mut ids: BTreeMap<_, _> = body
                        .params
                        .iter()
                        .zip(args)
                        .map(|(d, v)| (d.id, *v))
                        .collect();
                    for i in &body.instructions {
                        let mut copy = clone_instruction(i);
                        visit_op_values_mut(&mut copy.op, |v| *v = ids[v]);
                        copy.result.id = ValueId(next);
                        next += 1;
                        ids.insert(i.result.id, copy.result.id);
                        b.instructions.push(copy);
                    }
                    let Exit::Return(v) = body.terminator.as_ref().unwrap().kind else {
                        unreachable!()
                    };
                    aliases.insert(inst.result.id, ids[&v]);
                } else {
                    b.instructions.push(inst)
                }
            }
        }
        if aliases.is_empty() {
            continue;
        }
        // A returned argument can itself be a replaced call in a dominating
        // block. Block storage order need not be dominance order.
        let resolve = |v: &mut ValueId| {
            while let Some(&id) = aliases.get(v) {
                *v = id
            }
        };
        for b in &mut f.blocks {
            for i in &mut b.instructions {
                visit_op_values_mut(&mut i.op, resolve)
            }
            visit_exit_values_mut(&mut b.terminator.as_mut().unwrap().kind, resolve);
        }
        compact_function(f);
        changed = true;
    }
    changed
}

// Charge the expanded body, including its edges and continuation. Both the
// cumulative debit and the maximum depth apply even to previously cloned code.
const SITE: usize = 160;
const CALLER: usize = 320;
const MODULE: usize = 8192;
const DEPTH: usize = 6;

// Bounded scalar control kernels have validation branches and return
// nested aggregates. Inline the checks with their original logical frames.
fn control(f: &Function) -> bool {
    matches!(
        f.signature.item.name.as_str(),
        "std.control::pid_config"
            | "std.control::pid"
            | "std.control::kalman_1d"
            | "std.control::PidState.step"
            | "std.control::Kalman1D.predict"
            | "std.control::Kalman1D.update"
            | "std.control::PidConfig@try_from"
            | "std.control::Kalman1D@try_from"
    )
}

// Statically unrolled SIMD kernels have up to sixteen projections per
// operand. Admit the complete expression under the same bounded budget as
// control helpers so lane replacement can see all producers and consumers.
fn expanded_budget(f: &Function) -> bool {
    control(f) || crate::simd::fixed_kernel(&f.signature.item.name)
}

// Do not split a live reuse token across the new blocks, or replicate
// already versionable array loops that benefit from caller-pinned inputs.
fn unsuitable(f: &Function, config: &OptConfig) -> Option<Reason> {
    let signature = &f.signature;
    // A direct call can pass the tag alone for an owned Option. Expanding
    // this match into a Slot frame would retain even the ignored payload.
    if config.composite_calls
        && signature.result == IrTy::Bool
        && signature.params.len() == 1
        && matches!(
            f.blocks[0].terminator.as_ref().unwrap().kind,
            Exit::Switch { .. }
        )
        && f.blocks
            .iter()
            .skip(1)
            .flat_map(|b| &b.params)
            .any(|p| matches!(p.ty, IrTy::String | IrTy::Array(_) | IrTy::Adt(..)))
        && f.blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .all(|i| matches!(i.op, Op::Literal(_)))
    {
        return Some("option-tag-match");
    }
    if signature.params.iter().any(|p| p.ty == signature.result)
        && f.blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .filter(|i| {
                matches!(&i.op, Op::Variant(_, args) if args.len() > 1)
                    && i.result.ty == signature.result
            })
            .take(2)
            .count()
            > 1
    {
        return Some("rebuilds-parameter");
    }
    if signature
        .params
        .iter()
        .any(|p| matches!(p.ty, IrTy::Array(_) | IrTy::Slice(_)))
    {
        let mut calls = 0;
        let mut indexed = false;
        for i in f.blocks.iter().flat_map(|b| &b.instructions) {
            match i.op {
                Op::Call { .. } => calls += 1,
                Op::Index(..) => indexed = true,
                Op::Update { .. } => return Some("array-update"),
                _ => {}
            }
        }
        if calls > 1 {
            return Some("array-calls");
        }
        if indexed && !bounds::counted_loops(f, &bounds::predecessors(f)).is_empty() {
            return Some("versionable-loop");
        }
    }
    None
}

fn cost(f: &Function, config: &OptConfig) -> usize {
    if unsuitable(f, config).is_some() {
        return usize::MAX;
    }
    let mut size = 2;
    for b in &f.blocks {
        size += 2 + b.params.len() + b.instructions.len();
        if size > SITE && !expanded_budget(f) {
            break;
        }
        for i in &b.instructions {
            visit_op_values(&i.op, |_| size += 1);
            match &i.op {
                Op::Text(t) => size += t.len() / 16,
                Op::MakeDyn { methods, .. } => size += methods.len(),
                _ => {}
            }
        }
        let exit = &b.terminator.as_ref().unwrap().kind;
        visit_exit_values(exit, |_| size += 1);
        match exit {
            Exit::Switch { cases, .. } => size += cases.len(),
            Exit::Trap { code, message } => size += (code.len() + message.len()) / 64,
            _ => {}
        }
    }
    size
}

// Iterative Kosaraju. Include address-taken targets conservatively, even
// though only statically identified closures will ever be substituted.
fn order(p: &Program<Function>) -> (Vec<usize>, Vec<bool>) {
    let n = p.functions.len();
    let mut edges = vec![Vec::new(); n];
    let mut reverse = vec![Vec::new(); n];
    for (i, f) in p.functions.iter().enumerate() {
        for inst in f.blocks.iter().flat_map(|b| &b.instructions) {
            let targets = match &inst.op {
                Op::Call {
                    target: Callee::Direct(id),
                    ..
                }
                | Op::Closure(id, _) => std::slice::from_ref(id),
                Op::MakeDyn { methods, .. } => methods,
                _ => continue,
            };
            for id in targets {
                edges[i].push(id.0);
                reverse[id.0].push(i);
            }
        }
    }
    components(&edges, &reverse)
}

/// DFS postorder and membership in a nontrivial SCC (including self-loops).
pub(super) fn components(edges: &[Vec<usize>], reverse: &[Vec<usize>]) -> (Vec<usize>, Vec<bool>) {
    let n = edges.len();
    let mut done = vec![false; n];
    let mut post = Vec::with_capacity(n);
    for root in 0..n {
        let mut work = vec![(root, false)];
        while let Some((i, finish)) = work.pop() {
            if finish {
                post.push(i);
            } else if !std::mem::replace(&mut done[i], true) {
                work.push((i, true));
                work.extend(edges[i].iter().map(|&j| (j, false)));
            }
        }
    }
    let mut recursive = vec![false; n];
    for &root in post.iter().rev() {
        if !done[root] {
            continue;
        }
        let mut members = Vec::new();
        let mut work = vec![root];
        while let Some(i) = work.pop() {
            if std::mem::take(&mut done[i]) {
                members.push(i);
                work.extend(&reverse[i]);
            }
        }
        if members.len() > 1 || edges[root].contains(&root) {
            for i in members {
                recursive[i] = true;
            }
        }
    }
    (post, recursive)
}

// Small scalar functions and matches of the prelude (#1140). The list is
// closed: the emitter selects kernels and probes by the names of the others.
// A WgOr result keeps the failure handling of the caller, including its
// diagnostic span. SITE still limits the body, so a callback that was expanded
// into one of these first can keep the call.
pub(super) fn combinator(f: &Function) -> bool {
    let Some((_, name)) = f.prelude_item() else {
        return false;
    };
    matches!(
        name,
        "checked"
            | "code_in"
            | "int_abs"
            | "int_abs_checked"
            | "int_checked_abs"
            | "int_checked_neg"
            | "int_min"
            | "int_max"
            | "int_signum"
            | "order_clamp"
            | "overflowed"
            | "f64_clamp"
            | "f64_clamp_checked"
            | "f64_is_infinite"
            | "char_is_ascii"
            | "char_is_ascii_digit"
            | "char_is_ascii_uppercase"
            | "char_is_ascii_lowercase"
            | "char_is_ascii_alphabetic"
            | "char_is_ascii_alphanumeric"
            | "char_is_ascii_hexdigit"
            | "char_is_ascii_control"
            | "char_is_ascii_graphic"
            | "char_is_ascii_punctuation"
            | "char_is_ascii_whitespace"
            | "option_is_some"
            | "option_is_none"
            | "option_is_some_and"
            | "option_unwrap"
            | "option_unwrap_or"
            | "option_unwrap_or_else"
            | "option_unwrap_or_default"
            | "option_ok_or"
            | "option_map"
            | "option_map_or"
            | "option_and_then"
            | "option_filter"
            | "option_or"
            | "option_or_else"
            | "result_is_ok"
            | "result_is_err"
            | "result_is_ok_and"
            | "result_is_err_and"
            | "result_ok"
            | "result_err"
            | "result_unwrap"
            | "result_unwrap_err"
            | "result_unwrap_or"
            | "result_unwrap_or_else"
            | "result_unwrap_or_default"
            | "result_map"
            | "result_map_err"
            | "result_map_or"
            | "result_and_then"
            | "result_or_else"
    )
}

// The native emitter recognizes these by identity (including parallel leaves,
// sequence kernels, map probes, AD/FFI bridges and the optimization barrier).
// Other functions of the standard library expand like those of a program.
fn reserved(p: &Program<Function>, f: &Function) -> bool {
    let name = &f.signature.item.name;
    // Expand only the prelude's small accessors and conversions (issue #1140).
    // The size limits below still apply. Keep the caller's WgOr failure
    // handling (including its diagnostic span) intact.
    let small = combinator(f)
        || f.prelude_item().is_some_and(|(_, name)| {
            ["option_", "result_", "int_", "f64_", "char_"]
                .iter()
                .any(|kind| name.starts_with(kind))
                || matches!(
                    name,
                    "checked"
                        | "array_slice"
                        | "array_get"
                        | "array_first"
                        | "array_last"
                        | "array_is_empty"
                        | "string_is_empty"
                )
        });
    f.blocks.is_empty()
        || f.lifted == Some(LiftedKind::FunctionItem)
        || f.signature.params.iter().any(|p| p.local)
        || (!small
            && !control(f)
            && (name.starts_with("<prelude>::")
                || name.starts_with("std::")
                || name.starts_with("std.") && intrinsic(p, f)))
        || f.blocks
            .iter()
            .any(|b| matches!(b.terminator.as_ref().unwrap().kind, Exit::TailJump(_)))
}

#[cfg(not(target_family = "wasm"))]
fn intrinsic(p: &Program<Function>, f: &Function) -> bool {
    crate::native_codegen::intrinsic(p, f)
}

#[cfg(target_family = "wasm")]
fn intrinsic(_: &Program<Function>, _: &Function) -> bool {
    true
}

#[derive(Default)]
struct Known {
    objects: BTreeMap<ValueId, (ValueId, Vec<FnId>)>,
    closures: BTreeMap<ValueId, (FnId, ValueId)>,
    text_keys: BTreeSet<ValueId>,
    has_text_probe: bool,
    map_gets: BTreeSet<ValueId>,
    fields: BTreeMap<ValueId, Vec<ValueId>>,
    integers: BTreeMap<ValueId, i64>,
}

impl Known {
    fn record(&mut self, p: &Program<Function>, blocks: &[BasicBlock]) {
        for i in blocks.iter().flat_map(|b| &b.instructions) {
            match &i.op {
                Op::Call {
                    target: Callee::Direct(id),
                    ..
                } => {
                    let callee = &p.functions[id.0];
                    let item = callee.prelude_item().map(|(_, name)| name);
                    if matches!(item, Some("map_get" | "tree_get")) {
                        self.map_gets.insert(i.result.id);
                    }
                    if item == Some("string_substring")
                        || matches!(
                            callee.signature.item.name.as_str(),
                            "std.bytes::from_utf8"
                                | "std.octets::array_text"
                                | "std.octets::Bytes.to_utf8"
                                | "std.octets::decode"
                        )
                    {
                        self.text_keys.insert(i.result.id);
                    } else if item
                        .is_some_and(|name| name.starts_with("map_") || name == "tree_get")
                        && callee
                            .signature
                            .params
                            .get(1)
                            .is_some_and(|p| p.ty == IrTy::String)
                    {
                        self.has_text_probe = true;
                    }
                }
                Op::Literal(crate::ir::Literal::Int(n)) => {
                    self.integers.insert(i.result.id, *n);
                }
                Op::MakeDyn { value, methods } => {
                    self.objects.insert(i.result.id, (*value, methods.clone()));
                }
                Op::Closure(id, env) => {
                    self.closures.insert(i.result.id, (*id, *env));
                }
                Op::Environment(_, fields) => {
                    self.fields.insert(i.result.id, fields.clone());
                }
                _ => {}
            }
        }
    }

    // Only the defining SSA value proves a method table. In particular a
    // join, a parameter or an array element may have several implementations.
    fn devirtualize(&self, p: &Program<Function>, op: &mut Op) -> bool {
        let Op::Call { target, args, .. } = op else {
            return false;
        };
        let Callee::Dyn { receiver, method } = target else {
            return false;
        };
        let Some((value, methods)) = self.objects.get(receiver) else {
            return false;
        };
        let (_, slot) = p.functions[method.0].declaration.unwrap();
        *target = Callee::Direct(methods[slot]);
        args.insert(0, *value);
        true
    }

    // Expand only a closed scope. The bottom-up pass has already exposed
    // performs from small helpers. A remaining call, nested binding or other
    // operation may observe the dynamic evidence (including masking), so
    // leave the entire Handle installed in that case. No continuation is
    // exposed by a Core clause: its ordinary return resumes the caller.
    fn handled(&self, p: &Program<Function>, op: &Op) -> Option<(FnId, ValueId)> {
        let Op::Handle(effect, body, handler) = op else {
            return None;
        };
        let &(id, env) = self.closures.get(body)?;
        let &(clause, _) = self.closures.get(handler)?;
        let f = &p.functions[id.0];
        let handler = &p.functions[clause.0];
        if f.lifted != Some(LiftedKind::Lambda)
            || handler.lifted != Some(LiftedKind::Lambda)
            || handler.signature.effects != crate::ir::Effects::default()
            || f.blocks
                .iter()
                .flat_map(|b| &b.instructions)
                .any(|i| match i.op {
                    Op::Call { .. } | Op::Handle(..) | Op::HandleGroup(..) => true,
                    Op::Perform(e, _) => e != *effect,
                    _ => false,
                })
        {
            return None;
        }
        Some((id, env))
    }

    fn resolve(&self, p: &Program<Function>, op: &Op) -> Option<(FnId, Option<ValueId>)> {
        match op {
            Op::Handle(..) => self.handled(p, op).map(|(id, env)| (id, Some(env))),
            Op::Call {
                target: Callee::Direct(id),
                args,
                ..
            } => {
                match (p.functions[id.0].prelude_item(), args.as_slice()) {
                    // Slot probes borrow substring and UTF-8 keys across a direct unwrap.
                    (Some((_, "option_unwrap" | "result_unwrap")), [v])
                        if self.has_text_probe && self.text_keys.contains(v) =>
                    {
                        return None;
                    }
                    // Expanding a default creates a join that forgets the
                    // probe between get and insert, regardless of key type.
                    (Some((_, "option_unwrap_or")), [v, _])
                    | (Some((_, "option_unwrap_or_default")), [v])
                        if self.map_gets.contains(v) =>
                    {
                        return None;
                    }
                    _ => {}
                }
                Some((*id, None))
            }
            Op::Call {
                target: Callee::Closure(v),
                ..
            } => {
                let &(id, env) = self.closures.get(v)?;
                let f = &p.functions[id.0];
                // A named item adapter contributes no logical frame.
                match f.lifted {
                    Some(LiftedKind::FunctionItem) => Some((f.item_target()?, None)),
                    Some(LiftedKind::Lambda) => Some((id, Some(env))),
                    None => None,
                }
            }
            _ => None,
        }
    }
}

// A multi-block leaf needs a known argument to remove its guards. Only
// these candidates spend the caller's bounded constant-folding attempts.
fn fold_guarded(
    body: &Function,
    args: &[ValueId],
    known: &Known,
    attempts: &mut usize,
) -> Option<Function> {
    if *attempts == 0
        || !(2..=8).contains(&body.blocks.len())
        || body.signature.result != IrTy::Int
        || !args.iter().any(|v| known.integers.contains_key(v))
        || body.blocks.iter().any(|b| {
            b.unwind.is_some()
                || b.instructions.iter().any(|i| {
                    !matches!(
                        i.op,
                        Op::Literal(_)
                            | Op::Compare(..)
                            | Op::CheckedAdd(..)
                            | Op::CheckedSub(..)
                            | Op::CheckedMul(..)
                            | Op::Intrinsic(..)
                    ) || !matches!(i.result.ty, IrTy::Bool | IrTy::Int)
                })
        })
    {
        return None;
    }
    *attempts -= 1;
    let actuals: Vec<_> = args
        .iter()
        .map(|v| known.integers.get(v).copied())
        .collect();
    let mut copy = clone_function(body);
    if !const_fold::fold_with_args(&mut copy, true, &actuals)
        || !dce::eliminate_function_unreachable_blocks(&mut copy)
    {
        return None;
    }
    dce::eliminate(&mut copy, true);
    Some(copy)
}

// Charge a scalar leaf by the work left after any constant arguments
// remove its branches. SITE still limits the original body. MODULE pays
// for the full shape of the copy actually spliced into the caller.
// In particular, never discount nested calls, probes or recursive callers.
fn specialize(
    body: &Function,
    call: &Instruction,
    known: &Known,
    attempts: &mut usize,
) -> Option<(Function, usize)> {
    let Op::Call {
        target: Callee::Direct(id),
        args,
        ..
    } = &call.op
    else {
        return None;
    };
    if !body.inline_paths.is_empty()
        || body.signature.params.iter().any(|p| p.ty != IrTy::Int)
        || body.signature.effects != crate::ir::Effects::default()
        || call.op.behavior() == Behavior::Effectful
    {
        return None;
    }
    let mut copy = if let [entry] = body.blocks.as_slice() {
        // A mask or predicate on runtime words needs no constant argument.
        // Check the original operations before any folding or elimination.
        use crate::ir::intrinsic::Intrinsic::*;
        if entry.unwind.is_some()
            || !matches!(body.signature.result, IrTy::Int | IrTy::Bool)
            || entry.instructions.iter().any(|i| {
                !matches!(i.result.ty, IrTy::Int | IrTy::Bool)
                    || !matches!(
                        i.op,
                        Op::Literal(_)
                            | Op::Compare(..)
                            | Op::Not(_)
                            | Op::Intrinsic(IntBitAnd | IntBitOr | IntBitXor | IntPopcnt, _)
                    )
            })
        {
            return None;
        }
        clone_function(body)
    } else {
        fold_guarded(body, args, known, attempts)?
    };
    let mut work = 1; // checked entry
    for (bi, b) in copy.blocks.iter().enumerate() {
        match &b.terminator.as_ref()?.kind {
            Exit::Return(_) => {}
            Exit::Jump(e) if e.target.0 > bi && e.args.is_empty() => {}
            _ => return None,
        }
        for i in &b.instructions {
            if i.op.behavior() != Behavior::Total {
                return None;
            }
            work += usize::from(!matches!(i.op, Op::Literal(_)));
        }
    }
    if work > 8 {
        return None;
    }
    // Only the call itself can now fail or poll. Keep its exact span and
    // logical depth check, then execute the total straight-line code in
    // the caller. No branch, allocation, or nested call can observe a frame.
    let mut blocks = copy.blocks.drain(1..).collect::<Vec<_>>();
    let entry = &mut copy.blocks[0];
    for b in &mut blocks {
        entry.instructions.append(&mut b.instructions);
        entry.terminator = b.terminator.take();
    }
    entry.instructions.insert(
        0,
        Instruction {
            result: Definition {
                id: ValueId(entry.params.len() + entry.instructions.len()),
                ty: IrTy::Unit,
                span: call.result.span,
            },
            op: Op::NativeCallCheck(*id),
        },
    );
    Some((copy, work.max(6)))
}

// Keep the original SSA definition as the continuation parameter. Entry has
// no predecessors in verified Core, so substituting actuals is simultaneous,
// including repeated operands and closures passed through higher-order calls.
fn splice(
    f: &mut Function,
    bi: usize,
    at: usize,
    frame: Option<FnId>,
    body: &Function,
    env: Option<ValueId>,
    next: &mut usize,
) {
    let base = f.blocks.len();
    if f.inline_paths.is_empty() {
        f.inline_paths.resize(base, Vec::new());
    }
    let path = f.inline_paths[bi].clone();
    let b = &mut f.blocks[bi];
    let mut rest = b.instructions.split_off(at + 1);
    let call = b.instructions.pop().unwrap();
    // Literal defaults cannot trap or observe the producer. Keep them
    // outside a Result return join so it can forward each payload.
    if matches!(call.result.ty, IrTy::Adt(..))
        && matches!(rest.first().map(|i| &i.op), Some(Op::Literal(_)))
    {
        let n = rest
            .iter()
            .take_while(|i| matches!(i.op, Op::Literal(_)))
            .count();
        b.instructions.extend(rest.drain(..n));
    }
    let (args, binding) = match call.op {
        Op::Call { args, .. } => (args, None),
        Op::Handle(effect, _, handler) => (vec![], Some((effect, handler))),
        _ => unreachable!(),
    };
    let span = call.result.span;
    let unwind = b.unwind;
    let continuation = BasicBlock {
        span,
        params: vec![call.result],
        instructions: rest,
        terminator: b.terminator.replace(Terminator {
            span,
            kind: Exit::Jump(Edge {
                target: BlockId(base),
                args: vec![],
            }),
        }),
        unwind,
    };
    let mut values: BTreeMap<_, _> = body.blocks[0]
        .params
        .iter()
        .zip(env.into_iter().chain(args))
        .map(|(p, v)| (p.id, v))
        .collect();
    let mut copies: Vec<_> = body.blocks.iter().map(clone_block).collect();
    copies[0].params.clear();
    // Assign every definition first. Block storage order is not dominance order.
    for block in &mut copies {
        for d in block
            .params
            .iter_mut()
            .chain(block.instructions.iter_mut().map(|i| &mut i.result))
        {
            let fresh = ValueId(*next);
            *next += 1;
            values.insert(d.id, fresh);
            d.id = fresh;
        }
    }
    let targets: Vec<_> = (base..base + copies.len())
        .map(|k| Some(BlockId(k)))
        .collect();
    let rename = |v: &mut ValueId| *v = values[v];
    for (i, mut block) in copies.into_iter().enumerate() {
        for inst in &mut block.instructions {
            visit_op_values_mut(&mut inst.op, rename);
            // Substitute after renaming: the handler lives in the caller.
            if let Some((effect, handler)) = binding
                && let Op::Perform(e, args) = &mut inst.op
                && *e == effect
            {
                inst.op = Op::Call {
                    target: Callee::Closure(handler),
                    args: std::mem::take(args),
                    effects: crate::ir::Effects::default(),
                };
            }
        }
        let exit = &mut block.terminator.as_mut().unwrap().kind;
        visit_exit_values_mut(exit, rename);
        if let Exit::Return(v) = *exit {
            *exit = Exit::Jump(Edge {
                target: BlockId(base + targets.len()),
                args: vec![v],
            });
        } else {
            dce::remap_exit_targets(exit, &targets);
        }
        // A Resume whose own chain is exhausted propagates the pending trap
        // to exactly the same handler as a failed, unexpanded call.
        block.unwind = block.unwind.and_then(|h| targets[h.0]).or(unwind);
        let mut inner = path.clone();
        inner.extend(frame);
        inner.extend(body.inline_path(i));
        f.inline_paths.push(inner);
        f.blocks.push(block);
    }
    f.inline_paths.push(path);
    f.blocks.push(continuation);
}

// After devirtualization, project known environments directly. Keep the
// original value-depth check for captures of unbounded depth.
fn simplify_closures(f: &mut Function, known: &Known, p: &Program<Function>) {
    if known.closures.is_empty() {
        return;
    }
    let mut aliases = BTreeMap::new();
    let live = dce::reachable_blocks(f);
    for (b, reachable) in f.blocks.iter_mut().zip(live) {
        if !reachable {
            continue;
        }
        b.instructions.retain(|i| {
            if let Op::Capture(env, k) = i.op
                && let Some(fields) = known.fields.get(&env)
            {
                aliases.insert(i.result.id, fields[k.0]);
                return false;
            }
            true
        });
    }
    let resolve = |v: &mut ValueId| {
        while let Some(&a) = aliases.get(v) {
            *v = a;
        }
    };
    for b in &mut f.blocks {
        for i in &mut b.instructions {
            visit_op_values_mut(&mut i.op, resolve);
        }
        visit_exit_values_mut(&mut b.terminator.as_mut().unwrap().kind, resolve);
    }
    for closure in [true, false] {
        let uses = dce::compute_use_counts(&f.blocks);
        for b in &mut f.blocks {
            b.instructions.retain(|i| {
                let id = match i.op {
                    Op::Closure(id, _) if closure => id,
                    Op::Environment(id, _) if !closure => id,
                    _ => return true,
                };
                uses[i.result.id.0] != 0 || !p.functions[id.0].captures.iter().all(sroa::shallow)
            });
        }
    }
}

pub(super) fn cyclic_blocks(f: &Function) -> Vec<bool> {
    let successors: Vec<Vec<usize>> = f
        .blocks
        .iter()
        .map(|b| {
            dce::block_successors(b)
                .into_iter()
                .map(|id| id.0)
                .collect()
        })
        .collect();
    components(&successors, &bounds::predecessors(f)).1
}

pub(super) fn expand(p: &mut Program<Function>, config: &OptConfig) -> bool {
    let (post, recursive) = order(p);
    // The standard library and the prelude come first in the order. Their own
    // budget leaves that of the program alone.
    let mut budgets = [MODULE; 2];
    let mut changed = false;
    let mut costs: Vec<_> = p
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if recursive[i] || reserved(p, f) {
                usize::MAX
            } else {
                cost(f, config)
            }
        })
        .collect();
    let report = refusal::enabled();
    for caller in post {
        let original = &p.functions[caller];
        refusal::enter(Pass::Inline, caller, &original.signature.item.name);
        let library = original.signature.item.name.starts_with("std.");
        let shared = library || original.prelude_item().is_some();
        let remaining = &mut budgets[usize::from(shared)];
        if *remaining == 0
            || reserved(p, original)
            || !original.blocks.iter().any(|b| {
                b.instructions
                    .iter()
                    .any(|i| matches!(i.op, Op::Call { .. } | Op::Handle(..)))
            })
        {
            if report {
                let reason = if reserved(p, original) {
                    "caller-reserved"
                } else {
                    "module-budget"
                };
                refuse_calls(p, original, &cyclic_blocks(original), reason);
            }
            continue;
        }
        let mut known = Known::default();
        known.record(p, &original.blocks);
        let mut f = clone_function(original);
        let mut live = dce::reachable_blocks(&f);
        // Which blocks run in a loop of this caller, for the report only.
        let mut looped = if report { cyclic_blocks(&f) } else { vec![] };
        // A call that runs once does not pay for the copy in every program
        // that imports the module.
        if library {
            if report {
                let once = live
                    .iter()
                    .zip(&looped)
                    .map(|(live, cyclic)| *live && !cyclic);
                refuse_calls_if(p, &f, &once.collect::<Vec<_>>(), &looped, "library-cold");
            }
            for (live, cyclic) in live.iter_mut().zip(cyclic_blocks(&f)) {
                *live &= cyclic;
            }
        }
        let mut next = f
            .blocks
            .iter()
            .map(|b| b.params.len() + b.instructions.len())
            .sum();
        let expanded = original.blocks.iter().flat_map(|b| &b.instructions).any(|i| {
            matches!(i.op, Op::Call { target: Callee::Direct(g), .. } if expanded_budget(&p.functions[g.0]))
        });
        let mut budget = if recursive[caller] {
            64
        } else if expanded {
            1600
        } else {
            CALLER
        };
        let mut attempts =
            if config.const_fold && config.unreachable_blocks && config.dead_value_elim {
                64
            } else {
                0
            };
        let mut bi = 0;
        let mut devirtualized = false;
        while bi < f.blocks.len() && budget > 0 {
            if live[bi] {
                let depth = f.inline_path(bi).len() + 1;
                for at in 0..f.blocks[bi].instructions.len() {
                    let i = &mut f.blocks[bi].instructions[at];
                    devirtualized |= known.devirtualize(p, &mut i.op);
                    let Some((id, env)) = known.resolve(p, &i.op) else {
                        if report && matches!(i.op, Op::Call { .. } | Op::Handle(..)) {
                            // `resolve` keeps a known callee only for the
                            // emitter, which matches it with a text or map probe.
                            let reason = match i.op {
                                Op::Call {
                                    target: Callee::Direct(_),
                                    ..
                                } => "preserved-probe",
                                _ => "unresolved-target",
                            };
                            refuse_call(p, &i.op, reason, looped[bi]);
                        }
                        continue;
                    };
                    let price = costs[id.0];
                    let refuse = |reason| {
                        refusal::refuse(Pass::Inline, reason, || {
                            (looped[bi], p.functions[id.0].signature.item.name.clone())
                        });
                    };
                    if id.0 == caller
                        || price
                            > if expanded_budget(&p.functions[id.0]) {
                                640
                            } else {
                                SITE
                            }
                    {
                        if report {
                            let g = &p.functions[id.0];
                            refuse(if recursive[id.0] || id.0 == caller {
                                "recursive"
                            } else if reserved(p, g) {
                                "callee-reserved"
                            } else {
                                unsuitable(g, config).unwrap_or("callee-too-large")
                            });
                        }
                        continue;
                    }
                    let body = &p.functions[id.0];
                    if depth > DEPTH || body.inline_paths.iter().any(|v| depth + v.len() > DEPTH) {
                        refuse("inline-depth");
                        continue;
                    }
                    let specialized = if recursive[caller] {
                        None
                    } else {
                        specialize(body, i, &known, &mut attempts)
                    };
                    // Leave part of the program budget for total leaves in
                    // later callers. A single remaining call can block a loop.
                    let word_leaf = specialized.is_some() && body.blocks.len() == 1;
                    let available = if shared || word_leaf {
                        *remaining
                    } else {
                        remaining.saturating_sub(MODULE / 8)
                    };
                    let frame = specialized.is_none().then_some(id);
                    let (body, debit, module_debit) = match &specialized {
                        Some((copy, work)) => (copy, *work, cost(copy, config).max(*work)),
                        None => (body, price, price),
                    };
                    if debit > budget || module_debit > available {
                        refuse(if debit > budget {
                            "caller-budget"
                        } else if module_debit <= *remaining {
                            "module-reserve"
                        } else {
                            "module-budget"
                        });
                        continue;
                    }
                    refusal::accept(Pass::Inline);
                    let base = f.blocks.len();
                    splice(&mut f, bi, at, frame, body, env, &mut next);
                    known.record(p, &f.blocks[base..base + body.blocks.len()]);
                    live.extend(dce::reachable_blocks(body));
                    live.push(true);
                    if report {
                        // A copy runs as often as its call, or more often.
                        let outer = looped[bi];
                        looped.extend(cyclic_blocks(body).into_iter().map(|b| b || outer));
                        looped.push(outer);
                    }
                    budget -= debit;
                    *remaining -= module_debit;
                    break;
                }
            }
            bi += 1;
        }
        // An exhausted budget ends the walk before these blocks.
        if report && bi < f.blocks.len() {
            let rest: Vec<_> = live
                .iter()
                .enumerate()
                .map(|(k, l)| *l && k >= bi)
                .collect();
            refuse_calls_if(p, &f, &rest, &looped, "caller-budget");
        }
        if !devirtualized && f.blocks.len() == original.blocks.len() {
            continue;
        }
        if config.escape_analysis {
            simplify_closures(&mut f, &known, p);
        }
        // A callee with no return can strand the continuation's Resume
        // outside any reachable handler, even when ordinary DCE is off.
        if !dce::eliminate_function_unreachable_blocks(&mut f) {
            compact_function(&mut f);
        }
        if !recursive[caller] {
            costs[caller] = cost(&f, config);
        }
        changed = true;
        p.functions[caller] = f;
    }
    for (name, left) in ["inline-program", "inline-library"]
        .into_iter()
        .zip(budgets)
    {
        refusal::budget(name, MODULE - left, MODULE);
    }
    changed
}

/// Report a call that keeps its frame.
fn refuse_call(p: &Program<Function>, op: &Op, reason: Reason, looped: bool) {
    refusal::refuse(Pass::Inline, reason, || {
        let callee = match op {
            Op::Call {
                target: Callee::Direct(id) | Callee::Dyn { method: id, .. },
                ..
            } => p.functions[id.0].signature.item.name.clone(),
            Op::Handle(..) => "<handle>".into(),
            _ => "<closure>".into(),
        };
        (looped, callee)
    });
}

fn refuse_calls(p: &Program<Function>, f: &Function, looped: &[bool], reason: Reason) {
    refuse_calls_if(p, f, &dce::reachable_blocks(f), looped, reason);
}

fn refuse_calls_if(
    p: &Program<Function>,
    f: &Function,
    chosen: &[bool],
    looped: &[bool],
    reason: Reason,
) {
    refusal::working();
    for (b, block) in f.blocks.iter().enumerate().filter(|(b, _)| chosen[*b]) {
        for i in &block.instructions {
            if matches!(i.op, Op::Call { .. } | Op::Handle(..)) {
                refuse_call(p, &i.op, reason, looped[b]);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn only_total_word_leaves_share_the_callers_path() {
    let ast = shiki_syntax::parse(
        "fn valid(x: Int) -> Bool { x < 256 }
         fn inc(x: Int) -> Int { x + 1 }
         fn check_word(x: Int) -> Bool { valid(inc(x)) }",
    )
    .unwrap();
    let checked = crate::check(&ast).unwrap();
    let mut p = crate::ir::lower_checked_to_core(&checked).unwrap();
    // Total leaves need no folding trials, even with a zero attempt budget.
    let mut config = OptConfig::all();
    config.const_fold = false;
    assert!(expand(&mut p, &config));
    verify(&p).unwrap();
    let f = &p.functions[2];
    let path = |op: fn(&Op) -> bool| {
        let block = f
            .blocks
            .iter()
            .position(|b| b.instructions.iter().any(|i| op(&i.op)))
            .unwrap();
        f.inline_path(block)
    };
    assert!(path(|op| matches!(op, Op::Compare(..))).is_empty());
    assert!(path(|op| matches!(op, Op::NativeCallCheck(FnId(0)))).is_empty());
    assert_eq!(path(|op| matches!(op, Op::CheckedAdd(..))), &[FnId(1)]);
}
