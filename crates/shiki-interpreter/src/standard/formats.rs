use super::{Data, result, string, text};
use crate::{
    array::{Buffer, Kind},
    codec::Shape,
    value::Value as V,
};
use shiki_syntax::{Fallible, Literal as L, Span, TUPLE};
use std::collections::BTreeMap;

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_VALUES: usize = 262144;

fn short(name: &str) -> &str {
    name.rsplit("::").next().unwrap()
}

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

fn to_json_value(shape: &Shape, value: &V, bytes: &mut usize) -> Data<serde_json::Value> {
    use serde_json::{Map, Number, Value as J};
    Ok(match (shape, value) {
        (Shape::Text, V::Lit(L::String(s))) => {
            charge(bytes, s.len())?;
            J::String(s.clone())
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
        (Shape::Maybe(inner), V::Variant(_, fields, _)) => match fields.first() {
            Some(v) => to_json_value(inner, v, bytes)?,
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
                        out.push(to_json_value(item, v, bytes)?);
                    }
                    out
                }
            };
            J::Array(out)
        }
        (Shape::Tuple(fields), V::Variant(_, values, _)) => {
            charge(bytes, fields.len().saturating_add(1).max(2))?;
            let mut out = Vec::with_capacity(fields.len());
            for (s, v) in fields.iter().zip(values.iter()) {
                out.push(to_json_value(s, v, bytes)?);
            }
            J::Array(out)
        }
        (Shape::Record(_, fields, _), V::Record(_, values, _)) => {
            charge(bytes, 2)?;
            let mut map = Map::with_capacity(fields.len());
            for ((k, field), v) in fields.iter().zip(values.values()) {
                charge(bytes, k.len() + 2)?;
                map.insert(k.clone(), to_json_value(field, v, bytes)?);
            }
            J::Object(map)
        }
        (Shape::Variants(tags), V::Variant(tag, values, _)) => {
            let short_tag = short(tag);
            charge(bytes, short_tag.len() + 2)?;
            let mut arr = Vec::with_capacity(values.len());
            for (s, v) in tags[tag].iter().zip(values.iter()) {
                arr.push(to_json_value(s, v, bytes)?);
            }
            let mut map = Map::with_capacity(1);
            map.insert(short_tag.to_owned(), J::Array(arr));
            J::Object(map)
        }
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
                out.insert(k.to_owned(), to_json_value(value_shape, val, bytes)?);
            }
            J::Object(out)
        }
        _ => return Err("expected finite number or boolean".into()),
    })
}

