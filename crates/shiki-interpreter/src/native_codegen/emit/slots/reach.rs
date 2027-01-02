//! What an index or a checked result can reach in a loop copy (Issue #1241).
//!
//! The copy of a loop runs behind guards. So a proof may ask for facts that
//! only the running program has: the value of an invariant, the length of an
//! array, the first value of a counter. A [`Reach`] is an interval over such
//! facts. The guards of the copy compute both ends once, with every overflow
//! check that the loop would make, and then compare them with the length.
//!
//! * A counter starts at its first value and stays below its bound wherever
//!   the taken edge of its header was passed. Nested loops have one each.
//! * `x & m` lies in `0..=m` for a nonnegative `m` and any `x`.
//! * `x % n` lies in `0..n` for a positive `n` and a nonnegative `x`. The
//!   division then has neither a zero divisor nor an overflow.
//! * Sums, differences, products of nonnegative factors, and quotients by a
//!   positive literal are monotone, so their ends come from the ends of their
//!   operands. If these do not overflow, no value in between does.
//!
//! A failed guard runs the original loop, which makes every check in its own
//! place. That costs the whole copy, so a guard should only fail if the loop
//! would really trap. Hence the ends have to be attained: the access runs on
//! every iteration, the loop leaves only through its header, and no counter
//! occurs twice (see [`Scope::attained`]). Other accesses keep their check.
//! A mask or a remainder needs none of this.
//!
//! The facts hold for the program with all checks. Each of them removes only
//! checks which never fire, so one may rest on another.
use super::*;
use crate::ir::{
    core::Compare,
    opt::{bounds, cse::Dominance},
};
use version::Operation;

#[derive(Clone, PartialEq)]
pub(super) enum Reach {
    Literal(i64),
    /// A register from outside the loop, or the first value of its counter.
    Invariant(ValueId),
    /// The length of an array whose Slot is live in front of the loop.
    Length(ValueId),
    Span(i64, i64),
    /// From the start, by a positive step, up to the bound.
    Counter {
        start: Box<Reach>,
        bound: Box<Reach>,
        inclusive: bool,
        step: i64,
    },
    Pair(Operation, Box<Reach>, Box<Reach>),
    /// Divided by a positive literal.
    Div(Box<Reach>, i64),
    Mask(Box<Reach>),
    /// The dividend, unless it is known to be nonnegative, and the divisor.
    Rem(Option<Box<Reach>>, Box<Reach>),
}

impl Reach {
    fn nonnegative(&self) -> bool {
        match self {
            Self::Literal(n) | Self::Span(n, _) => *n >= 0,
            Self::Invariant(_) | Self::Pair(Operation::Sub, ..) => false,
            Self::Length(_) | Self::Mask(_) | Self::Rem(..) => true,
            Self::Counter { start, .. } => start.nonnegative(),
            Self::Pair(_, x, y) => x.nonnegative() && y.nonnegative(),
            Self::Div(x, _) => x.nonnegative(),
        }
    }
}

/// One condition in front of a loop copy.
#[derive(Clone, PartialEq)]
pub(super) enum Guard {
    /// Every value is an index of the array with this root.
    Index(ValueId, Reach),
    /// No operation overflows.
    Fits(Reach),
}

struct Counted {
    header: usize,
    /// The only block behind the taken edge.
    first: usize,
    latches: Vec<usize>,
    start: ValueId,
    /// The block that passes the start to the header.
    from: usize,
    bound: ValueId,
    inclusive: bool,
    step: i64,
}

/// Facts about one function, shared by all of its loops.
pub(super) struct Facts<'a> {
    f: &'a Function,
    literals: &'a BTreeMap<ValueId, i64>,
    proofs: &'a Proofs,
    dom: Dominance,
    defs: BTreeMap<ValueId, (usize, Option<&'a Op>)>,
    /// Parameters that receive one value over one edge.
    aliases: BTreeMap<ValueId, ValueId>,
    /// Every natural loop, by header.
    loops: BTreeMap<usize, BTreeSet<usize>>,
    counters: BTreeMap<ValueId, Counted>,
}

