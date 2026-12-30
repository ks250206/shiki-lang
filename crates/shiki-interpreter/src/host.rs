//! Host operations for the native interpreter. An effect annotation never grants access.
use crate::{codec::Shape, value::Value};
mod ai;
mod bound;
mod c;
mod cli;
mod database;
pub(crate) mod db;
pub use db::{Statements, approve_statement};
mod eventstore;
mod files;
mod gc;
mod http_stream;
mod io;
mod jobs;
pub(crate) use io::stdout as io_stdout;
pub(crate) use stream::wraps;
mod network;
pub use network::https_key;
mod process;
mod rpc;
mod serial;
mod stream;
mod structured;
mod sync;
mod system;
pub(crate) use sync::{Cell, child_task_chain, current_task_chain, with_task_chain};
mod web;
pub(crate) use system::requeue as requeue_signal;
pub(crate) use web::{operation as web_operation, server_max_handlers, server_stop};
mod webrtc;
mod websocket;
pub(crate) mod wit;
use bound::Bound;
use files::Files;
use serde::Deserialize;
use shiki_syntax::{Fallible, Literal, Span};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const LIMIT: usize = 65536;
/// Open AI streams of one policy.
const AI_STREAMS: usize = crate::check::MAX_TASKS;
type Error = Box<dyn std::error::Error>;
type Result<T> = std::result::Result<T, Error>;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    read_root: Option<PathBuf>,
    create_root: Option<PathBuf>,
    modify_root: Option<PathBuf>,
    /// One root for every file operation and the operations it allows (ADR 0068).
    #[serde(rename = "files")]
    file_grant: Option<files::Grant>,
    file_limit: Bound<{ files::TEXT_LIMIT }, { 64 * 1024 * 1024 }>,
    #[serde(skip)]
    files: Files,
    #[serde(skip)]
    arguments: Vec<String>,
    serial_ports: Vec<String>,
    environment: Vec<String>,
    /// Host facts readable through Sys (ADR 0081).
    system: system::Facts,
    /// Signals the program may intercept with Signal.listen/next (ADR 0081).
    signals: system::Signals,
    random: bool,
    // Omitted policies retain the interpreter’s historical clock access.
    clock: Option<bool>,
    #[serde(skip)]
    input: Option<String>,
    #[serde(skip)]
    cli_input: cli::Input,
    #[serde(skip)]
    stderr: bool,
    #[serde(skip)]
    websocket_slots: OnceLock<Arc<tokio::sync::Semaphore>>,
    network: Vec<SocketAddr>,
    /// HTTPS servers by name, whose addresses the host resolves (ADR 0472).
    https_hosts: network::HttpsHosts,
    http3: Vec<SocketAddr>,
    // Separate from network/listen: a grant covers exactly one ordered UDP pair.
    webrtc: Vec<[SocketAddr; 2]>,
    /// UDP bind addresses and the peers each socket may use (ADR 0082).
    udp: network::UdpGrants,
    dns: Vec<String>,
    listen: Vec<SocketAddr>,
    http_clients: network::HttpClients,
    /// Addresses for `Tcp.listen`, their clients and connections (ADR 0377).
    tcp_listen: network::TcpListeners,
    #[serde(skip)]
    tcp_listeners: OnceLock<Arc<tokio::sync::Semaphore>>,
    tls: Vec<network::Endpoint>,
    /// SMTP submission servers, their security and credential sources (ADR 0076).
    smtp: Vec<network::SmtpGrant>,
    tls_listen: Vec<network::Identity>,
    ai: Option<ai::Service>,
    ai_embed: Option<ai::Service>,
    ai_rerank: Option<ai::Service>,
    ai_stream: Option<ai::Streaming>,
    ai_tools: Option<ai::Tools>,
    processes: Vec<Vec<String>>,
    spawns: Vec<process::Grant>,
    /// Long-running children: directories that may vary, output files and a
    /// deadline of their own (ADR 0376).
    starts: Vec<jobs::Grant>,
    timeout_ms: Bound<10_000, 600_000>,
    receive_limit: Bound<LIMIT, 524_288>,
    /// HTTP server request and reply bodies, and client request bodies (ADR
    /// 0069). Bodies are held as Array[Int], 8 bytes per byte, so the cap is
    /// 1 MiB. Without it the server receives up to receive_limit and sends,
    /// like the client, up to 64 KiB, as before.
    body_limit: Option<Bound<LIMIT, 1_048_576>>,
    /// The size of one streamed HTTP body, which is never held as a whole
    /// (ADR 0383).
    stream_limit: Bound<{ 64 << 20 }, { 1 << 30 }>,
    /// The longest wait for one step of a streamed HTTP body.
    idle_timeout_ms: Bound<30_000, 600_000>,
    /// Max concurrent TCP connections per HTTP/HTTPS server (ADR 0392).
    http_max_connections: Bound<32, 1024>,
    /// Max concurrent HTTP/2 streams per connection (ADR 0392).
    http_max_h2_streams: Bound<16, 256>,
    /// Max concurrent handler tasks per HTTP serving loop (ADR 0392).
    http_max_handlers: Bound<32, 256>,
    /// Max accept-to-respond deadline in ms (ADR 0392). Defaults to timeout_ms.
    http_response_timeout_ms: Option<Bound<10_000, 600_000>>,
    sqlite: bool,
    event_store: Option<PathBuf>,
    database: Option<database::Database>,
    /// Named databases, their drivers and approved statements (ADR 0102).
    databases: std::collections::BTreeMap<String, db::Grant>,
    c_abs: bool,
    c_functions: std::collections::BTreeMap<String, c::Grant>,
    wit: Option<PathBuf>,
    wit_modules: std::collections::BTreeMap<String, wit::Grant>,
    #[serde(skip)]
    pub(crate) wit_sessions: wit::Sessions,
}

