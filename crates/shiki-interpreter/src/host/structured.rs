//! The checker closes the output type before any I/O. Keep the input JSON
//! intact until the checked decoder sees it, including duplicate keys.
use super::{Control, LIMIT, Result, Shape, Value, int};
use serde::Deserialize;
use serde_json::{Value as Json, json, value::RawValue};
use shiki_syntax::{Literal, Span};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply<'a> {
    jsonrpc: String,
    id: i64,
    #[serde(borrow)]
    result: &'a RawValue,
}

pub(super) fn rpc(reply: &str, schema: Option<&Shape>) -> Result<Value> {
    let msg: Reply =
        serde_json::from_str(reply).map_err(|_| "invalid or failed JSON-RPC response")?;
    if msg.jsonrpc != "2.0" || msg.id != 1 {
        return Err("invalid or failed JSON-RPC response".into());
    }
    if let Some(shape) = schema {
        return shape
            .host_json(msg.result.get(), false)
            .map_err(|e| format!("invalid RPC result: {e}").into());
    }
    serde_json::from_str(msg.result.get())
        .map(int)
        .map_err(|_| "expected RPC Int result".into())
}

#[derive(Deserialize)]
struct Completion {
    choices: [Choice; 1],
}
#[derive(Deserialize)]
struct Choice {
    finish_reason: String,
    message: Message,
}
#[derive(Deserialize)]
struct Message {
    content: String,
    tool_calls: Option<Json>,
    function_call: Option<Json>,
    refusal: Option<Json>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer<'a> {
    #[serde(borrow)]
    value: &'a RawValue,
}

pub(super) fn ai(response: &str, shape: &Shape) -> Result<Value> {
    let Completion { choices: [choice] } =
        serde_json::from_str(response).map_err(|_| "invalid AI response")?;
    let msg = choice.message;
    if choice.finish_reason != "stop"
        || msg.tool_calls.is_some()
        || msg.function_call.is_some()
        || msg.refusal.is_some()
    {
        return Err("incomplete or unsupported AI response".into());
    }
    let answer: Answer = serde_json::from_str(&msg.content)
        .map_err(|_| "invalid AI output, expected a value object")?;
    shape
        .host_json(answer.value.get(), true)
        .map_err(|_| "invalid AI output for requested type".into())
}

fn tuple(fields: &[Shape]) -> Json {
    let len = fields.len();
    if len == 0 {
        json!({"type":"array","maxItems":0})
    } else {
        json!({"type":"array","prefixItems":fields.iter().map(json_schema).collect::<Vec<_>>(),
               "minItems":len,"maxItems":len})
    }
}

