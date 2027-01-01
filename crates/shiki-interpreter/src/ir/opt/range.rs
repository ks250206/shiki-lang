//! Interval facts and dominated index facts for native emission (Issue #894).
//!
//! The analysis only reads the final verified Core. It changes no
//! instruction. Every fact describes the *fully checked* program: a value
//! exists only on paths where each earlier checked operation succeeded. No
//! fact rests on the outcome of a check it removes, because the removed check
//! is one that never fires in that program.
//!
//! Two sources feed each other:
//!
//! - A forward interval analysis over `Int` values. Each value is Bottom (no
//!   reachable definition), a signed interval, or Top (all of `i64`).
//!   Arguments, calls, loads and payloads are Top.
//! - A successful access `a[i]` proves `0 <= i < len(a) <= Int.MAX` at every
//!   point it dominates. A trap can leave a block before its last
//!   instruction, so the fact starts after the instruction and never reaches
//!   the handler of the same block.
//! - A block that only one arm of a comparison enters knows its outcome
//!   (#1148). This narrows a read below it, never the state of the value, so a
//!   widened loop counter is still bounded inside the loop.
use super::cse::{Dominance, order};
use super::*;
use crate::ir::{
    IrTy, Literal,
    core::{Compare, Function},
    intrinsic::Intrinsic,
};
use std::collections::BTreeSet;

/// Growth steps of one loop parameter before its moving bound is dropped.
const WIDEN: u8 = 3;
/// Sweeps of the congruence of block parameters before giving up.
const SWEEPS: usize = 8;
/// Accesses remembered per sequence and index, none dominating another.
const SITES: usize = 32;
/// Comparisons remembered per value.
const GUARDS: usize = 32;

/// Results of instructions whose check never fires.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct RangeFacts {
    /// `Index`, `Update` and `StrByte` after an access of a sequence with the
    /// same length at the same index. `Index` and `Update` whose index lies
    /// inside an array of known length, or is a remainder by its length.
    pub in_bounds: BTreeSet<ValueId>,
    /// Checked arithmetic whose whole mathematical result interval fits `i64`.
    /// What later reads the result (a mask, for example) proves nothing about
    /// it. A division is a member only if its divisor cannot be zero either.
    pub no_overflow: BTreeSet<ValueId>,
}

/// A nonempty signed interval, both ends included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Interval {
    lo: i64,
    hi: i64,
}

const TOP: Interval = Interval {
    lo: i64::MIN,
    hi: i64::MAX,
};
/// The length of any sequence or text.
const LENGTH: Interval = Interval {
    lo: 0,
    hi: i64::MAX,
};
/// An index below some length.
const INDEX: Interval = Interval {
    lo: 0,
    hi: i64::MAX - 1,
};

impl Interval {
    fn join(self, other: Self) -> Self {
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }

    fn meet(self, other: Self) -> Option<Self> {
        let (lo, hi) = (self.lo.max(other.lo), self.hi.min(other.hi));
        (lo <= hi).then_some(Self { lo, hi })
    }

    fn exactly(self) -> Option<i64> {
        (self.lo == self.hi).then_some(self.lo)
    }

    /// The smallest `[0, 2^k)` that contains two nonnegative intervals.
    fn word(self, other: Self) -> Self {
        if self.lo < 0 || other.lo < 0 {
            return TOP;
        }
        let bits = (self.hi | other.hi).leading_zeros();
        let hi = u64::MAX.checked_shr(bits).unwrap_or(0) as i64;
        Self { lo: 0, hi }
    }
}

/// The exact mathematical result of a checked operation. The products of two
/// `i64` fit `i128`.
fn exact(op: &Op, x: Interval, y: Interval) -> (i128, i128) {
    let [a, b, c, d] = [x.lo, x.hi, y.lo, y.hi].map(i128::from);
    match op {
        Op::CheckedAdd(..) => (a + c, b + d),
        Op::CheckedSub(..) => (a - d, b - c),
        Op::CheckedNeg(_) => (-b, -a),
        _ => {
            let ends = [a * c, a * d, b * c, b * d];
            (*ends.iter().min().unwrap(), *ends.iter().max().unwrap())
        }
    }
}

