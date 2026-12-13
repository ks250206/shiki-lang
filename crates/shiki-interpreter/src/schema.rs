//! Reduce fully inferred types to closed data schemas, before execution.
use crate::{Ty, codec::Shape, types::Globals};
use shiki_syntax::{Diagnostic, Fallible, Literal, Name, Span, TUPLE};
use std::collections::BTreeMap;

/// The record name of `std.time.Timestamp`, an instant in SQL (ADR 0102).
pub(crate) const TIMESTAMP: &str = "std::time::Timestamp";

impl Globals<'_> {
    // SQL and other codecs retain their existing field mappings. The CSV
    // adapter consumes these labels; JSON carries its own wire form.
    pub fn csv_columns(&self, op: &str, shape: &Shape) -> &[(&str, &str)] {
        if op.starts_with("Csv.")
            && let Shape::Array(row) = shape
            && let Shape::Record(name, _, _) = row.as_ref()
        {
            return &self.csv_fields[name];
        }
        &[]
    }

    pub fn codec(&self, ty: &Ty, csv: bool, span: Span) -> Fallible<Shape> {
        let shape = self.shape(ty, span, 0, &mut 2048)?;
        if csv && !shape.is_table(false) {
            return Err(Diagnostic::new(
                "SHK-T011",
                span,
                "CSV and SQL expect Array[Row] with nonempty scalar or optional scalar fields",
            ));
        }
        Ok(shape)
    }

    fn shape(&self, ty: &Ty, span: Span, depth: usize, remaining: &mut usize) -> Fallible<Shape> {
        let error = |msg| Diagnostic::new("SHK-T011", span, msg);
        if depth >= 24 || *remaining == 0 || !bounded(ty, &mut 2048) {
            return Err(error("recursive or excessively large data schema"));
        }
        *remaining -= 1;
        let mut child = |t: &Ty| self.shape(t, span, depth + 1, remaining);
        Ok(match ty {
            Ty::Int => Shape::Int,
            Ty::Bool => Shape::Bool,
            Ty::F64 => Shape::Float,
            Ty::Char => Shape::Char,
            Ty::String => Shape::Text,
            Ty::Array(t) => Shape::Array(Box::new(child(t)?)),
            Ty::Option(t) if !matches!(**t, Ty::Option(_)) => Shape::Maybe(Box::new(child(t)?)),
            Ty::EnumSet(e) => {
                let (name, tags) = self.check_unit_enum(e, "EnumSet", span)?;
                Shape::EnumSet(name.to_owned(), tags.to_vec())
            }
            Ty::EnumMap(e, v) => {
                let (name, tags) = self.check_unit_enum(e, "EnumMap", span)?;
                Shape::EnumMap(name.to_owned(), tags.to_vec(), Box::new(child(v)?))
            }
            Ty::Named(name, args) if name == TUPLE => {
                Shape::Tuple(args.iter().map(child).collect::<Fallible<_>>()?)
            }
            Ty::Named(name, _) if self.affine.contains(name) => {
                return Err(error("affine values cannot be serialized or decoded"));
            }
            // Decoding would have to choose an implementation (ADR 0080).
            Ty::Dyn(..) => {
                return Err(error(
                    "trait objects cannot be serialized or decoded; use a concrete type or an enum",
                ));
            }
            Ty::Named(name, _) if self.records.contains_key(name) => {
                if self.guarded(name) {
                    return Err(error(
                        "convert a plain record and use try_from to check its invariant",
                    ));
                }
                let mut fields = BTreeMap::new();
                let mut keys = self.records[name].keys().collect::<Vec<_>>();
                keys.sort();
                for key in keys {
                    if key.starts_with('@') {
                        return Err(error(
                            "decode the base value and call the newtype constructor",
                        ));
                    }
                    let field = self.field(
                        name,
                        &Name {
                            text: key.clone(),
                            span,
                            public: false,
                        },
                    )?;
                    fields.insert(key.clone(), child(&self.specialize(ty, field))?);
                }
                let wire = self.json_wire.get(name).cloned().unwrap_or_default();
                Shape::Record(name.clone(), fields, Box::new(wire))
            }
            Ty::Named(name, _) if self.enums.contains_key(name) => {
                let mut variants = BTreeMap::new();
                for tag in &self.enums[name] {
                    let mut fields = vec![];
                    for field in &self.variants[tag].1 {
                        fields.push(child(&self.specialize(ty, field))?);
                    }
                    variants.insert(tag.clone(), fields);
                }
                Shape::Variants(variants)
            }
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    span,
                    format!("unsupported data type {ty}; use concrete, non-nested optional data"),
                ));
            }
        })
    }
}

