//! Streamed HTTP bodies (ADR 0383). The interpreter and the native host
//! provider compile this same file, so both apply the same limits, waits and
//! error texts. A body never holds more than the chunk being handed over and
//! what the connection buffers: the peer's flow control reaches the program.
use http_body_util::{BodyExt, Full};
use hyper::{
    Response,
    body::{Body as HttpBody, Bytes, Frame, Incoming, SizeHint},
    http::response::Parts,
};
use std::{
    any::Any,
    collections::VecDeque,
    future::Future,
    io,
    pin::{Pin, pin},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst},
    },
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    sync::{Notify, mpsc},
    time::{Instant, timeout},
};

pub type Fallible<T> = Result<T, String>;
pub type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// What a body keeps alive: a client, or its place in a server's counters.
pub type Guard = Box<dyn Any + Send + Sync>;

/// The largest single write, as for every other stream.
const CHUNK: usize = 65536;
/// How long an aborted connection may still flush what it already took.
const GRACE: Duration = Duration::from_millis(200);

const CLOSED: &str = "stream closed";
const BUSY: &str = "HTTP stream busy";
const IDLE: &str = "HTTP stream idle timeout";
const INTERRUPTED: &str = "HTTP stream interrupted";

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- limits --------------------------------------------------------------

/// The size of one body and the longest wait for one step of it. The two
/// directions of an exchange count separately.
#[derive(Clone, Copy)]
pub struct Limits {
    bytes: u64,
    idle: Duration,
}

impl Limits {
    /// Zero asks for the policy's value, which is also the largest.
    pub fn new(bytes: i64, idle_ms: i64, most: usize, longest: usize) -> Fallible<Self> {
        let pick = |value: i64, most: usize, what: &str| match u64::try_from(value) {
            Ok(0) => Ok(most as u64),
            Ok(n) if n <= most as u64 => Ok(n),
            _ => Err(format!("expected {what} of 0..{most}")),
        };
        Ok(Self {
            bytes: pick(bytes, most, "an HTTP stream limit")?,
            idle: Duration::from_millis(pick(idle_ms, longest, "an HTTP idle timeout")?),
        })
    }

    /// The limits of an upload, and the length it declares (#1128). std.web
    /// packs the two into one argument, so that the operation keeps its
    /// signature: the low half is the limit, which never needs more than 31
    /// bits, and the high half the length plus one. Zero there declares none.
    pub fn upload(
        bytes: i64,
        idle_ms: i64,
        most: usize,
        longest: usize,
    ) -> Fallible<(Self, Option<u64>)> {
        let (bytes, length) = match bytes >> 32 {
            high @ 1.. => (bytes & 0xffff_ffff, Some(high as u64 - 1)),
            _ => (bytes, None),
        };
        let limits = Self::new(bytes, idle_ms, most, longest)?;
        if length.is_some_and(|n| n > limits.bytes) {
            return Err(limits.exceeded());
        }
        Ok((limits, length))
    }

    fn exceeded(&self) -> String {
        format!("HTTP stream exceeds {} bytes", self.bytes)
    }
}

/// The reads of a request body. A server that streams requests answers 504
/// only after a handler was quiet for the policy's timeout. While it reads, it
/// is not quiet: the idle timeout of the stream bounds that wait.
pub struct Activity {
    /// Whether a read is running, and when the last one ended.
    state: Mutex<(bool, Instant)>,
    ended: Notify,
}

impl Activity {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((false, Instant::now())),
            ended: Notify::new(),
        })
    }
    /// Reset the quiet timer when a handler accepts the request from the queue.
    pub fn reset(&self) {
        lock(&self.state).1 = Instant::now();
    }
    /// A stream has one operation at a time, so one flag is enough.
    fn reading(&self) -> Reading<'_> {
        lock(&self.state).0 = true;
        Reading(self)
    }
    /// Resolves `wait` after the last read ended.
    pub async fn quiet(&self, wait: Duration) {
        loop {
            let (reading, last) = *lock(&self.state);
            if reading {
                self.ended.notified().await;
                continue;
            }
            let end = last + wait;
            if Instant::now() >= end {
                return;
            }
            tokio::time::sleep_until(end).await;
        }
    }
}

struct Reading<'a>(&'a Activity);

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        *lock(&self.0.state) = (false, Instant::now());
        self.0.ended.notify_one();
    }
}

/// A GET or HEAD request has no body to stream: HTTP/1.1 would drop the bytes
/// without a word, since these methods carry none unless its length is known.
pub fn streams_body(method: &str) -> Fallible<()> {
    match method {
        "GET" | "HEAD" => Err(format!("HTTP {method} cannot stream a request body")),
        _ => Ok(()),
    }
}

// ---- server limits and WebSocket upgrade validation (ADR 0392) -----------

/// Policy upper bounds for one HTTP/HTTPS server.
#[derive(Clone, Copy)]
pub struct ServerCaps {
    pub max_connections: usize,
    pub max_h2_streams: usize,
    pub max_handlers: usize,
    pub response_timeout_ms: usize,
}

/// Active per-server concurrency and timeout limits, bounded by policy caps.
pub struct ServerLimits {
    max_connections: AtomicUsize,
    max_h2_streams: AtomicUsize,
    max_handlers: AtomicUsize,
    response_timeout_ms: AtomicU64,
    inflight: AtomicUsize,
    pub changed: Notify,
}

pub struct InflightPermit(Arc<ServerLimits>);

impl Drop for InflightPermit {
    fn drop(&mut self) {
        self.0.inflight.fetch_sub(1, SeqCst);
    }
}

