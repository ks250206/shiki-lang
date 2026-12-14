//! Pattern-matrix usefulness. A row is useful if it matches a value that none
//! of the previous unguarded rows match. A final wildcard checks exhaustiveness.
//! An or-pattern in the first column expands into one row per alternative.
use crate::types::{Globals, tag};
use shiki_syntax::*;
use std::collections::HashSet;

type Cell<'a> = Option<&'a Pattern>;
type Row<'a> = Vec<Cell<'a>>;

fn cell(p: &Pattern) -> Cell<'_> {
    (!matches!(p.kind, PatKind::Wild | PatKind::Bind(_))).then_some(p)
}

fn same(a: &Pattern, b: &Pattern) -> bool {
    match (&a.kind, &b.kind) {
        (PatKind::Lit(x), PatKind::Lit(y)) => x == y,
        (PatKind::Variant(x, _), PatKind::Variant(y, _)) => tag(&x.text) == tag(&y.text),
        _ => false,
    }
}

fn fields(p: &Pattern) -> &[Pattern] {
    if let PatKind::Variant(_, args) = &p.kind {
        args
    } else {
        &[]
    }
}

// Replace a matching head by its payload patterns. A wildcard covers every payload.
fn specialize<'a>(row: &Row<'a>, head: &Pattern) -> Option<Row<'a>> {
    let mut result = match row[0] {
        Some(p) if same(p, head) => fields(p).iter().map(cell).collect(),
        Some(_) => return None,
        None => vec![None; fields(head).len()],
    };
    result.extend_from_slice(&row[1..]);
    Some(result)
}

fn complete(globals: &Globals, heads: &[&Pattern]) -> bool {
    let Some(first) = heads.first() else {
        return false;
    };
    match &first.kind {
        PatKind::Lit(Literal::Bool(_)) => heads.len() == 2,
        PatKind::Lit(Literal::Unit) => true,
        PatKind::Variant(n, _) => heads.len() == globals.variant_count(tag(&n.text)),
        _ => false,
    }
}

// Rows whose first cell is `p | q` become one row per alternative.
fn expand<'a>(matrix: &[Row<'a>], budget: &mut usize) -> Option<Vec<Row<'a>>> {
    let mut rows = Vec::with_capacity(matrix.len());
    for row in matrix {
        match row.first() {
            Some(Some(Pattern {
                kind: PatKind::Or(alternatives),
                ..
            })) => {
                for alt in alternatives {
                    *budget = budget.checked_sub(1)?;
                    let mut expanded = vec![cell(alt)];
                    expanded.extend_from_slice(&row[1..]);
                    rows.push(expanded);
                }
            }
            _ => rows.push(row.clone()),
        }
    }
    Some(rows)
}

fn useful(
    globals: &Globals,
    matrix: &[Row],
    query: Row,
    budget: &mut usize,
    depth: usize,
) -> Option<bool> {
    *budget = budget.checked_sub(1)?;
    if depth > 256 {
        return None;
    }
    if let Some(Some(Pattern {
        kind: PatKind::Or(alternatives),
        ..
    })) = query.first()
    {
        for alt in alternatives {
            let mut row = vec![cell(alt)];
            row.extend_from_slice(&query[1..]);
            if useful(globals, matrix, row, budget, depth + 1)? {
                return Some(true);
            }
        }
        return Some(false);
    }
    if matrix
        .iter()
        .any(|r| matches!(r.first(), Some(Some(p)) if matches!(p.kind, PatKind::Or(_))))
    {
        let rows = expand(matrix, budget)?;
        return useful(globals, &rows, query, budget, depth + 1);
    }
    if matrix.is_empty() {
        return Some(true);
    }
    if query.is_empty() || matrix.iter().any(|r| r.iter().all(Option::is_none)) {
        return Some(false);
    }
    let mut heads = vec![];
    if let Some(p) = query[0] {
        heads.push(p);
    } else {
        // With a missing constructor, only wildcard rows can cover its values.
        // The same rows also cover their tails for all other constructors.
        let mut seen = HashSet::new();
        for p in matrix.iter().filter_map(|r| r[0]) {
            let key = match &p.kind {
                PatKind::Variant(n, _) => tag(&n.text),
                PatKind::Lit(Literal::Bool(true)) => "true",
                PatKind::Lit(Literal::Bool(false)) => "false",
                _ => "",
            };
            if seen.insert(key) {
                heads.push(p);
            }
        }
        if !complete(globals, &heads) {
            let defaults: Vec<_> = matrix
                .iter()
                .filter(|r| r[0].is_none())
                .map(|r| r[1..].to_vec())
                .collect();
            return useful(globals, &defaults, query[1..].to_vec(), budget, depth + 1);
        }
    }
    for head in heads {
        let rows: Vec<_> = matrix.iter().filter_map(|r| specialize(r, head)).collect();
        if useful(globals, &rows, specialize(&query, head)?, budget, depth + 1)? {
            return Some(true);
        }
    }
    Some(false)
}