fn fits((lo, hi): (i128, i128)) -> bool {
    lo >= i128::from(i64::MIN) && hi <= i128::from(i64::MAX)
}

/// The part of an exact result that survives the check. None if it traps for
/// every operand.
fn clamp((lo, hi): (i128, i128)) -> Option<Interval> {
    let (lo, hi) = (lo.max(i128::from(i64::MIN)), hi.min(i128::from(i64::MAX)));
    (lo <= hi).then_some(Interval {
        lo: lo as i64,
        hi: hi as i64,
    })
}

/// The exact quotients by the nonzero part of `y`, or None if there is none.
/// Truncation is monotone in each operand while the divisor keeps its sign.
fn quotient(x: Interval, y: Interval) -> Option<(i128, i128)> {
    let parts = [(y.lo, y.hi.min(-1)), (y.lo.max(1), y.hi)];
    let ends: Vec<i128> = parts
        .into_iter()
        .filter(|(lo, hi)| lo <= hi)
        .flat_map(|(lo, hi)| [(x.lo, lo), (x.lo, hi), (x.hi, lo), (x.hi, hi)])
        .map(|(x, y)| i128::from(x) / i128::from(y))
        .collect();
    Some((*ends.iter().min()?, *ends.iter().max()?))
}

/// A remainder has the sign of the dividend, and is smaller than the divisor.
fn remainder(x: Interval, y: Interval) -> Option<Interval> {
    let most = i128::from(y.lo).abs().max(i128::from(y.hi).abs()) - 1;
    let ends = (
        i128::from(x.lo.min(0)).max(-most),
        i128::from(x.hi.max(0)).min(most),
    );
    (most >= 0).then(|| clamp(ends)).flatten()
}

/// Whether neither check of `x / y` and `x % y` fires.
fn divides(x: Interval, y: Interval) -> bool {
    let has = |n: i64| y.lo <= n && n <= y.hi;
    !has(0) && (x.lo > i64::MIN || !has(-1))
}

/// The comparison of the exchanged operands.
fn flip(op: Compare) -> Compare {
    match op {
        Compare::Lt => Compare::Gt,
        Compare::Le => Compare::Ge,
        Compare::Gt => Compare::Lt,
        Compare::Ge => Compare::Le,
        op => op,
    }
}

fn negate(op: Compare) -> Compare {
    match op {
        Compare::Eq => Compare::Ne,
        Compare::Ne => Compare::Eq,
        Compare::Lt => Compare::Ge,
        Compare::Le => Compare::Gt,
        Compare::Gt => Compare::Le,
        Compare::Ge => Compare::Lt,
    }
}

/// The part of `x` where `x op y` holds for some `y`. Grows with both.
fn narrowed(x: Interval, op: Compare, y: Interval) -> Option<Interval> {
    let (mut lo, mut hi) = (x.lo, x.hi);
    match op {
        Compare::Eq => return x.meet(y),
        Compare::Ne => {
            if let Some(n) = y.exactly() {
                if lo == n {
                    lo = lo.checked_add(1)?;
                }
                if hi == n {
                    hi = hi.checked_sub(1)?;
                }
            }
        }
        Compare::Lt => hi = hi.min(y.hi.checked_sub(1)?),
        Compare::Le => hi = hi.min(y.hi),
        Compare::Gt => lo = lo.max(y.lo.checked_add(1)?),
        Compare::Ge => lo = lo.max(y.lo),
    }
    (lo <= hi).then_some(Interval { lo, hi })
}

