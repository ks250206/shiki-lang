//! Taking a row of a nested array out of a loop (ADR 0477, #1157).
//!
//! `for j in js { c[i][j] += x }` reads the row `c[i]`, updates it and writes
//! it back once for each element. This pass writes what one would by hand:
//!
//! ```text
//! let mut row = c[i]
//! for j in js { row[j] += x }
//! c[i] = row
//! ```
//!
//! The first line can fail, and the loop may not run at all. A guard checks
//! the row index beforehand and otherwise enters a copy of the original loop,
//! which fails exactly where it did. Once the index is valid it stays valid,
//! since the loop only replaces the row. A failure inside the loop drops the
//! array, so nobody sees it without its row: a loop with a handler is left
//! alone. The native plan takes the row out of an array that nobody else
//! owns, and the first update copies a row that somebody does (ADR 0348).
use super::cse::{edges, edges_mut};
use super::*;
use crate::ir::{
    FnId, IrTy, Literal,
    core::{Compare, Function},
};
use shiki_syntax::Span;
use std::collections::{BTreeSet, HashMap};

/// A copy of a larger loop costs more than its rows.
const MAX_BLOCKS: usize = 64;
const MAX_OPS: usize = 256;
/// Loops changed in one function.
const MAX_LOOPS: usize = 16;
/// Rows taken out of one loop at a time.
const MAX_ROWS: usize = 6;

/// A row index that is the same in every iteration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Value(ValueId),
    Literal(i64),
}

/// An array which the loop carries and of which it only replaces one row.
struct Carried {
    param: usize,
    key: Key,
    /// Every name of the array inside the loop.
    names: BTreeSet<ValueId>,
    /// The type of the row.
    row: IrTy,
    span: Span,
}

/// A row of an array from outside, which the loop only reads.
struct Read {
    array: ValueId,
    key: Key,
    row: IrTy,
    span: Span,
}

struct Loop {
    header: usize,
    body: BTreeSet<usize>,
}

pub(super) fn run(p: &mut Program<Function>) -> bool {
    let nested = |ty: &IrTy| matches!(ty, IrTy::Array(row) if matches!(**row, IrTy::Array(_)));
    let mut changed = false;
    for f in &mut p.functions {
        let candidate = f.blocks.iter().any(|b| {
            b.instructions
                .iter()
                .any(|i| matches!(i.op, Op::Index(..)) && matches!(i.result.ty, IrTy::Array(_)))
        }) && f
            .blocks
            .iter()
            .flat_map(|b| &b.params)
            .chain(
                f.blocks
                    .iter()
                    .flat_map(|b| b.instructions.iter().map(|i| &i.result)),
            )
            .any(|d| nested(&d.ty));
        if candidate && hoist(f) {
            compact_function(f);
            changed = true;
        }
    }
    changed
}

fn hoist(f: &mut Function) -> bool {
    let mut done = BTreeSet::new();
    let mut count = 0;
    while count < MAX_LOOPS {
        // The outermost loop in which the row index stays the same.
        let mut next = None;
        for l in loops(f) {
            if done.contains(&l.header) {
                continue;
            }
            if let Some(x) = plan(f, &l) {
                next = Some((l, x));
                break;
            }
            done.insert(l.header);
        }
        let Some((l, (carried, reads))) = next else {
            break;
        };
        let copy = f.blocks.len();
        if apply(f, &l, &carried, &reads) {
            done.extend(copy..copy + l.body.len());
            count += 1;
        } else {
            done.insert(l.header);
        }
    }
    count != 0
}

