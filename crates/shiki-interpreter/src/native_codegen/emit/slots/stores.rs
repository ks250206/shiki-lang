//! Fuse the final projections, Record and consuming Update (#1189), and the
//! Record of scalars with the Push that appends it (#1242). Each Update site stands alone, including consecutive edits through indirect
//! indices. All RHS computations and the original Index keep their order.
use super::*;
use scalar::{BORROWED, LEN, OWNER, PTR, Register};
use version::{Lane, Row};

pub(super) struct Store {
    pub source: ValueId,
    /// The element that an Update replaces. A Push appends instead.
    index: Option<ValueId>,
    pub result: ValueId,
    pub row: Row,
    view: Option<ValueId>,
    pub token: Option<ValueId>,
    writes: Vec<(usize, ValueId)>,
}

pub(super) fn analyze(
    p: &Program<Function>,
    f: &Function,
    plan: &abi::Frame,
    regs: &BTreeMap<ValueId, Register>,
    reads: &project::Reads,
    early: &[Vec<early::Early>],
    heapless: bool,
) -> BTreeMap<ValueId, Store> {
    let mut stores = BTreeMap::new();
    if !f.blocks.iter().flat_map(|b| &b.instructions).any(|i| {
        matches!(i.op, Op::Update { .. } | Op::Push(..))
            && matches!(&i.result.ty, IrTy::Array(t) if matches!(**t, IrTy::Adt(..)))
    }) {
        return stores;
    }
    // A projection can dominate several branches, but any projection we
    // skip must have exactly one use, in this constructor.
    let mut defs = BTreeMap::new();
    let mut uses = BTreeMap::new();
    for b in &f.blocks {
        for i in &b.instructions {
            defs.insert(i.result.id, &i.op);
            for v in ir::seq::operands(&i.op) {
                *uses.entry(v).or_insert(0usize) += 1;
            }
        }
        for v in ir::seq::exit_uses(&b.terminator.as_ref().unwrap().kind) {
            *uses.entry(v).or_default() += 1;
        }
    }
    for (bi, block) in f.blocks.iter().enumerate() {
        let steps = &plan.blocks[bi].steps;
        let instructions = &block.instructions;
        'site: for (at, pair) in instructions.windows(2).enumerate() {
            let [record, update] = pair else {
                unreachable!()
            };
            // Without a frame each step drops its own last borrows. The fast
            // path skips both steps, so neither may end another live range.
            if heapless
                && steps[at..at + 2].iter().any(|s| {
                    s.acquire.is_some() || s.consume.is_some() || !s.last_borrows.is_empty()
                })
            {
                continue;
            }
            if let (Op::Record(fields), &Op::Push(source, value)) = (&record.op, &update.op)
                && value == record.result.id
                && steps[at + 1].args == [Action::Move(source), Action::Move(value)]
                && early.get(bi).is_none_or(|e| e[at].arrays.is_empty())
                && let Some(writes) = append(p, regs, &record.result.ty, fields)
            {
                // A scalarized row left its token empty, as below.
                let consumed = steps[at].consume;
                stores.insert(
                    value,
                    Store {
                        source,
                        index: None,
                        result: update.result.id,
                        row: Row::of(p, &record.result.ty).unwrap(),
                        view: None,
                        token: consumed.filter(|v| !reads.scalar.contains_key(v)),
                        writes,
                    },
                );
                continue;
            }
            let (
                Op::Record(fields),
                Op::Update {
                    source,
                    index,
                    value,
                },
            ) = (&record.op, &update.op)
            else {
                continue;
            };
            let (source, index, value) = (*source, *index, *value);
            if value != record.result.id
                || !regs.contains_key(&index)
                || steps[at + 1].args != [Action::Move(source), Action::Move(value)]
            {
                continue;
            }
            let Some(row) = Row::layout(p, &record.result.ty, true) else {
                continue;
            };
            let mut writes = vec![];
            let mut view = None;
            let mut refs = 0;
            let mut forwarded = BTreeSet::new();
            for &(k, v) in fields {
                let reference = row.refs & (1 << k.0) != 0;
                if let Some(&&Op::Field(x, field)) = defs.get(&v)
                    && k == field
                    && matches!(defs.get(&x), Some(Op::Index(a, j)) if (*a,*j) == (source,index))
                {
                    forwarded.insert(v);
                    if reference {
                        if !reads.views.contains_key(&x)
                            || view.replace(x).is_some_and(|prev| prev != x)
                        {
                            continue 'site;
                        }
                        refs += 1;
                    }
                } else if !reference
                    && regs
                        .get(&v)
                        .is_some_and(|r| r.kind == i64::from(row.kinds[k.0]))
                {
                    writes.push((k.0, v));
                } else {
                    continue 'site;
                }
            }
            // No reference may have been taken or retained before this
            // suffix. Only dead, unchanged projections may be bypassed.
            if heapless && view.is_some() {
                continue;
            }
            let mut start = at;
            if let Some(x) = view {
                while refs > 0 && start > 0 {
                    start -= 1;
                    let i = &instructions[start];
                    if !matches!(i.op, Op::Field(y, _) if x == y)
                        || uses.get(&i.result.id) != Some(&1)
                        || !forwarded.contains(&i.result.id)
                    {
                        continue 'site;
                    }
                    if !regs.contains_key(&i.result.id) {
                        refs -= 1;
                    }
                }
                if refs != 0 || !steps[at - 1].last_projection {
                    continue;
                }
            }
            if early
                .get(bi)
                .is_some_and(|e| e[start..=at].iter().any(|e| !e.arrays.is_empty()))
            {
                continue;
            }
            // The last projection of a scalarized row, or of a record inside
            // it, left its token empty. The bypassed view never donates storage either. A
            // different spent owner still needs the constructor's drop.
            let token = steps[at].consume.filter(|v| {
                Some(*v) != view && !reads.scalar.contains_key(v) && !reads.children.contains_key(v)
            });
            stores.insert(
                instructions[start].result.id,
                Store {
                    source,
                    index: Some(index),
                    result: update.result.id,
                    row,
                    view,
                    token,
                    writes,
                },
            );
        }
    }
    stores
}