#[derive(Clone, Default)]
pub(super) struct Control {
    /// Spans that emitted `SHK-R011` (`true` = `Cli.exit`, `false` = `Cli.parse` usage).
    pub cli_status: Arc<std::sync::Mutex<std::collections::HashMap<Span, bool>>>,
    pub host_timeout: Option<Duration>,
    /// The verified bundled std.html.render declaration, shared by task workers.
    pub html_render: Option<Span>,
    pub profile: Option<crate::eval::Profile>,
    pub debugger: Option<crate::eval::Debugger>,
    /// Line-coverage probes of `shiki test --coverage-lcov` (ADR 0087).
    pub coverage: Option<crate::testing::Probes>,
    pub ready: Arc<tokio::sync::Notify>,
    pub storage: Arc<std::sync::Mutex<sync::Graph>>,
    pub groups: Vec<Scope>,
    pub deadlines: Vec<Deadline>,
    pub clock_depth: usize,
    pub cleaning: Option<Cleanup>,
    /// The program just received the result of a C call (ADR 0375). It may
    /// hold a C object without a `defer` yet, so expressions do not check for
    /// cancellation until a loop iteration, a call or another await.
    pub held: bool,
    /// Temporary entries of this execution, shared by its tasks (ADR 0081).
    pub temporaries: files::Temporaries,
    /// Child handles of this execution, shared by its tasks (ADR 0376).
    pub jobs: jobs::Jobs,
    /// Runnable-task accounting for deadlock detection and the policy's
    /// wait limit for Channel, Mutex, Semaphore and Task.sleep (ADR 0136).
    pub waits: Arc<Waits>,
    /// Task group worker budget; 0 selects crate::check::MAX_TASKS (32).
    pub task_limit: usize,
}

/// A task group around the current task, or the wait for a server.
#[derive(Clone)]
pub(super) struct Scope {
    pub stop: Arc<OnceLock<Instant>>,
    pub width: usize,
    /// The task ended with a value. A later stop is not meant for what it
    /// returned.
    pub left: Arc<std::sync::atomic::AtomicBool>,
    /// The place of this branch in a `Task.select`.
    turn: Option<Arc<Turn>>,
}

impl Scope {
    pub fn new(stop: Arc<OnceLock<Instant>>, width: usize) -> Self {
        Self {
            stop,
            width,
            left: Arc::default(),
            turn: None,
        }
    }

    pub fn with_turn(mut self, turn: Arc<Turn>) -> Self {
        self.turn = Some(turn);
        self
    }

    pub fn leave(&self) {
        self.left.store(true, std::sync::atomic::Ordering::Release);
    }

    fn stopped(&self) -> Option<Instant> {
        let left = self.left.load(std::sync::atomic::Ordering::Acquire);
        self.stop.get().copied().filter(|_| !left)
    }
}

/// The branches of a `Task.select` start in argument order (ADR 0462): each one
/// starts once the branch before it has ended, begun its first wait or run for
/// long. A branch that ends without a wait therefore wins over all later ones,
/// however the threads are scheduled.
#[derive(Default)]
pub(super) struct Turns {
    /// The number of branches that may have started.
    open: std::sync::Mutex<usize>,
    opened: std::sync::Condvar,
}

impl Turns {
    fn state(&self) -> std::sync::MutexGuard<'_, usize> {
        self.open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn open(&self, count: usize) {
        let mut open = self.state();
        *open = open.saturating_add(count);
        self.opened.notify_all();
    }

    /// Let every branch start, when the group cannot run.
    pub fn open_all(&self) {
        self.open(usize::MAX);
    }

    /// Block until `index` branches have passed their turn.
    pub fn wait(&self, index: usize) {
        let mut open = self.state();
        while *open < index {
            open = self
                .opened
                .wait(open)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

/// The turn of one branch, which it passes on once.
pub(super) struct Turn {
    turns: Arc<Turns>,
    passed: std::sync::atomic::AtomicBool,
    steps: std::sync::atomic::AtomicU32,
}

impl Turn {
    /// Checks for cancellation after which a branch that has not waited lets
    /// the next one start. An endless loop must not keep the others from
    /// running, and a count does not depend on the load of the machine.
    const STEPS: u32 = 1 << 16;

    pub fn new(turns: Arc<Turns>) -> Arc<Self> {
        Arc::new(Self {
            turns,
            passed: Default::default(),
            steps: Default::default(),
        })
    }

    pub fn pass(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        if !self.passed.swap(true, Relaxed) {
            self.turns.open(1);
        }
    }

    fn step(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        if !self.passed.load(Relaxed) && self.steps.fetch_add(1, Relaxed) >= Self::STEPS {
            self.pass();
        }
    }
}

/// Tasks that can still make progress (ADR 0136). Every worker thread of a
/// task group counts as runnable until it finishes. A thread counts as
/// blocked only while it waits for a channel, a lock or its children and has
/// seen every change since it last checked: any completed channel or lock
/// operation and any finished worker uncounts all waiters until they check
/// again, so a woken waiter that has not run yet is never taken for a stuck
/// one. When every thread is blocked, waiters report a deadlock instead of
/// waiting for the policy timeout. Waits bounded by Task.timeout, Task.sleep
/// and host I/O never count as blocked.
pub(super) struct Waits {
    pub limit: Duration,
    state: std::sync::Mutex<WaitState>,
    finished: std::sync::Condvar,
    changed: tokio::sync::Notify,
}

#[derive(Default)]
struct WaitState {
    workers: usize,
    blocked: usize,
    generation: u64,
    // A decision belongs to all waits in this generation. The first task
    // to unwind may unlock a semaphore before its peers run (ADR 0442).
    decision: Option<Arc<OnceLock<()>>>,
}

impl Default for Waits {
    fn default() -> Self {
        Self::new(Duration::from_secs(10))
    }
}

/// A waiter counted as blocked at one generation; dropping it uncounts the
/// waiter unless a later change already did.
pub(super) struct Blocked<'a> {
    waits: &'a Waits,
    generation: u64,
    decision: Arc<OnceLock<()>>,
}

impl Blocked<'_> {
    fn deadlocked(&self) -> bool {
        self.decision.get().is_some()
    }
}

impl Drop for Blocked<'_> {
    fn drop(&mut self) {
        let mut state = self.waits.state();
        if state.generation == self.generation {
            state.blocked -= 1;
        }
    }
}

pub(super) const DEADLOCK: &str = "deadlock: every task is waiting on a channel or lock";

