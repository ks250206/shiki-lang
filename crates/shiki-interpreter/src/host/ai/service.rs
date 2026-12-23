//! Requests and replies of the AI services. Only the typed values stay with
//! the caller: the native host provider compiles this file too (ADR 0349).
use crate::host::{Error, LIMIT, Result};
use hyper::header::HeaderValue;
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, Visitor, value::MapAccessDeserializer},
};
use serde_json::{Value as Json, json, value::RawValue};
use std::{borrow::Cow, collections::BTreeMap, fmt, marker::PhantomData, net::SocketAddr};
use zeroize::Zeroizing;

pub(in crate::host) const CHAT: &str = "/v1/chat/completions";
pub(in crate::host) const EMBEDDINGS: &str = "/v1/embeddings";
pub(in crate::host) const RERANK: &str = "/v1/rerank";
/// Inputs per `Ai.embed_batch` request, matching the `Ai.rerank` document cap.
const EMBED_BATCH: usize = 256;

// Serde structs also accept positional arrays. These protocols require
// named fields, and reading the map directly preserves duplicate key checks.
pub(super) struct Object<T>(pub T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> std::result::Result<Self, D::Error> {
        struct Fields<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Fields<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        de.deserialize_map(Fields(PhantomData))
    }
}

/// One service of the policy.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Service {
    pub(in crate::host) address: SocketAddr,
    pub(in crate::host) model: String,
    #[serde(default)]
    pub(in crate::host) tls_name: Option<String>,
    #[serde(default)]
    pub(in crate::host) api_key_env: Option<String>,
}

pub(in crate::host) fn denied(name: &str) -> Error {
    format!("permission denied: {name}").into()
}

/// Every service but the generation one is a loopback peer.
pub(in crate::host) fn local(
    network: &[SocketAddr],
    name: &str,
    addr: SocketAddr,
    model: &str,
) -> Result<()> {
    if !addr.ip().is_loopback()
        || addr.port() == 0
        || !network.contains(&addr)
        || model.is_empty()
        || model.len() > 1024
    {
        return Err(denied(name));
    }
    Ok(())
}

pub(in crate::host) fn input(text: &str) -> Result<&str> {
    if text.is_empty() || text.len() > LIMIT {
        return Err("expected nonempty AI input of at most 64 KiB".into());
    }
    Ok(text)
}

fn request_body(body: Json) -> Result<String> {
    let body = body.to_string();
    if body.len() > LIMIT {
        return Err("request exceeds 64 KiB".into());
    }
    Ok(body)
}

// ---- embeddings and rankings ----------------------------------------------

pub(in crate::host) fn embed_request(model: &str, text: &str) -> Result<String> {
    request_body(json!({"model":model,"input":input(text)?,"encoding_format":"float"}))
}

pub(in crate::host) fn embed_batch_request(model: &str, texts: &[&str]) -> Result<String> {
    if !(1..=EMBED_BATCH).contains(&texts.len()) {
        return Err("expected 1..256 embedding inputs".into());
    }
    let texts = texts.iter().map(|t| input(t)).collect::<Result<Vec<_>>>()?;
    // request_body also bounds the whole JSON body to 64 KiB.
    request_body(json!({"model":model,"input":texts,"encoding_format":"float"}))
}

pub(in crate::host) fn rerank_request(model: &str, query: &str, docs: &[&str]) -> Result<String> {
    let query = input(query)?;
    if !(1..=256).contains(&docs.len()) {
        return Err("expected 1..256 rerank documents".into());
    }
    let docs = docs.iter().map(|d| input(d)).collect::<Result<Vec<_>>>()?;
    if docs.iter().map(|doc| doc.len()).sum::<usize>() + query.len() > LIMIT {
        return Err("request exceeds 64 KiB".into());
    }
    request_body(json!({"model":model,"query":query,"documents":docs,
                        "top_n":docs.len(),"return_documents":false}))
}

#[derive(Deserialize)]
struct Embedding {
    index: usize,
    embedding: Vec<f64>,
}

