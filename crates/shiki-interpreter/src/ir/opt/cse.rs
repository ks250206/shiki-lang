//! Repeated reads of one child become one value (#659).
//!
//! `g[y][x] = v` reads `g[y]` once per bounds check and once for the write,
//! and `s.xs[i] = s.xs[j]` reads `s.xs` twice. In native code each read is an
//! owner of the child until its block ends, so the write below them would copy
//! a buffer that only the program's own temporaries share.
//!
//! Only reads with a heap result merge. The source outlives the second read in
//! any case, so the first result does not keep a child alive any longer. A
//! repeated `Index` cannot fail where the first one succeeded.
use super::*;
use crate::ir::{
    IrTy, Literal,
    core::{Compare, Function},
};
use std::collections::{HashMap, HashSet};

/// The identity of a deterministic operation without its operands. SSA values
/// never change, so equal operands give an equal result.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Pure {
    Unit,
    Bool(bool),
    Int(i64),
    F64(u64),
    Char(char),
    Text(String),
    Field(usize),
    Index,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Neg,
    Not,
    Compare(Compare),
    Concat,
    Length,
    ByteLength,
}

pub(crate) fn pure(op: &Op) -> Option<Pure> {
    Some(match op {
        Op::Literal(Literal::Unit) => Pure::Unit,
        Op::Literal(Literal::Bool(x)) => Pure::Bool(*x),
        Op::Literal(Literal::Int(x)) => Pure::Int(*x),
        Op::Literal(Literal::F64(x)) => Pure::F64(*x),
        Op::Literal(Literal::Char(x)) => Pure::Char(*x),
        Op::Text(x) => Pure::Text(x.clone()),
        Op::Field(_, k) => Pure::Field(k.0),
        Op::Index(..) => Pure::Index,
        Op::CheckedAdd(..) => Pure::Add,
        Op::CheckedSub(..) => Pure::Sub,
        Op::CheckedMul(..) => Pure::Mul,
        Op::CheckedDiv(..) => Pure::Div,
        Op::CheckedRem(..) => Pure::Rem,
        Op::CheckedNeg(_) => Pure::Neg,
        Op::Not(_) => Pure::Not,
        Op::Compare(c, ..) => Pure::Compare(*c),
        Op::Concat(..) => Pure::Concat,
        Op::Length(_) => Pure::Length,
        Op::ByteLength(_) => Pure::ByteLength,
        _ => return None,
    })
}

fn heap(ty: &IrTy) -> bool {
    !matches!(
        ty,
        IrTy::Unit | IrTy::Bool | IrTy::Int | IrTy::Char | IrTy::F64 | IrTy::F32
    )
}

pub(super) fn run(p: &mut Program<Function>) {
    // A declaration has no blocks.
    for f in p.functions.iter_mut().filter(|f| !f.blocks.is_empty()) {
        forward(f);
        merge(f);
    }
}

pub(crate) fn edges(exit: &Exit) -> Vec<&Edge> {
    match exit {
        Exit::Jump(e) | Exit::TailJump(e) => vec![e],
        Exit::Branch { then_, else_, .. } => vec![then_, else_],
        Exit::Switch { cases, default, .. } => {
            cases.iter().map(|c| &c.edge).chain(default).collect()
        }
        _ => vec![],
    }
}

pub(super) fn edges_mut(exit: &mut Exit) -> Vec<&mut Edge> {
    match exit {
        Exit::Jump(e) | Exit::TailJump(e) => vec![e],
        Exit::Branch { then_, else_, .. } => vec![then_, else_],
        Exit::Switch { cases, default, .. } => cases
            .iter_mut()
            .map(|c| &mut c.edge)
            .chain(default)
            .collect(),
        _ => vec![],
    }
}

/// Drop block parameters which only ever receive one value. Lowering carries
/// every mutable variable through a join, and the argument would count as a
/// use of a container between the read and the write of its child. Scalars
/// keep their parameters: they own nothing, and the range analysis of loops
/// recognizes the counter by them.
pub(super) fn forward(f: &mut Function) {
    forward_matching(f, heap);
}

pub(super) fn forward_matching(f: &mut Function, eligible: impl Fn(&IrTy) -> bool) -> bool {
    let mut to: HashMap<ValueId, ValueId> = HashMap::new();
    let resolve = |to: &HashMap<ValueId, ValueId>, mut v: ValueId| {
        while let Some(&next) = to.get(&v) {
            v = next;
        }
        v
    };
    loop {
        // The one value each parameter has received so far, or `None` for two.
        let mut from: HashMap<ValueId, Option<ValueId>> = HashMap::new();
        for b in &f.blocks {
            let Some(t) = &b.terminator else { return false };
            for e in edges(&t.kind) {
                let block = &f.blocks[e.target.0];
                // The fields of a matched variant precede the arguments.
                let payload = block.params.len() - e.args.len();
                for d in &block.params[..payload] {
                    from.insert(d.id, None);
                }
                for (d, &v) in block.params[payload..].iter().zip(&e.args) {
                    let (id, v) = (resolve(&to, d.id), resolve(&to, v));
                    if id != d.id || v == id || !eligible(&d.ty) {
                        continue;
                    }
                    from.entry(id)
                        .and_modify(|x| *x = x.filter(|&x| x == v))
                        .or_insert(Some(v));
                }
            }
        }
        let entry = &f.blocks[0].params;
        let before = to.len();
        for (id, v) in from {
            // Two parameters can feed each other. Follow what is decided.
            if let Some(v) = v
                && !entry.iter().any(|d| d.id == id)
                && resolve(&to, v) != id
            {
                to.insert(id, v);
            }
        }
        if to.len() == before {
            break;
        }
    }
    if to.is_empty() {
        return false;
    }
    let keep: Vec<Vec<bool>> = f
        .blocks
        .iter()
        .map(|b| b.params.iter().map(|d| !to.contains_key(&d.id)).collect())
        .collect();
    for b in &mut f.blocks {
        b.params.retain(|d| !to.contains_key(&d.id));
        for i in &mut b.instructions {
            visit_op_values_mut(&mut i.op, |v| *v = resolve(&to, *v));
        }
        if let Some(t) = &mut b.terminator {
            for e in edges_mut(&mut t.kind) {
                let kept = &keep[e.target.0];
                let mut kept = kept[kept.len() - e.args.len()..].iter();
                e.args
                    .retain(|_| *kept.next().expect("one argument per parameter"));
            }
            visit_exit_values_mut(&mut t.kind, |v| *v = resolve(&to, *v));
        }
    }
    compact_function(f);
    true
}

