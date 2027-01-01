//! Records that own collections, carried as their fields (#1245).
//!
//! `nn.neurons[i].output = x` builds a new record for every assignment: it
//! moves each field out of the old one and into the next. A loop over such a
//! state pays for that in each iteration, although only one field changes:
//!
//! ```text
//! loop(s)                          loop(a, b)
//!   a = field s.0                    c = update a, i, x
//!   b = field s.1            =>      jump loop(c, b)
//!   c = update a, i, x
//!   jump loop(record {c, b})
//! ```
//!
//! [`super::run`] does the same for records with shallow fields, if it sees all
//! of their constructors. A state usually enters as a parameter and leaves as a
//! result, so this pass also reads the fields of any other value where it joins
//! the flow, and builds the record where something needs all of it. Both cost
//! something, so a flow changes only if that saves more constructors than it
//! adds, weighted by the loops around them.
//!
//! The rewritten program is ordinary Core. The ownership plan moves the fields
//! out of a record that ends at the join, and copies an array on write exactly
//! if the record kept it shared before: a field has an owner for each record
//! that holds it, and no record lives longer than it did. A constructor can
//! only fail for the depth of its value, so the types bound that statically.
use super::super::{bounds, cse, inline};
use super::*;
use crate::ir::Program;
use std::collections::BTreeSet;

/// Each round splits the records inside those of the last one.
const ROUNDS: usize = 4;
/// Every field of a split record can become one more parameter of a loop.
const MAX_FIELDS: usize = 16;
/// Far below `VALUE_DEPTH_LIMIT` on every target.
const MAX_DEPTH: usize = 200;
/// The levels of a balanced tree with as many elements as fit in memory.
const TREE: usize = 128;

pub(in crate::ir::opt) fn run(p: &mut Program<Function>) -> bool {
    let mut types = Types::default();
    let mut changed = false;
    for (n, f) in p.functions.iter_mut().enumerate() {
        refusal::enter(Pass::States, n, &f.signature.item.name);
        let mut split_any = false;
        // Kernels and fused bodies of the prelude depend on its exact form.
        if f.declaration.is_some() || f.prelude_item().is_some() {
            continue;
        }
        for _ in 0..ROUNDS {
            refusal::restart(Pass::States);
            if !split(f, &p.adts, &mut types) {
                break;
            }
            // Most fields pass through a loop unchanged.
            cse::forward(f);
            compact_function(f);
            split_any = true;
        }
        if split_any && gather(f, &p.adts, &mut types) {
            compact_function(f);
        }
        changed |= split_any;
    }
    changed
}

/// The records that can be split, and how deep their values can be.
#[derive(Default)]
struct Types {
    fields: BTreeMap<IrTy, Option<Vec<IrTy>>>,
    depths: BTreeMap<IrTy, Option<usize>>,
}

impl Types {
    fn fields(&mut self, ty: &IrTy, adts: &[Adt]) -> Option<&[IrTy]> {
        if !matches!(ty, IrTy::Adt(..)) {
            return None;
        }
        if !self.fields.contains_key(ty) {
            let fields = self.find(ty, adts);
            self.fields.insert(ty.clone(), fields);
        }
        self.fields[ty].as_deref()
    }

    fn find(&mut self, ty: &IrTy, adts: &[Adt]) -> Option<Vec<IrTy>> {
        let IrTy::Adt(id, args) = ty else {
            return None;
        };
        let adt = &adts[id.0];
        let Shape::Record(fields) = &adt.shape else {
            return None;
        };
        let opaque = |f: &crate::ir::Field| matches!(f.item.name.as_str(), "0" | "@inner");
        if pinned(ty, adts)
            || adt.has_reserved_name()
            || !(1..=MAX_FIELDS).contains(&fields.len())
            || fields.iter().any(opaque)
        {
            return None;
        }
        let fields: Vec<_> = fields
            .iter()
            .map(|f| crate::ir::subst(&f.ty, args))
            .collect();
        self.depth(ty, adts, &mut vec![])?;
        // Records of scalars have cheaper ways (#1244).
        let owns = |ty: &IrTy| match ty {
            IrTy::Array(_) | IrTy::Octets => true,
            ty => is_map(ty, adts) || matches!(ty, IrTy::Adt(..)),
        };
        fields.iter().any(owns).then_some(fields)
    }

