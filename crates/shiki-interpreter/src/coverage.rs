//! Pattern-matrix usefulness. A row is useful if it matches a value that none
//! of the previous unguarded rows match. A final wildcard checks exhaustiveness.
//! An or-pattern in the first column expands into one row per alternative.
//!
//! Patterns are first normalized into constructors with their sub-patterns
//! (ADR 0118): a struct pattern lists every field in declaration order, a
//! binding and `name @ p` are wildcards around `p`, and a slice pattern is a
//! constructor of its length. Integer literals and ranges are intervals of
//! their type's values: a column of them is split at every bound, as in
//! Rust, and is complete when the intervals cover every value from MIN to
//! MAX (`0u8..=255u8`, #184). Char and String literals and Char ranges are
//! opaque constructors that never form a complete set, so only a wildcard
//! makes them exhaustive. Slices split their lengths as in Rust: every
//! length below `L` and one constructor for all lengths from `L` on.
use crate::types::{Globals, Ty, tag};
use shiki_syntax::*;
use std::collections::{HashMap, HashSet};

/// The widths the checker gave unsuffixed integer literals (#184).
pub type Widths = HashMap<Span, Option<Width>>;

/// A pattern literal as checked: an unsuffixed integer matched against a
/// fixed-width value has that width.
fn typed_literal(widths: &Widths, l: &Literal, span: Span) -> Literal {
    if let Literal::Int(n) = l
        && let Some(Some(width)) = widths.get(&span)
        && let Some(fixed) = width.from_int(*n)
    {
        return Literal::Fixed(Box::new(fixed));
    }
    l.clone()
}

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
    /// The integers `lo..=hi` of a type whose values are `min..=max`, each
    /// mapped to `u128` in order (see [`integer_key`]).
    Ints {
        lo: u128,
        hi: u128,
        min: u128,
        max: u128,
    },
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

fn normalize(globals: &Globals, widths: &Widths, p: &Pattern) -> Pat {
    normalize_with(globals, widths, p, false)
}

/// `legacy` treats integer literals and ranges as opaque constructors, as
/// the analysis did before ADR 0138, to tell which unreachable arms only
/// the interval analysis finds.
fn normalize_with(globals: &Globals, widths: &Widths, p: &Pattern, legacy: bool) -> Pat {
    let all = |ps: &[Pattern]| {
        ps.iter()
            .map(|q| normalize_with(globals, widths, q, legacy))
            .collect::<Vec<_>>()
    };
    let typed = |l: &Literal, span: Span| typed_literal(widths, l, span);
    let kind = match &p.kind {
        PatKind::Wild | PatKind::Bind(_) => Kind::Wild,
        PatKind::At(_, inner) => return normalize_with(globals, widths, inner, legacy),
        PatKind::Lit(Literal::Bool(b)) => Kind::Ctor(Ctor::Bool(*b), vec![]),
        PatKind::Lit(Literal::Unit) => Kind::Ctor(Ctor::Unit, vec![]),
        PatKind::Lit(l) if legacy => Kind::Ctor(Ctor::Opaque(format!("{l:?}")), vec![]),
        PatKind::Lit(l) => match integer_key(&typed(l, p.span)) {
            Some((n, min, max)) => Kind::Ctor(
                Ctor::Ints {
                    lo: n,
                    hi: n,
                    min,
                    max,
                },
                vec![],
            ),
            None => Kind::Ctor(Ctor::Opaque(format!("{l:?}")), vec![]),
        },
        PatKind::Range(lo, hi, inclusive)
            if !legacy
                && let (PatKind::Lit(a), PatKind::Lit(b)) = (&lo.kind, &hi.kind)
                && let Some((a, min, max)) = integer_key(&typed(a, lo.span))
                && let Some((b, ..)) = integer_key(&typed(b, hi.span)) =>
        {
            let b = if *inclusive {
                Some(b)
            } else {
                b.checked_sub(1)
            };
            match b.filter(|b| a <= *b) {
                Some(b) => Kind::Ctor(
                    Ctor::Ints {
                        lo: a,
                        hi: b,
                        min,
                        max,
                    },
                    vec![],
                ),
                // An empty range matches nothing; keep it opaque.
                None => Kind::Ctor(Ctor::Opaque(format!("{:?}", p.span)), vec![]),
            }
        }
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
                    fields.iter().find(|(name, _)| name.text == *f).map_or_else(
                        || wild(p.span),
                        |(_, q)| normalize_with(globals, widths, q, legacy),
                    )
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
        PatKind::StrPrefix(prefix, rest) => {
            if prefix.is_empty() {
                return normalize_with(globals, widths, rest, legacy);
            }
            Kind::Ctor(
                Ctor::Opaque(format!("prefix:{prefix:?}")),
                vec![normalize_with(globals, widths, rest, legacy)],
            )
        }
    };
    Pat { span: p.span, kind }
}

