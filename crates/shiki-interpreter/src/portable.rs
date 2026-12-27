//! Cooperative tasks shared by standalone Rust output and the Wasm evaluator.
//! The only external wakeups are monotonic timers. A browser requests one poll
//! per event-loop turn, while standalone programs park the current thread.
use crate::channels;
use crate::value::Value;
use shiki_syntax::{Diagnostic, Fallible, Literal, Span, TUPLE};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    future::{Future, poll_fn},
    io::{self, Write},
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant, SystemTime},
};

pub type Job<'a> = Pin<Box<dyn Future<Output = Fallible<Value>> + 'a>>;

static NEXT_TASK: AtomicU64 = AtomicU64::new(1);

fn new_task_id() -> u64 {
    NEXT_TASK.fetch_add(1, Ordering::Relaxed)
}

fn child_task_chain(parent: &[u64]) -> Vec<u64> {
    let mut chain = Vec::with_capacity(parent.len() + 1);
    chain.push(new_task_id());
    chain.extend_from_slice(parent);
    chain
}

fn current_task_chain() -> Vec<u64> {
    CURRENT.with_borrow_mut(|state| {
        if state.task_chain.is_empty() {
            state.task_chain.push(new_task_id());
        }
        state.task_chain.clone()
    })
}

const REENTRANT_ACQUIRE: &str = "semaphore: re-entrant acquire";

#[derive(Default)]
struct State {
    limit: Option<Instant>,
    cleaning: bool,
    // The cancellation chain and the virtual timers active when the
    // current cleanup began. Both are shielded from it.
    cleaning_chain: Option<usize>,
    cleaning_timers: Option<usize>,
    // The task group around this task, and how much `limit` exceeds the end
    // of that group while cleanups run here.
    scope: Option<Arc<Scope>>,
    grace: Duration,
    cooperative: bool,
    buffered: bool,
    console_base: usize,
    width: usize,
    ticks: u32,
    /// The last poll ended in a loop, not in a wait.
    looping: bool,
    output: Option<Vec<u8>>,
    output_breaks: Vec<usize>,
    measures: Vec<(&'static str, i64)>,
    /// Current task id first, then its structured parents.
    task_chain: Vec<u64>,
}
/// Loop iterations after which a branch of `Task.select` that has not waited
/// lets the next one start (ADR 0462).
const TURN: u32 = 1 << 16;
/// How much longer a cleanup may run than the scopes around it.
const GRACE: Duration = Duration::from_millis(250);
/// The cancellation of one task group, visible to tasks outside it before its
/// children are polled again.
struct Scope {
    end: OnceLock<Instant>,
    outer: Option<Arc<Scope>>,
    grace: Duration,
}
thread_local! {
    // Constant-initialized: every loop iteration of a compiled program
    // reads the limit (ADR 0233).
    static CURRENT: RefCell<State> = const {
        RefCell::new(State {
            limit: None,
            cleaning: false,
            cleaning_chain: None,
            cleaning_timers: None,
            scope: None,
            grace: Duration::ZERO,
            cooperative: false,
            buffered: false,
            console_base: 0,
            width: 0,
            ticks: 0,
            looping: false,
            output: None,
            output_breaks: Vec::new(),
            measures: Vec::new(),
            task_chain: Vec::new(),
        })
    };
    static CONSOLE_DEPTH: Cell<Option<fn() -> usize>> = const { Cell::new(None) };
    static CONSOLE_SINK: Cell<Option<fn(&str, Span) -> Fallible<bool>>> = const { Cell::new(None) };
    static WAKE: Cell<Option<Instant>> = const { Cell::new(None) };
    static HAS_LIMIT: Cell<bool> = const { Cell::new(false) };
    static CLOCK_DEPTH: Cell<usize> = const { Cell::new(0) };
    static TIMERS: RefCell<Vec<VirtualTimer>> = const { RefCell::new(Vec::new()) };
    static CANCEL_CHAIN: RefCell<Vec<Arc<OnceLock<Instant>>>> = const { RefCell::new(Vec::new()) };
    static BROWSER: Cell<bool> = const { Cell::new(false) };
    // Channel bookkeeping of one poll of the root (ADR 0181): completed
    // channel operations, the tasks waiting on a channel with no deadline,
    // and the earliest wait limit among them.
    static PROGRESS: Cell<u64> = const { Cell::new(0) };
    static WAITING: Cell<usize> = const { Cell::new(0) };
    static WAIT_LIMIT: Cell<Option<Instant>> = const { Cell::new(None) };
    // The progress count of the last poll in which every task waited on a
    // channel or lock and nothing could wake one, and the same count during
    // the next poll, in which the waits counted then report the deadlock.
    static STALLED: Cell<Option<u64>> = const { Cell::new(None) };
    static DEADLOCK: Cell<Option<u64>> = const { Cell::new(None) };
    static OWNERS: RefCell<crate::ownership::Graph> = RefCell::default();
}

fn wake_at(at: Instant) {
    WAKE.set(Some(WAKE.get().map_or(at, |n| n.min(at))));
}

pub fn poll_playground<F: Future + ?Sized>(job: Pin<&mut F>) -> Result<F::Output, Duration> {
    let previous = BROWSER.replace(true);
    let result = poll(job);
    BROWSER.set(previous);
    result
}

fn poll<F: Future + ?Sized>(job: Pin<&mut F>) -> Result<F::Output, Duration> {
    WAKE.set(None);
    WAITING.set(0);
    WAIT_LIMIT.set(None);
    DEADLOCK.set(STALLED.take());
    let before = PROGRESS.get();
    match job.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => Ok(result),
        Poll::Pending => {
            // Every pending task waits on a channel with no deadline, no
            // timer can wake one and no channel changed: the waiters report
            // a deadlock in the next poll, as with the interpreter's
            // accounting of blocked threads (ADR 0136).
            let Some(wake) = WAKE.get() else {
                if WAITING.get() > 0 && PROGRESS.get() == before {
                    STALLED.set(Some(before));
                }
                return Err(Duration::ZERO);
            };
            // A channel that changed may let a waiter continue at once.
            if PROGRESS.get() != before {
                return Err(Duration::ZERO);
            }
            let wake = WAIT_LIMIT.get().map_or(wake, |limit| limit.min(wake));
            Err(wake.saturating_duration_since(Instant::now()))
        }
    }
}

pub fn block_on<F: Future>(job: F) -> F::Output {
    let mut job = std::pin::pin!(job);
    loop {
        match poll(job.as_mut()) {
            Ok(value) => return value,
            Err(delay) if !delay.is_zero() => std::thread::sleep(delay),
            Err(_) => {}
        }
    }
}

// The synchronous Wasm embedding API supplies its own writer. Browser runs
// stream straight to WASI so its output budget applies during execution.
pub fn run_with(
    job: impl Future<Output = Fallible<()>>,
    out: &mut dyn Write,
    span: Span,
) -> Fallible<()> {
    let outer = CURRENT.with_borrow_mut(|s| s.output.replace(Vec::new()));
    let result = block_on(job);
    let bytes = CURRENT.with_borrow_mut(|s| std::mem::replace(&mut s.output, outer).unwrap());
    out.write_all(&bytes)
        .map_err(|e| Diagnostic::new("SHK-R006", span, e.to_string()))?;
    result
}

