//! In-place reuse of uniquely owned fixed-size ADTs (ADR 0348, #617).
//!
//! A reuse token is the storage of an owner that died at its last use. It
//! stays in the owner's slot, so no frame layout changes, and moves through a
//! single-consumption state:
//!
//! ```text
//! owned --acquire--> token --consume--> (empty, storage is the new object)
//!                      \---abandon--> (empty, storage is freed)
//! ```
//!
//! Acquire runs where the plan releases the owner: on an edge, or after the
//! last field read. At run time it yields a token only for a uniquely owned
//! object of the expected layout. Otherwise it performs that release and the
//! token is empty: consuming it allocates, abandoning it does nothing.
//! Every edge states the tokens it abandons, and a failing step abandons
//! [`Block::abandon`]. Frame teardown sweeps the slots after a trap that has
//! no handler.
use super::*;
use crate::ir::{
    AdtId, EffectOpId, IrTy, Operation, Program, ValueId,
    core::{BasicBlock, Edge, Exit, Function, Instruction, Op},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    /// The dead owner whose slot holds the storage.
    pub slot: ValueId,
    /// Inline child slots of the storage. The runtime checks it again.
    pub fields: usize,
}

/// Bounds the walk of one candidate. A larger region frees the owner as usual.
const REGION: usize = 512;

/// The types whose owners may donate or receive storage.
pub(super) struct Shapes<'a> {
    program: &'a Program<Function>,
    /// Declarations that reach a closure, trait object, view, cell or host
    /// resource through their own fields. Type arguments count separately.
    opaque: Vec<bool>,
}

/// Compiler-private representations, never an ordinary record or variant.
fn private(name: &str) -> bool {
    // The package frontend qualifies types in the root module as `@::T`.
    let name = name.strip_prefix("@::").unwrap_or(name);
    let prelude = name
        .strip_prefix("<prelude>::")
        .or_else(|| name.strip_prefix("std::wasmgc_prelude::"));
    // `$Cell`, `$poll`, `NAME$frame`, `@Complex` and `@host::NAME`.
    name.contains('$')
        || name.starts_with('@') && name != shiki_syntax::TUPLE
        || prelude.is_some_and(|n| n.starts_with("Wg"))
}

fn resource(name: &str) -> bool {
    name.contains('$') || name.starts_with("@host::")
}

impl<'a> Shapes<'a> {
    pub(super) fn new(program: &'a Program<Function>) -> Self {
        let adts = &program.adts;
        let mut out = Self {
            program,
            opaque: adts.iter().map(|a| resource(&a.item.name)).collect(),
        };
        loop {
            let mut changed = false;
            for (i, adt) in adts.iter().enumerate() {
                if out.opaque[i] {
                    continue;
                }
                let plain = match &adt.shape {
                    Shape::Record(fields) => fields.iter().all(|f| out.plain(&f.ty)),
                    Shape::Enum(cases) => {
                        cases.iter().flat_map(|(_, f)| f).all(|f| out.plain(&f.ty))
                    }
                };
                if !plain {
                    out.opaque[i] = true;
                    changed = true;
                }
            }
            if !changed {
                return out;
            }
        }
    }

    fn plain(&self, ty: &IrTy) -> bool {
        match ty {
            IrTy::Slice(_)
            | IrTy::StrView
            | IrTy::Function(..)
            | IrTy::Environment(_)
            | IrTy::Dyn(..) => false,
            IrTy::Array(t) => self.plain(t),
            IrTy::Adt(id, args) => {
                self.opaque.get(id.0) == Some(&false) && args.iter().all(|t| self.plain(t))
            }
            _ => true,
        }
    }

    fn eligible(&self, ty: &IrTy, repr: Option<&Repr>) -> Option<AdtId> {
        let IrTy::Adt(id, args) = ty else {
            return None;
        };
        let adt = self.program.adts.get(id.0)?;
        // A boxed Option[F64] keeps its payload in the Slot, without an owner.
        let inline = is_builtin_option_adt(adt) && args.as_slice() == [IrTy::F64];
        (repr == Some(&Repr::BoxedAdt) && !private(&adt.item.name) && !inline && self.plain(ty))
            .then_some(*id)
    }

