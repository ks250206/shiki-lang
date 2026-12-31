//! Closed scalar record and tuple flows in the private direct ABI (#1191).
use super::*;
use direct::Pass;

/// Each field occupies a contiguous range, in declaration order. A view
/// contributes its owner, data pointer and length. Restrict this to a single
/// view so the original ownership plan (one reference per record) still
/// applies, including to Slot callers that unwind through the runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_codegen) struct Fields {
    ends: [u8; 8],
    floats: u8,
    nested: bool,
    pub(super) owner: Option<u8>,
    words: u8,
}

impl Fields {
    fn of(p: &Program<Function>, ty: &IrTy, nested: bool) -> Option<Self> {
        let IrTy::Adt(id, args) = ty else { return None };
        let adt = p.adts.get(id.0)?;
        let Shape::Record(fields) = &adt.shape else {
            return None;
        };
        if !(1..=8).contains(&fields.len())
            || !matches!(
                heap::pass(p, ty, Repr::BoxedAdt)?,
                Pass::Boxed(_) | Pass::RowVariant
            )
        {
            return None;
        }
        let mut shape = Self {
            ends: [0; 8],
            floats: 0,
            nested: false,
            owner: None,
            words: 0,
        };
        for (k, field) in fields.iter().enumerate() {
            if shape.words == 8 {
                return None;
            }
            let width = match ir::subst(&field.ty, args) {
                IrTy::Int | IrTy::Bool | IrTy::Char => 1,
                // Native F32 registers, like F32 Slots, contain widened floats.
                IrTy::F64 | IrTy::F32 => {
                    shape.floats |= 1 << shape.words;
                    1
                }
                IrTy::Array(_) | IrTy::String | IrTy::Octets
                    if !nested && shape.owner.is_none() =>
                {
                    shape.owner = Some(shape.words);
                    3
                }
                ty @ IrTy::Adt(..) if !nested => {
                    let child = Self::of(p, &ty, true)?;
                    shape.nested = true;
                    shape.floats |= child.floats << shape.words;
                    child.words
                }
                _ => return None,
            };
            shape.words += width;
            if shape.words > 8 {
                return None;
            }
            shape.ends[k] = shape.words;
        }
        Some(shape)
    }

    fn flat(self) -> bool {
        self.owner.is_none() && !self.nested
    }

    pub(super) fn len(self) -> usize {
        usize::from(self.words)
    }
    pub(super) fn lane(self, i: usize) -> Type {
        if self.floats & (1 << i) != 0 {
            F64
        } else {
            I64
        }
    }
    fn range(&self, field: usize) -> Option<std::ops::Range<usize>> {
        let end = *self.ends.get(field)?;
        let start = field.checked_sub(1).map_or(0, |i| self.ends[i]);
        (end > start).then_some(usize::from(start)..usize::from(end))
    }
}

pub(in crate::native_codegen) type Shapes = BTreeMap<ValueId, Fields>;
type Node = (usize, ValueId);

/// A value can be virtual only if all its producers and consumers agree.
/// A failed constraint propagates through joins and recursive calls. A flat
/// scalar input is the one asymmetric case: a caller can read the fields of
/// an existing box without allocating, even when another use needs the box.
#[derive(Default)]
struct Constraints {
    shapes: BTreeMap<Node, Fields>,
    users: BTreeMap<Node, Vec<Node>>,
    reject: Vec<Node>,
    roots: Vec<Node>,
}

impl Constraints {
    fn require(&mut self, a: Node, b: Node) {
        if self.shapes.contains_key(&a) {
            if self.shapes.contains_key(&b) {
                self.users.entry(b).or_default().push(a);
            } else {
                self.reject.push(a);
            }
        }
    }
    fn together(&mut self, a: Node, b: Node) {
        self.require(a, b);
        self.require(b, a);
    }
    fn argument(&mut self, a: Node, b: Node) {
        self.require(a, b);
        if self.shapes.get(&b).is_some_and(|s| !s.flat()) {
            self.require(b, a);
        }
    }
}

