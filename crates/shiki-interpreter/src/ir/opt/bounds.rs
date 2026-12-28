//! Verified SSA range facts, recomputed after renumbering (ADR 0282).
use super::*;
use crate::ir::{
    IrTy, Literal,
    core::{Compare, Function},
    intrinsic::Intrinsic,
};
use std::collections::BTreeSet;

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct BoundsReport {
    pub eliminated_bounds_checks: usize,
}

pub(super) fn run(p: &mut Program<Function>) -> usize {
    let mut removed = 0;
    for f in &mut p.functions {
        let ops: BTreeMap<_, _> = f
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .map(|i| (i.result.id, &i.op))
            .collect();
        let aliases: BTreeMap<_, _> = ops
            .iter()
            .filter_map(|(&id, op)| {
                let Op::Index(a, k) = op else { return None };
                let (Op::Array(xs), Op::Literal(Literal::Int(k))) = (ops.get(a)?, ops.get(k)?)
                else {
                    return None;
                };
                Some((id, *xs.get(usize::try_from(*k).ok()?)?))
            })
            .collect();
        if aliases.is_empty() {
            continue;
        }
        let resolve = |v: &mut ValueId| {
            while let Some(new) = aliases.get(v) {
                *v = *new
            }
        };
        for b in &mut f.blocks {
            b.instructions
                .retain(|i| !aliases.contains_key(&i.result.id));
            for i in &mut b.instructions {
                visit_op_values_mut(&mut i.op, resolve)
            }
            if let Some(t) = &mut b.terminator {
                visit_exit_values_mut(&mut t.kind, resolve)
            }
        }
        compact_function(f);
        removed += aliases.len();
    }
    removed
}

pub(crate) fn predecessors(f: &Function) -> Vec<Vec<usize>> {
    let mut preds = vec![vec![]; f.blocks.len()];
    for (n, b) in f.blocks.iter().enumerate() {
        for to in dce::block_successors(b) {
            preds[to.0].push(n)
        }
    }
    preds
}

/// Only `counted_loops` certifies strict bounds, unit steps and nonnegative starts.
/// Use `array` to select an array lane. Byte lengths never qualify.
pub(crate) struct CountedLoop {
    pub header: usize,
    pub body: usize,
    pub counter: ValueId,
    pub bound: ValueId,
    #[cfg(not(target_family = "wasm"))]
    pub array: Option<ValueId>,
    #[cfg(not(target_family = "wasm"))]
    pub byte_bound: bool,
    /// Checked addition and its stride, paired for the exact latch edge.
    pub(crate) increments: Vec<(ValueId, ValueId)>,
    #[cfg(not(target_family = "wasm"))]
    pub(crate) dynamic_start: bool,
}

pub(crate) fn counted_loops(f: &Function, preds: &[Vec<usize>]) -> Vec<CountedLoop> {
    loop_headers(f, preds, false)
}

