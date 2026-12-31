//! `Http`: clients and bounded servers over plain TCP. Connections run on
//! the I/O runtime and never touch a program value: a request waits in a
//! queue until a task accepts it, and its reply travels through a channel.
//! TLS and HTTP/2 enter only through the traits `Sender` and `Secure`.
use crate::{
    exec::{Body as Resource, with},
    host::{
        LIMIT,
        network::{Peers, canonical, policy},
    },
    net::{Transport, later, limited},
    op::{Args, Owned, Reply, Result, Work, entries},
    tcp::{Boxed as Step, Duplex, Scan, Stream},
};
use body::{
    Activity, Guard, HttpStream, Input, Limits, Output, Queue, ServerCaps, ServerLimits, Written,
    killable,
};
use http_body_util::{BodyExt, Limited};
use hyper::{
    HeaderMap, Method, Request, Response, Uri,
    body::{Bytes, Incoming},
    client::conn::http1::SendRequest,
    header::{HOST, HeaderName, HeaderValue},
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    future::Future,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Mutex as AsyncMutex, Notify, oneshot, watch},
    task::{AbortHandle, JoinHandle, JoinSet},
    time::{Instant, sleep_until, timeout, timeout_at},
};

/// Streamed bodies, by the interpreter's own code.
#[path = "../../shiki-interpreter/src/host/http_stream.rs"]
pub mod body;
pub use body::Body;
pub type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

// ---- messages ------------------------------------------------------------

fn payload(args: &Args<'_>, i: usize, limit: usize) -> Result<Bytes> {
    if args.size(i)? > limit {
        return Err(format!("HTTP body exceeds {limit} bytes").into());
    }
    Ok(Bytes::copy_from_slice(args.bytes(i)?))
}

fn validate_host_header(val: &[u8]) -> Result<HeaderValue> {
    if val.is_empty() || val.len() > 1024 || val.iter().any(|&b| b <= 0x20 || b == 0x7f) {
        return Err("invalid Host header".into());
    }
    Ok(HeaderValue::from_bytes(val)?)
}

/// Names and values in turn.
fn headers(args: &Args<'_>, i: usize) -> Result<HeaderMap> {
    headers_with_host(args, i, false)
}

pub(crate) fn headers_for_upgrade(args: &Args<'_>, i: usize) -> Result<HeaderMap> {
    let map = headers_with_host(args, i, false)?;
    if map.contains_key("sec-websocket-accept") {
        return Err("reserved HTTP header".into());
    }
    Ok(map)
}

fn headers_with_host(args: &Args<'_>, i: usize, allow_host: bool) -> Result<HeaderMap> {
    // Borrow the flat ABI list directly. HeaderMap owns the validated
    // names and values, so no intermediate Vec of slices is needed.
    let items = args.list(i)?;
    if items.len() > 200 {
        return Err("too many HTTP headers".into());
    }
    let (pairs, tail) = items.as_chunks::<2>();
    if !tail.is_empty() {
        return Err("missing host argument".into());
    }
    let mut output = HeaderMap::with_capacity(pairs.len());
    let mut size = 0;
    for [key, value] in pairs {
        let key = args.part(key).ok_or("missing host argument")?;
        let value = args.part(value).ok_or("missing host argument")?;
        size += key.len() + value.len() + 4;
        if size > LIMIT {
            return Err("HTTP headers exceed 64 KiB".into());
        }
        let name = HeaderName::from_bytes(key)?;
        if name.as_str() == "host" {
            if !allow_host {
                return Err("reserved HTTP header".into());
            }
            if output.contains_key(HOST) {
                return Err("duplicate Host header".into());
            }
            output.insert(HOST, validate_host_header(value)?);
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
        output.append(name, HeaderValue::from_bytes(value)?);
    }
    Ok(output)
}

fn validate(map: &HeaderMap) -> Result<()> {
    let sizes = map.iter().map(|(k, v)| k.as_str().len() + v.len() + 4);
    if map.len() > 100 || sizes.sum::<usize>() > LIMIT {
        return Err("oversized HTTP headers".into());
    }
    for value in map.values() {
        std::str::from_utf8(value.as_bytes())?;
    }
    Ok(())
}

fn supported(method: &str) -> bool {
    matches!(
        method,
        "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
    )
}

/// Method, target, headers and body of `args[at..]`. HTTP/2 and later name
/// the whole URI and HTTP/1.1 only its path.
pub fn outgoing(args: &Args<'_>, at: usize, authority: &str, h2: bool) -> Result<Request<Body>> {
    outgoing_with_host(args, at, authority, h2, false)
}

fn outgoing_with_host(
    args: &Args<'_>,
    at: usize,
    authority: &str,
    h2: bool,
    allow_host: bool,
) -> Result<Request<Body>> {
    Ok(message_with_host(args, at, authority, h2, allow_host)?.map(Body::from))
}

pub fn message(args: &Args<'_>, at: usize, authority: &str, h2: bool) -> Result<Request<Bytes>> {
    message_with_host(args, at, authority, h2, false)
}

fn message_with_host(
    args: &Args<'_>,
    at: usize,
    authority: &str,
    h2: bool,
    allow_host: bool,
) -> Result<Request<Bytes>> {
    build(args, at, authority, h2, allow_host, || {
        payload(args, at + 3, policy().send_limit())
    })
}

fn build<B>(
    args: &Args<'_>,
    at: usize,
    authority: &str,
    h2: bool,
    allow_host: bool,
    body: impl FnOnce() -> Result<B>,
) -> Result<Request<B>> {
    let path = args.text(at + 1)?;
    if !path.starts_with('/') || path.contains('#') || path.len() > LIMIT {
        return Err("expected an origin-form HTTP target".into());
    }
    let method = args.text(at)?;
    if !supported(method) {
        return Err("unsupported HTTP method".into());
    }
    let mut target = Uri::builder().path_and_query(path);
    if h2 {
        target = target.scheme("https").authority(authority);
    }
    let mut request = Request::builder()
        .method(method)
        .uri(target.build()?)
        .body(body()?)?;
    *request.headers_mut() = headers_with_host(args, at + 2, allow_host && !h2)?;
    if !h2 && !request.headers().contains_key(HOST) {
        let host = HeaderValue::from_str(authority)?;
        request.headers_mut().insert(HOST, host);
    }
    Ok(request)
}

// ---- clients -------------------------------------------------------------

/// The response to a request that the connection has taken.
pub type Answer = Boxed<'static, hyper::Result<Response<Incoming>>>;

pub trait Sender: Send + Sync {
    fn protocol(&self) -> &'static str;
    fn start(&self, request: Request<Body>) -> Boxed<'_, Result<Answer>>;
}

struct One(AsyncMutex<SendRequest<Body>>);

impl Sender for One {
    fn protocol(&self) -> &'static str {
        "HTTP/1.1"
    }
    fn start(&self, request: Request<Body>) -> Boxed<'_, Result<Answer>> {
        Box::pin(async move {
            let mut sender = self.0.lock().await;
            sender.ready().await?;
            Ok(Box::pin(sender.send_request(request)) as Answer)
        })
    }
}