#[derive(Deserialize)]
struct Embeddings {
    data: [Object<Embedding>; 1],
    error: Option<IgnoredAny>,
}

pub(in crate::host) fn embedding(response: &str) -> Result<Vec<f64>> {
    let Object(Embeddings {
        data: [Object(row)],
        error,
    }) = serde_json::from_str(response).map_err(|_| "invalid AI embedding")?;
    if error.is_some()
        || row.index != 0
        || !(1..=8192).contains(&row.embedding.len())
        || !row.embedding.iter().all(|x| x.is_finite())
    {
        return Err("invalid AI embedding".into());
    }
    Ok(row.embedding)
}

#[derive(Deserialize)]
struct EmbeddingBatch {
    data: Vec<Object<Embedding>>,
    error: Option<IgnoredAny>,
}

// One row per input, each index exactly once, all with the same dimension.
// Rows are returned in input order whatever order the server used.
pub(in crate::host) fn embeddings(response: &str, count: usize) -> Result<Vec<Vec<f64>>> {
    let invalid = || -> Error { "invalid AI embedding".into() };
    let Object(EmbeddingBatch { data, error }) =
        serde_json::from_str(response).map_err(|_| invalid())?;
    if error.is_some() || data.len() != count {
        return Err(invalid());
    }
    let mut rows = vec![Vec::new(); count];
    let mut width = None;
    for Object(row) in data {
        let n = row.embedding.len();
        if row.index >= count
            || !rows[row.index].is_empty()
            || !(1..=8192).contains(&n)
            || width.is_some_and(|w| w != n)
            || !row.embedding.iter().all(|x| x.is_finite())
        {
            return Err(invalid());
        }
        width = Some(n);
        rows[row.index] = row.embedding;
    }
    Ok(rows)
}

#[derive(Deserialize)]
struct Score {
    index: usize,
    relevance_score: f64,
}

#[derive(Deserialize)]
struct Ranking {
    results: Vec<Object<Score>>,
    error: Option<IgnoredAny>,
}

/// Indices and scores, the best first.
pub(in crate::host) fn ranking(response: &str, count: usize) -> Result<Vec<(i64, f64)>> {
    let Object(Ranking { results, error }) =
        serde_json::from_str(response).map_err(|_| "invalid AI ranking")?;
    if error.is_some() || results.len() != count {
        return Err("invalid AI ranking".into());
    }
    let mut seen = vec![false; count];
    let mut previous = f64::INFINITY;
    let mut ranked = Vec::with_capacity(count);
    for Object(Score {
        index,
        relevance_score: score,
    }) in results
    {
        if index >= count || seen[index] || !score.is_finite() || score > previous {
            return Err("invalid AI ranking".into());
        }
        seen[index] = true;
        previous = score;
        ranked.push((index as i64, score));
    }
    Ok(ranked)
}

// ---- tools ----------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Tools {
    pub(in crate::host) address: SocketAddr,
    pub(in crate::host) model: String,
    tools: Vec<Tool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tool {
    name: String,
    arguments: Vec<Argument>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Argument {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    // Literal constraints are checked locally. Never add them to the prompt.
    #[serde(default, deserialize_with = "allowed_values")]
    allowed: Option<Vec<Json>>,
}

// Only omission opts out of a literal restriction. Explicit null is invalid.
fn allowed_values<'de, D: Deserializer<'de>>(
    de: D,
) -> std::result::Result<Option<Vec<Json>>, D::Error> {
    Vec::deserialize(de).map(Some)
}

/// The accepted values of each restricted argument.
pub(in crate::host) type Rules<'a, V> = BTreeMap<&'a str, Option<Vec<V>>>;

impl Tools {
    /// The rules of a granted tool whose arguments are exactly the `count`
    /// fields that `kind` names. `literal` reads one accepted value.
    pub(in crate::host) fn authorize<V>(
        &self,
        name: &str,
        count: usize,
        kind: impl Fn(&str) -> Option<&'static str>,
        literal: impl Fn(&str, &str) -> Option<V>,
    ) -> Option<Rules<'_, V>> {
        if !(1..=64).contains(&name.len())
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return None;
        }
        let mut candidates = self.tools.iter().filter(|t| t.name == name);
        let tool = candidates.next()?;
        if candidates.next().is_some() || tool.arguments.len() != count {
            return None;
        }
        let mut rules = Rules::new();
        for arg in &tool.arguments {
            if arg.kind != kind(&arg.name)? {
                return None;
            }
            let allowed = if let Some(values) = &arg.allowed {
                if !(1..=256).contains(&values.len()) {
                    return None;
                }
                let values = values.iter().map(|v| literal(&arg.name, &v.to_string()));
                Some(values.collect::<Option<Vec<_>>>()?)
            } else {
                None
            };
            if rules.insert(&arg.name, allowed).is_some() {
                return None;
            }
        }
        Some(rules)
    }
}