fn shift(op: Intrinsic, x: Interval, count: Interval) -> Interval {
    // Other counts are reduced modulo 64 by the target.
    let Some(k @ 0..=63) = count.exactly() else {
        return TOP;
    };
    if op == Intrinsic::IntShr {
        return Interval {
            lo: x.lo >> k,
            hi: x.hi >> k,
        };
    }
    // A left shift drops high bits instead of trapping.
    let ends = (i128::from(x.lo) << k, i128::from(x.hi) << k);
    if fits(ends) {
        clamp(ends).unwrap_or(TOP)
    } else {
        TOP
    }
}

/// `x & y` lies in `[0, y]` for a nonnegative `y` and any `x`.
fn mask(x: Interval, y: Interval) -> Interval {
    match (x.lo >= 0, y.lo >= 0) {
        (true, true) => Interval {
            lo: 0,
            hi: x.hi.min(y.hi),
        },
        (true, false) => Interval { lo: 0, hi: x.hi },
        (false, true) => Interval { lo: 0, hi: y.hi },
        (false, false) => TOP,
    }
}

/// `value op other` on entry to `block`.
struct Guard {
    block: usize,
    op: Compare,
    other: ValueId,
}

/// Comparisons of two `Int` values by the class of the left one. A block
/// counts only if one arm of the branch is its single entry.
fn guards(f: &Function, order: &[usize], rep: &[ValueId]) -> BTreeMap<ValueId, Vec<Guard>> {
    let mut entries = vec![0usize; f.blocks.len()];
    let mut ints = vec![false; rep.len()];
    let mut tests = BTreeMap::new();
    for &b in order {
        let block = &f.blocks[b];
        for d in &block.params {
            ints[d.id.0] = d.ty == IrTy::Int;
        }
        for i in &block.instructions {
            ints[i.result.id.0] = i.result.ty == IrTy::Int;
            if let Op::Compare(..) | Op::Not(_) = i.op {
                tests.insert(i.result.id, &i.op);
            }
        }
        for t in dce::block_successors(block) {
            entries[t.0] += 1;
        }
    }
    let mut out: BTreeMap<ValueId, Vec<Guard>> = BTreeMap::new();
    for &b in order {
        let Exit::Branch {
            condition,
            then_,
            else_,
        } = &f.blocks[b].terminator.as_ref().unwrap().kind
        else {
            continue;
        };
        if then_.target == else_.target {
            continue;
        }
        for (edge, mut holds) in [(then_, true), (else_, false)] {
            let block = edge.target.0;
            if block == 0 || entries[block] != 1 {
                continue;
            }
            let mut test = tests.get(condition);
            while let Some(Op::Not(v)) = test {
                holds = !holds;
                test = tests.get(v);
            }
            let Some(&&Op::Compare(op, x, y)) = test else {
                continue;
            };
            if !ints[x.0] || !ints[y.0] {
                continue;
            }
            let op = if holds { op } else { negate(op) };
            for (v, op, other) in [(x, op, y), (y, flip(op), x)] {
                let list = out.entry(rep[v.0]).or_default();
                if list.len() < GUARDS {
                    list.push(Guard { block, op, other });
                }
            }
        }
    }
    out
}

/// A representative per value. `rep[v] == rep[w]` means the same value, or
/// for sequences the same length: `Update` never changes a length.
///
/// A block parameter joins the class of its arguments when every reachable
/// incoming edge agrees. The representative then dominates the parameter, so
/// a dominated point always sees its current value, also inside a loop.
/// Payloads, entry parameters and disagreeing joins represent themselves.
fn representatives(f: &Function, order: &[usize], count: usize) -> Vec<ValueId> {
    let identity: Vec<_> = (0..count).map(ValueId).collect();
    let mut rep: Vec<Option<ValueId>> = vec![None; count];
    for d in &f.blocks[0].params {
        rep[d.id.0] = Some(d.id);
    }
    for _ in 0..SWEEPS {
        let mut changed = false;
        for &b in order {
            let block = &f.blocks[b];
            for i in &block.instructions {
                let id = i.result.id;
                let next = match i.op {
                    Op::Update { source, .. } => rep[source.0],
                    _ => Some(id),
                };
                changed |= rep[id.0] != next;
                rep[id.0] = next;
            }
            for edge in cse::edges(&block.terminator.as_ref().unwrap().kind) {
                let params = &f.blocks[edge.target.0].params;
                let (payload, params) = params.split_at(params.len() - edge.args.len());
                for d in payload {
                    changed |= rep[d.id.0] != Some(d.id);
                    rep[d.id.0] = Some(d.id);
                }
                for (d, arg) in params.iter().zip(&edge.args) {
                    let old = rep[d.id.0];
                    let next = match (old, rep[arg.0]) {
                        (old, None) => old,
                        (None, new) => new,
                        (Some(old), Some(new)) if old == new => Some(old),
                        // Never leave this state, so the sweeps converge.
                        _ => Some(d.id),
                    };
                    changed |= old != next;
                    rep[d.id.0] = next;
                }
            }
        }
        if !changed {
            return identity
                .into_iter()
                .map(|v| rep[v.0].unwrap_or(v))
                .collect();
        }
    }
    identity
}

