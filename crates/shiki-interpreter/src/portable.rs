//! Cooperative tasks shared by standalone Rust output and the Wasm evaluator.
//! The only external wakeups are monotonic timers. A browser requests one poll
//! per event-loop turn, while standalone programs park the current thread.
use crate::value::Value;
use shiki_syntax::{Diagnostic, Fallible, Literal, Span, TUPLE};
use std::{
    cell::{Cell, RefCell},
    future::{Future, poll_fn},
    io::{self, Write},
    pin::Pin,
    task::{Context, Poll, Waker},
    time::{Duration, Instant, SystemTime},
};

pub type Job<'a> = Pin<Box<dyn Future<Output = Fallible<Value>> + 'a>>;

#[derive(Default)]
struct State {
    limit: Option<Instant>,
    cleaning: bool,
    width: usize,
    ticks: u32,
    output: Option<Vec<u8>>,
    measures: Vec<(&'static str, i64)>,
}
thread_local! {
    static CURRENT: RefCell<State> = RefCell::new(State::default());
    static WAKE: Cell<Option<Instant>> = const { Cell::new(None) };
    static BROWSER: Cell<bool> = const { Cell::new(false) };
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
    match job.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => Ok(result),
        Poll::Pending => {
            let now = Instant::now();
            Err(WAKE.get().unwrap_or(now).saturating_duration_since(now))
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

pub fn check(span: Span) -> Fallible<()> {
    if CURRENT.with_borrow(|s| s.limit.is_some_and(|end| Instant::now() >= end)) {
        Err(Diagnostic::new("SHK-R009", span, "task cancelled"))
    } else {
        Ok(())
    }
}

// Make long-running loops cooperative even when their body has no awaits.
pub async fn checkpoint(span: Span) -> Fallible<()> {
    let pause = CURRENT.with_borrow_mut(|s| {
        s.ticks = s.ticks.wrapping_add(1);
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

pub struct Cleanup(bool);
pub fn cleanup() -> Cleanup {
    CURRENT.with_borrow_mut(|s| {
        let outer = !std::mem::replace(&mut s.cleaning, true);
        if outer {
            s.limit = s.limit.map(|n| n + Duration::from_millis(250));
        }
        Cleanup(outer)
    })
}
impl Drop for Cleanup {
    fn drop(&mut self) {
        if self.0 {
            CURRENT.with_borrow_mut(|s| {
                s.cleaning = false;
                s.limit = s.limit.map(|n| n - Duration::from_millis(250));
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
                if ms > 10_000 {
                    return outcome(
                        Err("duration exceeds 10 seconds; raise timeout_ms in the policy"),
                        span,
                    );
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

pub fn timeout<'a>(ms: i64, mut job: Job<'a>, span: Span) -> Job<'a> {
    Box::pin(async move {
        let Ok(ms) = u64::try_from(ms) else {
            return outcome(Err("negative timeout"), span);
        };
        let Some(end) = Instant::now().checked_add(Duration::from_millis(ms)) else {
            return outcome(Err("invalid timeout"), span);
        };
        let mut inner_limit = Some(end);
        let mut cleaning = false;
        let result = poll_fn(|cx| {
            // A nested timeout can have an earlier deadline than its parent.
            let outer = CURRENT.with_borrow_mut(|s| {
                let outer = (s.limit, s.cleaning);
                if let Some(limit) = s.limit {
                    let cap = if cleaning {
                        limit + Duration::from_millis(250)
                    } else {
                        limit
                    };
                    inner_limit = inner_limit.map(|l| l.min(cap));
                }
                (s.limit, s.cleaning) = (inner_limit, cleaning);
                outer
            });
            let result = job.as_mut().poll(cx);
            CURRENT.with_borrow_mut(|s| {
                (inner_limit, cleaning) = (s.limit, s.cleaning);
                (s.limit, s.cleaning) = outer;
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
        let mut children: Vec<_> = jobs
            .into_iter()
            .map(|job| {
                let state = State {
                    width,
                    output: Some(Vec::new()),
                    measures: CURRENT.with_borrow(|s| s.measures.clone()),
                    ..State::default()
                };
                (job, state, None)
            })
            .collect();
        let mut first = None;
        let mut cancel = None;
        // Output streams in argument order (ADR 0166): the first unfinished
        // task writes through after each poll, later ones wait their turn.
        let mut head = 0;
        let mut written = Ok(());
        poll_fn(|cx| {
            let mut pending = false;
            for (i, (job, state, value)) in children.iter_mut().enumerate() {
                if value.is_some() {
                    continue;
                }
                let limit = CURRENT
                    .with_borrow(|s| s.limit)
                    .into_iter()
                    .chain(cancel)
                    .min();
                state.limit = limit.map(|n| {
                    if state.cleaning {
                        n + Duration::from_millis(250)
                    } else {
                        n
                    }
                });
                CURRENT.with_borrow_mut(|s| std::mem::swap(s, state));
                let result = job.as_mut().poll(cx);
                CURRENT.with_borrow_mut(|s| std::mem::swap(s, state));
                if let Poll::Ready(result) = result {
                    first.get_or_insert(i);
                    if (select || result.is_err()) && cancel.is_none() {
                        let now = Instant::now();
                        cancel = Some(now);
                        wake_at(now);
                    }
                    *value = Some(result);
                } else {
                    pending = true;
                }
            }
            while let Some((_, state, value)) = children.get_mut(head) {
                let output = state.output.as_mut().expect("task output");
                if written.is_ok() && !output.is_empty() {
                    written = Output.write_all(output);
                }
                output.clear();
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
        written.map_err(|e| Diagnostic::new("SHK-R006", span, e.to_string()))?;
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
