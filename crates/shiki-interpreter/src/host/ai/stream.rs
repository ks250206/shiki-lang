//! A stream owns a single-thread reactor. It only runs during open/next,
//! so a slow consumer applies backpressure without a detached producer.
//! HTTP framing is handled by hyper. SSE lines can cross arbitrary HTTP
//! frames, including in the middle of a UTF-8 scalar or a CRLF pair.
use super::{CHAT, LIMIT, Object, Policy, Result, Value, denied, input, request_body};
use crate::host::{Control, http_response, string, sync::handle};
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use serde::{Deserialize, de::IgnoredAny};
use serde_json::json;
use shiki_syntax::{Literal, Span};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use tokio::{
    net::TcpStream,
    runtime::Runtime,
    sync::{Notify, OwnedSemaphorePermit, Semaphore},
};

fn slots() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(crate::check::MAX_TASKS))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Streaming {
    address: SocketAddr,
    model: String,
    #[serde(skip, default = "slots")]
    slots: Arc<Semaphore>,
}

impl Policy {
    pub(in crate::host) fn stream_op(
        &self,
        ctrl: &Control,
        name: &str,
        args: &[Value],
    ) -> Result<Value> {
        let service = self.ai_stream.as_ref().ok_or_else(|| denied(name))?;
        self.ai_grant(name, service.address, &service.model)?;
        match name {
            "Ai.stream" => service.open(ctrl, input(&args[0])?),
            "Ai.next" => handle::<Stream>(&args[0]).next(ctrl),
            "Ai.cancel" => handle::<Stream>(&args[0]).cancel(),
            _ => unreachable!("checked stream operation"),
        }
    }
}

impl Streaming {
    fn open(&self, ctrl: &Control, prompt: &str) -> Result<Value> {
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| "AI stream limit exceeded")?;
        let body = request_body(json!({
            "model":self.model,"stream":true,"temperature":0,"max_tokens":1024,
            "messages":[{"role":"user","content":prompt}]
        }))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let response = runtime.block_on(async {
            tokio::select! {
                biased;
                _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
                response = async {
                    let socket = TcpStream::connect(self.address).await?;
                    http_response(socket, self.address, CHAT, Some(body), true, None).await
                } => response
            }
        })?;
        let mime = response
            .headers()
            .get(hyper::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next());
        if response.status() != hyper::StatusCode::OK
            || !mime.is_some_and(|v| v.trim().eq_ignore_ascii_case("text/event-stream"))
        {
            return Err("expected an AI event stream".into());
        }
        let session = Session {
            body: Limited::new(response.into_body(), LIMIT),
            parser: Parser::default(),
            runtime,
            _permit: permit,
        };
        Ok(Value::Handle(
            "AiStream",
            Arc::new(Stream {
                state: Mutex::new(State::Open(Box::new(session))),
                cancel: Notify::new(),
            }),
        ))
    }
}

struct Stream {
    state: Mutex<State>,
    cancel: Notify,
}

enum State {
    Open(Box<Session>),
    Done,
    Closed,
}

struct Session {
    body: Limited<Incoming>,
    parser: Parser,
    runtime: Runtime,
    _permit: OwnedSemaphorePermit,
}

impl Stream {
    fn next(&self, ctrl: &Control) -> Result<Value> {
        // Only one reader may own the parser at a time. Cancellation wakes
        // that reader before acquiring the lock to release the connection.
        let mut state = self
            .state
            .try_lock()
            .map_err(|_| "AI stream already being read")?;
        let token = match &mut *state {
            State::Closed => return Err("AI stream closed".into()),
            State::Done => None,
            State::Open(session) => {
                let result = session.runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = self.cancel.notified() => Err("AI stream cancelled".into()),
                        _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
                        token = session.parser.next(&mut session.body) => token
                    }
                });
                match result {
                    Ok(Some(text)) => Some(text),
                    Ok(None) => {
                        *state = State::Done;
                        None
                    }
                    Err(error) => {
                        *state = State::Closed;
                        return Err(error);
                    }
                }
            }
        };
        match token {
            Some(text) => Value::variant("Some", vec![string(text)], Span::default()),
            None => Value::variant("None", vec![], Span::default()),
        }
        .map_err(|d| d.message.into())
    }

    fn cancel(&self) -> Result<Value> {
        self.cancel.notify_one();
        let mut state = self.state.lock().map_err(|_| "AI stream unavailable")?;
        *state = State::Closed;
        Ok(Value::Lit(Literal::Unit))
    }
}