/// The natural loops of reachable blocks, larger ones first. The header is
/// the only entry of each.
fn loops(f: &Function) -> Vec<Loop> {
    let live = dce::reachable_blocks(f);
    let mut preds = bounds::predecessors(f);
    for from in &mut preds {
        from.retain(|&b| live[b]);
    }
    // An edge to a block that is still open closes a cycle.
    let mut latches: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut open = vec![false; f.blocks.len()];
    let mut seen = vec![false; f.blocks.len()];
    let mut stack = vec![(0, dce::block_successors(&f.blocks[0]))];
    (open[0], seen[0]) = (true, true);
    while let Some((b, next)) = stack.last_mut() {
        let b = *b;
        match next.pop() {
            Some(to) if open[to.0] => latches.entry(to.0).or_default().push(b),
            Some(to) if !seen[to.0] => {
                (open[to.0], seen[to.0]) = (true, true);
                stack.push((to.0, dce::block_successors(&f.blocks[to.0])));
            }
            Some(_) => {}
            None => {
                open[b] = false;
                stack.pop();
            }
        }
    }
    let mut out = vec![];
    'loops: for (header, mut work) in latches {
        let mut body = BTreeSet::from([header]);
        while let Some(b) = work.pop() {
            if body.insert(b) {
                if body.len() > MAX_BLOCKS {
                    continue 'loops;
                }
                work.extend(&preds[b]);
            }
        }
        let inside = |b: &usize| *b == header || preds[*b].iter().all(|p| body.contains(p));
        if !body.contains(&0) && body.iter().all(inside) {
            out.push(Loop { header, body });
        }
    }
    out.sort_by_key(|l| (std::cmp::Reverse(l.body.len()), l.header));
    out
}

fn plan(f: &Function, l: &Loop) -> Option<(Vec<Carried>, Vec<Read>)> {
    let blocks = || l.body.iter().map(|&b| &f.blocks[b]);
    let ops: usize = blocks().map(|b| b.instructions.len()).sum();
    if ops > MAX_OPS
        || blocks().any(|b| {
            b.unwind.is_some()
                || !matches!(
                    b.terminator.as_ref().map(|t| &t.kind),
                    Some(Exit::Jump(_) | Exit::Branch { .. } | Exit::Switch { .. })
                )
        })
    {
        return None;
    }
    // The guard supplies every parameter of the header itself.
    let whole = |e: &&Edge| e.args.len() == f.blocks[l.header].params.len();
    let mut ways = f.blocks.iter().filter_map(|b| b.terminator.as_ref());
    if !ways.all(|t| {
        let edges = edges(&t.kind);
        edges.iter().filter(|e| e.target.0 == l.header).all(whole)
    }) {
        return None;
    }
    let inside: BTreeSet<_> = blocks()
        .flat_map(|b| {
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        })
        .map(|d| d.id)
        .collect();
    let literals: HashMap<_, _> = f
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter_map(|i| match i.op {
            Op::Literal(Literal::Int(n)) => Some((i.result.id, n)),
            _ => None,
        })
        .collect();
    let key = |k: ValueId| match literals.get(&k) {
        Some(&n) => (n >= 0).then_some(Key::Literal(n)),
        None => (!inside.contains(&k)).then_some(Key::Value(k)),
    };
    let mut carried: Vec<Carried> = vec![];
    for (param, d) in f.blocks[l.header].params.iter().enumerate() {
        let IrTy::Array(row) = &d.ty else { continue };
        if !matches!(**row, IrTy::Array(_)) || carried.len() == MAX_ROWS {
            continue;
        }
        // One row at a time. The key of the first update decides which.
        let mut keys: Vec<(Key, Span)> = vec![];
        for i in blocks().flat_map(|b| &b.instructions) {
            if let Op::Update { index, .. } = i.op
                && i.result.ty == d.ty
                && let Some(k) = key(index)
                && !keys.iter().any(|(x, _)| *x == k)
            {
                keys.push((k, i.result.span));
            }
        }
        carried.extend(keys.into_iter().find_map(|(k, span)| {
            let names = names(f, l, d, |v| key(v) == Some(k))?;
            Some(Carried {
                param,
                key: k,
                names,
                row: (**row).clone(),
                span,
            })
        }));
    }
    let mut reads: Vec<Read> = vec![];
    for i in blocks().flat_map(|b| &b.instructions) {
        if let Op::Index(array, k) = i.op
            && matches!(i.result.ty, IrTy::Array(_))
            && !inside.contains(&array)
            && let Some(key) = key(k)
            && !reads.iter().any(|r| r.array == array && r.key == key)
            && carried.len() + reads.len() < MAX_ROWS
        {
            reads.push(Read {
                array,
                key,
                row: i.result.ty.clone(),
                span: i.result.span,
            });
        }
    }
    (!carried.is_empty() || !reads.is_empty()).then_some((carried, reads))
}

