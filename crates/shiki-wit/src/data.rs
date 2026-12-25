//! Values between a caller and this crate, and the form of wire.rs for the
//! component helper.
//!
//! The caller's bytes are those of wire.rs with one difference: the fields of
//! a record have the order of the caller's [`Type`]. A value of a type that
//! no WIT type matches takes no bytes. An integer has the bytes of its width,
//! and `flags` are a `u32` with bit `i` for label `i`. The caller checks
//! nothing. It may stop after [`raw_bytes`], because the budget ends before
//! that.
use super::interface::{Function, Kind, Layout};
use super::{
    Call, Result,
    wire::{self, Side},
};
use shiki_syntax::Width;

/// The bytes of arguments that decide every call under this `transfer_limit`.
/// Four bytes stand for at most one canonical byte, and what the budget does
/// not count is small. `wit_raw` of the C runtime is the same.
pub const fn raw_bytes(transfer: usize) -> usize {
    4 * transfer + (768 << 10)
}

/// The budget is spent, or the arguments end early because they were cut off.
/// [`exceeded`] adds the limit.
#[derive(Debug)]
pub(super) struct TooMuch;

impl std::fmt::Display for TooMuch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("too much WIT data")
    }
}

impl std::error::Error for TooMuch {}

pub(super) fn exceeded(side: Side, limit: usize) -> impl Fn(super::Error) -> super::Error {
    move |e| {
        if e.is::<TooMuch>() {
            wire::too_much_data(side, limit).into()
        } else {
            e
        }
    }
}

/// A type of the caller.
#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Unit,
    Bool,
    Char,
    Int,
    /// Matches the WIT integer of the same width and sign, and no other.
    Fixed(Width),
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
    /// The path of the enum whose cases are the labels, then these.
    Flags(String, Vec<String>),
    /// Matches no WIT type.
    Other,
}

/// What is left of `transfer_limit`, in canonical bytes without padding (ADR 0365),
/// and the session of the resources.
struct Budget(usize, Option<i64>);

/// The bytes of a session, which is a record of one `Int`. The name of the
/// record is that of the caller.
pub(super) const SESSION_BYTES: usize = 8;

pub(super) fn is_session(ty: &Type) -> bool {
    matches!(ty, Type::Record(_, fields) if matches!(&fields[..], [(name, Type::Int)] if name == "session"))
}

/// The session in front of other arguments.
pub(super) fn session(ty: &Type, mut args: &[u8]) -> Option<i64> {
    if !is_session(ty) {
        return None;
    }
    wire::take(&mut args).map(i64::from_le_bytes)
}

/// The fields of a resource, each an `Int`: the session, the number of its
/// type there, and its generation above its slot number.
pub(super) const RESOURCE: [&str; 3] = ["session", "kind", "id"];

impl Budget {
    fn spend(&mut self, n: usize) -> Result<()> {
        self.0 = self.0.checked_sub(n).ok_or(TooMuch)?;
        Ok(())
    }
}

/// The matching of the types with the WIT is complete before this.
pub(super) fn encode(
    f: &Function,
    call: &Call<'_>,
    session: Option<i64>,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut budget = Budget(limit, session);
    let mut input = call.args;
    for (p, ty) in f.params.iter().zip(call.params) {
        p.ty.encode(ty, &mut input, &mut out, &mut budget)
            .map_err(exceeded(Side::Input, limit))?;
    }
    Ok(out)
}

pub(super) fn decode(
    f: &Function,
    ty: Option<&Type>,
    mut bytes: &[u8],
    session: Option<i64>,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if let (Some(layout), Some(ty)) = (&f.output, ty) {
        layout
            .decode(ty, &mut bytes, &mut out, &mut Budget(limit, session))
            .map_err(exceeded(Side::Output, limit))?;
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
    wire::take(input).ok_or_else(|| TooMuch.into())
}

pub(super) fn arg_size(input: &mut &[u8]) -> Result<usize> {
    Ok(u32::from_le_bytes(arg(input)?) as usize)
}

pub(super) fn arg_bytes<'a>(input: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (head, tail) = input.split_at_checked(n).ok_or(TooMuch)?;
    *input = tail;
    Ok(head)
}