/// A value that no row matches, as patterns for the `n` columns, when the
/// rows are not exhaustive (`Ok(None)` when they are; `Err` at the limit).
/// Values outside the listed constructors, such as integers, show as `_`.
fn missing(
    globals: &Globals,
    matrix: &[Row],
    n: usize,
    budget: &mut usize,
    depth: usize,
) -> Result<Option<Vec<String>>, ()> {
    *budget = budget.checked_sub(1).ok_or(())?;
    if depth > 256 {
        return Err(());
    }
    if matrix.is_empty() {
        return Ok(Some(vec!["_".into(); n]));
    }
    if n == 0 {
        return Ok(None);
    }
    if matrix
        .iter()
        .any(|r| matches!(r[0], Some(p) if matches!(p.kind, PatKind::Or(_))))
    {
        let rows = expand(matrix, budget).ok_or(())?;
        return missing(globals, &rows, n, budget, depth + 1);
    }
    let mut heads: Vec<&Pattern> = vec![];
    let mut seen = HashSet::new();
    for p in matrix.iter().filter_map(|r| r[0]) {
        let key = match &p.kind {
            PatKind::Variant(n, _) => tag(&n.text).to_owned(),
            PatKind::Lit(l) => format!("{l:?}"),
            _ => String::new(),
        };
        if seen.insert(key) {
            heads.push(p);
        }
    }
    if complete(globals, &heads) {
        for head in heads {
            let rows: Vec<_> = matrix.iter().filter_map(|r| specialize(r, head)).collect();
            let arity = fields(head).len();
            if let Some(mut w) = missing(globals, &rows, arity + n - 1, budget, depth + 1)? {
                let rest = w.split_off(arity);
                let mut out = vec![constructor(head, &w)];
                out.extend(rest);
                return Ok(Some(out));
            }
        }
        return Ok(None);
    }
    let defaults: Vec<_> = matrix
        .iter()
        .filter(|r| r[0].is_none())
        .map(|r| r[1..].to_vec())
        .collect();
    let Some(rest) = missing(globals, &defaults, n - 1, budget, depth + 1)? else {
        return Ok(None);
    };
    let mut out = vec![absent(globals, &heads)];
    out.extend(rest);
    Ok(Some(out))
}

/// `head` applied to the witnesses of its payload.
fn constructor(head: &Pattern, args: &[String]) -> String {
    match &head.kind {
        PatKind::Variant(n, _) if n.text == TUPLE => format!("({})", args.join(", ")),
        PatKind::Variant(n, _) if args.is_empty() => tag(&n.text).to_owned(),
        PatKind::Variant(n, _) => format!("{}({})", tag(&n.text), args.join(", ")),
        PatKind::Lit(Literal::Bool(b)) => b.to_string(),
        _ => "_".into(),
    }
}