impl ServerLimits {
    pub fn new(caps: ServerCaps) -> Arc<Self> {
        Arc::new(Self {
            max_connections: AtomicUsize::new(caps.max_connections),
            max_h2_streams: AtomicUsize::new(caps.max_h2_streams),
            max_handlers: AtomicUsize::new(caps.max_handlers),
            response_timeout_ms: AtomicU64::new(caps.response_timeout_ms as u64),
            inflight: AtomicUsize::new(0),
            changed: Notify::new(),
        })
    }

    /// Validate requested options against policy caps before starting a
    /// listener so no connection can be accepted under unconfigured defaults.
    pub fn from_options(
        limit: i64,
        max_connections: i64,
        max_h2_streams: i64,
        response_timeout_ms: i64,
        caps: ServerCaps,
    ) -> Fallible<(Arc<Self>, usize)> {
        let (handlers, conns, streams, timeout_ms) = Self::validate(
            limit,
            max_connections,
            max_h2_streams,
            response_timeout_ms,
            caps,
        )?;
        let queue_cap = conns.max(handlers).clamp(32, 2048);
        let limits = Arc::new(Self {
            max_connections: AtomicUsize::new(conns),
            max_h2_streams: AtomicUsize::new(streams),
            max_handlers: AtomicUsize::new(handlers),
            response_timeout_ms: AtomicU64::new(timeout_ms as u64),
            inflight: AtomicUsize::new(0),
            changed: Notify::new(),
        });
        Ok((limits, queue_cap))
    }

    fn validate(
        limit: i64,
        max_connections: i64,
        max_h2_streams: i64,
        response_timeout_ms: i64,
        caps: ServerCaps,
    ) -> Fallible<(usize, usize, usize, usize)> {
        let handlers = usize::try_from(limit)
            .ok()
            .filter(|n| (1..=caps.max_handlers).contains(n))
            .ok_or_else(|| format!("expected HTTP max handlers in 1..={}", caps.max_handlers))?;
        let pick = |value: i64, cap: usize, what: &str| match usize::try_from(value) {
            Ok(0) => Ok(cap),
            Ok(n) if n <= cap => Ok(n),
            _ => Err(format!("expected {what} in 1..={cap}")),
        };
        let conns = pick(
            max_connections,
            caps.max_connections,
            "HTTP max connections",
        )?;
        let streams = pick(
            max_h2_streams,
            caps.max_h2_streams,
            "HTTP/2 max concurrent streams",
        )?;
        let timeout_ms = pick(
            response_timeout_ms,
            caps.response_timeout_ms,
            "HTTP response timeout (ms)",
        )?;
        Ok((handlers, conns, streams, timeout_ms))
    }

    pub fn max_connections(&self) -> usize {
        self.max_connections.load(SeqCst)
    }

    pub fn max_h2_streams(&self) -> usize {
        self.max_h2_streams.load(SeqCst)
    }

    pub fn max_handlers(&self) -> usize {
        self.max_handlers.load(SeqCst)
    }

    pub fn response_timeout(&self) -> Duration {
        Duration::from_millis(self.response_timeout_ms.load(SeqCst))
    }

    pub fn max_inflight(&self) -> usize {
        self.max_connections()
            .max(self.max_handlers())
            .max(self.max_h2_streams())
            .saturating_mul(2)
            .clamp(64, 4096)
    }

    pub fn try_acquire_inflight(self: &Arc<Self>) -> Option<InflightPermit> {
        let cap = self.max_inflight();
        self.inflight
            .try_update(SeqCst, SeqCst, |n| (n < cap).then_some(n + 1))
            .ok()?;
        Some(InflightPermit(self.clone()))
    }

    /// Validate all requested values against policy caps before applying any.
    /// Zero for optional fields selects the policy cap; `limit` must be >= 1.
    pub fn configure<T>(
        &self,
        queue: &Queue<T>,
        limit: i64,
        max_connections: i64,
        max_h2_streams: i64,
        response_timeout_ms: i64,
        caps: ServerCaps,
    ) -> Fallible<()> {
        let (handlers, conns, streams, timeout_ms) = Self::validate(
            limit,
            max_connections,
            max_h2_streams,
            response_timeout_ms,
            caps,
        )?;
        self.max_handlers.store(handlers, SeqCst);
        self.max_connections.store(conns, SeqCst);
        self.max_h2_streams.store(streams, SeqCst);
        self.response_timeout_ms.store(timeout_ms as u64, SeqCst);
        queue.set_capacity(conns.max(handlers).clamp(32, 2048));
        self.changed.notify_waiters();
        Ok(())
    }
}

/// Whether a header field contains `token` in a comma-separated token list
/// (ASCII case-insensitive, RFC 9110 §7.8).
pub fn has_header_token(headers: &hyper::HeaderMap, name: &str, token: &str) -> bool {
    headers.get_all(name).iter().any(|value| {
        value.to_str().is_ok_and(|text| {
            text.split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
        })
    })
}

/// RFC 6455 §4.2.1 item 5: base64 encoding of exactly 16 random bytes.
pub fn is_valid_ws_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.len() != 24 || &bytes[22..] != b"==" {
        return false;
    }
    if !bytes[..22]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'+' || *b == b'/')
    {
        return false;
    }
    // 16 bytes = 128 bits = 21*6 + 2 bits; the 4 trailing padding bits of the
    // 22nd base64 digit must be zero (A=0, Q=16, g=32, w=48).
    matches!(bytes[21], b'A' | b'Q' | b'g' | b'w')
}

