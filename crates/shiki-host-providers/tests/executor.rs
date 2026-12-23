//! Drive the C ABI with hand-written poll functions. Every test is bounded:
//! a lost wakeup shows up as a deadlock report or as the watchdog below.
use shiki_host_providers::*;
use std::{
    ffi::{CStr, c_char, c_void},
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicI64, AtomicU32, AtomicUsize, Ordering::SeqCst},
        mpsc,
    },
    time::{Duration, Instant},
};

const PENDING: u32 = 0;
const VALUE: u32 = 1;
const FAILED: u32 = 2;
const STOPPED: u32 = 3;
const ALL: u32 = 0;
const SELECT: u32 = 1;
const TIMEOUT: u32 = 2;
const GUARD: u32 = 3;
const MS: u64 = 1_000_000;

type Step = Box<dyn FnMut(u64, i64, &AtomicU32, &mut u64) -> u32 + Send>;
struct Child {
    step: Mutex<Step>,
    cancel: AtomicU32,
}

static LIVE: AtomicI64 = AtomicI64::new(0);
static OUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

unsafe extern "C" fn poll(data: *mut c_void, task: u64, mode: i64, _: u32, wake: *mut u64) -> u32 {
    let child = unsafe { &*data.cast::<Child>() };
    let mut step = child.step.try_lock().expect("one thread polls a task");
    step(task, mode, &child.cancel, unsafe { &mut *wake })
}
unsafe extern "C" fn write(data: *const u8, len: u64) -> u32 {
    OUT.lock()
        .unwrap()
        .extend(unsafe { std::slice::from_raw_parts(data, len as usize) });
    0
}
unsafe extern "C" fn release(data: *mut c_void) {
    LIVE.fetch_sub(1, SeqCst);
    drop(unsafe { Box::from_raw(data.cast::<i64>()) });
}

/// One executor per process, so tests take turns. A watchdog aborts a hang.
struct Session {
    root: u64,
    done: mpsc::Sender<()>,
    _turn: MutexGuard<'static, ()>,
}
static TURN: Mutex<()> = Mutex::new(());

fn session(workers: u32) -> Session {
    let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let (done, alive) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        if alive.recv_timeout(Duration::from_secs(60)) == Err(mpsc::RecvTimeoutError::Timeout) {
            eprintln!("executor test hung");
            std::process::abort();
        }
    });
    OUT.lock().unwrap().clear();
    let callbacks = exec::Callbacks {
        poll,
        write,
        release,
    };
    let mut root = 0;
    assert_eq!(
        unsafe { shiki_host_v2_executor_open(&callbacks, workers, &mut root) },
        0
    );
    Session {
        root,
        done,
        _turn: turn,
    }
}

impl Session {
    fn close(self, handles: &[u64]) -> Counters {
        for &handle in handles {
            assert_eq!(shiki_host_v2_release(handle), 0);
            assert_eq!(shiki_host_v2_release(handle), 3, "a released handle");
        }
        assert_eq!(shiki_host_v2_executor_close(self.root), 0);
        let c = counters();
        assert_eq!(
            [c.tasks, c.waiters, c.handles, c.items, c.timers],
            [0; 5],
            "leaked state"
        );
        assert_eq!(LIVE.load(SeqCst), 0, "leaked message");
        self.done.send(()).unwrap();
        c
    }
}

fn counters() -> Counters {
    let mut c = std::mem::MaybeUninit::uninit();
    assert_eq!(unsafe { shiki_host_v2_counters(c.as_mut_ptr()) }, 0);
    unsafe { c.assume_init() }
}

fn child(step: impl FnMut(u64, i64, &AtomicU32, &mut u64) -> u32 + Send + 'static) -> Box<Child> {
    Box::new(Child {
        step: Mutex::new(Box::new(step)),
        cancel: AtomicU32::new(0),
    })
}

