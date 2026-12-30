//! Arrays, strings and the zero-copy views `Slice[T]` and `StrView` in
//! the typed IR (ADR 0268, #467).
//!
//! Values are immutable. An update (`a[i] = v`, `a = a.push(v)`) defines a
//! logically new array, so an alias taken before it, including a view, keeps
//! the old elements. Core has no pointers or reference counts: a target may
//! reuse the storage of an operand only when it owns it alone at run time,
//! and copies it otherwise.
//!
//! The lifetime of a view is checked on the source (`check/local.rs`,
//! ADR 0252). HIR keeps the result: the `local` flags of parameters and
//! bindings and, per expression, the `local` bindings it may borrow from.
//! The verifier re-checks the part Core can see: no value borrowed from a
//! `local` parameter leaves the call through a return or a parameter that
//! is not `local` ([`local_escapes`]).
use super::core::{self, Callee, Exit, Op};
use super::{Adt, AdtId, IrTy, Program, Shape, Span, ValueId};
use std::collections::{BTreeMap, BTreeSet};

/// A sequence operation of HIR. Operands are evaluated left to right, then
/// the operation runs, except as noted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeqOp {
    /// One iterator stage ending in an explicit collect (ADR 0282).
    CollectMap,
    CollectFilter,
    /// `xs.len()`: elements of an array or slice, chars of a string or view.
    Length,
    /// `s.byte_len()` of a string or view.
    ByteLength,
    /// `xs[i]` of an array or slice. Out of bounds traps with `SHK-R007` at
    /// the expression's span, which is the index's.
    Index,
    /// `x.view(lo, hi)`, or `x.as_slice()` / `x.as_view()` with one operand:
    /// the whole source. Traps with `SHK-R007` at the call.
    View,
    /// `[source, index, value]` of an assignment `a[i] = v`: the index is
    /// checked before the value is evaluated, as the evaluator does.
    Update,
    /// `xs.push(x)`.
    Push,
    /// `s + t` of strings.
    Concat,
    /// `v.to_array()` of a slice, `v.to_string()` of a string view.
    Own,
}

/// The sequence operation a method call on `receiver` lowers to.
pub(super) fn method(receiver: &IrTy, name: &str, arity: usize) -> Option<SeqOp> {
    use IrTy::*;
    Some(match (receiver, name, arity) {
        (Array(_) | Slice(_) | String | StrView, "len", 0) => SeqOp::Length,
        (String | StrView, "byte_len", 0) => SeqOp::ByteLength,
        (Array(_) | Slice(_), "as_slice", 0)
        | (Array(_), "as_view", 0)
        | (String | StrView, "as_view", 0) => SeqOp::View,
        (Array(_) | Slice(_) | String | StrView, "view", 2) => SeqOp::View,
        (Array(_), "push", 1) => SeqOp::Push,
        (Slice(_), "to_array", 0) | (StrView, "to_string", 0) => SeqOp::Own,
        _ => return None,
    })
}

/// Whether a value of `ty` can hold a borrow: a view, a function value or
/// a type containing one. `Int`, `Bool`, `String` and arrays of them never
/// do, so they leave a `local` binding freely (ADR 0252). For many queries
/// over one program, build [`Borrows`] once.
pub(super) fn may_borrow(adts: &[Adt], ty: &IrTy) -> bool {
    Borrows::new(adts).may_borrow(ty)
}

/// Which ADTs of a program can hold a borrow through their own fields,
/// whatever their type arguments: a view, a function value or a trait
/// object at any depth, directly or through another ADT. A type argument
/// counts on its own, wherever it is used.
///
/// The summary is the least fixed point over the ADT reference graph,
/// built once in time linear in the size of the declarations, so a query
/// never walks a declaration twice. The DAG `A0 { x: Int }`,
/// `An { l: A(n-1), r: A(n-1) }` costs one visit per field instead of
/// `2^n` (ADR 0268). A cycle without a borrow-capable leaf holds none.
pub(super) struct Borrows<'a> {
    adts: &'a [Adt],
    intrinsic: Vec<bool>,
}