impl Waits {
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            state: Default::default(),
            finished: Default::default(),
            changed: Default::default(),
        }
    }
    fn state(&self) -> std::sync::MutexGuard<'_, WaitState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub fn spawned(&self) {
        self.state().workers += 1;
    }
    pub fn finished(&self) {
        self.state().workers -= 1;
        self.progress();
    }
    /// The current generation; read it before checking whether to wait.
    pub fn generation(&self) -> u64 {
        self.state().generation
    }
    /// Resolve on the next change. Create it before reading the generation.
    pub fn changed(&self) -> tokio::sync::futures::Notified<'_> {
        self.changed.notified()
    }
    /// Count the caller as blocked unless something changed since `seen`.
    pub fn blocked(&self, seen: u64) -> Option<Blocked<'_>> {
        let mut state = self.state();
        if state.generation != seen {
            return None;
        }
        state.blocked += 1;
        Some(Blocked {
            waits: self,
            generation: seen,
            decision: state.decision.get_or_insert_default().clone(),
        })
    }
    /// A channel or lock operation completed or a worker finished: every
    /// waiter must check again before it counts as blocked.
    pub fn progress(&self) {
        self.advance(self.state());
    }
    fn advance(&self, mut state: std::sync::MutexGuard<'_, WaitState>) {
        state.generation += 1;
        state.blocked = 0;
        state.decision = None;
        drop(state);
        self.finished.notify_all();
        self.changed.notify_waiters();
    }
    /// Block the calling thread, counted as blocked, until `done` holds.
    /// `done` must become true before the change that announces it.
    pub fn wait_until(&self, done: impl Fn() -> bool) {
        let mut state = self.state();
        let mut counted = None;
        while !done() {
            if counted != Some(state.generation) {
                state.blocked += 1;
                counted = Some(state.generation);
            }
            state = self
                .finished
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if counted == Some(state.generation) {
            state.blocked -= 1;
        }
    }
    fn decide_deadlock(&self, generation: u64) -> bool {
        let state = self.state();
        if state.generation != generation || state.blocked <= state.workers {
            return false;
        }
        // Publish before anyone can release a permit or advance generation.
        if let Some(decision) = &state.decision {
            let _ = decision.set(());
        }
        // A retry, even on the same thread, gets a fresh decision.
        self.advance(state);
        true
    }
    /// Resolve once every thread has been blocked, with no change, for
    /// 200 ms. The accounting is exact; the window only debounces it.
    pub async fn deadlock(&self) {
        let mut since: Option<(u64, tokio::time::Instant)> = None;
        loop {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let stalled = {
                let state = self.state();
                (state.blocked > state.workers).then_some(state.generation)
            };
            since = match (stalled, since) {
                (Some(generation), Some((seen, at))) if generation == seen => {
                    if at.elapsed() >= Duration::from_millis(200) && self.decide_deadlock(seen) {
                        return;
                    }
                    Some((seen, at))
                }
                (Some(generation), _) => Some((generation, tokio::time::Instant::now())),
                (None, _) => None,
            };
        }
    }
}

#[test]
fn deadlock_decision_survives_the_first_waiters_cleanup() {
    let waits = Waits::default();
    waits.spawned();
    let generation = waits.generation();
    let owner = waits.blocked(generation).unwrap();
    assert!(!waits.decide_deadlock(generation));
    let waiter = waits.blocked(generation).unwrap();
    assert!(waits.decide_deadlock(generation));
    assert!(owner.deadlocked());
    assert!(waits.blocked(generation).is_none());
    drop(owner);
    waits.progress(); // The owner releases its permit before the waiter polls.
    assert!(waiter.deadlocked());
    let retry = waits.blocked(waits.generation()).unwrap();
    assert!(!retry.deadlocked());
    assert!(!waits.decide_deadlock(generation));
}

// Cancellation belongs to the timeout or task group, not to any particular
// defer. Workers and host callbacks observe the same first cancellation.
#[derive(Clone)]
pub(super) struct Deadline {
    end: End,
    since: Arc<OnceLock<Instant>>,
}

#[derive(Clone)]
enum End {
    Real(Instant),
    Virtual {
        depth: usize,
        remaining: Arc<std::sync::Mutex<u64>>,
    },
}

impl Deadline {
    pub fn expired(&self) -> bool {
        match &self.end {
            End::Virtual { remaining, .. } => *remaining.lock().unwrap() == 0,
            End::Real(end) => Instant::now() >= *end,
        }
    }

    /// The scope ends with an error now, whether or not its task saw why.
    pub fn end(&self) {
        self.since.get_or_init(Instant::now);
    }

    pub fn new(end: Instant) -> Self {
        Self {
            end: End::Real(end),
            since: Default::default(),
        }
    }
}

#[derive(Clone)]
pub(super) struct Cleanup {
    outer_groups: usize,
    outer_deadlines: usize,
}

impl Control {
    /// Shield scopes already active on entry. Nested cleanups at the same
    /// scope depth share the existing boundary, while cleanups inside a new
    /// inner timeout or task group (#313) receive their own boundary and
    /// restore the outer one via [`Self::end_cleanup`].
    pub fn begin_cleanup(&mut self) -> Option<Option<Cleanup>> {
        if self.deadlines.is_empty() && self.groups.is_empty() {
            return None;
        }
        let next = Cleanup {
            outer_groups: self.groups.len(),
            outer_deadlines: self.deadlines.len(),
        };
        if self.cleaning.as_ref().is_some_and(|c| {
            c.outer_groups == next.outer_groups && c.outer_deadlines == next.outer_deadlines
        }) {
            return None;
        }
        Some(self.cleaning.replace(next))
    }

    pub fn end_cleanup(&mut self, saved: Option<Option<Cleanup>>) {
        if let Some(prev) = saved {
            self.cleaning = prev;
        }
    }

    /// Whether a real timer bounds the current wait. A virtual deadline
    /// advances only when some task sleeps, so it cannot rescue a wait on
    /// which every task is blocked.
    pub(super) fn timed(&self) -> bool {
        self.deadlines.iter().any(|d| matches!(d.end, End::Real(_)))
    }

    pub fn effective_task_limit(&self) -> usize {
        if self.task_limit == 0 {
            crate::check::MAX_TASKS
        } else {
            self.task_limit
        }
    }

