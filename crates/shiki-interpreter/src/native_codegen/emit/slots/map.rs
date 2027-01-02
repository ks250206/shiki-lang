//! Logical `ValueId` to physical Slot (Issue #609, ADR 0333).
//!
//! [`SlotMap`] is the only source of Slot indices in a frame. Every Site
//! operand, load, store, parameter, result, release list and edge copy goes
//! through it. A value without an entry never reaches memory.
//!
//! A frame is `[owners][immediates][scalars][scratch closure][edge staging]`.
//! A Slot never changes its class, so a scalar store cannot hide an owner and
//! a release never meets the bits of a scalar.
//!
//! An owner occupies its Slot from its definition until the emitted code
//! really clears it (a move) or an edge releases it. That is longer than
//! plain liveness: a borrow at the last use leaves the reference in place.
//! Reuse therefore always writes into a Slot which holds no owner.
//! A dead owner which became a reuse token (#617) keeps its Slot in the same
//! way, from the acquire to the consume, the abandon edge or the failure path.
//! Owners that edges pass to one another prefer one Slot. A move between two
//! values of the same Slot then needs no code, so a loop does not pay for the
//! owners it only carries along.
//! An immediate occupies its Slot from its definition to its last use, over
//! ordinary, back, tail and unwind edges alike. A scalar register is spilled
//! per block, so its Slot is reserved between its first and last spill there.
use super::*;
use crate::ir::{
    core::{Compare, Edge},
    seq,
};
use std::collections::HashMap;

/// Physical index in `Frame.slots`. Distinct from [`ValueId`] on purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::native_codegen) struct SlotId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Owner,
    Immediate,
    Scalar,
}

/// Static frame layout of one function. Counts Slots, 48 bytes each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotStats {
    pub function: String,
    /// Definitions in the final Core.
    pub values: usize,
    /// The identity layout: `max(ValueId) + 1`, scratch and edge staging.
    pub logical: usize,
    /// Slots which this frame really reserves.
    pub physical: usize,
    /// Values that live in registers only and never reach a Slot.
    pub register_only: usize,
    /// Values stored in a Slot at least once, by class.
    pub owners: usize,
    pub immediates: usize,
    pub scalars: usize,
    /// Scalars stored only on a failure path, for the diagnostic text.
    pub diagnostic_only: usize,
    /// Scalar operands and results of calls through the Slot convention.
    pub call_scalars: usize,
    /// Scalars stored in order to return them.
    pub returned_scalars: usize,
    /// Physical Slots per class, then the implicit temporaries.
    pub owner_slots: usize,
    pub immediate_slots: usize,
    pub scalar_slots: usize,
    pub scratch: usize,
    pub staging: usize,
    /// Owner moves over edges, and those that stay in their Slot.
    pub edge_moves: usize,
    pub kept_moves: usize,
    /// No physical frame at all (direct calls, #610).
    pub frameless: bool,
    /// Frameless, with an option among its values.
    pub composite: bool,
    /// Why this function needs a frame. Set exactly when not `frameless`.
    pub exclusion: Option<Exclusion>,
    /// Why this function kept the identity layout.
    pub identity: Option<&'static str>,
}

pub(in crate::native_codegen) struct SlotMap {
    slots: BTreeMap<ValueId, SlotId>,
    /// Owners in their Slots at the end of each block, before its edges.
    /// None in the identity layout, where a stale release is harmless.
    held: Option<Vec<Vec<ValueId>>>,
    /// Scalars that may be written to a Slot, sorted, per region of
    /// [`Facts::spans`]. None in the identity layout: nothing is shared.
    written: Option<Vec<Vec<ValueId>>>,
    /// Further Slots for the owners of virtual records (#1245), by the Slot
    /// of the first owner. Records in one Slot never hold owners at a time.
    extras: BTreeMap<SlotId, std::ops::Range<u32>>,
    /// Edge staging beyond [`Facts::staging`], for those owners (#1263).
    staged: usize,
    /// Slots in the frame, without the extra result of a fused kernel.
    pub size: usize,
}

/// Everything the emitted code will do with Slots.
pub(super) struct Facts<'a> {
    pub f: &'a Function,
    pub payloads: &'a payload::Payloads,
    pub plan: &'a abi::Frame,
    /// Owners released before their block ends (#580), per block.
    pub early: &'a [Vec<early::Early>],
    pub regs: &'a BTreeMap<ValueId, scalar::Register>,
    pub direct: &'a [Option<DirectCall>],
    pub proofs: &'a Proofs,
    pub comparisons: &'a [Option<Comparison>],
    /// Instructions which `value-ops` emits itself (#611), per block. Empty
    /// with that pass disabled.
    pub routes: &'a [Vec<Option<Route>>],
    /// Target of the failure path of each block.
    pub handlers: &'a [Option<ir::BlockId>],
    /// Logical ID reserved for the #586 closure, above every Core value.
    pub scratch: Option<ValueId>,
}

/// Parallel copy of one edge, in the order of `shiki_rt_edge`.
pub(super) struct Copies {
    pub src: Vec<ValueId>,
    pub dst: Vec<ValueId>,
    pub moves: Vec<u8>,
    /// Original field indices of the leading runtime projections.
    pub fields: Vec<usize>,
    /// (parameter, field) projections delivered directly in registers.
    pub loads: Vec<(ValueId, usize)>,
    /// (parameter, argument) pairs that stay in registers.
    pub regs: Vec<(ValueId, ValueId)>,
    /// The further owners of virtual records: source, destination and move.
    pub further: Vec<(SlotId, SlotId, u8)>,
}

impl Copies {
    pub fn new(
        f: &Function,
        e: &Edge,
        selector: Option<ValueId>,
        transfer: &abi::Transfer,
        regs: &BTreeMap<ValueId, scalar::Register>,
        payloads: &payload::Payloads,
    ) -> Self {
        let params = &f.blocks[e.target.0].params;
        let payload = params.len() - e.args.len();
        let mut out = Self {
            src: vec![],
            dst: vec![],
            moves: vec![],
            fields: vec![],
            loads: vec![],
            regs: vec![],
            further: vec![],
        };
        for (k, d) in params[..payload].iter().enumerate() {
            // reuse_edge may take all fields out of a dying selector. Its
            // token records the original arity, so keep that prefix intact.
            if transfer.acquire.is_empty() {
                if payloads.unused.contains(&d.id) {
                    continue;
                }
                if payloads.scalars.contains(&d.id) || payloads.cursors.contains(&d.id) {
                    out.loads.push((d.id, k));
                    continue;
                }
            }
            out.src.push(selector.expect("verified switch payload"));
            out.dst.push(d.id);
            out.moves.push(0);
            out.fields.push(k);
        }
        for (&v, param) in e.args.iter().zip(&params[payload..]) {
            if regs.contains_key(&param.id) || payloads.cursors.contains(&param.id) {
                out.regs.push((param.id, v));
            } else {
                out.src.push(v);
                out.dst.push(param.id);
                out.moves
                    .push(u8::from(transfer.args.contains(&Action::Move(v))));
            }
        }
        out
    }