pub struct Client {
    sender: Box<dyn Sender>,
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
    pub fn new(sender: Box<dyn Sender>, driver: AbortHandle, authority: String) -> Self {
        Self {
            sender,
            driver,
            closed: AtomicBool::new(false),
            authority,
            allow_host: false,
        }
    }

    pub async fn handshake(stream: Box<dyn Transport>, authority: String) -> Result<Self> {
        let (sender, connection) = hyper::client::conn::http1::Builder::new()
            .max_buf_size(LIMIT)
            .handshake(TokioIo::new(stream))
            .await?;
        let driver = tokio::spawn(killable(connection)).abort_handle();
        let sender = Box::new(One(AsyncMutex::new(sender)));
        Ok(Self::new(sender, driver, authority))
    }

    fn with_allow_host(mut self) -> Self {
        self.allow_host = true;
        self
    }

    pub fn protocol(&self) -> &'static str {
        self.sender.protocol()
    }

    /// Whether requests name their whole URI, on a client that is open.
    fn whole_uri(&self) -> Result<bool> {
        if self.closed.load(SeqCst) {
            return Err("HTTP client closed".into());
        }
        Ok(self.protocol() == "HTTP/2")
    }

    pub async fn send(&self, request: Request<Body>) -> Result<Reply> {
        let limit = policy().receive_limit();
        let (parts, body) = self.sender.start(request).await?.await?.into_parts();
        let body = Limited::new(body, limit)
            .collect()
            .await
            .map_err(|_| "invalid or oversized HTTP response")?
            .to_bytes();
        received(Response::from_parts(parts, body))
    }
}

/// Status, headers and body of a final response of any HTTP version.
pub fn received(response: Response<impl AsRef<[u8]> + Send + 'static>) -> Result<Reply> {
    let (parts, body) = response.into_parts();
    let status = parts.status.as_u16();
    if !(200..=599).contains(&status)
        || (matches!(status, 204 | 205 | 304) && !body.as_ref().is_empty())
    {
        return Err("invalid HTTP response status or body".into());
    }
    validate(&parts.headers)?;
    let mut reply = Reply::body(body);
    reply.number = status.into();
    fields(&mut reply, &parts.headers);
    Ok(reply)
}

fn fields(reply: &mut Reply, headers: &HeaderMap) {
    for (name, value) in headers {
        reply.push(name.as_str().as_bytes());
        reply.push(value.as_bytes());
    }
}

fn stream_limits(args: &Args<'_>, at: usize) -> Result<Limits> {
    let (most, longest) = policy().stream_limits();
    let (limit, idle) = (args.number(at)?, args.number(at + 1)?);
    Ok(Limits::new(limit, idle, most, longest)?)
}

