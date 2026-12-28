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
use super::*;
use crate::ir::{opt::bounds, seq};
use version::Lane;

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
}

/// `budget` is what the `counted` copies have left, and `taken` holds the
/// blocks of the loops which are already specialized.
pub(super) fn analyze(
    x: &Context<'_>,
    b: &mut FunctionBuilder<'_>,
    mut budget: usize,
    counted: usize,
    taken: impl Fn(usize) -> bool,
) -> BTreeMap<usize, Region> {
    let mut found = BTreeMap::new();
    let indexed = |i: &Instruction| matches!(i.op, Op::Index(..) | Op::Update { .. });
    if !x
        .f
        .blocks
        .iter()
        .any(|b| b.instructions.iter().any(indexed))
    {
        return found;
    }
    // Core may keep blocks that no path reaches, with edges into a loop. They
    // never run, and the walk in `candidate` does not visit them.
    let reachable: BTreeSet<_> = x.order.iter().copied().collect();
    let mut preds = bounds::predecessors(x.f);
    for from in &mut preds {
        from.retain(|b| reachable.contains(b));
    }
    let mut latches = BTreeMap::<_, Vec<_>>::new();
    for &(from, to) in x.polled {
        latches.entry(to).or_default().push(from);
    }
    let mut loops: Vec<_> = latches
        .into_iter()
        .filter_map(|(header, from)| Some((header, natural_loop(&preds, header, from)?)))
        .collect();
    // Prefer the outermost loop: its guard runs least often. Two natural
    // loops are nested or disjoint, so an accepted one covers all inside.
    loops.sort_by_key(|(header, body)| (std::cmp::Reverse(body.len()), *header));
    let mut covered = BTreeSet::new();
    for (header, body) in loops {
        if counted + found.len() == version::MAX_COPIES {
            break;
        }
        let ops = version::cost(x.f, body.iter().copied(), 0, 0, 0);
        if ops > budget.min(MAX_OPS) || body.iter().any(|&b| taken(b) || covered.contains(&b)) {
            continue;
        }
        let Some(arrays) = candidate(x, header, &body) else {
            continue;
        };
        // The entry compares the owner of each written array with the others.
        let (all, written) = (arrays.lanes.len(), arrays.writes.len());
        let read = all - written;
        let distinct = all * all.saturating_sub(1) / 2 - read * read.saturating_sub(1) / 2;
        let cost = version::cost(x.f, body.iter().copied(), 0, distinct, all);
        if cost > budget {
            continue;
        }
        // A read-only copy repeats all checks of the original.
        let guarded = if arrays.writes.is_empty() {
            BTreeSet::new()
        } else {
            dominated(x, header, &body, &arrays.names)
        };
        budget -= cost;
        covered.extend(body.iter().copied());
        found.insert(
            header,
            Region {
                header,
                entry: b.create_block(),
                blocks: body.into_iter().map(|i| (i, b.create_block())).collect(),
                lanes: arrays.lanes,
                writes: arrays.writes,
                guarded,
                names: arrays.names,
                displaced: arrays.displaced,
            },
        );
    }
    found
}

/// The blocks which reach a latch without passing the header. `preds` lists
/// reachable blocks only. The header must be their only entry, over ordinary
/// and exceptional edges alike. It then dominates all of them.
fn natural_loop(
    preds: &[Vec<usize>],
    header: usize,
    mut work: Vec<usize>,
) -> Option<BTreeSet<usize>> {
    let mut body = BTreeSet::from([header]);
    while let Some(b) = work.pop() {
        if body.insert(b) {
            if body.len() > MAX_BLOCKS {
                return None;
            }
            work.extend(&preds[b]);
        }
    }
    let inside = |b: &usize| *b == header || preds[*b].iter().all(|p| body.contains(p));
    (!body.contains(&0) && body.iter().all(inside)).then_some(body)
}

/// The name of each root at one point of the loop.
type Names = BTreeMap<ValueId, ValueId>;

/// The fields of [`Region`] with the same names.
struct Arrays {
    lanes: BTreeMap<ValueId, Lane>,
    writes: BTreeSet<ValueId>,
    names: Names,
    displaced: BTreeMap<usize, Vec<(ValueId, ValueId)>>,
}

