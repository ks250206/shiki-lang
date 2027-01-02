//! Dedicated paths for frequent `shiki_rt_value` operations (Issue #611).
//!
//! `shiki_rt_value` decodes a Site, then finds the operation and the layout of
//! its operands again at run time. The verified Core types already fix both for
//! the operations below, so CLIF computes the address of the projected Slot and
//! a small helper only copies it and keeps the reference counts and `Counts`.
//! Results without an owner need no helper at all. Every case not proven here,
//! including each failure, keeps the generic call.
use super::*;
use cranelift_codegen::ir::condcodes::FloatCC;

/// The type of a reference in a record that a loop copy keeps in registers.
/// It stays in its array: the copy neither loads nor stores it.
pub(super) const IN_ROW: Type = cranelift_codegen::ir::types::INVALID;

// Slot kinds of `memory.c`.
const CLOSURE: i64 = 8;
const TAG: i64 = 10;
const INLINE: i64 = 11;
const NICHE_OPT: i64 = 12;

/// The dedicated path of one instruction. [`Facts`] plans the Slots of a frame
/// from the same decision that [`Slots::dedicated`] follows (#609).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Route {
    /// Move the environment of a closure.
    Closure,
    /// Copy a child Slot of a record or an environment.
    Project,
    /// Move a child out of a record, or keep the storage of a dead one.
    Take,
    /// Copy an element of an array which stores Slots.
    Index,
    /// Equality of two strings.
    TextEq,
    /// Three-way order of two scalars.
    Order,
    /// `char.from`.
    Char,
    /// A variant without an owner, maybe with one scalar payload.
    Variant,
}

impl Route {
    pub fn of(
        p: &Program<Function>,
        plan: &abi::Frame,
        regs: &BTreeMap<ValueId, scalar::Register>,
        complex: &BTreeSet<ValueId>,
        i: &Instruction,
        step: &abi::Step,
    ) -> Option<Self> {
        use ir::intrinsic::Intrinsic::{CharFrom, ValueCmp, ValueEq};
        if (step.take || step.acquire.is_some())
            && plan.rc_elision
            && matches!(i.op, Op::Field(x, _) if !complex.contains(&x))
            && Self::child(p, plan, i).is_some()
        {
            return Some(Self::Take);
        }
        // Only the generic operations keep or take a reuse token (#617), or
        // move a child out of its container (#659), where no type names both.
        if step.acquire.is_some() || step.consume.is_some() || step.take {
            return None;
        }
        let d = i.result.id;
        // The environment changes its kind, never its payload.
        if let Op::Closure(_, env) = i.op
            && plan.rc_elision
            && step.args.contains(&Action::Move(env))
        {
            return Some(Self::Closure);
        }
        // The same for the last field of a record which may be compact.
        if step.last_projection
            && matches!(i.op, Op::Field(_, k) if k.0 < 8)
            && matches!(i.result.ty, IrTy::Adt(..))
            && plan.values[&i.result.id] == Repr::BoxedAdt
            && Self::child(p, plan, i).is_none()
        {
            return None;
        }
        // A consumed operand needs the ordinary commit after the operation.
        if step.args.iter().any(|a| matches!(a, Action::Move(_))) {
            return None;
        }
        let all = |args: &[ValueId], repr| args.iter().all(|v| plan.values[v] == repr);
        Some(match &i.op {
            // Boxed records and environments keep their children in
            // `owner->fields`, and `ptr` equals that address, for an inline
            // payload (#606) as well as for a separate one. Enums may be
            // stored inline, and a complex pair has no child Slots.
            Op::Field(x, _) | Op::Capture(x, _)
                if matches!(plan.values[x], Repr::BoxedAdt | Repr::Environment)
                    && !complex.contains(x)
                    && !regs.contains_key(&d) =>
            {
                Self::Project
            }
            Op::Index(..)
                if !regs.contains_key(&d) && slots(p, &i.result.ty) && !record(p, &i.result.ty) =>
            {
                Self::Index
            }
            Op::Intrinsic(ValueEq, args) if all(args, Repr::String) => Self::TextEq,
            Op::Intrinsic(ValueCmp, args) if args.iter().all(|v| regs.contains_key(v)) => {
                Self::Order
            }
            Op::Intrinsic(CharFrom, _) if regs.contains_key(&d) => Self::Char,
            Op::Variant(_, args) => {
                let repr = plan.values[&d];
                let built = match args.as_slice() {
                    // Boxed empty variants use static Headers in the Site pool.
                    [] => repr.is_unboxed_option_or_result(),
                    [x] => {
                        repr.is_unboxed_option_or_result()
                            && repr != Repr::NicheOption
                            && regs.contains_key(x)
                    }
                    _ => false,
                };
                return built.then_some(Self::Variant);
            }
            _ => return None,
        })
    }

