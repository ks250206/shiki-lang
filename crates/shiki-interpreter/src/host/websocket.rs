//! A live WebSocket owns its reactor, TLS state and partially read frames.
//! Nothing runs between guest operations. Dropping the last alias releases
//! the socket and its quota slot even without an explicit close.
use super::{Control, Error, LIMIT, Policy, Result, Value, array_len, string, sync::handle, text};
use futures_util::{SinkExt, StreamExt};
use shiki_syntax::{Literal, Span, TUPLE};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    runtime::Runtime,
    sync::{Notify, OwnedSemaphorePermit, Semaphore},
};
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async_with_config, client_async_with_config,
    tungstenite::{
        Message,
        handshake::server::{ErrorResponse, Request, Response},
        http::StatusCode,
        protocol::WebSocketConfig,
    },
};

trait Transport: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Transport for T {}
type Socket = WebSocketStream<Box<dyn Transport>>;

fn config(limit: usize) -> Option<WebSocketConfig> {
    Some(
        WebSocketConfig::default()
            .read_buffer_size(8192)
            .write_buffer_size(0)
            .max_write_buffer_size(2 * LIMIT)
            .max_message_size(Some(limit))
            .max_frame_size(Some(limit)),
    )
}

fn validate_path(path: &str) -> Result<()> {
    if !path.starts_with('/')
        || path.starts_with("//")
        || path.len() > LIMIT
        || path.contains(['#', '\\'])
        || !path.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err("invalid WebSocket path".into());
    }
    Ok(())
}

async fn connect(stream: Box<dyn Transport>, uri: String, limit: usize) -> Result<Socket> {
    let (socket, _) = client_async_with_config(uri, stream, config(limit)).await?;
    Ok(socket)
}

async fn accept(stream: Box<dyn Transport>, path: &str, limit: usize) -> Result<Socket> {
    let check = |request: &Request, response: Response| {
        let uri = request.uri();
        if uri.authority().is_some() || uri.path_and_query().map(|p| p.as_str()) != Some(path) {
            let mut error = ErrorResponse::new(None);
            *error.status_mut() = StatusCode::NOT_FOUND;
            return Err(error);
        }
        Ok(response)
    };
    Ok(accept_hdr_async_with_config(stream, check, config(limit)).await?)
}

// The protocol implementation reassembles fragments, validates text and
// queues automatic control replies. Flush them before awaiting more data.
async fn receive(socket: &mut Socket) -> Result<Option<Message>> {
    loop {
        match socket.next().await.transpose()? {
            Some(Message::Ping(_)) => socket.flush().await?,
            Some(Message::Pong(_)) => (),
            Some(Message::Close(_)) | None => {
                let _ = socket.flush().await;
                return Ok(None);
            }
            Some(message) => return Ok(Some(message)),
        }
        // Keep the host deadline observable even with buffered control frames.
        tokio::task::yield_now().await;
    }
}

pub(super) async fn exchange(
    stream: TcpStream,
    addr: SocketAddr,
    path: &str,
    data: &str,
    limit: usize,
) -> Result<Value> {
    if !path.starts_with('/') || data.len() > LIMIT {
        return Err("invalid WS input".into());
    }
    let mut socket = connect(Box::new(stream), format!("ws://{addr}{path}"), limit).await?;
    socket.send(Message::text(data.to_owned())).await?;
    if let Some(Message::Text(text)) = receive(&mut socket).await? {
        let _ = socket.close(None).await;
        return Ok(string(text.to_string()));
    }
    Err("expected WebSocket text".into())
}

enum WsRuntime {
    Owned(Runtime),
    Shared(&'static Runtime),
}

impl WsRuntime {
    fn block_on<F: std::future::Future>(&self, future: F) -> F::Output {
        match self {
            Self::Owned(rt) => rt.block_on(future),
            Self::Shared(rt) => rt.block_on(future),
        }
    }
}

struct Session {
    socket: Socket,
    runtime: WsRuntime,
    _slot: OwnedSemaphorePermit,
}

struct State {
    session: Option<Session>,
    // Repeated iterator reads observe a clean peer close as EOF. Local close
    // and interrupted or failed I/O remain errors for every reader.
    eof: bool,
}

struct Connection {
    state: Mutex<State>,
    cancel: Notify,
}

impl Policy {
    pub(super) fn acquire_websocket_slot(&self) -> Result<OwnedSemaphorePermit> {
        let cap = crate::check::MAX_TASKS.max(self.http_max_connections.0);
        self.websocket_slots
            .get_or_init(|| Arc::new(Semaphore::new(cap)))
            .clone()
            .try_acquire_owned()
            .map_err(|_| "WebSocket connection limit exceeded".into())
    }