/// A constructor of the column's type that no head names, or `_`.
fn absent(globals: &Globals, heads: &[&Pattern]) -> String {
    let named: HashSet<&str> = heads
        .iter()
        .filter_map(|p| match &p.kind {
            PatKind::Variant(n, _) => Some(tag(&n.text)),
            _ => None,
        })
        .collect();
    let Some(first) = heads.first() else {
        return "_".into();
    };
    match &first.kind {
        PatKind::Lit(Literal::Bool(b)) => (!b).to_string(),
        PatKind::Variant(n, _) => {
            let all: Vec<(String, usize)> = match tag(&n.text) {
                "Some" | "None" => vec![("Some".into(), 1), ("None".into(), 0)],
                "Ok" | "Err" => vec![("Ok".into(), 1), ("Err".into(), 1)],
                t => globals.variant_shapes(t),
            };
            all.into_iter()
                .find(|(v, _)| !named.contains(tag(v)))
                .map_or_else(
                    || "_".into(),
                    |(v, arity)| {
                        let name = tag(&v).rsplit("::").next().unwrap_or(&v).to_owned();
                        if arity == 0 {
                            name
                        } else {
                            format!("{name}({})", vec!["_"; arity].join(", "))
                        }
                    },
                )
        }
        _ => "_".into(),
    }
}

fn non_exhaustive(globals: &Globals, rows: &[Row], span: Span) -> Diagnostic {
    let mut budget = 100_000;
    let message = match missing(globals, rows, 1, &mut budget, 0) {
        Ok(Some(w)) if w[0] != "_" => format!(
            "non-exhaustive match: missing `{}`; add the case or an unguarded wildcard",
            w[0]
        ),
        _ => "non-exhaustive match; add a missing case or an unguarded wildcard".into(),
    };
    Diagnostic::new("SHK-M001", span, message)
}

/// `message` explains the failure where the pattern is used.
pub fn irrefutable(globals: &Globals, pattern: &Pattern, message: &str) -> Fallible<()> {
    if matches!(pattern.kind, PatKind::Wild | PatKind::Bind(_)) {
        return Ok(());
    }
    let mut budget = 100_000;
    match useful(globals, &[vec![cell(pattern)]], vec![None], &mut budget, 0) {
        Some(false) => Ok(()),
        Some(true) => Err(Diagnostic::new("SHK-M001", pattern.span, message)),
        None => Err(Diagnostic::new(
            "SHK-M003",
            pattern.span,
            "pattern coverage analysis limit exceeded",
        )),
    }
}

fn is_flat_pattern(p: &Pattern) -> bool {
    match &p.kind {
        PatKind::Wild | PatKind::Bind(_) => true,
        PatKind::Lit(
            Literal::Unit
            | Literal::Bool(_)
            | Literal::Int(_)
            | Literal::Char(_)
            | Literal::String(_),
        ) => true,
        PatKind::Lit(_) => false,
        PatKind::Variant(_, args) => args
            .iter()
            .all(|a| matches!(a.kind, PatKind::Wild | PatKind::Bind(_))),
        PatKind::Or(_) => false,
    }
}

/// Every alternative of every or-pattern in an arm, at any depth, must
/// match a value that the earlier arms and alternatives do not
/// (`Some(1 | 1)`, or `Some(1)` before `Some(1 | 2)`). `None` is the limit.
fn dead_alternatives(
    globals: &Globals,
    rows: &[Row],
    pattern: &Pattern,
    plug: &dyn Fn(Pattern) -> Pattern,
    budget: &mut usize,
) -> Option<Fallible<()>> {
    match &pattern.kind {
        PatKind::Or(alternatives) => {
            let mut earlier: Vec<Pattern> = vec![];
            for alt in alternatives {
                let whole = plug(alt.clone());
                let mut matrix = rows.to_vec();
                matrix.extend(earlier.iter().map(|p| vec![cell(p)]));
                if !useful(globals, &matrix, vec![cell(&whole)], budget, 0)? {
                    return Some(Err(Diagnostic::new(
                        "SHK-M002",
                        alt.span,
                        "unreachable alternative: earlier patterns already match these values",
                    )));
                }
                if let Err(d) = dead_alternatives(globals, &matrix, alt, plug, budget)? {
                    return Some(Err(d));
                }
                earlier.push(whole);
            }
            Some(Ok(()))
        }
        PatKind::Variant(n, args) => {
            for (i, arg) in args.iter().enumerate() {
                let child_plug = |replacement: Pattern| {
                    let mut next = args.clone();
                    next[i] = replacement;
                    plug(Pattern {
                        span: pattern.span,
                        kind: PatKind::Variant(n.clone(), next),
                    })
                };
                if let Err(d) = dead_alternatives(globals, rows, arg, &child_plug, budget)? {
                    return Some(Err(d));
                }
            }
            Some(Ok(()))
        }
        _ => Some(Ok(())),
    }
}