    pub fn worker_limit(&self) -> usize {
        self.groups
            .iter()
            .fold(self.effective_task_limit(), |remaining, scope| {
                remaining / scope.width
            })
    }

    pub fn deadline(&self, ms: u64) -> Option<Deadline> {
        // A duration must fit the signed nanosecond clock on every target.
        i64::try_from(ms).ok()?.checked_mul(1_000_000)?;
        if self.clock_depth == 0 {
            Instant::now()
                .checked_add(Duration::from_millis(ms))
                .map(Deadline::new)
        } else {
            Some(Deadline {
                end: End::Virtual {
                    depth: self.clock_depth,
                    remaining: Arc::new(std::sync::Mutex::new(ms)),
                },
                since: Default::default(),
            })
        }
    }

    // Lock from outermost to innermost. Siblings share their parent's
    // budget, but cannot advance one another's private deadlines.
    pub fn advance(&self, ms: i64) {
        let skip = self.cleaning.as_ref().map_or(0, |c| c.outer_deadlines);
        let timers: Vec<_> = self.deadlines[skip..]
            .iter()
            .filter_map(|d| match &d.end {
                End::Virtual { depth, remaining } if *depth == self.clock_depth => {
                    Some(remaining.lock().unwrap())
                }
                _ => None,
            })
            .collect();
        let step = timers
            .iter()
            .fold(ms.max(0) as u64, |step, t| step.min(**t));
        for mut t in timers {
            *t -= step;
        }
    }

    /// Between two attempts of a call that polls for a lock.
    pub fn pause(&self, wait: Duration) {
        self.waits_now();
        std::thread::sleep(wait);
    }

    /// The task begins to wait, so later branches of every `Task.select`
    /// around it may start.
    pub(super) fn waits_now(&self) {
        for turn in self.groups.iter().filter_map(|scope| scope.turn.as_ref()) {
            turn.pass();
        }
    }

    /// `waits_now` once the operation raced with this future is not ready at
    /// its first poll. The future must be polled before the operation.
    async fn waiting(&self) {
        if self.groups.iter().any(|scope| scope.turn.is_some()) {
            tokio::task::yield_now().await;
            self.waits_now();
        }
    }

    pub fn cancelled(&self) -> bool {
        for turn in self.groups.iter().filter_map(|scope| scope.turn.as_ref()) {
            turn.step();
        }
        self.cancelled_at().is_some()
    }

    /// When the cancellation took effect. A cleanup has some time of its own
    /// before one from outside reaches it.
    pub(super) fn cancelled_at(&self) -> Option<Instant> {
        const GRACE: Duration = Duration::from_millis(250);
        let cleaning = self.cleaning.as_ref();
        let deadlines = self.deadlines.iter().enumerate().filter_map(|(i, d)| {
            if !d.expired() {
                return None;
            }
            let since = *d.since.get_or_init(Instant::now);
            if cleaning.is_some_and(|c| i < c.outer_deadlines) {
                return (since.elapsed() >= GRACE).then(|| since + GRACE);
            }
            Some(match d.end {
                End::Real(end) => end,
                End::Virtual { .. } => since,
            })
        });
        let groups = self.groups.iter().enumerate().filter_map(|(i, scope)| {
            let since = *scope.stop.get()?;
            if cleaning.is_some_and(|c| i < c.outer_groups) {
                return (since.elapsed() >= GRACE).then(|| since + GRACE);
            }
            Some(since)
        });
        deadlines.chain(groups).min()
    }

    /// Tells from another thread that a scope around this task was cancelled.
    /// A deadline counts only if it ended its scope, because the task can
    /// leave the scope before that.
    pub(super) fn watch(&self) -> Option<shiki_wit::Watch> {
        if self.deadlines.is_empty() && self.groups.is_empty() {
            return None;
        }
        let groups = self.groups.clone();
        let ends: Vec<_> = self.deadlines.iter().map(|d| d.since.clone()).collect();
        Some(Box::new(move || {
            let ends = ends.iter().filter_map(|since| since.get().copied());
            groups.iter().filter_map(Scope::stopped).chain(ends).min()
        }))
    }