    /// Wrap an upgraded HTTP/1.1 connection as a standard WebSocket handle
    /// sharing the HTTP host's Tokio runtime (ADR 0392).
    pub(super) async fn websocket_from_upgraded(
        &self,
        upgraded: hyper::upgrade::Upgraded,
        slot: OwnedSemaphorePermit,
        runtime: &'static Runtime,
    ) -> Value {
        let stream: Box<dyn Transport> = Box::new(hyper_util::rt::TokioIo::new(upgraded));
        let socket = WebSocketStream::from_raw_socket(
            stream,
            tokio_tungstenite::tungstenite::protocol::Role::Server,
            config(self.receive_limit.0),
        )
        .await;
        Value::Handle(
            "WebSocket",
            Arc::new(Connection {
                state: Mutex::new(State {
                    session: Some(Session {
                        socket,
                        runtime: WsRuntime::Shared(runtime),
                        _slot: slot,
                    }),
                    eof: false,
                }),
                cancel: Notify::new(),
            }),
        )
    }

    pub(super) fn websocket_op(&self, ctrl: &Control, op: &str, args: &[Value]) -> Result<Value> {
        if matches!(
            op,
            "WebSocket.connect"
                | "WebSocket.connect_tls"
                | "WebSocket.accept"
                | "WebSocket.accept_tls"
        ) {
            let slot = self.acquire_websocket_slot()?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let socket = runtime.block_on(async {
                tokio::select! {
                    biased;
                    _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
                    opened = self.open_websocket(op, args) => opened,
                }
            })?;
            return Ok(Value::Handle(
                "WebSocket",
                Arc::new(Connection {
                    state: Mutex::new(State {
                        session: Some(Session {
                            socket,
                            runtime: WsRuntime::Owned(runtime),
                            _slot: slot,
                        }),
                        eof: false,
                    }),
                    cancel: Notify::new(),
                }),
            ));
        }
        let connection = handle::<Connection>(&args[0]);
        let op = match op {
            "WebSocket.send" if matches!(args[1], Value::Lit(Literal::String(_))) => {
                "WebSocket.send_text"
            }
            "WebSocket.send" => "WebSocket.send_binary",
            other => other,
        };
        match op {
            "WebSocket.messages" => {
                if connection
                    .state
                    .try_lock()
                    .map_err(|_| "WebSocket busy")?
                    .session
                    .is_none()
                {
                    return Err("WebSocket closed".into());
                }
                // The cursor shares protocol state with direct receive calls.
                Ok(Value::Handle("WebSocketMessages", connection))
            }
            "WebSocket.close" => connection.close(ctrl),
            "WebSocket.send_text" => {
                let data = text(&args[1]);
                if data.len() > LIMIT {
                    return Err("WebSocket text exceeds 64 KiB".into());
                }
                connection.io(ctrl, op, Some(Message::text(data.to_owned())))
            }
            "WebSocket.send_binary" => {
                if array_len(&args[1]) > LIMIT {
                    return Err("WebSocket payload exceeds 64 KiB".into());
                }
                let data = crate::standard::bytes(&args[1])?;
                connection.io(ctrl, op, Some(Message::binary(data)))
            }
            _ => connection.io(ctrl, op, None),
        }
    }