/// Leaves of `ty` without entering any ADT declaration: whether it holds a
/// borrow-capable type directly, and every ADT it names.
fn leaves(adts: &[Adt], ty: &IrTy, names: &mut Vec<AdtId>) -> bool {
    match ty {
        IrTy::Unit
        | IrTy::Never
        | IrTy::Int
        | IrTy::Bool
        | IrTy::Tensor(..)
        | IrTy::F32
        | IrTy::F64
        | IrTy::Char
        | IrTy::String
        | IrTy::Octets
        | IrTy::Param(_) => false,
        IrTy::Slice(_)
        | IrTy::StrView
        | IrTy::Function(..)
        | IrTy::Environment(_)
        | IrTy::Dyn(..) => true,
        IrTy::Array(t) => leaves(adts, t, names),
        IrTy::Adt(id, args) => {
            let mut found = adts.get(id.0).is_none();
            names.push(*id);
            for t in args {
                found |= leaves(adts, t, names);
            }
            found
        }
    }
}

impl<'a> Borrows<'a> {
    pub(super) fn new(adts: &'a [Adt]) -> Self {
        let mut intrinsic = vec![false; adts.len()];
        // users[b]: the ADTs whose fields name b.
        let mut users: Vec<Vec<usize>> = vec![vec![]; adts.len()];
        let mut work = vec![];
        for (a, adt) in adts.iter().enumerate() {
            let mut names = vec![];
            let fields: Vec<&IrTy> = match &adt.shape {
                Shape::Record(fields) => fields.iter().map(|f| &f.ty).collect(),
                Shape::Enum(variants) => variants
                    .iter()
                    .flat_map(|(_, fields)| fields)
                    .map(|f| &f.ty)
                    .collect(),
            };
            let mut direct = adt.affine;
            for t in fields {
                direct |= leaves(adts, t, &mut names);
            }
            names.sort();
            names.dedup();
            for b in names {
                if let Some(u) = users.get_mut(b.0) {
                    u.push(a);
                }
            }
            if direct {
                intrinsic[a] = true;
                work.push(a);
            }
        }
        while let Some(b) = work.pop() {
            for &a in &users[b] {
                if !intrinsic[a] {
                    intrinsic[a] = true;
                    work.push(a);
                }
            }
        }
        Self { adts, intrinsic }
    }

    /// Whether a value of `ty` can hold a borrow.
    pub(super) fn may_borrow(&self, ty: &IrTy) -> bool {
        let mut names = vec![];
        leaves(self.adts, ty, &mut names)
            || names
                .iter()
                .any(|id| self.intrinsic.get(id.0).copied().unwrap_or(true))
    }
}

/// A value borrowed from a `local` parameter that leaves the call.
pub(super) struct Escape {
    pub block: usize,
    /// The instruction, or `instructions.len()` for the exit.
    pub index: usize,
    pub value: ValueId,
    pub span: Span,
}

