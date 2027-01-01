//! Scalar replacement for verified, shallow Core aggregates (#615).
//! Analyze original IDs, then rewrite definitions, uses and edges together.
pub(super) mod lanes;
pub(super) mod native;
pub(super) mod states;
use super::refusal::{self, Pass, Reason};
use super::{
    compact_function, dce, visit_exit_values, visit_exit_values_mut, visit_op_values,
    visit_op_values_mut,
};
use crate::ir::{
    Adt, FieldId, IrTy, Literal, Shape, ValueId, VariantId,
    core::{Definition, Edge, Exit, Function, Instruction, Op, SwitchCase},
};
use std::collections::BTreeMap;

struct Parts {
    tag: Option<VariantId>,
    fields: Vec<ValueId>,
}

// Flat buffers and their views may share an owner, but its elements cannot
// carry arbitrary depth. Never infer depth from the fields actually read.
pub(super) fn shallow(ty: &IrTy) -> bool {
    let leaf = |t: &IrTy| {
        matches!(
            t,
            IrTy::Unit
                | IrTy::Bool
                | IrTy::Int
                | IrTy::F64
                | IrTy::F32
                | IrTy::Char
                | IrTy::String
                | IrTy::StrView
                | IrTy::Octets
        )
    };
    leaf(ty) || matches!(ty, IrTy::Array(t) | IrTy::Slice(t) if leaf(t))
}

struct Plan {
    // A directly constructed selector can have other uses, including
    // diagnostic formatting on a failure arm. Only simplify its switch.
    known: BTreeMap<ValueId, Parts>,
    nested: bool,
    split: BTreeMap<ValueId, Parts>,
    params: BTreeMap<ValueId, Vec<Definition>>,
    /// Definitions of loop-carried values that escape after the loop (#1141).
    escaping: BTreeMap<ValueId, Definition>,
}

pub(super) fn run(f: &mut Function, matches: &[bool], adts: &[Adt]) -> bool {
    if !f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .any(|i| matches!(i.op, Op::Record(_) | Op::Variant(..)))
    {
        return false;
    }
    // Dominance is only guaranteed on reachable blocks. In particular, don't
    // create cyclic aliases from dead code when unreachable-blocks is off.
    if let Some(dead) = dce::reachable_blocks(f).iter().position(|live| !live) {
        refusal::refuse(Pass::Sroa, "unreachable-block", || {
            (false, format!("b{dead}"))
        });
        return false;
    }
    // A known switch can expose the inner record of e.g. Ok(record).
    let mut changed = !f.inline_paths.is_empty() && specialize_switches(f, matches);
    for _ in 0..3 {
        refusal::restart(Pass::Sroa);
        let plan = analyze(f, adts);
        if plan.split.is_empty() && plan.known.is_empty() {
            break;
        }
        changed = true;
        if !rewrite(f, plan) {
            break;
        }
        // A payload that was implicit is now an ordinary edge argument.
        // Forward it before considering the next layer (e.g. WgOk).
        super::cse::forward(f);
    }
    changed
}