/// An integer literal as an order-preserving `u128` key, with the keys of
/// its type's MIN and MAX. Signed values flip the sign bit, so a key never
/// compares values of different types.
fn integer_key(l: &Literal) -> Option<(u128, u128, u128)> {
    let signed = |v: i128| (v as u128) ^ (1 << 127);
    match l {
        Literal::Int(n) => Some((
            signed(i128::from(*n)),
            signed(i128::from(i64::MIN)),
            signed(i128::from(i64::MAX)),
        )),
        Literal::Fixed(f) => {
            let width = f.width();
            let key = |f: Fixed| -> Option<u128> {
                let text = f.to_string_radix(10);
                if width == Width::U128 {
                    text.parse::<u128>().ok()
                } else {
                    text.parse::<i128>().ok().map(signed)
                }
            };
            Some((
                key(**f)?,
                key(width.limit("MIN")?)?,
                key(width.limit("MAX")?)?,
            ))
        }
        _ => None,
    }
}

/// The disjoint intervals of a column of integer constructors: the type's
/// values cut at every bound, each with its `(lo, hi)`.
fn split_ints<'a>(heads: impl Iterator<Item = &'a Ctor>) -> Vec<(Ctor, usize)> {
    let mut cuts = std::collections::BTreeSet::new();
    let mut domain = None;
    for c in heads {
        if let Ctor::Ints { lo, hi, min, max } = c {
            domain = Some((*min, *max));
            cuts.insert(*lo);
            if let Some(next) = hi.checked_add(1) {
                cuts.insert(next);
            }
        }
    }
    let Some((min, max)) = domain else {
        return vec![];
    };
    cuts.insert(min);
    let starts: Vec<u128> = cuts
        .into_iter()
        .filter(|c| (min..=max).contains(c))
        .collect();
    starts
        .iter()
        .enumerate()
        .map(|(i, &lo)| {
            let hi = starts.get(i + 1).map_or(max, |next| next - 1);
            (Ctor::Ints { lo, hi, min, max }, 0)
        })
        .collect()
}

