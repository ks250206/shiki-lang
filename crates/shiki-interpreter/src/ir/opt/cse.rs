//! Repeated reads of one child become one value (#659).
//!
//! `g[y][x] = v` reads `g[y]` once per bounds check and once for the write,
//! and `s.xs[i] = s.xs[j]` reads `s.xs` twice. In native code each read is an
//! owner of the child until its block ends, so the write below them would copy
//! a buffer that only the program's own temporaries share.
//!
//! Reads with a heap result merge, and so do repeated reads of a scalar element
//! in one block. The source outlives the second read in any case, so the first
//! result does not keep a child alive any longer. A repeated `Index` cannot
//! fail where the first one succeeded.
//!
//! Scalars also merge wherever the first operation has completed on every path
//! to the second (#1148). The second check could never fire, so the first trap,
//! its span and its handler stay the same.
use super::*;
use crate::ir::{
    AdtId, IrTy, Literal,
    core::{Compare, Function},
    split_dominators_with,
};
use std::collections::{HashMap, HashSet};

/// Operations remembered per value, none dominating another.
const SITES: usize = 32;
/// The block, the position and the result of an operation.
type Site = (usize, usize, ValueId);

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

pub(super) fn heap(ty: &IrTy) -> bool {
    !matches!(
        ty,
        IrTy::Unit | IrTy::Bool | IrTy::Int | IrTy::Char | IrTy::F64 | IrTy::F32
    )
}

