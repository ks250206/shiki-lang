//! Interpreter values as the bytes of `shiki-wit`, which checks them.
use super::{Result, Shape, Value};
use crate::value::{EnumLayout, EnumSet};
use shiki_syntax::{Dtype, Fixed, Literal, Span, TUPLE, Width};
use shiki_wit::Type;
use std::sync::Arc;

pub(super) fn describe(shape: &Shape) -> Type {
    match shape {
        Shape::Unit => Type::Unit,
        Shape::Bool => Type::Bool,
        Shape::Char => Type::Char,
        Shape::Int => Type::Int,
        Shape::Fixed(w) => Type::Fixed(*w),
        Shape::Float => Type::Float,
        Shape::F32 => Type::F32,
        Shape::Text => Type::Text,
        Shape::Array(t) => Type::List(Box::new(describe(t))),
        Shape::Maybe(t) => Type::Maybe(Box::new(describe(t))),
        Shape::Tuple(items) => Type::Tuple(items.iter().map(describe).collect()),
        Shape::Result(ok, err) => Type::Result(Box::new(describe(ok)), Box::new(describe(err))),
        Shape::Record(path, fields, _) => Type::Record(
            path.clone(),
            fields
                .iter()
                .map(|(name, t)| (name.clone(), describe(t)))
                .collect(),
        ),
        Shape::Variants(path, tags, wire) => {
            let case = |tag: &String| {
                let payload = match tags.get(tag).map(Vec::as_slice) {
                    Some([]) => None,
                    Some([t]) => Some(describe(t)),
                    _ => Some(Type::Other),
                };
                (crate::codec::short(tag).to_owned(), payload)
            };
            Type::Variant(path.clone(), wire.order.iter().map(case).collect())
        }
        Shape::EnumSet(path, tags) => Type::Flags(
            path.clone(),
            tags.iter()
                .map(|tag| crate::codec::short(tag).to_owned())
                .collect(),
        ),
        _ => Type::Other,
    }
}

fn put_fixed(value: Fixed, out: &mut Vec<u8>) {
    match value {
        Fixed::U8(v) => out.extend(v.to_le_bytes()),
        Fixed::U16(v) => out.extend(v.to_le_bytes()),
        Fixed::U32(v) => out.extend(v.to_le_bytes()),
        Fixed::U64(v) => out.extend(v.to_le_bytes()),
        Fixed::U128(v) => out.extend(v.to_le_bytes()),
        Fixed::I8(v) => out.extend(v.to_le_bytes()),
        Fixed::I16(v) => out.extend(v.to_le_bytes()),
        Fixed::I32(v) => out.extend(v.to_le_bytes()),
        Fixed::I128(v) => out.extend(v.to_le_bytes()),
    }
}

fn take_fixed(width: Width, input: &mut &[u8]) -> Result<Fixed> {
    Ok(match width {
        Width::U8 => Fixed::U8(u8::from_le_bytes(next(input)?)),
        Width::U16 => Fixed::U16(u16::from_le_bytes(next(input)?)),
        Width::U32 => Fixed::U32(u32::from_le_bytes(next(input)?)),
        Width::U64 => Fixed::U64(u64::from_le_bytes(next(input)?)),
        Width::U128 => Fixed::U128(u128::from_le_bytes(next(input)?)),
        Width::I8 => Fixed::I8(i8::from_le_bytes(next(input)?)),
        Width::I16 => Fixed::I16(i16::from_le_bytes(next(input)?)),
        Width::I32 => Fixed::I32(i32::from_le_bytes(next(input)?)),
        Width::I128 => Fixed::I128(i128::from_le_bytes(next(input)?)),
    })
}

/// Stops after `most` bytes. More cannot change the answer then.
pub(super) fn encode(shapes: &[Shape], args: &[Value], most: usize) -> Result<Vec<u8>> {
    if shapes.len() != args.len() {
        return Err("expected one WIT schema for each argument".into());
    }
    let mut out = Vec::new();
    for (shape, arg) in shapes.iter().zip(args) {
        put(shape, arg, &mut out, most)?;
    }
    Ok(out)
}