/// The names of the array that enters at `param`, if the loop reads and
/// replaces no other row of it and uses it for nothing else.
fn names(
    f: &Function,
    l: &Loop,
    param: &Definition,
    same: impl Fn(ValueId) -> bool,
) -> Option<BTreeSet<ValueId>> {
    let mut names = BTreeSet::from([param.id]);
    for &b in &l.body {
        let block = &f.blocks[b];
        if b != l.header {
            names.extend(
                block
                    .params
                    .iter()
                    .filter(|d| d.ty == param.ty)
                    .map(|d| d.id),
            );
        }
        names.extend(block.instructions.iter().filter_map(|i| match i.op {
            Op::Update { index, .. } if i.result.ty == param.ty && same(index) => Some(i.result.id),
            _ => None,
        }));
    }
    // Assume the most and drop what receives another array.
    loop {
        let before = names.len();
        for &b in &l.body {
            let block = &f.blocks[b];
            for i in &block.instructions {
                if let Op::Update { source, .. } = i.op
                    && !names.contains(&source)
                {
                    names.remove(&i.result.id);
                }
            }
            for e in edges(&block.terminator.as_ref()?.kind) {
                if !l.body.contains(&e.target.0) {
                    continue;
                }
                let params = &f.blocks[e.target.0].params;
                let payload = params.len() - e.args.len();
                for d in &params[..payload] {
                    names.remove(&d.id);
                }
                for (d, v) in params[payload..].iter().zip(&e.args) {
                    if !names.contains(v) {
                        names.remove(&d.id);
                    }
                }
            }
        }
        if !names.contains(&param.id) {
            return None;
        }
        if names.len() == before {
            break;
        }
    }
    let mut written = false;
    for &b in &l.body {
        let block = &f.blocks[b];
        for i in &block.instructions {
            let allowed = match i.op {
                Op::Index(_, k) => same(k) && !names.contains(&k),
                Op::Length(_) => true,
                // As the new element of `cube[i] = c`, the array leaves whole.
                Op::Update {
                    source,
                    index,
                    value,
                } => {
                    written |= names.contains(&source);
                    same(index) && !names.contains(&index) && !names.contains(&value)
                }
                _ => false,
            };
            let mut used = false;
            visit_op_values(&i.op, |v| used |= names.contains(&v));
            if used && !allowed {
                return None;
            }
        }
        for e in edges(&block.terminator.as_ref()?.kind) {
            if !l.body.contains(&e.target.0) {
                continue;
            }
            let params = &f.blocks[e.target.0].params;
            let payload = params.len() - e.args.len();
            let mut pairs = params[payload..].iter().zip(&e.args);
            if pairs.any(|(d, v)| names.contains(v) && !names.contains(&d.id)) {
                return None;
            }
        }
    }
    written.then_some(names)
}

