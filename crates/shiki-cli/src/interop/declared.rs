//! Compare Shiki declarations with the WIT of a library (ADR 0364, section
//! 2). The types come from the Rust checker, and the WIT from the two Shiki
//! passes, so an error in either one is visible here. For example, `U8` and
//! `s8` have the same core signature, and nothing later tells them apart.
//!
//! Only the driver of a source checkout has checked declarations. The host
//! calls of an embedded Stage 2 send function names and WIT, but no Shiki
//! types. They run [`super::link`] alone, which does not check types. #673
//! extends what `compiler/component.shiki` sends.
use super::{Direction, FunctionRow, Kind, Schema, TypeRef, link, resolve, shiki_case};
use shiki_interpreter::{Boundary, Checked, Ty};
use shiki_syntax::{TUPLE, Width, variant_name};
use std::{collections::HashMap, io};
use wit_parser::Type;

/// One `pub fn` of the entry module with its checked types.
pub struct Declaration<'a> {
    pub name: &'a str,
    pub params: Vec<(&'a str, &'a Ty)>,
    pub result: &'a Ty,
}

/// Check that every declaration has exactly the types of its WIT function.
/// All differences are reported together.
pub fn check(
    checked: &Checked<'_>,
    declarations: &[Declaration<'_>],
    description: &str,
) -> io::Result<()> {
    let (schema, _) = resolve(description)?;
    let names = declarations.iter().map(|d| d.name).collect::<Vec<_>>();
    let mut comparison = Comparison {
        checked,
        schema: &schema,
        types: HashMap::new(),
        problems: Vec::new(),
    };
    for (name, row) in link(&schema, &names)? {
        debug_assert_eq!(row.key.direction, Direction::Export);
        let declaration = declarations
            .iter()
            .find(|d| d.name == name)
            .expect("link returns the given names");
        comparison.function(declaration, row);
    }
    if comparison.problems.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(comparison.problems.join("\n")))
    }
}

struct Comparison<'a> {
    checked: &'a Checked<'a>,
    schema: &'a Schema,
    /// One WIT type is one Shiki type in the whole build.
    types: HashMap<usize, Ty>,
    problems: Vec<String>,
}

/// Whether a parameter can have this WIT name. `labels` in `component.shiki`
/// adds a prefix before digits and a number after a repeated name.
fn parameter(name: &str, label: &str) -> bool {
    let plain = name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let base = name
        .split('_')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    // `_` and patterns have no name to compare.
    if !plain || base.is_empty() {
        return true;
    }
    let label = label
        .strip_prefix("p-")
        .filter(|_| base.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(label);
    label == base
        || label
            .strip_prefix(&base)
            .and_then(|s| s.strip_prefix('-'))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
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
        for ((name, ty), field) in declared.params.iter().zip(&row.params) {
            let at = format!("{at}, parameter '{}'", field.name);
            if !parameter(name, &field.name) {
                self.problems
                    .push(format!("{at}: the Shiki parameter is named '{name}'"));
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
        match (self.checked.boundary(ty), &row.kind) {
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

    fn compare(wit: &str) -> Result<(), String> {
        let program = parse(SOURCE).unwrap();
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
        assert_eq!(declarations.len(), 4);
        // The order of the names is irrelevant.
        check(
            &checked,
            &declarations,
            &format!("table shape total blend\n{wit}"),
        )
        .map_err(|e| e.to_string())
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

    /// The boundary of this phase: the calls of an embedded Stage 2 have only
    /// names, so they accept what `check` rejects. #673 closes this.
    #[test]
    fn the_stage_2_wire_verifies_names_but_not_types() {
        let wrong = WIT.replace("red: u8", "red: s8");
        assert!(compare(&wrong).is_err());
        super::super::layout(&format!("table shape total blend\n{wrong}")).unwrap();
        assert!(super::super::layout(&format!("table shape total\n{wrong}")).is_err());
    }
}
