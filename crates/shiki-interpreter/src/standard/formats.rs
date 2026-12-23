use super::{Data, string, text};
use crate::{
    array::{Buffer, Kind},
    codec::{
        CodecErr, CodecVm, EnumTagging, FormatKind, Shape, Wire, collect_flat_keys, custom_decode,
        custom_encode, parse_quantity_text, quantity_si, quantity_value, short, value_map,
    },
    value::{Key, Value as V},
};
use shiki_syntax::{Literal as L, Span, TUPLE, parse_unit_str};
use std::collections::BTreeMap;

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_VALUES: usize = 262144;

type Run<T, E> = Result<T, CodecErr<E>>;

fn unknown(kind: &str, key: &str) -> String {
    let preview = key.chars().take(64).collect::<String>();
    format!("unknown {kind} {preview:?}")
}

fn count(remaining: &mut usize) -> Data<()> {
    *remaining = remaining.checked_sub(1).ok_or("too many values")?;
    Ok(())
}

fn variant(name: &str, fields: Vec<V>) -> Data<V> {
    V::variant(name, fields, Span::default()).map_err(|d| d.message)
}

fn charge(bytes: &mut usize, add: usize) -> Data<()> {
    *bytes = bytes.saturating_add(add);
    if *bytes > MAX_BYTES {
        return Err("output exceeds 4 MiB".into());
    }
    Ok(())
}

fn is_none_value(v: &V) -> bool {
    matches!(v, V::Variant(tag, fields, _) if tag == "None" && fields.is_empty())
}

fn prefix_err<E>(err: CodecErr<E>, key: &str) -> CodecErr<E> {
    match err {
        CodecErr::Data(e) => CodecErr::Data(format!("{key}: {e}")),
        CodecErr::Trap(t) => CodecErr::Trap(t),
    }
}

fn collect_json_map<M: CodecVm>(
    vm: &mut M,
    fields: &BTreeMap<String, Shape>,
    wire: &Wire,
    values: &crate::value::Fields,
    bytes: &mut usize,
    span: Span,
    map: &mut serde_json::Map<String, serde_json::Value>,
) -> Run<(), M::Error> {
    for field in wire.declared_order(fields) {
        if wire.skip.contains(field) {
            continue;
        }
        let val = &values[field];
        if wire.skip_if_none.contains(field) && is_none_value(val) {
            continue;
        }
        if wire.flatten.contains(field) {
            match (&fields[field], val) {
                (Shape::Record(_, inner_fields, inner_wire), V::Record(_, inner_vals, _)) => {
                    collect_json_map(vm, inner_fields, inner_wire, inner_vals, bytes, span, map)?;
                }
                (Shape::Map(val_shape), V::Map(entries, _)) => {
                    for (k, v) in entries.iter() {
                        let Key::String(key) = k else {
                            unreachable!("checked Map[String, V]")
                        };
                        if map.contains_key(key.as_str()) {
                            return Err(CodecErr::Data(format!(
                                "flattened map key {key:?} collides with struct field"
                            )));
                        }
                        charge(bytes, key.len() + 2)?;
                        let encoded = to_json_value(vm, val_shape, v, bytes, span)?;
                        map.insert(key.to_string(), encoded);
                    }
                }
                _ => unreachable!("checked flatten field"),
            }
            continue;
        }
        let ext = wire.key_for(field, FormatKind::Serde);
        if map.contains_key(ext) {
            return Err(CodecErr::Data(format!(
                "flattened key {ext:?} collides with struct field"
            )));
        }
        charge(bytes, ext.len() + 2)?;
        let encoded = to_json_value(vm, &fields[field], val, bytes, span)?;
        map.insert(ext.to_owned(), encoded);
    }
    Ok(())
}