fn spawn(parent: u64, children: &[Box<Child>]) {
    for c in children {
        let data = std::ptr::from_ref::<Child>(c).cast_mut().cast();
        assert_eq!(
            unsafe { shiki_host_v2_task_spawn(parent, data, &c.cancel) },
            0
        );
    }
}

fn outcome(task: u64) -> (u32, u64, String) {
    let (mut index, mut text) = (0, std::ptr::null());
    let status = unsafe { shiki_host_v2_task_outcome(task, &mut index, &mut text) };
    (status, index, message(text))
}

fn message(text: *const c_char) -> String {
    if text.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }
}

/// Run a group from the root task.
fn group(
    s: &Session,
    kind: u32,
    width: u64,
    nanos: u64,
    gate: u64,
    c: &[Box<Child>],
) -> (u32, u64, String) {
    spawn(s.root, c);
    assert_eq!(
        shiki_host_v2_task_group(s.root, kind, width, nanos, gate),
        0
    );
    assert_eq!(shiki_host_v2_task_block(s.root), 0);
    outcome(s.root)
}

fn channel(capacity: i64) -> u64 {
    let mut handle = 0;
    let status = unsafe { shiki_host_v2_channel_new(capacity, &mut handle, std::ptr::null_mut()) };
    assert_eq!(status, 0);
    handle
}

fn send(task: u64, handle: u64, value: i64, wait: bool) -> Result<bool, String> {
    let data = Box::into_raw(Box::new(value)).cast();
    let item = ItemArg {
        data,
        cost: 8,
        edges: std::ptr::null(),
        edge_count: 0,
    };
    let mut text = std::ptr::null();
    match unsafe { shiki_host_v2_channel_send(task, handle, &item, wait.into(), &mut text) } {
        0 => {
            LIVE.fetch_add(1, SeqCst);
            Ok(true)
        }
        // The sender still owns the message on every other path.
        status => {
            drop(unsafe { Box::from_raw(data.cast::<i64>()) });
            if status == 5 {
                Ok(false)
            } else {
                Err(message(text))
            }
        }
    }
}

fn take(view: View) -> Option<i64> {
    (!view.data.is_null()).then(|| {
        let value = unsafe { *view.data.cast::<i64>() };
        unsafe { shiki_host_v2_item_drop(view.pin) };
        value
    })
}

/// `Ok(None)`: suspend. `Ok(Some(None))`: closed.
fn recv(task: u64, handle: u64) -> Result<Option<Option<i64>>, String> {
    let mut view = View {
        data: std::ptr::null_mut(),
        pin: std::ptr::null_mut(),
    };
    let mut text = std::ptr::null();
    let status = unsafe {
        shiki_host_v2_channel_recv(
            task,
            &handle,
            1,
            0,
            1,
            std::ptr::null_mut(),
            &mut view,
            &mut text,
        )
    };
    match status {
        0 => Ok(Some(take(view))),
        5 => Ok(None),
        _ => Err(message(text)),
    }
}

fn sleeper(ms: u64, end: u32) -> Box<Child> {
    let mut until = 0;
    child(move |_, mode, _, wake| {
        if mode < 0 {
            return STOPPED;
        }
        let now = shiki_host_v2_now();
        if until == 0 {
            until = now + ms * MS;
        }
        if now >= until {
            return end;
        }
        *wake = until;
        PENDING
    })
}

/// Spins until it is told to stop, like a loop that polls its cancel flag.
fn spinner() -> Box<Child> {
    child(|_, mode, cancel, _| {
        while mode >= 0 && cancel.load(SeqCst) == 0 {
            std::hint::spin_loop();
        }
        STOPPED
    })
}