// A constructor returning through a join into an inlined match can share
// that join with a different tag. Specialize just the empty jumps, keeping
// each logical frame entry/return, span and unwind edge. No dummy payloads
// are needed for the inactive arm. Keep the original constructor until
// normal escape and depth analysis proves it removable.
fn specialize_switches(f: &mut Function, matches: &[bool]) -> bool {
    use crate::ir::BlockId;
    let uses = dce::compute_use_counts(&f.blocks);
    let mut variants = BTreeMap::new();
    for i in f.blocks.iter().flat_map(|b| &b.instructions) {
        if let Op::Variant(tag, fields) = &i.op {
            variants.insert(i.result.id, (*tag, fields));
        }
    }
    let mut edits = Vec::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        let Exit::Jump(edge) = &b.terminator.as_ref().unwrap().kind else {
            continue;
        };
        let [v] = edge.args.as_slice() else { continue };
        let Some(&(tag, fields)) = variants.get(v) else {
            continue;
        };
        let join = edge.target;
        let mut selector = f.blocks[join.0].params[0].id;
        let mut last_join = join;
        let mut chain = vec![join];
        // Bound growth even in a long cascade of matches.
        for _ in 0..8 {
            let block = &f.blocks[chain.last().unwrap().0];
            if !block.instructions.is_empty() || block.unwind.is_some() {
                break;
            }
            match &block.terminator.as_ref().unwrap().kind {
                Exit::Jump(e) if e.args.is_empty() => chain.push(e.target),
                Exit::Jump(e) if e.args == [selector] && uses[selector.0] == 1 => {
                    last_join = e.target;
                    selector = f.blocks[last_join.0].params[0].id;
                    chain.push(last_join);
                }
                Exit::Switch { value, cases, .. } if *value == selector => {
                    // Limit code duplication to entering or returning from
                    // a small match of the prelude. Ordinary mixed-tag joins
                    // stay boxed.
                    if !f
                        .inline_path(bi)
                        .iter()
                        .chain(f.inline_path(chain.last().unwrap().0))
                        .any(|id| matches[id.0])
                    {
                        break;
                    }
                    let Some(case) = cases.iter().find(|c| c.variant == tag) else {
                        break;
                    };
                    if !case.edge.args.is_empty() {
                        break;
                    }
                    let target = case.edge.target;
                    // E.g. result_unwrap formats its input on Err only. A use
                    // on the selected path must still be dominated by the join.
                    if !reads_before_join(f, selector, target, last_join) {
                        edits.push((
                            bi,
                            chain,
                            Edge {
                                target,
                                args: fields.clone(),
                            },
                        ));
                    }
                    break;
                }
                _ => break,
            }
        }
    }
    if edits.is_empty() {
        return false;
    }
    for (bi, chain, mut edge) in edits {
        for id in chain.into_iter().rev() {
            let mut block = super::clone_block(&f.blocks[id.0]);
            block.params.clear();
            block.terminator.as_mut().unwrap().kind = Exit::Jump(edge);
            edge = Edge {
                target: BlockId(f.blocks.len()),
                args: Vec::new(),
            };
            f.inline_paths.push(f.inline_path(id.0).to_vec());
            f.blocks.push(block);
        }
        f.blocks[bi].terminator.as_mut().unwrap().kind = Exit::Jump(edge);
    }
    dce::eliminate_function_unreachable_blocks(f);
    super::cse::forward(f);
    true
}

fn reads_before_join(
    f: &Function,
    selector: ValueId,
    start: crate::ir::BlockId,
    join: crate::ir::BlockId,
) -> bool {
    let mut work = vec![start];
    let mut seen = vec![false; f.blocks.len()];
    seen[join.0] = true;
    while let Some(id) = work.pop() {
        if std::mem::replace(&mut seen[id.0], true) {
            continue;
        }
        let b = &f.blocks[id.0];
        let mut used = false;
        for i in &b.instructions {
            visit_op_values(&i.op, |v| used |= v == selector);
        }
        visit_exit_values(&b.terminator.as_ref().unwrap().kind, |v| {
            used |= v == selector
        });
        if used {
            return true;
        }
        work.extend(dce::block_successors(b));
    }
    false
}

/// What a `pop` puts around its parts, also after the `unwrap` of the prelude.
fn wrapper(adt: &Adt) -> bool {
    matches!(
        adt.item.name.as_str(),
        shiki_syntax::TUPLE | "<prelude>::WgOr" | "std::wasmgc_prelude::WgOr"
    ) || crate::native_abi::is_builtin_option_adt(adt)
}

// A fixed, shallow product has a statically bounded value depth even
// across a loop phi. Restrict substitution to monomorphic records and
// tuple/Option arguments. Never follow an arbitrary recursive type.
//
// `deep` also admits enums and arrays of bounded elements, each of which adds
// one level. Only the wrappers of a `pop` ask for it (#1242): a record
// of arrays keeps its storage for the moves and reuse of ADR 0348.
fn bounded(ty: &IrTy, adts: &[Adt], fuel: usize, deep: bool) -> bool {
    if shallow(ty) {
        return true;
    }
    if let IrTy::Array(item) | IrTy::Slice(item) = ty {
        return deep && fuel > 0 && bounded(item, adts, fuel - 1, deep);
    }
    let IrTy::Adt(id, args) = ty else {
        return false;
    };
    let adt = &adts[id.0];
    if fuel == 0 || adt.affine {
        return false;
    }
    let tuple = adt.item.name == shiki_syntax::TUPLE
        && matches!(&adt.shape, Shape::Record(fields)
            if fields.len() == args.len() && fields.iter().enumerate()
                .all(|(k, d)| d.ty == IrTy::Param(crate::ir::TypeParamId(k))));
    if tuple || crate::native_abi::is_builtin_option_adt(adt) {
        return args.len() <= 6 && args.iter().all(|t| bounded(t, adts, fuel - 1, deep));
    }
    let small = |fields: &[crate::ir::Field]| {
        fields.len() <= 6 && fields.iter().all(|d| bounded(&d.ty, adts, fuel - 1, deep))
    };
    !adt.has_reserved_name()
        && args.is_empty()
        && match &adt.shape {
            Shape::Record(fields) => small(fields),
            Shape::Enum(tags) => {
                deep && tags.len() <= 8 && tags.iter().all(|(_, fields)| small(fields))
            }
        }
}

