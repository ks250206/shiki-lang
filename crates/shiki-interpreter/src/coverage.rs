//! Pattern-matrix usefulness. A row is useful if it matches a value that none
//! of the previous unguarded rows match. A final wildcard checks exhaustiveness.
//! An or-pattern in the first column expands into one row per alternative.
//!
//! Patterns are first normalized into constructors with their sub-patterns
//! (ADR 0118): a struct pattern lists every field in declaration order, a
//! binding and `name @ p` are wildcards around `p`, and a slice pattern is a
//! constructor of its length. Literals and ranges of Int and Char are opaque
//! constructors that never form a complete set, so only a wildcard makes
//! them exhaustive. Slices split their lengths as in Rust: every length
//! below `L` and one constructor for all lengths from `L` on.
use crate::types::{Globals, tag};
use shiki_syntax::*;
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq)]
enum Ctor {
    /// An enum variant, `Some`/`None`/`Ok`/`Err` or the tuple constructor.
    Variant(String),
    /// The only constructor of a struct.
    Record,
    Bool(bool),
    Unit,
    /// A literal or range of an infinite type, compared by its text.
    Opaque(String),
    /// A slice of exactly this length.
    Slice(usize),
    /// A slice pattern with a rest: the counts before and after it.
    SliceRest(usize, usize),
    /// Every length from this one on (only produced by splitting).
    SliceFrom(usize),
}

#[derive(Clone, Debug)]
struct Pat {
    span: Span,
    kind: Kind,
}

#[derive(Clone, Debug)]
enum Kind {
    Wild,
    Ctor(Ctor, Vec<Pat>),
    Or(Vec<Pat>),
}

type Row = Vec<Pat>;

fn wild(span: Span) -> Pat {
    Pat {
        span,
        kind: Kind::Wild,
    }
}

fn normalize(globals: &Globals, p: &Pattern) -> Pat {
    let all = |ps: &[Pattern]| ps.iter().map(|q| normalize(globals, q)).collect::<Vec<_>>();
    let kind = match &p.kind {
        PatKind::Wild | PatKind::Bind(_) => Kind::Wild,
        PatKind::At(_, inner) => return normalize(globals, inner),
        PatKind::Lit(Literal::Bool(b)) => Kind::Ctor(Ctor::Bool(*b), vec![]),
        PatKind::Lit(Literal::Unit) => Kind::Ctor(Ctor::Unit, vec![]),
        PatKind::Lit(l) => Kind::Ctor(Ctor::Opaque(format!("{l:?}")), vec![]),
        PatKind::Range(..) => match p.kind.range() {
            Some((lo, hi, inclusive)) => {
                Kind::Ctor(Ctor::Opaque(format!("{lo:?}..{inclusive}{hi:?}")), vec![])
            }
            None => Kind::Ctor(Ctor::Opaque(format!("{:?}", p.span)), vec![]),
        },
        PatKind::Variant(n, args) => Kind::Ctor(Ctor::Variant(tag(&n.text).into()), all(args)),
        PatKind::Or(alternatives) => Kind::Or(all(alternatives)),
        PatKind::Struct(n, fields, _) => {
            let order = globals
                .record_order
                .get(&n.text)
                .cloned()
                .unwrap_or_default();
            let parts = order
                .iter()
                .map(|f| {
                    fields
                        .iter()
                        .find(|(name, _)| name.text == *f)
                        .map_or_else(|| wild(p.span), |(_, q)| normalize(globals, q))
                })
                .collect();
            Kind::Ctor(Ctor::Record, parts)
        }
        PatKind::Slice(prefix, rest, suffix) => {
            let parts = all(prefix).into_iter().chain(all(suffix)).collect();
            match rest {
                None => Kind::Ctor(Ctor::Slice(prefix.len()), parts),
                Some(_) => Kind::Ctor(Ctor::SliceRest(prefix.len(), suffix.len()), parts),
            }
        }
    };
    Pat { span: p.span, kind }
}

fn is_slice(c: &Ctor) -> bool {
    matches!(c, Ctor::Slice(_) | Ctor::SliceRest(..) | Ctor::SliceFrom(_))
}