    async fn interrupt(&self) {
        let limit = tokio::time::Instant::now() + self.host_timeout.unwrap_or(self.waits.limit);
        if self.cancelled() {
            return;
        }
        self.waiting().await;
        while !self.cancelled() && tokio::time::Instant::now() < limit {
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
    }

    /// Resolve only on cancellation. Waits with their own bounded duration
    /// (Task.sleep, Http.drain) must not race the implicit host deadline.
    pub(super) async fn cancellation(&self) {
        if self.cancelled() {
            return;
        }
        self.waiting().await;
        while !self.cancelled() {
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
    }
}
/// Name the guest's path in an OS error instead of the bare platform text
/// "No such file or directory (os error 2)" (issue #192). The path is the
/// one the program passed, never the resolved host path.
fn file_error(e: Error, a: &[Value]) -> Error {
    use std::io::ErrorKind::*;
    let (Some(io), Some(Value::Lit(Literal::String(path)))) =
        (e.downcast_ref::<std::io::Error>(), a.first())
    else {
        return e;
    };
    let what = match io.kind() {
        NotFound => "file not found",
        PermissionDenied => "permission denied",
        AlreadyExists => "file already exists",
        IsADirectory => "is a directory",
        NotADirectory => "not a directory",
        DirectoryNotEmpty => "directory not empty",
        _ => return format!("{path}: {io}").into(),
    };
    format!("{what}: {path}").into()
}

/// The Task.sleep error for a duration above the policy's `timeout_ms`.
pub(crate) fn sleep_limit(limit_ms: u64) -> String {
    if limit_ms.is_multiple_of(1000) {
        format!(
            "duration exceeds {} seconds; raise timeout_ms in the policy",
            limit_ms / 1000
        )
    } else {
        format!("duration exceeds {limit_ms} ms; raise timeout_ms in the policy")
    }
}
pub(super) fn outcome(v: std::result::Result<Value, String>, span: Span) -> Fallible<Value> {
    match v {
        Ok(v) => Value::variant("Ok", vec![v], span),
        Err(msg) => Value::variant("Err", vec![string(msg)], span),
    }
}
// An `Io` operation whose stream is a `TcpStream` (ADR 0082).
fn tcp_stream_io(name: &str, args: &[Value]) -> bool {
    name.starts_with("Io.") && matches!(args.first(), Some(Value::Handle("TcpStream", _)))
}
fn string(s: String) -> Value {
    Value::Lit(Literal::String(s.into()))
}
fn int(n: i64) -> Value {
    Value::Lit(Literal::Int(n))
}
fn text(v: &Value) -> &str {
    let Value::Lit(Literal::String(s)) = v else {
        unreachable!("checked String")
    };
    s
}
fn array(v: &Value) -> &[Value] {
    let Value::Array(v, _) = v else {
        unreachable!("checked array")
    };
    v
}
fn array_buffer(v: &Value) -> &crate::array::Buffer {
    let Value::Array(v, _) = v else {
        unreachable!("checked array")
    };
    v
}
fn array_len(v: &Value) -> usize {
    array_buffer(v).len()
}
fn ints(v: &Value) -> Vec<i64> {
    match array_buffer(v) {
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Int => {
            p.data.iter().map(|&w| w as i64).collect()
        }
        buf => buf.iter().map(Value::integer).collect(),
    }
}

/// Serde names an unknown field or variant and lists the expected ones.
/// Add the closest expected name, which a long field list can hide.
/// The statements of a library, by its name and the driver of a database.
type Library<'l> = &'l mut dyn FnMut(&str, &str) -> std::result::Result<Statements, String>;

fn with_closest(message: String) -> String {
    let Some(rest) = message
        .strip_prefix("unknown field `")
        .or_else(|| message.strip_prefix("unknown variant `"))
    else {
        return message;
    };
    let Some((found, rest)) = rest.split_once('`') else {
        return message;
    };
    let listed = rest.split(" at line ").next().unwrap_or(rest);
    let expected = listed.split('`').skip(1).step_by(2);
    match shiki_syntax::suggest::closest(found, expected) {
        Some(name) => format!("{message}; did you mean '{name}'?"),
        None => message,
    }
}

impl Policy {
    /// Whether `Wit.call` can reach a component.
    #[inline(always)]
    pub(crate) fn grants_components(&self) -> bool {
        !self.wit_modules.is_empty()
    }

    /// The host interpreter may run a WASI fallback without starting Wasmtime.
    pub fn wasi_defaults(mut self) -> Self {
        self.clock.get_or_insert(false);
        self
    }

    /// Load a policy that contains every statement it approves. One with
    /// `statements_from` is an error, as it is for a standalone program.
    pub fn load(path: &str) -> std::result::Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        Self::read(path, &bytes, None)
    }

    /// Like `load` for the `bytes` already read from `path`, and with
    /// `library(name, driver)` the statements of each library that a database
    /// names in `statements_from` (ADR 0474).
    pub fn parse_with(
        path: &str,
        bytes: &[u8],
        library: &mut dyn FnMut(&str, &str) -> std::result::Result<Statements, String>,
    ) -> std::result::Result<Self, String> {
        Self::read(path, bytes, Some(library))
    }

    /// The approved statements of each entry of `databases`.
    pub fn database_statements(&self) -> impl Iterator<Item = (&str, &Statements)> {
        self.databases
            .iter()
            .map(|(name, grant)| (name.as_str(), grant.statements()))
    }

    fn read(
        path: &str,
        bytes: &[u8],
        library: Option<Library<'_>>,
    ) -> std::result::Result<Self, String> {
        let mut policy: Self =
            serde_json::from_slice(bytes).map_err(|e| with_closest(e.to_string()))?;
        for var in &policy.environment {
            if var.is_empty() || var.contains(['=', '\0']) {
                return Err(format!("invalid environment variable name: '{var}'"));
            }
        }
        let base = Path::new(path).parent().unwrap_or(Path::new("."));
        for grant in policy.c_functions.values_mut() {
            grant.resolve(base).map_err(|e| e.to_string())?;
        }
        for grant in policy.wit_modules.values_mut() {
            grant.resolve(base);
        }
        if let Some(path) = &mut policy.event_store {
            *path = std::path::absolute(base.join(&*path)).map_err(|e| e.to_string())?;
        }
        if let Some(db) = &mut policy.database {
            db.resolve(base).map_err(|e| e.to_string())?;
        }
        if let Some(library) = library {
            for (name, grant) in &mut policy.databases {
                grant
                    .import(library)
                    .map_err(|e| format!("database '{name}': {e}"))?;
            }
        }
        for grant in policy.databases.values_mut() {
            grant.resolve(base).map_err(|e| e.to_string())?;
        }
        for identity in &mut policy.tls_listen {
            identity.resolve(base).map_err(|e| e.to_string())?;
        }
        for grant in &mut policy.starts {
            grant.open(base)?;
        }
        policy.files = match &policy.file_grant {
            Some(grant) => {
                if policy.read_root.is_some()
                    || policy.create_root.is_some()
                    || policy.modify_root.is_some()
                {
                    return Err(
                        "files cannot be combined with read_root, create_root or modify_root"
                            .into(),
                    );
                }
                Files::unified(base, grant)
            }
            None => Files::open(
                base,
                policy.read_root.as_deref(),
                policy.create_root.as_deref(),
                policy.modify_root.as_deref(),
            ),
        }
        .map_err(|e| match e.to_string() {
            e if e.contains("os error") => format!("cannot open file root: {e}"),
            e => e,
        })?;
        Ok(policy)
    }

    pub fn with_cli(
        mut self,
        args: Vec<String>,
        stdin: bool,
        stderr: bool,
    ) -> std::result::Result<Self, String> {
        self.arguments = args;
        self.cli_input = cli::Input::default();
        self.cli_input.enabled = true;
        if stdin {
            self.input = Some(
                files::read_text(std::io::stdin().lock(), files::TEXT_LIMIT)
                    .map_err(|e| e.to_string())?,
            );
        }
        self.stderr = stderr;
        Ok(self)
    }

    // Never include values (even invalid Unicode) in diagnostics.
    fn environment_value(&self, key: &str) -> Result<Option<String>> {
        if !self.environment.iter().any(|name| name == key) {
            return Err("permission denied: Env.get".into());
        }
        if key.is_empty() || key.contains(['=', '\0']) {
            return Err("invalid environment variable name".into());
        }
        match std::env::var(key) {
            Ok(s) if s.len() <= LIMIT => Ok(Some(s)),
            Ok(_) => Err("environment value exceeds 64 KiB".into()),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(_) => Err("environment value is not UTF-8".into()),
        }
    }

    pub(crate) fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms.0 as u64)
    }

    pub(super) fn http_server_caps(&self) -> http_stream::ServerCaps {
        http_stream::ServerCaps {
            max_connections: self.http_max_connections.0,
            max_h2_streams: self.http_max_h2_streams.0,
            max_handlers: self.http_max_handlers.0,
            response_timeout_ms: self
                .http_response_timeout_ms
                .as_ref()
                .map_or(self.timeout_ms.0, |b| b.0),
        }
    }

    /// The longest Task.sleep and the longest wait for a channel or lock:
    /// `timeout_ms`, but never below the historical 10 seconds (ADR 0136).
    pub(crate) fn wait_limit(&self) -> Duration {
        self.timeout().max(Duration::from_secs(10))
    }

    pub(super) fn call(
        &self,
        ctrl: &Control,
        name: &str,
        args: &[Value],
        schema: Option<&Shape>,
    ) -> std::result::Result<Value, String> {
        // Host I/O deadlines are independent from Task.sleep and explicit
        // Task.timeout scopes. Cloned controls share cancellation signals.
        let timed;
        let ctrl = if matches!(
            name.split_once('.').map(|p| p.0),
            Some(
                "Process"
                    | "Http"
                    | "Https"
                    | "Http2"
                    | "Http3"
                    | "Tcp"
                    | "Udp"
                    | "WebSocket"
                    | "Rpc"
                    | "Dns"
                    | "Smtp"
                    | "Ai"
                    | "WebRtc"
                    | "Db"
            )
        ) || tcp_stream_io(name, args)
        {
            timed = Control {
                host_timeout: Some(self.timeout()),
                ..ctrl.clone()
            };
            &timed
        } else {
            ctrl
        };
        self.invoke(ctrl, name, args, schema)
            .map_err(|e| e.to_string())
    }
    fn invoke(
        &self,
        ctrl: &Control,
        name: &str,
        a: &[Value],
        schema: Option<&Shape>,
    ) -> Result<Value> {
        let denied = || -> Error { format!("permission denied: {name}").into() };
        if let Some(result) = self.job_op(ctrl, name, a) {
            return result;
        }
        match name {
            "Http.worker_limit" => {
                if server_stop(&a[0]).get().is_some() {
                    return Err("HTTP server closed".into());
                }
                // Report the server's configured handler budget, never the
                // internal power-of-two binary-tree headroom in `ctrl.task_limit`,
                // so Interpreter and Native Core agree verbatim (ADR 0392).
                let base = server_max_handlers(&a[0]);
                let limit = ctrl
                    .groups
                    .iter()
                    .fold(base, |remaining, scope| remaining / scope.width);
                return Ok(int(limit as i64));
            }
            "Http.request"
            | "Https.request"
            | "Http.connect"
            | "Https.connect"
            | "Http2.connect"
            | "Http.send"
            | "Http.protocol"
            | "Http.disconnect"
            | "Http.listen"
            | "Https.listen"
            | "Http.listen_with"
            | "Https.listen_with"
            | "Http.accept"
            | "Http.respond"
            | "Http.close"
            | "Http.shutdown"
            | "Http.drain"
            | "Http.remote_addr"
            | "Http.configure_server"
            | "Http.upgrade_websocket" => {
                return self.web_call(ctrl, name, a);
            }
            _ if name.starts_with("Http.stream_") || name == "Https.stream_listen" => {
                return self.web_call(ctrl, name, a);
            }
            _ if name.starts_with("Serial.") => return self.serial_op(ctrl, name, a),
            _ if name.starts_with("EventStore.") => return self.events(ctrl, name, a),
            _ if name.starts_with("Gc.") => return gc::call(name, a),
            _ if name.starts_with("WebSocket.") && name != "WebSocket.exchange" => {
                return self.websocket_op(ctrl, name, a);
            }
            _ if web::is_body_io(name, a) => return self.body_io(ctrl, name, a),
            _ if network::is_tcp_tls_op(name, a) => {
                return self.tcp_tls_op(ctrl, name, a);
            }
            "Ai.stream" | "Ai.next" | "Ai.cancel" => return self.stream_op(ctrl, name, a),
            "Clock.now_millis" | "Clock.monotonic_nanos" if self.clock == Some(false) => {
                return Err(denied());
            }
            "Clock.now_millis" => {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
                return Ok(int(now.as_millis().try_into()?));
            }
            "Clock.monotonic_nanos" => {
                static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
                let elapsed = START.get_or_init(Instant::now).elapsed();
                return Ok(int(elapsed.as_nanos().try_into()?));
            }
            "Env.list" => {
                if self.environment.is_empty() {
                    return Err(denied());
                }
                let mut remaining = LIMIT;
                let mut values = Vec::new();
                // Never enumerate the process environment. Read only explicitly granted keys.
                for key in self
                    .environment
                    .iter()
                    .collect::<std::collections::BTreeSet<_>>()
                {
                    if key.is_empty() || key.contains(['=', '\0']) {
                        return Err("invalid environment variable name".into());
                    }
                    let value = match std::env::var(key) {
                        Ok(s) => s,
                        Err(std::env::VarError::NotPresent) => continue,
                        Err(_) => return Err("environment value is not UTF-8".into()),
                    };
                    remaining = remaining
                        .checked_sub(key.len() + value.len())
                        .ok_or("environment list exceeds 64 KiB")?;
                    values.push(web::tuple(vec![string(key.clone()), string(value)])?);
                }
                return web::list(values);
            }
            "Env.get" => {
                let value = self.environment_value(text(&a[0]))?;
                return Value::variant(
                    if value.is_some() { "Some" } else { "None" },
                    value.map(string).into_iter().collect(),
                    Span::default(),
                )
                .map_err(|d| d.message.into());
            }
            "Cli.read_frame" | "Cli.read_line" | "Cli.is_terminal" | "Cli.color"
            | "Cli.progress" => {
                return self.cli_io(ctrl, name, a);
            }
            "Random.bytes" => {
                if !self.random {
                    return Err(denied());
                }
                let count = usize::try_from(a[0].integer())
                    .ok()
                    .filter(|n| *n <= LIMIT)
                    .ok_or("expected a random byte count of 0..65536")?;
                let mut data = zeroize::Zeroizing::new(vec![0; count]);
                getrandom::fill(&mut data).map_err(|_| "OS entropy unavailable")?;
                return crate::standard::array_slice(&data).map_err(Into::into);
            }
            "Uuid.v4" => {
                if !self.random {
                    return Err(denied());
                }
                let mut random = [0; 16];
                getrandom::fill(&mut random).map_err(|_| "OS entropy unavailable")?;
                return Ok(string(
                    uuid::Builder::from_random_bytes(random)
                        .into_uuid()
                        .to_string(),
                ));
            }
            "Cli.args" => return files::strings(self.arguments.clone()),
            "Cli.stdin" => return self.input.clone().map(string).ok_or_else(denied),
            "Cli.stderr" => {
                use std::io::Write;
                if !self.stderr {
                    return Err(denied());
                }
                writeln!(std::io::stderr().lock(), "{}", text(&a[0]))?;
                return Ok(Value::Lit(Literal::Unit));
            }
            "Fs.read_bytes" | "Fs.write_bytes" | "Fs.read_text" | "Fs.write_text"
            | "Fs.create_dir" | "Fs.list" | "Fs.exists" | "Fs.metadata" | "Fs.remove"
            | "Fs.rename" | "Fs.append_text" | "Fs.lines" | "Fs.next" | "Fs.close" | "Fs.csv"
            | "Fs.next_record" | "Fs.close_records" | "Fs.replace_text" | "Fs.replace_bytes"
            | "Fs.open_reader" | "Fs.create_writer" | "Fs.append_writer" | "Fs.read_at"
            | "Fs.seek" | "Fs.position" | "Fs.write_at" => {
                return self
                    .files
                    .call(name, a, self.file_limit.0)
                    .map_err(|e| file_error(e, a));
            }
            // TCP streams read and write on the async runtime below.
            _ if name.starts_with("Io.") && !tcp_stream_io(name, a) => {
                return self.io_op(ctrl, name, a);
            }
            "Fs.create_temp_dir" | "Fs.create_temp_file" | "Fs.remove_temp" => {
                return self.files.temporary(name, a, &ctrl.temporaries);
            }
            _ if name.starts_with("Sys.") => return system::sys(&self.system, name),
            "Signal.listen" | "Signal.next" => return system::signal(ctrl, &self.signals, name),
            "Sql.transaction" | "Sql.transaction_params" => {
                return self.database.as_ref().ok_or_else(denied)?.run(
                    ctrl,
                    text(&a[0]),
                    &a[1],
                    name == "Sql.transaction_params",
                    schema.expect("checked transaction result"),
                );
            }
            _ if name.starts_with("Db.") => return self.database_op(ctrl, name, a, schema),
            "Sql.query_int" | "Sql.query" | "Sql.query_params" => {
                if !self.sqlite {
                    return Err(denied());
                }
                let params = database::parameters(&a[1], name == "Sql.query_params")?;
                return query(text(&a[0]), &params, ctrl, schema);
            }
            "C.abs" => {
                if !self.c_abs {
                    return Err(denied());
                }
                let n = a[0].integer();
                if n == i64::MIN {
                    return Err("absolute value overflows Int".into());
                }
                unsafe extern "C" {
                    fn llabs(n: std::ffi::c_longlong) -> std::ffi::c_longlong;
                }
                // SAFETY: C long long is i64 here. The one undefined input is rejected above.
                return Ok(int(unsafe { llabs(n) }));
            }
            "Wit.call" | "Wit.call_unit" => {
                let grant = self.wit_modules.get(text(&a[0])).ok_or_else(denied)?;
                // The component runs in another process.
                ctrl.waits_now();
                // Wasmi looks at it only with more `fuel` than the default.
                let deadline = Instant::now() + self.timeout();
                return wit::call(grant, ctrl, &self.wit_sessions, deadline, name, a, schema);
            }
            "Wit.apply" => {
                return apply(self.wit.as_deref().ok_or_else(denied)?, a[0].integer()).map(int);
            }
            _ => (),
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(self.execute(ctrl, name, a, schema))
    }

    async fn execute(
        &self,
        ctrl: &Control,
        name: &str,
        a: &[Value],
        schema: Option<&Shape>,
    ) -> Result<Value> {
        if name.starts_with("Tcp.") && name != "Tcp.exchange" || tcp_stream_io(name, a) {
            return self.tcp_op(ctrl, name, a).await;
        }
        if name.starts_with("Udp.") {
            return self.udp_op(ctrl, name, a).await;
        }
        if matches!(name, "Process.run" | "Process.spawn") {
            return self.process(ctrl, name, a).await;
        }
        if name == "Smtp.send" {
            return self.smtp_send(ctrl, a).await;
        }
        if name == "Task.sleep" {
            let ms = u64::try_from(a[0].integer()).map_err(|_| "negative duration")?;
            let limit = self.wait_limit().as_millis() as u64;
            if ms > limit {
                return Err(sleep_limit(limit).into());
            }
            // A zero sleep is ready on its first poll, even between Tokio ticks.
            if ms == 0 {
                return Ok(Value::Lit(Literal::Unit));
            }
            // The duration bounds the wait; only cancellation ends it early.
            return tokio::select! {
                biased;
                _ = ctrl.cancellation() => Err("timeout or cancellation".into()),
                _ = tokio::time::sleep(Duration::from_millis(ms)) => Ok(Value::Lit(Literal::Unit)),
            };
        }
        tokio::select! {
            biased;
            _=ctrl.interrupt()=>Err("timeout or cancellation".into()),
            result=async {
                if matches!(name.split_once('.').map(|(p,_)|p), Some("Watch" | "Broadcast" | "Channel" | "Mutex" | "Semaphore" | "Atomic")) {
                    ctrl.resource(name,a).await
                } else {
                    self.exchange(name,a,schema).await
                }
            }=>result
        }
    }
    async fn exchange(&self, name: &str, a: &[Value], schema: Option<&Shape>) -> Result<Value> {
        let denied = || -> Error { format!("permission denied: {name}").into() };
        if matches!(name, "Https.get" | "Dns.resolve") {
            return self.network_op(name, a).await;
        }
        if name == "Http3.request" {
            return self.http3_request(a).await;
        }
        if matches!(name, "WebRtc.loopback" | "WebRtc.loopback_bytes") {
            return self.webrtc_loopback(name, a).await;
        }
        if matches!(
            name,
            "Ai.embed" | "Ai.embed_batch" | "Ai.rerank" | "Ai.tool"
        ) {
            return self.ai_request(name, a, schema).await;
        }
        if matches!(name, "Ai.generate_int" | "Ai.generate" | "Ai.chat") {
            return self.generate(name, a, schema).await;
        }
        if name == "Http.get"
            && let Some(target) = self.https_hosts.target(name, text(&a[0]))
        {
            return self.https_host_get(target?, text(&a[1])).await;
        }
        let addr = text(&a[0]).parse::<SocketAddr>()?;
        if !self.network.contains(&addr) {
            return Err(denied());
        }
        if name == "Rpc.call_json" {
            let Some(Shape::Tuple(pair)) = schema else {
                unreachable!("checked RPC schema")
            };
            let body = structured::rpc_request(text(&a[1]), &pair[0], &a[2])?;
            let stream = TcpStream::connect(addr).await?;
            let reply = http(stream, addr, "/", Some(body), self.receive_limit.0).await?;
            return structured::rpc_value(&reply, Some(&pair[1]));
        }
        let mut stream = TcpStream::connect(addr).await?;
        let s = text(&a[1]);
        if s.len() > LIMIT {
            return Err("input exceeds 64 KiB".into());
        }
        match name {
            "Tcp.exchange" => {
                stream.write_all(s.as_bytes()).await?;
                stream.shutdown().await?;
                read_text(stream, self.receive_limit.0).await.map(string)
            }
            "Http.get" => http(stream, addr, s, None, self.receive_limit.0)
                .await
                .map(string),
            "Rpc.call_int" | "Rpc.call" => {
                let body = rpc::positional_request(s, serde_json::json!(ints(&a[2])))?;
                let reply = http(stream, addr, "/", Some(body), self.receive_limit.0).await?;
                structured::rpc_value(&reply, schema)
            }
            "WebSocket.exchange" => {
                websocket::exchange(stream, addr, s, text(&a[2]), self.receive_limit.0).await
            }
            _ => unreachable!("checked task"),
        }
    }
}