/// Completed accesses by key, in dominator-first order.
type Sites<K> = BTreeMap<K, Vec<(usize, usize)>>;

fn covered<K: Ord>(sites: &Sites<K>, dom: &Dominance, key: &K, at: (usize, usize)) -> bool {
    sites
        .get(key)
        .is_some_and(|s| s.iter().any(|&from| dom.after(from, at)))
}

fn record<K: Ord>(sites: &mut Sites<K>, dom: &Dominance, key: K, at: (usize, usize)) {
    if !covered(sites, dom, &key, at) {
        let list = sites.entry(key).or_default();
        if list.len() < SITES {
            list.push(at);
        }
    }
}

/// The sequence, the index and whether it counts UTF-8 bytes.
fn access(op: &Op) -> Option<(ValueId, ValueId, bool)> {
    match op {
        Op::Index(a, k)
        | Op::Update {
            source: a,
            index: k,
            ..
        } => Some((*a, *k, false)),
        Op::Intrinsic(Intrinsic::StrByte, args) => Some((args[0], args[1], true)),
        _ => None,
    }
}

struct Ranges<'a> {
    f: &'a Function,
    dom: Dominance,
    rep: Vec<ValueId>,
    indices: Sites<ValueId>,
    guards: BTreeMap<ValueId, Vec<Guard>>,
    /// None is Bottom.
    state: Vec<Option<Interval>>,
}