/// The else block of a let-else cannot run when the pattern is irrefutable.
fn unreachable_arm(arm: &Arm) -> Diagnostic {
    if arm.let_else {
        Diagnostic::new(
            "SHK-M002",
            arm.body.span,
            "this let-else pattern always matches, so its else block can never run; remove the else block",
        )
    } else {
        Diagnostic::new("SHK-M002", arm.pattern.span, "unreachable match arm")
    }
}

fn check_flat(globals: &Globals, arms: &[Arm], span: Span) -> Fallible<()> {
    let mut covered_all = false;
    let mut seen_bools = 0u8;
    let mut seen_ints: HashSet<i64> = HashSet::new();
    let mut seen_chars: HashSet<char> = HashSet::new();
    let mut seen_strs: HashSet<&str> = HashSet::new();
    let mut seen_variants: HashSet<&str> = HashSet::new();
    for arm in arms {
        let redundant = if covered_all {
            true
        } else {
            match &arm.pattern.kind {
                PatKind::Wild | PatKind::Bind(_) | PatKind::Lit(Literal::Unit) => false,
                PatKind::Lit(Literal::Bool(b)) => (seen_bools & (1 << (*b as u8))) != 0,
                PatKind::Lit(Literal::Int(n)) => seen_ints.contains(n),
                PatKind::Lit(Literal::Char(c)) => seen_chars.contains(c),
                PatKind::Lit(Literal::String(s)) => seen_strs.contains(s.as_str()),
                PatKind::Lit(_) | PatKind::Or(_) => unreachable!("flat pattern"),
                PatKind::Variant(n, _) => seen_variants.contains(tag(&n.text)),
            }
        };
        if !arm.implicit && redundant {
            return Err(unreachable_arm(arm));
        }
        if arm.guard.is_none() && !covered_all {
            match &arm.pattern.kind {
                PatKind::Wild | PatKind::Bind(_) | PatKind::Lit(Literal::Unit) => {
                    covered_all = true;
                }
                PatKind::Lit(Literal::Bool(b)) => {
                    seen_bools |= 1 << (*b as u8);
                    if seen_bools == 3 {
                        covered_all = true;
                    }
                }
                PatKind::Lit(Literal::Int(n)) => {
                    seen_ints.insert(*n);
                }
                PatKind::Lit(Literal::Char(c)) => {
                    seen_chars.insert(*c);
                }
                PatKind::Lit(Literal::String(s)) => {
                    seen_strs.insert(s.as_str());
                }
                PatKind::Lit(_) | PatKind::Or(_) => unreachable!("flat pattern"),
                PatKind::Variant(n, _) => {
                    let t = tag(&n.text);
                    seen_variants.insert(t);
                    if seen_variants.len() == globals.variant_count(t) {
                        covered_all = true;
                    }
                }
            }
        }
    }
    if !covered_all {
        let rows: Vec<Row> = arms
            .iter()
            .filter(|a| a.guard.is_none())
            .map(|a| vec![cell(&a.pattern)])
            .collect();
        return Err(non_exhaustive(globals, &rows, span));
    }
    Ok(())
}

pub fn check(globals: &Globals, arms: &[Arm], span: Span) -> Fallible<()> {
    if arms.len() < 10_000 && arms.iter().all(|a| is_flat_pattern(&a.pattern)) {
        return check_flat(globals, arms, span);
    }
    let mut rows = vec![];
    let mut budget = 100_000;
    let limit = || Diagnostic::new("SHK-M003", span, "pattern coverage analysis limit exceeded");
    for arm in arms {
        let row = vec![cell(&arm.pattern)];
        if !arm.implicit {
            if !useful(globals, &rows, row.clone(), &mut budget, 0).ok_or_else(limit)? {
                return Err(unreachable_arm(arm));
            }
            dead_alternatives(globals, &rows, &arm.pattern, &|p| p, &mut budget)
                .ok_or_else(limit)??;
        }
        if arm.guard.is_none() {
            rows.push(row);
        }
    }
    if useful(globals, &rows, vec![None], &mut budget, 0).ok_or_else(limit)? {
        return Err(non_exhaustive(globals, &rows, span));
    }
    Ok(())
}
