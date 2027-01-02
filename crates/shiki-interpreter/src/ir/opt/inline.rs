//! Native CFG expansion (ADR 0422). Backends without logical inline
//! frames retain the portable leaf-only policy of ADR 0281.
use super::refusal::{self, Pass, Reason};
use super::*;
use crate::ir::{
    FnId, IrTy,
    core::{Behavior, Function, LiftedKind, TrapClass},
};
use std::{collections::BTreeSet, rc::Rc};

mod updates;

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
const DEPTH: usize = 6;
// All copies in a small program may cost this much. A larger one may add SHARE
// percent of its own cost, so that its modules expand like they do alone
// (#1253), but never more than HARD_CAP. The loops of the 50 LangArena tasks in
// one binary need 20 to 30 percent, and 50 is no faster than 40.
const MODULE: usize = 8192;
const SHARE: usize = 40;
const HARD_CAP: usize = 131_072;
// If the calls of one loop depth exceed the module budget, they expand in this
// order of price, so that many small copies win over a few large ones.
const PRICES: [usize; 4] = [SITE / 8, SITE / 4, SITE / 2, usize::MAX];
// Calls that run once leave this part of the module budget, 1 / RESERVE, for
// tiny leaves in later callers. Calls in loops may spend it: a single remaining
// call can block a loop.
const RESERVE: usize = 8;
// The work of a tiny leaf, without the literals and fields that it reads.
const TINY: usize = 8;
// A specialized leaf debits its caller only for the work that it leaves, so
// CALLER alone does not bound the copies. One caller adds at most this much.
const GROWTH: usize = 4 * CALLER;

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
                _ => {}
            }
        }
        if updates_parameter(f) {
            return Some("array-update");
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

/// Whether `f` replaces elements of an array that it got as an argument. An
/// array inside a record, or one that `f` makes itself, has no owner in the
/// call to pass on, so a copy of its update is as good as the original (#1269).
fn updates_parameter(f: &Function) -> bool {
    let mut names: BTreeSet<ValueId> = f.blocks[0]
        .params
        .iter()
        .filter(|p| matches!(p.ty, IrTy::Array(_) | IrTy::Slice(_)))
        .map(|p| p.id)
        .collect();
    loop {
        let known = names.len();
        for b in &f.blocks {
            for i in &b.instructions {
                match i.op {
                    Op::Update { source, .. } if names.contains(&source) => return true,
                    Op::Push(source, _) if names.contains(&source) => {
                        names.insert(i.result.id);
                    }
                    _ => {}
                }
            }
            for e in cse::edges(&b.terminator.as_ref().unwrap().kind) {
                // The fields of a variant come first.
                let params = &f.blocks[e.target.0].params;
                let payload = params.len() - e.args.len();
                let args = params[payload..].iter().zip(&e.args);
                let passed = args.filter(|(_, v)| names.contains(v));
                let passed: Vec<_> = passed.map(|(p, _)| p.id).collect();
                names.extend(passed);
            }
        }
        if names.len() == known {
            return false;
        }
    }
}

fn cost(f: &Function, config: &OptConfig) -> usize {
    if unsuitable(f, config).is_some() {
        return usize::MAX;
    }
    weigh(f, if expanded_budget(f) { usize::MAX } else { SITE })
}

/// The size of a function in the units of every budget here: its blocks,
/// instructions and operands. Above `limit` the exact size does not matter.
fn weigh(f: &Function, limit: usize) -> usize {
    weigh_blocks(&f.blocks, limit)
}

fn weigh_blocks<'a>(blocks: impl IntoIterator<Item = &'a BasicBlock>, limit: usize) -> usize {
    let mut size = 2;
    for b in blocks {
        size += 2 + b.params.len() + b.instructions.len();
        if size > limit {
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

/// What all copies in functions of this total cost may cost together. The result
/// depends on nothing but the program.
fn module_budget(size: usize) -> usize {
    (size.saturating_mul(SHARE) / 100).clamp(MODULE, HARD_CAP)
}

/// The cost of the program and of the standard library. Each budget follows the
/// code that spends it, except for the prelude: it is part of every program.
/// Only blocks that can run count, so dead code does not pay for copies.
fn sizes(p: &Program<Function>) -> [usize; 2] {
    let mut sizes = [0; 2];
    for f in p.functions.iter().filter(|f| f.prelude_item().is_none()) {
        let live = dce::reachable_blocks(f);
        let blocks = f.blocks.iter().zip(live).filter(|(_, live)| *live);
        sizes[usize::from(library(f))] += weigh_blocks(blocks.map(|(b, _)| b), usize::MAX);
    }
    sizes
}

/// Whether `f` is one short block that calls nothing. Its copy takes about as
/// much code as the call and the frame that it replaces.
fn tiny(f: &Function) -> bool {
    let [b] = f.blocks.as_slice() else {
        return false;
    };
    let free = |op: &Op| matches!(op, Op::Literal(_) | Op::Field(..));
    b.unwind.is_none()
        && matches!(b.terminator.as_ref().unwrap().kind, Exit::Return(_))
        && weigh(f, SITE / 4) <= SITE / 4
        && b.instructions.iter().filter(|i| !free(&i.op)).count() <= TINY
        && b.instructions.iter().all(|i| {
            !matches!(
                i.op,
                Op::Call { .. }
                    | Op::Handle(..)
                    | Op::HandleGroup(..)
                    | Op::Perform(..)
                    | Op::Closure(..)
                    | Op::Environment(..)
                    | Op::MakeDyn { .. }
            )
        })
}

/// What a copy of a tiny leaf adds to its caller. The entry, the return and the
/// parameters are in `price`, but not in the copy, and the call with its
/// arguments goes away. Even a free copy costs 1, so that the budget ends.
fn net(body: &Function, price: usize) -> usize {
    price
        .saturating_sub(6 + 2 * body.blocks[0].params.len())
        .max(1)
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
    let (post, cycles) = cycles(edges, reverse);
    (post, cycles.iter().map(Option::is_some).collect())
}

/// DFS postorder and the nontrivial SCC of each node, named by one member.
pub(crate) fn cycles(
    edges: &[Vec<usize>],
    reverse: &[Vec<usize>],
) -> (Vec<usize>, Vec<Option<usize>>) {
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
    let mut cycles = vec![None; n];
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
                cycles[i] = Some(root);
            }
        }
    }
    (post, cycles)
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
            | "array_with_capacity"
            | "string_with_capacity"
            | "string_push_char"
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

/// Prelude functions whose `Some` and `None` meet in one join, which the match
/// of the caller then splits again. SROA may route each of them to its arm.
pub(super) fn constructs(f: &Function) -> bool {
    combinator(f)
        || f.prelude_item()
            .is_some_and(|(_, name)| name == "array_pop")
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
                        | "array_pop"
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

fn successors(f: &Function) -> Vec<Vec<usize>> {
    f.blocks
        .iter()
        .map(|b| {
            dce::block_successors(b)
                .into_iter()
                .map(|id| id.0)
                .collect()
        })
        .collect()
}

pub(super) fn cyclic_blocks(f: &Function) -> Vec<bool> {
    components(&successors(f), &bounds::predecessors(f)).1
}

/// The number of loops around each block, see `nesting`.
pub(super) fn loop_depths(f: &Function) -> Vec<usize> {
    nesting(successors(f), bounds::predecessors(f))
}

/// Intervals of a preorder over the dominator tree, so that each query takes
/// constant time.
pub(super) struct Dominance {
    /// The reachable nodes, every dominator before the nodes below it.
    order: Vec<usize>,
    /// The first and last position in `order` of the subtree of each node.
    spans: Vec<Option<(usize, usize)>>,
}

impl Dominance {
    pub(super) fn new(edges: &[Vec<usize>]) -> Self {
        let up = crate::ir::verify::dominators_of(edges);
        let mut below = vec![Vec::new(); up.len()];
        let mut work = Vec::new();
        for (node, up) in up.iter().enumerate() {
            match up {
                Some(up) if *up == node => work.push(node),
                Some(up) => below[*up].push(node),
                None => {}
            }
        }
        let mut order = Vec::with_capacity(up.len());
        let mut spans = vec![None; up.len()];
        while let Some(node) = work.pop() {
            spans[node] = Some((order.len(), order.len()));
            order.push(node);
            work.extend(&below[node]);
        }
        for &node in order.iter().rev() {
            if let (Some((_, end)), Some(up)) = (spans[node], up[node])
                && let Some((_, last)) = &mut spans[up]
            {
                *last = end.max(*last);
            }
        }
        Self { order, spans }
    }

    pub(super) fn dominates(&self, above: usize, node: usize) -> bool {
        matches!(
            (self.spans[above], self.spans[node]),
            (Some((first, last)), Some((at, _))) if (first..=last).contains(&at)
        )
    }
}

/// The number of loops around each node of a graph with entry 0, in almost
/// linear time. A loop is a natural loop, or a cycle with several entries.
/// Such a cycle counts as one, also if it has others of its kind inside.
fn nesting(mut successors: Vec<Vec<usize>>, mut predecessors: Vec<Vec<usize>>) -> Vec<usize> {
    let n = successors.len();
    if !components(&successors, &predecessors).1.contains(&true) {
        return vec![0; n];
    }
    let dominance = Dominance::new(&successors);
    // Inner headers come first. A finished loop is only its header to the loops
    // around it, so each node joins at most one loop here.
    let mut header = vec![false; n];
    let mut around = vec![None; n];
    let mut merged: Vec<_> = (0..n).collect();
    for &h in dominance.order.iter().rev() {
        let latches = predecessors[h].iter().copied();
        let mut work: Vec<_> = latches.filter(|&b| dominance.dominates(h, b)).collect();
        header[h] = !work.is_empty();
        while let Some(mut b) = work.pop() {
            while merged[b] != b {
                merged[b] = merged[merged[b]];
                b = merged[b];
            }
            if b != h && dominance.spans[b].is_some() {
                merged[b] = h;
                around[b] = Some(h);
                work.extend(&predecessors[b]);
            }
        }
    }
    // Without the back edges of natural loops, only the other cycles remain.
    for b in 0..n {
        successors[b].retain(|&to| !dominance.dominates(to, b));
        predecessors[b].retain(|&from| !dominance.dominates(b, from));
    }
    let cycles = cycles(&successors, &predecessors).1;
    let mut depths: Vec<_> = cycles.iter().map(|c| usize::from(c.is_some())).collect();
    for &b in &dominance.order {
        if let Some(h) = around[b] {
            // A cycle through the header is around the whole natural loop.
            if cycles[b] == cycles[h] {
                depths[b] = 0;
            }
            depths[b] += depths[h];
        }
        depths[b] += usize::from(header[b]);
    }
    depths
}

/// The calls of one function that are inside the same number of its loops.
struct Visit {
    caller: usize,
    depth: usize,
}

/// What one caller may still add, over all of its loop depths.
#[derive(Clone)]
struct Room {
    /// Work left in the caller.
    budget: usize,
    /// Copied code, in the units of `cost`.
    growth: usize,
    attempts: usize,
}

#[derive(Clone)]
struct Expansion<'a> {
    config: &'a OptConfig,
    recursive: &'a [bool],
    costs: Vec<usize>,
    rooms: Vec<Room>,
    /// The loop depths of the blocks of each function, until its CFG changes.
    loops: Vec<Option<Rc<[usize]>>>,
    /// The standard library and the prelude come first in the order. Their
    /// own budget leaves that of the program alone.
    budgets: [usize; 2],
    limits: [usize; 2],
    /// Whether a call fits its caller, but not the budget of the module.
    pressed: bool,
}

pub(super) fn expand(p: &mut Program<Function>, config: &OptConfig) -> bool {
    let (post, recursive) = order(p);
    let closed: Vec<_> = p.functions.iter().map(|f| reserved(p, f)).collect();
    let costs = p
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if recursive[i] || closed[i] {
                usize::MAX
            } else {
                cost(f, config)
            }
        })
        .collect();
    let rooms = p
        .functions
        .iter()
        .zip(&recursive)
        .map(|(f, &recursive)| {
            let expanded = f.blocks.iter().flat_map(|b| &b.instructions).any(|i| {
                matches!(i.op, Op::Call { target: Callee::Direct(g), .. } if expanded_budget(&p.functions[g.0]))
            });
            let budget = if recursive {
                64
            } else if expanded {
                1600
            } else {
                CALLER
            };
            Room {
                budget,
                growth: budget.max(GROWTH),
                attempts: if config.const_fold
                    && config.unreachable_blocks
                    && config.dead_value_elim
                {
                    64
                } else {
                    0
                },
            }
        })
        .collect();
    let limits = sizes(p).map(module_budget);
    let mut expansion = Expansion {
        config,
        recursive: &recursive,
        costs,
        rooms,
        loops: vec![None; p.functions.len()],
        budgets: limits,
        limits,
        pressed: false,
    };
    if refusal::enabled() {
        for &caller in &post {
            expansion.survey(p, caller, &closed);
        }
    }
    let visits = expansion.visits(p, &post, &closed);
    let mut changed = expansion.spend(p, visits);
    if config.escape_analysis {
        changed |= expansion.updates(p, &post, &closed);
    }
    for (name, k) in [("inline-program", 0), ("inline-library", 1)] {
        let limit = limits[k];
        refusal::budget(name, limit - expansion.budgets[k], limit);
    }
    changed
}