fn to_json_value<M: CodecVm>(
    vm: &mut M,
    shape: &Shape,
    value: &V,
    bytes: &mut usize,
    span: Span,
) -> Run<serde_json::Value, M::Error> {
    use serde_json::{Map, Number, Value as J};
    let (shape, _nested) = shape.enter()?;
    Ok(match (&*shape, value) {
        (Shape::Text, V::Lit(L::String(s))) => {
            charge(bytes, s.len())?;
            J::String(s.as_str().to_owned())
        }
        (Shape::Char, V::Lit(L::Char(c))) => {
            charge(bytes, c.len_utf8())?;
            J::String(c.to_string())
        }
        (Shape::Bool, V::Lit(L::Bool(b))) => {
            charge(bytes, if *b { 4 } else { 5 })?;
            J::Bool(*b)
        }
        (Shape::Int, V::Lit(L::Int(n))) => {
            charge(bytes, if *n < 0 { 2 } else { 1 })?;
            J::Number((*n).into())
        }
        (Shape::Float, V::Tracked(n, _)) => {
            crate::autodiff::unsupported();
            charge(bytes, 1)?;
            J::Number(
                Number::from_f64(*n)
                    .ok_or_else(|| "expected finite number or boolean".to_string())?,
            )
        }
        (Shape::Float, V::Lit(L::Float(n))) => {
            charge(bytes, 1)?;
            J::Number(
                Number::from_f64(*n)
                    .ok_or_else(|| "expected finite number or boolean".to_string())?,
            )
        }
        (Shape::Quantity { dim, unit }, _) => {
            let si = quantity_si(value)?;
            if let Some(u) = unit {
                let v = (si - u.offset) / u.scale;
                charge(bytes, 8)?;
                J::Number(
                    Number::from_f64(v)
                        .ok_or_else(|| "expected finite quantity value".to_string())?,
                )
            } else {
                let sym = dim.canonical_symbol();
                charge(bytes, sym.len() + 24)?;
                let mut map = Map::with_capacity(2);
                map.insert("unit".into(), J::String(sym));
                map.insert(
                    "value".into(),
                    J::Number(
                        Number::from_f64(si)
                            .ok_or_else(|| "expected finite quantity value".to_string())?,
                    ),
                );
                J::Object(map)
            }
        }
        (
            Shape::Custom {
                wire,
                encode,
                encode_result,
                ..
            },
            _,
        ) => {
            let wire_val = custom_encode(vm, encode, *encode_result, value, span)?;
            to_json_value(vm, wire, &wire_val, bytes, span)?
        }
        (Shape::Maybe(inner), V::Variant(_, fields, _)) => match fields.first() {
            Some(v) => to_json_value(vm, inner, v, bytes, span)?,
            None => {
                charge(bytes, 4)?;
                J::Null
            }
        },
        (Shape::Array(item), V::Array(values, _)) => {
            let out = match (item.as_ref(), values) {
                (Shape::Int, Buffer::Packed(p)) if p.kind == Kind::Int => {
                    charge(bytes, values.len().saturating_mul(2).max(2))?;
                    let mut out = Vec::with_capacity(values.len());
                    for &w in &p.data {
                        out.push(J::Number((w as i64).into()));
                    }
                    out
                }
                (Shape::Float, Buffer::Packed(p)) if p.kind == Kind::Float => {
                    charge(bytes, values.len().saturating_mul(2).max(2))?;
                    let mut out = Vec::with_capacity(values.len());
                    for &w in &p.data {
                        let n = f64::from_bits(w);
                        out.push(J::Number(Number::from_f64(n).ok_or_else(|| {
                            "expected finite number or boolean".to_string()
                        })?));
                    }
                    out
                }
                (Shape::Bool, Buffer::Packed(p)) if p.kind == Kind::Bool => {
                    charge(bytes, values.len().saturating_mul(5).max(2))?;
                    let mut out = Vec::with_capacity(values.len());
                    for &w in &p.data {
                        out.push(J::Bool(w != 0));
                    }
                    out
                }
                _ => {
                    charge(bytes, values.len().saturating_add(1).max(2))?;
                    let mut out = Vec::with_capacity(values.len());
                    for v in values.iter() {
                        out.push(to_json_value(vm, item, v, bytes, span)?);
                    }
                    out
                }
            };
            J::Array(out)
        }
        (Shape::Map(val_shape), V::Map(entries, _)) => {
            charge(bytes, 2)?;
            let mut map = Map::with_capacity(entries.len());
            for (k, v) in entries.iter() {
                let Key::String(key) = k else {
                    unreachable!("checked Map[String, V]")
                };
                charge(bytes, key.len() + 2)?;
                map.insert(
                    key.to_string(),
                    to_json_value(vm, val_shape, v, bytes, span)?,
                );
            }
            J::Object(map)
        }
        (Shape::Tuple(fields), V::Variant(_, values, _)) => {
            charge(bytes, fields.len().saturating_add(1).max(2))?;
            let mut out = Vec::with_capacity(fields.len());
            for (s, v) in fields.iter().zip(values.iter()) {
                out.push(to_json_value(vm, s, v, bytes, span)?);
            }
            J::Array(out)
        }
        (Shape::Record(_, fields, wire), V::Record(_, values, _)) => {
            charge(bytes, 2)?;
            let mut map = Map::with_capacity(fields.len());
            collect_json_map(vm, fields, wire, values, bytes, span, &mut map)?;
            J::Object(map)
        }
        (Shape::Variants(_, tags, ewire), V::Variant(tag, values, _)) => match &ewire.tagging {
            EnumTagging::External => {
                let ext = ewire.key(tag);
                if ewire.unit_as_string && values.is_empty() {
                    charge(bytes, ext.len() + 2)?;
                    J::String(ext.to_owned())
                } else {
                    charge(bytes, ext.len() + 2)?;
                    let mut arr = Vec::with_capacity(values.len());
                    for (s, v) in tags[tag.as_str()].iter().zip(values.iter()) {
                        arr.push(to_json_value(vm, s, v, bytes, span)?);
                    }
                    let mut map = Map::with_capacity(1);
                    map.insert(ext.to_owned(), J::Array(arr));
                    J::Object(map)
                }
            }
            EnumTagging::Internal { tag: tag_key } => {
                let ext = ewire.key(tag);
                charge(bytes, tag_key.len() + ext.len() + 6)?;
                let mut map = Map::new();
                map.insert(tag_key.clone(), J::String(ext.to_owned()));
                if let Some(payload) = values.first() {
                    match (&tags[tag.as_str()][0], payload) {
                        (Shape::Record(_, rec_fields, rec_wire), V::Record(_, rec_vals, _)) => {
                            collect_json_map(
                                vm, rec_fields, rec_wire, rec_vals, bytes, span, &mut map,
                            )?;
                        }
                        (Shape::Map(val_shape), V::Map(entries, _)) => {
                            for (k, v) in entries.iter() {
                                let Key::String(key) = k else { unreachable!() };
                                if map.contains_key(key.as_str()) {
                                    return Err(CodecErr::Data(format!(
                                        "map key {key:?} collides with enum tag {tag_key:?}"
                                    )));
                                }
                                charge(bytes, key.len() + 2)?;
                                map.insert(
                                    key.to_string(),
                                    to_json_value(vm, val_shape, v, bytes, span)?,
                                );
                            }
                        }
                        _ => unreachable!("checked internal enum payload"),
                    }
                }
                J::Object(map)
            }
            EnumTagging::Adjacent {
                tag: tag_key,
                content: content_key,
            } => {
                let ext = ewire.key(tag);
                charge(bytes, tag_key.len() + ext.len() + 6)?;
                let mut map = Map::with_capacity(2);
                map.insert(tag_key.clone(), J::String(ext.to_owned()));
                if !values.is_empty() {
                    charge(bytes, content_key.len() + 2)?;
                    let payload = if values.len() == 1 {
                        to_json_value(vm, &tags[tag.as_str()][0], &values[0], bytes, span)?
                    } else {
                        let mut arr = Vec::with_capacity(values.len());
                        for (s, v) in tags[tag.as_str()].iter().zip(values.iter()) {
                            arr.push(to_json_value(vm, s, v, bytes, span)?);
                        }
                        J::Array(arr)
                    };
                    map.insert(content_key.clone(), payload);
                }
                J::Object(map)
            }
            EnumTagging::Untagged => {
                if values.is_empty() {
                    if ewire.unit_as_string {
                        let ext = ewire.key(tag);
                        charge(bytes, ext.len() + 2)?;
                        J::String(ext.to_owned())
                    } else {
                        charge(bytes, 4)?;
                        J::Null
                    }
                } else if values.len() == 1 {
                    to_json_value(vm, &tags[tag.as_str()][0], &values[0], bytes, span)?
                } else {
                    let mut arr = Vec::with_capacity(values.len());
                    for (s, v) in tags[tag.as_str()].iter().zip(values.iter()) {
                        arr.push(to_json_value(vm, s, v, bytes, span)?);
                    }
                    J::Array(arr)
                }
            }
        },
        (Shape::EnumSet(_, _), V::EnumSet(set)) => {
            let indices = set.iter_indices();
            charge(bytes, indices.len().saturating_add(1).max(2))?;
            let mut out = Vec::with_capacity(indices.len());
            for idx in indices {
                let s = short(&set.layout.variants[idx]);
                charge(bytes, s.len())?;
                out.push(J::String(s.to_owned()));
            }
            J::Array(out)
        }
        (Shape::EnumMap(_, _, value_shape), V::EnumMap(map, _)) => {
            charge(bytes, 2)?;
            let mut out = Map::with_capacity(map.values.len());
            for (tag, val) in map.layout.variants.iter().zip(&map.values) {
                let k = short(tag);
                charge(bytes, k.len() + 2)?;
                out.insert(
                    k.to_owned(),
                    to_json_value(vm, value_shape, val, bytes, span)?,
                );
            }
            J::Object(out)
        }
        _ => return Err(CodecErr::Data("expected finite number or boolean".into())),
    })
}

#[allow(clippy::too_many_arguments)]
fn from_json_record<M: CodecVm>(
    vm: &mut M,
    name: &str,
    fields: &BTreeMap<String, Shape>,
    wire: &Wire,
    map: serde_json::Map<String, serde_json::Value>,
    caller_lenient: bool,
    remaining: &mut usize,
    span: Span,
) -> Run<V, M::Error> {
    let mut values: BTreeMap<String, V> = BTreeMap::new();
    let mut flat_buckets: BTreeMap<String, serde_json::Map<String, serde_json::Value>> =
        BTreeMap::new();
    let mut flat_map_field: Option<(String, &Shape)> = None;
    let mut flat_struct_key_owner: BTreeMap<String, String> = BTreeMap::new();
    let mut flat_catchall_struct: Option<String> = None;

    for field_name in &wire.flatten {
        match &fields[field_name] {
            Shape::Record(_, inner_fields, inner_wire) => {
                flat_buckets.insert(field_name.clone(), serde_json::Map::new());
                let mut inner_keys = Vec::new();
                let has_map =
                    collect_flat_keys(inner_fields, inner_wire, FormatKind::Serde, &mut inner_keys);
                for k in inner_keys {
                    flat_struct_key_owner.insert(k, field_name.clone());
                }
                if has_map {
                    flat_catchall_struct = Some(field_name.clone());
                }
            }
            Shape::Map(val_shape) => {
                flat_map_field = Some((field_name.clone(), val_shape.as_ref()));
            }
            _ => unreachable!("checked flatten field"),
        }
    }

    let mut flat_map_entries: Vec<(Key, V)> = Vec::new();
    let allow_unknown = wire.allows_unknown(caller_lenient);

    for (k, v) in map {
        if let Some((field, shape)) = wire.field_for(&k, fields, FormatKind::Serde) {
            let parsed =
                from_json_value(vm, shape, v, remaining, span).map_err(|e| prefix_err(e, &k))?;
            values.insert(field.clone(), parsed);
        } else if let Some(owner) = flat_struct_key_owner.get(&k) {
            flat_buckets.get_mut(owner).unwrap().insert(k, v);
        } else if let Some((_, val_shape)) = flat_map_field {
            let parsed = from_json_value(vm, val_shape, v, remaining, span)
                .map_err(|e| prefix_err(e, &k))?;
            flat_map_entries.push((Key::String(k.into()), parsed));
        } else if let Some(ref owner) = flat_catchall_struct {
            flat_buckets.get_mut(owner).unwrap().insert(k, v);
        } else if allow_unknown {
            // Ignored unknown key.
        } else {
            return Err(CodecErr::Data(unknown("field", &k)));
        }
    }

    for (field_name, bucket) in flat_buckets {
        let Shape::Record(inner_name, inner_fields, inner_wire) = &fields[&field_name] else {
            unreachable!()
        };
        let v = from_json_record(
            vm,
            inner_name,
            inner_fields,
            inner_wire,
            bucket,
            allow_unknown,
            remaining,
            span,
        )?;
        values.insert(field_name, v);
    }

    if let Some((field_name, _)) = flat_map_field {
        values.insert(field_name, value_map(flat_map_entries, span)?);
    }

    if values.len() < fields.len() {
        for (k, field) in fields {
            if values.contains_key(k) {
                continue;
            }
            let value = match wire.default_for(k, FormatKind::Serde) {
                Some(fallback) => fallback.eval(vm, span)?,
                None if !matches!(field, Shape::Maybe(_)) => {
                    return Err(CodecErr::Data(format!(
                        "missing field {}",
                        wire.key_for(k, FormatKind::Serde)
                    )));
                }
                None => variant("None", vec![])?,
            };
            count(remaining)?;
            values.insert(k.clone(), value);
        }
    }
    Ok(V::record(name, values, span).map_err(|d| d.message)?)
}