fn from_json_value(shape: &Shape, value: serde_json::Value, remaining: &mut usize) -> Data<V> {
    use serde_json::Value as J;
    count(remaining)?;
    match shape {
        Shape::Text => match value {
            J::String(s) => Ok(string(s)),
            _ => Err("expected '\"'".into()),
        },
        Shape::Char => match value {
            J::String(s) => {
                let mut chars = s.chars();
                let c = chars.next().ok_or("expected one character")?;
                if chars.next().is_some() {
                    return Err("expected one character".into());
                }
                Ok(V::Lit(L::Char(c)))
            }
            _ => Err("expected '\"'".into()),
        },
        Shape::Bool => match value {
            J::Bool(b) => Ok(V::Lit(L::Bool(b))),
            _ => Err("expected true or false".into()),
        },
        Shape::Int => match value {
            J::Number(n) => n
                .as_i64()
                .map(|x| V::Lit(L::Int(x)))
                .ok_or_else(|| "expected signed 64-bit integer".into()),
            _ => Err("expected decimal digits".into()),
        },
        Shape::Float => match value {
            J::Number(n) => n
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| V::Lit(L::Float(x)))
                .ok_or_else(|| "expected finite F64".into()),
            _ => Err("expected decimal digits".into()),
        },
        Shape::Maybe(inner) => match value {
            J::Null => variant("None", vec![]),
            other => variant("Some", vec![from_json_value(inner, other, remaining)?]),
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
                            _ => return Err("expected decimal digits".into()),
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
                            _ => return Err("expected decimal digits".into()),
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
                            _ => return Err("expected true or false".into()),
                        }
                    }
                    Ok(V::Array(Buffer::packed(Kind::Bool, words), 1))
                }
                _ => {
                    let mut out = Vec::with_capacity(xs.len());
                    for x in xs {
                        out.push(from_json_value(item, x, remaining)?);
                    }
                    V::array(out, Span::default()).map_err(|d| d.message)
                }
            },
            _ => Err("expected '['".into()),
        },
        Shape::Tuple(fields) => match value {
            J::Array(xs) if xs.len() == fields.len() => {
                let mut out = Vec::with_capacity(fields.len());
                for (f, x) in fields.iter().zip(xs) {
                    out.push(from_json_value(f, x, remaining)?);
                }
                variant(TUPLE, out)
            }
            _ => Err("expected tuple array".into()),
        },
        Shape::Record(name, fields, _) => match value {
            J::Object(map) => {
                let mut values = BTreeMap::new();
                for (k, v) in map {
                    let field = fields.get(&k).ok_or_else(|| unknown("field", &k))?;
                    let parsed =
                        from_json_value(field, v, remaining).map_err(|e| format!("{k}: {e}"))?;
                    values.insert(k, parsed);
                }
                if values.len() < fields.len() {
                    for (k, field) in fields {
                        if !values.contains_key(k) {
                            if !matches!(field, Shape::Maybe(_)) {
                                return Err(format!("missing field {k}"));
                            }
                            count(remaining)?;
                            values.insert(k.clone(), variant("None", vec![])?);
                        }
                    }
                }
                V::record(name, values, Span::default()).map_err(|d| d.message)
            }
            _ => Err("expected '{'".into()),
        },
        Shape::Variants(tags) => match value {
            J::Object(map) if map.len() == 1 => {
                let (k, v) = map.into_iter().next().unwrap();
                let (tag, fields) = tags
                    .iter()
                    .find(|(t, _)| short(t) == k.as_str())
                    .ok_or_else(|| unknown("variant", &k))?;
                let J::Array(xs) = v else {
                    return Err("expected '['".into());
                };
                if xs.len() != fields.len() {
                    return Err("expected ']'".into());
                }
                let mut out = Vec::with_capacity(fields.len());
                for (f, x) in fields.iter().zip(xs) {
                    out.push(from_json_value(f, x, remaining)?);
                }
                variant(tag, out)
            }
            _ => Err("expected '{'".into()),
        },
        Shape::EnumSet(name, variants) => match value {
            J::Array(xs) => {
                let layout = crate::value::EnumLayout::new(name.as_str(), variants.clone());
                let mut set = crate::value::EnumSet::empty(layout);
                for x in xs {
                    count(remaining)?;
                    let J::String(s) = x else {
                        return Err("expected '\"'".into());
                    };
                    let idx = variants
                        .iter()
                        .position(|t| short(t) == s.as_str())
                        .ok_or_else(|| unknown("variant", &s))?;
                    set.set_bit(idx);
                }
                Ok(V::EnumSet(std::sync::Arc::new(set)))
            }
            _ => Err("expected '['".into()),
        },
        Shape::EnumMap(name, variants, value_shape) => match value {
            J::Object(map) => {
                let mut slots: Vec<Option<V>> = vec![None; variants.len()];
                for (k, v) in map {
                    let idx = variants
                        .iter()
                        .position(|t| short(t) == k.as_str())
                        .ok_or_else(|| unknown("variant", &k))?;
                    let parsed = from_json_value(value_shape, v, remaining)
                        .map_err(|e| format!("{k}: {e}"))?;
                    slots[idx] = Some(parsed);
                }
                let mut values = Vec::with_capacity(variants.len());
                for (i, slot) in slots.into_iter().enumerate() {
                    match slot {
                        Some(v) => values.push(v),
                        None => return Err(format!("missing variant {}", short(&variants[i]))),
                    }
                }
                let layout = crate::value::EnumLayout::new(name.as_str(), variants.clone());
                V::enum_map(layout, values, Span::default()).map_err(|d| d.message)
            }
            _ => Err("expected '{'".into()),
        },
    }
}