/// The bits of `flags` that have a label. The Canonical ABI ignores the others.
pub(super) fn labelled(bits: u32, labels: usize) -> u32 {
    let known = 1u64.checked_shl(labels as u32).map_or(u64::MAX, |n| n - 1);
    bits & known as u32
}

/// The caller's value may have no other bits.
pub(super) fn arg_flags(input: &mut &[u8], labels: usize) -> Result<u32> {
    let bits = u32::from_le_bytes(arg(input)?);
    if labelled(bits, labels) != bits {
        return Err("invalid WIT flags input".into());
    }
    Ok(bits)
}

fn width_bytes(w: Width) -> usize {
    match w {
        Width::U8 | Width::I8 => 1,
        Width::U16 | Width::I16 => 2,
        Width::U32 | Width::I32 => 4,
        Width::U64 => 8,
        Width::U128 | Width::I128 => 16,
    }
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
        Type::Char | Type::F32 | Type::Flags(..) => drop(pass(4)),
        Type::Fixed(w) => drop(pass(width_bytes(*w))),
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
            (Kind::Fixed(_), _) => {
                budget.spend(self.size)?;
                out.extend(arg_bytes(input, self.size)?);
            }
            // The size in memory is 1, 2 or 4 by the number of labels.
            (Kind::Flags(_, cases), _) => {
                budget.spend(self.size)?;
                out.extend(arg_flags(input, cases.len())?.to_le_bytes());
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
                    return Err(TooMuch.into());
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
            (Kind::Resource { .. }, Type::Record(_, types)) => {
                budget.spend(4)?;
                let mut parts = [0; 3];
                for (name, _) in types {
                    let i = RESOURCE.iter().position(|n| n == name);
                    parts[i.expect("checked WIT resource")] = i64::from_le_bytes(arg(input)?);
                }
                let [session, kind, id] = parts;
                if Some(session) != budget.1 {
                    return Err("WIT resource belongs to another session".into());
                }
                let kind = u32::try_from(kind).map_err(|_| "invalid WIT resource")?;
                out.extend(kind.to_le_bytes());
                out.extend(id.to_le_bytes());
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
            (Kind::Fixed(_), _) => {
                budget.spend(self.size)?;
                let (value, tail) = input.split_at_checked(self.size).ok_or_else(malformed)?;
                *input = tail;
                out.extend(value);
            }
            (Kind::Flags(_, cases), _) => {
                budget.spend(self.size)?;
                let bits = u32::from_le_bytes(take(input)?);
                if labelled(bits, cases.len()) != bits {
                    return Err(malformed());
                }
                out.extend(bits.to_le_bytes());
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
            (Kind::Resource { .. }, Type::Record(_, types)) => {
                budget.spend(4)?;
                let kind = i64::from(u32::from_le_bytes(take(input)?));
                let id = i64::from_le_bytes(take(input)?);
                let parts = [budget.1.ok_or_else(mismatch)?, kind, id];
                for (name, _) in types {
                    let i = RESOURCE.iter().position(|n| n == name);
                    out.extend(parts[i.expect("checked WIT resource")].to_le_bytes());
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

    const LIMIT: usize = wire::Limits::DEFAULT.transfer;

    fn encode(f: &Function, call: &Call<'_>) -> Result<Vec<u8>> {
        super::encode(f, call, None, LIMIT)
    }

    fn decode(f: &Function, ty: Option<&Type>, bytes: &[u8]) -> Result<Vec<u8>> {
        super::decode(f, ty, bytes, None, LIMIT)
    }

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
            assert_eq!(e.to_string(), wire::too_much_data(Side::Input, LIMIT));
        }
        assert!(!f.params[0].ty.matches(&inner(false)));
        assert!(!f.params[0].ty.matches(&Type::Other));
    }

    /// Integers have the bytes of their width. `flags` are a `u32` but count
    /// as their canonical size, and bits without a label are refused.
    #[test]
    fn integers_and_flags() {
        let interface = Interface::parse(
            "package a:b; world w {
                flags few { a, b, c }
                flags all { l0, l1, l2, l3, l4, l5, l6, l7, l8, l9, l10, l11, l12, l13, l14, l15,
                    l16, l17, l18, l19, l20, l21, l22, l23, l24, l25, l26, l27, l28, l29, l30, l31 }
                record r { x: s16, set: few, y: u64 }
                export f: func(x: r) -> r;
                export g: func(x: all) -> all;
                export h: func(x: list<few>);
            }",
        )
        .unwrap();
        let few = || {
            let labels = ["A", "B", "C"].map(String::from);
            Type::Flags("m::Few".into(), labels.into())
        };
        let record = Type::Record(
            "R".into(),
            vec![
                ("y".into(), Type::Fixed(Width::U64)),
                ("set".into(), few()),
                ("x".into(), Type::Fixed(Width::I16)),
            ],
        );
        let find = |name: &str| interface.functions.iter().find(|f| f.name == name).unwrap();
        let f = find("f");
        let ty = &f.params[0].ty;
        assert!(ty.matches(&record));
        let Type::Record(_, fields) = &record else {
            unreachable!()
        };
        for (i, other) in [
            (0, Type::Int),
            (2, Type::Fixed(Width::U16)),
            (
                1,
                Type::Flags("m::Few".into(), vec!["A".into(), "B".into()]),
            ),
            (
                1,
                Type::Flags("m::Other".into(), ["A", "B", "C"].map(String::from).into()),
            ),
        ] {
            let mut fields = fields.clone();
            fields[i].1 = other;
            assert!(!ty.matches(&Type::Record("R".into(), fields)), "{i}");
        }
        fn call<'a>(params: &'a [Type], args: &'a [u8]) -> Call<'a> {
            Call {
                world: "a:b/w",
                function: "f",
                params,
                result: None,
                args,
            }
        }
        let raw = |bits: u32| {
            [
                &u64::MAX.to_le_bytes()[..],
                &bits.to_le_bytes(),
                &(-2i16).to_le_bytes(),
            ]
            .concat()
        };
        let sent = |bits: u32| {
            [
                &(-2i16).to_le_bytes()[..],
                &bits.to_le_bytes(),
                &u64::MAX.to_le_bytes(),
            ]
            .concat()
        };
        let params = [record.clone()];
        assert_eq!(encode(f, &call(&params, &raw(5))).unwrap(), sent(5));
        assert_eq!(decode(f, Some(&record), &sent(5)).unwrap(), raw(5));
        let e = encode(f, &call(&params, &raw(8))).unwrap_err();
        assert_eq!(e.to_string(), "invalid WIT flags input");
        let e = decode(f, Some(&record), &sent(8)).unwrap_err();
        assert_eq!(e.to_string(), malformed().to_string());

        let g = find("g");
        let all = Type::Flags("All".into(), (0..32).map(|i| format!("L{i}")).collect());
        assert!(g.params[0].ty.matches(&all));
        let bits = u32::MAX.to_le_bytes();
        assert_eq!(encode(g, &call(&[all], &bits)).unwrap(), bits);

        // 8 bytes for the list and one for each item.
        let list = [Type::List(Box::new(few()))];
        for (n, fits) in [(LIMIT - 8, true), (LIMIT - 7, false)] {
            let mut raw = (n as u32).to_le_bytes().to_vec();
            raw.extend(5u32.to_le_bytes().repeat(n));
            assert_eq!(encode(find("h"), &call(&list, &raw)).is_ok(), fits, "{n}");
        }
    }
}