pub(super) fn json_schema(shape: &Shape) -> Json {
    match shape {
        // A recursive type accepts any JSON here; the decoder checks it.
        Shape::Ref(_) | Shape::Witnessed => json!({}),
        Shape::Int => json!({"type":"integer","minimum":i64::MIN,"maximum":i64::MAX}),
        Shape::Float => json!({"type":"number","minimum":f64::MIN,"maximum":f64::MAX}),
        Shape::Text => json!({"type":"string"}),
        Shape::Char => json!({"type":"string","minLength":1,"maxLength":1}),
        Shape::Bool => json!({"type":"boolean"}),
        Shape::Maybe(t) => json!({"anyOf":[json_schema(t), {"type":"null"}]}),
        Shape::Array(t) => json!({"type":"array","items":json_schema(t)}),
        Shape::Tuple(fields) => tuple(fields),
        Shape::Map(t) => json!({"type":"object","additionalProperties":json_schema(t)}),
        Shape::Quantity { unit: Some(_), .. } => {
            json!({"type":"number","minimum":f64::MIN,"maximum":f64::MAX})
        }
        Shape::Quantity { unit: None, .. } => json!({
            "type":"object",
            "properties":{
                "unit":{"type":"string"},
                "value":{"type":"number","minimum":f64::MIN,"maximum":f64::MAX}
            },
            "required":["unit","value"],
            "additionalProperties":false
        }),
        Shape::Custom { wire, .. } => json_schema(wire),
        // Structured outputs require every external key, even with defaults.
        Shape::Record(_, fields, wire) => {
            let mut properties = BTreeMap::new();
            let mut additional: Json = json!(false);
            for (k, v) in fields {
                if wire.skip.contains(k) {
                    continue;
                }
                if wire.flatten.contains(k) {
                    match v {
                        Shape::Record(..) => {
                            let child = json_schema(v);
                            if let Some(obj) = child.get("properties").and_then(|p| p.as_object()) {
                                for (ik, iv) in obj {
                                    properties.insert(ik.clone(), iv.clone());
                                }
                            }
                            if let Some(ap) = child.get("additionalProperties")
                                && *ap != json!(false)
                                && (additional == json!(false) || ap.is_object())
                            {
                                additional = ap.clone();
                            }
                        }
                        Shape::Map(val_shape) => {
                            additional = json_schema(val_shape);
                        }
                        _ => {}
                    }
                } else {
                    properties.insert(wire.key(k).to_owned(), json_schema(v));
                }
            }
            if matches!(wire.unknown, crate::codec::UnknownFields::Allow)
                && additional == json!(false)
            {
                additional = json!(true);
            }
            json!({"type":"object","properties":properties,"required":properties.keys().collect::<Vec<_>>(),
                   "additionalProperties":additional})
        }
        Shape::Variants(_, tags, ewire) => {
            use crate::codec::EnumTagging;
            let options = ewire
                .order
                .iter()
                .map(|tag| {
                    let fields = &tags[tag];
                    let ext = ewire.key(tag);
                    match &ewire.tagging {
                        EnumTagging::External => {
                            if ewire.unit_as_string && fields.is_empty() {
                                json!({"const": ext})
                            } else {
                                json!({"type":"object","properties":{(ext):tuple(fields)},"required":[ext],"additionalProperties":false})
                            }
                        }
                        EnumTagging::Internal { tag: tag_key } => {
                            let mut props = BTreeMap::new();
                            let mut additional: Json = json!(false);
                            props.insert(tag_key.clone(), json!({"const": ext}));
                            match fields.first() {
                                Some(Shape::Record(..)) => {
                                    let child = json_schema(&fields[0]);
                                    if let Some(obj) =
                                        child.get("properties").and_then(|p| p.as_object())
                                    {
                                        for (k, v) in obj {
                                            props.insert(k.clone(), v.clone());
                                        }
                                    }
                                    if let Some(ap) = child.get("additionalProperties")
                                        && *ap != json!(false)
                                    {
                                        additional = ap.clone();
                                    }
                                }
                                Some(Shape::Map(val_shape)) => {
                                    additional = json_schema(val_shape);
                                }
                                _ => {}
                            }
                            if matches!(ewire.unknown, crate::codec::UnknownFields::Allow)
                                && additional == json!(false)
                            {
                                additional = json!(true);
                            }
                            json!({"type":"object","properties":props,"required":props.keys().collect::<Vec<_>>(),"additionalProperties":additional})
                        }
                        EnumTagging::Adjacent { tag: tag_key, content: content_key } => {
                            let mut props = BTreeMap::new();
                            props.insert(tag_key.clone(), json!({"const": ext}));
                            if fields.len() == 1 {
                                props.insert(content_key.clone(), json_schema(&fields[0]));
                            } else if fields.len() > 1 {
                                props.insert(content_key.clone(), tuple(fields));
                            }
                            let additional = matches!(ewire.unknown, crate::codec::UnknownFields::Allow);
                            json!({"type":"object","properties":props,"required":props.keys().collect::<Vec<_>>(),"additionalProperties":additional})
                        }
                        EnumTagging::Untagged => {
                            if fields.is_empty() {
                                if ewire.unit_as_string {
                                    json!({"const": ext})
                                } else {
                                    json!({"type":"null"})
                                }
                            } else if fields.len() == 1 {
                                json_schema(&fields[0])
                            } else {
                                tuple(fields)
                            }
                        }
                    }
                })
                .collect::<Vec<_>>();
            json!({"anyOf":options})
        }
        Shape::EnumSet(_, variants) => {
            let names: Vec<_> = variants.iter().map(|v| crate::codec::short(v)).collect();
            json!({"type":"array","items":{"type":"string","enum":names}})
        }
        Shape::EnumMap(_, variants, value) => {
            let mut properties = BTreeMap::new();
            let mut required = Vec::with_capacity(variants.len());
            let schema = json_schema(value);
            for tag in variants {
                // The codec's wire name: `Color@Red` (#183) is `Red`.
                let key = crate::codec::short(tag);
                properties.insert(key, schema.clone());
                required.push(key);
            }
            json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
        }
        Shape::F32 | Shape::Fixed(_) | Shape::Unit | Shape::Result(..) => {
            unreachable!("WIT-only shape in structured output")
        }
    }
}