/// Enough for an index such as `(i * n + j) & (len - 1)`.
const MAX_DEPTH: usize = 6;
/// A range is no promise that its ends occur. Only trust those that can be the
/// size of a table, or a guard on `i / 2` would never let anyone in.
const MAX_SPAN: i64 = 1 << 16;
/// Conditions of one copy. Each costs a few instructions per entry.
const MAX_GUARDS: usize = 8;

impl<'a> Facts<'a> {
    /// Whether another loop contains the one with this header.
    pub fn nested(&self, header: usize) -> bool {
        let mut loops = self.loops.iter();
        loops.any(|(&h, body)| h != header && body.contains(&header))
    }

    pub fn new(f: &'a Function, literals: &'a BTreeMap<ValueId, i64>, proofs: &'a Proofs) -> Self {
        let (polled, order) = control_flow(f);
        let reachable: BTreeSet<_> = order.iter().copied().collect();
        let mut preds = bounds::predecessors(f);
        for from in &mut preds {
            from.retain(|b| reachable.contains(b));
        }
        let mut defs = BTreeMap::new();
        for (bi, b) in f.blocks.iter().enumerate() {
            defs.extend(b.params.iter().map(|d| (d.id, (bi, None))));
            let results = b.instructions.iter();
            defs.extend(results.map(|i| (i.result.id, (bi, Some(&i.op)))));
        }
        let mut aliases = BTreeMap::new();
        for (b, from) in preds.iter().enumerate().skip(1) {
            let [from] = from.as_slice() else { continue };
            let exit = &f.blocks[*from].terminator.as_ref().unwrap().kind;
            for (e, _) in map::edges(exit) {
                if e.target.0 == b {
                    let params = &f.blocks[b].params;
                    let params = &params[params.len() - e.args.len()..];
                    aliases.extend(params.iter().map(|d| d.id).zip(e.args.iter().copied()));
                }
            }
        }
        let loops: BTreeMap<_, _> =
            general::natural_loops(&preds, &polled, f.blocks.len(), |_, _| ())
                .into_iter()
                .collect();
        let mut facts = Self {
            f,
            literals,
            proofs,
            dom: Dominance::new(f),
            defs,
            aliases,
            loops,
            counters: BTreeMap::new(),
        };
        let found = facts.loops.iter();
        let found: Vec<_> = found
            .filter_map(|(&h, body)| facts.counted(h, body, &preds))
            .collect();
        facts.counters.extend(found);
        facts
    }

    /// The value behind parameters that only one edge passes.
    pub fn resolve(&self, mut v: ValueId) -> ValueId {
        while let Some(&arg) = self.aliases.get(&v) {
            v = arg;
        }
        v
    }

    fn literal(&self, v: ValueId) -> Option<i64> {
        self.literals.get(&self.resolve(v)).copied()
    }

