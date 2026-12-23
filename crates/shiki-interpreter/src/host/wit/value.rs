//! Interpreter values as the bytes of `shiki-wit`, which checks them.
use super::{Result, Shape, Value};
use shiki_syntax::{Dtype, Literal, Span, TUPLE};
use shiki_wit::{RAW_BYTES, Type};

pub(super) fn describe(shape: &Shape) -> Type {
    match shape {
        Shape::Unit => Type::Unit,
        Shape::Bool => Type::Bool,
        Shape::Char => Type::Char,
        Shape::Int => Type::Int,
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
        _ => Type::Other,
    }
}

/// Stops when more bytes cannot change the answer.
pub(super) fn encode(shapes: &[Shape], args: &[Value]) -> Vec<u8> {
    let mut out = Vec::new();
    for (shape, arg) in shapes.iter().zip(args) {
        put(shape, arg, &mut out);
    }
    out
}

fn put(shape: &Shape, value: &Value, out: &mut Vec<u8>) {
    if out.len() >= RAW_BYTES {
        return;
    }
    match (shape, value) {
        (Shape::Bool, Value::Lit(Literal::Bool(v))) => out.push(u8::from(*v)),
        (Shape::Char, Value::Lit(Literal::Char(v))) => out.extend(u32::from(*v).to_le_bytes()),
        (Shape::Int, Value::Lit(Literal::Int(v))) => out.extend(v.to_le_bytes()),
        (Shape::Float, Value::Lit(Literal::Float(v))) => out.extend(v.to_le_bytes()),
        (Shape::F32, Value::Lit(Literal::Narrow(Dtype::F32, v))) => {
            out.extend((*v as f32).to_le_bytes());
        }
        (Shape::Text, Value::Lit(Literal::String(s))) => {
            count(s.len(), out);
            out.extend(&s.as_bytes()[..s.len().min(RAW_BYTES)]);
        }
        (Shape::Array(t), Value::Array(values, _)) => {
            count(values.len(), out);
            for v in values.iter() {
                if out.len() >= RAW_BYTES {
                    return;
                }
                put(t, v, out);
            }
        }
        (Shape::Maybe(t), Value::Variant(_, items, _)) => {
            out.push(u8::from(!items.is_empty()));
            if let Some(v) = items.first() {
                put(t, v, out);
            }
        }
        (Shape::Tuple(shapes), Value::Variant(_, items, _)) => {
            for (t, v) in shapes.iter().zip(items.iter()) {
                put(t, v, out);
            }
        }
        (Shape::Result(ok, err), Value::Variant(tag, items, _)) => {
            out.push(u8::from(tag == "Err"));
            put(if tag == "Err" { err } else { ok }, &items[0], out);
        }
        (Shape::Record(_, fields, _), Value::Record(_, values, _)) => {
            for (name, t) in fields {
                put(t, &values[name], out);
            }
        }
        (Shape::Variants(_, tags, wire), Value::Variant(tag, items, _)) => {
            let short = crate::codec::short(tag);
            let index = wire
                .order
                .iter()
                .position(|t| crate::codec::short(t) == short);
            count(index.unwrap_or(usize::MAX), out);
            let shapes = index.and_then(|i| tags.get(&wire.order[i]));
            for (t, v) in shapes.into_iter().flatten().zip(items.iter()) {
                put(t, v, out);
            }
        }
        _ => {}
    }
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