pub(in crate::host) fn tool_request(
    model: &str,
    tool: &str,
    text: &str,
    schema: Json,
) -> Result<String> {
    request_body(json!({
        "model":model,"temperature":0,"max_tokens":1024,
        "messages":[{"role":"user","content":input(text)?}],
        "tools":[{"type":"function","function":{"name":tool,"strict":true,
            "parameters":schema}}],
        "tool_choice":{"type":"function","function":{"name":tool}},
        "parallel_tool_calls":false
    }))
}

#[derive(Deserialize)]
struct Proposal {
    choices: [Object<ToolChoice>; 1],
    error: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct ToolChoice {
    finish_reason: String,
    message: Object<ToolMessage>,
}

#[derive(Deserialize)]
struct ToolMessage {
    content: Option<String>,
    tool_calls: [Object<ToolCall>; 1],
    function_call: Option<IgnoredAny>,
    refusal: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct ToolCall {
    #[serde(rename = "type")]
    kind: String,
    function: Object<Function>,
}

#[derive(Deserialize)]
struct Function {
    name: String,
    arguments: String,
}

/// The JSON arguments of the only call, which names the granted tool.
pub(in crate::host) fn tool_arguments(response: &str, name: &str) -> Result<String> {
    let Object(Proposal {
        choices: [Object(choice)],
        error,
    }) = serde_json::from_str(response).map_err(|_| "invalid AI tool request")?;
    let Object(message) = choice.message;
    let [Object(call)] = message.tool_calls;
    let Object(function) = call.function;
    if error.is_some()
        || choice.finish_reason != "tool_calls"
        || call.kind != "function"
        || function.name != name
        || message.content.is_some_and(|s| !s.is_empty())
        || message.refusal.is_some()
        || message.function_call.is_some()
    {
        return Err("invalid AI tool request".into());
    }
    Ok(function.arguments)
}

// ---- generation -----------------------------------------------------------

/// The arguments of `Ai.chat`, or the only one of the other operations.
pub(in crate::host) enum Prompt<'a> {
    Plain(&'a str),
    Chat {
        system: &'a str,
        history: Vec<[&'a str; 2]>,
        prompt: &'a str,
        images: &'a mut dyn ExactSizeIterator<Item = Result<Cow<'a, [u8]>>>,
        temperature: f64,
        max_tokens: i64,
        stops: Vec<&'a str>,
    },
}

// Chat Completions uses the same checked JSON contract for text and images.
// `typed` is false for an Int, whose answer is short.
pub(in crate::host) fn generation_request(
    model: &str,
    prompt: Prompt<'_>,
    schema: Json,
    typed: bool,
) -> Result<String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut messages = vec![];
    let mut temperature = json!(0);
    let mut max_tokens = if typed { 1024 } else { 64 };
    let mut stops = vec![];
    match prompt {
        Prompt::Plain(text) => messages.push(json!({"role":"user","content":text})),
        Prompt::Chat {
            system,
            history,
            prompt,
            images,
            temperature: t,
            max_tokens: limit,
            stops: sequences,
        } => {
            let prompt = input(prompt)?;
            max_tokens = limit;
            if !(0.0..=2.0).contains(&t)
                || !(1..=65536).contains(&max_tokens)
                || sequences.len() > 4
            {
                return Err("invalid generation parameters".into());
            }
            temperature = json!(t);
            for stop in sequences {
                if input(stop)?.len() > 256 {
                    return Err("stop sequence too long".into());
                }
                stops.push(stop);
            }
            if images.len() > 4 || history.len() > 128 || system.len() + prompt.len() > LIMIT {
                return Err("chat input too large".into());
            }
            let mut remaining = LIMIT - system.len() - prompt.len();
            if !system.is_empty() {
                messages.push(json!({"role":"system","content":system}));
            }
            for [role, content] in history {
                let content = input(content)?;
                if !matches!(role, "user" | "assistant") {
                    return Err("invalid chat history role".into());
                }
                remaining = remaining
                    .checked_sub(content.len())
                    .ok_or("chat input too large")?;
                messages.push(json!({"role":role,"content":content}));
            }
            let content = if images.len() == 0 {
                json!(prompt)
            } else {
                let mut parts = vec![json!({"type":"text","text":prompt})];
                for image in images {
                    let data = image?;
                    remaining = remaining
                        .checked_sub(data.len())
                        .ok_or("chat input too large")?;
                    let mime = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
                        "image/png"
                    } else if data.starts_with(&[255, 216, 255]) {
                        "image/jpeg"
                    } else {
                        return Err("expected PNG or JPEG bytes".into());
                    };
                    let url = format!("data:{mime};base64,{}", STANDARD.encode(&data));
                    parts.push(json!({"type":"image_url","image_url":{"url":url}}));
                }
                Json::Array(parts)
            };
            messages.push(json!({"role":"user","content":content}));
        }
    }
    let mut body = json!({
        "model":model, "temperature":temperature, "max_tokens":max_tokens, "messages":messages,
        "response_format":{"type":"json_schema","json_schema":{
            "name":if typed { "shiki_answer" } else { "integer_answer" },"strict":true,
            "schema":{"type":"object","properties":{"value":schema},
                      "required":["value"],"additionalProperties":false}
        }}
    });
    if !stops.is_empty() {
        body["stop"] = json!(stops);
    }
    request_body(body)
}

impl Service {
    /// The credential of the policy. The program cannot choose a header, a
    /// variable or a URL, and never sees the value.
    pub(in crate::host) fn authorization(&self) -> Result<Option<HeaderValue>> {
        let Some(var) = &self.api_key_env else {
            return Ok(None);
        };
        if var.is_empty() || var.contains(['=', '\0']) {
            return Err("invalid AI credential configuration".into());
        }
        let key = Zeroizing::new(std::env::var(var).map_err(|_| "missing AI credential")?);
        if key.is_empty() || key.len() > 4096 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("invalid AI credential".into());
        }
        let value = Zeroizing::new(format!("Bearer {}", key.as_str()));
        let mut header =
            HeaderValue::from_bytes(value.as_bytes()).map_err(|_| "invalid AI credential")?;
        header.set_sensitive(true);
        Ok(Some(header))
    }

    pub(in crate::host) fn authority(&self, name: &str) -> String {
        if self.address.port() == 443 {
            name.to_owned()
        } else {
            format!("{}:{}", name, self.address.port())
        }
    }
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

/// The JSON value of a complete answer, still to be decoded for its type.
pub(in crate::host) fn answer(response: &str) -> Result<Box<RawValue>> {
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
    Ok(answer.value.to_owned())
}

pub(in crate::host) fn stream_request(model: &str, prompt: &str) -> Result<String> {
    request_body(json!({
        "model":model,"stream":true,"temperature":0,"max_tokens":1024,
        "messages":[{"role":"user","content":prompt}]
    }))
}
