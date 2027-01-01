//! Arrays used as stacks (#1242): in-place truncation and append.
//!
//! `pop` is `xs[n - 1]` with `xs.view(0, n - 1).to_array()`. Once the option
//! and the tuple around them are gone, the view and its copy only shorten an
//! array whose last reference they consume. For a buffer that nobody else can
//! see this is one store of the new length. Everything else, including each
//! diagnostic, stays with the View and the Own that follow as the fallback:
//!
//! - a shared, borrowed or offset array, which has to be copied,
//! - a buffer that became much too large, which the runtime gives back,
//! - an element with an owner that is still in the buffer.
use super::*;
use scalar::{BORROWED, LEN, OWNER, PTR};
use version::{Lane, Row};

/// Buffers of at most this many elements keep their room when they shrink,
/// see `KEEP_CAPACITY` in collections.c. A small stack would otherwise copy
/// its elements again and again.
const KEEP_CAPACITY: i64 = 32;

#[derive(Clone, Copy)]
enum Element {
    Dense(Lane),
    /// A packed row without owners.
    Row(Row),
    /// A packed string, moved out before.
    Text,
}

pub(super) struct Cut {
    source: ValueId,
    end: ValueId,
    pub result: ValueId,
    element: Element,
}

/// Each `View` from zero that consumes its array and only feeds the `Own`
/// behind it, by the result of the view.
pub(super) fn analyze(
    p: &Program<Function>,
    f: &Function,
    plan: &abi::Frame,
    regs: &BTreeMap<ValueId, scalar::Register>,
    integers: &BTreeMap<ValueId, i64>,
) -> BTreeMap<ValueId, Cut> {
    let mut cuts = BTreeMap::new();
    for (block, bp) in f.blocks.iter().zip(&plan.blocks) {
        for (pair, steps) in block.instructions.windows(2).zip(bp.steps.windows(2)) {
            let (&Op::View { source, start, end }, &Op::Own(view)) = (&pair[0].op, &pair[1].op)
            else {
                continue;
            };
            let IrTy::Array(item) = &pair[1].result.ty else {
                continue;
            };
            let element = match **item {
                IrTy::Int => Element::Dense(Lane::Int),
                IrTy::F64 => Element::Dense(Lane::F64),
                IrTy::F32 => Element::Dense(Lane::F32),
                IrTy::Bool => Element::Dense(Lane::Bool),
                IrTy::String => Element::Text,
                _ => match Row::of(p, item).filter(|row| row.refs == 0) {
                    Some(row) => Element::Row(row),
                    None => continue,
                },
            };
            // The fast path ends both live ranges. A borrow that ends in
            // either step would need its own release.
            let ends = |step: &abi::Step| {
                step.acquire.is_none()
                    && step.consume.is_none()
                    && step.last_borrows.iter().all(|v| *v == source)
            };
            if view == pair[0].result.id
                && steps[0].take
                && steps[1].args == [Action::Move(view)]
                && steps.iter().all(ends)
                && integers.get(&start) == Some(&0)
                && regs.contains_key(&end)
            {
                let result = pair[1].result.id;
                cuts.insert(
                    view,
                    Cut {
                        source,
                        end,
                        result,
                        element,
                    },
                );
            }
        }
    }
    cuts
}

impl<M: Module> Slots<'_, '_, M> {
    /// The caller pins this array, so this frame has no reference to move.
    pub(super) fn pinned(&self, id: ValueId) -> bool {
        self.heap.as_ref().is_some_and(|h| h.pins.contains(&id))
    }

    /// The owner, data and length of an array which is not borrowed and has no
    /// other reference.
    pub(super) fn exclusive(&mut self, source: ValueId, fallback: Block) -> [Value; 3] {
        let owner = self.load(source, OWNER, I64);
        // An empty literal has no Header.
        self.require(owner, fallback);
        let data = self.load(source, PTR, I64);
        let len = self.load(source, LEN, I64);
        let borrowed = match self.heap {
            Some(_) => self.body.number(0),
            None => self.load(source, BORROWED, I32),
        };
        let unique = self.unique_buffer(owner, data, borrowed);
        self.require(unique, fallback);
        [owner, data, len]
    }

    /// Move the reference of `source` into `result`, with a new length.
    pub(super) fn resized(
        &mut self,
        source: ValueId,
        result: ValueId,
        [owner, data, len]: [Value; 3],
    ) {
        self.forget(source);
        if let Some(heap) = &self.heap {
            let pass = heap.values[&result];
            self.bind(result, pass, &[owner, data, len]);
        } else {
            let out = self.address(result);
            let zero = self.body.b.ins().iconst(I64, 0);
            self.fill(out, 4, 0, zero, [owner, data, len]);
        }
    }

    /// The Header of a buffer of rows also counts its elements. Scalars give
    /// each row the depth one, so the array has two levels unless it is empty.
    fn resize_rows(&mut self, owner: Value, len: Value) {
        use shiki_rt::layout::{H_LEN, H_TAG};
        let b = &mut self.body.b;
        let flags = MemFlagsData::trusted();
        b.ins().store(flags, len, owner, H_LEN);
        // `depth` shares this word with the 8 bits of `layout`.
        let (mask, shift) = if cfg!(target_endian = "little") {
            (0xff00_0000_u32, 0)
        } else {
            (0xff, 8)
        };
        let word = b.ins().load(I32, flags, owner, H_TAG + 4);
        let layout = b.ins().band_imm_u(word, i64::from(mask));
        let filled = b.ins().icmp_imm_s(IntCC::NotEqual, len, 0);
        let filled = b.ins().uextend(I32, filled);
        let depth = b.ins().iadd_imm_s(filled, 1);
        let depth = b.ins().ishl_imm_u(depth, shift);
        let word = b.ins().bor(layout, depth);
        b.ins().store(flags, word, owner, H_TAG + 4);
    }