fn from_json_value<M: CodecVm>(
    vm: &mut M,
    shape: &Shape,
    value: serde_json::Value,
    remaining: &mut usize,
    span: Span,
) -> Run<V, M::Error> {
    use serde_json::Value as J;
    count(remaining)?;
    let (shape, _nested) = shape.enter()?;
    let shape: &Shape = &shape;
    match shape {
        Shape::Text => match value {
            J::String(s) => Ok(string(s)),
            // YAML resolves plain `no`, `on`, `1.0` and `~` before the shape is
            // known, so name what was found and how to keep it as text.
            J::Bool(_) | J::Number(_) | J::Null => Err(CodecErr::Data(format!(
                "expected a string, found {}; quote the value to keep it as text",
                match value {
                    J::Bool(b) => format!("the boolean {b}"),
                    J::Number(n) => format!("the number {n}"),
                    _ => "null".into(),
                }
            ))),
            _ => Err(CodecErr::Data("expected a string".into())),
        },
        Shape::Char => match value {
            J::String(s) => {
                let mut chars = s.chars();
                let c = chars.next().ok_or("expected one character")?;
                if chars.next().is_some() {
                    return Err(CodecErr::Data("expected one character".into()));
                }
                Ok(V::Lit(L::Char(c)))
            }
            _ => Err(CodecErr::Data("expected '\"'".into())),
        },
        Shape::Bool => match value {
            J::Bool(b) => Ok(V::Lit(L::Bool(b))),
            _ => Err(CodecErr::Data("expected true or false".into())),
        },
        Shape::Int => match value {
            J::Number(n) => Ok(n
                .as_i64()
                .map(|x| V::Lit(L::Int(x)))
                .ok_or_else(|| "expected signed 64-bit integer".to_string())?),
            _ => Err(CodecErr::Data("expected decimal digits".into())),
        },
        Shape::Float => match value {
            J::Number(n) => Ok(n
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| V::Lit(L::Float(x)))
                .ok_or_else(|| "expected finite F64".to_string())?),
            _ => Err(CodecErr::Data("expected decimal digits".into())),
        },
        Shape::Quantity { dim, unit } => {
            if let Some(u) = unit {
                let J::Number(n) = value else {
                    return Err(CodecErr::Data("expected numeric quantity".into()));
                };
                let raw = n
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .ok_or_else(|| "expected finite F64".to_string())?;
                let si = raw * u.scale + u.offset;
                Ok(quantity_value(*dim, si)?)
            } else {
                match value {
                    J::Object(mut map) => {
                        let val_j = map.remove("value").ok_or("missing field value")?;
                        let unit_j = map.remove("unit").ok_or("missing field unit")?;
                        if let Some((extra, _)) = map.into_iter().next() {
                            return Err(CodecErr::Data(unknown("field", &extra)));
                        }
                        let J::Number(n) = val_j else {
                            return Err(CodecErr::Data("value: expected finite F64".into()));
                        };
                        let raw = n
                            .as_f64()
                            .filter(|x| x.is_finite())
                            .ok_or_else(|| "value: expected finite F64".to_string())?;
                        let J::String(unit_s) = unit_j else {
                            return Err(CodecErr::Data("unit: expected string".into()));
                        };
                        let parsed = parse_unit_str(&unit_s)?;
                        if parsed.dim != *dim {
                            return Err(CodecErr::Data(format!(
                                "unit dimension mismatch: expected {dim}, got {}",
                                parsed.dim
                            )));
                        }
                        let si = raw * parsed.scale + parsed.offset;
                        Ok(quantity_value(*dim, si)?)
                    }
                    J::String(text) => Ok(parse_quantity_text(&text, *dim, '.')?),
                    _ => Err(CodecErr::Data(
                        "expected quantity object {\"value\", \"unit\"} or string".into(),
                    )),
                }
            }
        }
        Shape::Custom {
            wire,
            decode,
            decode_result,
            ..
        } => {
            let wire_val = from_json_value(vm, wire, value, remaining, span)?;
            custom_decode(vm, decode, *decode_result, wire_val, span)
        }
        // `null` is the inner `None` of `Option[Option[T]]` (ADR 0205).
        Shape::Maybe(inner) if matches!(**inner, Shape::Maybe(_)) => {
            let v = from_json_value(vm, inner, value, remaining, span)?;
            Ok(variant("Some", vec![v])?)
        }
        Shape::Maybe(inner) => match value {
            J::Null => Ok(variant("None", vec![])?),
            other => {
                let v = from_json_value(vm, inner, other, remaining, span)?;
                Ok(variant("Some", vec![v])?)
            }
        },
        Shape::Array(item) => match value {
            J::Array(xs) => match item.as_ref() {
                Shape::Int if !xs.is_empty() => {
                    let mut words = Vec::with_capacity(xs.len());
                    for x in xs {
                        count(remaining)?;
                        match x {
                            J::Number(n) => {
                                let v = n
                                    .as_i64()
                                    .ok_or_else(|| "expected signed 64-bit integer".to_string())?;
                                words.push(v as u64);
                            }
                            _ => return Err(CodecErr::Data("expected decimal digits".into())),
                        }
                    }
                    Ok(V::Array(Buffer::packed(Kind::Int, words), 1))
                }
                Shape::Float if !xs.is_empty() => {
                    let mut words = Vec::with_capacity(xs.len());
                    for x in xs {
                        count(remaining)?;
                        match x {
                            J::Number(n) => {
                                let v = n
                                    .as_f64()
                                    .filter(|f| f.is_finite())
                                    .ok_or_else(|| "expected finite F64".to_string())?;
                                words.push(v.to_bits());
                            }
                            _ => return Err(CodecErr::Data("expected decimal digits".into())),
                        }
                    }
                    Ok(V::Array(Buffer::packed(Kind::Float, words), 1))
                }
                Shape::Bool if !xs.is_empty() => {
                    let mut words = Vec::with_capacity(xs.len());
                    for x in xs {
                        count(remaining)?;
                        match x {
                            J::Bool(b) => words.push(b as u64),
                            _ => return Err(CodecErr::Data("expected true or false".into())),
                        }
                    }
                    Ok(V::Array(Buffer::packed(Kind::Bool, words), 1))
                }
                _ => {
                    let mut out = Vec::with_capacity(xs.len());
                    for x in xs {
                        out.push(from_json_value(vm, item, x, remaining, span)?);
                    }
                    Ok(V::array(out, span).map_err(|d| d.message)?)
                }
            },
            _ => Err(CodecErr::Data("expected '['".into())),
        },
        Shape::Map(val_shape) => match value {
            J::Object(map) => {
                let mut entries = Vec::with_capacity(map.len());
                for (k, v) in map {
                    let parsed = from_json_value(vm, val_shape, v, remaining, span)
                        .map_err(|e| prefix_err(e, &k))?;
                    entries.push((Key::String(k.into()), parsed));
                }
                Ok(value_map(entries, span)?)
            }
            _ => Err(CodecErr::Data("expected '{'".into())),
        },
        Shape::Tuple(fields) => match value {
            J::Array(xs) if xs.len() == fields.len() => {
                let mut out = Vec::with_capacity(fields.len());
                for (f, x) in fields.iter().zip(xs) {
                    out.push(from_json_value(vm, f, x, remaining, span)?);
                }
                Ok(variant(TUPLE, out)?)
            }
            _ => Err(CodecErr::Data("expected tuple array".into())),
        },
        Shape::Record(name, fields, wire) => match value {
            J::Object(map) => from_json_record(vm, name, fields, wire, map, false, remaining, span),
            _ => Err(CodecErr::Data("expected '{'".into())),
        },
        Shape::Variants(enum_name, tags, ewire) => match &ewire.tagging {
            EnumTagging::External => {
                if ewire.unit_as_string
                    && let J::String(s) = &value
                {
                    let (tag, _) = tags
                        .iter()
                        .find(|(t, fs)| fs.is_empty() && ewire.key(t) == s.as_str())
                        .ok_or_else(|| CodecErr::Data(unknown("variant", s)))?;
                    return Ok(variant(tag, vec![])?);
                }
                match value {
                    J::Object(map) if map.len() == 1 => {
                        let (k, v) = map.into_iter().next().unwrap();
                        let (tag, fields) = tags
                            .iter()
                            .find(|(t, fs)| {
                                ewire.key(t) == k.as_str()
                                    && !(ewire.unit_as_string && fs.is_empty())
                            })
                            .ok_or_else(|| CodecErr::Data(unknown("variant", &k)))?;
                        let J::Array(xs) = v else {
                            return Err(CodecErr::Data("expected '['".into()));
                        };
                        if xs.len() != fields.len() {
                            return Err(CodecErr::Data("expected ']'".into()));
                        }
                        let mut out = Vec::with_capacity(fields.len());
                        for (f, x) in fields.iter().zip(xs) {
                            out.push(from_json_value(vm, f, x, remaining, span)?);
                        }
                        Ok(variant(tag, out)?)
                    }
                    _ => Err(CodecErr::Data("expected '{'".into())),
                }
            }
            EnumTagging::Internal { tag: tag_key } => {
                let J::Object(mut map) = value else {
                    return Err(CodecErr::Data("expected '{'".into()));
                };
                let Some(tag_v) = map.remove(tag_key) else {
                    return Err(CodecErr::Data(format!("missing tag field {tag_key}")));
                };
                let J::String(vname) = tag_v else {
                    return Err(CodecErr::Data(format!("{tag_key}: expected string")));
                };
                let (tag, fields) = tags
                    .iter()
                    .find(|(t, _)| ewire.key(t) == vname.as_str())
                    .ok_or_else(|| CodecErr::Data(unknown("variant", &vname)))?;
                if fields.is_empty() {
                    if let Some((extra, _)) = map.into_iter().next()
                        && !ewire.allows_unknown(false)
                    {
                        return Err(CodecErr::Data(unknown("field", &extra)));
                    }
                    return Ok(variant(tag, vec![])?);
                }
                let payload = match &fields[0] {
                    Shape::Record(rname, rfields, rwire) => from_json_record(
                        vm,
                        rname,
                        rfields,
                        rwire,
                        map,
                        ewire.allows_unknown(false),
                        remaining,
                        span,
                    )?,
                    Shape::Map(val_shape) => {
                        let mut entries = Vec::with_capacity(map.len());
                        for (k, v) in map {
                            let parsed = from_json_value(vm, val_shape, v, remaining, span)
                                .map_err(|e| prefix_err(e, &k))?;
                            entries.push((Key::String(k.into()), parsed));
                        }
                        value_map(entries, span)?
                    }
                    _ => unreachable!("checked internal enum payload"),
                };
                Ok(variant(tag, vec![payload])?)
            }
            EnumTagging::Adjacent {
                tag: tag_key,
                content: content_key,
            } => {
                let J::Object(mut map) = value else {
                    return Err(CodecErr::Data("expected '{'".into()));
                };
                let Some(tag_v) = map.remove(tag_key) else {
                    return Err(CodecErr::Data(format!("missing tag field {tag_key}")));
                };
                let J::String(vname) = tag_v else {
                    return Err(CodecErr::Data(format!("{tag_key}: expected string")));
                };
                let (tag, fields) = tags
                    .iter()
                    .find(|(t, _)| ewire.key(t) == vname.as_str())
                    .ok_or_else(|| CodecErr::Data(unknown("variant", &vname)))?;
                let content_v = map.remove(content_key);
                if let Some((extra, _)) = map.into_iter().next()
                    && !ewire.allows_unknown(false)
                {
                    return Err(CodecErr::Data(unknown("field", &extra)));
                }
                if fields.is_empty() {
                    if content_v.is_some() {
                        return Err(CodecErr::Data(format!(
                            "unexpected content field {content_key} for unit variant"
                        )));
                    }
                    return Ok(variant(tag, vec![])?);
                }
                let cv = content_v.ok_or_else(|| {
                    CodecErr::Data(format!("missing content field {content_key}"))
                })?;
                let out = if fields.len() == 1 {
                    vec![
                        from_json_value(vm, &fields[0], cv, remaining, span)
                            .map_err(|e| prefix_err(e, content_key))?,
                    ]
                } else {
                    let J::Array(xs) = cv else {
                        return Err(CodecErr::Data(format!("{content_key}: expected '['")));
                    };
                    if xs.len() != fields.len() {
                        return Err(CodecErr::Data(format!("{content_key}: expected ']'")));
                    }
                    let mut out = Vec::with_capacity(fields.len());
                    for (f, x) in fields.iter().zip(xs) {
                        out.push(
                            from_json_value(vm, f, x, remaining, span)
                                .map_err(|e| prefix_err(e, content_key))?,
                        );
                    }
                    out
                };
                Ok(variant(tag, out)?)
            }
            EnumTagging::Untagged => {
                for tag in &ewire.order {
                    let fields = &tags[tag];
                    let attempt: Run<V, M::Error> = if fields.is_empty() {
                        if ewire.unit_as_string {
                            match &value {
                                J::String(s) if s.as_str() == ewire.key(tag) => {
                                    Ok(variant(tag, vec![])?)
                                }
                                _ => Err(CodecErr::Data("unit variant mismatch".into())),
                            }
                        } else if matches!(value, J::Null) {
                            Ok(variant(tag, vec![])?)
                        } else {
                            Err(CodecErr::Data("expected null".into()))
                        }
                    } else if fields.len() == 1 {
                        from_json_value(vm, &fields[0], value.clone(), remaining, span)
                            .and_then(|v| Ok(variant(tag, vec![v])?))
                    } else {
                        match value.clone() {
                            J::Array(xs) if xs.len() == fields.len() => {
                                let mut out = Vec::with_capacity(fields.len());
                                let mut failed = None;
                                for (f, x) in fields.iter().zip(xs) {
                                    match from_json_value(vm, f, x, remaining, span) {
                                        Ok(v) => out.push(v),
                                        Err(e) => {
                                            failed = Some(e);
                                            break;
                                        }
                                    }
                                }
                                match failed {
                                    Some(e) => Err(e),
                                    None => Ok(variant(tag, out)?),
                                }
                            }
                            _ => Err(CodecErr::Data("expected array".into())),
                        }
                    };
                    match attempt {
                        Ok(v) => return Ok(v),
                        Err(CodecErr::Trap(t)) => return Err(CodecErr::Trap(t)),
                        Err(CodecErr::Data(_)) => continue,
                    }
                }
                Err(CodecErr::Data(format!(
                    "no variant of {} matched input",
                    short(enum_name)
                )))
            }
        },
        Shape::EnumSet(name, variants) => match value {
            J::Array(xs) => {
                let layout = crate::value::EnumLayout::new(name.as_str(), variants.clone());
                let mut set = crate::value::EnumSet::empty(layout);
                for x in xs {
                    count(remaining)?;
                    let J::String(s) = x else {
                        return Err(CodecErr::Data("expected '\"'".into()));
                    };
                    let idx = variants
                        .iter()
                        .position(|t| short(t) == s.as_str())
                        .ok_or_else(|| CodecErr::Data(unknown("variant", &s)))?;
                    set.set_bit(idx);
                }
                Ok(V::EnumSet(std::sync::Arc::new(set)))
            }
            _ => Err(CodecErr::Data("expected '['".into())),
        },
        Shape::EnumMap(name, variants, value_shape) => match value {
            J::Object(map) => {
                let mut slots: Vec<Option<V>> = vec![None; variants.len()];
                for (k, v) in map {
                    let idx = variants
                        .iter()
                        .position(|t| short(t) == k.as_str())
                        .ok_or_else(|| CodecErr::Data(unknown("variant", &k)))?;
                    let parsed = from_json_value(vm, value_shape, v, remaining, span)
                        .map_err(|e| prefix_err(e, &k))?;
                    slots[idx] = Some(parsed);
                }
                let mut values = Vec::with_capacity(variants.len());
                for (i, slot) in slots.into_iter().enumerate() {
                    match slot {
                        Some(v) => values.push(v),
                        None => {
                            return Err(CodecErr::Data(format!(
                                "missing variant {}",
                                short(&variants[i])
                            )));
                        }
                    }
                }
                let layout = crate::value::EnumLayout::new(name.as_str(), variants.clone());
                Ok(V::enum_map(layout, values, span).map_err(|d| d.message)?)
            }
            _ => Err(CodecErr::Data("expected '{'".into())),
        },
        Shape::Ref(_)
        | Shape::Witnessed
        | Shape::F32
        | Shape::Fixed(_)
        | Shape::Unit
        | Shape::Result(..) => {
            unreachable!("resolved shape")
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn from_toml_record<M: CodecVm>(
    vm: &mut M,
    name: &str,
    fields: &BTreeMap<String, Shape>,
    wire: &Wire,
    table: toml::Table,
    caller_lenient: bool,
    remaining: &mut usize,
    span: Span,
) -> Run<V, M::Error> {
    let mut values: BTreeMap<String, V> = BTreeMap::new();
    let mut flat_buckets: BTreeMap<String, toml::Table> = BTreeMap::new();
    let mut flat_map_field: Option<(String, &Shape)> = None;
    let mut flat_struct_key_owner: BTreeMap<String, String> = BTreeMap::new();
    let mut flat_catchall_struct: Option<String> = None;

    for field_name in &wire.flatten {
        match &fields[field_name] {
            Shape::Record(_, inner_fields, inner_wire) => {
                flat_buckets.insert(field_name.clone(), toml::Table::new());
                let mut inner_keys = Vec::new();
                let has_map =
                    collect_flat_keys(inner_fields, inner_wire, FormatKind::Serde, &mut inner_keys);
                for k in inner_keys {
                    flat_struct_key_owner.insert(k, field_name.clone());
                }
                if has_map {
                    flat_catchall_struct = Some(field_name.clone());
                }
            }
            Shape::Map(val_shape) => {
                flat_map_field = Some((field_name.clone(), val_shape.as_ref()));
            }
            _ => unreachable!("checked flatten field"),
        }
    }

    let mut flat_map_entries: Vec<(Key, V)> = Vec::new();
    let allow_unknown = wire.allows_unknown(caller_lenient);

    for (k, v) in table {
        if let Some((field, shape)) = wire.field_for(&k, fields, FormatKind::Serde) {
            let parsed =
                from_toml_value(vm, shape, v, remaining, span).map_err(|e| prefix_err(e, &k))?;
            values.insert(field.clone(), parsed);
        } else if let Some(owner) = flat_struct_key_owner.get(&k) {
            flat_buckets.get_mut(owner).unwrap().insert(k, v);
        } else if let Some((_, val_shape)) = flat_map_field {
            let parsed = from_toml_value(vm, val_shape, v, remaining, span)
                .map_err(|e| prefix_err(e, &k))?;
            flat_map_entries.push((Key::String(k.into()), parsed));
        } else if let Some(ref owner) = flat_catchall_struct {
            flat_buckets.get_mut(owner).unwrap().insert(k, v);
        } else if allow_unknown {
            // Ignored unknown key.
        } else {
            return Err(CodecErr::Data(unknown("field", &k)));
        }
    }

    for (field_name, bucket) in flat_buckets {
        let Shape::Record(inner_name, inner_fields, inner_wire) = &fields[&field_name] else {
            unreachable!()
        };
        let v = from_toml_record(
            vm,
            inner_name,
            inner_fields,
            inner_wire,
            bucket,
            allow_unknown,
            remaining,
            span,
        )?;
        values.insert(field_name, v);
    }

    if let Some((field_name, _)) = flat_map_field {
        values.insert(field_name, value_map(flat_map_entries, span)?);
    }

    if values.len() < fields.len() {
        for (k, field) in fields {
            if values.contains_key(k) {
                continue;
            }
            let value = match wire.default_for(k, FormatKind::Serde) {
                Some(fallback) => fallback.eval(vm, span)?,
                None if !matches!(field, Shape::Maybe(_)) => {
                    return Err(CodecErr::Data(format!(
                        "missing field {}",
                        wire.key_for(k, FormatKind::Serde)
                    )));
                }
                None => variant("None", vec![])?,
            };
            count(remaining)?;
            values.insert(k.clone(), value);
        }
    }
    Ok(V::record(name, values, span).map_err(|d| d.message)?)
}

fn from_toml_table<M: CodecVm>(
    vm: &mut M,
    shape: &Shape,
    mut table: toml::Table,
    remaining: &mut usize,
    span: Span,
) -> Run<V, M::Error> {
    let (shape, _nested) = shape.enter()?;
    let shape: &Shape = &shape;
    if let Shape::Maybe(inner) = shape {
        count(remaining)?;
        let v = from_toml_table(vm, inner, table, remaining, span)?;
        return Ok(variant("Some", vec![v])?);
    }
    if let Shape::Custom {
        wire,
        decode,
        decode_result,
        ..
    } = shape
    {
        let w = from_toml_table(vm, wire, table, remaining, span)?;
        return custom_decode(vm, decode, *decode_result, w, span);
    }
    count(remaining)?;
    match shape {
        Shape::Quantity { dim, unit: None } => {
            let val_t = table.remove("value").ok_or("missing field value")?;
            let unit_t = table.remove("unit").ok_or("missing field unit")?;
            if let Some((extra, _)) = table.into_iter().next() {
                return Err(CodecErr::Data(unknown("field", &extra)));
            }
            let raw = match val_t {
                toml::Value::Float(n) if n.is_finite() => n,
                toml::Value::Integer(n) => n as f64,
                _ => return Err(CodecErr::Data("value: expected finite F64".into())),
            };
            let toml::Value::String(unit_s) = unit_t else {
                return Err(CodecErr::Data("unit: expected string".into()));
            };
            let parsed = parse_unit_str(&unit_s)?;
            if parsed.dim != *dim {
                return Err(CodecErr::Data(format!(
                    "unit dimension mismatch: expected {dim}, got {}",
                    parsed.dim
                )));
            }
            let si = raw * parsed.scale + parsed.offset;
            Ok(quantity_value(*dim, si)?)
        }
        Shape::Map(val_shape) => {
            let mut entries = Vec::with_capacity(table.len());
            for (k, v) in table {
                let parsed = from_toml_value(vm, val_shape, v, remaining, span)
                    .map_err(|e| prefix_err(e, &k))?;
                entries.push((Key::String(k.into()), parsed));
            }
            Ok(value_map(entries, span)?)
        }
        Shape::Record(name, fields, wire) => {
            from_toml_record(vm, name, fields, wire, table, false, remaining, span)
        }
        Shape::Variants(enum_name, tags, ewire) => match &ewire.tagging {
            EnumTagging::External if table.len() == 1 => {
                let (k, v) = table.into_iter().next().unwrap();
                let (tag, fields) = tags
                    .iter()
                    .find(|(t, fs)| {
                        ewire.key(t) == k.as_str() && !(ewire.unit_as_string && fs.is_empty())
                    })
                    .ok_or_else(|| CodecErr::Data(unknown("variant", &k)))?;
                let toml::Value::Array(xs) = v else {
                    return Err(CodecErr::Data("expected '['".into()));
                };
                if xs.len() != fields.len() {
                    return Err(CodecErr::Data("expected ']'".into()));
                }
                let mut out = Vec::with_capacity(fields.len());
                for (f, x) in fields.iter().zip(xs) {
                    out.push(from_toml_value(vm, f, x, remaining, span)?);
                }
                Ok(variant(tag, out)?)
            }
            EnumTagging::Internal { tag: tag_key } => {
                let Some(tag_v) = table.remove(tag_key) else {
                    return Err(CodecErr::Data(format!("missing tag field {tag_key}")));
                };
                let toml::Value::String(vname) = tag_v else {
                    return Err(CodecErr::Data(format!("{tag_key}: expected string")));
                };
                let (tag, fields) = tags
                    .iter()
                    .find(|(t, _)| ewire.key(t) == vname.as_str())
                    .ok_or_else(|| CodecErr::Data(unknown("variant", &vname)))?;
                if fields.is_empty() {
                    if let Some((extra, _)) = table.into_iter().next()
                        && !ewire.allows_unknown(false)
                    {
                        return Err(CodecErr::Data(unknown("field", &extra)));
                    }
                    return Ok(variant(tag, vec![])?);
                }
                let payload = match &fields[0] {
                    Shape::Record(rname, rfields, rwire) => from_toml_record(
                        vm,
                        rname,
                        rfields,
                        rwire,
                        table,
                        ewire.allows_unknown(false),
                        remaining,
                        span,
                    )?,
                    Shape::Map(val_shape) => {
                        let mut entries = Vec::with_capacity(table.len());
                        for (k, v) in table {
                            let parsed = from_toml_value(vm, val_shape, v, remaining, span)
                                .map_err(|e| prefix_err(e, &k))?;
                            entries.push((Key::String(k.into()), parsed));
                        }
                        value_map(entries, span)?
                    }
                    _ => unreachable!("checked internal enum payload"),
                };
                Ok(variant(tag, vec![payload])?)
            }
            EnumTagging::Adjacent {
                tag: tag_key,
                content: content_key,
            } => {
                let Some(tag_v) = table.remove(tag_key) else {
                    return Err(CodecErr::Data(format!("missing tag field {tag_key}")));
                };
                let toml::Value::String(vname) = tag_v else {
                    return Err(CodecErr::Data(format!("{tag_key}: expected string")));
                };
                let (tag, fields) = tags
                    .iter()
                    .find(|(t, _)| ewire.key(t) == vname.as_str())
                    .ok_or_else(|| CodecErr::Data(unknown("variant", &vname)))?;
                let content_v = table.remove(content_key);
                if let Some((extra, _)) = table.into_iter().next()
                    && !ewire.allows_unknown(false)
                {
                    return Err(CodecErr::Data(unknown("field", &extra)));
                }
                if fields.is_empty() {
                    if content_v.is_some() {
                        return Err(CodecErr::Data(format!(
                            "unexpected content field {content_key} for unit variant"
                        )));
                    }
                    return Ok(variant(tag, vec![])?);
                }
                let cv = content_v.ok_or_else(|| {
                    CodecErr::Data(format!("missing content field {content_key}"))
                })?;
                let out = if fields.len() == 1 {
                    vec![
                        from_toml_value(vm, &fields[0], cv, remaining, span)
                            .map_err(|e| prefix_err(e, content_key))?,
                    ]
                } else {
                    let toml::Value::Array(xs) = cv else {
                        return Err(CodecErr::Data(format!("{content_key}: expected '['")));
                    };
                    if xs.len() != fields.len() {
                        return Err(CodecErr::Data(format!("{content_key}: expected ']'")));
                    }
                    let mut out = Vec::with_capacity(fields.len());
                    for (f, x) in fields.iter().zip(xs) {
                        out.push(
                            from_toml_value(vm, f, x, remaining, span)
                                .map_err(|e| prefix_err(e, content_key))?,
                        );
                    }
                    out
                };
                Ok(variant(tag, out)?)
            }
            EnumTagging::Untagged => {
                for tag in &ewire.order {
                    let fields = &tags[tag];
                    if fields.len() != 1 {
                        continue;
                    }
                    match from_toml_table(vm, &fields[0], table.clone(), remaining, span) {
                        Ok(v) => return Ok(variant(tag, vec![v])?),
                        Err(CodecErr::Trap(t)) => return Err(CodecErr::Trap(t)),
                        Err(CodecErr::Data(_)) => continue,
                    }
                }
                Err(CodecErr::Data(format!(
                    "no variant of {} matched input",
                    short(enum_name)
                )))
            }
            _ => Err(CodecErr::Data("expected TOML table".into())),
        },
        Shape::EnumMap(name, variants, value_shape) => {
            let mut slots: Vec<Option<V>> = vec![None; variants.len()];
            for (k, v) in table {
                let idx = variants
                    .iter()
                    .position(|t| short(t) == k.as_str())
                    .ok_or_else(|| CodecErr::Data(unknown("variant", &k)))?;
                let parsed = from_toml_value(vm, value_shape, v, remaining, span)
                    .map_err(|e| prefix_err(e, &k))?;
                slots[idx] = Some(parsed);
            }
            let mut values = Vec::with_capacity(variants.len());
            for (i, slot) in slots.into_iter().enumerate() {
                match slot {
                    Some(v) => values.push(v),
                    None => {
                        return Err(CodecErr::Data(format!(
                            "missing variant {}",
                            short(&variants[i])
                        )));
                    }
                }
            }
            let layout = crate::value::EnumLayout::new(name.as_str(), variants.clone());
            Ok(V::enum_map(layout, values, span).map_err(|d| d.message)?)
        }
        _ => Err(CodecErr::Data("expected TOML table".into())),
    }
}

fn from_toml_value<M: CodecVm>(
    vm: &mut M,
    shape: &Shape,
    value: toml::Value,
    remaining: &mut usize,
    span: Span,
) -> Run<V, M::Error> {
    use toml::Value as T;
    match &value {
        T::Float(n) if !n.is_finite() => {
            return Err(CodecErr::Data("TOML: non-finite number".into()));
        }
        T::Datetime(_) => return Err(CodecErr::Data("TOML: quote dates and times".into())),
        _ => {}
    }
    let (shape, _nested) = shape.enter()?;
    let shape: &Shape = &shape;
    if let Shape::Maybe(inner) = shape {
        count(remaining)?;
        let v = from_toml_value(vm, inner, value, remaining, span)?;
        return Ok(variant("Some", vec![v])?);
    }
    if let Shape::Custom {
        wire,
        decode,
        decode_result,
        ..
    } = shape
    {
        let w = from_toml_value(vm, wire, value, remaining, span)?;
        return custom_decode(vm, decode, *decode_result, w, span);
    }
    if let T::Table(table) = value {
        return from_toml_table(vm, shape, table, remaining, span);
    }
    count(remaining)?;
    match shape {
        Shape::Text => match value {
            T::String(s) => Ok(string(s)),
            _ => Err(CodecErr::Data("expected '\"'".into())),
        },
        Shape::Char => match value {
            T::String(s) => {
                let mut chars = s.chars();
                let c = chars.next().ok_or("expected one character")?;
                if chars.next().is_some() {
                    return Err(CodecErr::Data("expected one character".into()));
                }
                Ok(V::Lit(L::Char(c)))
            }
            _ => Err(CodecErr::Data("expected '\"'".into())),
        },
        Shape::Bool => match value {
            T::Boolean(b) => Ok(V::Lit(L::Bool(b))),
            _ => Err(CodecErr::Data("expected true or false".into())),
        },
        Shape::Int => match value {
            T::Integer(n) => Ok(V::Lit(L::Int(n))),
            _ => Err(CodecErr::Data("expected signed 64-bit integer".into())),
        },
        Shape::Float => match value {
            T::Float(n) => Ok(V::Lit(L::Float(n))),
            T::Integer(n) => Ok(V::Lit(L::Float(n as f64))),
            _ => Err(CodecErr::Data("expected finite F64".into())),
        },
        Shape::Quantity { dim, unit } => {
            if let Some(u) = unit {
                let raw = match value {
                    T::Float(n) => n,
                    T::Integer(n) => n as f64,
                    _ => return Err(CodecErr::Data("expected numeric quantity".into())),
                };
                let si = raw * u.scale + u.offset;
                Ok(quantity_value(*dim, si)?)
            } else {
                match value {
                    T::String(text) => Ok(parse_quantity_text(&text, *dim, '.')?),
                    _ => Err(CodecErr::Data(
                        "expected quantity table {\"value\", \"unit\"} or string".into(),
                    )),
                }
            }
        }
        Shape::Array(item) => match value {
            T::Array(xs) => match item.as_ref() {
                Shape::Int if !xs.is_empty() => {
                    let mut words = Vec::with_capacity(xs.len());
                    for x in xs {
                        match x {
                            T::Float(n) if !n.is_finite() => {
                                return Err(CodecErr::Data("TOML: non-finite number".into()));
                            }
                            T::Datetime(_) => {
                                return Err(CodecErr::Data("TOML: quote dates and times".into()));
                            }
                            T::Table(_) => {
                                count(remaining)?;
                                return Err(CodecErr::Data("expected TOML table".into()));
                            }
                            T::Integer(n) => {
                                count(remaining)?;
                                words.push(n as u64);
                            }
                            _ => {
                                count(remaining)?;
                                return Err(CodecErr::Data(
                                    "expected signed 64-bit integer".into(),
                                ));
                            }
                        }
                    }
                    Ok(V::Array(Buffer::packed(Kind::Int, words), 1))
                }
                Shape::Float if !xs.is_empty() => {
                    let mut words = Vec::with_capacity(xs.len());
                    for x in xs {
                        match x {
                            T::Float(n) if !n.is_finite() => {
                                return Err(CodecErr::Data("TOML: non-finite number".into()));
                            }
                            T::Datetime(_) => {
                                return Err(CodecErr::Data("TOML: quote dates and times".into()));
                            }
                            T::Table(_) => {
                                count(remaining)?;
                                return Err(CodecErr::Data("expected TOML table".into()));
                            }
                            T::Float(n) => {
                                count(remaining)?;
                                words.push(n.to_bits());
                            }
                            T::Integer(n) => {
                                count(remaining)?;
                                words.push((n as f64).to_bits());
                            }
                            _ => {
                                count(remaining)?;
                                return Err(CodecErr::Data("expected finite F64".into()));
                            }
                        }
                    }
                    Ok(V::Array(Buffer::packed(Kind::Float, words), 1))
                }
                Shape::Bool if !xs.is_empty() => {
                    let mut words = Vec::with_capacity(xs.len());
                    for x in xs {
                        match x {
                            T::Float(n) if !n.is_finite() => {
                                return Err(CodecErr::Data("TOML: non-finite number".into()));
                            }
                            T::Datetime(_) => {
                                return Err(CodecErr::Data("TOML: quote dates and times".into()));
                            }
                            T::Table(_) => {
                                count(remaining)?;
                                return Err(CodecErr::Data("expected TOML table".into()));
                            }
                            T::Boolean(b) => {
                                count(remaining)?;
                                words.push(b as u64);
                            }
                            _ => {
                                count(remaining)?;
                                return Err(CodecErr::Data("expected true or false".into()));
                            }
                        }
                    }
                    Ok(V::Array(Buffer::packed(Kind::Bool, words), 1))
                }
                _ => {
                    let mut out = Vec::with_capacity(xs.len());
                    for x in xs {
                        out.push(from_toml_value(vm, item, x, remaining, span)?);
                    }
                    Ok(V::array(out, span).map_err(|d| d.message)?)
                }
            },
            _ => Err(CodecErr::Data("expected '['".into())),
        },
        Shape::Tuple(fields) => match value {
            T::Array(xs) if xs.len() == fields.len() => {
                let mut out = Vec::with_capacity(fields.len());
                for (f, x) in fields.iter().zip(xs) {
                    out.push(from_toml_value(vm, f, x, remaining, span)?);
                }
                Ok(variant(TUPLE, out)?)
            }
            _ => Err(CodecErr::Data("expected tuple array".into())),
        },
        Shape::EnumSet(name, variants) => match value {
            T::Array(xs) => {
                let layout = crate::value::EnumLayout::new(name.as_str(), variants.clone());
                let mut set = crate::value::EnumSet::empty(layout);
                for x in xs {
                    match x {
                        T::Float(n) if !n.is_finite() => {
                            return Err(CodecErr::Data("TOML: non-finite number".into()));
                        }
                        T::Datetime(_) => {
                            return Err(CodecErr::Data("TOML: quote dates and times".into()));
                        }
                        T::Table(_) => {
                            count(remaining)?;
                            return Err(CodecErr::Data("expected TOML table".into()));
                        }
                        T::String(s) => {
                            count(remaining)?;
                            let idx = variants
                                .iter()
                                .position(|t| short(t) == s.as_str())
                                .ok_or_else(|| CodecErr::Data(unknown("variant", &s)))?;
                            set.set_bit(idx);
                        }
                        _ => {
                            count(remaining)?;
                            return Err(CodecErr::Data("expected '\"'".into()));
                        }
                    }
                }
                Ok(V::EnumSet(std::sync::Arc::new(set)))
            }
            _ => Err(CodecErr::Data("expected '['".into())),
        },
        Shape::Variants(enum_name, tags, ewire) => match &ewire.tagging {
            EnumTagging::External if ewire.unit_as_string => match value {
                T::String(s) => {
                    let (tag, _) = tags
                        .iter()
                        .find(|(t, fs)| fs.is_empty() && ewire.key(t) == s.as_str())
                        .ok_or_else(|| CodecErr::Data(unknown("variant", &s)))?;
                    Ok(variant(tag, vec![])?)
                }
                _ => Err(CodecErr::Data("expected '{'".into())),
            },
            EnumTagging::Untagged => {
                for tag in &ewire.order {
                    let fields = &tags[tag];
                    let attempt: Run<V, M::Error> = if fields.is_empty() {
                        if ewire.unit_as_string {
                            match &value {
                                T::String(s) if s.as_str() == ewire.key(tag) => {
                                    Ok(variant(tag, vec![])?)
                                }
                                _ => Err(CodecErr::Data("unit variant mismatch".into())),
                            }
                        } else {
                            Err(CodecErr::Data(
                                "TOML cannot represent null unit variant".into(),
                            ))
                        }
                    } else if fields.len() == 1 {
                        from_toml_value(vm, &fields[0], value.clone(), remaining, span)
                            .and_then(|v| Ok(variant(tag, vec![v])?))
                    } else {
                        match value.clone() {
                            T::Array(xs) if xs.len() == fields.len() => {
                                let mut out = Vec::with_capacity(fields.len());
                                let mut failed = None;
                                for (f, x) in fields.iter().zip(xs) {
                                    match from_toml_value(vm, f, x, remaining, span) {
                                        Ok(v) => out.push(v),
                                        Err(e) => {
                                            failed = Some(e);
                                            break;
                                        }
                                    }
                                }
                                match failed {
                                    Some(e) => Err(e),
                                    None => Ok(variant(tag, out)?),
                                }
                            }
                            _ => Err(CodecErr::Data("expected array".into())),
                        }
                    };
                    match attempt {
                        Ok(v) => return Ok(v),
                        Err(CodecErr::Trap(t)) => return Err(CodecErr::Trap(t)),
                        Err(CodecErr::Data(_)) => continue,
                    }
                }
                Err(CodecErr::Data(format!(
                    "no variant of {} matched input",
                    short(enum_name)
                )))
            }
            _ => Err(CodecErr::Data("expected '{'".into())),
        },
        Shape::Record(..) | Shape::Map(_) | Shape::EnumMap(..) => {
            Err(CodecErr::Data("expected '{'".into()))
        }
        Shape::Maybe(_)
        | Shape::Custom { .. }
        | Shape::Ref(_)
        | Shape::Witnessed
        | Shape::F32
        | Shape::Fixed(_)
        | Shape::Unit
        | Shape::Result(..) => {
            unreachable!()
        }
    }
}

/// A YAML document read into JSON values with the decoded type as a guide:
/// where the type expects text (`String` or `Char`, also inside `Option`,
/// arrays, tuples, maps and record fields), a plain scalar is read as its
/// text, so `no`, `0123` and `1.0` stay as written (ADR 0144). Elsewhere
/// YAML resolves scalars as before, and the Shape check reports mismatches.
#[derive(Clone, Copy)]
struct YamlSeed<'a>(&'a Shape);

impl<'de> serde::de::DeserializeSeed<'de> for YamlSeed<'_> {
    type Value = serde_json::Value;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        let shape = self.0.resolved();
        let shape: &Shape = &shape;
        match shape {
            // Through deserialize_option so that a null still reaches the
            // Shape check, which names what was found.
            Shape::Text | Shape::Char | Shape::Maybe(_) => d.deserialize_option(YamlVisitor(shape)),
            Shape::Custom { wire, .. } => YamlSeed(wire).deserialize(d),
            Shape::Array(_) | Shape::Tuple(_) | Shape::Map(_) | Shape::Record(..) => {
                d.deserialize_any(YamlVisitor(shape))
            }
            _ => serde::Deserialize::deserialize(d),
        }
    }
}

