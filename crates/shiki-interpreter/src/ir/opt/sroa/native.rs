//! After native inlining and parameter forwarding, a constructor and its
//! consumer may live in different logical frames.
use super::*;
use crate::ir::{Adt, Shape, opt::cse};

pub(in crate::ir::opt) fn run(f: &mut Function, adts: &[Adt]) {
    if !f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .any(|i| matches!(i.op, Op::Variant(..) | Op::Record(_)))
        || dce::reachable_blocks(f).contains(&false)
    {
        return;
    }
    thread_variants(f);
    scalar_records(f, adts);
}

// The predecessor already identifies the tag. Route its payload to the
// matching arm directly, without inventing an inactive value for another
// arm's payload. Ordinary edge ownership then handles moves, pins and drops.
fn thread_variants(f: &mut Function) {
    let uses = dce::compute_use_counts(&f.blocks);
    let mut variants = vec![None; uses.len()];
    for i in f.blocks.iter().flat_map(|b| &b.instructions) {
        if let Op::Variant(tag, fields) = &i.op {
            variants[i.result.id.0] = Some((*tag, fields));
        }
    }
    let mut edits = vec![];
    for (bi, b) in f.blocks.iter().enumerate() {
        let exit = &b.terminator.as_ref().unwrap().kind;
        let (source, selector, switch) = match exit {
            Exit::Switch { value, .. } => (*value, *value, exit),
            Exit::Jump(e) => {
                let [arg] = e.args.as_slice() else { continue };
                if variants[arg.0].is_none() {
                    continue;
                }
                let Some((param, exit)) = join_switch(f, bi, e, &uses) else {
                    continue;
                };
                (*arg, param, exit)
            }
            _ => continue,
        };
        let Exit::Switch {
            value,
            cases,
            default,
        } = switch
        else {
            continue;
        };
        if *value == selector
            && let Some((tag, fields)) = variants[source.0]
        {
            edits.push((bi, selected_edge(tag, fields, cases, default)));
        }
    }
    if edits.is_empty() {
        return;
    }
    for (bi, edge) in edits {
        f.blocks[bi].terminator.as_mut().unwrap().kind = Exit::Jump(edge);
    }
    dce::eliminate_function_unreachable_blocks(f);
}

// A return from an inlined helper typically has one empty continuation.
// Skip only empty blocks whose sole definition is consumed by the switch.
// Keep logical entries (including depth checks) and at most one return per
// edge, as required by the verifier and the native frame stack.
fn join_switch<'a>(
    f: &'a Function,
    bi: usize,
    e: &Edge,
    uses: &[usize],
) -> Option<(ValueId, &'a Exit)> {
    let join = &f.blocks[e.target.0];
    let [p] = join.params.as_slice() else {
        return None;
    };
    let depth = f.inline_path(bi).len();
    let joined = f.inline_path(e.target.0).len();
    if uses[p.id.0] != 1 || !join.instructions.is_empty() || joined > depth {
        return None;
    }
    let mut exit = &join.terminator.as_ref().unwrap().kind;
    if let Exit::Jump(next) = exit {
        let dest = &f.blocks[next.target.0];
        let target = f.inline_path(next.target.0).len();
        if !next.args.is_empty()
            || !dest.instructions.is_empty()
            || target > joined
            || depth > target + 1
        {
            return None;
        }
        exit = &dest.terminator.as_ref().unwrap().kind;
    }
    Some((p.id, exit))
}

fn scalar_field<'a>(ty: &IrTy, adts: &'a [Adt]) -> Option<&'a IrTy> {
    let IrTy::Adt(id, _) = ty else { return None };
    let adt = &adts[id.0];
    if adt.has_reserved_name() {
        return None;
    }
    let Shape::Record(fields) = &adt.shape else {
        return None;
    };
    let [field] = fields.as_slice() else {
        return None;
    };
    matches!(
        field.ty,
        IrTy::Unit | IrTy::Bool | IrTy::Int | IrTy::Char | IrTy::F32 | IrTy::F64
    )
    .then_some(&field.ty)
}

// An explicit parameter and every incoming argument must agree on the
// representation. Propagate escapes in both directions through the whole
// component, including cycles and multiple projections of a carried value.
fn scalar_records(f: &mut Function, adts: &[Adt]) {
    let uses = dce::compute_use_counts(&f.blocks);
    let mut types = vec![&IrTy::Never; uses.len()];
    for b in &f.blocks {
        for d in b
            .params
            .iter()
            .chain(b.instructions.iter().map(|i| &i.result))
        {
            types[d.id.0] = &d.ty;
        }
    }
    let mut links = vec![vec![]; uses.len()];
    let mut blocked = vec![false; uses.len()];
    let mut work = vec![];
    let mut dead = vec![false; uses.len()];
    for (bi, b) in f.blocks.iter().enumerate() {
        if bi == 0 {
            work.extend(b.params.iter().map(|p| p.id));
        }
        for i in &b.instructions {
            if let Op::Variant(_, fields) = &i.op
                && uses[i.result.id.0] == 0
                && fields
                    .iter()
                    .all(|v| shallow(types[v.0]) || scalar_field(types[v.0], adts).is_some())
            {
                // A shallow wrapper cannot fail the value-depth check.
                dead[i.result.id.0] = true;
                continue;
            }
            if !matches!(i.op, Op::Record(_)) {
                work.push(i.result.id);
            }
            if !matches!(i.op, Op::Field(..)) {
                visit_op_values(&i.op, |v| work.push(v));
            }
        }
        let exit = &b.terminator.as_ref().unwrap().kind;
        match exit {
            Exit::Return(v) | Exit::Switch { value: v, .. } => work.push(*v),
            _ => {}
        }
        for e in cse::edges(exit) {
            let params = &f.blocks[e.target.0].params;
            let (implicit, explicit) = params.split_at(params.len() - e.args.len());
            work.extend(implicit.iter().map(|p| p.id));
            for (p, v) in explicit.iter().zip(&e.args) {
                if scalar_field(&p.ty, adts).is_some() {
                    links[p.id.0].push(*v);
                    links[v.0].push(p.id);
                }
            }
        }
    }
    while let Some(v) = work.pop() {
        if !std::mem::replace(&mut blocked[v.0], true) {
            work.extend(&links[v.0]);
        }
    }
    let split = |v: ValueId| !blocked[v.0] && scalar_field(types[v.0], adts).is_some();
    let mut aliases = vec![None; uses.len()];
    for i in f.blocks.iter().flat_map(|b| &b.instructions) {
        aliases[i.result.id.0] = match &i.op {
            Op::Record(fs) if split(i.result.id) => Some(fs[0].1),
            Op::Field(v, _) if split(*v) => Some(*v),
            _ => None,
        };
    }
    if aliases.iter().all(Option::is_none) && !dead.contains(&true) {
        return;
    }
    let resolve = |v: &mut ValueId| {
        while let Some(alias) = aliases[v.0] {
            *v = alias;
        }
    };
    for b in &mut f.blocks {
        for p in &mut b.params {
            if !blocked[p.id.0]
                && let Some(field) = scalar_field(&p.ty, adts)
            {
                p.ty = field.clone();
            }
        }
        b.instructions.retain_mut(|i| {
            if dead[i.result.id.0] || aliases[i.result.id.0].is_some() {
                return false;
            }
            visit_op_values_mut(&mut i.op, resolve);
            true
        });
        visit_exit_values_mut(&mut b.terminator.as_mut().unwrap().kind, resolve);
    }
    compact_function(f);
}
