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
#[cfg(feature = "http3")]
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
        .body(limited_payload(&args[3], limit)?)?;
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
use super::{Control, Policy, sync::handle};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    body::{Bytes, Incoming},
    client::conn::{http1, http2},
};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use std::{
    net::SocketAddr,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{net::TcpStream, sync::Mutex, task::AbortHandle};

type Body = Full<Bytes>;
type Reply = Response<Body>;

enum Sender {
    One(Mutex<http1::SendRequest<Body>>),
    Two(http2::SendRequest<Body>),
}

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
            let (sender, conn) = http2::Builder::new(TokioExecutor::new())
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
                tokio::spawn(conn).abort_handle(),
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

    async fn send(&self, args: &[Value], limit: usize, send_limit: usize) -> Result<Value> {
        if self.closed.load(Ordering::Acquire) {
            return Err("HTTP client closed".into());
        }
        let h2 = matches!(self.sender, Sender::Two(_));
        let req = limited_outgoing_with_host(
            &self.authority,
            args,
            h2.then_some("https"),
            send_limit,
            self.allow_host && !h2,
        )?
        .map(|v| Full::new(Bytes::from(v)));
        let response = match &self.sender {
            Sender::One(lock) => {
                let mut sender = lock.lock().await;
                sender.ready().await?;
                sender.send_request(req).await?
            }
            Sender::Two(sender) => {
                let mut stream = sender.clone();
                stream.ready().await?;
                stream.send_request(req).await?
            }
        };
        let (parts, body) = response.into_parts();
        let body = Limited::new(body, limit)
            .collect()
            .await
            .map_err(|_| "invalid or oversized HTTP response")?
            .to_bytes();
        response_value(Response::from_parts(parts, body.to_vec()))
    }
}