pub(super) fn select(
    p: &Program<Function>,
    plans: &[abi::Frame],
    calls: &mut [Result<DirectCall, Exclusion>],
) -> Vec<Shapes> {
    let mut graph = Constraints::default();
    let mut results = vec![None; calls.len()];
    let direct = |n: usize| calls.get(n).and_then(|c| c.as_ref().ok())?.heap.as_ref();
    for (n, (f, plan)) in p.functions.iter().zip(plans).enumerate() {
        if !plan.rc_elision || f.declaration.is_some() {
            continue;
        }
        for (bi, b) in f.blocks.iter().enumerate() {
            let mut candidate = |id, ty: &IrTy| {
                if plan.values.get(&id) == Some(&Repr::BoxedAdt)
                    && let Some(shape) = Fields::of(p, ty, false)
                {
                    graph.shapes.insert((n, id), shape);
                }
            };
            if direct(n).is_some() {
                for d in &b.params {
                    candidate(d.id, &d.ty);
                }
                if let Exit::Return(v) = b.terminator.as_ref().unwrap().kind {
                    results[n].get_or_insert(v);
                }
            }
            for i in &b.instructions {
                if matches!(
                    i.op,
                    Op::Record(_)
                        | Op::Field(..)
                        | Op::Call {
                            target: Callee::Direct(_),
                            ..
                        }
                ) {
                    candidate(i.result.id, &i.result.ty);
                }
            }
            if bi == 0
                && let Some(layout) = direct(n)
            {
                // Keep the existing total argument limit. Bound the FP
                // register class separately on both SysV and AArch64.
                let mut words = 0;
                let mut floats = 0;
                for d in &b.params {
                    let key = (n, d.id);
                    graph.roots.push(key);
                    if let Some(pass) = layout.values.get(&d.id) {
                        words += pass.lanes().count();
                        floats += pass.lanes().filter(|&ty| ty == F64).count();
                    }
                }
                for d in &b.params {
                    let key = (n, d.id);
                    if let Some(shape) = graph.shapes.get(&key)
                        && let Some(pass) = layout.values.get(&d.id)
                    {
                        let extra = shape.len().saturating_sub(pass.lanes().count());
                        let fp = shape.floats.count_ones() as usize;
                        if words + extra > heap::MAX_ARGUMENT_WORDS || floats + fp > 8 {
                            graph.reject.push(key);
                        } else {
                            words += extra;
                            floats += fp;
                        }
                    }
                }
            }
        }
        if direct(n).is_none() {
            // A framed edge may detach a real owner. Never let it see
            // a view in place of the expected record.
            for token in plan
                .blocks
                .iter()
                .flat_map(|bp| &bp.exits)
                .flat_map(|e| &e.acquire)
            {
                if graph
                    .shapes
                    .get(&(n, token.slot))
                    .is_some_and(|s| s.owner.is_some())
                {
                    graph.reject.push((n, token.slot));
                }
            }
        }
    }
    for (n, f) in p.functions.iter().enumerate() {
        if direct(n).is_some() {
            // A flat parameter can arrive in a box. Unpacking it would
            // lose the storage donated to a still-boxed replacement.
            for step in plans[n].blocks.iter().flat_map(|b| &b.steps) {
                if let Some(slot) = step.consume
                    && graph.shapes.get(&(n, slot)).is_some_and(|s| s.flat())
                {
                    graph.require((n, slot), (n, step.result));
                }
            }
        }
        for b in &f.blocks {
            for i in &b.instructions {
                let dst = (n, i.result.id);
                match &i.op {
                    Op::Record(fields) => {
                        for &(_, v) in fields {
                            // An aggregate child must itself be virtual.
                            if matches!(plans[n].values.get(&v), Some(Repr::BoxedAdt)) {
                                graph.together((n, v), dst);
                            }
                        }
                    }
                    Op::Field(v, _)
                        if plans[n].values.get(&i.result.id) == Some(&Repr::BoxedAdt) =>
                    {
                        graph.together((n, *v), dst)
                    }
                    Op::Field(..) => {}
                    Op::Call {
                        target: Callee::Direct(id),
                        args,
                        ..
                    } => {
                        if let Some(v) = results.get(id.0).copied().flatten() {
                            graph.together(dst, (id.0, v));
                        } else {
                            graph.reject.push(dst);
                        }
                        if let Some(entry) = p.functions.get(id.0).and_then(|f| f.blocks.first()) {
                            for (&v, d) in args.iter().zip(&entry.params) {
                                graph.argument((n, v), (id.0, d.id));
                            }
                        } else {
                            graph.reject.extend(args.iter().map(|&v| (n, v)));
                        }
                    }
                    _ => graph
                        .reject
                        .extend(ir::seq::operands(&i.op).into_iter().map(|v| (n, v))),
                }
            }
            let exit = &b.terminator.as_ref().unwrap().kind;
            if let Exit::Return(v) = *exit {
                if let Some(result) = results[n] {
                    graph.roots.push((n, result));
                    graph.together((n, v), (n, result));
                } else {
                    graph.reject.push((n, v));
                }
            }
            if let Exit::Switch { value, .. } = *exit {
                graph.reject.push((n, value));
            }
            for (edge, _) in map::edges(exit) {
                let params = &f.blocks[edge.target.0].params;
                let (payload, explicit) = params.split_at(params.len() - edge.args.len());
                graph.reject.extend(payload.iter().map(|d| (n, d.id)));
                for (&v, d) in edge.args.iter().zip(explicit) {
                    graph.together((n, v), (n, d.id));
                }
            }
        }
    }
    while let Some(key) = graph.reject.pop() {
        if graph.shapes.remove(&key).is_some()
            && let Some(users) = graph.users.get(&key)
        {
            graph.reject.extend(users);
        }
    }
    let mut selected = vec![Shapes::new(); calls.len()];
    while let Some(key @ (n, v)) = graph.roots.pop() {
        if let Some(shape) = graph.shapes.remove(&key) {
            selected[n].insert(v, shape);
            if let Some(users) = graph.users.get(&key) {
                graph.roots.extend(users);
            }
        }
    }
    for (n, call) in calls.iter_mut().enumerate() {
        let Ok(call) = call else { continue };
        let Some(layout) = &mut call.heap else {
            continue;
        };
        if selected[n].is_empty() {
            continue;
        }
        let h = std::sync::Arc::make_mut(layout);
        for (&v, &shape) in &selected[n] {
            h.values.insert(v, Pass::Fields(shape));
        }
        for (param, d) in call.params.iter_mut().zip(&p.functions[n].blocks[0].params) {
            if let Some(&shape) = selected[n].get(&d.id) {
                *param = Pass::Fields(shape);
            }
        }
        if let Some(&shape) = results[n].and_then(|v| selected[n].get(&v)) {
            call.result = Pass::Fields(shape);
        }
    }
    selected
}

