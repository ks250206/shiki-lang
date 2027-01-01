//! Poll a counted loop between chunks of its iterations, and test it at the
//! bottom.
//!
//! An activation passes [`POLL_INTERVAL`] cycle-closing edges between two
//! polls (ADR 0415). The countdown is live across the whole function, and its
//! update costs more than the work of a loop such as `for i in 0..<n { s += i }`
//! or `while m <= n { a[m] = x  m += p }`. The counter already counts these
//! edges. So compare it with the end of a chunk instead of with the bound, and
//! look at the bound and the budget only there.
//!
//! The chunk starts with the budget that the activation has left, and gives
//! the rest back on the way out. Nested loops, copies and consecutive loops
//! therefore still share one budget. The poll moves from the latch to the
//! header, behind the parallel copy of the edge.
//!
//! The latch makes this comparison itself and enters the next iteration, so
//! the header runs once per loop. Besides a jump, this saves a second addition:
//! Cranelift computes `i + 1` again in every block that uses it. For the same
//! reason the end of a chunk does not refer to that sum. Otherwise `i` stays
//! live beside it, and every iteration has to move one of them.
use super::*;
use cranelift_frontend::Variable;

/// Cycle-closing edges between two polls of one activation.
pub(super) const POLL_INTERVAL: i64 = 64;

/// The step is positive, and no iteration of the loop changes it or the bound.
pub(super) struct Chunk {
    pub header: usize,
    /// The blocks of the loop. Every edge that leaves them closes the chunk.
    pub blocks: BTreeSet<usize>,
    counter: ValueId,
    bound: ValueId,
    /// The counter may equal the bound.
    inclusive: bool,
    step: version::Argument,
    /// The counter at which the budget is used up. It may wrap: only its
    /// distance from the counter is used.
    origin: Variable,
    /// The end of the chunk, never beyond the bound.
    stop: Variable,
    /// Where an iteration starts, on the taken edge of the header.
    pub again: Block,
    /// Where the latch goes at the end of a chunk.
    end: Block,
    /// `dispatch` opens the first chunk. Otherwise the header does.
    entered: bool,
    /// The loop is entered at its first iteration and counts by one, so its
    /// chunks end exactly at `stop`. That cannot wrap, because the bound is at
    /// most the length of an array (see [`Range::limited`]).
    exact: bool,
}

/// The counter, the bound and the step of a loop.
pub(super) struct Range {
    pub counter: ValueId,
    pub bound: ValueId,
    pub inclusive: bool,
    pub step: version::Argument,
    /// The header is not entered from outside. Its first test has succeeded.
    pub entered: bool,
    /// The bound is at most the length of an array, so no counter gets near
    /// the end of Int. An index such as `i & 15` says nothing about the bound.
    pub limited: bool,
}

impl Chunk {
    /// For the counted loop of `header` with the given latches, unless its poll
    /// would then reach another handler or run in another logical frame.
    pub fn new(
        f: &Function,
        b: &mut FunctionBuilder<'_>,
        header: usize,
        latches: &[usize],
        blocks: BTreeSet<usize>,
        range: Range,
    ) -> Option<Self> {
        let place = |b: usize| (f.blocks[b].unwind, f.inline_path(b));
        latches
            .iter()
            .all(|&l| place(l) == place(header))
            .then(|| Self {
                header,
                blocks,
                counter: range.counter,
                bound: range.bound,
                inclusive: range.inclusive,
                step: range.step,
                origin: b.declare_var(I64),
                stop: b.declare_var(I64),
                again: b.create_block(),
                end: b.create_block(),
                entered: range.entered,
                exact: range.entered
                    && range.limited
                    && !range.inclusive
                    && matches!(range.step, version::Argument::Literal(1)),
            })
    }

    fn below(&self) -> IntCC {
        if self.inclusive {
            IntCC::SignedLessThanOrEqual
        } else {
            IntCC::SignedLessThan
        }
    }
}

/// The largest literal step. A chunk then spans less than 2^63, so an end that
/// wraps is below the counter.
const MAX_STEP: i64 = 1 << 32;

