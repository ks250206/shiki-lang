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
//!
//! Often just one arm of a loop does more than that, e.g. it pushes onto a
//! stack. Such a block stays out of the copy together with every block that
//! needs it (see [`select`]). An edge from the copy to it is an exit like any
//! other: the original block finds each array in its own Slot. The iteration
//! ends in the original loop, whose latch tries the guards again (#1255).
//!
//! A frameless function has no Slots. Its copy moves the registers of an array
//! along each edge like the original loop, so cleanup, exits and traps need no
//! code of their own, and only the facts about the buffers are new. For the same
//! reason it may also read other references, such as an element with a payload.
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
const MAX_BLOCKS: usize = 48;
const MAX_OPS: usize = 192;
const MAX_BUFFERS: usize = 8;
/// A natural loop may have this many blocks, with those which stay out.
const MAX_LOOP: usize = 128;
/// A copy beyond these sizes is large. It also pays for its blocks, and takes
/// the whole price out of [`MODULE_BUDGET`] as well.
const LARGE_BLOCKS: usize = 24;
const LARGE_OPS: usize = 96;
const LARGE_BUFFERS: usize = 4;
/// For all large copies of a module, in the order of its functions.
pub const MODULE_BUDGET: usize = 4096;

pub(super) struct Region {
    pub header: usize,
    /// Every edge from outside the loop arrives here. It holds the guards.
    pub entry: Block,
    pub blocks: BTreeMap<usize, Block>,
    /// The blocks of the loop that stay out. The copy leaves for them, so every
    /// original latch tries the guards again.
    pub partial: bool,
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
    /// Arrays which the loop reads through a field of a record from outside.
    pub views: BTreeMap<ValueId, (ValueId, usize)>,
    pub need: Option<hoist::Need>,
    /// Conditions behind which an access or a checked result needs no check.
    pub guards: Vec<reach::Guard>,
    pub safe: BTreeSet<ValueId>,
    /// The innermost counted loops of the copy, by header.
    pub chunks: BTreeMap<usize, chunks::Chunk>,
}

impl Region {
    /// Whether the edge from the original block `from` to the header leads to
    /// the guards. All but the latches do. An iteration of the original loop
    /// changes the answer if it gave a shared array its own buffer, or if only
    /// a block that stays out brought it there.
    pub fn retried(&self, from: usize) -> bool {
        !self.blocks.contains_key(&from) || !self.writes.is_empty() || self.partial
    }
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
    /// The values of a frameless function whose reference somebody else holds.
    /// None in a function with Slots.
    pub pins: Option<&'a BTreeSet<ValueId>>,
    pub integers: &'a BTreeMap<ValueId, i64>,
    pub proofs: &'a Proofs,
    pub facts: &'a reach::Facts<'a>,
}

