//! Logical frames that nothing can observe (Issue #1142).
//!
//! `shiki_rt_enter` and `shiki_rt_leave` keep the depth, the current frame and
//! the caller list of the context. Only a deeper entry, a poll and a diagnostic
//! read them. The root of the call stack publishes a depth limit if it has
//! neither a cancellation request to watch nor a deadline, and then a poll has
//! nothing to do. So with a published limit that leaves room for every level of
//! an activation, a body that calls nothing needs no frames until it traps.
//!
//! One test per activation, [`Slots::test_room`], decides for all its levels. A
//! tail edge starts another logical activation and tests again. If it
//! holds, the frames of such bodies stay virtual, and the cold path of a trap
//! enters them just before its report. The report and the unwinding then see
//! the same frames as ever. If it does not hold (a deadline, a cancellation
//! request, tasks, or a depth close to the limit), every entry and exit takes
//! place in the runtime at its original position.
use super::*;

pub(super) struct Plan {
    /// For each block, the blocks whose exits made the inlined calls around
    /// it, outermost first.
    pub sites: Vec<Vec<usize>>,
    /// For each block, how many of these calls keep a real frame. The deeper
    /// ones are virtual.
    pub real: Vec<usize>,
    /// The function itself has no real frame.
    pub own: bool,
    /// Levels below the caller of this function that must fit the limit.
    pub levels: i64,
}

/// `pure` tells whether a block can neither call nor observe the context,
/// except for a trap at the end of its execution. `None` if every frame of
/// this function has to be real.
pub(super) fn plan(f: &Function, leaf: bool, pure: impl Fn(usize) -> bool) -> Option<Plan> {
    let mut sites: Vec<Option<Vec<usize>>> = vec![None; f.blocks.len()];
    sites[0] = Some(vec![]);
    let mut work = vec![0];
    while let Some(b) = work.pop() {
        let around = sites[b].clone().unwrap();
        let block = &f.blocks[b];
        let targets = crate::ir::successors(block);
        for t in targets.into_iter().map(|t| t.0) {
            let depth = f.inline_path(t).len();
            let mut next = around.clone();
            if depth > next.len() {
                next.push(b);
            }
            next.truncate(depth);
            if next.len() != depth {
                return None;
            }
            match &sites[t] {
                None => {
                    sites[t] = Some(next);
                    work.push(t);
                }
                // The caller of a frame has to be known when it traps.
                Some(old) if *old != next => return None,
                Some(_) => {}
            }
        }
    }
    let pure: Vec<_> = (0..f.blocks.len()).map(pure).collect();
    // One inlined call by its site and those around it.
    let mut calls = BTreeMap::<&[usize], bool>::new();
    for (b, around) in sites.iter().enumerate() {
        let Some(around) = around else { continue };
        let handler = f.blocks[b].unwind.and_then(|h| sites[h.0].as_deref());
        for k in 1..=around.len() {
            // Cleanup inside the call runs while its frame exists.
            let inside = handler.is_some_and(|h| h.starts_with(&around[..k]));
            *calls.entry(&around[..k]).or_insert(true) &= pure[b] && !inside;
        }
    }
    let real: Vec<_> = sites
        .iter()
        .enumerate()
        .map(|(b, around)| match around {
            Some(around) => (0..around.len())
                .take_while(|&k| !calls[&around[..=k]])
                .count(),
            None => f.inline_path(b).len(),
        })
        .collect();
    let reached = |b: &usize| sites[*b].is_some();
    let own = leaf
        && (0..f.blocks.len())
            .filter(reached)
            .all(|b| pure[b] && f.blocks[b].unwind.is_none());
    if !own && !calls.values().any(|&pure| pure) {
        return None;
    }
    let levels = |b: usize| {
        let mut ops = f.blocks[b].instructions.iter();
        let check = ops.any(|i| matches!(i.op, Op::NativeCallCheck(_)));
        f.inline_path(b).len() + usize::from(check)
    };
    let levels = (0..f.blocks.len()).map(levels).max().unwrap();
    Some(Plan {
        sites: sites.into_iter().map(Option::unwrap_or_default).collect(),
        real,
        own,
        levels: levels as i64,
    })
}

/// The outcome of the test of an activation.
#[derive(Clone, Copy)]
pub(super) enum Room {
    Fixed(Value),
    /// Each tail edge tests again.
    Moving(cranelift_frontend::Variable),
}

/// The virtual frames around the block that is being emitted.
#[derive(Clone, Default)]
pub(super) struct Virtual {
    /// The function itself, which its caller has already announced.
    pub own: Option<usize>,
    /// The caller row and the callee of each inlined call.
    pub calls: Vec<(usize, usize)>,
}

impl Virtual {
    fn is_empty(&self) -> bool {
        self.own.is_none() && self.calls.is_empty()
    }
}

