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

// ---- requests of a server ------------------------------------------------

/// At most 32 requests that no task has accepted. Accepting tasks wait
/// independently, and one arrival wakes one of them.
pub struct Queue<T> {
    items: Mutex<(VecDeque<T>, bool)>,
    pub ready: Notify,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self {
            items: Mutex::new((VecDeque::new(), false)),
            ready: Notify::new(),
        }
    }
}

impl<T> Queue<T> {
    pub fn push(&self, item: T) -> bool {
        let mut queue = lock(&self.items);
        if queue.1 || queue.0.len() == 32 {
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
}
