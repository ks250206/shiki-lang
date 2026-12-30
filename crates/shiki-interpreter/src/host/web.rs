//! Transport adapters for std.web. The wire boundary only sees validated
//! HTTP values. Connection drivers never store a Shiki closure or a VM.
use super::{LIMIT, Result, Value, array, array_buffer, int, string, text};
use hyper::{
    HeaderMap, Request, Response, Uri,
    header::{HOST, HeaderName, HeaderValue},
};
use shiki_syntax::{Literal, Span, TUPLE};

pub(super) fn tuple(items: Vec<Value>) -> Result<Value> {
    Ok(Value::variant(TUPLE, items, Span::default()).map_err(|e| e.message)?)
}

pub(super) fn list(items: Vec<Value>) -> Result<Value> {
    Ok(Value::array(items, Span::default()).map_err(|e| e.message)?)
}

fn limited_payload(input: &Value, limit: usize) -> Result<Vec<u8>> {
    let buf = array_buffer(input);
    if buf.len() > limit {
        return Err(format!("HTTP body exceeds {limit} bytes").into());
    }
    let mut bytes = Vec::with_capacity(buf.len());
    match buf {
        crate::array::Buffer::Bytes(data) => bytes.extend_from_slice(data.bytes()),
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Int => {
            for &word in &p.data {
                bytes.push(u8::try_from(word).map_err(|_| "expected bytes in 0..255")?);
            }
        }
        _ => {
            for v in buf.iter() {
                bytes.push(u8::try_from(v.integer()).map_err(|_| "expected bytes in 0..255")?);
            }
        }
    }
    Ok(bytes)
}

fn validate_host_header(val: &str) -> Result<HeaderValue> {
    if val.is_empty() || val.len() > 1024 || val.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("invalid Host header".into());
    }
    Ok(HeaderValue::from_str(val)?)
}

fn headers(input: &Value) -> Result<HeaderMap> {
    headers_with_host(input, false)
}

fn headers_for_upgrade(input: &Value) -> Result<HeaderMap> {
    let map = headers_with_host(input, false)?;
    if map.contains_key("sec-websocket-accept") {
        return Err("reserved HTTP header".into());
    }
    Ok(map)
}

fn headers_with_host(input: &Value, allow_host: bool) -> Result<HeaderMap> {
    let pairs = array(input);
    if pairs.len() > 100 {
        return Err("too many HTTP headers".into());
    }
    let mut output = HeaderMap::with_capacity(pairs.len());
    let mut size = 0;
    for pair in pairs {
        let Value::Variant(_, fields, _) = pair else {
            unreachable!("checked pair")
        };
        let key = text(&fields[0]);
        let val = text(&fields[1]);
        size += key.len() + val.len() + 4;
        if size > LIMIT {
            return Err("HTTP headers exceed 64 KiB".into());
        }
        let name = HeaderName::from_bytes(key.as_bytes())?;
        if name.as_str() == "host" {
            if !allow_host {
                return Err("reserved HTTP header".into());
            }
            if output.contains_key(HOST) {
                return Err("duplicate Host header".into());
            }
            output.insert(HOST, validate_host_header(val)?);
            continue;
        }
        // The transport owns the destination, frame boundaries and upgrades.
        if matches!(
            name.as_str(),
            "content-length"
                | "transfer-encoding"
                | "connection"
                | "proxy-connection"
                | "upgrade"
                | "keep-alive"
                | "te"
                | "trailer"
                | "expect"
        ) {
            return Err("reserved HTTP header".into());
        }
        output.append(name, HeaderValue::from_bytes(val.as_bytes())?);
    }
    Ok(output)
}

fn validate_headers(map: &HeaderMap) -> Result<()> {
    if map.len() > 100
        || map
            .iter()
            .map(|(k, v)| k.as_str().len() + v.len() + 4)
            .sum::<usize>()
            > LIMIT
    {
        return Err("oversized HTTP headers".into());
    }
    for value in map.values() {
        std::str::from_utf8(value.as_bytes())?;
    }
    Ok(())
}

fn http_tuple<const N: usize>(items: [Value; N]) -> Result<Value> {
    Ok(Value::tagged_array(
        crate::value::Tag::from_static(TUPLE),
        items,
        Span::default(),
    )
    .map_err(|e| e.message)?)
}

/// Request headers were validated by dispatch before enqueueing. Clients
/// validate their response headers in response_value.
fn fields(map: &HeaderMap, body: &[u8]) -> Result<[Value; 2]> {
    debug_assert!(validate_headers(map).is_ok());
    // The transport bounded the body while streaming it, using the
    // invocation's receive_limit. The header budget remains independent.
    let headers = map
        .iter()
        .map(|(k, v)| {
            http_tuple([
                Value::Lit(Literal::String(k.as_str().into())),
                Value::Lit(Literal::String(std::str::from_utf8(v.as_bytes())?.into())),
            ])
        })
        .collect::<Result<Vec<_>>>()?;
    Ok([list(headers)?, Value::packed_bytes(body)])
}

fn supported_method(method: &str) -> bool {
    matches!(
        method,
        "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
    )
}

/// An outgoing request whose body may be up to `limit` bytes: the policy's
/// body_limit when it is set (ADR 0069), otherwise 64 KiB.
pub(super) fn limited_outgoing(
    authority: &str,
    args: &[Value],
    scheme: Option<&str>,
    limit: usize,
) -> Result<Request<Vec<u8>>> {
    limited_outgoing_with_host(authority, args, scheme, limit, false)
}

fn limited_outgoing_with_host(
    authority: &str,
    args: &[Value],
    scheme: Option<&str>,
    limit: usize,
    allow_host: bool,
) -> Result<Request<Vec<u8>>> {
    outgoing_with_host(authority, args, scheme, allow_host, || {
        limited_payload(&args[3], limit)
    })
}