fn candidate(x: &Context<'_>, header: usize, body: &BTreeSet<usize>) -> Option<Arrays> {
    let (f, plan) = (x.f, x.plan);
    let array = |v: ValueId| matches!(plan.values[&v], Repr::Array | Repr::Slice);
    let mut names = Names::new();
    let mut start = Names::new();
    for d in &f.blocks[header].params {
        if !x.regs.contains_key(&d.id) {
            if !array(d.id) || !plan.rc_elision {
                return None;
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
        let mut state = states.get(&bi)?.clone();
        if block.unwind.is_some()
            || f.inline_path(bi) != path
            || !bp.tokens.is_empty()
            || bp
                .exits
                .iter()
                .any(|e| !e.acquire.is_empty() || !e.abandon.is_empty())
            || block
                .params
                .iter()
                .any(|d| !x.regs.contains_key(&d.id) && !state.values().any(|&v| v == d.id))
        {
            return None;
        }
        for (at, (i, step)) in block.instructions.iter().zip(&bp.steps).enumerate() {
            // Nothing may be released, detached or built in place here.
            if step.acquire.is_some()
                || step.consume.is_some()
                || step.last_projection
                || !step.last_borrows.is_empty()
                || x.early
                    .get(bi)
                    .is_some_and(|e| e[at].record || !e[at].arrays.is_empty())
            {
                return None;
            }
            if let Op::Update {
                source,
                index,
                value,
            } = i.op
            {
                // The one current name of a root moves on to the result. An
                // array from outside the loop cannot be consumed in it.
                let (&root, _) = state.iter().find(|&(_, &name)| name == source)?;
                let IrTy::Array(item) = &i.result.ty else {
                    return None;
                };
                let lane = version::lane(x.p, item)?;
                if step.args.first() != Some(&Action::Move(source))
                    || !x.regs.contains_key(&index)
                    || !x.regs.contains_key(&value)
                    || matches!(lane, Lane::Row(_))
                {
                    return None;
                }
                lanes.insert(root, lane);
                writes.insert(root);
                names.insert(i.result.id, root);
                state.insert(root, i.result.id);
                continue;
            }
            if !scalar::inlined(i, plan, x.regs) {
                return None;
            }
            let root = |v: ValueId| {
                let named = state.iter().find(|&(_, &name)| name == v);
                named
                    .map(|(&root, _)| root)
                    .or_else(|| (!locals.contains(&v)).then_some(v))
            };
            match i.op {
                Op::Index(a, _) => {
                    let lane = version::lane(x.p, &i.result.ty)?;
                    if matches!(lane, Lane::Row(_)) {
                        return None;
                    }
                    let root = root(a)?;
                    names.insert(a, root);
                    lanes.insert(root, lane);
                }
                Op::Length(a) => {
                    names.insert(a, root(a)?);
                }
                _ if seq::operands(&i.op).iter().all(|v| x.regs.contains_key(v)) => {}
                _ => return None,
            }
        }
        let edges = match &block.terminator.as_ref()?.kind {
            Exit::Jump(e) => vec![e],
            Exit::Branch { then_, else_, .. } => vec![then_, else_],
            _ => return None,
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
                continue;
            }
            let mut next = state.clone();
            let mut moved = BTreeSet::new();
            for (&v, d) in e.args.iter().zip(&f.blocks[target].params) {
                if x.regs.contains_key(&d.id) {
                    continue;
                }
                // A second reference, or an array from outside, would make
                // the name of the owner ambiguous.
                let (&root, _) = state.iter().find(|&(_, &name)| name == v)?;
                if !transfer.args.contains(&Action::Move(v)) || !moved.insert(root) {
                    return None;
                }
                names.insert(d.id, root);
                next.insert(root, d.id);
            }
            // The copy skips the releases of an inner edge. There must be
            // none, apart from stale names in the identity layout.
            let stale = |v: &ValueId| {
                let current = names.get(v).and_then(|root| next.get(root));
                current.is_some_and(|name| name != v)
            };
            if !x.map.dead(plan, f, bi, e.target, false).iter().all(stale) {
                return None;
            }
            // The header also proves here that every latch returns each
            // array under its original root.
            if states.entry(target).or_insert_with(|| next.clone()) != &next {
                return None;
            }
        }
    }
    let inputs = &plan.blocks[header].inputs;
    // Every copied block needs a state for its exits.
    if displaced.len() != body.len()
        || lanes.is_empty()
        || lanes.len() > MAX_BUFFERS
        || lanes.keys().any(|v| !inputs.contains(v))
    {
        return None;
    }
    Some(Arrays {
        lanes,
        writes,
        names,
        displaced,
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
