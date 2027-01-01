//! Closed scalar record and tuple flows in the private direct ABI (#1191).
use super::*;
use crate::ir::opt::refusal::{self, Reason};
use direct::Pass;

/// The widest record of a function that has no stack to spare, as well as the
/// floats in its arguments.
pub(super) const REGISTER_WORDS: usize = 8;
/// The widest record, in words, and the most fields of one. Results beyond
/// the registers use the shared area, arguments the outgoing stack area.
pub(super) const MAX_WORDS: usize = 32;

/// The deepest record inside a record. Also bounds a type that holds itself.
const MAX_DEPTH: usize = 8;

/// Each field occupies a contiguous range, in declaration order. A view
/// contributes its owner, data pointer and length.
///
/// The ownership plan counts one reference per record. Here it stands for one
/// reference to every owner inside (#1245): to retain the record retains each
/// of them, and to move or to release it does the same with all of them. A
/// *take* moves just the owners of its field, and leaves zeros for the release
/// of the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_codegen) struct Fields {
    ends: [u8; MAX_WORDS],
    floats: u32,
    nested: bool,
    /// The words with the owner of a view.
    owners: u32,
    words: u8,
    /// The words which cross a call. All of them, except in a parameter of
    /// which the callee never reads some fields ([`project`]).
    live: u32,
}

impl Fields {
    pub(super) fn of(p: &Program<Function>, ty: &IrTy) -> Result<Self, Reason> {
        Self::at(p, ty, 0)
    }
    fn at(p: &Program<Function>, ty: &IrTy, depth: usize) -> Result<Self, Reason> {
        if depth > MAX_DEPTH {
            return Err("nesting-depth");
        }
        let IrTy::Adt(id, args) = ty else {
            return Err("not-a-record");
        };
        let adt = p.adts.get(id.0).ok_or("not-a-record")?;
        let Shape::Record(fields) = &adt.shape else {
            return Err("not-a-record");
        };
        if !(1..=MAX_WORDS).contains(&fields.len()) {
            return Err("field-count");
        }
        if !matches!(
            heap::pass(p, ty, Repr::BoxedAdt),
            Some(Pass::Boxed(_) | Pass::RowVariant)
        ) {
            return Err("boxed-layout");
        }
        let mut shape = Self {
            ends: [0; MAX_WORDS],
            floats: 0,
            nested: false,
            owners: 0,
            words: 0,
            live: 0,
        };
        for (k, field) in fields.iter().enumerate() {
            if usize::from(shape.words) == MAX_WORDS {
                return Err("word-cap");
            }
            let width = match ir::subst(&field.ty, args) {
                IrTy::Int | IrTy::Bool | IrTy::Char => 1,
                // Native F32 registers, like F32 Slots, contain widened floats.
                IrTy::F64 | IrTy::F32 => {
                    shape.floats |= 1 << shape.words;
                    1
                }
                IrTy::Array(_) | IrTy::String | IrTy::Octets => {
                    shape.owners |= 1 << shape.words;
                    3
                }
                ty @ IrTy::Adt(..) => {
                    let child = Self::at(p, &ty, depth + 1)?;
                    shape.nested = true;
                    shape.floats |= child.floats << shape.words;
                    shape.owners |= child.owners << shape.words;
                    child.words
                }
                _ => return Err("field-type"),
            };
            shape.words += width;
            if usize::from(shape.words) > MAX_WORDS {
                return Err("word-cap");
            }
            shape.ends[k] = shape.words;
        }
        shape.live = mask(0..shape.len());
        Ok(shape)
    }

    pub(super) fn flat(self) -> bool {
        self.scalar() && !self.nested
    }

    /// A record of scalars only, possibly of such records.
    pub(super) fn scalar(self) -> bool {
        self.owners == 0
    }