fn outgoing<B>(
    authority: &str,
    args: &[Value],
    scheme: Option<&str>,
    body: impl FnOnce() -> Result<B>,
) -> Result<Request<B>> {
    outgoing_with_host(authority, args, scheme, false, body)
}

fn outgoing_with_host<B>(
    authority: &str,
    args: &[Value],
    scheme: Option<&str>,
    allow_host: bool,
    body: impl FnOnce() -> Result<B>,
) -> Result<Request<B>> {
    let path = text(&args[1]);
    if !path.starts_with('/') || path.contains('#') || path.len() > LIMIT {
        return Err("expected an origin-form HTTP target".into());
    }
    let method = text(&args[0]);
    if !supported_method(method) {
        return Err("unsupported HTTP method".into());
    }
    let target = match scheme {
        Some(s) => Uri::builder()
            .scheme(s)
            .authority(authority)
            .path_and_query(path)
            .build()?,
        None => Uri::builder().path_and_query(path).build()?,
    };
    let mut request = Request::builder()
        .method(method)
        .uri(target)
        .body(body()?)?;
    *request.headers_mut() = headers_with_host(&args[2], allow_host && scheme.is_none())?;
    if scheme.is_none() && !request.headers().contains_key(HOST) {
        request
            .headers_mut()
            .insert(HOST, HeaderValue::from_str(authority)?);
    }
    Ok(request)
}

pub(super) fn response_value(response: Response<Vec<u8>>) -> Result<Value> {
    let status = response.status().as_u16();
    if !(200..=599).contains(&status)
        || (matches!(status, 204 | 205 | 304) && !response.body().is_empty())
    {
        return Err("invalid HTTP response status or body".into());
    }
    validate_headers(response.headers())?;
    let [headers, body] = fields(response.headers(), response.body())?;
    http_tuple([int(status.into()), headers, body])
}

// Clients and listeners need a reactor which outlives a single await. Only
// host I/O is scheduled here. Guest code continues to run in scoped tasks.
use super::{
    Control, Policy,
    http_stream::{
        self, Activity, Body, Fallible, Guard, HttpStream, Input, Limits, Output, Queue,
        ServerLimits, Streams, Written, killable,
    },
    io,
    sync::handle,
};
use http_body_util::{BodyExt, Limited};
use hyper::{
    body::{Bytes, Incoming},
    client::conn::{http1, http2},
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    net::SocketAddr,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{net::TcpStream, sync::Mutex, task::AbortHandle};

type Reply = Response<Body>;

enum Sender {
    One(Mutex<http1::SendRequest<Body>>),
    Two(http2::SendRequest<Body>),
}

type Answer = http_stream::Boxed<'static, hyper::Result<Response<Incoming>>>;

struct Client {
    sender: Sender,
    driver: AbortHandle,
    closed: AtomicBool,
    authority: String,
    allow_host: bool,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

impl Client {
    async fn handshake<T>(stream: T, authority: String, h2: bool, allow_host: bool) -> Result<Self>
    where
        T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let io = TokioIo::new(stream);
        let (sender, driver) = if h2 {
            let (sender, conn) = http2::Builder::new(Streams)
                .max_header_list_size(LIMIT as u32)
                .handshake(io)
                .await?;
            (Sender::Two(sender), tokio::spawn(conn).abort_handle())
        } else {
            let (sender, conn) = http1::Builder::new()
                .max_buf_size(LIMIT)
                .handshake(io)
                .await?;
            (
                Sender::One(Mutex::new(sender)),
                tokio::spawn(killable(conn)).abort_handle(),
            )
        };
        Ok(Self {
            sender,
            driver,
            closed: AtomicBool::new(false),
            authority,
            allow_host,
        })
    }

    /// The scheme of a request target: only HTTP/2 names it.
    fn scheme(&self) -> Result<Option<&'static str>> {
        if self.closed.load(Ordering::Acquire) {
            return Err("HTTP client closed".into());
        }
        Ok(matches!(self.sender, Sender::Two(_)).then_some("https"))
    }

    /// Hands a request to the connection. Its response follows later.
    async fn start(&self, req: Request<Body>) -> Result<Answer> {
        Ok(match &self.sender {
            Sender::One(lock) => {
                let mut sender = lock.lock().await;
                sender.ready().await?;
                Box::pin(sender.send_request(req))
            }
            Sender::Two(sender) => {
                let mut stream = sender.clone();
                stream.ready().await?;
                Box::pin(stream.send_request(req))
            }
        })
    }

    async fn send(&self, args: &[Value], limit: usize, send_limit: usize) -> Result<Value> {
        let scheme = self.scheme()?;
        let req = limited_outgoing_with_host(
            &self.authority,
            args,
            scheme,
            send_limit,
            self.allow_host && scheme.is_none(),
        )?
        .map(|v| Body::from(Bytes::from(v)));
        let response = self.start(req).await?.await?;
        let (parts, body) = response.into_parts();
        let body = Limited::new(body, limit)
            .collect()
            .await
            .map_err(|_| "invalid or oversized HTTP response")?
            .to_bytes();
        response_value(Response::from_parts(parts, body.to_vec()))
    }
}

fn runtime() -> Result<&'static tokio::runtime::Runtime> {
    static RUNTIME: OnceLock<std::io::Result<tokio::runtime::Runtime>> = OnceLock::new();
    Ok(RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
        })
        .as_ref()
        .map_err(|e| e.to_string())?)
}