#[test]
fn abi_and_arguments() {
    assert_eq!(shiki_host_v2_abi_version(), 2);
    assert_eq!(
        (shiki_host_v2_check_abi(2), shiki_host_v2_check_abi(1)),
        (0, 1)
    );
    let s = session(1);
    assert_eq!(shiki_host_v2_task_block(s.root), 3, "no group");
    assert_eq!(shiki_host_v2_task_group(s.root, ALL, 1, 0, 0), 2);
    assert_eq!(outcome(s.root).0, 3);
    assert_eq!(shiki_host_v2_close(77), 3);
    for (size, text) in [
        (0, "expected a capacity of 1..1024"),
        (1025, "expected a capacity of 1..1024"),
    ] {
        let mut error = std::ptr::null();
        let status = unsafe { shiki_host_v2_channel_new(size, std::ptr::null_mut(), &mut error) };
        assert_eq!((status, message(error).as_str()), (8, text));
    }
    s.close(&[]);
}

#[test]
fn producer_and_consumer_on_any_worker_count() {
    for workers in [1, 2, 8] {
        let s = session(workers);
        let ch = channel(3);
        let sum = std::sync::Arc::new(AtomicI64::new(0));
        let mut next = 0;
        let producer = child(move |task, mode, _, _| {
            assert_ne!(mode, -1);
            while next < 5000 {
                if !send(task, ch, next, true).unwrap() {
                    return PENDING;
                }
                next += 1;
            }
            assert_eq!(shiki_host_v2_close(ch), 0);
            VALUE
        });
        let total = sum.clone();
        let consumer = child(move |task, _, _, _| {
            loop {
                match recv(task, ch).unwrap() {
                    None => return PENDING,
                    Some(None) => return VALUE,
                    Some(Some(v)) => {
                        total.fetch_add(v, SeqCst);
                    }
                }
            }
        });
        let result = group(&s, ALL, 32, 0, 0, &[producer, consumer]);
        assert_eq!(result, (0, 0, String::new()));
        assert_eq!(sum.load(SeqCst), 4999 * 5000 / 2);
        assert!(s.close(&[ch]).workers <= u64::from(workers));
    }
}

#[test]
fn workers_run_at_the_same_time_and_never_above_the_cap() {
    let s = session(4);
    let (now, peak) = (
        std::sync::Arc::new(AtomicUsize::new(0)),
        std::sync::Arc::new(AtomicUsize::new(0)),
    );
    let tasks: Vec<_> = (0..12)
        .map(|_| {
            let (now, peak) = (now.clone(), peak.clone());
            child(move |_, _, _, _| {
                peak.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
                std::thread::sleep(Duration::from_millis(20));
                now.fetch_sub(1, SeqCst);
                VALUE
            })
        })
        .collect();
    assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
    assert_eq!(peak.load(SeqCst), 4);
    assert_eq!(s.close(&[]).workers, 4);
}

#[test]
fn a_loop_that_never_awaits_does_not_starve_the_others() {
    let s = session(1);
    for _ in 0..3 {
        // Two loops hold the worker and the first extra thread.
        let tasks = [spinner(), spinner(), sleeper(1, VALUE)];
        assert_eq!(group(&s, SELECT, 32, 0, 0, &tasks).0, 0);
    }
    // The extra workers were given back.
    let running = std::sync::Arc::new(AtomicUsize::new(0));
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let running = running.clone();
            child(move |_, _, _, _| {
                assert_eq!(running.fetch_add(1, SeqCst), 0);
                std::thread::sleep(Duration::from_millis(2));
                running.fetch_sub(1, SeqCst);
                VALUE
            })
        })
        .collect();
    assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
    s.close(&[]);
}

#[test]
fn a_batch_starts_after_the_previous_one() {
    let s = session(8);
    let running = std::sync::Arc::new(AtomicUsize::new(0));
    let tasks: Vec<_> = (0..7)
        .map(|i| {
            let running = running.clone();
            child(move |_, mode, _, _| {
                assert_eq!(mode, i);
                assert!(running.fetch_add(1, SeqCst) < 3);
                std::thread::sleep(Duration::from_millis(3));
                running.fetch_sub(1, SeqCst);
                VALUE
            })
        })
        .collect();
    assert_eq!(group(&s, ALL, 3, 0, 0, &tasks).0, 0);
    s.close(&[]);
}