struct YamlVisitor<'a>(&'a Shape);

impl<'de> serde::de::Visitor<'de> for YamlVisitor<'_> {
    type Value = serde_json::Value;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a YAML value")
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(serde_json::Value::String(v.to_owned()))
    }
    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(serde_json::Value::String(v))
    }
    fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Bool(v))
    }
    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(v.into())
    }
    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(v.into())
    }
    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Ok(serde_json::Number::from_f64(v).map_or(serde_json::Value::Null, Into::into))
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }
    fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        match self.0 {
            Shape::Maybe(inner) => serde::de::DeserializeSeed::deserialize(YamlSeed(inner), d),
            Shape::Text | Shape::Char => d.deserialize_string(self),
            other => serde::de::DeserializeSeed::deserialize(YamlSeed(other), d),
        }
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::new();
        loop {
            let item = match self.0 {
                Shape::Array(element) => seq.next_element_seed(YamlSeed(element))?,
                Shape::Tuple(items) if out.len() < items.len() => {
                    seq.next_element_seed(YamlSeed(&items[out.len()]))?
                }
                _ => seq.next_element::<serde_json::Value>()?,
            };
            match item {
                Some(v) => out.push(v),
                None => return Ok(serde_json::Value::Array(out)),
            }
        }
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut out = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let field = match self.0 {
                Shape::Map(value) => Some(&**value),
                Shape::Record(_, fields, wire) => wire
                    .field_for(&key, fields, crate::codec::FormatKind::Serde)
                    .map(|(_, shape)| shape),
                _ => None,
            };
            let value = match field {
                Some(shape) => map.next_value_seed(YamlSeed(shape))?,
                None => map.next_value::<serde_json::Value>()?,
            };
            out.insert(key, value);
        }
        Ok(serde_json::Value::Object(out))
    }
}

