//! Host providers for Native AOT programs, behind the C ABI of ADR 0349: the
//! task executor and synchronization primitives of ADR 0352, the network
//! and database operations, and the WIT calls of ADR 0365. `include/shiki_host_tasks.h` and
//! `include/shiki_host_net.h` document the contract of every function.
// A build with some of the features leaves shared helpers unused.
#![cfg_attr(
    not(all(
        feature = "http2",
        feature = "http3",
        feature = "websocket",
        feature = "db",
        feature = "eventstore",
        feature = "smtp",
        feature = "serial",
        feature = "rpc",
        feature = "webrtc",
        feature = "ai",
        feature = "component"
    )),
    allow(dead_code, unused_imports)
)]
#[cfg(feature = "component")]
mod component;
#[doc(hidden)]
pub mod exec;
mod graph;
#[cfg(any(feature = "net", feature = "sql", feature = "serial"))]
mod host;
#[cfg(feature = "http")]
mod http;
#[cfg(feature = "https")]
mod https;
#[cfg(feature = "net")]
mod listener;
#[cfg(feature = "net")]
mod net;
#[cfg(any(feature = "net", feature = "sql", feature = "serial"))]
#[doc(hidden)]
pub mod op;
#[cfg(any(feature = "sql", feature = "ai"))]
mod rows;
mod slab;
#[cfg(feature = "sql")]
mod sql;
#[cfg(feature = "net")]
mod tcp;
#[cfg(feature = "tls")]
mod tls;
#[cfg(feature = "net")]
mod udp;
#[cfg(feature = "websocket")]
mod websocket;

use exec::{Body, Callbacks, Kind, Offer, Payload, attempt, block, close, drain, open, with};
use std::{
    collections::VecDeque,
    ffi::{CStr, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, atomic::AtomicU32},
};

const ABI: u32 = 2;
const OK: u32 = 0;
const VERSION: u32 = 1;
const ARGUMENT: u32 = 2;
const INVALID: u32 = 3;
const CLOSED: u32 = 4;
const BUSY: u32 = 5;
const FINISHED: u32 = 6;
const FAILED: u32 = 8;
/// The task waits as for BUSY, but the provider keeps the message.
const OFFERED: u32 = 9;
const CAPACITY: &CStr = c"expected a capacity of 1..1024";
const CHANNEL_CAPACITY: &CStr = c"expected a capacity of 0..1024";

#[repr(C)]
pub struct Edge {
    pub handle: u64,
    pub depth: u64,
}

#[repr(C)]
pub struct ItemArg {
    pub data: *mut c_void,
    pub cost: u64,
    pub edges: *const Edge,
    pub edge_count: u64,
}

#[repr(C)]
pub struct View {
    pub data: *mut c_void,
    pub pin: *mut c_void,
}

#[repr(C)]
pub struct Counters {
    pub tasks: u64,
    pub waiters: u64,
    pub handles: u64,
    pub items: u64,
    pub timers: u64,
    pub workers: u64,
    pub threads: u64,
}

/// A Rust panic must not cross the C ABI. The caller reports INVALID.
fn guard(call: impl FnOnce() -> u32) -> u32 {
    catch_unwind(AssertUnwindSafe(call)).unwrap_or(INVALID)
}

/// The entries a caller lends, or None for a pointer or a length that no
/// Rust slice can have.
///
/// # Safety
/// `data[0..count]` is readable for the lifetime the caller chooses, unless
/// `data` is null.
unsafe fn lent<'a, T>(data: *const T, count: u64) -> Option<&'a [T]> {
    if count == 0 {
        return Some(&[]);
    }
    let count = usize::try_from(count).ok()?;
    if data.is_null() || !data.is_aligned() || count > isize::MAX as usize / size_of::<T>() {
        return None;
    }
    // SAFETY: by this function's contract and the checks above.
    Some(unsafe { std::slice::from_raw_parts(data, count) })
}

/// # Safety
/// `out` is null or valid for one write.
unsafe fn put<T>(out: *mut T, value: T) {
    if !out.is_null() {
        // SAFETY: by this function's contract.
        unsafe { out.write(value) }
    }
}