    async fn open_websocket(&self, op: &str, args: &[Value]) -> Result<Socket> {
        let denied = || -> Error { format!("permission denied: {op}").into() };
        let tls_client = op == "WebSocket.connect_tls";
        let offset = usize::from(tls_client);
        let addr = text(&args[offset]).parse::<SocketAddr>()?;
        let path = text(&args[offset + 1]);
        validate_path(path)?;
        if matches!(op, "WebSocket.accept" | "WebSocket.accept_tls") {
            let secure = op == "WebSocket.accept_tls";
            if !addr.ip().is_loopback()
                || addr.port() == 0
                || !self.listen.contains(&addr)
                || secure && !self.tls_listener_allowed(addr)
            {
                return Err(denied());
            }
            let listener = TcpListener::bind(addr).await?;
            let (socket, peer) = listener.accept().await?;
            drop(listener);
            if !peer.ip().is_loopback() {
                return Err(denied());
            }
            let stream: Box<dyn Transport> = if secure {
                Box::new(self.tls_accept(addr, socket).await?)
            } else {
                Box::new(socket)
            };
            return accept(stream, path, self.receive_limit.0).await;
        }
        if addr.port() == 0 || !self.network.contains(&addr) {
            return Err(denied());
        }
        if tls_client {
            let host = text(&args[0]);
            let stream = self.tls_connect(host, addr).await?;
            let uri = format!("wss://{host}:{}{path}", addr.port());
            connect(Box::new(stream), uri, self.receive_limit.0).await
        } else {
            let stream = TcpStream::connect(addr).await?;
            connect(
                Box::new(stream),
                format!("ws://{addr}{path}"),
                self.receive_limit.0,
            )
            .await
        }
    }
}

impl Connection {
    fn io(&self, ctrl: &Control, op: &str, outgoing: Option<Message>) -> Result<Value> {
        // A single operation owns the whole protocol state. Busy aliases
        // fail immediately. A blocked receive can still be closed by a peer.
        let mut state = self.state.try_lock().map_err(|_| "WebSocket busy")?;
        if op == "WebSocket.next" && state.eof {
            return variant("None", vec![]);
        }
        let session = state.session.as_mut().ok_or("WebSocket closed")?;
        let result = session.runtime.block_on(async {
            tokio::select! {
                biased;
                _ = self.cancel.notified() => Err("WebSocket closed".into()),
                _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
                result = async {
                    if let Some(message) = outgoing {
                        session.socket.send(message).await?;
                        Ok(None)
                    } else {
                        receive(&mut session.socket).await
                    }
                } => result,
            }
        });
        let message = match result {
            // A cancelled send can have transmitted a prefix of a frame.
            // Never resume this session after an interrupted I/O operation.
            Err(error) => {
                state.session = None;
                return Err(error);
            }
            Ok(None) if op.starts_with("WebSocket.send_") => return Ok(Value::Lit(Literal::Unit)),
            Ok(None) => {
                state.eof = true;
                state.session = None;
                return variant("None", vec![]);
            }
            Ok(Some(msg)) => msg,
        };
        drop(state);
        let value = match (op, message) {
            ("WebSocket.recv_text", Message::Text(s)) => string(s.to_string()),
            ("WebSocket.recv_binary", Message::Binary(b)) => crate::standard::array(b.to_vec())?,
            (
                "WebSocket.recv" | "WebSocket.next",
                msg @ (Message::Text(_) | Message::Binary(_)),
            ) => {
                let kind = if msg.is_text() { "text" } else { "binary" };
                variant(
                    TUPLE,
                    vec![
                        string(kind.into()),
                        crate::standard::array(msg.into_data().to_vec())?,
                    ],
                )?
            }
            _ => return Err("unexpected WebSocket message type".into()),
        };
        variant("Some", vec![value])
    }

    fn close(&self, ctrl: &Control) -> Result<Value> {
        self.cancel.notify_one();
        let session = self
            .state
            .lock()
            .map_err(|_| "WebSocket unavailable")?
            .session
            .take();
        if let Some(mut session) = session {
            session.runtime.block_on(async {
                tokio::select! {
                    biased;
                    _ = ctrl.interrupt() => Err::<(), Error>("timeout or cancellation".into()),
                    result = session.socket.close(None) => result.map_err(Into::into),
                }
            })?;
        }
        Ok(Value::Lit(Literal::Unit))
    }
}

fn variant(tag: &str, values: Vec<Value>) -> Result<Value> {
    Value::variant(tag, values, Span::default()).map_err(|d| d.message.into())
}