    pub(super) fn len(self) -> usize {
        usize::from(self.words)
    }
    /// The words which cross a call, in order.
    pub(super) fn live(self) -> impl Iterator<Item = usize> {
        (0..self.len()).filter(move |i| self.live & (1 << i) != 0)
    }
    /// The words with an owner, in order.
    pub(super) fn owners(self) -> impl Iterator<Item = usize> {
        (0..self.len()).filter(move |i| self.owners & (1 << i) != 0)
    }
    /// The positions of the owners among the words which cross a call.
    pub(super) fn owner_lanes(self) -> impl Iterator<Item = usize> {
        self.owners()
            .map(move |i| (self.live & ((1 << i) - 1)).count_ones() as usize)
    }
    pub(super) fn lane(self, i: usize) -> Type {
        if self.floats & (1 << i) != 0 {
            F64
        } else {
            I64
        }
    }
    pub(super) fn range(&self, field: usize) -> Option<std::ops::Range<usize>> {
        let end = *self.ends.get(field)?;
        let start = field.checked_sub(1).map_or(0, |i| self.ends[i]);
        (end > start).then_some(usize::from(start)..usize::from(end))
    }
}

impl Fields {
    /// Fields that hold no record, over all levels. A view is one of them.
    pub(super) fn leaves(self) -> usize {
        self.leaf(self.len())
    }
    /// The leaves of a field.
    pub(super) fn leaf_range(self, field: usize) -> Option<std::ops::Range<usize>> {
        let range = self.range(field)?;
        Some(self.leaf(range.start)..self.leaf(range.end))
    }
    /// How many leaves start in front of a word at which one does.
    fn leaf(self, word: usize) -> usize {
        word - 2 * self.owners().filter(|&k| k < word).count()
    }
}

fn mask(words: std::ops::Range<usize>) -> u32 {
    words.fold(0, |m, i| m | 1 << i)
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
    reject: Vec<(Node, Reason)>,
    roots: Vec<Node>,
    /// Why a record has no shape. Only the report of [`refusal`] fills this.
    shapeless: BTreeMap<Node, Reason>,
}

