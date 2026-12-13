use super::{Data, result, string, text};
use crate::{
    array::{Buffer, Kind},
    codec::Shape,
    value::Value as V,
};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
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

fn validate_and_charge(shape: &Shape, value: &V, bytes: &mut usize) -> Data<()> {
    match (shape, value) {
        (Shape::Text, V::Lit(L::String(s))) => charge(bytes, s.len())?,
        (Shape::Char, V::Lit(L::Char(c))) => charge(bytes, c.len_utf8())?,
        (Shape::Bool, V::Lit(L::Bool(b))) => charge(bytes, if *b { 4 } else { 5 })?,
        (Shape::Int, V::Lit(L::Int(n))) => charge(bytes, if *n < 0 { 2 } else { 1 })?,
        (Shape::Float, V::Tracked(n, _)) => {
            crate::autodiff::unsupported();
            charge(bytes, 1)?;
            if !n.is_finite() {
                return Err("expected finite number or boolean".into());
            }
        }
        (Shape::Float, V::Lit(L::Float(n))) => {
            charge(bytes, 1)?;
            if !n.is_finite() {
                return Err("expected finite number or boolean".into());
            }
        }
        (Shape::Maybe(inner), V::Variant(_, fields, _)) => match fields.first() {
            Some(v) => validate_and_charge(inner, v, bytes)?,
            None => charge(bytes, 4)?,
        },
        (Shape::Array(item), V::Array(values, _)) => match (item.as_ref(), values) {
            (Shape::Int, Buffer::Packed(p)) if p.kind == Kind::Int => {
                charge(bytes, values.len().saturating_mul(2).max(2))?;
            }
            (Shape::Float, Buffer::Packed(p)) if p.kind == Kind::Float => {
                charge(bytes, values.len().saturating_mul(2).max(2))?;
                for &w in &p.data {
                    if !f64::from_bits(w).is_finite() {
                        return Err("expected finite number or boolean".into());
                    }
                }
            }
            (Shape::Bool, Buffer::Packed(p)) if p.kind == Kind::Bool => {
                charge(bytes, values.len().saturating_mul(5).max(2))?;
            }
            _ => {
                charge(bytes, values.len().saturating_add(1).max(2))?;
                for v in values.iter() {
                    validate_and_charge(item, v, bytes)?;
                }
            }
        },
        (Shape::Tuple(fields), V::Variant(_, values, _)) => {
            charge(bytes, fields.len().saturating_add(1).max(2))?;
            for (s, v) in fields.iter().zip(values.iter()) {
                validate_and_charge(s, v, bytes)?;
            }
        }
        (Shape::Record(_, fields, _), V::Record(_, values, _)) => {
            charge(bytes, 2)?;
            for ((k, field), v) in fields.iter().zip(values.values()) {
                charge(bytes, k.len() + 2)?;
                validate_and_charge(field, v, bytes)?;
            }
        }
        (Shape::Variants(tags), V::Variant(tag, values, _)) => {
            let short_tag = short(tag);
            charge(bytes, short_tag.len() + 2)?;
            for (s, v) in tags[tag].iter().zip(values.iter()) {
                validate_and_charge(s, v, bytes)?;
            }
        }
        _ => return Err("expected finite number or boolean".into()),
    }
    Ok(())
}

struct SerializeValue<'a>(&'a Shape, &'a V);

struct SerializeVariantPayload<'a>(&'a [Shape], &'a [V]);

impl Serialize for SerializeVariantPayload<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.1.len()))?;
        for (s, v) in self.0.iter().zip(self.1.iter()) {
            seq.serialize_element(&SerializeValue(s, v))?;
        }
        seq.end()
    }
}

impl Serialize for SerializeValue<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match (self.0, self.1) {
            (Shape::Text, V::Lit(L::String(s))) => serializer.serialize_str(s),
            (Shape::Char, V::Lit(L::Char(c))) => {
                let mut buf = [0u8; 4];
                serializer.serialize_str(c.encode_utf8(&mut buf))
            }
            (Shape::Bool, V::Lit(L::Bool(b))) => serializer.serialize_bool(*b),
            (Shape::Int, V::Lit(L::Int(n))) => serializer.serialize_i64(*n),
            (Shape::Float, V::Tracked(n, _)) | (Shape::Float, V::Lit(L::Float(n))) => {
                serializer.serialize_f64(*n)
            }
            (Shape::Maybe(inner), V::Variant(_, fields, _)) => match fields.first() {
                Some(v) => SerializeValue(inner, v).serialize(serializer),
                None => serializer.serialize_unit(),
            },
            (Shape::Array(item), V::Array(values, _)) => match (item.as_ref(), values) {
                (Shape::Int, Buffer::Packed(p)) if p.kind == Kind::Int => {
                    let mut seq = serializer.serialize_seq(Some(p.data.len()))?;
                    for &w in &p.data {
                        seq.serialize_element(&(w as i64))?;
                    }
                    seq.end()
                }
                (Shape::Float, Buffer::Packed(p)) if p.kind == Kind::Float => {
                    let mut seq = serializer.serialize_seq(Some(p.data.len()))?;
                    for &w in &p.data {
                        seq.serialize_element(&f64::from_bits(w))?;
                    }
                    seq.end()
                }
                (Shape::Bool, Buffer::Packed(p)) if p.kind == Kind::Bool => {
                    let mut seq = serializer.serialize_seq(Some(p.data.len()))?;
                    for &w in &p.data {
                        seq.serialize_element(&(w != 0))?;
                    }
                    seq.end()
                }
                _ => {
                    let mut seq = serializer.serialize_seq(Some(values.len()))?;
                    for v in values.iter() {
                        seq.serialize_element(&SerializeValue(item, v))?;
                    }
                    seq.end()
                }
            },
            (Shape::Tuple(fields), V::Variant(_, values, _)) => {
                let mut seq = serializer.serialize_seq(Some(fields.len()))?;
                for (s, v) in fields.iter().zip(values.iter()) {
                    seq.serialize_element(&SerializeValue(s, v))?;
                }
                seq.end()
            }
            (Shape::Record(_, fields, _), V::Record(_, values, _)) => {
                let mut map = serializer.serialize_map(Some(fields.len()))?;
                for ((k, field), v) in fields.iter().zip(values.values()) {
                    map.serialize_entry(k, &SerializeValue(field, v))?;
                }
                map.end()
            }
            (Shape::Variants(tags), V::Variant(tag, values, _)) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(short(tag), &SerializeVariantPayload(&tags[tag], values))?;
                map.end()
            }
            _ => unreachable!("validated before serialization"),
        }
    }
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
        Shape::Record(..) | Shape::Variants(..) => Err("expected '{'".into()),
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
    validate_and_charge(shape, input, &mut est_bytes)?;
    let adapter = SerializeValue(shape, input);
    let out = if yaml {
        serde_saphyr::to_string(&adapter).map_err(|e| e.to_string())?
    } else {
        toml::to_string(&adapter).map_err(|e| e.to_string())?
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