impl Ranges<'_> {
    /// The interval of `v` before instruction `at`.
    fn read(&self, v: ValueId, at: (usize, usize)) -> Option<Interval> {
        let mut x = self.state[v.0]?;
        let rep = self.rep[v.0];
        if covered(&self.indices, &self.dom, &rep, at) {
            x = x.meet(INDEX)?;
        }
        for g in self.guards.get(&rep).into_iter().flatten() {
            if self.dom.entered(g.block, at.0) {
                x = narrowed(x, g.op, self.state[g.other.0]?)?;
            }
        }
        Some(x)
    }

    fn transfer(&self, op: &Op, at: (usize, usize)) -> Option<Interval> {
        use Intrinsic::{IntBitAnd, IntBitOr, IntBitXor, IntShl, IntShr, StrByte};
        Some(match op {
            Op::Literal(Literal::Int(n)) => Interval { lo: *n, hi: *n },
            Op::Length(_) | Op::ByteLength(_) => LENGTH,
            Op::CheckedAdd(x, y) | Op::CheckedSub(x, y) | Op::CheckedMul(x, y) => {
                return clamp(exact(op, self.read(*x, at)?, self.read(*y, at)?));
            }
            Op::CheckedNeg(x) => return clamp(exact(op, self.read(*x, at)?, LENGTH)),
            Op::CheckedDiv(x, y) => {
                return clamp(quotient(self.read(*x, at)?, self.read(*y, at)?)?);
            }
            Op::CheckedRem(x, y) => return remainder(self.read(*x, at)?, self.read(*y, at)?),
            Op::Intrinsic(StrByte, _) => Interval { lo: 0, hi: 255 },
            Op::Intrinsic(kind @ (IntBitAnd | IntBitOr | IntBitXor | IntShl | IntShr), args) => {
                let (x, y) = (self.read(args[0], at)?, self.read(args[1], at)?);
                match kind {
                    IntBitAnd => mask(x, y),
                    IntBitOr | IntBitXor => x.word(y),
                    _ => shift(*kind, x, y),
                }
            }
            _ => TOP,
        })
    }

    /// Solve from Bottom upwards. A state only grows, and a parameter that
    /// keeps growing around a loop is widened, so this terminates.
    fn solve(&mut self, order: &[usize]) {
        let f = self.f;
        let mut rank = vec![usize::MAX; f.blocks.len()];
        for (n, &b) in order.iter().enumerate() {
            rank[b] = n;
        }
        let mut users = vec![Vec::new(); self.state.len()];
        for (n, &b) in order.iter().enumerate() {
            let mut add = |v: ValueId| {
                if users[v.0].last() != Some(&n) {
                    users[v.0].push(n);
                }
            };
            for i in &f.blocks[b].instructions {
                visit_op_values(&i.op, &mut add);
            }
            visit_exit_values(&f.blocks[b].terminator.as_ref().unwrap().kind, &mut add);
        }
        // A guard reads the state of its other operand wherever the value is
        // read.
        let mut readers: BTreeMap<ValueId, BTreeSet<usize>> = BTreeMap::new();
        for (v, blocks) in users.iter().enumerate() {
            if self.guards.contains_key(&self.rep[v]) {
                readers.entry(self.rep[v]).or_default().extend(blocks);
            }
        }
        for (rep, list) in &self.guards {
            for g in list {
                users[g.other.0].extend(readers.get(rep).into_iter().flatten());
            }
        }
        for blocks in &mut users {
            blocks.sort_unstable();
            blocks.dedup();
        }
        for d in &f.blocks[0].params {
            self.state[d.id.0] = Some(TOP);
        }
        let mut growth = vec![0u8; self.state.len()];
        // Every block of `order` is reachable, so visit each at least once.
        let mut pending: BTreeSet<usize> = (0..order.len()).collect();
        while let Some(n) = pending.pop_first() {
            let b = order[n];
            let block = &f.blocks[b];
            for (at, i) in block.instructions.iter().enumerate() {
                if i.result.ty != IrTy::Int {
                    continue;
                }
                let id = i.result.id.0;
                if let Some(new) = self.transfer(&i.op, (b, at)) {
                    let next = self.state[id].map_or(new, |old| old.join(new));
                    if self.state[id] != Some(next) {
                        self.state[id] = Some(next);
                        // Later instructions of this block follow anyway.
                        pending.extend(users[id].iter().filter(|&&u| u != n));
                    }
                }
            }
            let end = (b, block.instructions.len());
            for edge in cse::edges(&block.terminator.as_ref().unwrap().kind) {
                let to = edge.target.0;
                let params = &f.blocks[to].params;
                let (payload, params) = params.split_at(params.len() - edge.args.len());
                let incoming = payload.iter().map(|d| (d, Some(TOP))).chain(
                    params
                        .iter()
                        .zip(&edge.args)
                        .map(|(d, &arg)| (d, self.read(arg, end))),
                );
                let incoming: Vec<_> = incoming.collect();
                for (d, new) in incoming {
                    let (IrTy::Int, Some(new)) = (&d.ty, new) else {
                        continue;
                    };
                    let id = d.id.0;
                    let mut next = new;
                    if let Some(old) = self.state[id] {
                        next = old.join(new);
                        // Every cycle has an edge that does not advance.
                        if next != old && rank[to] <= n {
                            growth[id] = growth[id].saturating_add(1);
                            if growth[id] > WIDEN {
                                if next.lo < old.lo {
                                    next.lo = if next.lo >= 0 { 0 } else { i64::MIN };
                                }
                                if next.hi > old.hi {
                                    next.hi = i64::MAX;
                                }
                            }
                        }
                    }
                    if self.state[id] != Some(next) {
                        self.state[id] = Some(next);
                        pending.extend(&users[id]);
                    }
                }
            }
        }
    }
}

