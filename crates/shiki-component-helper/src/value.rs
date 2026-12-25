//! Values between the wire and Wasmtime, and what they count towards the
//! `transfer_limit` (ADR 0365): canonical bytes without alignment padding. Text and
//! lists cost 8 for pointer and length plus their contents. A discriminant
//! costs 1, 2 or 4 by the number of cases, `flags` as much by the number of
//! labels, and a payload what is present. A resource costs 4.
use crate::{
    Failure,
    session::Resources,
    wire::{self, Side},
};
use std::{cell::OnceCell, collections::HashMap};
use wasmtime::component::{ResourceAny, Type, Val};

/// Values of one type. Nested types are expanded when a value first reaches
/// them, so a large type costs nothing by itself. Cases are found by hash, so
/// a guest cannot make the search quadratic.
pub struct Codec {
    ty: Type,
    inner: OnceCell<Inner>,
}

enum Inner {
    Leaf,
    One(Box<Codec>),
    Fields(Vec<(String, Codec)>),
    Cases {
        width: usize,
        cases: Vec<(String, Option<Codec>)>,
        index: HashMap<String, usize>,
    },
    Two(Box<[Option<Codec>; 2]>),
    /// The labels of `flags`, at most 32.
    Labels(Vec<String>),
}

/// ADR 0364 section 3: 1 byte up to 256 cases, 2 up to 65,536, then 4.
pub fn discriminant(cases: usize) -> usize {
    match cases {
        0..=256 => 1,
        257..=65_536 => 2,
        _ => 4,
    }
}

/// The canonical size of `flags`.
fn flags(labels: usize) -> usize {
    match labels {
        0..=8 => 1,
        9..=16 => 2,
        _ => 4,
    }
}

/// What is left of the `transfer_limit` of one side.
pub struct Budget {
    left: usize,
    side: Side,
    limit: usize,
}

impl Budget {
    pub fn new(side: Side, limit: usize) -> Self {
        Self {
            left: limit,
            side,
            limit,
        }
    }

    fn spend(&mut self, n: usize) -> Result<(), Failure> {
        self.left = self
            .left
            .checked_sub(n)
            .ok_or_else(|| Failure::new("data", wire::too_much_data(self.side, self.limit)))?;
        Ok(())
    }
}

/// The resources of a session, or `None` in a call that has no session. The
/// parent lets no resource into such a call.
#[derive(Default)]
pub struct Handles<'a> {
    pub table: Option<&'a mut Resources>,
    /// What the arguments transfer and what they borrow.
    pub owned: Vec<u64>,
    pub lent: Vec<u64>,
}

/// Every resource that a result transfers to the caller.
pub fn results(v: &Val, found: &mut Vec<ResourceAny>) {
    match v {
        Val::Resource(any) => found.push(*any),
        Val::Option(Some(v)) | Val::Result(Ok(Some(v)) | Err(Some(v))) => results(v, found),
        Val::Variant(_, Some(v)) => results(v, found),
        Val::Tuple(items) | Val::List(items) => items.iter().for_each(|v| results(v, found)),
        Val::Record(fields) => fields.iter().for_each(|(_, v)| results(v, found)),
        _ => {}
    }
}

fn malformed() -> Failure {
    Failure::new("protocol", "malformed WIT value")
}

fn unsupported() -> Failure {
    Failure::new("value", "unsupported WIT value")
}

fn cases(all: Vec<(String, Option<Codec>)>) -> Inner {
    Inner::Cases {
        width: discriminant(all.len()),
        index: all
            .iter()
            .enumerate()
            .map(|(i, (name, _))| (name.clone(), i))
            .collect(),
        cases: all,
    }
}

impl Codec {
    pub fn new(ty: Type) -> Self {
        Self {
            ty,
            inner: OnceCell::new(),
        }
    }

    fn inner(&self) -> &Inner {
        self.inner.get_or_init(|| match &self.ty {
            Type::List(t) => Inner::One(Box::new(Self::new(t.ty()))),
            Type::Option(t) => Inner::One(Box::new(Self::new(t.ty()))),
            Type::Record(t) => Inner::Fields(
                t.fields()
                    .map(|f| (f.name.to_string(), Self::new(f.ty)))
                    .collect(),
            ),
            Type::Tuple(t) => {
                Inner::Fields(t.types().map(|t| (String::new(), Self::new(t))).collect())
            }
            Type::Variant(t) => cases(
                t.cases()
                    .map(|c| (c.name.to_string(), c.ty.map(Self::new)))
                    .collect(),
            ),
            Type::Enum(t) => cases(t.names().map(|n| (n.to_string(), None)).collect()),
            Type::Flags(t) => Inner::Labels(t.names().map(str::to_string).collect()),
            Type::Result(t) => {
                Inner::Two(Box::new([t.ok().map(Self::new), t.err().map(Self::new)]))
            }
            _ => Inner::Leaf,
        })
    }

