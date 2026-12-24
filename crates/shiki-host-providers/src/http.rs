//! `Http`: clients and bounded servers over plain TCP. Connections run on
//! the I/O runtime and never touch a program value: a request waits in a
//! queue until a task accepts it, and its reply travels through a channel.
//! TLS and HTTP/2 enter only through the traits `Sender` and `Secure`.
use crate::{
    exec::{Body as Resource, with},
    host::{
        LIMIT,
        network::{Peers, policy},
    },
    net::{Transport, later, limited},
    op::{Args, Reply, Result, Work, entries},
};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    HeaderMap, Method, Request, Response, Uri,
    body::{Bytes, Incoming},
    client::conn::http1::SendRequest,
    header::{HOST, HeaderName, HeaderValue},
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    collections::VecDeque,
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
    sync::{Mutex as AsyncMutex, Notify, Semaphore, oneshot, watch},
    task::{AbortHandle, JoinHandle, JoinSet},
    time::{Instant, sleep_until, timeout, timeout_at},
};

pub type Body = Full<Bytes>;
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

fn headers_with_host(args: &Args<'_>, i: usize, allow_host: bool) -> Result<HeaderMap> {
    let items = args.items(i)?;
    if items.len() > 200 {
        return Err("too many HTTP headers".into());
    }
    let mut output = HeaderMap::with_capacity(items.len() / 2);
    let mut size = 0;
    for pair in items.as_chunks::<2>().0 {
        size += pair[0].len() + pair[1].len() + 4;
        if size > LIMIT {
            return Err("HTTP headers exceed 64 KiB".into());
        }
        let name = HeaderName::from_bytes(pair[0])?;
        if name.as_str() == "host" {
            if !allow_host {
                return Err("reserved HTTP header".into());
            }
            if output.contains_key(HOST) {
                return Err("duplicate Host header".into());
            }
            output.insert(HOST, validate_host_header(pair[1])?);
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
        output.append(name, HeaderValue::from_bytes(pair[1])?);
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
    Ok(message_with_host(args, at, authority, h2, allow_host)?.map(Full::new))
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
        .body(payload(args, at + 3, policy().send_limit())?)?;
    *request.headers_mut() = headers_with_host(args, at + 2, allow_host && !h2)?;
    if !h2 && !request.headers().contains_key(HOST) {
        let host = HeaderValue::from_str(authority)?;
        request.headers_mut().insert(HOST, host);
    }
    Ok(request)
}

// ---- clients -------------------------------------------------------------

pub trait Sender: Send + Sync {
    fn protocol(&self) -> &'static str;
    fn send(&self, request: Request<Body>) -> Boxed<'_, Result<Response<Incoming>>>;
}

struct One(AsyncMutex<SendRequest<Body>>);

impl Sender for One {
    fn protocol(&self) -> &'static str {
        "HTTP/1.1"
    }
    fn send(&self, request: Request<Body>) -> Boxed<'_, Result<Response<Incoming>>> {
        Box::pin(async move {
            let mut sender = self.0.lock().await;
            sender.ready().await?;
            Ok(sender.send_request(request).await?)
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
        let driver = tokio::spawn(connection).abort_handle();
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

    pub async fn send(&self, request: Request<Body>) -> Result<Reply> {
        let limit = policy().receive_limit();
        let (parts, body) = self.sender.send(request).await?.into_parts();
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
        single(stream, request.body(Full::new(self.body.into()))?).await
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
    fn serve(&self, stream: TcpStream, link: Link, stop: watch::Receiver<bool>) -> Boxed<'_, ()>;
}

struct Pending {
    method: Method,
    target: hyper::http::uri::PathAndQuery,
    headers: HeaderMap,
    body: Bytes,
    reply: oneshot::Sender<Response<Body>>,
}

/// At most 32 requests that no task has accepted. One arrival wakes one
/// accepting task.
#[derive(Default)]
struct Queue {
    items: Mutex<(VecDeque<Pending>, bool)>,
    ready: Notify,
}

impl Queue {
    fn lock(&self) -> std::sync::MutexGuard<'_, (VecDeque<Pending>, bool)> {
        self.items.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn push(&self, item: Pending) -> bool {
        let mut queue = self.lock();
        if queue.1 || queue.0.len() == 32 {
            return false;
        }
        queue.0.push_back(item);
        drop(queue);
        self.ready.notify_one();
        true
    }
    fn pop(&self) -> Option<Pending> {
        self.lock().0.pop_front()
    }
    /// The driver has ended, so nothing arrives any more.
    fn end(&self) {
        self.lock().1 = true;
        self.ready.notify_waiters();
    }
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
struct Exchange {
    reply: Mutex<Option<(oneshot::Sender<Response<Body>>, Busy)>>,
    limit: usize,
}

struct Server {
    queue: Arc<Queue>,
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
    /// Signalled by a hard close: the end of every `Http.while_open`.
    event: u64,
}

impl Drop for Server {
    fn drop(&mut self) {
        // The driver sees that its sender is gone and stops as after a
        // shutdown: open exchanges still finish.
        with(|state| state.release(self.event));
    }
}

const CLOSED: &str = "HTTP server closed";

pub fn listen(args: &Args<'_>, op: &str, secure: Option<Arc<dyn Secure>>) -> Result<Work> {
    let address: SocketAddr = args.text(0)?.parse()?;
    let peers = policy()
        .http_peers(address)
        .ok_or_else(|| format!("permission denied: {op}"))?;
    later(async move {
        let socket = TcpListener::bind(address).await?;
        Ok(Reply::handle(Server::start(socket, peers, secure)))
    })
}

impl Server {
    fn start(socket: TcpListener, peers: Peers, secure: Option<Arc<dyn Secure>>) -> Self {
        let queue = Arc::<Queue>::default();
        let (shutdown, mut stop) = watch::channel(false);
        let (open, listening) = watch::channel(true);
        let inflight = Arc::<AtomicUsize>::default();
        let hard = Arc::<Notify>::default();
        let closing = hard.clone();
        let link = Link {
            queue: queue.clone(),
            slots: Arc::new(Semaphore::new(64)),
            inflight: inflight.clone(),
        };
        let driver = tokio::spawn(async move {
            let mut clients = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = stop.changed() => break,
                    Some(_) = clients.join_next() => {}
                    incoming = socket.accept(), if clients.len() < 32 => {
                        let Ok((stream, peer)) = incoming else { break };
                        if !peers.allows(peer.ip()) {
                            continue;
                        }
                        // A reply is one write, and must not wait for an ACK.
                        let _ = stream.set_nodelay(true);
                        let (link, done) = (link.clone(), stop.clone());
                        let secure = secure.clone();
                        clients.spawn(async move {
                            match secure {
                                Some(tls) => tls.serve(stream, link, done).await,
                                None => serve(Box::new(stream), link, done).await,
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
            stopped: AtomicBool::new(false),
            shutdown,
            hard,
            listening,
            inflight,
            outstanding: Arc::default(),
            driver: AsyncMutex::new(Some(driver)),
            event: with(|state| {
                state.insert(Resource::Event {
                    signalled: false,
                    scopes: vec![],
                    io: false,
                })
            }),
        }
    }

    fn take(&self, item: Pending) -> Option<Reply> {
        let busy = Busy::new(&self.outstanding);
        if item.reply.is_closed() {
            return None;
        }
        // `dispatch` validated the headers and bounded the body.
        let mut reply = Reply::body(item.body);
        reply.push(item.method.as_str().as_bytes());
        reply.push(item.target.as_str().as_bytes());
        fields(&mut reply, &item.headers);
        reply.handle = Some(crate::op::Owned::new(Exchange {
            reply: Mutex::new(Some((item.reply, busy))),
            limit: policy().send_limit(),
        }));
        Some(reply)
    }

    /// A queued request, if there is one and the server is open.
    fn queued(&self) -> Result<Option<Reply>> {
        if self.stopped.load(SeqCst) {
            return Err(CLOSED.into());
        }
        while let Some(item) = self.queue.pop() {
            if let Some(reply) = self.take(item) {
                return Ok(Some(reply));
            }
        }
        Ok(None)
    }

    /// The next request, or None after a second without one.
    async fn accept(&self) -> Result<Reply> {
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut stopping = self.shutdown.subscribe();
        loop {
            let mut until = deadline;
            // Listen before looking: with several accepting tasks, requests
            // that arrive in between would leave one permit for all of them.
            let mut arrival = std::pin::pin!(self.queue.ready.notified());
            arrival.as_mut().enable();
            if let Some(reply) = self.queued()? {
                return Ok(reply);
            }
            if self.queue.lock().1 {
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
        .body(Full::new(body))?;
    *response.headers_mut() = headers(args, 2)?;
    let (reply, _busy) = exchange
        .reply
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .ok_or("HTTP exchange already answered")?;
    reply.send(response).map_err(|_| "HTTP exchange closed")?;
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
    queue: Arc<Queue>,
    slots: Arc<Semaphore>,
    inflight: Arc<AtomicUsize>,
}

pub async fn dispatch(request: Request<Incoming>, link: Link) -> Response<Body> {
    // Counted until the reply leaves, also when this future is dropped.
    let _inflight = Busy::new(&link.inflight);
    let Ok(_permit) = link.slots.try_acquire() else {
        return error(503);
    };
    let (parts, body) = request.into_parts();
    if !supported(parts.method.as_str()) || parts.headers.contains_key("upgrade") {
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
    let body = Limited::new(body, policy().accept_limit()).collect().await;
    let Ok(body) = body else {
        return error(413);
    };
    let (reply, wait) = oneshot::channel();
    if !link.queue.push(Pending {
        method: parts.method,
        target,
        headers: parts.headers,
        body: body.to_bytes(),
        reply,
    }) {
        return error(503);
    }
    wait.await.unwrap_or_else(|_| error(500))
}

/// Every request ends with the policy's deadline.
pub async fn answer(
    request: Request<Incoming>,
    link: Link,
) -> std::result::Result<Response<Body>, std::convert::Infallible> {
    let reply = timeout(policy().timeout(), dispatch(request, link)).await;
    Ok(reply.unwrap_or_else(|_| error(504)))
}

pub async fn serve(stream: Box<dyn Transport>, link: Link, mut stop: watch::Receiver<bool>) {
    let service = hyper::service::service_fn(move |request| answer(request, link.clone()));
    let connection = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(policy().timeout())
        .max_buf_size(LIMIT)
        .serve_connection(TokioIo::new(stream), service);
    tokio::pin!(connection);
    tokio::select! {
        _ = &mut connection => {}
        _ = stop.changed() => {
            connection.as_mut().graceful_shutdown();
            let _ = connection.await;
        }
    }
}

entries! {
    shiki_host_v2_http_get => |args| {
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
    };
    shiki_host_v2_http_request => |args| {
        let target = policy().target("Http.request", args.text(0)?)?;
        let authority = target.to_string();
        let request = outgoing_with_host(args, 1, &authority, false, true)?;
        later(async move {
            let stream = TcpStream::connect(target).await?;
            Client::handshake(Box::new(stream), authority).await?.send(request).await
        })
    };
    shiki_host_v2_http_connect => |args| {
        let target = policy().target("Http.connect", args.text(0)?)?;
        later(async move {
            let stream = TcpStream::connect(target).await?;
            let client = Client::handshake(Box::new(stream), target.to_string())
                .await?
                .with_allow_host();
            Ok(Reply::handle(client))
        })
    };
    shiki_host_v2_http_send => |args| {
        let client = args.resource::<Client>(0)?;
        if client.closed.load(SeqCst) {
            return Err("HTTP client closed".into());
        }
        let h2 = client.protocol() == "HTTP/2";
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
    shiki_host_v2_http_accept => |args| {
        let server = args.resource::<Server>(0)?;
        // Under load the next request is usually queued already.
        if let Some(reply) = server.queued()? {
            return Ok(Work::Ready(reply));
        }
        Work::later(limited(async move { server.accept().await }))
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
        let width = with(|state| state.width(args.task));
        Ok(Work::Ready(Reply::number(width as i64)))
    };
    shiki_host_v2_http_scope => |args| {
        let server = args.resource::<Server>(0)?;
        Ok(Work::Ready(Reply::number(server.event as i64)))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        Server {
            queue: Arc::default(),
            stopped: AtomicBool::new(false),
            shutdown: watch::channel(false).0,
            hard: Arc::default(),
            listening: watch::channel(true).1,
            inflight: Arc::default(),
            outstanding: Arc::default(),
            driver: AsyncMutex::new(None),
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
                let accept = async move { server.accept().await.unwrap().some };
                tasks.spawn_on(accept, runtime.handle());
            }
            std::thread::sleep(Duration::from_millis(100));
            for _ in 0..TASKS {
                let (reply, wait) = oneshot::channel();
                assert!(server.queue.push(Pending {
                    method: Method::GET,
                    target: "/".parse().unwrap(),
                    headers: HeaderMap::new(),
                    body: Bytes::new(),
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
