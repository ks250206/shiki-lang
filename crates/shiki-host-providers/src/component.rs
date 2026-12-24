//! `Wit.call` and `Wit.call_unit` of native programs (ADR 0349, ADR 0365).
//! `shiki-wit` makes the calls, as it does for the interpreter. This file
//! gives each one a thread and lets the calling task wait for it.
//!
//! Only `shiki_host_v2_component_*` refer to this module, so the linker drops
//! it, and `shiki-wit` with it, from every program without a WIT call.
use crate::{
    ARGUMENT, BUSY, FAILED, FINISHED, INVALID, OK,
    exec::{Body, External, attempt, with},
    guard, put,
};
use serde::Deserialize;
use shiki_wit::{Call, Cancel, Grant, MAX_CALLS, Owner, Sessions, Type, Watch, denied, spawning};
use std::{
    any::Any,
    collections::{BTreeMap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{
            AtomicBool,
            Ordering::{Acquire, Release},
        },
    },
    time::{Duration, Instant},
};

#[repr(C)]
pub struct Text {
    data: *const u8,
    len: u64,
}

#[repr(C)]
pub struct CallArg {
    world: Text,
    function: Text,
    types: Text,
    args: Text,
}

#[repr(C)]
pub struct Bytes {
    data: *mut u8,
    len: u64,
    release: Option<unsafe extern "C" fn(*mut u8, u64)>,
}

/// The part of the policy that this module reads. The runtime checks the rest.
#[derive(Deserialize)]
struct Policy {
    #[serde(default)]
    wit_modules: BTreeMap<String, Grant>,
}

struct Provider {
    grants: BTreeMap<String, Grant>,
    sessions: Sessions,
    timeout: Duration,
    /// When the program ended, which stops every call.
    closed: OnceLock<Instant>,
}

#[derive(Default)]
struct Pool {
    provider: Option<Arc<Provider>>,
    queue: VecDeque<Work>,
    threads: usize,
}

static POOL: Mutex<Option<Pool>> = Mutex::new(None);
static IDLE: Condvar = Condvar::new();

struct Work {
    provider: Arc<Provider>,
    job: Arc<Job>,
    ticket: u64,
    deadline: Instant,
    world: String,
    function: String,
    params: Vec<Type>,
    result: Option<Type>,
    args: Vec<u8>,
}

/// What the task and the thread of a call share.
struct Job {
    stop: Arc<Stop>,
    outcome: Mutex<Outcome>,
    /// Ends the session that the call has opened, if no poll returns it.
    unread: Mutex<Option<Owner>>,
}

/// A session keeps this too, but not the job, which can own the session.
#[derive(Default)]
struct Stop {
    cancelled: OnceLock<Instant>,
    /// A poll has returned the result.
    consumed: AtomicBool,
    /// When the tasks around the call were cancelled, after its first poll.
    tasks: OnceLock<Vec<Arc<OnceLock<Instant>>>>,
}

enum Outcome {
    Pending,
    Completed(Result<Vec<u8>, String>),
    /// A poll has returned the result.
    Consumed,
}

impl Job {
    fn new(outcome: Outcome) -> Arc<Self> {
        Arc::new(Self {
            stop: Arc::default(),
            outcome: Mutex::new(outcome),
            unread: Mutex::new(None),
        })
    }
}

impl Cancel for Work {
    fn cancelled(&self) -> Option<Instant> {
        let both = [&self.job.stop.cancelled, &self.provider.closed];
        both.into_iter().filter_map(OnceLock::get).min().copied()
    }

    /// The task can also give up the call before it has the result.
    fn watch(&self) -> Option<Watch> {
        let stop = self.job.stop.clone();
        Some(Box::new(move || {
            let tasks = stop.tasks.get().into_iter().flatten();
            // The end of the ticket follows the poll, so this order matters.
            let given_up = stop.cancelled.get();
            let given_up = given_up.filter(|_| !stop.consumed.load(Acquire));
            let cancelled = tasks.filter_map(|stop| stop.get());
            cancelled.chain(given_up).min().copied()
        }))
    }
}

/// The task's half. Nobody can use the result after its end.
struct Ticket(Arc<Job>);