impl Policy {
    async fn web_connect(&self, op: &str, args: &[Value]) -> Result<Client> {
        if op.starts_with("Http.")
            && let Some(target) = self.https_hosts.target(op, text(&args[0]))
        {
            let target = target?;
            let stream = self
                .tls_connect_host(op, &target, &[b"h2", b"http/1.1"])
                .await?;
            let h2 = stream.get_ref().1.alpn_protocol() == Some(b"h2");
            // The Host header stays with the transport, as for other HTTPS.
            Client::handshake(stream, target.authority(), h2, false).await
        } else if op.starts_with("Http.") {
            let addr = text(&args[0]).parse::<SocketAddr>()?;
            if !self.network.contains(&addr) {
                return Err(format!("permission denied: {op}").into());
            }
            Client::handshake(
                TcpStream::connect(addr).await?,
                addr.to_string(),
                false,
                true,
            )
            .await
        } else {
            let name = text(&args[0]);
            let addr = text(&args[1]).parse::<SocketAddr>()?;
            let stream = self.tls_connect_protocols(name, addr, true).await?;
            let h2 = stream.get_ref().1.alpn_protocol() == Some(b"h2");
            if op == "Http2.connect" && !h2 {
                return Err("HTTP/2 not negotiated".into());
            }
            let authority = if addr.port() == 443 {
                name.to_owned()
            } else {
                format!("{name}:{}", addr.port())
            };
            Client::handshake(stream, authority, h2, false).await
        }
    }

    pub(super) fn web_call(&self, ctrl: &Control, op: &str, args: &[Value]) -> Result<Value> {
        // A reply is a synchronous oneshot send. Under load the next
        // request is usually queued too. Only enter the reactor to wait.
        if matches!(
            op,
            "Http.respond"
                | "Http.accept"
                | "Http.remote_addr"
                | "Http.configure_server"
                | "Http.stream_respond"
                | "Http.stream_end"
                | "Http.stream_abort"
        ) {
            if ctrl.cancelled() {
                return Err("timeout or cancellation".into());
            }
            if op == "Http.remote_addr" {
                return Ok(string(handle::<Exchange>(&args[0]).peer.to_string()));
            }
            if op == "Http.configure_server" {
                let server = handle::<Server>(&args[0]);
                server.limits.configure(
                    &server.queue,
                    args[1].integer(),
                    args[2].integer(),
                    args[3].integer(),
                    args[4].integer(),
                    self.http_server_caps(),
                )?;
                if server.stop.get().is_some() {
                    return Err("HTTP server closed".into());
                }
                return Ok(io::unit());
            }
            if op == "Http.stream_abort" {
                stream(&args[0])?.abort();
                return Ok(io::unit());
            }
            if op == "Http.stream_end" {
                let ended = handle::<Exchange>(&args[0]).end();
                // The failure of a handler says more than its open response.
                return match ended {
                    Err(error) if args[1].integer() != 0 => Err(error.into()),
                    _ => Ok(io::unit()),
                };
            }
            if op == "Http.stream_respond" {
                let limits = self.stream_limits(&args[3], &args[4])?;
                return handle::<Exchange>(&args[0]).stream(&args[1..], limits);
            }
            if op == "Http.respond" {
                handle::<Exchange>(&args[0]).respond(&args[1..])?;
                return Ok(Value::Lit(Literal::Unit));
            }
            let server = handle::<Server>(&args[0]);
            server.accepts(None)?;
            if server.stop.get().is_none()
                && let Some(pending) = server.queue.pop()
                && let Some(request) = server.accept_pending(pending, None)?
            {
                return Ok(request);
            }
        }
        let runtime = runtime()?;
        if op == "Http.drain" {
            // Bounded by its own duration, like Task.sleep: only
            // cancellation ends it early, not the policy's I/O deadline.
            let ms = u64::try_from(args[1].integer()).map_err(|_| "negative duration")?;
            if ms > 10000 {
                return Err("duration exceeds 10 seconds".into());
            }
            let server = handle::<Server>(&args[0]);
            return runtime.block_on(async {
                tokio::select! {
                    biased;
                    _=ctrl.cancellation()=>Err("timeout or cancellation".into()),
                    result=server.drain(Duration::from_millis(ms))=>result,
                }
            });
        }
        if op == "Http.stream_finish" {
            // The rest of the body has the idle timeout of the stream, and
            // the response after it the policy's.
            return runtime.block_on(async {
                tokio::select! {
                    biased;
                    _=ctrl.cancellation()=>Err("timeout or cancellation".into()),
                    result=self.web_op(op,args)=>result,
                }
            });
        }
        runtime.block_on(async {
            tokio::select! {
                biased;
                _=ctrl.interrupt()=>Err("timeout or cancellation".into()),
                result=self.web_op(op,args)=>result,
            }
        })
    }

    /// Largest request body this policy sends: body_limit, or 64 KiB.
    pub(super) fn send_limit(&self) -> usize {
        self.body_limit.as_ref().map_or(LIMIT, |b| b.0)
    }