/// The elements whose references go back unchanged to where they came from, in
/// an update of their scalars. `a[i].x = v` reads every other field of `a[i]`
/// for the new element, so that the update can neither free nor copy what the
/// references show. Such an element needs no reference of its own: the array
/// holds it until the update.
pub(super) fn returned(p: &Program<Function>, f: &Function) -> BTreeSet<ValueId> {
    let all = || f.blocks.iter().flat_map(|b| &b.instructions);
    let mut out = BTreeSet::new();
    let sites = f.blocks.iter().flat_map(|b| b.instructions.windows(2));
    let sites: Vec<_> = sites
        .filter_map(|pair| match (&pair[0].op, &pair[1].op) {
            (
                Op::Record(fields),
                &Op::Update {
                    source,
                    index,
                    value,
                },
            ) if value == pair[0].result.id => {
                let row = Row::layout(p, &pair[0].result.ty, true)?;
                (row.refs != 0).then_some((row, fields, source, index, value))
            }
            _ => None,
        })
        .collect();
    if sites.is_empty() {
        return out;
    }
    let defs: BTreeMap<_, _> = all().map(|i| (i.result.id, &i.op)).collect();
    let mut uses = BTreeMap::new();
    // Something other than a projection sees these.
    let mut whole = BTreeSet::new();
    for b in &f.blocks {
        let operands = b.instructions.iter().flat_map(|i| {
            let field = matches!(i.op, Op::Field(..));
            let used = ir::seq::operands(&i.op);
            used.into_iter().map(move |v| (v, field))
        });
        let exits = ir::seq::exit_uses(&b.terminator.as_ref().unwrap().kind);
        for (v, field) in operands.chain(exits.into_iter().map(|v| (v, false))) {
            *uses.entry(v).or_insert(0usize) += 1;
            if !field {
                whole.insert(v);
            }
        }
    }
    for (row, fields, source, index, value) in sites {
        let owners = fields.iter().filter(|(k, _)| row.owns(k.0));
        let mut homes = owners.map(|&(k, v)| match defs.get(&v) {
            Some(&&Op::Field(x, from)) if from == k && uses[&v] == 1 => Some(x),
            _ => None,
        });
        if let Some(Some(x)) = homes.next()
            && homes.all(|home| home == Some(x))
            && uses[&value] == 1
            && !whole.contains(&x)
            && matches!(defs.get(&x), Some(&&Op::Index(a, at)) if (a, at) == (source, index))
        {
            out.insert(x);
        }
    }
    out
}

/// The registers of a row without owners, tuples included. Such an element
/// needs no reference count and has the same depth as every other one.
fn append(
    p: &Program<Function>,
    regs: &BTreeMap<ValueId, Register>,
    ty: &IrTy,
    fields: &[(ir::FieldId, ValueId)],
) -> Option<Vec<(usize, ValueId)>> {
    let row = Row::of(p, ty).filter(|row| row.refs == 0)?;
    fields
        .iter()
        .map(|&(k, v)| {
            let kind = i64::from(row.kinds[k.0]);
            (kind != 0 && regs.get(&v)?.kind == kind).then_some((k.0, v))
        })
        .collect()
}

impl<M: Module> Slots<'_, '_, M> {
    /// Read all the original RHS registers (including NaN normalization)
    /// before committing even the first word of a swap.
    pub(super) fn store_fields(&mut self, store: &Store, ptr: Value) {
        let values: Vec<_> = store
            .writes
            .iter()
            .map(|&(k, v)| (k, self.read(v)))
            .collect();
        for (k, value) in values {
            self.body
                .b
                .ins()
                .store(MemFlagsData::trusted(), value, ptr, (k * 8) as i32);
        }
    }

