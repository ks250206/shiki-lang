//! The checker closes the output type before any I/O. Keep the input JSON
//! intact until the checked decoder sees it, including duplicate keys.
use super::{Control, LIMIT, Result, Shape, Value, int, string};
use serde::Deserialize;
use serde_json::{Value as Json, json, value::RawValue};
use shiki_syntax::{Literal, Span};
use std::collections::BTreeMap;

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
        Shape::Int => json!({"type":"integer","minimum":i64::MIN,"maximum":i64::MAX}),
        Shape::Float => json!({"type":"number","minimum":f64::MIN,"maximum":f64::MAX}),
        Shape::Text => json!({"type":"string"}),
        Shape::Char => json!({"type":"string","minLength":1,"maxLength":1}),
        Shape::Bool => json!({"type":"boolean"}),
        Shape::Maybe(t) => json!({"anyOf":[json_schema(t), {"type":"null"}]}),
        Shape::Array(t) => json!({"type":"array","items":json_schema(t)}),
        Shape::Tuple(fields) => tuple(fields),
        Shape::Record(_, fields) => {
            let properties: BTreeMap<_, _> =
                fields.iter().map(|(k, v)| (k, json_schema(v))).collect();
            json!({"type":"object","properties":properties,"required":fields.keys().collect::<Vec<_>>(),
                   "additionalProperties":false})
        }
        Shape::Variants(tags) => {
            let options = tags.iter().map(|(tag, fields)| {
                let tag = tag.rsplit("::").next().unwrap();
                json!({"type":"object","properties":{(tag):tuple(fields)},"required":[tag],"additionalProperties":false})
            }).collect::<Vec<_>>();
            json!({"anyOf":options})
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
        (Shape::Int, Cell::Integer(n)) => Ok(int(n)),
        (Shape::Bool, Cell::Integer(n @ (0 | 1))) => Ok(Value::Lit(Literal::Bool(n == 1))),
        (Shape::Float, Cell::Real(n)) if n.is_finite() => Ok(Value::Lit(Literal::Float(n))),
        (Shape::Text, Cell::Text(bytes)) => Ok(string(std::str::from_utf8(bytes)?.to_owned())),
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
    args: &[i64],
    shape: &Shape,
    control: &Control,
) -> Result<Value> {
    let Shape::Array(row) = shape else {
        unreachable!("checked table")
    };
    let Shape::Record(name, fields) = row.as_ref() else {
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
        let mut data = BTreeMap::new();
        for (&key, &(i, ty)) in &indices {
            let cell = row.get_ref(i)?;
            let bytes = match cell {
                rusqlite::types::ValueRef::Text(s) => s.len(),
                _ => 8,
            };
            budget = budget
                .checked_sub(key.len() + bytes)
                .ok_or("SQL result exceeds 64 KiB")?;
            let value = scalar(ty, cell).map_err(|e| format!("column {key}: {e}"))?;
            data.insert(key.clone(), value);
        }
        values.push(Value::record(name, data, Span::default()).map_err(|e| e.message)?);
    }
    Value::array(values, Span::default()).map_err(|e| e.message.into())
}