    async fn web_op(&self, op: &str, args: &[Value]) -> Result<Value> {
        let unit = Value::Lit(shiki_syntax::Literal::Unit);
        match op {
            "Http.request" | "Https.request" => {
                let client = self.web_connect(op, args).await?;
                let offset = if op == "Http.request" { 1 } else { 2 };
                client
                    .send(&args[offset..], self.receive_limit.0, self.send_limit())
                    .await
            }
            "Http.connect" | "Https.connect" | "Http2.connect" => Ok(Value::Handle(
                "HttpClient",
                Arc::new(self.web_connect(op, args).await?),
            )),
            "Http.send" => {
                handle::<Client>(&args[0])
                    .send(&args[1..], self.receive_limit.0, self.send_limit())
                    .await
            }
            "Http.protocol" => Ok(string(
                match handle::<Client>(&args[0]).sender {
                    Sender::One(_) => "HTTP/1.1",
                    Sender::Two(_) => "HTTP/2",
                }
                .into(),
            )),
            "Http.disconnect" => {
                let client = handle::<Client>(&args[0]);
                client.closed.store(true, Ordering::Release);
                client.driver.abort();
                Ok(unit)
            }
            "Http.listen"
            | "Https.listen"
            | "Http.listen_with"
            | "Https.listen_with"
            | "Http.stream_listen"
            | "Https.stream_listen" => {
                let address = text(&args[0]).parse::<SocketAddr>()?;
                let peers = self
                    .http_peers(address)
                    .ok_or_else(|| format!("permission denied: {op}"))?;
                let tls = if op.starts_with("Https.") {
                    Some(self.tls_acceptor(address, true)?)
                } else {
                    None
                };
                // body_limit bounds both directions; without it requests keep
                // receive_limit and replies the fixed 64 KiB, as before.
                let (limit, reply_limit) = match &self.body_limit {
                    Some(b) => (b.0, b.0),
                    None => (self.receive_limit.0, LIMIT),
                };
                let caps = self.http_server_caps();
                let (server_limits, queue_cap) =
                    if matches!(op, "Http.listen_with" | "Https.listen_with") {
                        ServerLimits::from_options(
                            args[1].integer(),
                            args[2].integer(),
                            args[3].integer(),
                            args[4].integer(),
                            caps,
                        )?
                    } else {
                        let cap = caps.max_connections.max(caps.max_handlers).clamp(32, 2048);
                        (ServerLimits::new(caps), cap)
                    };
                let stream = if matches!(op, "Http.stream_listen" | "Https.stream_listen") {
                    Some(self.stream_limits(&args[1], &args[2])?)
                } else {
                    None
                };
                let limits = Accept {
                    limit,
                    stream,
                    deadline: self.timeout(),
                };
                let mut server = Server::listen(
                    address,
                    peers,
                    tls,
                    limits,
                    server_limits,
                    queue_cap,
                    caps.max_handlers,
                )
                .await?;
                server.reply_limit = reply_limit;
                Ok(Value::Handle("HttpServer", Arc::new(server)))
            }
            "Http.upgrade_websocket" => {
                let exchange = handle::<Exchange>(&args[0]);
                let extra = headers_for_upgrade(&args[1])?;
                let slot = self.acquire_websocket_slot()?;
                let on_upgrade = exchange.begin_upgrade(extra)?;
                let upgraded = on_upgrade
                    .await
                    .map_err(|e| format!("WebSocket upgrade failed: {e}"))?;
                Ok(self
                    .websocket_from_upgraded(upgraded, slot, runtime()?)
                    .await)
            }
            "Http.accept" => handle::<Server>(&args[0]).accept(None).await,
            "Http.stream_accept" => {
                let server = handle::<Server>(&args[0]);
                let limits = match server.stream {
                    Some(limits) => limits,
                    None => self.stream_limits(&int(0), &int(0))?,
                };
                server.accept(Some(limits)).await
            }
            "Http.stream_send" => {
                let client = handle::<Client>(&args[0]);
                let limits = self.stream_limits(&args[5], &args[6])?;
                let scheme = client.scheme()?;
                let request =
                    limited_outgoing(&client.authority, &args[1..], scheme, self.send_limit())?
                        .map(|v| Body::from(Bytes::from(v)));
                let (parts, body) = client.start(request).await?.await?.into_parts();
                let input = Input::new(body, limits, None);
                stream_response(&parts, HttpStream::reader(input, Some(Box::new(client))))
            }
            "Http.stream_start" => {
                let client = handle::<Client>(&args[0]);
                let (limits, length) = Limits::upload(
                    args[4].integer(),
                    args[5].integer(),
                    self.stream_limit.0,
                    self.idle_timeout_ms.0,
                )?;
                let (output, body) = http_stream::upload(limits, length);
                let scheme = client.scheme()?;
                let request = outgoing(&client.authority, &args[1..], scheme, || {
                    http_stream::streams_body(text(&args[1]))?;
                    Ok(body)
                })?;
                let reply = client.start(request).await?;
                let reply = Box::pin(async move { reply.await.map_err(|e| e.to_string()) });
                Ok(stream_value(HttpStream::upload(
                    output,
                    reply,
                    Box::new(client),
                )))
            }
            "Http.stream_finish" => {
                let (parts, body) = stream(&args[0])?.finish(self.timeout()).await?;
                stream_response(&parts, body)
            }
            "Http.close" => {
                handle::<Server>(&args[0]).close().await;
                Ok(unit)
            }
            "Http.shutdown" => {
                handle::<Server>(&args[0]).shutdown().await;
                Ok(unit)
            }
            _ => unreachable!("checked HTTP operation"),
        }
    }
}