/// Whether `f` is of the standard library, in the spelling of the bridge or of
/// the Rust frontend. The prelude is apart, also as `std::wasmgc_prelude`.
fn library(f: &Function) -> bool {
    let name = &f.signature.item.name;
    (name.starts_with("std.") || name.starts_with("std::")) && f.prelude_item().is_none()
}

fn shared(f: &Function) -> bool {
    library(f) || f.prelude_item().is_some()
}

/// The largest price of a call, before any specialization.
fn site(f: &Function) -> usize {
    if expanded_budget(f) { 640 } else { SITE }
}

fn blocks_with<'a>(
    f: &'a Function,
    call: impl Fn(&Op) -> bool + 'a,
) -> impl Iterator<Item = usize> + 'a {
    let blocks = f.blocks.iter().enumerate();
    blocks.filter_map(move |(k, b)| b.instructions.iter().any(|i| call(&i.op)).then_some(k))
}

impl Expansion<'_> {
    fn loops(&mut self, p: &Program<Function>, f: usize) -> Rc<[usize]> {
        self.loops[f]
            .get_or_insert_with(|| loop_depths(&p.functions[f]).into())
            .clone()
    }

    /// Every visit, callees before callers, and the deepest loops of each
    /// caller first.
    fn visits(&mut self, p: &Program<Function>, post: &[usize], closed: &[bool]) -> Vec<Visit> {
        let mut visits = Vec::new();
        for &caller in post.iter().filter(|&&caller| !closed[caller]) {
            let f = &p.functions[caller];
            // Without any call that can expand, the loops do not matter.
            let recursive = self.recursive;
            let open = |op: &Op| match op {
                Op::Call {
                    target: Callee::Direct(id),
                    ..
                } => !recursive[id.0] && !closed[id.0],
                _ => true,
            };
            let call = |op: &Op| matches!(op, Op::Call { .. } | Op::Handle(..));
            if blocks_with(f, |op| call(op) && open(op)).next().is_none() {
                continue;
            }
            let loops = self.loops(p, caller);
            let mut depths: BTreeSet<_> = blocks_with(f, call).map(|b| loops[b]).collect();
            // A library call that runs once does not pay for the copy in every
            // program that imports the module.
            if library(f) {
                depths.remove(&0);
            }
            let depths = depths.into_iter().rev();
            visits.extend(depths.map(|depth| Visit { caller, depth }));
        }
        visits
    }

    fn spend(&mut self, p: &mut Program<Function>, visits: Vec<Visit>) -> bool {
        if let Some(changed) = self.complete(p, &visits) {
            return changed;
        }
        // The module budget cannot take every call. Spend it on the deepest loops
        // first, and on the calls outside of loops last.
        let mut tiers = BTreeMap::<_, Vec<_>>::new();
        for visit in visits {
            tiers
                .entry(std::cmp::Reverse(visit.depth))
                .or_default()
                .push(visit);
        }
        let mut changed = false;
        for visits in tiers.into_values() {
            if let Some(grown) = self.complete(p, &visits) {
                changed |= grown;
                continue;
            }
            for limit in PRICES {
                for visit in &visits {
                    changed |= self.grow(p, visit, limit).is_some();
                }
            }
        }
        changed
    }

    /// Start the report of a function with what holds before any visit. Each
    /// visit then replaces its refusals.
    fn survey(&mut self, p: &Program<Function>, caller: usize, closed: &[bool]) {
        let f = &p.functions[caller];
        refusal::enter(Pass::Inline, caller, &f.signature.item.name);
        let loops = self.loops(p, caller);
        let live = dce::reachable_blocks(f);
        if closed[caller] {
            let looped: Vec<_> = loops.iter().map(|&depth| depth > 0).collect();
            return refuse_calls(p, f, &live, &looped, "caller-reserved");
        }
        let mut known = Known::default();
        known.record(p, &f.blocks);
        for (b, block) in f.blocks.iter().enumerate().filter(|(b, _)| live[*b]) {
            for i in &block.instructions {
                if !matches!(i.op, Op::Call { .. } | Op::Handle(..)) {
                    continue;
                }
                let reason = if loops[b] == 0 && library(f) {
                    unvisited(f)
                } else {
                    match known.resolve(p, &i.op) {
                        Some((id, _)) => {
                            let recursive = self.recursive[id.0] || id.0 == caller;
                            expensive(p, self.config, id, self.costs[id.0], recursive)
                        }
                        None => unresolved(&i.op),
                    }
                };
                refuse_call(p, &i.op, reason, loops[b] > 0);
            }
        }
    }

    /// Expand all of these calls, or none if the module budget refuses one.
    fn complete(&mut self, p: &mut Program<Function>, visits: &[Visit]) -> Option<bool> {
        let before = self.clone();
        let report = refusal::save();
        self.pressed = false;
        let mut originals = Vec::new();
        for visit in visits {
            if let Some(original) = self.grow(p, visit, usize::MAX) {
                originals.push((visit.caller, original));
            }
            if self.pressed {
                for (caller, original) in originals.into_iter().rev() {
                    p.functions[caller] = original;
                }
                *self = before;
                refusal::restore(report);
                return None;
            }
        }
        Some(!originals.is_empty())
    }

    /// Expand the calls of a visit, those in deeper loops that were refused
    /// before, and those that the copies bring with them. A call costs at most
    /// `limit`. Returns the original of a function that changes.
    fn grow(
        &mut self,
        p: &mut Program<Function>,
        &Visit { caller, depth }: &Visit,
        limit: usize,
    ) -> Option<Function> {
        if self.rooms[caller].budget == 0 {
            return None;
        }
        let recursive = self.recursive[caller];
        let original = &p.functions[caller];
        let loops = self.loops(p, caller);
        let costs = &self.costs;
        let affordable = |op: &Op| match op {
            Op::Call {
                target: Callee::Direct(id),
                ..
            } => costs[id.0] <= site(&p.functions[id.0]).min(limit),
            op => matches!(op, Op::Call { .. } | Op::Handle(..)),
        };
        let report = refusal::enabled();
        // A report also wants the reasons of a walk that changes nothing.
        if !report && !blocks_with(original, affordable).any(|b| loops[b] >= depth) {
            return None;
        }
        let shared = shared(original);
        let remaining = &mut self.budgets[usize::from(shared)];
        let reserve = self.limits[usize::from(shared)] / RESERVE;
        let room = &mut self.rooms[caller];
        let mut known = Known::default();
        known.record(p, &original.blocks);
        let mut f = clone_function(original);
        let mut live = dce::reachable_blocks(&f);
        // Which blocks run in a loop, either of this caller or of a copy.
        let mut looped: Vec<_> = loops.iter().map(|&depth| depth > 0).collect();
        if report {
            // This walk sees again what earlier ones of this caller refused.
            refusal::revisit(Pass::Inline, caller);
            let outside = live.iter().zip(loops.iter());
            let outside: Vec<_> = outside.map(|(live, own)| *live && *own < depth).collect();
            refuse_calls(p, &f, &outside, &looped, unvisited(original));
        }
        for (live, own) in live.iter_mut().zip(loops.iter()) {
            *live &= *own >= depth;
        }
        let mut next = f
            .blocks
            .iter()
            .map(|b| b.params.len() + b.instructions.len())
            .sum();
        let mut bi = 0;
        let mut devirtualized = false;
        while bi < f.blocks.len() && room.budget > 0 {
            if live[bi] {
                let depth = f.inline_path(bi).len() + 1;
                for at in 0..f.blocks[bi].instructions.len() {
                    let i = &mut f.blocks[bi].instructions[at];
                    devirtualized |= known.devirtualize(p, &mut i.op);
                    let Some((id, env)) = known.resolve(p, &i.op) else {
                        if report && matches!(i.op, Op::Call { .. } | Op::Handle(..)) {
                            refuse_call(p, &i.op, unresolved(&i.op), looped[bi]);
                        }
                        continue;
                    };
                    let price = self.costs[id.0];
                    let refuse = |reason| {
                        refusal::refuse(Pass::Inline, reason, || {
                            (looped[bi], p.functions[id.0].signature.item.name.clone())
                        });
                    };
                    if id.0 == caller || price > site(&p.functions[id.0]).min(limit) {
                        refuse(refusal::explain(|| {
                            let recursive = self.recursive[id.0] || id.0 == caller;
                            expensive(p, self.config, id, price, recursive)
                        }));
                        continue;
                    }
                    let body = &p.functions[id.0];
                    if depth > DEPTH || body.inline_paths.iter().any(|v| depth + v.len() > DEPTH) {
                        refuse("inline-depth");
                        continue;
                    }
                    let specialized = if recursive {
                        None
                    } else {
                        specialize(body, i, &known, &mut room.attempts)
                    };
                    let word_leaf = specialized.is_some() && body.blocks.len() == 1;
                    let tiny = tiny(body);
                    let available = if shared || word_leaf || tiny || looped[bi] {
                        *remaining
                    } else {
                        remaining.saturating_sub(reserve)
                    };
                    let frame = specialized.is_none().then_some(id);
                    let (body, debit, copied) = match &specialized {
                        Some((copy, work)) => (copy, *work, cost(copy, self.config).max(*work)),
                        None => (body, price, price),
                    };
                    if debit > room.budget || copied > room.growth {
                        refuse(if debit > room.budget {
                            "caller-budget"
                        } else {
                            "caller-growth"
                        });
                        continue;
                    }
                    let module_debit = if tiny { net(body, copied) } else { copied };
                    if module_debit > available {
                        refuse(if module_debit <= *remaining {
                            "module-reserve"
                        } else {
                            "module-budget"
                        });
                        self.pressed = true;
                        continue;
                    }
                    refusal::accept(Pass::Inline);
                    let base = f.blocks.len();
                    splice(&mut f, bi, at, frame, body, env, &mut next);
                    known.record(p, &f.blocks[base..base + body.blocks.len()]);
                    live.extend(dce::reachable_blocks(body));
                    live.push(true);
                    // A copy runs as often as its call, or more often.
                    let outer = looped[bi];
                    if outer || body.blocks.len() == 1 {
                        looped.resize(base + body.blocks.len(), outer);
                    } else {
                        let own = self.loops[id.0].get_or_insert_with(|| loop_depths(body).into());
                        looped.extend(own.iter().map(|&depth| depth > 0));
                    }
                    looped.push(outer);
                    room.budget -= debit;
                    room.growth -= copied;
                    *remaining -= module_debit;
                    break;
                }
            }
            bi += 1;
        }
        // An exhausted budget ends the walk before these blocks.
        if report && bi < f.blocks.len() {
            let rest = live.iter().enumerate();
            let rest: Vec<_> = rest.map(|(k, live)| *live && k >= bi).collect();
            refuse_calls(p, &f, &rest, &looped, "caller-budget");
        }
        let grown = f.blocks.len() != original.blocks.len();
        if !devirtualized && !grown {
            return None;
        }
        if self.config.escape_analysis {
            simplify_closures(&mut f, &known, p);
        }
        // A callee with no return can strand the continuation's Resume
        // outside any reachable handler, even when ordinary DCE is off.
        let removed = dce::eliminate_function_unreachable_blocks(&mut f);
        if !removed {
            compact_function(&mut f);
        }
        if grown || removed {
            self.loops[caller] = None;
        }
        if !recursive {
            self.costs[caller] = cost(&f, self.config);
        }
        Some(std::mem::replace(&mut p.functions[caller], f))
    }
}