impl Constraints {
    fn require(&mut self, a: Node, b: Node) {
        if self.shapes.contains_key(&a) {
            if self.shapes.contains_key(&b) {
                self.users.entry(b).or_default().push(a);
            } else {
                let why = self.shapeless.get(&b).copied();
                self.reject.push((a, why.unwrap_or("boxed-peer")));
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
    value_ops: bool,
    narrow: impl Fn(usize) -> bool,
) -> Vec<Shapes> {
    let mut graph = Constraints::default();
    let report = refusal::enabled();
    if report {
        for (n, f) in p.functions.iter().enumerate() {
            refusal::enter(refusal::Pass::Fields, n, &f.signature.item.name);
            // A row of an array has no lanes, so its users stay boxed.
            for i in f.blocks.iter().flat_map(|b| &b.instructions) {
                if matches!(i.op, Op::Index(..)) {
                    graph.shapeless.insert((n, i.result.id), "indexed-row");
                }
            }
        }
    }
    let mut results = vec![None; calls.len()];
    let direct = |n: usize| calls.get(n).and_then(|c| c.as_ref().ok())?.heap.as_ref();
    for (n, (f, plan)) in p.functions.iter().zip(plans).enumerate() {
        if !plan.rc_elision || f.declaration.is_some() {
            continue;
        }
        for (bi, b) in f.blocks.iter().enumerate() {
            let mut candidate = |id, ty: &IrTy| {
                if plan.values.get(&id) == Some(&Repr::BoxedAdt) {
                    match Fields::of(p, ty) {
                        // Its function has no stack for a wide record.
                        Ok(shape) if narrow(n) && shape.len() > REGISTER_WORDS => {
                            if report {
                                graph.shapeless.insert((n, id), "stack-budget");
                                refuse(p, n, "stack-budget", ty);
                            }
                        }
                        Ok(shape) => {
                            graph.shapes.insert((n, id), shape);
                        }
                        // An enum is no candidate, unless a record holds it.
                        Err(why) if report && is_record(p, ty) => {
                            graph.shapeless.insert((n, id), why);
                            refuse(p, n, why, ty);
                        }
                        Err(_) => {}
                    }
                }
            };
            // The frame of a Slot function receives its parameters in boxes.
            // Any other join can carry the fields in registers.
            if direct(n).is_some() || bi != 0 {
                for d in &b.params {
                    candidate(d.id, &d.ty);
                }
            }
            if direct(n).is_some()
                && let Exit::Return(v) = b.terminator.as_ref().unwrap().kind
            {
                results[n].get_or_insert(v);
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
                // The calling convention passes what exceeds its registers
                // in the outgoing area of the caller, which `fits_stack`
                // charges. Only a function that failed there keeps to the
                // registers: 12 words, with the FP class bounded separately
                // on both SysV and AArch64.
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
                        if narrow(n) && words + extra > heap::MAX_ARGUMENT_WORDS {
                            graph.reject.push((key, "argument-word-cap"));
                        } else if narrow(n) && floats + fp > REGISTER_WORDS {
                            graph.reject.push((key, "float-register-cap"));
                        } else {
                            words += extra;
                            floats += fp;
                        }
                    }
                }
            }
        }
        if direct(n).is_none() {
            // A framed edge moves one reference from Slot to Slot (#1246), but
            // a record with more keeps the others in Slots of its own (#1245).
            for d in f.blocks.iter().skip(1).flat_map(|b| &b.params) {
                let key = (n, d.id);
                if graph
                    .shapes
                    .get(&key)
                    .is_some_and(|s| s.owners().count() > 1)
                {
                    graph.reject.push((key, "framed-join-owners"));
                }
            }
        }
    }
    for (n, f) in p.functions.iter().enumerate() {
        let joins: BTreeSet<_> = f
            .blocks
            .iter()
            .flat_map(|b| &b.params)
            .map(|d| d.id)
            .collect();
        // A flat parameter can arrive in a box. Unpacking it would
        // lose the storage donated to a still-boxed replacement.
        for step in plans[n].blocks.iter().flat_map(|b| &b.steps) {
            if let Some(slot) = step.consume
                && (direct(n).is_some() || joins.contains(&slot))
                && graph.shapes.get(&(n, slot)).is_some_and(|s| s.flat())
            {
                graph.require((n, slot), (n, step.result));
            }
        }
        // A framed caller passes the fields of a flat heap item in registers.
        let edits = value_ops && direct(n).is_none();
        let popped = if edits {
            keyed::popped(p, f)
        } else {
            BTreeSet::new()
        };
        let item = |graph: &Constraints, v: ValueId, ty: &IrTy| {
            graph.shapes.get(&(n, v)).is_some_and(|s| s.flat()) && flat_descriptor(p, ty).is_some()
        };
        for b in &f.blocks {
            for i in &b.instructions {
                let dst = (n, i.result.id);
                match &i.op {
                    Op::Field(v, k)
                        if k.0 == 0
                            && popped.contains(v)
                            && item(&graph, i.result.id, &i.result.ty) =>
                    {
                        graph.roots.push(dst);
                    }
                    Op::Call {
                        target: Callee::Direct(id),
                        args,
                        ..
                    } if edits
                        && keyed::called(p, &i.op) == Some(keyed::Edit::Push)
                        && item(&graph, args[1], &p.functions[id.0].signature.params[1].ty) =>
                    {
                        graph.roots.push((n, args[1]));
                        let boxed = [dst, (n, args[0])];
                        graph.reject.extend(boxed.map(|v| (v, "framed-callee")));
                    }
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
                            graph.reject.push((dst, "framed-callee"));
                        }
                        if let Some(entry) = p.functions.get(id.0).and_then(|f| f.blocks.first()) {
                            for (&v, d) in args.iter().zip(&entry.params) {
                                graph.argument((n, v), (id.0, d.id));
                            }
                        } else {
                            let boxed = args.iter().map(|&v| ((n, v), "framed-callee"));
                            graph.reject.extend(boxed);
                        }
                    }
                    op => {
                        let why = match op {
                            Op::Array(_) | Op::Update { .. } => "stored-in-array",
                            Op::Variant(..) => "stored-in-variant",
                            Op::Environment(..) => "captured",
                            Op::Call { .. } | Op::Perform(..) => "indirect-call",
                            _ => "whole-value-use",
                        };
                        let used = ir::seq::operands(op).into_iter();
                        graph.reject.extend(used.map(|v| ((n, v), why)));
                    }
                }
            }
            let exit = &b.terminator.as_ref().unwrap().kind;
            if let Exit::Return(v) = *exit {
                if let Some(result) = results[n] {
                    graph.roots.push((n, result));
                    graph.together((n, v), (n, result));
                } else {
                    graph.reject.push(((n, v), "framed-return"));
                }
            }
            if let Exit::Switch { value, .. } = *exit {
                graph.reject.push(((n, value), "switch-edge"));
            }
            for (edge, _) in map::edges(exit) {
                let params = &f.blocks[edge.target.0].params;
                let (payload, explicit) = params.split_at(params.len() - edge.args.len());
                let payload = payload.iter().map(|d| ((n, d.id), "switch-edge"));
                graph.reject.extend(payload);
                for (&v, d) in edge.args.iter().zip(explicit) {
                    if direct(n).is_some() {
                        graph.together((n, v), (n, d.id));
                    } else {
                        // A framed edge can read the fields of a box.
                        graph.argument((n, v), (n, d.id));
                        graph.roots.push((n, d.id));
                    }
                }
            }
        }
    }
    // Name each value in the report by its type.
    let mut types = BTreeMap::new();
    if report {
        for (n, f) in p.functions.iter().enumerate() {
            for b in &f.blocks {
                let results = b.instructions.iter().map(|i| &i.result);
                types.extend(b.params.iter().chain(results).map(|d| ((n, d.id), &d.ty)));
            }
        }
    }
    while let Some((key, why)) = graph.reject.pop() {
        if graph.shapes.remove(&key).is_some() {
            if let Some(ty) = types.get(&key) {
                refuse(p, key.0, why, ty);
            }
            if let Some(users) = graph.users.get(&key) {
                let users = users.iter().map(|&user| (user, "rejected-peer"));
                graph.reject.extend(users);
            }
        }
    }
    let mut selected = vec![Shapes::new(); calls.len()];
    while let Some(key @ (n, v)) = graph.roots.pop() {
        if let Some(shape) = graph.shapes.remove(&key) {
            selected[n].insert(v, shape);
            refusal::accept_in(refusal::Pass::Fields, n);
            if let Some(users) = graph.users.get(&key) {
                graph.roots.extend(users);
            }
        }
    }
    if report {
        // Nothing connects these to a direct call boundary or a join.
        for key in graph.shapes.keys() {
            refuse(p, key.0, "no-direct-boundary", types[key]);
        }
    }
    let live = project(p, &selected);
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
                let live = live.get(&(n, d.id)).copied().unwrap_or(0);
                *param = Pass::Fields(Fields { live, ..shape });
            }
        }
        if let Some(&shape) = results[n].and_then(|v| selected[n].get(&v)) {
            call.result = Pass::Fields(shape);
        }
    }
    selected
}

