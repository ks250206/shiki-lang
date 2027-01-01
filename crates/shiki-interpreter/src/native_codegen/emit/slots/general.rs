//! Promote the dense array buffers of a general natural loop (Issues #898
//! and #900).
//!
//! [`version`] covers counted loops, where the header proves the index. A scan
//! such as `while a[i] < pivot { i += 1 }` has no such proof. Its array still
//! keeps one buffer, one length and one lane width for as long as nothing in
//! the loop can write, replace or publish it. So one guard in front of the
//! header selects a copy of the loop which holds the data pointer and the
//! length in registers. That copy keeps every bounds check, every overflow
//! check and every poll. Nothing is assumed about the element that ends a scan.
//!
//! Which arrays may enter the copy depends on what the loop does with them:
//!
//! * One which it only reads may be shared, pinned by the caller, or a view
//!   that starts at the first element. Such a prefix has the data pointer and
//!   the lanes of its owner, and the length in the Slot, which every check
//!   uses, is its own. A view with an offset runs the original loop.
//! * One which it updates must be the whole buffer: not borrowed, with the
//!   only reference, and with another owner than every other array of the loop.
//!
//! The facts live in the [`version::Promotion`] of the copy. They never enter
//! [`Proofs`], and a failed guard continues in the original loop.
//!
//! A loop may also update its arrays. The guard then asks for the only
//! reference to each of them. Two kinds of facts follow, and they end in
//! different ways. The ownership holds because the loop can only pass the
//! array along: anything that retains, captures, calls or resizes is refused
//! by [`candidate`]. An index which passed its check stays valid across
//! updates, because they keep the length, but only while it is the same SSA
//! value (see [`dominated`]).
//!
//! An element may also be a record of scalars. Its fields then live in SSA
//! registers for the whole copy, as in [`version`]. Such a record has no owner
//! and no Slot there, so it must not leave the loop (see [`virtual_rows`]).
use super::*;
use crate::ir::{
    opt::{
        bounds,
        refusal::{self, Pass, Reason},
    },
    seq,
};
use version::{Lane, Row};

// Every accepted block is emitted twice. The weighted budget and the number
// of copies are shared with the counted loops (ADR 0445).
const MAX_BLOCKS: usize = 24;
const MAX_OPS: usize = 96;
const MAX_BUFFERS: usize = 4;

pub(super) struct Region {
    pub header: usize,
    /// Every edge from outside the loop arrives here. It holds the guards.
    pub entry: Block,
    pub blocks: BTreeMap<usize, Block>,
    /// The arrays which the loop accesses, by root. A root is a header parameter
    /// or a value from outside the loop.
    pub lanes: BTreeMap<ValueId, Lane>,
    /// The roots which some block updates in place. An original iteration may
    /// have copied a shared array, so its latch tries the guards again.
    pub writes: BTreeSet<ValueId>,
    /// Accesses whose index already passed the check against the same array.
    pub guarded: BTreeSet<ValueId>,
    /// Every name of a root inside the loop, including the root itself. The
    /// copy leaves the array in the Slot of the root under all of them.
    pub names: BTreeMap<ValueId, ValueId>,
    /// (root, name) of the arrays which the original loop keeps in the Slot of
    /// another name at the end of a block. An exit has to move them there.
    pub displaced: BTreeMap<usize, Vec<(ValueId, ValueId)>>,
    /// The records which the copy keeps in registers.
    pub rows: BTreeMap<ValueId, Row>,
    /// The references inside such records. They stay in their array.
    pub children: Children,
    pub need: Option<hoist::Need>,
    /// Conditions behind which an access or a checked result needs no check.
    pub guards: Vec<reach::Guard>,
    pub safe: BTreeSet<ValueId>,
    /// The innermost counted loops of the copy, by header.
    pub chunks: BTreeMap<usize, chunks::Chunk>,
}

/// What the analysis reads. None of it changes.
pub(super) struct Context<'a> {
    pub p: &'a Program<Function>,
    pub f: &'a Function,
    pub plan: &'a abi::Frame,
    pub regs: &'a BTreeMap<ValueId, scalar::Register>,
    pub early: &'a [Vec<early::Early>],
    pub map: &'a SlotMap,
    /// The cycle-closing edges and reverse postorder of `control_flow`.
    pub polled: &'a BTreeSet<(usize, usize)>,
    pub order: &'a [usize],
    pub integers: &'a BTreeMap<ValueId, i64>,
    pub proofs: &'a Proofs,
    pub facts: &'a reach::Facts<'a>,
}