fn is_ints(c: &Ctor) -> bool {
    matches!(c, Ctor::Ints { .. })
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
            (Ctor::Ints { lo, hi, .. }, Ctor::Ints { lo: a, hi: b, .. }) => {
                if lo <= a && b <= hi {
                    args.clone()
                } else {
                    return None;
                }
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
        (Ctor::Ints { lo, hi, .. }, Ctor::Ints { lo: a, hi: b, .. }) => lo <= a && b <= hi,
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
        Kind::Ctor(c, _) if is_ints(c) => {
            let splits = split_ints(column.iter().copied().chain([c]));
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
            } else if column.first().is_some_and(|c| is_ints(c)) {
                let splits = split_ints(column.iter().copied());
                let all = splits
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
    if matrix.iter().any(|r| matches!(r[0].kind, Kind::Or(_))) {
        let rows = expand(matrix, budget).ok_or(())?;
        return missing(globals, &rows, n, budget, depth + 1);
    }
    let mut heads: Vec<(Ctor, usize)> = vec![];
    let mut seen = HashSet::new();
    for r in matrix {
        if let Kind::Ctor(c, args) = &r[0].kind
            && seen.insert(format!("{c:?}"))
        {
            heads.push((c.clone(), args.len()));
        }
    }
    let slices = heads.first().is_some_and(|(c, _)| is_slice(c));
    let ints = heads.first().is_some_and(|(c, _)| is_ints(c)) && {
        let splits = split_ints(heads.iter().map(|(c, _)| c));
        splits
            .iter()
            .all(|(s, _)| heads.iter().any(|(c, _)| covers(c, s)))
    };
    if slices || ints || complete(globals, &heads.iter().map(|(c, _)| c).collect::<Vec<_>>()) {
        // Slices try every split length and integers every split interval;
        // a split no row covers is missing.
        let heads = if slices {
            split_slices(heads.iter().map(|(c, _)| c)).0
        } else if ints {
            split_ints(heads.iter().map(|(c, _)| c))
        } else {
            heads
        };
        for (head, arity) in heads {
            let rows: Vec<_> = matrix
                .iter()
                .filter_map(|r| specialize(r, &head, arity))
                .collect();
            if let Some(mut w) = missing(globals, &rows, arity + n - 1, budget, depth + 1)? {
                let rest = w.split_off(arity);
                let mut out = vec![constructor(&head, &w)];
                out.extend(rest);
                return Ok(Some(out));
            }
        }
        return Ok(None);
    }
    let defaults: Vec<_> = matrix
        .iter()
        .filter(|r| matches!(r[0].kind, Kind::Wild))
        .map(|r| r[1..].to_vec())
        .collect();
    let Some(rest) = missing(globals, &defaults, n - 1, budget, depth + 1)? else {
        return Ok(None);
    };
    // An integer interval no row names (#184).
    let uncovered = heads
        .first()
        .is_some_and(|(c, _)| is_ints(c))
        .then(|| {
            split_ints(heads.iter().map(|(c, _)| c))
                .into_iter()
                .find(|(s, _)| !heads.iter().any(|(c, _)| covers(c, s)))
        })
        .flatten();
    let mut out = vec![match uncovered {
        Some((split, _)) => constructor(&split, &[]),
        None => absent(globals, &heads),
    }];
    out.extend(rest);
    Ok(Some(out))
}

/// `head` applied to the witnesses of its payload.
fn constructor(head: &Ctor, args: &[String]) -> String {
    match head {
        Ctor::Variant(t) if t == TUPLE => format!("({})", args.join(", ")),
        Ctor::Variant(t) if args.is_empty() => t.clone(),
        Ctor::Variant(t) => format!("{t}({})", args.join(", ")),
        Ctor::Bool(b) => b.to_string(),
        Ctor::Unit => "()".into(),
        Ctor::Slice(_) => format!("[{}]", args.join(", ")),
        Ctor::SliceFrom(_) if args.is_empty() => "[..]".into(),
        Ctor::SliceFrom(_) => format!("[{}, ..]", args.join(", ")),
        Ctor::Ints { lo, hi, min, max } => {
            // Only `U128` has keys from zero to `u128::MAX`; the other
            // types flip the sign bit (see `integer_key`).
            let show = |k: u128| {
                if *min == 0 && *max == u128::MAX {
                    k.to_string()
                } else {
                    ((k ^ (1 << 127)) as i128).to_string()
                }
            };
            let int = *min == (i128::from(i64::MIN) as u128) ^ (1 << 127);
            if lo == hi {
                show(*lo)
            } else if int {
                // An interval of Int is too wide to read; any value fits.
                "_".into()
            } else {
                format!("{}..={}", show(*lo), show(*hi))
            }
        }
        _ => "_".into(),
    }
}

/// A constructor of the column's type that no head names, or `_`.
fn absent(globals: &Globals, heads: &[(Ctor, usize)]) -> String {
    let named: HashSet<&str> = heads
        .iter()
        .filter_map(|(c, _)| match c {
            Ctor::Variant(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    let Some((first, _)) = heads.first() else {
        return "_".into();
    };
    match first {
        Ctor::Bool(b) => (!b).to_string(),
        Ctor::Variant(t) if t != TUPLE => {
            let all: Vec<(String, usize)> = match t.as_str() {
                "Some" | "None" => vec![("Some".into(), 1), ("None".into(), 0)],
                "Ok" | "Err" => vec![("Ok".into(), 1), ("Err".into(), 1)],
                t => globals.variant_shapes(t),
            };
            all.into_iter()
                .find(|(v, _)| !named.contains(tag(v)))
                .map_or_else(
                    || "_".into(),
                    |(v, arity)| {
                        // A variant scoped to its enum (#183) shows qualified.
                        let name = tag(&v)
                            .rsplit("::")
                            .next()
                            .unwrap_or(&v)
                            .replace('@', ".");
                        // A struct-like variant (ADR 0120).
                        let record = globals.variants.get(&v).is_some_and(|(_, f)| {
                            matches!(&f[..], [Ty::Named(n, _)] if n.rsplit("::").next().unwrap().contains('@'))
                        });
                        if record {
                            format!("{name} {{ .. }}")
                        } else if arity == 0 {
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
pub fn irrefutable(
    globals: &Globals,
    widths: &Widths,
    pattern: &Pattern,
    message: &str,
) -> Fallible<()> {
    if matches!(pattern.kind, PatKind::Wild | PatKind::Bind(_)) {
        return Ok(());
    }
    let mut budget = 100_000;
    let row = vec![normalize(globals, widths, pattern)];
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

fn is_flat_pattern(widths: &Widths, p: &Pattern) -> bool {
    match &p.kind {
        PatKind::Wild | PatKind::Bind(_) => true,
        // An unsuffixed literal matched against a fixed-width value takes
        // the interval analysis, which can find every value covered.
        PatKind::Lit(l @ Literal::Int(_)) => {
            matches!(typed_literal(widths, l, p.span), Literal::Int(_))
        }
        PatKind::Lit(Literal::Unit | Literal::Bool(_) | Literal::Char(_) | Literal::String(_)) => {
            true
        }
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

fn check_flat(globals: &Globals, widths: &Widths, arms: &[Arm], span: Span) -> Fallible<()> {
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
        let rows: Vec<Row> = arms
            .iter()
            .filter(|a| a.guard.is_none())
            .map(|a| vec![normalize(globals, widths, &a.pattern)])
            .collect();
        return Err(non_exhaustive(globals, &rows, span));
    }
    Ok(())
}

/// Checks the arms of a match. An arm that only the integer interval
/// analysis of ADR 0138 finds unreachable (`_` after `0..=255` on a U8)
/// is not an error: its pattern span is added to `redundant` for the lint
/// warning SHK-W009.
pub fn check(
    globals: &Globals,
    widths: &Widths,
    arms: &[Arm],
    span: Span,
    redundant: &mut Vec<Span>,
) -> Fallible<()> {
    if arms.len() < 10_000 && arms.iter().all(|a| is_flat_pattern(widths, &a.pattern)) {
        return check_flat(globals, widths, arms, span);
    }
    let mut rows = vec![];
    let mut legacy = vec![];
    let mut budget = 100_000;
    let limit = || Diagnostic::new("SHK-M003", span, "pattern coverage analysis limit exceeded");
    for arm in arms {
        let pattern = normalize(globals, widths, &arm.pattern);
        let row = vec![pattern.clone()];
        let old = vec![normalize_with(globals, widths, &arm.pattern, true)];
        if !arm.implicit {
            if !useful(globals, &rows, row.clone(), &mut budget, 0).ok_or_else(limit)? {
                if arm.let_else
                    || !useful(globals, &legacy, old.clone(), &mut budget, 0).ok_or_else(limit)?
                {
                    return Err(unreachable_arm(arm));
                }
                redundant.push(arm.pattern.span);
                if arm.guard.is_none() {
                    rows.push(row);
                    legacy.push(old);
                }
                continue;
            }
            dead_alternatives(globals, &rows, &pattern, &|p| p, &mut budget)
                .ok_or_else(limit)??;
        }
        if arm.guard.is_none() {
            rows.push(row);
            legacy.push(old);
        }
    }
    if useful(globals, &rows, vec![wild(span)], &mut budget, 0).ok_or_else(limit)? {
        return Err(non_exhaustive(globals, &rows, span));
    }
    Ok(())
}
