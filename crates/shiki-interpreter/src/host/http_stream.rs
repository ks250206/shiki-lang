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
    future::Future,
    io,
    pin::{Pin, pin},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering::SeqCst},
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

    fn exceeded(&self) -> String {
        format!("HTTP stream exceeds {} bytes", self.bytes)
    }
}

/// When a request body last made progress. A server that streams requests
/// answers 504 only after a handler was quiet for the policy's timeout.
pub struct Activity(Mutex<Instant>);

impl Activity {
    pub fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Instant::now())))
    }
    /// Resolves `wait` after the last progress.
    pub async fn quiet(&self, wait: Duration) {
        loop {
            let end = *lock(&self.0) + wait;
            if Instant::now() >= end {
                return;
            }
            tokio::time::sleep_until(end).await;
        }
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
            Self::Stream(_) => SizeHint::default(),
        }
    }
}

#[derive(Default)]
struct Pipe {
    /// The program ended the body. Without it, the end is an abort.
    finished: AtomicBool,
    /// Ends the connection or HTTP/2 stream that last polled the body.
    kill: Mutex<Option<Arc<Notify>>>,
}

/// The transport's half of a streamed body.
pub struct Outgoing {
    chunks: mpsc::Receiver<Bytes>,
    pipe: Arc<Pipe>,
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
    limits: Limits,
    _guard: Option<Guard>,
}

/// A streamed body. `sent` lives until the transport is done with it, and
/// `open` until the program is.
pub fn channel(limits: Limits, sent: Option<Guard>, open: Option<Guard>) -> (Output, Body) {
    let (tx, chunks) = mpsc::channel(1);
    let pipe = Arc::<Pipe>::default();
    let body = Outgoing {
        chunks,
        pipe: pipe.clone(),
        yielded: false,
        _guard: sent,
    };
    let output = Output {
        chunks: Some(tx),
        discard: false,
        pipe,
        left: limits.bytes,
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
            Ok(Err(_)) => {}
        }
        self.chunks = None;
        Err(INTERRUPTED.into())
    }

    async fn finish(&mut self) -> Fallible<()> {
        if self.pipe.finished.load(SeqCst) {
            return Ok(());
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
        if let Some(activity) = &self.activity {
            *lock(&activity.0) = Instant::now();
        }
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
        if !self.fill().await? {
            return Ok(None);
        }
        Ok(Some(self.ready.split_to(size.min(self.ready.len()))))
    }

    async fn scan(&mut self, delimiter: u8, cap: usize) -> Fallible<Scan> {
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
/// halfway leaves an unknown position, so it closes the stream.
pub struct HttpStream {
    slot: Mutex<Slot>,
    stop: Notify,
}

struct Lease<'a> {
    stream: &'a HttpStream,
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
struct Close<'a>(Option<&'a HttpStream>);

impl Drop for Close<'_> {
    fn drop(&mut self) {
        if let Some(stream) = self.0 {
            *lock(&stream.slot) = Slot::Closed;
        }
    }
}

impl HttpStream {
    fn new(side: Side, keep: Option<Guard>) -> Self {
        Self {
            slot: Mutex::new(Slot::Open(side, keep)),
            stop: Notify::new(),
        }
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
        let mut slot = lock(&self.slot);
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
            stream: self,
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
        let mut close = Close(Some(self));
        let result = tokio::select! {
            biased;
            () = self.stop.notified() => Err(CLOSED.into()),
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
        if matches!(*lock(&self.slot), Slot::Closed) {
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

    /// Ends the body of a request and waits for the head of its response.
    pub async fn finish(&self) -> Fallible<(Parts, Self)> {
        let lease = self.take(Need::Upload)?;
        let _close = Close(Some(self));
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
            (&mut upload.reply)
                .await
                .map_err(|_| INTERRUPTED.to_owned())
        };
        let response = tokio::select! {
            biased;
            () = self.stop.notified() => Err(CLOSED.into()),
            response = work => response,
        }?;
        let (parts, body) = response.into_parts();
        let input = Input::new(body, limits, None);
        Ok((parts, Self::reader(input, Some(upload.keep))))
    }

    /// Drops the body at once, also under a running operation. An unfinished
    /// message is reset and never looks complete.
    pub fn abort(&self) {
        let last = std::mem::replace(&mut *lock(&self.slot), Slot::Closed);
        if matches!(last, Slot::Busy) {
            self.stop.notify_one();
        }
        // The body goes away after the lock.
        drop(last);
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