/// Validates an incoming HTTP request for RFC 6455 WebSocket upgrade and
/// returns the trimmed `Sec-WebSocket-Key` on success.
pub fn validate_ws_upgrade(
    version: hyper::Version,
    method: &hyper::Method,
    headers: &hyper::HeaderMap,
    has_body: bool,
) -> Fallible<String> {
    if version != hyper::Version::HTTP_11 {
        return Err("WebSocket upgrade requires HTTP/1.1".into());
    }
    if *method != hyper::Method::GET {
        return Err("WebSocket upgrade requires GET".into());
    }
    if has_body {
        return Err("WebSocket upgrade request must not have a body".into());
    }
    if !has_header_token(headers, "upgrade", "websocket") {
        return Err("missing or invalid Upgrade: websocket header".into());
    }
    if !has_header_token(headers, "connection", "upgrade") {
        return Err("missing or invalid Connection: Upgrade header".into());
    }
    let mut versions = headers.get_all("sec-websocket-version").iter();
    let version_ok = match (versions.next(), versions.next()) {
        (Some(v), None) => v.to_str().is_ok_and(|s| s.trim() == "13"),
        _ => false,
    };
    if !version_ok {
        return Err("unsupported Sec-WebSocket-Version; expected 13".into());
    }
    let mut keys = headers.get_all("sec-websocket-key").iter();
    let key = match (keys.next(), keys.next()) {
        (Some(v), None) => v
            .to_str()
            .ok()
            .map(str::trim)
            .filter(|s| is_valid_ws_key(s)),
        _ => None,
    }
    .ok_or_else(|| "missing or invalid Sec-WebSocket-Key header".to_owned())?;
    Ok(key.to_owned())
}

// ---- requests of a server ------------------------------------------------

/// Bounded queue of requests that no task has accepted yet (default 32).
/// Accepting tasks wait independently, and one arrival wakes one of them.
pub struct Queue<T> {
    items: Mutex<(VecDeque<T>, bool)>,
    capacity: AtomicUsize,
    pub ready: Notify,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self::with_capacity(32)
    }
}

impl<T> Queue<T> {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            items: Mutex::new((VecDeque::new(), false)),
            capacity: AtomicUsize::new(capacity.max(1)),
            ready: Notify::new(),
        }
    }
    pub fn set_capacity(&self, capacity: usize) {
        self.capacity.store(capacity.max(1), SeqCst);
    }
    pub fn push(&self, item: T) -> bool {
        let cap = self.capacity.load(SeqCst);
        let mut queue = lock(&self.items);
        if queue.1 || queue.0.len() >= cap {
            return false;
        }
        queue.0.push_back(item);
        drop(queue);
        self.ready.notify_one();
        true
    }
    pub fn pop(&self) -> Option<T> {
        lock(&self.items).0.pop_front()
    }
    /// Nothing arrives any more.
    pub fn ended(&self) -> bool {
        lock(&self.items).1
    }
    pub fn end(&self) {
        lock(&self.items).1 = true;
        self.ready.notify_waiters();
    }
    /// Nobody accepts any more: refuse what is queued and what follows.
    pub fn discard(&self) {
        self.end();
        let items = std::mem::take(&mut lock(&self.items).0);
        drop(items);
    }
}

// ---- outgoing bodies -----------------------------------------------------

/// The body of every message this host sends.
pub enum Body {
    Full(Full<Bytes>),
    Stream(Outgoing),
}

impl Default for Body {
    fn default() -> Self {
        Self::from(Bytes::new())
    }
}

impl From<Bytes> for Body {
    fn from(data: Bytes) -> Self {
        Self::Full(Full::new(data))
    }
}

impl HttpBody for Body {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        match self.get_mut() {
            Self::Full(body) => Pin::new(body)
                .poll_frame(cx)
                .map(|frame| frame.map(|f| f.map_err(|never| match never {}))),
            Self::Stream(body) => body.poll(cx),
        }
    }
    fn is_end_stream(&self) -> bool {
        match self {
            Self::Full(body) => body.is_end_stream(),
            Self::Stream(_) => false,
        }
    }
    fn size_hint(&self) -> SizeHint {
        match self {
            Self::Full(body) => body.size_hint(),
            // An exact size makes hyper send content-length, in both versions
            // of HTTP, and no chunks in HTTP/1.1.
            Self::Stream(body) => body
                .owed
                .map_or_else(SizeHint::default, SizeHint::with_exact),
        }
    }
}

#[derive(Default)]
struct Pipe {
    /// The program ended the body. Without it, the end is an abort.
    finished: AtomicBool,
    /// The transport has taken every byte of a declared length. HTTP/1.1
    /// drops the body then, before the program ends it.
    complete: AtomicBool,
    /// Ends the connection or HTTP/2 stream that last polled the body.
    kill: Mutex<Option<Arc<Notify>>>,
}

/// The transport's half of a streamed body.
pub struct Outgoing {
    chunks: mpsc::Receiver<Bytes>,
    pipe: Arc<Pipe>,
    /// What the transport still has to take of a declared length.
    owed: Option<u64>,
    yielded: bool,
    _guard: Option<Guard>,
}