pub struct Output;
#[allow(dead_code, reason = "called by generated native/wasm runtime")]
pub fn is_group_buffered() -> bool {
    CURRENT.with_borrow(|s| s.buffered)
}
#[allow(dead_code, reason = "called by generated native/wasm runtime")]
pub fn console_base() -> usize {
    CURRENT.with_borrow(|s| s.console_base)
}
#[allow(dead_code, reason = "called by generated native/wasm runtime")]
pub fn write_group_chunk(text: &str) -> io::Result<()> {
    CURRENT.with_borrow_mut(|state| {
        if let Some(output) = &mut state.output {
            if BROWSER.get() && output.len() + text.len() > 65_536 {
                return Err(io::Error::other("task output exceeds 64 KiB"));
            }
            output.extend_from_slice(text.as_bytes());
            state.output_breaks.push(output.len());
            Ok(())
        } else {
            io::stdout().lock().write_all(text.as_bytes())
        }
    })
}
#[allow(dead_code, reason = "called by generated native/wasm runtime")]
pub fn set_console_hooks(depth: fn() -> usize, sink: fn(&str, Span) -> Fallible<bool>) {
    CONSOLE_DEPTH.set(Some(depth));
    CONSOLE_SINK.set(Some(sink));
}
impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        CURRENT.with_borrow_mut(|state| match &mut state.output {
            // In a browser, bound pending worker output too, before a join
            // reaches the normal 64 KiB limit on the virtual descriptor.
            Some(output) if BROWSER.get() && output.len() + buf.len() > 65_536 => {
                Err(io::Error::other("task output exceeds 64 KiB"))
            }
            Some(output) => output.write(buf),
            None => io::stdout().lock().write(buf),
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Count of currently cancelled parallel worker groups; zero in the common case.
static PARALLEL_CANCEL: AtomicUsize = AtomicUsize::new(0);

/// Stack size and per-thread stack-guard initializer registered by `big_stack`
/// in native AOT binaries so parallel workers share the main thread's stack
/// budget and depth guard (#269).
static WORKER_STACK_SIZE: AtomicUsize = AtomicUsize::new(16 << 20);
static WORKER_STACK_INIT: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

#[allow(dead_code, reason = "called by generated native AOT runtime")]
pub fn register_worker_stack(size: usize, init: fn()) {
    WORKER_STACK_SIZE.store(size, Ordering::Relaxed);
    let _ = WORKER_STACK_INIT.set(init);
}

/// Whether any parallel worker group is currently cancelling.
#[inline(always)]
#[allow(dead_code, reason = "called by generated native AOT loops")]
pub fn parallel_cancelled() -> bool {
    PARALLEL_CANCEL.load(Ordering::Relaxed) != 0
}

/// Whether the current task has an active deadline or cancellation timeout.
#[inline(always)]
#[cfg_attr(target_family = "wasm", allow(dead_code))] // Used by the native backend and its emitted runtime.
pub fn has_limit() -> bool {
    HAS_LIMIT.get() || PARALLEL_CANCEL.load(Ordering::Relaxed) != 0
}

// Inlined into the loops of compiled programs, which check every iteration.
#[inline(always)]
pub fn check(span: Span) -> Fallible<()> {
    if !HAS_LIMIT.get() && PARALLEL_CANCEL.load(Ordering::Relaxed) == 0 {
        return Ok(());
    }
    check_slow(span)
}

#[cold]
#[inline(never)]
fn check_slow(span: Span) -> Fallible<()> {
    let (timed_out, cleaning_chain) = CURRENT.with_borrow(|s| {
        (
            s.limit.is_some_and(|end| Instant::now() >= end),
            s.cleaning_chain,
        )
    });
    let cancelled = CANCEL_CHAIN.with_borrow(|chain| {
        chain.iter().enumerate().any(|(i, c)| {
            c.get().is_some_and(|since| {
                cleaning_chain.is_none_or(|outer| i >= outer) || since.elapsed() >= GRACE
            })
        })
    });
    if timed_out || cancelled {
        Err(Diagnostic::new("SHK-R009", span, "task cancelled"))
    } else {
        Ok(())
    }
}

// Make long-running loops cooperative even when their body has no awaits.
pub async fn checkpoint(span: Span) -> Fallible<()> {
    let pause = CURRENT.with_borrow_mut(|s| {
        s.ticks = s.ticks.wrapping_add(1);
        s.looping = s.ticks.is_multiple_of(256) && s.ticks < TURN;
        s.ticks.is_multiple_of(256)
    });
    if pause {
        let mut first = true;
        poll_fn(|_| {
            if std::mem::take(&mut first) {
                wake_at(Instant::now());
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
    }
    check(span)
}

fn grace(cleaning: bool) -> Duration {
    if cleaning { GRACE } else { Duration::ZERO }
}

/// The boundaries an outermost cleanup replaced, restored when it ends. A
/// virtual timeout inside an enclosing cleanup inherits that boundary.
pub struct Cleanup(Option<(Option<usize>, Option<usize>)>);
pub fn cleanup() -> Cleanup {
    let chain_len = CANCEL_CHAIN.with_borrow(|c| c.len());
    let timers_len = TIMERS.with_borrow(|t| t.len());
    CURRENT.with_borrow_mut(|s| {
        if std::mem::replace(&mut s.cleaning, true) {
            return Cleanup(None);
        }
        s.limit = s.limit.map(|n| n + GRACE);
        s.grace += GRACE;
        let saved = (s.cleaning_chain, s.cleaning_timers);
        s.cleaning_chain = Some(chain_len);
        s.cleaning_timers = Some(timers_len);
        Cleanup(Some(saved))
    })
}
impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some((chain, timers)) = self.0 {
            CURRENT.with_borrow_mut(|s| {
                s.cleaning = false;
                s.cleaning_chain = chain;
                s.cleaning_timers = timers;
                s.limit = s.limit.map(|n| n - GRACE);
                s.grace -= GRACE;
            });
        }
    }
}

pub struct Measure;
#[allow(
    dead_code,
    reason = "called by generated code, the Wasm VM owns its measures"
)]
pub fn begin(name: &'static str, value: i64, span: Span) -> Fallible<Measure> {
    CURRENT.with_borrow_mut(|s| {
        let prev = s.measures.iter().rev().find(|(n, _)| *n == name);
        if value < 0 || prev.is_some_and(|(_, n)| value >= *n) {
            return Err(Diagnostic::new("SHK-R004", span, "decreases failed"));
        }
        s.measures.push((name, value));
        Ok(Measure)
    })
}
impl Drop for Measure {
    fn drop(&mut self) {
        CURRENT.with_borrow_mut(|s| {
            s.measures.pop();
        });
    }
}

fn outcome(value: Result<Value, &str>, span: Span) -> Fallible<Value> {
    match value {
        Ok(v) => Value::variant("Ok", vec![v], span),
        Err(msg) => Value::variant("Err", vec![Value::Lit(Literal::String(msg.into()))], span),
    }
}

/// The longest `Task.sleep` duration in milliseconds: `timeout_ms` from
/// `--policy FILE`, never below the default 10 seconds (#325).
static SLEEP_LIMIT_MS: AtomicU32 = AtomicU32::new(10_000);

#[cfg(not(target_family = "wasm"))]
pub fn grant_policy() {
    let args: Vec<_> = std::env::args_os().skip(1).take(2).collect();
    if args.first().and_then(|a| a.to_str()) != Some("--policy") {
        return;
    }
    let Some(path) = args.get(1).and_then(|p| p.to_str()) else {
        eprintln!("error: missing policy file");
        std::process::exit(2)
    };
    match parse_native_policy(path) {
        Ok(Some(ms)) => SLEEP_LIMIT_MS.store(ms.max(10_000), Ordering::Relaxed),
        Ok(None) => {}
        Err(e) => {
            eprintln!("error: invalid policy: {e}");
            std::process::exit(2)
        }
    }
}

#[cfg(not(target_family = "wasm"))]
fn parse_native_policy(path: &str) -> Result<Option<u32>, String> {
    const ALLOWED: &[&str] = &[
        "files",
        "read_root",
        "create_root",
        "modify_root",
        "file_limit",
        "random",
        "environment",
        "timeout_ms",
    ];
    struct Json<'a> {
        bytes: &'a [u8],
        pos: usize,
    }
    impl<'a> Json<'a> {
        fn ws(&mut self) {
            while self
                .bytes
                .get(self.pos)
                .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            {
                self.pos += 1;
            }
        }
        fn peek(&self) -> Option<u8> {
            self.bytes.get(self.pos).copied()
        }
        fn expect(&mut self, b: u8) -> Result<(), String> {
            self.ws();
            if self.peek() == Some(b) {
                self.pos += 1;
                Ok(())
            } else {
                Err(format!("expected '{}'", b as char))
            }
        }
        fn string(&mut self) -> Result<String, String> {
            self.expect(b'"')?;
            let mut out = String::new();
            while let Some(b) = self.peek() {
                self.pos += 1;
                match b {
                    b'"' => return Ok(out),
                    b'\\' => {
                        let esc = self.peek().ok_or("unterminated string escape")?;
                        self.pos += 1;
                        match esc {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'b' => out.push('\u{0008}'),
                            b'f' => out.push('\u{000C}'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'u' => {
                                let code = self.hex4()?;
                                if (0xD800..=0xDBFF).contains(&code) {
                                    if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                        return Err("invalid unicode surrogate".into());
                                    }
                                    self.pos += 2;
                                    let low = self.hex4()?;
                                    if !(0xDC00..=0xDFFF).contains(&low) {
                                        return Err("invalid unicode surrogate".into());
                                    }
                                    let combined = 0x10000
                                        + (((u32::from(code) - 0xD800) << 10)
                                            | (u32::from(low) - 0xDC00));
                                    out.push(
                                        char::from_u32(combined).ok_or("invalid unicode escape")?,
                                    );
                                } else {
                                    out.push(
                                        char::from_u32(u32::from(code))
                                            .ok_or("invalid unicode escape")?,
                                    );
                                }
                            }
                            _ => return Err("invalid string escape".into()),
                        }
                    }
                    0x00..=0x1F => return Err("unescaped control character in string".into()),
                    _ => {
                        let start = self.pos - 1;
                        while self
                            .bytes
                            .get(self.pos)
                            .is_some_and(|c| *c >= 0x20 && *c != b'"' && *c != b'\\')
                        {
                            self.pos += 1;
                        }
                        let s = std::str::from_utf8(&self.bytes[start..self.pos])
                            .map_err(|_| "invalid UTF-8 in JSON string")?;
                        out.push_str(s);
                    }
                }
            }
            Err("unterminated string".into())
        }
        fn hex4(&mut self) -> Result<u16, String> {
            let slice = self
                .bytes
                .get(self.pos..self.pos + 4)
                .ok_or("incomplete unicode escape")?;
            if !slice.iter().all(u8::is_ascii_hexdigit) {
                return Err("invalid unicode escape".into());
            }
            let s = std::str::from_utf8(slice).map_err(|_| "invalid unicode escape")?;
            self.pos += 4;
            u16::from_str_radix(s, 16).map_err(|_| "invalid unicode escape".into())
        }
        fn skip_value(&mut self, depth: usize) -> Result<(), String> {
            if depth > 64 {
                return Err("policy JSON nested too deeply".into());
            }
            self.ws();
            match self.peek().ok_or("unexpected end of JSON")? {
                b'"' => {
                    self.string()?;
                    Ok(())
                }
                b'{' => {
                    self.pos += 1;
                    self.ws();
                    if self.peek() == Some(b'}') {
                        self.pos += 1;
                        return Ok(());
                    }
                    loop {
                        self.string()?;
                        self.expect(b':')?;
                        self.skip_value(depth + 1)?;
                        self.ws();
                        match self.peek() {
                            Some(b',') => self.pos += 1,
                            Some(b'}') => {
                                self.pos += 1;
                                return Ok(());
                            }
                            _ => return Err("expected ',' or '}'".into()),
                        }
                    }
                }
                b'[' => {
                    self.pos += 1;
                    self.ws();
                    if self.peek() == Some(b']') {
                        self.pos += 1;
                        return Ok(());
                    }
                    loop {
                        self.skip_value(depth + 1)?;
                        self.ws();
                        match self.peek() {
                            Some(b',') => self.pos += 1,
                            Some(b']') => {
                                self.pos += 1;
                                return Ok(());
                            }
                            _ => return Err("expected ',' or ']'".into()),
                        }
                    }
                }
                b't' => self.literal(b"true"),
                b'f' => self.literal(b"false"),
                b'n' => self.literal(b"null"),
                b'-' | b'0'..=b'9' => {
                    let _ = self.number_slice()?;
                    Ok(())
                }
                _ => Err("unexpected JSON token".into()),
            }
        }
        fn literal(&mut self, lit: &[u8]) -> Result<(), String> {
            if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
                self.pos += lit.len();
                Ok(())
            } else {
                Err("invalid JSON literal".into())
            }
        }
        fn number_slice(&mut self) -> Result<&'a str, String> {
            let start = self.pos;
            if self.peek() == Some(b'-') {
                self.pos += 1;
            }
            match self.peek() {
                Some(b'0') => self.pos += 1,
                Some(b'1'..=b'9') => {
                    while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                        self.pos += 1;
                    }
                }
                _ => return Err("invalid JSON number".into()),
            }
            if self.peek() == Some(b'.') {
                self.pos += 1;
                if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    return Err("invalid JSON number".into());
                }
                while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
            if matches!(self.peek(), Some(b'e' | b'E')) {
                self.pos += 1;
                if matches!(self.peek(), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    return Err("invalid JSON number".into());
                }
                while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
            std::str::from_utf8(&self.bytes[start..self.pos])
                .map_err(|_| "invalid JSON number".into())
        }
    }

    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut json = Json {
        bytes: &bytes,
        pos: 0,
    };
    json.expect(b'{')?;
    json.ws();
    let mut timeout_ms: Option<u32> = None;
    let mut seen: Vec<String> = Vec::new();
    if json.peek() == Some(b'}') {
        json.pos += 1;
    } else {
        loop {
            let key = json.string()?;
            if !ALLOWED.contains(&key.as_str()) {
                return Err(format!("unknown field '{key}'"));
            }
            if seen.contains(&key) {
                return Err(format!("duplicate field '{key}'"));
            }
            seen.push(key.clone());
            json.expect(b':')?;
            if key == "timeout_ms" {
                json.ws();
                let raw = json
                    .number_slice()
                    .map_err(|_| "timeout_ms: expected an integer in 1..=600000".to_string())?;
                let n: u32 = raw
                    .parse()
                    .map_err(|_| "timeout_ms: expected a limit in 1..=600000".to_string())?;
                if !(1..=600_000).contains(&n) {
                    return Err("timeout_ms: expected a limit in 1..=600000".into());
                }
                timeout_ms = Some(n);
            } else {
                json.skip_value(0)?;
            }
            json.ws();
            match json.peek() {
                Some(b',') => json.pos += 1,
                Some(b'}') => {
                    json.pos += 1;
                    break;
                }
                _ => return Err("expected ',' or '}'".into()),
            }
        }
    }
    json.ws();
    if json.pos != json.bytes.len() {
        return Err("trailing characters in policy JSON".into());
    }
    Ok(timeout_ms)
}