    /// Drop the moves whose source and destination share a Slot, and return
    /// their arguments. Those owners stay where they are, so the edge must not
    /// release them either. An edge with reuse tokens (#617) keeps every move:
    /// `reuse_edge` empties the sources before it handles the tokens. So does
    /// the identity layout, where no two values share a Slot.
    pub fn keep_in_place(&mut self, map: &SlotMap, transfer: &abi::Transfer) -> Vec<ValueId> {
        let mut kept = vec![];
        if !map.is_compressed() || !transfer.acquire.is_empty() {
            return kept;
        }
        for i in (self.fields.len()..self.src.len()).rev() {
            if self.moves[i] == 1 && map.slot(self.src[i]) == map.slot(self.dst[i]) {
                kept.push(self.src.remove(i));
                self.dst.remove(i);
                self.moves.remove(i);
            }
        }
        kept
    }

    /// Let the other owners of every record follow the first one (#1263). Each
    /// of them has a Slot, and the edge treats it like that of any owner: it
    /// stages all sources, drops what dies, and only then fills the targets.
    /// Two records in one Slot also share these, so [`Self::keep_in_place`]
    /// goes first. `owners` counts those of a parameter.
    pub fn add_further(&mut self, map: &SlotMap, owners: impl Fn(ValueId) -> usize) {
        for i in self.fields.len()..self.src.len() {
            let (src, dst) = (self.src[i], self.dst[i]);
            for n in 1..owners(dst) {
                let pair = (map.extra(src, n), map.extra(dst, n), self.moves[i]);
                self.further.push(pair);
            }
        }
    }

    /// Drop the copy of one parameter. Report whether it was a move.
    pub fn discard(&mut self, param: ValueId) -> Option<bool> {
        let n = self.fields.len();
        let i = n + self.dst[n..].iter().position(|&d| d == param)?;
        self.src.remove(i);
        self.dst.remove(i);
        Some(self.moves.remove(i) == 1)
    }

    /// Finalize the Site after removing in-place moves. Code 4 requests an
    /// owned projection by original field index. Dense prefixes (including
    /// every reuse edge) retain their existing encoding.
    pub fn encode_fields(&mut self) -> Result<(), Error> {
        self.moves.extend(self.further.iter().map(|&(.., m)| m));
        let n = self.fields.len();
        if self.fields.iter().copied().ne(0..n) {
            self.moves[..n].fill(4);
            for &k in &self.fields {
                let field =
                    u32::try_from(k).map_err(|_| reject(Span::default(), "native slot width"))?;
                self.moves.extend(field.to_ne_bytes());
            }
        }
        Ok(())
    }

    /// Slots that `shiki_rt_edge` uses at the end of the frame. It stages a
    /// single move in a local variable.
    /// An edge with reuse tokens (`reuse_edge`, #617) always stages.
    fn staging(&self, transfer: &abi::Transfer) -> usize {
        if self.fields.is_empty() && self.moves == [1] && transfer.acquire.is_empty() {
            0
        } else {
            self.src.len()
        }
    }
}

pub(super) fn edges(kind: &Exit) -> Vec<(&Edge, Option<ValueId>)> {
    match kind {
        Exit::Jump(e) | Exit::TailJump(e) => vec![(e, None)],
        Exit::Branch { then_, else_, .. } => vec![(then_, None), (else_, None)],
        Exit::Switch {
            value,
            cases,
            default,
        } => cases
            .iter()
            .map(|c| (&c.edge, Some(*value)))
            .chain(default.iter().map(|e| (e, None)))
            .collect(),
        Exit::Return(_) | Exit::Trap { .. } | Exit::Resume | Exit::Unreachable => vec![],
    }
}

/// Regions of [`Facts::spans`] and [`SlotMap::written`]: the blocks, then the
/// entry of the frame, then the edges into each block.
pub(super) fn frame_region(f: &Function) -> usize {
    f.blocks.len()
}
pub(super) fn edge_region(f: &Function, target: usize) -> usize {
    f.blocks.len() + 1 + target
}

pub(super) type Comparison = (Compare, ValueId, ValueId);

/// Per block, the two operands a failed comparison assertion displays. They
/// are not Core operands of the trap block, so Core liveness misses them.
pub(super) fn comparisons(f: &Function) -> Vec<Option<Comparison>> {
    let mut out = vec![None; f.blocks.len()];
    for pred in &f.blocks {
        let Exit::Branch {
            condition, else_, ..
        } = &pred.terminator.as_ref().unwrap().kind
        else {
            continue;
        };
        let bi = else_.target.0;
        let t = f.blocks[bi].terminator.as_ref().unwrap();
        if out[bi].is_none() && matches!(&t.kind, Exit::Trap { code, .. } if code == EXPLICIT_TRAP)
        {
            out[bi] = pred.instructions.iter().find_map(|i| match i.op {
                Op::Compare(k, x, y) if i.result.id == *condition && i.result.span == t.span => {
                    Some((k, x, y))
                }
                _ => None,
            });
        }
    }
    out
}

/// Lowest free index first, so frames stay dense and deterministic.
#[derive(Default)]
struct Pool {
    taken: Vec<u64>,
    size: usize,
}

impl Pool {
    fn set(&mut self, n: usize) {
        if n / 64 >= self.taken.len() {
            self.taken.resize(n / 64 + 1, 0);
        }
        self.taken[n / 64] |= 1 << (n % 64);
        self.size = self.size.max(n + 1);
    }
    fn clear(&mut self, n: usize) {
        self.taken[n / 64] &= !(1 << (n % 64));
    }
    fn is_free(&self, n: usize) -> bool {
        self.taken
            .get(n / 64)
            .is_none_or(|w| w & (1 << (n % 64)) == 0)
    }
    /// The first free index among `wanted`, else the lowest one.
    fn prefer(&mut self, wanted: &[usize]) -> usize {
        match wanted.iter().find(|&&n| self.is_free(n)) {
            Some(&n) => {
                self.set(n);
                n
            }
            None => self.take(),
        }
    }
    fn take(&mut self) -> usize {
        let word = self
            .taken
            .iter()
            .position(|w| *w != u64::MAX)
            .unwrap_or(self.taken.len());
        let bit = self
            .taken
            .get(word)
            .map_or(0, |w| w.trailing_ones() as usize);
        self.set(word * 64 + bit);
        word * 64 + bit
    }
    fn reset(&mut self) {
        self.taken.fill(0);
    }
}

/// Above this many spilled scalars in one block (a huge literal array),
/// give each scalar its own Slot instead of searching for overlaps.
const SCALAR_LIMIT: usize = 4096;