    /// The layout of an owned field of a record which can be compact (#1245).
    fn child(p: &Program<Function>, plan: &abi::Frame, i: &Instruction) -> Option<direct::Pass> {
        let Op::Field(x, k) = i.op else { return None };
        let owned = matches!(
            i.result.ty,
            IrTy::Array(_) | IrTy::String | IrTy::Octets | IrTy::Adt(..)
        );
        if !owned || k.0 >= 8 || plan.values[&x] != Repr::BoxedAdt {
            return None;
        }
        heap::pass(p, &i.result.ty, plan.values[&i.result.id]).filter(|pass| {
            use direct::Pass::{Boxed, RowVariant, View};
            matches!(pass, View(_) | Boxed(_) | RowVariant)
        })
    }

    /// Scalar operands whose Slots this path writes. Every other scalar stays
    /// in its register, the result included.
    pub fn spills(self, i: &Instruction) -> Vec<ValueId> {
        match (self, &i.op) {
            // For the generic operation behind the cold path.
            (Self::Index, Op::Index(_, at)) => vec![*at],
            (Self::Char, Op::Intrinsic(_, args)) => args.clone(),
            _ => vec![],
        }
    }
}

/// The route of every instruction of `f`, per block.
pub(super) fn routes(
    p: &Program<Function>,
    f: &Function,
    plan: &abi::Frame,
    regs: &BTreeMap<ValueId, scalar::Register>,
    complex: &BTreeSet<ValueId>,
) -> Vec<Vec<Option<Route>>> {
    f.blocks
        .iter()
        .zip(&plan.blocks)
        .map(|(block, bp)| {
            let steps = block.instructions.iter().zip(&bp.steps);
            steps
                .map(|(i, step)| Route::of(p, plan, regs, complex, i, step))
                .collect()
        })
        .collect()
}

