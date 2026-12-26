//! `match` as a decision tree in Core IR (ADR 0266, #465).
//!
//! The scrutinee is evaluated once, before the tree. Each node tests one
//! occurrence (a value already in hand): an enum by `Exit::Switch`, whose
//! case blocks receive the payload as parameters; a `Bool` by
//! `Exit::Branch`; other scalar literals by `Op::Compare` and a branch. A struct
//! or tuple is never tested, only taken apart by `Op::Field`. Rows keep
//! source order, so the first row whose patterns are all wildcards is the
//! arm that the evaluator would choose, except that its guard may still
//! fail: the guard runs there, after its bindings, and its false edge
//! continues with the rows below it on the same occurrences. Guards thus
//! run in source order, each only when its pattern matched and every
//! earlier candidate was rejected. Arm bodies are blocks whose parameters
//! are the arm's bindings, so a body reached by several paths of the tree
//! is lowered once.
use super::core::{Compare, Exit, Op, SwitchCase};
use super::hir::{self, Arm, Expr, PatternKind as K};
use super::lower::cfg::{Builder, edge};
use super::{
    BlockId, FieldId, IrTy, Literal, LocalId, Shape, Span, Unsupported, ValueId, VariantId,
};

type Result<T> = std::result::Result<T, Unsupported>;

/// The most nodes one decision tree may have. A guard that fails continues
/// with the rows below it, so guarded multi-column matches can grow
/// exponentially; past this ceiling the `match` is unsupported, the same
/// on every run.
const MAX_TREE_NODES: usize = 4096;

/// A column of the matrix: a value in hand and its type.
type Column = (ValueId, IrTy, Span);

/// One candidate arm: a pattern per column (`None` is a wildcard) and the
/// values its bindings have taken so far.
#[derive(Clone)]
struct Row<'h> {
    patterns: Vec<Option<&'h hir::Pattern>>,
    arm: usize,
    binds: Vec<(LocalId, ValueId)>,
}

struct Tree<'h> {
    // A destructuring let has one continuation and no explicit arm.
    arms: &'h [Arm],
    span: Span,
    /// The arm's bindings in source order, with type and span.
    locals: Vec<Vec<(LocalId, IrTy, Span)>>,
    /// The body block of each arm a path of the tree reaches.
    bodies: Vec<Option<BlockId>>,
    /// Whether the arm's guard has been lowered on some path.
    guarded: Vec<bool>,
    /// Nodes compiled so far, against `MAX_TREE_NODES`.
    nodes: usize,
}

fn bindings(p: &hir::Pattern, out: &mut Vec<(LocalId, IrTy, Span)>) {
    match &p.kind {
        K::Bind(id) => out.push((*id, p.ty.clone(), p.span)),
        K::Or(alts) => {
            if let Some(first) = alts.first() {
                bindings(first, out);
            }
        }
        K::Variant(_, subs) => subs.iter().for_each(|s| bindings(s, out)),
        K::Record(fields) => fields.iter().for_each(|(_, s)| bindings(s, out)),
        K::Prefix(_, s) => bindings(s, out),
        K::Wildcard | K::Literal(_) | K::Text(_) => {}
    }
}

fn unsupported(span: Span, feature: &'static str) -> Unsupported {
    Unsupported { span, feature }
}