    /// The counter of a loop which runs while it is below (or at) a bound, and
    /// which every latch advances by the same positive literal.
    fn counted(
        &self,
        header: usize,
        body: &BTreeSet<usize>,
        preds: &[Vec<usize>],
    ) -> Option<(ValueId, Counted)> {
        let h = &self.f.blocks[header];
        let Exit::Branch {
            condition,
            then_,
            else_,
        } = &h.terminator.as_ref()?.kind
        else {
            return None;
        };
        let first = then_.target.0;
        if !body.contains(&first) || body.contains(&else_.target.0) || preds[first] != [header] {
            return None;
        }
        let (inclusive, counter, bound) = match self.defs.get(condition)?.1? {
            Op::Compare(Compare::Lt, x, y) => (false, *x, *y),
            Op::Compare(Compare::Le, x, y) => (true, *x, *y),
            _ => return None,
        };
        let at = h
            .params
            .iter()
            .position(|d| d.id == counter && d.ty == IrTy::Int)?;
        let (mut start, mut step) = (None, None);
        let mut latches = vec![];
        for &from in &preds[header] {
            let exit = &self.f.blocks[from].terminator.as_ref()?.kind;
            for (e, _) in map::edges(exit) {
                if e.target.0 != header {
                    continue;
                }
                // Payloads come first and have no argument.
                let skip = h.params.len() - e.args.len();
                let arg = *e.args.get(at.checked_sub(skip)?)?;
                if !body.contains(&from) {
                    if start.replace((arg, from)).is_some() {
                        return None;
                    }
                    continue;
                }
                let (_, op) = self.defs.get(&self.resolve(arg))?;
                let Some(Op::CheckedAdd(x, y)) = op else {
                    return None;
                };
                let by = match (self.literal(*x), self.literal(*y)) {
                    (None, Some(n)) if self.resolve(*x) == counter => n,
                    (Some(n), None) if self.resolve(*y) == counter => n,
                    _ => return None,
                };
                if by <= 0 || step.replace(by).is_some_and(|old| old != by) {
                    return None;
                }
                latches.push(from);
            }
        }
        let (start, from) = start?;
        let step = step?;
        Some((
            counter,
            Counted {
                header,
                first,
                latches,
                start,
                from,
                bound,
                inclusive,
                step,
            },
        ))
    }
}

/// The loop that gets a copy, and the conditions found for it.
pub(super) struct Scope<'a> {
    facts: &'a Facts<'a>,
    header: usize,
    body: &'a BTreeSet<usize>,
    /// Whether the guards run behind the header. Its results are known then,
    /// and the caller has made sure that they stay the same.
    entered: bool,
    /// The root of an array whose length the guards may load.
    length: &'a dyn Fn(ValueId) -> Option<ValueId>,
    pub guards: Vec<Guard>,
    /// Checked results which cannot trap behind the guards.
    pub safe: BTreeSet<ValueId>,
}

/// What a [`Reach`] rests on. An attempt that finds no Reach must leave nothing
/// in here, or a guard would vouch for operations that it never computed. So
/// every search goes through [`Basis::attempt`].
#[derive(Default)]
struct Basis {
    /// Headers of the loops whose counters occur, once per occurrence.
    counters: Vec<usize>,
    /// Checked results inside of it.
    nodes: Vec<ValueId>,
}

impl Basis {
    /// Forget what `find` added if it finds nothing.
    fn attempt<T>(&mut self, find: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let (counters, nodes) = (self.counters.len(), self.nodes.len());
        let found = find(self);
        if found.is_none() {
            self.counters.truncate(counters);
            self.nodes.truncate(nodes);
        }
        found
    }
}

impl<'a> Scope<'a> {
    pub fn new(
        facts: &'a Facts<'a>,
        header: usize,
        body: &'a BTreeSet<usize>,
        entered: bool,
        length: &'a dyn Fn(ValueId) -> Option<ValueId>,
    ) -> Self {
        Self {
            facts,
            header,
            body,
            entered,
            length,
            guards: vec![],
            safe: BTreeSet::new(),
        }
    }

    /// The values of `v` at any point of block `at`.
    fn reach(&self, v: ValueId, at: usize, depth: usize, on: &mut Basis) -> Option<Reach> {
        if depth > MAX_DEPTH {
            return None;
        }
        let v = self.facts.resolve(v);
        if let Some(&n) = self.facts.literals.get(&v) {
            return Some(Reach::Literal(n));
        }
        let &(block, op) = self.facts.defs.get(&v)?;
        if !self.body.contains(&block) || (self.entered && block == self.header && op.is_some()) {
            return Some(Reach::Invariant(v));
        }
        let found = on.attempt(|on| self.inner(v, block, op, at, depth + 1, on));
        found.or_else(|| {
            let &(lo, hi) = self.facts.proofs.spans.get(&v)?;
            (hi < MAX_SPAN).then_some(Reach::Span(lo, hi))
        })
    }

