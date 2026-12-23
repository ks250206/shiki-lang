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
    for size in [-1, 1025, i64::MIN, i64::MAX] {
        let mut error = std::ptr::null();
        let status = unsafe { shiki_host_v2_channel_new(size, std::ptr::null_mut(), &mut error) };
        assert_eq!(
            (status, message(error).as_str()),
            (8, "expected a capacity of 0..1024")
        );
    }
    // Only a channel has a rendezvous.
    for size in [0, 1025] {
        let (first, out) = (std::ptr::null(), std::ptr::null_mut());
        let mut error = std::ptr::null();
        let status = unsafe { shiki_host_v2_gate_new(size, first, out, &mut error) };
        assert_eq!(
            (status, message(error).as_str()),
            (8, "expected a capacity of 1..1024")
        );
        let status = unsafe { shiki_host_v2_topic_new(size, 0, first, out, &mut error) };
        let text = if size == 0 {
            "broadcast capacity must be positive"
        } else {
            "expected a capacity of 1..1024"
        };
        assert_eq!((status, message(error).as_str()), (8, text));
    }
    let ch = channel(0);
    let ask = |task| {
        let mut error = std::ptr::null();
        unsafe { shiki_host_v2_channel_send(task, ch, std::ptr::null(), 1, &mut error) }
    };
    assert_eq!((ask(s.root), ask(77)), (2, 2), "no offer was made");
    s.close(&[ch]);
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

// ---- channels of capacity 0 ----------------------------------------------

const DEADLOCK: &str = "deadlock: every task is waiting on a channel or lock";

/// A send that waits at capacity 0, as the compiled adapter performs it: the
/// provider keeps the offered message, and the task asks for the result.
struct Put {
    channel: u64,
    value: i64,
    cost: u64,
    offered: bool,
}
impl Put {
    fn new(channel: u64, value: i64) -> Self {
        Self {
            channel,
            value,
            cost: 8,
            offered: false,
        }
    }
    /// `Ok(false)`: suspend.
    fn attempt(&mut self, task: u64) -> Result<bool, String> {
        let mut text = std::ptr::null();
        let data = Box::into_raw(Box::new(self.value));
        let item = ItemArg {
            data: data.cast(),
            cost: self.cost,
            edges: std::ptr::null(),
            edge_count: 0,
        };
        let sent = if self.offered {
            std::ptr::null()
        } else {
            &raw const item
        };
        let status = unsafe { shiki_host_v2_channel_send(task, self.channel, sent, 1, &mut text) };
        assert_ne!(status, 5, "the provider keeps a waiting message");
        if !self.offered && (status == 0 || status == 9) {
            LIVE.fetch_add(1, SeqCst);
        } else {
            drop(unsafe { Box::from_raw(data) });
        }
        self.offered = status == 9;
        match status {
            0 => Ok(true),
            9 => Ok(false),
            8 => Err(message(text)),
            _ => panic!("status {status}"),
        }
    }
}

/// Sends once and expects `end`.
fn put(channel: u64, value: i64, end: Result<bool, &'static str>) -> Box<Child> {
    let mut put = Put::new(channel, value);
    child(move |task, mode, _, _| {
        if mode < 0 {
            return STOPPED;
        }
        match put.attempt(task) {
            Ok(false) => PENDING,
            result => {
                assert_eq!(result, end.map_err(String::from));
                VALUE
            }
        }
    })
}

/// Receives once from `channels`, scanned from `start`.
fn scan(
    task: u64,
    channels: &[u64],
    start: i64,
    wait: bool,
) -> Result<Option<(u64, Option<i64>)>, String> {
    let (mut index, mut text) = (0, std::ptr::null());
    let mut view = View {
        data: std::ptr::null_mut(),
        pin: std::ptr::null_mut(),
    };
    let (data, count) = (channels.as_ptr(), channels.len() as u64);
    let wait = wait.into();
    let status = unsafe {
        shiki_host_v2_channel_recv(
            task, data, count, start, wait, &mut index, &mut view, &mut text,
        )
    };
    match status {
        0 => Ok(Some((index, take(view)))),
        5 => Ok(None),
        8 => Err(message(text)),
        _ => panic!("status {status}"),
    }
}