/// The versioner can additionally guard the actual counter on entry and
/// prove an inclusive bound and positive stride for its private latch.
pub(crate) fn loop_headers(
    f: &Function,
    preds: &[Vec<usize>],
    guard_start: bool,
) -> Vec<CountedLoop> {
    let ops: BTreeMap<_, _> = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .map(|i| (i.result.id, &i.op))
        .collect();
    #[cfg(not(target_family = "wasm"))]
    let sequences: BTreeSet<_> = f
        .blocks
        .iter()
        .flat_map(|b| {
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        })
        .filter(|d| matches!(d.ty, IrTy::Array(_) | IrTy::Slice(_)))
        .map(|d| d.id)
        .collect();
    let mut loops = Vec::new();
    for (h, b) in f.blocks.iter().enumerate().skip(1) {
        let Some(Exit::Branch {
            condition, then_, ..
        }) = b.terminator.as_ref().map(|t| &t.kind)
        else {
            continue;
        };
        let Some(Op::Compare(cmp, i, len)) = ops.get(condition) else {
            continue;
        };
        let inclusive = guard_start && *cmp == Compare::Le;
        if !inclusive && *cmp != Compare::Lt {
            continue;
        }
        let Some(position) = b
            .params
            .iter()
            .position(|d| d.id == *i && d.ty == IrTy::Int)
        else {
            continue;
        };
        let body = then_.target.0;
        if body == 0 || preds[body] != [h] {
            continue;
        }
        let mut init = false;
        #[cfg(not(target_family = "wasm"))]
        let mut dynamic_start = false;
        let mut increments = Vec::new();
        let valid = preds[h].iter().all(|&from| {
            let block = &f.blocks[from];
            if block.unwind == Some(BlockId(h)) {
                return false;
            }
            let mut valid_edge = |edge: &Edge| {
                if edge.target != BlockId(h) {
                    return true;
                }
                match edge
                    .args
                    .get(position)
                    .and_then(|v| ops.get(v).map(|op| (*v, op)))
                {
                    Some((_, Op::Literal(Literal::Int(n)))) if *n >= 0 => {
                        init = true;
                        true
                    }
                    Some((v, Op::CheckedAdd(x, stride)))
                        if x == i
                            && (inclusive
                                || matches!(
                                    ops.get(stride),
                                    Some(Op::Literal(Literal::Int(1)))
                                )) =>
                    {
                        // Only the private latch proves its stride positive.
                        // Another checked addition can re-enter below zero.
                        #[cfg(not(target_family = "wasm"))]
                        {
                            dynamic_start |= inclusive;
                        }
                        increments.push((v, *stride));
                        true
                    }
                    _ if guard_start => {
                        init = true;
                        #[cfg(not(target_family = "wasm"))]
                        {
                            dynamic_start = true;
                        }
                        true
                    }
                    _ => false,
                }
            };
            match block.terminator.as_ref().map(|t| &t.kind) {
                Some(Exit::Jump(e)) => valid_edge(e),
                Some(Exit::Branch { then_, else_, .. }) => valid_edge(then_) && valid_edge(else_),
                _ => false,
            }
        });
        if valid && init {
            loops.push(CountedLoop {
                header: h,
                body,
                counter: *i,
                bound: *len,
                #[cfg(not(target_family = "wasm"))]
                byte_bound: matches!(ops.get(len), Some(Op::ByteLength(_))),
                #[cfg(not(target_family = "wasm"))]
                array: match ops.get(len) {
                    Some(Op::Length(a)) if !inclusive && sequences.contains(a) => Some(*a),
                    _ => None,
                },
                increments,
                #[cfg(not(target_family = "wasm"))]
                dynamic_start,
            });
        }
    }
    loops
}

/// Check a loop-carried length inductively. Follow only single-entry
/// forwarding jumps and length-preserving updates. Every initial argument
/// must meet the same bound, and a backedge can also return the parameter.
fn carried_length(
    f: &Function,
    preds: &[Vec<usize>],
    l: &CountedLoop,
    pos: usize,
    ops: &BTreeMap<ValueId, &Op>,
    covers: impl Fn(ValueId) -> bool,
) -> bool {
    let param = f.blocks[l.header].params[pos].id;
    let mut initialized = false;
    for &from in &preds[l.header] {
        let mut block = from;
        let mut arg = pos;
        loop {
            let Some(Exit::Jump(edge)) = f.blocks[block].terminator.as_ref().map(|t| &t.kind)
            else {
                return false;
            };
            let Some(mut v) = edge.args.get(arg).copied() else {
                return false;
            };

            while let Some(Op::Update { source, .. }) = ops.get(&v) {
                v = *source;
            }
            if v == param {
                // No intervening join or re-evaluation of the external bound.
                while block != l.header {
                    if preds[block].len() != 1 || preds[block][0] >= block {
                        return false;
                    }
                    block = preds[block][0];
                }
                break;
            }
            if covers(v) {
                initialized = true;
                break;
            }
            let Some(next) = f.blocks[block].params.iter().position(|p| p.id == v) else {
                return false;
            };
            if block == 0
                || block == l.header
                || preds[block].len() != 1
                || preds[block][0] >= block
            {
                return false;
            }
            arg = next;
            block = preds[block][0];
        }
    }
    initialized
}