use tokio::{
    net::TcpListener,
    sync::{oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_rustls::TlsAcceptor;

/// RFC 6455 upgrade metadata attached to an incoming request exchange.
struct UpgradeInfo {
    version: hyper::Version,
    method: hyper::Method,
    headers: HeaderMap,
    has_body: bool,
    on_upgrade: Option<hyper::upgrade::OnUpgrade>,
}

/// One request's reply channel and the server's body limit. The request
/// counts as outstanding until it is answered or its exchange is dropped.
struct Exchange {
    state: std::sync::Mutex<Answering>,
    limit: usize,
    /// The request was a HEAD, whose answer has no body.
    head: bool,
    inflight: Arc<AtomicUsize>,
    peer: SocketAddr,
    upgrade: std::sync::Mutex<Option<UpgradeInfo>>,
}

enum Answering {
    Waiting(oneshot::Sender<Reply>, Busy),
    Streaming(Written),
    Done,
}

/// A value of the type every byte stream has. `Io` works on it.
fn stream_value(stream: impl Into<Arc<HttpStream>>) -> Value {
    Value::Handle("TcpStream", stream.into())
}

/// The HTTP body behind a `TcpStream` value, if it is one.
fn http_body(value: Option<&Value>) -> Option<Arc<HttpStream>> {
    match value {
        Some(Value::Handle("TcpStream", stream)) => stream.clone().downcast().ok(),
        _ => None,
    }
}

fn stream(value: &Value) -> Result<Arc<HttpStream>> {
    Ok(http_body(Some(value)).ok_or("expected an HTTP stream")?)
}

fn stream_response(parts: &hyper::http::response::Parts, body: HttpStream) -> Result<Value> {
    let status = parts.status.as_u16();
    if !(200..=599).contains(&status) {
        return Err("invalid HTTP response status or body".into());
    }
    validate_headers(&parts.headers)?;
    let [headers, _] = fields(&parts.headers, &[])?;
    http_tuple([int(status.into()), headers, stream_value(body)])
}

/// The operation behind a transport function of std.web. Its body in the
/// module is what a target without this host runs.
pub(crate) fn operation(name: &str) -> Option<String> {
    if let Some(name) = name.strip_prefix("std::web::native_stream_") {
        return Some(match name {
            "listen_tls" => "Https.stream_listen".into(),
            _ => format!("Http.stream_{name}"),
        });
    }
    Some(
        match name {
            "std::web::native_remote_addr" => "Http.remote_addr",
            "std::web::native_server_configure" => "Http.configure_server",
            "std::web::native_listen_with" => "Http.listen_with",
            "std::web::native_listen_tls_with" => "Https.listen_with",
            "std::web::native_upgrade_websocket" => "Http.upgrade_websocket",
            _ => return None,
        }
        .into(),
    )
}

/// `Io` on an HTTP body.
pub(super) fn is_body_io(op: &str, args: &[Value]) -> bool {
    (op.starts_with("Io.") || op.starts_with("Tcp.")) && http_body(args.first()).is_some()
}

impl Policy {
    fn stream_limits(&self, limit: &Value, idle: &Value) -> Fallible<Limits> {
        Limits::new(
            limit.integer(),
            idle.integer(),
            self.stream_limit.0,
            self.idle_timeout_ms.0,
        )
    }

    /// Each step is bounded by the idle timeout of its stream, not by the
    /// policy's `timeout_ms`.
    pub(super) fn body_io(&self, ctrl: &Control, op: &str, args: &[Value]) -> Result<Value> {
        let stream = stream(&args[0])?;
        runtime()?.block_on(async {
            tokio::select! {
                biased;
                _=ctrl.cancellation()=>Err("timeout or cancellation".into()),
                result=self.body_op(&stream,op,args)=>result,
            }
        })
    }

    async fn body_op(&self, stream: &HttpStream, op: &str, args: &[Value]) -> Result<Value> {
        let limit = self.receive_limit.0;
        match op {
            "Io.read" => {
                let data = stream.read(io::read_cap(&args[1], limit)?).await?;
                let data = data.map(|d| crate::standard::array(d.to_vec()));
                io::option(data.transpose()?)
            }
            "Io.read_line" | "Io.read_until" => {
                let (delimiter, cap) = if op == "Io.read_line" {
                    (b'\n', limit + 2)
                } else {
                    (io::delimiter(&args[1])?, io::read_size(&args[2], limit)?)
                };
                let scan = match stream.scan(delimiter, cap).await? {
                    http_stream::Scan::Found(data) => io::Scan::Found(data),
                    http_stream::Scan::End(data) => io::Scan::End(data),
                    http_stream::Scan::Full => io::Scan::Full,
                };
                match super::network::finish_scan(op, limit, cap, Ok(scan)) {
                    Ok(value) => io::option(value),
                    Err(error) => {
                        stream.abort();
                        Err(error)
                    }
                }
            }
            "Io.write" | "Tcp.write" | "Tcp.send" | "Tcp.send_text" | "Tcp.send_binary" => {
                stream
                    .write(super::network::prepare_send_bytes(&args[1])?)
                    .await?;
                Ok(io::unit())
            }
            "Io.flush" => {
                stream.flush().await?;
                Ok(io::unit())
            }
            "Io.close" | "Tcp.close" => {
                stream.close().await?;
                Ok(io::unit())
            }
            _ => Err("use Io on an HTTP stream".into()),
        }
    }
}

/// One accepted, unanswered request of a server (ADR 0081).
struct Busy(Arc<AtomicUsize>);

impl Busy {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Exchange {
    fn respond(&self, args: &[Value]) -> Result<()> {
        let status = args[0].integer();
        if !(200..=599).contains(&status) {
            return Err("expected a final HTTP status in 200..599".into());
        }
        let bytes = limited_payload(&args[2], self.limit)?;
        if matches!(status, 204 | 205 | 304) && !bytes.is_empty() {
            return Err("status requires an empty body".into());
        }
        let mut response = Response::builder()
            .status(status as u16)
            .body(Body::from(Bytes::from(bytes)))?;
        *response.headers_mut() = headers(&args[1])?;
        let (reply, _busy) = self.take()?;
        reply
            .send(response)
            .map_err(|_| "HTTP exchange closed".into())
    }

    fn take(&self) -> Result<(oneshot::Sender<Reply>, Busy)> {
        let mut state = self.state.lock().unwrap();
        match std::mem::replace(&mut *state, Answering::Done) {
            Answering::Waiting(reply, busy) => Ok((reply, busy)),
            other => {
                *state = other;
                Err("HTTP exchange already answered".into())
            }
        }
    }

    /// Sends the status and headers now. The returned writer sends the body.
    fn stream(&self, args: &[Value], limits: Limits) -> Result<Value> {
        let status = args[0].integer();
        if !(200..=599).contains(&status) {
            return Err("expected a final HTTP status in 200..599".into());
        }
        if matches!(status, 204 | 205 | 304) {
            return Err("status requires an empty body".into());
        }
        let headers = headers(&args[1])?;
        let (reply, busy) = self.take()?;
        let open: Option<Guard> = Some(Box::new(busy));
        let (output, body): (Output, Body) = if self.head {
            (http_stream::discard(limits, open), Body::default())
        } else {
            let sent: Guard = Box::new(Busy::new(&self.inflight));
            http_stream::channel(limits, Some(sent), open)
        };
        let mut response = Response::builder().status(status as u16).body(body)?;
        *response.headers_mut() = headers;
        reply.send(response).map_err(|_| "HTTP exchange closed")?;
        let stream = HttpStream::writer(output);
        *self.state.lock().unwrap() = Answering::Streaming(stream.written());
        Ok(stream_value(stream))
    }

    /// Validate RFC 6455 headers, commit the 101 Switching Protocols response,
    /// and return the Hyper upgrade future. On validation failure, the
    /// exchange stays unanswered so the handler can still send an HTTP error.
    fn begin_upgrade(&self, mut extra: HeaderMap) -> Result<hyper::upgrade::OnUpgrade> {
        let mut guard = self.upgrade.lock().unwrap();
        let info = guard.as_ref().ok_or("HTTP exchange already answered")?;
        let key = http_stream::validate_ws_upgrade(
            info.version,
            &info.method,
            &info.headers,
            info.has_body,
        )?;
        if info.on_upgrade.is_none() {
            return Err("WebSocket upgrade is not available on this connection".into());
        }
        let accept = tokio_tungstenite::tungstenite::handshake::derive_accept_key(key.as_bytes());
        let (reply, _busy) = self.take()?;
        let on_upgrade = guard
            .take()
            .and_then(|u| u.on_upgrade)
            .ok_or("HTTP exchange already answered")?;
        drop(guard);
        let mut response = Response::builder()
            .status(hyper::StatusCode::SWITCHING_PROTOCOLS)
            .body(Body::default())?;
        extra.insert(
            hyper::header::UPGRADE,
            HeaderValue::from_static("websocket"),
        );
        extra.insert(
            hyper::header::CONNECTION,
            HeaderValue::from_static("Upgrade"),
        );
        extra.insert(
            HeaderName::from_static("sec-websocket-accept"),
            HeaderValue::from_str(&accept)?,
        );
        *response.headers_mut() = extra;
        reply.send(response).map_err(|_| "HTTP exchange closed")?;
        Ok(on_upgrade)
    }

    /// The end of a handler: a streamed answer that is still open is reset,
    /// and a request without an answer gets a 500.
    fn end(&self) -> Fallible<()> {
        let state = std::mem::replace(&mut *self.state.lock().unwrap(), Answering::Done);
        match state {
            Answering::Waiting(reply, _busy) => {
                let _ = reply.send(error(500));
                Ok(())
            }
            Answering::Streaming(stream) => stream.end(),
            Answering::Done => Ok(()),
        }
    }
}

struct Pending {
    version: hyper::Version,
    method: hyper::Method,
    target: hyper::http::uri::PathAndQuery,
    headers: HeaderMap,
    body: Content,
    has_body: bool,
    peer: SocketAddr,
    on_upgrade: Option<hyper::upgrade::OnUpgrade>,
    accepted: oneshot::Sender<()>,
    reply: oneshot::Sender<Reply>,
}

/// A request body: received by the server, or still arriving.
enum Content {
    Whole(Bytes),
    Stream(Input),
}

/// How a server receives its requests.
#[derive(Clone, Copy)]
struct Accept {
    limit: usize,
    /// The bodies are handed out while they arrive.
    stream: Option<Limits>,
    deadline: Duration,
}

pub(crate) fn server_stop(server: &Value) -> Arc<OnceLock<Instant>> {
    handle::<Server>(server).stop.clone()
}

pub(crate) fn server_max_handlers(server: &Value) -> usize {
    handle::<Server>(server)
        .policy_max_handlers
        .max(crate::check::MAX_TASKS)
}

struct Server {
    stop: Arc<OnceLock<Instant>>,
    queue: Arc<Queue<Pending>>,
    limits: Arc<ServerLimits>,
    policy_max_handlers: usize,
    shutdown: watch::Sender<bool>,
    // A hard close bounds how long the driver waits for open connections.
    hard: Arc<tokio::sync::Notify>,
    // True until the driver has closed the listening socket.
    listening: watch::Receiver<bool>,
    // Requests between their head arriving and their reply leaving: being
    // read, queued, or waiting for a handler (ADR 0081).
    inflight: Arc<AtomicUsize>,
    // Requests handed out by Http.accept and not answered yet. A handler
    // can outlive its connection, so this is counted separately.
    outstanding: Arc<AtomicUsize>,
    driver: Mutex<Option<JoinHandle<()>>>,
    reply_limit: usize,
    stream: Option<Limits>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.queue.discard();
    }
}

impl Server {
    async fn listen(
        addr: SocketAddr,
        peers: super::network::Peers,
        tls: Option<TlsAcceptor>,
        limits: Accept,
        server_limits: Arc<ServerLimits>,
        queue_cap: usize,
        policy_max_handlers: usize,
    ) -> Result<Self> {
        let socket = TcpListener::bind(addr).await?;
        let queue = Arc::new(Queue::<Pending>::with_capacity(queue_cap));
        let arrivals = queue.clone();
        let driver_limits = server_limits.clone();
        let (shutdown, mut stop) = watch::channel(false);
        let (open, listening) = watch::channel(true);
        let inflight = Arc::new(AtomicUsize::new(0));
        let requests = inflight.clone();
        let hard = Arc::new(tokio::sync::Notify::new());
        let closing = hard.clone();
        let driver = tokio::spawn(async move {
            let mut clients = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _=stop.changed()=>break,
                    Some(_)=clients.join_next()=>{},
                    _=driver_limits.changed.notified()=>{},
                    incoming=socket.accept(), if clients.len()<driver_limits.max_connections()=>{
                        let Ok((stream,peer))=incoming else {break};
                        if !peers.allows(peer.ip()) {continue;}
                        let peer = super::network::canonical(peer);
                        let (queue,done,tls)=(arrivals.clone(),stop.clone(),tls.clone());
                        let link=Link{queue,limits:driver_limits.clone(),inflight:requests.clone()};
                        clients.spawn(async move {
                            if let Some(tls)=tls {
                                let Ok(Ok(stream))=timeout(limits.deadline,tls.accept(stream)).await else {return};
                                let h2=stream.get_ref().1.alpn_protocol()==Some(b"h2");
                                serve(stream,peer,h2,link,done,limits).await;
                            }else{
                                serve(stream,peer,false,link,done,limits).await;
                            }
                        });
                    }
                }
            }
            drop(socket);
            // The address can be bound again from here on (ADR 0081).
            open.send_replace(false);
            // Stop accepting first; let already submitted replies flush.
            // After Http.shutdown, connections finish their exchanges (ADR
            // 0081); a hard close leaves them at most 2 s, as before.
            {
                let drain = async { while clients.join_next().await.is_some() {} };
                tokio::pin!(drain);
                tokio::select! {
                    _ = &mut drain => {}
                    _ = closing.notified() => {
                        let _ = timeout(Duration::from_secs(2), drain).await;
                    }
                }
            }
            arrivals.end();
        });
        Ok(Self {
            stop: Arc::default(),
            queue,
            limits: server_limits,
            policy_max_handlers,
            shutdown,
            hard,
            listening,
            inflight,
            outstanding: Arc::default(),
            driver: Mutex::new(Some(driver)),
            reply_limit: LIMIT,
            stream: limits.stream,
        })
    }

    /// No request is being received, queued or handled any more.
    fn idle(&self) -> bool {
        self.inflight.load(Ordering::SeqCst) == 0 && self.outstanding.load(Ordering::SeqCst) == 0
    }

    /// The next request, with a streamed body when `stream` has its limits.
    async fn accept(&self, stream: Option<Limits>) -> Result<Value> {
        self.accepts(stream)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        let mut stopping = self.shutdown.subscribe();
        loop {
            let mut until = deadline;
            // Listen before looking: with several accepting tasks, requests
            // that arrive in between would leave one permit for all of them.
            // No lock is held while waiting, so every task has its own second.
            let mut arrival = std::pin::pin!(self.queue.ready.notified());
            arrival.as_mut().enable();
            // A hard close stops at once. A graceful shutdown keeps handing
            // out requests while any is still on its way; idle keep-alive
            // connections do not hold it up.
            if self.stop.get().is_some() {
                return Err("HTTP server closed".into());
            }
            while let Some(pending) = self.queue.pop() {
                if let Some(request) = self.accept_pending(pending, stream)? {
                    return Ok(request);
                }
            }
            let ending = *stopping.borrow_and_update();
            if self.queue.ended() || ending && self.inflight.load(Ordering::SeqCst) == 0 {
                return Err("HTTP server closed".into());
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Ok(Value::none());
            }
            if ending {
                until = until.min(now + Duration::from_millis(3));
            }
            tokio::select! {
                _ = tokio::time::timeout_at(until, arrival) => {}
                // Re-check in shutdown mode instead of waiting out the second.
                _ = stopping.changed(), if !ending => {}
            }
        }
    }

    /// `Http.accept` cannot hold a body that is still arriving.
    fn accepts(&self, stream: Option<Limits>) -> Result<()> {
        if self.stream.is_some() && stream.is_none() {
            return Err("HTTP server streams its requests; use web.accept_stream".into());
        }
        Ok(())
    }

    fn accept_pending(&self, pending: Pending, stream: Option<Limits>) -> Result<Option<Value>> {
        let busy = Busy::new(&self.outstanding);
        if pending.reply.is_closed() {
            return Ok(None);
        }
        // Signal that a handler accepted this exchange so the accept->respond
        // response timeout starts now rather than while queued (ADR 0392).
        let _ = pending.accepted.send(());
        let whole = match &pending.body {
            Content::Whole(data) if stream.is_none() => &data[..],
            _ => &[],
        };
        let [headers, mut body] = fields(&pending.headers, whole)?;
        if let Some(limits) = stream {
            let input = match pending.body {
                Content::Whole(data) => Input::whole(data, limits),
                Content::Stream(input) => input,
            };
            body = stream_value(HttpStream::reader(input, None));
        }
        let head = pending.method == hyper::Method::HEAD;
        let method_text = pending.method.as_str().to_owned();
        let exchange = Value::Handle(
            "HttpExchange",
            Arc::new(Exchange {
                state: std::sync::Mutex::new(Answering::Waiting(pending.reply, busy)),
                limit: self.reply_limit,
                head,
                inflight: self.inflight.clone(),
                peer: pending.peer,
                upgrade: std::sync::Mutex::new(Some(UpgradeInfo {
                    version: pending.version,
                    method: pending.method,
                    headers: pending.headers,
                    has_body: pending.has_body,
                    on_upgrade: pending.on_upgrade,
                })),
            }),
        );
        let request = http_tuple([
            exchange,
            Value::Lit(Literal::String(method_text.into())),
            Value::Lit(Literal::String(pending.target.as_str().into())),
            headers,
            body,
        ])?;
        Ok(Some(
            Value::wrap("Some", request, Span::default()).map_err(|e| e.message)?,
        ))
    }

    /// Stop accepting connections and let open exchanges finish, without
    /// cancelling running handlers (ADR 0081). Returns once the listening
    /// socket is closed, so the address can be bound again.
    async fn shutdown(&self) {
        self.shutdown.send_replace(true);
        let mut listening = self.listening.clone();
        // An ended driver has dropped the socket as well.
        let _ = listening.wait_for(|open| !*open).await;
    }

    /// Wait up to `wait` for a shut down server to have no request in
    /// progress: none being received, queued or waiting for its handler.
    async fn drain(&self, wait: Duration) -> Result<Value> {
        if !*self.shutdown.borrow() {
            return Err("HTTP server is still accepting; call Http.shutdown first".into());
        }
        let end = tokio::time::Instant::now() + wait;
        loop {
            if !*self.listening.borrow() && self.idle() {
                return Ok(Value::Lit(shiki_syntax::Literal::Bool(true)));
            }
            if tokio::time::Instant::now() >= end {
                return Ok(Value::Lit(shiki_syntax::Literal::Bool(false)));
            }
            tokio::time::sleep_until(
                end.min(tokio::time::Instant::now() + Duration::from_millis(3)),
            )
            .await;
        }
    }

    async fn close(&self) {
        self.stop.get_or_init(Instant::now);
        self.hard.notify_one();
        self.shutdown.send_replace(true);
        if let Some(driver) = self.driver.lock().await.take() {
            let _ = driver.await;
        }
    }
}