impl Outgoing {
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let _ = KILL.try_with(|kill| {
            let mut slot = lock(&self.pipe.kill);
            if !slot.as_ref().is_some_and(|k| Arc::ptr_eq(k, kill)) {
                *slot = Some(kill.clone());
            }
        });
        if let Some(data) = ready!(self.chunks.poll_recv(cx)) {
            self.yielded = false;
            if let Some(owed) = &mut self.owed {
                *owed -= data.len() as u64;
                self.pipe.complete.store(*owed == 0, SeqCst);
            }
            return Poll::Ready(Some(Ok(Frame::data(data))));
        }
        if self.pipe.finished.load(SeqCst) {
            return Poll::Ready(None);
        }
        if !self.yielded {
            // The chunks before the abort leave first.
            self.yielded = true;
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        // HTTP/1.1 closes the connection before the last chunk marker.
        // HTTP/2 resets the stream.
        Poll::Ready(Some(Err(io::Error::other("HTTP stream aborted"))))
    }
}

/// The program's half. Dropping it before `finish` aborts the message.
pub struct Output {
    chunks: Option<mpsc::Sender<Bytes>>,
    /// The peer asked for no body: count the bytes and send none.
    discard: bool,
    pipe: Arc<Pipe>,
    left: u64,
    /// The declared length, and what the program still has to write of it.
    length: Option<(u64, u64)>,
    limits: Limits,
    _guard: Option<Guard>,
}

/// A streamed body. `sent` lives until the transport is done with it, and
/// `open` until the program is.
pub fn channel(limits: Limits, sent: Option<Guard>, open: Option<Guard>) -> (Output, Body) {
    connect(limits, None, sent, open)
}

/// The body of an upload. With a length, exactly that many bytes complete it.
pub fn upload(limits: Limits, length: Option<u64>) -> (Output, Body) {
    connect(limits, length, None, None)
}

fn connect(
    limits: Limits,
    length: Option<u64>,
    sent: Option<Guard>,
    open: Option<Guard>,
) -> (Output, Body) {
    let (tx, chunks) = mpsc::channel(1);
    let pipe = Arc::new(Pipe {
        complete: AtomicBool::new(length == Some(0)),
        ..Pipe::default()
    });
    let body = Outgoing {
        chunks,
        pipe: pipe.clone(),
        owed: length,
        yielded: false,
        _guard: sent,
    };
    let output = Output {
        chunks: Some(tx),
        discard: false,
        pipe,
        left: limits.bytes,
        length: length.map(|n| (n, n)),
        limits,
        _guard: open,
    };
    (output, Body::Stream(body))
}

/// The writer of an answer to HEAD.
pub fn discard(limits: Limits, open: Option<Guard>) -> Output {
    Output {
        chunks: None,
        discard: true,
        pipe: Arc::default(),
        left: limits.bytes,
        length: None,
        limits,
        _guard: open,
    }
}

impl Output {
    async fn write(&mut self, data: Bytes) -> Fallible<()> {
        let left = self.left.checked_sub(data.len() as u64);
        self.left = left.ok_or_else(|| self.limits.exceeded())?;
        if data.is_empty() || self.discard {
            return Ok(());
        }
        let chunks = self.chunks.as_ref().ok_or(INTERRUPTED)?;
        if let Some((length, owed)) = &mut self.length {
            // Nothing of a chunk that goes past the end is sent.
            *owed = owed
                .checked_sub(data.len() as u64)
                .ok_or_else(|| format!("HTTP stream exceeds {length} bytes"))?;
        }
        match timeout(self.limits.idle, chunks.send(data)).await {
            Err(_) => Err(IDLE.into()),
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => {
                self.chunks = None;
                Err(INTERRUPTED.into())
            }
        }
    }

    /// Returns once the transport has taken every chunk.
    async fn flush(&mut self) -> Fallible<()> {
        if self.discard {
            return Ok(());
        }
        let chunks = self.chunks.as_ref().ok_or(INTERRUPTED)?;
        match timeout(self.limits.idle, chunks.reserve()).await {
            Err(_) => return Err(IDLE.into()),
            Ok(Ok(_)) => return Ok(()),
            Ok(Err(_)) if self.pipe.complete.load(SeqCst) => return Ok(()),
            Ok(Err(_)) => {}
        }
        self.chunks = None;
        Err(INTERRUPTED.into())
    }

    async fn finish(&mut self) -> Fallible<()> {
        if self.pipe.finished.load(SeqCst) {
            return Ok(());
        }
        // The caller drops the body after an error, which aborts the request.
        // After an early answer there is nothing left to abort.
        if self.chunks.is_some()
            && let Some((length, owed @ 1..)) = self.length
        {
            let sent = length - owed;
            return Err(format!("HTTP upload ended after {sent} of {length} bytes"));
        }
        self.flush().await?;
        self.pipe.finished.store(true, SeqCst);
        self.chunks = None;
        Ok(())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // The transport reads the end of the channel as an abort. One that
        // waits for a stuck peer does not look, and is ended after GRACE.
        if self.chunks.take().is_some()
            && let Some(kill) = lock(&self.pipe.kill).take()
        {
            kill.notify_one();
        }
    }
}

tokio::task_local! {
    static KILL: Arc<Notify>;
}

/// Runs a connection, or one HTTP/2 stream, that an aborted body may end.
pub async fn killable<T>(work: impl Future<Output = T>) {
    let kill = Arc::<Notify>::default();
    let end = kill.clone();
    KILL.scope(kill, async move {
        let mut work = pin!(work);
        tokio::select! {
            biased;
            _ = &mut work => {}
            () = end.notified() => {
                let _ = timeout(GRACE, work).await;
            }
        }
    })
    .await;
}

/// Spawns the streams of an HTTP/2 connection.
#[derive(Clone, Copy)]
pub struct Streams;

impl<F> hyper::rt::Executor<F> for Streams
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    fn execute(&self, work: F) {
        tokio::spawn(killable(work));
    }
}

// ---- incoming bodies -----------------------------------------------------

