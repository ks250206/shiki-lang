//! `Wit.call` and `Wit.call_unit` of native programs (ADR 0349, ADR 0365).
//! `shiki-wit` makes the calls, as it does for the interpreter. This file
//! gives each one a thread and lets the calling task wait for it.
//!
//! Only `shiki_host_v2_component_*` refer to this module, so the linker drops
//! it, and `shiki-wit` with it, from every program without a WIT call.
use crate::{
    ARGUMENT, BUSY, FAILED, INVALID, OK,
    exec::{Body, attempt, with},
    guard, put,
};
use serde::Deserialize;
use shiki_wit::{Call, Cancel, Grant, MAX_CALLS, RAW_BYTES, Sessions, Type, denied};
use std::{
    collections::{BTreeMap, VecDeque},
    ffi::OsString,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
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
}

#[derive(Default)]
struct Pool {
    provider: Option<Arc<Provider>>,
    queue: VecDeque<Work>,
    threads: usize,
}

static POOL: Mutex<Option<Pool>> = Mutex::new(None);
static IDLE: Condvar = Condvar::new();
/// The program ends and stops every call.
static CLOSING: AtomicBool = AtomicBool::new(false);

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
#[derive(Default)]
struct Job {
    cancelled: AtomicBool,
    done: Mutex<Option<Result<Vec<u8>, String>>>,
}

impl Cancel for Job {
    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed) || CLOSING.load(Relaxed)
    }
}

/// The task's half. The executor drops it when the task ends, also when it is
/// cancelled, and nobody can use the result then.
struct Ticket(Arc<Job>);

impl Drop for Ticket {
    fn drop(&mut self) {
        self.0.cancelled.store(true, Relaxed);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn pool<R>(change: impl FnOnce(&mut Pool) -> R) -> R {
    change(lock(&POOL).get_or_insert_default())
}

/// # Safety
/// `data[0..len]` is readable for `'a`.
unsafe fn slice<'a>(text: &Text) -> &'a [u8] {
    if text.len == 0 {
        return &[];
    }
    // SAFETY: by this function's contract.
    unsafe { std::slice::from_raw_parts(text.data, text.len as usize) }
}

#[cfg(unix)]
fn policy_path(bytes: &[u8]) -> Option<OsString> {
    use std::os::unix::ffi::OsStringExt;
    Some(OsString::from_vec(bytes.to_vec()))
}

/// The C runtime has this argument in the code page of the system, which
/// cannot express every path.
#[cfg(not(unix))]
fn policy_path(_: &[u8]) -> Option<OsString> {
    std::env::args_os().skip_while(|a| a != "--policy").nth(1)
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
        let (document, path) = unsafe { (slice(document), slice(path)) };
        let (Ok(policy), Some(path)) = (
            serde_json::from_slice::<Policy>(document),
            policy_path(path),
        ) else {
            return ARGUMENT;
        };
        let base = Path::new(&path).parent().unwrap_or(Path::new("."));
        let mut grants = policy.wit_modules;
        for grant in grants.values_mut() {
            grant.resolve(base);
        }
        CLOSING.store(false, Relaxed);
        pool(|pool| {
            pool.provider = Some(Arc::new(Provider {
                grants,
                sessions: Sessions::default(),
                timeout: Duration::from_millis(timeout_ms),
            }));
        });
        OK
    })
}

fn refused(message: String) -> Job {
    Job {
        done: Mutex::new(Some(Err(message))),
        ..Job::default()
    }
}

