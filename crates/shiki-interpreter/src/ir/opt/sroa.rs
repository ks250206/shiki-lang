//! Scalar replacement for verified, shallow Core aggregates (#615).
//! Analyze original IDs, then rewrite definitions, uses and edges together.
pub(super) mod native;
use super::{
    compact_function, dce, visit_exit_values, visit_exit_values_mut, visit_op_values,
    visit_op_values_mut,
};
use crate::ir::{
    Adt, IrTy, Literal, ValueId, VariantId,
    core::{Behavior, Definition, Edge, Exit, Function, Op, SwitchCase},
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

#[derive(Default)]
struct Uses {
    total: usize,
    local: usize,
    region: usize,
}

#[derive(Default)]
struct Plan {
    // Projected constructors or block params, and constructors whose only
    // use is as an explicit argument of one of those block params.
    split: BTreeMap<ValueId, Parts>,
    forwarded: BTreeMap<ValueId, Parts>,
    params: BTreeMap<ValueId, Vec<Definition>>,
}

pub(super) fn run(f: &mut Function, adts: &[Adt]) -> bool {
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
    if dce::reachable_blocks(f).contains(&false) {
        return false;
    }
    let plan = analyze(f, adts);
    if plan.split.is_empty() {
        return false;
    }
    rewrite(f, plan);
    true
}

fn analyze<'a>(f: &'a Function, adts: &[Adt]) -> Plan {
    let size = f
        .blocks
        .iter()
        .map(|b| b.params.len() + b.instructions.len())
        .sum();
    let mut types = vec![&IrTy::Never; size];
    for b in &f.blocks {
        for d in b
            .params
            .iter()
            .chain(b.instructions.iter().map(|i| &i.result))
        {
            types[d.id.0] = &d.ty;
        }
    }
    let mut uses: Vec<Uses> = (0..types.len()).map(|_| Uses::default()).collect();
    let mut candidates = BTreeMap::new();
    let mut incoming = vec![Vec::new(); f.blocks.len()];
    let mut blocked = vec![false; f.blocks.len()];
    let mut region = 0;
    for b in &f.blocks {
        region += 1;
        for p in &b.params {
            uses[p.id.0].region = region;
        }
        for i in &b.instructions {
            // Every operand counts, including captures, stores, dyn, handlers,
            // calls and intrinsic arguments. Only local projections get credit.
            visit_op_values(&i.op, |v| uses[v.0].total += 1);
            if i.op.behavior() == Behavior::Effectful || matches!(i.op, Op::Call { .. }) {
                region += 1;
            }
            uses[i.result.id.0].region = region;
            let parts = match &i.op {
                Op::Record(fs) => {
                    if let IrTy::Adt(id, _) = i.result.ty
                        && adts[id.0].has_reserved_name()
                        && adts[id.0].item.name != shiki_syntax::TUPLE
                    {
                        continue;
                    }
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
                Op::Field(v, _) | Op::IsVariant(v, _) => {
                    if uses[v.0].region == region {
                        uses[v.0].local += 1;
                    }
                    continue;
                }
                _ => continue,
            };
            if parts.fields.iter().all(|v| shallow(types[v.0])) {
                candidates.insert(i.result.id, parts);
            }
        }
        let exit = &b.terminator.as_ref().unwrap().kind;
        visit_exit_values(exit, |v| uses[v.0].total += 1);
        let mut add = |edge: &'a Edge| incoming[edge.target.0].push((region, &edge.args));
        match exit {
            Exit::Jump(e) => add(e),
            Exit::Branch { then_, else_, .. } => {
                add(then_);
                add(else_);
            }
            Exit::Switch {
                value,
                cases,
                default,
            } => {
                if uses[value.0].region == region {
                    uses[value.0].local += 1;
                }
                // A case prepends implicit payload parameters. Don't split
                // any join with that calling convention or a tail entry.
                for e in cases.iter().map(|c| &c.edge).chain(default) {
                    blocked[e.target.0] = true;
                }
            }
            Exit::TailJump(e) => blocked[e.target.0] = true,
            _ => {}
        }
    }
    let mut next = types.len();
    let mut params = BTreeMap::new();
    let mut split = BTreeMap::new();
    let mut forwarded = BTreeMap::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        if blocked[bi] || incoming[bi].is_empty() {
            continue;
        }
        for (k, p) in b.params.iter().enumerate() {
            let u = &uses[p.id.0];
            if u.total != u.local {
                continue;
            }
            let Some(first) = candidates.get(&incoming[bi][0].1[k]) else {
                continue;
            };
            // Every edge must supply a private constructor with the same
            // layout. Verification already established identical concrete types.
            if !incoming[bi].iter().all(|(r, args)| {
                let v = args[k];
                uses[v.0].total == 1
                    && uses[v.0].region == *r
                    && candidates.get(&v).is_some_and(|c| c.tag == first.tag)
            }) {
                continue;
            }
            let mut defs = Vec::new();
            for v in &first.fields {
                defs.push(Definition {
                    id: ValueId(next),
                    ty: types[v.0].clone(),
                    span: p.span,
                });
                next += 1;
            }
            split.insert(
                p.id,
                Parts {
                    tag: first.tag,
                    fields: defs.iter().map(|d| d.id).collect(),
                },
            );
            params.insert(p.id, defs);
            for (_, args) in &incoming[bi] {
                forwarded.insert(args[k], candidates.remove(&args[k]).unwrap());
            }
        }
    }
    split.extend(
        candidates
            .into_iter()
            .filter(|(v, _)| uses[v.0].total == uses[v.0].local),
    );
    Plan {
        split,
        forwarded,
        params,
    }
}

// A selected case receives its payload before its explicit arguments.
// A default edge has no implicit arguments.
fn selected_edge(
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

fn rewrite(f: &mut Function, plan: Plan) {
    let Plan {
        split,
        forwarded,
        mut params,
    } = plan;

    let expand = |e: &mut Edge| {
        if !forwarded.is_empty() {
            e.args = e
                .args
                .iter()
                .flat_map(|v| {
                    forwarded
                        .get(v)
                        .map_or(std::slice::from_ref(v), |p| p.fields.as_slice())
                })
                .copied()
                .collect();
        }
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
            if split.contains_key(&i.result.id) || forwarded.contains_key(&i.result.id) {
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
            } if split.contains_key(value) => {
                let parts = &split[value];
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
}
