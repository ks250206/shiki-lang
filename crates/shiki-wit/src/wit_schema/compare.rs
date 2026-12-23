//! Conformance of two schemas. Functions are matched by key, and types by
//! identity and definition. Both sides are WIT here, so the order of record
//! fields and of cases is part of the ABI and has to agree.
use super::{Direction, Error, FunctionRow, Key, Kind, Problem, Schema, TypeName, TypeRef};
use std::collections::{HashMap, HashSet};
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

type Members<'a> = Vec<(&'a str, Option<TypeRef>)>;

fn labels(names: &[String]) -> Members<'_> {
    names.iter().map(|s| (s.as_str(), None)).collect()
}

fn listed(names: impl Iterator<Item = impl AsRef<str>>) -> String {
    names
        .map(|n| n.as_ref().to_owned())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Kinds with an identity of their own. A name for any other kind, as in
/// `type names = list<string>`, is only an alias.
fn nominal(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::Record(_)
            | Kind::Variant { .. }
            | Kind::Enum { .. }
            | Kind::Flags(_)
            | Kind::Resource
    )
}

struct Comparison<'a> {
    expected: &'a Schema,
    actual: &'a Schema,
    /// Pairs already compared, and whether they differ.
    seen: HashMap<(usize, usize), bool>,
}

/// Whether two names are one identity. A decoded component calls its world
/// `root:component/root`, so its own types stand for those of the world that
/// it is compared with. No other world ID is ever treated as equal.
fn same(expected: &Schema, x: &TypeName, actual: &Schema, y: &TypeName) -> bool {
    fn world<'a>(schema: &'a Schema, name: &'a TypeName, other: &'a Schema) -> Option<&'a String> {
        let own = name.world.as_ref() == Some(&schema.world);
        if schema.synthetic && own {
            Some(&other.world)
        } else {
            name.world.as_ref()
        }
    }
    (x.direction, &x.owner, &x.name) == (y.direction, &y.owner, &y.name)
        && world(expected, x, actual) == world(actual, y, expected)
}

