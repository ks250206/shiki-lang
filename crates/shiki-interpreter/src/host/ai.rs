//! Generation can use an explicitly granted TLS provider. Other services
//! retain independent loopback grants.
//! A tool reply is checked data. There is no host or guest function lookup.
use super::{Error, LIMIT, Policy, Result, Shape, Value, array, http, int, structured, text};
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, Visitor, value::MapAccessDeserializer},
};
use serde_json::{Value as Json, json};
use shiki_syntax::{Literal, Span, TUPLE};
use std::{collections::BTreeMap, fmt, marker::PhantomData, net::SocketAddr};
use tokio::net::TcpStream;

mod stream;
pub(super) use stream::Streaming;

const CHAT: &str = "/v1/chat/completions";
/// Inputs per `Ai.embed_batch` request, matching the `Ai.rerank` document cap.
const EMBED_BATCH: usize = 256;

// Serde structs also accept positional arrays. These protocols require
// named fields, and reading the map directly preserves duplicate key checks.
struct Object<T>(T);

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

fn denied(name: &str) -> Error {
    format!("permission denied: {name}").into()
}

fn input(value: &Value) -> Result<&str> {
    let text = text(value);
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

async fn post(addr: SocketAddr, path: &str, body: Json, limit: usize) -> Result<String> {
    let body = request_body(body)?;
    let socket = TcpStream::connect(addr).await?;
    http(socket, addr, path, Some(body), limit).await
}

impl Policy {
    fn ai_grant(&self, name: &str, addr: SocketAddr, model: &str) -> Result<()> {
        if !addr.ip().is_loopback()
            || addr.port() == 0
            || !self.network.contains(&addr)
            || model.is_empty()
            || model.len() > 1024
        {
            return Err(denied(name));
        }
        Ok(())
    }

    pub(super) async fn ai_request(
        &self,
        name: &str,
        args: &[Value],
        shape: Option<&Shape>,
    ) -> Result<Value> {
        match name {
            "Ai.embed" => {
                let service = self.ai_embed.as_ref().ok_or_else(|| denied(name))?;
                self.ai_grant(name, service.address, &service.model)?;
                let body = json!({"model":service.model,"input":input(&args[0])?,
                                  "encoding_format":"float"});
                embedding(
                    &post(
                        service.address,
                        "/v1/embeddings",
                        body,
                        self.receive_limit.0,
                    )
                    .await?,
                )
            }
            "Ai.embed_batch" => {
                let service = self.ai_embed.as_ref().ok_or_else(|| denied(name))?;
                self.ai_grant(name, service.address, &service.model)?;
                let texts = array(&args[0]);
                if !(1..=EMBED_BATCH).contains(&texts.len()) {
                    return Err("expected 1..256 embedding inputs".into());
                }
                let texts = texts.iter().map(input).collect::<Result<Vec<_>>>()?;
                // request_body also bounds the whole JSON body to 64 KiB.
                let body = json!({"model":service.model,"input":texts,
                                  "encoding_format":"float"});
                embeddings(
                    &post(
                        service.address,
                        "/v1/embeddings",
                        body,
                        self.receive_limit.0,
                    )
                    .await?,
                    texts.len(),
                )
            }
            "Ai.rerank" => {
                let service = self.ai_rerank.as_ref().ok_or_else(|| denied(name))?;
                self.ai_grant(name, service.address, &service.model)?;
                let query = input(&args[0])?;
                let docs = array(&args[1]);
                if !(1..=256).contains(&docs.len()) {
                    return Err("expected 1..256 rerank documents".into());
                }
                let docs = docs.iter().map(input).collect::<Result<Vec<_>>>()?;
                if docs.iter().map(|doc| doc.len()).sum::<usize>() + query.len() > LIMIT {
                    return Err("request exceeds 64 KiB".into());
                }
                let body = json!({"model":service.model,"query":query,"documents":docs,
                                  "top_n":docs.len(),"return_documents":false});
                ranking(
                    &post(service.address, "/v1/rerank", body, self.receive_limit.0).await?,
                    docs.len(),
                )
            }
            "Ai.tool" => {
                let service = self.ai_tools.as_ref().ok_or_else(|| denied(name))?;
                self.ai_grant(name, service.address, &service.model)?;
                let shape = shape.expect("checked tool argument record");
                let tool = text(&args[0]);
                let rules = service.authorize(tool, shape).ok_or_else(|| denied(name))?;
                let body = json!({
                    "model":service.model,"temperature":0,"max_tokens":1024,
                    "messages":[{"role":"user","content":input(&args[1])?}],
                    "tools":[{"type":"function","function":{"name":tool,"strict":true,
                        "parameters":structured::json_schema(shape)}}],
                    "tool_choice":{"type":"function","function":{"name":tool}},
                    "parallel_tool_calls":false
                });
                arguments(
                    &post(service.address, CHAT, body, self.receive_limit.0).await?,
                    tool,
                    shape,
                    rules,
                )
            }
            _ => unreachable!("checked AI operation"),
        }
    }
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

fn embedding(response: &str) -> Result<Value> {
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
    floats(row.embedding)
}

#[derive(Deserialize)]
struct EmbeddingBatch {
    data: Vec<Object<Embedding>>,
    error: Option<IgnoredAny>,
}

fn floats(row: Vec<f64>) -> Result<Value> {
    Value::array(
        row.into_iter()
            .map(|x| Value::Lit(Literal::Float(x)))
            .collect(),
        Span::default(),
    )
    .map_err(|e| e.message.into())
}

// One row per input, each index exactly once, all with the same dimension.
// Rows are returned in input order whatever order the server used.
fn embeddings(response: &str, count: usize) -> Result<Value> {
    let invalid = || -> Error { "invalid AI embedding".into() };
    let Object(EmbeddingBatch { data, error }) =
        serde_json::from_str(response).map_err(|_| invalid())?;
    if error.is_some() || data.len() != count {
        return Err(invalid());
    }
    let mut rows: Vec<Option<Vec<f64>>> = vec![None; count];
    let mut width = None;
    for Object(row) in data {
        let n = row.embedding.len();
        if row.index >= count
            || rows[row.index].is_some()
            || !(1..=8192).contains(&n)
            || width.is_some_and(|w| w != n)
            || !row.embedding.iter().all(|x| x.is_finite())
        {
            return Err(invalid());
        }
        width = Some(n);
        rows[row.index] = Some(row.embedding);
    }
    let rows = rows
        .into_iter()
        .map(|row| floats(row.expect("every index was seen once")))
        .collect::<Result<Vec<_>>>()?;
    Value::array(rows, Span::default()).map_err(|e| e.message.into())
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

fn ranking(response: &str, count: usize) -> Result<Value> {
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
        ranked.push(
            Value::variant(
                TUPLE,
                vec![int(index as i64), Value::Lit(Literal::Float(score))],
                Span::default(),
            )
            .map_err(|e| e.message)?,
        );
    }
    Value::array(ranked, Span::default()).map_err(|e| e.message.into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Tools {
    address: SocketAddr,
    model: String,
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

type Rules<'a> = BTreeMap<&'a str, Option<Vec<Value>>>;

impl Tools {
    fn authorize(&self, name: &str, shape: &Shape) -> Option<Rules<'_>> {
        let Shape::Record(_, fields, _) = shape else {
            return None;
        };
        if !(1..=64).contains(&name.len())
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return None;
        }
        let mut candidates = self.tools.iter().filter(|t| t.name == name);
        let tool = candidates.next()?;
        if candidates.next().is_some() || tool.arguments.len() != fields.len() {
            return None;
        }
        let mut rules = Rules::new();
        for arg in &tool.arguments {
            let field = fields.get(&arg.name)?;
            let kind = match field {
                Shape::Int => "Int",
                Shape::Float => "F64",
                Shape::Text => "String",
                Shape::Bool => "Bool",
                Shape::Char => "Char",
                _ => return None,
            };
            if arg.kind != kind {
                return None;
            }
            let allowed = if let Some(values) = &arg.allowed {
                if !(1..=256).contains(&values.len()) {
                    return None;
                }
                Some(
                    values
                        .iter()
                        .map(|v| field.host_json(&v.to_string(), true).ok())
                        .collect::<Option<Vec<_>>>()?,
                )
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

fn arguments(response: &str, name: &str, shape: &Shape, rules: Rules<'_>) -> Result<Value> {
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
    let result = shape
        .host_json(&function.arguments, true)
        .map_err(|_| "invalid AI tool arguments")?;
    let Value::Record(_, fields, _) = &result else {
        unreachable!("checked tool record")
    };
    for (key, allowed) in rules {
        if let Some(values) = allowed
            && !values.contains(&fields[key])
        {
            return Err("AI tool argument not allowed".into());
        }
    }
    Ok(result)
}
// Chat Completions uses the same checked JSON contract for text and images.
fn generation_body(model: &str, a: &[Value], schema: Option<&Shape>) -> Result<String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let shape = schema.unwrap_or(&Shape::Int);
    let mut messages = vec![];
    let mut temperature = json!(0);
    let mut max_tokens = if schema.is_some() { 1024 } else { 64 };
    let mut stops = vec![];
    if a.len() == 1 {
        messages.push(json!({"role":"user","content":text(&a[0])}));
    } else {
        let system = text(&a[0]);
        let history = array(&a[1]);
        let prompt = input(&a[2])?;
        let images = array(&a[3]);
        let t = a[4].float().ok_or("invalid temperature")?;
        max_tokens = a[5].integer();
        if !(0.0..=2.0).contains(&t) || !(1..=65536).contains(&max_tokens) || array(&a[6]).len() > 4
        {
            return Err("invalid generation parameters".into());
        }
        temperature = json!(t);
        for stop in array(&a[6]) {
            if input(stop)?.len() > 256 {
                return Err("stop sequence too long".into());
            }
            stops.push(text(stop));
        }
        if images.len() > 4 || history.len() > 128 || system.len() + prompt.len() > LIMIT {
            return Err("chat input too large".into());
        }
        let mut remaining = LIMIT - system.len() - prompt.len();
        if !system.is_empty() {
            messages.push(json!({"role":"system","content":system}));
        }
        for message in history {
            let Value::Variant(_, pair, _) = message else {
                unreachable!()
            };
            let (role, content) = (text(&pair[0]), input(&pair[1])?);
            if !matches!(role, "user" | "assistant") {
                return Err("invalid chat history role".into());
            }
            remaining = remaining
                .checked_sub(content.len())
                .ok_or("chat input too large")?;
            messages.push(json!({"role":role,"content":content}));
        }
        let content = if images.is_empty() {
            json!(prompt)
        } else {
            let mut parts = vec![json!({"type":"text","text":prompt})];
            for image in images {
                let data = crate::standard::bytes(image)?;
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
                let url = format!("data:{mime};base64,{}", STANDARD.encode(data));
                parts.push(json!({"type":"image_url","image_url":{"url":url}}));
            }
            Json::Array(parts)
        };
        messages.push(json!({"role":"user","content":content}));
    }
    let mut body = json!({
        "model":model, "temperature":temperature, "max_tokens":max_tokens, "messages":messages,
        "response_format":{"type":"json_schema","json_schema":{
            "name":if schema.is_some() { "shiki_answer" } else { "integer_answer" },"strict":true,
            "schema":{"type":"object","properties":{"value":structured::json_schema(shape)},
                      "required":["value"],"additionalProperties":false}
        }}
    });
    if !stops.is_empty() {
        body["stop"] = json!(stops);
    }
    request_body(body)
}

impl Policy {
    pub(super) async fn generate(
        &self,
        op: &str,
        a: &[Value],
        schema: Option<&Shape>,
    ) -> Result<Value> {
        use http_body_util::{BodyExt, Limited};
        use hyper::header::HeaderValue;
        use zeroize::Zeroizing;
        let ai = self
            .ai
            .as_ref()
            .filter(|ai| self.network.contains(&ai.address))
            .ok_or_else(|| denied(op))?;
        let body = generation_body(&ai.model, a, schema)?;
        let reply = if let Some(name) = &ai.tls_name {
            // Complete validation of the policy-selected TLS peer first.
            // The guest cannot choose a header, credential name or URL.
            let stream = self.tls_connect(name, ai.address).await?;
            let token = ai
                .api_key_env
                .as_ref()
                .map(|var| {
                    if var.is_empty() || var.contains(['=', '\0']) {
                        return Err("invalid AI credential configuration");
                    }
                    let key =
                        Zeroizing::new(std::env::var(var).map_err(|_| "missing AI credential")?);
                    if key.is_empty()
                        || key.len() > 4096
                        || !key.bytes().all(|b| b.is_ascii_graphic())
                    {
                        return Err("invalid AI credential");
                    }
                    let value = Zeroizing::new(format!("Bearer {}", key.as_str()));
                    let mut header = HeaderValue::from_bytes(value.as_bytes())
                        .map_err(|_| "invalid AI credential")?;
                    header.set_sensitive(true);
                    Ok(header)
                })
                .transpose()?;
            let authority = if ai.address.port() == 443 {
                name.clone()
            } else {
                format!("{}:{}", name, ai.address.port())
            };
            let response = super::http_response(stream, authority, CHAT, Some(body), false, token)
                .await
                .map_err(|_| "AI HTTPS request failed")?;
            let data = Limited::new(response.into_body(), self.receive_limit.0)
                .collect()
                .await
                .map_err(|_| "invalid or oversized AI response")?
                .to_bytes();
            String::from_utf8(data.to_vec()).map_err(|_| "invalid AI response encoding")?
        } else {
            if ai.api_key_env.is_some() || !ai.address.ip().is_loopback() {
                return Err(denied(op));
            }
            let stream = TcpStream::connect(ai.address).await?;
            http(stream, ai.address, CHAT, Some(body), self.receive_limit.0).await?
        };
        structured::ai(&reply, schema.unwrap_or(&Shape::Int))
    }
}
