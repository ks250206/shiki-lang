//! Reduce fully inferred types to closed data schemas, before execution.
use crate::{Ty, codec::Shape, types::Globals};
use shiki_syntax::{Diagnostic, Fallible, Name, Span, TUPLE};
use std::collections::BTreeMap;

impl Globals<'_> {
    pub fn codec(&self, ty: &Ty, csv: bool, span: Span) -> Fallible<Shape> {
        let shape = self.shape(ty, span, 0, &mut 2048)?;
        if csv && !shape.is_table() {
            return Err(Diagnostic::new(
                "SHK-T011",
                span,
                "CSV expects Array[Row] with nonempty scalar or optional scalar fields",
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
            Ty::Named(name, args) if name == TUPLE => {
                Shape::Tuple(args.iter().map(child).collect::<Fallible<_>>()?)
            }
            Ty::Named(name, _) if self.records.contains_key(name) => {
                if self.affine.contains(name) {
                    return Err(error("affine records cannot be serialized or decoded"));
                }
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
                Shape::Record(name.clone(), fields)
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
        Ty::Option(t) | Ty::Array(t) | Ty::Set(t) | Ty::Iterator(t) => bounded(t, budget),
        Ty::Map(a, b) | Ty::Result(a, b) => bounded(a, budget) && bounded(b, budget),
        Ty::Function(args, r) => bounded(r, budget) && args.iter().all(|t| bounded(t, budget)),
        _ => true,
    }
}

impl Shape {
    fn is_table(&self) -> bool {
        let Self::Array(row) = self else {
            return false;
        };
        let Self::Record(_, fields) = row.as_ref() else {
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
                )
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
            Self::Record(n, fields) => {
                format!("Record({n:?}.into(),{})", map(fields, Shape::source))
            }
            Self::Variants(v) => format!("Variants({})", map(v, |fields| list(fields))),
        };
        format!("codec::Shape::{body}")
    }
}