impl Duplex for HttpStream {
    fn read(&self, size: usize) -> Step<'_, Vec<u8>> {
        Box::pin(async move {
            let data = self.read(size).await?;
            Ok(data.map(Into::into).unwrap_or_default())
        })
    }
    fn scan(&self, delimiter: u8, cap: usize) -> Step<'_, Scan> {
        Box::pin(async move {
            Ok(match self.scan(delimiter, cap).await? {
                body::Scan::Found(data) => Scan::Found(data),
                body::Scan::End(data) => Scan::End(data),
                body::Scan::Full => Scan::Full,
            })
        })
    }
    fn write(&self, data: Vec<u8>) -> Step<'_, ()> {
        Box::pin(async move { Ok(self.write(data).await?) })
    }
    fn flush(&self) -> Step<'_, ()> {
        Box::pin(async move { Ok(self.flush().await?) })
    }
    fn close(&self) -> Step<'_, ()> {
        Box::pin(async move { Ok(self.close().await?) })
    }
    fn abort(&self) {
        self.abort();
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The HTTP body behind a byte stream.
fn http_body(stream: &Stream) -> Result<&HttpStream> {
    let body = match stream {
        Stream::Body(body) => body.as_any().downcast_ref(),
        _ => None,
    };
    Ok(body.ok_or("expected an HTTP stream")?)
}

fn wrap(stream: HttpStream) -> Arc<Stream> {
    Arc::new(Stream::Body(Box::new(stream)))
}

/// Status, headers and the stream of the body.
fn arriving(parts: &hyper::http::response::Parts, stream: HttpStream) -> Result<Reply> {
    let status = parts.status.as_u16();
    if !(200..=599).contains(&status) {
        return Err("invalid HTTP response status or body".into());
    }
    validate(&parts.headers)?;
    let mut reply = Reply::number(status.into());
    fields(&mut reply, &parts.headers);
    reply.handle = Some(Owned::share(wrap(stream)));
    Ok(reply)
}

/// The target of `get`, refused before anything connects.
pub fn target(path: &str) -> Result<Uri> {
    Ok(path.parse()?)
}

/// Drives a connection. It ends with its operation, which may be cancelled.
pub type Driver = JoinSet<hyper::Result<()>>;

/// One request on a connection of its own, and the successful response.
async fn single(
    stream: Box<dyn Transport>,
    request: Request<Body>,
) -> Result<(Response<Incoming>, Driver)> {
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    let mut driver = JoinSet::new();
    driver.spawn(connection);
    let response = sender.send_request(request).await?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()).into());
    }
    Ok((response, driver))
}

async fn whole(response: Response<Incoming>) -> Result<Bytes> {
    let body = Limited::new(response.into_body(), policy().receive_limit());
    let body = body.collect().await;
    Ok(body
        .map_err(|_| "invalid or oversized HTTP body")?
        .to_bytes())
}

/// The text of a successful GET (`Http.get`, `Https.get`).
pub async fn get(stream: Box<dyn Transport>, host: String, path: Uri) -> Result<Reply> {
    let request = Request::builder()
        .uri(path)
        .header("host", host)
        .body(Body::default())?;
    let (response, _driver) = single(stream, request).await?;
    let body = whole(response).await?;
    std::str::from_utf8(&body)?;
    Ok(Reply::body(body))
}

/// A JSON document for a service, whose peer and headers the policy chose.
pub struct Post {
    pub host: String,
    pub path: &'static str,
    pub body: String,
    /// Ask for server-sent events.
    pub events: bool,
    pub authorization: Option<HeaderValue>,
}

impl Post {
    pub fn new(host: String, path: &'static str, body: String) -> Self {
        Self {
            host,
            path,
            body,
            events: false,
            authorization: None,
        }
    }

    pub async fn send(self, stream: Box<dyn Transport>) -> Result<(Response<Incoming>, Driver)> {
        if self.body.len() > LIMIT {
            return Err("request exceeds 64 KiB".into());
        }
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(self.path)
            .header(HOST, self.host)
            .header("content-type", "application/json");
        if let Some(value) = self.authorization {
            request = request.header(hyper::header::AUTHORIZATION, value);
        }
        if self.events {
            request = request.header("accept", "text/event-stream");
        }
        single(stream, request.body(Bytes::from(self.body).into())?).await
    }

    /// The text of the reply over plain TCP.
    pub async fn text(self, address: SocketAddr) -> Result<String> {
        if self.body.len() > LIMIT {
            return Err("request exceeds 64 KiB".into());
        }
        let stream = TcpStream::connect(address).await?;
        let (response, _driver) = self.send(Box::new(stream)).await?;
        Ok(String::from_utf8(whole(response).await?.to_vec())?)
    }
}

// ---- servers -------------------------------------------------------------

/// Serves one connection with TLS.
pub trait Secure: Send + Sync {
    fn serve(
        &self,
        stream: TcpStream,
        peer: SocketAddr,
        link: Link,
        stop: watch::Receiver<bool>,
    ) -> Boxed<'_, ()>;
}

struct Pending {
    version: hyper::Version,
    method: Method,
    target: hyper::http::uri::PathAndQuery,
    headers: HeaderMap,
    body: Content,
    has_body: bool,
    peer: SocketAddr,
    on_upgrade: Option<hyper::upgrade::OnUpgrade>,
    accepted: oneshot::Sender<()>,
    reply: oneshot::Sender<Response<Body>>,
}

/// RFC 6455 upgrade metadata attached to an incoming exchange.
struct UpgradeInfo {
    version: hyper::Version,
    method: Method,
    headers: HeaderMap,
    has_body: bool,
    on_upgrade: Option<hyper::upgrade::OnUpgrade>,
}

/// A request body: received by the server, or still arriving.
enum Content {
    Whole(Bytes),
    Stream(Input),
}

/// One accepted, unanswered request of a server (ADR 0081).
struct Busy(Arc<AtomicUsize>);