pub(super) type Variables = BTreeMap<ValueId, (Fields, Vec<cranelift_frontend::Variable>)>;

pub(super) fn declare(b: &mut FunctionBuilder<'_>, shapes: &Shapes) -> Variables {
    shapes
        .iter()
        .map(|(&id, &shape)| {
            let vars = Pass::Fields(shape)
                .lanes()
                .map(|ty| b.declare_var(ty))
                .collect();
            (id, (shape, vars))
        })
        .collect()
}

impl<M: Module> Slots<'_, '_, M> {
    pub(super) fn field_lanes(&mut self, id: ValueId, shape: Fields) -> Vec<Value> {
        if let Some((_, vars)) = self.fields.get(&id) {
            return vars.iter().map(|&v| self.body.b.use_var(v)).collect();
        }
        // A scalar parameter may be read out of a non-virtual argument.
        debug_assert!(shape.flat());
        (0..shape.len())
            .map(|k| self.heap_field(id, k, Pass::Scalar(shape.lane(k)))[0])
            .collect()
    }

    /// Counted-loop dispatch hoists the view before the ordinary field_op.
    /// A virtual parent has only its cleanup owner in the frame, no record pointer.
    pub(super) fn array_field(&mut self, parent: ValueId, k: usize) -> [Value; 3] {
        if let Some(&(shape, _)) = self.fields.get(&parent) {
            let range = shape.range(k).expect("verified array field");
            self.field_lanes(parent, shape)[range].try_into().unwrap()
        } else {
            self.heap_field(parent, k, Pass::View(4))
                .try_into()
                .unwrap()
        }
    }