    /// The greatest depth of a value of this type, unless it has no bound.
    fn depth(&mut self, ty: &IrTy, adts: &[Adt], above: &mut Vec<IrTy>) -> Option<usize> {
        let depth = match ty {
            IrTy::Unit | IrTy::Never | IrTy::Int | IrTy::Bool => Some(0),
            IrTy::Char | IrTy::F64 | IrTy::F32 => Some(0),
            IrTy::String | IrTy::StrView | IrTy::Octets => Some(1),
            IrTy::Array(t) | IrTy::Slice(t) => Some(self.depth(t, adts, above)? + 1),
            IrTy::Adt(id, args) => {
                if let Some(&depth) = self.depths.get(ty) {
                    return depth;
                }
                if above.len() == 16 || above.contains(ty) {
                    return None;
                }
                above.push(ty.clone());
                let depth = if is_map(ty, adts) {
                    let depths = args.iter().map(|t| self.depth(t, adts, above));
                    depths
                        .collect::<Option<Vec<_>>>()
                        .map(|d| TREE + d.into_iter().max().unwrap_or(0))
                } else {
                    let fields: Vec<_> = match &adts[id.0].shape {
                        Shape::Record(fields) => fields.iter().collect(),
                        Shape::Enum(cases) => cases.iter().flat_map(|c| &c.1).collect(),
                    };
                    let depths = fields
                        .into_iter()
                        .map(|f| self.depth(&crate::ir::subst(&f.ty, args), adts, above));
                    depths
                        .collect::<Option<Vec<_>>>()
                        .map(|d| 1 + d.into_iter().max().unwrap_or(0))
                };
                above.pop();
                let depth = depth.filter(|&d| d <= MAX_DEPTH);
                // A failure can be due to the types above.
                if depth.is_some() || above.is_empty() {
                    self.depths.insert(ty.clone(), depth);
                }
                depth
            }
            // Closures and trait objects hide what they hold.
            _ => None,
        };
        depth.filter(|&d| d <= MAX_DEPTH)
    }
}

fn is_map(ty: &IrTy, adts: &[Adt]) -> bool {
    matches!(ty, IrTy::Adt(id, _) if matches!(adts[id.0].item.name.as_str(),
        "<prelude>::WgMap" | "std::wasmgc_prelude::WgMap"))
}

/// A position in front of an instruction, or of the terminator.
type Site = (usize, usize);

#[derive(Clone)]
enum Def {
    /// The fields, in their order.
    Record(Vec<ValueId>),
    Join,
    /// A parameter, a result, an element: a box that exists already.
    Source,
}

struct Value {
    def: Def,
    ty: IrTy,
    block: usize,
    /// Every use that needs the whole value.
    uses: Vec<Site>,
    /// The joins that it flows into, and the block of the edge.
    flows: Vec<(usize, ValueId)>,
    /// The constructors around it.
    around: Vec<ValueId>,
}

/// How often each block runs, compared with one call of the function.
struct Weights {
    depths: Vec<usize>,
    /// Blocks that not every iteration of their loop reaches.
    rare: Vec<bool>,
}

impl Weights {
    /// The unit leaves room for the fractions below.
    const ONE: usize = 8;