/// `budget` is what the `counted` copies have left, and `taken` holds the
/// blocks of the loops which are already specialized.
pub(super) fn analyze(
    x: &Context<'_>,
    b: &mut FunctionBuilder<'_>,
    mut budget: usize,
    counted: usize,
    taken: impl Fn(usize) -> bool,
    need: impl Fn(&BTreeSet<usize>) -> Option<hoist::Need>,
) -> BTreeMap<usize, Region> {
    let mut found = BTreeMap::new();
    let indexed = |i: &Instruction| matches!(i.op, Op::Index(..) | Op::Update { .. });
    if !x
        .f
        .blocks
        .iter()
        .any(|b| b.instructions.iter().any(indexed))
    {
        version::refuse_all(x.f, Pass::GeneralLoop, "no-array-access", &taken);
        return found;
    }
    // Core may keep blocks that no path reaches, with edges into a loop. They
    // never run, and the walk in `candidate` does not visit them.
    let reachable: BTreeSet<_> = x.order.iter().copied().collect();
    let mut preds = bounds::predecessors(x.f);
    for from in &mut preds {
        from.retain(|b| reachable.contains(b));
    }
    let refuse = |header, reason| version::refuse(x.f, Pass::GeneralLoop, header, reason);
    let mut loops = natural_loops(&preds, x.polled, MAX_BLOCKS, refuse);
    // Prefer the outermost loop: its guard runs least often. Two natural
    // loops are nested or disjoint, so an accepted one covers all inside.
    loops.sort_by_key(|(header, body)| (std::cmp::Reverse(body.len()), *header));
    let mut covered = BTreeSet::new();
    for (header, body) in loops {
        // A copy of an outer loop also covers the inner one.
        if taken(header) || covered.contains(&header) {
            continue;
        }
        if body.iter().any(|&b| taken(b) || covered.contains(&b)) {
            refuse(header, "inner-loop-copied");
            continue;
        }
        if counted + found.len() == version::MAX_COPIES {
            if !refusal::enabled() {
                break;
            }
            refuse(header, "copy-limit");
            continue;
        }
        let ops = version::cost(x.f, body.iter().copied(), 0, 0, 0);
        if ops > budget.min(MAX_OPS) {
            refuse(
                header,
                if ops > MAX_OPS {
                    "too-many-operations"
                } else {
                    "copy-budget"
                },
            );
            continue;
        }
        let arrays = match candidate(x, header, &body) {
            Ok(arrays) => arrays,
            Err(reason) => {
                refuse(header, reason);
                continue;
            }
        };
        // The entry compares the owner of each written array with the others.
        let (all, written) = (arrays.lanes.len(), arrays.writes.len());
        let read = all - written;
        let distinct = all * all.saturating_sub(1) / 2 - read * read.saturating_sub(1) / 2;
        let fields = arrays.rows.values().map(|r| r.count).sum();
        let (proven, guards, safe) = reached(x, header, &body, &arrays);
        let conditions = distinct + guards.len();
        let cost = version::cost(x.f, body.iter().copied(), fields, conditions, all);
        if cost > budget {
            refuse(header, "copy-budget");
            continue;
        }
        refusal::accept(Pass::GeneralLoop);
        // A read-only copy repeats all checks of the original.
        let mut guarded = if arrays.writes.is_empty() {
            BTreeSet::new()
        } else {
            dominated(x, header, &body, &arrays.names)
        };
        guarded.extend(proven);
        budget -= cost;
        covered.extend(body.iter().copied());
        found.insert(
            header,
            Region {
                header,
                entry: b.create_block(),
                need: need(&body),
                blocks: body.iter().map(|&i| (i, b.create_block())).collect(),
                lanes: arrays.lanes,
                writes: arrays.writes,
                guarded,
                guards,
                safe,
                chunks: chunks::plain(x.f, b, x.polled, x.integers, |b| !body.contains(&b)),
                names: arrays.names,
                displaced: arrays.displaced,
                rows: arrays.rows,
                children: arrays.children,
            },
        );
    }
    found
}

/// The natural loops of at most `most` blocks, by header. `refuse` learns why
/// another loop is none of them.
pub(super) fn natural_loops(
    preds: &[Vec<usize>],
    polled: &BTreeSet<(usize, usize)>,
    most: usize,
    refuse: impl Fn(usize, Reason),
) -> Vec<(usize, BTreeSet<usize>)> {
    let mut latches = BTreeMap::<_, Vec<_>>::new();
    for &(from, to) in polled {
        latches.entry(to).or_default().push(from);
    }
    let mut loops = Vec::new();
    for (header, from) in latches {
        match natural_loop(preds, header, from, most) {
            Ok(body) => loops.push((header, body)),
            Err(reason) => refuse(header, reason),
        }
    }
    loops
}