    pub(super) fn bind_fields(&mut self, id: ValueId, shape: Fields, lanes: &[Value]) {
        if let Some((_, vars)) = self.fields.get(&id) {
            for (&v, &x) in vars.iter().zip(lanes) {
                self.body.b.def_var(v, x);
            }
        }
        // Keep the reference in the original Slot for the runtime's ordinary
        // edge, exception and frame cleanup. No helper observes a virtual box.
        if self.heap.is_none()
            && let Some(k) = shape.owner
        {
            let at = self.address(id);
            let zero = self.body.b.ins().iconst(I64, 0);
            let b = &mut self.body.b;
            b.ins().store(MemFlagsData::new(), zero, at, scalar::KIND);
            b.ins().store(
                MemFlagsData::new(),
                lanes[usize::from(k)],
                at,
                scalar::OWNER,
            );
        }
    }

    pub(super) fn field_op(
        &mut self,
        p: &Program<Function>,
        inst: &Instruction,
        step: &abi::Step,
    ) -> Result<bool, Error> {
        let d = &inst.result;
        match &inst.op {
            Op::Record(fields) => {
                let Some(&(shape, _)) = self.fields.get(&d.id) else {
                    return Ok(false);
                };
                // A real token in a framed caller is abandoned here, at
                // the instruction that would have consumed it. Conversely
                // a virtual last projection leaves the token Slot empty.
                if self.heap.is_none()
                    && let Some(token) = step.consume
                {
                    self.transfer(&[], &[], 0, &[token], &[], &[])?;
                }
                // Physical order can differ from source evaluation order.
                let mut lanes = vec![self.body.b.ins().iconst(I64, 0); shape.len()];
                for &(k, v) in fields {
                    let range = shape
                        .range(k.0)
                        .ok_or_else(|| reject(d.span, "record lane"))?;
                    if let Some(&(child, _)) = self.fields.get(&v) {
                        lanes[range].copy_from_slice(&self.field_lanes(v, child));
                    } else if shape.owner.map(usize::from) == Some(range.start) {
                        // All views share the owner, pointer and length layout.
                        let view = self.bundle(v, Pass::View(4));
                        if step.args.contains(&Action::Move(v)) && !self.loans.contains(&v) {
                            self.forget(v);
                        } else {
                            self.retain_owner(view[0]);
                        }
                        lanes[range].copy_from_slice(&view);
                    } else {
                        lanes[range.start] = self.read(v);
                    }
                }
                self.bind_fields(d.id, shape, &lanes);
            }
            Op::Field(v, k) => {
                let Some(&(shape, _)) = self.fields.get(v) else {
                    return Ok(false);
                };
                let range = shape
                    .range(k.0)
                    .ok_or_else(|| reject(d.span, "projection lane"))?;
                let lanes = self.field_lanes(*v, shape);
                let values = &lanes[range.clone()];
                if let Some(&(child, _)) = self.fields.get(&d.id) {
                    self.bind_fields(d.id, child, values);
                } else if shape.owner.map(usize::from) == Some(range.start) {
                    let repr = if matches!(d.ty, IrTy::Array(_)) {
                        Repr::Array
                    } else {
                        Repr::String
                    };
                    let pass =
                        heap::pass(p, &d.ty, repr).ok_or_else(|| reject(d.span, "view field"))?;
                    if !self.loans.contains(&d.id) {
                        if step.take && !self.loans.contains(v) {
                            self.forget(*v);
                        } else {
                            self.retain_owner(values[0]);
                        }
                    }
                    if self.heap.is_some() {
                        self.bind(d.id, pass, values);
                    } else {
                        let at = self.address(d.id);
                        self.materialize(at, pass, values)?;
                        // materialize clears BORROWED. Normal and unwind cleanup
                        // must leave a loan's reference with its parent.
                        self.mark_loan(d.id, at);
                    }
                } else {
                    self.define(d.id, values[0]);
                }
                if self.heap.is_none() && step.last_projection && shape.owner.is_some() {
                    self.transfer(&[], &[], 0, &[*v], &[], &[])?;
                }
            }
            _ => return Ok(false),
        }
        if self.heap.is_some() {
            self.release_last(inst, step);
        }
        Ok(true)
    }
}
