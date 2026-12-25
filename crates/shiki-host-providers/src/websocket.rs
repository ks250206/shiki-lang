//! `WebSocket`: one owned protocol session per handle, also over TLS.
use crate::{
    host::{LIMIT, network::policy},
    net::{Transport, later},
    op::{Args, Error, Reply, Result, Work, entries},
};
use futures_util::{SinkExt, StreamExt};
use std::{
    future::Future,
    net::{IpAddr, SocketAddr},
    sync::{Arc, OnceLock},
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore},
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

type Socket = WebSocketStream<Box<dyn Transport>>;

fn config() -> Option<WebSocketConfig> {
    let limit = policy().receive_limit();
    Some(
        WebSocketConfig::default()
            .read_buffer_size(8192)
            .write_buffer_size(0)
            .max_write_buffer_size(2 * LIMIT)
            .max_message_size(Some(limit))
            .max_frame_size(Some(limit)),
    )
}

fn path(text: &str) -> Result<String> {
    if !text.starts_with('/')
        || text.starts_with("//")
        || text.len() > LIMIT
        || text.contains(['#', '\\'])
        || !text.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err("invalid WebSocket path".into());
    }
    Ok(text.to_owned())
}

async fn client(stream: Box<dyn Transport>, uri: String) -> Result<Socket> {
    Ok(client_async_with_config(uri, stream, config()).await?.0)
}

async fn server(stream: Box<dyn Transport>, path: &str) -> Result<Socket> {
    let check = |request: &Request, response: Response| {
        let uri = request.uri();
        if uri.authority().is_some() || uri.path_and_query().map(|p| p.as_str()) != Some(path) {
            let mut error = ErrorResponse::new(None);
            *error.status_mut() = StatusCode::NOT_FOUND;
            return Err(error);
        }
        Ok(response)
    };
    Ok(accept_hdr_async_with_config(stream, check, config()).await?)
}

/// The next message. The protocol implementation reassembles fragments,
/// validates text and queues control replies, flushed before waiting again.
async fn receive(socket: &mut Socket) -> Result<Option<Message>> {
    loop {
        match socket.next().await.transpose()? {
            Some(Message::Ping(_)) => socket.flush().await?,
            Some(Message::Pong(_)) => {}
            Some(Message::Close(_)) | None => {
                let _ = socket.flush().await;
                return Ok(None);
            }
            Some(message) => return Ok(Some(message)),
        }
        // Keep the deadline observable even with buffered control frames.
        tokio::task::yield_now().await;
    }
}

struct Session {
    socket: Socket,
    _slot: OwnedSemaphorePermit,
}

struct State {
    session: Option<Session>,
    /// Repeated iterator reads see a clean peer close as the end. A local
    /// close and interrupted or failed I/O stay errors for every reader.
    eof: bool,
}

struct Connection {
    state: Mutex<State>,
    cancel: Notify,
}

/// `WebSocket.messages`: a cursor on the same protocol state.
struct Messages(Arc<Connection>);

/// Acquire one WebSocket connection slot inside the quota (default 32, or
/// policy's `http_max_connections` when raised).
fn acquire_slot() -> Result<OwnedSemaphorePermit> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let slots = SLOTS
        .get_or_init(|| Arc::new(Semaphore::new(32.max(policy().http_max_connections()))))
        .clone();
    slots
        .try_acquire_owned()
        .map_err(|_| "WebSocket connection limit exceeded".into())
}

/// Opens a connection inside the quota, from before the first packet.
fn open(work: impl Future<Output = Result<Socket>> + Send + 'static) -> Result<Work> {
    let slot = acquire_slot()?;
    later(async move {
        let session = Session {
            socket: work.await?,
            _slot: slot,
        };
        Ok(Reply::handle(Connection {
            state: Mutex::new(State {
                session: Some(session),
                eof: false,
            }),
            cancel: Notify::new(),
        }))
    })
}

/// As for HTTP clients: a dual-stack listener sees ::ffff:127.0.0.1.
fn local(peer: IpAddr) -> bool {
    peer.to_canonical().is_loopback()
}