impl<'a> Builder<'a> {
    /// Lower `match scrutinee { arms }` of type `e.ty`.
    pub(in crate::ir) fn match_(
        &mut self,
        e: &'a Expr,
        scrutinee: &'a Expr,
        arms: &'a [Arm],
    ) -> Result<Option<ValueId>> {
        let value = self.expr(scrutinee)?;
        // A guard runs on a path of the tree, which carries no assignment.
        if let Some(g) = arms
            .iter()
            .filter_map(|a| a.guard.as_ref())
            .find(|g| super::cleanup::assigns(g))
        {
            return Err(unsupported(g.span, "assignment in guard"));
        }
        let before = self.values.clone();
        let carried = self.carried(&before);
        let mut tree = Tree {
            arms,
            span: e.span,
            locals: arms
                .iter()
                .map(|a| {
                    let mut out = vec![];
                    bindings(&a.pattern, &mut out);
                    // Closed at this instance's type arguments.
                    for (_, t, _) in &mut out {
                        *t = self.ty(t);
                    }
                    out
                })
                .collect(),
            bodies: vec![None; arms.len()],
            guarded: vec![false; arms.len()],
            nodes: 0,
        };
        if let (Some(value), Some(start)) = (value, self.current) {
            let rows = arms
                .iter()
                .enumerate()
                .map(|(arm, a)| Row {
                    patterns: vec![Some(&a.pattern)],
                    arm,
                    binds: vec![],
                })
                .collect();
            let column = (value, self.ty(&scrutinee.ty), scrutinee.span);
            self.node(&mut tree, start, vec![column], rows)?;
        } else {
            // Dead code is still checked for unsupported HIR.
            for a in arms {
                self.check_pattern(&a.pattern)?;
            }
        }
        let mut join = None;
        for (i, arm) in arms.iter().enumerate() {
            self.values = before.clone();
            self.current = tree.bodies[i];
            if let Some(block) = tree.bodies[i] {
                for (k, (id, _, _)) in tree.locals[i].iter().enumerate() {
                    let param = self.out.param(block, k);
                    self.bound.insert(param);
                    self.values.insert(*id, param);
                }
            }
            if !tree.guarded[i]
                && let Some(g) = &arm.guard
            {
                let current = self.current.take();
                self.expr(g)?;
                self.current = current;
            }
            if let Some(value) = self.expr(&arm.body)? {
                let ty = self.ty(&e.ty);
                self.reach(
                    &mut join,
                    e.span,
                    arm.body.span,
                    Some((value, &ty)),
                    &carried,
                );
            }
        }
        Ok(self.enter(join, before, &carried, true))
    }

    /// Bind an irrefutable pattern (a destructuring `let`) to `value`.
    pub(in crate::ir) fn destructure(
        &mut self,
        p: &'a hir::Pattern,
        value: Option<ValueId>,
    ) -> Result<()> {
        match &p.kind {
            K::Wildcard | K::Literal(Literal::Unit) => Ok(()),
            K::Bind(id) => {
                if let Some(v) = value {
                    let ty = self.ty(&p.ty);
                    self.define(*id, v, &ty, p.span, p.span);
                }
                Ok(())
            }
            K::Record(fields) => {
                for (f, sub) in fields {
                    let part = match (value, self.current) {
                        (Some(v), Some(b)) => {
                            let ty = self.ty(&sub.ty);
                            Some(self.out.emit(b, sub.span, ty, Op::Field(v, *f)))
                        }
                        _ => None,
                    };
                    self.destructure(sub, part)?;
                }
                Ok(())
            }
            K::Or(_) => {
                let (Some(value), Some(start)) = (value, self.current) else {
                    return self.check_pattern(p);
                };
                // The checker proved this pattern exhaustive. Join its
                // alternatives exactly as for a single unguarded match arm.
                let mut locals = Vec::new();
                bindings(p, &mut locals);
                for (_, ty, _) in &mut locals {
                    *ty = self.ty(ty);
                }
                let mut tree = Tree {
                    arms: &[],
                    span: p.span,
                    locals: vec![locals],
                    bodies: vec![None],
                    guarded: vec![],
                    nodes: 0,
                };
                let row = Row {
                    arm: 0,
                    patterns: vec![Some(p)],
                    binds: vec![],
                };
                self.node(
                    &mut tree,
                    start,
                    vec![(value, self.ty(&p.ty), p.span)],
                    vec![row],
                )?;
                self.current = tree.bodies[0];
                if let Some(block) = self.current {
                    for (i, (id, _, _)) in tree.locals[0].iter().enumerate() {
                        let param = self.out.param(block, i);
                        self.bound.insert(param);
                        self.values.insert(*id, param);
                    }
                }
                Ok(())
            }
            _ => Err(unsupported(p.span, "refutable let")),
        }
    }

    fn check_pattern(&self, p: &hir::Pattern) -> Result<()> {
        match &p.kind {
            K::Prefix(..) => Err(unsupported(p.span, "string prefix pattern")),
            K::Literal(
                Literal::Int(_)
                | Literal::Bool(_)
                | Literal::Unit
                | Literal::Char(_)
                | Literal::F64(_),
            )
            | K::Text(_)
            | K::Wildcard
            | K::Bind(_) => Ok(()),
            K::Or(alts) if alts.is_empty() => Err(unsupported(p.span, "empty or-pattern")),
            K::Or(subs) | K::Variant(_, subs) => {
                subs.iter().try_for_each(|s| self.check_pattern(s))
            }
            K::Record(fields) => fields.iter().try_for_each(|(_, s)| self.check_pattern(s)),
        }
    }