impl<M: Module> Body<'_, '_, M> {
    /// Whether the published limit has room for `levels` more entries. `entry`
    /// is the depth at which the activation began.
    pub(super) fn room(&mut self, levels: i64, entered: bool) -> Value {
        use shiki_rt::layout::*;
        let b = &mut self.b;
        let flags = MemFlagsData::new();
        let depth = b.ins().load(I32, flags, self.ctx, DEPTH_OFFSET);
        let limit = b.ins().load(I32, flags, self.ctx, LIMIT_OFFSET);
        let last = b.ins().iadd_imm_s(depth, levels - i64::from(entered));
        let below = b.ins().icmp(IntCC::UnsignedLessThan, last, limit);
        // The outermost entry publishes the limit, so it is never virtual.
        let nested = b.ins().icmp_imm_s(IntCC::NotEqual, depth, 0);
        b.ins().band(below, nested)
    }

    fn announce(&mut self, row: usize) {
        let row = self.number(row);
        let at = self.rt.layout.frame_offset;
        self.b.ins().store(MemFlagsData::new(), row, self.ctx, at);
    }
}

impl<M: Module> Slots<'_, '_, M> {
    /// The outcome of the last [`Self::test_room`], if there was one.
    pub(super) fn current_room(&mut self) -> Option<Value> {
        self.room.map(|room| match room {
            Room::Fixed(outcome) => outcome,
            Room::Moving(var) => self.body.b.use_var(var),
        })
    }

    /// Test once per activation, and again behind a tail edge, which makes it
    /// one level deeper. Keep the outcome in one register. A plain `band`
    /// moves into each use, and then both of its operands stay live.
    pub(super) fn test_room(&mut self, levels: i64) {
        let valid = self.body.room(levels, true);
        let b = &mut self.body.b;
        let done = b.create_block();
        let outcome = b.append_block_param(done, I8);
        let [yes, no] = [1, 0].map(|v| b.ins().iconst(I8, v));
        b.ins().brif(valid, done, &[yes.into()], done, &[no.into()]);
        b.switch_to_block(done);
        match self.room {
            Some(Room::Moving(var)) => b.def_var(var, outcome),
            _ => self.room = Some(Room::Fixed(outcome)),
        }
    }

    /// Continue in the returned block if there is room. The code emitted from
    /// here to the jump there runs otherwise.
    fn without_room(&mut self) -> Block {
        let room = self.current_room().unwrap();
        let b = &mut self.body.b;
        let real = b.create_block();
        b.set_cold_block(real);
        let done = b.create_block();
        b.ins().brif(room, done, &[], real, &[]);
        b.switch_to_block(real);
        done
    }

    fn resume(&mut self, done: Block) {
        self.body.b.ins().jump(done, &[]);
        self.body.b.switch_to_block(done);
    }

    /// Enter an inlined call from `row` of the frame table.
    pub(super) fn enter_virtual(
        &mut self,
        row: usize,
        callee: usize,
        failure: Block,
    ) -> Result<(), Error> {
        if self.promoted.room {
            return Ok(());
        }
        let done = self.without_room();
        self.body.announce(row);
        let code = self.body.cold_enter(callee)?;
        self.check_cold(code, failure);
        self.resume(done);
        Ok(())
    }

    /// Leave the inlined calls of `path` beyond the first `keep`. The first
    /// `real` of them always have a frame.
    pub(super) fn leave_virtual(
        &mut self,
        root: usize,
        path: &[ir::FnId],
        keep: usize,
        real: usize,
    ) -> Result<(), Error> {
        let real = real.max(keep);
        if self.promoted.room && real < path.len() {
            self.leave_inline(root, &path[..real], keep);
        } else if self.room.is_some() && real < path.len() {
            let done = self.without_room();
            for depth in (real..path.len()).rev() {
                let parent = path[..depth].last().map_or(root, |id| id.0);
                self.body.cold_leave(parent)?;
            }
            self.resume(done);
            self.leave_inline(root, &path[..real], keep);
        } else {
            self.leave_inline(root, path, keep);
        }
        Ok(())
    }

    /// A trap is about to report. Enter the virtual frames, which cannot fail.
    pub(super) fn materialize_frames(&mut self) {
        if self.frames.is_empty() {
            return;
        }
        let frames = self.frames.clone();
        let b = &mut self.body.b;
        let done = b.create_block();
        if !self.promoted.room {
            let enter = b.create_block();
            let room = self.current_room().unwrap();
            let b = &mut self.body.b;
            b.ins().brif(room, enter, &[], done, &[]);
            b.switch_to_block(enter);
        }
        let calls = frames.calls.iter().map(|&(row, id)| (Some(row), id));
        for (row, id) in frames.own.map(|id| (None, id)).into_iter().chain(calls) {
            if let Some(row) = row {
                self.body.announce(row);
            }
            let id = self.body.number(id);
            self.body.status(self.body.rt.enter, &[self.body.ctx, id]);
        }
        self.resume(done);
    }
}