    /// The buffer embeds the descriptor of `row` directly after its Header and
    /// keeps the depth of its elements the way the compiled code expects.
    pub(super) fn guard_buffer(&mut self, owner: Value, row: Row, fallback: Block) {
        use shiki_rt::layout::{DESC_ALIGN, DESC_DEPTH, H_DESC, LANE_WIDTH};
        self.guard_row(owner, row, true, fallback);
        // ROWS buffers own their payload and embed the descriptor directly
        // after the Header. Check its depth convention even for equal strides.
        let b = &mut self.body.b;
        let flags = MemFlagsData::trusted();
        let desc = b.ins().load(I64, flags, owner, H_DESC);
        let embedded = b.ins().iadd_imm_s(owner, i64::from(LANE_WIDTH));
        let buffer = b.ins().icmp(IntCC::Equal, desc, embedded);
        let depth = b.ins().uload8(I32, flags, desc, DESC_DEPTH);
        let matches = b
            .ins()
            .icmp_imm_s(IntCC::Equal, depth, i64::from(!row.dynamic_depth()));
        let alignment = b.ins().uload8(I32, flags, desc, DESC_ALIGN);
        let aligned = b.ins().icmp_imm_s(IntCC::Equal, alignment, 8);
        let ok = b.ins().band(buffer, matches);
        let ok = b.ins().band(ok, aligned);
        self.require(ok, fallback);
    }

    pub(super) fn direct_store(&mut self, store: &Store) -> Result<Block, Error> {
        let Store {
            source,
            index,
            result,
            row,
            view,
            token,
            ..
        } = *store;
        let Some(index) = index else {
            return self.direct_push(store);
        };
        if self.heap.is_some() {
            return self.heapless_store(store, index);
        }
        let fallback = self.body.b.create_block();
        let join = self.body.b.create_block();
        let at = self.read(index);
        let len = self.load(source, LEN, I64);
        let owner = self.load(source, OWNER, I64);
        let data = self.load(source, PTR, I64);
        let borrowed = self.load(source, BORROWED, I32);
        let kind = self.load(source, scalar::KIND, I32);
        let b = &mut self.body.b;
        let array = b.ins().icmp_imm_s(IntCC::Equal, kind, 4);
        let fits = b.ins().icmp(IntCC::UnsignedLessThan, at, len);
        let valid = b.ins().band(array, fits);
        self.require(valid, fallback);
        self.require(owner, fallback);
        self.guard_buffer(owner, row, fallback);
        let flags = MemFlagsData::trusted();
        if let Some(x) = view
            && !self.loans.contains(&x)
        {
            // The original Index retained the array for this row view.
            // Its only remaining uses are projections before the move, so
            // the array now pins it even if the uniqueness test fails.
            let h = self.load(x, OWNER, I64);
            let same = self.body.b.ins().icmp(IntCC::Equal, owner, h);
            self.require(same, fallback);
            self.body.helper("shiki_rt_release", &[self.counts, h]);
            let slot = self.address(x);
            let one = self.body.number(1);
            self.body.b.ins().store(flags, one, slot, BORROWED);
        }
        let unique = self.unique_buffer(owner, data, borrowed);
        let writable = self.writable(Lane::Row(row), owner, len, unique);
        self.require(writable, fallback);
        if let Some(x) = view {
            self.forget(x);
        }
        // A virtual parent never donates record storage. Its last projection
        // already handled the view owner, if any, in field_op.
        if let Some(t) = token.filter(|v| !self.fields.contains_key(v)) {
            self.transfer(&[], &[], 0, &[t], &[], &[])?;
        }
        let ptr = self.element(data, at, row);
        self.store_fields(store, ptr);
        self.forget(source);
        let dst = self.address(result);
        let zero = self.body.b.ins().iconst(I64, 0);
        self.fill(dst, 4, 0, zero, [owner, data, len]);
        self.body.b.ins().jump(join, &[]);
        self.body.b.switch_to_block(fallback);
        Ok(join)
    }

    /// The same in a function without a frame, whose owners are registers.
    fn heapless_store(&mut self, store: &Store, index: ValueId) -> Result<Block, Error> {
        debug_assert!(store.view.is_none() && store.token.is_none());
        let fallback = self.body.b.create_block();
        let join = self.body.b.create_block();
        let at = self.read(index);
        let [owner, data, len] = self.exclusive(store.source, fallback);
        let b = &mut self.body.b;
        let fits = b.ins().icmp(IntCC::UnsignedLessThan, at, len);
        let full = self.writable(Lane::Row(store.row), owner, len, fits);
        self.require(full, fallback);
        self.guard_buffer(owner, store.row, fallback);
        let ptr = self.element(data, at, store.row);
        self.store_fields(store, ptr);
        self.resized(store.source, store.result, [owner, data, len]);
        self.body.b.ins().jump(join, &[]);
        self.body.b.switch_to_block(fallback);
        Ok(join)
    }

    fn element(&mut self, data: Value, at: Value, row: Row) -> Value {
        let b = &mut self.body.b;
        let offset = b.ins().imul_imm_s(at, row.stride(true));
        b.ins().iadd(data, offset)
    }
}