    /// Compile the matrix `rows` over `columns` starting in `block`.
    fn node(
        &mut self,
        tree: &mut Tree<'a>,
        block: BlockId,
        columns: Vec<Column>,
        mut rows: Vec<Row<'a>>,
    ) -> Result<()> {
        tree.nodes += 1;
        if tree.nodes > MAX_TREE_NODES {
            return Err(unsupported(tree.span, "match decision tree too large"));
        }
        self.current = Some(block);
        // A binding names the column; `()` matches like a wildcard.
        for row in &mut rows {
            for (p, (value, _, _)) in row.patterns.iter_mut().zip(&columns) {
                match p.map(|p| &p.kind) {
                    Some(K::Bind(id)) => {
                        row.binds.push((*id, *value));
                        *p = None;
                    }
                    Some(K::Wildcard | K::Literal(Literal::Unit)) => *p = None,
                    _ => {}
                }
            }
        }
        let Some(first) = rows.first() else {
            // Unreachable for a checked (exhaustive) match.
            self.finish(tree.span, Exit::Unreachable);
            return Ok(());
        };
        let Some(j) = first.patterns.iter().position(Option::is_some) else {
            return self.leaf(tree, columns, rows);
        };
        let head = first.patterns[j].expect("tested column");
        self.check_pattern(head)?;
        // Split only the column we are about to test. Subsequent columns
        // may never be examined. Keep row order and the original arm ID
        // so alternatives share one body even with reordered bindings.
        if rows
            .iter()
            .any(|r| matches!(r.patterns[j].map(|p| &p.kind), Some(K::Or(_))))
        {
            let mut expanded = Vec::new();
            for row in rows {
                if let Some(K::Or(alts)) = row.patterns[j].map(|p| &p.kind) {
                    if alts.is_empty() || expanded.len() + alts.len() > MAX_TREE_NODES {
                        return Err(unsupported(tree.span, "match decision tree too large"));
                    }
                    for alt in alts {
                        let mut alternative = row.clone();
                        alternative.patterns[j] = Some(alt);
                        expanded.push(alternative);
                    }
                } else {
                    expanded.push(row);
                }
            }
            return self.node(tree, block, columns, expanded);
        }
        match &head.kind {
            K::Record(_) => self.split_record(tree, block, columns, rows, j),
            K::Variant(..) => self.split_enum(tree, columns, rows, j),
            K::Literal(Literal::Bool(_)) => self.split_bool(tree, columns, rows, j),
            K::Literal(_) | K::Text(_) => self.split_literal(tree, columns, rows, j, head),
            _ => unreachable!("normalized pattern"),
        }
    }

    /// The first row matched: run its guard, if any, then enter its body.
    fn leaf(
        &mut self,
        tree: &mut Tree<'a>,
        columns: Vec<Column>,
        mut rows: Vec<Row<'a>>,
    ) -> Result<()> {
        let row = rows.remove(0);
        let arm = tree.arms.get(row.arm);
        let span = arm.map_or(tree.span, |a| a.span);
        for &(id, value) in &row.binds {
            self.bound.insert(value);
            self.values.insert(id, value);
        }
        let args: Vec<ValueId> = tree.locals[row.arm]
            .iter()
            .map(|(id, _, _)| {
                row.binds
                    .iter()
                    .rev()
                    .find(|(b, _)| b == id)
                    .map(|(_, v)| *v)
                    .ok_or(unsupported(span, "inconsistent pattern bindings"))
            })
            .collect::<Result<_>>()?;
        let body = match tree.bodies[row.arm] {
            Some(b) => b,
            None => {
                let params = tree.locals[row.arm]
                    .iter()
                    .map(|(_, ty, span)| (*span, ty.clone()));
                let b = self.out.block(arm.map_or(span, |a| a.body.span), params);
                tree.bodies[row.arm] = Some(b);
                b
            }
        };
        let Some(guard) = arm.and_then(|a| a.guard.as_ref()) else {
            self.finish(span, Exit::Jump(edge(body, args)));
            return Ok(());
        };
        tree.guarded[row.arm] = true;
        let Some(condition) = self.expr(guard)? else {
            // The guard diverged: nothing below it runs on this path.
            return Ok(());
        };
        let next = self.out.block(guard.span, []);
        self.finish(
            guard.span,
            Exit::Branch {
                condition,
                then_: edge(body, args),
                else_: edge(next, vec![]),
            },
        );
        // A guard belongs to the arm, not each way it can match.
        rows.retain(|r| r.arm != row.arm);
        self.node(tree, next, columns, rows)
    }