impl External for Ticket {
    fn cancel(&self) {
        // The first request counts.
        self.0.stop.cancelled.get_or_init(Instant::now);
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn pool<R>(change: impl FnOnce(&mut Pool) -> R) -> R {
    change(lock(&POOL).get_or_insert_default())
}

/// `None` if no readable text can have this description. Only an empty text
/// may be null.
///
/// # Safety
/// `data[0..len]` is readable for `'a`, if `data` is not null and `len` is at
/// most `isize::MAX`.
unsafe fn slice<'a>(text: &Text) -> Option<&'a [u8]> {
    if text.len == 0 {
        return Some(&[]);
    }
    let len = isize::try_from(text.len).ok()?;
    if text.data.is_null() {
        return None;
    }
    // SAFETY: by this function's contract, after the checks above.
    Some(unsafe { std::slice::from_raw_parts(text.data, len.cast_unsigned()) })
}

#[cfg(unix)]
fn policy_path(bytes: &[u8]) -> Option<&Path> {
    use std::os::unix::ffi::OsStrExt;
    Some(Path::new(std::ffi::OsStr::from_bytes(bytes)))
}

/// The C runtime converts the wide argument of the process to UTF-8.
#[cfg(not(unix))]
fn policy_path(bytes: &[u8]) -> Option<&Path> {
    std::str::from_utf8(bytes).ok().map(Path::new)
}

/// Read `wit_modules` of the policy document. ARGUMENT refuses the policy.
///
/// # Safety
/// `document` and `path` are null or readable, and so is their text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_component_open(
    document: *const Text,
    path: *const Text,
    timeout_ms: u64,
) -> u32 {
    guard(|| {
        // SAFETY: by this function's contract.
        let (Some(document), Some(path)) = (unsafe { (document.as_ref(), path.as_ref()) }) else {
            return ARGUMENT;
        };
        // SAFETY: by this function's contract.
        let (Some(document), Some(path)) = (unsafe { (slice(document), slice(path)) }) else {
            return ARGUMENT;
        };
        let timeout = Duration::from_millis(timeout_ms);
        let (Ok(policy), Some(path), Some(_)) = (
            serde_json::from_slice::<Policy>(document),
            policy_path(path),
            Instant::now().checked_add(timeout),
        ) else {
            return ARGUMENT;
        };
        let base = path.parent().unwrap_or(Path::new("."));
        let mut grants = policy.wit_modules;
        for grant in grants.values_mut() {
            grant.resolve(base);
        }
        pool(|pool| {
            pool.provider = Some(Arc::new(Provider {
                grants,
                sessions: Sessions::default(),
                timeout,
                closed: OnceLock::new(),
            }));
        });
        OK
    })
}

/// Start a call. The ticket is a handle for `component_poll` and
/// `shiki_host_v2_release`, which also cancels the call.
///
/// # Safety
/// `call` is null or readable, and so are its texts. `ticket` is null or
/// writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_component_begin(
    call: *const CallArg,
    ticket: *mut u64,
) -> u32 {
    guard(|| {
        if ticket.is_null() {
            return ARGUMENT;
        }
        // SAFETY: by this function's contract.
        unsafe { put(ticket, 0) };
        // SAFETY: by this function's contract.
        let Some(call) = (unsafe { call.as_ref() }) else {
            return ARGUMENT;
        };
        // SAFETY: by this function's contract.
        let texts =
            unsafe { [&call.world, &call.function, &call.types, &call.args].map(|t| slice(t)) };
        let [Some(world), Some(function), Some(types), Some(args)] = texts else {
            return ARGUMENT;
        };
        let (Ok(world), Ok(function), Some((params, result))) = (
            String::from_utf8(world.to_vec()),
            String::from_utf8(function.to_vec()),
            std::str::from_utf8(types).ok().and_then(signature),
        ) else {
            return ARGUMENT;
        };
        let provider = pool(|pool| pool.provider.clone());
        let Some((provider, most)) = provider.and_then(|provider| {
            let most = provider.grants.get(&world)?.raw_bytes();
            Some((provider, most))
        }) else {
            let refused = Err(denied(result.is_some()).into());
            let handle = register(Job::new(Outcome::Completed(refused)));
            // SAFETY: by this function's contract.
            unsafe { put(ticket, handle) };
            return OK;
        };
        let Some(deadline) = Instant::now().checked_add(provider.timeout) else {
            return ARGUMENT;
        };
        let mut work = Work {
            provider,
            job: Job::new(Outcome::Pending),
            ticket: 0,
            deadline,
            world,
            function,
            params,
            result,
            // More cannot change the answer.
            args: args[..args.len().min(most + 8)].to_vec(),
        };
        work.ticket = register(work.job.clone());
        // SAFETY: by this function's contract.
        unsafe { put(ticket, work.ticket) };
        submit(work);
        OK
    })
}