    /// Field count of a record, or of the given variant.
    fn arity(&self, id: AdtId, case: Option<usize>) -> Option<usize> {
        match (&self.program.adts[id.0].shape, case) {
            (Shape::Record(fields), None) => Some(fields.len()),
            (Shape::Enum(cases), Some(k)) => Some(cases.get(k)?.1.len()),
            _ => None,
        }
    }

    /// The field count of a constructor which can take a token.
    fn constructor(&self, i: &Instruction, frame: &Frame) -> Option<usize> {
        let case = match &i.op {
            Op::Record(_) => None,
            Op::Variant(tag, _) => Some(tag.0),
            _ => return None,
        };
        let id = self.eligible(&i.result.ty, frame.values.get(&i.result.id))?;
        self.arity(id, case)
    }
}

/// A user effect suspends the frame in a handler. No token lives across it.
fn suspends(operations: &[Operation], op: &Op) -> bool {
    let scoped = |id: &EffectOpId| {
        let op = &operations[id.0];
        op.handleable()
    };
    match op {
        Op::Handle(..) | Op::HandleGroup(..) => true,
        Op::Perform(id, _) => scoped(id),
        Op::Call { effects, .. } => effects.tail.is_some() || effects.operations.iter().any(scoped),
        _ => false,
    }
}

fn types(f: &Function) -> BTreeMap<ValueId, &IrTy> {
    f.blocks
        .iter()
        .flat_map(|b| {
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        })
        .map(|d| (d.id, &d.ty))
        .collect()
}

/// Where a token goes from one acquire: blocks which hold it on entry and the
/// constructor each path ends in.
struct Route {
    held: Vec<usize>,
    consumers: BTreeMap<usize, usize>,
}

/// Block edges in exit order. A return or a trap has none.
fn successors(b: &BasicBlock) -> Vec<&Edge> {
    match b.terminator.as_ref().map(|t| &t.kind) {
        Some(Exit::Jump(e) | Exit::TailJump(e)) => vec![e],
        Some(Exit::Branch { then_, else_, .. }) => vec![then_, else_],
        Some(Exit::Switch { cases, default, .. }) => {
            cases.iter().map(|c| &c.edge).chain(default).collect()
        }
        _ => vec![],
    }
}

/// Every exit in plan order. Checks and emission pair the two by index.
fn destinations(b: &BasicBlock) -> Vec<Destination> {
    match b.terminator.as_ref().map(|t| &t.kind) {
        Some(Exit::Return(_)) => vec![Destination::Return],
        Some(Exit::Trap { .. } | Exit::Unreachable | Exit::Resume) => vec![Destination::Trap],
        _ => successors(b)
            .into_iter()
            .map(|e| Destination::Block(e.target))
            .collect(),
    }
}

fn selector(b: &BasicBlock) -> Option<ValueId> {
    match b.terminator.as_ref().map(|t| &t.kind) {
        Some(Exit::Switch { value, .. }) => Some(*value),
        _ => None,
    }
}

/// The sizes of the owners in one Core function. The planner and the verifier
/// share this, so a token never gets a size that only its type allows.
struct Sizes<'a> {
    shapes: &'a Shapes<'a>,
    f: &'a Function,
    types: BTreeMap<ValueId, &'a IrTy>,
    /// One entry per incoming edge. `None` is an unwind edge.
    preds: Vec<Vec<Option<usize>>>,
}

impl<'a> Sizes<'a> {
    fn new(shapes: &'a Shapes<'a>, f: &'a Function) -> Self {
        let mut preds = vec![vec![]; f.blocks.len()];
        for (i, b) in f.blocks.iter().enumerate() {
            for e in successors(b) {
                preds[e.target.0].push(Some(i));
            }
            if let Some(h) = b.unwind {
                preds[h.0].push(None);
            }
        }
        Self {
            shapes,
            f,
            types: types(f),
            preds,
        }
    }

    /// Field count of `v` in block `b`: fixed for a record, else decided by
    /// the switch edge which every path to `b` took.
    fn known(&self, frame: &Frame, v: ValueId, mut b: usize) -> Option<usize> {
        let id = self
            .shapes
            .eligible(self.types.get(&v)?, frame.values.get(&v))?;
        if let Some(n) = self.shapes.arity(id, None) {
            return Some(n);
        }
        for _ in 0..64 {
            let [Some(p)] = self.preds[b][..] else {
                return None;
            };
            if let Exit::Switch { value, cases, .. } = &self.f.blocks[p].terminator.as_ref()?.kind
                && *value == v
            {
                let case = cases.iter().find(|c| c.edge.target.0 == b)?;
                return self.shapes.arity(id, Some(case.variant.0));
            }
            b = p;
        }
        None
    }
}