/// The sub-patterns of `row[0]` when the value has constructor `head` with
/// `arity` parts, or `None` if `row[0]` cannot match it.
fn specialize(row: &Row, head: &Ctor, arity: usize) -> Option<Row> {
    let first = &row[0];
    let mut result = match &first.kind {
        Kind::Wild => vec![wild(first.span); arity],
        Kind::Ctor(c, args) => match (c, head) {
            (Ctor::SliceRest(a, b), Ctor::Slice(_) | Ctor::SliceFrom(_)) if a + b <= arity => {
                let mut parts = args[..*a].to_vec();
                parts.extend(std::iter::repeat_n(wild(first.span), arity - a - b));
                parts.extend_from_slice(&args[*a..]);
                parts
            }
            _ if c == head => args.clone(),
            _ => return None,
        },
        Kind::Or(_) => unreachable!("expanded or-pattern"),
    };
    result.extend_from_slice(&row[1..]);
    Some(result)
}

/// Whether the constructors present in a column cover every value of
/// their type (never for slices, which are split separately).
fn complete(globals: &Globals, heads: &[&Ctor]) -> bool {
    let Some(first) = heads.first() else {
        return false;
    };
    match first {
        Ctor::Bool(_) => heads.len() == 2,
        Ctor::Unit | Ctor::Record => true,
        Ctor::Variant(t) => heads.len() == globals.variant_count(t),
        _ => false,
    }
}

/// The split constructors of a column of slice patterns: every length below
/// `L` and all lengths from `L`, where `L` exceeds every exact length and
/// covers the elements fixed before and after any rest. With no rest in the
/// column the lengths above the longest exact one stay uncovered.
fn split_slices<'a>(heads: impl Iterator<Item = &'a Ctor>) -> (Vec<(Ctor, usize)>, bool) {
    let (mut exact, mut before, mut after, mut rest) = (0, 0, 0, false);
    for c in heads {
        match c {
            Ctor::Slice(n) => exact = exact.max(n + 1),
            Ctor::SliceRest(a, b) => {
                rest = true;
                before = before.max(*a);
                after = after.max(*b);
            }
            _ => {}
        }
    }
    let from = exact.max(before + after);
    let mut ctors: Vec<_> = (0..from).map(|n| (Ctor::Slice(n), n)).collect();
    ctors.push((Ctor::SliceFrom(from), from));
    (ctors, rest)
}

/// Whether a pattern constructor matches some value of a split constructor.
fn covers(pattern: &Ctor, split: &Ctor) -> bool {
    match (pattern, split) {
        (Ctor::Slice(n), Ctor::Slice(m)) => n == m,
        (Ctor::SliceRest(a, b), Ctor::Slice(m) | Ctor::SliceFrom(m)) => a + b <= *m,
        _ => false,
    }
}

