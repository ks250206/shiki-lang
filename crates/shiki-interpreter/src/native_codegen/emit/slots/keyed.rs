//! `push` and `pop` of a keyed heap without the wrappers of the prelude
//! (#1246). `shiki_rt_heap` edits a heap that nothing else refers to in place.
//! Its caller then continues behind the match on `WgOr` or `Option`, with the
//! item in registers or in its own Slot. The heap record, the option and the
//! tuple of `pop`, and the box of a flat item never exist. For any other heap,
//! a shared one included, the same site still calls the prelude function.
use super::*;
use cranelift_codegen::ir::StackSlot;
use fields::Fields;

/// The operations of `shiki_rt_heap` and its results besides success, as in
/// sequence.c.
const PUSH: usize = 0;
const POP: usize = 1;
const BOX: usize = 2;
const MISS: i64 = 0xffff_fff0;
const EMPTY: i64 = MISS + 1;
const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edit {
    Push,
    Pop,
}

/// Recognize the two prelude functions by their complete signature. The layout
/// and the order of the heap itself are checked at run time.
pub(super) fn edit(p: &Program<Function>, f: &Function) -> Option<Edit> {
    let (module, name) = f.prelude_item()?;
    let sig = &f.signature;
    let adt = |ty: &IrTy, name: &str| match ty {
        IrTy::Adt(id, args) if p.adts[id.0].item.name == name => Some(args.clone()),
        _ => None,
    };
    let (heap, rest) = sig.params.split_first()?;
    let items = adt(&heap.ty, &format!("{module}::WgKeyHeap"))?;
    let [item] = items.as_slice() else {
        return None;
    };
    if sig.effects != ir::Effects::default() {
        return None;
    }
    let IrTy::Adt(id, results) = &sig.result else {
        return None;
    };
    match (name, rest) {
        ("binaryheap_push", [x])
            if x.ty == *item
                && *results == [heap.ty.clone()]
                && p.adts[id.0].item.name == format!("{module}::WgOr") =>
        {
            Some(Edit::Push)
        }
        ("binaryheap_pop", []) if abi::is_builtin_option_adt(&p.adts[id.0]) => {
            let [pair] = results.as_slice() else {
                return None;
            };
            (adt(pair, shiki_syntax::TUPLE)? == [item.clone(), heap.ty.clone()])
                .then_some(Edit::Pop)
        }
        _ => None,
    }
}

pub(super) fn called(p: &Program<Function>, op: &Op) -> Option<Edit> {
    match op {
        Op::Call {
            target: Callee::Direct(id),
            ..
        } => edit(p, p.functions.get(id.0)?),
        _ => None,
    }
}

/// The blocks that edit a heap, and those behind a match on the result. The
/// fast path leads from one into the middle of the other, see [`Matches`].
pub(super) fn edits(p: &Program<Function>, f: &Function) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        if b.instructions.iter().any(|i| called(p, &i.op).is_some()) {
            out.insert(bi);
            out.extend(crate::ir::successors(b).into_iter().map(|t| t.0));
        }
    }
    out
}

/// The payload of each `Some` that comes straight from a `pop`. Nothing else
/// may reach it, so its first field is always an item of a heap.
pub(super) fn popped(p: &Program<Function>, f: &Function) -> BTreeSet<ValueId> {
    let calls: BTreeSet<_> = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| called(p, &i.op) == Some(Edit::Pop))
        .map(|i| i.result.id)
        .collect();
    let mut out = BTreeSet::new();
    if calls.is_empty() {
        return out;
    }
    let mut mixed = BTreeSet::new();
    for b in &f.blocks {
        for (e, selector) in map::edges(&b.terminator.as_ref().unwrap().kind) {
            let params = &f.blocks[e.target.0].params;
            let (payload, explicit) = params.split_at(params.len() - e.args.len());
            mixed.extend(explicit.iter().map(|d| d.id));
            let pop = selector.is_some_and(|v| calls.contains(&v));
            let to = if pop { &mut out } else { &mut mixed };
            to.extend(payload.iter().map(|d| d.id));
        }
    }
    out.retain(|v| !mixed.contains(v));
    out
}