/// How a bounded search for a delimiter ended.
pub enum Scan {
    Found(Vec<u8>),
    End(Vec<u8>),
    Full,
}

/// A received body. Dropping it unread closes an HTTP/1.1 connection and
/// resets only its own stream of HTTP/2.
pub struct Input {
    body: Option<Incoming>,
    ready: Bytes,
    left: u64,
    over: bool,
    limits: Limits,
    activity: Option<Arc<Activity>>,
}

impl Input {
    pub fn new(body: Incoming, limits: Limits, activity: Option<Arc<Activity>>) -> Self {
        Self {
            body: Some(body),
            ready: Bytes::new(),
            left: limits.bytes,
            over: false,
            limits,
            activity,
        }
    }

    /// A body that the server has already received.
    pub fn whole(data: Bytes, limits: Limits) -> Self {
        Self {
            body: None,
            ready: data,
            left: 0,
            over: false,
            limits,
            activity: None,
        }
    }

    /// Waits for data. False at the end of the body.
    async fn fill(&mut self) -> Fallible<bool> {
        if !self.ready.is_empty() {
            return Ok(true);
        }
        if self.over {
            return Err(self.limits.exceeded());
        }
        let Some(body) = &mut self.body else {
            return Ok(false);
        };
        let next = async {
            loop {
                match body.frame().await {
                    None => return Ok(None),
                    Some(Err(_)) => return Err(INTERRUPTED),
                    // Trailers carry nothing for the program.
                    Some(Ok(frame)) => match frame.into_data() {
                        Ok(data) if !data.is_empty() => return Ok(Some(data)),
                        _ => {}
                    },
                }
            }
        };
        let next = timeout(self.limits.idle, next).await.map_err(|_| IDLE)??;
        let Some(mut data) = next else {
            self.body = None;
            return Ok(false);
        };
        if data.len() as u64 > self.left {
            // Everything up to the limit arrives, then the error.
            data.truncate(self.left as usize);
            self.over = true;
            self.body = None;
            if data.is_empty() {
                return Err(self.limits.exceeded());
            }
        }
        self.left -= data.len() as u64;
        self.ready = data;
        Ok(true)
    }

    async fn read(&mut self, size: usize) -> Fallible<Option<Bytes>> {
        let activity = self.activity.clone();
        let _reading = activity.as_ref().map(|a| a.reading());
        if !self.fill().await? {
            return Ok(None);
        }
        Ok(Some(self.ready.split_to(size.min(self.ready.len()))))
    }

    async fn scan(&mut self, delimiter: u8, cap: usize) -> Fallible<Scan> {
        let activity = self.activity.clone();
        let _reading = activity.as_ref().map(|a| a.reading());
        let mut out = Vec::new();
        while self.fill().await? {
            let window = self.ready.len().min(cap - out.len());
            let found = self.ready[..window].iter().position(|&b| b == delimiter);
            out.extend_from_slice(&self.ready.split_to(found.map_or(window, |i| i + 1)));
            if found.is_some() {
                return Ok(Scan::Found(out));
            }
            if out.len() == cap {
                return Ok(Scan::Full);
            }
        }
        Ok(Scan::End(out))
    }
}

// ---- the program's value -------------------------------------------------

/// A request that is still being sent.
struct Upload {
    body: Output,
    reply: Boxed<'static, Fallible<Response<Incoming>>>,
    keep: Guard,
}

enum Side {
    Read(Input),
    Write(Output),
    Upload(Upload),
}

enum Slot {
    Open(Side, Option<Guard>),
    /// One operation at a time holds the body.
    Busy,
    Closed,
}

/// A streamed body as `Io` sees it. An operation that fails or is cancelled
/// halfway leaves an unknown position, so it closes the stream. The program
/// owns this value alone: dropping it drops the body, which aborts a message
/// that is not finished.
pub struct HttpStream(Arc<Core>);

struct Core {
    slot: Mutex<Slot>,
    stop: Notify,
    /// The program ended the body itself, by closing or aborting it.
    ended: AtomicBool,
}

impl Core {
    /// Drops the body, also under a running operation.
    fn clear(&self) {
        let last = std::mem::replace(&mut *lock(&self.slot), Slot::Closed);
        if matches!(last, Slot::Busy) {
            self.stop.notify_one();
        }
        // The body goes away after the lock.
        drop(last);
    }
}

impl Drop for HttpStream {
    fn drop(&mut self) {
        self.0.clear();
    }
}

/// What the exchange of a request keeps of its streamed response. It does
/// not keep the response alive.
pub struct Written(Arc<Core>);

impl Written {
    /// The end of the handler. A response that is still open is reset, never
    /// completed for the program. An error tells that the program did not end
    /// the response itself.
    pub fn end(&self) -> Fallible<()> {
        self.0.clear();
        if self.0.ended.load(SeqCst) {
            Ok(())
        } else {
            Err("HTTP response was not completed".into())
        }
    }
}

struct Lease<'a> {
    stream: &'a Core,
    side: Side,
    keep: Option<Guard>,
}

#[derive(Clone, Copy, PartialEq)]
enum Need {
    Read,
    Write,
    Upload,
    Any,
}

/// Marks the stream closed unless the operation put the body back.
struct Close<'a>(Option<&'a Core>);

impl Drop for Close<'_> {
    fn drop(&mut self) {
        if let Some(stream) = self.0 {
            *lock(&stream.slot) = Slot::Closed;
        }
    }
}