    fn new(f: &Function) -> Self {
        let depths = inline::loop_depths(f);
        let next: Vec<Vec<usize>> = f.blocks.iter().map(successors).collect();
        let dominance = inline::Dominance::new(&next);
        let preds = bounds::predecessors(f);
        let count = f.blocks.len();
        // The ends of a loop, or of the function outside of every loop.
        let exit = |b: &usize| {
            matches!(
                f.blocks[*b].terminator.as_ref().unwrap().kind,
                Exit::Return(_)
            )
        };
        let mut ends = vec![(count + 1, (0..count).filter(exit).collect::<Vec<_>>()); count];
        for (header, from) in preds.iter().enumerate() {
            let latches: Vec<_> = from
                .iter()
                .copied()
                .filter(|&b| dominance.dominates(header, b))
                .collect();
            if latches.is_empty() {
                continue;
            }
            let mut body = BTreeSet::from([header]);
            let mut work = latches.clone();
            while let Some(b) = work.pop() {
                if body.insert(b) {
                    work.extend(&preds[b]);
                }
            }
            // The smallest loop around a block is the innermost one.
            for &b in &body {
                if body.len() < ends[b].0 {
                    ends[b] = (body.len(), latches.clone());
                }
            }
        }
        let rare = ends
            .iter()
            .enumerate()
            .map(|(b, (_, ends))| !ends.iter().all(|&end| dominance.dominates(b, end)))
            .collect();
        Self { depths, rare }
    }

    /// What a constructor costs at most.
    fn cost(&self, b: usize) -> usize {
        Self::ONE << (3 * self.depths[b].min(6))
    }

    /// What is saved without one.
    fn gain(&self, b: usize) -> usize {
        self.cost(b) / if self.rare[b] { 4 } else { 1 }
    }
}

fn successors(b: &crate::ir::core::BasicBlock) -> Vec<usize> {
    dce::block_successors(b)
        .into_iter()
        .map(|id| id.0)
        .collect()
}

fn collect(f: &Function, adts: &[Adt], types: &mut Types) -> BTreeMap<ValueId, Value> {
    // A parameter without an argument: the payload of a case, or a handler.
    let mut implicit = vec![false; f.blocks.len()];
    implicit[0] = true;
    for b in &f.blocks {
        if let Some(h) = b.unwind {
            implicit[h.0] = true;
        }
        for e in cse::edges(&b.terminator.as_ref().unwrap().kind) {
            implicit[e.target.0] |= e.args.len() != f.blocks[e.target.0].params.len();
        }
    }
    let mut values = BTreeMap::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        let mut add = |d: &Definition, def| {
            if types.fields(&d.ty, adts).is_some() {
                let value = Value {
                    def,
                    ty: d.ty.clone(),
                    block: bi,
                    uses: vec![],
                    flows: vec![],
                    around: vec![],
                };
                values.insert(d.id, value);
            }
        };
        for d in &b.params {
            let joined = if implicit[bi] { Def::Source } else { Def::Join };
            add(d, joined);
        }
        for i in &b.instructions {
            let def = match &i.op {
                // Core stores operands in evaluation order.
                Op::Record(fields) => {
                    let mut fields = fields.clone();
                    fields.sort_by_key(|f| f.0.0);
                    Def::Record(fields.into_iter().map(|f| f.1).collect())
                }
                _ => Def::Source,
            };
            add(&i.result, def);
        }
    }
    for (bi, b) in f.blocks.iter().enumerate() {
        for (at, i) in b.instructions.iter().enumerate() {
            if matches!(i.op, Op::Field(..)) {
                continue;
            }
            let parent = matches!(i.op, Op::Record(_)).then_some(i.result.id);
            visit_op_values(&i.op, |v| {
                if let Some(v) = values.get_mut(&v) {
                    v.uses.push((bi, at));
                    v.around.extend(parent);
                }
            });
        }
        let end = (bi, b.instructions.len());
        let exit = &b.terminator.as_ref().unwrap().kind;
        let edges = cse::edges(exit);
        if let Exit::Return(v) | Exit::Switch { value: v, .. } = exit
            && let Some(v) = values.get_mut(v)
        {
            v.uses.push(end);
        }
        for e in edges {
            let params = &f.blocks[e.target.0].params;
            for (v, d) in e.args.iter().zip(&params[params.len() - e.args.len()..]) {
                let join = values
                    .get(&d.id)
                    .is_some_and(|d| matches!(d.def, Def::Join));
                if let Some(v) = values.get_mut(v) {
                    if join {
                        v.flows.push((bi, d.id));
                    } else {
                        v.uses.push(end);
                    }
                }
            }
        }
    }
    values
}

