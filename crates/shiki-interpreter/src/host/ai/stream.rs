//! A stream owns a single-thread reactor. It only runs during open/next,
//! so a slow consumer applies backpressure without a detached producer.
//! HTTP framing is handled by hyper.
use super::{
    Policy, Result, Value,
    events::{Parser, Streaming, events},
    service::{CHAT, denied, input, local, stream_request},
};
use crate::host::{Control, http_response, string, sync::handle, text};
use http_body_util::Limited;
use hyper::body::Incoming;
use shiki_syntax::{Literal, Span};
use std::sync::{Arc, Mutex};
use tokio::{
    net::TcpStream,
    runtime::Runtime,
    sync::{Notify, OwnedSemaphorePermit},
};

impl Policy {
    pub(in crate::host) fn stream_op(
        &self,
        ctrl: &Control,
        name: &str,
        args: &[Value],
    ) -> Result<Value> {
        let service = self.ai_stream.as_ref().ok_or_else(|| denied(name))?;
        local(&self.network, name, service.address, &service.model)?;
        match name {
            "Ai.stream" => service.open(ctrl, input(text(&args[0]))?),
            "Ai.next" => handle::<Stream>(&args[0]).next(ctrl),
            "Ai.cancel" => handle::<Stream>(&args[0]).cancel(),
            _ => unreachable!("checked stream operation"),
        }
    }
}

impl Streaming {
    fn open(&self, ctrl: &Control, prompt: &str) -> Result<Value> {
        let permit = self.slot()?;
        let body = stream_request(&self.model, prompt)?;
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
        let session = Session {
            body: events(response)?,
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
