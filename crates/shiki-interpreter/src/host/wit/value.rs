//! Values in the form of wire.rs, for the component helper. The checks and
//! messages are those of runtime.rs, which uses the Canonical ABI instead.
use super::interface::{Function, Kind, Layout};
use super::{Result, Shape, Value, wire};
use shiki_syntax::{Dtype, Literal, Span, TUPLE};

/// What is left of the 64 KiB, in canonical bytes without padding (ADR 0365).
struct Budget(usize);

impl Budget {
    fn spend(&mut self, n: usize) -> Result<()> {
        self.0 = self.0.checked_sub(n).ok_or(wire::TOO_MUCH_DATA)?;
        Ok(())
    }
}

/// The matching of the arguments with the WIT is complete before this.
pub(super) fn encode(f: &Function, args: &[Value]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut budget = Budget(wire::DATA_BYTES);
    for (p, arg) in f.params.iter().zip(args) {
        p.ty.encode(arg, &mut out, &mut budget)?;
    }
    Ok(out)
}

pub(super) fn decode(f: &Function, shape: Option<&Shape>, mut bytes: &[u8]) -> Result<Value> {
    let value = match (&f.output, shape) {
        (Some(ty), Some(shape)) => ty.decode(shape, &mut bytes, &mut Budget(wire::DATA_BYTES))?,
        _ => Value::Lit(Literal::Unit),
    };
    if !bytes.is_empty() {
        return Err(malformed());
    }
    Ok(value)
}

fn malformed() -> super::super::Error {
    "malformed value from the WIT component helper".into()
}

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    wire::take(input).ok_or_else(malformed)
}

fn finite(v: f64) -> Result<f64> {
    if v.is_finite() {
        Ok(v)
    } else {
        Err("non-finite WIT float".into())
    }
}

impl Layout {
    fn encode(&self, value: &Value, out: &mut Vec<u8>, budget: &mut Budget) -> Result<()> {
        match (&self.kind, value) {
            (Kind::Bool, Value::Lit(Literal::Bool(v))) => {
                budget.spend(1)?;
                out.push(u8::from(*v));
            }
            (Kind::Char, Value::Lit(Literal::Char(v))) => {
                budget.spend(4)?;
                out.extend((*v as u32).to_le_bytes());
            }
            (Kind::Int, Value::Lit(Literal::Int(v))) => {
                budget.spend(8)?;
                out.extend(v.to_le_bytes());
            }
            (Kind::Float, Value::Lit(Literal::Float(v))) => {
                budget.spend(8)?;
                out.extend(finite(*v)?.to_le_bytes());
            }
            (Kind::F32, Value::Lit(Literal::Narrow(Dtype::F32, v))) => {
                budget.spend(4)?;
                finite((*v as f32).into())?;
                out.extend((*v as f32).to_le_bytes());
            }
            (Kind::Text, Value::Lit(Literal::String(s))) => {
                budget.spend(8)?;
                budget.spend(s.len())?;
                out.extend((s.len() as u32).to_le_bytes());
                out.extend(s.as_bytes());
            }
            (Kind::List(t), Value::Array(values, _)) => {
                budget.spend(8)?;
                // Each element has at least one byte, so this fits a u32.
                if values.len() > budget.0 {
                    return Err(wire::TOO_MUCH_DATA.into());
                }
                out.extend((values.len() as u32).to_le_bytes());
                for v in values.iter() {
                    t.encode(v, out, budget)?;
                }
            }
            (Kind::Maybe(t), Value::Variant(tag, items, _)) => {
                budget.spend(1)?;
                out.push(u8::from(tag == "Some"));
                if tag == "Some" {
                    t.encode(&items[0], out, budget)?;
                }
            }
            (Kind::Tuple(elems), Value::Variant(tag, items, _))
                if tag == TUPLE && items.len() == elems.len() =>
            {
                for ((_, ty), item) in elems.iter().zip(items.iter()) {
                    ty.encode(item, out, budget)?;
                }
            }
            (Kind::Result { ok, err, .. }, Value::Variant(tag, items, _))
                if items.len() == 1 && matches!(tag.as_str(), "Ok" | "Err") =>
            {
                budget.spend(1)?;
                let (code, arm) = if tag == "Ok" { (0, ok) } else { (1, err) };
                out.push(code);
                if let Some(t) = arm {
                    t.encode(&items[0], out, budget)?;
                }
            }
            (Kind::Record(_, fields), Value::Record(_, values, _)) => {
                for f in fields {
                    f.ty.encode(&values[&f.name], out, budget)?;
                }
            }
            (
                Kind::Variant {
                    disc_size, cases, ..
                },
                Value::Variant(tag, items, _),
            ) => {
                let short = crate::codec::short(tag);
                let (index, case) = cases
                    .iter()
                    .enumerate()
                    .find(|(_, c)| c.name == short)
                    .ok_or("invalid WIT variant input")?;
                budget.spend(*disc_size)?;
                out.extend((index as u32).to_le_bytes());
                match (&case.ty, &items[..]) {
                    (Some(t), [item]) => t.encode(item, out, budget)?,
                    (None, []) => {}
                    _ => return Err("invalid WIT variant payload".into()),
                }
            }
            _ => return Err("invalid WIT input".into()),
        }
        Ok(())
    }