#[derive(Default)]
struct Parser {
    bytes: VecDeque<u8>,
    line: Vec<u8>,
    data: String,
    cr: bool,
    started: bool,
    stopped: bool,
}

enum Event {
    Skip,
    Text(String),
    Done,
}

impl Parser {
    async fn next(&mut self, body: &mut Limited<Incoming>) -> Result<Option<String>> {
        loop {
            while let Some(byte) = self.bytes.pop_front() {
                if std::mem::take(&mut self.cr) && byte == b'\n' {
                    continue;
                }
                if !matches!(byte, b'\n' | b'\r') {
                    self.line.push(byte);
                    continue;
                }
                self.cr = byte == b'\r';
                let line = std::mem::take(&mut self.line);
                let line = std::str::from_utf8(&line).map_err(|_| "invalid UTF-8 in AI stream")?;
                match self.line(line)? {
                    Event::Skip => {}
                    Event::Text(text) => return Ok(Some(text)),
                    Event::Done => return Ok(None),
                }
            }
            let frame = body
                .frame()
                .await
                .ok_or("incomplete AI stream")?
                .map_err(|_| "invalid or oversized AI stream")?;
            if let Ok(bytes) = frame.into_data() {
                self.bytes.extend(bytes);
            }
        }
    }

    fn line(&mut self, line: &str) -> Result<Event> {
        let line = if std::mem::replace(&mut self.started, true) {
            line
        } else {
            line.strip_prefix('\u{feff}').unwrap_or(line)
        };
        if !line.is_empty() {
            let (name, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match name {
                "data" => {
                    self.data.push_str(value);
                    self.data.push('\n');
                }
                "event" if !matches!(value, "" | "message") => {
                    return Err("unsupported AI event".into());
                }
                _ => {}
            }
            return Ok(Event::Skip);
        }
        let mut data = std::mem::take(&mut self.data);
        if data.pop().is_none() {
            return Ok(Event::Skip);
        }
        if self.stopped && data == "[DONE]" {
            return Ok(Event::Done);
        }
        if self.stopped || data == "[DONE]" {
            return Err("incomplete or invalid AI stream".into());
        }
        let Object(Chunk {
            choices: [Object(choice)],
            error,
        }) = serde_json::from_str(&data).map_err(|_| "invalid AI stream event")?;
        let Object(delta) = choice.delta;
        if error.is_some()
            || choice.index != 0
            || !matches!(choice.finish_reason.as_deref(), None | Some("stop"))
            || delta.role.as_deref().is_some_and(|r| r != "assistant")
            || delta.function_call.is_some()
            || delta.tool_calls.is_some()
            || delta.refusal.is_some()
        {
            return Err("unsupported AI stream event".into());
        }
        self.stopped = choice.finish_reason.is_some();
        match delta.content {
            Some(s) if !s.is_empty() => Ok(Event::Text(s)),
            _ => Ok(Event::Skip),
        }
    }
}

#[derive(Deserialize)]
struct Chunk {
    choices: [Object<Choice>; 1],
    error: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Choice {
    index: usize,
    delta: Object<Delta>,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Delta {
    role: Option<String>,
    content: Option<String>,
    refusal: Option<IgnoredAny>,
    function_call: Option<IgnoredAny>,
    tool_calls: Option<IgnoredAny>,
}