async fn read_text(reader: impl tokio::io::AsyncRead + Unpin, limit: usize) -> Result<String> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > limit {
        return Err(if limit == LIMIT {
            "output exceeds 64 KiB".into()
        } else {
            format!("output exceeds {limit} bytes").into()
        });
    }
    Ok(String::from_utf8(bytes)?)
}

async fn http(
    stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    addr: impl std::fmt::Display,
    path: &str,
    post: Option<String>,
    limit: usize,
) -> Result<String> {
    use http_body_util::{BodyExt, Limited};
    let response = http_response(stream, addr, path, post, false, None).await?;
    let bytes = Limited::new(response.into_body(), limit)
        .collect()
        .await
        .map_err(|_| "invalid or oversized HTTP body")?
        .to_bytes();
    Ok(String::from_utf8(bytes.to_vec())?)
}

async fn http_response(
    stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    addr: impl std::fmt::Display,
    path: &str,
    post: Option<String>,
    events: bool,
    authorization: Option<hyper::header::HeaderValue>,
) -> Result<hyper::Response<hyper::body::Incoming>> {
    use http_body_util::Full;
    use hyper::{Request, body::Bytes, client::conn::http1};
    if !path.starts_with('/') {
        return Err("expected absolute path".into());
    }
    let (mut sender, conn) = http1::handshake(hyper_util::rt::TokioIo::new(stream)).await?;
    tokio::spawn(conn);
    let mut req = Request::builder()
        .uri(path)
        .header("host", addr.to_string());
    if let Some(value) = authorization {
        req = req.header(hyper::header::AUTHORIZATION, value);
    }
    if events {
        req = req.header("accept", "text/event-stream");
    }
    if let Some(body) = &post {
        if body.len() > LIMIT {
            return Err("request exceeds 64 KiB".into());
        }
        req = req
            .method("POST")
            .header("content-type", "application/json");
    }
    let response = sender
        .send_request(req.body(Full::new(Bytes::from(post.unwrap_or_default())))?)
        .await?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()).into());
    }
    Ok(response)
}

