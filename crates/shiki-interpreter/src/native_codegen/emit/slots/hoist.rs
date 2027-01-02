//! Depth checks outside the code they protect (Issue #1241).
//!
//! An inlined leaf call keeps its `NativeCallCheck`. With a published limit
//! that has room for the call, the check does nothing (see [`frames`] and
//! [`Slots::entry_tests`]). It still costs a branch, and the values of a loop
//! have to survive the call on its cold side. Two rules take it away.
//!
//! * [`batches`]: between two checks of straight-line code there may be nothing
//!   that traps, calls or reads the context. Then nobody can tell whether the
//!   second check runs at its own place or right after the first. One test
//!   selects the cold path, which makes every check in the original order, each
//!   from its own call site. The first one to fail reports as before.
//! * [`Need`]: whether there is room only changes at a tail edge. So the guard
//!   in front of a loop copy can ask for it, and the copy has neither checks
//!   nor virtual frames to enter and leave. If there is no room, the
//!   original loop makes every check at its original place. A trap in the copy
//!   still enters the frames around it before its report.
//!
//! [`analyze`] finds the loops for a copy that exists for the second rule
//! alone. They need no array, so this also covers frameless functions.
use super::*;
use crate::ir::{core::Behavior, opt::bounds};

/// One check: the callee and the span of the call.
pub(super) type Check = (usize, Span);

/// The place of a check: its block and its index there.
type Site = (usize, usize);

/// Which checks make others on their behalf. This only depends on Core, so it
/// holds for every emission of a block.
#[derive(Default)]
pub(super) struct Batches {
    /// The checks that the first one of a batch makes, itself included.
    first: BTreeMap<Site, Vec<Check>>,
    covered: BTreeSet<Site>,
}

impl Batches {
    /// The checks to make at a site, or None if an earlier site makes its own.
    /// A site without a batch makes just `own`: a check is never lost.
    pub fn at<'a>(&'a self, site: Site, own: &'a Check) -> Option<&'a [Check]> {
        let batch = self.first.get(&site).map(Vec::as_slice);
        (!self.covered.contains(&site)).then(|| batch.unwrap_or(std::slice::from_ref(own)))
    }
}

/// Whether `i` can move behind a depth check that may fail. It must be an
/// operation on registers only, with no trap of its own.
fn total(
    i: &Instruction,
    regs: &BTreeMap<ValueId, scalar::Register>,
    integers: &BTreeMap<ValueId, i64>,
    proofs: &Proofs,
) -> bool {
    let safe = match i.op {
        // `constant_division` has no check for these divisors.
        Op::CheckedDiv(_, y) | Op::CheckedRem(_, y)
            if integers.get(&y).is_some_and(|n| !matches!(n, 0 | -1)) =>
        {
            true
        }
        _ => i.op.behavior() == Behavior::Total || proofs.no_overflow.contains(&i.result.id),
    };
    safe && keeps_entry(&i.op)
        && regs.contains_key(&i.result.id)
        && ir::seq::operands(&i.op)
            .iter()
            .all(|v| regs.contains_key(v))
}

/// Follow each check through its block and the `chained` ones behind it (see
/// [`straight_line`]), up to the first instruction or edge that does more than
/// compute. `arrays` tells whether an early release follows an instruction.
/// `ffi` tells whether a callee is in `std.ffi` (see [`SharedEntry`]).
#[allow(clippy::too_many_arguments)]
pub(super) fn batches(
    f: &Function,
    plan: &abi::Frame,
    chained: &BTreeSet<usize>,
    regs: &BTreeMap<ValueId, scalar::Register>,
    integers: &BTreeMap<ValueId, i64>,
    proofs: &Proofs,
    arrays: impl Fn(Site) -> bool,
    ffi: impl Fn(usize) -> bool,
) -> Batches {
    let mut out = Batches::default();
    let heads = (0..f.blocks.len()).filter(|b| !chained.contains(b));
    for head in heads {
        let mut b = head;
        // The batch that is still open at this point of the chain.
        let mut open: Option<Site> = None;
        loop {
            let block = &f.blocks[b];
            let bp = &plan.blocks[b];
            for (at, (i, step)) in block.instructions.iter().zip(&bp.steps).enumerate() {
                let site = (b, at);
                if let Op::NativeCallCheck(id) = i.op {
                    let check = (id.0, i.result.span);
                    match open {
                        Some(from) if ffi(id.0) || !ffi(out.first[&from][0].0) => {
                            out.first.get_mut(&from).unwrap().push(check);
                            out.covered.insert(site);
                        }
                        _ => {
                            out.first.insert(site, vec![check]);
                            open = Some(site);
                        }
                    }
                } else if !total(i, regs, integers, proofs) {
                    open = None;
                }
                // Nothing may be released between two checks, or a failure of
                // the later one would find other owners.
                if step.acquire.is_some()
                    || step.consume.is_some()
                    || !step.last_borrows.is_empty()
                    || arrays(site)
                {
                    open = None;
                }
            }
            let Exit::Jump(e) = &block.terminator.as_ref().unwrap().kind else {
                break;
            };
            if !chained.contains(&e.target.0) {
                break;
            }
            let edge = &bp.exits[0];
            let next = e.target.0;
            if block.unwind != f.blocks[next].unwind
                || !edge.acquire.is_empty()
                || !edge.abandon.is_empty()
                || !edge.cleanup.is_empty()
            {
                open = None;
            }
            b = next;
        }
    }
    out
}