/// Only for the report of [`refusal`].
fn is_record(p: &Program<Function>, ty: &IrTy) -> bool {
    refusal::working();
    matches!(ty, IrTy::Adt(id, _) if matches!(p.adts[id.0].shape, Shape::Record(_)))
}

/// Report a record that stays boxed in function `n`.
fn refuse(p: &Program<Function>, n: usize, why: Reason, ty: &IrTy) {
    refusal::refuse_in(refusal::Pass::Fields, n, why, || match ty {
        IrTy::Adt(id, _) => p.adts[id.0].item.name.clone(),
        _ => "<value>".into(),
    });
}

/// The words of every virtual record that some operation reads, as a least
/// fixed point over calls and joins. A word which a parameter only forwards to
/// another unread word stays dead, also around a recursive call.
fn project(p: &Program<Function>, selected: &[Shapes]) -> BTreeMap<Node, u32> {
    let mut live = BTreeMap::<Node, u32>::new();
    let mut changed = true;
    while std::mem::take(&mut changed) {
        for (n, f) in p.functions.iter().enumerate() {
            let shapes = &selected[n];
            if shapes.is_empty() {
                continue;
            }
            for b in f.blocks.iter().rev() {
                let mut reads = vec![];
                let mut read = |v: ValueId, words: u32| {
                    if words != 0 && shapes.contains_key(&v) {
                        reads.push(((n, v), words));
                    }
                };
                let demand = |n: usize, v: ValueId| live.get(&(n, v)).copied().unwrap_or(0);
                let full = |v: &ValueId| shapes.get(v).map_or(0, |s| s.live);
                let exit = &b.terminator.as_ref().unwrap().kind;
                for (edge, _) in map::edges(exit) {
                    let params = &f.blocks[edge.target.0].params;
                    let explicit = &params[params.len() - edge.args.len()..];
                    for (&v, d) in edge.args.iter().zip(explicit) {
                        read(v, demand(n, d.id));
                    }
                }
                // Every caller shares the layout of the result.
                if let Exit::Return(v) | Exit::Switch { value: v, .. } = exit {
                    read(*v, full(v));
                }
                for i in b.instructions.iter().rev() {
                    let d = i.result.id;
                    match &i.op {
                        Op::Field(v, k) => {
                            if let Some(range) = shapes.get(v).and_then(|s| s.range(k.0)) {
                                let words = if shapes.contains_key(&d) {
                                    demand(n, d) << range.start
                                } else {
                                    mask(range)
                                };
                                read(*v, words);
                            }
                        }
                        Op::Record(fields) if shapes.contains_key(&d) => {
                            for &(k, v) in fields {
                                if let Some(range) = shapes[&d].range(k.0) {
                                    read(v, (demand(n, d) & mask(range.clone())) >> range.start);
                                }
                            }
                        }
                        Op::Call {
                            target: Callee::Direct(id),
                            args,
                            ..
                        } => {
                            let entry = p.functions[id.0].blocks.first();
                            let params = entry.into_iter().flat_map(|b| &b.params);
                            for (&v, d) in args.iter().zip(params) {
                                if selected[id.0].contains_key(&d.id) {
                                    read(v, demand(id.0, d.id));
                                } else {
                                    read(v, full(&v));
                                }
                            }
                        }
                        op => {
                            for v in ir::seq::operands(op) {
                                read(v, full(&v));
                            }
                        }
                    }
                }
                for (key, words) in reads {
                    let entry = live.entry(key).or_default();
                    changed |= *entry | words != *entry;
                    *entry |= words;
                }
            }
        }
    }
    // A borrowed or moved reference crosses the call even if nobody reads it.
    for (n, shapes) in selected.iter().enumerate() {
        for (&v, shape) in shapes {
            if shape.owners != 0 {
                *live.entry((n, v)).or_default() |= shape.owners;
            }
        }
    }
    live
}

