//! The value depth of records without a box (#1254).
//!
//! The runtime stops the constructor of a value that nests deeper than
//! [`crate::VALUE_DEPTH_LIMIT`]. A virtual record has no header that could keep
//! its depth, so its constructor looks at every opaque field instead: a field
//! below `levels` records, the new one included, may be that much less deep.
//!
//! Most fields need no code. Their type has a bound, or they come out of a
//! record that was no flatter and passed the same check. The others load the
//! depth from the header of their owner. Only a value close to the limit takes
//! the cold path, which then agrees with `depth` in memory.c to the level.
use super::*;
use direct::Pass;
use fields::{Fields, Shapes, children};

/// Far below the limit on every target, with room for the records around it.
const SHALLOW: usize = 200;
/// An option or a result adds one level to the depth of its owner.
const SLACK: usize = 2;
/// Enough to tell the levels of nested virtual records apart.
const MANY: usize = 16;

/// A field that a constructor has to look at.
#[derive(Clone, Copy, Debug)]
pub(super) struct Deep {
    /// Its first lane, with the owner.
    word: usize,
    pass: Pass,
    levels: usize,
}

impl Deep {
    /// The lanes behind `word` which the check reads: the owner, then the row
    /// of a value that can be packed, and the kinds of any other Slot. This is
    /// all that [`Slots::check_depth`] gets, and no call may leave them out.
    fn reads(self) -> &'static [usize] {
        match self.pass {
            Pass::Boxed(5) | Pass::RowVariant => &[0, 1],
            Pass::Slot => &[0, 1, 4],
            _ => &[0],
        }
    }
    /// The same as a set of words of the new record.
    pub(super) fn words(self) -> u32 {
        self.reads().iter().fold(0, |m, i| m | 1 << (self.word + i))
    }
}

pub(super) type Checks = BTreeMap<ValueId, Vec<Deep>>;

/// The greatest depth of any value of a type, unless it has no bound.
#[derive(Default)]
struct Bounds(BTreeMap<IrTy, Option<usize>>);

impl Bounds {
    fn of(&mut self, p: &Program<Function>, ty: &IrTy) -> Option<usize> {
        self.below(p, ty, &mut vec![])
    }
    fn below(&mut self, p: &Program<Function>, ty: &IrTy, above: &mut Vec<IrTy>) -> Option<usize> {
        let depth = match ty {
            IrTy::Unit
            | IrTy::Int
            | IrTy::Bool
            | IrTy::Char
            | IrTy::F64
            | IrTy::F32
            | IrTy::String
            | IrTy::StrView
            | IrTy::Octets => 0,
            IrTy::Array(item) | IrTy::Slice(item) => 1 + self.below(p, item, above)?,
            IrTy::Adt(id, args) => {
                if let Some(&known) = self.0.get(ty) {
                    return known;
                }
                if above.len() == MANY || above.contains(ty) {
                    return None;
                }
                let handle = match fields::slot(p, ty) {
                    // Nobody can look into a cell, so it is one level.
                    Some(Pass::Handle { len: false }) => return Some(1),
                    pass => matches!(pass, Some(Pass::Handle { .. })),
                };
                above.push(ty.clone());
                let mut inside = args.clone();
                // The trees of a container are as deep as their items.
                let fields: &mut dyn Iterator<Item = &ir::Field> = match &p.adts[id.0].shape {
                    _ if handle => &mut [].iter(),
                    Shape::Record(fields) => &mut fields.iter(),
                    Shape::Enum(cases) => &mut cases.iter().flat_map(|case| &case.1),
                };
                inside.extend(fields.map(|f| ir::subst(&f.ty, args)));
                let depths = inside.iter().map(|ty| self.below(p, ty, above));
                let deepest = depths.collect::<Option<Vec<_>>>();
                above.pop();
                // A named case also counts the record of its fields.
                let depth = deepest.map(|all| 3 + all.into_iter().max().unwrap_or(0));
                let depth = depth.filter(|&d| d <= SHALLOW);
                // A failure can be due to the types above.
                if depth.is_some() || above.is_empty() {
                    self.0.insert(ty.clone(), depth);
                }
                return depth;
            }
            // Closures and trait objects hide what they hold.
            _ => return None,
        };
        (depth <= SHALLOW).then_some(depth)
    }
}

/// Records which nothing reads but constructors of the same kind. They stay in
/// the program for the sake of their depth alone ([`split`]).
pub(super) fn unread(f: &Function) -> BTreeSet<ValueId> {
    let code = || f.blocks.iter().flat_map(|b| &b.instructions);
    let record = |i: &&Instruction| matches!(i.op, Op::Record(_));
    let mut out: BTreeSet<_> = code().filter(record).map(|i| i.result.id).collect();
    if out.is_empty() {
        return out;
    }
    for b in &f.blocks {
        for v in ir::seq::exit_uses(&b.terminator.as_ref().unwrap().kind) {
            out.remove(&v);
        }
    }
    loop {
        let read: Vec<_> = code()
            .filter(|i| !out.contains(&i.result.id))
            .flat_map(|i| ir::seq::operands(&i.op))
            .filter(|v| out.contains(v))
            .collect();
        if read.is_empty() {
            return out;
        }
        for v in read {
            out.remove(&v);
        }
    }
}