/// The operands of an instruction in operand order.
pub(crate) fn operands(op: &Op) -> Vec<ValueId> {
    match op {
        Op::Literal(_) | Op::Text(_) | Op::NativeCallCheck(_) => vec![],
        Op::CheckedAdd(x, y)
        | Op::CheckedDiv(x, y)
        | Op::CheckedSub(x, y)
        | Op::CheckedMul(x, y)
        | Op::CheckedRem(x, y)
        | Op::Compare(_, x, y)
        | Op::Index(x, y)
        | Op::Push(x, y)
        | Op::Handle(_, x, y)
        | Op::Concat(x, y) => vec![*x, *y],
        Op::Call { target, args, .. } => {
            let mut vs = match target {
                Callee::Direct(_) => vec![],
                Callee::Closure(v) | Callee::Dyn { receiver: v, .. } => vec![*v],
            };
            vs.extend(args);
            vs
        }
        Op::HandleGroup(_, body, clauses) => [*body]
            .into_iter()
            .chain(clauses.iter().map(|c| c.1))
            .collect(),
        Op::Perform(_, vs)
        | Op::Variant(_, vs)
        | Op::NativeText(vs)
        | Op::Array(vs)
        | Op::Environment(_, vs)
        | Op::Intrinsic(_, vs) => vs.clone(),
        Op::Record(fields) => fields.iter().map(|(_, v)| *v).collect(),
        Op::Field(v, _)
        | Op::CheckedNeg(v)
        | Op::Not(v)
        | Op::IsVariant(v, _)
        | Op::Length(v)
        | Op::ByteLength(v)
        | Op::Own(v)
        | Op::Closure(_, v)
        | Op::Capture(v, _)
        | Op::MakeDyn { value: v, .. } => vec![*v],
        Op::View { source, start, end } => vec![*source, *start, *end],
        Op::Update {
            source,
            index,
            value,
        } => vec![*source, *index, *value],
    }
}

/// Every place where a value that may borrow from a `local` parameter of
/// `f` leaves the call: returned, passed to a parameter that is not
/// `local`, to a function value or dynamic method, or to an operation.
/// Calling a `local` function value is not an escape of that value.
///
/// A value borrows from a `local` parameter if it is one, or if its type
/// can hold a borrow and it is computed from or passed a borrowing value.
/// Results of calls never borrow, because a function cannot return a
/// `local` argument, except that a `local` closure can return a capture.
/// The analysis is flow-insensitive and conservative, like the source check;
/// well-formed lowered programs never trip it.
pub(super) fn local_escapes(
    program: &Program<core::Function>,
    summary: &Borrows<'_>,
    f: &core::Function,
) -> Vec<Escape> {
    let borrows = |ty: &IrTy| summary.may_borrow(ty);
    let mut set = BTreeSet::new();
    if let Some(entry) = f.blocks.first() {
        for (d, p) in entry.params.iter().zip(&f.signature.params) {
            if p.local && borrows(&d.ty) {
                set.insert(d.id);
            }
        }
    }
    if set.is_empty() {
        return Vec::new();
    }
    let param = |b: usize, k: usize| f.blocks.get(b).and_then(|b| b.params.get(k));
    loop {
        let before = set.len();
        for block in &f.blocks {
            for i in &block.instructions {
                // A closure can return what it captured (ADR 0405).
                let sources = match &i.op {
                    Op::Call {
                        target: Callee::Closure(v),
                        ..
                    } => vec![*v],
                    Op::Call { .. } => vec![],
                    op => operands(op),
                };
                let derived = borrows(&i.result.ty) && sources.iter().any(|v| set.contains(v));
                if derived {
                    set.insert(i.result.id);
                }
            }
            let Some(t) = &block.terminator else {
                continue;
            };
            // (target, first explicit parameter, args, implicit source)
            let mut edges = vec![];
            match &t.kind {
                Exit::Jump(e) | Exit::TailJump(e) => edges.push((e, 0, None)),
                Exit::Branch { then_, else_, .. } => {
                    edges.push((then_, 0, None));
                    edges.push((else_, 0, None));
                }
                Exit::Switch {
                    value,
                    cases,
                    default,
                } => {
                    for c in cases {
                        let n = f.blocks.get(c.edge.target.0).map_or(0, |b| b.params.len());
                        edges.push((&c.edge, n.saturating_sub(c.edge.args.len()), Some(*value)));
                    }
                    edges.extend(default.iter().map(|e| (e, 0, None)));
                }
                Exit::Return(_) | Exit::Trap { .. } | Exit::Resume | Exit::Unreachable => {}
            }
            for (e, skip, implicit) in edges {
                let payload = implicit.is_some_and(|v| set.contains(&v));
                for k in 0..skip {
                    if let Some(d) = param(e.target.0, k)
                        && payload
                        && borrows(&d.ty)
                    {
                        set.insert(d.id);
                    }
                }
                for (k, arg) in e.args.iter().enumerate() {
                    if let Some(d) = param(e.target.0, skip + k)
                        && set.contains(arg)
                        && borrows(&d.ty)
                    {
                        set.insert(d.id);
                    }
                }
            }
        }
        if set.len() == before {
            break;
        }
    }
    let mut out = vec![];
    for (b, block) in f.blocks.iter().enumerate() {
        for (index, i) in block.instructions.iter().enumerate() {
            let span = i.result.span;
            let mut leave = |value: ValueId| {
                if set.contains(&value) {
                    out.push(Escape {
                        block: b,
                        index,
                        value,
                        span,
                    });
                }
            };
            match &i.op {
                Op::Call {
                    target: Callee::Direct(callee),
                    args,
                    ..
                } => {
                    let params = program.functions.get(callee.0).map(|g| &g.signature.params);
                    for (k, &arg) in args.iter().enumerate() {
                        let local = params.and_then(|ps| ps.get(k)).is_some_and(|p| p.local);
                        if !local {
                            leave(arg);
                        }
                    }
                }
                // Calling a `local` function value only reads it.
                Op::Call {
                    target: Callee::Closure(_),
                    args,
                    ..
                } => args.iter().copied().for_each(leave),
                // Handle borrows both closures synchronously. A borrowed result
                // inherits their origins in the fixed point above.
                Op::Call { .. } | Op::Perform(..) => operands(&i.op).into_iter().for_each(leave),
                // Storing a borrowed value into a mutable Cell escapes the local scope.
                Op::Intrinsic(name, args) if name.name() == "component.cell.set" => {
                    for &arg in args.iter().skip(1) {
                        leave(arg);
                    }
                }
                _ => {}
            }
        }
        if let Some(t) = &block.terminator
            && let Exit::Return(v) = t.kind
            && set.contains(&v)
        {
            out.push(Escape {
                block: b,
                index: block.instructions.len(),
                value: v,
                span: t.span,
            });
        }
    }
    out
}