    pub fn decode(
        &self,
        input: &mut &[u8],
        budget: &mut Budget,
        handles: &mut Handles<'_>,
    ) -> Result<Val, Failure> {
        let mut boxed = |ty: &Option<Self>, input: &mut &[u8], budget: &mut Budget| {
            ty.as_ref()
                .map(|t| t.decode(input, budget, handles).map(Box::new))
                .transpose()
        };
        macro_rules! number {
            ($val:ident, $ty:ty) => {{
                budget.spend(size_of::<$ty>())?;
                Val::$val(<$ty>::from_le_bytes(
                    wire::take(input).ok_or_else(malformed)?,
                ))
            }};
        }
        Ok(match (&self.ty, self.inner()) {
            (Type::S8, _) => number!(S8, i8),
            (Type::U8, _) => number!(U8, u8),
            (Type::S16, _) => number!(S16, i16),
            (Type::U16, _) => number!(U16, u16),
            (Type::S32, _) => number!(S32, i32),
            (Type::U32, _) => number!(U32, u32),
            (Type::S64, _) => number!(S64, i64),
            (Type::U64, _) => number!(U64, u64),
            (Type::Float32, _) => number!(Float32, f32),
            (Type::Float64, _) => number!(Float64, f64),
            (Type::Bool, _) => {
                budget.spend(1)?;
                Val::Bool(flag(input)?)
            }
            (Type::Char, _) => {
                budget.spend(4)?;
                let c = u32::from_le_bytes(wire::take(input).ok_or_else(malformed)?);
                Val::Char(char::from_u32(c).ok_or_else(malformed)?)
            }
            (Type::String, _) => {
                let s = wire::text(input).ok_or_else(malformed)?;
                budget.spend(8)?;
                budget.spend(s.len())?;
                Val::String(s.into())
            }
            (Type::List(_), Inner::One(t)) => {
                budget.spend(8)?;
                let n = wire::count(input).ok_or_else(malformed)?;
                let items = (0..n).map(|_| t.decode(input, budget, handles));
                Val::List(items.collect::<Result<_, _>>()?)
            }
            (Type::Option(_), Inner::One(t)) => {
                budget.spend(1)?;
                Val::Option(if flag(input)? {
                    Some(Box::new(t.decode(input, budget, handles)?))
                } else {
                    None
                })
            }
            (Type::Record(_), Inner::Fields(fields)) => Val::Record(
                fields
                    .iter()
                    .map(|(name, t)| Ok((name.clone(), t.decode(input, budget, handles)?)))
                    .collect::<Result<_, Failure>>()?,
            ),
            (Type::Tuple(_), Inner::Fields(fields)) => Val::Tuple(
                fields
                    .iter()
                    .map(|(_, t)| t.decode(input, budget, handles))
                    .collect::<Result<_, _>>()?,
            ),
            (_, Inner::Cases { width, cases, .. }) => {
                budget.spend(*width)?;
                let i = u32::from_le_bytes(wire::take(input).ok_or_else(malformed)?);
                let (name, ty) = cases.get(i as usize).ok_or_else(malformed)?;
                match &self.ty {
                    Type::Enum(_) => Val::Enum(name.clone()),
                    _ => Val::Variant(name.clone(), boxed(ty, input, budget)?),
                }
            }
            (_, Inner::Labels(labels)) => {
                budget.spend(flags(labels.len()))?;
                let bits = u32::from_le_bytes(wire::take(input).ok_or_else(malformed)?);
                if u64::from(bits) >> labels.len() != 0 {
                    return Err(malformed());
                }
                let set = labels
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| bits >> i & 1 == 1);
                Val::Flags(set.map(|(_, label)| label.clone()).collect())
            }
            (_, Inner::Two(arms)) => {
                budget.spend(1)?;
                Val::Result(if flag(input)? {
                    Err(boxed(&arms[1], input, budget)?)
                } else {
                    Ok(boxed(&arms[0], input, budget)?)
                })
            }
            (Type::Own(ty) | Type::Borrow(ty), _) => {
                budget.spend(4)?;
                let kind = u32::from_le_bytes(wire::take(input).ok_or_else(malformed)?);
                let id = u64::from_le_bytes(wire::take(input).ok_or_else(malformed)?);
                let table = handles.table.as_ref().ok_or_else(unsupported)?;
                let resource = table.find((kind, id), ty)?;
                match &self.ty {
                    Type::Own(_) => handles.owned.push(id),
                    _ => handles.lent.push(id),
                }
                Val::Resource(resource)
            }
            _ => return Err(unsupported()),
        })
    }

    pub fn encode(
        &self,
        v: &Val,
        out: &mut Vec<u8>,
        budget: &mut Budget,
        handles: &mut Handles<'_>,
    ) -> Result<(), Failure> {
        let mut boxed =
            |ty: &Option<Self>, v: &Option<Box<Val>>, out: &mut _, budget: &mut _| match (ty, v) {
                (Some(t), Some(v)) => t.encode(v, out, budget, handles),
                (None, None) => Ok(()),
                _ => Err(unsupported()),
            };
        macro_rules! number {
            ($v:expr) => {{
                let bytes = $v.to_le_bytes();
                budget.spend(bytes.len())?;
                out.extend(bytes)
            }};
        }
        match (self.inner(), v) {
            (_, Val::S8(v)) => number!(v),
            (_, Val::U8(v)) => number!(v),
            (_, Val::S16(v)) => number!(v),
            (_, Val::U16(v)) => number!(v),
            (_, Val::S32(v)) => number!(v),
            (_, Val::U32(v)) => number!(v),
            (_, Val::S64(v)) => number!(v),
            (_, Val::U64(v)) => number!(v),
            (_, Val::Float32(v)) => number!(v),
            (_, Val::Float64(v)) => number!(v),
            (_, Val::Bool(v)) => number!(u8::from(*v)),
            (_, Val::Char(v)) => number!(u32::from(*v)),
            (_, Val::String(s)) => {
                budget.spend(8)?;
                budget.spend(s.len())?;
                out.extend((s.len() as u32).to_le_bytes());
                out.extend(s.as_bytes());
            }
            (Inner::One(t), Val::List(items)) => {
                budget.spend(8)?;
                out.extend((items.len() as u32).to_le_bytes());
                for v in items {
                    t.encode(v, out, budget, handles)?;
                }
            }
            (Inner::One(t), Val::Option(v)) => {
                budget.spend(1)?;
                out.push(v.is_some().into());
                if let Some(v) = v {
                    t.encode(v, out, budget, handles)?;
                }
            }
            (Inner::Fields(fields), Val::Record(items)) if fields.len() == items.len() => {
                for ((_, t), (_, v)) in fields.iter().zip(items) {
                    t.encode(v, out, budget, handles)?;
                }
            }
            (Inner::Fields(fields), Val::Tuple(items)) if fields.len() == items.len() => {
                for ((_, t), v) in fields.iter().zip(items) {
                    t.encode(v, out, budget, handles)?;
                }
            }
            (
                Inner::Cases {
                    width,
                    cases,
                    index,
                },
                Val::Enum(_) | Val::Variant(..),
            ) => {
                let (name, payload) = match v {
                    Val::Variant(name, payload) => (name, payload),
                    Val::Enum(name) => (name, &None),
                    _ => unreachable!("matched above"),
                };
                budget.spend(*width)?;
                let i = *index.get(name).ok_or_else(unsupported)?;
                out.extend((i as u32).to_le_bytes());
                boxed(&cases[i].1, payload, out, budget)?;
            }
            (Inner::Labels(labels), Val::Flags(set)) => {
                budget.spend(flags(labels.len()))?;
                let mut bits = 0u32;
                for label in set {
                    let i = labels.iter().position(|l| l == label);
                    bits |= 1 << i.ok_or_else(unsupported)?;
                }
                out.extend(bits.to_le_bytes());
            }
            (Inner::Two(arms), Val::Result(v)) => {
                budget.spend(1)?;
                let (tag, payload) = match v {
                    Ok(v) => (0, v),
                    Err(v) => (1, v),
                };
                out.push(tag);
                boxed(&arms[usize::from(tag)], payload, out, budget)?;
            }
            (_, Val::Resource(resource)) => {
                budget.spend(4)?;
                let table = handles.table.as_mut().ok_or_else(unsupported)?;
                let (kind, id) = table.insert(*resource)?;
                out.extend(kind.to_le_bytes());
                out.extend(id.to_le_bytes());
            }
            _ => return Err(unsupported()),
        }
        Ok(())
    }
}

fn flag(input: &mut &[u8]) -> Result<bool, Failure> {
    match wire::take(input) {
        Some([0]) => Ok(false),
        Some([1]) => Ok(true),
        _ => Err(malformed()),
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
