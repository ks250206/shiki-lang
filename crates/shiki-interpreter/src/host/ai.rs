//! Generation can use an explicitly granted TLS provider. Other services
//! retain independent loopback grants.
//! A tool reply is checked data. There is no host or guest function lookup.
use super::{Policy, Result, Shape, Value, array, http, int, structured, text};
use service::*;
use shiki_syntax::{Literal, Span, TUPLE};
use std::{borrow::Cow, net::SocketAddr};
use tokio::net::TcpStream;

mod events;
mod service;
mod stream;
pub(super) use events::Streaming;
pub(super) use service::{Service, Tools};

async fn post(addr: SocketAddr, path: &str, body: String, limit: usize) -> Result<String> {
    let socket = TcpStream::connect(addr).await?;
    http(socket, addr, path, Some(body), limit).await
}

fn texts(value: &Value) -> Vec<&str> {
    array(value).iter().map(text).collect()
}

fn pack(rows: Vec<Value>) -> Result<Value> {
    Value::array(rows, Span::default()).map_err(|e| e.message.into())
}

impl Policy {
    pub(super) async fn ai_request(
        &self,
        name: &str,
        args: &[Value],
        shape: Option<&Shape>,
    ) -> Result<Value> {
        let limit = self.receive_limit.0;
        let granted = |service: &Option<Service>| -> Result<(SocketAddr, String)> {
            let service = service.as_ref().ok_or_else(|| denied(name))?;
            local(&self.network, name, service.address, &service.model)?;
            Ok((service.address, service.model.clone()))
        };
        match name {
            "Ai.embed" => {
                let (address, model) = granted(&self.ai_embed)?;
                let body = embed_request(&model, text(&args[0]))?;
                let reply = post(address, EMBEDDINGS, body, limit).await?;
                Ok(Value::packed_floats(embedding(&reply)?))
            }
            "Ai.embed_batch" => {
                let (address, model) = granted(&self.ai_embed)?;
                let inputs = texts(&args[0]);
                let body = embed_batch_request(&model, &inputs)?;
                let reply = post(address, EMBEDDINGS, body, limit).await?;
                let rows = embeddings(&reply, inputs.len())?;
                pack(rows.into_iter().map(Value::packed_floats).collect())
            }
            "Ai.rerank" => {
                let (address, model) = granted(&self.ai_rerank)?;
                let docs = texts(&args[1]);
                let body = rerank_request(&model, text(&args[0]), &docs)?;
                let reply = post(address, RERANK, body, limit).await?;
                let rows = ranking(&reply, docs.len())?.into_iter().map(|(i, score)| {
                    let pair = vec![int(i), Value::Lit(Literal::Float(score))];
                    Value::variant(TUPLE, pair, Span::default()).map_err(|e| e.message.into())
                });
                pack(rows.collect::<Result<_>>()?)
            }
            "Ai.tool" => {
                self.tool(args, shape.expect("checked tool argument record"))
                    .await
            }
            _ => unreachable!("checked AI operation"),
        }
    }

    async fn tool(&self, args: &[Value], shape: &Shape) -> Result<Value> {
        let denied = || denied("Ai.tool");
        let service = self.ai_tools.as_ref().ok_or_else(denied)?;
        local(&self.network, "Ai.tool", service.address, &service.model)?;
        let Shape::Record(_, fields, _) = shape else {
            return Err(denied());
        };
        let tool = text(&args[0]);
        let kind = |name: &str| {
            Some(match fields.get(name)? {
                Shape::Int => "Int",
                Shape::Float => "F64",
                Shape::Text => "String",
                Shape::Bool => "Bool",
                Shape::Char => "Char",
                _ => return None,
            })
        };
        let literal = |name: &str, value: &str| fields[name].host_json(value, true).ok();
        let rules = service
            .authorize(tool, fields.len(), kind, literal)
            .ok_or_else(denied)?;
        let schema = structured::json_schema(shape);
        let body = tool_request(&service.model, tool, text(&args[1]), schema)?;
        let reply = post(service.address, CHAT, body, self.receive_limit.0).await?;
        let result = shape
            .host_json(&tool_arguments(&reply, tool)?, true)
            .map_err(|_| "invalid AI tool arguments")?;
        let Value::Record(_, fields, _) = &result else {
            unreachable!("checked tool record")
        };
        for (key, allowed) in rules {
            if allowed.is_some_and(|values: Vec<Value>| !values.contains(&fields[key])) {
                return Err("AI tool argument not allowed".into());
            }
        }
        Ok(result)
    }
}

fn generation_body(model: &str, a: &[Value], schema: Option<&Shape>) -> Result<String> {
    let shape = structured::json_schema(schema.unwrap_or(&Shape::Int));
    if a.len() == 1 {
        return generation_request(model, Prompt::Plain(text(&a[0])), shape, schema.is_some());
    }
    let mut images = array(&a[3])
        .iter()
        .map(|image| Ok(Cow::Owned(crate::standard::bytes(image)?)));
    let history = array(&a[1]).iter().map(|message| {
        let Value::Variant(_, pair, _) = message else {
            unreachable!("checked chat history")
        };
        [text(&pair[0]), text(&pair[1])]
    });
    let prompt = Prompt::Chat {
        system: text(&a[0]),
        history: history.collect(),
        prompt: text(&a[2]),
        images: &mut images,
        temperature: a[4].float().ok_or("invalid temperature")?,
        max_tokens: a[5].integer(),
        stops: texts(&a[6]),
    };
    generation_request(model, prompt, shape, schema.is_some())
}

impl Policy {
    pub(super) async fn generate(
        &self,
        op: &str,
        a: &[Value],
        schema: Option<&Shape>,
    ) -> Result<Value> {
        use http_body_util::{BodyExt, Limited};
        let ai = self
            .ai
            .as_ref()
            .filter(|ai| self.network.contains(&ai.address))
            .ok_or_else(|| denied(op))?;
        let body = generation_body(&ai.model, a, schema)?;
        let reply = if let Some(name) = &ai.tls_name {
            // Complete validation of the policy-selected TLS peer first.
            let stream = self.tls_connect(name, ai.address).await?;
            let token = ai.authorization()?;
            let host = ai.authority(name);
            let response = super::http_response(stream, host, CHAT, Some(body), false, token)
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
            post(ai.address, CHAT, body, self.receive_limit.0).await?
        };
        schema
            .unwrap_or(&Shape::Int)
            .host_json(answer(&reply)?.get(), true)
            .map_err(|_| "invalid AI output for requested type".into())
    }
}