    fn decode(&self, shape: &Shape, input: &mut &[u8], budget: &mut Budget) -> Result<Value> {
        let span = Span::default();
        let arm = |ty: &Option<Box<Self>>, shape, input: &mut &[u8], budget: &mut Budget| match ty {
            Some(t) => t.decode(shape, input, budget),
            None => Ok(Value::Lit(Literal::Unit)),
        };
        Ok(match (&self.kind, shape) {
            (Kind::Bool, _) => {
                budget.spend(1)?;
                Value::Lit(Literal::Bool(flag(input)?))
            }
            (Kind::Char, _) => {
                budget.spend(4)?;
                let c = char::from_u32(u32::from_le_bytes(take(input)?));
                Value::Lit(Literal::Char(c.ok_or("invalid WIT char")?))
            }
            (Kind::Int, _) => {
                budget.spend(8)?;
                Value::Lit(Literal::Int(i64::from_le_bytes(take(input)?)))
            }
            (Kind::Float, _) => {
                budget.spend(8)?;
                Value::Lit(Literal::Float(finite(f64::from_le_bytes(take(input)?))?))
            }
            (Kind::F32, _) => {
                budget.spend(4)?;
                let v = finite(f32::from_le_bytes(take(input)?).into())?;
                Value::Lit(Literal::Narrow(Dtype::F32, v))
            }
            (Kind::Text, _) => {
                let text = wire::text(input).ok_or_else(malformed)?;
                budget.spend(8)?;
                budget.spend(text.len())?;
                Value::Lit(Literal::String(text.to_owned().into()))
            }
            (Kind::List(t), Shape::Array(element)) => {
                budget.spend(8)?;
                let n = wire::count(input).ok_or_else(malformed)?;
                let values = (0..n)
                    .map(|_| t.decode(element, input, budget))
                    .collect::<Result<Vec<_>>>()?;
                Value::array(values, span).map_err(|e| e.message)?
            }
            (Kind::Maybe(t), Shape::Maybe(payload)) => {
                budget.spend(1)?;
                if flag(input)? {
                    let v = t.decode(payload, input, budget)?;
                    Value::variant("Some", vec![v], span)
                } else {
                    Value::variant("None", vec![], span)
                }
                .map_err(|e| e.message)?
            }
            (Kind::Tuple(elems), Shape::Tuple(shapes)) => {
                let values = elems
                    .iter()
                    .zip(shapes)
                    .map(|((_, ty), s)| ty.decode(s, input, budget))
                    .collect::<Result<Vec<_>>>()?;
                Value::variant(TUPLE, values, span).map_err(|e| e.message)?
            }
            (Kind::Result { ok, err, .. }, Shape::Result(s_ok, s_err)) => {
                budget.spend(1)?;
                if flag(input)? {
                    Value::variant("Err", vec![arm(err, s_err, input, budget)?], span)
                } else {
                    Value::variant("Ok", vec![arm(ok, s_ok, input, budget)?], span)
                }
                .map_err(|e| e.message)?
            }
            (Kind::Record(_, fields), Shape::Record(name, members, _)) => {
                let values = fields
                    .iter()
                    .map(|f| {
                        let v = f.ty.decode(&members[&f.name], input, budget)?;
                        Ok((f.name.clone(), v))
                    })
                    .collect::<Result<_>>()?;
                Value::record(name, values, span).map_err(|e| e.message)?
            }
            (
                Kind::Variant {
                    disc_size, cases, ..
                },
                Shape::Variants(_, tags, ewire),
            ) => {
                budget.spend(*disc_size)?;
                let index = u32::from_le_bytes(take(input)?) as usize;
                let case = cases.get(index).ok_or("invalid WIT variant")?;
                let tag = &ewire.order[index];
                let values = match &case.ty {
                    Some(t) => vec![t.decode(&tags[tag][0], input, budget)?],
                    None => vec![],
                };
                Value::variant(tag, values, span).map_err(|e| e.message)?
            }
            _ => unreachable!("checked WIT shape"),
        })
    }
}

fn flag(input: &mut &[u8]) -> Result<bool> {
    match take(input)? {
        [0] => Ok(false),
        [1] => Ok(true),
        _ => Err(malformed()),
    }
}