/// Innermost counted loops which run as they are, by their headers. `taken`
/// holds the blocks that another strategy emits. A loop that calls takes no
/// part: its polls cost little beside the call, and it needs its registers.
pub(super) fn plain(
    f: &Function,
    b: &mut FunctionBuilder<'_>,
    polled: &BTreeSet<(usize, usize)>,
    integers: &BTreeMap<ValueId, i64>,
    taken: impl Fn(usize) -> bool,
) -> BTreeMap<usize, Chunk> {
    let mut found = BTreeMap::new();
    if polled.is_empty() {
        return found;
    }
    let preds = crate::ir::opt::bounds::predecessors(f);
    let mut defined = BTreeMap::new();
    for (bi, block) in f.blocks.iter().enumerate() {
        defined.extend(block.params.iter().map(|d| (d.id, (bi, None))));
        let results = block.instructions.iter();
        defined.extend(results.map(|i| (i.result.id, (bi, Some(&i.op)))));
    }
    let headers: BTreeSet<_> = polled.iter().map(|&(_, header)| header).collect();
    for &header in headers.iter().filter(|&&h| h != 0) {
        let latches: Vec<_> = polled
            .iter()
            .filter(|e| e.1 == header)
            .map(|e| e.0)
            .collect();
        // A block that does not come from the header leads back to the entry.
        let mut blocks = BTreeSet::from([header]);
        let mut work = latches.clone();
        while let Some(bi) = work.pop() {
            if blocks.insert(bi) {
                work.extend(&preds[bi]);
            }
        }
        if blocks.contains(&0)
            || blocks.iter().any(|&bi| {
                taken(bi)
                    || (bi != header && headers.contains(&bi))
                    || f.blocks[bi].instructions.iter().any(|i| {
                        matches!(
                            i.op,
                            Op::Call { .. }
                                | Op::Perform(..)
                                | Op::Handle(..)
                                | Op::HandleGroup(..)
                        )
                    })
            })
        {
            continue;
        }
        if let Some(range) = range(f, header, &latches, &blocks, &defined, integers)
            && let Some(chunk) = Chunk::new(f, b, header, &latches, blocks, range)
        {
            found.insert(header, chunk);
        }
    }
    found
}

/// The chunk of the loop around a block. Innermost loops are disjoint.
pub(super) fn around(chunks: &BTreeMap<usize, Chunk>, block: usize) -> Option<&Chunk> {
    chunks.values().find(|c| c.blocks.contains(&block))
}

type Definitions<'a> = BTreeMap<ValueId, (usize, Option<&'a Op>)>;

/// The range of the loop, if its header only compares the counter with an
/// invariant bound. The latch skips that header, so nothing in the loop may
/// need a value which the header would compute anew.
fn range(
    f: &Function,
    header: usize,
    latches: &[usize],
    blocks: &BTreeSet<usize>,
    defined: &Definitions<'_>,
    integers: &BTreeMap<ValueId, i64>,
) -> Option<Range> {
    let h = &f.blocks[header];
    let Exit::Branch {
        condition,
        then_,
        else_,
    } = &h.terminator.as_ref()?.kind
    else {
        return None;
    };
    if !blocks.contains(&then_.target.0) || blocks.contains(&else_.target.0) {
        return None;
    }
    let outside = |v: &ValueId| defined.get(v).is_some_and(|(b, _)| !blocks.contains(b));
    let (compare, rest) = h.instructions.split_last()?;
    let constant = |i: &Instruction| match &i.op {
        Op::Literal(_) => true,
        Op::Length(a) => outside(a),
        _ => false,
    };
    if compare.result.id != *condition || !rest.iter().all(constant) {
        return None;
    }
    let used = |bi: &usize| {
        let block = &f.blocks[*bi];
        let mut ops = block.instructions.iter();
        ops.any(|i| ir::seq::operands(&i.op).contains(condition))
            || (*bi != header
                && ir::seq::exit_uses(&block.terminator.as_ref().unwrap().kind).contains(condition))
    };
    let edges = [then_, else_];
    if (0..f.blocks.len()).any(|bi| used(&bi)) || edges.iter().any(|e| e.args.contains(condition)) {
        return None;
    }
    let (inclusive, counter, bound) = match compare.op {
        Op::Compare(ir::core::Compare::Lt, i, n) => (false, i, n),
        Op::Compare(ir::core::Compare::Le, i, n) => (true, i, n),
        _ => return None,
    };
    let at = h
        .params
        .iter()
        .position(|d| d.id == counter && d.ty == IrTy::Int)?;
    if !outside(&bound) && !rest.iter().any(|i| i.result.id == bound) {
        return None;
    }
    let mut step = None;
    for &latch in latches {
        let Exit::Jump(edge) = &f.blocks[latch].terminator.as_ref()?.kind else {
            return None;
        };
        let (_, op) = defined.get(edge.args.get(at)?)?;
        let Some(Op::CheckedAdd(from, by)) = op else {
            return None;
        };
        let by = *integers.get(by)?;
        if *from != counter
            || !(1..=MAX_STEP).contains(&by)
            || step.replace(by).is_some_and(|old| old != by)
        {
            return None;
        }
    }
    Some(Range {
        counter,
        bound,
        inclusive,
        step: version::Argument::Literal(step?),
        entered: false,
        limited: false,
    })
}