/// Every use of a value by an exit.
pub(crate) fn exit_uses(kind: &Exit) -> Vec<ValueId> {
    match kind {
        Exit::Return(v) => vec![*v],
        Exit::Jump(e) | Exit::TailJump(e) => e.args.clone(),
        Exit::Branch {
            condition,
            then_,
            else_,
        } => std::iter::once(*condition)
            .chain(then_.args.iter().copied())
            .chain(else_.args.iter().copied())
            .collect(),
        Exit::Switch {
            value,
            cases,
            default,
        } => std::iter::once(*value)
            .chain(
                cases
                    .iter()
                    .map(|c| &c.edge)
                    .chain(default)
                    .flat_map(|e| e.args.iter().copied()),
            )
            .collect(),
        Exit::Trap { .. } | Exit::Resume | Exit::Unreachable => vec![],
    }
}

/// Ordinary successors in exit order, then the cleanup handler.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn successors(block: &core::BasicBlock) -> Vec<super::BlockId> {
    super::verify::successors(block)
}

/// Free logical IDs on entry, excluding explicit block parameters (ADR 0348).
/// Restrict the domain to owners for native RC planning, or track every ID
/// for a suspension boundary. Never reuse this across Core rewrites.
pub(crate) fn live_in(
    f: &core::Function,
    track: impl Fn(ValueId) -> bool,
) -> Vec<BTreeSet<ValueId>> {
    let n = f.blocks.len();
    let mut live = vec![BTreeSet::new(); n];
    let mut defs = vec![BTreeSet::new(); n];
    let mut succ = Vec::with_capacity(n);
    for (b, block) in f.blocks.iter().enumerate() {
        defs[b].extend(block.params.iter().map(|d| d.id).filter(|&v| track(v)));
        for i in &block.instructions {
            live[b].extend(
                operands(&i.op)
                    .into_iter()
                    .filter(|&v| track(v) && !defs[b].contains(&v)),
            );
            if track(i.result.id) {
                defs[b].insert(i.result.id);
            }
        }
        if let Some(t) = &block.terminator {
            live[b].extend(
                exit_uses(&t.kind)
                    .into_iter()
                    .filter(|&v| track(v) && !defs[b].contains(&v)),
            );
        }
        succ.push(super::verify::successors(block));
    }
    loop {
        let mut changed = false;
        for b in (0..n).rev() {
            for &super::BlockId(next) in &succ[b] {
                if next == b || next >= n {
                    continue;
                }
                let [row, input] = live.get_disjoint_mut([b, next]).unwrap();
                let before = row.len();
                row.extend(input.difference(&defs[b]).copied());
                changed |= row.len() != before;
            }
        }
        if !changed {
            return live;
        }
    }
}

