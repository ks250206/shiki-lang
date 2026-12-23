//! Values between a caller and this crate, and the form of wire.rs for the
//! component helper.
//!
//! The caller's bytes are those of wire.rs with one difference: the fields of
//! a record have the order of the caller's [`Type`]. A value of a type that
//! no WIT type matches takes no bytes. The caller checks nothing. It may stop
//! after [`RAW_BYTES`], because the budget ends before that.
use super::interface::{Function, Kind, Layout};
use super::{Call, Result, wire};

/// Four bytes stand for at most one canonical byte, and what the budget does
/// not count is small.
pub const RAW_BYTES: usize = 1 << 20;

/// A type of the caller.
#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Unit,
    Bool,
    Char,
    Int,
    Float,
    F32,
    Text,
    List(Box<Self>),
    Maybe(Box<Self>),
    Tuple(Vec<Self>),
    Result(Box<Self>, Box<Self>),
    /// The path of the type, then the fields.
    Record(String, Vec<(String, Self)>),
    /// The path of the type, then the cases in their order.
    Variant(String, Vec<(String, Option<Self>)>),
    /// Matches no WIT type.
    Other,
}

/// What is left of the 64 KiB, in canonical bytes without padding (ADR 0365).
struct Budget(usize);

impl Budget {
    fn spend(&mut self, n: usize) -> Result<()> {
        self.0 = self.0.checked_sub(n).ok_or(wire::TOO_MUCH_DATA)?;
        Ok(())
    }
}

/// The matching of the types with the WIT is complete before this.
pub(super) fn encode(f: &Function, call: &Call<'_>) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut budget = Budget(wire::DATA_BYTES);
    let mut input = call.args;
    for (p, ty) in f.params.iter().zip(call.params) {
        p.ty.encode(ty, &mut input, &mut out, &mut budget)?;
    }
    Ok(out)
}

pub(super) fn decode(f: &Function, ty: Option<&Type>, mut bytes: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if let (Some(layout), Some(ty)) = (&f.output, ty) {
        layout.decode(ty, &mut bytes, &mut out, &mut Budget(wire::DATA_BYTES))?;
    }
    if !bytes.is_empty() {
        return Err(malformed());
    }
    Ok(out)
}

fn malformed() -> super::Error {
    "malformed value from the WIT component helper".into()
}

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    wire::take(input).ok_or_else(malformed)
}

/// Arguments end early only if they are too long.
pub(super) fn arg<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    wire::take(input).ok_or_else(|| wire::TOO_MUCH_DATA.into())
}

pub(super) fn arg_size(input: &mut &[u8]) -> Result<usize> {
    Ok(u32::from_le_bytes(arg(input)?) as usize)
}

pub(super) fn arg_bytes<'a>(input: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (head, tail) = input.split_at_checked(n).ok_or(wire::TOO_MUCH_DATA)?;
    *input = tail;
    Ok(head)
}

pub(super) fn finite(v: f64) -> Result<f64> {
    if v.is_finite() {
        Ok(v)
    } else {
        Err("non-finite WIT float".into())
    }
}

/// Passes over a value. An early end leaves nothing.
fn skip(ty: &Type, input: &mut &[u8]) {
    let mut pass = |n: usize| {
        let (head, tail) = input.split_at(n.min(input.len()));
        *input = tail;
        let mut word = [0; 4];
        word[..head.len().min(4)].copy_from_slice(&head[..head.len().min(4)]);
        u32::from_le_bytes(word) as usize
    };
    match ty {
        Type::Unit | Type::Other => {}
        Type::Bool => drop(pass(1)),
        Type::Char | Type::F32 => drop(pass(4)),
        Type::Int | Type::Float => drop(pass(8)),
        Type::Text => {
            let n = pass(4);
            pass(n);
        }
        Type::List(item) => {
            // Every element has at least one byte.
            for _ in 0..pass(4) {
                if input.is_empty() {
                    break;
                }
                skip(item, input);
            }
        }
        Type::Maybe(item) => {
            if pass(1) == 1 {
                skip(item, input);
            }
        }
        Type::Tuple(items) => items.iter().for_each(|t| skip(t, input)),
        Type::Result(ok, err) => skip(if pass(1) == 0 { ok } else { err }, input),
        Type::Record(_, fields) => fields.iter().for_each(|(_, t)| skip(t, input)),
        Type::Variant(_, cases) => {
            if let Some((_, Some(t))) = cases.get(pass(4)) {
                skip(t, input);
            }
        }
    }
}

/// The type and the bytes of each argument field, in the order of the WIT.
pub(super) fn arg_fields<'t, 'a>(
    fields: &[super::interface::Field],
    types: &'t [(String, Type)],
    input: &mut &'a [u8],
) -> Vec<(&'t Type, &'a [u8])> {
    let parts: Vec<_> = types
        .iter()
        .map(|(_, ty)| {
            let start = *input;
            skip(ty, input);
            (ty, &start[..start.len() - input.len()])
        })
        .collect();
    fields.iter().map(|f| parts[position(types, f)]).collect()
}