// Limit expansions such as Rec[T] containing Rec[(T,T)] even if the type
// argument itself does not become a serialized field.
fn bounded(ty: &Ty, budget: &mut usize) -> bool {
    if *budget == 0 {
        return false;
    }
    *budget -= 1;
    match ty {
        Ty::Named(_, args) => args.iter().all(|t| bounded(t, budget)),
        Ty::Option(t)
        | Ty::Array(t)
        | Ty::Sized(t, _)
        | Ty::Deque(t)
        | Ty::BinaryHeap(t)
        | Ty::Soa(t)
        | Ty::Set(t)
        | Ty::EnumSet(t)
        | Ty::Iterator(t)
        | Ty::Shared(_, t) => bounded(t, budget),
        Ty::Map(a, b) | Ty::EnumMap(a, b) | Ty::Result(a, b) => {
            bounded(a, budget) && bounded(b, budget)
        }
        Ty::Function(args, r, _) => bounded(r, budget) && args.iter().all(|t| bounded(t, budget)),
        _ => true,
    }
}

impl Shape {
    pub(crate) fn tool_arguments(&self) -> bool {
        // Tool arguments are matched by field name, never by a JSON alias.
        matches!(self, Self::Record(_, fields, wire)
            if wire.is_plain() && fields.len() <= 64 && fields.values().all(|t|
                matches!(t, Self::Int | Self::Float | Self::Text | Self::Char | Self::Bool)))
    }

    pub(crate) fn is_table(&self, blobs: bool) -> bool {
        let Self::Array(row) = self else {
            return false;
        };
        let Self::Record(_, fields, _) = row.as_ref() else {
            return false;
        };
        !fields.is_empty()
            && fields.values().all(|ty| {
                let t = if let Self::Maybe(t) = ty {
                    t.as_ref()
                } else {
                    ty
                };
                matches!(
                    t,
                    Self::Int | Self::Float | Self::Bool | Self::Text | Self::Char
                ) || blobs && matches!(t, Self::Array(item) if matches!(**item, Self::Int))
            })
    }

    /// `Db.query` rows (ADR 0102): `is_table` plus `time.Timestamp` fields.
    pub(crate) fn is_db_table(&self) -> bool {
        let Self::Array(row) = self else {
            return false;
        };
        let Self::Record(_, fields, _) = row.as_ref() else {
            return false;
        };
        !fields.is_empty()
            && fields.values().all(|ty| {
                let t = if let Self::Maybe(t) = ty {
                    t.as_ref()
                } else {
                    ty
                };
                matches!(
                    t,
                    Self::Int | Self::Float | Self::Bool | Self::Text | Self::Char
                ) || matches!(t, Self::Array(item) if matches!(**item, Self::Int))
                    || matches!(t, Self::Record(name, _, _) if name == TIMESTAMP)
            })
    }

