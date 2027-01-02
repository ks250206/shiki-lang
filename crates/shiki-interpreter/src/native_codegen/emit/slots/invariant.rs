//! Keep the buffers of read-only arrays in registers while a loop does
//! anything else (Issue #1264).
//!
//! [`general`] refuses a loop that carries a String, calls, or edits a map: its
//! copy has no Slots, so nothing there may own a value. Often such a loop also
//! scans an array that it never changes, e.g. the characters of a template. The
//! copy made here gives up everything else for that one case. It consists of
//! the same code as the original loop, with every retain, release, handler,
//! check and poll in its place. Only a read of such an array takes the data
//! pointer, the length and the lane width from the guards in front of the copy.
//!
//! This is sound because of what the analysis asks of each array:
//!
//! * It is a value from outside the loop, or a field of a record from outside.
//!   One SSA value is one immutable array, so its elements never change.
//! * It is an input of *every* block of the loop. Its reference (or that of the
//!   record) therefore stays in its own Slot until an edge leaves the loop for a
//!   place that no longer needs it. The plan neither moves nor drops it before.
//!   A borrowed one has a parent for which the same holds (ADR 0444), or the
//!   caller pins it for the whole activation.
//! * The runtime writes, widens, reallocates or frees a buffer in place only if
//!   the writer owns the one reference to it. Here the writer would be a second
//!   one. So no call, however opaque, changes what the guards have read.
//! * No instruction of the loop updates or extends it, not even a copy of it.
//!   This is no condition for the above. It keeps every array that a loop
//!   mutates out of here, whoever owns it.
//!
//! The copy and the original agree about all Slots and registers at the start
//! of every block. So the copy may leave for any original block, a handler too,
//! and it may lack any block. A block stays out if its code can exist only once
//! or if another copy has it. An iteration that leaves this way ends in the
//! original loop.
//!
//! Only the latches of the original lead to the guards. A loop that skips blanks
//! or parses one factor often ends before its second iteration, and then the
//! guards would cost more than the reads they save.
//!
//! [`hoist`] takes no loop that has a copy already. So where it could have left
//! out the depth checks, the guards here ask for the same room, and this copy
//! has no checks either (#1262).
//!
//! An inner loop may read none of the arrays. Then it does not pay for their
//! registers: each read takes the pointer and the length from the Slot, where
//! the original finds them too. The guards still save it the layout checks.
use super::*;
use crate::ir::opt::{
    bounds,
    refusal::{self, Pass, Reason},
};
use version::Lane;

// Arms with calls have many small blocks. The budgets limit their size.
const MAX_BLOCKS: usize = 96;
const MAX_LOOP: usize = 128;
/// A loop that [`general`] could copy, if it were smaller or came earlier, would
/// not become cheaper here.
const LIMITS: [Reason; 7] = [
    "buffer-limit",
    "too-many-blocks",
    "too-many-operations",
    "copy-budget",
    "module-copy-budget",
    "copy-limit",
    "inner-loop-copied",
];
const MAX_BUFFERS: usize = 8;
/// An operation that is no register operation takes a call of the runtime and a
/// cleanup edge. It counts as so many.
const CALL: usize = 4;

/// Where the guards find an array.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Source {
    Value(ValueId),
    Field(ValueId, usize),
}

/// An array and the values that name it inside the loop.
pub(super) struct Array {
    source: Source,
    lane: Lane,
    names: BTreeSet<ValueId>,
}

pub(super) struct Context<'a> {
    pub general: &'a general::Context<'a>,
    /// Records in registers, which have no Slot of their own.
    pub virtual_records: &'a BTreeSet<ValueId>,
    /// Blocks which another copy has or whose code can exist only once.
    pub apart: &'a dyn Fn(usize) -> bool,
    /// Whether a block could be in a copy of [`hoist::analyze`].
    pub pure: &'a dyn Fn(usize) -> bool,
    /// What a copy of these blocks without depth checks asks for.
    pub need: &'a dyn Fn(&BTreeSet<usize>) -> Option<hoist::Need>,
}

/// What a loop reads, by the access.
type Reads = BTreeMap<ValueId, (ValueId, Source, Lane)>;

struct Found {
    body: BTreeSet<usize>,
    reads: Reads,
    partial: bool,
}