fn position(types: &[(String, Type)], field: &super::interface::Field) -> usize {
    types
        .iter()
        .position(|(name, _)| *name == field.name)
        .expect("checked WIT record")
}

/// Appends the fields, which come in the order of the WIT, in that of the
/// type.
pub(super) fn put_fields(
    fields: &[super::interface::Field],
    types: &[(String, Type)],
    out: &mut Vec<u8>,
    mut put: impl FnMut(&super::interface::Field, &Type, &mut Vec<u8>) -> Result<()>,
) -> Result<()> {
    let mut parts = vec![Vec::new(); types.len()];
    for f in fields {
        let i = position(types, f);
        put(f, &types[i].1, &mut parts[i])?;
    }
    out.extend(parts.into_iter().flatten());
    Ok(())
}

pub(super) fn mismatch() -> super::Error {
    "WIT type mismatch".into()
}

impl Layout {
    fn encode(
        &self,
        ty: &Type,
        input: &mut &[u8],
        out: &mut Vec<u8>,
        budget: &mut Budget,
    ) -> Result<()> {
        match (&self.kind, ty) {
            (Kind::Bool, _) => {
                budget.spend(1)?;
                out.extend(arg::<1>(input)?);
            }
            (Kind::Char, _) => {
                budget.spend(4)?;
                out.extend(arg::<4>(input)?);
            }
            (Kind::Int, _) => {
                budget.spend(8)?;
                out.extend(arg::<8>(input)?);
            }
            (Kind::Float, _) => {
                budget.spend(8)?;
                out.extend(finite(f64::from_le_bytes(arg(input)?))?.to_le_bytes());
            }
            (Kind::F32, _) => {
                budget.spend(4)?;
                let v = f32::from_le_bytes(arg(input)?);
                finite(v.into())?;
                out.extend(v.to_le_bytes());
            }
            (Kind::Text, _) => {
                budget.spend(8)?;
                let n = arg_size(input)?;
                budget.spend(n)?;
                out.extend((n as u32).to_le_bytes());
                out.extend(arg_bytes(input, n)?);
            }
            (Kind::List(t), Type::List(item)) => {
                budget.spend(8)?;
                let n = arg_size(input)?;
                // Each element has at least one byte.
                if n > budget.0 {
                    return Err(wire::TOO_MUCH_DATA.into());
                }
                out.extend((n as u32).to_le_bytes());
                for _ in 0..n {
                    t.encode(item, input, out, budget)?;
                }
            }
            (Kind::Maybe(t), Type::Maybe(item)) => {
                budget.spend(1)?;
                let [some] = arg(input)?;
                out.push(some);
                if some == 1 {
                    t.encode(item, input, out, budget)?;
                }
            }
            (Kind::Tuple(items), Type::Tuple(types)) => {
                for ((_, t), ty) in items.iter().zip(types) {
                    t.encode(ty, input, out, budget)?;
                }
            }
            (Kind::Result { ok, err, .. }, Type::Result(ok_ty, err_ty)) => {
                budget.spend(1)?;
                let [code] = arg(input)?;
                out.push(code);
                let (arm, ty) = if code == 0 {
                    (ok, ok_ty)
                } else {
                    (err, err_ty)
                };
                if let Some(t) = arm {
                    t.encode(ty, input, out, budget)?;
                }
            }
            (Kind::Record(_, fields), Type::Record(_, types)) => {
                for (f, (ty, mut part)) in fields.iter().zip(arg_fields(fields, types, input)) {
                    f.ty.encode(ty, &mut part, out, budget)?;
                }
            }
            (
                Kind::Variant {
                    disc_size, cases, ..
                },
                Type::Variant(_, tags),
            ) => {
                budget.spend(*disc_size)?;
                let index = arg_size(input)?;
                out.extend((index as u32).to_le_bytes());
                let case = cases.get(index).ok_or("invalid WIT variant input")?;
                if let (Some(t), (_, Some(ty))) = (&case.ty, &tags[index]) {
                    t.encode(ty, input, out, budget)?;
                }
            }
            _ => return Err(mismatch()),
        }
        Ok(())
    }