pub fn clock(name: &str, args: Vec<Value>, span: Span) -> Job<'static> {
    let name = name.to_owned();
    Box::pin(async move {
        check(span)?;
        match name.as_str() {
            "Task.sleep" => {
                let ms = args[0].integer();
                if ms < 0 {
                    return outcome(Err("negative duration"), span);
                }
                let limit = u64::from(SLEEP_LIMIT_MS.load(Ordering::Relaxed));
                if (ms as u64) > limit {
                    let msg = if limit.is_multiple_of(1000) {
                        format!(
                            "duration exceeds {} seconds; raise timeout_ms in the policy",
                            limit / 1000
                        )
                    } else {
                        format!("duration exceeds {limit} ms; raise timeout_ms in the policy")
                    };
                    return outcome(Err(&msg), span);
                }
                let until = Instant::now() + Duration::from_millis(ms as u64);
                poll_fn(|_| {
                    if let Err(e) = check(span) {
                        Poll::Ready(Err(e))
                    } else if Instant::now() >= until {
                        Poll::Ready(outcome(Ok(Value::Lit(Literal::Unit)), span))
                    } else {
                        let limit = CURRENT.with_borrow(|s| s.limit);
                        wake_at(limit.map_or(until, |end| end.min(until)));
                        Poll::Pending
                    }
                })
                .await
            }
            #[cfg(target_os = "wasi")]
            "Clock.now_millis" | "Clock.monotonic_nanos"
                if std::env::var("SHIKI_WASI_CLOCK").as_deref() != Ok("1") =>
            {
                outcome(Err(format!("permission denied: {name}").as_str()), span)
            }
            "Clock.now_millis" => {
                let Ok(elapsed) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) else {
                    return outcome(Err("clock before UNIX epoch"), span);
                };
                outcome(
                    Ok(Value::Lit(Literal::Int(elapsed.as_millis() as i64))),
                    span,
                )
            }
            "Clock.monotonic_nanos" => {
                thread_local! { static START: Instant = Instant::now(); }
                let n = START.with(|start| start.elapsed().as_nanos());
                outcome(Ok(Value::Lit(Literal::Int(n as i64))), span)
            }
            _ => Err(Diagnostic::new(
                "SHK-B001",
                span,
                format!("{name} requires the native interpreter"),
            )),
        }
    })
}

// Installed only during a poll. A sibling with its own Clock.handle must
// neither inherit this clock nor advance deadlines belonging to it.
struct VirtualTimer {
    depth: usize,
    remaining: u64,
    cancelled: Arc<OnceLock<Instant>>,
}

#[allow(dead_code)] // generated AOT runtime
pub fn with_clock<T>(poll: impl FnOnce() -> T) -> T {
    let depth = CLOCK_DEPTH.get();
    CLOCK_DEPTH.set(depth + 1);
    let result = poll();
    CLOCK_DEPTH.set(depth);
    result
}

#[allow(dead_code)] // generated AOT runtime
pub fn advance_clock(ms: i64) {
    let depth = CLOCK_DEPTH.get();
    let skip = CURRENT.with_borrow(|s| s.cleaning_timers.unwrap_or(0));
    TIMERS.with_borrow_mut(|timers| {
        let step = timers
            .iter()
            .skip(skip)
            .filter(|t| t.depth == depth)
            .fold(ms.max(0) as u64, |step, t| step.min(t.remaining));
        for timer in timers.iter_mut().skip(skip).filter(|t| t.depth == depth) {
            timer.remaining -= step;
            if timer.remaining == 0 {
                timer.cancelled.get_or_init(Instant::now);
            }
        }
    });
}

