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
use super::*;
use crate::ir::{IrTy, Literal, core::Function, intrinsic::Intrinsic, split_dominators_with};
use std::collections::BTreeSet;

/// Growth steps of one loop parameter before its moving bound is dropped.
const WIDEN: u8 = 3;
/// Sweeps of the congruence of block parameters before giving up.
const SWEEPS: usize = 8;
/// Accesses remembered per sequence and index, none dominating another.
const SITES: usize = 32;

/// Results of instructions whose check never fires.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct RangeFacts {
    /// `Index`, `Update` and `StrByte` after an access of a sequence with the
    /// same length at the same index.
    pub in_bounds: BTreeSet<ValueId>,
    /// `CheckedAdd`, `CheckedSub` and `CheckedMul` whose whole mathematical
    /// result interval fits `i64`. What later reads the result (a mask, for
    /// example) proves nothing about it.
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

/// Dominance over the split graph of the verifier: block `b` is node `2b`
/// before its first and node `2b + 1` after its last instruction. The handler
/// edge leaves the first one.
struct Dominance {
    span: Vec<Option<(usize, usize)>>,
}

impl Dominance {
    fn new(f: &Function) -> Self {
        let idom = split_dominators_with(&f.blocks, &[]);
        let mut children = vec![Vec::new(); idom.len()];
        for (n, parent) in idom.iter().enumerate().skip(1) {
            if let Some(parent) = parent {
                children[*parent].push(n);
            }
        }
        let mut span = vec![None; idom.len()];
        let mut clock = 0;
        let mut stack = vec![(0, false)];
        while let Some((n, done)) = stack.pop() {
            if done {
                span[n] = span[n].map(|(start, _)| (start, clock));
                continue;
            }
            clock += 1;
            span[n] = Some((clock, clock));
            stack.push((n, true));
            stack.extend(children[n].iter().map(|&c| (c, false)));
        }
        Self { span }
    }

    /// Whether instruction `from` has completed on every path to the point
    /// before instruction `to`.
    fn after(&self, from: (usize, usize), to: (usize, usize)) -> bool {
        if from.0 == to.0 {
            return from.1 < to.1;
        }
        match (self.span[2 * from.0 + 1], self.span[2 * to.0]) {
            (Some((start, end)), Some((at, _))) => start <= at && at <= end,
            _ => false,
        }
    }
}

/// Reachable blocks, dominators first. Handler edges count.
fn order(f: &Function) -> Vec<usize> {
    let mut out = Vec::with_capacity(f.blocks.len());
    let mut seen = vec![false; f.blocks.len()];
    seen[0] = true;
    let mut stack = vec![(0, dce::block_successors(&f.blocks[0]))];
    while let Some((b, next)) = stack.last_mut() {
        match next.pop() {
            Some(t) if !seen[t.0] => {
                seen[t.0] = true;
                stack.push((t.0, dce::block_successors(&f.blocks[t.0])));
            }
            Some(_) => {}
            None => {
                out.push(*b);
                stack.pop();
            }
        }
    }
    out.reverse();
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
    /// None is Bottom.
    state: Vec<Option<Interval>>,
}

impl Ranges<'_> {
    /// The interval of `v` before instruction `at`.
    fn read(&self, v: ValueId, at: (usize, usize)) -> Option<Interval> {
        let x = self.state[v.0]?;
        if covered(&self.indices, &self.dom, &self.rep[v.0], at) {
            x.meet(INDEX)
        } else {
            Some(x)
        }
    }

    fn transfer(&self, op: &Op, at: (usize, usize)) -> Option<Interval> {
        use Intrinsic::{IntBitAnd, IntBitOr, IntBitXor, IntShl, IntShr, StrByte};
        Some(match op {
            Op::Literal(Literal::Int(n)) => Interval { lo: *n, hi: *n },
            Op::Length(_) | Op::ByteLength(_) => LENGTH,
            Op::CheckedAdd(x, y) | Op::CheckedSub(x, y) | Op::CheckedMul(x, y) => {
                return clamp(exact(op, self.read(*x, at)?, self.read(*y, at)?));
            }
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
    let mut facts = RangeFacts::default();
    let checked = |op: &Op| {
        matches!(
            op,
            Op::CheckedAdd(..) | Op::CheckedSub(..) | Op::CheckedMul(..)
        )
    };
    let ops = || f.blocks.iter().flat_map(|b| &b.instructions);
    if !ops().any(|i| checked(&i.op) || access(&i.op).is_some()) {
        return facts;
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
        return facts;
    }
    let mut ranges = Ranges {
        f,
        dom,
        rep,
        indices,
        state: vec![None; count],
    };
    ranges.solve(&order);
    for &b in &order {
        for (at, i) in f.blocks[b].instructions.iter().enumerate() {
            if let Op::CheckedAdd(x, y) | Op::CheckedSub(x, y) | Op::CheckedMul(x, y) = i.op
                && let (Some(x), Some(y)) = (ranges.read(x, (b, at)), ranges.read(y, (b, at)))
                && fits(exact(&i.op, x, y))
            {
                facts.no_overflow.insert(i.result.id);
            }
        }
    }
    facts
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
            for &y in &intervals {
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