/// Joins and constructors which have to change together.
fn groups(values: &BTreeMap<ValueId, Value>) -> Vec<Vec<ValueId>> {
    let mut links: BTreeMap<ValueId, Vec<ValueId>> = BTreeMap::new();
    for (&v, value) in values {
        if matches!(value.def, Def::Source) {
            continue;
        }
        links.entry(v).or_default();
        for &(_, d) in &value.flows {
            links.entry(v).or_default().push(d);
            links.entry(d).or_default().push(v);
        }
    }
    let mut seen = BTreeSet::new();
    let mut out = vec![];
    for &root in links.keys() {
        if !seen.insert(root) {
            continue;
        }
        let mut group = vec![root];
        let mut k = 0;
        while k < group.len() {
            for &v in &links[&group[k]] {
                if seen.insert(v) {
                    group.push(v);
                }
            }
            k += 1;
        }
        out.push(group);
    }
    out
}

/// Whether a group saves more than it costs. A constructor with another use
/// stays where it is.
fn pays(
    values: &BTreeMap<ValueId, Value>,
    group: &[ValueId],
    weights: &Weights,
    sources: &BTreeMap<ValueId, BTreeSet<(ValueId, usize)>>,
) -> bool {
    let (mut gain, mut cost) = (0usize, 0usize);
    for v in group {
        let value = &values[v];
        match value.def {
            Def::Record(_) if value.uses.is_empty() => gain += weights.gain(value.block),
            // Its fields get another owner each.
            Def::Record(_) if !value.flows.is_empty() => cost += weights.cost(value.block) / 2,
            Def::Record(_) | Def::Source => {}
            Def::Join => {
                let blocks: BTreeSet<_> = value.uses.iter().map(|u| u.0).collect();
                cost += blocks.iter().map(|&b| weights.cost(b)).sum::<usize>();
                let reads = sources.get(v).into_iter().flatten();
                cost += reads.map(|&(_, b)| weights.cost(b) / 2).sum::<usize>();
            }
        }
    }
    gain > cost
}

fn split(f: &mut Function, adts: &[Adt], types: &mut Types) -> bool {
    let constructors = f.blocks.iter().flat_map(|b| &b.instructions);
    let mut constructors = constructors.filter(|i| matches!(i.op, Op::Record(_)));
    if !constructors.any(|i| types.fields(&i.result.ty, adts).is_some()) {
        return false;
    }
    // Dominance is only guaranteed on reachable blocks.
    if let Some(dead) = dce::reachable_blocks(f).iter().position(|live| !live) {
        refusal::refuse(Pass::States, "unreachable-block", || {
            (false, format!("b{dead}"))
        });
        return false;
    }
    let values = collect(f, adts, types);
    let weights = Weights::new(f);
    // The boxes that flow into each join.
    let mut sources: BTreeMap<ValueId, BTreeSet<(ValueId, usize)>> = BTreeMap::new();
    for (&v, value) in &values {
        if matches!(value.def, Def::Source) {
            for &(b, d) in &value.flows {
                sources.entry(d).or_default().insert((v, b));
            }
        }
    }
    let mut groups = groups(&values);
    // A container goes first. Its fields then join the flows of their own.
    let mut depth = |ty| types.depth(ty, adts, &mut vec![]);
    groups.sort_by_key(|g| std::cmp::Reverse(depth(&values[&g[0]].ty)));
    let mut member = BTreeSet::new();
    for group in groups {
        let refuse = |reason| {
            refusal::refuse(Pass::States, reason, || {
                let looped = group.iter().any(|v| weights.depths[values[v].block] > 0);
                (looped, type_name(&values[&group[0]].ty, adts))
            });
        };
        if !group
            .iter()
            .any(|v| matches!(values[v].def, Def::Record(_)))
        {
            continue;
        }
        if group
            .iter()
            .any(|v| values[v].around.iter().any(|r| member.contains(r)))
        {
            refuse("container-replaced");
        } else if !pays(&values, &group, &weights, &sources) {
            refuse("no-saving");
        } else {
            refusal::accept(Pass::States);
            member.extend(group);
        }
    }
    if member.is_empty() {
        return false;
    }
    rewrite(f, adts, types, &values, &member);
    true
}