async fn virtual_timeout(ms: u64, mut job: Job<'_>, span: Span) -> Fallible<Value> {
    // A cancelled parent wins over an expired timer, as on the host.
    check(span)?;
    if ms == 0 {
        return outcome(Err("timeout"), span);
    }
    let cancelled = Arc::new(OnceLock::new());
    let mut timer = Some(VirtualTimer {
        depth: CLOCK_DEPTH.get(),
        remaining: ms,
        cancelled: cancelled.clone(),
    });
    // Like a real timeout, the body starts a cleanup scope of its own, kept
    // across polls: a `defer` inside it shields this timer. Scopes outside
    // an enclosing cleanup stay shielded, as in JavaScript.
    let mut cleaning = None;
    let result = poll_fn(|cx| {
        TIMERS.with_borrow_mut(|timers| timers.push(timer.take().unwrap()));
        CANCEL_CHAIN.with_borrow_mut(|chain| chain.push(cancelled.clone()));
        let outer = CURRENT.with_borrow_mut(|s| {
            let outer = (s.cleaning, s.cleaning_chain, s.cleaning_timers, s.grace);
            (s.cleaning, s.cleaning_chain, s.cleaning_timers) =
                cleaning.unwrap_or((false, outer.1, outer.2));
            s.grace += grace(s.cleaning);
            outer
        });
        let previous = HAS_LIMIT.replace(true);
        let result = job.as_mut().poll(cx);
        HAS_LIMIT.set(previous);
        CURRENT.with_borrow_mut(|s| {
            cleaning = Some((s.cleaning, s.cleaning_chain, s.cleaning_timers));
            (s.cleaning, s.cleaning_chain, s.cleaning_timers, s.grace) = outer;
        });
        CANCEL_CHAIN.with_borrow_mut(|chain| chain.pop());
        timer = TIMERS.with_borrow_mut(|timers| timers.pop());
        result
    })
    .await;
    if let Err(error) = &result
        && error.code != "SHK-R009"
    {
        return result;
    }
    check(span)?;
    if cancelled.get().is_some() {
        outcome(Err("timeout"), span)
    } else {
        outcome(Ok(result?), span)
    }
}

pub fn timeout<'a>(ms: i64, mut job: Job<'a>, span: Span) -> Job<'a> {
    Box::pin(async move {
        let Ok(ms) = u64::try_from(ms) else {
            return outcome(Err("negative timeout"), span);
        };
        if ms > i64::MAX as u64 / 1_000_000 {
            return outcome(Err("invalid timeout"), span);
        }
        if CLOCK_DEPTH.get() != 0 {
            return virtual_timeout(ms, job, span).await;
        }
        let Some(end) = Instant::now().checked_add(Duration::from_millis(ms)) else {
            return outcome(Err("invalid timeout"), span);
        };
        let mut inner_limit = Some(end);
        let mut cleaning = false;
        let mut cleaning_chain = None;
        let result = poll_fn(|cx| {
            // A nested timeout can have an earlier deadline than its parent.
            let outer = CURRENT.with_borrow_mut(|s| {
                let outer = (s.limit, s.cleaning, s.cleaning_chain, s.grace);
                if let Some(limit) = s.limit {
                    let cap = limit + grace(cleaning);
                    inner_limit = inner_limit.map(|l| l.min(cap));
                }
                s.grace += grace(cleaning);
                (s.limit, s.cleaning, s.cleaning_chain) = (inner_limit, cleaning, cleaning_chain);
                HAS_LIMIT.set(s.limit.is_some() || TIMERS.with_borrow(|t| !t.is_empty()));
                outer
            });
            let result = job.as_mut().poll(cx);
            CURRENT.with_borrow_mut(|s| {
                (inner_limit, cleaning, cleaning_chain) = (s.limit, s.cleaning, s.cleaning_chain);
                (s.limit, s.cleaning, s.cleaning_chain, s.grace) = outer;
                HAS_LIMIT.set(s.limit.is_some() || TIMERS.with_borrow(|t| !t.is_empty()));
            });
            result
        })
        .await;
        if let Err(error) = &result
            && error.code != "SHK-R009"
        {
            return result;
        }
        check(span)?;
        if Instant::now() >= end {
            outcome(Err("timeout"), span)
        } else {
            outcome(Ok(result?), span)
        }
    })
}

/// `Task.zip`: a join whose results form a tuple (ADR 0166).
pub fn zip<'a>(jobs: Vec<Job<'a>>, span: Span) -> Job<'a> {
    let group = group(jobs, false, span);
    Box::pin(async move {
        let Value::Array(items, _) = group.await? else {
            unreachable!("a join returns an array")
        };
        let values = (0..items.len()).map(|i| items.item(i)).collect();
        Value::variant(TUPLE, values, span)
    })
}

/// `Task.all(items, limit, worker)`: groups of at most `limit` tasks, one
/// after another, with the results in item order. `worker` makes the task
/// of one item just before its group starts; for a worker closure that
/// evaluates the arguments of the task its body names (ADR 0170).
pub fn all<'a, W, F>(items: Value, limit: Value, mut worker: W, span: Span) -> Job<'a>
where
    W: FnMut(Value) -> F + 'a,
    F: Future<Output = Fallible<Job<'a>>> + 'a,
{
    Box::pin(async move {
        let Value::Array(items, _) = items else {
            unreachable!("checked Task.all items")
        };
        let limit = usize::try_from(limit.integer())
            .ok()
            .filter(|n| (1..=32).contains(n))
            .ok_or_else(|| Diagnostic::new("SHK-R005", span, "Task.all limit must be 1..32"))?;
        let mut values = Vec::with_capacity(items.len());
        let mut start = 0;
        while start < items.len() {
            check(span)?;
            let end = items.len().min(start + limit);
            let mut jobs = Vec::with_capacity(end - start);
            for i in start..end {
                jobs.push(worker(items.item(i)).await?);
            }
            let Value::Array(results, _) = group(jobs, false, span).await? else {
                unreachable!("a join returns an array")
            };
            values.extend((0..results.len()).map(|i| results.item(i)));
            start = end;
        }
        Value::array(values, span)
    })
}