pub(super) fn unit_enum_len(ty: &IrTy, adts: &[Adt]) -> Option<usize> {
    let IrTy::Adt(id, _) = ty else { return None };
    let adt = &adts[id.0];
    let Shape::Enum(tags) = &adt.shape else {
        return None;
    };
    (!adt.has_reserved_name() && !adt.affine && tags.iter().all(|(_, fields)| fields.is_empty()))
        .then_some(tags.len())
}

/// Values with an owner or an identity of their own. A copy of a cell would
/// miss later writes, and a rebuilt handle would lose its owner outside the
/// visible fields. `host_record` in core_opt.shiki has the same names.
fn pinned(ty: &IrTy, adts: &[Adt]) -> bool {
    let IrTy::Adt(id, _) = ty else { return false };
    let adt = &adts[id.0];
    let name = adt.item.name.as_str();
    adt.affine || matches!(name, "$Cell" | "@Handle") || name.starts_with("@host::")
}

/// Blocks that no loop can follow, themselves included.
fn terminal_blocks(f: &Function, cyclic: &[bool]) -> Vec<bool> {
    let from = super::bounds::predecessors(f);
    let mut terminal = vec![true; cyclic.len()];
    let mut work: Vec<_> = (0..cyclic.len()).filter(|&b| cyclic[b]).collect();
    while let Some(b) = work.pop() {
        if std::mem::replace(&mut terminal[b], false) {
            work.extend(&from[b]);
        }
    }
    terminal
}

/// Why a value keeps its aggregate. The first cause counts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    No,
    /// Uses that need the whole value.
    StoredInArray,
    StoredInAggregate,
    CallArgument,
    Returned,
    Operand,
    /// Definitions without visible fields.
    Parameter,
    CallResult,
    IndexedElement,
    OtherSource,
    /// The layout.
    Pinned,
    FieldType,
    SwitchEdge,
    Container,
}

impl Block {
    fn set(&mut self, why: Self) {
        if *self == Self::No {
            *self = why;
        }
    }

    fn user(op: &Op) -> Self {
        match op {
            Op::Array(_) | Op::Update { .. } => Self::StoredInArray,
            Op::Record(_) | Op::Variant(..) | Op::Environment(..) => Self::StoredInAggregate,
            Op::Call { .. } | Op::Perform(..) => Self::CallArgument,
            _ => Self::Operand,
        }
    }

    fn source(op: &Op) -> Self {
        match op {
            Op::Call { .. } | Op::Perform(..) => Self::CallResult,
            Op::Index(..) => Self::IndexedElement,
            _ => Self::OtherSource,
        }
    }

    fn reason(self) -> Reason {
        match self {
            Self::No => "none",
            Self::StoredInArray => "stored-in-array",
            Self::StoredInAggregate => "stored-in-aggregate",
            Self::CallArgument => "call-argument",
            Self::Returned => "returned",
            Self::Operand => "whole-value-use",
            Self::Parameter => "function-parameter",
            Self::CallResult => "call-result",
            Self::IndexedElement => "array-element",
            Self::OtherSource => "unknown-source",
            Self::Pinned => "pinned-identity",
            Self::FieldType => "field-type",
            Self::SwitchEdge => "switch-edge",
            Self::Container => "container-replaced",
        }
    }
}

/// Only for the report of [`refusal`].
fn type_name(ty: &IrTy, adts: &[Adt]) -> String {
    refusal::working();
    match ty {
        IrTy::Adt(id, _) => adts[id.0].item.name.clone(),
        _ => "<value>".into(),
    }
}