fn error(code: u16) -> Reply {
    Response::builder()
        .status(code)
        .body(Body::default())
        .unwrap()
}

/// What a connection shares with its server.
#[derive(Clone)]
struct Link {
    queue: Arc<Queue<Pending>>,
    limits: Arc<ServerLimits>,
    inflight: Arc<AtomicUsize>,
}

fn header_indicates_body(headers: &HeaderMap) -> bool {
    if headers.contains_key("transfer-encoding") {
        return true;
    }
    headers
        .get_all("content-length")
        .iter()
        .any(|v| v.to_str().ok().map(str::trim) != Some("0"))
}

async fn dispatch(
    mut request: Request<Incoming>,
    peer: SocketAddr,
    link: Link,
    limits: Accept,
) -> Reply {
    // Counted until the reply leaves, also when this future is dropped.
    let _inflight = Busy::new(&link.inflight);
    let Some(_permit) = link.limits.try_acquire_inflight() else {
        return error(503);
    };
    let is_ws_upgrade = request.headers().contains_key("upgrade")
        && http_stream::has_header_token(request.headers(), "upgrade", "websocket");
    let on_upgrade = if request.version() == hyper::Version::HTTP_11 && is_ws_upgrade {
        Some(hyper::upgrade::on(&mut request))
    } else {
        None
    };
    let (parts, body) = request.into_parts();
    if !supported_method(parts.method.as_str())
        || (parts.headers.contains_key("upgrade") && !is_ws_upgrade)
    {
        return error(405);
    }
    if parts.version != hyper::Version::HTTP_2 && parts.uri.authority().is_some() {
        return error(400);
    }
    let Some(target) = parts.uri.into_parts().path_and_query else {
        return error(400);
    };
    if !target.as_str().starts_with('/')
        || target.as_str().len() > LIMIT
        || validate_headers(&parts.headers).is_err()
    {
        return error(400);
    }
    let activity = Activity::new();
    let (body, has_body) = if let Some(stream) = limits.stream {
        let has_body = header_indicates_body(&parts.headers);
        (
            Content::Stream(Input::new(body, stream, Some(activity.clone()))),
            has_body,
        )
    } else {
        let Ok(collected) =
            timeout(limits.deadline, Limited::new(body, limits.limit).collect()).await
        else {
            return error(504);
        };
        let Ok(bytes) = collected else {
            return error(413);
        };
        let raw = bytes.to_bytes();
        let has_body = !raw.is_empty();
        (Content::Whole(raw), has_body)
    };
    let (reply, mut wait) = oneshot::channel();
    let (accepted_tx, accepted_rx) = oneshot::channel();
    let event = Pending {
        version: parts.version,
        method: parts.method,
        target,
        headers: parts.headers,
        body,
        has_body,
        peer,
        on_upgrade,
        accepted: accepted_tx,
        reply,
    };
    if !link.queue.push(event) {
        return error(503);
    }
    // Wait until a handler dequeues the request; do not charge queue dwell
    // time against the accept->respond response timeout (ADR 0392).
    let accepted = tokio::select! {
        biased;
        reply = &mut wait => return reply.unwrap_or_else(|_| error(500)),
        res = accepted_rx => res.is_ok(),
    };
    if !accepted {
        return error(503);
    }
    let response_timeout = link.limits.response_timeout();
    if limits.stream.is_some() {
        activity.reset();
    }
    // A handler that is still reading its request is not late.
    tokio::select! {
        biased;
        reply = wait => reply.unwrap_or_else(|_| error(500)),
        () = activity.quiet(response_timeout), if limits.stream.is_some() => error(504),
        () = tokio::time::sleep(response_timeout), if limits.stream.is_none() => error(504),
    }
}