/// Run a batch of pure synchronous task invocations in parallel across OS
/// threads on native targets, preserving worker limits, cancellation, and
/// deterministic argument-order output and errors (#269).
fn run_parallel_batch(
    batch: Vec<(fn(Vec<Value>, usize) -> Fallible<Value>, Vec<Value>, usize)>,
    allow_threads: bool,
    span: Span,
) -> Fallible<Vec<Value>> {
    let width = CURRENT.with_borrow(|s| s.width.max(1)) * batch.len();
    if width > 32 {
        return Err(Diagnostic::new(
            "SHK-R005",
            span,
            "join worker limit exceeded",
        ));
    }
    if batch.is_empty() {
        return Ok(Vec::new());
    }
    let (limit, measures) = CURRENT.with_borrow(|s| (s.limit, s.measures.clone()));
    let parent_chain = CANCEL_CHAIN.with_borrow(|c| c.clone());
    let task_parent = current_task_chain();
    let run_one = |f: fn(Vec<Value>, usize) -> Fallible<Value>,
                   args: Vec<Value>,
                   d: usize,
                   cancel: &Arc<OnceLock<Instant>>,
                   parent_chain: &[Arc<OnceLock<Instant>>],
                   measures: Vec<(&'static str, i64)>|
     -> (Fallible<Value>, Vec<u8>) {
        let mut state = State {
            width,
            limit,
            output: Some(Vec::new()),
            measures,
            task_chain: child_task_chain(&task_parent),
            ..State::default()
        };
        let mut chain = Vec::with_capacity(parent_chain.len() + 1);
        chain.extend(parent_chain.iter().cloned());
        chain.push(cancel.clone());
        let prev_chain = CANCEL_CHAIN.with_borrow_mut(|c| std::mem::replace(c, chain));
        CURRENT.with_borrow_mut(|s| {
            std::mem::swap(s, &mut state);
            HAS_LIMIT.set(s.limit.is_some() || TIMERS.with_borrow(|t| !t.is_empty()));
        });
        let res = if parent_chain.iter().any(|p| p.get().is_some()) || cancel.get().is_some() {
            Err(Diagnostic::new("SHK-R009", span, "task cancelled"))
        } else {
            f(args, d)
        };
        CURRENT.with_borrow_mut(|s| {
            std::mem::swap(s, &mut state);
            HAS_LIMIT.set(s.limit.is_some() || TIMERS.with_borrow(|t| !t.is_empty()));
        });
        CANCEL_CHAIN.with_borrow_mut(|c| *c = prev_chain);
        if let Err(ref e) = res
            && e.code != "SHK-R009"
            && cancel.set(Instant::now()).is_ok()
        {
            PARALLEL_CANCEL.fetch_add(1, Ordering::Relaxed);
        }
        (res, state.output.unwrap_or_default())
    };

    struct CancelGuard(Arc<OnceLock<Instant>>);
    impl Drop for CancelGuard {
        fn drop(&mut self) {
            if self.0.get().is_some() {
                PARALLEL_CANCEL.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }
    let cancel = Arc::new(OnceLock::new());
    let _guard = CancelGuard(cancel.clone());

    #[cfg(not(target_family = "wasm"))]
    let outcomes: Vec<(Fallible<Value>, Vec<u8>)> = if allow_threads && batch.len() > 1 {
        let stack_size = WORKER_STACK_SIZE.load(Ordering::Relaxed);
        let mut iter = batch.into_iter();
        let first = iter.next().unwrap();
        let rest: Vec<_> = iter.collect();
        std::thread::scope(|scope| {
            enum Slot<'s> {
                Spawned(std::thread::ScopedJoinHandle<'s, (Fallible<Value>, Vec<u8>)>),
                Deferred(
                    fn(Vec<Value>, usize) -> Fallible<Value>,
                    Arc<Mutex<Option<Vec<Value>>>>,
                    usize,
                ),
            }
            let mut slots = Vec::with_capacity(rest.len());
            for (f, args, d) in rest {
                let c = cancel.clone();
                let pc = parent_chain.clone();
                let m = measures.clone();
                let payload = Arc::new(Mutex::new(Some(args)));
                let worker_payload = payload.clone();
                match std::thread::Builder::new()
                    .stack_size(stack_size)
                    .spawn_scoped(scope, move || {
                        if let Some(init) = WORKER_STACK_INIT.get() {
                            init();
                        }
                        let args = worker_payload.lock().unwrap().take().unwrap();
                        run_one(f, args, d, &c, &pc, m)
                    }) {
                    Ok(handle) => slots.push(Slot::Spawned(handle)),
                    Err(_) => slots.push(Slot::Deferred(f, payload, d)),
                }
            }
            let mut results = Vec::with_capacity(slots.len() + 1);
            results.push(run_one(
                first.0,
                first.1,
                first.2,
                &cancel,
                &parent_chain,
                measures.clone(),
            ));
            for slot in slots {
                match slot {
                    Slot::Spawned(handle) => match handle.join() {
                        Ok(out) => results.push(out),
                        Err(payload) => std::panic::resume_unwind(payload),
                    },
                    Slot::Deferred(f, payload, d) => {
                        let args = payload.lock().unwrap().take().unwrap();
                        results.push(run_one(
                            f,
                            args,
                            d,
                            &cancel,
                            &parent_chain,
                            measures.clone(),
                        ));
                    }
                }
            }
            results
        })
    } else {
        let mut results = Vec::with_capacity(batch.len());
        for (f, args, d) in batch {
            if cancel.get().is_some() {
                results.push((
                    Err(Diagnostic::new("SHK-R009", span, "task cancelled")),
                    Vec::new(),
                ));
            } else {
                results.push(run_one(
                    f,
                    args,
                    d,
                    &cancel,
                    &parent_chain,
                    measures.clone(),
                ));
            }
        }
        results
    };

    #[cfg(target_family = "wasm")]
    let outcomes: Vec<(Fallible<Value>, Vec<u8>)> = {
        let _ = allow_threads;
        let mut results = Vec::with_capacity(batch.len());
        for (f, args, d) in batch {
            if cancel.get().is_some() {
                results.push((
                    Err(Diagnostic::new("SHK-R009", span, "task cancelled")),
                    Vec::new(),
                ));
            } else {
                results.push(run_one(
                    f,
                    args,
                    d,
                    &cancel,
                    &parent_chain,
                    measures.clone(),
                ));
            }
        }
        results
    };

    let mut written = Ok(());
    let mut values = Vec::with_capacity(outcomes.len());
    let mut error: Option<Diagnostic> = None;
    for (result, bytes) in outcomes {
        if written.is_ok() && !bytes.is_empty() {
            written = Output.write_all(&bytes);
        }
        match result {
            Ok(v) => values.push(v),
            Err(e) if error.as_ref().is_none_or(|d| d.code == "SHK-R009") => error = Some(e),
            Err(_) => {}
        }
    }
    written.map_err(|e| Diagnostic::new("SHK-R006", span, e.to_string()))?;
    if let Some(e) = error {
        return Err(e);
    }
    check(span)?;
    Ok(values)
}

/// Parallel `Task.all` for pure synchronous worker functions (#269).
/// Falls back to cooperative `all` when running inside a single-threaded
/// cooperative `group` (`Task.select` / mixed `Task.join`) so siblings still
/// make progress and observe cancellation.
#[allow(
    dead_code,
    clippy::too_many_arguments,
    reason = "called by generated native AOT code"
)]
pub fn all_parallel<'a, P>(
    items: Value,
    limit: Value,
    mut prepare: P,
    func: fn(Vec<Value>, usize) -> Fallible<Value>,
    async_func: fn(Vec<Value>, usize) -> Job<'static>,
    d: usize,
    allow_threads: fn() -> bool,
    span: Span,
) -> Job<'a>
where
    P: FnMut(Value) -> Fallible<Vec<Value>> + 'a,
{
    Box::pin(async move {
        if CURRENT.with_borrow(|s| s.cooperative) {
            return all(
                items,
                limit,
                move |item| std::future::ready(prepare(item).map(|args| async_func(args, d))),
                span,
            )
            .await;
        }
        let Value::Array(items, _) = items else {
            unreachable!("checked Task.all items")
        };
        let limit = usize::try_from(limit.integer())
            .ok()
            .filter(|n| (1..=32).contains(n))
            .ok_or_else(|| Diagnostic::new("SHK-R005", span, "Task.all limit must be 1..32"))?;
        let mut values = Vec::with_capacity(items.len());
        let mut start = 0;
        while start < items.len() {
            check(span)?;
            let end = items.len().min(start + limit);
            let mut batch = Vec::with_capacity(end - start);
            for i in start..end {
                batch.push((func, prepare(items.item(i))?, d));
            }
            values.extend(run_parallel_batch(batch, allow_threads(), span)?);
            start = end;
        }
        Value::array(values, span)
    })
}

/// Parallel `Task.join` / `Task.zip` for pure synchronous task calls (#269).
#[allow(
    dead_code,
    clippy::type_complexity,
    reason = "called by generated native AOT code"
)]
pub fn group_parallel<'a>(
    tasks: Vec<(
        fn(Vec<Value>, usize) -> Fallible<Value>,
        fn(Vec<Value>, usize) -> Job<'static>,
        Vec<Value>,
        usize,
    )>,
    tuple: bool,
    allow_threads: fn() -> bool,
    span: Span,
) -> Job<'a> {
    Box::pin(async move {
        if CURRENT.with_borrow(|s| s.cooperative) {
            let jobs: Vec<Job<'a>> = tasks
                .into_iter()
                .map(|(_, af, args, d)| af(args, d))
                .collect();
            return if tuple {
                zip(jobs, span).await
            } else {
                group(jobs, false, span).await
            };
        }
        let sync_tasks = tasks
            .into_iter()
            .map(|(f, _, args, d)| (f, args, d))
            .collect();
        let values = run_parallel_batch(sync_tasks, allow_threads(), span)?;
        if tuple {
            Value::variant(TUPLE, values, span)
        } else {
            Value::array(values, span)
        }
    })
}