type Received = Result<(u64, Option<i64>), &'static str>;
fn get(channels: &[u64], start: i64, end: Received) -> Box<Child> {
    let channels = channels.to_vec();
    child(move |task, mode, _, _| {
        if mode < 0 {
            return STOPPED;
        }
        match scan(task, &channels, start, true) {
            Ok(None) => PENDING,
            result => {
                let end = end.map(Some).map_err(String::from);
                assert_eq!(result, end);
                VALUE
            }
        }
    })
}

/// Runs `action` after `ms`.
fn later(ms: u64, mut action: impl FnMut(u64) + Send + 'static) -> Box<Child> {
    let mut wait = sleeper(ms, VALUE);
    let mut step = std::mem::replace(wait.step.get_mut().unwrap(), Box::new(|_, _, _, _| VALUE));
    child(move |task, mode, cancel, wake| {
        let end = step(task, mode, cancel, wake);
        if end == VALUE {
            action(task);
        }
        end
    })
}

fn len(channel: u64) -> u64 {
    let mut n = 77;
    let status = unsafe { shiki_host_v2_channel_state(channel, &mut n, std::ptr::null_mut()) };
    assert_eq!(status, 0);
    n
}

#[test]
fn a_rendezvous_hands_over_on_any_worker_count() {
    for workers in [1, 2, 8] {
        let s = session(workers);
        let ch = channel(0);
        let sum = std::sync::Arc::new(AtomicI64::new(0));
        let producer = |first: i64| {
            let mut next = Put::new(ch, first);
            child(move |task, mode, _, _| {
                assert_ne!(mode, -1);
                while next.value < 2000 {
                    if !next.attempt(task).unwrap() {
                        return PENDING;
                    }
                    next.value += 2;
                }
                VALUE
            })
        };
        let consumer = || {
            let sum = sum.clone();
            let mut left = 1000;
            child(move |task, _, _, _| {
                while left > 0 {
                    match recv(task, ch).unwrap() {
                        None => return PENDING,
                        Some(v) => sum.fetch_add(v.unwrap(), SeqCst),
                    };
                    left -= 1;
                }
                VALUE
            })
        };
        let tasks = [producer(0), consumer(), producer(1), consumer()];
        assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
        assert_eq!(sum.load(SeqCst), 1999 * 1000);
        assert_eq!(len(ch), 0);
        s.close(&[ch]);
    }
}

#[test]
fn nonblocking_operations_need_a_waiting_partner() {
    let s = session(1);
    let ch = channel(0);
    assert_eq!(send(s.root, ch, 1, false), Ok(false));
    assert_eq!(scan(s.root, &[ch], 0, false), Ok(None));
    // One worker polls the children in argument order.
    let sender = later(0, move |task| {
        assert_eq!(send(task, ch, 1, false), Ok(true));
        // The only receiver has its message.
        assert_eq!(send(task, ch, 2, false), Ok(false));
        assert_eq!(len(ch), 0);
    });
    let tasks = [get(&[ch], 0, Ok((0, Some(1)))), sender];
    assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
    let receiver = later(5, move |task| {
        assert_eq!((len(ch), counters().waiters), (0, 2));
        // The oldest sender is first.
        assert_eq!(scan(task, &[ch], 0, false), Ok(Some((0, Some(3)))));
        assert_eq!(scan(task, &[ch], 0, false), Ok(Some((0, Some(4)))));
        assert_eq!(scan(task, &[ch], 0, false), Ok(None));
    });
    let tasks = [put(ch, 3, Ok(true)), put(ch, 4, Ok(true)), receiver];
    assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
    s.close(&[ch]);
}