impl Busy {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, SeqCst);
        Self(count.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

/// One request's reply channel. The request counts as outstanding until it
/// is answered or its exchange is dropped.
pub(crate) struct Exchange {
    state: Mutex<Answering>,
    limit: usize,
    /// The request was a HEAD, whose answer has no body.
    head: bool,
    inflight: Arc<AtomicUsize>,
    peer: SocketAddr,
    upgrade: Mutex<Option<UpgradeInfo>>,
}

enum Answering {
    Waiting(oneshot::Sender<Response<Body>>, Busy),
    Streaming(Written),
    Done,
}

impl Exchange {
    fn lock(&self) -> std::sync::MutexGuard<'_, Answering> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self) -> Result<(oneshot::Sender<Response<Body>>, Busy)> {
        let mut state = self.lock();
        match std::mem::replace(&mut *state, Answering::Done) {
            Answering::Waiting(reply, busy) => Ok((reply, busy)),
            other => {
                *state = other;
                Err("HTTP exchange already answered".into())
            }
        }
    }

    /// Validate RFC 6455 upgrade headers and commit the 101 Switching
    /// Protocols response using the caller-computed `Sec-WebSocket-Accept`.
    /// On validation failure the exchange stays unanswered.
    pub(crate) fn begin_upgrade(
        &self,
        mut extra: HeaderMap,
        accept_key: impl FnOnce(&str) -> String,
    ) -> Result<hyper::upgrade::OnUpgrade> {
        let mut guard = self.upgrade.lock().unwrap_or_else(PoisonError::into_inner);
        let info = guard.as_ref().ok_or("HTTP exchange already answered")?;
        let key =
            body::validate_ws_upgrade(info.version, &info.method, &info.headers, info.has_body)?;
        if info.on_upgrade.is_none() {
            return Err("WebSocket upgrade is not available on this connection".into());
        }
        let accept = accept_key(&key);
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
}

fn server_caps() -> ServerCaps {
    let p = policy();
    ServerCaps {
        max_connections: p.http_max_connections(),
        max_h2_streams: p.http_max_h2_streams(),
        max_handlers: p.http_max_handlers(),
        response_timeout_ms: p.http_response_timeout_ms(),
    }
}

struct Server {
    queue: Arc<Queue<Pending>>,
    limits: Arc<ServerLimits>,
    policy_max_handlers: usize,
    stopped: AtomicBool,
    shutdown: watch::Sender<bool>,
    /// A hard close bounds how long the driver waits for open connections.
    hard: Arc<Notify>,
    /// True until the driver has closed the listening socket.
    listening: watch::Receiver<bool>,
    /// Requests between their head arriving and their reply leaving.
    inflight: Arc<AtomicUsize>,
    /// Requests handed out by `Http.accept` and not answered yet.
    outstanding: Arc<AtomicUsize>,
    driver: AsyncMutex<Option<JoinHandle<()>>>,
    /// Request bodies are handed out while they arrive.
    stream: Option<Limits>,
    /// Signalled by a hard close: the end of every `Http.while_open`.
    event: u64,
}

impl Drop for Server {
    fn drop(&mut self) {
        // The driver sees that its sender is gone and stops as after a
        // shutdown: open exchanges still finish.
        self.queue.discard();
        with(|state| state.release(self.event));
    }
}

const CLOSED: &str = "HTTP server closed";

pub fn listen(args: &Args<'_>, op: &str, secure: Option<Arc<dyn Secure>>) -> Result<Work> {
    // Only the streaming form has limits.
    let stream = args.has(1).then(|| stream_limits(args, 1));
    let address: SocketAddr = args.text(0)?.parse()?;
    let peers = policy()
        .http_peers(address)
        .ok_or_else(|| format!("permission denied: {op}"))?;
    let stream = stream.transpose()?;
    let caps = server_caps();
    let queue_cap = caps.max_connections.max(caps.max_handlers).clamp(32, 2048);
    let limits = ServerLimits::new(caps);
    later(async move {
        let socket = TcpListener::bind(address).await?;
        Ok(Reply::handle(Server::start(
            socket,
            peers,
            secure,
            stream,
            limits,
            queue_cap,
            caps.max_handlers,
        )))
    })
}

/// Bind an HTTP/HTTPS server with pre-validated `ServeOptions` applied before
/// the accept loop begins accepting connections (ADR 0392).
pub fn listen_with(args: &Args<'_>, op: &str, secure: Option<Arc<dyn Secure>>) -> Result<Work> {
    let address: SocketAddr = args.text(0)?.parse()?;
    let peers = policy()
        .http_peers(address)
        .ok_or_else(|| format!("permission denied: {op}"))?;
    let caps = server_caps();
    let (limits, queue_cap) = ServerLimits::from_options(
        args.number(1)?,
        args.number(2)?,
        args.number(3)?,
        args.number(4)?,
        caps,
    )?;
    later(async move {
        let socket = TcpListener::bind(address).await?;
        Ok(Reply::handle(Server::start(
            socket,
            peers,
            secure,
            None,
            limits,
            queue_cap,
            caps.max_handlers,
        )))
    })
}

impl Server {
    fn start(
        socket: TcpListener,
        peers: Peers,
        secure: Option<Arc<dyn Secure>>,
        stream: Option<Limits>,
        limits: Arc<ServerLimits>,
        queue_cap: usize,
        policy_max_handlers: usize,
    ) -> Self {
        let queue = Arc::new(Queue::<Pending>::with_capacity(queue_cap));
        let (shutdown, mut stop) = watch::channel(false);
        let (open, listening) = watch::channel(true);
        let inflight = Arc::<AtomicUsize>::default();
        let hard = Arc::<Notify>::default();
        let closing = hard.clone();
        let link = Link {
            queue: queue.clone(),
            limits: limits.clone(),
            inflight: inflight.clone(),
            stream,
        };
        let driver = tokio::spawn(async move {
            let mut clients = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = stop.changed() => break,
                    Some(_) = clients.join_next() => {}
                    _ = link.limits.changed.notified() => {}
                    incoming = socket.accept(), if clients.len() < link.limits.max_connections() => {
                        let Ok((stream, peer)) = incoming else { break };
                        if !peers.allows(peer.ip()) {
                            continue;
                        }
                        let peer = canonical(peer);
                        // A reply is one write, and must not wait for an ACK.
                        let _ = stream.set_nodelay(true);
                        let (link, done) = (link.clone(), stop.clone());
                        let secure = secure.clone();
                        clients.spawn(async move {
                            match secure {
                                Some(tls) => tls.serve(stream, peer, link, done).await,
                                None => serve(Box::new(stream), peer, link, done).await,
                            }
                        });
                    }
                }
            }
            drop(socket);
            // The address can be bound again from here on (ADR 0081).
            open.send_replace(false);
            // Already submitted replies still leave. After `Http.shutdown`
            // connections finish their exchanges; a hard close leaves them
            // at most 2 seconds.
            {
                let drain = async { while clients.join_next().await.is_some() {} };
                tokio::pin!(drain);
                tokio::select! {
                    () = &mut drain => {}
                    () = closing.notified() => {
                        let _ = timeout(Duration::from_secs(2), drain).await;
                    }
                }
            }
            link.queue.end();
        });
        Self {
            queue,
            limits,
            policy_max_handlers,
            stopped: AtomicBool::new(false),
            shutdown,
            hard,
            listening,
            inflight,
            outstanding: Arc::default(),
            driver: AsyncMutex::new(Some(driver)),
            stream,
            event: with(|state| {
                state.insert(Resource::Event {
                    signalled: false,
                    scopes: vec![],
                    io: false,
                })
            }),
        }
    }

    fn take(&self, item: Pending, stream: Option<Limits>) -> Option<Reply> {
        let busy = Busy::new(&self.outstanding);
        if item.reply.is_closed() {
            return None;
        }
        // Signal acceptance so the accept->respond response timeout starts now
        // rather than while queued (ADR 0392).
        let _ = item.accepted.send(());
        // `dispatch` validated the headers and bounded the body.
        let mut reply = Reply::flag(true);
        match (item.body, stream) {
            (Content::Whole(data), None) => reply.body = Some(Box::new(data)),
            // `accepts` refuses this pair.
            (Content::Stream(_), None) => return None,
            (body, Some(limits)) => {
                let input = match body {
                    Content::Whole(data) => Input::whole(data, limits),
                    Content::Stream(input) => input,
                };
                reply.second = Some(Owned::share(wrap(HttpStream::reader(input, None))));
            }
        }
        reply.push(item.method.as_str().as_bytes());
        reply.push(item.target.as_str().as_bytes());
        fields(&mut reply, &item.headers);
        let head = item.method == Method::HEAD;
        reply.handle = Some(Owned::new(Exchange {
            state: Mutex::new(Answering::Waiting(item.reply, busy)),
            limit: policy().send_limit(),
            head,
            inflight: self.inflight.clone(),
            peer: item.peer,
            upgrade: Mutex::new(Some(UpgradeInfo {
                version: item.version,
                method: item.method,
                headers: item.headers,
                has_body: item.has_body,
                on_upgrade: item.on_upgrade,
            })),
        }));
        Some(reply)
    }

    /// A queued request, if there is one and the server is open. With
    /// limits, its body is a stream.
    fn queued(&self, stream: Option<Limits>) -> Result<Option<Reply>> {
        if self.stream.is_some() && stream.is_none() {
            return Err("HTTP server streams its requests; use web.accept_stream".into());
        }
        if self.stopped.load(SeqCst) {
            return Err(CLOSED.into());
        }
        while let Some(item) = self.queue.pop() {
            if let Some(reply) = self.take(item, stream) {
                return Ok(Some(reply));
            }
        }
        Ok(None)
    }

    /// The next request, or None after a second without one.
    async fn accept(&self, stream: Option<Limits>) -> Result<Reply> {
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut stopping = self.shutdown.subscribe();
        loop {
            let mut until = deadline;
            // Listen before looking: with several accepting tasks, requests
            // that arrive in between would leave one permit for all of them.
            let mut arrival = std::pin::pin!(self.queue.ready.notified());
            arrival.as_mut().enable();
            if let Some(reply) = self.queued(stream)? {
                return Ok(reply);
            }
            if self.queue.ended() {
                return Err(CLOSED.into());
            }
            // A graceful shutdown keeps handing out requests while any is
            // still on its way; idle connections do not hold it up.
            let ending = *stopping.borrow_and_update();
            if ending {
                if self.inflight.load(SeqCst) == 0 {
                    return Err(CLOSED.into());
                }
                until = until.min(Instant::now() + Duration::from_millis(3));
            }
            if Instant::now() >= deadline {
                return Ok(Reply::unit());
            }
            tokio::select! {
                _ = timeout_at(until, arrival) => {}
                _ = stopping.changed(), if !ending => {}
            }
        }
    }

    /// Wait up to `wait` for a shut down server to have no request in
    /// progress: none being received, queued or waiting for its handler.
    async fn drain(&self, wait: Duration) -> Result<Reply> {
        if !*self.shutdown.borrow() {
            return Err("HTTP server is still accepting; call Http.shutdown first".into());
        }
        let end = Instant::now() + wait;
        loop {
            let idle = self.inflight.load(SeqCst) == 0 && self.outstanding.load(SeqCst) == 0;
            if !*self.listening.borrow() && idle {
                return Ok(Reply::flag(true));
            }
            if Instant::now() >= end {
                return Ok(Reply::flag(false));
            }
            sleep_until(end.min(Instant::now() + Duration::from_millis(3))).await;
        }
    }

    async fn close(&self) {
        self.hard.notify_one();
        self.shutdown.send_replace(true);
        if let Some(driver) = self.driver.lock().await.take() {
            let _ = driver.await;
        }
    }
}