pub fn group<'a>(jobs: Vec<Job<'a>>, select: bool, span: Span) -> Job<'a> {
    Box::pin(async move {
        let width = CURRENT.with_borrow(|s| s.width.max(1)) * jobs.len();
        if width > 32 {
            return Err(Diagnostic::new(
                "SHK-R005",
                span,
                "join worker limit exceeded",
            ));
        }
        let parent_console_depth = CONSOLE_DEPTH.get().map_or(0, |f| f());
        let scope = CURRENT.with_borrow(|s| {
            Arc::new(Scope {
                end: OnceLock::new(),
                outer: s.scope.clone(),
                grace: s.grace,
            })
        });
        let task_parent = current_task_chain();
        let mut children: Vec<_> = jobs
            .into_iter()
            .map(|job| {
                let state = State {
                    scope: Some(scope.clone()),
                    cooperative: true,
                    buffered: true,
                    console_base: parent_console_depth,
                    width,
                    output: Some(Vec::new()),
                    output_breaks: Vec::new(),
                    measures: CURRENT.with_borrow(|s| s.measures.clone()),
                    task_chain: child_task_chain(&task_parent),
                    ..State::default()
                };
                (job, state, None)
            })
            .collect();
        let mut first = None;
        // Output streams in argument order (ADR 0166): the first unfinished
        // task writes through after each poll, later ones wait their turn.
        let mut head = 0;
        let mut written: Fallible<()> = Ok(());
        // The branches of a select start in argument order: each one once the
        // branch before it waits or has run for long. One that ends without a
        // wait wins over all later ones (ADR 0462).
        let mut started = if select { 1 } else { children.len() };
        poll_fn(|cx| {
            let mut pending = false;
            let mut looping = true;
            for (i, (job, state, value)) in children.iter_mut().enumerate() {
                if value.is_some() {
                    continue;
                }
                if i >= started {
                    if first.is_none() {
                        break;
                    }
                    *value = Some(Err(Diagnostic::new("SHK-R009", span, "task cancelled")));
                    continue;
                }
                state.looping = false;
                let limit = CURRENT
                    .with_borrow(|s| s.limit)
                    .into_iter()
                    .chain(scope.end.get().copied())
                    .min();
                state.limit = limit.map(|n| n + grace(state.cleaning));
                CURRENT.with_borrow_mut(|s| {
                    std::mem::swap(s, state);
                    HAS_LIMIT.set(s.limit.is_some() || TIMERS.with_borrow(|t| !t.is_empty()));
                });
                let result = job.as_mut().poll(cx);
                CURRENT.with_borrow_mut(|s| {
                    std::mem::swap(s, state);
                    HAS_LIMIT.set(s.limit.is_some() || TIMERS.with_borrow(|t| !t.is_empty()));
                });
                if let Poll::Ready(result) = result {
                    first.get_or_insert(i);
                    if select || result.is_err() {
                        let now = Instant::now();
                        if scope.end.set(now).is_ok() {
                            wake_at(now);
                        }
                    }
                    *value = Some(result);
                } else {
                    pending = true;
                    looping &= state.looping;
                    if !state.looping {
                        started = started.max(i + 2);
                    }
                }
            }
            CURRENT.with_borrow_mut(|s| s.looping = pending && looping);
            while let Some((_, state, value)) = children.get_mut(head) {
                let output = state.output.as_mut().expect("task output");
                if written.is_ok() && !output.is_empty() {
                    let (parent_buffered, parent_base) =
                        CURRENT.with_borrow(|s| (s.buffered, s.console_base));
                    let cur_depth = CONSOLE_DEPTH.get().map_or(0, |f| f());
                    if parent_buffered && cur_depth <= parent_base {
                        // Nested group inside an outer buffered child: forward
                        // each write chunk into the parent child's ordered buffer.
                        let mut start = 0;
                        for &end in &state.output_breaks {
                            if end > start && end <= output.len() {
                                let chunk = String::from_utf8_lossy(&output[start..end]);
                                if let Err(e) = write_group_chunk(&chunk) {
                                    written = Err(Diagnostic::new("SHK-R006", span, e.to_string()));
                                    break;
                                }
                                start = end;
                            }
                        }
                        if written.is_ok() && start < output.len() {
                            let chunk = String::from_utf8_lossy(&output[start..]);
                            if let Err(e) = write_group_chunk(&chunk) {
                                written = Err(Diagnostic::new("SHK-R006", span, e.to_string()));
                            }
                        }
                    } else if cur_depth > parent_base
                        && let Some(sink) = CONSOLE_SINK.get()
                    {
                        let mut start = 0;
                        for &end in &state.output_breaks {
                            if end > start && end <= output.len() {
                                let chunk = String::from_utf8_lossy(&output[start..end]);
                                if let Err(e) = sink(&chunk, span) {
                                    written = Err(e);
                                    break;
                                }
                                start = end;
                            }
                        }
                        if written.is_ok() && start < output.len() {
                            let chunk = String::from_utf8_lossy(&output[start..]);
                            if let Err(e) = sink(&chunk, span) {
                                written = Err(e);
                            }
                        }
                    } else if let Err(e) = Output.write_all(output) {
                        written = Err(Diagnostic::new("SHK-R006", span, e.to_string()));
                    }
                }
                output.clear();
                state.output_breaks.clear();
                if value.is_none() {
                    break;
                }
                head += 1;
            }
            if pending {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        written?;
        let mut values = Vec::new();
        let mut error = None;
        for (i, (_, _, result)) in children.into_iter().enumerate() {
            match result.unwrap() {
                Ok(v) if !select || Some(i) == first => values.push(v),
                Err(e) if e.code != "SHK-R009" && error.is_none() => error = Some(e),
                _ => {}
            }
        }
        if let Some(e) = error {
            return Err(e);
        }
        check(span)?;
        if select {
            values.insert(0, Value::Lit(Literal::Int(first.unwrap() as i64)));
            Value::variant(TUPLE, values, span)
        } else {
            Value::array(values, span)
        }
    })
}

/// The error of a channel wait that every task can only wait on (ADR 0136).
const DEADLOCKED: &str = "deadlock: every task is waiting on a channel or lock";
/// How long a channel or lock wait may block: `timeout_ms` from the policy,
/// never below 10 seconds (ADR 0136, #325).
fn channel_wait() -> Duration {
    Duration::from_millis(u64::from(SLEEP_LIMIT_MS.load(Ordering::Relaxed)))
}

// Channels of AOT programs (ADR 0181). One thread polls every task, so the
// lock never waits; it only lets a channel live in a `Value::Handle`.
struct Node(usize);
impl Node {
    fn new() -> Self {
        Self(OWNERS.with_borrow_mut(|graph| graph.node()))
    }
}
impl Drop for Node {
    fn drop(&mut self) {
        let _ = OWNERS.try_with(|graph| graph.borrow_mut().release(self.0));
    }
}

struct Item {
    value: Value,
    bytes: usize,
    targets: Vec<(usize, usize)>,
}

impl Item {
    fn new(value: &Value) -> Result<Self, String> {
        let (bytes, targets) = crate::ownership::measure(value, |data| {
            data.downcast_ref::<Channel>()
                .map(|c| c.id())
                .or_else(|| data.downcast_ref::<StateCell>().map(|c| c.node.0))
                .or_else(|| crate::pubsub::node::<Node>(data))
        })?;
        Ok(Self {
            value: value.clone(),
            bytes,
            targets,
        })
    }
}

type Channel = channels::Channel<Node>;

#[derive(Clone, Copy)]
struct Tasks;
impl channels::Scheduler for Tasks {
    fn changed(&self) {
        progress();
    }
    /// The scopes and the grace of the current task do not change while it
    /// waits. Later it only gets more reasons to stop.
    fn probe(&self) -> channels::Probe {
        let (limit, mut scope, mut grace, shield) =
            CURRENT.with_borrow(|s| (s.limit, s.scope.clone(), s.grace, s.cleaning_chain));
        let mut ends = Vec::new();
        while let Some(s) = scope {
            scope = s.outer.clone();
            ends.push((s.clone(), grace));
            grace += s.grace;
        }
        // Virtual timeouts, as in `check_slow`.
        let timers = CANCEL_CHAIN.with_borrow(|chain| {
            let shielded = |i| self::grace(shield.is_some_and(|outer| i < outer));
            let timers = chain.iter().enumerate();
            timers
                .map(|(i, end)| (end.clone(), shielded(i)))
                .collect::<Vec<_>>()
        });
        Box::new(move || {
            let now = Instant::now();
            let over =
                |end: &OnceLock<Instant>, grace| end.get().is_some_and(|&t| now >= t + grace);
            limit.is_some_and(|t| now >= t)
                || ends.iter().any(|(s, grace)| over(&s.end, *grace))
                || timers.iter().any(|(end, grace)| over(end, *grace))
        })
    }
}

fn channel_of(v: &Value) -> Arc<Channel> {
    let Value::Handle(_, data) = v else {
        unreachable!("checked channel")
    };
    data.clone().downcast().expect("checked channel")
}

/// Retry `attempt` on every poll until it completes. Like the
/// interpreter's waits, cancellation of the task's scope and the 10 s wait
/// limit end the wait first; a wait outside `Task.timeout` reports a
/// deadlock once no task can make progress.
async fn wait_for<T>(attempt: impl FnMut() -> Result<Option<T>, String>) -> Result<T, String> {
    wait_until(attempt, |attempt| attempt(), |_| None).await
}

/// `wait_for` on the state `s`. `abandon` ends a wait that failed, although
/// its task is not cancelled: the operation may have been completed by
/// another task since the last poll.
async fn wait_until<S, T>(
    mut s: S,
    mut attempt: impl FnMut(&mut S) -> Result<Option<T>, String>,
    mut abandon: impl FnMut(&mut S) -> Option<T>,
) -> Result<T, String> {
    let limit = Instant::now() + channel_wait();
    // Whether this wait was counted as blocked in the previous poll.
    let mut blocked = false;
    poll_fn(|_| {
        let now = Instant::now();
        let deadline = CURRENT.with_borrow(|s| s.limit);
        if deadline.is_some_and(|end| now >= end) {
            return Poll::Ready(Err(channels::CANCELLED.into()));
        }
        // Every wait that was blocked when no task could progress reports
        // the deadlock, even if a task that reported it earlier in this
        // poll released what it waits for: the interpreter's waiters all
        // see the deadlock at once (ADR 0186).
        let stalled = std::mem::take(&mut blocked) && DEADLOCK.get().is_some();
        let result = if now >= limit {
            abandon(&mut s).map(Some).ok_or(channels::CANCELLED.into())
        } else if stalled {
            abandon(&mut s).map(Some).ok_or(DEADLOCKED.into())
        } else {
            attempt(&mut s)
        };
        match result {
            Err(e) => return Poll::Ready(Err(e)),
            Ok(Some(value)) => {
                PROGRESS.set(PROGRESS.get() + 1);
                return Poll::Ready(Ok(value));
            }
            Ok(None) => {}
        }
        match deadline {
            // A wait under Task.timeout resumes when its timer fires, so it
            // never counts as blocked.
            Some(end) => wake_at(end.min(limit)),
            None => {
                blocked = true;
                WAITING.set(WAITING.get() + 1);
                WAIT_LIMIT.set(Some(WAIT_LIMIT.get().map_or(limit, |l| l.min(limit))));
            }
        }
        Poll::Pending
    })
    .await
}

/// `Channel.new`, `send`, `recv`, `select` and `close` with the
/// interpreter's limits and messages (ADR 0181).
pub fn channel(name: &str, args: Vec<Value>, span: Span) -> Job<'static> {
    let name = name.to_owned();
    Box::pin(async move {
        check(span)?;
        let unit = Value::Lit(Literal::Unit);
        let result = match name.as_str() {
            op if op.starts_with("Watch.") || op.starts_with("Broadcast.") => {
                wait_for(|| crate::pubsub::attempt(op, &args, Node::new)).await
            }
            "Channel.len" => Ok(Value::Lit(Literal::Int(channel_of(&args[0]).len() as i64))),
            "Channel.is_closed" => Ok(Value::Lit(Literal::Bool(channel_of(&args[0]).is_closed()))),
            "Channel.try_send" => channels::Sender::new(channel_of(&args[0]), &args[1], Tasks)
                .and_then(|mut sender| sender.attempt(false))
                .map(|sent| {
                    if sent {
                        progress()
                    }
                    Value::Lit(Literal::Bool(sent))
                }),
            "Channel.try_recv" => {
                match channels::Receiver::new(vec![channel_of(&args[0])], 0, Tasks)
                    .and_then(|mut receiver| receiver.attempt(false))
                {
                    Ok(Some((_, None))) => Err("channel closed".into()),
                    Ok(Some((_, Some(v)))) => {
                        progress();
                        Value::variant("Some", vec![v], span).map_err(|e| e.message)
                    }
                    Ok(None) => Value::variant("None", vec![], span).map_err(|e| e.message),
                    Err(e) => Err(e),
                }
            }
            "Channel.new" => channels::capacity(args[0].integer()).map(|capacity| {
                Value::Handle("Channel", Arc::new(Channel::new(Node::new(), capacity)))
            }),
            "Channel.close" => {
                channel_of(&args[0]).close();
                progress();
                Ok(unit)
            }
            "Channel.send" => match channels::Sender::new(channel_of(&args[0]), &args[1], Tasks) {
                Ok(sender) => wait_until(
                    sender,
                    |sender| Ok(sender.attempt(true)?.then_some(())),
                    |sender| sender.abandon().then_some(()),
                )
                .await
                .map(|()| unit),
                Err(e) => Err(e),
            },
            "Channel.recv" | "Channel.select" | "Channel.select_from" => {
                let select = name != "Channel.recv";
                let start = if name == "Channel.select_from" {
                    args[1].integer()
                } else {
                    0
                };
                let channels: Vec<_> = if select {
                    let Value::Array(items, _) = &args[0] else {
                        unreachable!("checked channel array")
                    };
                    (0..items.len()).map(|i| items.item(i)).collect()
                } else {
                    args
                };
                let channels = channels.iter().map(channel_of).collect();
                let received = match channels::Receiver::new(channels, start, Tasks) {
                    Ok(receiver) => {
                        wait_until(
                            receiver,
                            |receiver| receiver.attempt(true),
                            |receiver| receiver.abandon(),
                        )
                        .await
                    }
                    Err(e) => Err(e),
                };
                received.and_then(|(i, item)| {
                    let value = match item {
                        Some(v) => Value::variant("Some", vec![v], span),
                        None => Value::variant("None", vec![], span),
                    };
                    let value = if select {
                        value.and_then(|v| {
                            Value::variant(TUPLE, vec![Value::Lit(Literal::Int(i as i64)), v], span)
                        })
                    } else {
                        value
                    };
                    value.map_err(|e| e.message)
                })
            }
            _ => unreachable!("checked channel operation"),
        };
        check(span)?;
        match result {
            Ok(value) => outcome(Ok(value), span),
            Err(message) => outcome(Err(&message), span),
        }
    })
}

fn progress() {
    PROGRESS.set(PROGRESS.get() + 1);
}

// Locks of AOT programs (ADR 0186). A gate holds the free permits of a
// `Mutex` or `Semaphore` and the tickets of its waiters. Like the
// interpreter's Tokio semaphore, a free permit goes to the oldest waiter,
// and a task that is not yet waiting cannot overtake one.
struct Gate(Mutex<Permits>);

struct Permits {
    free: usize,
    capacity: usize,
    waiters: VecDeque<u64>,
    next: u64,
    holders: BTreeMap<u64, usize>,
}

impl Permits {
    fn hold(&mut self, owner: u64) {
        *self.holders.entry(owner).or_insert(0) += 1;
    }
    fn release(&mut self, owner: u64) {
        if let Some(count) = self.holders.get_mut(&owner) {
            *count -= 1;
            if *count == 0 {
                self.holders.remove(&owner);
            }
        }
    }
    fn held_by(&self, chain: &[u64]) -> usize {
        chain
            .iter()
            .map(|id| self.holders.get(id).copied().unwrap_or(0))
            .sum()
    }
}

impl Gate {
    fn new(permits: usize) -> Self {
        Self(Mutex::new(Permits {
            free: permits,
            capacity: permits,
            waiters: VecDeque::new(),
            next: 0,
            holders: BTreeMap::new(),
        }))
    }

    fn permits(&self) -> std::sync::MutexGuard<'_, Permits> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A held permit. Releasing it, even when its task fails or is
/// cancelled, is progress: a waiter may take it next (ADR 0136).
struct Permit(Arc<Gate>, u64);
impl Drop for Permit {
    fn drop(&mut self) {
        {
            let mut permits = self.0.permits();
            permits.release(self.1);
            permits.free += 1;
        }
        progress();
    }
}

/// A waiter's place in line, given up when its wait ends early.
struct Ticket(Arc<Gate>, Option<u64>);
impl Drop for Ticket {
    fn drop(&mut self) {
        let Some(id) = self.1 else { return };
        let mut permits = self.0.permits();
        let first = permits.waiters.front() == Some(&id);
        permits.waiters.retain(|&w| w != id);
        // The next waiter may now take a free permit.
        if first && permits.free > 0 && !permits.waiters.is_empty() {
            progress();
        }
    }
}

async fn acquire(gate: Arc<Gate>) -> Result<Permit, String> {
    let chain = current_task_chain();
    let owner = chain[0];
    let id = {
        let mut permits = gate.permits();
        if permits.waiters.is_empty() && permits.free > 0 {
            permits.free -= 1;
            permits.hold(owner);
            drop(permits);
            return Ok(Permit(gate, owner));
        }
        if permits.held_by(&chain) >= permits.capacity {
            return Err(REENTRANT_ACQUIRE.into());
        }
        let id = permits.next;
        permits.next += 1;
        permits.waiters.push_back(id);
        id
    };
    let mut ticket = Ticket(gate.clone(), Some(id));
    wait_for(|| {
        let mut permits = gate.permits();
        if permits.waiters.front() == Some(&id) && permits.free > 0 {
            permits.free -= 1;
            permits.waiters.pop_front();
            permits.hold(owner);
            Ok(Some(()))
        } else {
            Ok(None)
        }
    })
    .await?;
    ticket.1 = None;
    Ok(Permit(gate, owner))
}

/// The state of a `Mutex[T]`, charged and linked like a channel message.
struct StateCell {
    node: Node,
    gate: Arc<Gate>,
    state: Mutex<Item>,
}

impl StateCell {
    fn new(value: &Value) -> Result<Self, String> {
        let state = Item::new(value)?;
        let node = Node::new();
        OWNERS.with_borrow_mut(|graph| graph.attach(node.0, &state.targets))?;
        Ok(Self {
            node,
            gate: Arc::new(Gate::new(1)),
            state: Mutex::new(state),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Item> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Replace the state, or keep it when the next state is rejected.
    fn commit(&self, value: &Value, span: Span) -> Result<(), String> {
        let item = Item::new(value)?;
        if check(span).is_err() {
            return Err("task cancelled".into());
        }
        OWNERS.with_borrow_mut(|graph| graph.attach(self.node.0, &item.targets))?;
        let old = std::mem::replace(&mut *self.state(), item);
        OWNERS.with_borrow_mut(|graph| graph.detach(self.node.0, &old.targets));
        Ok(())
    }
}

fn gate_of(v: &Value) -> Arc<Gate> {
    let Value::Handle(_, data) = v else {
        unreachable!("checked lock")
    };
    match data.clone().downcast::<StateCell>() {
        Ok(cell) => cell.gate.clone(),
        Err(data) => data.downcast().expect("checked lock"),
    }
}

fn atomic_of(v: &Value) -> Arc<crate::atomic::Atomic> {
    let Value::Handle(_, data) = v else {
        unreachable!("checked atomic")
    };
    data.clone().downcast().expect("checked atomic")
}

/// Whether `v` is a `Mutex[T]`, whose `Mutex.with` takes an update
/// function instead of a task.
pub fn holds_state(v: &Value) -> bool {
    matches!(v, Value::Handle(_, data) if data.is::<StateCell>())
}

/// `Mutex.new`, `Semaphore.new` and the `Atomic` operations with the
/// interpreter's results and messages (ADR 0186).
pub fn lock(name: &str, args: Vec<Value>, span: Span) -> Job<'static> {
    let name = name.to_owned();
    Box::pin(async move {
        check(span)?;
        let result: Result<Value, String> = match name.as_str() {
            "Mutex.new" if !args.is_empty() => {
                StateCell::new(&args[0]).map(|cell| Value::Handle("Mutex", Arc::new(cell)))
            }
            "Mutex.new" => Ok(Value::Handle("Mutex", Arc::new(Gate::new(1)))),
            "Semaphore.new" => match args[0].integer() {
                n @ 1..=1024 => Ok(Value::Handle("Semaphore", Arc::new(Gate::new(n as usize)))),
                _ => Err("expected a capacity of 1..1024".into()),
            },
            "Atomic.new" => Ok(Value::Handle(
                "Atomic",
                Arc::new(crate::atomic::Atomic::new(&args[0])),
            )),
            "Atomic.load" => Ok(atomic_of(&args[0]).load()),
            "Atomic.store" => {
                atomic_of(&args[0]).store(&args[1]);
                Ok(Value::Lit(Literal::Unit))
            }
            "Atomic.fetch_add" => atomic_of(&args[0])
                .fetch_add(args[1].integer())
                .map(|prior| Value::Lit(Literal::Int(prior)))
                .map_err(String::from),
            "Atomic.compare_exchange" => Ok(Value::Lit(Literal::Bool(
                atomic_of(&args[0]).compare_exchange(&args[1], &args[2]),
            ))),
            _ => unreachable!("checked lock operation"),
        };
        match result {
            Ok(value) => outcome(Ok(value), span),
            Err(message) => outcome(Err(&message), span),
        }
    })
}

/// `Mutex.with(lock, task)` and `Semaphore.with(gate, task)`: run `job`
/// under a permit, released when it ends in any way. `Ok(value)`, or the
/// error of a wait that did not get a permit.
pub fn guarded<'a>(gate: Value, job: Job<'a>, span: Span) -> Job<'a> {
    Box::pin(async move {
        check(span)?;
        let result = match acquire(gate_of(&gate)).await {
            Ok(permit) => {
                let value = job.await;
                drop(permit);
                Ok(value?)
            }
            Err(message) => Err(message),
        };
        // As in the interpreter, a task whose scope was cancelled meanwhile
        // ends with the cancellation.
        check(span)?;
        match result {
            Ok(value) => outcome(Ok(value), span),
            Err(message) => outcome(Err(&message), span),
        }
    })
}

/// `Mutex.with(m, update)` of a `Mutex[T]`: under its permit, `update`
/// maps the state to the pair of the next state and the result. A trap
/// in `update` or a rejected next state keeps the prior state.
pub fn update<'a>(
    gate: Value,
    update: impl FnOnce(Value) -> Fallible<Value> + 'a,
    span: Span,
) -> Job<'a> {
    Box::pin(async move {
        check(span)?;
        let Value::Handle(_, data) = &gate else {
            unreachable!("checked mutex")
        };
        let cell: Arc<StateCell> = data.clone().downcast().expect("checked mutex state");
        let result = match acquire(cell.gate.clone()).await {
            Ok(_permit) => {
                let state = cell.state().value.clone();
                let Value::Variant(_, pair, _) = update(state)? else {
                    unreachable!("checked mutex update")
                };
                cell.commit(&pair[0], span).map(|()| pair[1].clone())
            }
            Err(message) => Err(message),
        };
        check(span)?;
        match result {
            Ok(value) => outcome(Ok(value), span),
            Err(message) => outcome(Err(&message), span),
        }
    })
}