fn analyze(f: &Function, adts: &[Adt]) -> Plan {
    // EnumMap keys are an array of unit tags. Like an Int array, this
    // cannot hide an arbitrarily deep payload behind an aggregate field.
    let flat = |ty: &IrTy| {
        shallow(ty) || matches!(ty, IrTy::Array(key) if unit_enum_len(key, adts).is_some())
    };
    let size = f
        .blocks
        .iter()
        .map(|b| b.params.len() + b.instructions.len())
        .sum();
    let mut types = vec![&IrTy::Never; size];
    let mut spans = vec![f.blocks[0].terminator.as_ref().unwrap().span; size];
    for b in &f.blocks {
        for d in b
            .params
            .iter()
            .chain(b.instructions.iter().map(|i| &i.result))
        {
            types[d.id.0] = &d.ty;
            spans[d.id.0] = d.span;
        }
    }
    // A constructor and every parameter it may flow through must agree on
    // one layout. Walk *undirected* components: an escape or unknown input
    // poisons the whole component, even across backedges and swaps.
    let mut links = vec![Vec::new(); size];
    let mut blocked = vec![Block::No; size];
    let mut candidates = BTreeMap::new();
    let mut selectors = Vec::new();
    let mut params = BTreeMap::new();
    let mut leaves = vec![false; size];
    // A block that no loop follows runs at most once in each call. If the
    // loops before it carry an aggregate as scalars, it can build the aggregate
    // for its own use. That replaces the one allocation of each iteration.
    let cyclic = super::inline::cyclic_blocks(f);
    let terminal = terminal_blocks(f, &cyclic);
    let mut carried = vec![false; size];
    let mut escapes = vec![Block::No; size];
    let mut within = Vec::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        let escape = if terminal[bi] {
            &mut escapes
        } else {
            &mut blocked
        };
        for i in &b.instructions {
            if !matches!(i.op, Op::Field(..) | Op::IsVariant(..)) {
                let user = Block::user(&i.op);
                visit_op_values(&i.op, |v| escape[v.0].set(user));
            }
            if let Op::Record(_) | Op::Variant(..) = i.op {
                visit_op_values(&i.op, |v| within.push((v, i.result.id)));
            }
        }
        if let Exit::Return(v) = &b.terminator.as_ref().unwrap().kind {
            escape[v.0].set(Block::Returned);
        }
    }
    for (bi, b) in f.blocks.iter().enumerate() {
        for p in &b.params {
            if bi == 0 {
                blocked[p.id.0].set(Block::Parameter);
            } else {
                params.insert(p.id, p.span);
                carried[p.id.0] = cyclic[bi];
            }
        }
        for i in &b.instructions {
            let parts = match &i.op {
                Op::Record(fs) => {
                    // Core stores operands in evaluation order, not field order.
                    let mut fields = vec![ValueId(0); fs.len()];
                    for &(k, v) in fs {
                        fields[k.0] = v;
                    }
                    Parts { tag: None, fields }
                }
                Op::Variant(tag, fields) => Parts {
                    tag: Some(*tag),
                    fields: fields.clone(),
                },
                _ => {
                    blocked[i.result.id.0].set(Block::source(&i.op));
                    continue;
                }
            };
            // A switch on a pinned variant can still select its case.
            if pinned(&i.result.ty, adts) {
                blocked[i.result.id.0].set(Block::Pinned);
            } else {
                leaves[i.result.id.0] = parts.fields.iter().all(|v| flat(types[v.0]));
            }
            candidates.insert(i.result.id, parts);
        }
        let exit = &b.terminator.as_ref().unwrap().kind;
        let mut link = |edge: &Edge| {
            for (&v, d) in edge.args.iter().zip(&f.blocks[edge.target.0].params) {
                if matches!(d.ty, IrTy::Adt(..)) {
                    links[v.0].push(d.id);
                    links[d.id.0].push(v);
                }
            }
        };
        match exit {
            Exit::Jump(e) => link(e),
            Exit::Branch { then_, else_, .. } => {
                link(then_);
                link(else_);
            }
            Exit::Switch {
                value,
                cases,
                default,
            } => {
                selectors.push(*value);
                // Cases prepend implicit payloads. Keep their convention,
                // including joins also reached by ordinary jumps.
                for e in cases.iter().map(|c| &c.edge).chain(default) {
                    for v in &e.args {
                        blocked[v.0].set(Block::SwitchEdge);
                    }
                    for d in &f.blocks[e.target.0].params {
                        blocked[d.id.0].set(Block::SwitchEdge);
                    }
                }
            }
            Exit::Return(_) => {}
            _ => visit_exit_values(exit, |v| blocked[v.0].set(Block::Operand)),
        }
    }
    // Only look through one proven shallow constructor, never an arbitrary
    // ADT. The inner allocation remains until the outer switch is gone.
    for (v, parts) in &candidates {
        let deep = matches!(types[v.0], IrTy::Adt(id, _) if wrapper(&adts[id.0]));
        let fuel = if deep { 4 } else { 3 };
        if !parts
            .fields
            .iter()
            .all(|x| leaves[x.0] || flat(types[x.0]) || bounded(types[x.0], adts, fuel, deep))
        {
            blocked[v.0].set(Block::FieldType);
        }
    }
    // Do not split both an aggregate and its container. A container stays if
    // it escapes itself and neither an edge nor a switch reads it.
    for (v, container) in within {
        if escapes[container.0] == Block::No
            || !links[container.0].is_empty()
            || selectors.contains(&container)
        {
            blocked[v.0].set(Block::Container);
        }
    }
    let mut next = size;
    let mut plan = Plan {
        known: BTreeMap::new(),
        nested: false,
        split: BTreeMap::new(),
        params: BTreeMap::new(),
        escaping: BTreeMap::new(),
    };
    let mut seen = vec![false; size];
    for (&root, first) in &candidates {
        if seen[root.0] {
            continue;
        }
        seen[root.0] = true;
        let mut group = vec![root];
        let mut k = 0;
        while k < group.len() {
            for &v in &links[group[k].0] {
                if !std::mem::replace(&mut seen[v.0], true) {
                    group.push(v);
                }
            }
            k += 1;
        }
        let refuse = |reason| {
            refusal::refuse(Pass::Sroa, reason, || {
                let looped = group.iter().any(|v| carried[v.0]);
                (looped, type_name(types[root.0], adts))
            });
        };
        if group.iter().any(|v| {
            blocked[v.0] != Block::No || candidates.get(v).is_some_and(|p| p.tag != first.tag)
        }) {
            refuse(refusal::explain(|| {
                let why = group.iter().map(|v| blocked[v.0]).find(|b| *b != Block::No);
                why.map_or("mixed-tags", Block::reason)
            }));
            continue;
        }
        let escape = group.iter().map(|v| escapes[v.0]).find(|b| *b != Block::No);
        if let Some(why) = escape
            && !group.iter().any(|v| carried[v.0])
        {
            refuse(why.reason());
            continue;
        }
        refusal::accept(Pass::Sroa);
        for v in group {
            if escapes[v.0] != Block::No {
                let ty = types[v.0].clone();
                let span = spans[v.0];
                plan.escaping.insert(v, Definition { id: v, ty, span });
            }
            if let Some(&span) = params.get(&v) {
                let mut defs = Vec::new();
                for x in &first.fields {
                    defs.push(Definition {
                        id: ValueId(next),
                        ty: types[x.0].clone(),
                        span,
                    });
                    next += 1;
                }
                plan.split.insert(
                    v,
                    Parts {
                        tag: first.tag,
                        fields: defs.iter().map(|d| d.id).collect(),
                    },
                );
                plan.params.insert(v, defs);
            } else {
                plan.nested |= candidates[&v].fields.iter().any(|x| leaves[x.0]);
                plan.split.insert(
                    v,
                    Parts {
                        tag: first.tag,
                        fields: candidates[&v].fields.clone(),
                    },
                );
            }
        }
    }
    for v in selectors {
        if !plan.split.contains_key(&v)
            && let Some(parts) = candidates.remove(&v)
        {
            plan.known.insert(v, parts);
        }
    }
    plan
}