    /// A value which is the same on every iteration of the copied loop.
    fn fixed(&self, v: ValueId, at: usize, depth: usize, on: &mut Basis) -> Option<Box<Reach>> {
        on.attempt(|on| {
            let before = on.counters.len();
            let x = self.reach(v, at, depth, on)?;
            let fixed = on.counters.len() == before && exact(&x);
            fixed.then(|| Box::new(x))
        })
    }

    /// May leave a part of its basis behind on failure, see [`Scope::reach`].
    fn inner(
        &self,
        v: ValueId,
        block: usize,
        op: Option<&Op>,
        at: usize,
        depth: usize,
        on: &mut Basis,
    ) -> Option<Reach> {
        use ir::intrinsic::Intrinsic::IntBitAnd;
        let Some(op) = op else {
            let l = self.facts.counters.get(&v)?;
            if !self.facts.dom.entered(l.first, at) {
                return None;
            }
            let bound = self.fixed(l.bound, l.header, depth, on)?;
            let start = if l.header == self.header {
                Reach::Invariant(v)
            } else {
                self.reach(l.start, l.from, depth, on)?
            };
            if l.step != 1 && !exact(&start) {
                return None;
            }
            on.counters.push(l.header);
            return Some(Reach::Counter {
                start: Box::new(start),
                bound,
                inclusive: l.inclusive,
                step: l.step,
            });
        };
        Some(match op {
            Op::Length(a) => Reach::Length((self.length)(*a)?),
            Op::CheckedAdd(x, y) | Op::CheckedSub(x, y) | Op::CheckedMul(x, y) => {
                let kind = match op {
                    Op::CheckedAdd(..) => Operation::Add,
                    Op::CheckedSub(..) => Operation::Sub,
                    _ => Operation::Mul,
                };
                let x = self.reach(*x, block, depth, on)?;
                let y = self.reach(*y, block, depth, on)?;
                on.nodes.push(v);
                Reach::Pair(kind, Box::new(x), Box::new(y))
            }
            Op::CheckedDiv(x, y) => {
                let n = self.facts.literal(*y).filter(|&n| n > 0)?;
                Reach::Div(Box::new(self.reach(*x, block, depth, on)?), n)
            }
            Op::CheckedRem(x, y) => {
                let n = self.fixed(*y, block, depth, on)?;
                let spans = &self.facts.proofs.spans;
                let known =
                    |v| spans.contains_key(v) || spans.contains_key(&self.facts.resolve(*v));
                let x = if known(x) {
                    None
                } else {
                    let mut sign = Basis::default();
                    let x = self.reach(*x, block, depth, &mut sign)?;
                    // No guard looks at a dividend which is left out.
                    (!x.nonnegative()).then(|| {
                        on.nodes.append(&mut sign.nodes);
                        on.counters.append(&mut sign.counters);
                        Box::new(x)
                    })
                };
                on.nodes.push(v);
                Reach::Rem(x, n)
            }
            Op::Intrinsic(IntBitAnd, args) => {
                let mut mask = |v: ValueId| self.fixed(v, block, depth, on);
                Reach::Mask(mask(args[1]).or_else(|| mask(args[0]))?)
            }
            _ => return None,
        })
    }

    /// Whether the copied loop reaches both ends of an interval over these
    /// counters in block `at`, unless it traps before.
    fn attained(&self, mut at: usize, counters: &[usize]) -> bool {
        let mut left: BTreeSet<_> = counters.iter().copied().collect();
        // The loops around a block are nested. The innermost is the smallest.
        let mut around: Vec<_> = self
            .facts
            .loops
            .iter()
            .filter(|(h, body)| self.body.contains(h) && body.contains(&at))
            .collect();
        around.sort_by_key(|(_, body)| body.len());
        for (&header, body) in around {
            if left.is_empty() {
                break;
            }
            let closed = body.iter().all(|&b| {
                b == header
                    || crate::ir::successors(&self.facts.f.blocks[b])
                        .iter()
                        .all(|t| body.contains(&t.0) || self.traps(t.0))
            });
            let latches = self.facts.counters.values().find(|l| l.header == header);
            let every = latches.is_some_and(|l| {
                let mut latches = l.latches.iter();
                latches.all(|&l| self.facts.dom.entered(at, l))
            });
            if !closed || !every {
                return false;
            }
            left.remove(&header);
            at = header;
        }
        left.is_empty()
    }

