//! The server-sent events of a chat completion. SSE lines can cross arbitrary
//! HTTP frames, including in the middle of a UTF-8 scalar or a CRLF pair. The
//! native host provider compiles this file too (ADR 0349).
use super::service::Object;
use crate::host::{AI_STREAMS, LIMIT, Result};
use http_body_util::{BodyExt, Limited};
use hyper::{Response, body::Incoming};
use serde::{Deserialize, de::IgnoredAny};
use std::{collections::VecDeque, net::SocketAddr, sync::Arc};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

fn slots() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(AI_STREAMS))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Streaming {
    pub(in crate::host) address: SocketAddr,
    pub(in crate::host) model: String,
    #[serde(skip, default = "slots")]
    slots: Arc<Semaphore>,
}

impl Streaming {
    /// Held for the life of one stream.
    pub(in crate::host) fn slot(&self) -> Result<OwnedSemaphorePermit> {
        let slot = self.slots.clone().try_acquire_owned();
        Ok(slot.map_err(|_| "AI stream limit exceeded")?)
    }
}

/// The body of a response that announces an event stream.
pub(in crate::host) fn events(response: Response<Incoming>) -> Result<Limited<Incoming>> {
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
    Ok(Limited::new(response.into_body(), LIMIT))
}

#[derive(Default)]
pub(in crate::host) struct Parser {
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
    pub(in crate::host) async fn next(
        &mut self,
        body: &mut Limited<Incoming>,
    ) -> Result<Option<String>> {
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