/// For each instruction, by block and position, the operands that it uses
/// for the last time: no later instruction or exit of its block uses them
/// and they are not live out of the block, so no run of any later code,
/// on any path or in any later iteration, reads the register again before
/// it is defined anew. Such a use may move the value out of its register,
/// so an update reuses storage that nothing else shares (ADR 0268). A
/// value an instruction uses twice is never moved by it.
///
/// A protected block's handler is also a successor of every instruction
/// of the block, since any of them may trap into it (ADR 0269): a value
/// live into the handler is live throughout the protected block, so a
/// `defer`/`errdefer` body still reads it after a trapping update there.
pub(crate) fn last_uses(f: &core::Function) -> Vec<Vec<Vec<ValueId>>> {
    let live_in = live_in(f, |_| true);
    f.blocks
        .iter()
        .map(|block| {
            // Walk backwards: a value is last used at its final appearance.
            // `live_out` includes the handler's live-in values, which stay
            // live at every instruction of the block, not just at its end.
            let mut later: BTreeSet<_> = super::verify::successors(block)
                .into_iter()
                .filter_map(|id| live_in.get(id.0))
                .flatten()
                .copied()
                .collect();
            later.extend(block.terminator.iter().flat_map(|t| exit_uses(&t.kind)));
            let mut out = vec![vec![]; block.instructions.len()];
            for (k, i) in block.instructions.iter().enumerate().rev() {
                let ops = crate::ir::seq::operands(&i.op);
                for &v in &ops {
                    let once = ops.iter().filter(|&&u| u == v).count() == 1;
                    if once && !later.contains(&v) {
                        out[k].push(v);
                    }
                }
                later.extend(ops);
            }
            out
        })
        .collect()
}

/// How a push or an update may write to its source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    /// The source is read again later.
    Copy,
    /// Nothing else can hold the source, on any path.
    Owned,
    /// This is the last use of the source, but another holder is possible.
    /// Write in place only if this activation still owns it at run time.
    Tracked,
}

/// Where the register-based JS emitter can write to an array in place
/// (#1040). An activation owns the result of a write. It loses the array at
/// every point in `shared`, `aliases` and `forks`, before another name or
/// holder can appear, so an owned array always has one live register.
#[derive(Default)]
pub struct ArrayWrites {
    /// By the result of the push or update.
    pub writes: BTreeMap<ValueId, Write>,
    /// Arrays that an instruction may retain although they are used later,
    /// by the result of the instruction.
    pub shared: BTreeMap<ValueId, Vec<ValueId>>,
    /// Arrays that enter the function other than as its parameters. One can
    /// be an alias of an array that was written here.
    pub aliases: BTreeSet<ValueId>,
    /// Arrays that get a second live name at the exit of a block.
    pub forks: BTreeMap<usize, Vec<ValueId>>,
}