/// Find copies for the loops that `general` has `refused`. The budgets are
/// those of [`general::analyze`], after all copies with more to gain. Every
/// such copy also takes its price out of `module`.
pub(super) fn analyze(
    x: &Context<'_>,
    b: &mut FunctionBuilder<'_>,
    budget: &mut usize,
    module: &mut usize,
    mut copies: usize,
    mut refused: BTreeMap<usize, Reason>,
) -> BTreeMap<usize, hoist::Copy> {
    let (g, f) = (x.general, x.general.f);
    let mut found = BTreeMap::new();
    if refused.is_empty() {
        return found;
    }
    let reachable: BTreeSet<_> = g.order.iter().copied().collect();
    let mut preds = bounds::predecessors(f);
    for from in &mut preds {
        from.retain(|b| reachable.contains(b));
    }
    let mut loops = general::natural_loops(&preds, g.polled, MAX_LOOP, |_, _| ());
    loops.sort_by_key(|(header, body)| (std::cmp::Reverse(body.len()), *header));
    let mut covered = BTreeSet::new();
    for (header, natural) in &loops {
        let header = *header;
        if refused.get(&header).is_none_or(|r| LIMITS.contains(r))
            || natural.iter().any(|b| covered.contains(b))
            || reads(x, natural).is_empty()
        {
            continue;
        }
        // An inner loop may read arrays that only it leaves alone, or come back
        // to its own guards earlier. Then it gets a copy of its own.
        let own = reads(x, natural);
        let mut left = BTreeSet::new();
        for (h, inner) in &loops {
            if *h != header
                && natural.contains(h)
                && let Some(alone) = select(x, &preds, *h, inner, &BTreeSet::new())
                && (alone.partial || alone.reads.keys().any(|i| !own.contains_key(i)))
            {
                left.extend(inner.iter().copied());
            }
        }
        let Some(Found { body, reads, .. }) = select(x, &preds, header, natural, &left) else {
            continue;
        };
        // An inner loop that reads none of the arrays needs the registers more.
        let idle = |inner: &BTreeSet<usize>| {
            let mut ops = inner.iter().flat_map(|&b| &f.blocks[b].instructions);
            !ops.any(|i| reads.contains_key(&i.result.id))
        };
        let inside = |h: &usize| *h != header && body.contains(h);
        let reload = loops.iter().any(|(h, b)| inside(h) && idle(b));
        let mut arrays = Vec::<Array>::new();
        for (name, source, lane) in reads.into_values() {
            match arrays.iter_mut().find(|a| a.source == source) {
                Some(a) => {
                    a.names.insert(name);
                }
                None => arrays.push(Array {
                    source,
                    lane,
                    names: BTreeSet::from([name]),
                }),
            }
        }
        let boxed = body.iter().flat_map(|&b| &f.blocks[b].instructions);
        let boxed = boxed.filter(|i| !g.regs.contains_key(&i.result.id)).count();
        let cost = version::cost(f, body.iter().copied(), 0, 0, arrays.len())
            + (CALL - 1) * boxed
            + body.len();
        let reason = if arrays.len() > MAX_BUFFERS {
            "buffer-limit"
        } else if copies == version::MAX_COPIES {
            "copy-limit"
        } else if body.len() > MAX_BLOCKS {
            "too-many-blocks"
        } else if cost > *budget {
            "copy-budget"
        } else if cost > *module {
            "module-copy-budget"
        } else {
            *budget -= cost;
            *module -= cost;
            copies += 1;
            // A loop inside has no copy of its own, and needs none.
            refused.retain(|h, _| !body.contains(h));
            refusal::accept(Pass::GeneralLoop);
            covered.extend(body.iter().copied());
            let chunks = chunks::plain(f, b, g.polled, g.integers, |b| !body.contains(&b));
            let pure = natural.iter().all(|&b| (x.pure)(b));
            let need = pure.then(|| (x.need)(&body)).flatten();
            found.insert(
                header,
                hoist::Copy {
                    header,
                    entry: b.create_block(),
                    blocks: body.into_iter().map(|i| (i, b.create_block())).collect(),
                    chunks,
                    need,
                    arrays,
                    reload,
                    late: natural.clone(),
                },
            );
            continue;
        };
        refused.insert(header, reason);
    }
    for (header, reason) in refused {
        version::refuse(f, Pass::GeneralLoop, header, reason);
    }
    found
}