#[test]
fn close_wakes_a_blocked_sender_which_keeps_its_message() {
    let s = session(2);
    let ch = channel(1);
    assert_eq!(send(s.root, ch, 1, false), Ok(true));
    let sender = child(move |task, _, _, _| match send(task, ch, 2, true) {
        Ok(false) => PENDING,
        result => {
            assert_eq!(result, Err("channel closed".into()));
            VALUE
        }
    });
    let mut slept = sleeper(10, VALUE);
    let inner = std::mem::replace(slept.step.get_mut().unwrap(), Box::new(|_, _, _, _| VALUE));
    let mut inner = inner;
    let closer = child(move |task, mode, cancel, wake| {
        let end = inner(task, mode, cancel, wake);
        if end == VALUE {
            shiki_host_v2_close(ch);
        }
        end
    });
    assert_eq!(group(&s, ALL, 32, 0, 0, &[sender, closer]).0, 0);
    // The message queued before the close is still delivered, then the end.
    assert_eq!(recv(s.root, ch), Ok(Some(Some(1))));
    assert_eq!(recv(s.root, ch), Ok(Some(None)));
    s.close(&[ch]);
}

#[test]
fn select_has_one_winner_and_unregisters_the_losers() {
    for workers in [1, 4] {
        let s = session(workers);
        let ch = channel(1);
        for _ in 0..200 {
            let stuck = child(move |task, mode, _, _| {
                if mode < 0 {
                    return STOPPED;
                }
                assert_eq!(recv(task, ch), Ok(None));
                PENDING
            });
            let quick = child(|_, _, _, _| VALUE);
            let mut tasks = vec![stuck, quick];
            if workers > 1 {
                tasks.push(spinner());
            }
            assert_eq!(group(&s, SELECT, 32, 0, 0, &tasks), (0, 1, String::new()));
            assert_eq!(counters().waiters, 0);
        }
        s.close(&[ch]);
    }
}

#[test]
fn timeouts_stop_loops_waits_and_sleeps() {
    let s = session(1);
    let ch = channel(1);
    let waits = child(move |task, mode, _, _| {
        if mode < 0 {
            return STOPPED;
        }
        assert_eq!(recv(task, ch), Ok(None));
        PENDING
    });
    for (tasks, nanos) in [
        ([spinner()], 20 * MS),
        ([waits], 20 * MS),
        ([sleeper(60_000, VALUE)], 20 * MS),
        ([sleeper(60_000, VALUE)], 0),
    ] {
        let start = Instant::now();
        let result = group(&s, TIMEOUT, 1, nanos, 0, &tasks);
        assert_eq!(result, (4, 0, "timeout".into()));
        assert!(start.elapsed() < Duration::from_secs(20));
    }
    assert_eq!(
        group(&s, TIMEOUT, 1, 60_000 * MS, 0, &[sleeper(1, VALUE)]).0,
        0
    );
    s.close(&[ch]);
}

