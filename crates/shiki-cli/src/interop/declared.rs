//! Compare Shiki declarations with the WIT of a library (ADR 0364, section
//! 2). The types come from the Rust checker, and the WIT from the two Shiki
//! passes, so an error in either one is visible here. For example, `U8` and
//! `s8` have the same core signature, and nothing later tells them apart.
//!
//! This is for code-first builds, and only the driver of a source checkout
//! has these declarations. The host calls of an embedded Stage 2 send function
//! names and the WIT derived from them, and run [`super::link`] alone. Builds
//! with `--wit` send the types too, see [`super::contract`].
use super::{Direction, FunctionRow, Kind, Schema, TypeRef, pair, resolve, shiki_case};
use shiki_interpreter::{Boundary, Checked, Ty};
use shiki_syntax::{Span, TUPLE, Width, variant_name};
use std::collections::{HashMap, HashSet};
use wit_parser::Type;

/// One `pub fn` of the entry module with its checked types.
pub struct Declaration<'a> {
    pub name: &'a str,
    pub span: Span,
    pub params: Vec<(&'a str, &'a Ty)>,
    pub result: &'a Ty,
}

/// One difference, at the declaration that it is about. A WIT function that
/// no declaration implements has only its WIT position, in the message.
#[derive(Debug, PartialEq)]
pub struct Problem {
    pub span: Option<Span>,
    pub message: String,
}

/// Check that every declaration has exactly the types of its WIT function.
/// All differences are reported together, in the order of the source. A
/// missing or extra function does not hide the types of the others.
pub fn check(
    checked: &Checked<'_>,
    declarations: &[Declaration<'_>],
    description: &str,
) -> Result<(), Vec<Problem>> {
    let (schema, _) = resolve(description).map_err(|e| {
        vec![Problem {
            span: None,
            message: e.to_string(),
        }]
    })?;
    let names = declarations.iter().map(|d| d.name).collect::<Vec<_>>();
    let named = |name: &str| {
        declarations
            .iter()
            .find(|d| d.name == name)
            .expect("only the given names are linked")
    };
    let (pairs, unlinked) = pair(&schema, &names);
    let mut problems = unlinked
        .into_iter()
        .map(|(name, message)| Problem {
            span: name.map(|name| named(name).span),
            message,
        })
        .collect::<Vec<_>>();
    let mut comparison = Comparison {
        checked,
        schema: &schema,
        types: HashMap::new(),
        problems: Vec::new(),
    };
    for (name, row) in pairs {
        debug_assert_eq!(row.key.direction, Direction::Export);
        let declaration = named(name);
        comparison.function(declaration, row);
        problems.extend(comparison.problems.drain(..).map(|message| Problem {
            span: Some(declaration.span),
            message,
        }));
    }
    problems.sort_by_key(|p| p.span.map_or((1, 0, 0), |s| (0, s.file, s.start)));
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

struct Comparison<'a> {
    checked: &'a Checked<'a>,
    schema: &'a Schema,
    /// One WIT type is one Shiki type in the whole build.
    types: HashMap<usize, Ty>,
    /// Of the current function.
    problems: Vec<String>,
}

/// The WIT name of each parameter, as `labels` in `component.shiki` assigns
/// them. A repeated name takes the first free number from 2. `_` gives `None`
/// and matches any name (ADR 0364, section 2).
fn labels<'n>(names: impl Iterator<Item = &'n str>) -> Vec<Option<String>> {
    let mut used = HashSet::new();
    names
        .map(|name| {
            let plain = name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
            let mut base = name
                .split('_')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("-")
                .to_ascii_lowercase();
            if !plain || base.is_empty() {
                return None;
            }
            if base.starts_with(|c: char| c.is_ascii_digit()) {
                base.insert_str(0, "p-");
            }
            let mut label = base.clone();
            let mut i = 2;
            while !used.insert(label.clone()) {
                label = format!("{base}-{i}");
                i += 1;
            }
            Some(label)
        })
        .collect()
}

fn fixed(width: Width) -> Option<Type> {
    Some(match width {
        Width::U8 => Type::U8,
        Width::U16 => Type::U16,
        Width::U32 => Type::U32,
        Width::U64 => Type::U64,
        Width::I8 => Type::S8,
        Width::I16 => Type::S16,
        Width::I32 => Type::S32,
        // Two unsigned halves, see ADR 0330.
        Width::I128 | Width::U128 => return None,
    })
}

