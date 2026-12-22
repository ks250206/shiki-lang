//! `Ai`: the services of the policy. Generation may use a granted TLS peer;
//! every other service is a loopback one. The program encodes the schema of
//! its result type and decodes the answer with the codec of that type.
#[path = "../../../shiki-interpreter/src/host/ai/events.rs"]
mod events;
#[path = "../../../shiki-interpreter/src/host/ai/service.rs"]
mod service;

use super::{Error, Result, network::policy};
use crate::{
    http::{Driver, Post},
    net::{later, limited},
    op::{Args, Cell, Reply, Text, Work, document, entries},
    rows::Rows,
    tls::Endpoint,
};
use events::{Parser, Streaming};
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use service::*;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    fmt,
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};
use tokio::{
    net::TcpStream,
    sync::{Notify, OwnedSemaphorePermit},
};

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Policy {
    ai: Option<Service>,
    ai_embed: Option<Service>,
    ai_rerank: Option<Service>,
    ai_stream: Option<Streaming>,
    ai_tools: Option<Tools>,
}
static POLICY: OnceLock<Policy> = OnceLock::new();

fn grants() -> &'static Policy {
    POLICY.get_or_init(Policy::default)
}

fn granted(op: &str, service: &'static Option<Service>) -> Result<&'static Service> {
    let service = service.as_ref().ok_or_else(|| denied(op))?;
    local(&policy().network, op, service.address, &service.model)?;
    Ok(service)
}

fn post(address: SocketAddr, path: &'static str, body: String) -> Post {
    Post::new(address.to_string(), path, body)
}

// ---- embeddings, rankings and tools ---------------------------------------

/// Numbers in the byte order of the program.
struct Reals(Vec<f64>);

impl AsRef<[u8]> for Reals {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: every byte of a slice of f64 is initialized.
        unsafe { std::slice::from_raw_parts(self.0.as_ptr().cast(), size_of_val(&*self.0)) }
    }
}

/// `number` numbers per row.
fn reals(width: usize, data: Vec<f64>) -> Reply {
    let mut reply = Reply::body(Reals(data));
    reply.number = width as i64;
    reply
}

/// One argument field: its name, its type and its JSON key.
type Fields<'a> = BTreeMap<&'a str, (&'static str, &'a str)>;

fn fields<'a>(args: &Args<'a>, i: usize) -> Result<Fields<'a>> {
    let texts = args.texts(i)?;
    let known = ["Int", "F64", "String", "Bool", "Char"];
    let (triples, rest) = texts.as_chunks::<3>();
    let fields = triples.iter().map(|&[name, kind, key]| {
        let kind = known.into_iter().find(|k| *k == kind).unwrap_or("");
        (name, (kind, key))
    });
    if !rest.is_empty() {
        return Err("invalid host argument".into());
    }
    Ok(fields.collect())
}

#[derive(PartialEq)]
enum Literal {
    Int(i64),
    Real(f64),
    Bool(bool),
    Text(String),
}

/// One JSON value of a scalar type, as the codec of that type reads it.
fn literal(kind: &str, json: &str) -> Option<Literal> {
    Some(match kind {
        "Int" => Literal::Int(json.parse().ok()?),
        "F64" => Literal::Real(json.parse().ok().filter(|n: &f64| n.is_finite())?),
        "Bool" => Literal::Bool(json.parse().ok()?),
        _ => {
            let text: String = serde_json::from_str(json).ok()?;
            if kind == "Char" && text.chars().count() != 1 {
                return None;
            }
            Literal::Text(text)
        }
    })
}

/// The members of a JSON object. As in the codecs of the program, a key given
/// twice is an error: the two sides never choose a different one.
struct Members<'a>(BTreeMap<String, &'a RawValue>);

impl<'de> Deserialize<'de> for Members<'de> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> std::result::Result<Self, D::Error> {
        struct Unique;
        impl<'de> Visitor<'de> for Unique {
            type Value = Members<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut members = BTreeMap::new();
                // An escaped key has no text to borrow.
                while let Some((key, value)) = map.next_entry::<String, _>()? {
                    if members.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom("duplicate field"));
                    }
                }
                Ok(Members(members))
            }
        }
        de.deserialize_map(Unique)
    }
}

