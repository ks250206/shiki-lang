//! Conformance of two schemas. Functions are matched by key, and types by
//! name and definition. Both sides are WIT here, so the order of record
//! fields and of cases is part of the ABI and has to agree.
use super::{Direction, Error, FunctionRow, Kind, Problem, Schema, TypeRef};
use std::collections::HashSet;
use wit_parser::Type;

pub(super) fn show(schema: &Schema, ty: TypeRef) -> String {
    let id = match ty {
        TypeRef::Primitive(Type::ErrorContext) => return "error-context".into(),
        TypeRef::Primitive(ty) => return format!("{ty:?}").to_ascii_lowercase(),
        TypeRef::Id(id) => id,
    };
    let row = &schema.types[id];
    if let Some(name) = &row.name {
        return name.name.clone();
    }
    let arm = |ty: &Option<TypeRef>| ty.map_or("_".into(), |ty| show(schema, ty));
    match &row.kind {
        Kind::List(t) => format!("list<{}>", show(schema, *t)),
        Kind::Option { some, .. } => format!("option<{}>", show(schema, *some)),
        Kind::Tuple(items) => format!(
            "tuple<{}>",
            items
                .iter()
                .map(|(_, t)| show(schema, *t))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Kind::Result {
            ok: None,
            err: None,
            ..
        } => "result".into(),
        Kind::Result { ok, err: None, .. } => format!("result<{}>", arm(ok)),
        Kind::Result { ok, err, .. } => format!("result<{}, {}>", arm(ok), arm(err)),
        Kind::Own(t) => format!("own<{}>", show(schema, *t)),
        Kind::Borrow(t) => format!("borrow<{}>", show(schema, *t)),
        Kind::Record(_) => "record".into(),
        Kind::Variant { .. } => "variant".into(),
        Kind::Enum { .. } => "enum".into(),
        Kind::Flags(_) => "flags".into(),
        Kind::Resource => "resource".into(),
        Kind::Unsupported(message) => message.clone(),
    }
}

fn labels(names: &[String]) -> Vec<(&str, Option<TypeRef>)> {
    names.iter().map(|s| (s.as_str(), None)).collect()
}

struct Comparison<'a> {
    expected: &'a Schema,
    actual: &'a Schema,
    /// Pairs already compared. Their difference is reported once.
    seen: HashSet<(usize, usize)>,
}