    /// Returns the block that follows the Own. The View and the Own themselves
    /// go into the current block.
    pub(super) fn truncate(&mut self, cut: &Cut) -> Option<Block> {
        use shiki_rt::layout::{CAPACITY, LANE_WIDTH, VIEW_SIZE};
        let &Cut {
            source,
            end,
            result,
            element,
        } = cut;
        if self.pinned(source) {
            return None;
        }
        let fallback = self.body.b.create_block();
        let join = self.body.b.create_block();
        let flags = MemFlagsData::trusted();
        let [owner, data, len] = self.exclusive(source, fallback);
        let end = self.read(end);
        let b = &mut self.body.b;
        // Unsigned, so that it rejects a negative end too.
        let fits = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, len);
        let capacity = b.ins().load(I64, flags, owner, CAPACITY);
        let half = b.ins().ushr_imm_u(capacity, 1);
        let used = b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, end, half);
        let small = b
            .ins()
            .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, capacity, KEEP_CAPACITY);
        let keep = b.ins().bor(used, small);
        let ok = b.ins().band(fits, keep);
        self.require(ok, fallback);
        match element {
            Element::Dense(lane) => {
                let b = &mut self.body.b;
                let width = b.ins().uload16(I64, flags, owner, LANE_WIDTH);
                let dense = b.ins().icmp_imm_s(IntCC::Equal, width, lane.width());
                self.require(dense, fallback);
            }
            Element::Row(row) => {
                self.guard_buffer(owner, row, fallback);
                let one = self.body.b.ins().iconst(I8, 1);
                let full = self.writable(Lane::Row(row), owner, len, one);
                self.require(full, fallback);
                self.resize_rows(owner, end);
            }
            Element::Text => {
                // The only other layout of an array of strings stores Slots.
                let b = &mut self.body.b;
                let width = b.ins().uload16(I64, flags, owner, LANE_WIDTH);
                let packed = b
                    .ins()
                    .icmp_imm_s(IntCC::Equal, width, i64::from(VIEW_SIZE));
                let total = b.ins().load(I64, flags, owner, shiki_rt::layout::H_LEN);
                let full = b.ins().icmp(IntCC::Equal, len, total);
                let rest = b.ins().iadd_imm_s(end, 1);
                let last = b.ins().icmp(IntCC::Equal, rest, len);
                let ok = b.ins().band(packed, full);
                let ok = b.ins().band(ok, last);
                self.require(ok, fallback);
                // Reading the last string moved it out and left a hole. If
                // not, the runtime has to drop it.
                let b = &mut self.body.b;
                let offset = b.ins().imul_imm_s(end, i64::from(VIEW_SIZE));
                let item = b.ins().iadd(data, offset);
                let held = b.ins().load(I64, flags, item, 0);
                let moved = b.ins().icmp_imm_s(IntCC::Equal, held, 0);
                self.require(moved, fallback);
                // A prefix of known depth cannot be longer than the array. No
                // string has a depth, so any shorter prefix stays valid.
                let b = &mut self.body.b;
                b.ins().store(flags, end, owner, shiki_rt::layout::H_LEN);
            }
        }
        self.resized(source, result, [owner, data, end]);
        self.body.b.ins().jump(join, &[]);
        self.body.b.switch_to_block(fallback);
        Some(join)
    }

    /// Append a row of scalars while the buffer has room. Growth, the first
    /// element of an array and every copy take the generic path.
    pub(super) fn direct_push(&mut self, store: &stores::Store) -> Result<Block, Error> {
        use shiki_rt::layout::CAPACITY;
        let fallback = self.body.b.create_block();
        let join = self.body.b.create_block();
        let flags = MemFlagsData::trusted();
        let [owner, data, len] = self.exclusive(store.source, fallback);
        let b = &mut self.body.b;
        let capacity = b.ins().load(I64, flags, owner, CAPACITY);
        let room = b.ins().icmp(IntCC::UnsignedLessThan, len, capacity);
        let full = self.writable(Lane::Row(store.row), owner, len, room);
        self.require(full, fallback);
        self.guard_buffer(owner, store.row, fallback);
        if let Some(t) = store.token.filter(|v| !self.fields.contains_key(v)) {
            self.transfer(&[], &[], 0, &[t], &[], &[])?;
        }
        let b = &mut self.body.b;
        let offset = b.ins().imul_imm_s(len, store.row.stride(true));
        let ptr = b.ins().iadd(data, offset);
        self.store_fields(store, ptr);
        // Six words would look like a Slot, so their stride has one more. The
        // runtime keeps it zero, see `write_element` in collections.c.
        let used = store.row.count as i64 * 8;
        if used == scalar::STRIDE {
            let b = &mut self.body.b;
            let zero = b.ins().iconst(I64, 0);
            b.ins().store(flags, zero, ptr, used as i32);
        }
        let size = self.body.b.ins().iadd_imm_s(len, 1);
        self.resize_rows(owner, size);
        self.resized(store.source, store.result, [owner, data, size]);
        self.body.b.ins().jump(join, &[]);
        self.body.b.switch_to_block(fallback);
        Ok(join)
    }
}
