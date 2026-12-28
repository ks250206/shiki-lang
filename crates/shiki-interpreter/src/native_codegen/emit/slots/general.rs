//! Promote the dense array buffers of a general natural loop (Issue #898).
//!
//! [`version`] covers counted loops, where the header proves the index. A scan
//! such as `while a[i] < pivot { i += 1 }` has no such proof. Its array still
//! keeps one buffer, one length and one lane width for as long as nothing in
//! the loop can write, replace or publish it. So one guard in front of the
//! header selects a copy of the loop which holds the data pointer and the
//! length in registers. That copy keeps every bounds check, every overflow
//! check and every poll. Nothing is assumed about the element that ends a scan.
//!
//! The facts live in the [`version::Promotion`] of the copy. They never enter
//! [`Proofs`], and a failed guard continues in the original loop.
use super::*;
use crate::ir::{opt::bounds, seq};
use version::Lane;

// Every accepted block is emitted twice. The instruction budget and the
// number of copies are shared with the counted loops (ADR 0445).
const MAX_BLOCKS: usize = 24;
const MAX_OPS: usize = 96;
const MAX_BUFFERS: usize = 4;

pub(super) struct Region {
    pub header: usize,
    /// Every edge from outside the loop arrives here. It holds the guards.
    pub entry: Block,
    pub blocks: BTreeMap<usize, Block>,
    /// The arrays which the loop reads, by root. A root is a header parameter
    /// or a value from outside the loop.
    pub lanes: BTreeMap<ValueId, Lane>,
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

/// `taken` holds the blocks of the loops which are already specialized.
pub(super) fn analyze(
    x: &Context<'_>,
    b: &mut FunctionBuilder<'_>,
    counted: &BTreeMap<usize, version::Loop>,
    taken: impl Fn(usize) -> bool,
) -> BTreeMap<usize, Region> {
    let mut found = BTreeMap::new();
    let indexed = |i: &Instruction| matches!(i.op, Op::Index(..));
    if !x
        .f
        .blocks
        .iter()
        .any(|b| b.instructions.iter().any(indexed))
    {
        return found;
    }
    let cost = |blocks: &mut dyn Iterator<Item = &usize>| {
        blocks
            .map(|&b| x.f.blocks[b].instructions.len())
            .sum::<usize>()
    };
    let used = counted
        .values()
        .map(|l| cost(&mut l.blocks.keys()))
        .sum::<usize>();
    let mut budget = version::FUNCTION_BUDGET.saturating_sub(used);
    let preds = bounds::predecessors(x.f);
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
        if counted.len() + found.len() == version::MAX_COPIES {
            break;
        }
        let ops = cost(&mut body.iter());
        if ops > budget.min(MAX_OPS) || body.iter().any(|&b| taken(b) || covered.contains(&b)) {
            continue;
        }
        let Some((lanes, names, displaced)) = candidate(x, header, &body) else {
            continue;
        };
        budget -= ops;
        covered.extend(body.iter().copied());
        found.insert(
            header,
            Region {
                header,
                entry: b.create_block(),
                blocks: body.into_iter().map(|i| (i, b.create_block())).collect(),
                lanes,
                names,
                displaced,
            },
        );
    }
    found
}

/// The blocks which reach a latch without passing the header. The header must
/// be their only entry, over ordinary and exceptional edges alike. It then
/// dominates all of them.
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
type Arrays = (
    BTreeMap<ValueId, Lane>,
    Names,
    BTreeMap<usize, Vec<(ValueId, ValueId)>>,
);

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
    let mut displaced = BTreeMap::new();
    let mut states = BTreeMap::from([(header, start)]);
    let path = f.inline_path(header);
    // A definition precedes its uses in reverse postorder. The edges which
    // close a cycle are compared with a state that is already known.
    for &bi in x.order.iter().filter(|b| body.contains(b)) {
        let block = &f.blocks[bi];
        let bp = &plan.blocks[bi];
        let state = states.get(&bi)?.clone();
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
                || !scalar::inlined(i, plan, x.regs)
            {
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
    if lanes.is_empty() || lanes.len() > MAX_BUFFERS || lanes.keys().any(|v| !inputs.contains(v)) {
        return None;
    }
    Some((lanes, names, displaced))
}