/// `budget` is what the `counted` copies have left, `module` what the large
/// copies of earlier functions have left, and `taken` holds the blocks of the
/// loops which are already specialized. The second result tells why each other
/// loop has no copy.
pub(super) fn analyze(
    x: &Context<'_>,
    b: &mut FunctionBuilder<'_>,
    budget: &mut usize,
    module: &mut usize,
    counted: usize,
    taken: impl Fn(usize) -> bool,
    need: impl Fn(&BTreeSet<usize>) -> Option<hoist::Need>,
) -> (BTreeMap<usize, Region>, BTreeMap<usize, Reason>) {
    let mut found = BTreeMap::new();
    let refused = std::cell::RefCell::new(BTreeMap::new());
    let indexed = |i: &Instruction| matches!(i.op, Op::Index(..) | Op::Update { .. });
    if !x
        .f
        .blocks
        .iter()
        .any(|b| b.instructions.iter().any(indexed))
    {
        version::refuse_all(x.f, Pass::GeneralLoop, "no-array-access", &taken);
        return Default::default();
    }
    // Core may keep blocks that no path reaches, with edges into a loop. They
    // never run, and the walk in `candidate` does not visit them.
    let reachable: BTreeSet<_> = x.order.iter().copied().collect();
    let mut preds = bounds::predecessors(x.f);
    for from in &mut preds {
        from.retain(|b| reachable.contains(b));
    }
    let refuse = |header, reason| {
        refused.borrow_mut().insert(header, reason);
    };
    let mut loops = natural_loops(&preds, x.polled, MAX_LOOP, refuse);
    // Prefer the outermost loop: its guard runs least often. Two natural
    // loops are nested or disjoint, so an accepted one covers all inside.
    loops.sort_by_key(|(header, body)| (std::cmp::Reverse(body.len()), *header));
    let mut covered = BTreeSet::new();
    for (header, natural) in &loops {
        let header = *header;
        // A copy of an outer loop also covers the inner one.
        if taken(header) || covered.contains(&header) {
            continue;
        }
        if natural.iter().any(|&b| taken(b) || covered.contains(&b)) {
            refuse(header, "inner-loop-copied");
            continue;
        }
        if counted + found.len() == version::MAX_COPIES {
            refuse(header, "copy-limit");
            continue;
        }
        let (body, arrays) = match select(x, &preds, header, natural) {
            Ok(selected) => selected,
            Err(reason) => {
                refuse(header, reason);
                continue;
            }
        };
        let partial = body.len() < natural.len();
        // An inner loop that stays out could have a copy of its own, which
        // saves more.
        let closes = |h: usize| {
            let inside = |&(from, to): &(usize, usize)| to == h && body.contains(&from);
            x.polled.iter().any(inside)
        };
        let out: Vec<_> = loops
            .iter()
            .filter(|(h, _)| natural.contains(h) && !closes(*h))
            .map(|(h, inner)| (*h, select(x, &preds, *h, inner).err()))
            .collect();
        if out.iter().any(|(_, reason)| reason.is_none()) {
            refuse(header, "inner-loop-left-out");
            continue;
        }
        let ops = version::cost(x.f, body.iter().copied(), 0, 0, 0);
        if body.len() > MAX_BLOCKS || ops > MAX_OPS.min(*budget) {
            refuse(
                header,
                if body.len() > MAX_BLOCKS {
                    "too-many-blocks"
                } else if ops > MAX_OPS {
                    "too-many-operations"
                } else {
                    "copy-budget"
                },
            );
            continue;
        }
        // The entry compares the owner of each written array with the others.
        let (all, written) = (arrays.lanes.len(), arrays.writes.len());
        let read = all - written;
        let distinct = all * all.saturating_sub(1) / 2 - read * read.saturating_sub(1) / 2;
        let fields = arrays.rows.values().map(|r| r.count).sum();
        let (proven, guards, safe) = reached(x, header, &body, &arrays);
        let conditions = distinct + guards.len();
        let mut cost = version::cost(x.f, body.iter().copied(), fields, conditions, all);
        let large = body.len() > LARGE_BLOCKS || ops > LARGE_OPS || all > LARGE_BUFFERS;
        if large {
            cost += body.len();
        }
        if cost > *budget {
            refuse(header, "copy-budget");
            continue;
        }
        if large {
            if cost > *module {
                refuse(header, "module-copy-budget");
                continue;
            }
            *module -= cost;
        }
        refusal::accept(Pass::GeneralLoop);
        for (inner, reason) in out {
            refuse(inner, reason.unwrap());
        }
        // A read-only copy repeats all checks of the original.
        let mut guarded = if arrays.writes.is_empty() {
            BTreeSet::new()
        } else {
            dominated(x, header, &body, &arrays.names)
        };
        guarded.extend(proven);
        *budget -= cost;
        covered.extend(natural.iter().copied());
        found.insert(
            header,
            Region {
                header,
                entry: b.create_block(),
                // A block that stays out may rely on a check of the copy.
                need: need(natural),
                partial,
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
                views: arrays.views,
            },
        );
    }
    (found, refused.into_inner())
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

/// Why a loop has no copy, or why some of its blocks cannot be part of one.
enum Stop {
    Loop(Reason),
    Blocks(BTreeMap<usize, Reason>),
}

impl From<Reason> for Stop {
    fn from(reason: Reason) -> Self {
        Self::Loop(reason)
    }
}

/// The blocks that the copy of a natural loop consists of, and what it does
/// with its arrays. A block which cannot run there stays out. What remains has
/// to lead from the header back to it. Each round looks at the remaining blocks
/// alone, because no fact about a block that stays out holds in the copy.
fn select(
    x: &Context<'_>,
    preds: &[Vec<usize>],
    header: usize,
    natural: &BTreeSet<usize>,
) -> Result<(BTreeSet<usize>, Arrays), Reason> {
    let mut body = natural.clone();
    let mut earlier = None;
    loop {
        let blocks = match candidate(x, preds, header, &body) {
            Ok(arrays) => return Ok((body, arrays)),
            Err(Stop::Loop(reason)) => return Err(earlier.unwrap_or(reason)),
            Err(Stop::Blocks(blocks)) => blocks,
        };
        // The first one in the order of execution explains a refusal.
        let first = x.order.iter().find_map(|b| blocks.get(b));
        let reason = *first.expect("a block of the loop");
        earlier = Some(reason);
        body.retain(|b| !blocks.contains_key(b));
        if !body.contains(&header) {
            return Err(reason);
        }
        body = around(&body, header, &x.f.blocks, preds).ok_or(reason)?;
    }
}

/// The blocks of `body` on a way from the header of a loop back to it.
pub(super) fn around(
    body: &BTreeSet<usize>,
    header: usize,
    blocks: &[ir::core::BasicBlock],
    preds: &[Vec<usize>],
) -> Option<BTreeSet<usize>> {
    let next = |b: usize| crate::ir::successors(&blocks[b]).into_iter();
    let entered = within(body, [header], |b| next(b).map(|t| t.0).collect());
    let latches = preds[header].iter().copied();
    let latches: Vec<_> = latches.filter(|b| entered.contains(b)).collect();
    (!latches.is_empty()).then(|| {
        within(&entered, latches, |b| {
            let inner = b != header;
            preds[b].iter().copied().filter(|_| inner).collect()
        })
    })
}

/// The blocks of `body` on the paths from `start` along `next`.
fn within(
    body: &BTreeSet<usize>,
    start: impl IntoIterator<Item = usize>,
    next: impl Fn(usize) -> Vec<usize>,
) -> BTreeSet<usize> {
    let mut work: Vec<_> = start.into_iter().collect();
    let mut seen = BTreeSet::new();
    while let Some(b) = work.pop() {
        if body.contains(&b) && seen.insert(b) {
            work.extend(next(b));
        }
    }
    seen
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
            let root = arrays.names.get(&array);
            let root = root.filter(|root| arrays.lanes.contains_key(root));
            if !x.proofs.in_bounds.contains(&i.result.id)
                && root.is_some_and(|&root| scope.index(root, index, b))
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
    views: BTreeMap<ValueId, (ValueId, usize)>,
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

/// Whether two such records are equal if their words are. IEEE equality is not
/// like that, and a reference has contents.
fn comparable(row: &Row) -> bool {
    row.refs == 0
        && row.kinds[..row.count]
            .iter()
            .all(|k| matches!(k, 0 | 1 | 2 | 35))
}

/// The records which the loop reads from an array or builds, by value. They
/// may only be read, compared, or stored into an array of the loop: the copy has
/// no Slot from which an exit, a handler or a call could take them. A reference
/// inside may only go back into the same field of the same element (#1245).
/// The block of a record with another use stays out.
///
/// A record in registers is a snapshot. It keeps the values that its element had
/// when the loop read it, as the original reference does, because every later
/// write to a shared element goes to a new one.
fn virtual_rows(x: &Context<'_>, body: &BTreeSet<usize>) -> Result<Rows, Stop> {
    let scalar = |v: &ValueId| x.regs.contains_key(v);
    let mut out = Rows::default();
    let mut homes = BTreeMap::new();
    let blocks = x.order.iter().filter(|b| body.contains(b));
    let insts = blocks.flat_map(|&b| x.f.blocks[b].instructions.iter().map(move |i| (b, i)));
    for (b, i) in insts {
        let id = i.result.id;
        if scalar(&id) {
            continue;
        }
        homes.insert(id, b);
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
    let mut stop = BTreeMap::new();
    let mut escape = |used: &[ValueId]| {
        for v in used {
            let reason = match rows.get(v) {
                Some(row) if row.refs == 0 => "row-escapes",
                None if !children.contains_key(v) => continue,
                _ => "mixed-row-read",
            };
            stop.entry(homes[v]).or_insert(reason);
        }
    };
    for (bi, b) in x.f.blocks.iter().enumerate() {
        let inside = body.contains(&bi);
        for i in &b.instructions {
            let used = match &i.op {
                Op::Field(..)
                    if inside && (scalar(&i.result.id) || children.contains_key(&i.result.id)) =>
                {
                    continue;
                }
                Op::Record(_) if inside && rows.contains_key(&i.result.id) => continue,
                Op::Update { source, index, .. } if inside => vec![*source, *index],
                op if inside && compared(op, rows) => continue,
                op => seq::operands(op),
            };
            escape(&used);
        }
        escape(&seq::exit_uses(&b.terminator.as_ref().unwrap().kind));
    }
    if stop.is_empty() {
        Ok(out)
    } else {
        Err(Stop::Blocks(stop))
    }
}

/// A comparison of two records which are both in registers.
fn compared(op: &Op, rows: &BTreeMap<ValueId, Row>) -> bool {
    use ir::intrinsic::Intrinsic::ValueEq;
    matches!(op, Op::Intrinsic(ValueEq, args)
        if args.iter().all(|v| rows.get(v).is_some_and(comparable)))
}

/// Walk over the blocks of a copy. The state of a block is the current name of
/// every array that the loop carries.
struct Walk<'a> {
    x: &'a Context<'a>,
    body: &'a BTreeSet<usize>,
    /// Everything that the blocks of the copy define.
    locals: BTreeSet<ValueId>,
    rows: Rows,
    names: Names,
    lanes: BTreeMap<ValueId, Lane>,
    writes: BTreeSet<ValueId>,
    /// References which a frameless copy handles like the original loop. None
    /// belongs to an array that the copy writes: that one has no other owner.
    others: BTreeSet<ValueId>,
    /// Arrays in a field of a record which the loop leaves alone. With Slots,
    /// the guards find the buffer, and the field read does nothing in the copy.
    views: BTreeMap<ValueId, (ValueId, usize)>,
}

fn candidate(
    x: &Context<'_>,
    preds: &[Vec<usize>],
    header: usize,
    body: &BTreeSet<usize>,
) -> Result<Arrays, Stop> {
    let (f, plan) = (x.f, x.plan);
    let array = |v: ValueId| matches!(plan.values[&v], Repr::Array | Repr::Slice);
    let mut start = Names::new();
    for d in &f.blocks[header].params {
        if !x.regs.contains_key(&d.id) {
            if !array(d.id) || !plan.rc_elision {
                return Err("boxed-loop-state".into());
            }
            start.insert(d.id, d.id);
        }
    }
    let locals = body.iter().flat_map(|&b| {
        let b = &f.blocks[b];
        let results = b.instructions.iter().map(|i| &i.result);
        b.params.iter().chain(results).map(|d| d.id)
    });
    let mut walk = Walk {
        x,
        body,
        locals: locals.collect(),
        rows: virtual_rows(x, body)?,
        names: start.clone(),
        lanes: BTreeMap::new(),
        writes: BTreeSet::new(),
        others: BTreeSet::new(),
        views: BTreeMap::new(),
    };
    let mut stop = BTreeMap::new();
    let mut displaced = BTreeMap::new();
    let mut states = BTreeMap::from([(header, start)]);
    let path = f.inline_path(header);
    // A definition precedes its uses in reverse postorder. The edges which
    // close a cycle are compared with a state that is already known.
    for &bi in x.order.iter().filter(|b| body.contains(b)) {
        // Nothing is known behind a block that stays out.
        let Some(state) = states.get(&bi) else {
            continue;
        };
        let mut state = state.clone();
        let inlined = f.inline_path(bi).starts_with(path);
        let inside = inlined.then_some(()).ok_or("inlined-path");
        if let Err(reason) = inside.and_then(|()| walk.block(bi, &mut state)) {
            stop.insert(bi, reason);
            continue;
        }
        displaced.insert(
            bi,
            state
                .iter()
                .filter(|(root, name)| root != name)
                .map(|(&root, &name)| (root, name))
                .collect(),
        );
        let exit = &f.blocks[bi].terminator.as_ref().unwrap().kind;
        for ((e, selector), transfer) in map::edges(exit).into_iter().zip(&plan.blocks[bi].exits) {
            let target = e.target.0;
            if !body.contains(&target) {
                if let Err(reason) = walk.leave(bi, target, transfer) {
                    stop.insert(bi, reason);
                }
                continue;
            }
            // The header also proves here that every latch returns each
            // array under its original root.
            match walk.edge(bi, e, selector, transfer, &state) {
                Ok(next) => {
                    if states.entry(target).or_insert_with(|| next.clone()) != &next {
                        stop.insert(bi, "array-permutation");
                    }
                }
                // The edge belongs to an arm that only it enters.
                Err(reason) if target != header && preds[target].len() == 1 => {
                    stop.insert(target, reason);
                }
                Err(reason) => {
                    stop.insert(bi, reason);
                }
            }
        }
    }
    if !stop.is_empty() {
        return Err(Stop::Blocks(stop));
    }
    let Walk {
        rows,
        names,
        lanes,
        writes,
        views,
        ..
    } = walk;
    let inputs = &plan.blocks[header].inputs;
    // Every copied block needs a state for its exits.
    if displaced.len() != body.len() {
        return Err("irregular-control-flow".into());
    }
    if lanes.is_empty() {
        return Err("no-array-access".into());
    }
    if lanes.len() > MAX_BUFFERS {
        return Err("buffer-limit".into());
    }
    let owner = |v| views.get(v).map_or(v, |(record, _)| record);
    if lanes.keys().any(|v| !inputs.contains(owner(v))) {
        return Err("dead-owner".into());
    }
    if views.keys().any(|v| !lanes.contains_key(v)) {
        return Err("unread-array-field".into());
    }
    // A failed check puts the view into its Slot. An array that the original
    // loop has already moved out of there is still in it in the copy.
    let taken = |v: &ValueId| {
        let mut roots = names.values().filter(|root| !views.contains_key(root));
        roots.any(|&root| x.map.slot(root) == x.map.slot(*v))
    };
    if views.keys().any(taken) {
        return Err("shared-slot".into());
    }
    Ok(Arrays {
        lanes,
        writes,
        names,
        displaced,
        rows: rows.rows,
        children: rows.children,
        views,
    })
}

impl Walk<'_> {
    /// Whether `v` has an owner at run time. The records in registers and the
    /// references inside them have none.
    fn held(&self, v: &ValueId) -> bool {
        !self.rows.rows.contains_key(v) && !self.rows.children.contains_key(v)
    }

    /// Whether `v` has an owner that the copy must leave alone.
    fn kept(&self, v: &ValueId) -> bool {
        self.held(v) && !self.others.contains(v) && !self.views.contains_key(v)
    }

    /// A caller holds the reference of such a value in a frameless function.
    fn pinned(&self, v: ValueId) -> bool {
        self.x.pins.is_some_and(|pins| pins.contains(&v))
    }

    /// A record in registers has no storage to reuse, so tokens for it stay
    /// empty in the copy. An exit may abandon one but not take it.
    fn token(&self, t: &abi::Token) -> bool {
        self.rows.rows.contains_key(&t.slot)
    }

    fn carried(&self, t: &abi::Token) -> bool {
        version::carried(self.x.plan, self.body, t)
    }

    /// How the copy reads and writes the elements with this value.
    fn lane(&self, v: ValueId, ty: &IrTy) -> Option<Lane> {
        if self.x.plan.values[&v] == Repr::EnumTag {
            return Some(Lane::Tag);
        }
        version::lane(self.x.p, ty)
    }

    /// Follow the arrays through the instructions of a block.
    fn block(&mut self, bi: usize, state: &mut Names) -> Result<(), Reason> {
        let x = self.x;
        let block = &x.f.blocks[bi];
        let bp = &x.plan.blocks[bi];
        if block.unwind.is_some() {
            return Err("handler");
        }
        if !bp.tokens.iter().all(|t| self.token(t) || self.carried(t)) {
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
            let early = x.early.get(bi).map(|e| &e[at]);
            self.instruction(i, step, early, state)?;
        }
        match &block.terminator.as_ref().unwrap().kind {
            Exit::Jump(_) | Exit::Branch { .. } => Ok(()),
            Exit::Switch { value, .. } => {
                let tag = x.regs.contains_key(value) || self.others.contains(value);
                tag.then_some(()).ok_or("switch")
            }
            _ => Err("early-exit"),
        }
    }

    fn instruction(
        &mut self,
        i: &Instruction,
        step: &abi::Step,
        early: Option<&early::Early>,
        state: &mut Names,
    ) -> Result<(), Reason> {
        let (x, plan) = (self.x, self.x.plan);
        let id = i.result.id;
        // Nothing may be released, detached or built in place here. Only the
        // records in registers have no storage to do that with.
        let source = match i.op {
            Op::Field(source, _) => Some(source),
            _ => None,
        };
        let projected = source.is_none_or(|v| self.kept(&v));
        if step.acquire.is_some_and(|t| self.held(&t.slot))
            || step.consume.is_some_and(|v| self.held(&v))
            || (step.last_projection && projected)
            || step.last_borrows.iter().any(|v| self.kept(v))
            || early.is_some_and(|e| (e.record && projected) || !e.arrays.is_empty())
        {
            // Most often the operands of a call that stayed.
            return Err(match i.op {
                Op::Call { .. } => "non-leaf-call",
                _ => "ownership-change",
            });
        }
        let Rows { rows, elements, .. } = &self.rows;
        if let Op::Update {
            source,
            index,
            value,
        } = i.op
        {
            // The one current name of a root moves on to the result. An array
            // from outside the loop cannot be consumed in it.
            let (&root, _) = state
                .iter()
                .find(|&(_, &name)| name == source)
                .ok_or("array-from-outside")?;
            let IrTy::Array(item) = &i.result.ty else {
                return Err("element-type");
            };
            let lane = self.lane(value, item).ok_or("element-type")?;
            let stored = match lane {
                Lane::Row(_) => rows.contains_key(&value),
                _ => x.regs.contains_key(&value),
            };
            if step.args.first() != Some(&Action::Move(source)) || self.pinned(source) {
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
                    .is_some_and(|(a, k)| *k == index && self.names.get(a) == Some(&root))
            {
                return Err("mixed-row-write");
            }
            self.lanes.insert(root, lane);
            self.writes.insert(root);
            self.names.insert(id, root);
            state.insert(root, id);
            return Ok(());
        }
        // An inlined leaf call left only its depth check. That reads no
        // operand, and a failure leaves the loop like a failed poll.
        if matches!(i.op, Op::NativeCallCheck(_)) || compared(&i.op, rows) {
            return Ok(());
        }
        if let Some(name) = self.other(i, state) {
            self.names.extend(name);
            if !x.regs.contains_key(&id) {
                self.others.insert(id);
            }
            return Ok(());
        }
        if x.pins.is_none()
            && let Op::Field(record, k) = i.op
            && matches!(i.result.ty, IrTy::Array(_))
            && plan.values[&record] == Repr::BoxedAdt
            && !self.locals.contains(&record)
            && !step.take
        {
            self.views.insert(id, (record, k.0));
            self.names.insert(id, id);
            return Ok(());
        }
        if self.held(&id) && !scalar::inlined(i, plan, x.regs) {
            return Err(match i.op {
                Op::Index(..) => "boxed-element",
                _ => version::operation_reason(&i.op),
            });
        }
        let root = |v| self.root(v, state);
        match i.op {
            Op::Index(a, k) => {
                let lane = self.lane(id, &i.result.ty).ok_or("boxed-element")?;
                // A tuple with references has no registers.
                if matches!(lane, Lane::Row(_)) != rows.contains_key(&id)
                    || !x.regs.contains_key(&k)
                {
                    return Err("mixed-row-read");
                }
                let root = root(a).ok_or("loop-local-array")?;
                self.names.insert(a, root);
                self.lanes.insert(root, lane);
            }
            Op::Length(a) => {
                self.names.insert(a, root(a).ok_or("loop-local-array")?);
            }
            Op::Field(r, _) if rows.contains_key(&r) => {}
            Op::Record(_) if rows.contains_key(&id) => {}
            _ if seq::operands(&i.op).iter().all(|v| x.regs.contains_key(v)) => {}
            _ => return Err(version::operation_reason(&i.op)),
        }
        Ok(())
    }

    /// The array of the loop that `v` names. One from outside has one name.
    fn root(&self, v: ValueId, state: &Names) -> Option<ValueId> {
        let named = state.iter().find(|&(_, &name)| name == v);
        let known = self.views.contains_key(&v) || !self.locals.contains(&v);
        named.map(|(&root, _)| root).or(known.then_some(v))
    }

    /// Whether the instruction reads another reference, and the name that it
    /// uses for an array of the loop.
    fn other(&self, i: &Instruction, state: &Names) -> Option<Option<(ValueId, ValueId)>> {
        self.x.pins?;
        let id = i.result.id;
        let boxed = self.held(&id) && !self.x.regs.contains_key(&id);
        match i.op {
            Op::Field(r, _) | Op::Length(r) if self.others.contains(&r) => Some(None),
            // A field of a record that the loop leaves alone.
            Op::Field(r, _) if boxed && !self.locals.contains(&r) => Some(None),
            Op::Index(a, k) if self.x.regs.contains_key(&k) => {
                if self.others.contains(&a) {
                    return Some(None);
                }
                let root = self.root(a, state).filter(|_| boxed)?;
                Some(Some((a, root)))
            }
            _ => None,
        }
    }

    /// An edge out of the copy, maybe to a block of the loop that stays out.
    fn leave(&self, from: usize, target: usize, transfer: &abi::Transfer) -> Result<(), Reason> {
        // The original blocks behind the edge may belong to the loop as well,
        // and they look for these values in their own registers and Slots.
        let Rows { rows, children, .. } = &self.rows;
        let inputs = &self.x.plan.blocks[target].inputs;
        if inputs.iter().any(|v| rows.contains_key(v)) {
            return Err("row-escapes");
        }
        let absent = |v: &ValueId| children.contains_key(v) || self.views.contains_key(v);
        let exit = &self.x.f.blocks[from].terminator.as_ref().unwrap().kind;
        if inputs.iter().any(absent) || seq::exit_uses(exit).iter().any(absent) {
            return Err("mixed-row-read");
        }
        let tokens = &self.x.plan.blocks[from].tokens;
        let passing = |v: &ValueId| tokens.iter().any(|t| t.slot == *v && self.carried(t));
        let abandoned = |v: &ValueId| rows.contains_key(v) || passing(v);
        let arriving = &self.x.plan.blocks[target].tokens;
        let plain = transfer.acquire.is_empty()
            && transfer.abandon.iter().all(abandoned)
            && !arriving.iter().any(|t| self.token(t));
        plain.then_some(()).ok_or("ownership-change")
    }

    /// An edge inside the copy. Return the state at its end.
    fn edge(
        &mut self,
        from: usize,
        e: &ir::core::Edge,
        selector: Option<ValueId>,
        transfer: &abi::Transfer,
        state: &Names,
    ) -> Result<Names, Reason> {
        let (x, f) = (self.x, self.x.f);
        if !transfer.acquire.iter().all(|t| self.token(t))
            || !(transfer.abandon.iter()).all(|v| self.rows.rows.contains_key(v))
        {
            return Err("ownership-change");
        }
        let params = &f.blocks[e.target.0].params;
        let (payload, params) = params.split_at(params.len() - e.args.len());
        if !payload.is_empty()
            && !(selector.is_some_and(|v| self.others.contains(&v))
                && payload.iter().all(|d| x.regs.contains_key(&d.id)))
        {
            return Err("switch-payload");
        }
        let mut next = state.clone();
        let mut moved = BTreeSet::new();
        for (&v, d) in e.args.iter().zip(params) {
            if x.regs.contains_key(&d.id) {
                continue;
            }
            // A second reference, or an array from outside, would make the
            // name of the owner ambiguous.
            let (&root, _) = state
                .iter()
                .find(|&(_, &name)| name == v)
                .ok_or("array-from-outside")?;
            if !transfer.args.contains(&Action::Move(v))
                || !moved.insert(root)
                || self.pinned(v) != self.pinned(d.id)
            {
                return Err("shared-update");
            }
            self.names.insert(d.id, root);
            next.insert(root, d.id);
        }
        // The copy skips the releases of an inner edge. There must be none,
        // apart from stale names in the identity layout and from the records in
        // registers.
        let stale = |v: &ValueId| {
            let current = self.names.get(v).and_then(|root| next.get(root));
            current.is_some_and(|name| name != v) || !self.kept(v)
        };
        let kept = if x.pins.is_some() {
            // Here the registers of an array follow the plan, which may neither
            // take a further reference nor give up the last one.
            let owner = |v: &ValueId| self.kept(v) && !x.regs.contains_key(v);
            let retains = |a: &Action| matches!(a, Action::Retain(v) if owner(v));
            let releases = |a: &Action| matches!(a, Action::Release(v) if owner(v));
            !transfer.args.iter().any(retains) && !transfer.cleanup.iter().any(releases)
        } else {
            x.map
                .dead(x.plan, f, from, e.target, false)
                .iter()
                .all(stale)
        };
        kept.then_some(next).ok_or("ownership-change")
    }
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
                Op::Index(a, k) => names.get(&a).map(|&root| (k, root)),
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
                let payload = params.len() - e.args.len();
                let mut next = facts.clone();
                next.retain(|(v, _)| params.iter().all(|d| d.id != *v));
                for (arg, d) in e.args.iter().zip(&params[payload..]) {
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