struct Pass<'a> {
    sizes: Sizes<'a>,
    frame: &'a mut Frame,
    /// The array of every element that stays in it when it is read.
    homes: BTreeMap<ValueId, ValueId>,
    /// Those elements that got no token from their last read. The edge that
    /// releases one gets none either.
    spared: BTreeSet<ValueId>,
}

impl Pass<'_> {
    /// Whether the array of the element `v` is still in use after step `at` of
    /// block `b`. It then holds the storage of `v` too, so that the element is
    /// never the only owner and cannot donate anything.
    fn housed(&self, v: ValueId, b: usize, at: usize) -> bool {
        let Some(home) = self.homes.get(&v) else {
            return false;
        };
        let block = &self.frame.blocks[b];
        let steps = block.steps[at + 1..].iter().flat_map(|s| &s.operands);
        let exits = block.exits.iter().flat_map(|e| &e.operands);
        steps.chain(exits).any(|used| used == home)
    }

    /// The loop at `header` if it can carry a token from its entry to its
    /// exits: all of its blocks hold the token, and none may use it. Of the
    /// blocks already `seen`, those in `through` pass it on.
    fn around(
        &self,
        header: usize,
        seen: &BTreeSet<usize>,
        through: &BTreeSet<usize>,
    ) -> Option<BTreeSet<usize>> {
        let f = self.sizes.f;
        let preds = &self.sizes.preds;
        let mut body = BTreeSet::from([header]);
        let mut work = vec![];
        for p in &preds[header] {
            let p = (*p)?;
            if !seen.contains(&p) {
                work.push(p);
            } else if !through.contains(&p) {
                return None;
            }
        }
        while let Some(b) = work.pop() {
            if !body.insert(b) {
                continue;
            }
            // Another way in would not have the token.
            if b == 0 || preds[b].is_empty() || seen.contains(&b) || body.len() > REGION {
                return None;
            }
            for p in &preds[b] {
                work.push((*p)?);
            }
        }
        let operations = &self.sizes.shapes.program.operations;
        let idle = body.iter().all(|&b| {
            // A tree walk borrows its nodes only where no storage is reused.
            let walks = selector(&f.blocks[b]).is_some_and(|v| {
                let repr = self.frame.values.get(&v);
                repr.is_none_or(|r| r.mode(false) == PassMode::Own)
            });
            let calls = &f.blocks[b].instructions;
            !walks && !calls.iter().any(|i| suspends(operations, &i.op))
        });
        idle.then_some(body)
    }

    /// Follow the token from step `from` of `start`. It enters a block only
    /// if every incoming edge holds it, and a loop only as a whole.
    fn route(&self, token: Token, start: usize, from: usize, entry: bool) -> Option<Route> {
        let shapes = self.sizes.shapes;
        let mut order = vec![];
        let mut through = BTreeSet::new();
        let mut consumers = BTreeMap::new();
        let mut arrived: BTreeMap<usize, usize> = BTreeMap::new();
        let mut work = vec![(start, from)];
        let mut seen = BTreeSet::new();
        let mut carried = BTreeSet::new();
        loop {
            let Some((b, from)) = work.pop() else {
                // Only back edges can still be missing now.
                let waiting = arrived.iter().filter(|(b, _)| !seen.contains(*b));
                let Some(body) = waiting
                    .map(|(&b, _)| b)
                    .find_map(|b| self.around(b, &seen, &through))
                else {
                    break;
                };
                if order.len() + body.len() > REGION {
                    return None;
                }
                seen.extend(&body);
                order.extend(&body);
                through.extend(&body);
                for &b in &body {
                    for e in &self.frame.blocks[b].exits {
                        if let Destination::Block(s) = e.target
                            && !body.contains(&s.0)
                        {
                            let n = arrived.entry(s.0).or_default();
                            *n += 1;
                            if *n == self.sizes.preds[s.0].len() && s.0 != start {
                                work.push((s.0, 0));
                            }
                        }
                    }
                }
                carried.extend(body);
                continue;
            };
            order.push(b);
            seen.insert(b);
            if order.len() > REGION {
                return None;
            }
            let steps = self.sizes.f.blocks[b]
                .instructions
                .iter()
                .zip(&self.frame.blocks[b].steps);
            let end = steps.enumerate().skip(from).find_map(|(i, (inst, step))| {
                if suspends(&shapes.program.operations, &inst.op) {
                    Some(None)
                } else if step.consume.is_none()
                    && shapes.constructor(inst, self.frame) == Some(token.fields)
                {
                    Some(Some(i))
                } else {
                    None
                }
            });
            match end {
                Some(Some(i)) => {
                    consumers.insert(b, i);
                }
                Some(None) => {}
                None => {
                    through.insert(b);
                    for e in &self.frame.blocks[b].exits {
                        if let Destination::Block(s) = e.target {
                            let n = arrived.entry(s.0).or_default();
                            *n += 1;
                            if *n == self.sizes.preds[s.0].len() && s.0 != start {
                                work.push((s.0, 0));
                            }
                        }
                    }
                }
            }
        }
        // Keep only the blocks from which some path still consumes it. The
        // order is topological but for the inside of a loop.
        let mut needed = BTreeSet::new();
        loop {
            let before = needed.len();
            for &b in order.iter().rev() {
                let next = through.contains(&b)
                    && self.frame.blocks[b].exits.iter().any(
                        |e| matches!(e.target, Destination::Block(s) if needed.contains(&s.0)),
                    );
                if next || consumers.contains_key(&b) {
                    needed.insert(b);
                }
            }
            if carried.is_empty() || needed.len() == before {
                break;
            }
        }
        if !needed.contains(&start) {
            return None;
        }
        order.retain(|b| needed.contains(b) && (entry || *b != start));
        Some(Route {
            held: order,
            consumers,
        })
    }

    /// Commit the states of a routed token, except for its acquire.
    fn place(&mut self, token: Token, start: usize, route: Route) {
        let held: BTreeSet<_> = route.held.iter().copied().collect();
        for &b in route
            .held
            .iter()
            .chain((!held.contains(&start)).then_some(&start))
        {
            let block = &mut self.frame.blocks[b];
            if held.contains(&b) {
                block.tokens.push(token);
            }
            block.abandon.push(token.slot);
            if let Some(&i) = route.consumers.get(&b) {
                block.steps[i].consume = Some(token.slot);
                continue;
            }
            for e in &mut block.exits {
                if !matches!(e.target, Destination::Block(s) if held.contains(&s.0)) {
                    e.abandon.push(token.slot);
                }
            }
        }
    }

    /// The last field read of `v` in block `b`, with `v` dead on every exit.
    fn projections(&mut self, b: usize) {
        for i in 0..self.frame.blocks[b].steps.len() {
            let block = &self.frame.blocks[b];
            let step = &block.steps[i];
            let inst = &self.sizes.f.blocks[b].instructions[i];
            let (true, Op::Field(v, _)) = (step.last_projection, &inst.op) else {
                continue;
            };
            let v = *v;
            if !block
                .exits
                .iter()
                .all(|e| e.cleanup.contains(&Action::Release(v)))
            {
                continue;
            }
            // Without a token the reader of a nested array can borrow it.
            if matches!(inst.result.ty, IrTy::Array(_)) && self.housed(v, b, i) {
                self.spared.insert(v);
                continue;
            }
            let Some(fields) = self.sizes.known(self.frame, v, b) else {
                continue;
            };
            let token = Token { slot: v, fields };
            if let Some(route) = self.route(token, b, i + 1, false) {
                self.place(token, b, route);
                self.frame.blocks[b].steps[i].acquire = Some(token);
            }
        }
    }

    fn edges(&mut self, b: usize) {
        for k in 0..self.frame.blocks[b].exits.len() {
            let block = &self.frame.blocks[b];
            let e = &block.exits[k];
            let Destination::Block(target) = e.target else {
                continue;
            };
            if self.sizes.preds[target.0].len() != 1 {
                continue;
            }
            let selector = block.selector;
            let mut dying: Vec<_> = e
                .cleanup
                .iter()
                .filter_map(|a| match a {
                    Action::Release(v)
                        if !e.operands.contains(v)
                            && !self.spared.contains(v)
                            && !block
                                .steps
                                .iter()
                                .any(|s| s.acquire.is_some_and(|t| t.slot == *v)) =>
                    {
                        Some(*v)
                    }
                    _ => None,
                })
                .collect();
            // An outer node still counts its projected child. Detach it first,
            // then the child which this switch destructures.
            dying.sort_by_key(|v| (Some(*v) == selector, *v));
            for v in dying {
                let Some(fields) = self.sizes.known(self.frame, v, target.0) else {
                    continue;
                };
                let token = Token { slot: v, fields };
                if let Some(route) = self.route(token, target.0, 0, true) {
                    self.place(token, target.0, route);
                    self.frame.blocks[b].exits[k].acquire.push(token);
                }
            }
        }
    }
}