fn scalar(shape: &Shape, cell: rusqlite::types::ValueRef<'_>) -> Result<Value> {
    use rusqlite::types::ValueRef as Cell;
    match (shape, cell) {
        (Shape::Maybe(_), Cell::Null) => {
            Value::variant("None", vec![], Span::default()).map_err(|e| e.message.into())
        }
        (Shape::Maybe(t), v) => Value::variant("Some", vec![scalar(t, v)?], Span::default())
            .map_err(|e| e.message.into()),
        (Shape::Array(t), Cell::Blob(bytes)) if matches!(**t, Shape::Int) => {
            crate::standard::array_slice(bytes).map_err(Into::into)
        }
        (Shape::Int, Cell::Integer(n)) => Ok(int(n)),
        (Shape::Bool, Cell::Integer(n @ (0 | 1))) => Ok(Value::Lit(Literal::Bool(n == 1))),
        (Shape::Float, Cell::Real(n)) if n.is_finite() => Ok(Value::Lit(Literal::Float(n))),
        (Shape::Text, Cell::Text(bytes)) => Ok(Value::Lit(Literal::String(
            std::str::from_utf8(bytes)?.into(),
        ))),
        (Shape::Char, Cell::Text(bytes)) => {
            let mut chars = std::str::from_utf8(bytes)?.chars();
            let c = chars.next().ok_or("expected one character")?;
            if chars.next().is_some() {
                return Err("expected one character".into());
            }
            Ok(Value::Lit(Literal::Char(c)))
        }
        _ => Err("invalid SQL column type or value".into()),
    }
}

pub(super) fn rows(
    stmt: &mut rusqlite::Statement<'_>,
    args: &[rusqlite::types::Value],
    shape: &Shape,
    control: &Control,
) -> Result<Value> {
    let Shape::Array(row) = shape else {
        unreachable!("checked table")
    };
    let Shape::Record(name, fields, _) = row.as_ref() else {
        unreachable!("checked row")
    };
    let mut indices = BTreeMap::new();
    for (i, key) in stmt.column_names().enumerate() {
        let (k, ty) = fields.get_key_value(key).ok_or("unknown SQL column")?;
        if indices.insert(k, (i, ty)).is_some() {
            return Err("duplicate SQL column".into());
        }
    }
    if indices.len() != fields.len() {
        return Err("missing SQL column".into());
    }
    // indices is sorted by field name, independently of SQL column order.
    // Share that layout across all records instead of rebuilding a tree per row.
    let names: Arc<[String]> = fields.keys().cloned().collect();
    let tag = crate::value::Tag::from(name.as_str());
    let mut rows = stmt.query(rusqlite::params_from_iter(args))?;
    let mut values = Vec::new();
    let mut budget = LIMIT;
    while let Some(row) = rows.next()? {
        if control.cancelled() {
            return Err("SQL query cancelled".into());
        }
        budget = budget
            .checked_sub(name.len())
            .ok_or("SQL result exceeds 64 KiB")?;
        let mut data = Vec::with_capacity(indices.len());
        for (&key, &(i, ty)) in &indices {
            let cell = row.get_ref(i)?;
            let bytes = match cell {
                rusqlite::types::ValueRef::Text(s) | rusqlite::types::ValueRef::Blob(s) => s.len(),
                _ => 8,
            };
            budget = budget
                .checked_sub(key.len() + bytes)
                .ok_or("SQL result exceeds 64 KiB")?;
            let value = scalar(ty, cell).map_err(|e| format!("column {key}: {e}"))?;
            data.push(value);
        }
        let depth = Value::depth(data.iter(), Span::default()).map_err(|e| e.message)?;
        let fields = crate::value::Fields::from_parts(names.clone(), data);
        values.push(Value::Record(tag.clone(), Arc::new(fields), depth));
    }
    Value::array(values, Span::default()).map_err(|e| e.message.into())
}