/// The first value of each operation on the same operands.
type Table = HashMap<(Pure, Vec<ValueId>), ValueId>;

fn merge(f: &mut Function) {
    let reads = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| matches!(i.op, Op::Field(..) | Op::Index(..)) && heap(&i.result.ty));
    if reads.take(2).count() < 2 {
        return;
    }
    // Values of the only predecessor are available, except in its handler.
    let mut parent: Vec<Option<usize>> = bounds::predecessors(f)
        .into_iter()
        .enumerate()
        .map(|(b, from)| match from.as_slice() {
            &[a] if b != 0 && a != b && f.blocks[a].unwind != Some(BlockId(b)) => Some(a),
            _ => None,
        })
        .collect();
    let counts = dce::compute_use_counts(&f.blocks);
    let mut known: Vec<Option<Table>> = f.blocks.iter().map(|_| None).collect();
    let mut gone: HashSet<ValueId> = HashSet::new();
    let mut same: HashMap<ValueId, ValueId> = HashMap::new();
    for start in 0..f.blocks.len() {
        // Predecessors first. Only blocks that the entry cannot reach form a
        // cycle, which has no first block. Cut it where it closes, or the
        // lookup below would walk it forever.
        let mut chain = vec![];
        let mut next = Some(start);
        while let Some(b) = next
            && known[b].is_none()
        {
            if chain.contains(&b) {
                parent[chain[chain.len() - 1]] = None;
                break;
            }
            chain.push(b);
            next = parent[b];
        }
        for &b in chain.iter().rev() {
            let mut table = Table::new();
            let instructions = &f.blocks[b].instructions;
            let updated: HashSet<_> = instructions
                .iter()
                .filter_map(|i| match i.op {
                    Op::Update { source, .. } => Some(source),
                    _ => None,
                })
                .collect();
            for (pos, i) in instructions.iter().enumerate() {
                // Lowering checks the assignment target by reading it. At a
                // row write-back after a loop this can be in a different
                // block from the original read. Update performs exactly the
                // same check first, with the same diagnostic and handler.
                if let Op::Index(a, k) = i.op
                    && heap(&i.result.ty)
                    && counts[i.result.id.0] == 0
                    && let Some(next) = instructions.get(pos + 1)
                    && matches!(next.op, Op::Update { source, index, .. } if (source, index) == (a, k))
                    && next.result.span == i.result.span
                {
                    gone.insert(i.result.id);
                    continue;
                }
                let Some(name) = pure(&i.op) else { continue };
                let mut key = (name, vec![]);
                visit_op_values(&i.op, |v| {
                    key.1.push(same.get(&v).copied().unwrap_or(v));
                });
                // Keep the projection on the updating arm. A guard that
                // reads the field cannot take it when the other arm keeps
                // the record intact. Merging here pins the old buffer.
                let local = matches!(i.op, Op::Field(..)) && updated.contains(&i.result.id);
                let mut from = (!local).then_some(b);
                let mut found = table.get(&key).copied();
                while let (None, Some(a)) = (found, from) {
                    from = parent[a];
                    found = from
                        .and_then(|a| known[a].as_ref())
                        .and_then(|t| t.get(&key).copied());
                }
                let Some(v) = found else {
                    table.insert(key, i.result.id);
                    continue;
                };
                same.insert(i.result.id, v);
                // Other operations stay. They only show that indices are equal.
                if matches!(i.op, Op::Field(..) | Op::Index(..)) && heap(&i.result.ty) {
                    gone.insert(i.result.id);
                }
            }
            known[b] = Some(table);
        }
    }
    if gone.is_empty() {
        return;
    }
    let resolve = |v: &mut ValueId| {
        if gone.contains(v) {
            *v = same[v];
        }
    };
    for b in &mut f.blocks {
        b.instructions.retain(|i| !gone.contains(&i.result.id));
        for i in &mut b.instructions {
            visit_op_values_mut(&mut i.op, resolve);
        }
        if let Some(t) = &mut b.terminator {
            visit_exit_values_mut(&mut t.kind, resolve);
        }
    }
    compact_function(f);
}