impl Comparison<'_> {
    fn function(&mut self, declared: &Declaration<'_>, row: &FunctionRow) {
        let at = format!("Shiki function '{}', {}", declared.name, row.key);
        if declared.params.len() != row.params.len() {
            self.problems.push(format!(
                "{at}: expected {} parameters in WIT, found {}",
                declared.params.len(),
                row.params.len()
            ));
        }
        let labels = labels(declared.params.iter().map(|p| p.0));
        for (((name, ty), label), field) in declared.params.iter().zip(labels).zip(&row.params) {
            let at = format!("{at}, parameter '{}'", field.name);
            if let Some(label) = label.filter(|label| *label != field.name) {
                self.problems.push(format!(
                    "{at}: the Shiki parameter is named '{name}', which is '{label}' in WIT"
                ));
            }
            self.ty(&at, ty, field.ty);
        }
        self.optional(&format!("{at}, result"), declared.result, row.result);
    }

    fn mismatch(&mut self, at: &str, ty: &Ty, wit: Option<TypeRef>) {
        let wit = wit.map_or("no value".into(), |t| self.schema.show(t));
        self.problems.push(format!(
            "{at}: Shiki type {ty} does not match WIT type {wit}"
        ));
    }

    /// `Unit` is a missing value in WIT.
    fn optional(&mut self, at: &str, ty: &Ty, wit: Option<TypeRef>) {
        match (ty, wit) {
            (Ty::Unit, None) => {}
            (Ty::Unit, Some(_)) | (_, None) => self.mismatch(at, ty, wit),
            (ty, Some(wit)) => self.ty(at, ty, wit),
        }
    }

    fn ty(&mut self, at: &str, ty: &Ty, wit: TypeRef) {
        let schema = self.schema;
        let primitive = match ty {
            Ty::Int => Some(Type::S64),
            Ty::Bool => Some(Type::Bool),
            Ty::F64 => Some(Type::F64),
            Ty::Char => Some(Type::Char),
            Ty::String => Some(Type::String),
            // WIT has no narrower float than f32.
            Ty::Narrow(_) => Some(Type::F32),
            Ty::Fixed(width) => fixed(*width),
            _ => None,
        };
        let id = match (primitive, wit) {
            (Some(expected), TypeRef::Primitive(found)) if expected == found => return,
            (None, TypeRef::Id(id)) => id,
            _ => return self.mismatch(at, ty, Some(wit)),
        };
        match (ty, &schema.types[id].kind) {
            (Ty::Fixed(_), Kind::Tuple(items))
                if items.len() == 2
                    && items
                        .iter()
                        .all(|(_, t)| *t == TypeRef::Primitive(Type::U64)) => {}
            (Ty::Array(t) | Ty::Set(t), Kind::List(item)) => self.ty(at, t, *item),
            (Ty::Map(key, value), Kind::List(TypeRef::Id(entry))) => {
                match &schema.types[*entry].kind {
                    Kind::Tuple(items) if items.len() == 2 => {
                        self.ty(&format!("{at}, key"), key, items[0].1);
                        self.ty(&format!("{at}, value"), value, items[1].1);
                    }
                    _ => self.mismatch(at, ty, Some(wit)),
                }
            }
            (Ty::Option(t), Kind::Option { some, .. }) => self.ty(at, t, *some),
            (Ty::Result(ok, err), Kind::Result { ok: x, err: y, .. }) => {
                self.optional(&format!("{at}, ok value"), ok, *x);
                self.optional(&format!("{at}, error value"), err, *y);
            }
            (Ty::Named(name, args), Kind::Tuple(items))
                if name == TUPLE && args.len() == items.len() =>
            {
                for (n, (arg, (_, item))) in args.iter().zip(items).enumerate() {
                    self.ty(&format!("{at}, element {}", n + 1), arg, *item);
                }
            }
            (Ty::Named(name, _), Kind::Record(_) | Kind::Variant { .. }) if name != TUPLE => {
                self.named(at, ty, name, id);
            }
            (Ty::EnumSet(key), Kind::Flags(_)) if let Ty::Named(name, _) = &**key => {
                self.named(at, ty, name, id);
            }
            _ => self.mismatch(at, ty, Some(wit)),
        }
    }

    fn named(&mut self, at: &str, ty: &Ty, name: &str, id: usize) {
        let schema = self.schema;
        let wit = Some(TypeRef::Id(id));
        // A named enum payload is a hidden record `Owner@Case`.
        let local = name.rsplit("::").next().unwrap_or(name).replace('@', "");
        let row = &schema.types[id];
        if row.name.as_ref().map(|n| shiki_case(&n.name)) != Some(local.clone()) {
            return self.mismatch(at, ty, wit);
        }
        if let Some(known) = self.types.get(&id) {
            if known != ty {
                let known = known.clone();
                self.problems.push(format!(
                    "{at}: WIT type '{}' stands for both {known} and {ty}",
                    schema.show(TypeRef::Id(id))
                ));
            }
            return;
        }
        self.types.insert(id, ty.clone());
        let owner = if let Ty::EnumSet(key) = ty { key } else { ty };
        match (self.checked.boundary(owner), &row.kind) {
            (Some(Boundary::Enum(cases)), Kind::Flags(labels)) => {
                let tags = cases.iter().map(|(tag, _)| variant_name(tag).to_owned());
                let tags = tags.collect::<Vec<_>>();
                let found = labels.iter().map(|l| shiki_case(l)).collect::<Vec<_>>();
                self.names(at, &local, "cases", tags.iter(), &found);
            }
            (Some(Boundary::Record(fields)), Kind::Record(items)) => {
                let fields = fields
                    .into_iter()
                    .map(|(key, ty)| {
                        if key == "@inner" {
                            ("value".into(), ty)
                        } else {
                            (key, ty)
                        }
                    })
                    .collect::<Vec<_>>();
                let found = items
                    .iter()
                    .map(|f| f.name.replace('-', "_"))
                    .collect::<Vec<_>>();
                // `component.shiki` still pairs fields by position. Its WIT
                // has the source order, so another order is an error too.
                self.names(at, &local, "fields", fields.iter().map(|f| &f.0), &found);
                for (key, ty) in &fields {
                    if let Some(i) = found.iter().position(|f| f == key) {
                        self.ty(&format!("{at}, field '{local}.{key}'"), ty, items[i].ty);
                    }
                }
            }
            (Some(Boundary::Enum(cases)), Kind::Variant { cases: items, .. }) => {
                let tags = cases.iter().map(|(tag, _)| variant_name(tag).to_owned());
                let tags = tags.collect::<Vec<_>>();
                let found = items
                    .iter()
                    .map(|c| shiki_case(&c.name))
                    .collect::<Vec<_>>();
                self.names(at, &local, "cases", tags.iter(), &found);
                for (tag, (_, types)) in tags.iter().zip(&cases) {
                    let Some(i) = found.iter().position(|f| f == tag) else {
                        continue;
                    };
                    let at = format!("{at}, case '{local}.{tag}'");
                    // Several values are one tuple in WIT.
                    match types.as_slice() {
                        [] => self.optional(&at, &Ty::Unit, items[i].ty),
                        [ty] => match items[i].ty {
                            Some(item) => self.ty(&at, ty, item),
                            None => self.mismatch(&at, ty, None),
                        },
                        types => {
                            let tuple = Ty::Named(TUPLE.into(), types.to_vec());
                            self.optional(&at, &tuple, items[i].ty);
                        }
                    }
                }
            }
            _ => self.mismatch(at, ty, wit),
        }
    }

    fn names<'n>(
        &mut self,
        at: &str,
        owner: &str,
        what: &str,
        expected: impl Iterator<Item = &'n String> + Clone,
        found: &[String],
    ) {
        if !expected.clone().eq(found) {
            let expected = expected.cloned().collect::<Vec<_>>().join(", ");
            self.problems.push(format!(
                "{at}: Shiki type {owner} has the {what} {expected}, but its WIT type has {}",
                found.join(", ")
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shiki_syntax::parse;

    const SOURCE: &str = "
pub struct Pixel { pub red: U8, pub depth: I64, pub offset: I16 }
pub enum Shape { Dot, Line(Int), Box(F64, U32), Named { label: String } }
pub fn blend(a: Pixel, b: Pixel) -> Pixel { a }
pub fn total(values: Array[U8], limit: U64) -> Result[Unit, String] { Ok(()) }
pub fn table(m: Map[String, I32], wide: U128, _: Bool) -> Option[(F32, Char)] { None }
pub fn shape(s: Shape) { }
fn hidden(x: Int) -> Int { x }
";
    const WIT: &str = "package shiki:library;
world library {
record pixel { red: u8, depth: s64, offset: s16 }
record shape-named { label: string }
variant shape { dot, line(s64), box(tuple<f64, u32>), named(shape-named) }
export blend: func(a: pixel, b: pixel) -> pixel;
export total: func(values: list<u8>, limit: u64) -> result<_, string>;
export table: func(m: list<tuple<string, s32>>, wide: tuple<u64, u64>, arg2: bool) -> option<tuple<f32, char>>;
export shape: func(s: shape);
}
";

    /// The span of each problem as source text.
    fn problems(source: &str, description: &str) -> Vec<(Option<String>, String)> {
        let program = parse(source).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        let declarations = program
            .functions
            .iter()
            .filter(|f| f.name.public && !f.name.span.is_synthetic() && !f.name.text.contains('@'))
            .filter_map(|f| {
                let Some(Ty::Function(params, result, _)) = checked.type_at(f.name.span) else {
                    return None;
                };
                Some(Declaration {
                    name: &f.name.text,
                    span: f.name.span,
                    params: f
                        .params
                        .iter()
                        .map(|p| p.0.text.as_str())
                        .zip(params)
                        .collect(),
                    result,
                })
            })
            .collect::<Vec<_>>();
        let result = check(&checked, &declarations, description);
        result
            .err()
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.span.map(|s| source[s.start..s.end].to_owned()), p.message))
            .collect()
    }

    fn compare(wit: &str) -> Result<(), String> {
        // The order of the names is irrelevant.
        let problems = problems(SOURCE, &format!("table shape total blend\n{wit}"));
        if problems.is_empty() {
            return Ok(());
        }
        let messages = problems.into_iter().map(|p| p.1);
        Err(messages.collect::<Vec<_>>().join("\n"))
    }

    #[test]
    fn declarations_match_their_wit_types() {
        compare(WIT).unwrap();
    }

    #[test]
    fn wit_types_that_differ_from_the_declaration_are_rejected() {
        for (from, to, message) in [
            // Only signedness or width differs. The core signature is equal.
            (
                "red: u8",
                "red: s8",
                "parameter 'a', field 'Pixel.red': Shiki type U8 does not match WIT type s8",
            ),
            (
                "offset: s16",
                "offset: s32",
                "field 'Pixel.offset': Shiki type I16 does not match WIT type s32",
            ),
            (
                "limit: u64",
                "limit: s64",
                "'total', export total, parameter 'limit': Shiki type U64 does not match WIT type s64",
            ),
            (
                "values: list<u8>",
                "values: list<s8>",
                "parameter 'values': Shiki type U8 does not match WIT type s8",
            ),
            // Names and order.
            (
                "red: u8",
                "rod: u8",
                "Shiki type Pixel has the fields red, depth, offset, but its WIT type has rod, depth, offset",
            ),
            (
                "depth: s64, offset: s16",
                "offset: s16, depth: s64",
                "has the fields red, depth, offset, but",
            ),
            (
                "limit: u64",
                "count: u64",
                "the Shiki parameter is named 'limit'",
            ),
            (
                "line(s64), box(tuple<f64, u32>)",
                "box(tuple<f64, u32>), line(s64)",
                "has the cases Dot, Line, Box, Named, but",
            ),
            // Structure.
            (
                "result<_, string>",
                "result<string>",
                "result, ok value: Shiki type Unit does not match WIT type string",
            ),
            (
                "result<_, string>",
                "result<string>",
                "result, error value: Shiki type String does not match WIT type no value",
            ),
            (
                "tuple<string, s32>",
                "tuple<string, u32>",
                "parameter 'm', value: Shiki type I32 does not match WIT type u32",
            ),
            (
                "wide: tuple<u64, u64>",
                "wide: tuple<u64, s64>",
                "parameter 'wide'",
            ),
            (
                "tuple<f32, char>",
                "tuple<f64, char>",
                "result, element 1: Shiki type F32 does not match WIT type f64",
            ),
            (
                "box(tuple<f64, u32>)",
                "box(tuple<f64, s32>)",
                "case 'Shape.Box', element 2",
            ),
            ("named(shape-named)", "named", "case 'Shape.Named'"),
            (
                "label: string",
                "label: list<u8>",
                "field 'ShapeNamed.label'",
            ),
            (
                "(s: shape)",
                "(s: shape) -> bool",
                "result: Shiki type Unit does not match WIT type bool",
            ),
            (", arg2: bool", "", "expected 3 parameters in WIT, found 2"),
        ] {
            assert!(WIT.contains(from), "{from}");
            let e = compare(&WIT.replacen(from, to, 1)).expect_err(to);
            assert!(e.contains(message), "{to}: expected {message:?} in\n{e}");
        }
        // Independent problems are reported together.
        let e = compare(
            &WIT.replace("red: u8", "red: s8")
                .replace("limit: u64", "limit: s64"),
        )
        .unwrap_err();
        assert_eq!(e.lines().count(), 2, "{e}");
        let e = compare(&WIT.replace("export shape: func(s: shape);", "")).unwrap_err();
        assert!(
            e.contains("Shiki function 'shape' has no export shape"),
            "{e}"
        );
    }

    /// Code-first calls of an embedded Stage 2 have only names, so they accept
    /// what `check` rejects. The WIT there is always generated. Builds with
    /// `--wit` use [`super::super::contract`], which compares the types.
    #[test]
    fn the_stage_2_wire_verifies_names_but_not_types() {
        let wrong = WIT.replace("red: u8", "red: s8");
        assert!(compare(&wrong).is_err());
        super::super::layout(&format!("table shape total blend\n{wrong}")).unwrap();
        assert!(super::super::layout(&format!("table shape total\n{wrong}")).is_err());
    }

    #[test]
    fn repeated_parameter_names_have_exact_labels() {
        let source = "pub fn f(x: Int, _x: Int, _: Int, _1: Int, X_: Int, y_2: Int, y: Int, _y: Int) -> Int { x }
pub fn g(x: Int) -> Int { x }";
        let run = |f: &str, g: &str| {
            let params = f
                .split(' ')
                .map(|n| format!("{n}: s64"))
                .collect::<Vec<_>>();
            let wit = format!(
                "f g\npackage a:b; world w {{ export f: func({}) -> s64; export g: func({g}: s64) -> s64; }}",
                params.join(", ")
            );
            problems(source, &wit)
                .into_iter()
                .map(|p| p.1)
                .collect::<Vec<_>>()
        };
        let exact = "x x-2 arg2 p-1 x-3 y-2 y y-3";
        assert_eq!(run(exact, "x"), [""; 0]);
        // `_` accepts any name.
        assert_eq!(run(&exact.replace("arg2", "z"), "x"), [""; 0]);
        for label in ["x-99", "x-2", "p-x"] {
            let e = run(exact, label);
            assert_eq!(e.len(), 1, "{e:?}");
            assert!(
                e[0].contains(&format!(
                    "parameter '{label}': the Shiki parameter is named 'x', which is 'x' in WIT"
                )),
                "{e:?}"
            );
        }
        let e = run("x-2 x arg2 p-1 x-3 y-2 y y-3", "x");
        assert_eq!(e.len(), 2, "{e:?}");
        assert!(
            e[0].contains("parameter 'x-2': the Shiki parameter is named 'x', which is 'x' in")
        );
        assert!(
            e[1].contains("parameter 'x': the Shiki parameter is named '_x', which is 'x-2' in")
        );
        assert_eq!(run("x x-3 arg2 p-1 x-2 y-2 y y-3", "x").len(), 2);
        assert_eq!(run("x x-2 arg2 p-1 x-3 y-2 y y-2-2", "x").len(), 1);
    }

    #[test]
    fn unlinked_functions_do_not_hide_types_and_every_problem_has_its_span() {
        let source = "pub fn first(x: Int) -> Int { x }
pub fn second(x: U8) -> U8 { x }
pub fn third(x: Int) -> Int { x }
";
        let wit = "first second third
package a:b;
world w {
  export first: func(x: s64) -> s64;
  export second: func(x: s8) -> u8;
  export fourth: func();
}";
        let found = problems(source, wit);
        let expected = [
            (
                Some("second"),
                "export second, parameter 'x': Shiki type U8 does not match WIT type s8",
            ),
            (Some("third"), "Shiki function 'third' has no export third"),
            (
                None,
                "library.wit:5:10: no Shiki function implements the WIT export fourth",
            ),
        ];
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for ((span, message), (at, part)) in found.iter().zip(expected) {
            assert_eq!(span.as_deref(), at, "{message}");
            assert!(message.contains(part), "{message}");
        }
        // Two functions for one export are ambiguous, so neither is compared.
        let twice = "pub fn a_b(x: Int) -> Int { x }\npub fn a__b(x: Int) -> Int { x }\npub fn c(x: Int) -> Int { x }";
        let wit = "a_b a__b c\npackage a:b; world w { export a-b: func(x: u8) -> s64; export c: func(x: u8) -> s64; }";
        let found = problems(twice, wit);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].0.as_deref(), Some("a__b"));
        assert!(found[0].1.contains("both implement export a-b"));
        assert_eq!(found[1].0.as_deref(), Some("c"));
    }
}