impl<M: Module> Slots<'_, '_, M> {
    /// Emit `i` without the generic dispatch when its types allow it. On
    /// `false` nothing was emitted.
    pub(super) fn dedicated(
        &mut self,
        p: &Program<Function>,
        i: &Instruction,
        step: &abi::Step,
        plan: &abi::Frame,
        failure: Block,
    ) -> Result<bool, Error> {
        let Some(route) = Route::of(p, plan, &self.regs, &self.complex, i, step) else {
            return Ok(false);
        };
        let d = i.result.id;
        match (route, &i.op) {
            (Route::Closure, &Op::Closure(id, env)) => {
                let (src, out) = (self.address(env), self.address(d));
                let word = self.body.b.ins().iconst(I64, id.0 as i64);
                let b = &mut self.body.b;
                let flags = MemFlagsData::new();
                let [owner, ptr, len] = [scalar::OWNER, scalar::PTR, scalar::LEN]
                    .map(|offset| b.ins().load(I64, flags, src, offset));
                let borrowed = b.ins().load(I32, flags, src, scalar::BORROWED);
                let zero = b.ins().iconst(I64, 0);
                b.ins().store(flags, zero, src, scalar::OWNER);
                self.fill(out, CLOSURE, 0, word, [owner, ptr, len]);
                let b = &mut self.body.b;
                b.ins().store(flags, borrowed, out, scalar::BORROWED);
            }
            (Route::Project, &(Op::Field(x, k) | Op::Capture(x, k))) => {
                // A container around the record keeps its child. See
                // `local_borrows`.
                if self.loans.contains(&d)
                    && step.last_projection
                    && let Some(pass) = Route::child(p, plan, i)
                {
                    let lanes = self.heap_field(x, k.0, pass);
                    self.forget(x);
                    let out = self.address(d);
                    self.materialize(out, pass, &lanes)?;
                    self.mark_loan(d, out);
                    return Ok(true);
                }
                if !step.last_projection
                    && matches!(i.op, Op::Field(..))
                    && let Some(pass @ (direct::Pass::View(3 | 15) | direct::Pass::Boxed(5))) =
                        heap::pass(p, &i.result.ty, plan.values[&d])
                {
                    let lanes = self.heap_field(x, k.0, pass);
                    if !self.loans.contains(&d) {
                        self.retain_owner(lanes[0]);
                    }
                    let out = self.address(d);
                    let zero = self.body.b.ins().iconst(I64, 0);
                    let kind = match pass {
                        direct::Pass::View(k) => k,
                        _ => 5,
                    };
                    self.fill(out, kind, 0, zero, [lanes[0], lanes[1], lanes[2]]);
                    self.mark_loan(d, out);
                    return Ok(true);
                }
                // The box dies here, so its child need not become shared.
                let join = if self.rc
                    && step.last_projection
                    && let Some(pass) = Route::child(p, plan, i)
                    && !self.loans.contains(&d)
                {
                    Some(self.move_child(x, k.0, d, pass, step)?)
                } else {
                    None
                };
                let src = self.field_address(x, k.0);
                // Same rule as operation 11: a dead aggregate must not keep
                // the projected value shared.
                let last = self.rc && step.last_projection;
                self.project(d, src, last.then_some(x));
                if let Some(join) = join {
                    self.body.b.ins().jump(join, &[]);
                    self.body.b.switch_to_block(join);
                }
            }
            (Route::Take, &Op::Field(x, k)) => {
                if self.loans.contains(&d) || self.loans.contains(&x) {
                    return Ok(false);
                }
                let pass = Route::child(p, plan, i).unwrap();
                let join = self.move_child(x, k.0, d, pass, step)?;
                let repr = plan.values[&d];
                let status = self.value(p, i, step, repr, vec![x])?;
                self.body.b.ins().brif(status, failure, &[], join, &[]);
                self.body.b.switch_to_block(join);
            }
            (Route::Index, &Op::Index(x, at)) => {
                let index = self.read(at);
                let b = &mut self.body.b;
                let (fast, join) = (b.create_block(), b.create_block());
                let slow = b.create_block();
                b.set_cold_block(slow);
                if self.proofs.in_bounds.contains(&d) {
                    self.elided.0 += 1;
                    self.body.b.ins().jump(fast, &[]);
                } else {
                    let len = self.load(x, scalar::LEN, I64);
                    let b = &mut self.body.b;
                    let fits = b.ins().icmp(IntCC::UnsignedLessThan, index, len);
                    b.ins().brif(fits, fast, &[], slow, &[]);
                }
                self.body.b.switch_to_block(slow);
                self.spill(at);
                let dst = self.map.slot(d);
                let site = self.site(i.result.span, dst, 0, &[x, at], &[])?;
                let status = self.operation(site, 15);
                self.body.b.ins().brif(status, failure, &[], join, &[]);
                self.body.b.switch_to_block(fast);
                let (out, src) = (self.address(d), self.address(x));
                let frame = self.projection_frame(d);
                self.body
                    .helper("shiki_rt_index", &[frame, out, src, index]);
                self.body.b.ins().jump(join, &[]);
                self.body.b.switch_to_block(join);
            }
            (Route::TextEq, Op::Intrinsic(_, args)) => {
                let (x, y) = (self.address(args[0]), self.address(args[1]));
                let equal = self.body.helper("shiki_rt_text_eq", &[x, y]).unwrap();
                self.define(d, equal);
            }
            (Route::Order, Op::Intrinsic(_, args)) => {
                let [x, y] = [args[0], args[1]].map(|v| self.order_key(v));
                let b = &mut self.body.b;
                let more = b.ins().icmp(IntCC::SignedGreaterThan, x, y);
                let less = b.ins().icmp(IntCC::SignedLessThan, x, y);
                let (more, less) = (b.ins().uextend(I64, more), b.ins().uextend(I64, less));
                let order = b.ins().isub(more, less);
                self.define(d, order);
            }
            (Route::Char, Op::Intrinsic(_, args)) => {
                let x = self.read(args[0]);
                let b = &mut self.body.b;
                let high = b.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, x, 0x10ffff);
                let offset = b.ins().iadd_imm_s(x, -0xd800);
                let surrogate = b.ins().icmp_imm_s(IntCC::UnsignedLessThan, offset, 0x800);
                let bad = b.ins().bor(high, surrogate);
                let ok = self.cold(bad);
                self.spill(args[0]);
                // The operation fails before it writes. Its destination may
                // have no Slot, so name the operand instead.
                let dst = self.map.get(d).unwrap_or(self.map.slot(args[0]));
                let site = self.site(i.result.span, dst, 0, args, &[])?;
                self.operation(site, 37);
                self.body.b.ins().jump(failure, &[]);
                self.body.b.switch_to_block(ok);
                self.define(d, x);
            }
            (Route::Variant, Op::Variant(tag, args)) => {
                let IrTy::Adt(id, _) = i.result.ty else {
                    unreachable!()
                };
                let out = self.address(d);
                let zero = self.body.b.ins().iconst(I64, 0);
                if plan.values[&d] == Repr::NicheOption {
                    self.fill(out, NICHE_OPT, 0, zero, [zero; 3]);
                    return Ok(true);
                }
                let mut name = variant_name(p, id, tag.0).to_vec();
                name.push(0);
                let name = self.body.data(name)?;
                let word = self.body.b.ins().iconst(I64, tag.0 as i64);
                let (kind, inner, bits) = match args.first() {
                    None => (TAG, 0, zero),
                    Some(&x) => {
                        let mut bits = self.read(x);
                        if self.body.b.func.dfg.value_type(bits) != I64 {
                            let flags = MemFlagsData::new();
                            bits = self.body.b.ins().bitcast(I64, flags, bits);
                        }
                        (INLINE, self.regs[&x].kind, bits)
                    }
                };
                self.fill(out, kind, inner, word, [zero, name, bits]);
            }
            _ => unreachable!("route of another operation"),
        }
        Ok(true)
    }

    /// Move field `k` out of a compact record that nobody else can see, as
    /// `take_field` does, and continue in the returned block. Then a dead
    /// record is a token, or free. Every other record continues here.
    fn move_child(
        &mut self,
        x: ValueId,
        k: usize,
        d: ValueId,
        pass: direct::Pass,
        step: &abi::Step,
    ) -> Result<Block, Error> {
        use shiki_rt::layout::{H_DESC, STORAGE, TYPED};
        let b = &mut self.body.b;
        let (slow, join) = (b.create_block(), b.create_block());
        b.set_cold_block(slow);
        let owner = self.load(x, scalar::OWNER, I64);
        let borrowed = self.load(x, scalar::BORROWED, I32);
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        let desc = b.ins().load(I64, flags, owner, H_DESC);
        let storage = b.ins().uload8(I32, flags, desc, STORAGE);
        let typed = b.ins().icmp_imm_s(IntCC::Equal, storage, i64::from(TYPED));
        let owned = b.ins().icmp_imm_s(IntCC::Equal, borrowed, 0);
        let valid = b.ins().band(typed, owned);
        self.require(valid, slow);
        let strong = self.strong(owner);
        let unique = self.body.b.ins().icmp_imm_s(IntCC::Equal, strong, 1);
        self.require(unique, slow);
        let lanes = self.heap_field(x, k, pass);
        let fields = self.load(x, scalar::PTR, I64);
        let b = &mut self.body.b;
        let zero = b.ins().iconst(I64, 0);
        b.ins().store(flags, zero, fields, 8 * k as i32);
        let out = self.address(d);
        self.materialize(out, pass, &lanes)?;
        if let Some(t) = step.acquire {
            let at = self.address(x);
            let n = self.body.number(t.fields);
            self.body.helper("shiki_rt_detach", &[self.frame, at, n]);
        } else if step.last_projection {
            self.body.helper("shiki_rt_release", &[self.counts, owner]);
            self.forget(x);
        }
        self.body.b.ins().jump(join, &[]);
        self.body.b.switch_to_block(slow);
        Ok(join)
    }

    /// A word whose signed order is the order of `value_compare`. For F64 that
    /// is `cmp_f64`: -0.0 is below 0.0, and all NaNs are equal and greatest.
    fn order_key(&mut self, id: ValueId) -> Value {
        let x = self.read(id);
        let b = &mut self.body.b;
        if b.func.dfg.value_type(x) == I64 {
            return x;
        }
        let bits = b.ins().bitcast(I64, MemFlagsData::new(), x);
        let sign = b.ins().sshr_imm_u(bits, 63);
        let magnitude = b.ins().ushr_imm_u(sign, 1);
        let key = b.ins().bxor(bits, magnitude);
        let nan = b.ins().fcmp(FloatCC::Unordered, x, x);
        let top = b.ins().iconst(I64, i64::MAX);
        b.ins().select(nan, top, key)
    }

    /// Write all of an unowned destination Slot, as `*out = (Slot){...}` does.
    /// An earlier occupant may have left any bits there (#609).
    pub(super) fn fill(
        &mut self,
        out: Value,
        kind: i64,
        inner: i64,
        word: Value,
        rest: [Value; 3],
    ) {
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        // `kind` is followed by `borrowed`, and `inner` by padding.
        for (value, offset) in [(kind, scalar::KIND), (inner, scalar::INNER)] {
            let low = b.ins().iconst(I32, value);
            let high = b.ins().iconst(I32, 0);
            b.ins().store(flags, low, out, offset);
            b.ins().store(flags, high, out, offset + 4);
        }
        b.ins().store(flags, word, out, 0);
        for (value, offset) in rest
            .into_iter()
            .zip([scalar::OWNER, scalar::PTR, scalar::LEN])
        {
            b.ins().store(flags, value, out, offset);
        }
    }

    pub(super) fn mark_loan(&mut self, id: ValueId, out: Value) {
        if self.loans.contains(&id) {
            let one = self.body.number(1);
            self.body
                .b
                .ins()
                .store(MemFlagsData::new(), one, out, scalar::BORROWED);
        }
    }

    fn projection_frame(&mut self, id: ValueId) -> Value {
        if self.loans.contains(&id) {
            self.body.b.ins().iconst(self.body.ptr, 0)
        } else {
            self.frame
        }
    }

    fn project(&mut self, dst: ValueId, src: Value, last: Option<ValueId>) {
        let out = self.address(dst);
        let source = match last {
            Some(x) => self.address(x),
            None => self.body.b.ins().iconst(self.body.ptr, 0),
        };
        let frame = self.projection_frame(dst);
        self.body
            .helper("shiki_rt_project", &[frame, out, src, source]);
    }
}