    // Only escaped string literals and generated constructors enter the
    // standalone Rust compilation unit.
    #[cfg(not(target_family = "wasm"))]
    pub fn source(&self) -> String {
        fn list(items: &[Shape]) -> String {
            format!(
                "vec![{}]",
                items
                    .iter()
                    .map(Shape::source)
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        fn map<T>(xs: &BTreeMap<String, T>, emit: impl Fn(&T) -> String) -> String {
            let pairs = xs
                .iter()
                .map(|(k, v)| format!("({k:?}.into(),{})", emit(v)))
                .collect::<Vec<_>>();
            format!("std::collections::BTreeMap::from([{}])", pairs.join(","))
        }
        let body = match self {
            Self::Int => "Int".into(),
            Self::Float => "Float".into(),
            Self::Text => "Text".into(),
            Self::Char => "Char".into(),
            Self::Bool => "Bool".into(),
            Self::Maybe(t) => format!("Maybe(Box::new({}))", t.source()),
            Self::Array(t) => format!("Array(Box::new({}))", t.source()),
            Self::Tuple(ts) => format!("Tuple({})", list(ts)),
            Self::Record(n, fields, wire) => {
                format!(
                    "Record({n:?}.into(),{},Box::new({}))",
                    map(fields, Shape::source),
                    wire.source()
                )
            }
            Self::Variants(v) => format!("Variants({})", map(v, |fields| list(fields))),
            Self::EnumSet(name, variants) => {
                let items = variants
                    .iter()
                    .map(|v| format!("{v:?}.into()"))
                    .collect::<Vec<_>>()
                    .join(",");
                format!("EnumSet({name:?}.into(),vec![{items}])")
            }
            Self::EnumMap(name, variants, value) => {
                let items = variants
                    .iter()
                    .map(|v| format!("{v:?}.into()"))
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    "EnumMap({name:?}.into(),vec![{items}],Box::new({}))",
                    value.source()
                )
            }
        };
        format!("codec::Shape::{body}")
    }
}

impl crate::codec::Wire {
    #[cfg(not(target_family = "wasm"))]
    fn source(&self) -> String {
        use crate::codec::Fallback;
        if *self == Self::default() {
            return "codec::Wire::default()".into();
        }
        let order = self
            .order
            .iter()
            .map(|f| format!("{f:?}.into()"))
            .collect::<Vec<_>>();
        let rename = self
            .rename
            .iter()
            .map(|(f, k)| format!("({f:?}.into(),{k:?}.into())"))
            .collect::<Vec<_>>();
        let default = self
            .default
            .iter()
            .map(|(f, d)| {
                let value = match d {
                    Fallback::Empty => "Empty".into(),
                    Fallback::Lit(lit) => format!(
                        "Lit(Literal::{})",
                        match lit {
                            Literal::Int(i) => format!("Int({i})"),
                            Literal::Float(x) => format!("Float(f64::from_bits({}))", x.to_bits()),
                            Literal::Bool(b) => format!("Bool({b})"),
                            Literal::Char(c) => format!("Char({c:?})"),
                            Literal::String(s) => format!("String({s:?}.into())"),
                            _ => unreachable!("checked JSON default"),
                        }
                    ),
                };
                format!("({f:?}.into(),codec::Fallback::{value})")
            })
            .collect::<Vec<_>>();
        format!(
            "codec::Wire::new(vec![{}],std::collections::BTreeMap::from([{}]),std::collections::BTreeMap::from([{}]))",
            order.join(","),
            rename.join(","),
            default.join(",")
        )
    }
}

impl crate::Checked<'_> {
    /// Concrete constructor payloads for the verifier. As with the data
    /// codecs, bound even phantom type arguments before specialization.
    pub fn enum_variants(&self, ty: &Ty) -> Option<Vec<(String, Vec<Ty>)>> {
        let Ty::Named(name, args) = ty else {
            return None;
        };
        let decl = self.program.enums.iter().find(|d| &d.name.text == name)?;
        if self.globals.affine.contains(name)
            || decl.generics.len() != args.len()
            || !bounded(ty, &mut 2048)
        {
            return None;
        }
        let mut remaining = 2048;
        let mut variants = vec![];
        for tag in self.globals.enums.get(name)? {
            let mut fields = vec![];
            for field in &self.globals.variants.get(tag)?.1 {
                let concrete = self.globals.specialize(ty, field);
                if !bounded(&concrete, &mut remaining) {
                    return None;
                }
                fields.push(concrete);
            }
            variants.push((tag.clone(), fields));
        }
        Some(variants)
    }

    /// Plain record components in declaration order. Invariant-bearing
    /// records need a separate encoding for their constructor checks.
    pub fn record_fields(&self, ty: &Ty) -> Option<Vec<(String, Ty)>> {
        let (fields, checked) = self.binding_record(ty)?;
        (!checked && fields.iter().all(|(name, _)| !name.starts_with('@'))).then_some(fields)
    }

    /// Declaration-order fields and whether incoming values must pass
    /// through the compiler-generated predicate constructor. The verifier
    /// and data codecs intentionally continue to exclude guarded records.
    pub fn binding_record(&self, ty: &Ty) -> Option<(Vec<(String, Ty)>, bool)> {
        let Ty::Named(name, args) = ty else {
            return None;
        };
        let decl = self.program.structs.iter().find(|d| &d.name.text == name)?;
        if self.globals.affine.contains(name)
            || decl.generics.len() != args.len()
            || !bounded(ty, &mut 2048)
        {
            return None;
        }
        let mut remaining = 2048;
        let mut fields = vec![];
        for (field, _) in &decl.fields {
            let ty = self
                .globals
                .specialize(ty, self.globals.records.get(name)?.get(&field.text)?);
            if !bounded(&ty, &mut remaining) {
                return None;
            }
            fields.push((field.text.clone(), ty));
        }
        let checked = self
            .globals
            .functions
            .contains_key(&format!("{name}@try_from"));
        Some((fields, checked))
    }
}