// The format parser is responsible for syntax, duplicate keys and resource
// limits. Only the checked Shape constructs Shiki records, options and enums.
fn decode_direct<M: CodecVm>(
    vm: &mut M,
    shape: &Shape,
    raw: &str,
    yaml: bool,
    span: Span,
) -> Run<V, M::Error> {
    if raw.len() > MAX_BYTES {
        return Err(CodecErr::Data("input exceeds 4 MiB".into()));
    }
    let mut remaining = MAX_VALUES;
    if yaml {
        use serde_saphyr::{Budget, MergeKeyPolicy, NonFiniteFloatPolicy, Options};
        let mut options = Options::default();
        let mut budget = Budget::default();
        budget.max_anchors = 0;
        budget.max_aliases = 0;
        budget.max_depth = 48;
        budget.max_nodes = 262144;
        budget.flow_nesting_limit = 48;
        budget.max_documents = 1;
        options.budget = Some(budget);
        options.merge_keys = MergeKeyPolicy::Error;
        options.non_finite_float_policy = NonFiniteFloatPolicy::Reject;
        let value = serde_saphyr::with_deserializer_from_str_with_options(raw, options, |d| {
            serde::de::DeserializeSeed::deserialize(YamlSeed(shape), d)
        })
        .map_err(|e| {
            CodecErr::Data(format!(
                "YAML: {}",
                e.to_string().chars().take(256).collect::<String>()
            ))
        })?;
        from_json_value(vm, shape, value, &mut remaining, span)
    } else {
        let doc: toml::Table =
            toml::from_str(raw).map_err(|e| CodecErr::Data(format!("TOML: {}", e.message())))?;
        // Reject non-finite floats and native datetimes before shape validation
        // to preserve exact TOML error precedence.
        let mut pending = doc.values().collect::<Vec<_>>();
        while let Some(item) = pending.pop() {
            match item {
                toml::Value::Float(n) if !n.is_finite() => {
                    return Err(CodecErr::Data("TOML: non-finite number".into()));
                }
                toml::Value::Datetime(_) => {
                    return Err(CodecErr::Data("TOML: quote dates and times".into()));
                }
                toml::Value::Array(xs) => pending.extend(xs),
                toml::Value::Table(row) => pending.extend(row.values()),
                _ => {}
            }
        }
        from_toml_table(vm, shape, doc, &mut remaining, span)
    }
}