/// A match on the result right after the call, as every `while let` and every
/// checked `push` has it.
pub(super) struct Match {
    edit: Edit,
    /// The edge of `Ok` or `Some`, then that of `None`.
    edges: Vec<usize>,
    item: Option<ValueId>,
    rest: Option<ValueId>,
    /// Leading projections of the target that the fast edge replaces.
    skip: usize,
    /// The edge of `None` still has the heap, as the empty branch of
    /// `if let Some((x, rest)) = h.pop()` does. That of `Some` drops it, so
    /// only the runtime can tell whether the heap may go.
    kept: bool,
    /// A result whose Slot an owner leaves only on the fast edge, and the
    /// value in whose empty Slot it waits for that.
    via: Vec<(ValueId, ValueId)>,
}

impl Match {
    fn place(&self, v: ValueId) -> ValueId {
        let via = self.via.iter().find(|(to, _)| *to == v);
        via.map_or(v, |&(_, from)| from)
    }
}

#[derive(Default)]
pub(super) struct Matches {
    /// By the block of the call.
    pub calls: BTreeMap<usize, Match>,
    /// The entry of a target behind its projections.
    pub joins: BTreeMap<usize, (usize, Block)>,
}

pub(super) struct Context<'a> {
    pub p: &'a Program<Function>,
    pub f: &'a Function,
    pub plan: &'a abi::Frame,
    pub early: &'a [Vec<early::Early>],
    pub payloads: &'a payload::Payloads,
    pub reads: &'a project::Reads,
}