/// The blocks which reach a latch without passing the header. `preds` lists
/// reachable blocks only. The header must be their only entry, over ordinary
/// and exceptional edges alike. It then dominates all of them.
fn natural_loop(
    preds: &[Vec<usize>],
    header: usize,
    mut work: Vec<usize>,
    most: usize,
) -> Result<BTreeSet<usize>, Reason> {
    let mut body = BTreeSet::from([header]);
    while let Some(b) = work.pop() {
        if body.insert(b) {
            if body.len() > most {
                return Err("too-many-blocks");
            }
            work.extend(&preds[b]);
        }
    }
    let inside = |b: &usize| *b == header || preds[*b].iter().all(|p| body.contains(p));
    if !body.contains(&0) && body.iter().all(inside) {
        Ok(body)
    } else {
        Err("irregular-control-flow")
    }
}

/// The accesses of the loop that need no check behind the returned guards, and
/// the checked results that cannot trap there.
fn reached(
    x: &Context<'_>,
    header: usize,
    body: &BTreeSet<usize>,
    arrays: &Arrays,
) -> (Vec<ValueId>, Vec<reach::Guard>, BTreeSet<ValueId>) {
    let inputs = &x.plan.blocks[header].inputs;
    let length = |a: ValueId| {
        let root = arrays.names.get(&a).copied().unwrap_or(a);
        inputs.contains(&root).then_some(root)
    };
    let mut scope = reach::Scope::new(x.facts, header, body, false, &length);
    let mut proven = vec![];
    for &b in body {
        for i in &x.f.blocks[b].instructions {
            let (array, index) = match i.op {
                Op::Index(a, k) => (a, k),
                Op::Update { source, index, .. } => (source, index),
                _ => continue,
            };
            if !x.proofs.in_bounds.contains(&i.result.id)
                && scope.index(arrays.names[&array], index, b)
            {
                proven.push(i.result.id);
            }
        }
    }
    scope.all_arithmetic(x.f, body.iter().copied());
    (proven, scope.guards, scope.safe)
}

/// The name of each root at one point of the loop.
type Names = BTreeMap<ValueId, ValueId>;

/// The fields of [`Region`] with the same names.
struct Arrays {
    lanes: BTreeMap<ValueId, Lane>,
    writes: BTreeSet<ValueId>,
    names: Names,
    displaced: BTreeMap<usize, Vec<(ValueId, ValueId)>>,
    rows: BTreeMap<ValueId, Row>,
    children: Children,
}

/// The array and the index of an element, and a field of it.
type Children = BTreeMap<ValueId, ((ValueId, ValueId), usize)>;

/// The records which the loop keeps in registers, with [`version::Arrays`].
#[derive(Default)]
struct Rows {
    rows: BTreeMap<ValueId, Row>,
    elements: BTreeMap<ValueId, (ValueId, ValueId)>,
    children: Children,
}