/// Follow the true edge through unique-entry jumps (including for-bindings).
/// A sequence is covered only by its own length, a smaller verified bound,
/// or a loop-carried proof with an invariant bound.
pub fn proven_in_bounds(f: &Function) -> BTreeSet<ValueId> {
    let mut facts = BTreeSet::new();
    let ops: BTreeMap<_, _> = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .map(|i| (i.result.id, &i.op))
        .collect();
    if !ops.values().any(|op| {
        matches!(
            op,
            Op::Index(..) | Op::Update { .. } | Op::Intrinsic(Intrinsic::StrByte, _)
        )
    }) {
        return facts;
    }
    let preds = predecessors(f);
    for l in counted_loops(f, &preds) {
        let bound = match ops.get(&l.bound) {
            Some(Op::CheckedSub(n, k))
                if matches!(ops.get(k), Some(Op::Literal(Literal::Int(0..)))) =>
            {
                *n
            }
            _ => l.bound,
        };
        let limit = ops.get(&bound);
        let size = match limit {
            Some(Op::Literal(Literal::Int(n))) => usize::try_from(*n).ok(),
            Some(Op::Length(a)) => match ops.get(a) {
                Some(Op::Array(xs)) => Some(xs.len()),
                _ => None,
            },
            _ => None,
        };
        let covers = |v| {
            matches!(limit, Some(Op::Length(a)) if *a == v)
                || matches!(ops.get(&v), Some(Op::Array(xs)) if size.is_some_and(|n| n <= xs.len()))
        };
        let mut arrays = BTreeSet::new();
        let h = &f.blocks[l.header];
        // A length defined in the header can change on every iteration.
        if size.is_some() || !h.instructions.iter().any(|i| i.result.id == bound) {
            for (pos, p) in h.params.iter().enumerate() {
                if matches!(p.ty, IrTy::Array(_))
                    && carried_length(f, &preds, &l, pos, &ops, covers)
                {
                    arrays.insert(p.id);
                }
            }
        }
        let mut counters = BTreeSet::from([l.counter]);
        let mut bi = l.body;
        loop {
            let block = &f.blocks[bi];
            for inst in &block.instructions {
                let proven = match &inst.op {
                    Op::Index(a, k)
                    | Op::Update {
                        source: a,
                        index: k,
                        ..
                    } => {
                        let covered = covers(*a) || arrays.contains(a);
                        if covered && matches!(inst.op, Op::Update { .. }) {
                            arrays.insert(inst.result.id);
                        }
                        covered && counters.contains(k)
                    }
                    Op::Intrinsic(Intrinsic::StrByte, args) => {
                        // Owning a StrView preserves its exact UTF-8 bytes. Do
                        // not follow a loop parameter that may be rebound.
                        matches!(limit, Some(Op::ByteLength(s)) if *s == args[0]
                            || matches!(ops.get(&args[0]), Some(Op::Own(v)) if v == s))
                            && counters.contains(&args[1])
                    }
                    _ => false,
                };
                if proven {
                    facts.insert(inst.result.id);
                }
            }
            let Some(Exit::Jump(edge)) = block.terminator.as_ref().map(|t| &t.kind) else {
                break;
            };
            let next = edge.target.0;
            if next <= bi || next == l.header || preds[next] != [bi] {
                break;
            }
            for (&arg, p) in edge.args.iter().zip(&f.blocks[next].params) {
                if counters.contains(&arg) {
                    counters.insert(p.id);
                }
                if arrays.contains(&arg) || covers(arg) {
                    arrays.insert(p.id);
                }
            }
            bi = next;
        }
    }
    facts
}

/// Loop increments `CheckedAdd(i, 1)` that cannot overflow (Issue #607).
///
/// Like every fact in this module and in [`super::range`], the proof holds in
/// the original program, in which each access and each checked operation still
/// has its check. A proven check never fires there. Removing any set of proven
/// checks at once therefore leaves every execution unchanged, even where one
/// proof relies on an earlier check that another proof removes. This proof
/// itself assumes nothing about other checks: it rests on the guard alone.
/// The increment must be a counter argument of the header's back edge in a
/// [`counted_loops`] shape, and the true successor `body` of the guard
/// `i < bound` must dominate the block defining it. Dominance uses
/// every edge, unwind handlers included. Every path from entry to that block
/// therefore passes through `body` after the latest evaluation of the guard
/// for this SSA value of `i`, so `i < bound <= Int.MAX` and `i + 1 <= Int.MAX`.
/// Additions in the header, before the guard, on other edges or by other
/// constants stay checked.
pub fn proven_increments(f: &Function) -> BTreeSet<ValueId> {
    let mut facts = BTreeSet::new();
    let preds = predecessors(f);
    let loops = counted_loops(f, &preds);
    if loops.iter().all(|l| l.increments.is_empty()) {
        return facts;
    }
    let n = f.blocks.len();
    let succ: Vec<Vec<usize>> = f
        .blocks
        .iter()
        .map(|b| {
            dce::block_successors(b)
                .into_iter()
                .map(|t| t.0)
                .filter(|&t| t < n)
                .collect()
        })
        .collect();
    let idom = crate::ir::verify::dominators_of(&succ);
    let dominates = |d: usize, mut b: usize| loop {
        if b == d {
            return true;
        }
        match idom[b] {
            Some(parent) if parent != b => b = parent,
            _ => return false,
        }
    };
    let defined_in: BTreeMap<ValueId, usize> = f
        .blocks
        .iter()
        .enumerate()
        .flat_map(|(n, b)| b.instructions.iter().map(move |i| (i.result.id, n)))
        .collect();
    for l in loops {
        for (inc, _) in l.increments {
            if let Some(&site) = defined_in.get(&inc)
                && idom[site].is_some()
                && dominates(l.body, site)
            {
                facts.insert(inc);
            }
        }
    }
    facts
}