fn register(job: Arc<Job>) -> u64 {
    with(|state| state.insert(Body::External(Box::new(Ticket(job)))))
}

/// At most one thread for each task that the interpreter could run. Further
/// calls wait, and their deadline has begun.
fn submit(work: Work) {
    let start = pool(|pool| {
        pool.queue.push_back(work);
        let start = pool.threads < MAX_CALLS;
        pool.threads += usize::from(start);
        start
    });
    if !start {
        return;
    }
    let thread = std::thread::Builder::new()
        .name("shiki-wit".into())
        .spawn(serve);
    if let Err(e) = thread {
        let stranded = pool(|pool| {
            pool.threads -= 1;
            if pool.threads == 0 {
                std::mem::take(&mut pool.queue)
            } else {
                VecDeque::new()
            }
        });
        for work in stranded {
            finish(
                &work,
                Err(format!("cannot start a thread for a WIT call: {e}")),
            );
        }
    }
}

fn serve() {
    loop {
        let work = pool(|pool| {
            let work = pool.queue.pop_front();
            pool.threads -= usize::from(work.is_none());
            work
        });
        let Some(work) = work else {
            IDLE.notify_all();
            return;
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            work.provider.grants[&work.world]
                .call(
                    &work,
                    &work.provider.sessions,
                    work.deadline,
                    &Call {
                        world: &work.world,
                        function: &work.function,
                        params: &work.params,
                        result: work.result.as_ref(),
                        args: &work.args,
                    },
                )
                .map_err(|e| e.to_string())
        }));
        finish(
            &work,
            result.unwrap_or_else(|_| Err("WIT call failed".into())),
        );
    }
}

fn finish(work: &Work, result: Result<Vec<u8>, String>) {
    if work.function == shiki_wit::OPEN
        && let Ok(bytes) = &result
        && let Some(bytes) = bytes.first_chunk()
    {
        let owner = work.provider.sessions.owner(i64::from_le_bytes(*bytes));
        *lock(&work.job.unread) = Some(owner);
    }
    *lock(&work.job.outcome) = Outcome::Completed(result);
    // The poll of the task looks under the same lock before it parks.
    with(|state| state.notify(work.ticket));
}

/// OK with the result, FAILED with the text of the error, or BUSY after the
/// task was registered as a waiter. Only one poll gets the result, and the next
/// ones FINISHED. `out` is empty after every other status than OK and FAILED.
///
/// # Safety
/// `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_component_poll(
    task: u64,
    ticket: u64,
    out: *mut Bytes,
) -> u32 {
    guard(|| {
        // The result stays with the ticket if there is no place for it.
        if out.is_null() {
            return ARGUMENT;
        }
        // SAFETY: by this function's contract.
        unsafe { put(out, NOTHING) };
        let result = attempt(task, 1, |state| {
            let Some(Body::External(body)) = state.body(ticket) else {
                return Err(INVALID);
            };
            let body: &dyn Any = &**body;
            let Some(Ticket(job)) = body.downcast_ref() else {
                return Err(INVALID);
            };
            let job = job.clone();
            job.stop.tasks.get_or_init(|| state.stops(task));
            let mut outcome = lock(&job.outcome);
            match std::mem::replace(&mut *outcome, Outcome::Consumed) {
                Outcome::Completed(result) => {
                    job.stop.consumed.store(true, Release);
                    // The task owns the session from here.
                    if let Some(owner) = lock(&job.unread).take() {
                        owner.forget();
                    }
                    return Ok(result);
                }
                Outcome::Consumed => return Err(FINISHED),
                Outcome::Pending => *outcome = Outcome::Pending,
            }
            drop(outcome);
            match state.park_external(task, ticket) {
                Ok(()) => Err(BUSY),
                Err(text) => Ok(Err(text.to_string_lossy().into_owned())),
            }
        });
        let (status, bytes) = match result {
            Ok(Ok(bytes)) => (OK, bytes),
            Ok(Err(text)) => (FAILED, text.into_bytes()),
            Err(status) => return status,
        };
        // SAFETY: by this function's contract.
        unsafe { put(out, export(bytes)) };
        status
    })
}