/// Run after [`elide_rc`]: a token replaces the release that remains there.
pub fn plan_reuse(program: &Verified<'_>, plan: &mut Plan) {
    let shapes = Shapes::new(program.program());
    for (f, frame) in program.program().functions.iter().zip(&mut plan.functions) {
        let constructs = |b: &BasicBlock| {
            b.instructions
                .iter()
                .any(|i| matches!(i.op, Op::Record(_) | Op::Variant(..)))
        };
        if !frame.rc_elision || frame.declaration || !f.blocks.iter().any(constructs) {
            continue;
        }
        let steps = f.blocks.iter().zip(&frame.blocks);
        let homes = steps
            .flat_map(|(b, plan)| b.instructions.iter().zip(&plan.steps))
            .filter_map(|(i, step)| match i.op {
                Op::Index(array, _) if !step.take => Some((i.result.id, array)),
                _ => None,
            })
            .collect();
        let mut pass = Pass {
            sizes: Sizes::new(&shapes, f),
            frame,
            homes,
            spared: BTreeSet::new(),
        };
        for b in 0..f.blocks.len() {
            pass.projections(b);
            pass.edges(b);
        }
    }
}

type Check = Result<(), &'static str>;

/// Every path moves each token from one acquire to one consume or abandon.
/// By induction over blocks: all incoming edges must supply exactly the
/// tokens a block declares, and a handler or an exit receives none.
pub(super) fn verify_tokens(frame: &Frame) -> Check {
    let entry = |b: &Block| -> Result<BTreeMap<ValueId, usize>, &'static str> {
        let held: BTreeMap<_, _> = b.tokens.iter().map(|t| (t.slot, t.fields)).collect();
        if held.len() != b.tokens.len() || b.inputs.iter().any(|v| held.contains_key(v)) {
            return Err("invalid reuse token");
        }
        Ok(held)
    };
    for (i, b) in frame.blocks.iter().enumerate() {
        let mut held = entry(b)?;
        if i == 0 && !held.is_empty() {
            return Err("reuse token on entry");
        }
        // Slots that ever held a token here. None may be read as a value.
        let mut dead: BTreeSet<_> = held.keys().copied().collect();
        if let Some(h) = b.unwind {
            let handler = &frame.blocks[h.0];
            if !handler.tokens.is_empty() {
                return Err("reuse token in handler");
            }
        }
        for s in &b.steps {
            if s.operands.iter().any(|v| dead.contains(v)) || dead.contains(&s.result) {
                return Err("read of a reuse token");
            }
            if let Some(v) = s.consume
                && (s.kind != Kind::Allocate || held.remove(&v).is_none())
            {
                return Err("missing reuse token");
            }
            if let Some(t) = s.acquire {
                if !s.last_projection
                    || s.operands != [t.slot]
                    || !dead.insert(t.slot)
                    || !b
                        .exits
                        .iter()
                        .all(|e| e.cleanup.contains(&Action::Release(t.slot)))
                {
                    return Err("reuse of a live owner");
                }
                held.insert(t.slot, t.fields);
            }
        }
        let handler = b.unwind.map(|h| &frame.blocks[h.0].inputs);
        if b.selector
            .iter()
            .chain(handler.into_iter().flatten())
            .any(|v| dead.contains(v))
        {
            return Err("read of a reuse token");
        }
        // One failure edge per block, after any of its steps. Equal lengths
        // alone would accept `[a, a]` for `{a, b}`, which leaks `b`.
        let unwound: BTreeSet<_> = b.abandon.iter().copied().collect();
        if unwound.len() != b.abandon.len() || unwound != dead {
            return Err("reuse token on unwind");
        }
        for e in &b.exits {
            let mut out = held.clone();
            if e.operands.iter().any(|v| dead.contains(v)) {
                return Err("read of a reuse token");
            }
            // An edge frees its abandoned tokens before it acquires others, so
            // it can only abandon what the block held.
            if e.acquire.iter().any(|t| e.abandon.contains(&t.slot)) {
                return Err("reuse token acquired and abandoned");
            }
            for v in &e.abandon {
                if out.remove(v).is_none() {
                    return Err("duplicate reuse abandon");
                }
            }
            for t in &e.acquire {
                if dead.contains(&t.slot)
                    || e.operands.contains(&t.slot)
                    || !e.cleanup.contains(&Action::Release(t.slot))
                    || out.insert(t.slot, t.fields).is_some()
                {
                    return Err("reuse of a live owner");
                }
            }
            let target = match e.target {
                Destination::Block(t) => entry(frame.blocks.get(t.0).ok_or("unknown block")?)?,
                _ => BTreeMap::new(),
            };
            if out != target {
                return Err("leaked reuse token");
            }
        }
    }
    Ok(())
}