    fn decode(
        &self,
        ty: &Type,
        input: &mut &[u8],
        out: &mut Vec<u8>,
        budget: &mut Budget,
    ) -> Result<()> {
        match (&self.kind, ty) {
            (Kind::Bool, _) => {
                budget.spend(1)?;
                out.push(flag(input)?.into());
            }
            (Kind::Char, _) => {
                budget.spend(4)?;
                let c = char::from_u32(u32::from_le_bytes(take(input)?));
                out.extend(u32::from(c.ok_or("invalid WIT char")?).to_le_bytes());
            }
            (Kind::Int, _) => {
                budget.spend(8)?;
                out.extend(take::<8>(input)?);
            }
            (Kind::Float, _) => {
                budget.spend(8)?;
                out.extend(finite(f64::from_le_bytes(take(input)?))?.to_le_bytes());
            }
            (Kind::F32, _) => {
                budget.spend(4)?;
                let v = f32::from_le_bytes(take(input)?);
                finite(v.into())?;
                out.extend(v.to_le_bytes());
            }
            (Kind::Text, _) => {
                let text = wire::text(input).ok_or_else(malformed)?;
                budget.spend(8)?;
                budget.spend(text.len())?;
                put_text(text, out);
            }
            (Kind::List(t), Type::List(item)) => {
                budget.spend(8)?;
                let n = wire::count(input).ok_or_else(malformed)?;
                out.extend((n as u32).to_le_bytes());
                for _ in 0..n {
                    t.decode(item, input, out, budget)?;
                }
            }
            (Kind::Maybe(t), Type::Maybe(item)) => {
                budget.spend(1)?;
                let some = flag(input)?;
                out.push(some.into());
                if some {
                    t.decode(item, input, out, budget)?;
                }
            }
            (Kind::Tuple(items), Type::Tuple(types)) => {
                for ((_, t), ty) in items.iter().zip(types) {
                    t.decode(ty, input, out, budget)?;
                }
            }
            (Kind::Result { ok, err, .. }, Type::Result(ok_ty, err_ty)) => {
                budget.spend(1)?;
                let failed = flag(input)?;
                out.push(failed.into());
                let (arm, ty) = if failed { (err, err_ty) } else { (ok, ok_ty) };
                if let Some(t) = arm {
                    t.decode(ty, input, out, budget)?;
                }
            }
            (Kind::Record(_, fields), Type::Record(_, types)) => {
                put_fields(fields, types, out, |f, ty, out| {
                    f.ty.decode(ty, input, out, budget)
                })?;
            }
            (
                Kind::Variant {
                    disc_size, cases, ..
                },
                Type::Variant(_, tags),
            ) => {
                budget.spend(*disc_size)?;
                let index = u32::from_le_bytes(take(input)?);
                let case = cases.get(index as usize).ok_or("invalid WIT variant")?;
                out.extend(index.to_le_bytes());
                if let (Some(t), (_, Some(ty))) = (&case.ty, &tags[index as usize]) {
                    t.decode(ty, input, out, budget)?;
                }
            }
            _ => return Err(mismatch()),
        }
        Ok(())
    }
}

pub(super) fn put_text(text: &str, out: &mut Vec<u8>) {
    out.extend((text.len() as u32).to_le_bytes());
    out.extend(text.as_bytes());
}

fn flag(input: &mut &[u8]) -> Result<bool> {
    match take(input)? {
        [0] => Ok(false),
        [1] => Ok(true),
        _ => Err(malformed()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Interface;

    const WORLD: &str = "package a:b; world w {
        record inner { n: s64, ok: bool }
        record outer { b: string, a: inner, c: list<inner> }
        export f: func(x: outer) -> outer;
    }";

    fn inner(flipped: bool) -> Type {
        let mut fields = vec![("n".into(), Type::Int), ("ok".into(), Type::Bool)];
        if flipped {
            fields.reverse();
        }
        Type::Record("m::Inner".into(), fields)
    }

    /// A Shiki struct may list its fields in another order than the WIT.
    #[test]
    fn fields_change_their_order() {
        let interface = Interface::parse(WORLD).unwrap();
        let f = &interface.functions[0];
        let ty = Type::Record(
            "Outer".into(),
            vec![
                ("a".into(), inner(true)),
                ("b".into(), Type::Text),
                ("c".into(), Type::List(Box::new(inner(true)))),
            ],
        );
        assert!(f.params[0].ty.matches(&ty));
        let mut raw = vec![1];
        raw.extend(7i64.to_le_bytes());
        put_text("xy", &mut raw);
        raw.extend(1u32.to_le_bytes());
        raw.push(0);
        raw.extend(9i64.to_le_bytes());
        let mut sent = Vec::new();
        put_text("xy", &mut sent);
        sent.extend(7i64.to_le_bytes());
        sent.push(1);
        sent.extend(1u32.to_le_bytes());
        sent.extend(9i64.to_le_bytes());
        sent.push(0);
        let params = [ty];
        let call = |args| Call {
            world: "a:b/w",
            function: "f",
            params: &params,
            result: Some(&params[0]),
            args,
        };
        assert_eq!(encode(f, &call(&raw)).unwrap(), sent);
        assert_eq!(decode(f, Some(&params[0]), &sent).unwrap(), raw);
        // Arguments that were cut off are too long by definition.
        for n in 0..raw.len() {
            let e = encode(f, &call(&raw[..n])).unwrap_err();
            assert_eq!(e.to_string(), wire::TOO_MUCH_DATA);
        }
        assert!(!f.params[0].ty.matches(&inner(false)));
        assert!(!f.params[0].ty.matches(&Type::Other));
    }
}