const NOTHING: Bytes = Bytes {
    data: std::ptr::null_mut(),
    len: 0,
    release: None,
};

fn export(bytes: Vec<u8>) -> Bytes {
    let bytes = Box::leak(bytes.into_boxed_slice());
    Bytes {
        data: bytes.as_mut_ptr(),
        len: bytes.len() as u64,
        release: Some(release),
    }
}

/// # Safety
/// The arguments come from `export`, once.
unsafe extern "C" fn release(data: *mut u8, len: u64) {
    let bytes = std::ptr::slice_from_raw_parts_mut(data, len as usize);
    // SAFETY: by this function's contract.
    drop(unsafe { Box::from_raw(bytes) });
}

/// The scope of the owner of a session ends. This does not wait, and a session
/// that has ended or never existed is no error.
#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_component_end(session: i64) -> u32 {
    guard(|| {
        if let Some(provider) = pool(|pool| pool.provider.clone()) {
            provider.sessions.release(session);
        }
        OK
    })
}

/// Stop every call and end the helpers. A call that does not stop in time is
/// left to the end of the process. Without an open policy nothing happens.
#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_component_close() -> u32 {
    guard(|| {
        let provider = pool(|pool| pool.provider.take());
        if let Some(provider) = &provider {
            provider.closed.get_or_init(Instant::now);
        }
        let limit = Instant::now() + Duration::from_secs(1);
        let mut state = lock(&POOL);
        while state.as_ref().is_some_and(|pool| pool.threads > 0) {
            let left = limit.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            state = IDLE
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        drop(state);
        // The last reference ends the helpers.
        drop(provider);
        OK
    })
}

/// A program that also starts processes of its own takes this lock from before
/// it makes their pipes until after the fork, see `spawning` in `shiki-wit`.
/// BUSY means that it was not free in time.
#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_component_spawn_begin(timeout_ms: u64) -> u32 {
    guard(|| {
        // Longer than any policy allows, and never too long for the clock.
        let limit = Duration::from_millis(timeout_ms).min(Duration::from_secs(1 << 20));
        if spawning::acquire(limit) { OK } else { BUSY }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_component_spawn_end() -> u32 {
    guard(|| {
        spawning::release();
        OK
    })
}

/// How deep the types of a call may nest. A WIT type has at most 20 levels.
const DEPTH: usize = 64;

/// The signature that the compiler writes: `count:`, the parameters, and `-`
/// or `+` and the result.
///
/// | Text | Type |
/// | --- | --- |
/// | `u b c i f s t` | Unit, Bool, Char, Int, F64, F32, String |
/// | `L` `O` | a list or an option, then its item |
/// | `R` | a result, then both types |
/// | `T`*n*`:` | a tuple, then *n* types |
/// | `S`*name*`;`*n*`:` | a record, then *n* times *name*`;` and a type |
/// | `V`*name*`;`*n*`:` | an enum, then *n* times *name*`;` and `-` or `+` and a type |
/// | `x` | a type without a WIT form |
fn signature(text: &str) -> Option<(Vec<Type>, Option<Type>)> {
    let mut input = text;
    let params = (0..number(&mut input)?)
        .map(|_| ty(&mut input, 0))
        .collect::<Option<_>>()?;
    let result = maybe(&mut input, 0)?;
    input.is_empty().then_some((params, result))
}

fn until<'a>(input: &mut &'a str, end: char) -> Option<&'a str> {
    let (head, tail) = input.split_once(end)?;
    *input = tail;
    Some(head)
}

fn number(input: &mut &str) -> Option<usize> {
    until(input, ':')?.parse().ok()
}

fn maybe(input: &mut &str, depth: usize) -> Option<Option<Type>> {
    let some = input.starts_with('+');
    *input = input.strip_prefix(['+', '-'])?;
    Some(if some { Some(ty(input, depth)?) } else { None })
}