fn respond(args: &Args<'_>) -> Result<Work> {
    let exchange = args.resource::<Exchange>(0)?;
    let status = args.number(1)?;
    if !(200..=599).contains(&status) {
        return Err("expected a final HTTP status in 200..599".into());
    }
    let body = payload(args, 3, exchange.limit)?;
    if matches!(status, 204 | 205 | 304) && !body.is_empty() {
        return Err("status requires an empty body".into());
    }
    let mut response = Response::builder()
        .status(status as u16)
        .body(Body::from(body))?;
    *response.headers_mut() = headers(args, 2)?;
    let (reply, _busy) = exchange.take()?;
    reply.send(response).map_err(|_| "HTTP exchange closed")?;
    Ok(Work::Ready(Reply::unit()))
}

/// Sends the status and headers now. The returned writer sends the body.
fn respond_stream(args: &Args<'_>) -> Result<Work> {
    let limits = stream_limits(args, 3)?;
    let exchange = args.resource::<Exchange>(0)?;
    let status = args.number(1)?;
    if !(200..=599).contains(&status) {
        return Err("expected a final HTTP status in 200..599".into());
    }
    if matches!(status, 204 | 205 | 304) {
        return Err("status requires an empty body".into());
    }
    let headers = headers(args, 2)?;
    let (reply, busy) = exchange.take()?;
    let open: Option<Guard> = Some(Box::new(busy));
    let (output, body): (Output, Body) = if exchange.head {
        (body::discard(limits, open), Body::default())
    } else {
        let sent: Guard = Box::new(Busy::new(&exchange.inflight));
        body::channel(limits, Some(sent), open)
    };
    let mut response = Response::builder().status(status as u16).body(body)?;
    *response.headers_mut() = headers;
    reply.send(response).map_err(|_| "HTTP exchange closed")?;
    let stream = HttpStream::writer(output);
    *exchange.lock() = Answering::Streaming(stream.written());
    Ok(Work::Ready(Reply::share(wrap(stream))))
}