/// Pass every value that the loop defines and later code uses as an argument
/// of the exit, so that a second loop can supply it too.
fn close(f: &mut Function, l: &Loop, next: &mut usize) -> bool {
    let types: HashMap<_, _> = l
        .body
        .iter()
        .flat_map(|&b| {
            let b = &f.blocks[b];
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        })
        .map(|d| (d.id, (d.ty.clone(), d.span)))
        .collect();
    let mut uses: BTreeMap<usize, BTreeSet<ValueId>> = BTreeMap::new();
    for (b, block) in f.blocks.iter().enumerate() {
        if l.body.contains(&b) {
            continue;
        }
        let mut see = |v: ValueId| {
            if types.contains_key(&v) {
                uses.entry(b).or_default().insert(v);
            }
        };
        for i in &block.instructions {
            visit_op_values(&i.op, &mut see);
        }
        if let Some(t) = &block.terminator {
            crate::ir::seq::exit_uses(&t.kind)
                .into_iter()
                .for_each(&mut see);
        }
    }
    if uses.is_empty() {
        return true;
    }
    let preds = bounds::predecessors(f);
    let mut rename: BTreeMap<usize, (usize, BTreeSet<ValueId>)> = BTreeMap::new();
    for t in (0..f.blocks.len()).filter(|t| !l.body.contains(t)) {
        let &[from] = preds[t].as_slice() else {
            continue;
        };
        if !l.body.contains(&from) {
            continue;
        }
        // What the entry reaches only through `t`.
        let mut seen = vec![false; f.blocks.len()];
        let mut work = vec![0];
        while let Some(b) = work.pop() {
            if b != t && !std::mem::replace(&mut seen[b], true) {
                work.extend(dce::block_successors(&f.blocks[b]).iter().map(|b| b.0));
            }
        }
        for &b in uses.keys().filter(|b| !seen[**b]) {
            // An unreachable block has no exit that dominates it.
            if rename.insert(b, (t, BTreeSet::new())).is_some() {
                return false;
            }
        }
    }
    if uses.keys().any(|b| !rename.contains_key(b)) {
        return false;
    }
    let mut passed: BTreeMap<usize, BTreeSet<ValueId>> = BTreeMap::new();
    for (b, values) in &uses {
        passed.entry(rename[b].0).or_default().extend(values);
    }
    for (t, values) in passed {
        let from = preds[t][0];
        let mut fresh = BTreeMap::new();
        for &v in &values {
            let (ty, span) = types[&v].clone();
            fresh.insert(v, ValueId(*next));
            f.blocks[t].params.push(Definition {
                id: ValueId(*next),
                ty,
                span,
            });
            *next += 1;
        }
        let exit = &mut f.blocks[from].terminator.as_mut().unwrap().kind;
        for e in edges_mut(exit).into_iter().filter(|e| e.target.0 == t) {
            e.args.extend(&values);
        }
        for b in uses.keys().filter(|b| rename[b].0 == t) {
            rewrite(&mut f.blocks[*b], |v| fresh.get(&v).copied().unwrap_or(v));
        }
    }
    true
}

fn rewrite(b: &mut BasicBlock, to: impl Fn(ValueId) -> ValueId) {
    for i in &mut b.instructions {
        visit_op_values_mut(&mut i.op, |v| *v = to(*v));
    }
    if let Some(t) = &mut b.terminator {
        visit_exit_values_mut(&mut t.kind, |v| *v = to(*v));
    }
}

/// Appends blocks without a handler, along with their inline paths.
struct Builder<'a> {
    f: &'a mut Function,
    next: usize,
}

impl Builder<'_> {
    fn define(&mut self, ty: IrTy, span: Span) -> Definition {
        self.next += 1;
        Definition {
            id: ValueId(self.next - 1),
            ty,
            span,
        }
    }

    fn block(&mut self, like: usize, params: Vec<Definition>) -> usize {
        let span = self.f.blocks[like].span;
        self.f.blocks.push(BasicBlock {
            span,
            params,
            instructions: vec![],
            terminator: None,
            unwind: None,
        });
        if !self.f.inline_paths.is_empty() {
            let path: Vec<FnId> = self.f.inline_paths[like].clone();
            self.f.inline_paths.push(path);
        }
        self.f.blocks.len() - 1
    }

    fn emit(&mut self, b: usize, ty: IrTy, span: Span, op: Op) -> ValueId {
        let result = self.define(ty, span);
        let id = result.id;
        self.f.blocks[b]
            .instructions
            .push(Instruction { result, op });
        id
    }

    fn exit(&mut self, b: usize, kind: Exit) {
        let span = self.f.blocks[b].span;
        self.f.blocks[b].terminator = Some(Terminator { span, kind });
    }
}