/// What the guard of a loop copy has to ask for.
#[derive(Clone, Copy)]
pub(super) enum Need {
    /// The test of the whole activation, [`Slots::room`].
    Room,
    /// The entry test of this level. It implies those of the lower ones.
    Level(usize),
}

/// None if `blocks` have neither a check nor a virtual frame, or if this
/// activation has no test that holds until its end. A tail edge makes the
/// activation deeper, so no copy around one can rely on a test before it.
pub(super) fn need(
    f: &Function,
    frames: Option<&frames::Plan>,
    tested: bool,
    blocks: impl Iterator<Item = usize>,
) -> Option<Need> {
    let mut level = None;
    let mut framed = false;
    for b in blocks {
        if matches!(
            f.blocks[b].terminator.as_ref().unwrap().kind,
            Exit::TailJump(_)
        ) {
            return None;
        }
        let mut ops = f.blocks[b].instructions.iter();
        let depth = f.inline_path(b).len();
        if ops.any(|i| matches!(i.op, Op::NativeCallCheck(_))) {
            level = level.max(Some(depth));
        }
        framed |= frames.is_some_and(|v| v.real[b] < depth);
    }
    if frames.is_some() {
        (framed || level.is_some()).then_some(Need::Room)
    } else {
        level.filter(|_| tested).map(Need::Level)
    }
}

/// A loop without array guards, and its copy for an activation with room.
pub(super) struct Copy {
    pub header: usize,
    /// Every edge from outside the loop arrives here, or every edge from its
    /// original latches, see [`Copy::late`].
    pub entry: Block,
    pub blocks: BTreeMap<usize, Block>,
    pub chunks: BTreeMap<usize, chunks::Chunk>,
    pub need: Option<Need>,
    /// The arrays whose buffers this copy keeps in registers, see [`invariant`].
    pub arrays: Vec<invariant::Array>,
    /// Whether each read takes their data pointer and length from memory.
    pub reload: bool,
    /// The blocks of a loop that runs its first iteration before it asks the
    /// guards. Empty if the guards come before it.
    pub late: BTreeSet<usize>,
}

impl Copy {
    /// Whether the edge from the original block `from` to the header leads to
    /// the guards, like [`general::Region::retried`].
    pub fn retried(&self, from: usize) -> bool {
        if self.late.is_empty() {
            !self.blocks.contains_key(&from)
        } else {
            self.late.contains(&from)
        }
    }
}

// The copy has the same work as the original, which then is cold.
const MAX_BLOCKS: usize = 128;
/// Instructions of all such copies in one function.
const BUDGET: usize = 512;