/// Recheck the Core side: control flow, layouts, sizes and suspension points.
pub(super) fn verify_shapes(program: &Verified<'_>, plan: &Plan) -> Check {
    let used = |f: &Frame| {
        f.blocks.iter().any(|b| {
            b.steps
                .iter()
                .any(|s| s.acquire.is_some() || s.consume.is_some())
                || b.exits.iter().any(|e| !e.acquire.is_empty())
        })
    };
    if !plan.functions.iter().any(used) {
        return Ok(());
    }
    let program = program.program();
    let shapes = Shapes::new(program);
    for (f, frame) in program.functions.iter().zip(&plan.functions) {
        if !used(frame) {
            continue;
        }
        // `verify_tokens` followed the edges of the plan. Emission follows Core.
        let same = |block: &BasicBlock, b: &Block| {
            let heap = |v: &ValueId| {
                let repr = frame.values.get(v);
                repr.is_some_and(|r| r.mode(false) == PassMode::Own)
            };
            block.instructions.len() == b.steps.len()
                && block.unwind == b.unwind
                && b.selector == selector(block).filter(heap)
                && b.exits.iter().map(|e| e.target).eq(destinations(block))
        };
        if f.blocks.len() != frame.blocks.len()
            || !f.blocks.iter().zip(&frame.blocks).all(|(c, b)| same(c, b))
        {
            return Err("reuse control flow");
        }
        let sizes = Sizes::new(&shapes, f);
        // The exact size of the selected variant, never that of a sibling.
        let donor = |t: &Token, b: usize| sizes.known(frame, t.slot, b) == Some(t.fields);
        for (k, (block, b)) in f.blocks.iter().zip(&frame.blocks).enumerate() {
            let mut held: BTreeMap<_, _> = b.tokens.iter().map(|t| (t.slot, t.fields)).collect();
            for (i, s) in block.instructions.iter().zip(&b.steps) {
                if !held.is_empty() && suspends(&program.operations, &i.op) {
                    return Err("reuse token across a suspension");
                }
                if let Some(v) = s.consume
                    && (!held.contains_key(&v) || shapes.constructor(i, frame) != held.remove(&v))
                {
                    return Err("incompatible reuse");
                }
                if let Some(t) = &s.acquire {
                    if !matches!(i.op, Op::Field(v, _) if v == t.slot) || !donor(t, k) {
                        return Err("incompatible reuse");
                    }
                    held.insert(t.slot, t.fields);
                }
            }
            let selector = selector(block);
            for (core, e) in successors(block).into_iter().zip(&b.exits) {
                let target = core.target.0;
                // The runtime moves this many fields out of the selector.
                let payload = f.blocks[target].params.len() - core.args.len();
                for t in &e.acquire {
                    if !donor(t, target) || Some(t.slot) == selector && t.fields != payload {
                        return Err("incompatible reuse");
                    }
                }
            }
        }
    }
    Ok(())
}