impl HttpStream {
    fn new(side: Side, keep: Option<Guard>) -> Self {
        Self(Arc::new(Core {
            slot: Mutex::new(Slot::Open(side, keep)),
            stop: Notify::new(),
            ended: AtomicBool::new(false),
        }))
    }
    pub fn written(&self) -> Written {
        Written(self.0.clone())
    }
    pub fn reader(input: Input, keep: Option<Guard>) -> Self {
        Self::new(Side::Read(input), keep)
    }
    pub fn writer(output: Output) -> Self {
        Self::new(Side::Write(output), None)
    }
    pub fn upload(
        body: Output,
        reply: Boxed<'static, Fallible<Response<Incoming>>>,
        keep: Guard,
    ) -> Self {
        Self::new(Side::Upload(Upload { body, reply, keep }), None)
    }

    fn take(&self, need: Need) -> Fallible<Lease<'_>> {
        let mut slot = lock(&self.0.slot);
        let refused = match (&*slot, need) {
            (Slot::Closed, _) => Some(CLOSED),
            (Slot::Busy, _) => Some(BUSY),
            (Slot::Open(..), Need::Any)
            | (Slot::Open(Side::Read(_), _), Need::Read)
            | (Slot::Open(Side::Write(_) | Side::Upload(_), _), Need::Write)
            | (Slot::Open(Side::Upload(_), _), Need::Upload) => None,
            (_, Need::Read) => Some("HTTP stream is write-only"),
            (_, Need::Write) => Some("HTTP stream is read-only"),
            (_, Need::Upload) => Some("expected the body of an unfinished HTTP request"),
        };
        if let Some(refused) = refused {
            return Err(refused.into());
        }
        let Slot::Open(side, keep) = std::mem::replace(&mut *slot, Slot::Busy) else {
            unreachable!("checked above")
        };
        Ok(Lease {
            stream: &self.0,
            side,
            keep,
        })
    }

    async fn run<T>(
        &self,
        need: Need,
        work: impl for<'b> FnOnce(&'b mut Side) -> Boxed<'b, Fallible<T>>,
    ) -> Fallible<T> {
        let mut lease = self.take(need)?;
        let mut close = Close(Some(&self.0));
        let result = tokio::select! {
            biased;
            () = self.0.stop.notified() => Err(CLOSED.into()),
            result = work(&mut lease.side) => result,
        };
        // A server may answer before it has read the whole request. Its
        // answer is still there when it stops reading.
        let answered = matches!(&lease.side, Side::Upload(u) if u.body.chunks.is_none());
        if result.is_ok() || answered {
            close.0 = None;
            lease.restore();
        }
        result
    }

    /// At most `size` bytes, or None at the end.
    pub async fn read(&self, size: usize) -> Fallible<Option<Bytes>> {
        self.run(Need::Read, |side| match side {
            Side::Read(input) => Box::pin(input.read(size)),
            _ => unreachable!("checked side"),
        })
        .await
    }

    /// Through `delimiter`, without returning more than `cap` bytes.
    pub async fn scan(&self, delimiter: u8, cap: usize) -> Fallible<Scan> {
        self.run(Need::Read, |side| match side {
            Side::Read(input) => Box::pin(input.scan(delimiter, cap)),
            _ => unreachable!("checked side"),
        })
        .await
    }

    pub async fn write(&self, data: Vec<u8>) -> Fallible<()> {
        if data.len() > CHUNK {
            return Err("write exceeds 64 KiB".into());
        }
        self.run(Need::Write, |side| match side {
            Side::Write(body) | Side::Upload(Upload { body, .. }) => {
                Box::pin(body.write(data.into()))
            }
            Side::Read(_) => unreachable!("checked side"),
        })
        .await
    }

    pub async fn flush(&self) -> Fallible<()> {
        self.run(Need::Write, |side| match side {
            Side::Write(body) | Side::Upload(Upload { body, .. }) => Box::pin(body.flush()),
            Side::Read(_) => unreachable!("checked side"),
        })
        .await
    }

    /// Ends a body that is written, and drops one that is read. Closing
    /// again does nothing. The body of a request keeps its answer.
    pub async fn close(&self) -> Fallible<()> {
        if matches!(*lock(&self.0.slot), Slot::Closed) {
            return Ok(());
        }
        let upload = self
            .run(Need::Any, |side| {
                Box::pin(async move {
                    match side {
                        Side::Read(_) => Ok(false),
                        Side::Write(body) => body.finish().await.map(|()| false),
                        Side::Upload(upload) => upload.body.finish().await.map(|()| true),
                    }
                })
            })
            .await?;
        if !upload {
            self.abort();
        }
        Ok(())
    }

    /// Ends the body of a request and waits for the head of its response. The
    /// peer has the idle timeout to take the rest of the body. `wait` begins
    /// after that.
    pub async fn finish(&self, wait: Duration) -> Fallible<(Parts, Self)> {
        let lease = self.take(Need::Upload)?;
        let _close = Close(Some(&self.0));
        let Side::Upload(mut upload) = lease.side else {
            unreachable!("checked side")
        };
        let limits = upload.body.limits;
        let work = async {
            if upload.body.chunks.is_some() {
                // A failure here may be an early answer as well.
                match upload.body.finish().await {
                    Err(e) if e != INTERRUPTED => return Err(e),
                    _ => {}
                }
            }
            match timeout(wait, &mut upload.reply).await {
                Err(_) => Err("timeout or cancellation".to_owned()),
                Ok(reply) => reply.map_err(|_| INTERRUPTED.to_owned()),
            }
        };
        let response = tokio::select! {
            biased;
            () = self.0.stop.notified() => Err(CLOSED.into()),
            response = work => response,
        }?;
        let (parts, body) = response.into_parts();
        let input = Input::new(body, limits, None);
        Ok((parts, Self::reader(input, Some(upload.keep))))
    }

    /// Drops the body at once, also under a running operation. An unfinished
    /// message is reset and never looks complete.
    pub fn abort(&self) {
        self.0.ended.store(true, SeqCst);
        self.0.clear();
    }
}