    /// Take a struct or tuple apart: its tested fields replace the column.
    fn split_record(
        &mut self,
        tree: &mut Tree<'a>,
        block: BlockId,
        mut columns: Vec<Column>,
        rows: Vec<Row<'a>>,
        j: usize,
    ) -> Result<()> {
        let (value, ty, _) = columns.remove(j);
        let IrTy::Adt(id, args) = &ty else {
            unreachable!("typed record pattern")
        };
        let Shape::Record(fields) = &self.adts[id.0].shape else {
            unreachable!("typed record pattern")
        };
        let field_patterns = |p: Option<&'a hir::Pattern>| match p.map(|p| &p.kind) {
            Some(K::Record(fs)) => fs.as_slice(),
            _ => &[],
        };
        // Only fields that some row tests or binds are read.
        let mut used: Vec<(FieldId, Span)> = vec![];
        for row in &rows {
            for (f, p) in field_patterns(row.patterns[j]) {
                if !matches!(p.kind, K::Wildcard) && !used.iter().any(|(u, _)| u == f) {
                    used.push((*f, p.span));
                }
            }
        }
        used.sort_by_key(|(f, _)| *f);
        let mut parts = Vec::with_capacity(used.len());
        for &(f, at) in &used {
            let t = super::verify::subst(&fields[f.0].ty, args);
            let part = self.out.emit(block, at, t.clone(), Op::Field(value, f));
            parts.push((part, t, at));
        }
        let rows = rows
            .into_iter()
            .map(|mut row| {
                let p = row.patterns.remove(j);
                let listed = field_patterns(p);
                let subs = used
                    .iter()
                    .map(|(f, _)| listed.iter().find(|(g, _)| g == f).map(|(_, sub)| sub));
                row.patterns.splice(j..j, subs);
                row
            })
            .collect();
        columns.splice(j..j, parts);
        self.node(tree, block, columns, rows)
    }

    /// Switch on an enum: each case block takes the variant's payload as
    /// its parameters; variants no row names share the default.
    fn split_enum(
        &mut self,
        tree: &mut Tree<'a>,
        mut columns: Vec<Column>,
        rows: Vec<Row<'a>>,
        j: usize,
    ) -> Result<()> {
        let (value, ty, span) = columns.remove(j);
        let IrTy::Adt(id, args) = &ty else {
            unreachable!("typed variant pattern")
        };
        let Shape::Enum(variants) = &self.adts[id.0].shape else {
            unreachable!("typed variant pattern")
        };
        let variant_of = |p: Option<&'a hir::Pattern>| match p.map(|p| &p.kind) {
            Some(K::Variant(v, subs)) => Some((*v, subs.as_slice())),
            _ => None,
        };
        let mut named = vec![false; variants.len()];
        for row in &rows {
            if let Some((v, _)) = variant_of(row.patterns[j]) {
                named[v.0] = true;
            }
        }
        let switch = self.current.expect("open block");
        let at = rows[0].patterns[j].map_or(span, |p| p.span);
        let mut pending = vec![];
        let mut cases = vec![];
        for (k, (_, fields)) in variants.iter().enumerate() {
            if !named[k] {
                continue;
            }
            let variant = VariantId(k);
            let payload: Vec<IrTy> = fields
                .iter()
                .map(|f| super::verify::subst(&f.ty, args))
                .collect();
            // Parameters take the span of the first sub-pattern naming them.
            let first = rows
                .iter()
                .find_map(|r| variant_of(r.patterns[j]).filter(|(v, _)| *v == variant))
                .map(|(_, subs)| subs)
                .unwrap_or(&[]);
            let params: Vec<(Span, IrTy)> = payload
                .iter()
                .enumerate()
                .map(|(i, t)| (first.get(i).map_or(at, |p| p.span), t.clone()))
                .collect();
            let target = self.out.block(at, params.iter().cloned());
            let mut case_columns = columns.clone();
            let inserted: Vec<Column> = params
                .iter()
                .enumerate()
                .map(|(i, (s, t))| (self.out.param(target, i), t.clone(), *s))
                .collect();
            case_columns.splice(j..j, inserted);
            let case_rows: Vec<Row<'a>> = rows
                .iter()
                .filter_map(|row| {
                    let subs: Vec<Option<&'a hir::Pattern>> = match variant_of(row.patterns[j]) {
                        Some((v, subs)) if v == variant => subs.iter().map(Some).collect(),
                        Some(_) => return None,
                        None => vec![None; payload.len()],
                    };
                    let mut row = row.clone();
                    row.patterns.splice(j..=j, subs);
                    Some(row)
                })
                .collect();
            cases.push(SwitchCase {
                variant,
                edge: edge(target, vec![]),
            });
            pending.push((target, case_columns, case_rows));
        }
        let default = if named.iter().all(|n| *n) {
            None
        } else {
            let target = self.out.block(at, []);
            let default_rows: Vec<Row<'a>> = rows
                .iter()
                .filter(|row| row.patterns[j].is_none())
                .map(|row| {
                    let mut row = row.clone();
                    row.patterns.remove(j);
                    row
                })
                .collect();
            pending.push((target, columns.clone(), default_rows));
            Some(edge(target, vec![]))
        };
        self.current = Some(switch);
        self.finish(
            at,
            Exit::Switch {
                value,
                cases,
                default,
            },
        );
        for (target, columns, rows) in pending {
            self.node(tree, target, columns, rows)?;
        }
        Ok(())
    }

    /// Branch on a Bool: `true` rows, then `false` rows, wildcards in both.
    fn split_bool(
        &mut self,
        tree: &mut Tree<'a>,
        mut columns: Vec<Column>,
        rows: Vec<Row<'a>>,
        j: usize,
    ) -> Result<()> {
        let (value, _, span) = columns.remove(j);
        let at = rows[0].patterns[j].map_or(span, |p| p.span);
        let side = |want: bool| -> Vec<Row<'a>> {
            rows.iter()
                .filter(|row| match row.patterns[j].map(|p| &p.kind) {
                    Some(K::Literal(Literal::Bool(b))) => *b == want,
                    _ => true,
                })
                .map(|row| {
                    let mut row = row.clone();
                    row.patterns.remove(j);
                    row
                })
                .collect()
        };
        let (yes_rows, no_rows) = (side(true), side(false));
        let yes = self.out.block(at, []);
        let no = self.out.block(at, []);
        self.finish(
            at,
            Exit::Branch {
                condition: value,
                then_: edge(yes, vec![]),
                else_: edge(no, vec![]),
            },
        );
        self.node(tree, yes, columns.clone(), yes_rows)?;
        self.node(tree, no, columns, no_rows)
    }

    /// Compare a scalar with the first row's literal: rows with that literal
    /// (and wildcards) on equality, every other row otherwise.
    fn split_literal(
        &mut self,
        tree: &mut Tree<'a>,
        columns: Vec<Column>,
        rows: Vec<Row<'a>>,
        j: usize,
        head: &hir::Pattern,
    ) -> Result<()> {
        let block = self.current.expect("open block");
        let (value, ref ty, _) = columns[j];
        let at = head.span;
        let test = match &head.kind {
            K::Literal(n) => {
                let literal = self.out.emit(block, at, ty.clone(), Op::Literal(*n));
                Op::Compare(Compare::Eq, value, literal)
            }
            K::Text(text) => {
                let literal = self.out.emit(block, at, ty.clone(), Op::Text(text.clone()));
                Op::Intrinsic(super::intrinsic::Intrinsic::ValueEq, vec![value, literal])
            }
            _ => unreachable!("literal column"),
        };
        let equal = self.out.emit(block, at, IrTy::Bool, test);
        let is_n = |row: &Row<'a>| match (&head.kind, row.patterns[j].map(|p| &p.kind)) {
            // Core compares the two signs of zero as equal.
            (K::Literal(Literal::F64(n)), Some(K::Literal(Literal::F64(m))))
                if f64::from_bits(*m) == 0.0 =>
            {
                f64::from_bits(*n) == 0.0
            }
            (K::Literal(n), Some(K::Literal(m))) => m == n,
            (K::Text(n), Some(K::Text(m))) => m == n,
            _ => false,
        };
        let yes_rows: Vec<Row<'a>> = rows
            .iter()
            .filter(|row| row.patterns[j].is_none() || is_n(row))
            .map(|row| {
                let mut row = row.clone();
                row.patterns.remove(j);
                row
            })
            .collect();
        let no_rows: Vec<Row<'a>> = rows.into_iter().filter(|row| !is_n(row)).collect();
        let yes = self.out.block(at, []);
        let no = self.out.block(at, []);
        self.finish(
            at,
            Exit::Branch {
                condition: equal,
                then_: edge(yes, vec![]),
                else_: edge(no, vec![]),
            },
        );
        let mut yes_columns = columns.clone();
        yes_columns.remove(j);
        self.node(tree, yes, yes_columns, yes_rows)?;
        self.node(tree, no, columns, no_rows)
    }
}