// A selected case receives its payload before its explicit arguments.
// A default edge has no implicit arguments.
pub(super) fn selected_edge(
    tag: VariantId,
    fields: &[ValueId],
    cases: &[SwitchCase],
    default: &Option<Edge>,
) -> Edge {
    if let Some(case) = cases.iter().find(|c| c.variant == tag) {
        Edge {
            target: case.edge.target,
            args: fields.iter().chain(&case.edge.args).copied().collect(),
        }
    } else {
        super::clone_edge(default.as_ref().expect("verified exhaustive switch"))
    }
}

/// Construct each escaping aggregate in front of the first use in its block.
fn rebuild(
    f: &mut Function,
    split: &BTreeMap<ValueId, Parts>,
    escaping: &BTreeMap<ValueId, Definition>,
) {
    if escaping.is_empty() {
        return;
    }
    // Every ID of the plan is above those of the function.
    let mut next = split
        .iter()
        .flat_map(|(v, p)| p.fields.iter().chain([v]))
        .map(|v| v.0 + 1)
        .chain([f
            .blocks
            .iter()
            .map(|b| b.params.len() + b.instructions.len())
            .sum()])
        .max()
        .unwrap();
    for b in &mut f.blocks {
        let mut built: BTreeMap<ValueId, ValueId> = BTreeMap::new();
        let mut out = Vec::with_capacity(b.instructions.len());
        let mut use_of = |v: &mut ValueId, out: &mut Vec<Instruction>| {
            let Some(d) = escaping.get(v) else { return };
            *v = *built.entry(*v).or_insert_with(|| {
                let parts = &split[v];
                let id = ValueId(next);
                next += 1;
                let fields = &parts.fields;
                out.push(Instruction {
                    result: Definition {
                        id,
                        ty: d.ty.clone(),
                        span: d.span,
                    },
                    op: match parts.tag {
                        Some(tag) => Op::Variant(tag, fields.clone()),
                        None => Op::Record(fields.iter().copied().enumerate().map(field).collect()),
                    },
                });
                id
            });
        };
        for mut i in std::mem::take(&mut b.instructions) {
            // The constructor itself goes away.
            if !split.contains_key(&i.result.id)
                && !matches!(i.op, Op::Field(..) | Op::IsVariant(..))
            {
                visit_op_values_mut(&mut i.op, |v| use_of(v, &mut out));
            }
            out.push(i);
        }
        if let Exit::Return(v) = &mut b.terminator.as_mut().unwrap().kind {
            use_of(v, &mut out);
        }
        b.instructions = out;
    }
}