/// What the constructors of one function tell about the depth of its values.
struct Facts<'a> {
    p: &'a Program<Function>,
    defs: BTreeMap<ValueId, &'a Op>,
    /// A record around the value, by the levels between them, existed.
    held: BTreeMap<ValueId, usize>,
    /// The constructors around a value: block, position and levels.
    sites: BTreeMap<ValueId, Vec<(usize, usize, usize)>>,
    idom: Vec<Option<usize>>,
}

/// A record that only its constructor makes. The kernels of the containers
/// return tuples without a check.
fn declared(p: &Program<Function>, ty: &IrTy) -> bool {
    matches!(ty, IrTy::Adt(id, _) if !p.adts[id.0].has_reserved_name()) && Fields::of(p, ty).is_ok()
}

impl<'a> Facts<'a> {
    fn new(p: &'a Program<Function>, f: &'a Function) -> Self {
        let mut types = BTreeMap::new();
        let mut defs = BTreeMap::new();
        for b in &f.blocks {
            types.extend(b.params.iter().map(|d| (d.id, &d.ty)));
            for i in &b.instructions {
                types.insert(i.result.id, &i.result.ty);
                defs.insert(i.result.id, &i.op);
            }
        }
        let mut this = Self {
            p,
            defs,
            held: BTreeMap::new(),
            sites: BTreeMap::new(),
            idom: ir::split_dominators_with(&f.blocks, &[]),
        };
        for (b, block) in f.blocks.iter().enumerate() {
            for (at, i) in block.instructions.iter().enumerate() {
                if matches!(i.op, Op::Record(_)) && Fields::of(p, &i.result.ty).is_ok() {
                    this.around(i.result.id, (b, at), 1);
                }
            }
        }
        // Assume the best, until no edge disproves it.
        let mut explicit = BTreeMap::<ValueId, Vec<(usize, ValueId)>>::new();
        let mut implicit = BTreeSet::new();
        for (b, block) in f.blocks.iter().enumerate() {
            for (e, _) in map::edges(&block.terminator.as_ref().unwrap().kind) {
                let params = &f.blocks[e.target.0].params;
                let (payload, rest) = params.split_at(params.len() - e.args.len());
                implicit.extend(payload.iter().map(|d| d.id));
                for (d, &v) in rest.iter().zip(&e.args) {
                    explicit.entry(d.id).or_default().push((b, v));
                }
            }
            let handler = block.unwind.and_then(|h| f.blocks.get(h.0));
            implicit.extend(handler.iter().flat_map(|h| &h.params).map(|d| d.id));
        }
        implicit.extend(
            f.blocks
                .iter()
                .take(1)
                .flat_map(|b| &b.params)
                .map(|d| d.id),
        );
        explicit.retain(|v, _| !implicit.contains(v));
        this.held.extend(explicit.keys().map(|&v| (v, MANY)));
        let fields: Vec<_> = this
            .defs
            .iter()
            .filter_map(|(&d, op)| match op {
                Op::Field(v, _) if declared(p, types[v]) => Some((d, *v)),
                _ => None,
            })
            .collect();
        this.held.extend(fields.iter().map(|&(d, _)| (d, MANY)));
        loop {
            let mut changed = false;
            let mut set = |held: &mut BTreeMap<_, _>, v, levels| {
                changed |= held.insert(v, levels) != Some(levels);
            };
            for &(d, v) in &fields {
                let levels = (1 + this.levels(v)).min(MANY);
                set(&mut this.held, d, levels);
            }
            for (&d, edges) in &explicit {
                let levels = edges.iter().map(|&(b, v)| this.known(v, (b, usize::MAX)));
                let levels = levels.min().unwrap_or(0);
                set(&mut this.held, d, levels);
            }
            if !changed {
                return this;
            }
        }
    }

    fn levels(&self, v: ValueId) -> usize {
        self.held.get(&v).copied().unwrap_or(0)
    }

    /// Remember that the constructor at `site` puts `levels` around the fields
    /// of `v`, as far as they are in front of us.
    fn around(&mut self, v: ValueId, site: (usize, usize), levels: usize) {
        if levels > MANY {
            return;
        }
        if let Some(&Op::Record(fields)) = self.defs.get(&v).as_ref() {
            for &(_, x) in fields {
                let all = self.sites.entry(x).or_default();
                all.push((site.0, site.1, levels));
                self.around(x, site, levels + 1);
            }
        }
    }

