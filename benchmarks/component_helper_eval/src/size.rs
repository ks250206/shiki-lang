//! What counts towards the 64 KiB of ADR 0364: canonical bytes without
//! alignment padding. Numbers have their WIT width, `bool` is 1 and `char` 4.
//! Text and lists cost 8 for pointer and length plus their contents. A
//! discriminant costs 1, 2 or 4 by the number of cases, a payload what is
//! present, and flags 1, 2 or 4 by the number of labels.
use std::{cell::OnceCell, collections::HashMap};
use wasmtime::component::{Type, Val};

/// Sizes of the values of one type. Nested types are expanded when a value
/// first reaches them, so a large type costs nothing by itself, and cases are
/// found by hash, so a guest cannot make the search quadratic.
pub struct Sizer {
    ty: Type,
    inner: OnceCell<Inner>,
}

enum Inner {
    One(Box<Sizer>),
    Fields(Vec<Sizer>),
    Cases(usize, HashMap<String, Option<Sizer>>),
    Two(Box<[Option<Sizer>; 2]>),
}

/// ADR 0364 section 3: 1 byte up to 256 cases, 2 up to 65,536, then 4.
pub fn discriminant(cases: usize) -> usize {
    match cases {
        0..=256 => 1,
        257..=65_536 => 2,
        _ => 4,
    }
}

impl Sizer {
    pub fn new(ty: Type) -> Self {
        Self {
            ty,
            inner: OnceCell::new(),
        }
    }

    fn expand(&self) -> &Inner {
        self.inner.get_or_init(|| match &self.ty {
            Type::List(t) => Inner::One(Box::new(Self::new(t.ty()))),
            Type::Option(t) => Inner::One(Box::new(Self::new(t.ty()))),
            Type::Record(t) => Inner::Fields(t.fields().map(|f| Self::new(f.ty)).collect()),
            Type::Tuple(t) => Inner::Fields(t.types().map(Self::new).collect()),
            Type::Variant(t) => Inner::Cases(
                discriminant(t.cases().len()),
                t.cases()
                    .map(|c| (c.name.to_string(), c.ty.map(Self::new)))
                    .collect(),
            ),
            Type::Result(t) => {
                Inner::Two(Box::new([t.ok().map(Self::new), t.err().map(Self::new)]))
            }
            _ => unreachable!("a type without parts"),
        })
    }

    /// `None` for a value the prototype does not support, or on overflow.
    pub fn size(&self, v: &Val) -> Option<usize> {
        let sum = |mut sizes: Box<dyn Iterator<Item = Option<usize>> + '_>| {
            sizes.try_fold(0usize, |a, b| a.checked_add(b?))
        };
        Some(match (&self.ty, v) {
            (_, Val::Bool(_) | Val::S8(_) | Val::U8(_)) => 1,
            (_, Val::S16(_) | Val::U16(_)) => 2,
            (_, Val::S32(_) | Val::U32(_) | Val::Float32(_) | Val::Char(_)) => 4,
            (_, Val::S64(_) | Val::U64(_) | Val::Float64(_)) => 8,
            (_, Val::String(s)) => 8 + s.len(),
            (Type::Enum(t), Val::Enum(_)) => discriminant(t.names().len()),
            (Type::Flags(t), Val::Flags(_)) => match t.names().len() {
                0..=8 => 1,
                9..=16 => 2,
                _ => 4,
            },
            _ => match (self.expand(), v) {
                (Inner::One(t), Val::List(vs)) => 8 + sum(Box::new(vs.iter().map(|v| t.size(v))))?,
                (Inner::Fields(ts), Val::Tuple(vs)) => {
                    sum(Box::new(ts.iter().zip(vs).map(|(t, v)| t.size(v))))?
                }
                (Inner::Fields(ts), Val::Record(vs)) => {
                    sum(Box::new(ts.iter().zip(vs).map(|(t, (_, v))| t.size(v))))?
                }
                (Inner::One(t), Val::Option(v)) => 1 + v.as_ref().map_or(Some(0), |v| t.size(v))?,
                (Inner::Cases(tag, cases), Val::Variant(name, v)) => {
                    tag + part(cases.get(name)?, v)?
                }
                (Inner::Two(ts), Val::Result(Ok(v))) => 1 + part(&ts[0], v)?,
                (Inner::Two(ts), Val::Result(Err(v))) => 1 + part(&ts[1], v)?,
                _ => return None,
            },
        })
    }
}

fn part(ty: &Option<Sizer>, v: &Option<Box<Val>>) -> Option<usize> {
    match (ty, v) {
        (Some(t), Some(v)) => t.size(v),
        (None, None) => Some(0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn discriminant_widths() {
        // The validator stops at 10,000 cases, so no component reaches 4 bytes.
        let widths = [1, 256, 257, 65_536, 65_537].map(super::discriminant);
        assert_eq!(widths, [1, 1, 2, 2, 4]);
    }
}