fn json_to_toml(value: serde_json::Value) -> Data<toml::Value> {
    use serde_json::Value as J;
    use toml::Value as T;
    Ok(match value {
        J::Null => {
            return Err("TOML does not support null values; use @serde(skip_if_none)".into());
        }
        J::Bool(b) => T::Boolean(b),
        J::Number(n) => {
            if let Some(i) = n.as_i64() {
                T::Integer(i)
            } else if let Some(f) = n.as_f64().filter(|f| f.is_finite()) {
                T::Float(f)
            } else {
                return Err("TOML: expected signed 64-bit integer or finite float".into());
            }
        }
        J::String(s) => T::String(s),
        J::Array(xs) => {
            let mut out = Vec::with_capacity(xs.len());
            for x in xs {
                out.push(json_to_toml(x)?);
            }
            T::Array(out)
        }
        J::Object(map) => {
            let mut table = toml::Table::new();
            for (k, v) in map {
                table.insert(k, json_to_toml(v)?);
            }
            T::Table(table)
        }
    })
}

fn encode_direct<M: CodecVm>(
    vm: &mut M,
    shape: &Shape,
    input: &V,
    yaml: bool,
    span: Span,
) -> Run<V, M::Error> {
    let mut est_bytes = 0usize;
    let value = to_json_value(vm, shape, input, &mut est_bytes, span)?;
    let out = if yaml {
        serde_saphyr::to_string(&value).map_err(|e| CodecErr::Data(e.to_string()))?
    } else {
        let toml_val = json_to_toml(value)?;
        toml::to_string(&toml_val).map_err(|e| CodecErr::Data(e.to_string()))?
    };
    if out.len() > MAX_BYTES {
        return Err(CodecErr::Data("encoded document exceeds 4 MiB".into()));
    }
    Ok(string(out))
}

pub(crate) fn convert<M: CodecVm>(
    vm: &mut M,
    shape: &Shape,
    name: &str,
    input: &V,
    span: Span,
) -> Result<V, M::Error> {
    let yaml = name.starts_with("Yaml.");
    let res = if name.ends_with(".decode") {
        decode_direct(vm, shape, text(input), yaml, span)
    } else {
        encode_direct(vm, shape, input, yaml, span)
    };
    match res {
        Ok(v) => Ok(V::variant("Ok", vec![v], span)?),
        Err(CodecErr::Data(msg)) => Ok(V::variant("Err", vec![string(msg)], span)?),
        Err(CodecErr::Trap(err)) => Err(err),
    }
}