fn from_toml_table(shape: &Shape, table: toml::Table, remaining: &mut usize) -> Data<V> {
    if let Shape::Maybe(inner) = shape {
        count(remaining)?;
        return variant("Some", vec![from_toml_table(inner, table, remaining)?]);
    }
    count(remaining)?;
    match shape {
        Shape::Record(name, fields, _) => {
            let mut values = BTreeMap::new();
            for (k, v) in table {
                let field = fields.get(&k).ok_or_else(|| unknown("field", &k))?;
                let parsed =
                    from_toml_value(field, v, remaining).map_err(|e| format!("{k}: {e}"))?;
                values.insert(k, parsed);
            }
            if values.len() < fields.len() {
                for (k, field) in fields {
                    if !values.contains_key(k) {
                        if !matches!(field, Shape::Maybe(_)) {
                            return Err(format!("missing field {k}"));
                        }
                        count(remaining)?;
                        values.insert(k.clone(), variant("None", vec![])?);
                    }
                }
            }
            V::record(name, values, Span::default()).map_err(|d| d.message)
        }
        Shape::Variants(tags) if table.len() == 1 => {
            let (k, v) = table.into_iter().next().unwrap();
            let (tag, fields) = tags
                .iter()
                .find(|(t, _)| short(t) == k.as_str())
                .ok_or_else(|| unknown("variant", &k))?;
            let toml::Value::Array(xs) = v else {
                return Err("expected '['".into());
            };
            if xs.len() != fields.len() {
                return Err("expected ']'".into());
            }
            let mut out = Vec::with_capacity(fields.len());
            for (f, x) in fields.iter().zip(xs) {
                out.push(from_toml_value(f, x, remaining)?);
            }
            variant(tag, out)
        }
        Shape::EnumMap(name, variants, value_shape) => {
            let mut slots: Vec<Option<V>> = vec![None; variants.len()];
            for (k, v) in table {
                let idx = variants
                    .iter()
                    .position(|t| short(t) == k.as_str())
                    .ok_or_else(|| unknown("variant", &k))?;
                let parsed =
                    from_toml_value(value_shape, v, remaining).map_err(|e| format!("{k}: {e}"))?;
                slots[idx] = Some(parsed);
            }
            let mut values = Vec::with_capacity(variants.len());
            for (i, slot) in slots.into_iter().enumerate() {
                match slot {
                    Some(v) => values.push(v),
                    None => return Err(format!("missing variant {}", short(&variants[i]))),
                }
            }
            let layout = crate::value::EnumLayout::new(name.as_str(), variants.clone());
            V::enum_map(layout, values, Span::default()).map_err(|d| d.message)
        }
        _ => Err("expected TOML table".into()),
    }
}

fn from_toml_value(shape: &Shape, value: toml::Value, remaining: &mut usize) -> Data<V> {
    use toml::Value as T;
    match &value {
        T::Float(n) if !n.is_finite() => return Err("TOML: non-finite number".into()),
        T::Datetime(_) => return Err("TOML: quote dates and times".into()),
        _ => {}
    }
    if let Shape::Maybe(inner) = shape {
        count(remaining)?;
        return variant("Some", vec![from_toml_value(inner, value, remaining)?]);
    }
    if let T::Table(table) = value {
        return from_toml_table(shape, table, remaining);
    }
    count(remaining)?;
    match shape {
        Shape::Text => match value {
            T::String(s) => Ok(string(s)),
            _ => Err("expected '\"'".into()),
        },
        Shape::Char => match value {
            T::String(s) => {
                let mut chars = s.chars();
                let c = chars.next().ok_or("expected one character")?;
                if chars.next().is_some() {
                    return Err("expected one character".into());
                }
                Ok(V::Lit(L::Char(c)))
            }
            _ => Err("expected '\"'".into()),
        },
        Shape::Bool => match value {
            T::Boolean(b) => Ok(V::Lit(L::Bool(b))),
            _ => Err("expected true or false".into()),
        },
        Shape::Int => match value {
            T::Integer(n) => Ok(V::Lit(L::Int(n))),
            _ => Err("expected signed 64-bit integer".into()),
        },
        Shape::Float => match value {
            T::Float(n) => Ok(V::Lit(L::Float(n))),
            T::Integer(n) => Ok(V::Lit(L::Float(n as f64))),
            _ => Err("expected finite F64".into()),
        },
        Shape::Array(item) => match value {
            T::Array(xs) => match item.as_ref() {
                Shape::Int if !xs.is_empty() => {
                    let mut words = Vec::with_capacity(xs.len());
                    for x in xs {
                        match x {
                            T::Float(n) if !n.is_finite() => {
                                return Err("TOML: non-finite number".into());
                            }
                            T::Datetime(_) => return Err("TOML: quote dates and times".into()),
                            T::Table(_) => {
                                count(remaining)?;
                                return Err("expected TOML table".into());
                            }
                            T::Integer(n) => {
                                count(remaining)?;
                                words.push(n as u64);
                            }
                            _ => {
                                count(remaining)?;
                                return Err("expected signed 64-bit integer".into());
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
                                return Err("TOML: non-finite number".into());
                            }
                            T::Datetime(_) => return Err("TOML: quote dates and times".into()),
                            T::Table(_) => {
                                count(remaining)?;
                                return Err("expected TOML table".into());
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
                                return Err("expected finite F64".into());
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
                                return Err("TOML: non-finite number".into());
                            }
                            T::Datetime(_) => return Err("TOML: quote dates and times".into()),
                            T::Table(_) => {
                                count(remaining)?;
                                return Err("expected TOML table".into());
                            }
                            T::Boolean(b) => {
                                count(remaining)?;
                                words.push(b as u64);
                            }
                            _ => {
                                count(remaining)?;
                                return Err("expected true or false".into());
                            }
                        }
                    }
                    Ok(V::Array(Buffer::packed(Kind::Bool, words), 1))
                }
                _ => {
                    let mut out = Vec::with_capacity(xs.len());
                    for x in xs {
                        out.push(from_toml_value(item, x, remaining)?);
                    }
                    V::array(out, Span::default()).map_err(|d| d.message)
                }
            },
            _ => Err("expected '['".into()),
        },
        Shape::Tuple(fields) => match value {
            T::Array(xs) if xs.len() == fields.len() => {
                let mut out = Vec::with_capacity(fields.len());
                for (f, x) in fields.iter().zip(xs) {
                    out.push(from_toml_value(f, x, remaining)?);
                }
                variant(TUPLE, out)
            }
            _ => Err("expected tuple array".into()),
        },
        Shape::EnumSet(name, variants) => match value {
            T::Array(xs) => {
                let layout = crate::value::EnumLayout::new(name.as_str(), variants.clone());
                let mut set = crate::value::EnumSet::empty(layout);
                for x in xs {
                    match x {
                        T::Float(n) if !n.is_finite() => {
                            return Err("TOML: non-finite number".into());
                        }
                        T::Datetime(_) => return Err("TOML: quote dates and times".into()),
                        T::Table(_) => {
                            count(remaining)?;
                            return Err("expected TOML table".into());
                        }
                        T::String(s) => {
                            count(remaining)?;
                            let idx = variants
                                .iter()
                                .position(|t| short(t) == s.as_str())
                                .ok_or_else(|| unknown("variant", &s))?;
                            set.set_bit(idx);
                        }
                        _ => {
                            count(remaining)?;
                            return Err("expected '\"'".into());
                        }
                    }
                }
                Ok(V::EnumSet(std::sync::Arc::new(set)))
            }
            _ => Err("expected '['".into()),
        },
        Shape::Record(..) | Shape::Variants(..) | Shape::EnumMap(..) => Err("expected '{'".into()),
        Shape::Maybe(_) => unreachable!(),
    }
}

