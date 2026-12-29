//! Poll the copy of a strided loop between chunks of its iterations.
//!
//! An activation passes [`POLL_INTERVAL`] cycle-closing edges between two
//! polls (ADR 0415). The countdown is live across the whole function, so
//! in a loop such as `while m <= n { a[m] = x  m += p }` it often sits on the
//! stack, and its update costs more than the work of the loop. The counter
//! already counts these edges. So compare it with the end of a chunk instead
//! of with the bound, and look at the bound and the budget only there.
//!
//! The chunk starts with the budget that the activation has left, and gives
//! the rest back on the way out. Nested loops, copies and consecutive loops
//! therefore still share one budget. The poll moves from the latch to the
//! header, behind the parallel copy of the edge.
use super::*;
use cranelift_frontend::Variable;

/// Cycle-closing edges between two polls of one activation.
pub(super) const POLL_INTERVAL: i64 = 64;

/// The guards of the copy prove that the step is positive and that one more
/// addition to the inclusive bound fits.
pub(super) struct Chunk {
    pub header: usize,
    counter: ValueId,
    bound: ValueId,
    step: version::Argument,
    /// The counter at which the budget is used up. It may wrap: only its
    /// distance from the counter is used.
    origin: Variable,
    /// The end of the chunk, never beyond the bound.
    stop: Variable,
}

impl Chunk {
    /// For the counted loop of `header` and `latch`, unless its poll would
    /// then reach another handler or run in another logical frame.
    pub fn new(
        f: &Function,
        b: &mut FunctionBuilder<'_>,
        [header, latch]: [usize; 2],
        counter: ValueId,
        bound: ValueId,
        step: version::Argument,
    ) -> Option<Self> {
        let [h, l] = [header, latch].map(|b| (f.blocks[b].unwind, f.inline_path(b)));
        (h == l).then(|| Self {
            header,
            counter,
            bound,
            step,
            origin: b.declare_var(I64),
            stop: b.declare_var(I64),
        })
    }
}

impl<M: Module> Slots<'_, '_, M> {
    fn start_chunk(&mut self, c: &Chunk, left: Value) {
        let bound = self.read(c.bound);
        let at = self.read(c.counter);
        let step = self.argument(c.step);
        let b = &mut self.body.b;
        // Near the ends of Int these wrap. A stop that is too small only polls
        // early. One that is too large needs a step of 2^57 or more, with
        // which the counter reaches any bound within two chunks.
        let span = b.ins().imul(left, step);
        let origin = b.ins().iadd(at, span);
        let last = b.ins().iadd_imm_s(origin, -1);
        let stop = b.ins().smin(bound, last);
        b.def_var(c.origin, origin);
        b.def_var(c.stop, stop);
    }

    /// Enter the loop with what the activation has left. The counter already
    /// has its first value.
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
        let step = self.argument(c.step);
        let b = &mut self.body.b;
        let origin = b.use_var(c.origin);
        let left = b.ins().isub(origin, at);
        // Divide by the next power of two, whose exponent is 64 less the zeros
        // of `step - 1`. This never returns more than is left, and at least
        // half of it. CLIF masks shift counts modulo the width.
        let below = b.ins().iadd_imm_s(step, -1);
        let zeros = b.ins().clz(below);
        let bits = b.ins().ineg(zeros);
        let left = b.ins().ushr(left, bits);
        let most = b.ins().iconst(I64, POLL_INTERVAL);
        let left = b.ins().umin(left, most);
        let one = b.ins().iconst(I64, 1);
        let left = b.ins().umax(left, one);
        let left = b.ins().ireduce(I32, left);
        b.def_var(budget, left);
    }

    /// Replace the test of the header. `condition` is the original one.
    pub(super) fn chunk_test(
        &mut self,
        c: &Chunk,
        condition: ValueId,
        [body, exit]: [Block; 2],
        failure: Block,
    ) -> Result<(), Error> {
        let at = self.read(c.counter);
        let b = &mut self.body.b;
        let stop = b.use_var(c.stop);
        let more = b.ins().icmp(IntCC::SignedLessThanOrEqual, at, stop);
        let end = b.create_block();
        b.ins().brif(more, body, &[], end, &[]);
        b.switch_to_block(end);
        let more = self.read(condition);
        let b = &mut self.body.b;
        let due = b.create_block();
        b.set_cold_block(due);
        b.ins().brif(more, due, &[], exit, &[]);
        b.switch_to_block(due);
        self.poll(failure)?;
        let left = self.body.b.ins().iconst(I64, POLL_INTERVAL);
        self.start_chunk(c, left);
        self.body.b.ins().jump(body, &[]);
        Ok(())
    }
}