/// Read a box in front of a branch if each arm takes fields out of it.
///
/// The box then ends in one place, and not once in each arm, so the next
/// constructor behind the arms can take its storage.
fn gather(f: &mut Function, adts: &[Adt], types: &mut Types) -> bool {
    let preds = bounds::predecessors(f);
    let next: Vec<Vec<usize>> = f.blocks.iter().map(successors).collect();
    let dominance = inline::Dominance::new(&next);
    let values = collect(f, adts, types);
    let mut reads: BTreeMap<ValueId, BTreeMap<usize, BTreeSet<usize>>> = BTreeMap::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        for i in &b.instructions {
            if let Op::Field(v, k) = i.op
                && values.contains_key(&v)
            {
                let blocks = reads.entry(v).or_default();
                blocks.entry(bi).or_default().insert(k.0);
            }
        }
    }
    let size = f.blocks.iter();
    let size = size.map(|b| b.params.len() + b.instructions.len());
    let mut id: usize = size.sum();
    let mut aliases = BTreeMap::new();
    for (v, blocks) in &reads {
        let value = &values[v];
        let fork = blocks.keys().find_map(|&b| {
            let [fork] = preds[b][..] else {
                return None;
            };
            let arms: BTreeSet<_> = next[fork].iter().copied().collect();
            let all = |b: &usize| preds[*b] == [fork] && blocks.contains_key(b);
            (arms.len() > 1 && arms.iter().all(all)).then_some((fork, arms))
        });
        let Some((fork, arms)) = fork else {
            continue;
        };
        // A box that lives on would share its fields too early.
        let flows = value.flows.iter().map(|u| u.0);
        let whole: BTreeSet<_> = value.uses.iter().map(|u| u.0).chain(flows).collect();
        let mut fields = BTreeSet::new();
        let mut seen = arms.clone();
        let mut work: Vec<_> = arms.into_iter().collect();
        let mut ends = true;
        while let Some(b) = work.pop() {
            let handles = f.blocks[fork].unwind.is_some_and(|h| h.0 == b);
            let behind = !blocks.contains_key(&b) || dominance.dominates(fork, b);
            if b == fork || handles || !behind || whole.contains(&b) {
                ends = false;
                break;
            }
            fields.extend(blocks.get(&b).into_iter().flatten().copied());
            let after = next[b].iter().copied();
            work.extend(after.filter(|&b| seen.insert(b)));
        }
        if !ends {
            continue;
        }
        let types = types.fields(&value.ty, adts).unwrap();
        let b = &mut f.blocks[fork];
        let span = b.terminator.as_ref().unwrap().span;
        let first = id;
        for &k in &fields {
            b.instructions.push(Instruction {
                result: Definition {
                    id: ValueId(id),
                    ty: types[k].clone(),
                    span,
                },
                op: Op::Field(*v, FieldId(k)),
            });
            id += 1;
        }
        for b in seen {
            f.blocks[b].instructions.retain(|i| match i.op {
                Op::Field(w, k) if w == *v => {
                    let at = fields.range(..k.0).count();
                    aliases.insert(i.result.id, ValueId(first + at));
                    false
                }
                _ => true,
            });
        }
    }
    rename(f, &aliases);
    !aliases.is_empty()
}

fn rename(f: &mut Function, aliases: &BTreeMap<ValueId, ValueId>) {
    let resolve = |v: &mut ValueId| {
        while let Some(alias) = aliases.get(v) {
            *v = *alias;
        }
    };
    for b in &mut f.blocks {
        for i in &mut b.instructions {
            visit_op_values_mut(&mut i.op, resolve);
        }
        visit_exit_values_mut(&mut b.terminator.as_mut().unwrap().kind, resolve);
    }
}