async fn serve<T>(
    io: T,
    peer: SocketAddr,
    h2: bool,
    link: Link,
    mut stop: watch::Receiver<bool>,
    limits: Accept,
) where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use hyper::server::conn::{http1, http2};
    let h2_streams = link.limits.max_h2_streams() as u32;
    let service = hyper::service::service_fn(move |req| {
        let event = dispatch(req, peer, link.clone(), limits);
        async move { Ok::<_, std::convert::Infallible>(event.await) }
    });
    let io = TokioIo::new(io);
    if h2 {
        let conn = http2::Builder::new(Streams)
            .max_concurrent_streams(h2_streams)
            .max_header_list_size(LIMIT as u32)
            .serve_connection(io, service);
        tokio::pin!(conn);
        tokio::select! {
            _=&mut conn=>{},
            _=stop.changed()=>{conn.as_mut().graceful_shutdown();let _=conn.await;}
        }
    } else {
        let conn = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(limits.deadline)
            .max_buf_size(LIMIT)
            .serve_connection(io, service)
            .with_upgrades();
        // An aborted answer may have to end a connection whose peer no
        // longer reads.
        killable(async move {
            tokio::pin!(conn);
            tokio::select! {
                _=&mut conn=>{},
                _=stop.changed()=>{conn.as_mut().graceful_shutdown();let _=conn.await;}
            }
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_budgets_precede_conversion_and_dense_bodies_stay_dense() {
        let dense = crate::bytes::dense(vec![0, 255, 65]);
        assert_eq!(limited_payload(&dense, 3).unwrap(), [0, 255, 65]);
        let crate::array::Buffer::Bytes(bytes) = array_buffer(&dense) else {
            panic!("expected dense bytes")
        };
        assert!(bytes.view.get().is_none());
        for n in [-1, 256] {
            let invalid = list(vec![int(n)]).unwrap();
            assert_eq!(
                limited_payload(&invalid, 0).unwrap_err().to_string(),
                "HTTP body exceeds 0 bytes"
            );
            assert_eq!(
                limited_payload(&invalid, 1).unwrap_err().to_string(),
                "expected bytes in 0..255"
            );
        }
    }
}