    /// How many levels around `v` have passed a check in front of `at`.
    fn known(&self, v: ValueId, (block, at): (usize, usize)) -> usize {
        let before = |b: usize| {
            let mut node = 2 * block;
            loop {
                match self.idom[node] {
                    _ if node == 2 * b + 1 => return true,
                    Some(up) if up != node => node = up,
                    _ => return false,
                }
            }
        };
        let sites = self.sites.get(&v).into_iter().flatten();
        sites
            .filter(|&&(b, i, _)| if b == block { i < at } else { before(b) })
            .map(|&(_, _, levels)| levels)
            .fold(self.levels(v), usize::max)
    }

    fn walk(
        &self,
        bounds: &mut Bounds,
        ty: &IrTy,
        value: Option<ValueId>,
        site: (usize, usize),
        (start, levels): (usize, usize),
        out: &mut Vec<Deep>,
    ) {
        let Ok(shape) = Fields::of(self.p, ty) else {
            return;
        };
        let fields = match value.and_then(|v| self.defs.get(&v)) {
            Some(Op::Record(fields)) => &fields[..],
            _ => &[],
        };
        for (k, (ty, nested)) in children(self.p, ty).into_iter().enumerate() {
            let operand = fields.iter().find(|(f, _)| f.0 == k).map(|f| f.1);
            if operand.is_some_and(|v| self.known(v, site) >= levels)
                || bounds.of(self.p, &ty).is_some()
            {
                continue;
            }
            let word = start + shape.range(k).unwrap().start;
            if nested {
                self.walk(bounds, &ty, operand, site, (word, levels + 1), out);
            } else if let Some(pass) = fields::leaf(self.p, &ty).filter(|pass| pass.owner()) {
                out.push(Deep { word, pass, levels });
            }
        }
    }
}

/// What the constructor of every record in `virtuals` has to look at.
pub(super) fn checks(
    p: &Program<Function>,
    f: &Function,
    virtuals: impl Fn(ValueId) -> bool,
) -> Checks {
    let mut bounds = Bounds::default();
    let code = f.blocks.iter().flat_map(|b| &b.instructions);
    let deep: BTreeSet<_> = code
        .filter(|i| matches!(i.op, Op::Record(_)) && virtuals(i.result.id))
        .filter(|i| bounds.of(p, &i.result.ty).is_none())
        .map(|i| i.result.id)
        .collect();
    let mut out = Checks::new();
    if deep.is_empty() {
        return out;
    }
    let facts = Facts::new(p, f);
    for (b, block) in f.blocks.iter().enumerate() {
        for (at, i) in block.instructions.iter().enumerate() {
            let id = i.result.id;
            if deep.contains(&id) && facts.idom[2 * b].is_some() {
                let mut all = vec![];
                let ty = &i.result.ty;
                facts.walk(&mut bounds, ty, Some(id), (b, at), (0, 1), &mut all);
                if !all.is_empty() {
                    out.insert(id, all);
                }
            }
        }
    }
    out
}

/// The virtual records of `shapes` with a check.
pub(super) fn of(p: &Program<Function>, f: &Function, shapes: &Shapes) -> Checks {
    checks(p, f, |v| shapes.get(&v).is_some_and(|s| !s.scalar()))
}