/// Whether the arguments provably keep to the rules. The program decodes them
/// before it asks, so what does not decode is still reported as such.
fn allowed(json: &str, fields: &BTreeMap<String, (&'static str, String, Vec<Literal>)>) -> bool {
    let Ok(Members(values)) = serde_json::from_str(json) else {
        return false;
    };
    fields.values().all(|(kind, key, accepted)| {
        let value = values.get(key).and_then(|v| literal(kind, v.get()));
        value.is_some_and(|v| accepted.contains(&v))
    })
}

fn tool(args: &Args<'_>) -> Result<Work> {
    let refused = || denied("Ai.tool");
    let service = grants().ai_tools.as_ref().ok_or_else(refused)?;
    local(
        &policy().network,
        "Ai.tool",
        service.address,
        &service.model,
    )?;
    let name = args.text(0)?.to_owned();
    let fields = fields(args, 3)?;
    let kind = |name: &str| fields.get(name).map(|f| f.0).filter(|k| !k.is_empty());
    let accept = |name: &str, value: &str| literal(fields.get(name)?.0, value);
    let rules = service.authorize(&name, fields.len(), kind, accept);
    let rules = rules
        .ok_or_else(refused)?
        .into_iter()
        .filter_map(|(name, accepted)| {
            let (kind, key) = fields[name];
            Some((name.to_owned(), (kind, key.to_owned(), accepted?)))
        })
        .collect();
    let schema = serde_json::from_str(args.text(2)?)?;
    let body = tool_request(&service.model, &name, args.text(1)?, schema)?;
    let post = post(service.address, CHAT, body);
    later(async move {
        let arguments = tool_arguments(&post.text(service.address).await?, &name)?;
        let mut rows = Rows::default();
        let text = rows.text(Cell::TEXT, arguments.as_bytes());
        let valid = allowed(&arguments, &rules);
        rows.push([text, Rows::cell(Cell::BOOL, valid.into(), 0.0)]);
        Ok(rows.seal())
    })
}

// ---- generation -----------------------------------------------------------

fn generate(
    args: &Args<'_>,
    op: &'static str,
    prompt: Prompt<'_>,
    schema: usize,
    read: fn(&RawValue) -> Result<Reply>,
) -> Result<Work> {
    let ai = grants().ai.as_ref();
    let ai = ai
        .filter(|ai| policy().network.contains(&ai.address))
        .ok_or_else(|| denied(op))?;
    // Without a schema the answer is an Int.
    let typed = args.has(schema);
    let shape = if typed {
        serde_json::from_str(args.text(schema)?)?
    } else {
        serde_json::json!({"type":"integer","minimum":i64::MIN,"maximum":i64::MAX})
    };
    let body = generation_request(&ai.model, prompt, shape, typed)?;
    let Some(name) = &ai.tls_name else {
        if ai.api_key_env.is_some() || !ai.address.ip().is_loopback() {
            return Err(denied(op));
        }
        let post = post(ai.address, CHAT, body);
        return later(async move { read(&answer(&post.text(ai.address).await?)?) });
    };
    let refused = || -> Error { "permission denied: TLS connection".into() };
    let address = ai.address.to_string();
    let endpoint = Endpoint::granted(name, &address, refused, &[b"http/1.1"])?;
    let mut post = Post::new(ai.authority(name), CHAT, body);
    later(async move {
        // The peer has proved its name before the credential is read.
        let stream = endpoint.connect().await?;
        post.authorization = ai.authorization()?;
        let sent = post.send(Box::new(stream)).await;
        let (response, _driver) = sent.map_err(|_| "AI HTTPS request failed")?;
        let data = Limited::new(response.into_body(), policy().receive_limit());
        let data = data.collect().await;
        let data = data
            .map_err(|_| "invalid or oversized AI response")?
            .to_bytes();
        let text = std::str::from_utf8(&data).map_err(|_| "invalid AI response encoding")?;
        read(&answer(text)?)
    })
}

fn value(json: &RawValue) -> Result<Reply> {
    Ok(Reply::text(json.get()))
}

fn chat(args: &Args<'_>) -> Result<Work> {
    let history = args.texts(1)?;
    let (history, rest) = history.as_chunks::<2>();
    if !rest.is_empty() {
        return Err("invalid host argument".into());
    }
    let mut images = args.list(3)?.iter().map(|image| {
        // As the interpreter names an element that is not a byte.
        let bytes = args.part(image).ok_or("byte outside 0..255")?;
        Ok(Cow::Borrowed(bytes))
    });
    let prompt = Prompt::Chat {
        system: args.text(0)?,
        history: history.to_vec(),
        prompt: args.text(2)?,
        images: &mut images,
        temperature: args.real(4)?,
        max_tokens: args.number(5)?,
        stops: args.texts(6)?,
    };
    generate(args, "Ai.chat", prompt, 7, value)
}

// ---- streams --------------------------------------------------------------

struct Session {
    body: Limited<Incoming>,
    parser: Parser,
    _driver: Driver,
    _slot: OwnedSemaphorePermit,
}

enum State {
    Open(Box<Session>),
    /// One reader owns the session.
    Reading,
    Done,
    Closed,
}

struct Stream {
    state: Mutex<State>,
    cancel: Notify,
}

impl Stream {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The only reader. A read that fails or is abandoned closes the stream.
struct Reader(Arc<Stream>, Option<Box<Session>>);

impl Reader {
    async fn next(mut self) -> Result<Reply> {
        let Some(session) = &mut self.1 else {
            return Err("AI stream closed".into());
        };
        let token = tokio::select! {
            biased;
            () = self.0.cancel.notified() => return Err("AI stream cancelled".into()),
            token = limited(session.parser.next(&mut session.body)) => token?,
        };
        let session = self.1.take();
        let mut state = self.0.state();
        if let (State::Reading, Some(session)) = (&*state, session) {
            *state = match token {
                Some(_) => State::Open(session),
                None => State::Done,
            };
        }
        drop(state);
        Ok(token.map_or_else(Reply::unit, |text| Reply::text(&text)))
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if self.1.take().is_some() {
            *self.0.state() = State::Closed;
        }
    }
}

fn open(args: &Args<'_>) -> Result<Work> {
    let service = grants()
        .ai_stream
        .as_ref()
        .ok_or_else(|| denied("Ai.stream"))?;
    local(
        &policy().network,
        "Ai.stream",
        service.address,
        &service.model,
    )?;
    let prompt = input(args.text(0)?)?;
    let slot = service.slot()?;
    let mut post = post(
        service.address,
        CHAT,
        stream_request(&service.model, prompt)?,
    );
    post.events = true;
    later(async move {
        let stream = TcpStream::connect(service.address).await?;
        let (response, driver) = post.send(Box::new(stream)).await?;
        let session = Session {
            body: events::events(response)?,
            parser: Parser::default(),
            _driver: driver,
            _slot: slot,
        };
        Ok(Reply::handle(Stream {
            state: Mutex::new(State::Open(Box::new(session))),
            cancel: Notify::new(),
        }))
    })
}

fn next(args: &Args<'_>) -> Result<Work> {
    let stream = args.resource::<Stream>(0)?;
    let mut state = stream.state();
    let session = match &*state {
        State::Closed => return Err("AI stream closed".into()),
        State::Reading => return Err("AI stream already being read".into()),
        State::Done => return Ok(Work::Ready(Reply::unit())),
        State::Open(_) => std::mem::replace(&mut *state, State::Reading),
    };
    drop(state);
    let State::Open(session) = session else {
        return Err("AI stream closed".into());
    };
    Work::later(Reader(stream, Some(session)).next())
}

entries! {
    shiki_host_v2_ai_generate_int => |args| {
        generate(args, "Ai.generate_int", Prompt::Plain(args.text(0)?), 1, |json| {
            let n = json.get().parse().map_err(|_| "invalid AI output for requested type")?;
            Ok(Reply::number(n))
        })
    };
    shiki_host_v2_ai_generate => |args| {
        generate(args, "Ai.generate", Prompt::Plain(args.text(0)?), 1, value)
    };
    shiki_host_v2_ai_chat => chat;
    shiki_host_v2_ai_tool => tool;
    shiki_host_v2_ai_embed => |args| {
        let service = granted("Ai.embed", &grants().ai_embed)?;
        let body = embed_request(&service.model, args.text(0)?)?;
        let post = post(service.address, EMBEDDINGS, body);
        later(async move {
            let row = embedding(&post.text(service.address).await?)?;
            Ok(reals(row.len(), row))
        })
    };
    shiki_host_v2_ai_embed_batch => |args| {
        let service = granted("Ai.embed_batch", &grants().ai_embed)?;
        let inputs = args.texts(0)?;
        let count = inputs.len();
        let post = post(service.address, EMBEDDINGS, embed_batch_request(&service.model, &inputs)?);
        later(async move {
            let rows = embeddings(&post.text(service.address).await?, count)?;
            Ok(reals(rows.first().map_or(0, Vec::len), rows.concat()))
        })
    };
    shiki_host_v2_ai_rerank => |args| {
        let service = granted("Ai.rerank", &grants().ai_rerank)?;
        let docs = args.texts(1)?;
        let count = docs.len();
        let body = rerank_request(&service.model, args.text(0)?, &docs)?;
        let post = post(service.address, RERANK, body);
        later(async move {
            let mut rows = Rows::default();
            for (index, score) in ranking(&post.text(service.address).await?, count)? {
                rows.push([Rows::cell(Cell::INT, index, 0.0), Rows::cell(Cell::REAL, 0, score)]);
            }
            Ok(rows.seal())
        })
    };
    shiki_host_v2_ai_stream => open;
    shiki_host_v2_ai_next => next;
    shiki_host_v2_ai_cancel => |args| {
        let stream = args.resource::<Stream>(0)?;
        // A reader ends first; the session closes with whoever owns it.
        let session = std::mem::replace(&mut *stream.state(), State::Closed);
        stream.cancel.notify_one();
        let _entered = crate::net::runtime()?.enter();
        drop(session);
        Ok(Work::Ready(Reply::unit()))
    };
}

/// # Safety
/// Both texts are readable until the call returns. `error` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_ai_policy(json: Text, base: Text, error: *mut Text) -> u32 {
    // SAFETY: by this function's contract.
    unsafe {
        document(json, base, error, |policy, _| {
            POLICY.set(policy).map_err(|_| "policy already set".into())
        })
    }
}