    fn traps(&self, b: usize) -> bool {
        let exit = self.facts.f.blocks[b].terminator.as_ref();
        exit.is_some_and(|t| matches!(t.kind, Exit::Trap { .. }))
    }

    fn add(&mut self, guard: Guard, on: Basis) -> bool {
        if !self.guards.contains(&guard) {
            if self.guards.len() == MAX_GUARDS {
                return false;
            }
            self.guards.push(guard);
        }
        self.safe.extend(on.nodes);
        true
    }

    /// Guard the access of the array with this root at `index` in block `at`.
    pub fn index(&mut self, root: ValueId, index: ValueId, at: usize) -> bool {
        let mut on = Basis::default();
        let Some(reach) = self.reach(index, at, 0, &mut on) else {
            return false;
        };
        let mut once = BTreeSet::new();
        on.counters.iter().all(|h| once.insert(*h))
            && self.attained(at, &on.counters)
            && self.add(Guard::Index(root, reach), on)
    }

    /// Guard the checked arithmetic of the loop as far as possible.
    pub fn all_arithmetic(&mut self, f: &Function, blocks: impl DoubleEndedIterator<Item = usize>) {
        // The last operation of an expression covers those before it.
        for b in blocks.rev() {
            for i in f.blocks[b].instructions.iter().rev() {
                self.arithmetic(i, b);
            }
        }
    }

    /// Guard the checked operation `i` of block `at`, unless another guard or
    /// the code around the loop already proves it.
    fn arithmetic(&mut self, i: &Instruction, at: usize) {
        let v = i.result.id;
        if !matches!(
            i.op,
            Op::CheckedAdd(..) | Op::CheckedSub(..) | Op::CheckedMul(..)
        ) || self.safe.contains(&v)
            || self.facts.proofs.no_overflow.contains(&v)
        {
            return;
        }
        let mut on = Basis::default();
        if let Some(reach) = self.reach(v, at, 0, &mut on)
            && on.nodes.contains(&v)
            && self.attained(at, &on.counters)
        {
            self.add(Guard::Fits(reach), on);
        }
    }
}

/// Whether both ends are the same value.
fn exact(x: &Reach) -> bool {
    match x {
        Reach::Literal(_) | Reach::Invariant(_) | Reach::Length(_) => true,
        Reach::Span(lo, hi) => lo == hi,
        Reach::Pair(_, x, y) => exact(x) && exact(y),
        Reach::Div(x, _) => exact(x),
        Reach::Counter { .. } | Reach::Mask(_) | Reach::Rem(..) => false,
    }
}

impl<M: Module> Slots<'_, '_, M> {
    /// Emit the conditions of a loop copy. `len` returns the length of a
    /// promoted array.
    pub(super) fn require_reach(
        &mut self,
        guards: &[Guard],
        len: impl Fn(ValueId) -> Value,
        fallback: Block,
    ) {
        for guard in guards {
            match guard {
                Guard::Index(root, x) => {
                    let (lo, hi) = self.ends(x, fallback);
                    let len = len(*root);
                    // With a nonnegative lower end this also holds for the
                    // upper one, or the loop has no iteration.
                    let fits = self.body.b.ins().icmp(IntCC::SignedLessThan, hi, len);
                    self.require(fits, fallback);
                    self.require_sign(x, lo, fallback);
                }
                Guard::Fits(x) => {
                    self.ends(x, fallback);
                }
            }
        }
    }