/// The end of a handler: a streamed answer that is still open is reset, and a
/// request without an answer gets a 500.
fn end(args: &Args<'_>) -> Result<Work> {
    let exchange = args.resource::<Exchange>(0)?;
    let complete = args.number(1)? != 0;
    let state = std::mem::replace(&mut *exchange.lock(), Answering::Done);
    match state {
        Answering::Waiting(reply, _busy) => {
            let _ = reply.send(error(500));
        }
        // The failure of a handler says more than its open response.
        Answering::Streaming(stream) => {
            if let Err(error) = stream.end()
                && complete
            {
                return Err(error.into());
            }
        }
        Answering::Done => {}
    }
    Ok(Work::Ready(Reply::unit()))
}

fn error(code: u16) -> Response<Body> {
    let mut response = Response::new(Body::default());
    *response.status_mut() = hyper::StatusCode::from_u16(code).unwrap_or_default();
    response
}

/// What a connection shares with its server.
#[derive(Clone)]
pub struct Link {
    queue: Arc<Queue<Pending>>,
    pub(crate) limits: Arc<ServerLimits>,
    inflight: Arc<AtomicUsize>,
    stream: Option<Limits>,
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

pub async fn dispatch(
    mut request: Request<Incoming>,
    peer: SocketAddr,
    link: Link,
) -> Response<Body> {
    // Counted until the reply leaves, also when this future is dropped.
    let _inflight = Busy::new(&link.inflight);
    let Some(_permit) = link.limits.try_acquire_inflight() else {
        return error(503);
    };
    let is_ws_upgrade = request.headers().contains_key("upgrade")
        && body::has_header_token(request.headers(), "upgrade", "websocket");
    let on_upgrade = if request.version() == hyper::Version::HTTP_11 && is_ws_upgrade {
        Some(hyper::upgrade::on(&mut request))
    } else {
        None
    };
    let (parts, body) = request.into_parts();
    if !supported(parts.method.as_str())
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
        || validate(&parts.headers).is_err()
    {
        return error(400);
    }
    let activity = Activity::new();
    let (body, has_body) = if let Some(limits) = link.stream {
        let has_body = header_indicates_body(&parts.headers);
        (
            Content::Stream(Input::new(body, limits, Some(activity.clone()))),
            has_body,
        )
    } else {
        let Ok(collected) = timeout(
            policy().timeout(),
            Limited::new(body, policy().accept_limit()).collect(),
        )
        .await
        else {
            return error(504);
        };
        let Ok(body) = collected else {
            return error(413);
        };
        let raw = body.to_bytes();
        let has_body = !raw.is_empty();
        (Content::Whole(raw), has_body)
    };
    let (reply, mut wait) = oneshot::channel();
    let (accepted_tx, accepted_rx) = oneshot::channel();
    if !link.queue.push(Pending {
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
    }) {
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
    if link.stream.is_some() {
        activity.reset();
    }
    // A handler that is still reading its request is not late.
    tokio::select! {
        biased;
        reply = wait => reply.unwrap_or_else(|_| error(500)),
        () = activity.quiet(response_timeout), if link.stream.is_some() => error(504),
        () = tokio::time::sleep(response_timeout), if link.stream.is_none() => error(504),
    }
}

/// Every request ends with the configured response timeout. A streamed one is
/// answered within it, counted from the last bytes that its handler took.
pub async fn answer(
    request: Request<Incoming>,
    peer: SocketAddr,
    link: Link,
) -> std::result::Result<Response<Body>, std::convert::Infallible> {
    Ok(dispatch(request, peer, link).await)
}

pub async fn serve(
    stream: Box<dyn Transport>,
    peer: SocketAddr,
    link: Link,
    mut stop: watch::Receiver<bool>,
) {
    let service = hyper::service::service_fn(move |request| answer(request, peer, link.clone()));
    let connection = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(policy().timeout())
        .max_buf_size(LIMIT)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades();
    // An aborted answer may have to end a connection whose peer no longer
    // reads.
    killable(async move {
        tokio::pin!(connection);
        tokio::select! {
            _ = &mut connection => {}
            _ = stop.changed() => {
                connection.as_mut().graceful_shutdown();
                let _ = connection.await;
            }
        }
    })
    .await;
}

// The clients of `Http` without TLS. `https.rs` wraps them for programs whose
// addresses may name an HTTPS host.
pub fn plain_get(args: &Args<'_>) -> Result<Work> {
    let target = policy().target("Http.get", args.text(0)?)?;
    let path = args.text(1)?;
    if path.len() > LIMIT {
        return Err("input exceeds 64 KiB".into());
    }
    if !path.starts_with('/') {
        return Err("expected absolute path".into());
    }
    let path = self::target(path)?;
    later(async move {
        let stream = TcpStream::connect(target).await?;
        get(Box::new(stream), target.to_string(), path).await
    })
}

pub fn plain_request(args: &Args<'_>) -> Result<Work> {
    let target = policy().target("Http.request", args.text(0)?)?;
    let authority = target.to_string();
    let request = outgoing_with_host(args, 1, &authority, false, true)?;
    later(async move {
        let stream = TcpStream::connect(target).await?;
        Client::handshake(Box::new(stream), authority)
            .await?
            .send(request)
            .await
    })
}

pub fn plain_connect(args: &Args<'_>) -> Result<Work> {
    let target = policy().target("Http.connect", args.text(0)?)?;
    later(async move {
        let stream = TcpStream::connect(target).await?;
        let client = Client::handshake(Box::new(stream), target.to_string())
            .await?
            .with_allow_host();
        Ok(Reply::handle(client))
    })
}

entries! {
    shiki_host_v2_http_get => plain_get;
    shiki_host_v2_http_request => plain_request;
    shiki_host_v2_http_connect => plain_connect;
    shiki_host_v2_http_send => |args| {
        let client = args.resource::<Client>(0)?;
        let h2 = client.whole_uri()?;
        let request = outgoing_with_host(args, 1, &client.authority, h2, client.allow_host && !h2)?;
        later(async move { client.send(request).await })
    };
    shiki_host_v2_http_protocol => |args| {
        let client = args.resource::<Client>(0)?;
        Ok(Work::Ready(Reply::text(client.protocol())))
    };
    shiki_host_v2_http_disconnect => |args| {
        let client = args.resource::<Client>(0)?;
        client.closed.store(true, SeqCst);
        client.driver.abort();
        Ok(Work::Ready(Reply::unit()))
    };
    shiki_host_v2_http_listen => |args| listen(args, "Http.listen", None);
    shiki_host_v2_http_listen_with => |args| listen_with(args, "Http.listen_with", None);
    shiki_host_v2_http_accept => |args| {
        let server = args.resource::<Server>(0)?;
        // Under load the next request is usually queued already.
        if let Some(reply) = server.queued(None)? {
            return Ok(Work::Ready(reply));
        }
        Work::later(limited(async move { server.accept(None).await }))
    };
    shiki_host_v2_http_respond => respond;
    shiki_host_v2_http_close => |args| {
        let server = args.resource::<Server>(0)?;
        // Running handlers of `Http.while_open` stop first.
        server.stopped.store(true, SeqCst);
        server.queue.ready.notify_waiters();
        with(|state| state.signal(server.event));
        later(async move {
            server.close().await;
            Ok(Reply::unit())
        })
    };
    shiki_host_v2_http_shutdown => |args| {
        let server = args.resource::<Server>(0)?;
        server.shutdown.send_replace(true);
        later(async move {
            let mut listening = server.listening.clone();
            // An ended driver has dropped the socket as well.
            let _ = listening.wait_for(|open| !*open).await;
            Ok(Reply::unit())
        })
    };
    shiki_host_v2_http_drain => |args| {
        let server = args.resource::<Server>(0)?;
        let ms = u64::try_from(args.number(1)?).map_err(|_| "negative duration")?;
        if ms > 10_000 {
            return Err("duration exceeds 10 seconds".into());
        }
        // Bounded by its own duration, not by the policy's I/O deadline.
        Work::later(async move { server.drain(Duration::from_millis(ms)).await })
    };
    shiki_host_v2_http_worker_limit => |args| {
        let server = args.resource::<Server>(0)?;
        if server.stopped.load(SeqCst) {
            return Err(CLOSED.into());
        }
        let base = server.policy_max_handlers.max(32);
        let width = with(|state| state.width(args.task, base));
        Ok(Work::Ready(Reply::number(width as i64)))
    };
    shiki_host_v2_http_scope => |args| {
        let server = args.resource::<Server>(0)?;
        Ok(Work::Ready(Reply::number(server.event as i64)))
    };
    shiki_host_v2_http_remote_addr => |args| {
        let exchange = args.resource::<Exchange>(0)?;
        Ok(Work::Ready(Reply::text(&exchange.peer.to_string())))
    };
    shiki_host_v2_http_configure_server => |args| {
        let server = args.resource::<Server>(0)?;
        server.limits.configure(
            &server.queue,
            args.number(1)?,
            args.number(2)?,
            args.number(3)?,
            args.number(4)?,
            server_caps(),
        )?;
        if server.stopped.load(SeqCst) {
            return Err(CLOSED.into());
        }
        Ok(Work::Ready(Reply::unit()))
    };
}

// ADR 0383. A streamed body is a value of the type every byte stream has, so
// `Io` on it uses the entries of `tcp.rs`.
entries! {
    shiki_host_v2_http_stream_send => |args| {
        let client = args.resource::<Client>(0)?;
        let limits = stream_limits(args, 5)?;
        let request = outgoing(args, 1, &client.authority, client.whole_uri()?)?;
        later(async move {
            let (parts, body) = client.sender.start(request).await?.await?.into_parts();
            let input = Input::new(body, limits, None);
            arriving(&parts, HttpStream::reader(input, Some(Box::new(client))))
        })
    };
    shiki_host_v2_http_stream_start => |args| {
        let client = args.resource::<Client>(0)?;
        let (most, longest) = policy().stream_limits();
        let (limits, length) = Limits::upload(args.number(4)?, args.number(5)?, most, longest)?;
        let (output, body) = body::upload(limits, length);
        let request = build(args, 1, &client.authority, client.whole_uri()?, false, || {
            body::streams_body(args.text(1)?)?;
            Ok(body)
        })?;
        later(async move {
            let reply = client.sender.start(request).await?;
            let reply = Box::pin(async move { reply.await.map_err(|e| e.to_string()) });
            Ok(Reply::share(wrap(HttpStream::upload(output, reply, Box::new(client)))))
        })
    };
    shiki_host_v2_http_stream_finish => |args| {
        let stream = args.resource::<Stream>(0)?;
        // The rest of the body has the idle timeout of the stream, and the
        // response after it the policy's.
        Work::later(async move {
            let (parts, body) = http_body(&stream)?.finish(policy().timeout()).await?;
            arriving(&parts, body)
        })
    };
    shiki_host_v2_http_stream_listen => |args| listen(args, "Http.stream_listen", None);
    shiki_host_v2_http_stream_accept => |args| {
        let server = args.resource::<Server>(0)?;
        let limits = match server.stream {
            Some(limits) => limits,
            None => {
                let (most, longest) = policy().stream_limits();
                Limits::new(0, 0, most, longest)?
            }
        };
        if let Some(reply) = server.queued(Some(limits))? {
            return Ok(Work::Ready(reply));
        }
        Work::later(limited(async move { server.accept(Some(limits)).await }))
    };
    shiki_host_v2_http_stream_respond => respond_stream;
    shiki_host_v2_http_stream_end => end;
    shiki_host_v2_http_stream_abort => |args| {
        http_body(&*args.resource::<Stream>(0)?)?.abort();
        Ok(Work::Ready(Reply::unit()))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        let caps = ServerCaps {
            max_connections: 32,
            max_h2_streams: 16,
            max_handlers: 32,
            response_timeout_ms: 10_000,
        };
        Server {
            queue: Arc::default(),
            limits: ServerLimits::new(caps),
            policy_max_handlers: caps.max_handlers,
            stopped: AtomicBool::new(false),
            shutdown: watch::channel(false).0,
            hard: Arc::default(),
            listening: watch::channel(true).1,
            inflight: Arc::default(),
            outstanding: Arc::default(),
            driver: AsyncMutex::new(None),
            stream: None,
            event: 0,
        }
    }

    /// Requests that arrive after several tasks saw an empty queue and
    /// before they sleep wake each of them. The lock of the shutdown channel,
    /// which `accept` reads in between, holds the tasks there.
    #[test]
    fn every_arrival_wakes_a_task_that_accepts() {
        const TASKS: usize = 4;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(TASKS + 1)
            .enable_time()
            .build()
            .unwrap();
        let server = Arc::new(server());
        let mut tasks = JoinSet::new();
        let mut replies = vec![];
        server.shutdown.send_if_modified(|_| {
            for _ in 0..TASKS {
                let server = server.clone();
                let accept = async move { server.accept(None).await.unwrap().some };
                tasks.spawn_on(accept, runtime.handle());
            }
            std::thread::sleep(Duration::from_millis(100));
            for _ in 0..TASKS {
                let (reply, wait) = oneshot::channel();
                let (accepted_tx, _accepted_rx) = oneshot::channel();
                assert!(server.queue.push(Pending {
                    version: hyper::Version::HTTP_11,
                    method: Method::GET,
                    target: "/".parse().unwrap(),
                    headers: HeaderMap::new(),
                    body: Content::Whole(Bytes::new()),
                    has_body: false,
                    peer: "127.0.0.1:1234".parse().unwrap(),
                    on_upgrade: None,
                    accepted: accepted_tx,
                    reply,
                }));
                replies.push(wait);
            }
            false
        });
        let accepted = runtime.block_on(async {
            let mut accepted = 0;
            let all = async {
                while let Some(some) = tasks.join_next().await {
                    accepted += usize::from(some.unwrap());
                }
            };
            // `accept` itself gives up after a second.
            let _ = timeout(Duration::from_millis(500), all).await;
            accepted
        });
        assert_eq!(accepted, TASKS);
    }
}