impl Facts<'_> {
    fn class(&self, v: ValueId) -> Class {
        if self.regs.contains_key(&v) {
            Class::Scalar
        } else if self.plan.values[&v].mode(false) == abi::PassMode::Own {
            Class::Owner
        } else {
            Class::Immediate
        }
    }

    fn early(&self, b: usize, at: usize) -> Option<&early::Early> {
        Some(&self.early.get(b)?[at])
    }

    fn inlined(&self, b: usize, at: usize) -> bool {
        let i = &self.f.blocks[b].instructions[at];
        early::inlined(i, self.plan, self.regs, self.early(b, at))
    }

    fn route(&self, b: usize, at: usize) -> Option<Route> {
        self.routes.get(b)?[at]
    }

    /// Scalars stored or loaded through a Slot by instruction `at` of block
    /// `b`: the spilled operands, and whether the result arrives in memory.
    fn spills(&self, b: usize, at: usize) -> (Vec<ValueId>, bool) {
        let i = &self.f.blocks[b].instructions[at];
        if self.inlined(b, at) {
            return match &i.op {
                Op::Index(_, k) if !self.proofs.in_bounds.contains(&i.result.id) => {
                    (vec![*k], false)
                }
                Op::Intrinsic(ir::intrinsic::Intrinsic::StrByte, args)
                    if !self.proofs.in_bounds.contains(&i.result.id) =>
                {
                    (vec![args[1]], false)
                }
                _ => (vec![], false),
            };
        }
        if matches!(&i.op, Op::Call { target: Callee::Direct(id), .. } if self.direct[id.0].is_some())
        {
            return (vec![], false);
        }
        if let Some(route) = self.route(b, at) {
            return (route.spills(i), false);
        }
        let mut ids = seq::operands(&i.op);
        ids.retain(|v| self.regs.contains_key(v));
        (ids, self.regs.contains_key(&i.result.id))
    }

    /// Owners whose Slot is empty after this instruction succeeded. Follow
    /// the emitted code, not the plan: the unboxed Option and Result
    /// constructors retain their payload and leave the source to the edge.
    /// An acquired source stays as a reuse token, a consumed token leaves.
    /// An owner which an edge of this block acquires also keeps its Slot: the
    /// last field read may already have released it, and `reuse_edge` must
    /// then find an empty Slot instead of another owner.
    fn vacated(&self, b: usize, at: usize) -> Vec<ValueId> {
        let plan = &self.plan.blocks[b];
        let mut out = self.cleared(b, at);
        out.extend(self.early(b, at).into_iter().flat_map(|e| &e.arrays));
        out.retain(|v| {
            let mut tokens = plan.exits.iter().flat_map(|e| &e.acquire);
            tokens.all(|t| t.slot != *v)
        });
        out
    }

    fn cleared(&self, b: usize, at: usize) -> Vec<ValueId> {
        let i = &self.f.blocks[b].instructions[at];
        let step = &self.plan.blocks[b].steps[at];
        if step.acquire.is_some() {
            return vec![];
        }
        if step.last_projection {
            let early = self.early(b, at).is_some_and(|e| e.record);
            let runtime = early || !self.regs.contains_key(&i.result.id);
            return if self.plan.rc_elision && runtime {
                seq::operands(&i.op)
            } else {
                vec![]
            };
        }
        let repr = self.plan.values[&i.result.id];
        if self.plan.rc_elision
            && matches!(i.op, Op::Variant(..))
            && (repr == Repr::EnumTag || repr.is_unboxed_option_or_result())
        {
            return vec![];
        }
        step.args
            .iter()
            .filter_map(|a| match a {
                Action::Move(v) => Some(*v),
                _ => None,
            })
            .chain(step.consume)
            .collect()
    }

    /// Slot values read by the exit of a block, over all its edges.
    fn exit_uses(&self, bi: usize) -> Vec<ValueId> {
        let mut uses = seq::exit_uses(&self.f.blocks[bi].terminator.as_ref().unwrap().kind);
        if let Some((_, x, y)) = self.comparisons[bi] {
            uses.extend([x, y]);
        }
        uses
    }

    fn successors(&self, bi: usize) -> Vec<usize> {
        let mut out: Vec<_> = seq::successors(&self.f.blocks[bi])
            .into_iter()
            .map(|b| b.0)
            .collect();
        if let Some(h) = self.handlers[bi]
            && !out.contains(&h.0)
        {
            out.push(h.0);
        }
        out
    }

    /// Reverse postorder, so a definition precedes every dominated block.
    /// Unreachable blocks follow in index order.
    fn order(&self) -> Vec<usize> {
        let n = self.f.blocks.len();
        let mut seen = vec![false; n];
        let mut post = Vec::with_capacity(n);
        let mut stack = vec![(0, self.successors(0))];
        seen[0] = true;
        while let Some((b, next)) = stack.last_mut() {
            if let Some(t) = next.pop() {
                if !std::mem::replace(&mut seen[t], true) {
                    let succ = self.successors(t);
                    stack.push((t, succ));
                }
            } else {
                post.push(*b);
                stack.pop();
            }
        }
        post.reverse();
        post.extend((0..n).filter(|&b| !seen[b]));
        post
    }

    /// Immediates needed on entry to each block, without its parameters.
    fn immediates_in(&self) -> Vec<BTreeSet<ValueId>> {
        let n = self.f.blocks.len();
        let tracked = |v: &ValueId| self.class(*v) == Class::Immediate;
        let mut live = vec![BTreeSet::new(); n];
        if !self.plan.values.keys().any(tracked) {
            return live;
        }
        let mut defs = vec![BTreeSet::new(); n];
        for (b, block) in self.f.blocks.iter().enumerate() {
            defs[b].extend(block.params.iter().map(|d| d.id).filter(tracked));
            for i in &block.instructions {
                let used = seq::operands(&i.op);
                live[b].extend(
                    used.into_iter()
                        .filter(|v| tracked(v) && !defs[b].contains(v)),
                );
                defs[b].extend(Some(i.result.id).filter(tracked));
            }
            let used = self.exit_uses(b);
            live[b].extend(
                used.into_iter()
                    .filter(|v| tracked(v) && !defs[b].contains(v)),
            );
        }
        let succ: Vec<_> = (0..n).map(|b| self.successors(b)).collect();
        let order = self.order();
        loop {
            let mut changed = false;
            for &b in order.iter().rev() {
                for &t in &succ[b] {
                    let new: Vec<_> = live[t]
                        .iter()
                        .copied()
                        .filter(|v| !defs[b].contains(v) && !live[b].contains(v))
                        .collect();
                    changed |= !new.is_empty();
                    live[b].extend(new);
                }
            }
            if !changed {
                return live;
            }
        }
    }

    /// Memory values that occupy Slots when a block starts.
    fn start(&self, bi: usize, immediates: &[BTreeSet<ValueId>]) -> Vec<ValueId> {
        let mut out = self.plan.blocks[bi].inputs.clone();
        out.extend(self.plan.blocks[bi].tokens.iter().map(|t| t.slot));
        out.extend(
            self.f.blocks[bi]
                .params
                .iter()
                .map(|d| d.id)
                .filter(|&v| self.class(v) == Class::Immediate),
        );
        out.extend(&immediates[bi]);
        out
    }

    fn staging(&self) -> usize {
        let mut most = 0;
        for (block, plan) in self.f.blocks.iter().zip(&self.plan.blocks) {
            let kind = &block.terminator.as_ref().unwrap().kind;
            for ((e, selector), transfer) in edges(kind).into_iter().zip(&plan.exits) {
                let copies = Copies::new(self.f, e, selector, transfer, self.regs, self.payloads);
                most = most.max(copies.staging(transfer));
            }
        }
        most
    }

    /// Ranges of positions per region between the first and the last use of
    /// each scalar's Slot. Regions are the blocks, then the frame entry, then
    /// the payload written by a switch edge into each block. Slots are only
    /// reserved within a region. `flow` carries a store into another region
    /// when no write listed here can have replaced it.
    fn spans(&self) -> Vec<Vec<(ValueId, usize, usize)>> {
        fn touch(row: &mut BTreeMap<ValueId, (usize, usize)>, v: ValueId, at: usize) {
            row.entry(v).or_insert((at, at)).1 = at;
        }
        let n = self.f.blocks.len();
        let mut rows = vec![BTreeMap::new(); 2 * n + 1];
        for (b, block) in self.f.blocks.iter().enumerate() {
            for (at, i) in block.instructions.iter().enumerate() {
                let (ids, result) = self.spills(b, at);
                for v in ids.into_iter().chain(result.then_some(i.result.id)) {
                    touch(&mut rows[b], v, at);
                }
            }
            let end = block.instructions.len();
            let kind = &block.terminator.as_ref().unwrap().kind;
            if let Exit::Return(v) = kind
                && self.regs.contains_key(v)
            {
                touch(&mut rows[b], *v, end);
            }
            if let Some((_, x, y)) = self.comparisons[b] {
                for v in [x, y] {
                    if self.regs.contains_key(&v) {
                        touch(&mut rows[b], v, end);
                    }
                }
            }
            for ((e, selector), transfer) in edges(kind).into_iter().zip(&self.plan.blocks[b].exits)
            {
                let copies = Copies::new(self.f, e, selector, transfer, self.regs, self.payloads);
                for &v in &copies.dst[..copies.fields.len()] {
                    if self.regs.contains_key(&v) {
                        touch(&mut rows[edge_region(self.f, e.target.0)], v, 0);
                    }
                }
            }
        }
        // shiki_rt_frame writes every parameter at once.
        for d in &self.f.blocks[0].params {
            if self.regs.contains_key(&d.id) {
                touch(&mut rows[frame_region(self.f)], d.id, 0);
            }
        }
        rows.into_iter()
            .map(|row| {
                let mut row: Vec<_> = row.into_iter().map(|(v, (a, b))| (v, a, b)).collect();
                row.sort_by_key(|&(v, a, _)| (a, v));
                row
            })
            .collect()
    }

    fn color_scalars(
        &self,
        spans: &[Vec<(ValueId, usize, usize)>],
    ) -> (Vec<(ValueId, usize)>, usize) {
        let mut places = BTreeMap::<ValueId, Vec<(usize, usize, usize)>>::new();
        let mut sequence = vec![];
        for (region, row) in spans.iter().enumerate() {
            for &(v, a, b) in row {
                let list = places.entry(v).or_default();
                if list.is_empty() {
                    sequence.push(v);
                }
                list.push((region, a, b));
            }
        }
        if spans.iter().any(|row| row.len() > SCALAR_LIMIT) {
            let n = sequence.len();
            return (sequence.into_iter().zip(0..).collect(), n);
        }
        let mut pool = Pool::default();
        let mut colored = vec![Vec::new(); spans.len()];
        let mut out = vec![];
        for v in sequence {
            pool.reset();
            for &(region, a, b) in &places[&v] {
                for &(from, to, slot) in &colored[region] {
                    if from <= b && a <= to {
                        pool.set(slot);
                    }
                }
            }
            let slot = pool.take();
            for &(region, a, b) in &places[&v] {
                colored[region].push((a, b, slot));
            }
            out.push((v, slot));
        }
        (out, pool.size)
    }

    /// Groups of owners that edges pass to one another, as the number of the
    /// group of each member. Only a hint for [`Self::color_memory`]: members
    /// may be alive together.
    fn webs(&self) -> HashMap<ValueId, usize> {
        fn root(up: &mut [usize], mut n: usize) -> usize {
            while up[n] != n {
                up[n] = up[up[n]];
                n = up[n];
            }
            n
        }
        let mut ids = HashMap::new();
        let mut up: Vec<usize> = vec![];
        for block in &self.f.blocks {
            for (e, _) in edges(&block.terminator.as_ref().unwrap().kind) {
                let params = &self.f.blocks[e.target.0].params;
                let payload = params.len() - e.args.len();
                for (&v, p) in e.args.iter().zip(&params[payload..]) {
                    if self.class(v) != Class::Owner || self.class(p.id) != Class::Owner {
                        continue;
                    }
                    let [a, b] = [v, p.id].map(|v| {
                        let n = *ids.entry(v).or_insert_with(|| {
                            up.push(up.len());
                            up.len() - 1
                        });
                        root(&mut up, n)
                    });
                    up[a] = b;
                }
            }
        }
        ids.values_mut().for_each(|n| *n = root(&mut up, *n));
        ids
    }

    /// Greedy coloring of the memory values along the dominator order.
    /// Strict SSA makes it conflict free; [`SlotMap::verify`] checks that.
    /// Any free color is correct. An owner takes the one that its web used
    /// first, which is the color of the loop header rather than the one of a
    /// value that a branch of the body makes.
    #[allow(clippy::type_complexity)]
    fn color_memory(
        &self,
        immediates: &[BTreeSet<ValueId>],
    ) -> (BTreeMap<ValueId, usize>, [usize; 2], Vec<Vec<ValueId>>) {
        let mut colors: BTreeMap<ValueId, usize> = BTreeMap::new();
        let webs = self.webs();
        // Distinct colors of each web, in the order of their first use.
        let mut used = HashMap::<usize, Vec<usize>>::new();
        let mut pick = |pool: &mut Pool, v: ValueId| match webs.get(&v) {
            Some(&web) => {
                let used = used.entry(web).or_default();
                let c = pool.prefer(used);
                if !used.contains(&c) {
                    used.push(c);
                }
                c
            }
            None => pool.take(),
        };
        let mut pools = [Pool::default(), Pool::default()];
        let mut held = vec![vec![]; self.f.blocks.len()];
        let index = |c: Class| usize::from(c == Class::Immediate);
        for b in self.order() {
            let block = &self.f.blocks[b];
            pools.iter_mut().for_each(Pool::reset);
            // Position of the last use of each immediate. Anything a
            // successor or the handler reads stays until the end.
            let end = block.instructions.len();
            let mut last = HashMap::new();
            for (at, i) in block.instructions.iter().enumerate() {
                for v in seq::operands(&i.op) {
                    last.insert(v, at);
                }
            }
            for v in self.exit_uses(b) {
                last.insert(v, end);
            }
            for t in self.successors(b) {
                last.extend(immediates[t].iter().map(|&v| (v, end)));
            }
            let start = self.start(b, immediates);
            for v in &start {
                if let Some(&c) = colors.get(v) {
                    pools[index(self.class(*v))].set(c);
                }
            }
            for &v in &start {
                let pool = &mut pools[index(self.class(v))];
                colors.entry(v).or_insert_with(|| pick(pool, v));
            }
            for v in &start {
                if self.class(*v) == Class::Immediate && !last.contains_key(v) {
                    pools[1].clear(colors[v]);
                }
            }
            let mut gone = BTreeSet::new();
            for (at, i) in block.instructions.iter().enumerate() {
                let d = i.result.id;
                // The operands still occupy their Slots here. A helper may
                // write the result before it releases a consumed operand.
                let class = self.class(d);
                if class != Class::Scalar {
                    let pool = &mut pools[index(class)];
                    match colors.get(&d) {
                        Some(&c) => pool.set(c),
                        None => {
                            colors.insert(d, pick(pool, d));
                        }
                    }
                }
                for v in self.vacated(b, at) {
                    if self.class(v) == Class::Owner && gone.insert(v) {
                        pools[0].clear(colors[&v]);
                    }
                }
                for v in seq::operands(&i.op).into_iter().chain([d]) {
                    if self.class(v) == Class::Immediate && last.get(&v).is_none_or(|&l| l == at) {
                        pools[1].clear(colors[&v]);
                    }
                }
            }
            held[b] = occupants(self.plan, self.f, b)
                .filter(|v| self.class(*v) == Class::Owner && !gone.contains(v))
                .collect();
        }
        let sizes = [pools[0].size, pools[1].size];
        (colors, sizes, held)
    }
}