    fn require_sign(&mut self, x: &Reach, lo: Value, fallback: Block) {
        if !x.nonnegative() {
            let b = &mut self.body.b;
            let ok = b.ins().icmp_imm_s(IntCC::SignedGreaterThanOrEqual, lo, 0);
            self.require(ok, fallback);
        }
    }

    /// Both ends of `x`. They are the same CLIF value if `x` is exact.
    fn ends(&mut self, x: &Reach, fallback: Block) -> (Value, Value) {
        let both = |v| (v, v);
        match x {
            Reach::Literal(n) => both(self.body.b.ins().iconst(I64, *n)),
            Reach::Invariant(v) => both(self.read(*v)),
            Reach::Length(a) => both(self.load(*a, scalar::LEN, I64)),
            Reach::Span(lo, hi) => {
                let b = &mut self.body.b;
                (b.ins().iconst(I64, *lo), b.ins().iconst(I64, *hi))
            }
            Reach::Counter {
                start,
                bound,
                inclusive,
                step,
            } => {
                let (lo, _) = self.ends(start, fallback);
                let (bound, _) = self.ends(bound, fallback);
                let b = &mut self.body.b;
                // This may wrap for a loop without iterations. Nothing that
                // depends on the counter runs then.
                let last = if *inclusive {
                    bound
                } else {
                    b.ins().iadd_imm_s(bound, -1)
                };
                if *step == 1 {
                    return (lo, last);
                }
                // With a nonnegative start the distance cannot wrap.
                self.require_sign(start, lo, fallback);
                let b = &mut self.body.b;
                let span = b.ins().isub(last, lo);
                let step = b.ins().iconst(I64, *step);
                let rest = b.ins().srem(span, step);
                (lo, b.ins().isub(last, rest))
            }
            Reach::Pair(op, x, y) => {
                let (a, b) = self.ends(x, fallback);
                let (c, d) = self.ends(y, fallback);
                let (c, d) = match op {
                    Operation::Add => (c, d),
                    Operation::Sub => (d, c),
                    Operation::Mul => {
                        self.require_sign(x, a, fallback);
                        self.require_sign(y, c, fallback);
                        (c, d)
                    }
                };
                let mut end = |x, y| {
                    let b = &mut self.body.b;
                    let (value, overflow) = match op {
                        Operation::Add => b.ins().sadd_overflow(x, y),
                        Operation::Sub => b.ins().ssub_overflow(x, y),
                        Operation::Mul => b.ins().smul_overflow(x, y),
                    };
                    let ok = b.ins().icmp_imm_s(IntCC::Equal, overflow, 0);
                    self.require(ok, fallback);
                    value
                };
                let first = end(a, c);
                let last = if (a, c) == (b, d) { first } else { end(b, d) };
                (first, last)
            }
            Reach::Div(x, n) => {
                let (lo, hi) = self.ends(x, fallback);
                let b = &mut self.body.b;
                let n = b.ins().iconst(I64, *n);
                let first = b.ins().sdiv(lo, n);
                let last = if lo == hi { first } else { b.ins().sdiv(hi, n) };
                (first, last)
            }
            Reach::Mask(m) => {
                let (hi, _) = self.ends(m, fallback);
                self.require_sign(m, hi, fallback);
                (self.body.b.ins().iconst(I64, 0), hi)
            }
            Reach::Rem(x, n) => {
                if let Some(x) = x {
                    let (lo, _) = self.ends(x, fallback);
                    self.require_sign(x, lo, fallback);
                }
                let (n, _) = self.ends(n, fallback);
                let b = &mut self.body.b;
                let ok = b.ins().icmp_imm_s(IntCC::SignedGreaterThan, n, 0);
                self.require(ok, fallback);
                let b = &mut self.body.b;
                (b.ins().iconst(I64, 0), b.ins().iadd_imm_s(n, -1))
            }
        }
    }
}