/// The records which the loop reads from an array or builds, by value. Refuse
/// if one of them is used in any other way than by reading a scalar or by
/// storing it into an array of the loop: the copy has no Slot from which an
/// exit, a handler or a call could take it. A reference inside may only go
/// back into the same field of the same element (#1245).
fn virtual_rows(x: &Context<'_>, body: &BTreeSet<usize>) -> Result<Rows, Reason> {
    let scalar = |v: &ValueId| x.regs.contains_key(v);
    let mut out = Rows::default();
    let blocks = x.order.iter().filter(|b| body.contains(b));
    for i in blocks.flat_map(|&b| &x.f.blocks[b].instructions) {
        let id = i.result.id;
        if scalar(&id) {
            continue;
        }
        match &i.op {
            &Op::Index(a, k) => {
                if let Some(row) = Row::element(x.p, &i.result.ty) {
                    out.rows.insert(id, row);
                    if row.refs != 0 {
                        out.elements.insert(id, (a, k));
                    }
                }
            }
            &Op::Field(r, k) => {
                if let Some(&element) = out.elements.get(&r)
                    && out.rows[&r].owns(k.0)
                {
                    out.children.insert(id, (element, k.0));
                }
            }
            Op::Record(fields) if fields.iter().all(|(_, v)| scalar(v)) => {
                if let Some(row) = Row::of(x.p, &i.result.ty) {
                    out.rows.insert(id, row);
                }
            }
            Op::Record(fields) => {
                let ty = &i.result.ty;
                if let Some((row, element)) =
                    version::rebuilt(x.p, ty, fields, x.regs, &out.children)
                {
                    out.rows.insert(id, row);
                    out.elements.insert(id, element);
                }
            }
            _ => {}
        }
    }
    let Rows { rows, children, .. } = &out;
    if rows.is_empty() {
        return Ok(out);
    }
    let escapes = |used: &[ValueId]| {
        used.iter().find_map(|v| match rows.get(v) {
            Some(row) if row.refs == 0 => Some("row-escapes"),
            None if !children.contains_key(v) => None,
            _ => Some("mixed-row-read"),
        })
    };
    for (bi, b) in x.f.blocks.iter().enumerate() {
        let inside = body.contains(&bi);
        for i in &b.instructions {
            let used = match i.op {
                Op::Field(..)
                    if inside && (scalar(&i.result.id) || children.contains_key(&i.result.id)) =>
                {
                    continue;
                }
                Op::Record(_) if inside && rows.contains_key(&i.result.id) => continue,
                Op::Update { source, index, .. } if inside => vec![source, index],
                _ => seq::operands(&i.op),
            };
            if let Some(reason) = escapes(&used) {
                return Err(reason);
            }
        }
        let exit = &b.terminator.as_ref().unwrap().kind;
        if let Some(reason) = escapes(&seq::exit_uses(exit)) {
            return Err(reason);
        }
    }
    Ok(out)
}