impl crate::pubsub::Storage for Node {
    type Item = Item;
    fn id(&self) -> usize {
        self.0
    }
    fn measure(value: &Value) -> Result<Item, String> {
        Item::new(value)
    }
    fn attach(&self, item: &Item) -> Result<(), String> {
        OWNERS.with_borrow_mut(|graph| graph.attach(self.0, &item.targets))?;
        Ok(())
    }
    fn remove(&self, item: &Item) {
        OWNERS.with_borrow_mut(|graph| graph.detach(self.0, &item.targets))
    }
    fn read(item: &Item) -> (&Value, usize) {
        (&item.value, item.bytes)
    }
    fn take(item: Item) -> Value {
        item.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(name: &str, args: Vec<Value>) -> Job<'static> {
        channel(name, args, Span::default())
    }
    fn number(n: i64) -> Value {
        Value::Lit(Literal::Int(n))
    }
    fn run(job: Job) -> String {
        block_on(job).unwrap().to_string()
    }
    fn winner() -> Job<'static> {
        Box::pin(std::future::ready(Ok(number(9))))
    }
    fn failure() -> Job<'static> {
        let error = Diagnostic::new("SHK-R001", Span::default(), "failed");
        Box::pin(std::future::ready(Err(error)))
    }
    fn channel_new() -> Value {
        let handle = Channel::new(Node::new(), 0);
        Value::Handle("Channel", Arc::new(handle))
    }
    /// The waiting sides of a rendezvous on `c`, each with the attempt of its
    /// partner and what that gives when nobody waits.
    fn sides(c: &Value) -> [(Job<'static>, Job<'static>, &'static str); 2] {
        let one = |op_name| op(op_name, vec![c.clone()]);
        let two = |op_name| op(op_name, vec![c.clone(), number(1)]);
        [
            (two("Channel.send"), one("Channel.try_recv"), "Ok(None)"),
            (one("Channel.recv"), two("Channel.try_send"), "Ok(false)"),
        ]
    }

    #[test]
    fn zero_sleep_keeps_the_select_turn() {
        let span = Span::default();
        let zero = Box::pin(async move {
            clock("Task.sleep", vec![number(0)], span).await?;
            Ok(number(0))
        });
        let boom = Box::pin(async { panic!("later branch started") });
        assert_eq!(run(group(vec![zero, boom], true, span)), "(0, 0)");
    }

    /// The loser of a select has not been polled since the select was
    /// decided when the next child of the zip looks for a partner.
    #[test]
    fn a_decided_group_offers_no_rendezvous() {
        let span = Span::default();
        for i in 0..2 {
            let c = channel_new();
            let (waiting, attempt, nobody) = sides(&c).into_iter().nth(i).unwrap();
            let race = group(vec![waiting, winner()], true, span);
            assert_eq!(
                run(zip(vec![race, attempt], span)),
                format!("((1, 9), {nobody})")
            );
            assert_eq!(channel_of(&c).len(), 0);
            // Also through a group inside the loser.
            let (waiting, attempt, nobody) = sides(&c).into_iter().nth(i).unwrap();
            let race = group(vec![zip(vec![waiting], span), winner()], true, span);
            assert_eq!(
                run(zip(vec![race, attempt], span)),
                format!("((1, 9), {nobody})")
            );
            // Without a winner they meet.
            let (waiting, attempt, _) = sides(&c).into_iter().nth(i).unwrap();
            let text = run(zip(vec![waiting, attempt], span));
            assert_eq!(
                text,
                ["(Ok(()), Ok(Some(1)))", "(Ok(Some(1)), Ok(true))"][i]
            );
            assert_eq!(channel_of(&c).len(), 0);
        }
    }

    /// A join that failed, and a timeout that ran out while another task
    /// computed, also stop what waits in them.
    #[test]
    fn failures_and_deadlines_revoke_a_rendezvous() {
        let span = Span::default();
        for i in 0..2 {
            let c = channel_new();
            let (waiting, attempt, nobody) = sides(&c).into_iter().nth(i).unwrap();
            let seen = Arc::new(Mutex::new(String::new()));
            let store = seen.clone();
            let attempt: Job = Box::pin(async move {
                *store.lock().unwrap() = attempt.await?.to_string();
                Ok(number(0))
            });
            let failing = zip(vec![waiting, failure()], span);
            assert!(block_on(zip(vec![failing, attempt], span)).is_err());
            assert_eq!(*seen.lock().unwrap(), nobody);

            let (waiting, attempt, nobody) = sides(&c).into_iter().nth(i).unwrap();
            let busy: Job = Box::pin(async move {
                std::thread::sleep(Duration::from_millis(20));
                attempt.await
            });
            assert_eq!(
                run(zip(vec![timeout(5, waiting, span), busy], span)),
                format!("(Err(\"timeout\"), {nobody})")
            );
            assert_eq!(channel_of(&c).len(), 0);
        }
    }

    /// The 250 ms of a cleanup also hold for what it waits for.
    #[test]
    fn a_cleanup_of_a_decided_group_may_still_meet() {
        let span = Span::default();
        for i in 0..2 {
            let c = channel_new();
            let (waiting, attempt, _) = sides(&c).into_iter().nth(i).unwrap();
            let cleaning: Job = Box::pin(async move {
                let _cleanup = cleanup();
                waiting.await
            });
            let race = group(vec![cleaning, winner()], true, span);
            let expected = ["((1, 9), Ok(Some(1)))", "((1, 9), Ok(true))"][i];
            assert_eq!(run(zip(vec![race, attempt], span)), expected);
            assert_eq!(channel_of(&c).len(), 0);
        }
    }
}