impl Context<'_> {
    fn analyze<M: Module>(
        &self,
        s: &Slots<'_, '_, M>,
        b: usize,
        plain: &impl Fn(usize, usize) -> bool,
    ) -> Option<Match> {
        let (f, bp) = (self.f, &self.plan.blocks[b]);
        let (i, step) = (f.blocks[b].instructions.last()?, bp.steps.last()?);
        let edit = called(self.p, &i.op)?;
        let result = i.result.id;
        let Exit::Switch {
            value,
            cases,
            default,
        } = &f.blocks[b].terminator.as_ref()?.kind
        else {
            return None;
        };
        let args = ir::seq::operands(&i.op);
        let owned = |v: ValueId| !s.loans.contains(&v) && !s.cursors.contains_key(&v);
        let kept = match step.args.first() {
            Some(&Action::Move(v)) if v == args[0] => false,
            Some(&Action::Retain(v)) if v == args[0] && edit == Edit::Pop => true,
            _ => return None,
        };
        if *value != result
            || !owned(args[0])
            || !step.last_borrows.is_empty()
            || step.consume.is_some()
            || self
                .early
                .get(b)
                .is_some_and(|e| !e.last().unwrap().arrays.is_empty())
        {
            return None;
        }
        let find = |k: usize| {
            let case = cases.iter().position(|c| c.variant.0 == k);
            case.or(default.as_ref().map(|_| cases.len()))
        };
        let (tag, edges) = match edit {
            Edit::Push => (0, vec![find(0)?]),
            Edit::Pop => (1, vec![find(1)?, find(0)?]),
        };
        // Only the option or `WgOr` itself may donate its storage. It has none
        // on a fast edge, and its token is then empty.
        let all = map::edges(&f.blocks[b].terminator.as_ref()?.kind);
        for &e in &edges {
            let (edge, transfer) = (all[e].0, &bp.exits[e]);
            if !edge.args.is_empty()
                || !plain(b, edge.target.0)
                || transfer.acquire.iter().any(|t| t.slot != result)
            {
                return None;
            }
        }
        let case = cases.iter().find(|c| c.variant.0 == tag)?;
        let target = case.edge.target.0;
        let [payload] = f.blocks[target].params.as_slice() else {
            return None;
        };
        let mut out = Match {
            edit,
            edges,
            item: None,
            rest: None,
            skip: 0,
            kept,
            via: vec![],
        };
        if edit == Edit::Push {
            if !self.payloads.unused.contains(&payload.id) {
                out.rest = Some(payload.id).filter(|&v| owned(v));
                out.rest?;
            }
        } else {
            let mut seen = [false; 2];
            for i in &f.blocks[target].instructions {
                match i.op {
                    Op::Field(v, k) if v == payload.id && !seen[k.0] => {
                        seen[k.0] = true;
                        *[&mut out.item, &mut out.rest][k.0] = Some(i.result.id);
                        out.skip += 1;
                    }
                    _ => break,
                }
            }
            let uses = f
                .blocks
                .iter()
                .flat_map(|b| {
                    let uses = b.instructions.iter().flat_map(|i| ir::seq::operands(&i.op));
                    uses.chain(ir::seq::exit_uses(&b.terminator.as_ref().unwrap().kind))
                })
                .filter(|&v| v == payload.id);
            if uses.count() != out.skip || out.rest.is_some_and(|v| !owned(v)) {
                return None;
            }
            // An item in some other form than its own registers or Slot is
            // read through the tuple.
            if let Some(v) = out.item
                && !s.fields.contains_key(&v)
                && (!owned(v)
                    || self.reads.scalar.contains_key(&v)
                    || self.reads.loaded.contains(&v)
                    || self.reads.views.contains_key(&v)
                    || self.reads.tuples.contains_key(&v))
            {
                return None;
            }
        }
        // The runtime fills these Slots before the edge drops the owners that
        // die on it.
        let dead = s.map.dead(self.plan, f, b, ir::BlockId(target), false);
        if kept && !dead.contains(&args[0]) {
            return None;
        }
        // A kept heap has left its Slot by then.
        let taken: BTreeSet<_> = dead
            .into_iter()
            .filter(|&v| v != result && !(kept && v == args[0]))
            .map(|v| s.map.slot(v))
            .collect();
        let boxed = |v: &ValueId| !s.fields.contains_key(v) && !s.regs.contains_key(v);
        let (wait, filled): (Vec<_>, Vec<_>) = out
            .rest
            .into_iter()
            .chain(out.item.filter(boxed))
            .partition(|&v| taken.contains(&s.map.slot(v)));
        if matches!(filled[..], [a, b] if s.map.slot(a) == s.map.slot(b)) {
            return None;
        }
        // Without the heap and the result of the call, their Slots are empty.
        let mut empty = vec![result, args[0]];
        empty.retain(|&e| filled.iter().all(|&v| s.map.slot(v) != s.map.slot(e)));
        for v in wait {
            out.via.push((v, empty.pop()?));
        }
        Some(out)
    }

    /// `plain` accepts an edge without a poll, a frame or a loop to enter.
    pub(super) fn matches<M: Module>(
        &self,
        s: &mut Slots<'_, '_, M>,
        plain: impl Fn(usize, usize) -> bool,
    ) -> Matches {
        let mut out = Matches::default();
        for b in 0..self.f.blocks.len() {
            let Some(m) = self.analyze(s, b, &plain) else {
                continue;
            };
            if m.edit == Edit::Pop {
                let e = map::edges(&self.f.blocks[b].terminator.as_ref().unwrap().kind);
                let target = e[m.edges[0]].0.target.0;
                out.joins
                    .entry(target)
                    .or_insert_with(|| (m.skip, s.body.b.create_block()));
            }
            out.calls.insert(b, m);
        }
        out
    }
}

/// How the item passes between the caller and the runtime.
enum Item {
    Absent,
    Slot(ValueId),
    Scalar(ValueId),
    Record(ValueId, Fields, Vec<u8>),
}

impl<M: Module> Slots<'_, '_, M> {
    fn heap_item(&self, p: &Program<Function>, item: Option<(ValueId, &IrTy)>) -> Item {
        let Some((v, ty)) = item else {
            return Item::Absent;
        };
        if let Some(&(shape, _)) = self.fields.get(&v) {
            Item::Record(v, shape, flat_descriptor(p, ty).expect("selected item"))
        } else if self.regs.contains_key(&v) {
            Item::Scalar(v)
        } else {
            Item::Slot(v)
        }
    }