/// Every value that may leave an owner or a reuse token in its Slot while
/// block `b` runs: inputs, results, then the tokens held on entry.
fn occupants(plan: &abi::Frame, f: &Function, b: usize) -> impl Iterator<Item = ValueId> {
    let block = &plan.blocks[b];
    let results = f.blocks[b].instructions.iter().map(|i| i.result.id);
    let inputs = block.inputs.iter().copied().chain(results);
    inputs.chain(block.tokens.iter().map(|t| t.slot))
}

impl SlotMap {
    /// The layout before #609: a value's Slot is its Core ID.
    pub fn identity(x: &Facts<'_>) -> Self {
        let values = x.plan.values.keys().map(|v| v.0 + 1).max().unwrap_or(1);
        let staging = x.f.blocks.iter().map(|b| b.params.len()).max().unwrap_or(0);
        Self {
            slots: x
                .plan
                .values
                .keys()
                .copied()
                .chain(x.scratch)
                .map(|v| (v, SlotId(v.0 as u32)))
                .collect(),
            held: None,
            written: None,
            extras: BTreeMap::new(),
            staged: 0,
            size: values + usize::from(x.scratch.is_some()) + staging,
        }
    }

    pub fn compressed(x: &Facts<'_>) -> Result<Self, &'static str> {
        let immediates = x.immediates_in();
        let (memory, [owners, others], held) = x.color_memory(&immediates);
        let spans = x.spans();
        let (scalars, spilled) = x.color_scalars(&spans);
        let scratch = owners + others + spilled;
        let size = scratch + usize::from(x.scratch.is_some()) + x.staging();
        if u32::try_from(size).is_err() {
            return Err("slot frame size");
        }
        let mut slots = BTreeMap::new();
        for (v, c) in memory {
            let base = if x.class(v) == Class::Owner {
                0
            } else {
                owners
            };
            slots.insert(v, SlotId((base + c) as u32));
        }
        for (v, c) in scalars {
            slots.insert(v, SlotId((owners + others + c) as u32));
        }
        if let Some(v) = x.scratch {
            slots.insert(v, SlotId(scratch as u32));
        }
        let written = spans.into_iter().map(|row| {
            let mut ids: Vec<_> = row.into_iter().map(|(v, ..)| v).collect();
            ids.sort_unstable();
            ids
        });
        let map = Self {
            slots,
            held: Some(held),
            written: Some(written.collect()),
            extras: BTreeMap::new(),
            staged: 0,
            size,
        };
        map.verify(x, &immediates, [owners, others, spilled])?;
        Ok(map)
    }

    pub fn is_compressed(&self) -> bool {
        self.held.is_some()
    }

    /// Every scalar that code of `region` may write to its Slot.
    pub fn written(&self, region: usize) -> &[ValueId] {
        self.written.as_ref().map_or(&[], |w| &w[region])
    }

    /// Whether the plan allows this store. A scalar that it misses could hide
    /// another one from `flow`.
    pub fn may_write(&self, region: usize, v: ValueId) -> bool {
        self.written
            .as_ref()
            .is_none_or(|w| w[region].binary_search(&v).is_ok())
    }

    /// Keep `n` owners of each of these values, in front of the edge staging
    /// area that the runtime finds from the end of the frame.
    pub fn reserve(&mut self, x: &Facts<'_>, values: impl Iterator<Item = (ValueId, usize)>) {
        let owners: BTreeMap<_, _> = values.filter(|&(_, n)| n > 1).collect();
        if owners.is_empty() {
            return;
        }
        let mut widths = BTreeMap::<SlotId, usize>::new();
        for (&v, n) in &owners {
            let width = widths.entry(self.slot(v)).or_default();
            *width = (*width).max(n - 1);
        }
        let mut next = self.size - self.stage(x);
        for (slot, n) in widths {
            self.extras.insert(slot, next as u32..(next + n) as u32);
            next += n;
            self.size += n;
        }
        // An edge stages the further owners of its records as well.
        let mut most = 0;
        for (block, plan) in x.f.blocks.iter().zip(&x.plan.blocks) {
            let kind = &block.terminator.as_ref().unwrap().kind;
            for ((e, selector), transfer) in edges(kind).into_iter().zip(&plan.exits) {
                let copies = Copies::new(x.f, e, selector, transfer, x.regs, x.payloads);
                let further = copies.dst.iter().filter_map(|d| owners.get(d));
                let further: usize = further.map(|n| n - 1).sum();
                if further > 0 {
                    most = most.max(copies.src.len() + further);
                }
            }
        }
        self.staged = most.saturating_sub(self.stage(x));
        self.size += self.staged;
    }

    /// The Slot for the owner `n` of a virtual record.
    pub fn extra(&self, v: ValueId, n: usize) -> SlotId {
        SlotId(self.extras[&self.slot(v)].start + n as u32 - 1)
    }

    /// The further Slots to release with that of `v`. They are empty unless
    /// it held a virtual record: [`Self::dead`] names only one of its values.
    pub fn siblings(&self, v: ValueId) -> std::ops::Range<u32> {
        self.extras.get(&self.slot(v)).cloned().unwrap_or_default()
    }

    fn stage(&self, x: &Facts<'_>) -> usize {
        if self.is_compressed() {
            x.staging()
        } else {
            x.f.blocks.iter().map(|b| b.params.len()).max().unwrap_or(0)
        }
    }

    pub fn get(&self, v: ValueId) -> Option<SlotId> {
        self.slots.get(&v).copied()
    }

    /// A miss is a compiler bug: refuse to guess an index.
    pub fn slot(&self, v: ValueId) -> SlotId {
        self.get(v)
            .unwrap_or_else(|| panic!("value v{} has no physical slot", v.0))
    }

    /// Owners and abandoned reuse tokens to release when `b` leaves for
    /// `target`. After a failure (`failed`), everything the block may still
    /// hold. A token which `target` holds stays in its Slot.
    pub fn dead(
        &self,
        x: &abi::Frame,
        f: &Function,
        b: usize,
        target: ir::BlockId,
        failed: bool,
    ) -> Vec<ValueId> {
        let to = &x.blocks[target.0];
        let keep = |v: &ValueId| {
            x.values[v].mode(false) == abi::PassMode::Own
                && !to.inputs.contains(v)
                && to.tokens.iter().all(|t| t.slot != *v)
        };
        if let (Some(held), false) = (&self.held, failed) {
            return held[b].iter().copied().filter(keep).collect();
        }
        let mut seen = BTreeSet::new();
        occupants(x, f, b)
            .filter(keep)
            .filter(|&v| self.held.is_none() || seen.insert(self.slot(v)))
            .collect()
    }

    /// Replay every block against the finished map, without the allocator's
    /// own bookkeeping. Proves that each read finds its own value, that an
    /// owner is only written into an empty Slot, and that the values of a
    /// handler survive every instruction that may fail.
    fn verify(
        &self,
        x: &Facts<'_>,
        immediates: &[BTreeSet<ValueId>],
        sizes: [usize; 3],
    ) -> Result<(), &'static str> {
        let limits = [
            0..sizes[0],
            sizes[0]..sizes[0] + sizes[1],
            sizes[0] + sizes[1]..sizes[0] + sizes[1] + sizes[2],
        ];
        for (&v, &SlotId(s)) in &self.slots {
            let ok = match x.scratch {
                Some(id) if id == v => s as usize == limits[2].end,
                _ => limits[x.class(v) as usize].contains(&(s as usize)),
            };
            if !ok {
                return Err("slot class");
            }
        }
        let distinct = |ids: &[ValueId]| {
            let ids: BTreeSet<_> = ids.iter().collect();
            let slots: Option<BTreeSet<_>> = ids.iter().map(|v| self.get(**v)).collect();
            slots.is_some_and(|s| s.len() == ids.len())
        };
        let params: Vec<_> = x.f.blocks[0].params.iter().map(|d| d.id).collect();
        if !distinct(&params) {
            return Err("parameter slots");
        }
        for (b, block) in x.f.blocks.iter().enumerate() {
            let start = x.start(b, immediates);
            if !distinct(&start) {
                return Err("block input slots");
            }
            let mut holder: HashMap<SlotId, ValueId> =
                start.iter().map(|&v| (self.slot(v), v)).collect();
            let guarded = x.handlers[b].map_or(vec![], |h| x.start(h.0, immediates));
            let holds = |holder: &HashMap<SlotId, ValueId>, v: ValueId| {
                self.get(v).is_some_and(|s| holder.get(&s) == Some(&v))
            };
            if !guarded.iter().all(|&v| holds(&holder, v)) {
                return Err("handler input slots");
            }
            for (at, (i, step)) in block
                .instructions
                .iter()
                .zip(&x.plan.blocks[b].steps)
                .enumerate()
            {
                let d = i.result.id;
                let mut touched = seq::operands(&i.op);
                touched.retain(|v| x.class(*v) != Class::Scalar);
                // The constructor reads the token before it writes the result.
                touched.extend(step.consume);
                if !touched.iter().all(|&v| holds(&holder, v)) {
                    return Err("operand slot was reused");
                }
                let (spills, result) = x.spills(b, at);
                touched.extend(spills);
                let class = x.class(d);
                if class != Class::Scalar || result {
                    touched.push(d);
                }
                if !distinct(&touched) {
                    return Err("operand slots overlap");
                }
                if class != Class::Scalar {
                    let old = holder.insert(self.slot(d), d);
                    if old.is_some_and(|v| class == Class::Owner || guarded.contains(&v)) {
                        return Err("live slot was overwritten");
                    }
                }
                for v in x.vacated(b, at) {
                    if x.class(v) == Class::Owner {
                        if guarded.contains(&v) {
                            return Err("handler input was moved");
                        }
                        if holds(&holder, v) {
                            holder.remove(&self.slot(v));
                        }
                    }
                }
            }
            let mut uses = x.exit_uses(b);
            uses.retain(|&v| x.class(v) != Class::Scalar);
            if !uses.iter().chain(&guarded).all(|&v| holds(&holder, v)) {
                return Err("exit slot was reused");
            }
            let mut end: Vec<_> = holder
                .values()
                .copied()
                .filter(|&v| x.class(v) == Class::Owner)
                .collect();
            end.sort();
            let mut held = self.held.as_ref().unwrap()[b].clone();
            held.sort();
            if end != held {
                return Err("held owners");
            }
            let kind = &block.terminator.as_ref().unwrap().kind;
            for ((e, selector), transfer) in edges(kind).into_iter().zip(&x.plan.blocks[b].exits) {
                let target = &x.f.blocks[e.target.0];
                let own = |v: ValueId| target.params.iter().any(|p| p.id == v);
                let through = x.start(e.target.0, immediates);
                if !through.iter().all(|&v| own(v) || holds(&holder, v)) {
                    return Err("edge input slots");
                }
                // A new token is an owner that dies here, and `reuse_edge` needs
                // every one of its staging Slots.
                let tokens = &x.plan.blocks[e.target.0].tokens;
                if !transfer
                    .acquire
                    .iter()
                    .all(|t| tokens.contains(t) && holds(&holder, t.slot))
                {
                    return Err("reuse token slot");
                }
                let copies = Copies::new(x.f, e, selector, transfer, x.regs, x.payloads);
                let used = sizes.iter().sum::<usize>() + usize::from(x.scratch.is_some());
                if !transfer.acquire.is_empty() && self.size - used < copies.src.len() {
                    return Err("edge staging");
                }
                if !distinct(&copies.dst) || copies.dst.len() != copies.src.len() {
                    return Err("edge slots overlap");
                }
            }
        }
        Ok(())
    }