/// The blocks of the copy without those that are `left` to another one, and
/// what it reads. As in [`general`], the copy has to lead around the loop.
fn select(
    x: &Context<'_>,
    preds: &[Vec<usize>],
    header: usize,
    natural: &BTreeSet<usize>,
    left: &BTreeSet<usize>,
) -> Option<Found> {
    let here = natural.iter().copied();
    let body: BTreeSet<_> = here
        .filter(|b| !left.contains(b) && !(x.apart)(*b))
        .collect();
    let blocks = &x.general.f.blocks;
    let body = general::around(&body, header, blocks, preds)?;
    let mut reads = reads(x, natural);
    let inside = |id: &ValueId| {
        let mut ops = body.iter().flat_map(|&b| &blocks[b].instructions);
        ops.any(|i| i.result.id == *id && matches!(i.op, Op::Index(..)))
    };
    reads.retain(|id, _| inside(id));
    (!reads.is_empty()).then_some(Found {
        partial: body.len() < natural.len(),
        body,
        reads,
    })
}

/// The reads of scalars from arrays which the loop leaves alone.
fn reads(x: &Context<'_>, natural: &BTreeSet<usize>) -> Reads {
    let g = x.general;
    let insts = || natural.iter().flat_map(|&b| &g.f.blocks[b].instructions);
    let mut locals: BTreeMap<ValueId, Option<&Op>> =
        insts().map(|i| (i.result.id, Some(&i.op))).collect();
    let params = natural.iter().flat_map(|&b| &g.f.blocks[b].params);
    locals.extend(params.map(|d| (d.id, None)));
    // Both a value from outside and its reference last as long as the loop.
    let lasting = |v: ValueId| {
        let mut inputs = natural.iter().map(|&b| &g.plan.blocks[b].inputs);
        !locals.contains_key(&v) && inputs.all(|held| held.contains(&v))
    };
    let source = |v: ValueId| {
        let v = g.facts.resolve(v);
        match locals.get(&v) {
            None => lasting(v).then_some(Source::Value(v)),
            Some(&Some(&Op::Field(r, k))) => {
                let r = g.facts.resolve(r);
                let boxed = g.plan.values[&r] == Repr::BoxedAdt || x.virtual_records.contains(&r);
                (boxed && lasting(r)).then_some(Source::Field(r, k.0))
            }
            _ => None,
        }
    };
    let mut written = Vec::new();
    for i in insts() {
        let args = match &i.op {
            Op::Update { source, .. } | Op::Push(source, _) => &[*source][..],
            _ => continue,
        };
        written.extend(args.iter().filter_map(|&v| source(v)));
    }
    let mut out = Reads::new();
    for i in insts() {
        let Op::Index(a, k) = i.op else { continue };
        let id = i.result.id;
        if !matches!(g.plan.values[&a], Repr::Array | Repr::Slice)
            || !scalar::inlined(i, g.plan, g.regs)
            || !g.regs.contains_key(&k)
        {
            continue;
        }
        let lane = match g.plan.values[&id] {
            Repr::EnumTag => Some(Lane::Tag),
            _ => version::lane(g.p, &i.result.ty),
        };
        let lane = lane.filter(|lane| !matches!(lane, Lane::Row(_)));
        if let (Some(lane), Some(source)) = (lane, source(a))
            && !written.contains(&source)
        {
            out.insert(id, (a, source, lane));
        }
    }
    out
}

impl<M: Module> Slots<'_, '_, M> {
    /// Emit the guards of a copy into its entry block. They only read, and they
    /// refuse what [`Slots::promote`] refuses for an array without writes.
    pub(super) fn pin_arrays(&mut self, c: &hoist::Copy, original: Block) -> version::Promotion {
        let mut promotion = version::Promotion {
            reload: c.reload,
            ..Default::default()
        };
        for a in &c.arrays {
            let [owner, data, len] = match a.source {
                Source::Value(v) => self.array_lanes(v),
                Source::Field(r, k) => self.array_field(r, k),
            };
            let buffer = version::Buffer {
                lane: a.lane,
                owner,
                data,
                len,
            };
            // The loop may start with an empty array, which has no Header.
            self.require(owner, original);
            let ok = self.whole_buffer(buffer);
            self.require(ok, original);
            promotion
                .buffers
                .extend(a.names.iter().map(|&name| (name, buffer)));
        }
        promotion
    }
}