pub(super) fn run(p: &mut Program<Function>) {
    // A declaration has no blocks.
    let cells: HashSet<_> = p
        .adts
        .iter()
        .enumerate()
        .filter(|(_, a)| a.item.name == "$Cell")
        .map(|(n, _)| AdtId(n))
        .collect();
    for f in p.functions.iter_mut().filter(|f| !f.blocks.is_empty()) {
        forward(f);
        merge(f);
        scalars(f, &cells);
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
    let reads = f.blocks.iter().flat_map(|b| &b.instructions).filter(|i| {
        matches!(i.op, Op::Index(..)) || matches!(i.op, Op::Field(..)) && heap(&i.result.ty)
    });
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
                // `xs[i] += v` checks its target by reading it, so a scalar
                // element repeats as well, but only within one block.
                let element = matches!(i.op, Op::Index(..)) && table.contains_key(&key);
                if element || matches!(i.op, Op::Field(..) | Op::Index(..)) && heap(&i.result.ty) {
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

/// Dominance over the split graph of the verifier: block `b` is node `2b`
/// before its first and node `2b + 1` after its last instruction. The handler
/// edge leaves the first one.
pub(super) struct Dominance {
    span: Vec<Option<(usize, usize)>>,
}

impl Dominance {
    pub(super) fn new(f: &Function) -> Self {
        let idom = split_dominators_with(&f.blocks, &[]);
        let mut children = vec![Vec::new(); idom.len()];
        for (n, parent) in idom.iter().enumerate().skip(1) {
            if let Some(parent) = parent {
                children[*parent].push(n);
            }
        }
        let mut span = vec![None; idom.len()];
        let mut clock = 0;
        let mut stack = vec![(0, false)];
        while let Some((n, done)) = stack.pop() {
            if done {
                span[n] = span[n].map(|(start, _)| (start, clock));
                continue;
            }
            clock += 1;
            span[n] = Some((clock, clock));
            stack.push((n, true));
            stack.extend(children[n].iter().map(|&c| (c, false)));
        }
        Self { span }
    }

    /// Whether instruction `from` has completed on every path to the point
    /// before instruction `to`.
    pub(super) fn after(&self, from: (usize, usize), to: (usize, usize)) -> bool {
        if from.0 == to.0 {
            return from.1 < to.1;
        }
        match (self.span[2 * from.0 + 1], self.span[2 * to.0]) {
            (Some((start, end)), Some((at, _))) => start <= at && at <= end,
            _ => false,
        }
    }

    /// Whether every path to a point of block `to` has entered block `from`.
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn entered(&self, from: usize, to: usize) -> bool {
        match (self.span[2 * from], self.span[2 * to]) {
            (Some((start, end)), Some((at, _))) => start <= at && at <= end,
            _ => false,
        }
    }
}

/// Reachable blocks, dominators first. Handler edges count.
pub(super) fn order(f: &Function) -> Vec<usize> {
    let mut out = Vec::with_capacity(f.blocks.len());
    let mut seen = vec![false; f.blocks.len()];
    seen[0] = true;
    let mut stack = vec![(0, dce::block_successors(&f.blocks[0]))];
    while let Some((b, next)) = stack.last_mut() {
        match next.pop() {
            Some(t) if !seen[t.0] => {
                seen[t.0] = true;
                stack.push((t.0, dce::block_successors(&f.blocks[t.0])));
            }
            Some(_) => {}
            None => {
                out.push(*b);
                stack.pop();
            }
        }
    }
    out.reverse();
    out
}

/// Merge repeated checked arithmetic, scalar reads and text comparisons.
/// Other comparisons and literals are cheaper to repeat than to keep. A field
/// of a cell can change between two reads.
fn scalars(f: &mut Function, cells: &HashSet<AdtId>) {
    let order = order(f);
    let mut types: HashMap<ValueId, &IrTy> = HashMap::new();
    for b in &f.blocks {
        let results = b.instructions.iter().map(|i| &i.result);
        types.extend(b.params.iter().chain(results).map(|d| (d.id, &d.ty)));
    }
    let candidate = |i: &Instruction| match &i.op {
        Op::CheckedAdd(..)
        | Op::CheckedSub(..)
        | Op::CheckedMul(..)
        | Op::CheckedDiv(..)
        | Op::CheckedRem(..)
        | Op::CheckedNeg(_)
        | Op::Length(_)
        | Op::ByteLength(_) => true,
        Op::Index(..) => !heap(&i.result.ty),
        Op::Field(v, _) => {
            !heap(&i.result.ty) && !matches!(types[v], IrTy::Adt(id, _) if cells.contains(id))
        }
        Op::Compare(_, x, _) => *types[x] == IrTy::String,
        _ => false,
    };
    // Literals only name their value here.
    let mut literals: HashMap<Pure, ValueId> = HashMap::new();
    let mut names: HashMap<ValueId, ValueId> = HashMap::new();
    let mut table: HashMap<(Pure, Vec<ValueId>), Vec<Site>> = HashMap::new();
    let mut same: HashMap<ValueId, ValueId> = HashMap::new();
    let mut dominance = None;
    for &b in &order {
        for (at, i) in f.blocks[b].instructions.iter().enumerate() {
            if let Op::Literal(_) = i.op {
                let name = pure(&i.op).expect("a literal is pure");
                let first = *literals.entry(name).or_insert(i.result.id);
                names.insert(i.result.id, first);
                continue;
            }
            if !candidate(i) {
                continue;
            }
            let mut key = (pure(&i.op).expect("a candidate is pure"), vec![]);
            visit_op_values(&i.op, |v| {
                let v = same.get(&v).unwrap_or(&v);
                key.1.push(*names.get(v).unwrap_or(v));
            });
            let sites = table.entry(key).or_default();
            if !sites.is_empty() {
                let dom = dominance.get_or_insert_with(|| Dominance::new(f));
                if let Some(&(.., v)) = sites
                    .iter()
                    .find(|&&(from, k, _)| dom.after((from, k), (b, at)))
                {
                    same.insert(i.result.id, v);
                    continue;
                }
            }
            if sites.len() < SITES {
                sites.push((b, at, i.result.id));
            }
        }
    }
    if same.is_empty() {
        return;
    }
    let resolve = |v: &mut ValueId| *v = same.get(v).copied().unwrap_or(*v);
    for b in &mut f.blocks {
        b.instructions.retain(|i| !same.contains_key(&i.result.id));
        for i in &mut b.instructions {
            visit_op_values_mut(&mut i.op, resolve);
        }
        if let Some(t) = &mut b.terminator {
            visit_exit_values_mut(&mut t.kind, resolve);
        }
    }
    compact_function(f);
}