/// Whether arrays of `ty` normally store one Slot per element. Options and
/// complex numbers have packed columns, so skip the check of their stride.
fn slots(p: &Program<Function>, ty: &IrTy) -> bool {
    !matches!(ty, IrTy::Adt(id, _)
        if p.adts[id.0].item.name == "@Complex" || abi::is_builtin_option_adt(&p.adts[id.0]))
}

fn record(p: &Program<Function>, ty: &IrTy) -> bool {
    matches!(ty, IrTy::Adt(id, _) if matches!(p.adts[id.0].shape, Shape::Record(_))
        && p.adts[id.0].item.name != "@Complex")
}

// Snapshot scalar fields at Index, even when a later branch chooses
// which one to read. Projection-only reads of other fields may retain a
// view unless a write or a call passing the array can see it live.
// All escaping or mutable cases use the detaching runtime path.
#[derive(Default)]
pub(super) struct Reads {
    pub scalar: BTreeMap<ValueId, Vec<(ValueId, usize)>>,
    /// Child records of such a row, or of a child, of which only fields are
    /// read as well. Their scalars are part of the same snapshot.
    pub children: BTreeMap<ValueId, Vec<(ValueId, usize)>>,
    pub loaded: BTreeSet<ValueId>,
    pub views: BTreeMap<ValueId, usize>,
    pub tuples: BTreeMap<ValueId, usize>,
}

