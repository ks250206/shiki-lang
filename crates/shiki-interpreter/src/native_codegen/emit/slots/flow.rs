//! Which scalar Slots already hold their SSA value (Issue #611).
//!
//! Suppose block F stores a scalar `v` and F dominates the current block. To
//! redefine `v`, control has to pass its definition again, and every path from
//! there back to this point runs through F and its store. So the Slot can only
//! lose `v` if another value which shares it (#609) is written in between.
//! [`SlotMap::written`] lists every scalar that a block or an edge may write,
//! including code that is emitted later, so [`Flow::holds`] looks for such a
//! write on the paths that lead here without passing F once more.
//!
//! Dominance uses the split graph of the Core verifier. A trap leaves a block
//! from its entry node, so a cleanup handler never inherits what the trapping
//! block wrote before it failed. But it may have written something, so its
//! writes count against older stores. A store on a cold path, or on only one
//! side of a conditional, dominates neither the hot path nor the merge.
use super::*;

pub(super) struct Flow {
    /// Preorder interval per split node, None when unreachable.
    span: Vec<Option<(usize, usize)>>,
    /// Leading block parameters that every incoming edge delivers in memory.
    delivered: Vec<usize>,
    /// Blocks whose successful end has the Slot written.
    origin: BTreeMap<ValueId, Vec<usize>>,
    /// Predecessors, over ordinary and trap edges.
    preds: Vec<Vec<usize>>,
    /// Values which may be written to each Slot inside a block, then those
    /// which an edge may write on the way into a block.
    inside: BTreeMap<SlotId, Vec<(usize, ValueId)>>,
    before: BTreeMap<SlotId, Vec<(usize, ValueId)>>,
    /// The block being emitted.
    block: usize,
    /// Blocks on paths from the key to `block` which do not pass the key again.
    between: BTreeMap<usize, Vec<bool>>,
}

impl Flow {
    /// `handlers` holds the target of the failure path of each block. A loop
    /// prologue adds some to those of Core, see
    /// [`crate::ir::split_dominators_with`].
    /// `loaded` tells whether the arguments of `f` are all in their Slots.
    pub(super) fn new(
        f: &Function,
        map: &SlotMap,
        handlers: &[Option<ir::BlockId>],
        loaded: bool,
    ) -> Self {
        let traps: Vec<_> = handlers
            .iter()
            .enumerate()
            .filter_map(|(b, h)| Some((b, (*h)?.0)))
            .collect();
        let idom = crate::ir::split_dominators_with(&f.blocks, &traps);
        let mut preds = vec![Vec::new(); f.blocks.len()];
        for (b, block) in f.blocks.iter().enumerate() {
            for t in ir::seq::successors(block) {
                preds[t.0].push(b);
            }
        }
        for &(b, h) in &traps {
            preds[h].push(b);
        }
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
        // The prologue loads every parameter of the first block, unless they
        // arrived in registers.
        let mut delivered: Vec<_> = f.blocks.iter().map(|b| b.params.len()).collect();
        if !loaded {
            delivered[0] = 0;
        }
        for b in &f.blocks {
            let mut edge = |e: &Edge| {
                let n = &mut delivered[e.target.0];
                *n = (*n).min(f.blocks[e.target.0].params.len() - e.args.len());
            };
            match &b.terminator.as_ref().unwrap().kind {
                Exit::Jump(e) | Exit::TailJump(e) => edge(e),
                Exit::Branch { then_, else_, .. } => {
                    edge(then_);
                    edge(else_);
                }
                Exit::Switch { cases, default, .. } => {
                    cases.iter().for_each(|c| edge(&c.edge));
                    default.iter().for_each(edge);
                }
                Exit::Return(_) | Exit::Trap { .. } | Exit::Unreachable | Exit::Resume => {}
            }
        }
        let writers = |region: fn(&Function, usize) -> usize| {
            let mut out = BTreeMap::<_, Vec<_>>::new();
            for b in 0..f.blocks.len() {
                for &v in map.written(region(f, b)) {
                    out.entry(map.slot(v)).or_default().push((b, v));
                }
            }
            out
        };
        Self {
            span,
            delivered,
            origin: BTreeMap::new(),
            preds,
            inside: writers(|_, b| b),
            before: writers(map::edge_region),
            block: 0,
            between: BTreeMap::new(),
        }
    }

    /// Start emitting block `b`. Returns how many leading parameters are
    /// already in their Slots.
    pub(super) fn enter(&mut self, b: usize) -> usize {
        self.block = b;
        self.between.clear();
        self.delivered[b]
    }

    /// Record the Slots written on every path to the end of the current block.
    pub(super) fn leave(&mut self, synced: &BTreeSet<ValueId>) {
        for &id in synced {
            self.origin.entry(id).or_default().push(self.block);
        }
    }

    /// What [`Flow::leave`] has recorded for block `b`.
    pub(super) fn left(&self, b: usize) -> impl Iterator<Item = ValueId> {
        let all = self.origin.iter();
        all.filter_map(move |(&v, blocks)| blocks.contains(&b).then_some(v))
    }

    /// Whether `slot` holds `id` when the current block starts, because of a
    /// store recorded earlier. A dominator that is emitted later has no
    /// record, which is only pessimistic.
    pub(super) fn holds(&mut self, id: ValueId, slot: SlotId) -> bool {
        let Some((start, end)) = self.span[2 * self.block] else {
            return false;
        };
        // Fewest blocks lie behind the closest dominator. Dominators of one
        // node are nested, so that is the one which starts last.
        let Some(&from) = self.origin.get(&id).and_then(|blocks| {
            blocks
                .iter()
                .filter(|&&b| self.span[2 * b + 1].is_some_and(|(s, e)| s <= start && end <= e))
                .max_by_key(|&&b| self.span[2 * b + 1])
        }) else {
            return false;
        };
        let (preds, block) = (&self.preds, self.block);
        let between = self.between.entry(from).or_insert_with(|| {
            let mut seen = vec![false; preds.len()];
            let mut work = vec![block];
            while let Some(b) = work.pop() {
                for &p in &preds[b] {
                    if p != from && !std::mem::replace(&mut seen[p], true) {
                        work.push(p);
                    }
                }
            }
            seen
        });
        let other = |writers: &BTreeMap<SlotId, Vec<(usize, ValueId)>>, here: bool| {
            writers.get(&slot).is_some_and(|w| {
                w.iter()
                    .any(|&(b, v)| v != id && (between[b] || here && b == block))
            })
        };
        // The edge into this block has already been taken. The block itself
        // only counts when a loop comes back without passing `from`.
        !other(&self.before, true) && !other(&self.inside, false)
    }
}