impl Policy {
    async fn web_connect(&self, op: &str, args: &[Value]) -> Result<Client> {
        if op.starts_with("Http.") {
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
        if matches!(op, "Http.respond" | "Http.accept") {
            if ctrl.cancelled() {
                return Err("timeout or cancellation".into());
            }
            if op == "Http.respond" {
                handle::<Exchange>(&args[0]).respond(&args[1..])?;
                return Ok(Value::Lit(Literal::Unit));
            }
            let server = handle::<Server>(&args[0]);
            if let Ok(mut queue) = server.queue.try_lock()
                && server.stop.get().is_none()
                && let Ok(pending) = queue.try_recv()
                && let Some(request) = server.accept_pending(pending)?
            {
                return Ok(request);
            }
        }
        static RUNTIME: OnceLock<std::io::Result<tokio::runtime::Runtime>> = OnceLock::new();
        let runtime = RUNTIME
            .get_or_init(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
            })
            .as_ref()
            .map_err(|e| e.to_string())?;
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
            "Http.listen" | "Https.listen" => {
                let address = text(&args[0]).parse::<SocketAddr>()?;
                let peers = self
                    .http_peers(address)
                    .ok_or_else(|| format!("permission denied: {op}"))?;
                let tls = if op == "Https.listen" {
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
                let mut server = Server::listen(address, peers, tls, limit, self.timeout()).await?;
                server.reply_limit = reply_limit;
                Ok(Value::Handle("HttpServer", Arc::new(server)))
            }
            "Http.accept" => handle::<Server>(&args[0]).accept().await,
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
    sync::{Semaphore, mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_rustls::TlsAcceptor;

/// One request's reply channel and the server's body limit. The request
/// counts as outstanding until it is answered or its exchange is dropped.
struct Exchange(
    std::sync::Mutex<Option<(oneshot::Sender<Reply>, Busy)>>,
    usize,
);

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
        let bytes = limited_payload(&args[2], self.1)?;
        if matches!(status, 204 | 205 | 304) && !bytes.is_empty() {
            return Err("status requires an empty body".into());
        }
        let mut response = Response::builder()
            .status(status as u16)
            .body(Full::new(Bytes::from(bytes)))?;
        *response.headers_mut() = headers(&args[1])?;
        let (reply, _busy) = self
            .0
            .lock()
            .unwrap()
            .take()
            .ok_or("HTTP exchange already answered")?;
        reply
            .send(response)
            .map_err(|_| "HTTP exchange closed".into())
    }
}

struct Pending {
    method: hyper::Method,
    target: hyper::http::uri::PathAndQuery,
    headers: HeaderMap,
    body: Bytes,
    reply: oneshot::Sender<Reply>,
}

pub(crate) fn server_stop(server: &Value) -> Arc<OnceLock<Instant>> {
    handle::<Server>(server).stop.clone()
}

struct Server {
    stop: Arc<OnceLock<Instant>>,
    queue: Mutex<mpsc::Receiver<Pending>>,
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
}

impl Server {
    async fn listen(
        addr: SocketAddr,
        peers: super::network::Peers,
        tls: Option<TlsAcceptor>,
        limit: usize,
        deadline: Duration,
    ) -> Result<Self> {
        let socket = TcpListener::bind(addr).await?;
        let (tx, rx) = mpsc::channel(32);
        let (shutdown, mut stop) = watch::channel(false);
        let (open, listening) = watch::channel(true);
        let inflight = Arc::new(AtomicUsize::new(0));
        let requests = inflight.clone();
        let hard = Arc::new(tokio::sync::Notify::new());
        let closing = hard.clone();
        let driver = tokio::spawn(async move {
            let mut clients = JoinSet::new();
            let slots = Arc::new(Semaphore::new(64));
            loop {
                tokio::select! {
                    biased;
                    _=stop.changed()=>break,
                    Some(_)=clients.join_next()=>{},
                    incoming=socket.accept(), if clients.len()<32=>{
                        let Ok((stream,peer))=incoming else {break};
                        if !peers.allows(peer.ip()) {continue;}
                        let (tx,done,slots,tls)=(tx.clone(),stop.clone(),slots.clone(),tls.clone());
                        let link=Link{tx,slots,inflight:requests.clone()};
                        clients.spawn(async move {
                            if let Some(tls)=tls {
                                let Ok(Ok(stream))=timeout(deadline,tls.accept(stream)).await else {return};
                                let h2=stream.get_ref().1.alpn_protocol()==Some(b"h2");
                                serve(stream,h2,link,done,limit,deadline).await;
                            }else{
                                serve(stream,false,link,done,limit,deadline).await;
                            }
                        });
                    }
                }
            }
            drop(socket);
            drop(tx);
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
        });
        Ok(Self {
            stop: Arc::default(),
            queue: Mutex::new(rx),
            shutdown,
            hard,
            listening,
            inflight,
            outstanding: Arc::default(),
            driver: Mutex::new(Some(driver)),
            reply_limit: LIMIT,
        })
    }

    /// No request is being received, queued or handled any more.
    fn idle(&self) -> bool {
        self.inflight.load(Ordering::SeqCst) == 0 && self.outstanding.load(Ordering::SeqCst) == 0
    }

    async fn accept(&self) -> Result<Value> {
        let mut queue = self.queue.lock().await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        let mut stopping = self.shutdown.subscribe();
        loop {
            // A hard close stops at once. A graceful shutdown keeps handing
            // out requests while any is still on its way; idle keep-alive
            // connections do not hold it up.
            if self.stop.get().is_some() {
                return Err("HTTP server closed".into());
            }
            let pending = if *stopping.borrow_and_update() {
                match queue.try_recv() {
                    Ok(item) => item,
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        return Err("HTTP server closed".into());
                    }
                    Err(mpsc::error::TryRecvError::Empty) => {
                        if self.inflight.load(Ordering::SeqCst) == 0 {
                            return Err("HTTP server closed".into());
                        }
                        if tokio::time::Instant::now() >= deadline {
                            return Ok(Value::none());
                        }
                        let soon =
                            deadline.min(tokio::time::Instant::now() + Duration::from_millis(3));
                        match tokio::time::timeout_at(soon, queue.recv()).await {
                            Ok(Some(item)) => item,
                            Ok(None) => return Err("HTTP server closed".into()),
                            Err(_) => continue,
                        }
                    }
                }
            } else {
                tokio::select! {
                    received = tokio::time::timeout_at(deadline, queue.recv()) => match received {
                        Err(_) => return Ok(Value::none()),
                        Ok(None) => return Err("HTTP server closed".into()),
                        Ok(Some(item)) => item,
                    },
                    // Re-check in shutdown mode instead of waiting out the second.
                    _ = stopping.changed() => continue,
                }
            };
            if let Some(request) = self.accept_pending(pending)? {
                return Ok(request);
            }
        }
    }

    fn accept_pending(&self, pending: Pending) -> Result<Option<Value>> {
        let busy = Busy::new(&self.outstanding);
        if pending.reply.is_closed() {
            return Ok(None);
        }
        let [headers, body] = fields(&pending.headers, &pending.body)?;
        let exchange = Value::Handle(
            "HttpExchange",
            Arc::new(Exchange(
                std::sync::Mutex::new(Some((pending.reply, busy))),
                self.reply_limit,
            )),
        );
        let request = http_tuple([
            exchange,
            Value::Lit(Literal::String(pending.method.as_str().into())),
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
        .body(Full::new(Bytes::new()))
        .unwrap()
}

/// What a connection shares with its server.
#[derive(Clone)]
struct Link {
    tx: mpsc::Sender<Pending>,
    slots: Arc<Semaphore>,
    inflight: Arc<AtomicUsize>,
}

async fn dispatch(request: Request<Incoming>, link: Link, limit: usize) -> Reply {
    // Counted until the reply leaves, also when this future is dropped.
    let _inflight = Busy::new(&link.inflight);
    let Ok(_permit) = link.slots.try_acquire() else {
        return error(503);
    };
    let (parts, body) = request.into_parts();
    if !supported_method(parts.method.as_str()) || parts.headers.contains_key("upgrade") {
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
    let Ok(bytes) = Limited::new(body, limit).collect().await else {
        return error(413);
    };
    let (reply, wait) = oneshot::channel();
    let event = Pending {
        method: parts.method,
        target,
        headers: parts.headers,
        body: bytes.to_bytes(),
        reply,
    };
    if link.tx.try_send(event).is_err() {
        return error(503);
    }
    wait.await.unwrap_or_else(|_| error(500))
}

async fn serve<T>(
    io: T,
    h2: bool,
    link: Link,
    mut stop: watch::Receiver<bool>,
    limit: usize,
    deadline: Duration,
) where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use hyper::server::conn::{http1, http2};
    let service = hyper::service::service_fn(move |req| {
        let event = dispatch(req, link.clone(), limit);
        async move {
            Ok::<_, std::convert::Infallible>(
                timeout(deadline, event)
                    .await
                    .unwrap_or_else(|_| error(504)),
            )
        }
    });
    let io = TokioIo::new(io);
    if h2 {
        let conn = http2::Builder::new(TokioExecutor::new())
            .max_concurrent_streams(16)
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
            .header_read_timeout(deadline)
            .max_buf_size(LIMIT)
            .serve_connection(io, service);
        tokio::pin!(conn);
        tokio::select! {
            _=&mut conn=>{},
            _=stop.changed()=>{conn.as_mut().graceful_shutdown();let _=conn.await;}
        }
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