pub(super) type Variables = BTreeMap<ValueId, (Fields, Vec<cranelift_frontend::Variable>)>;

pub(super) fn declare(b: &mut FunctionBuilder<'_>, shapes: &Shapes) -> Variables {
    shapes
        .iter()
        .map(|(&id, &shape)| {
            let vars = (0..shape.len())
                .map(|i| b.declare_var(shape.lane(i)))
                .collect();
            (id, (shape, vars))
        })
        .collect()
}

impl<M: Module> Slots<'_, '_, M> {
    /// The words of an argument which the callee reads.
    pub(super) fn field_args(&mut self, id: ValueId, shape: Fields) -> Vec<Value> {
        if self.fields.contains_key(&id) {
            let lanes = self.field_lanes(id, shape);
            return shape.live().map(|i| lanes[i]).collect();
        }
        debug_assert!(shape.flat());
        shape
            .live()
            .map(|k| self.heap_field(id, k, Pass::Scalar(shape.lane(k)))[0])
            .collect()
    }

    /// Define a parameter. No operation reads the words which the caller left
    /// out, so their value does not matter.
    pub(super) fn field_entry(&mut self, id: ValueId, shape: Fields, lanes: &[Value]) {
        let mut all: Vec<_> = (0..shape.len())
            .map(|i| match shape.lane(i) {
                F64 => self.body.b.ins().f64const(0.0),
                _ => self.body.b.ins().iconst(I64, 0),
            })
            .collect();
        for (i, &lane) in shape.live().zip(lanes) {
            all[i] = lane;
        }
        self.bind_fields(id, shape, &all);
    }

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

    pub(super) fn define_fields(&mut self, id: ValueId, lanes: &[Value]) {
        if let Some((_, vars)) = self.fields.get(&id) {
            for (&v, &x) in vars.iter().zip(lanes) {
                self.body.b.def_var(v, x);
            }
        }
    }

    /// Copy a record back from the registers of a versioned loop.
    pub(super) fn restore_fields(&mut self, id: ValueId) {
        let row = &self.promoted.rows[&id];
        let lanes: Vec<_> = row.iter().map(|r| self.body.b.use_var(r.0)).collect();
        self.define_fields(id, &lanes);
    }