fn field((k, v): (usize, ValueId)) -> (FieldId, ValueId) {
    (FieldId(k), v)
}

fn rewrite(f: &mut Function, plan: Plan) -> bool {
    let Plan {
        split,
        known,
        mut params,
        nested,
        escaping,
    } = plan;
    rebuild(f, &split, &escaping);
    let expand = |e: &mut Edge| {
        e.args = e
            .args
            .iter()
            .flat_map(|v| {
                split
                    .get(v)
                    .map_or(std::slice::from_ref(v), |p| p.fields.as_slice())
            })
            .copied()
            .collect();
    };
    let mut aliases = BTreeMap::new();
    let mut pruned = false;
    for b in &mut f.blocks {
        if !params.is_empty() {
            b.params = std::mem::take(&mut b.params)
                .into_iter()
                .flat_map(|p| params.remove(&p.id).unwrap_or_else(|| vec![p]))
                .collect();
        }
        b.instructions.retain_mut(|i| {
            if split.contains_key(&i.result.id) {
                return false;
            }
            match i.op {
                Op::Field(v, k) if split.contains_key(&v) => {
                    aliases.insert(i.result.id, split[&v].fields[k.0]);
                    return false;
                }
                Op::IsVariant(v, k) if split.contains_key(&v) => {
                    i.op = Op::Literal(Literal::Bool(split[&v].tag == Some(k)));
                }
                _ => {}
            }
            true
        });
        let exit = &mut b.terminator.as_mut().unwrap().kind;
        match exit {
            Exit::Jump(e) => expand(e),
            Exit::Branch { then_, else_, .. } => {
                expand(then_);
                expand(else_);
            }
            Exit::Switch {
                value,
                cases,
                default,
            } if split.contains_key(value) || known.contains_key(value) => {
                let parts = split.get(value).unwrap_or_else(|| &known[value]);
                *exit = Exit::Jump(selected_edge(
                    parts.tag.unwrap(),
                    &parts.fields,
                    cases,
                    default,
                ));
                pruned = true;
            }
            _ => {}
        }
    }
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
    if !pruned || !dce::eliminate_function_unreachable_blocks(f) {
        compact_function(f);
    }
    pruned || nested
}