/// Block parameters that always equal one other value. Unoptimized Core
/// passes every mutable local through each join, changed or not.
fn trivial_params(f: &core::Function) -> BTreeMap<ValueId, ValueId> {
    let mut incoming: BTreeMap<ValueId, Vec<ValueId>> = BTreeMap::new();
    let mut fixed: BTreeSet<ValueId> = f.blocks[0].params.iter().map(|d| d.id).collect();
    for b in &f.blocks {
        for e in b.terminator.iter().flat_map(|t| edges(&t.kind)) {
            let params = &f.blocks[e.target.0].params;
            let skip = params.len() - e.args.len();
            fixed.extend(params[..skip].iter().map(|d| d.id));
            for (&x, d) in e.args.iter().zip(&params[skip..]) {
                incoming.entry(d.id).or_default().push(x);
            }
        }
    }
    let mut same = BTreeMap::new();
    loop {
        let before = same.len();
        for (&d, xs) in &incoming {
            if fixed.contains(&d) || same.contains_key(&d) {
                continue;
            }
            let mut from: Vec<_> = xs.iter().map(|&x| resolve(&same, x)).collect();
            from.retain(|&x| x != d);
            from.dedup();
            if let [x] = from[..] {
                same.insert(d, x);
            }
        }
        if same.len() == before {
            return same;
        }
    }
}

fn resolve(same: &BTreeMap<ValueId, ValueId>, mut x: ValueId) -> ValueId {
    while let Some(&y) = same.get(&x) {
        x = y;
    }
    x
}

fn edges(exit: &Exit) -> Vec<&core::Edge> {
    match exit {
        Exit::Jump(e) | Exit::TailJump(e) => vec![e],
        Exit::Branch { then_, else_, .. } => vec![then_, else_],
        Exit::Switch { cases, default, .. } => {
            cases.iter().map(|c| &c.edge).chain(default).collect()
        }
        _ => vec![],
    }
}