impl<M: Module> Slots<'_, '_, M> {
    fn start_chunk(&mut self, c: &Chunk, left: Value) {
        let bound = self.read(c.bound);
        let at = self.read(c.counter);
        // Near the ends of Int these wrap. A stop that is too small only polls
        // early. One that is too large needs a step of 2^57 or more, with
        // which the counter reaches any bound within two chunks.
        let span = match c.step {
            version::Argument::Literal(1) => left,
            _ => {
                let step = self.argument(c.step);
                self.body.b.ins().imul(left, step)
            }
        };
        let b = &mut self.body.b;
        let origin = b.ins().iadd(at, span);
        let last = if c.inclusive {
            b.ins().iadd_imm_s(origin, -1)
        } else {
            origin
        };
        let stop = b.ins().smin(bound, last);
        b.def_var(c.origin, origin);
        b.def_var(c.stop, stop);
    }

    /// Enter the loop with what the activation has left. The counter already
    /// has its first value, and so has the bound. The header can define the
    /// bound itself, as in `while i < xs.len()`, so this comes after its
    /// instructions and never on an edge to it.
    pub(super) fn open_chunk(&mut self, c: &Chunk, budget: Variable) {
        let left = self.body.b.use_var(budget);
        let left = self.body.b.ins().uextend(I64, left);
        self.start_chunk(c, left);
    }

    /// Leave the loop. If its last edge used up the budget, the next counted
    /// edge polls. So each such exit may delay a poll by one edge. A poll here
    /// would keep more values alive, and the allocator then moves some of them
    /// in every iteration.
    pub(super) fn close_chunk(&mut self, c: &Chunk, budget: Variable) {
        let at = self.read(c.counter);
        let origin = self.body.b.use_var(c.origin);
        let mut left = self.body.b.ins().isub(origin, at);
        if !matches!(c.step, version::Argument::Literal(1)) {
            let step = self.argument(c.step);
            let b = &mut self.body.b;
            // Divide by the next power of two, whose exponent is 64 less the
            // zeros of `step - 1`. This never returns more than is left, and at
            // least half of it. CLIF masks shift counts modulo the width.
            let below = b.ins().iadd_imm_s(step, -1);
            let zeros = b.ins().clz(below);
            let bits = b.ins().ineg(zeros);
            left = b.ins().ushr(left, bits);
        }
        let b = &mut self.body.b;
        let most = b.ins().iconst(I64, POLL_INTERVAL);
        let left = b.ins().umin(left, most);
        let one = b.ins().iconst(I64, 1);
        let left = b.ins().umax(left, one);
        let left = b.ins().ireduce(I32, left);
        b.def_var(budget, left);
    }

    /// The latch, after the counter has its next value.
    pub(super) fn next_in_chunk(&mut self, c: &Chunk) {
        let at = self.read(c.counter);
        let b = &mut self.body.b;
        let stop = b.use_var(c.stop);
        let more = b.ins().icmp(c.below(), at, stop);
        b.ins().brif(more, c.again, &[], c.end, &[]);
    }

    /// The test of the header, which decides about the first iteration, and
    /// the end of a chunk. An empty loop goes through both tests, so that the
    /// counter has two sources at the end. The latch skips this code, so it
    /// opens one chunk per loop.
    pub(super) fn chunk_header(
        &mut self,
        c: &Chunk,
        condition: ValueId,
        budget: Variable,
        exit: Block,
        failure: Block,
    ) -> Result<(), Error> {
        if !c.entered {
            self.open_chunk(c, budget);
        }
        let first = self.read(condition);
        let b = &mut self.body.b;
        b.ins().brif(first, c.again, &[], c.end, &[]);
        b.switch_to_block(c.end);
        if c.exact {
            let stop = b.use_var(c.stop);
            self.define(c.counter, stop);
        }
        let at = self.read(c.counter);
        let bound = self.read(c.bound);
        let b = &mut self.body.b;
        let more = b.ins().icmp(c.below(), at, bound);
        let due = b.create_block();
        b.set_cold_block(due);
        b.ins().brif(more, due, &[], exit, &[]);
        b.switch_to_block(due);
        self.poll(failure)?;
        let left = self.body.b.ins().iconst(I64, POLL_INTERVAL);
        self.start_chunk(c, left);
        self.body.b.ins().jump(c.again, &[]);
        Ok(())
    }
}
