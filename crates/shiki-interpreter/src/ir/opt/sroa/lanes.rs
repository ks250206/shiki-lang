//! Eliminate small, nonescaping SIMD literals after native inlining.
//! Only constant in-range projections disappear. In particular all loads
//! from user buffers, checked arithmetic and logical call frames survive.
use super::*;
use crate::ir::opt::cse;

pub(in crate::ir::opt) fn run(f: &mut Function, kernels: &[bool]) {
    let generated = |bi| f.inline_path(bi).last().is_some_and(|id| kernels[id.0]);
    if !(0..f.blocks.len()).any(generated) || dce::reachable_blocks(f).contains(&false) {
        return;
    }

    let size = dce::compute_use_counts(&f.blocks).len();
    let mut constants = vec![None; size];
    for i in f.blocks.iter().flat_map(|b| &b.instructions) {
        if let Op::Literal(Literal::Int(k)) = i.op {
            constants[i.result.id.0] = usize::try_from(k).ok();
        }
    }
    // An entire connected component of block parameters and their incoming
    // arguments must use one representation, including loop back edges.
    let mut links = vec![vec![]; size];
    let mut blocked = vec![false; size];
    let mut width = vec![0; size];
    let mut roots = vec![];
    let mut reads = vec![];
    for (bi, b) in f.blocks.iter().enumerate() {
        if bi == 0 {
            for p in &b.params {
                blocked[p.id.0] = true;
            }
        }
        for i in &b.instructions {
            let id = i.result.id;
            if let Op::Array(xs) = &i.op
                && generated(bi)
                && matches!(xs.len(), 2 | 4 | 8 | 16)
                && matches!(&i.result.ty, IrTy::Array(t) if matches!(**t, IrTy::F64 | IrTy::Int | IrTy::Bool))
            {
                width[id.0] = xs.len();
                roots.push(id);
            } else {
                blocked[id.0] = true;
            }
            if let Op::Index(v, k) = i.op
                && let Some(index) = constants[k.0]
            {
                reads.push((id, v, index));
            } else {
                visit_op_values(&i.op, |v| blocked[v.0] = true);
            }
        }
        let exit = &b.terminator.as_ref().unwrap().kind;
        if let Exit::Return(v) | Exit::Switch { value: v, .. } = exit {
            blocked[v.0] = true;
        }
        for e in cse::edges(exit) {
            let params = &f.blocks[e.target.0].params;
            let (implicit, explicit) = params.split_at(params.len() - e.args.len());
            for p in implicit {
                blocked[p.id.0] = true;
            }
            for (p, v) in explicit.iter().zip(&e.args) {
                if matches!(p.ty, IrTy::Array(_)) {
                    links[p.id.0].push(*v);
                    links[v.0].push(p.id);
                }
            }
        }
    }
    let mut work = roots;
    while let Some(v) = work.pop() {
        for &other in &links[v.0] {
            if width[other.0] == 0 {
                width[other.0] = width[v.0];
                work.push(other);
            } else if width[other.0] != width[v.0] {
                blocked[v.0] = true;
            }
        }
    }
    for &(_, v, index) in &reads {
        if index >= width[v.0] {
            blocked[v.0] = true;
        }
    }
    work.extend(
        (0..size)
            .filter(|&i| blocked[i] && width[i] != 0)
            .map(ValueId),
    );
    while let Some(v) = work.pop() {
        for &other in &links[v.0] {
            if !std::mem::replace(&mut blocked[other.0], true) {
                work.push(other);
            }
        }
    }
    let split = |v: ValueId| width[v.0] != 0 && !blocked[v.0];
    let mut lanes = vec![vec![]; size];
    let mut next = size;
    for b in &mut f.blocks {
        for p in std::mem::take(&mut b.params) {
            if split(p.id)
                && let IrTy::Array(t) = &p.ty
            {
                for _ in 0..width[p.id.0] {
                    let id = ValueId(next);
                    next += 1;
                    lanes[p.id.0].push(id);
                    b.params.push(Definition {
                        id,
                        ty: (**t).clone(),
                        span: p.span,
                    });
                }
            } else {
                b.params.push(p);
            }
        }
        for i in &b.instructions {
            if let Op::Array(xs) = &i.op
                && split(i.result.id)
            {
                lanes[i.result.id.0].clone_from(xs);
            }
        }
    }
    let mut aliases = vec![None; size];
    for (id, v, index) in reads {
        if split(v) {
            aliases[id.0] = Some(lanes[v.0][index]);
        }
    }
    let resolve = |v: &mut ValueId| {
        while let Some(Some(alias)) = aliases.get(v.0) {
            *v = *alias;
        }
    };
    for b in &mut f.blocks {
        b.instructions.retain_mut(|i| {
            if split(i.result.id) || aliases[i.result.id.0].is_some() {
                return false;
            }
            visit_op_values_mut(&mut i.op, resolve);
            true
        });
        let exit = &mut b.terminator.as_mut().unwrap().kind;
        for e in cse::edges_mut(exit) {
            for v in std::mem::take(&mut e.args) {
                if split(v) {
                    e.args.extend(&lanes[v.0]);
                } else {
                    e.args.push(v);
                }
            }
        }
        visit_exit_values_mut(exit, resolve);
    }
    compact_function(f);
}
