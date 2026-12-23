//! JSON-RPC 2.0 messages. The native host provider compiles this file too
//! (ADR 0349).
use crate::host::{LIMIT, Result};
use serde::Deserialize;
use serde_json::{Value as Json, json, value::RawValue};
use std::borrow::Cow;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply<'a> {
    jsonrpc: String,
    id: i64,
    #[serde(borrow)]
    result: &'a RawValue,
}

/// The result of a successful reply, still to be decoded for its type.
pub(super) fn result(reply: &str) -> Result<&RawValue> {
    let msg: Reply =
        serde_json::from_str(reply).map_err(|_| "invalid or failed JSON-RPC response")?;
    if msg.jsonrpc != "2.0" || msg.id != 1 {
        return Err("invalid or failed JSON-RPC response".into());
    }
    Ok(msg.result)
}

pub(super) fn integer(result: &RawValue) -> Result<i64> {
    serde_json::from_str(result.get()).map_err(|_| "expected RPC Int result".into())
}

fn request(method: &str, params: Json) -> String {
    json!({"jsonrpc":"2.0","method":method,"params":params,"id":1}).to_string()
}

/// A list of positional parameters.
pub(super) fn positional_request(method: &str, params: Json) -> Result<String> {
    if method.len() > LIMIT {
        return Err("input exceeds 64 KiB".into());
    }
    Ok(request(method, params))
}

/// One JSON value. A scalar becomes the only positional parameter.
pub(super) fn typed_request<'a>(
    method: &str,
    encode: impl FnOnce() -> Result<Cow<'a, str>>,
) -> Result<String> {
    if method.len() > LIMIT {
        return Err("input exceeds 64 KiB".into());
    }
    let encoded = encode()?;
    if encoded.len() > LIMIT {
        return Err("RPC parameters exceed 64 KiB".into());
    }
    let mut params: Json = serde_json::from_str(&encoded)?;
    if !params.is_array() && !params.is_object() {
        params = Json::Array(vec![params]);
    }
    let body = request(method, params);
    if body.len() > LIMIT {
        return Err("request exceeds 64 KiB".into());
    }
    Ok(body)
}