/// The checker derives the shape from the type of the value, so a value that
/// does not fit is a defect of the interpreter. Bytes left out in silence would
/// shift everything after them.
fn put(shape: &Shape, value: &Value, out: &mut Vec<u8>, most: usize) -> Result<()> {
    if out.len() >= most {
        return Ok(());
    }
    let unexpected = || -> super::super::Error {
        format!(
            "internal error: WIT argument is not a {:?}",
            describe(shape)
        )
        .into()
    };
    let all = |shapes: &[Shape], items: &[Value], out: &mut Vec<u8>| {
        if shapes.len() != items.len() {
            return Err(unexpected());
        }
        shapes
            .iter()
            .zip(items)
            .try_for_each(|(t, v)| put(t, v, out, most))
    };
    match (shape, value) {
        (Shape::Unit, Value::Lit(Literal::Unit)) => {}
        (Shape::Bool, Value::Lit(Literal::Bool(v))) => out.push(u8::from(*v)),
        (Shape::Char, Value::Lit(Literal::Char(v))) => out.extend(u32::from(*v).to_le_bytes()),
        (Shape::Int, Value::Lit(Literal::Int(v))) => out.extend(v.to_le_bytes()),
        (Shape::Fixed(w), Value::Lit(Literal::Fixed(v))) if v.width() == *w => {
            put_fixed(**v, out);
        }
        // WIT has at most 32 labels, so a larger set matches no type.
        (Shape::EnumSet(..), Value::EnumSet(set)) => {
            let bits = set.words.first().map_or(0, |w| *w as u32);
            out.extend(bits.to_le_bytes());
        }
        (Shape::Float, Value::Lit(Literal::Float(v))) => out.extend(v.to_le_bytes()),
        (Shape::F32, Value::Lit(Literal::Narrow(Dtype::F32, v))) => {
            out.extend((*v as f32).to_le_bytes());
        }
        (Shape::Text, Value::Lit(Literal::String(s))) => {
            count(s.len(), out);
            out.extend(&s.as_bytes()[..s.len().min(most)]);
        }
        (Shape::Array(t), Value::Array(values, _)) => {
            count(values.len(), out);
            for v in values.iter() {
                if out.len() >= most {
                    return Ok(());
                }
                put(t, v, out, most)?;
            }
        }
        (Shape::Maybe(t), Value::Variant(tag, items, _)) => {
            let some = tag == "Some";
            if !some && tag != "None" {
                return Err(unexpected());
            }
            out.push(u8::from(some));
            all(
                if some {
                    std::slice::from_ref(&**t)
                } else {
                    &[]
                },
                items,
                out,
            )?;
        }
        (Shape::Tuple(shapes), Value::Variant(tag, items, _)) if tag == TUPLE => {
            all(shapes, items, out)?;
        }
        (Shape::Result(ok, err), Value::Variant(tag, items, _)) => {
            let shape = match tag.as_str() {
                "Ok" => ok,
                "Err" => err,
                _ => return Err(unexpected()),
            };
            out.push(u8::from(tag == "Err"));
            all(std::slice::from_ref(&**shape), items, out)?;
        }
        (Shape::Record(_, fields, _), Value::Record(_, values, _)) => {
            for (name, t) in fields {
                put(t, values.get(name).ok_or_else(unexpected)?, out, most)?;
            }
        }
        (Shape::Variants(_, tags, wire), Value::Variant(tag, items, _)) => {
            let short = crate::codec::short(tag);
            let index = wire
                .order
                .iter()
                .position(|t| crate::codec::short(t) == short)
                .ok_or_else(unexpected)?;
            count(index, out);
            let shapes = tags.get(&wire.order[index]).ok_or_else(unexpected)?;
            all(shapes, items, out)?;
        }
        // They are `Type::Other`, which takes no bytes. No WIT type matches
        // them, so nothing reads the arguments.
        (
            Shape::Map(_)
            | Shape::Quantity { .. }
            | Shape::EnumMap(..)
            | Shape::Custom { .. }
            | Shape::Ref(_)
            | Shape::Witnessed,
            _,
        ) => {}
        _ => return Err(unexpected()),
    }
    Ok(())
}

fn count(n: usize, out: &mut Vec<u8>) {
    out.extend(u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
}

/// `bytes` match the description of the shape.
pub(super) fn decode(shape: Option<&Shape>, mut bytes: &[u8]) -> Result<Value> {
    match shape {
        Some(shape) => take(shape, &mut bytes),
        None => Ok(Value::Lit(Literal::Unit)),
    }
}

fn next<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    let (head, tail) = input.split_first_chunk().ok_or("missing WIT result")?;
    *input = tail;
    Ok(*head)
}

fn size(input: &mut &[u8]) -> Result<usize> {
    Ok(u32::from_le_bytes(next(input)?) as usize)
}