/// Start a call. The ticket is a handle for `component_poll` and
/// `shiki_host_v2_release`, which also cancels the call.
///
/// # Safety
/// `call` is null or readable, and so are its texts. `ticket` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_component_begin(
    call: *const CallArg,
    ticket: *mut u64,
) -> u32 {
    guard(|| {
        // SAFETY: by this function's contract.
        let Some(call) = (unsafe { call.as_ref() }) else {
            return ARGUMENT;
        };
        // SAFETY: by this function's contract.
        let [world, function, types, args] =
            unsafe { [&call.world, &call.function, &call.types, &call.args].map(|t| slice(t)) };
        let (Ok(world), Ok(function), Some((params, result))) = (
            String::from_utf8(world.to_vec()),
            String::from_utf8(function.to_vec()),
            std::str::from_utf8(types).ok().and_then(signature),
        ) else {
            return ARGUMENT;
        };
        let Some(provider) = pool(|pool| pool.provider.clone())
            .filter(|provider| provider.grants.contains_key(&world))
        else {
            let job = refused(denied(result.is_some()).into());
            let handle = register(Arc::new(job));
            // SAFETY: by this function's contract.
            unsafe { put(ticket, handle) };
            return OK;
        };
        let job = Arc::new(Job::default());
        let handle = register(job.clone());
        let deadline = Instant::now() + provider.timeout;
        submit(Work {
            provider,
            job,
            ticket: handle,
            deadline,
            world,
            function,
            params,
            result,
            // More cannot change the answer.
            args: args[..args.len().min(RAW_BYTES + 8)].to_vec(),
        });
        // SAFETY: by this function's contract.
        unsafe { put(ticket, handle) };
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
                    &*work.job,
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
    *lock(&work.job.done) = Some(result);
    // The poll of the task looks under the same lock before it parks.
    with(|state| state.notify(work.ticket));
}

/// OK with the result, FAILED with the text of the error, or BUSY after the
/// task was registered as a waiter.
///
/// # Safety
/// `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_component_poll(
    task: u64,
    ticket: u64,
    out: *mut Bytes,
) -> u32 {
    guard(|| {
        let result = attempt(task, 1, |state| {
            let Some(Body::External(body)) = state.body(ticket) else {
                return Err(INVALID);
            };
            let Some(Ticket(job)) = body.downcast_ref() else {
                return Err(INVALID);
            };
            if let Some(result) = lock(&job.done).take() {
                return Ok(result);
            }
            match state.park(task, &[ticket]) {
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

/// Stop every call and end the helpers. A call that does not stop in time is
/// left to the end of the process.
#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_component_close() -> u32 {
    guard(|| {
        CLOSING.store(true, Relaxed);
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
        let provider = state.as_mut().and_then(|pool| pool.provider.take());
        drop(state);
        // The last reference ends the helpers.
        drop(provider);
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
        let text = |s: &str| Text {
            data: s.as_ptr(),
            len: s.len() as u64,
        };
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
            let mut out = Bytes {
                data: std::ptr::null_mut(),
                len: 0,
                release: None,
            };
            // SAFETY: as above.
            let status = unsafe { shiki_host_v2_component_poll(0, ticket, &mut out) };
            assert_eq!(status, FAILED);
            // SAFETY: the provider wrote the buffer.
            unsafe {
                let bytes = std::slice::from_raw_parts(out.data, out.len as usize);
                assert_eq!(bytes, message.as_bytes());
                out.release.unwrap()(out.data, out.len);
            }
            assert_eq!(crate::shiki_host_v2_release(ticket), OK);
            assert_eq!(crate::shiki_host_v2_release(ticket), INVALID);
        }
    }

    #[test]
    fn the_policy_follows_the_rules_of_the_interpreter() {
        let open = |json: &str| {
            let text = |s: &str| Text {
                data: s.as_ptr(),
                len: s.len() as u64,
            };
            // SAFETY: every pointer is to a live local.
            unsafe { shiki_host_v2_component_open(&text(json), &text("p.json"), 1000) }
        };
        let grant = |rest: &str| {
            format!(
                r#"{{"clock":true,"wit_modules":{{"a:b/c":{{"interface":"a.wit","module":"a.wasm","exports":[]{rest}}}}}}}"#
            )
        };
        // Windows takes the path from the arguments of the process.
        if cfg!(unix) {
            assert_eq!(open(&grant("")), OK);
        }
        for bad in [
            r#","engine":"wasmer""#,
            r#","helper":"/bin/x""#,
            r#","fuel":1"#,
            r#","engine":"wasmtime","fuel":0"#,
            r#","engine":"wasmtime","helper":"relative""#,
            r#","engine":"wasmtime","helper":"/bin/../x""#,
            r#","other":1"#,
        ] {
            assert_eq!(open(&grant(bad)), ARGUMENT, "{bad}");
        }
        assert_eq!(shiki_host_v2_component_close(), OK);
    }
}