/// Innermost-to-outermost is irrelevant here: the outermost loop that fits
/// asks least often. `pure` tells whether a block neither calls nor observes
/// the context except for a trap. `taken` holds the blocks of other copies.
#[allow(clippy::too_many_arguments)]
pub(super) fn analyze(
    f: &Function,
    b: &mut FunctionBuilder<'_>,
    frames: Option<&frames::Plan>,
    tested: bool,
    polled: &BTreeSet<(usize, usize)>,
    order: &[usize],
    integers: &BTreeMap<ValueId, i64>,
    pure: impl Fn(usize) -> bool,
    taken: impl Fn(usize) -> bool,
) -> BTreeMap<usize, Copy> {
    let mut found = BTreeMap::new();
    if polled.is_empty() || (frames.is_none() && !tested) {
        return found;
    }
    let reachable: BTreeSet<_> = order.iter().copied().collect();
    let mut preds = bounds::predecessors(f);
    for from in &mut preds {
        from.retain(|b| reachable.contains(b));
    }
    let mut loops = general::natural_loops(&preds, polled, MAX_BLOCKS, |_, _| ());
    loops.sort_by_key(|(header, body)| (std::cmp::Reverse(body.len()), *header));
    let mut budget = BUDGET;
    let mut covered = BTreeSet::new();
    for (header, body) in loops {
        let size = version::cost(f, body.iter().copied(), 0, 0, 0);
        if size > budget
            || body.iter().any(|&b| {
                !pure(b) || taken(b) || covered.contains(&b) || f.blocks[b].unwind.is_some()
            })
        {
            continue;
        }
        let Some(need) = need(f, frames, tested, body.iter().copied()) else {
            continue;
        };
        budget -= size;
        covered.extend(body.iter().copied());
        let chunks = chunks::plain(f, b, polled, integers, |b| !body.contains(&b));
        found.insert(
            header,
            Copy {
                header,
                entry: b.create_block(),
                blocks: body.into_iter().map(|i| (i, b.create_block())).collect(),
                chunks,
                need: Some(need),
                arrays: vec![],
                reload: false,
                late: BTreeSet::new(),
            },
        );
    }
    found
}

impl<M: Module> Slots<'_, '_, M> {
    /// Ask for the room that a loop copy needs, before anything else: without
    /// it, the original loop asks again on every iteration.
    pub(super) fn require_room(&mut self, need: Option<Need>, fallback: Block) -> bool {
        let Some(need) = need else { return false };
        let test = match need {
            Need::Room => self.current_room().unwrap(),
            Need::Level(n) => self.tests[&n],
        };
        self.require(test, fallback);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ir::core::Edge,
        native_codegen::{NativeOptConfig, jit},
    };

    /// Core without `unreachable-blocks` may keep a cycle that nothing enters.
    /// Each of its blocks has one predecessor, so none of them starts a chain.
    #[test]
    fn checks_in_an_unreachable_cycle_are_emitted() {
        let src = "fn leaf() -> Int { 1 }\nfn main() { assert leaf() == 1 }";
        let ast = shiki_syntax::parse(src).unwrap();
        let checked = crate::check(&ast).unwrap();
        for length in 1..=3 {
            let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
            let name = |f: &Function| f.signature.item.name.clone();
            let find = |n: &str| p.functions.iter().position(|f| name(f) == n).unwrap();
            let (leaf, main) = (ir::FnId(find("leaf")), find("main"));
            let f = &mut p.functions[main];
            let span = f.blocks[0].span;
            let blocks: Vec<_> = (0..length).map(|_| f.block(span, [])).collect();
            for (at, &b) in blocks.iter().enumerate() {
                for _ in 0..2 {
                    f.emit(b, span, IrTy::Unit, Op::NativeCallCheck(leaf));
                }
                let target = blocks[(at + 1) % blocks.len()];
                let args = vec![];
                f.finish(b, span, Exit::Jump(Edge { target, args }));
            }
            let chained = straight_line(f, &control_flow(f).1);
            assert!(blocks.iter().all(|b| !chained.contains(&b.0)));
            let verified = ir::verify(&p).unwrap_or_else(|e| panic!("{e:?}"));
            let opt = ir::opt::OptConfig::none();
            let config = NativeOptConfig::default();
            let jit = jit::compile_verified_with_opt(&verified, config, &opt).unwrap();
            jit.call(jit.function("main").unwrap(), None).unwrap();
        }
    }

    #[test]
    fn an_unknown_site_makes_its_own_check() {
        let check = (3, Span::default());
        let mut batches = Batches::default();
        assert_eq!(batches.at((0, 0), &check), Some(&[check][..]));
        batches.covered.insert((0, 0));
        assert_eq!(batches.at((0, 0), &check), None);
    }
}