// JSON-RPC 2.0 permits positional arrays and named objects. A scalar
// argument becomes the sole positional parameter.
pub(super) fn rpc_request(method: &str, shape: &Shape, input: &Value) -> Result<String> {
    if method.len() > LIMIT {
        return Err("input exceeds 64 KiB".into());
    }
    let mut encoded = String::new();
    shape.write_json(input, &mut encoded)?;
    if encoded.len() > LIMIT {
        return Err("RPC parameters exceed 64 KiB".into());
    }
    let mut params: Json = serde_json::from_str(&encoded)?;
    if !params.is_array() && !params.is_object() {
        params = Json::Array(vec![params]);
    }
    let body = json!({"jsonrpc":"2.0","method":method,"params":params,"id":1}).to_string();
    if body.len() > LIMIT {
        return Err("request exceeds 64 KiB".into());
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{Fallback, Wire};

    #[test]
    fn schemas_name_external_keys_and_require_defaulted_fields() {
        let wire = Wire::new(
            vec!["id".into(), "n".into()],
            BTreeMap::new(),
            BTreeMap::from([("id".into(), "user-id".into())]),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::from([("n".into(), Fallback::Lit(Literal::Int(0)))]),
            Default::default(),
            Default::default(),
            Default::default(),
            crate::codec::UnknownFields::Default,
            false,
        );
        let fields = BTreeMap::from([("id".into(), Shape::Int), ("n".into(), Shape::Int)]);
        let schema = json_schema(&Shape::Record("R".into(), fields, Box::new(wire)));
        assert_eq!(schema["required"], json!(["n", "user-id"]));
        assert!(schema["properties"]["user-id"].is_object());
        assert!(schema["properties"]["id"].is_null());
    }

    #[test]
    fn schemas_propagate_flattened_additional_properties_and_internal_maps() {
        use crate::codec::{EnumTagging, EnumWire, FormatKind, UnknownFields};
        use std::collections::BTreeSet;

        // Inner record with a flattened Map[String, Int]
        let inner_wire = Wire::new(
            vec!["a".into(), "extra".into()],
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::from([("a".into(), "col_a".into())]),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeSet::from(["extra".into()]),
            UnknownFields::Default,
            true,
        );
        let inner_fields = BTreeMap::from([
            ("a".into(), Shape::Int),
            ("extra".into(), Shape::Map(Box::new(Shape::Int))),
        ]);
        // Verify Wire::field_for uses csv_lookup for FormatKind::Csv
        assert_eq!(
            inner_wire
                .field_for("col_a", &inner_fields, FormatKind::Csv)
                .map(|(k, _)| k.as_str()),
            Some("a")
        );
        assert!(
            inner_wire
                .field_for("a", &inner_fields, FormatKind::Csv)
                .is_none()
        );

        let inner = Shape::Record("Inner".into(), inner_fields, Box::new(inner_wire));
        let outer_wire = Wire::new(
            vec!["id".into(), "inner".into()],
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeSet::from(["inner".into()]),
            UnknownFields::Default,
            true,
        );
        let outer_fields = BTreeMap::from([("id".into(), Shape::Int), ("inner".into(), inner)]);
        let outer_schema = json_schema(&Shape::Record(
            "Outer".into(),
            outer_fields,
            Box::new(outer_wire),
        ));
        assert_eq!(
            outer_schema["additionalProperties"],
            json!({"type": "integer", "minimum": i64::MIN, "maximum": i64::MAX})
        );
        assert!(outer_schema["properties"]["a"].is_object());
        assert!(outer_schema["properties"]["id"].is_object());

        // Internal-tagged enum wrapping Map[String, Int]
        let ewire = EnumWire::new(
            vec!["Dynamic".into()],
            BTreeMap::new(),
            EnumTagging::Internal { tag: "type".into() },
            false,
            UnknownFields::Default,
        );
        let variants = BTreeMap::from([("Dynamic".into(), vec![Shape::Map(Box::new(Shape::Int))])]);
        let enum_schema = json_schema(&Shape::Variants("Ev".into(), variants, Box::new(ewire)));
        assert_eq!(
            enum_schema["anyOf"][0]["additionalProperties"],
            json!({"type": "integer", "minimum": i64::MIN, "maximum": i64::MAX})
        );
        assert_eq!(
            enum_schema["anyOf"][0]["properties"]["type"],
            json!({"const": "Dynamic"})
        );
    }

    #[test]
    fn enum_collection_schemas_use_the_codec_wire_names() {
        // A variant scoped to its enum (#183) is `Color@Red` inside, but the
        // codec reads and writes `Red`; the schema must advertise the same.
        let variants = vec!["main::Color@Red".to_owned(), "main::Color@Green".to_owned()];
        let set = json_schema(&Shape::EnumSet("main::Color".into(), variants.clone()));
        assert_eq!(set["items"]["enum"], json!(["Red", "Green"]));
        let map = json_schema(&Shape::EnumMap(
            "main::Color".into(),
            variants,
            Box::new(Shape::Int),
        ));
        assert_eq!(map["required"], json!(["Red", "Green"]));
        let keys: Vec<_> = map["properties"].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["Green", "Red"]);
    }
}