#[test]
fn a_select_over_rendezvous_channels_takes_one_message() {
    let s = session(1);
    let (a, b, c) = (channel(0), channel(0), channel(0));
    let all = [a, b, c];
    // Waiting senders are ready in scan order.
    for (start, first, second) in [(0, 1, 2), (2, 2, 1), (-1, 2, 1), (4, 1, 2)] {
        let chooser = later(5, move |task| {
            for i in [first, second] {
                let value = Some(i as i64);
                assert_eq!(scan(task, &all, start, true), Ok(Some((i, value))));
            }
        });
        let tasks = [put(c, 2, Ok(true)), put(b, 1, Ok(true)), chooser];
        assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
    }
    // A parked select is resumed by one sender and leaves every channel.
    let sender = later(5, move |task| {
        assert_eq!(counters().waiters, 3);
        assert_eq!(send(task, b, 7, false), Ok(true));
        assert_eq!(counters().waiters, 0);
        assert_eq!(send(task, a, 8, false), Ok(false));
    });
    let tasks = [get(&all, 0, Ok((1, Some(7)))), sender];
    assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
    // The message it was given wins over a sender that came later.
    let sender = later(5, move |task| {
        assert_eq!(send(task, c, 9, false), Ok(true));
    });
    let rest = later(10, move |task| {
        assert_eq!(scan(task, &[a], 0, false), Ok(Some((0, Some(5)))));
    });
    let second = {
        let mut late = Put::new(a, 5);
        let mut slept = false;
        child(move |task, _, _, wake| {
            if !std::mem::replace(&mut slept, true) {
                *wake = shiki_host_v2_now() + 5 * MS;
                return PENDING;
            }
            [PENDING, VALUE][usize::from(late.attempt(task).unwrap())]
        })
    };
    let tasks = [get(&all, 0, Ok((2, Some(9)))), sender, second, rest];
    assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
    s.close(&all);
}

#[test]
fn a_cancelled_receiver_passes_its_message_on() {
    let s = session(1);
    let (ch, other) = (channel(0), channel(0));
    let stuck = move || {
        child(move |task, mode, _, _| {
            if mode < 0 {
                return STOPPED;
            }
            assert_eq!(scan(task, &[other, ch], 0, true), Ok(None));
            PENDING
        })
    };
    // The sender ends its group before the receiver runs again.
    let sender = move |ms| {
        later(ms, move |task| {
            assert_eq!(send(task, ch, 6, false), Ok(true))
        })
    };
    let race = [stuck(), sender(1)];
    assert_eq!(group(&s, SELECT, 32, 0, 0, &race).1, 1);
    assert_eq!((len(ch), len(other), counters().waiters), (1, 0, 0));
    assert_eq!(send(s.root, ch, 7, false), Ok(false));
    // It stays available after a close.
    assert_eq!(shiki_host_v2_close(ch), 0);
    assert_eq!(scan(s.root, &[ch], 0, false), Ok(Some((0, Some(6)))));
    assert_eq!(scan(s.root, &[ch], 0, false), Ok(Some((0, None))));
    s.close(&[ch, other]);

    let s = session(1);
    let (ch, other) = (channel(0), channel(0));
    let race = nested(SELECT, 0, 0, move || {
        vec![
            child(move |task, mode, _, _| {
                if mode < 0 {
                    return STOPPED;
                }
                assert_eq!(scan(task, &[other, ch], 0, true), Ok(None));
                PENDING
            }),
            later(20, move |task| {
                assert_eq!(send(task, ch, 6, false), Ok(true))
            }),
        ]
    });
    // A receiver that began to wait later gets the message.
    let mut slept = false;
    let next = child(move |task, _, _, wake| {
        if !std::mem::replace(&mut slept, true) {
            *wake = shiki_host_v2_now() + 5 * MS;
            return PENDING;
        }
        match scan(task, &[ch], 0, true).unwrap() {
            None => PENDING,
            Some(answer) => {
                assert_eq!(answer, (0, Some(6)));
                VALUE
            }
        }
    });
    assert_eq!(group(&s, ALL, 32, 0, 0, &[race, next]).0, 0);
    assert_eq!((len(ch), len(other)), (0, 0));
    s.close(&[ch, other]);
}