impl Lease<'_> {
    fn restore(self) {
        let mut slot = lock(&self.stream.slot);
        // An abort meanwhile wins.
        if matches!(*slot, Slot::Busy) {
            *slot = Slot::Open(self.side, self.keep);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::poll_fn;

    fn run<T>(work: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(work)
    }

    fn limits(idle: u64) -> Limits {
        Limits::new(0, idle as i64, 1 << 20, 60_000).unwrap()
    }

    /// The last chunk may wait for the idle timeout, which is longer here than
    /// the wait for the response that follows it.
    #[test]
    fn the_response_deadline_begins_after_the_body_was_taken() {
        const HEAD: Duration = Duration::from_millis(50);
        for (idle, error) in [(5000, "timeout or cancellation"), (100, IDLE)] {
            run(async {
                let (output, body) = channel(limits(idle), None, None);
                let reply = Box::pin(std::future::pending());
                let stream = HttpStream::upload(output, reply, Box::new(()));
                stream.write(vec![1; 10]).await.unwrap();
                let start = Instant::now();
                let taken = Duration::from_millis(300);
                let peer = async {
                    tokio::time::sleep(taken).await;
                    let mut body = body;
                    while let Some(Ok(_)) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
                    }
                };
                let (result, ()) = tokio::join!(stream.finish(HEAD), peer);
                assert_eq!(result.err().unwrap(), error);
                assert!(start.elapsed() >= taken);
            });
        }
    }

    #[test]
    fn a_length_travels_beside_the_limit() {
        let parse = |bytes| {
            Limits::upload(bytes, 0, 1000, 50).map(|(limits, length)| (limits.bytes, length))
        };
        let packed = |limit: i64, length: i64| limit | (length + 1) << 32;
        assert_eq!(parse(0), Ok((1000, None)));
        assert_eq!(parse(7), Ok((7, None)));
        assert_eq!(parse(packed(0, 0)), Ok((1000, Some(0))));
        assert_eq!(parse(packed(7, 7)), Ok((7, Some(7))));
        assert_eq!(
            parse(packed(7, 8)),
            Err("HTTP stream exceeds 7 bytes".into())
        );
        assert_eq!(
            parse(packed(0, (1 << 30) + 1)),
            Err("HTTP stream exceeds 1000 bytes".into())
        );
        for bad in [-1, i64::MIN, 1001, packed(1001, 1)] {
            let error = parse(bad).unwrap_err();
            assert_eq!(error, "expected an HTTP stream limit of 0..1000");
        }
    }

    /// Exactly the declared bytes complete an upload. More are not sent, and
    /// fewer abort it. The transport may drop a complete body early.
    #[test]
    fn a_declared_length_is_exact() {
        for (length, writes, closing, error) in [
            (4, vec![2, 2], true, None),
            (4, vec![2, 2], false, None),
            (0, vec![], true, None),
            (0, vec![1], true, Some("HTTP stream exceeds 0 bytes")),
            (4, vec![2, 3], true, Some("HTTP stream exceeds 4 bytes")),
            (4, vec![2, 2, 1], false, Some("HTTP stream exceeds 4 bytes")),
            (
                4,
                vec![2, 1],
                true,
                Some("HTTP upload ended after 3 of 4 bytes"),
            ),
            (
                4,
                vec![],
                false,
                Some("HTTP upload ended after 0 of 4 bytes"),
            ),
        ] {
            run(async {
                let (output, mut body) = upload(limits(1000), Some(length));
                assert_eq!(body.size_hint().exact(), Some(length));
                assert!(!body.is_end_stream());
                let reply = Box::pin(std::future::pending());
                let stream = HttpStream::upload(output, reply, Box::new(()));
                let program = async {
                    for &size in &writes {
                        stream.write(vec![1; size]).await?;
                        stream.flush().await?;
                    }
                    stream.close().await
                };
                // Like HTTP/1.1 (`early`), or like HTTP/2.
                let early = closing;
                let peer = async {
                    let mut got = 0;
                    let end = loop {
                        if early && got == length {
                            break Ok(());
                        }
                        match poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
                            Some(Ok(frame)) => got += frame.into_data().unwrap().len() as u64,
                            Some(Err(_)) => break Err(()),
                            None => break Ok(()),
                        }
                    };
                    drop(body);
                    (got, end)
                };
                let program = async {
                    let result = program.await;
                    if result.is_err() {
                        // The failure closed the stream.
                        assert_eq!(stream.write(vec![1]).await.unwrap_err(), CLOSED);
                    }
                    result
                };
                let (result, (got, end)) = tokio::join!(program, peer);
                assert_eq!(result.err().as_deref(), error);
                assert!(got <= length);
                if error.is_none() {
                    assert_eq!((got, end), (length, Ok(())));
                } else if got < length || !early {
                    assert_eq!(end, Err(()), "{length} {writes:?}");
                }
            });
        }
    }

    /// A running read holds the deadline of the handler back, and its end
    /// starts the deadline again.
    #[test]
    fn a_reading_handler_is_not_quiet() {
        const WAIT: Duration = Duration::from_millis(100);
        run(async {
            let activity = Activity::new();
            let start = Instant::now();
            let read = async {
                let _reading = activity.reading();
                tokio::time::sleep(WAIT * 3).await;
            };
            tokio::join!(activity.quiet(WAIT), read);
            assert!(start.elapsed() >= WAIT * 4);
        });
    }

    /// The exchange knows its response without keeping it open.
    #[test]
    fn only_the_program_keeps_a_response_open() {
        run(async {
            for ending in ["drop", "close", "abort", "none"] {
                let open = Arc::new(());
                let (output, body) = channel(limits(1000), None, Some(Box::new(open.clone())));
                let mut stream = Some(HttpStream::writer(output));
                let written = stream.as_ref().unwrap().written();
                match ending {
                    "drop" => stream = None,
                    "close" => stream.as_ref().unwrap().close().await.unwrap(),
                    "abort" => stream.as_ref().unwrap().abort(),
                    _ => assert_eq!(Arc::strong_count(&open), 2),
                }
                if ending != "none" {
                    assert_eq!(Arc::strong_count(&open), 1, "{ending}");
                }
                let own = matches!(ending, "close" | "abort");
                assert_eq!(written.end().is_ok(), own, "{ending}");
                assert_eq!(Arc::strong_count(&open), 1, "{ending}");
                let mut body = body;
                let last = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await;
                assert_eq!(last.is_none(), ending == "close", "{ending}");
                drop(stream);
            }
        });
    }

    #[test]
    fn websocket_key_and_upgrade_validation_enforce_rfc6455() {
        use hyper::{HeaderMap, Method, Version, header::HeaderValue};
        // Standard 16-byte base64 key from RFC 6455 §1.3 example.
        assert!(is_valid_ws_key("dGhlIHNhbXBsZSBub25jZQ=="));
        // Wrong length, missing padding, bad chars, or non-zero trailing pad bits.
        for bad in [
            "",
            "short==",
            "dGhlIHNhbXBsZSBub25jZQ=",
            "dGhlIHNhbXBsZSBub25jZR==", // 'R' has non-zero low 4 bits
            "dGhlIHNhbXBsZSBub25jZ===",
            "dGhlIHNhbXBsZSBub25jZ!==",
        ] {
            assert!(!is_valid_ws_key(bad), "should reject {bad:?}");
        }

        let valid_headers = || {
            let mut h = HeaderMap::new();
            h.insert("upgrade", HeaderValue::from_static("WebSocket"));
            h.insert(
                "connection",
                HeaderValue::from_static("keep-alive, Upgrade"),
            );
            h.insert("sec-websocket-version", HeaderValue::from_static("13"));
            h.insert(
                "sec-websocket-key",
                HeaderValue::from_static("dGhlIHNhbXBsZSBub25jZQ=="),
            );
            h
        };
        assert_eq!(
            validate_ws_upgrade(Version::HTTP_11, &Method::GET, &valid_headers(), false).unwrap(),
            "dGhlIHNhbXBsZSBub25jZQ=="
        );
        assert!(
            validate_ws_upgrade(Version::HTTP_2, &Method::GET, &valid_headers(), false)
                .unwrap_err()
                .contains("HTTP/1.1")
        );
        assert!(
            validate_ws_upgrade(Version::HTTP_11, &Method::POST, &valid_headers(), false)
                .unwrap_err()
                .contains("GET")
        );
        assert!(
            validate_ws_upgrade(Version::HTTP_11, &Method::GET, &valid_headers(), true)
                .unwrap_err()
                .contains("body")
        );
        let mut wrong_ver = valid_headers();
        wrong_ver.insert("sec-websocket-version", HeaderValue::from_static("12"));
        assert!(
            validate_ws_upgrade(Version::HTTP_11, &Method::GET, &wrong_ver, false)
                .unwrap_err()
                .contains("13")
        );
    }

    #[test]
    fn server_limits_validate_fail_closed_and_update_atomically() {
        let caps = ServerCaps {
            max_connections: 64,
            max_h2_streams: 32,
            max_handlers: 48,
            response_timeout_ms: 20_000,
        };
        let limits = ServerLimits::new(caps);
        let queue = Queue::<()>::default();
        assert_eq!(limits.max_connections(), 64);
        assert_eq!(limits.max_h2_streams(), 32);
        assert_eq!(limits.max_handlers(), 48);
        assert_eq!(limits.response_timeout(), Duration::from_millis(20_000));

        // Out-of-bounds must fail without mutating existing values.
        assert!(limits.configure(&queue, 0, 10, 8, 500, caps).is_err());
        assert!(limits.configure(&queue, 49, 10, 8, 500, caps).is_err());
        assert!(limits.configure(&queue, 8, 65, 8, 500, caps).is_err());
        assert!(limits.configure(&queue, 8, -1, 8, 500, caps).is_err());
        assert!(limits.configure(&queue, 8, 10, 33, 500, caps).is_err());
        assert!(limits.configure(&queue, 8, 10, 8, 20_001, caps).is_err());
        assert_eq!(limits.max_connections(), 64);

        limits.configure(&queue, 12, 20, 4, 1500, caps).unwrap();
        assert_eq!(limits.max_handlers(), 12);
        assert_eq!(limits.max_connections(), 20);
        assert_eq!(limits.max_h2_streams(), 4);
        assert_eq!(limits.response_timeout(), Duration::from_millis(1500));

        // 0 resets optional fields to policy cap.
        limits.configure(&queue, 48, 0, 0, 0, caps).unwrap();
        assert_eq!(limits.max_connections(), 64);
        assert_eq!(limits.max_h2_streams(), 32);
        assert_eq!(limits.response_timeout(), Duration::from_millis(20_000));
    }
}