    /// A virtual record never stores a reusable box. Take its tokens off the
    /// edge, which then drops the view. The consumer finds an empty Slot.
    pub(super) fn virtual_tokens(
        &self,
        transfer: &abi::Transfer,
        dead: &mut Vec<ValueId>,
    ) -> Option<abi::Transfer> {
        let mut slots = transfer.acquire.iter().map(|t| t.slot);
        if !slots.any(|v| self.fields.contains_key(&v)) {
            return None;
        }
        let mut transfer = transfer.clone();
        transfer.acquire.retain(|t| {
            let taken = self.fields.contains_key(&t.slot);
            dead.extend(taken.then_some(t.slot));
            !taken
        });
        Some(transfer)
    }

    /// Read the fields of each virtual parameter on a framed edge, before the
    /// runtime moves or releases anything. The reference to a view follows the
    /// edge from Slot to Slot like that of any owner, and [`select`] allows
    /// just one. A flat record has no reference, so its Slots stay empty. A
    /// box which arrives there dies.
    pub(super) fn edge_records(
        &mut self,
        f: &Function,
        e: &ir::core::Edge,
        edge: &mut map::Copies,
        dead: &mut Vec<ValueId>,
    ) -> Vec<(ValueId, Vec<Value>)> {
        let params = &f.blocks[e.target.0].params;
        let mut out = vec![];
        for (d, &v) in params[params.len() - e.args.len()..].iter().zip(&e.args) {
            let Some(&(shape, _)) = self.fields.get(&d.id) else {
                continue;
            };
            out.push((d.id, self.field_lanes(v, shape)));
            if shape.scalar()
                && let Some(moved) = edge.discard(d.id)
                && moved
                && !self.fields.contains_key(&v)
                && !dead.contains(&v)
            {
                dead.push(v);
            }
        }
        out
    }

    pub(super) fn bind_fields(&mut self, id: ValueId, shape: Fields, lanes: &[Value]) {
        self.define_fields(id, lanes);
        // Keep the references in the original Slot and its extra ones for the
        // runtime's ordinary edge, exception and frame cleanup. No helper
        // observes a virtual box. Its parent owns what a loan shows.
        if self.heap.is_none() && !self.loans.contains(&id) {
            for (n, k) in shape.owners().enumerate() {
                let at = self.owner_slot(id, n);
                let b = &mut self.body.b;
                let zero = b.ins().iconst(I64, 0);
                let flags = MemFlagsData::new();
                // KIND and BORROWED share this word.
                b.ins().store(flags, zero, at, scalar::KIND);
                b.ins().store(flags, lanes[k], at, scalar::OWNER);
            }
        }
    }

    /// The Slot in a frame that keeps the owner `n` of a virtual record.
    fn owner_slot(&mut self, id: ValueId, n: usize) -> Value {
        if n == 0 {
            return self.address(id);
        }
        let slot = i64::from(self.map.extra(id, n).0);
        let b = &mut self.body.b;
        b.ins().iadd_imm_s(
            self.frame,
            i64::from(shiki_rt::layout::SLOTS) + i64::from(shiki_rt::layout::STRIDE) * slot,
        )
    }

    /// The owners in `words` of a virtual record now belong to somebody else.
    pub(super) fn forget_fields(&mut self, id: ValueId, words: std::ops::Range<usize>) {
        let shape = self.fields[&id].0;
        if self.heap.as_ref().is_some_and(|h| h.pins.contains(&id)) {
            return;
        }
        let zero = self.body.b.ins().iconst(I64, 0);
        for (n, k) in shape
            .owners()
            .enumerate()
            .filter(|(_, k)| words.contains(k))
        {
            if self.heap.is_some() {
                let var = self.fields[&id].1[k];
                self.body.b.def_var(var, zero);
            } else {
                let at = self.owner_slot(id, n);
                let b = &mut self.body.b;
                b.ins().store(MemFlagsData::new(), zero, at, scalar::OWNER);
            }
        }
    }

    /// The references a projection `id` holds on the views in `words` of its
    /// record `v`. A virtual record has no others, so a record that dies here
    /// gives them away. Returns whether nothing of the record is left.
    fn project_views(
        &mut self,
        id: ValueId,
        v: ValueId,
        words: std::ops::Range<usize>,
        lanes: &[Value],
        step: &abi::Step,
    ) -> bool {
        let shape = self.fields[&v].0;
        let (inside, outside): (Vec<_>, Vec<_>) = shape.owners().partition(|k| words.contains(k));
        if inside.is_empty() || self.loans.contains(&id) {
            return false;
        }
        let pinned = self.heap.as_ref().is_some_and(|h| h.pins.contains(&v));
        let last = step.last_projection && !pinned && !self.literals.contains(&v);
        let taken = (step.take || last) && !self.loans.contains(&v);
        if taken {
            self.forget_fields(v, words);
        } else {
            for k in inside {
                self.retain_owner(lanes[k]);
            }
        }
        taken && outside.is_empty()
    }