#[test]
fn a_cancelled_sender_withdraws_its_message() {
    for workers in [1, 4] {
        let s = session(workers);
        let ch = channel(0);
        for _ in 0..20 {
            let result = group(&s, TIMEOUT, 1, MS, 0, &[put(ch, 1, Ok(true))]);
            assert_eq!(result, (4, 0, "timeout".into()));
            let c = counters();
            assert_eq!((c.waiters, c.items, len(ch)), (0, 0, 0));
            assert_eq!(scan(s.root, &[ch], 0, false), Ok(None));
        }
        s.close(&[ch]);
    }
}

#[test]
fn close_ends_both_sides_of_a_rendezvous() {
    for workers in [1, 4] {
        let s = session(workers);
        let (ch, other) = (channel(0), channel(0));
        let close = move |channel| {
            later(10, move |_| {
                assert_eq!(shiki_host_v2_close(channel), 0);
                assert_eq!(shiki_host_v2_close(channel), 0);
            })
        };
        let refused = || put(ch, 1, Err("channel closed"));
        let tasks = [refused(), refused(), close(ch)];
        assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
        assert_eq!(send(s.root, ch, 1, false), Err("channel closed".into()));
        let ended = || get(&[other], 0, Ok((0, None)));
        let tasks = [ended(), ended(), close(other)];
        assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
        assert_eq!(counters().items, 0);
        s.close(&[ch, other]);
    }
}

#[test]
fn a_rendezvous_without_a_partner_is_a_deadlock() {
    for workers in [1, 3] {
        let s = session(workers);
        let (a, b) = (channel(0), channel(0));
        let tasks: Vec<_> = (0..3).map(|i| put(a, i, Err(DEADLOCK))).collect();
        assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
        let tasks: Vec<_> = (0..3).map(|_| get(&[a, b], 0, Err(DEADLOCK))).collect();
        assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
        assert_eq!((len(a), counters().items), (0, 0));
        s.close(&[a, b]);
    }
}

#[test]
fn a_transfer_to_a_task_in_a_deadlock_is_not_lost() {
    // Both wait in vain. The first to hear of it takes the offer of the
    // second, which then has sent its message.
    let s = session(1);
    let (a, b) = (channel(0), channel(0));
    let receiver = child(move |task, _, _, _| match scan(task, &[a], 0, true) {
        Ok(None) => PENDING,
        result => {
            assert_eq!(result, Err(DEADLOCK.into()));
            assert_eq!(scan(task, &[b], 0, false), Ok(Some((0, Some(4)))));
            VALUE
        }
    });
    let tasks = [receiver, put(b, 4, Ok(true))];
    assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
    s.close(&[a, b]);
}