// Follow a small direct call chain (e.g. shading a selected sphere). The
// callee may project children or forward the row to another such callee.
// Any escape, block argument, recursion beyond the budget, or unknown use
// requires a detached value. The row view owns a reference throughout.
fn projection_call(p: &Program<Function>, op: &Op, v: ValueId, budget: &mut usize) -> bool {
    let Op::Call {
        target: Callee::Direct(id),
        args,
        ..
    } = op
    else {
        return false;
    };
    let f = &p.functions[id.0];
    if f.declaration.is_some()
        || f.lifted.is_some()
        || f.blocks.is_empty()
        || f.blocks[0].params.len() != args.len()
        || f.prelude_item().is_some()
    {
        return false;
    }
    for (&arg, param) in args.iter().zip(&f.blocks[0].params) {
        if v != arg {
            continue;
        }
        for b in &f.blocks {
            let Some(remaining) = budget.checked_sub(b.instructions.len() + 1) else {
                return false;
            };
            *budget = remaining;
            if ir::seq::exit_uses(&b.terminator.as_ref().unwrap().kind).contains(&param.id) {
                return false;
            }
            for i in &b.instructions {
                if !matches!(i.op, Op::Field(..))
                    && ir::seq::operands(&i.op).contains(&param.id)
                    && !projection_call(p, &i.op, param.id, budget)
                {
                    return false;
                }
            }
        }
    }
    true
}

/// The records inside the elements in `rows` of which only fields are read,
/// for elements without any other use. They need no reference of their own.
fn nested_rows(
    p: &Program<Function>,
    f: &Function,
    regs: &BTreeMap<ValueId, scalar::Register>,
    rows: &BTreeMap<ValueId, (ValueId, usize)>,
) -> BTreeSet<ValueId> {
    let mut parents = BTreeMap::new();
    let mut invalid = BTreeSet::new();
    for b in &f.blocks {
        for i in &b.instructions {
            match i.op {
                Op::Field(..) if regs.contains_key(&i.result.id) => {}
                Op::Field(x, _) if named(p, &i.result.ty).is_some() => {
                    parents.insert(i.result.id, x);
                }
                _ => invalid.extend(ir::seq::operands(&i.op)),
            }
        }
        invalid.extend(ir::seq::exit_uses(&b.terminator.as_ref().unwrap().kind));
    }
    // One other use of a child or of its parent needs the whole element.
    let mut pending: Vec<_> = invalid.iter().copied().collect();
    while let Some(v) = pending.pop() {
        if let Some(&x) = parents.get(&v)
            && invalid.insert(x)
        {
            pending.push(x);
        }
    }
    let inside = |mut v: ValueId| {
        while let Some(&x) = parents.get(&v) {
            if invalid.contains(&v) {
                return false;
            }
            v = x;
        }
        rows.contains_key(&v) && !invalid.contains(&v)
    };
    parents.keys().copied().filter(|&v| inside(v)).collect()
}

/// The fields of an ordinary record.
fn named<'a>(p: &'a Program<Function>, ty: &IrTy) -> Option<&'a [ir::Field]> {
    let IrTy::Adt(id, _) = ty else { return None };
    let adt = &p.adts[id.0];
    let Shape::Record(fields) = &adt.shape else {
        return None;
    };
    let plain = !adt.has_reserved_name()
        && !fields
            .iter()
            .any(|f| matches!(f.item.name.as_str(), "0" | "@inner"));
    plain.then_some(fields)
}