/// # Safety
/// `error` is null or valid for one write.
unsafe fn fail(error: *mut *const c_char, text: &'static CStr) -> u32 {
    // SAFETY: by this function's contract.
    unsafe { put(error, text.as_ptr()) };
    FAILED
}

/// # Safety
/// `item` is null or a readable `ShikiHostV2Item` with readable edges.
unsafe fn offer(item: *const ItemArg) -> Option<Offer> {
    // SAFETY: by this function's contract.
    let item = unsafe { item.as_ref() }?;
    // SAFETY: by this function's contract.
    let edges = unsafe { lent(item.edges, item.edge_count) }?
        .iter()
        .map(|e| (e.handle, e.depth))
        .collect();
    Some(Offer {
        data: item.data,
        cost: item.cost,
        edges,
    })
}

fn view(payload: Arc<Option<Payload>>) -> View {
    View {
        data: payload.as_ref().as_ref().unwrap().data,
        pin: Arc::into_raw(payload).cast_mut().cast(),
    }
}

const EMPTY: View = View {
    data: std::ptr::null_mut(),
    pin: std::ptr::null_mut(),
};

/// Pass a message, or nothing, to the caller. Without a place for it the
/// message is dropped, because nobody would drop its pin.
///
/// # Safety
/// `out` is null or valid for one write.
unsafe fn hand(out: *mut View, payload: Option<Arc<Option<Payload>>>) {
    if !out.is_null() {
        // SAFETY: by this function's contract.
        unsafe { out.write(payload.map_or(EMPTY, view)) }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_abi_version() -> u32 {
    ABI
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_check_abi(expected: u32) -> u32 {
    if expected == ABI { OK } else { VERSION }
}

/// Idempotent. Waiters observe the closed state.
#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_close(handle: u64) -> u32 {
    guard(|| {
        with(|state| {
            match state.body(handle) {
                Some(Body::Channel { .. }) => {
                    state.shut(handle);
                    return OK;
                }
                Some(Body::Topic { closed, .. }) => *closed = true,
                Some(_) => return ARGUMENT,
                None => return INVALID,
            }
            state.notify(handle);
            OK
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_release(handle: u64) -> u32 {
    guard(|| {
        if with(|state| state.release(handle)) {
            OK
        } else {
            INVALID
        }
    })
}

// ---- executor ------------------------------------------------------------

/// # Safety
/// The callbacks stay callable from any thread, without unwinding, until
/// every handle was released. `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_executor_open(
    callbacks: *const Callbacks,
    workers: u32,
    out: *mut u64,
) -> u32 {
    guard(|| {
        // SAFETY: by this function's contract.
        let Some(callbacks) = (unsafe { callbacks.as_ref() }) else {
            return ARGUMENT;
        };
        match open(*callbacks, workers as usize) {
            Some(root) => {
                // SAFETY: by this function's contract.
                unsafe { put(out, root) };
                OK
            }
            None => BUSY,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_executor_close(root: u64) -> u32 {
    guard(|| if close(root) { OK } else { BUSY })
}

/// # Safety
/// `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_counters(out: *mut Counters) -> u32 {
    guard(|| {
        if out.is_null() {
            return ARGUMENT;
        }
        let [tasks, waiters, handles, items, timers, workers, threads] =
            with(|state| state.counters());
        // SAFETY: by this function's contract.
        unsafe {
            put(
                out,
                Counters {
                    tasks,
                    waiters,
                    handles,
                    items,
                    timers,
                    workers,
                    threads,
                },
            )
        };
        OK
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_now() -> u64 {
    catch_unwind(exec::now).unwrap_or(0)
}

/// # Safety
/// `data` and `cancel` stay valid until the outcome of the group was read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_task_spawn(
    parent: u64,
    data: *mut c_void,
    cancel: *const AtomicU32,
) -> u32 {
    guard(|| {
        if data.is_null() || cancel.is_null() {
            return ARGUMENT;
        }
        if with(|state| state.spawn(parent, data, cancel)) {
            OK
        } else {
            INVALID
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_task_group(
    parent: u64,
    kind: u32,
    width: u64,
    nanos: u64,
    gate: u64,
) -> u32 {
    guard(|| {
        let kind = match kind {
            0 => Kind::All,
            1 => Kind::Select,
            2 => Kind::Timeout,
            3 => Kind::Guard,
            4 => Kind::Until,
            _ => return ARGUMENT,
        };
        let width = usize::try_from(width).unwrap_or(usize::MAX);
        if with(|state| state.configure(parent, kind, width, nanos, gate)) {
            OK
        } else {
            ARGUMENT
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_task_block(task: u64) -> u32 {
    guard(|| if block(task) { OK } else { INVALID })
}

/// # Safety
/// `index` and `error` are writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_task_outcome(
    task: u64,
    index: *mut u64,
    error: *mut *const c_char,
) -> u32 {
    guard(|| {
        let (status, at, text) = match with(|state| state.outcome(task)) {
            None => return INVALID,
            Some(Ok(winner)) => (OK, winner, None),
            Some(Err(Ok(child))) => (FAILED, child, None),
            Some(Err(Err(text))) => (CLOSED, 0, Some(text)),
        };
        // SAFETY: by this function's contract.
        unsafe {
            put(index, at as u64);
            put(error, text.map_or(std::ptr::null(), CStr::as_ptr));
        }
        status
    })
}

/// # Safety
/// `data[0..len]` is readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_task_write(task: u64, data: *const u8, len: u64) -> u32 {
    guard(|| {
        if len == 0 {
            return OK;
        }
        // SAFETY: by this function's contract.
        let Some(text) = (unsafe { lent(data, len) }) else {
            return ARGUMENT;
        };
        if with(|state| state.write(task, text)) && drain() {
            OK
        } else {
            FAILED
        }
    })
}

// ---- channels ------------------------------------------------------------

fn capacity(n: i64) -> Option<usize> {
    (1..=1024).contains(&n).then_some(n as usize)
}

fn new_channel(capacity: usize) -> u64 {
    with(|state| {
        state.insert(Body::Channel {
            capacity,
            items: VecDeque::new(),
            bytes: 0,
            closed: false,
            offers: VecDeque::new(),
            handoffs: vec![],
        })
    })
}

/// Capacity 0 stays an error here: a caller built before OFFERED existed
/// would free a message that the provider keeps.
///
/// # Safety
/// `out` and `error` are writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_channel_new(
    size: i64,
    out: *mut u64,
    error: *mut *const c_char,
) -> u32 {
    guard(|| {
        let Some(capacity) = capacity(size) else {
            // SAFETY: by this function's contract.
            return unsafe { fail(error, CAPACITY) };
        };
        // SAFETY: by this function's contract.
        unsafe { put(out, new_channel(capacity)) };
        OK
    })
}

/// Like `channel_new`, for callers that handle OFFERED. At 0 a message only
/// passes from one task to another.
///
/// # Safety
/// `out` and `error` are writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_rendezvous_channel_new(
    size: i64,
    out: *mut u64,
    error: *mut *const c_char,
) -> u32 {
    guard(|| {
        let Some(capacity) = (0..=1024).contains(&size).then_some(size as usize) else {
            // SAFETY: by this function's contract.
            return unsafe { fail(error, CHANNEL_CAPACITY) };
        };
        // SAFETY: by this function's contract.
        unsafe { put(out, new_channel(capacity)) };
        OK
    })
}

/// A null `item` asks for the result of the offer that this task made.
///
/// # Safety
/// `item` is null or readable, `error` is writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_channel_send(
    task: u64,
    handle: u64,
    item: *const ItemArg,
    wait: u32,
    error: *mut *const c_char,
) -> u32 {
    guard(|| {
        if item.is_null() {
            return match attempt(task, wait, |state| state.offered(task, handle)) {
                None => ARGUMENT,
                Some(Ok(taken)) => [OFFERED, OK][usize::from(taken)],
                // SAFETY: by this function's contract.
                Some(Err(text)) => unsafe { fail(error, text) },
            };
        }
        // SAFETY: by this function's contract.
        let Some(message) = (unsafe { offer(item) }) else {
            return ARGUMENT;
        };
        let result = attempt(task, wait, |state| {
            if !state.is_open() {
                return Ok(INVALID);
            }
            let Some(Body::Channel {
                capacity,
                items,
                bytes,
                closed,
                ..
            }) = state.body(handle)
            else {
                return Ok(INVALID);
            };
            if message.cost > graph::LIMIT {
                return Err(c"message exceeds 64 KiB");
            }
            if *closed {
                return Err(c"channel closed");
            }
            if *capacity == 0 {
                return Ok(match state.meet(task, handle, &message, wait != 0)? {
                    true => OK,
                    false if wait != 0 => OFFERED,
                    false => BUSY,
                });
            }
            if items.len() == *capacity || *bytes + message.cost > graph::LIMIT {
                if wait != 0 {
                    state.park(task, &[handle])?;
                }
                return Ok(BUSY);
            }
            let item = state.accept(handle, &message)?;
            state.push(handle, item);
            state.notify(handle);
            Ok(OK)
        });
        // SAFETY: by this function's contract.
        result.unwrap_or_else(|text| unsafe { fail(error, text) })
    })
}

/// # Safety
/// `handles[0..count]` is readable. The outs are writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_channel_recv(
    task: u64,
    handles: *const u64,
    count: u64,
    start: i64,
    wait: u32,
    index: *mut u64,
    out: *mut View,
    error: *mut *const c_char,
) -> u32 {
    guard(|| {
        if !(1..=32).contains(&count) {
            // SAFETY: by this function's contract.
            return unsafe { fail(error, c"expected 1..32 channels") };
        }
        // SAFETY: by this function's contract.
        let Some(handles) = (unsafe { lent(handles, count) }) else {
            return ARGUMENT;
        };
        // Keep the snapshot independent of the caller across callbacks and
        // output writes. A select has at most 32 inputs, usually just one.
        let mut snapshot = [0; 32];
        let channels = &mut snapshot[..handles.len()];
        channels.copy_from_slice(handles);
        let handles = &*channels;
        let start = start.rem_euclid(count as i64) as usize;
        let result = attempt(task, wait, |state| {
            // A task that is told to stop would lose the message. It resumes
            // as soon as it has suspended.
            if wait != 0 && state.cancelled(task) {
                return Ok((BUSY, 0, None));
            }
            if let Some((from, item)) = state.given(task, handles) {
                let mut order = (0..handles.len()).map(|n| (start + n) % handles.len());
                let i = order.find(|&i| handles[i] == from).unwrap_or(0);
                return Ok((OK, i, Some(item.payload)));
            }
            for offset in 0..handles.len() {
                let i = (start + offset) % handles.len();
                let ended = match state.body(handles[i]) {
                    // A message that is still on its way may come back.
                    Some(Body::Channel {
                        items,
                        closed,
                        handoffs,
                        ..
                    }) => items.is_empty() && handoffs.is_empty() && *closed,
                    _ => return Ok((INVALID, 0, None)),
                };
                if let Some(item) = state.pop(handles[i]) {
                    state.notify(handles[i]);
                    return Ok((OK, i, Some(item.payload)));
                }
                if ended {
                    return Ok((OK, i, None));
                }
            }
            if wait != 0 {
                state.park(task, handles)?;
            }
            Ok((BUSY, 0, None))
        });
        match result {
            Ok((status, i, payload)) => {
                // SAFETY: by this function's contract.
                unsafe {
                    put(index, i as u64);
                    hand(out, payload);
                }
                status
            }
            // SAFETY: by this function's contract.
            Err(text) => unsafe { fail(error, text) },
        }
    })
}

/// # Safety
/// The outs are writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_channel_state(
    handle: u64,
    len: *mut u64,
    closed: *mut u32,
) -> u32 {
    guard(|| {
        let found = with(|state| match state.body(handle) {
            Some(Body::Channel { items, closed, .. } | Body::Topic { items, closed, .. }) => {
                Some((items.len(), *closed))
            }
            _ => None,
        });
        let Some((n, ended)) = found else {
            return INVALID;
        };
        // SAFETY: by this function's contract.
        unsafe {
            put(len, n as u64);
            put(closed, u32::from(ended));
        }
        OK
    })
}

// ---- watch and broadcast -------------------------------------------------

/// # Safety
/// `first` is null or readable. The outs are writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_topic_new(
    size: i64,
    watch: u32,
    first: *const ItemArg,
    out: *mut u64,
    error: *mut *const c_char,
) -> u32 {
    guard(|| {
        // SAFETY: by this function's contract.
        let first = unsafe { offer(first) };
        let result = match capacity(size) {
            None if size <= 0 => Err(c"broadcast capacity must be positive"),
            None => Err(CAPACITY),
            Some(_) if first.is_some() && !with(|state| state.is_open()) => return INVALID,
            Some(capacity) => with(|state| {
                let handle = state.insert(Body::Topic {
                    watch: watch != 0,
                    capacity,
                    items: VecDeque::new(),
                    bytes: 0,
                    tail: 0,
                    closed: false,
                    subscribers: 0,
                });
                if let Some(first) = &first {
                    match state.accept(handle, first) {
                        Ok(item) => state.push(handle, item),
                        Err(text) => {
                            state.release(handle);
                            return Err(text);
                        }
                    }
                }
                Ok(handle)
            }),
        };
        match result {
            Ok(handle) => {
                // SAFETY: by this function's contract.
                unsafe { put(out, handle) };
                OK
            }
            // SAFETY: by this function's contract.
            Err(text) => unsafe { fail(error, text) },
        }
    })
}

/// `reached` counts the subscribers when a broadcast was sent.
///
/// # Safety
/// `item` is readable. The outs are writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_topic_send(
    handle: u64,
    item: *const ItemArg,
    reached: *mut i64,
    error: *mut *const c_char,
) -> u32 {
    guard(|| {
        // SAFETY: by this function's contract.
        let Some(message) = (unsafe { offer(item) }) else {
            return ARGUMENT;
        };
        let result = with(|state| {
            if !state.is_open() {
                return Ok(None);
            }
            let Some(Body::Topic {
                watch,
                tail,
                closed,
                subscribers,
                ..
            }) = state.body(handle)
            else {
                return Ok(None);
            };
            if *closed {
                return Err(if *watch {
                    c"watch closed"
                } else {
                    c"broadcast closed"
                });
            }
            if *tail == i64::MAX {
                return Err(c"sequence exhausted");
            }
            let count = *subscribers;
            // Refuse the message before evicting an older one.
            let item = state.accept(handle, &message)?;
            while let Some(Body::Topic {
                capacity,
                items,
                bytes,
                ..
            }) = state.body(handle)
                && (items.len() == *capacity || *bytes + message.cost > graph::LIMIT)
            {
                if let Some(old) = state.pop(handle) {
                    state.forget(old);
                }
            }
            state.push(handle, item);
            if let Some(Body::Topic { tail, .. }) = state.body(handle) {
                *tail += 1;
            }
            state.notify(handle);
            Ok(Some(count))
        });
        match result {
            Ok(None) => INVALID,
            Ok(Some(count)) => {
                // SAFETY: by this function's contract.
                unsafe { put(reached, count) };
                OK
            }
            // SAFETY: by this function's contract.
            Err(text) => unsafe { fail(error, text) },
        }
    })
}

/// # Safety
/// `out` is writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_topic_subscribe(handle: u64, out: *mut u64) -> u32 {
    guard(|| {
        let receiver = with(|state| {
            let Some(Body::Topic {
                tail, subscribers, ..
            }) = state.body(handle)
            else {
                return None;
            };
            *subscribers += 1;
            let cursor = *tail;
            state.retain(handle);
            Some(state.insert(Body::Receiver {
                topic: handle,
                cursor,
            }))
        });
        let Some(receiver) = receiver else {
            return INVALID;
        };
        // SAFETY: by this function's contract.
        unsafe { put(out, receiver) };
        OK
    })
}

/// # Safety
/// The outs are writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_watch_read(
    task: u64,
    handle: u64,
    seen: i64,
    wait: u32,
    version: *mut i64,
    out: *mut View,
    error: *mut *const c_char,
) -> u32 {
    guard(|| {
        let result = attempt(task, wait, |state| {
            let Some(Body::Topic {
                items,
                tail,
                closed,
                ..
            }) = state.body(handle)
            else {
                return Ok((INVALID, 0, None));
            };
            let tail = *tail;
            if tail > seen {
                return Ok((OK, tail, items.front().map(|i| i.payload.clone())));
            }
            if *closed {
                return Ok((OK, tail, None));
            }
            if wait != 0 {
                state.park(task, &[handle])?;
            }
            Ok((BUSY, tail, None))
        });
        match result {
            Ok((status, tail, payload)) => {
                // SAFETY: by this function's contract.
                unsafe {
                    put(version, tail);
                    hand(out, payload);
                }
                status
            }
            // SAFETY: by this function's contract.
            Err(text) => unsafe { fail(error, text) },
        }
    })
}

/// CLOSED after the last message of a closed broadcast.
///
/// # Safety
/// The outs are writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_receiver_recv(
    task: u64,
    handle: u64,
    wait: u32,
    lagged: *mut i64,
    out: *mut View,
    error: *mut *const c_char,
) -> u32 {
    guard(|| {
        let result = attempt(task, wait, |state| {
            let Some(&mut Body::Receiver { topic, cursor }) = state.body(handle) else {
                return Ok((INVALID, 0, None));
            };
            let Some(Body::Topic {
                items,
                tail,
                closed,
                ..
            }) = state.body(topic)
            else {
                return Ok((INVALID, 0, None));
            };
            let oldest = *tail - items.len() as i64;
            let (next, missed, payload) = if cursor < oldest {
                (oldest, oldest - cursor, None)
            } else if cursor < *tail {
                let item = &items[(cursor - oldest) as usize];
                (cursor + 1, 0, Some(item.payload.clone()))
            } else if *closed {
                return Ok((CLOSED, 0, None));
            } else {
                if wait != 0 {
                    state.park(task, &[topic])?;
                }
                return Ok((BUSY, 0, None));
            };
            if let Some(Body::Receiver { cursor, .. }) = state.body(handle) {
                *cursor = next;
            }
            Ok((OK, missed, payload))
        });
        match result {
            Ok((status, missed, payload)) => {
                // SAFETY: by this function's contract.
                unsafe {
                    put(lagged, missed);
                    hand(out, payload);
                }
                status
            }
            // SAFETY: by this function's contract.
            Err(text) => unsafe { fail(error, text) },
        }
    })
}

/// # Safety
/// `pin` is null or came from a `ShikiHostV2View` and was not dropped before.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_item_drop(pin: *mut c_void) {
    if !pin.is_null() {
        // SAFETY: by this function's contract, `view` leaked this reference.
        let payload = unsafe { Arc::from_raw(pin.cast_const().cast::<Option<Payload>>()) };
        let _ = catch_unwind(AssertUnwindSafe(|| exec::unpin(payload)));
    }
}

// ---- mutexes and semaphores ----------------------------------------------

/// # Safety
/// `item` is null or readable. The outs are writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_gate_new(
    permits: i64,
    item: *const ItemArg,
    out: *mut u64,
    error: *mut *const c_char,
) -> u32 {
    guard(|| {
        // SAFETY: by this function's contract.
        let first = unsafe { offer(item) };
        let Some(permits) = capacity(permits) else {
            // SAFETY: by this function's contract.
            return unsafe { fail(error, CAPACITY) };
        };
        if first.is_some() && !with(|state| state.is_open()) {
            return INVALID;
        }
        let result = with(|state| {
            let handle = state.insert(Body::Gate {
                permits,
                capacity: permits,
                waiting: VecDeque::new(),
                state: None,
                holders: Default::default(),
            });
            if let Some(first) = &first {
                match state.accept(handle, first) {
                    Ok(item) => {
                        if let Some(Body::Gate { state, .. }) = state.body(handle) {
                            *state = Some(item);
                        }
                    }
                    Err(text) => {
                        state.release(handle);
                        return Err(text);
                    }
                }
            }
            Ok(handle)
        });
        match result {
            Ok(handle) => {
                // SAFETY: by this function's contract.
                unsafe { put(out, handle) };
                OK
            }
            // SAFETY: by this function's contract.
            Err(text) => unsafe { fail(error, text) },
        }
    })
}

/// The state of a typed mutex. Only the holder of its permit calls this.
///
/// # Safety
/// `out` is writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_gate_read(handle: u64, out: *mut View) -> u32 {
    guard(|| {
        let payload = with(|state| match state.body(handle) {
            Some(Body::Gate { state, .. }) => state.as_ref().map(|item| item.payload.clone()),
            _ => None,
        });
        let Some(payload) = payload else {
            return INVALID;
        };
        // SAFETY: by this function's contract.
        unsafe { hand(out, Some(payload)) };
        OK
    })
}

/// Commit a new state, or keep the old one on an error.
///
/// # Safety
/// `item` is readable, `error` is writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_gate_write(
    handle: u64,
    item: *const ItemArg,
    error: *mut *const c_char,
) -> u32 {
    guard(|| {
        // SAFETY: by this function's contract.
        let Some(next) = (unsafe { offer(item) }) else {
            return ARGUMENT;
        };
        let result = with(|state| {
            if !state.is_open()
                || !matches!(state.body(handle), Some(Body::Gate { state: Some(_), .. }))
            {
                return Ok(INVALID);
            }
            let item = state.accept(handle, &next)?;
            let old = match state.body(handle) {
                Some(Body::Gate { state, .. }) => state.replace(item),
                _ => None,
            };
            if let Some(old) = old {
                state.discard(handle, old);
            }
            Ok(OK)
        });
        // SAFETY: by this function's contract.
        result.unwrap_or_else(|text| unsafe { fail(error, text) })
    })
}

// ---- atomics -------------------------------------------------------------

/// # Safety
/// `out` is writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_atomic_new(bits: i64, out: *mut u64) -> u32 {
    guard(|| {
        let handle = with(|state| state.insert(Body::Atomic(bits)));
        // SAFETY: by this function's contract.
        unsafe { put(out, handle) };
        OK
    })
}

fn atomic(
    handle: u64,
    change: impl FnOnce(&mut i64) -> Result<i64, &'static CStr>,
) -> Option<Result<i64, &'static CStr>> {
    with(|state| match state.body(handle) {
        Some(Body::Atomic(bits)) => Some(change(bits)),
        _ => None,
    })
}

/// # Safety
/// `bits` is writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_atomic_load(handle: u64, bits: *mut i64) -> u32 {
    guard(|| {
        let Some(Ok(value)) = atomic(handle, |bits| Ok(*bits)) else {
            return INVALID;
        };
        // SAFETY: by this function's contract.
        unsafe { put(bits, value) };
        OK
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_atomic_store(handle: u64, next: i64) -> u32 {
    guard(|| {
        let stored = atomic(handle, |bits| Ok(std::mem::replace(bits, next)));
        if stored.is_some() { OK } else { INVALID }
    })
}

/// # Safety
/// The outs are writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_atomic_add(
    handle: u64,
    delta: i64,
    prior: *mut i64,
    error: *mut *const c_char,
) -> u32 {
    guard(|| {
        let added = atomic(handle, |bits| {
            let next = bits.checked_add(delta).ok_or(c"atomic integer overflow")?;
            Ok(std::mem::replace(bits, next))
        });
        match added {
            None => INVALID,
            Some(Ok(value)) => {
                // SAFETY: by this function's contract.
                unsafe { put(prior, value) };
                OK
            }
            // SAFETY: by this function's contract.
            Some(Err(text)) => unsafe { fail(error, text) },
        }
    })
}

/// Compares exact bits: `0.0` differs from `-0.0`, a NaN equals itself.
///
/// # Safety
/// `changed` is writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_atomic_exchange(
    handle: u64,
    current: i64,
    next: i64,
    changed: *mut u32,
) -> u32 {
    guard(|| {
        let prior = atomic(handle, |bits| {
            let prior = *bits;
            if prior == current {
                *bits = next;
            }
            Ok(prior)
        });
        let Some(Ok(prior)) = prior else {
            return INVALID;
        };
        // SAFETY: by this function's contract.
        unsafe { put(changed, u32::from(prior == current)) };
        OK
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_panic_becomes_a_status() {
        assert_eq!(super::guard(|| panic!("expected by this test")), 3);
        assert_eq!(super::guard(|| 5), 5);
    }
}