#[test]
fn a_rendezvous_keeps_the_message_limits() {
    let s = session(1);
    let ch = channel(0);
    let large = |value, end| {
        let mut put = Put::new(ch, value);
        put.cost = 40_000;
        let mut slept = false;
        child(move |task, _, _, wake| {
            if !std::mem::replace(&mut slept, true) {
                *wake = shiki_host_v2_now() + 5 * MS;
                return PENDING;
            }
            let result = put.attempt(task);
            if result == Ok(false) {
                return PENDING;
            }
            assert_eq!(result, end);
            VALUE
        })
    };
    // The second message does not fit beside the first, which is still on
    // its way. It passes to the other receiver all the same.
    let sum = std::sync::Arc::new(AtomicI64::new(0));
    let receiver = || {
        let sum = sum.clone();
        child(move |task, _, _, _| match recv(task, ch).unwrap() {
            None => PENDING,
            Some(v) => {
                sum.fetch_add(v.unwrap(), SeqCst);
                VALUE
            }
        })
    };
    let tasks = [
        receiver(),
        receiver(),
        large(1, Ok(true)),
        large(2, Ok(true)),
    ];
    assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
    assert_eq!(sum.load(SeqCst), 3);
    let mut huge = Put::new(ch, 1);
    huge.cost = 65_537;
    let huge = child(move |task, _, _, _| {
        assert_eq!(huge.attempt(task), Err("message exceeds 64 KiB".into()));
        VALUE
    });
    let cycle = child(move |task, _, _, _| {
        let edge = [Edge {
            handle: ch,
            depth: 8,
        }];
        let mut value = 0i64;
        let item = ItemArg {
            data: std::ptr::from_mut(&mut value).cast(),
            cost: 8,
            edges: edge.as_ptr(),
            edge_count: 1,
        };
        let mut text = std::ptr::null();
        let status = unsafe { shiki_host_v2_channel_send(task, ch, &item, 1, &mut text) };
        assert_eq!(
            (status, message(text).as_str()),
            (8, "cyclic resource ownership")
        );
        assert_eq!(counters().waiters, 0);
        VALUE
    });
    assert_eq!(group(&s, ALL, 32, 0, 0, &[huge, cycle]).0, 0);
    s.close(&[ch]);
}

#[test]
fn stress_cancellation_against_rendezvous_channels() {
    // Senders, selects and timeouts cross. A message whose sender was told of
    // the transfer is received, or stays for the next receiver.
    let s = session(4);
    let (a, b) = (channel(0), channel(0));
    static SENT: AtomicI64 = AtomicI64::new(0);
    static TAKEN: AtomicI64 = AtomicI64::new(0);
    for round in 0..150u64 {
        let sender = move |ch: u64| {
            nested(TIMEOUT, (round % 5) * MS / 2, 0, move || {
                let mut put = Put::new(ch, 1);
                let mut left = 40;
                vec![child(move |task, mode, _, _| {
                    if mode < 0 {
                        return STOPPED;
                    }
                    while left > 0 {
                        if !put.attempt(task).unwrap() {
                            return PENDING;
                        }
                        SENT.fetch_add(1, SeqCst);
                        left -= 1;
                    }
                    VALUE
                })]
            })
        };
        let receiver = move |first: u64, second: u64| {
            nested(TIMEOUT, (round % 7) * MS / 2, 0, move || {
                let mut left = 40;
                vec![child(move |task, mode, _, _| {
                    if mode < 0 {
                        return STOPPED;
                    }
                    while left > 0 {
                        match scan(task, &[first, second], left, true) {
                            Ok(None) => return PENDING,
                            Ok(Some((_, Some(v)))) => TAKEN.fetch_add(v, SeqCst),
                            other => panic!("{other:?}"),
                        };
                        left -= 1;
                    }
                    VALUE
                })]
            })
        };
        let tasks = [sender(a), receiver(a, b), sender(b), receiver(b, a)];
        assert_eq!(group(&s, ALL, 32, 0, 0, &tasks).0, 0);
        let c = counters();
        assert_eq!((c.tasks, c.waiters, c.timers), (0, 0, 0));
        while let Some((_, value)) = scan(s.root, &[a, b], 0, false).unwrap() {
            TAKEN.fetch_add(value.unwrap(), SeqCst);
        }
        assert_eq!(counters().items, 0);
        // A sender that was cancelled may not have heard of its transfer.
        assert!(TAKEN.load(SeqCst) >= SENT.load(SeqCst));
    }
    assert!(SENT.load(SeqCst) > 0);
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
                            // Leave an event handle behind on the op. A
                            // loopback connect wakeup may already have cleared
                            // the waiter before we inspect it, but the event
                            // handle stays live until the synchronous wait
                            // forgets it below.
                            assert_eq!(shiki_host_v2_op_wait(op, task, 1), BUSY);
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