// Snapshot both indexed tuples in registers at their original bounds
// checks. The snapshots live only in this block and never escape to a
// call, an edge or a second consumer. Floats need IEEE equality.
fn tuple_reads(
    p: &Program<Function>,
    f: &Function,
    regs: &BTreeMap<ValueId, scalar::Register>,
    reads: &mut Reads,
) {
    use ir::intrinsic::Intrinsic::ValueEq;
    let mut candidates = BTreeMap::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        for i in &b.instructions {
            if let Op::Index(_, index) = i.op
                && regs.contains_key(&index)
                && let IrTy::Adt(id, _) = &i.result.ty
                && p.adts[id.0].item.name == shiki_syntax::TUPLE
                && let Some(row) = version::Row::of(p, &i.result.ty)
                && row.kinds[..row.count]
                    .iter()
                    .all(|k| matches!(k, 1 | 2 | 35))
            {
                candidates.insert(i.result.id, (bi, row.count, 0usize));
            }
        }
    }
    if candidates.is_empty() {
        return;
    }
    let mut count = |v| {
        if let Some((_, _, n)) = candidates.get_mut(&v) {
            *n += 1;
        }
    };
    for b in &f.blocks {
        for i in &b.instructions {
            ir::opt::visit_op_values(&i.op, &mut count);
        }
        ir::opt::visit_exit_values(&b.terminator.as_ref().unwrap().kind, &mut count);
    }
    for (bi, b) in f.blocks.iter().enumerate() {
        for i in &b.instructions {
            if let Op::Intrinsic(ValueEq, args) = &i.op
                && let [x, y] = args.as_slice()
                && let Some(&(block, n, 1)) = candidates.get(x)
                && block == bi
                && candidates.get(y) == Some(&(bi, n, 1))
            {
                reads.tuples.insert(*x, n);
                reads.tuples.insert(*y, n);
                reads.loaded.insert(i.result.id);
            }
        }
    }
}