/// A listener for exactly one local peer.
fn accept(
    args: &Args<'_>,
    op: &'static str,
    secure: impl FnOnce(SocketAddr) -> Option<Handshake>,
) -> Result<Work> {
    let denied = move || -> Error { format!("permission denied: {op}").into() };
    let address: SocketAddr = args.text(0)?.parse()?;
    let path = path(args.text(1)?)?;
    if !address.ip().is_loopback() || address.port() == 0 || !policy().listens(address) {
        return Err(denied());
    }
    let handshake = secure(address).ok_or_else(denied)?;
    open(async move {
        let listener = TcpListener::bind(address).await?;
        let (socket, peer) = listener.accept().await?;
        drop(listener);
        if !local(peer.ip()) {
            return Err(denied());
        }
        server(handshake(socket).await?, &path).await
    })
}

type Wrapped = std::pin::Pin<Box<dyn Future<Output = Result<Box<dyn Transport>>> + Send>>;
type Handshake = Box<dyn FnOnce(TcpStream) -> Wrapped + Send>;

/// The session belongs to the operation while it runs: an interrupted one
/// may have sent a prefix of a frame, so its session ends with it.
fn transfer(connection: Arc<Connection>, outgoing: Option<Message>, want: Want) -> Result<Work> {
    later(async move {
        let mut state = connection.state.try_lock().map_err(|_| "WebSocket busy")?;
        if want == Want::Next && state.eof {
            return Ok(Reply::unit());
        }
        let mut session = state.session.take().ok_or("WebSocket closed")?;
        let message = tokio::select! {
            biased;
            () = connection.cancel.notified() => return Err("WebSocket closed".into()),
            result = async {
                match outgoing {
                    Some(message) => session.socket.send(message).await.map(|()| None).map_err(Into::into),
                    None => receive(&mut session.socket).await,
                }
            } => result?,
        };
        let Some(message) = message else {
            if want == Want::Sent {
                state.session = Some(session);
            } else {
                state.eof = true;
            }
            return Ok(Reply::unit());
        };
        state.session = Some(session);
        let kind = if message.is_text() { "text" } else { "binary" };
        if !matches!(want, Want::Any | Want::Next) && message.is_text() != (want == Want::Text) {
            return Err("unexpected WebSocket message type".into());
        }
        let mut reply = Reply::body(message.into_data());
        reply.push(kind.as_bytes());
        Ok(reply)
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Want {
    Sent,
    Any,
    Next,
    Text,
    Binary,
}

entries! {
    shiki_host_v2_websocket_exchange => |args| {
        let target = policy().target("WebSocket.exchange", args.text(0)?)?;
        let path = args.text(1)?;
        if path.len() > LIMIT {
            return Err("input exceeds 64 KiB".into());
        }
        if !path.starts_with('/') || args.size(2)? > LIMIT {
            return Err("invalid WS input".into());
        }
        let uri = format!("ws://{target}{path}");
        let data = args.text(2)?.to_owned();
        later(async move {
            let stream = TcpStream::connect(target).await?;
            let mut socket = client(Box::new(stream), uri).await?;
            socket.send(Message::text(data)).await?;
            match receive(&mut socket).await? {
                Some(Message::Text(text)) => {
                    let _ = socket.close(None).await;
                    Ok(Reply::text(&text))
                }
                _ => Err("expected WebSocket text".into()),
            }
        })
    };
    shiki_host_v2_websocket_connect => |args| {
        let address: SocketAddr = args.text(0)?.parse()?;
        let path = path(args.text(1)?)?;
        if address.port() == 0 || !policy().network.contains(&address) {
            return Err("permission denied: WebSocket.connect".into());
        }
        open(async move {
            let stream = TcpStream::connect(address).await?;
            client(Box::new(stream), format!("ws://{address}{path}")).await
        })
    };
    shiki_host_v2_websocket_accept => |args| accept(args, "WebSocket.accept", |_| {
        Some(Box::new(|socket| {
            Box::pin(async move { Ok(Box::new(socket) as Box<dyn Transport>) })
        }))
    });
    shiki_host_v2_websocket_send_text => |args| {
        if args.size(1)? > LIMIT {
            return Err("WebSocket text exceeds 64 KiB".into());
        }
        let message = Message::text(args.text(1)?);
        transfer(args.resource(0)?, Some(message), Want::Sent)
    };
    shiki_host_v2_websocket_send_binary => |args| {
        if args.size(1)? > LIMIT {
            return Err("WebSocket payload exceeds 64 KiB".into());
        }
        let message = Message::binary(args.bytes(1)?.to_vec());
        transfer(args.resource(0)?, Some(message), Want::Sent)
    };
    shiki_host_v2_websocket_recv => |args| transfer(args.resource(0)?, None, Want::Any);
    shiki_host_v2_websocket_recv_text => |args| transfer(args.resource(0)?, None, Want::Text);
    shiki_host_v2_websocket_recv_binary => |args| {
        transfer(args.resource(0)?, None, Want::Binary)
    };
    shiki_host_v2_websocket_messages => |args| {
        let connection = args.resource::<Connection>(0)?;
        let state = connection.state.try_lock().map_err(|_| "WebSocket busy")?;
        if state.session.is_none() {
            return Err("WebSocket closed".into());
        }
        drop(state);
        Ok(Work::Ready(Reply::handle(Messages(connection))))
    };
    shiki_host_v2_websocket_next => |args| {
        transfer(args.resource::<Messages>(0)?.0.clone(), None, Want::Next)
    };
    shiki_host_v2_websocket_close => |args| {
        let connection = args.resource::<Connection>(0)?;
        connection.cancel.notify_one();
        later(async move {
            let session = connection.state.lock().await.session.take();
            if let Some(mut session) = session {
                session.socket.close(None).await?;
            }
            Ok(Reply::unit())
        })
    };
}

#[cfg(feature = "http")]
mod upgrade {
    use super::{Connection, Session, State, acquire_slot, config};
    use crate::{
        http::{Exchange, headers_for_upgrade},
        net::{Transport, later},
        op::{Reply, entries},
    };
    use hyper_util::rt::TokioIo;
    use tokio::sync::{Mutex, Notify};
    use tokio_tungstenite::{
        WebSocketStream,
        tungstenite::{handshake::derive_accept_key, protocol::Role},
    };

    entries! {
        shiki_host_v2_http_upgrade_websocket => |args| {
            let exchange = args.resource::<Exchange>(0)?;
            let extra = headers_for_upgrade(args, 1)?;
            let slot = acquire_slot()?;
            let on_upgrade = exchange.begin_upgrade(extra, |key| derive_accept_key(key.as_bytes()))?;
            later(async move {
                let upgraded = on_upgrade
                    .await
                    .map_err(|e| format!("WebSocket upgrade failed: {e}"))?;
                let stream: Box<dyn Transport> = Box::new(TokioIo::new(upgraded));
                let socket = WebSocketStream::from_raw_socket(stream, Role::Server, config()).await;
                let session = Session {
                    socket,
                    _slot: slot,
                };
                Ok(Reply::handle(Connection {
                    state: Mutex::new(State {
                        session: Some(session),
                        eof: false,
                    }),
                    cancel: Notify::new(),
                }))
            })
        };
    }
}

#[cfg(feature = "tls")]
mod secure {
    use super::{accept, client, open, path};
    use crate::{
        host::network::policy,
        net::Transport,
        op::entries,
        tls::{Endpoint, acceptor},
    };

    entries! {
        shiki_host_v2_websocket_connect_tls => |args| {
            let host = args.text(0)?;
            let path = path(args.text(2)?)?;
            if !policy().network.contains(&args.text(1)?.parse()?) {
                return Err("permission denied: WebSocket.connect_tls".into());
            }
            let denied = || "permission denied: TLS connection".into();
            let endpoint = Endpoint::granted(host, args.text(1)?, denied, &[b"http/1.1"])?;
            let uri = format!("wss://{host}:{}{path}", endpoint.address().port());
            open(async move { client(Box::new(endpoint.connect().await?), uri).await })
        };
        shiki_host_v2_websocket_accept_tls => |args| accept(args, "WebSocket.accept_tls", |a| {
            let acceptor = acceptor(a, false)?;
            Some(Box::new(move |socket| {
                Box::pin(async move {
                    Ok(Box::new(acceptor.accept(socket).await?) as Box<dyn Transport>)
                })
            }))
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_mapped_loopback_peer_is_local() {
        for (peer, local) in [
            ("127.0.0.1", true),
            ("::1", true),
            ("::ffff:127.0.0.1", true),
            ("::ffff:192.0.2.1", false),
            ("192.0.2.1", false),
        ] {
            assert_eq!(super::local(peer.parse().unwrap()), local, "{peer}");
        }
    }
}