#[test]
fn timeout_and_completion_race_settles_once() {
    let s = session(4);
    let (mut on_time, mut late) = (0, 0);
    for round in 0..400u64 {
        let pause = Duration::from_micros(900 + round % 200);
        let task = child(move |_, mode, _, _| {
            if mode < 0 {
                return STOPPED;
            }
            std::thread::sleep(pause);
            VALUE
        });
        match group(&s, TIMEOUT, 1, MS, 0, &[task]) {
            (0, 0, _) => on_time += 1,
            (4, 0, text) if text == "timeout" => late += 1,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(on_time + late, 400);
    s.close(&[]);
}

#[test]
fn the_first_failure_in_argument_order_is_reported() {
    let s = session(4);
    let ch = channel(1);
    for _ in 0..100 {
        let stuck = child(move |task, mode, _, _| {
            if mode < 0 {
                return STOPPED;
            }
            assert_eq!(recv(task, ch), Ok(None));
            PENDING
        });
        let tasks = [stuck, sleeper(1, FAILED), spinner(), sleeper(60_000, VALUE)];
        assert_eq!(group(&s, ALL, 32, 0, 0, &tasks), (2 + 6, 1, String::new()));
    }
    s.close(&[ch]);
}

#[test]
fn deadlock_is_reported_to_every_waiting_task() {
    for workers in [1, 3] {
        let s = session(workers);
        let ch = channel(1);
        let wait = |_| {
            child(move |task, _, _, _| match recv(task, ch) {
                Ok(None) => PENDING,
                result => {
                    let text = "deadlock: every task is waiting on a channel or lock";
                    assert_eq!(result, Err(text.into()));
                    VALUE
                }
            })
        };
        let tasks: Vec<_> = (0..3).map(wait).collect();
        assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
        s.close(&[ch]);
    }
}

/// Two tasks wait in vain. The one that is resumed first recovers from the
/// error by serving the other, whose retried receive then succeeds: its next
/// wait is an ordinary one, because the first task is still going to send.
#[test]
fn a_task_that_continues_after_a_deadlock_can_wait_again() {
    let s = session(1);
    let first = [channel(1), channel(1)];
    let second = [channel(1), channel(1)];
    let errors = std::sync::Arc::new(AtomicUsize::new(0));
    let tasks = [0, 1].map(|me| {
        let errors = errors.clone();
        let (mut got, mut until) = (0, 0);
        child(move |task, _, _, wake| {
            if until != 0 {
                assert!(shiki_host_v2_now() >= until);
                assert_eq!(send(task, second[1 - me], 2, true), Ok(true));
                return VALUE;
            }
            while got < 2 {
                match recv(task, [first, second][got][me]) {
                    Ok(None) => return PENDING,
                    Ok(Some(value)) => {
                        got += 1;
                        assert_eq!(value, Some(got as i64));
                    }
                    Err(text) => {
                        assert!(got == 0 && text.starts_with("deadlock"), "{got}: {text}");
                        errors.fetch_add(1, SeqCst);
                        assert_eq!(send(task, first[1 - me], 1, true), Ok(true));
                        until = shiki_host_v2_now() + 20 * MS;
                        *wake = until;
                        return PENDING;
                    }
                }
            }
            VALUE
        })
    });
    assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
    assert_eq!(errors.load(SeqCst), 1);
    s.close(&[first, second].concat());
}

fn gate(permits: i64) -> u64 {
    let mut handle = 0;
    let status = unsafe {
        shiki_host_v2_gate_new(permits, std::ptr::null(), &mut handle, std::ptr::null_mut())
    };
    assert_eq!(status, 0);
    handle
}

/// A task that runs `make()` as its own group and forwards the outcome.
fn nested(
    kind: u32,
    nanos: u64,
    gate: u64,
    make: impl Fn() -> Vec<Box<Child>> + Send + 'static,
) -> Box<Child> {
    let mut children: Option<Vec<Box<Child>>> = None;
    child(move |task, mode, _, _| {
        if children.is_none() {
            if mode < 0 {
                return STOPPED;
            }
            let c = make();
            spawn(task, &c);
            assert_eq!(shiki_host_v2_task_group(task, kind, 32, nanos, gate), 0);
            children = Some(c);
            return PENDING;
        }
        let (status, _, _) = outcome(task);
        children = None;
        match status {
            _ if mode < 0 => STOPPED,
            0 | 4 => VALUE,
            8 => FAILED,
            _ => panic!("status {status}"),
        }
    })
}

#[test]
fn a_permit_is_exclusive_and_returns_on_every_path() {
    for workers in [1, 4] {
        let s = session(workers);
        let m = gate(1);
        let holders = std::sync::Arc::new(AtomicUsize::new(0));
        let hold = |i: usize| {
            let holders = holders.clone();
            nested(GUARD, 0, m, move || {
                let holders = holders.clone();
                vec![child(move |_, _, _, _| {
                    assert_eq!(holders.fetch_add(1, SeqCst), 0);
                    std::thread::yield_now();
                    holders.fetch_sub(1, SeqCst);
                    if i == 100 { FAILED } else { VALUE }
                })]
            })
        };
        let tasks: Vec<_> = (0..32).map(hold).collect();
        assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
        assert_eq!(group(&s, ALL, 32, 0, 0, &[hold(100)]).0, 8);
        // A holder that is cancelled, and a waiter that is cancelled.
        let held = nested(TIMEOUT, 10 * MS, 0, move || {
            vec![nested(GUARD, 0, m, move || {
                vec![nested(TIMEOUT, 60_000 * MS, 0, move || {
                    vec![nested(GUARD, 0, m, || vec![child(|_, _, _, _| VALUE)])]
                })]
            })]
        });
        assert_eq!(group(&s, ALL, 32, 0, 0, &[held]).0, 0);
        assert_eq!(group(&s, GUARD, 1, 0, m, &[child(|_, _, _, _| VALUE)]).0, 0);
        s.close(&[m]);
    }
}

#[test]
fn waiting_for_a_lock_this_task_holds_is_a_deadlock() {
    let s = session(2);
    let m = gate(1);
    let text = std::sync::Arc::new(Mutex::new(String::new()));
    let seen = text.clone();
    let mut held: Option<Box<Child>> = None;
    let again = child(move |task, _, _, _| {
        if held.is_none() {
            let c = [child(|_, _, _, _| VALUE)];
            spawn(task, &c);
            assert_eq!(shiki_host_v2_task_group(task, GUARD, 1, 0, m), 0);
            held = c.into_iter().next();
            return PENDING;
        }
        let (status, _, error) = outcome(task);
        assert_eq!(status, 4);
        *seen.lock().unwrap() = error;
        VALUE
    });
    assert_eq!(group(&s, GUARD, 1, 0, m, &[again]).0, 0);
    assert!(text.lock().unwrap().starts_with("deadlock"));
    s.close(&[m]);
}

#[test]
fn output_follows_argument_order() {
    let s = session(4);
    let say = |ms: u64, text: &'static str| {
        let mut wait = sleeper(ms, VALUE);
        let mut step =
            std::mem::replace(wait.step.get_mut().unwrap(), Box::new(|_, _, _, _| VALUE));
        child(move |task, mode, cancel, wake| {
            let end = step(task, mode, cancel, wake);
            if end == VALUE {
                let bytes = text.as_bytes();
                let len = bytes.len() as u64;
                assert_eq!(
                    unsafe { shiki_host_v2_task_write(task, bytes.as_ptr(), len) },
                    0
                );
            }
            end
        })
    };
    let pair = nested(ALL, 0, 0, move || vec![say(6, "b"), say(1, "c")]);
    let tasks = [say(12, "a"), pair, say(0, "d")];
    assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
    assert_eq!(*OUT.lock().unwrap(), b"abcd");
    s.close(&[]);
}

#[test]
fn a_thread_blocked_in_a_synchronous_call_is_replaced() {
    // Depth 40 with one worker: every level blocks its thread.
    fn level(depth: usize) -> Box<Child> {
        child(move |task, mode, _, _| {
            if depth == 0 || mode < 0 {
                return VALUE;
            }
            let c = [level(depth - 1)];
            spawn(task, &c);
            assert_eq!(shiki_host_v2_task_group(task, ALL, 1, 0, 0), 0);
            assert_eq!(shiki_host_v2_task_block(task), 0);
            assert_eq!(outcome(task).0, 0);
            VALUE
        })
    }
    let s = session(1);
    assert_eq!(group(&s, ALL, 1, 0, 0, &[level(40)]).0, 0);
    let counters = s.close(&[]);
    assert_eq!(counters.workers, 1);
    assert!(counters.threads >= 40);
}

#[test]
fn a_blocked_call_is_cancelled_with_its_task() {
    let s = session(2);
    let outer = child(|task, mode, cancel, _| {
        assert_ne!(mode, -1);
        let c = [sleeper(60_000, VALUE)];
        spawn(task, &c);
        assert_eq!(shiki_host_v2_task_group(task, ALL, 1, 0, 0), 0);
        assert_eq!(shiki_host_v2_task_block(task), 0);
        assert_eq!(outcome(task).0, 0);
        assert_eq!(cancel.load(SeqCst), 1);
        STOPPED
    });
    let result = group(&s, TIMEOUT, 1, 10 * MS, 0, &[outer]);
    assert_eq!(result, (4, 0, "timeout".into()));
    s.close(&[]);
}

#[test]
fn stress_cancellation_against_channels() {
    // Senders, receivers and timeouts cross on two channels. Whatever each
    // race decides, no message, waiter or task may remain.
    let s = session(4);
    let (a, b) = (channel(1), channel(2));
    for round in 0..150u64 {
        let forward = move |from: u64, to: u64| {
            nested(TIMEOUT, (round % 5) * MS / 2, 0, move || {
                let mut held = None;
                vec![child(move |task, mode, _, _| {
                    if mode < 0 {
                        return STOPPED;
                    }
                    for _ in 0..50 {
                        if held.is_none() {
                            match recv(task, from) {
                                Ok(Some(Some(v))) => held = Some(v),
                                Ok(None) => return PENDING,
                                _ => return VALUE,
                            }
                        }
                        match send(task, to, held.unwrap(), true) {
                            Ok(true) => held = None,
                            Ok(false) => return PENDING,
                            Err(_) => return VALUE,
                        }
                    }
                    VALUE
                })]
            })
        };
        let _ = send(s.root, a, 1, false);
        let _ = send(s.root, b, 2, false);
        let tasks = [forward(a, b), forward(b, a), forward(a, b), forward(b, a)];
        assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
        let c = counters();
        assert_eq!((c.tasks, c.waiters, c.timers), (0, 0, 0));
    }
    s.close(&[a, b]);
}

#[test]
fn ownership_chains_are_refused_before_the_queue_changes() {
    let s = session(1);
    let (a, b) = (channel(1), channel(1));
    let hold = |handle: u64, target: u64, depth: u64| {
        let edge = [Edge {
            handle: target,
            depth,
        }];
        let data = Box::into_raw(Box::new(0i64)).cast();
        let item = ItemArg {
            data,
            cost: 8,
            edges: edge.as_ptr(),
            edge_count: 1,
        };
        let mut text = std::ptr::null();
        let status = unsafe { shiki_host_v2_channel_send(0, handle, &item, 0, &mut text) };
        if status == 0 {
            LIVE.fetch_add(1, SeqCst);
        } else {
            drop(unsafe { Box::from_raw(data.cast::<i64>()) });
        }
        (status, message(text))
    };
    assert_eq!(hold(a, a, 8), (8, "cyclic resource ownership".into()));
    assert_eq!(
        hold(a, b, 600),
        (8, "resource ownership is too deep".into())
    );
    assert_eq!(hold(a, b, 8), (0, String::new()));
    assert_eq!(hold(b, a, 8), (8, "cyclic resource ownership".into()));
    s.close(&[a, b]);
}

/// Operations that wait on the I/O runtime (ADR 0349).
#[cfg(feature = "net")]
mod waits {
    use super::*;
    use shiki_host_providers::op::{Arg, Op, Text};
    use std::{
        io::Write,
        net::{TcpListener, TcpStream},
        ptr::{null, null_mut},
        sync::OnceLock,
    };

    #[allow(improper_ctypes)]
    unsafe extern "C" {
        fn shiki_host_v2_net_policy(json: Text, base: Text, error: *mut Text) -> u32;
        fn shiki_host_v2_op_wait(op: *mut Op, task: u64, suspend: u32) -> u32;
        fn shiki_host_v2_op_drop(op: *mut Op);
        fn shiki_host_v2_tcp_exchange(
            task: u64,
            cancel: *const AtomicU32,
            args: *const Arg,
            count: u64,
            out: *mut *mut Op,
        ) -> u32;
    }
    const CLOSED: u32 = 4;
    const BUSY: u32 = 5;

    fn raw(s: &str) -> Text {
        Text {
            data: s.as_ptr(),
            len: s.len() as u64,
        }
    }

    /// The peer of every operation. It answers only when a test does.
    fn peer() -> &'static TcpListener {
        static PEER: OnceLock<TcpListener> = OnceLock::new();
        PEER.get_or_init(|| {
            let peer = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = peer.local_addr().unwrap();
            let json = format!(r#"{{"network":["{address}"],"timeout_ms":60000}}"#);
            let mut error = raw("");
            let status = unsafe { shiki_host_v2_net_policy(raw(&json), raw("."), &mut error) };
            assert_eq!(status, 0);
            peer
        })
    }

    fn exchange(task: u64, cancel: *const AtomicU32) -> *mut Op {
        let address = peer().local_addr().unwrap().to_string();
        let args = [address.as_str(), "x"].map(|s| Arg {
            handle: 0,
            number: 0,
            text: raw(s),
            items: null(),
            cells: null(),
            count: 0,
        });
        let mut op = null_mut();
        let status = unsafe { shiki_host_v2_tcp_exchange(task, cancel, args.as_ptr(), 2, &mut op) };
        assert_eq!(status, 0);
        op
    }

    fn accept() -> TcpStream {
        peer().accept().unwrap().0
    }

    /// The scheduler interrupts a waiting thread under its own lock. The
    /// first wait of the task left an event behind, whose waker takes it.
    #[test]
    fn cancelling_a_synchronous_wait_does_not_deadlock() {
        for workers in [1, 4] {
            let s = session(workers);
            for suspended in [false, true] {
                let task = child(move |task, mode, cancel, _| {
                    assert!(mode >= 0, "the wait itself is interrupted");
                    let op = exchange(task, cancel);
                    unsafe {
                        if suspended {
                            // A loopback connect can complete between poll and
                            // inspection, waking and clearing the waiter before
                            // the op parks on read. Re-poll until parked with a
                            // live waiter so the synchronous wait below still
                            // tears down an active event and waiter.
                            for _ in 0..8 {
                                assert_eq!(shiki_host_v2_op_wait(op, task, 1), BUSY);
                                if counters().waiters == 1 {
                                    break;
                                }
                                std::thread::yield_now();
                            }
                            assert_eq!(counters().waiters, 1);
                            assert_eq!(counters().handles, 1);
                        }
                        assert_eq!(shiki_host_v2_op_wait(op, task, 0), CLOSED);
                        shiki_host_v2_op_drop(op);
                    }
                    let c = counters();
                    assert_eq!((c.waiters, c.handles), (0, 0));
                    STOPPED
                });
                let result = group(&s, TIMEOUT, 1, 200 * MS, 0, &[task]);
                assert_eq!(result, (4, 0, "timeout".into()));
                drop(accept());
            }
            s.close(&[]);
        }
    }

    /// The root task cannot suspend, so its thread waits, without an event.
    #[test]
    fn a_task_that_cannot_suspend_waits_without_an_event() {
        let s = session(1);
        let op = exchange(s.root, null());
        let peer = std::thread::spawn(|| {
            let mut other = accept();
            std::thread::sleep(Duration::from_millis(50));
            let c = counters();
            other.write_all(b"y").unwrap();
            (c.waiters, c.handles)
        });
        unsafe {
            assert_eq!(shiki_host_v2_op_wait(op, s.root, 1), 0);
            shiki_host_v2_op_drop(op);
        }
        assert_eq!(peer.join().unwrap(), (0, 0));
        s.close(&[]);
    }
}