fn candidate(x: &Context<'_>, header: usize, body: &BTreeSet<usize>) -> Result<Arrays, Reason> {
    let (f, plan) = (x.f, x.plan);
    let array = |v: ValueId| matches!(plan.values[&v], Repr::Array | Repr::Slice);
    let mut names = Names::new();
    let mut start = Names::new();
    for d in &f.blocks[header].params {
        if !x.regs.contains_key(&d.id) {
            if !array(d.id) || !plan.rc_elision {
                return Err("boxed-loop-state");
            }
            start.insert(d.id, d.id);
            names.insert(d.id, d.id);
        }
    }
    let locals: BTreeSet<_> = body
        .iter()
        .flat_map(|&b| {
            let b = &f.blocks[b];
            let results = b.instructions.iter().map(|i| &i.result);
            b.params.iter().chain(results).map(|d| d.id)
        })
        .collect();
    let Rows {
        rows,
        elements,
        children,
    } = virtual_rows(x, body)?;
    let mut lanes = BTreeMap::new();
    let mut writes = BTreeSet::new();
    let mut displaced = BTreeMap::new();
    let mut states = BTreeMap::from([(header, start)]);
    let path = f.inline_path(header);
    // A definition precedes its uses in reverse postorder. The edges which
    // close a cycle are compared with a state that is already known.
    for &bi in x.order.iter().filter(|b| body.contains(b)) {
        let block = &f.blocks[bi];
        let bp = &plan.blocks[bi];
        let mut state = states.get(&bi).ok_or("irregular-control-flow")?.clone();
        // A record in registers has no storage to reuse, so tokens for it
        // stay empty in the copy. An exit may abandon one but not take it.
        let token = |t: &abi::Token| rows.contains_key(&t.slot);
        if block.unwind.is_some() {
            return Err("handler");
        }
        if !f.inline_path(bi).starts_with(path) {
            return Err("inlined-path");
        }
        let carried = |t: &abi::Token| version::carried(plan, body, t);
        if !bp.tokens.iter().all(|t| token(t) || carried(t)) {
            return Err("reuse-token");
        }
        if block
            .params
            .iter()
            .any(|d| !x.regs.contains_key(&d.id) && !state.values().any(|&v| v == d.id))
        {
            return Err("boxed-loop-state");
        }
        for (at, (i, step)) in block.instructions.iter().zip(&bp.steps).enumerate() {
            // Nothing may be released, detached or built in place here. Only
            // the records in registers have no storage to do that with.
            let held = |v: &ValueId| !rows.contains_key(v) && !children.contains_key(v);
            let source = match i.op {
                Op::Field(source, _) => Some(source),
                _ => None,
            };
            let projected = source.is_none_or(|v| held(&v));
            let early = x.early.get(bi).map(|e| &e[at]);
            if step.acquire.is_some_and(|t| held(&t.slot))
                || step.consume.is_some_and(|v| held(&v))
                || (step.last_projection && projected)
                || step.last_borrows.iter().any(held)
                || early.is_some_and(|e| (e.record && projected) || !e.arrays.is_empty())
            {
                // Most often the operands of a call that stayed.
                return Err(match i.op {
                    Op::Call { .. } => "non-leaf-call",
                    _ => "ownership-change",
                });
            }
            if let Op::Update {
                source,
                index,
                value,
            } = i.op
            {
                // The one current name of a root moves on to the result. An
                // array from outside the loop cannot be consumed in it.
                let (&root, _) = state
                    .iter()
                    .find(|&(_, &name)| name == source)
                    .ok_or("array-from-outside")?;
                let IrTy::Array(item) = &i.result.ty else {
                    return Err("element-type");
                };
                let lane = version::lane(x.p, item).ok_or("element-type")?;
                let stored = match lane {
                    Lane::Row(_) => rows.contains_key(&value),
                    _ => x.regs.contains_key(&value),
                };
                if step.args.first() != Some(&Action::Move(source)) {
                    return Err("shared-update");
                }
                if !x.regs.contains_key(&index) || !stored {
                    return Err(match lane {
                        Lane::Row(row) if row.refs != 0 => "mixed-row-write",
                        _ => "boxed-store",
                    });
                }
                if let Lane::Row(row) = lane
                    && row.refs != 0
                    && !elements
                        .get(&value)
                        .is_some_and(|(a, k)| *k == index && names.get(a) == Some(&root))
                {
                    return Err("mixed-row-write");
                }
                lanes.insert(root, lane);
                writes.insert(root);
                names.insert(i.result.id, root);
                state.insert(root, i.result.id);
                continue;
            }
            // An inlined leaf call left only its depth check. That reads no
            // operand, and a failure leaves the loop like a failed poll.
            if matches!(i.op, Op::NativeCallCheck(_)) {
                continue;
            }
            if held(&i.result.id) && !scalar::inlined(i, plan, x.regs) {
                return Err(match i.op {
                    Op::Index(..) => "boxed-element",
                    _ => version::operation_reason(&i.op),
                });
            }
            let root = |v: ValueId| {
                let named = state.iter().find(|&(_, &name)| name == v);
                named
                    .map(|(&root, _)| root)
                    .or_else(|| (!locals.contains(&v)).then_some(v))
            };
            match i.op {
                Op::Index(a, k) => {
                    let lane = version::lane(x.p, &i.result.ty).ok_or("boxed-element")?;
                    // A tuple with references has no registers.
                    if matches!(lane, Lane::Row(_)) != rows.contains_key(&i.result.id)
                        || !x.regs.contains_key(&k)
                    {
                        return Err("mixed-row-read");
                    }
                    let root = root(a).ok_or("loop-local-array")?;
                    names.insert(a, root);
                    lanes.insert(root, lane);
                }
                Op::Length(a) => {
                    names.insert(a, root(a).ok_or("loop-local-array")?);
                }
                Op::Field(r, _) if rows.contains_key(&r) => {}
                Op::Record(_) if rows.contains_key(&i.result.id) => {}
                _ if seq::operands(&i.op).iter().all(|v| x.regs.contains_key(v)) => {}
                _ => return Err(version::operation_reason(&i.op)),
            }
        }
        let edges = match &block.terminator.as_ref().unwrap().kind {
            Exit::Jump(e) => vec![e],
            Exit::Branch { then_, else_, .. } => vec![then_, else_],
            Exit::Switch { .. } => return Err("switch"),
            _ => return Err("early-exit"),
        };
        displaced.insert(
            bi,
            state
                .iter()
                .filter(|(root, name)| root != name)
                .map(|(&root, &name)| (root, name))
                .collect(),
        );
        for (e, transfer) in edges.into_iter().zip(&bp.exits) {
            let target = e.target.0;
            if !body.contains(&target) {
                let passing = |v: &ValueId| bp.tokens.iter().any(|t| t.slot == *v && carried(t));
                if !transfer.acquire.is_empty()
                    || !(transfer.abandon.iter()).all(|v| rows.contains_key(v) || passing(v))
                    || plan.blocks[target].tokens.iter().any(token)
                {
                    return Err("ownership-change");
                }
                continue;
            }
            if !transfer.acquire.iter().all(token)
                || !transfer.abandon.iter().all(|v| rows.contains_key(v))
            {
                return Err("ownership-change");
            }
            let mut next = state.clone();
            let mut moved = BTreeSet::new();
            for (&v, d) in e.args.iter().zip(&f.blocks[target].params) {
                if x.regs.contains_key(&d.id) {
                    continue;
                }
                // A second reference, or an array from outside, would make
                // the name of the owner ambiguous.
                let (&root, _) = state
                    .iter()
                    .find(|&(_, &name)| name == v)
                    .ok_or("array-from-outside")?;
                if !transfer.args.contains(&Action::Move(v)) || !moved.insert(root) {
                    return Err("shared-update");
                }
                names.insert(d.id, root);
                next.insert(root, d.id);
            }
            // The copy skips the releases of an inner edge. There must be
            // none, apart from stale names in the identity layout and from
            // the records in registers.
            let stale = |v: &ValueId| {
                let current = names.get(v).and_then(|root| next.get(root));
                current.is_some_and(|name| name != v)
                    || rows.contains_key(v)
                    || children.contains_key(v)
            };
            if !x.map.dead(plan, f, bi, e.target, false).iter().all(stale) {
                return Err("ownership-change");
            }
            // The header also proves here that every latch returns each
            // array under its original root.
            if states.entry(target).or_insert_with(|| next.clone()) != &next {
                return Err("array-permutation");
            }
        }
    }
    let inputs = &plan.blocks[header].inputs;
    // Every copied block needs a state for its exits.
    if displaced.len() != body.len() {
        return Err("irregular-control-flow");
    }
    if lanes.is_empty() {
        return Err("no-array-access");
    }
    if lanes.len() > MAX_BUFFERS {
        return Err("buffer-limit");
    }
    if lanes.keys().any(|v| !inputs.contains(v)) {
        return Err("dead-owner");
    }
    Ok(Arrays {
        lanes,
        writes,
        names,
        displaced,
        rows,
        children,
    })
}