fn ty(input: &mut &str, depth: usize) -> Option<Type> {
    if depth > DEPTH {
        return None;
    }
    let kind = input.chars().next()?;
    *input = &input[kind.len_utf8()..];
    let item = |input: &mut &str| ty(input, depth + 1);
    Some(match kind {
        'u' => Type::Unit,
        'b' => Type::Bool,
        'c' => Type::Char,
        'i' => Type::Int,
        'f' => Type::Float,
        's' => Type::F32,
        't' => Type::Text,
        'x' => Type::Other,
        'L' => Type::List(Box::new(item(input)?)),
        'O' => Type::Maybe(Box::new(item(input)?)),
        'R' => Type::Result(Box::new(item(input)?), Box::new(item(input)?)),
        'T' => Type::Tuple(
            (0..number(input)?)
                .map(|_| item(input))
                .collect::<Option<_>>()?,
        ),
        'S' => Type::Record(
            until(input, ';')?.into(),
            (0..number(input)?)
                .map(|_| Some((until(input, ';')?.into(), item(input)?)))
                .collect::<Option<_>>()?,
        ),
        'V' => Type::Variant(
            until(input, ';')?.into(),
            (0..number(input)?)
                .map(|_| Some((until(input, ';')?.into(), maybe(input, depth + 1)?)))
                .collect::<Option<_>>()?,
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shiki_host_v2_release;
    use std::ptr::{null, null_mut};

    /// The tests that open or need a provider share the pool.
    static ALONE: Mutex<()> = Mutex::new(());

    fn text(s: &str) -> Text {
        Text {
            data: s.as_ptr(),
            len: s.len() as u64,
        }
    }

    fn policy(rest: &str) -> String {
        format!(
            r#"{{"clock":true,"wit_modules":{{"a:b/c":{{"interface":"a.wit","module":"a.wasm","exports":["f"]{rest}}}}}}}"#
        )
    }

    fn open(json: &str) -> u32 {
        // SAFETY: every pointer is to a live local.
        unsafe { shiki_host_v2_component_open(&text(json), &text("p.json"), 1000) }
    }

    fn handles() -> usize {
        with(|state| state.resources.len())
    }

    /// The bytes that a poll wrote, and what is left at the given place.
    fn poll(ticket: u64) -> (u32, Vec<u8>) {
        let mut out = Bytes {
            data: std::ptr::dangling_mut(),
            len: 99,
            release: None,
        };
        // SAFETY: `out` is a live local.
        let status = unsafe { shiki_host_v2_component_poll(0, ticket, &mut out) };
        let Some(release) = out.release else {
            assert!(out.data.is_null() && out.len == 0, "{status}");
            return (status, vec![]);
        };
        // SAFETY: the provider wrote the buffer.
        unsafe {
            let bytes = std::slice::from_raw_parts(out.data, out.len as usize).to_vec();
            release(out.data, out.len);
            (status, bytes)
        }
    }

    /// Descriptions that no Rust slice can have.
    fn malformed() -> [Text; 4] {
        let some = b"a".as_ptr();
        [
            (null(), 1),
            (null(), u64::MAX),
            (some, isize::MAX as u64 + 1),
            (some, u64::MAX),
        ]
        .map(|(data, len)| Text { data, len })
    }

    #[test]
    fn open_checks_its_arguments_first() {
        let _alone = lock(&ALONE);
        shiki_host_v2_component_close();
        let (json, path) = (policy(""), text("p.json"));
        let json = text(&json);
        // SAFETY: the pointers are null or to live locals, and the texts
        // without a readable range have to be refused.
        let open =
            |json, path, timeout| unsafe { shiki_host_v2_component_open(json, path, timeout) };
        assert_eq!(open(null(), &path, 1), ARGUMENT);
        assert_eq!(open(&json, null(), 1), ARGUMENT);
        for bad in malformed() {
            assert_eq!(open(&bad, &path, 1), ARGUMENT);
            assert_eq!(open(&json, &bad, 1), ARGUMENT);
        }
        let empty = Text {
            data: null(),
            len: 0,
        };
        // It is no JSON document, but it is a text.
        assert_eq!(open(&empty, &path, 1), ARGUMENT);
        assert!(pool(|pool| pool.provider.is_none()));
        assert_eq!(open(&json, &empty, 1), OK);
        assert_eq!(shiki_host_v2_component_close(), OK);
        assert_eq!(shiki_host_v2_component_close(), OK);
        assert!(pool(|pool| pool.provider.is_none()));
    }

    #[test]
    fn begin_checks_its_arguments_first() {
        let _alone = lock(&ALONE);
        // With a grant, so a call that is not refused would start a thread.
        assert_eq!(open(&policy("")), OK);
        let before = handles();
        let call = || CallArg {
            world: text("a:b/c"),
            function: text("f"),
            types: text("0:-"),
            args: Text {
                data: null(),
                len: 0,
            },
        };
        // SAFETY: as in the test above.
        let begin = |call, ticket| unsafe { shiki_host_v2_component_begin(call, ticket) };
        assert_eq!(begin(&call(), null_mut()), ARGUMENT);
        let refuse = |call: *const CallArg| {
            let mut ticket = 99;
            assert_eq!(begin(call, &mut ticket), ARGUMENT);
            assert_eq!(ticket, 0);
        };
        refuse(null());
        for part in 0..4 {
            for bad in malformed() {
                let mut call = call();
                *[
                    &mut call.world,
                    &mut call.function,
                    &mut call.types,
                    &mut call.args,
                ][part] = bad;
                refuse(&call);
            }
        }
        refuse(&CallArg {
            types: text("0:"),
            ..call()
        });
        assert_eq!(handles(), before);
        assert!(pool(|pool| pool.threads == 0 && pool.queue.is_empty()));
        assert_eq!(shiki_host_v2_component_close(), OK);
    }

    /// A poll without a place for the result leaves it with the ticket.
    #[test]
    fn only_one_poll_gets_the_result() {
        let done = |result| register(Job::new(Outcome::Completed(result)));
        for (result, first) in [
            (Ok(b"abc".to_vec()), (OK, b"abc".to_vec())),
            (Err("no".into()), (FAILED, b"no".to_vec())),
        ] {
            let ticket = done(result);
            // SAFETY: null has to be refused.
            let status = unsafe { shiki_host_v2_component_poll(0, ticket, null_mut()) };
            assert_eq!(status, ARGUMENT);
            assert_eq!(poll(ticket), first);
            // Neither waits for a second result.
            assert_eq!(poll(ticket), (FINISHED, vec![]));
            assert_eq!(poll(ticket), (FINISHED, vec![]));
            let waiters = with(|state| state.resources.get_mut(ticket).unwrap().waiters());
            assert_eq!(waiters, 0);
            assert_eq!(shiki_host_v2_release(ticket), OK);
            assert_eq!(poll(ticket), (INVALID, vec![]));
        }
        // A handle of another kind.
        let atomic = with(|state| state.insert(Body::Atomic(0)));
        assert_eq!(poll(atomic), (INVALID, vec![]));
        assert_eq!(shiki_host_v2_release(atomic), OK);
    }

    #[test]
    fn the_first_cancellation_counts() {
        let work = Work {
            provider: Arc::new(Provider {
                grants: BTreeMap::new(),
                sessions: Sessions::default(),
                timeout: Duration::ZERO,
                closed: OnceLock::new(),
            }),
            job: Job::new(Outcome::Pending),
            ticket: 0,
            deadline: Instant::now(),
            world: String::new(),
            function: String::new(),
            params: vec![],
            result: None,
            args: vec![],
        };
        assert_eq!(work.cancelled(), None);
        let ticket = Ticket(work.job.clone());
        ticket.cancel();
        let first = work.cancelled();
        assert!(first.is_some());
        std::thread::sleep(Duration::from_millis(2));
        drop(ticket);
        work.provider.closed.set(Instant::now()).unwrap();
        assert_eq!(work.cancelled(), first);
    }

    #[test]
    fn one_process_starts_at_a_time() {
        assert_eq!(shiki_host_v2_component_spawn_begin(u64::MAX), OK);
        assert_eq!(shiki_host_v2_component_spawn_begin(10), BUSY);
        assert_eq!(shiki_host_v2_component_spawn_end(), OK);
        assert_eq!(shiki_host_v2_component_spawn_begin(0), OK);
        assert_eq!(shiki_host_v2_component_spawn_end(), OK);
    }

    #[test]
    fn signatures_describe_every_type() {
        let (params, result) =
            signature("3:LOiSm::Point;2:x;fy;sRuT2:bc+VShape;3:Dot;-Path;+LtOdd;+x").unwrap();
        assert_eq!(
            params,
            [
                Type::List(Box::new(Type::Maybe(Box::new(Type::Int)))),
                Type::Record(
                    "m::Point".into(),
                    vec![("x".into(), Type::Float), ("y".into(), Type::F32)]
                ),
                Type::Result(
                    Box::new(Type::Unit),
                    Box::new(Type::Tuple(vec![Type::Bool, Type::Char]))
                ),
            ]
        );
        assert_eq!(
            result,
            Some(Type::Variant(
                "Shape".into(),
                vec![
                    ("Dot".into(), None),
                    ("Path".into(), Some(Type::List(Box::new(Type::Text)))),
                    ("Odd".into(), Some(Type::Other)),
                ]
            ))
        );
        for bad in [
            "", "1:", "1:ii-", "1:i", "0:", "0:+", "0:-i", "1:q-", "1:T9:i-", "x",
        ] {
            assert_eq!(signature(bad), None, "{bad}");
        }
        assert_eq!(signature(&format!("1:{}i-", "L".repeat(1 << 16))), None);
    }

    /// Without a policy, or without the world in it, no thread starts.
    #[test]
    fn a_call_without_a_grant_is_refused() {
        let _alone = lock(&ALONE);
        shiki_host_v2_component_close();
        for (types, message) in [
            ("0:-", "permission denied: Wit.call_unit"),
            ("0:+i", "permission denied: Wit.call"),
        ] {
            let call = CallArg {
                world: text("a:b/c"),
                function: text("f"),
                types: text(types),
                args: text(""),
            };
            let mut ticket = 0;
            // SAFETY: every pointer is to a live local.
            let status = unsafe { shiki_host_v2_component_begin(&call, &mut ticket) };
            assert_eq!(status, OK);
            assert_eq!(poll(ticket), (FAILED, message.into()));
            assert_eq!(shiki_host_v2_release(ticket), OK);
            assert_eq!(shiki_host_v2_release(ticket), INVALID);
        }
    }

    #[test]
    fn the_policy_follows_the_rules_of_the_interpreter() {
        let _alone = lock(&ALONE);
        for good in [
            "",
            r#","engine":"wasmtime","max_sessions":32,"max_resources":65535"#,
            r#","engine":"wasmtime","max_sessions":0,"max_resources":null"#,
            r#","fuel":1,"memory_limit":1,"transfer_limit":1,"module_limit":1"#,
            r#","fuel":100000000000,"memory_limit":268435456,"transfer_limit":8388608,"module_limit":16777216"#,
            r#","engine":"wasmtime","memory_limit":268435456,"transfer_limit":8388608,"module_limit":16777216"#,
            r#","fuel":null,"memory_limit":null,"transfer_limit":null,"module_limit":null"#,
        ] {
            assert_eq!(open(&policy(good)), OK, "{good}");
        }
        for bad in [
            r#","max_sessions":1"#,
            r#","engine":"wasmi","max_resources":0"#,
            r#","engine":"wasmtime","max_sessions":33"#,
            r#","engine":"wasmtime","max_sessions":-1"#,
            r#","engine":"wasmtime","max_sessions":01"#,
            r#","engine":"wasmtime","max_resources":65536"#,
            r#","engine":"wasmer""#,
            r#","helper":"/bin/x""#,
            r#","fuel":0"#,
            r#","fuel":100000000001"#,
            r#","memory_limit":0"#,
            r#","memory_limit":-1"#,
            r#","memory_limit":65536.5"#,
            r#","memory_limit":1e6"#,
            r#","memory_limit":NaN"#,
            r#","memory_limit":"1""#,
            r#","memory_limit":268435457"#,
            r#","transfer_limit":0"#,
            r#","transfer_limit":8388609"#,
            r#","transfer_limit":18446744073709551616"#,
            r#","module_limit":0"#,
            r#","engine":"wasmtime","module_limit":16777217"#,
            r#","engine":"wasmtime","fuel":0"#,
            r#","engine":"wasmtime","helper":"relative""#,
            r#","engine":"wasmtime","helper":"/bin/../x""#,
            r#","other":1"#,
        ] {
            assert_eq!(open(&policy(bad)), ARGUMENT, "{bad}");
        }
        assert_eq!(shiki_host_v2_component_close(), OK);
    }
}