impl Comparison<'_> {
    fn optional(&mut self, x: Option<TypeRef>, y: Option<TypeRef>) -> Option<String> {
        match (x, y) {
            (None, None) => None,
            (Some(x), Some(y)) => self.types(x, y),
            (x, y) => Some(format!(
                "expected {}, found {}",
                x.map_or("no value".into(), |t| show(self.expected, t)),
                y.map_or("no value".into(), |t| show(self.actual, t))
            )),
        }
    }

    /// Names in order, then the type of each.
    fn members<'a>(
        &mut self,
        owner: &str,
        what: &str,
        x: Vec<(&'a str, Option<TypeRef>)>,
        y: Vec<(&'a str, Option<TypeRef>)>,
    ) -> Option<String> {
        let names = |list: &[(&str, _)]| {
            list.iter()
                .map(|(n, _)| (*n).to_owned())
                .collect::<Vec<_>>()
        };
        if names(&x) != names(&y) {
            return Some(format!(
                "{owner} has the {what}s {}, found {}",
                names(&x).join(", "),
                names(&y).join(", ")
            ));
        }
        x.into_iter().zip(y).find_map(|((name, x), (_, y))| {
            self.optional(x, y)
                .map(|d| format!("{owner}, {what} '{name}': {d}"))
        })
    }

    fn types(&mut self, x: TypeRef, y: TypeRef) -> Option<String> {
        let (expected, actual) = (self.expected, self.actual);
        let mismatch = || {
            Some(format!(
                "expected {}, found {}",
                show(expected, x),
                show(actual, y)
            ))
        };
        let (i, j) = match (x, y) {
            (TypeRef::Id(i), TypeRef::Id(j)) => (i, j),
            (x, y) => return if x == y { None } else { mismatch() },
        };
        if !self.seen.insert((i, j)) {
            return None;
        }
        let (a, b) = (&expected.types[i], &actual.types[j]);
        if a.name.as_ref().map(|n| &n.name) != b.name.as_ref().map(|n| &n.name) {
            return mismatch();
        }
        let owner = format!("type '{}'", show(expected, x));
        match (&a.kind, &b.kind) {
            (Kind::Record(p), Kind::Record(q)) => self.members(
                &owner,
                "field",
                p.iter().map(|f| (f.name.as_str(), Some(f.ty))).collect(),
                q.iter().map(|f| (f.name.as_str(), Some(f.ty))).collect(),
            ),
            (Kind::Variant { cases: p, .. }, Kind::Variant { cases: q, .. }) => self.members(
                &owner,
                "case",
                p.iter().map(|c| (c.name.as_str(), c.ty)).collect(),
                q.iter().map(|c| (c.name.as_str(), c.ty)).collect(),
            ),
            (Kind::Enum { cases: p, .. }, Kind::Enum { cases: q, .. }) => {
                self.members(&owner, "case", labels(p), labels(q))
            }
            (Kind::Flags(p), Kind::Flags(q)) => self.members(&owner, "label", labels(p), labels(q)),
            (Kind::Tuple(p), Kind::Tuple(q)) if p.len() == q.len() => p
                .iter()
                .zip(q)
                .find_map(|((_, x), (_, y))| self.types(*x, *y)),
            (Kind::List(x), Kind::List(y))
            | (Kind::Option { some: x, .. }, Kind::Option { some: y, .. })
            | (Kind::Own(x), Kind::Own(y))
            | (Kind::Borrow(x), Kind::Borrow(y)) => self.types(*x, *y),
            (
                Kind::Result { ok, err, .. },
                Kind::Result {
                    ok: ok2, err: err2, ..
                },
            ) => self
                .optional(*ok, *ok2)
                .or_else(|| self.optional(*err, *err2)),
            (Kind::Resource, Kind::Resource) => None,
            _ => Some(format!("{owner} is a different kind of type")),
        }
    }

    fn function(&mut self, x: &FunctionRow, y: &FunctionRow, problems: &mut Vec<Problem>) {
        let mut report = |location: &Option<String>, message: String| {
            problems.push(Problem {
                location: location.clone().or_else(|| x.location.clone()),
                message: format!("{}: {message}", x.key),
            });
        };
        let names = |f: &FunctionRow| {
            f.params
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        if names(x) != names(y) {
            report(
                &None,
                format!(
                    "expected the parameters ({}), found ({})",
                    names(x),
                    names(y)
                ),
            );
        } else {
            for (p, q) in x.params.iter().zip(&y.params) {
                if let Some(d) = self.types(p.ty, q.ty) {
                    report(&p.location, format!("parameter '{}': {d}", p.name));
                }
            }
        }
        if let Some(d) = self.optional(x.result, y.result) {
            report(&None, format!("result: {d}"));
        }
    }
}

pub(super) fn conform(
    expected: &Schema,
    actual: &Schema,
    direction: Direction,
) -> Result<(), Error> {
    let mut problems = Vec::new();
    let mut comparison = Comparison {
        expected,
        actual,
        seen: HashSet::new(),
    };
    let rows = |schema: &'_ Schema| {
        schema
            .functions
            .iter()
            .filter(|f| f.key.direction == direction)
            .map(|f| f.key.clone())
            .collect::<Vec<_>>()
    };
    for key in rows(expected) {
        let row = expected.function(&key).expect("a row of this schema");
        match actual.function(&key) {
            Some(found) => comparison.function(row, found, &mut problems),
            None => problems.push(Problem {
                location: row.location.clone(),
                message: format!("missing {key}"),
            }),
        }
    }
    for key in rows(actual) {
        if expected.function(&key).is_none() {
            let row = actual.function(&key).expect("a row of this schema");
            problems.push(Problem {
                location: row.location.clone(),
                message: format!("unexpected {key}"),
            });
        }
    }
    Error::unless_empty(problems)
}