/// Every method adds one message for each difference that it finds. The path
/// is a prefix that says where the types are used.
impl Comparison<'_> {
    fn optional(
        &mut self,
        path: &str,
        x: Option<TypeRef>,
        y: Option<TypeRef>,
        out: &mut Vec<String>,
    ) {
        match (x, y) {
            (None, None) => {}
            (Some(x), Some(y)) => self.types(path, x, y, out),
            (x, y) => out.push(format!(
                "{path}expected {}, found {}",
                x.map_or("no value".into(), |t| show(self.expected, t)),
                y.map_or("no value".into(), |t| show(self.actual, t))
            )),
        }
    }

    /// Names in order, then the type of each. If the names differ, compare
    /// the members that both have, and pair a renamed one by its position.
    fn members(
        &mut self,
        owner: &str,
        what: &str,
        x: Members<'_>,
        y: Members<'_>,
        out: &mut Vec<String>,
    ) {
        if !x.iter().map(|m| m.0).eq(y.iter().map(|m| m.0)) {
            out.push(format!(
                "{owner} has the {what}s {}, found {}",
                listed(x.iter().map(|m| m.0)),
                listed(y.iter().map(|m| m.0))
            ));
        }
        let before = x.iter().map(|m| m.0).collect::<HashSet<_>>();
        let after = y.iter().copied().collect::<HashMap<_, _>>();
        for (i, (name, ty)) in x.iter().enumerate() {
            let other = after.get(name).copied().or_else(|| {
                y.get(i)
                    .filter(|(renamed, _)| !before.contains(renamed))
                    .map(|m| m.1)
            });
            if let Some(other) = other {
                self.optional(&format!("{owner}, {what} '{name}': "), *ty, other, out);
            }
        }
    }

    fn types(&mut self, path: &str, x: TypeRef, y: TypeRef, out: &mut Vec<String>) {
        let (expected, actual) = (self.expected, self.actual);
        let mismatch = || {
            format!(
                "{path}expected {}, found {}",
                show(expected, x),
                show(actual, y)
            )
        };
        let (i, j) = match (x, y) {
            (TypeRef::Id(i), TypeRef::Id(j)) => (i, j),
            (x, y) => {
                if x != y {
                    out.push(mismatch());
                }
                return;
            }
        };
        match self.seen.get(&(i, j)) {
            None => {}
            Some(false) => return,
            Some(true) => {
                out.push(format!(
                    "{path}type '{}' differs as reported above",
                    show(expected, x)
                ));
                return;
            }
        }
        // WIT types cannot contain themselves, so this pair is done before
        // anything can ask for it.
        let start = out.len();
        self.definitions(path, (i, j), mismatch, out);
        self.seen.insert((i, j), out.len() > start);
    }

    fn definitions(
        &mut self,
        path: &str,
        (i, j): (usize, usize),
        mismatch: impl Fn() -> String,
        out: &mut Vec<String>,
    ) {
        let (a, b) = (&self.expected.types[i], &self.actual.types[j]);
        // Equal definitions do not make two types equal. The direction and
        // the owner with its version are part of the identity.
        let equal = match (&a.name, &b.name) {
            (Some(x), Some(y)) => same(self.expected, x, self.actual, y),
            (x, y) => x.is_none() && y.is_none(),
        };
        if (nominal(&a.kind) || nominal(&b.kind)) && !equal {
            out.push(match (&a.name, &b.name) {
                (Some(x), Some(y)) if x.name == y.name => {
                    format!("{path}expected {x}, found {y}")
                }
                _ => mismatch(),
            });
            return;
        }
        let owner = format!("{path}type '{}'", show(self.expected, TypeRef::Id(i)));
        match (&a.kind, &b.kind) {
            (Kind::Record(p), Kind::Record(q)) => self.members(
                &owner,
                "field",
                p.iter().map(|f| (f.name.as_str(), Some(f.ty))).collect(),
                q.iter().map(|f| (f.name.as_str(), Some(f.ty))).collect(),
                out,
            ),
            (Kind::Variant { cases: p, .. }, Kind::Variant { cases: q, .. }) => self.members(
                &owner,
                "case",
                p.iter().map(|c| (c.name.as_str(), c.ty)).collect(),
                q.iter().map(|c| (c.name.as_str(), c.ty)).collect(),
                out,
            ),
            (Kind::Enum { cases: p, .. }, Kind::Enum { cases: q, .. }) => {
                self.members(&owner, "case", labels(p), labels(q), out);
            }
            (Kind::Flags(p), Kind::Flags(q)) => {
                self.members(&owner, "label", labels(p), labels(q), out);
            }
            (Kind::Tuple(p), Kind::Tuple(q)) if p.len() == q.len() => {
                for (n, ((_, x), (_, y))) in p.iter().zip(q).enumerate() {
                    self.types(&format!("{path}element {}: ", n + 1), *x, *y, out);
                }
            }
            (Kind::List(x), Kind::List(y))
            | (Kind::Option { some: x, .. }, Kind::Option { some: y, .. })
            | (Kind::Own(x), Kind::Own(y))
            | (Kind::Borrow(x), Kind::Borrow(y)) => self.types(path, *x, *y, out),
            (
                Kind::Result { ok, err, .. },
                Kind::Result {
                    ok: ok2, err: err2, ..
                },
            ) => {
                self.optional(&format!("{path}ok value: "), *ok, *ok2, out);
                self.optional(&format!("{path}error value: "), *err, *err2, out);
            }
            (Kind::Resource, Kind::Resource) => {}
            _ if nominal(&a.kind) => out.push(format!("{owner} is a different kind of type")),
            _ => out.push(mismatch()),
        }
    }

    fn function(&mut self, x: &FunctionRow, y: &FunctionRow, problems: &mut Vec<Problem>) {
        let mut report = |location: &Option<String>, messages: Vec<String>| {
            problems.extend(messages.into_iter().map(|message| Problem {
                location: location.clone().or_else(|| x.location.clone()),
                message: format!("{}: {message}", x.key),
            }));
        };
        let names = |f: &FunctionRow| listed(f.params.iter().map(|p| &p.name));
        if names(x) != names(y) {
            report(
                &None,
                vec![format!(
                    "expected the parameters ({}), found ({})",
                    names(x),
                    names(y)
                )],
            );
        }
        // Parameters are matched by position, also if a name differs.
        for (p, q) in x.params.iter().zip(&y.params) {
            let mut out = Vec::new();
            self.types(&format!("parameter '{}': ", p.name), p.ty, q.ty, &mut out);
            report(&p.location, out);
        }
        let mut out = Vec::new();
        self.optional("result: ", x.result, y.result, &mut out);
        report(&None, out);
    }
}

impl<'a> Comparison<'a> {
    fn new(expected: &'a Schema, actual: &'a Schema) -> Self {
        Self {
            expected,
            actual,
            seen: HashMap::new(),
        }
    }

    fn row(&mut self, row: &FunctionRow, problems: &mut Vec<Problem>) {
        match self.actual.function(&row.key) {
            Some(found) => self.function(row, found, problems),
            None => problems.push(Problem {
                location: row.location.clone(),
                message: format!("missing {}", row.key),
            }),
        }
    }
}

pub(super) fn conform_function(expected: &Schema, actual: &Schema, key: &Key) -> Result<(), Error> {
    let row = expected
        .function(key)
        .ok_or_else(|| Error::one(None, format!("the expected WIT has no {key}")))?;
    let mut problems = Vec::new();
    Comparison::new(expected, actual).row(row, &mut problems);
    Error::unless_empty(problems)
}

pub(super) fn conform(
    expected: &Schema,
    actual: &Schema,
    direction: Direction,
    partial: bool,
) -> Result<(), Error> {
    let mut problems = Vec::new();
    let mut comparison = Comparison::new(expected, actual);
    let wanted = |f: &&FunctionRow| f.key.direction == direction;
    for row in expected.functions.iter().filter(wanted) {
        if partial && actual.function(&row.key).is_none() {
            continue;
        }
        comparison.row(row, &mut problems);
    }
    for row in actual.functions.iter().filter(wanted) {
        if expected.function(&row.key).is_none() {
            problems.push(Problem {
                location: row.location.clone(),
                message: format!("unexpected {}", row.key),
            });
        }
    }
    Error::unless_empty(problems)
}