impl<M: Module> Slots<'_, '_, M> {
    /// Stop in front of the constructor `d` if its value would be too deep.
    /// Nothing has moved into the record yet.
    pub(super) fn check_depth(
        &mut self,
        d: &ir::core::Definition,
        lanes: &[Value],
        failure: Block,
    ) -> Result<(), Error> {
        let Some(deep) = self.depths.get(&d.id).cloned() else {
            return Ok(());
        };
        let trap = self.body.b.create_block();
        self.body.b.set_cold_block(trap);
        for field in deep {
            // The option is one level above its owner.
            let above = field.levels + usize::from(matches!(field.pass, Pass::Niche(_)));
            let limit = (crate::VALUE_DEPTH_LIMIT - above) as i64;
            let reads = field.reads().iter().map(|i| lanes[field.word + i]);
            let lanes: Vec<_> = reads.collect();
            let b = &mut self.body.b;
            let [full, next] = [(); 2].map(|()| b.create_block());
            // A value without a header has two levels at most.
            b.ins().brif(lanes[0], full, &[], next, &[]);
            b.switch_to_block(full);
            let depth = self.header_depth(lanes[0]);
            let b = &mut self.body.b;
            // The others own a packed row or wrap their owner.
            let exact = lanes.len() == 1;
            let most = if exact { limit } else { limit - SLACK as i64 };
            let over = b.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, depth, most);
            if exact {
                b.ins().brif(over, trap, &[], next, &[]);
            } else {
                let near = b.create_block();
                b.set_cold_block(near);
                b.ins().brif(over, near, &[], next, &[]);
                b.switch_to_block(near);
                let depth = self.exact_depth(&lanes, depth);
                let b = &mut self.body.b;
                let over = b.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, depth, limit);
                b.ins().brif(over, trap, &[], next, &[]);
            }
            self.body.b.switch_to_block(next);
        }
        self.depth_trap(d, trap, failure)
    }

    /// The same for `Some(box)`, where `owner` is the box.
    pub(super) fn check_niche(
        &mut self,
        d: &ir::core::Definition,
        owner: Value,
        failure: Block,
    ) -> Result<(), Error> {
        let depth = self.header_depth(owner);
        let b = &mut self.body.b;
        let [trap, next] = [(); 2].map(|()| b.create_block());
        b.set_cold_block(trap);
        let limit = crate::VALUE_DEPTH_LIMIT as i64 - 1;
        let over = b.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, depth, limit);
        b.ins().brif(over, trap, &[], next, &[]);
        b.switch_to_block(next);
        self.depth_trap(d, trap, failure)
    }

    /// Fill `trap`, and continue where the code stopped.
    fn depth_trap(
        &mut self,
        d: &ir::core::Definition,
        trap: Block,
        failure: Block,
    ) -> Result<(), Error> {
        let next = self.body.b.current_block().unwrap();
        self.body.b.switch_to_block(trap);
        let message = b"value depth limit exceeded";
        let code = abi::TrapCode::ValueDepth as i64;
        let site = self.body.site(d.span, 0, code, &[], message)?;
        self.operation(site, 30);
        self.body.b.ins().jump(failure, &[]);
        self.body.b.switch_to_block(next);
        Ok(())
    }

    fn header_depth(&mut self, owner: Value) -> Value {
        let b = &mut self.body.b;
        // `depth` shares this word with the 8 bits of `layout`.
        let at = shiki_rt::layout::H_TAG + 4;
        let word = b.ins().load(I32, MemFlagsData::new(), owner, at);
        if cfg!(target_endian = "little") {
            b.ins().band_imm_u(word, 0xff_ffff)
        } else {
            b.ins().ushr_imm_u(word, 8)
        }
    }

    /// `composite_depth` of the runtime for a value near the limit. Such an
    /// owner is no literal, no pair of floats and no text. `lanes` are those
    /// of [`Deep::reads`].
    fn exact_depth(&mut self, lanes: &[Value], owner: Value) -> Value {
        use shiki_rt::layout::{DESC_DEPTH, H_DESC, ROWS, STORAGE};
        const RECORD: i64 = 5;
        const NICHE: i64 = 12;
        let flags = MemFlagsData::new();
        let b = &mut self.body.b;
        let desc = b.ins().load(I64, flags, lanes[0], H_DESC);
        let storage = b.ins().uload8(I32, flags, desc, STORAGE);
        let mut row = b.ins().icmp_imm_s(IntCC::Equal, storage, i64::from(ROWS));
        let mut more = None;
        if let Some(&kinds) = lanes.get(2) {
            let kind = b.ins().ireduce(I32, kinds);
            let inner = b.ins().ushr_imm_u(kinds, 32);
            let inner = b.ins().ireduce(I32, inner);
            // `NICHE_OPT`, `NICHE_OK` and `NICHE_ERR` add a level to `inner`.
            let niche = b.ins().iadd_imm_s(kind, -NICHE);
            let niche = b.ins().icmp_imm_s(IntCC::UnsignedLessThan, niche, 3);
            let kind = b.ins().select(niche, inner, kind);
            // An array of rows has the depth of its header.
            let variant = b.ins().iadd_imm_s(kind, -RECORD);
            let item = b.ins().icmp_imm_s(IntCC::UnsignedLessThan, variant, 2);
            row = b.ins().band(row, item);
            more = Some(b.ins().uextend(I32, niche));
        }
        let [packed, dynamic, done] = [(); 3].map(|()| b.create_block());
        for block in [packed, dynamic, done] {
            b.set_cold_block(block);
        }
        let depth = b.append_block_param(done, I32);
        b.ins().brif(row, packed, &[], done, &[owner.into()]);
        b.switch_to_block(packed);
        let fixed = b.ins().uload8(I32, flags, desc, DESC_DEPTH);
        b.ins().brif(fixed, done, &[fixed.into()], dynamic, &[]);
        b.switch_to_block(dynamic);
        // Such a row keeps its depth behind the payload.
        let stride = b.ins().uload16(I64, flags, desc, 0);
        let end = b.ins().iadd(lanes[1], stride);
        let last = b.ins().load(I32, flags, end, -4);
        b.ins().jump(done, &[last.into()]);
        b.switch_to_block(done);
        match more {
            Some(more) => b.ins().iadd(depth, more),
            None => depth,
        }
    }
}