/// Certify checks of `f` which never fire. `f` must be verified Core, and the
/// facts hold only for exactly this function.
pub fn analyze(f: &Function) -> RangeFacts {
    analyze_with_spans(f).0
}

/// The certified checks, and an interval of each `Int` value that is never
/// negative. Like the checks, the intervals describe the fully checked program.
/// There are none in a function without checked arithmetic.
pub(crate) fn analyze_with_spans(f: &Function) -> (RangeFacts, BTreeMap<ValueId, (i64, i64)>) {
    let mut facts = RangeFacts::default();
    let checked = |op: &Op| {
        matches!(
            op,
            Op::CheckedAdd(..)
                | Op::CheckedSub(..)
                | Op::CheckedMul(..)
                | Op::CheckedDiv(..)
                | Op::CheckedRem(..)
                | Op::CheckedNeg(_)
        )
    };
    let ops = || f.blocks.iter().flat_map(|b| &b.instructions);
    if !ops().any(|i| checked(&i.op) || access(&i.op).is_some()) {
        return (facts, BTreeMap::new());
    }
    let count = f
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
    let order = order(f);
    let rep = representatives(f, &order, count);
    let dom = Dominance::new(f);
    let mut pairs = Sites::new();
    let mut indices = Sites::new();
    for &b in &order {
        for (at, i) in f.blocks[b].instructions.iter().enumerate() {
            let Some((a, k, bytes)) = access(&i.op) else {
                continue;
            };
            let key = (rep[a.0], rep[k.0], bytes);
            if covered(&pairs, &dom, &key, (b, at)) {
                facts.in_bounds.insert(i.result.id);
            } else {
                record(&mut pairs, &dom, key, (b, at));
            }
            record(&mut indices, &dom, rep[k.0], (b, at));
        }
    }
    if !ops().any(|i| checked(&i.op)) {
        return (facts, BTreeMap::new());
    }
    let guards = guards(f, &order, &rep);
    let mut ranges = Ranges {
        f,
        dom,
        rep,
        indices,
        guards,
        state: vec![None; count],
    };
    ranges.solve(&order);
    let defs: BTreeMap<_, _> = ops().map(|i| (i.result.id, &i.op)).collect();
    for &b in &order {
        for (at, i) in f.blocks[b].instructions.iter().enumerate() {
            let read = |v: ValueId| ranges.read(v, (b, at));
            let id = i.result.id;
            let safe = match i.op {
                Op::CheckedAdd(x, y) | Op::CheckedSub(x, y) | Op::CheckedMul(x, y) => {
                    matches!((read(x), read(y)), (Some(x), Some(y)) if fits(exact(&i.op, x, y)))
                }
                Op::CheckedNeg(x) => read(x).is_some_and(|x| x.lo > i64::MIN),
                Op::CheckedDiv(x, y) | Op::CheckedRem(x, y) => {
                    matches!((read(x), read(y)), (Some(x), Some(y)) if divides(x, y))
                }
                _ => false,
            };
            if safe {
                facts.no_overflow.insert(id);
            }
            let Some((a, k, false)) = access(&i.op) else {
                continue;
            };
            let Some(index) = read(k).filter(|k| k.lo >= 0) else {
                continue;
            };
            let a = ranges.rep[a.0];
            let known = matches!(defs.get(&a), Some(Op::Array(xs)) if index.hi < xs.len() as i64);
            // `k` exists, so the length was not zero.
            let wrapped = matches!(defs.get(&ranges.rep[k.0]), Some(Op::CheckedRem(_, n))
                if matches!(defs.get(&ranges.rep[n.0]), Some(Op::Length(s)) if ranges.rep[s.0] == a));
            if known || wrapped {
                facts.in_bounds.insert(id);
            }
        }
    }
    let spans = ranges.state.iter().enumerate();
    let spans = spans
        .filter_map(|(id, x)| Some((ValueId(id), (*x)?)))
        .filter(|(_, x)| x.lo >= 0)
        .map(|(id, x)| (id, (x.lo, x.hi)))
        .collect();
    (facts, spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    const POINTS: [i64; 13] = [
        i64::MIN,
        i64::MIN + 1,
        -(1 << 32),
        -2,
        -1,
        0,
        1,
        2,
        0xffff_ffff,
        (1 << 62) - 1,
        1 << 62,
        i64::MAX - 1,
        i64::MAX,
    ];

    type Eval = fn(i64, i64) -> Option<i64>;

    /// Every transfer covers the result of each pair of boundary values
    /// inside the operand intervals, and `fits` implies that none overflows.
    #[test]
    fn transfers_cover_every_boundary_value() {
        let id = ValueId(0);
        let intervals: Vec<_> = POINTS
            .iter()
            .flat_map(|&lo| POINTS.iter().map(move |&hi| (lo, hi)))
            .filter(|(lo, hi)| lo <= hi)
            .map(|(lo, hi)| Interval { lo, hi })
            .collect();
        let inside = |x: Interval| POINTS.into_iter().filter(move |&n| x.lo <= n && n <= x.hi);
        let has = |x: Interval, n: i64| x.lo <= n && n <= x.hi;
        for &x in &intervals {
            for k in 0..64 {
                let count = Interval { lo: k, hi: k };
                for a in inside(x) {
                    assert!(has(shift(Intrinsic::IntShl, x, count), a << k));
                    assert!(has(shift(Intrinsic::IntShr, x, count), a >> k));
                }
            }
            for k in [-1, 64, 65] {
                let count = Interval { lo: k, hi: k };
                assert_eq!(shift(Intrinsic::IntShl, x, count), TOP);
                assert_eq!(shift(Intrinsic::IntShr, x, count), TOP);
            }
            assert_eq!(fits(exact(&Op::CheckedNeg(id), x, LENGTH)), x.lo > i64::MIN);
            for &y in &intervals {
                for a in inside(x) {
                    for b in inside(y) {
                        // The checks of both operations fail for the same operands.
                        assert!(!divides(x, y) || a.checked_div(b).is_some());
                        if let Some(n) = a.checked_div(b) {
                            assert!(has(clamp(quotient(x, y).unwrap()).unwrap(), n));
                        }
                        if let Some(n) = a.checked_rem(b) {
                            assert!(has(remainder(x, y).unwrap(), n));
                        }
                        for (op, holds) in [
                            (Compare::Eq, a == b),
                            (Compare::Ne, a != b),
                            (Compare::Lt, a < b),
                            (Compare::Le, a <= b),
                            (Compare::Gt, a > b),
                            (Compare::Ge, a >= b),
                        ] {
                            let (op, back) = if holds {
                                (op, flip(op))
                            } else {
                                (negate(op), flip(negate(op)))
                            };
                            assert!(has(narrowed(x, op, y).unwrap(), a));
                            assert!(has(narrowed(y, back, x).unwrap(), b));
                        }
                    }
                }
                let ops: [(Op, Eval); 3] = [
                    (Op::CheckedAdd(id, id), i64::checked_add),
                    (Op::CheckedSub(id, id), i64::checked_sub),
                    (Op::CheckedMul(id, id), i64::checked_mul),
                ];
                let ends = ops.map(|(op, eval)| (exact(&op, x, y), eval));
                for a in inside(x) {
                    for b in inside(y) {
                        assert!(has(mask(x, y), a & b));
                        assert!(has(x.word(y), a | b));
                        assert!(has(x.word(y), a ^ b));
                        for (ends, eval) in ends {
                            match eval(a, b) {
                                Some(n) => assert!(has(clamp(ends).unwrap(), n)),
                                None => assert!(!fits(ends)),
                            }
                        }
                    }
                }
            }
        }
    }
}