fn query(
    sql: &str,
    args: &[rusqlite::types::Value],
    control: &Control,
    schema: Option<&Shape>,
) -> Result<Value> {
    let db = database::memory(control)?;
    match schema {
        Some(shape) => structured::rows(&mut database::readable(&db, sql)?, args, shape, control),
        None => database::single(&db, sql, args).map(int),
    }
}

// The flat canonical ABI for the single WIT scalar signature is (i64) -> i64.
fn apply(path: &Path, input: i64) -> Result<i64> {
    use wasmi::{Config, Engine, Linker, Module, Store, StoreLimitsBuilder};
    let mut config = Config::default();
    config.consume_fuel(true);
    let engine = Engine::new(&config);
    let bytes = std::fs::read(path)?;
    if bytes.len() > 1024 * 1024 {
        return Err("module exceeds 1 MiB".into());
    }
    let module = Module::new(&engine, &bytes)?;
    let mut store = Store::new(
        &engine,
        StoreLimitsBuilder::new()
            .memory_size(1 << 20)
            .table_elements(4096)
            .build(),
    );
    store.limiter(|s| s);
    store.set_fuel(100000)?;
    let instance = Linker::new(&engine)
        .instantiate(&mut store, &module)?
        .ensure_no_start(&mut store)?;
    let f = instance.get_typed_func::<i64, i64>(&store, "apply")?;
    Ok(f.call(&mut store, input)?)
}