/// The accesses in the loop with an index that was already checked on every
/// path from the header, against the array with the same root.
///
/// A fact is a pair of an index value and a root. Within one run of the copy
/// a root has one length. The value is immutable until its definition runs
/// again, which ends the fact. An edge gives the facts of an argument to the
/// block parameter. The header starts without any, so nothing survives an
/// iteration of the whole loop, and the check of a scan is never dropped: its
/// index is new on every iteration.
fn dominated(
    x: &Context<'_>,
    header: usize,
    body: &BTreeSet<usize>,
    names: &Names,
) -> BTreeSet<ValueId> {
    type Checked = BTreeSet<(ValueId, ValueId)>;
    let run = |b: usize, mut facts: Checked, out: &mut dyn FnMut(ValueId)| {
        for i in &x.f.blocks[b].instructions {
            let id = i.result.id;
            let access = match i.op {
                Op::Index(a, k) => Some((k, names[&a])),
                Op::Update { source, index, .. } => Some((index, names[&source])),
                _ => None,
            };
            if access.is_some_and(|fact| facts.contains(&fact)) {
                out(id);
            }
            facts.extend(access);
            facts.retain(|(v, _)| *v != id);
        }
        facts
    };
    // Start above the solution and only ever remove facts at a join.
    let mut entry = BTreeMap::from([(header, Checked::new())]);
    let mut changed = true;
    while changed {
        changed = false;
        for &b in x.order.iter().filter(|b| body.contains(b)) {
            let Some(facts) = entry.get(&b) else { continue };
            let facts = run(b, facts.clone(), &mut |_| {});
            let exit = &x.f.blocks[b].terminator.as_ref().unwrap().kind;
            for (e, _) in map::edges(exit) {
                let target = e.target.0;
                if target == header || !body.contains(&target) {
                    continue;
                }
                let params = &x.f.blocks[target].params;
                let mut next = facts.clone();
                next.retain(|(v, _)| params.iter().all(|d| d.id != *v));
                for (arg, d) in e.args.iter().zip(params) {
                    let known = facts.iter().filter(|(v, _)| v == arg);
                    next.extend(known.map(|&(_, root)| (d.id, root)));
                }
                if let Some(old) = entry.get(&target) {
                    next.retain(|fact| old.contains(fact));
                    if next.len() == old.len() {
                        continue;
                    }
                }
                entry.insert(target, next);
                changed = true;
            }
        }
    }
    let mut out = BTreeSet::new();
    for (b, facts) in entry {
        run(b, facts, &mut |id| {
            out.insert(id);
        });
    }
    out
}