    /// Static tally for the audit of Issue #609.
    pub fn stats(
        &self,
        x: &Facts<'_>,
        name: &str,
        frameless: Option<bool>,
        exclusion: Option<Exclusion>,
        identity: Option<&'static str>,
    ) -> SlotStats {
        // Every value of a frameless function is in registers, options included.
        if let Some(composite) = frameless {
            return SlotStats {
                function: name.to_owned(),
                values: x.plan.values.len(),
                register_only: x.plan.values.len(),
                frameless: true,
                composite,
                identity,
                ..SlotStats::default()
            };
        }
        let legacy = Self::identity(x).size;
        let mut diagnostic = BTreeSet::new();
        let mut value = BTreeSet::new();
        let mut call = BTreeSet::<ValueId>::new();
        let mut returned = BTreeSet::new();
        for (b, block) in x.f.blocks.iter().enumerate() {
            for (at, i) in block.instructions.iter().enumerate() {
                let (ids, result) = x.spills(b, at);
                if x.inlined(b, at) || x.route(b, at) == Some(Route::Char) {
                    diagnostic.extend(ids);
                    continue;
                }
                let ids: Vec<_> = ids
                    .into_iter()
                    .chain(result.then_some(i.result.id))
                    .collect();
                if matches!(i.op, Op::Call { .. } | Op::Handle(..) | Op::HandleGroup(..)) {
                    call.extend(&ids);
                }
                value.extend(ids);
            }
            if let Exit::Return(v) = &block.terminator.as_ref().unwrap().kind
                && x.regs.contains_key(v)
            {
                returned.insert(*v);
                value.insert(*v);
            }
            if let Some((_, l, r)) = x.comparisons[b] {
                diagnostic.extend([l, r].iter().filter(|v| x.regs.contains_key(v)));
            }
        }
        for row in &x.spans()[x.f.blocks.len()..] {
            value.extend(row.iter().map(|r| r.0));
        }
        let count = |c: Class| x.plan.values.keys().filter(|v| x.class(**v) == c).count();
        let (owners, immediates) = (count(Class::Owner), count(Class::Immediate));
        let scalars = value.union(&diagnostic).count();
        let slots = |c: Class| {
            self.slots
                .iter()
                .filter(|(v, _)| Some(**v) != x.scratch && x.class(**v) == c)
                .map(|(_, s)| s)
                .collect::<BTreeSet<_>>()
                .len()
        };
        let scratch = usize::from(x.scratch.is_some());
        let staging = self.stage(x) + self.staged;
        let (mut edge_moves, mut kept_moves) = (0, 0);
        for (block, plan) in x.f.blocks.iter().zip(&x.plan.blocks) {
            let kind = &block.terminator.as_ref().unwrap().kind;
            for ((e, selector), transfer) in edges(kind).into_iter().zip(&plan.exits) {
                let mut copies = Copies::new(x.f, e, selector, transfer, x.regs, x.payloads);
                edge_moves += copies.moves.iter().filter(|&&m| m == 1).count();
                kept_moves += copies.keep_in_place(self, transfer).len();
            }
        }
        SlotStats {
            function: name.to_owned(),
            values: x.plan.values.len(),
            logical: legacy,
            physical: self.size,
            register_only: x.plan.values.len() - owners - immediates - scalars,
            owners,
            immediates,
            scalars,
            diagnostic_only: diagnostic.difference(&value).count(),
            call_scalars: call.len(),
            returned_scalars: returned.len(),
            owner_slots: slots(Class::Owner),
            immediate_slots: slots(Class::Immediate),
            scalar_slots: slots(Class::Scalar),
            scratch,
            staging,
            edge_moves,
            kept_moves,
            frameless: false,
            composite: false,
            exclusion,
            identity,
        }
    }
}