    pub(super) fn field_op(
        &mut self,
        p: &Program<Function>,
        inst: &Instruction,
        step: &abi::Step,
    ) -> Result<bool, Error> {
        let d = &inst.result;
        let mut taken = false;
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
                // One value can fill several fields, each with a reference.
                let mut owned = BTreeMap::<ValueId, usize>::new();
                for &(k, v) in fields {
                    let range = shape
                        .range(k.0)
                        .ok_or_else(|| reject(d.span, "record lane"))?;
                    if let Some(&(child, _)) = self.fields.get(&v) {
                        lanes[range].copy_from_slice(&self.field_lanes(v, child));
                        if child.scalar() {
                            continue;
                        }
                    } else if shape.owners().any(|k| k == range.start) {
                        // All views share the owner, pointer and length layout.
                        lanes[range].copy_from_slice(&self.bundle(v, Pass::View(4)));
                    } else {
                        lanes[range.start] = self.read(v);
                        continue;
                    }
                    *owned.entry(v).or_default() += 1;
                }
                for &(k, v) in fields {
                    let Some(rest) = owned.get_mut(&v) else {
                        continue;
                    };
                    *rest -= 1;
                    if *rest == 0
                        && step.args.contains(&Action::Move(v))
                        && !self.loans.contains(&v)
                    {
                        self.forget(v);
                        continue;
                    }
                    let range = shape.range(k.0).unwrap();
                    for k in shape.owners().filter(|k| range.contains(k)) {
                        self.retain_owner(lanes[k]);
                    }
                }
                self.bind_fields(d.id, shape, &lanes);
            }
            Op::Field(v, k) => {
                let Some(&(shape, _)) = self.fields.get(v) else {
                    // The item of a heap, out of the tuple of the portable
                    // `pop`. Its box dies as soon as the fields are read, and
                    // until then the Slot of the result is that of a box.
                    let Some((shape, vars)) = self.fields.remove(&d.id) else {
                        return Ok(false);
                    };
                    debug_assert!(self.heap.is_none() && shape.flat());
                    let slot = self.map.slot(d.id).0 as usize;
                    let site = self.raw_site(d.span, slot, k.0 as i64, &[*v], &[])?;
                    self.operation(site, 11);
                    let lanes: Vec<_> = (0..shape.len())
                        .map(|k| self.heap_field(d.id, k, Pass::Scalar(shape.lane(k)))[0])
                        .collect();
                    let mut dead = vec![d.id];
                    dead.extend(step.last_projection.then_some(*v));
                    self.transfer(&[], &[], 0, &dead, &[], &[])?;
                    self.fields.insert(d.id, (shape, vars));
                    self.define_fields(d.id, &lanes);
                    return Ok(true);
                };
                let range = shape
                    .range(k.0)
                    .ok_or_else(|| reject(d.span, "projection lane"))?;
                let lanes = self.field_lanes(*v, shape);
                let values = &lanes[range.clone()];
                taken = self.project_views(d.id, *v, range.clone(), &lanes, step);
                if let Some(&(child, _)) = self.fields.get(&d.id) {
                    self.bind_fields(d.id, child, values);
                } else if shape.owners().any(|k| k == range.start) {
                    let repr = if matches!(d.ty, IrTy::Array(_)) {
                        Repr::Array
                    } else {
                        Repr::String
                    };
                    let pass =
                        heap::pass(p, &d.ty, repr).ok_or_else(|| reject(d.span, "view field"))?;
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
                if self.heap.is_none() && step.last_projection && !shape.scalar() && !taken {
                    self.transfer(&[], &[], 0, &[*v], &[], &[])?;
                }
            }
            _ => return Ok(false),
        }
        if self.heap.is_some() && !taken {
            self.release_last(inst, step);
        }
        Ok(true)
    }
}