// Rows whose first cell is `p | q` become one row per alternative.
fn expand(matrix: &[Row], budget: &mut usize) -> Option<Vec<Row>> {
    let mut rows = Vec::with_capacity(matrix.len());
    for row in matrix {
        match &row[0].kind {
            Kind::Or(alternatives) => {
                for alt in alternatives {
                    *budget = budget.checked_sub(1)?;
                    let mut expanded = vec![alt.clone()];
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
    if let Some(Kind::Or(alternatives)) = query.first().map(|p| &p.kind) {
        for alt in alternatives {
            let mut row = vec![alt.clone()];
            row.extend_from_slice(&query[1..]);
            if useful(globals, matrix, row, budget, depth + 1)? {
                return Some(true);
            }
        }
        return Some(false);
    }
    if matrix
        .iter()
        .any(|r| matches!(r.first().map(|p| &p.kind), Some(Kind::Or(_))))
    {
        let rows = expand(matrix, budget)?;
        return useful(globals, &rows, query, budget, depth + 1);
    }
    if matrix.is_empty() {
        return Some(true);
    }
    if query.is_empty()
        || matrix
            .iter()
            .any(|r| r.iter().all(|p| matches!(p.kind, Kind::Wild)))
    {
        return Some(false);
    }
    let column: Vec<&Ctor> = matrix
        .iter()
        .filter_map(|r| match &r[0].kind {
            Kind::Ctor(c, _) => Some(c),
            _ => None,
        })
        .collect();
    let mut heads: Vec<(Ctor, usize)> = vec![];
    match &query[0].kind {
        Kind::Ctor(c, args) if is_slice(c) => {
            let (splits, _) = split_slices(column.iter().copied().chain([c]));
            heads.extend(splits.into_iter().filter(|(s, _)| covers(c, s)));
        }
        Kind::Ctor(c, args) => heads.push((c.clone(), args.len())),
        _ => {
            // With a missing constructor, only wildcard rows can cover its
            // values. The same rows also cover their tails for all others.
            let missing = if column.first().is_some_and(|c| is_slice(c)) {
                let (splits, rest) = split_slices(column.iter().copied());
                let all = rest
                    && splits
                        .iter()
                        .all(|(s, _)| column.iter().any(|c| covers(c, s)));
                heads = splits;
                !all
            } else {
                let mut seen = HashSet::new();
                for r in matrix {
                    if let Kind::Ctor(c, args) = &r[0].kind {
                        let key = format!("{c:?}");
                        if seen.insert(key) {
                            heads.push((c.clone(), args.len()));
                        }
                    }
                }
                !complete(globals, &heads.iter().map(|(c, _)| c).collect::<Vec<_>>())
            };
            if missing {
                let defaults: Vec<_> = matrix
                    .iter()
                    .filter(|r| matches!(r[0].kind, Kind::Wild))
                    .map(|r| r[1..].to_vec())
                    .collect();
                return useful(globals, &defaults, query[1..].to_vec(), budget, depth + 1);
            }
        }
    }
    for (head, arity) in heads {
        let rows: Vec<_> = matrix
            .iter()
            .filter_map(|r| specialize(r, &head, arity))
            .collect();
        if useful(
            globals,
            &rows,
            specialize(&query, &head, arity)?,
            budget,
            depth + 1,
        )? {
            return Some(true);
        }
    }
    Some(false)
}

/// `message` explains the failure where the pattern is used.
pub fn irrefutable(globals: &Globals, pattern: &Pattern, message: &str) -> Fallible<()> {
    if matches!(pattern.kind, PatKind::Wild | PatKind::Bind(_)) {
        return Ok(());
    }
    let mut budget = 100_000;
    let row = vec![normalize(globals, pattern)];
    match useful(globals, &[row], vec![wild(pattern.span)], &mut budget, 0) {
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
        _ => false,
    }
}

/// Every alternative of every or-pattern in an arm, at any depth, must
/// match a value that the earlier arms and alternatives do not
/// (`Some(1 | 1)`, or `Some(1)` before `Some(1 | 2)`). `None` is the limit.
fn dead_alternatives(
    globals: &Globals,
    rows: &[Row],
    pattern: &Pat,
    plug: &dyn Fn(Pat) -> Pat,
    budget: &mut usize,
) -> Option<Fallible<()>> {
    match &pattern.kind {
        Kind::Or(alternatives) => {
            let mut earlier: Vec<Pat> = vec![];
            for alt in alternatives {
                let whole = plug(alt.clone());
                let mut matrix = rows.to_vec();
                matrix.extend(earlier.iter().map(|p| vec![p.clone()]));
                if !useful(globals, &matrix, vec![whole.clone()], budget, 0)? {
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
        Kind::Ctor(c, args) => {
            for (i, arg) in args.iter().enumerate() {
                let child_plug = |replacement: Pat| {
                    let mut next = args.clone();
                    next[i] = replacement;
                    plug(Pat {
                        span: pattern.span,
                        kind: Kind::Ctor(c.clone(), next),
                    })
                };
                if let Err(d) = dead_alternatives(globals, rows, arg, &child_plug, budget)? {
                    return Some(Err(d));
                }
            }
            Some(Ok(()))
        }
        Kind::Wild => Some(Ok(())),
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
                PatKind::Variant(n, _) => seen_variants.contains(tag(&n.text)),
                _ => unreachable!("flat pattern"),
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
                PatKind::Variant(n, _) => {
                    let t = tag(&n.text);
                    seen_variants.insert(t);
                    if seen_variants.len() == globals.variant_count(t) {
                        covered_all = true;
                    }
                }
                _ => unreachable!("flat pattern"),
            }
        }
    }
    if !covered_all {
        return Err(Diagnostic::new(
            "SHK-M001",
            span,
            "non-exhaustive match; add a missing case or an unguarded wildcard",
        ));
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
        let pattern = normalize(globals, &arm.pattern);
        let row = vec![pattern.clone()];
        if !arm.implicit {
            if !useful(globals, &rows, row.clone(), &mut budget, 0).ok_or_else(limit)? {
                return Err(unreachable_arm(arm));
            }
            dead_alternatives(globals, &rows, &pattern, &|p| p, &mut budget)
                .ok_or_else(limit)??;
        }
        if arm.guard.is_none() {
            rows.push(row);
        }
    }
    if useful(globals, &rows, vec![wild(span)], &mut budget, 0).ok_or_else(limit)? {
        return Err(Diagnostic::new(
            "SHK-M001",
            span,
            "non-exhaustive match; add a missing case or an unguarded wildcard",
        ));
    }
    Ok(())
}