/// Print the audit of [`SlotStats`] to standard error, one line per module
/// and, on request, one per function. `frames` has one entry per body, so
/// `functions` excludes the `declarations`, which have no body to call.
pub(in crate::native_codegen) fn report(frames: &[SlotStats], declarations: usize, full: bool) {
    let line = |s: &SlotStats| {
        eprintln!(
            "native_slots function={:?} values={} logical={} physical={} register_only={} owners={}/{} immediates={}/{} scalars={}/{} diagnostic_only={} call_scalars={} returned_scalars={} scratch={} staging={} edge_moves={} kept_moves={} frameless={} identity={} call={}",
            s.function,
            s.values,
            s.logical,
            s.physical,
            s.register_only,
            s.owners,
            s.owner_slots,
            s.immediates,
            s.immediate_slots,
            s.scalars,
            s.scalar_slots,
            s.diagnostic_only,
            s.call_scalars,
            s.returned_scalars,
            s.scratch,
            s.staging,
            s.edge_moves,
            s.kept_moves,
            usize::from(s.frameless),
            s.identity.unwrap_or("-").replace(' ', "-"),
            match &s.exclusion {
                Some(why) => why.to_string(),
                None if s.composite => "composite".into(),
                None => "scalar".into(),
            },
        );
    };
    if full {
        frames.iter().for_each(line);
    }
    let sum = |f: fn(&SlotStats) -> usize| -> usize { frames.iter().map(f).sum() };
    eprintln!(
        "native_slots_total functions={} frameless={} identity={} values={} logical={} physical={} register_only={} diagnostic_only={} edge_moves={} kept_moves={} max_logical={} max_physical={}",
        frames.len(),
        sum(|s| usize::from(s.frameless)),
        sum(|s| usize::from(s.identity.is_some() && !s.frameless)),
        sum(|s| s.values),
        sum(|s| s.logical),
        sum(|s| s.physical),
        sum(|s| s.register_only),
        sum(|s| s.diagnostic_only),
        sum(|s| s.edge_moves),
        sum(|s| s.kept_moves),
        frames.iter().map(|s| s.logical).max().unwrap_or(0),
        frames.iter().map(|s| s.physical).max().unwrap_or(0),
    );
    // Why functions keep the Slot boundary (#610): their own first reason,
    // or only a callee that has one.
    let mut roots = BTreeMap::<String, usize>::new();
    let mut propagated = 0;
    for s in frames {
        match &s.exclusion {
            Some(Exclusion::Callee(_)) => propagated += 1,
            Some(why) => *roots.entry(why.to_string()).or_default() += 1,
            None => {}
        }
    }
    let scalar = sum(|s| usize::from(s.frameless && !s.composite));
    let composite = sum(|s| usize::from(s.frameless && s.composite));
    let root = roots.values().sum::<usize>();
    assert_eq!(
        frames.len(),
        scalar + composite + root + propagated,
        "every body has one call boundary"
    );
    eprintln!(
        "native_calls_total functions={} scalar={scalar} composite={composite} root={root} propagated={propagated} declarations={declarations}",
        frames.len(),
    );
    let mut roots: Vec<_> = roots.into_iter().collect();
    roots.sort_by_key(|(why, n)| (std::cmp::Reverse(*n), why.clone()));
    for (why, n) in roots {
        eprintln!("native_calls_{why} functions={n}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_abi::NativeOptConfig;

    const SOURCE: &str = r#"
effect Ask(x: String) -> Int
fn arms(c: Int, xs: Array[Int]) -> Int {
  if c == 0 { let a = xs.push(1); let b = a.push(2); return a.len() + b.len() }
  if c == 1 { let a = xs.push(3); let b = a.push(4); return a.len() * b.len() }
  0
}
fn risky(n: Int, s: String) -> String effects { Console, Ask } {
  let kept = s + "kept"
  defer { println(kept) }
  let mut a = s + "a"
  let mut b = s + "b"
  for i in 0..<n {
    let t = a
    a = b
    b = t + s
    if i == 3 { println(a) } else { let u = b + a; println(u + s) }
  }
  let o = if n > 2 { Some(a) } else { None }
  match o { Some(x) => x + b, None => { let k = Ask(b); assert k > n; a } }
}
enum Dir { L, R }
fn tags(n: Int) -> Int {
  let a = if n > 0 { Dir.L } else { Dir.R }
  let b = if n > 1 { Some(n) } else { None }
  let c = if n > 2 { Some(n + 1) } else { None }
  let x = match b { Some(v) => v, None => 0 }
  let y = match c { Some(v) => v, None => 1 }
  match a { Dir.L => x + y, Dir.R => x - y }
}
enum Tree { Leaf, Node(Tree, String, Tree) }
struct Pair { left: String, right: String }
fn put(t: Tree, k: String) -> Tree {
  match t {
    Tree.Leaf => Tree.Node(Tree.Leaf, k, Tree.Leaf),
    Tree.Node(l, v, r) => {
      let a = k + v
      if a.len() > 9 { return r }
      let b = a + v
      Tree.Node(put(l, b), a, r)
    }
  }
}
fn swap(p: Pair, s: String) -> Pair {
  let left = p.left
  let right = p.right
  let kept = s + left
  assert kept.len() < 40
  Pair { left: right + kept, right: kept + s }
}
fn main() effects { Console } {
  println(put(put(Tree.Leaf, "a"), "b"))
  println(swap(Pair { left: "l", right: "r" }, "s").left)
  println(arms(1, [1]))
  println(tags(2))
  println(Ask.handle(fn() effects { Console, Ask } { risky(5, "s") }, fn(x: String) { x.len() }))
}
"#;

    /// The allocator takes the lowest free Slot, so a value in Slot `j`
    /// proves that every lower Slot was occupied. Merging any two Slots of
    /// one class must therefore be a conflict, and the verifier must see it.
    #[test]
    fn merging_any_two_slots_is_rejected() {
        let ast = shiki_syntax::parse(SOURCE).unwrap();
        let checked = crate::check(&ast).unwrap();
        let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
        let verified = ir::opt::verify_aot(&mut core, &crate::ir::opt::OptConfig::none()).unwrap();
        let mut merged = [0; 2];
        let mut tokens = 0;
        for option_repr in [false, true] {
            for (rc_elision, reuse) in [(false, false), (true, false), (true, true)] {
                let config = NativeOptConfig {
                    option_repr,
                    simd: false,
                    ..NativeOptConfig::default()
                };
                let policy = crate::native_codegen::Policy {
                    rc_elision,
                    reuse,
                    ..crate::native_codegen::Policy::of(&ir::opt::OptConfig::all())
                };
                let plan =
                    crate::native_codegen::check_with(&verified, config, policy, false, false)
                        .unwrap();
                let (p, plans) = (verified.program(), &plan.functions);
                let calls = conventions(p, option_repr, plans, option_repr, true, |_| false);
                let calls: Vec<_> =
                    direct_calls(p, calls, 4, plans, option_repr, option_repr, true)
                        .0
                        .into_iter()
                        .map(Result::ok)
                        .collect();
                for (f, plan) in verified.program().functions.iter().zip(&plan.functions) {
                    let mut func = cranelift_codegen::ir::Function::new();
                    let mut ctx = cranelift_frontend::FunctionBuilderContext::new();
                    let mut b = FunctionBuilder::new(&mut func, &mut ctx);
                    let handlers: Vec<_> = f.blocks.iter().map(|b| b.unwind).collect();
                    let regs = scalar::registers(&mut b, plan);
                    let p = verified.program();
                    let early = early::plan(f, plan);
                    let facts = Facts {
                        f,
                        payloads: &payload::Payloads::new(p, f, plan, &regs, false),
                        plan,
                        early: &early,
                        regs: &regs,
                        direct: &calls,
                        proofs: &Proofs::default(),
                        comparisons: &comparisons(f),
                        routes: &project::routes(p, f, plan, &regs, &BTreeSet::new()),
                        handlers: &handlers,
                        scratch: None,
                    };
                    let immediates = facts.immediates_in();
                    let (memory, sizes, _) = facts.color_memory(&immediates);
                    let mut map = SlotMap::compressed(&facts).unwrap();
                    let held: usize = plan.blocks.iter().map(|b| b.tokens.len()).sum();
                    assert!(reuse || held == 0);
                    tokens += held;
                    let scalars = map.size - facts.staging() - sizes[0] - sizes[1];
                    let sizes = [sizes[0], sizes[1], scalars];
                    assert_eq!(map.verify(&facts, &immediates, sizes), Ok(()));
                    for class in [Class::Owner, Class::Immediate] {
                        let base = [0, sizes[0]][class as usize];
                        for high in 1..sizes[class as usize] {
                            for low in 0..high {
                                let old = map.slots.clone();
                                for (&v, &c) in &memory {
                                    if facts.class(v) == class && c == high {
                                        map.slots.insert(v, SlotId((base + low) as u32));
                                    }
                                }
                                assert!(
                                    map.verify(&facts, &immediates, sizes).is_err(),
                                    "{}: {class:?} {high} -> {low}",
                                    f.signature.item.name
                                );
                                map.slots = old;
                                merged[class as usize] += 1;
                            }
                        }
                    }
                    // Classes are disjoint, and every value is mapped.
                    if let Some((&v, _)) = memory
                        .iter()
                        .find(|(v, _)| facts.class(**v) == Class::Owner)
                    {
                        let old = map.slots.insert(v, SlotId((sizes[0]) as u32));
                        assert!(map.verify(&facts, &immediates, sizes).is_err());
                        map.slots.insert(v, old.unwrap());
                    }
                }
            }
        }
        assert!(merged[0] > 50 && merged[1] > 0, "{merged:?}");
        assert!(tokens > 4, "{tokens} tokens");
    }
}