// The format parser is responsible for syntax, duplicate keys and resource
// limits. Only the checked Shape constructs Shiki records, options and enums.
fn decode_direct(shape: &Shape, raw: &str, yaml: bool) -> Data<V> {
    if raw.len() > MAX_BYTES {
        return Err("input exceeds 4 MiB".into());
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
        let value: serde_json::Value =
            serde_saphyr::from_str_with_options(raw, options).map_err(|e| {
                format!(
                    "YAML: {}",
                    e.to_string().chars().take(256).collect::<String>()
                )
            })?;
        from_json_value(shape, value, &mut remaining)
    } else {
        let doc: toml::Table = toml::from_str(raw).map_err(|e| format!("TOML: {}", e.message()))?;
        // Reject non-finite floats and native datetimes before shape validation
        // to preserve exact TOML error precedence.
        let mut pending = doc.values().collect::<Vec<_>>();
        while let Some(item) = pending.pop() {
            match item {
                toml::Value::Float(n) if !n.is_finite() => {
                    return Err("TOML: non-finite number".into());
                }
                toml::Value::Datetime(_) => return Err("TOML: quote dates and times".into()),
                toml::Value::Array(xs) => pending.extend(xs),
                toml::Value::Table(row) => pending.extend(row.values()),
                _ => {}
            }
        }
        from_toml_table(shape, doc, &mut remaining)
    }
}

fn encode_direct(shape: &Shape, input: &V, yaml: bool) -> Data<V> {
    let mut est_bytes = 0usize;
    let value = to_json_value(shape, input, &mut est_bytes)?;
    let out = if yaml {
        serde_saphyr::to_string(&value).map_err(|e| e.to_string())?
    } else {
        toml::to_string(&value).map_err(|e| e.to_string())?
    };
    if out.len() > MAX_BYTES {
        return Err("encoded document exceeds 4 MiB".into());
    }
    Ok(string(out))
}

pub fn convert(shape: &Shape, name: &str, input: &V, span: Span) -> Fallible<V> {
    let yaml = name.starts_with("Yaml.");
    if name.ends_with(".decode") {
        result(decode_direct(shape, text(input), yaml), span)
    } else {
        result(encode_direct(shape, input, yaml), span)
    }
}