    /// Emit the edit in place. The current block is then the slow path, which
    /// calls the prelude function with an item that is in its Slot.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn heap_edit(
        &mut self,
        p: &Program<Function>,
        f: &Function,
        plan: &abi::Frame,
        b: usize,
        edit: Edit,
        matches: &Matches,
        blocks: &[Block],
        failure: Block,
    ) -> Result<(), Error> {
        let block = &f.blocks[b];
        let m = matches.calls.get(&b).filter(|_| {
            // Only the last instruction of a block has a match behind it.
            self.heap_at == block.instructions.len() - 1
        });
        let i = &block.instructions[self.heap_at];
        let args = ir::seq::operands(&i.op);
        let item = match edit {
            Edit::Push => {
                let Op::Call {
                    target: Callee::Direct(id),
                    ..
                } = i.op
                else {
                    unreachable!("heap push")
                };
                let ty = &p.functions[id.0].signature.params[1].ty;
                self.heap_item(p, Some((args[1], ty)))
            }
            Edit::Pop => {
                let Some(m) = m else { return Ok(()) };
                let target = self.heap_target(f, b, m.edges[0]);
                let of = |v| {
                    let all = &f.blocks[target].instructions;
                    &all.iter().find(|i| i.result.id == v).unwrap().result.ty
                };
                self.heap_item(p, m.item.map(|v| (v, of(v))))
            }
        };
        // Without a match only a virtual item needs the runtime, for its box.
        if m.is_none() && !matches!(item, Item::Record(..)) {
            return Ok(());
        }
        self.materialize_frames();
        let (slot, lanes) = match &item {
            Item::Absent => (NONE, None),
            Item::Slot(v) => {
                let v = m.map_or(*v, |m| m.place(*v));
                (self.map.slot(v).0, None)
            }
            Item::Scalar(v) => (NONE, Some(vec![self.regs[v].ty])),
            Item::Record(v, shape, _) => {
                let lanes = (0..shape.len()).map(|k| shape.lane(k)).collect();
                (self.map.slot(*v).0, Some(lanes))
            }
        };
        let area = if lanes.is_some() {
            let slot = self.item_slot();
            self.body.b.ins().stack_addr(I64, slot, 0)
        } else {
            self.body.b.ins().iconst(I64, 0)
        };
        if edit == Edit::Push && lanes.is_some() {
            let values = match &item {
                Item::Record(v, shape, _) => self.field_lanes(*v, *shape),
                Item::Scalar(v) => vec![self.read(*v)],
                _ => unreachable!("item lanes"),
            };
            for (k, value) in values.into_iter().enumerate() {
                let flags = MemFlagsData::new();
                self.body.b.ins().store(flags, value, area, 8 * k as i32);
            }
        }
        let kind = match &item {
            _ if edit == Edit::Pop => usize::from(m.is_some_and(|m| m.kept)),
            Item::Scalar(v) => self.regs[v].kind as usize,
            Item::Slot(v) => {
                let step = &plan.blocks[b].steps[self.heap_at];
                usize::from(step.args.contains(&Action::Move(*v)))
            }
            _ => 0,
        };
        let shape = match &item {
            Item::Record(_, _, shape) => self.body.describe(shape)?,
            _ => 0,
        };
        let rest = m.and_then(|m| m.rest);
        let rest = rest.map_or(NONE, |v| self.map.slot(m.unwrap().place(v)).0);
        let heap = self.map.slot(args[0]).0;
        let site = self
            .body
            .site(i.result.span, kind, shape, &[heap, rest, slot], &[])?;
        let op = match (m, edit) {
            (None, _) => BOX,
            (_, Edit::Push) => PUSH,
            (_, Edit::Pop) => POP,
        };
        let op = self.body.number(op);
        let argv = [self.body.ctx, self.frame, site, area, op];
        let status = self.body.helper("shiki_rt_heap", &argv).unwrap();
        let (other, miss) = (self.body.b.create_block(), self.body.b.create_block());
        for block in [other, miss] {
            self.body.b.set_cold_block(block);
        }
        if let Some(m) = m {
            self.heap_synced = Some(self.synced.clone());
            let hit = self.body.b.create_block();
            self.body.b.ins().brif(status, other, &[], hit, &[]);
            self.body.b.switch_to_block(hit);
            let target = self.heap_target(f, b, m.edges[0]);
            self.edit_edge(f, plan, b, target, m.kept.then_some(args[0]), &m.via)?;
            if edit == Edit::Pop {
                self.take_lanes(&item, lanes.as_deref(), area);
            }
            let dest = match matches.joins.get(&target) {
                Some(&(_, join)) if edit == Edit::Pop => join,
                _ => blocks[target],
            };
            self.body.b.ins().jump(dest, &[]);
            self.body.b.switch_to_block(other);
            if let Some(&e) = m.edges.get(1) {
                let code = &mut self.body.b;
                let (empty, next) = (code.create_block(), code.create_block());
                code.set_cold_block(empty);
                code.set_cold_block(next);
                let test = code
                    .ins()
                    .icmp_imm_s(IntCC::Equal, status, i64::from(EMPTY as i32));
                code.ins().brif(test, empty, &[], next, &[]);
                code.switch_to_block(empty);
                let target = self.heap_target(f, b, e);
                self.edit_edge(f, plan, b, target, None, &[])?;
                self.body.b.ins().jump(blocks[target], &[]);
                self.body.b.switch_to_block(next);
            }
        } else {
            self.body.b.ins().jump(other, &[]);
            self.body.b.switch_to_block(other);
        }
        let b = &mut self.body.b;
        let test = b
            .ins()
            .icmp_imm_s(IntCC::Equal, status, i64::from(MISS as i32));
        b.ins().brif(test, miss, &[], failure, &[]);
        b.switch_to_block(miss);
        Ok(())
    }

    /// Both paths to a popped item meet behind its projections. The slow one
    /// may have left more in the Slots, so forget what they hold. What it may
    /// have overwritten still counts.
    pub(super) fn join_heap(&mut self, matches: &Matches, b: usize, at: usize) {
        if let Some(&(skip, join)) = matches.joins.get(&b)
            && skip == at
        {
            self.body.b.ins().jump(join, &[]);
            self.body.b.switch_to_block(join);
            self.synced.clear();
            self.words.clear();
            self.tuple_cache.clear();
            self.entry = None;
        }
    }

    fn heap_target(&self, f: &Function, b: usize, e: usize) -> usize {
        map::edges(&f.blocks[b].terminator.as_ref().unwrap().kind)[e]
            .0
            .target
            .0
    }

    /// The edge without the result of the call, which does not exist here,
    /// and without a heap that `gone` names. Results then leave the Slots
    /// where they waited. A single value needs no Slot for staging.
    fn edit_edge(
        &mut self,
        f: &Function,
        plan: &abi::Frame,
        b: usize,
        target: usize,
        gone: Option<ValueId>,
        via: &[(ValueId, ValueId)],
    ) -> Result<(), Error> {
        let result = f.blocks[b].instructions[self.heap_at].result.id;
        let mut dead = self.map.dead(plan, f, b, ir::BlockId(target), false);
        dead.retain(|v| {
            *v != result && Some(*v) != gone && self.fields.get(v).is_none_or(|(s, _)| !s.scalar())
        });
        if via.is_empty() {
            self.transfer(&[], &[], 0, &dead, &[], &[])?;
        }
        for &(to, from) in via {
            self.transfer(&[from], &[to], 0, &std::mem::take(&mut dead), &[1], &[])?;
        }
        Ok(())
    }

    fn take_lanes(&mut self, item: &Item, lanes: Option<&[Type]>, area: Value) {
        let b = &mut self.body.b;
        let values: Vec<_> = lanes
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(|(k, &ty)| b.ins().load(ty, MemFlagsData::new(), area, 8 * k as i32))
            .collect();
        match item {
            Item::Record(v, ..) => self.define_fields(*v, &values),
            Item::Scalar(v) => self.define(*v, values[0]),
            Item::Slot(_) | Item::Absent => {}
        }
    }

    fn item_slot(&mut self) -> StackSlot {
        let b = &mut self.body.b;
        *self.item_slot.get_or_insert_with(|| {
            b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 64, 3))
        })
    }
}