fn take(shape: &Shape, input: &mut &[u8]) -> Result<Value> {
    let span = Span::default();
    let variant = |tag: &str, items| Value::variant(tag, items, span).map_err(|e| e.message);
    Ok(match shape {
        Shape::Unit => Value::Lit(Literal::Unit),
        Shape::Bool => Value::Lit(Literal::Bool(next(input)? == [1])),
        Shape::Char => {
            let c = char::from_u32(u32::from_le_bytes(next(input)?));
            Value::Lit(Literal::Char(c.ok_or("invalid WIT char")?))
        }
        Shape::Int => Value::Lit(Literal::Int(i64::from_le_bytes(next(input)?))),
        Shape::Fixed(w) => Value::Lit(Literal::Fixed(Box::new(take_fixed(*w, input)?))),
        Shape::EnumSet(name, tags) => {
            let bits = u32::from_le_bytes(next(input)?);
            let mut set = EnumSet::empty(EnumLayout::new(name.as_str(), tags.clone()));
            for index in (0..tags.len().min(32)).filter(|i| bits >> i & 1 == 1) {
                set.set_bit(index);
            }
            Value::EnumSet(Arc::new(set))
        }
        Shape::Float => Value::Lit(Literal::Float(f64::from_le_bytes(next(input)?))),
        Shape::F32 => {
            let v = f32::from_le_bytes(next(input)?);
            Value::Lit(Literal::Narrow(Dtype::F32, v.into()))
        }
        Shape::Text => {
            let n = size(input)?;
            let (text, tail) = input.split_at_checked(n).ok_or("missing WIT result")?;
            *input = tail;
            Value::Lit(Literal::String(
                std::str::from_utf8(text)?.to_owned().into(),
            ))
        }
        Shape::Array(t) => {
            let values = (0..size(input)?)
                .map(|_| take(t, input))
                .collect::<Result<Vec<_>>>()?;
            Value::array(values, span).map_err(|e| e.message)?
        }
        Shape::Maybe(t) => match next(input)? {
            [0] => variant("None", vec![])?,
            _ => variant("Some", vec![take(t, input)?])?,
        },
        Shape::Tuple(shapes) => {
            let values = shapes
                .iter()
                .map(|t| take(t, input))
                .collect::<Result<Vec<_>>>()?;
            variant(TUPLE, values)?
        }
        Shape::Result(ok, err) => match next(input)? {
            [0] => variant("Ok", vec![take(ok, input)?])?,
            _ => variant("Err", vec![take(err, input)?])?,
        },
        Shape::Record(name, fields, _) => {
            let values = fields
                .iter()
                .map(|(name, t)| Ok((name.clone(), take(t, input)?)))
                .collect::<Result<_>>()?;
            Value::record(name, values, span).map_err(|e| e.message)?
        }
        Shape::Variants(_, tags, wire) => {
            let tag = wire.order.get(size(input)?).ok_or("invalid WIT variant")?;
            let values = tags[tag]
                .iter()
                .map(|t| take(t, input))
                .collect::<Result<Vec<_>>>()?;
            variant(tag, values)?
        }
        _ => return Err("WIT type mismatch".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(shapes: &[Shape], args: &[Value]) -> Result<Vec<u8>> {
        super::encode(shapes, args, 1 << 20)
    }

    #[test]
    fn a_value_that_does_not_fit_its_shape_is_an_error() {
        let int = || Value::Lit(Literal::Int(7));
        let ok = encode(
            &[Shape::Int, Shape::Text],
            &[int(), Value::Lit(Literal::String("a".into()))],
        );
        assert_eq!(ok.unwrap(), b"\x07\0\0\0\0\0\0\0\x01\0\0\0a");
        let maybe = |tag: &str, items| Value::Variant(tag.into(), items, Default::default());
        let some = Shape::Maybe(Box::new(Shape::Int));
        for (shape, value) in [
            // The placeholder that a skipped field once had.
            (Shape::Bool, int()),
            (Shape::Unit, int()),
            (Shape::Text, int()),
            (Shape::Array(Box::new(Shape::Int)), int()),
            (Shape::Int, Value::Lit(Literal::Bool(true))),
            (Shape::Tuple(vec![Shape::Int]), int()),
            (
                Shape::Maybe(Box::new(Shape::Bool)),
                maybe("Some", vec![int()].into()),
            ),
        ] {
            let e = encode(&[shape], &[value]).unwrap_err().to_string();
            assert!(
                e.starts_with("internal error: WIT argument is not a "),
                "{e}"
            );
        }
        for value in [
            maybe("Some", vec![].into()),
            maybe("None", vec![int()].into()),
            maybe("Ok", vec![int()].into()),
        ] {
            assert!(encode(std::slice::from_ref(&some), &[value]).is_err());
        }
        assert!(encode(&[], &[int()]).is_err());
        // Without a WIT form the type check fails, so no bytes are needed.
        assert_eq!(encode(&[Shape::Witnessed], &[int()]).unwrap(), b"");
    }
}