/// Find the array writes of a function that need not copy. A retaining use
/// that is the last one needs no action: no later write can go through that
/// value, and an alias that comes back is in `aliases`.
pub fn array_writes(f: &core::Function) -> ArrayWrites {
    let mut out = ArrayWrites::default();
    let writes = |op: &Op| matches!(op, Op::Push(..) | Op::Update { .. });
    let instructions = || f.blocks.iter().flat_map(|b| &b.instructions);
    if !instructions().any(|i| writes(&i.op)) {
        return out;
    }
    // A handler can read any value of the blocks that it protects.
    if f.blocks.iter().any(|b| b.unwind.is_some()) {
        let results = instructions().filter(|i| writes(&i.op));
        out.writes = results.map(|i| (i.result.id, Write::Copy)).collect();
        return out;
    }
    let arrays: BTreeSet<ValueId> = f
        .blocks
        .iter()
        .flat_map(|b| {
            b.params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
        })
        .filter(|d| matches!(d.ty, IrTy::Array(_)))
        .map(|d| d.id)
        .collect();
    let same = trivial_params(f);
    let uses = |op: &Op| -> Vec<ValueId> {
        let xs = operands(op).into_iter().filter(|x| arrays.contains(x));
        xs.map(|x| resolve(&same, x)).collect()
    };
    // Array arguments of the exits of a block, without collapsed parameters.
    let moves: Vec<Vec<(usize, ValueId, ValueId)>> = f
        .blocks
        .iter()
        .map(|b| {
            let mut out = vec![];
            for e in b.terminator.iter().flat_map(|t| edges(&t.kind)) {
                let params = &f.blocks[e.target.0].params;
                let skip = params.len() - e.args.len();
                for (&x, d) in e.args.iter().zip(&params[skip..]) {
                    if arrays.contains(&d.id) && !same.contains_key(&d.id) {
                        out.push((e.target.0, resolve(&same, x), d.id));
                    }
                }
            }
            out
        })
        .collect();
    // A parameter that nothing reads does not hold its argument.
    let mut read: BTreeSet<ValueId> = instructions().flat_map(|i| uses(&i.op)).collect();
    for b in &f.blocks {
        if let Some(Exit::Return(x)) = b.terminator.as_ref().map(|t| &t.kind) {
            read.insert(resolve(&same, *x));
        }
    }
    loop {
        let before = read.len();
        for (_, x, d) in moves.iter().flatten() {
            if read.contains(d) {
                read.insert(*x);
            }
        }
        if read.len() == before {
            break;
        }
    }
    // Arrays live at the end of each block, apart from its own moves.
    let n = f.blocks.len();
    let mut live_in = vec![BTreeSet::new(); n];
    let after = |b: usize, live_in: &[BTreeSet<ValueId>]| -> BTreeSet<ValueId> {
        let next = super::verify::successors(&f.blocks[b]);
        let mut live: BTreeSet<_> = next.iter().flat_map(|s| live_in[s.0].clone()).collect();
        live.extend(moves[b].iter().filter(|m| read.contains(&m.2)).map(|m| m.1));
        if let Some(Exit::Return(x)) = f.blocks[b].terminator.as_ref().map(|t| &t.kind) {
            live.insert(resolve(&same, *x));
        }
        live
    };
    loop {
        let mut changed = false;
        for b in (0..n).rev() {
            let mut live = after(b, &live_in);
            for i in f.blocks[b].instructions.iter().rev() {
                live.remove(&i.result.id);
                live.extend(uses(&i.op));
            }
            for d in &f.blocks[b].params {
                live.remove(&d.id);
            }
            changed |= live.len() != live_in[b].len();
            live_in[b] = live;
        }
        if !changed {
            break;
        }
    }
    // Values that another holder may share with this activation.
    let mut open: BTreeSet<ValueId> = f.blocks[0].params.iter().map(|d| d.id).collect();
    let mut sources = vec![];
    for (b, block) in f.blocks.iter().enumerate() {
        let mut live = after(b, &live_in);
        for i in block.instructions.iter().rev() {
            live.remove(&i.result.id);
            let xs = uses(&i.op);
            let last =
                |x: ValueId| !live.contains(&x) && xs.iter().filter(|&&y| y == x).count() == 1;
            let mut held = &xs[..];
            if writes(&i.op) {
                let source = xs[0];
                held = &xs[1..];
                if last(source) {
                    sources.push((i.result.id, source));
                } else {
                    out.writes.insert(i.result.id, Write::Copy);
                }
            } else if matches!(i.op, Op::Length(_) | Op::Index(..)) {
                held = &[];
            }
            let kept: Vec<_> = held.iter().copied().filter(|&x| !last(x)).collect();
            if !kept.is_empty() {
                open.extend(&kept);
                out.shared.insert(i.result.id, kept);
            }
            if arrays.contains(&i.result.id) && !writes(&i.op) && !matches!(i.op, Op::Array(_)) {
                out.aliases.insert(i.result.id);
            }
            live.extend(xs);
        }
        for e in block.terminator.iter().flat_map(|t| edges(&t.kind)) {
            let params = &f.blocks[e.target.0].params;
            let payload = params[..params.len() - e.args.len()].iter().map(|d| d.id);
            out.aliases.extend(payload.filter(|x| arrays.contains(x)));
            let mut seen = BTreeSet::new();
            let to = e.target.0;
            for &(target, x, d) in moves[b].iter().filter(|m| read.contains(&m.2)) {
                if target == to && params.iter().any(|p| p.id == d) {
                    // Two edges to one block repeat each move. That only
                    // costs a copy.
                    if !seen.insert(x) || live_in[to].contains(&x) {
                        open.insert(x);
                        out.forks.entry(b).or_default().push(x);
                    }
                }
            }
        }
    }
    open.extend(&out.aliases);
    loop {
        let before = open.len();
        for (_, x, d) in moves.iter().flatten() {
            if open.contains(x) {
                open.insert(*d);
            }
        }
        if open.len() == before {
            break;
        }
    }
    let mut tracked = false;
    for (result, x) in sources {
        tracked |= open.contains(&x);
        let write = if open.contains(&x) {
            Write::Tracked
        } else {
            Write::Owned
        };
        out.writes.insert(result, write);
    }
    if !tracked {
        out.shared.clear();
        out.aliases.clear();
        out.forks.clear();
    }
    out
}