/// Why a visit leaves the calls outside of its loops alone. Those of a program
/// have a later visit, which replaces this unless the caller has no budget then.
fn unvisited(f: &Function) -> Reason {
    if library(f) {
        "library-cold"
    } else {
        "caller-budget"
    }
}

/// `resolve` keeps a known callee only for the emitter, which matches it with a
/// text or map probe.
fn unresolved(op: &Op) -> Reason {
    match op {
        Op::Call {
            target: Callee::Direct(_),
            ..
        } => "preserved-probe",
        _ => "unresolved-target",
    }
}

/// Why `price` is too high for a call of `id`.
fn expensive(
    p: &Program<Function>,
    config: &OptConfig,
    id: FnId,
    price: usize,
    recursive: bool,
) -> Reason {
    let g = &p.functions[id.0];
    if recursive {
        "recursive"
    } else if reserved(p, g) {
        "callee-reserved"
    } else if price <= site(g) {
        // Cheaper calls go first. A later visit accepts this price, unless the
        // caller has no budget then.
        "caller-budget"
    } else {
        unsuitable(g, config).unwrap_or("callee-too-large")
    }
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

fn refuse_calls(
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
fn lowered(src: &str) -> Program<Function> {
    let ast = shiki_syntax::parse(src).unwrap();
    let checked = crate::check(&ast).unwrap();
    crate::ir::lower_checked_to_core(&checked).unwrap()
}

#[cfg(test)]
#[test]
fn module_budgets_follow_the_program_up_to_a_cap() {
    let small = MODULE * 100 / SHARE;
    assert_eq!(module_budget(0), MODULE);
    assert_eq!(module_budget(small), MODULE);
    assert_eq!(module_budget(4 * small), 4 * MODULE);
    assert_eq!(module_budget(HARD_CAP * 100 / SHARE), HARD_CAP);
    assert_eq!(module_budget(usize::MAX), HARD_CAP);
}

#[cfg(test)]
#[test]
fn tiny_leaves_are_short_and_call_nothing() {
    let p = lowered(
        "struct V { x: Int, y: Int, z: Int }
         fn inc(x: Int) -> Int { x + 1 }
         fn same(x: Int) -> Int { x }
         fn dot(a: V, b: V) -> Int { a.x * b.x + a.y * b.y + a.z * b.z }
         fn eight(x: Int) -> Int { x + x + x + x + x + x + x + x + x }
         fn nine(x: Int) -> Int { x + x + x + x + x + x + x + x + x + x }
         fn wide(x: Int) -> Array[Int] {
           [x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x]
         }
         fn calls(x: Int) -> Int { inc(x) }
         fn branches(x: Int) -> Int { if x > 1 { x } else { 1 } }
         fn repeats(x: Int) -> Int { repeats(x) }",
    );
    for (name, added) in [
        ("inc", Some(2)),
        ("same", Some(1)), // Less than the call, but not free.
        ("dot", Some(24)),
        ("eight", Some(22)),
        ("nine", None),
        ("wide", None),
        ("calls", None),
        ("branches", None),
        ("repeats", None),
    ] {
        let mut all = p.functions.iter();
        let f = all.find(|f| f.signature.item.name == name).unwrap();
        assert_eq!(tiny(f).then(|| net(f, weigh(f, SITE))), added, "{name}");
    }
}

/// Append a block that no edge enters, with a constant of cost `1 << 16`.
#[cfg(test)]
fn push_dead_block(f: &mut Function) -> BlockId {
    let values = f
        .blocks
        .iter()
        .map(|b| b.params.len() + b.instructions.len());
    let id = ValueId(values.sum());
    let span = f.blocks[0].span;
    f.blocks.push(BasicBlock {
        span,
        params: vec![],
        instructions: vec![Instruction {
            result: Definition {
                id,
                ty: IrTy::String,
                span,
            },
            op: Op::Text("x".repeat(16 << 16)),
        }],
        terminator: Some(Terminator {
            kind: Exit::Unreachable,
            span,
        }),
        unwind: None,
    });
    BlockId(f.blocks.len() - 1)
}

#[cfg(test)]
#[test]
fn unreachable_blocks_do_not_raise_the_budget() {
    let calls = "    s = pick(s)\n".repeat(30);
    let src = format!(
        "fn pick(x: Int) -> Int {{ if x > 9 {{ x - 9 }} else {{ x + 1 }} }}
fn task(x: Int) -> Int {{
  let mut s = x
  for _ in 0..<9 {{
{calls}  }}
  s
}}
"
    );
    let build = || {
        let mut p = lowered(&src);
        for _ in 1..60 {
            let copy = clone_function(&p.functions[1]);
            p.functions.push(copy);
        }
        p
    };
    let expanded = |mut p: Program<Function>| {
        let (_, text) = refusal::capture(|| {
            let scope = refusal::scope(None);
            assert!(expand(&mut p, &OptConfig::all()));
            scope.finish();
        });
        let r: serde_json::Value = serde_json::from_str(&text).unwrap();
        let ops = p.functions.iter().flat_map(|f| &f.blocks);
        let ops = ops.flat_map(|b| &b.instructions);
        let left = ops.filter(|i| matches!(i.op, Op::Call { .. })).count();
        (r["budgets"]["inline-program"].clone(), left)
    };
    let plain = build();
    let size = sizes(&plain);
    let mut dead = build();
    push_dead_block(&mut dead.functions[1]);
    verify(&dead).unwrap();
    assert!(weigh(&dead.functions[1], usize::MAX) > 1 << 16);
    assert_eq!(sizes(&dead), size);
    let (budget, left) = expanded(plain);
    assert_eq!(budget["limit"], MODULE);
    // The budget decides how many calls expand.
    assert!(left > 0);
    assert_eq!(expanded(dead), (budget, left));

    // A copy still pays for the whole body.
    let mut dead = build();
    push_dead_block(&mut dead.functions[0]);
    assert!(cost(&dead.functions[0], &OptConfig::all()) > SITE);

    // A handler can run, although only an unwind edge enters it.
    let mut handled = build();
    let f = &mut handled.functions[1];
    let handler = push_dead_block(f);
    f.blocks[0].unwind = Some(handler);
    assert!(sizes(&handled)[0] > size[0] + (1 << 16));
}

#[cfg(test)]
#[test]
fn both_spellings_of_the_standard_library_have_its_budget() {
    let mut p = lowered("fn large(x: Int) -> Int { x + 1 }");
    let f = &mut p.functions[0];
    let block = push_dead_block(f);
    f.blocks[0].unwind = Some(block);
    let size = weigh(f, usize::MAX);
    assert!(module_budget(size) > MODULE);
    for (name, expected, is_shared) in [
        ("large", [size, 0], false),
        ("stdlib::large", [size, 0], false),
        ("std.numpy::large", [0, size], true),
        ("std::numpy::large", [0, size], true),
        ("<prelude>::large", [0, 0], true),
        ("std::wasmgc_prelude::large", [0, 0], true),
    ] {
        p.functions[0].signature.item.name = name.into();
        let f = &p.functions[0];
        assert_eq!(sizes(&p), expected, "{name}");
        assert_eq!(library(f), expected[1] > 0, "{name}");
        assert_eq!(shared(f), is_shared, "{name}");
    }
}

/// However large a program is, its copies stop at the cap, and the work of the
/// pass grows like the program.
#[cfg(test)]
#[test]
fn giant_programs_stop_at_the_cap() {
    let steps = "  s = s * 3 + x\n".repeat(60);
    let calls = "    s = pick(s)\n".repeat(30);
    let src = format!(
        "fn pick(x: Int) -> Int {{ if x > 9 {{ x - 9 }} else {{ x + 1 }} }}
fn task(x: Int) -> Int {{
  let mut s = x
  for _ in 0..<9 {{
{calls}  }}
{steps}  s
}}
"
    );
    let mut per_function = vec![];
    for count in [350, 700, 1400] {
        let mut p = lowered(&src);
        for _ in 1..count {
            let copy = clone_function(&p.functions[1]);
            p.functions.push(copy);
        }
        let size = p.functions.iter().map(|f| weigh(f, usize::MAX)).sum();
        let blocks =
            |p: &Program<Function>| p.functions.iter().map(|f| f.blocks.len()).sum::<usize>();
        let before = blocks(&p);
        let start = std::time::Instant::now();
        let (_, text) = refusal::capture(|| {
            let scope = refusal::scope(None);
            assert!(expand(&mut p, &OptConfig::all()));
            scope.finish();
        });
        let time = start.elapsed();
        per_function.push(time.as_secs_f64() / count as f64);
        println!("{count} functions of cost {size}: {time:?}");
        let r: serde_json::Value = serde_json::from_str(&text).unwrap();
        let budget = &r["budgets"]["inline-program"];
        let [spent, limit] = ["spent", "limit"].map(|k| budget[k].as_u64().unwrap() as usize);
        assert_eq!(limit, module_budget(size));
        assert!(limit * 7 / 8 < spent && spent <= limit, "{budget}");
        assert_eq!(limit == HARD_CAP, count > 350, "{budget}");
        assert!(blocks(&p) - before < HARD_CAP);
    }
    // Quadratic work would take four times as long per function.
    assert!(per_function[2] < 3.0 * per_function[0], "{per_function:?}");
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

#[cfg(test)]
#[test]
fn loop_depths_count_natural_loops_and_other_cycles() {
    let ast = shiki_syntax::parse(
        "fn step(x: Int) -> Int { x + 1 }
         fn nested(n: Int) -> Int {
           let mut s = step(0)
           for i in 0..<n {
             s = step(s)
             for j in 0..<i { s = step(s) }
             if s > 9 { return step(s) }
           }
           step(s)
         }",
    )
    .unwrap();
    let checked = crate::check(&ast).unwrap();
    let p = crate::ir::lower_checked_to_core(&checked).unwrap();
    let f = &p.functions[1];
    let mut depths = Vec::new();
    for (b, depth) in f.blocks.iter().zip(loop_depths(f)) {
        for i in &b.instructions {
            if matches!(i.op, Op::Call { .. }) {
                depths.push((i.result.span.start, depth));
            }
        }
    }
    depths.sort_unstable();
    // A return leaves the loop, although it is written inside.
    let depths: Vec<_> = depths.into_iter().map(|(_, depth)| depth).collect();
    assert_eq!(depths, [0, 1, 2, 0, 0]);

    // Both blocks of this cycle are entries, so neither dominates the other.
    let mut f = Function::new(p.functions[0].signature.clone());
    let s = f.signature.item.span;
    let entry = f.block(s, [(s, IrTy::Int)]);
    let (a, b) = (f.block(s, []), f.block(s, []));
    let edge = |target| Edge {
        target,
        args: vec![],
    };
    let condition = f.emit(
        entry,
        s,
        IrTy::Bool,
        Op::Literal(crate::ir::Literal::Bool(true)),
    );
    f.finish(
        entry,
        s,
        Exit::Branch {
            condition,
            then_: edge(a),
            else_: edge(b),
        },
    );
    f.finish(a, s, Exit::Jump(edge(b)));
    f.finish(b, s, Exit::Jump(edge(a)));
    assert_eq!(loop_depths(&f), [0, 1, 1]);
}

#[cfg(test)]
fn nesting_of(successors: &[Vec<usize>]) -> Vec<usize> {
    let mut predecessors = vec![vec![]; successors.len()];
    for (b, to) in successors.iter().enumerate() {
        for &to in to {
            predecessors[to].push(b);
        }
    }
    nesting(successors.to_vec(), predecessors)
}

#[cfg(test)]
#[test]
fn cycles_with_several_entries_nest_with_natural_loops() {
    // The loop of 1 contains the cycle of 2 and 3, and both are its entries.
    let inner = [vec![1], vec![2, 3], vec![3], vec![2, 1]];
    assert_eq!(nesting_of(&inner), [0, 1, 2, 2]);
    // The cycle of 1, 2 and 4 contains the loop of 2 and 3.
    let outer = [vec![1, 4], vec![2], vec![3, 4], vec![2], vec![1]];
    assert_eq!(nesting_of(&outer), [0, 1, 2, 2, 1]);
    // Two natural loops are around the cycle of 3 and 4. The loop of 3 and 5
    // is inside, and so is the edge from 5 to itself.
    let both = [
        vec![1],
        vec![2, 7],
        vec![3, 4],
        vec![4, 5],
        vec![3, 6],
        vec![5, 3],
        vec![2, 1],
        vec![],
    ];
    assert_eq!(nesting_of(&both), [0, 1, 2, 4, 3, 5, 2, 0]);
}

/// Compare with the definitions, on all kinds of small graphs.
#[cfg(test)]
#[test]
fn nesting_counts_the_loops_around_each_node() {
    // The nodes that `from` reaches over the permitted edges, without itself
    // unless it is on a cycle.
    let reach = |g: &[Vec<usize>], from: usize, edge: &dyn Fn(usize, usize) -> bool| {
        let mut seen = vec![false; g.len()];
        let mut work = vec![from];
        while let Some(b) = work.pop() {
            for &to in &g[b] {
                if edge(b, to) && !std::mem::replace(&mut seen[to], true) {
                    work.push(to);
                }
            }
        }
        seen
    };
    let mut seed = 1_u32;
    let mut random = |n: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) as usize % n
    };
    let (mut mixed, mut reducible) = (0, 0);
    for _ in 0..4000 {
        let n = 2 + random(8);
        let g: Vec<Vec<usize>> = (0..n)
            .map(|_| (0..random(4)).map(|_| random(n)).collect())
            .collect();
        let mut live = reach(&g, 0, &|_, _| true);
        live[0] = true;
        let dominates = |a: usize, b: usize| {
            live[a] && live[b] && (a == b || a == 0 || b != 0 && !reach(&g, 0, &|_, to| to != a)[b])
        };
        let dominance = Dominance::new(&g);
        for (a, b) in (0..n).flat_map(|a| (0..n).map(move |b| (a, b))) {
            assert_eq!(dominance.dominates(a, b), dominates(a, b), "{g:?}");
        }
        // The natural loop of each header.
        let loops: Vec<Vec<bool>> = (0..n)
            .map(|h| {
                let latches: Vec<_> = (0..n)
                    .filter(|&b| g[b].contains(&h) && dominates(h, b))
                    .collect();
                (0..n)
                    .map(|b| {
                        live[b]
                            && !latches.is_empty()
                            && (b == h || latches.contains(&b) || {
                                let seen = reach(&g, b, &|_, to| to != h);
                                latches.iter().any(|&latch| seen[latch])
                            })
                    })
                    .collect()
            })
            .collect();
        // The other cycles, by their smallest member.
        let rest: Vec<_> = (0..n)
            .map(|b| reach(&g, b, &|from, to| !dominates(to, from)))
            .collect();
        let cycle = |b: usize| (0..n).find(|&c| rest[b][c] && rest[c][b]);
        let expected: Vec<_> = (0..n)
            .map(|b| {
                let headers = (0..n).filter(|&h| loops[h][b]);
                let cycles: BTreeSet<_> = headers.clone().chain([b]).filter_map(cycle).collect();
                let natural = headers.count();
                mixed += usize::from(natural > 0 && !cycles.is_empty());
                reducible += usize::from(natural > 1 && cycles.is_empty());
                natural + cycles.len()
            })
            .collect();
        assert_eq!(nesting_of(&g), expected, "{g:?}");
    }
    assert!(mixed > 100 && reducible > 100, "{mixed} {reducible}");
}

/// A walk over the dominators or over the loop for each block took seconds for
/// the largest of these graphs. Now it takes milliseconds.
#[cfg(test)]
#[test]
fn nesting_of_large_graphs_takes_almost_linear_time() {
    for n in [8 << 10, 16 << 10, 32 << 10] {
        // One loop with a long body.
        let mut long: Vec<_> = (1..n).map(|b| vec![b]).collect();
        long.push(vec![1]);
        // Loops inside each other, with all headers before all latches.
        let mut deep = long.clone();
        for (b, to) in deep.iter_mut().enumerate().skip(n / 2 + 1) {
            to.insert(0, n - b);
        }
        // One loop with many latches.
        let mut wide = long.clone();
        for to in &mut wide[2..n - 1] {
            to.push(1);
        }
        for (name, graph, deepest) in [
            ("long", long, 1),
            ("deep", deep, n / 2 - 1),
            ("wide", wide, 1),
        ] {
            let times = (0..3).map(|_| {
                let start = std::time::Instant::now();
                assert_eq!(nesting_of(&graph).into_iter().max(), Some(deepest));
                start.elapsed()
            });
            let time = times.min().unwrap();
            println!("{name} {n}: {time:?}");
            assert!(time.as_millis() < 500, "{name} {n}: {time:?}");
        }
    }
}

/// The parameters of a case are the fields of its variant, then the arguments of
/// the edge. Only the latter can be names of the array.
#[cfg(test)]
#[test]
fn an_array_passed_behind_the_fields_of_a_variant_is_still_an_argument() {
    for (updated, reason) in [("ys", Some("array-update")), ("own", None)] {
        let mut p = lowered(&format!(
            "fn put(ys: Array[Int], o: Option[Array[Int]], i: Int) -> Array[Int] {{
  match o {{ Some(own) => {{ let mut zs = {updated}; zs[i] = 1; zs }}, None => [] }}
}}"
        ));
        let f = &mut p.functions[0];
        let sizes = f.blocks.iter();
        let sizes = sizes.map(|b| b.params.len() + b.instructions.len());
        let passed = ValueId(sizes.sum());
        let (entry, rest) = f.blocks.split_first_mut().unwrap();
        let ys = entry.params[0].id;
        // Lowering names `ys` in the arm. Pass it there as an argument instead.
        let Exit::Switch { cases, .. } = &mut entry.terminator.as_mut().unwrap().kind else {
            unreachable!()
        };
        let edge = &mut cases.iter_mut().find(|c| c.variant.0 == 1).unwrap().edge;
        edge.args.push(ys);
        let arm = &mut rest[edge.target.0 - 1];
        let [own] = arm.params.as_slice() else {
            unreachable!()
        };
        let (ty, span) = (own.ty.clone(), own.span);
        arm.params.push(Definition {
            id: passed,
            ty,
            span,
        });
        let rename = |v: &mut ValueId| {
            if *v == ys {
                *v = passed;
            }
        };
        for b in rest {
            for i in &mut b.instructions {
                visit_op_values_mut(&mut i.op, rename);
            }
            visit_exit_values_mut(&mut b.terminator.as_mut().unwrap().kind, rename);
        }
        verify(&p).unwrap();
        let found = unsuitable(&p.functions[0], &OptConfig::all());
        assert_eq!(found, reason, "{updated}");
    }
}