fn rewrite(
    f: &mut Function,
    adts: &[Adt],
    types: &mut Types,
    values: &BTreeMap<ValueId, Value>,
    member: &BTreeSet<ValueId>,
) {
    let size = f.blocks.iter();
    let size = size.map(|b| b.params.len() + b.instructions.len());
    let next = std::cell::Cell::new(size.sum());
    let fresh = || ValueId(next.replace(next.get() + 1));
    // The fields of each member, and those which stay as they are.
    let mut lanes: BTreeMap<ValueId, Vec<ValueId>> = BTreeMap::new();
    let kept = |v: &ValueId| {
        let value = &values[v];
        matches!(value.def, Def::Record(_)) && !value.uses.is_empty()
    };
    for v in member {
        let ids = match &values[v].def {
            Def::Record(fields) => fields.clone(),
            _ => {
                let fields = types.fields(&values[v].ty, adts).unwrap();
                fields.iter().map(|_| fresh()).collect()
            }
        };
        lanes.insert(*v, ids);
    }
    let split = |v: &ValueId| member.contains(v) && !kept(v);
    let joined: Vec<Vec<bool>> = f
        .blocks
        .iter()
        .map(|b| b.params.iter().map(|d| member.contains(&d.id)).collect())
        .collect();
    let mut aliases = BTreeMap::new();
    for b in &mut f.blocks {
        b.params = std::mem::take(&mut b.params)
            .into_iter()
            .flat_map(|d| {
                if !member.contains(&d.id) {
                    return vec![d];
                }
                let fields = types.fields(&d.ty, adts).unwrap().iter();
                let ids = lanes[&d.id].iter();
                ids.zip(fields)
                    .map(|(&id, ty)| Definition {
                        id,
                        ty: ty.clone(),
                        span: d.span,
                    })
                    .collect()
            })
            .collect();
        // One box for all uses of a join in this block.
        let mut built: BTreeMap<ValueId, ValueId> = BTreeMap::new();
        let mut whole = |v: &mut ValueId, out: &mut Vec<Instruction>, span| {
            if !split(v) {
                return;
            }
            *v = *built.entry(*v).or_insert_with(|| {
                let id = fresh();
                let fields = lanes[v].iter().copied().enumerate().map(field).collect();
                out.push(Instruction {
                    result: Definition {
                        id,
                        ty: values[v].ty.clone(),
                        span,
                    },
                    op: Op::Record(fields),
                });
                id
            });
        };
        let mut out = Vec::with_capacity(b.instructions.len());
        for mut i in std::mem::take(&mut b.instructions) {
            if split(&i.result.id) {
                continue;
            }
            match i.op {
                Op::Field(v, k) if split(&v) => {
                    aliases.insert(i.result.id, lanes[&v][k.0]);
                    continue;
                }
                Op::Field(..) => {}
                _ => visit_op_values_mut(&mut i.op, |v| whole(v, &mut out, i.result.span)),
            }
            out.push(i);
        }
        let end = b.terminator.as_mut().unwrap();
        let span = end.span;
        if let Exit::Return(v) | Exit::Switch { value: v, .. } = &mut end.kind {
            whole(v, &mut out, span);
        }
        // The fields of a box, read once behind everything else in the block.
        let mut read: BTreeMap<ValueId, Vec<ValueId>> = BTreeMap::new();
        for e in cse::edges_mut(&mut end.kind) {
            let params = &joined[e.target.0];
            let explicit = &params[params.len() - e.args.len()..];
            let mut args = Vec::with_capacity(explicit.len());
            for (v, joined) in std::mem::take(&mut e.args).iter_mut().zip(explicit) {
                if !joined {
                    whole(v, &mut out, span);
                    args.push(*v);
                } else if let Some(ids) = lanes.get(v) {
                    args.extend(ids);
                } else {
                    let ids = read.entry(*v).or_insert_with(|| {
                        let fields = types.fields(&values[v].ty, adts).unwrap();
                        let read = fields.iter().enumerate().map(|(k, ty)| Instruction {
                            result: Definition {
                                id: fresh(),
                                ty: ty.clone(),
                                span,
                            },
                            op: Op::Field(*v, FieldId(k)),
                        });
                        let read: Vec<_> = read.collect();
                        let ids = read.iter().map(|i| i.result.id).collect();
                        out.extend(read);
                        ids
                    });
                    args.extend(&*ids);
                }
            }
            e.args = args;
        }
        b.instructions = out;
    }
    rename(f, &aliases);
}