fn apply(f: &mut Function, l: &Loop, carried: &[Carried], reads: &[Read]) -> bool {
    let mut next = f
        .blocks
        .iter()
        .flat_map(|b| {
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        })
        .map(|d| d.id.0 + 1)
        .max()
        .unwrap_or(0);
    if !close(f, l, &mut next) {
        return false;
    }
    // One array has one hole to fill on the way out.
    let apart = |e: &&Edge| {
        carried.iter().any(|c| {
            let passed: BTreeSet<_> = e.args.iter().filter(|v| c.names.contains(v)).collect();
            passed.len() > 1
        })
    };
    for &b in &l.body {
        let exits = edges(&f.blocks[b].terminator.as_ref().unwrap().kind);
        let mut exits = exits.iter().filter(|e| !l.body.contains(&e.target.0));
        if exits.any(apart) {
            return false;
        }
    }
    // The original loop, for a row index out of range.
    let first = f.blocks.len();
    let copied: BTreeMap<_, _> = l
        .body
        .iter()
        .enumerate()
        .map(|(k, &b)| (b, first + k))
        .collect();
    let mut fresh: HashMap<ValueId, ValueId> = HashMap::new();
    for &b in &l.body {
        let mut copy = clone_block(&f.blocks[b]);
        let results = copy.instructions.iter_mut().map(|i| &mut i.result);
        for d in copy.params.iter_mut().chain(results) {
            fresh.insert(d.id, ValueId(next));
            d.id = ValueId(next);
            next += 1;
        }
        f.blocks.push(copy);
        if !f.inline_paths.is_empty() {
            let path = f.inline_paths[b].clone();
            f.inline_paths.push(path);
        }
    }
    for b in &mut f.blocks[first..] {
        rewrite(b, |v| fresh.get(&v).copied().unwrap_or(v));
        for e in edges_mut(&mut b.terminator.as_mut().unwrap().kind) {
            if let Some(&to) = copied.get(&e.target.0) {
                e.target = BlockId(to);
            }
        }
    }

    // All ways into the loop now pass the guard. A single one needs no
    // parameters, which keeps the start of the counter in sight.
    let mut x = Builder { f, next };
    let entering: Vec<_> = (0..first)
        .filter(|b| !l.body.contains(b))
        .flat_map(|b| {
            let edges = edges(&x.f.blocks[b].terminator.as_ref().unwrap().kind);
            let into = edges.iter().filter(|e| e.target.0 == l.header).count();
            std::iter::repeat_n(b, into)
        })
        .collect();
    let single = entering.len() == 1;
    let params: Vec<_> = x.f.blocks[l.header]
        .params
        .iter()
        .map(|d| (d.ty.clone(), d.span))
        .collect();
    let params: Vec<_> = params
        .into_iter()
        .filter(|_| !single)
        .map(|(ty, span)| x.define(ty, span))
        .collect();
    let mut args: Vec<_> = params.iter().map(|d| d.id).collect();
    let mut guard = x.block(l.header, params);
    for &b in &entering {
        let exit = &mut x.f.blocks[b].terminator.as_mut().unwrap().kind;
        for e in edges_mut(exit) {
            if e.target.0 == l.header {
                e.target = BlockId(guard);
                if single {
                    args = std::mem::take(&mut e.args);
                }
            }
        }
    }

    let rows: Vec<_> = carried
        .iter()
        .map(|c| (args[c.param], c.key, c.row.clone(), c.span))
        .chain(
            reads
                .iter()
                .map(|r| (r.array, r.key, r.row.clone(), r.span)),
        )
        .collect();
    let mut keys = vec![];
    for &(array, key, _, span) in &rows {
        let mut require = |x: &mut Builder<'_>, condition: ValueId| {
            let ok = x.block(l.header, vec![]);
            let plain = |target, args| Edge {
                target: BlockId(target),
                args,
            };
            x.exit(
                guard,
                Exit::Branch {
                    condition,
                    then_: plain(ok, vec![]),
                    else_: plain(copied[&l.header], args.clone()),
                },
            );
            guard = ok;
            ok
        };
        let mut at = x.f.blocks.len() - 1;
        let key = match key {
            Key::Value(k) => {
                let zero = x.emit(at, IrTy::Int, span, Op::Literal(Literal::Int(0)));
                let positive = x.emit(at, IrTy::Bool, span, Op::Compare(Compare::Ge, k, zero));
                at = require(&mut x, positive);
                k
            }
            Key::Literal(n) => x.emit(at, IrTy::Int, span, Op::Literal(Literal::Int(n))),
        };
        let len = x.emit(at, IrTy::Int, span, Op::Length(array));
        let below = x.emit(at, IrTy::Bool, span, Op::Compare(Compare::Lt, key, len));
        require(&mut x, below);
        keys.push(key);
    }
    let taken: Vec<_> = rows
        .iter()
        .zip(&keys)
        .map(|((array, _, ty, span), &k)| x.emit(guard, ty.clone(), *span, Op::Index(*array, k)))
        .collect();
    let whole: Vec<_> = carried.iter().map(|c| args[c.param]).collect();
    for (c, &row) in carried.iter().zip(&taken) {
        args[c.param] = row;
    }
    x.exit(
        guard,
        Exit::Jump(Edge {
            target: BlockId(l.header),
            args,
        }),
    );

    // Inside, the name of the array now stands for its row.
    let literal: HashMap<_, _> =
        x.f.blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .filter_map(|i| match i.op {
                Op::Literal(Literal::Int(n)) => Some((i.result.id, n)),
                _ => None,
            })
            .collect();
    let same = |k: ValueId, key: Key| match key {
        Key::Value(v) => v == k,
        Key::Literal(n) => literal.get(&k) == Some(&n),
    };
    let mut alias: HashMap<ValueId, ValueId> = HashMap::new();
    for &b in &l.body {
        let block = &mut x.f.blocks[b];
        for d in &mut block.params {
            if let Some(c) = carried.iter().find(|c| c.names.contains(&d.id)) {
                d.ty = c.row.clone();
            }
        }
        block.instructions.retain_mut(|i| {
            let id = i.result.id;
            match &mut i.op {
                Op::Index(array, k) => {
                    if carried.iter().any(|c| c.names.contains(array)) {
                        alias.insert(id, *array);
                        return false;
                    }
                    let found = reads
                        .iter()
                        .position(|r| r.array == *array && same(*k, r.key));
                    if let Some(n) = found {
                        alias.insert(id, taken[carried.len() + n]);
                        return false;
                    }
                }
                Op::Update { source, value, .. } => {
                    if carried.iter().any(|c| c.names.contains(source)) {
                        alias.insert(id, *value);
                        return false;
                    }
                }
                Op::Length(array) => {
                    if let Some(n) = carried.iter().position(|c| c.names.contains(array)) {
                        *array = whole[n];
                    }
                }
                _ => {}
            }
            true
        });
    }
    let resolve = |mut v: ValueId| {
        while let Some(&to) = alias.get(&v) {
            v = to;
        }
        v
    };
    for &b in &l.body {
        // Put the row back on every way out that still needs the array.
        let exits: Vec<_> = edges(&x.f.blocks[b].terminator.as_ref().unwrap().kind)
            .iter()
            .enumerate()
            .filter(|(_, e)| !l.body.contains(&e.target.0))
            .map(|(k, e)| (k, e.target, e.args.clone()))
            .collect();
        for (k, target, args) in exits {
            let mut args = args;
            let mut fills = vec![];
            for (n, c) in carried.iter().enumerate() {
                if let Some(&v) = args.iter().find(|v| c.names.contains(v)) {
                    fills.push((n, v));
                }
            }
            if fills.is_empty() {
                continue;
            }
            // An arm of a match gives its payload to the first parameters.
            let params = &x.f.blocks[target.0].params;
            let payload: Vec<_> = params[..params.len() - args.len()]
                .iter()
                .map(|d| (d.ty.clone(), d.span))
                .collect();
            let payload: Vec<_> = payload
                .into_iter()
                .map(|(ty, span)| x.define(ty, span))
                .collect();
            let given: Vec<_> = payload.iter().map(|d| d.id).collect();
            let out = x.block(b, payload);
            for (n, v) in fills {
                let c = &carried[n];
                let ty = IrTy::Array(Box::new(c.row.clone()));
                let op = Op::Update {
                    source: whole[n],
                    index: keys[n],
                    value: resolve(v),
                };
                let full = x.emit(out, ty, c.span, op);
                for a in args.iter_mut().filter(|a| c.names.contains(a)) {
                    *a = full;
                }
            }
            let args = given
                .into_iter()
                .chain(args.into_iter().map(resolve))
                .collect();
            x.exit(out, Exit::Jump(Edge { target, args }));
            let exit = &mut x.f.blocks[b].terminator.as_mut().unwrap().kind;
            let e = edges_mut(exit).into_iter().nth(k).unwrap();
            e.target = BlockId(out);
            e.args.clear();
        }
        rewrite(&mut x.f.blocks[b], resolve);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::opt::{OptConfig, verify_aot};

    /// The row reads which remain inside a loop of `work`, except in the copy
    /// for an index out of range.
    fn rows_in_loops(body: &str) -> (usize, usize) {
        let src = format!(
            "fn work(mut c: Array[Array[Int]], i: Int, n: Int) -> Array[Array[Int]] {{\n{body}\nc\n}}\nfn main() {{ assert work([[1]], 0, 1).len() == 1 }}"
        );
        let checked_source = shiki_syntax::parse(&src).unwrap();
        let checked = crate::check(&checked_source).unwrap();
        let mut core =
            crate::ir::lower_checked_to_core_with(&checked, crate::ir::Extensions::NATIVE).unwrap();
        let config = OptConfig::default().disable(crate::ir::opt::OptPass::Inline);
        let verified = verify_aot(&mut core, &config).unwrap();
        let f = verified
            .program()
            .functions
            .iter()
            .find(|f| f.signature.item.name == "work")
            .unwrap();
        let loops = loops(f);
        let rows = |l: &Loop| {
            l.body
                .iter()
                .flat_map(|&b| &f.blocks[b].instructions)
                .filter(|i| matches!((&i.op, &i.result.ty), (Op::Index(..), IrTy::Array(_))))
                .count()
        };
        (loops.len(), loops.iter().filter(|l| rows(l) == 0).count())
    }

    #[test]
    fn the_row_leaves_the_loop_and_its_guarded_copy_stays() {
        assert_eq!(
            rows_in_loops("for j in 0..<n { c[i][j] += 1 }"),
            (2, 1),
            "one loop without a row read, one copy for an index out of range"
        );
        // An exit through the arm of a match does not stop it.
        assert_eq!(
            rows_in_loops(
                "let xs = [None, Some(n)]\nfor j in 0..<n {\nc[i][j] += 1\nmatch xs[j] { Some(v) => { c = c.push([v])\nbreak }\nNone => {} }\n}"
            ),
            (2, 1)
        );
        // An array which another one keeps must stay whole. Only `d[0]` moves,
        // so both loops still read `c[i]`.
        assert_eq!(
            rows_in_loops("let mut d = [c]\nfor j in 0..<n { c[i][j] += 1\nd[0] = c }\nc = d[0]"),
            (2, 0)
        );
        // The row changes with the loop, so there is nothing to move.
        assert_eq!(rows_in_loops("for j in 0..<n { c[j][i] += 1 }"), (1, 0));
    }
}