pub(super) fn projections(
    p: &Program<Function>,
    f: &Function,
    regs: &BTreeMap<ValueId, scalar::Register>,
) -> Reads {
    let mut reads = Reads::default();
    tuple_reads(p, f, regs, &mut reads);
    let mut arrays = BTreeMap::new();
    for i in f.blocks.iter().flat_map(|b| &b.instructions) {
        // A tuple of scalars has the same rows as a record of them, but its
        // projections never pass through a view (#1242).
        if let Op::Index(_, index) = i.op
            && regs.contains_key(&index)
            && let IrTy::Adt(id, _) = &i.result.ty
            && p.adts[id.0].item.name == shiki_syntax::TUPLE
            && version::Row::of(p, &i.result.ty)
                .is_some_and(|row| !row.kinds[..row.count].contains(&0))
        {
            reads.scalar.insert(i.result.id, Vec::new());
        }
        if let Op::Index(source, index) = i.op
            && regs.contains_key(&index)
            && let Some(fields) = named(p, &i.result.ty)
        {
            reads.scalar.insert(i.result.id, Vec::new());
            arrays.insert(i.result.id, (source, fields.len()));
        }
    }
    if arrays.is_empty() && reads.scalar.is_empty() {
        return reads;
    }
    let nested = nested_rows(p, f, regs, &arrays);
    let mut call_budget = 256;
    for b in &f.blocks {
        for i in &b.instructions {
            if let Op::Field(x, k) = i.op {
                if regs.contains_key(&i.result.id) {
                    if let Some(fields) = reads.scalar.get_mut(&x) {
                        fields.push((i.result.id, k.0));
                    } else if nested.contains(&x) {
                        reads.scalar.insert(x, vec![(i.result.id, k.0)]);
                    }
                } else if nested.contains(&i.result.id) {
                    let children = reads.children.entry(x).or_default();
                    children.push((i.result.id, k.0));
                    reads.loaded.insert(i.result.id);
                } else {
                    reads.scalar.remove(&x);
                }
                continue;
            }
            for v in ir::seq::operands(&i.op) {
                reads.scalar.remove(&v);
                if arrays.contains_key(&v) && !projection_call(p, &i.op, v, &mut call_budget) {
                    arrays.remove(&v);
                }
            }
        }
        for v in ir::seq::exit_uses(&b.terminator.as_ref().unwrap().kind) {
            reads.scalar.remove(&v);
            arrays.remove(&v);
        }
    }
    arrays.retain(|v, _| !reads.scalar.contains_key(v));
    if !arrays.is_empty() {
        // A write on another branch (e.g. pushing a fresh environment
        // instead of looking up a name) does not require a detached row.
        let input = ir::seq::live_in(f, |v| arrays.contains_key(&v));
        for block in &f.blocks {
            let mut live: BTreeSet<_> = ir::successors(block)
                .into_iter()
                .flat_map(|t| input[t.0].iter().copied())
                .collect();
            for i in block.instructions.iter().rev() {
                live.remove(&i.result.id);
                match &i.op {
                    Op::Field(x, _) if arrays.contains_key(x) => {
                        live.insert(*x);
                    }
                    Op::Push(..) | Op::Update { .. } | Op::Own(_) => {
                        for x in &live {
                            arrays.remove(x);
                        }
                    }
                    Op::Call { args, .. } => {
                        live.extend(args.iter().filter(|v| arrays.contains_key(v)).copied());
                        for x in &live {
                            if arrays.get(x).is_some_and(|(array, _)| args.contains(array)) {
                                arrays.remove(x);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        reads
            .views
            .extend(arrays.into_iter().map(|(v, (_, n))| (v, n)));
    }
    reads
        .loaded
        .extend(reads.scalar.values().flatten().map(|f| f.0));
    reads
}

impl<M: Module> Slots<'_, '_, M> {
    /// Projection-only records have three lanes in both calling conventions.
    /// The owner of an embedded row is the array, even for a nonzero slice.
    pub(super) fn row_view(&mut self, id: ValueId, source: ValueId, at: Value, n: usize) {
        let (h, data) = self.row_owner(source, at);
        let len = self.body.b.ins().iconst(I64, n as i64);
        if !self.loans.contains(&id) {
            self.retain_owner(h);
        }
        if self.heap.is_some() {
            self.bind(id, direct::Pass::Boxed(5), &[h, data, len]);
        } else {
            let out = self.address(id);
            let zero = self.body.b.ins().iconst(I64, 0);
            self.fill(out, 5, 0, zero, [h, data, len]);
            self.mark_loan(id, out);
        }
    }

    /// Load the scalars of an element and of the records inside it. Nothing
    /// can change or release them between the check of the index and the loads.
    pub(super) fn row_snapshot(&mut self, id: ValueId, source: ValueId, at: Value, reads: &Reads) {
        if !reads.children.contains_key(&id) {
            let fields = &reads.scalar[&id];
            if !fields.is_empty() {
                self.row_fields(id, source, at, fields);
            }
            return;
        }
        let mut pending = vec![(id, self.row_owner(source, at))];
        while let Some((id, (owner, ptr))) = pending.pop() {
            for &(dst, k) in reads.scalar.get(&id).into_iter().flatten() {
                let ty = self.regs[&dst].ty;
                let value = if self.packed.contains(&id) {
                    let flags = MemFlagsData::new();
                    self.body.b.ins().load(ty, flags, ptr, 8 * k as i32)
                } else {
                    self.record_scalar(owner, ptr, k, ty)
                };
                self.define(dst, value);
            }
            for &(dst, k) in reads.children.get(&id).into_iter().flatten() {
                let lanes = self.record_view(owner, ptr, k);
                pending.push((dst, (lanes[0], lanes[1])));
            }
        }
    }

    /// The owner and the fields of an element.
    fn row_owner(&mut self, source: ValueId, at: Value) -> (Value, Value) {
        use scalar::{LANE_WIDTH, OWNER, PTR, STRIDE};
        let owner = self.load(source, OWNER, I64);
        let ptr = self.load(source, PTR, I64);
        let b = &mut self.body.b;
        let flags = MemFlagsData::new();
        let width = b.ins().uload16(I64, flags, owner, LANE_WIDTH);
        let off = b.ins().imul(width, at);
        let row = b.ins().iadd(ptr, off);
        let boxed = b.ins().icmp_imm_s(IntCC::Equal, width, STRIDE);
        let fallback = b.create_block();
        let join = b.create_block();
        let h = b.append_block_param(join, I64);
        let data = b.append_block_param(join, I64);
        b.ins()
            .brif(boxed, fallback, &[], join, &[owner.into(), row.into()]);
        b.switch_to_block(fallback);
        let child = b.ins().load(I64, flags, row, OWNER);
        let fields = b.ins().load(I64, flags, row, PTR);
        b.ins().jump(join, &[child.into(), fields.into()]);
        b.switch_to_block(join);
        (h, data)
    }
}

// Match the full physical shape. Both six and seven scalar fields use 56
// bytes. Rows with child owners permit only borrowed scalar projections.
impl<M: Module> Slots<'_, '_, M> {
    pub(super) fn guard_row(
        &mut self,
        owner: Value,
        row: version::Row,
        embedded: bool,
        fallback: Block,
    ) {
        use shiki_rt::layout::{DESC_ARITY, DESC_KINDS, DESC_REFS, H_DESC, ROWS, STORAGE, TYPED};
        let flags = MemFlagsData::trusted();
        let b = &mut self.body.b;
        let desc = b.ins().load(I64, flags, owner, H_DESC);
        let present = b.ins().icmp_imm_s(IntCC::NotEqual, desc, 0);
        self.require(present, fallback);
        let b = &mut self.body.b;
        let width = b.ins().uload16(I64, flags, desc, 0);
        let mut ok = b
            .ins()
            .icmp_imm_s(IntCC::Equal, width, row.stride(embedded));
        for (offset, expected) in [
            (STORAGE, if embedded { ROWS } else { TYPED }),
            (DESC_ARITY, row.count as i32),
            (DESC_REFS, i32::from(row.refs)),
        ] {
            let byte = b.ins().uload8(I32, flags, desc, offset);
            let matches = b.ins().icmp_imm_s(IntCC::Equal, byte, i64::from(expected));
            ok = b.ins().band(ok, matches);
        }
        let kinds = b.ins().load(I64, flags, desc, DESC_KINDS);
        let matches = b
            .ins()
            .icmp_imm_s(IntCC::Equal, kinds, i64::from_ne_bytes(row.kinds));
        let ok = b.ins().band(ok, matches);
        self.require(ok, fallback);
    }

    pub(super) fn row_address(&mut self, buffer: version::Buffer, at: Value) -> Value {
        let b = &mut self.body.b;
        let offset = b.ins().imul_imm_s(at, buffer.lane.width());
        b.ins().iadd(buffer.data, offset)
    }

    pub(super) fn load_row(&mut self, fields: &[(cranelift_frontend::Variable, Type)], ptr: Value) {
        let b = &mut self.body.b;
        for (k, &(var, ty)) in fields.iter().enumerate() {
            if ty == IN_ROW {
                continue;
            }
            let value = b
                .ins()
                .load(ty, MemFlagsData::trusted(), ptr, (k * 8) as i32);
            b.def_var(var, value);
        }
    }

    pub(super) fn store_row(&mut self, id: ValueId, ptr: Value) {
        let b = &mut self.body.b;
        for (k, &(var, ty)) in self.promoted.rows[&id].iter().enumerate() {
            if ty == IN_ROW {
                continue;
            }
            let value = b.use_var(var);
            b.ins()
                .store(MemFlagsData::trusted(), value, ptr, (k * 8) as i32);
        }
    }

    /// Emit an instruction on a record which the current loop copy keeps in
    /// registers. `checked` copies test each index where the loop uses it.
    pub(super) fn promoted_row(
        &mut self,
        i: &Instruction,
        checked: bool,
        failure: Block,
    ) -> Result<bool, Error> {
        let d = i.result.id;
        match &i.op {
            &Op::Index(a, k) if checked && self.promoted.rows.contains_key(&d) => {
                let at = self.checked_index(i, a, k, false, failure)?;
                let ptr = self.row_address(self.promoted.buffers[&a], at);
                let vars = self.promoted.rows[&d].clone();
                self.load_row(&vars, ptr);
            }
            &Op::Index(a, k) if self.promoted.rows.contains_key(&d) => {
                if self.promoted.indirect.contains(&d) {
                    // No stores, moves or calls precede this indirect read.
                    // Replay the iteration with real Slots for its diagnostic.
                    let at = self.read(k);
                    let len = self.promoted.buffers[&a].len;
                    let fits = self.body.b.ins().icmp(IntCC::UnsignedLessThan, at, len);
                    self.require(fits, self.promoted.fallback.unwrap());
                } else {
                    self.elided.0 += 1;
                }
                if !self.promoted.invariants.contains(&d) {
                    let at = self.read(k);
                    let ptr = self.row_address(self.promoted.buffers[&a], at);
                    let vars = self.promoted.rows[&d].clone();
                    self.load_row(&vars, ptr);
                }
            }
            Op::Field(..) if self.promoted.buffers.contains_key(&d) => {}
            &Op::Field(x, k) if self.promoted.rows.contains_key(&x) => {
                let (var, ty) = self.promoted.rows[&x][k.0];
                if ty != IN_ROW {
                    let value = self.body.b.use_var(var);
                    self.define(d, value);
                }
            }
            Op::Record(fields) if self.promoted.rows.contains_key(&d) => {
                for &(k, v) in fields {
                    if self.promoted.rows[&d][k.0].1 == IN_ROW {
                        continue;
                    }
                    // A record is an observable boundary for arithmetic NaNs.
                    let value = self.read(v);
                    self.body.b.def_var(self.promoted.rows[&d][k.0].0, value);
                }
            }
            Op::Intrinsic(ir::intrinsic::Intrinsic::ValueEq, args)
                if args.iter().all(|v| self.promoted.rows.contains_key(v)) =>
            {
                // The analysis admits no field with another equality.
                let [x, y] = [0, 1].map(|k| self.promoted.rows[&args[k]].clone());
                let b = &mut self.body.b;
                let mut equal = b.ins().iconst(I8, 1);
                for ((x, _), (y, _)) in x.into_iter().zip(y) {
                    let (x, y) = (b.use_var(x), b.use_var(y));
                    let same = b.ins().icmp(IntCC::Equal, x, y);
                    equal = b.ins().band(equal, same);
                }
                let value = b.ins().uextend(I64, equal);
                self.define(d, value);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
