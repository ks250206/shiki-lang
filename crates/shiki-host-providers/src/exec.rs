//! The task scheduler and the state behind every handle (ADR 0352).
//!
//! One mutex protects tasks, groups, timers and synchronization state, so
//! "the first of completion, timeout and cancellation" is the order in which
//! they take this lock. Program code, message destructors and output never
//! run while it is held.
use crate::graph::{Graph, LIMIT};
use crate::slab::Slab;
use std::{
    any::Any,
    collections::{BTreeMap, VecDeque},
    ffi::{CStr, c_void},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicU32, AtomicUsize, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

pub const DEADLOCK: &CStr = c"deadlock: every task is waiting on a channel or lock";
pub const REENTRANT_ACQUIRE: &CStr = c"semaphore: re-entrant acquire";
pub const TIMEOUT: &CStr = c"timeout";
pub const STOPPED: &CStr = c"timeout or cancellation";
/// `Http.while_open` is the only scope that ends with a resource.
const ENDED: &CStr = c"HTTP server closed";
const STACK: usize = 16 << 20;
/// Workers, timers and threads blocked in a synchronous await together.
const THREADS: usize = 512;
/// How long every worker may compute while other tasks are ready before one
/// more thread starts: a loop that never awaits must not starve the rest.
///
/// Also how long a branch of a `Task.select` may compute before the branch
/// after it starts (ADR 0462).
const PATIENCE: u64 = 100_000_000;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Callbacks {
    pub poll: unsafe extern "C" fn(*mut c_void, u64, i64, u32, *mut u64) -> u32,
    pub write: unsafe extern "C" fn(*const u8, u64) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void),
}

/// A message or stored state owned by the provider.
pub struct Payload {
    pub data: *mut c_void,
    release: unsafe extern "C" fn(*mut c_void),
}
// SAFETY: the program hands over sole ownership and its destructor is
// callable on any thread. The provider never reads through the pointer.
unsafe impl Send for Payload {}
unsafe impl Sync for Payload {}
static ITEMS: AtomicUsize = AtomicUsize::new(0);

impl Payload {
    fn new(data: *mut c_void, release: unsafe extern "C" fn(*mut c_void)) -> Self {
        ITEMS.fetch_add(1, Ordering::Relaxed);
        Self { data, release }
    }
}
impl Drop for Payload {
    fn drop(&mut self) {
        ITEMS.fetch_sub(1, Ordering::Relaxed);
        // SAFETY: this is the last reference, and the constructor's contract.
        unsafe { (self.release)(self.data) }
    }
}

// Recycle only the allocation of a uniquely held view. Topic subscribers
// and watch readers can keep pins long after the holder changes. Dropping
// the payload itself must precede locking the cache: release can re-enter.
type Pin = Arc<Option<Payload>>;
static PINS: Mutex<Vec<Pin>> = Mutex::new(Vec::new());

fn pin(payload: Payload) -> Pin {
    if let Some(mut slot) = PINS.try_lock().ok().and_then(|mut pool| pool.pop()) {
        *Arc::get_mut(&mut slot).unwrap() = Some(payload);
        slot
    } else {
        Arc::new(Some(payload))
    }
}

pub(super) fn unpin(mut slot: Pin) {
    if let Some(value) = Arc::get_mut(&mut slot) {
        drop(value.take());
        if let Ok(mut pool) = PINS.try_lock()
            && pool.len() < 1024
        {
            pool.push(slot);
        }
    }
}

pub struct Item {
    pub payload: Pin,
    cost: u64,
    edges: Vec<(u64, u64)>,
}

/// What the caller still owns unless the provider accepts it.
pub struct Offer {
    pub data: *mut c_void,
    pub cost: u64,
    pub edges: Vec<(u64, u64)>,
}

pub enum Body {
    /// A channel of capacity 0 keeps in `items` only messages whose receiver
    /// was cancelled after the transfer.
    Channel {
        capacity: usize,
        items: VecDeque<Item>,
        /// Bytes of `items` and `handoffs`.
        bytes: u64,
        closed: bool,
        /// Capacity 0: messages of waiting senders, oldest first.
        offers: VecDeque<(u64, Item)>,
        /// Capacity 0: messages on their way to a resumed receiver.
        handoffs: Vec<(u64, Item)>,
    },
    Topic {
        watch: bool,
        capacity: usize,
        items: VecDeque<Item>,
        bytes: u64,
        tail: i64,
        closed: bool,
        subscribers: i64,
    },
    Receiver {
        topic: u64,
        cursor: i64,
    },
    Gate {
        /// Free permits.
        permits: usize,
        capacity: usize,
        waiting: VecDeque<u64>,
        state: Option<Item>,
        /// How many permits each task (group id) currently holds.
        holders: BTreeMap<u64, usize>,
    },
    Atomic(i64),
    /// Something outside the program ends the wait: an I/O completion, or
    /// the end of a server (`signalled`). `scopes` are the groups it stops.
    Event {
        signalled: bool,
        scopes: Vec<u64>,
        io: bool,
    },
    /// Work outside the executor, which notifies the handle when it is done.
    External(Box<dyn External>),
}

/// The executor cancels and drops it under its lock, so neither may wait.
pub trait External: Any + Send {
    fn cancel(&self);
}

#[cfg(test)]
impl Resource {
    pub fn waiters(&self) -> usize {
        self.waiters.len()
    }
}

pub struct Resource {
    refs: u32,
    waiters: Vec<u64>,
    pub body: Body,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    /// Spawned, not started.
    Held,
    Ready,
    Running,
    /// Suspended until a timer, a resource or its group.
    Parked,
    /// Its thread waits for its group inside a synchronous call.
    Blocked,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    All,
    Select,
    Timeout,
    Guard,
    /// One child, stopped with `ENDED` when the event `gate` is signalled.
    Until,
}

/// What a task waits for at a channel of capacity 0.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Meeting {
    None,
    /// Its message is among the offers of this channel.
    Offered(u64),
    /// A receiver took the offer.
    Taken,
    /// The channel closed first.
    Refused,
    /// A message waits for it among the handoffs of this channel.
    Given(u64),
    /// It was cancelled while it ran, which withdrew its offer. It may still
    /// ask for the result.
    Withdrawn,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Collecting,
    Running,
    Settled,
}

struct Group {
    phase: Phase,
    kind: Kind,
    children: Vec<u64>,
    done: Vec<bool>,
    failed: Vec<bool>,
    width: usize,
    /// First child that has not started.
    next: usize,
    live: usize,
    /// First unfinished child: its output streams, later output waits.
    head: usize,
    winner: usize,
    /// No further child starts and the running ones were told to stop.
    stopped: bool,
    nanos: u64,
    deadline: u64,
    gate: u64,
    permit: bool,
    error: Option<&'static CStr>,
}

impl Group {
    /// Whether the next branch of this `Task.select` waits for child `index`.
    fn holds_turn(&self, index: usize) -> bool {
        self.kind == Kind::Select
            && self.phase == Phase::Running
            && !self.stopped
            && self.next == index + 1
            && self.next < self.children.len()
    }
}

struct Task {
    data: *mut c_void,
    flag: *const AtomicU32,
    parent: u64,
    index: usize,
    serial: bool,
    status: Status,
    started: bool,
    cancelled: bool,
    /// A resource changed while the task was still running.
    woken: bool,
    /// Resumed by the deadlock detector.
    dead: bool,
    waits: Vec<u64>,
    /// The external work that this task waits for. A cancellation reaches it
    /// at once: the task may still have a long cleanup before it drops it.
    /// The handle stays here after the wait, which does no harm.
    external: u64,
    meeting: Meeting,
    timer: Option<(u64, u64)>,
    group: Option<Group>,
    out: Vec<u8>,
    wake: Option<Arc<Condvar>>,
    /// Wakes the thread of a running task that waits for I/O, so that it
    /// sees a cancellation at once.
    interrupt: Option<std::task::Waker>,
    /// When the task was cancelled, for work that outlives the task's wait.
    stopped: Option<Arc<OnceLock<Instant>>>,
}

#[derive(Default)]
pub struct State {
    callbacks: Option<Callbacks>,
    tasks: Slab<Task>,
    pub resources: Slab<Resource>,
    pub graph: Graph,
    queue: VecDeque<u64>,
    timers: BTreeMap<(u64, u64), u64>,
    sequence: u64,
    cap: usize,
    /// Workers above `cap`, returned as soon as any poll ends.
    lent: usize,
    /// While ready tasks find no worker: when to look again, and `polls`
    /// when this began.
    relief: Option<(u64, u64)>,
    polls: u64,
    running: usize,
    /// Live I/O events, and threads that wait for I/O inside a synchronous
    /// call. Their completion can make a parked task ready, so no wait is a
    /// deadlock while there is one.
    external: usize,
    peak: usize,
    idle: usize,
    threads: usize,
    started: usize,
    closing: bool,
    workers: Vec<JoinHandle<()>>,
    stdout: Vec<u8>,
    broken: bool,
    garbage: Vec<Item>,
}
// SAFETY: raw task pointers belong to the program, which keeps them valid
// until it reads the outcome of their group. They are only passed back.
unsafe impl Send for State {}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static OUTPUT: Mutex<()> = Mutex::new(());
static IDLE: Condvar = Condvar::new();

fn lock() -> MutexGuard<'static, State> {
    STATE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Monotonic nanoseconds since the first use.
pub fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Run one state change, then everything that must happen outside the lock.
pub fn with<R>(change: impl FnOnce(&mut State) -> R) -> R {
    let mut state = lock();
    let result = change(&mut state);
    state.settle();
    after(state);
    result
}

/// Perform an operation of `task` that parks it when it must wait. A task
/// resumed by the deadlock detector either gets that error now or, when the
/// operation can proceed after all, starts its next wait afresh.
pub fn attempt<R>(task: u64, wait: u32, change: impl FnOnce(&mut State) -> R) -> R {
    with(|state| {
        let result = change(state);
        if wait != 0
            && let Some(task) = state.tasks.get_mut(task)
        {
            task.dead = false;
        }
        result
    })
}

fn after(mut state: MutexGuard<'_, State>) {
    let garbage = std::mem::take(&mut state.garbage);
    let output = !state.stdout.is_empty();
    drop(state);
    drop(garbage);
    if output {
        drain();
    }
}

/// Write queued output. The output lock is taken first, so text leaves in
/// the order in which it was queued, and a caller returns only after its own
/// text was written.
pub fn drain() -> bool {
    let _output = OUTPUT.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        let mut state = lock();
        let text = std::mem::take(&mut state.stdout);
        let Some(callbacks) = state.callbacks.filter(|_| !text.is_empty()) else {
            return !state.broken;
        };
        drop(state);
        // SAFETY: the callback contract of executor_open.
        if unsafe { (callbacks.write)(text.as_ptr(), text.len() as u64) } != 0 {
            lock().broken = true;
        }
    }
}

impl State {
    fn task(&mut self, id: u64) -> &mut Task {
        self.tasks.get_mut(id).expect("live task")
    }
    fn group(&mut self, id: u64) -> &mut Group {
        self.task(id).group.as_mut().expect("task group")
    }

    /// Whether messages can be accepted: their destructor is known.
    pub fn is_open(&self) -> bool {
        self.callbacks.is_some()
    }

    // ---- output ------------------------------------------------------------

    /// Text of `id` in argument order: a task that leads every group above it
    /// reaches standard output, any other text waits in the task.
    pub fn write(&mut self, mut id: u64, text: &[u8]) -> bool {
        while let Some(task) = self.tasks.get(id) {
            if task.parent == 0 {
                break;
            }
            let (parent, index) = (task.parent, task.index);
            if self.group(parent).head != index {
                self.task(id).out.extend_from_slice(text);
                return !self.broken;
            }
            id = parent;
        }
        self.stdout.extend_from_slice(text);
        !self.broken
    }

    fn advance(&mut self, parent: u64) {
        loop {
            let group = self.group(parent);
            if group.head >= group.children.len() || !group.done[group.head] {
                return;
            }
            group.head += 1;
            if let Some(&child) = group.children.get(group.head) {
                let text = std::mem::take(&mut self.task(child).out);
                if !text.is_empty() {
                    self.write(parent, &text);
                }
            }
        }
    }

    // ---- waiting and waking ------------------------------------------------

    fn arm(&mut self, id: u64, at: u64) {
        self.sequence += 1;
        let key = (at, self.sequence);
        self.timers.insert(key, id);
        self.task(id).timer = Some(key);
        // Only an idle thread that sleeps too long needs to hear about it.
        IDLE.notify_one();
    }

    fn disarm(&mut self, id: u64) {
        if let Some(key) = self.task(id).timer.take() {
            self.timers.remove(&key);
        }
    }

    fn unregister(&mut self, id: u64) {
        for handle in std::mem::take(&mut self.task(id).waits) {
            if let Some(resource) = self.resources.get_mut(handle) {
                resource.waiters.retain(|&w| w != id);
            }
        }
    }

    fn ready(&mut self, id: u64) {
        self.unregister(id);
        self.disarm(id);
        self.task(id).status = Status::Ready;
        self.queue.push_back(id);
    }

    /// Suspend `id` until one of `handles` changes.
    pub fn park(&mut self, id: u64, handles: &[u64]) -> Result<(), &'static CStr> {
        let Some(task) = self.tasks.get_mut(id).filter(|t| t.parent != 0) else {
            return Err(DEADLOCK);
        };
        if std::mem::take(&mut task.dead) {
            return Err(DEADLOCK);
        }
        for &handle in handles {
            if !task.waits.contains(&handle) {
                task.waits.push(handle);
            }
        }
        for &handle in handles {
            if let Some(resource) = self.resources.get_mut(handle)
                && !resource.waiters.contains(&id)
            {
                resource.waiters.push(id);
            }
        }
        Ok(())
    }

    /// As [`State::park`], for the end of external work.
    pub fn park_external(&mut self, id: u64, handle: u64) -> Result<(), &'static CStr> {
        self.park(id, &[handle])?;
        let task = self.task(id);
        task.external = handle;
        if task.cancelled {
            self.cancel_external(handle);
        }
        Ok(())
    }

    fn cancel_external(&mut self, handle: u64) {
        if let Some(Body::External(work)) = self.body(handle) {
            work.cancel();
        }
    }

    /// Every waiter tries again: a waiter never owns a delivery it might
    /// lose to a cancellation.
    pub fn notify(&mut self, handle: u64) {
        let Some(resource) = self.resources.get_mut(handle) else {
            return;
        };
        for id in std::mem::take(&mut resource.waiters) {
            self.resume(id);
        }
    }

    /// Let a registered waiter try again.
    fn resume(&mut self, id: u64) {
        match self.task(id).status {
            Status::Parked => self.ready(id),
            Status::Running => {
                self.unregister(id);
                self.task(id).woken = true;
            }
            _ => {}
        }
    }

    // ---- channels of capacity 0 --------------------------------------------

    /// The oldest task that waits to receive from `handle`. A cancelled task
    /// is not going to.
    fn receiver(&mut self, handle: u64) -> Option<u64> {
        let waiters = self.resources.get(handle)?.waiters.iter();
        waiters.copied().find(|&id| {
            self.tasks
                .get(id)
                .is_some_and(|t| t.meeting == Meeting::None && !t.cancelled)
        })
    }

    /// Leave a message, still linked to the channel, for `receiver`. It is
    /// resumed and no longer waits at any channel, so it gets no second one.
    fn give(&mut self, handle: u64, receiver: u64, item: Item) {
        if let Some(Body::Channel { handoffs, .. }) = self.body(handle) {
            handoffs.push((receiver, item));
        }
        self.task(receiver).meeting = Meeting::Given(handle);
        self.resume(receiver);
    }

    /// Send at capacity 0. `Ok(true)`: a waiting receiver gets the message.
    /// `Ok(false)`: with `wait` the message is an offer now, else nothing
    /// happened. A cancelled task makes no offer: its cleanup cannot wait.
    pub fn meet(
        &mut self,
        id: u64,
        handle: u64,
        offer: &Offer,
        wait: bool,
    ) -> Result<bool, &'static CStr> {
        if wait && self.cancelled(id) {
            return Err(STOPPED);
        }
        let receiver = self.receiver(handle);
        let Some(Body::Channel { bytes, offers, .. }) = self.body(handle) else {
            return Ok(false);
        };
        // An older offer that did not fit goes to a receiver first.
        if let Some(receiver) = receiver
            && offers.is_empty()
            && *bytes + offer.cost <= LIMIT
        {
            let item = self.accept(handle, offer)?;
            if let Some(Body::Channel { bytes, .. }) = self.body(handle) {
                *bytes += item.cost;
            }
            self.give(handle, receiver, item);
            return Ok(true);
        }
        if !wait {
            return Ok(false);
        }
        if self.tasks.get(id).is_some_and(|t| t.cancelled) {
            return Err(STOPPED);
        }
        // Receivers wait although the messages on their way to others use up
        // the bytes: an offer is not charged, so one of them takes this one.
        if receiver.is_some() {
            self.notify(handle);
        }
        self.park(id, &[handle])?;
        self.withdraw(id);
        match self.accept(handle, offer) {
            Ok(item) => {
                if let Some(Body::Channel { offers, .. }) = self.body(handle) {
                    offers.push_back((id, item));
                }
                self.task(id).meeting = Meeting::Offered(handle);
                Ok(false)
            }
            Err(text) => {
                self.unregister(id);
                Err(text)
            }
        }
    }

    /// The state of the offer that `id` made: whether it was taken. The
    /// provider keeps the message in every case.
    pub fn offered(&mut self, id: u64, handle: u64) -> Option<Result<bool, &'static CStr>> {
        let task = self.tasks.get_mut(id)?;
        let result = match task.meeting {
            Meeting::Taken => Ok(true),
            Meeting::Refused => Err(c"channel closed"),
            Meeting::Withdrawn => Err(STOPPED),
            Meeting::Offered(at) if at == handle => match self.park(id, &[handle]) {
                Ok(()) => return Some(Ok(false)),
                Err(text) => {
                    self.withdraw(id);
                    Err(text)
                }
            },
            _ => return None,
        };
        self.task(id).meeting = Meeting::None;
        Some(result)
    }

    /// The message that a sender left for `id`, and its channel, which is one
    /// of `handles`.
    pub fn given(&mut self, id: u64, handles: &[u64]) -> Option<(u64, Item)> {
        let task = self.tasks.get_mut(id)?;
        let Meeting::Given(handle) = task.meeting else {
            return None;
        };
        if !handles.contains(&handle) {
            return None;
        }
        task.meeting = Meeting::None;
        let Some(Body::Channel {
            handoffs, bytes, ..
        }) = self.body(handle)
        else {
            return None;
        };
        let at = handoffs.iter().position(|(to, _)| *to == id)?;
        let item = handoffs.remove(at).1;
        *bytes -= item.cost;
        self.graph.detach(handle, &item.edges);
        // A receiver of a closed channel waits for the end of this transfer.
        self.notify_drained(handle);
        Some((handle, item))
    }

    fn notify_drained(&mut self, handle: u64) {
        if let Some(Body::Channel { closed: true, .. }) = self.body(handle) {
            self.notify(handle);
        }
    }

    /// Take the oldest offer and let its sender continue.
    fn take_offer(&mut self, handle: u64) -> Option<Item> {
        let Some(Body::Channel { offers, .. }) = self.body(handle) else {
            return None;
        };
        let (sender, item) = offers.pop_front()?;
        self.graph.detach(handle, &item.edges);
        self.task(sender).meeting = Meeting::Taken;
        self.resume(sender);
        Some(item)
    }

    /// End a wait of a task that does not try again: its offer leaves the
    /// channel, and a message on its way to it goes to the next receiver.
    fn withdraw(&mut self, id: u64) {
        match std::mem::replace(&mut self.task(id).meeting, Meeting::None) {
            Meeting::Offered(handle) => {
                if let Some(Body::Channel { offers, .. }) = self.body(handle)
                    && let Some(at) = offers.iter().position(|(from, _)| *from == id)
                    && let Some((_, item)) = offers.remove(at)
                {
                    self.discard(handle, item);
                }
            }
            Meeting::Given(handle) => {
                let next = self.receiver(handle);
                let Some(Body::Channel {
                    handoffs, items, ..
                }) = self.body(handle)
                else {
                    return;
                };
                let Some(at) = handoffs.iter().position(|(to, _)| *to == id) else {
                    return;
                };
                let item = handoffs.remove(at).1;
                match next {
                    Some(next) => self.give(handle, next, item),
                    None => {
                        items.push_back(item);
                        self.notify_drained(handle);
                    }
                }
            }
            Meeting::None | Meeting::Taken | Meeting::Refused | Meeting::Withdrawn => {}
        }
    }

    /// Later sends fail and offers are refused. Messages that were already
    /// transferred stay available.
    pub fn shut(&mut self, handle: u64) {
        if let Some(Body::Channel { closed, offers, .. }) = self.body(handle) {
            *closed = true;
            for (sender, item) in std::mem::take(offers) {
                self.discard(handle, item);
                self.task(sender).meeting = Meeting::Refused;
            }
        }
        self.notify(handle);
    }

    // ---- task groups -------------------------------------------------------

    pub fn spawn(&mut self, parent: u64, data: *mut c_void, flag: *const AtomicU32) -> bool {
        let Some(owner) = self.tasks.get_mut(parent) else {
            return false;
        };
        let group = owner.group.get_or_insert_with(|| Group {
            phase: Phase::Collecting,
            kind: Kind::All,
            children: vec![],
            done: vec![],
            failed: vec![],
            width: usize::MAX,
            next: 0,
            live: 0,
            head: 0,
            winner: 0,
            stopped: false,
            nanos: 0,
            deadline: u64::MAX,
            gate: 0,
            permit: false,
            error: None,
        });
        if group.phase != Phase::Collecting {
            return false;
        }
        let index = group.children.len();
        let child = self.tasks.insert(Task {
            data,
            flag,
            parent,
            index,
            serial: false,
            status: Status::Held,
            started: false,
            cancelled: false,
            woken: false,
            dead: false,
            waits: vec![],
            external: 0,
            meeting: Meeting::None,
            timer: None,
            group: None,
            out: vec![],
            wake: None,
            interrupt: None,
            stopped: None,
        });
        let group = self.group(parent);
        group.children.push(child);
        group.done.push(false);
        group.failed.push(false);
        true
    }

    pub fn configure(&mut self, id: u64, kind: Kind, width: usize, nanos: u64, gate: u64) -> bool {
        let Some(group) = self
            .tasks
            .get_mut(id)
            .and_then(|t| t.group.as_mut())
            .filter(|g| g.phase == Phase::Collecting)
        else {
            return false;
        };
        let single = matches!(kind, Kind::Timeout | Kind::Guard | Kind::Until);
        if width == 0 || single && group.children.len() != 1 {
            return false;
        }
        (group.kind, group.width, group.nanos, group.gate) = (kind, width, nanos, gate);
        true
    }

    fn start(&mut self, id: u64) {
        let now = now();
        let group = self.group(id);
        group.phase = Phase::Running;
        if group.children.is_empty() {
            return self.finish(id);
        }
        match group.kind {
            Kind::Timeout => {
                group.deadline = now.saturating_add(group.nanos);
                let at = group.deadline;
                if group.nanos == 0 {
                    group.error = Some(TIMEOUT);
                    return self.stop(id);
                }
                self.arm(id, at);
            }
            Kind::Guard => {
                let gate = group.gate;
                let free = match self.resources.get(gate).map(|r| &r.body) {
                    Some(Body::Gate { permits, .. }) => *permits,
                    _ => {
                        self.group(id).error = Some(c"invalid lock handle");
                        return self.stop(id);
                    }
                };
                if free > 0 {
                    if let Some(Body::Gate { permits, .. }) =
                        self.resources.get_mut(gate).map(|r| &mut r.body)
                    {
                        *permits -= 1;
                    }
                    self.gate_hold(gate, id);
                    self.group(id).permit = true;
                } else if self.gate_held_by(gate, id) {
                    self.group(id).error = Some(REENTRANT_ACQUIRE);
                    return self.stop(id);
                } else if let Some(Body::Gate { waiting, .. }) =
                    self.resources.get_mut(gate).map(|r| &mut r.body)
                {
                    waiting.push_back(id);
                    self.pass_turn(id);
                    return;
                }
            }
            Kind::Until => {
                let gate = group.gate;
                match self.body(gate) {
                    Some(Body::Event {
                        signalled: false,
                        scopes,
                        ..
                    }) => scopes.push(id),
                    _ => {
                        self.group(id).error = Some(ENDED);
                        return self.stop(id);
                    }
                }
            }
            _ => {}
        }
        self.launch(id);
    }

    /// `id` begins to wait for something other than its children, so its
    /// branch of every `Task.select` around it has had its turn (ADR 0462).
    fn pass_turn(&mut self, mut id: u64) {
        while let Some(task) = self.tasks.get(id)
            && task.parent != 0
        {
            let (parent, index) = (task.parent, task.index);
            let group = self.tasks.get(parent).and_then(|t| t.group.as_ref());
            if group.is_some_and(|g| g.holds_turn(index)) {
                self.disarm(parent);
                self.launch(parent);
            }
            id = parent;
        }
    }

    /// The select owns the timer. Its branch keeps the same deadline across
    /// polls, including while it runs nested groups with their own timers.
    fn limit_turn(&mut self, id: u64) {
        let task = self.task(id);
        let (parent, index) = (task.parent, task.index);
        if self.group(parent).holds_turn(index) {
            self.arm(parent, now().saturating_add(PATIENCE));
        }
    }

    /// End the scopes of an event. Later waits on it end at once.
    pub fn signal(&mut self, handle: u64) -> bool {
        let Some(Body::Event {
            signalled, scopes, ..
        }) = self.body(handle)
        else {
            return false;
        };
        *signalled = true;
        for id in std::mem::take(scopes) {
            let group = self.group(id);
            if group.phase == Phase::Running && group.error.is_none() {
                group.error = Some(ENDED);
            }
            self.stop(id);
        }
        true
    }

    /// How many children one more group of `id` may run at the same time:
    /// `base` (default 32, or the server's `http_max_handlers` when higher)
    /// shared with every group around it (ADR 0069, ADR 0392).
    pub fn width(&self, mut id: u64, base: usize) -> usize {
        let mut limit = base;
        while let Some(task) = self.tasks.get(id) {
            if task.parent == 0 {
                break;
            }
            id = task.parent;
            let group = self.tasks.get(id).and_then(|t| t.group.as_ref());
            limit /= group.map_or(1, |g| g.width.min(g.children.len()).max(1));
        }
        limit
    }

    /// Whether `id` was asked to stop and has not been told by a poll.
    pub fn cancelled(&self, id: u64) -> bool {
        self.tasks.get(id).is_some_and(|t| {
            // SAFETY: the flag outlives the task by the spawn contract. The
            // root task has none.
            !t.flag.is_null() && unsafe { (*t.flag).load(Ordering::Acquire) } != 0
        })
    }

    /// When `id` and the tasks that wait for it are cancelled, one for each. A
    /// task that has ended is never cancelled.
    pub fn stops(&mut self, mut id: u64) -> Vec<Arc<OnceLock<Instant>>> {
        let mut all = Vec::new();
        while let Some(task) = self.tasks.get_mut(id) {
            let stopped = task.stopped.get_or_insert_default();
            if task.cancelled {
                stopped.get_or_init(Instant::now);
            }
            all.push(stopped.clone());
            id = task.parent;
        }
        all
    }

    /// The thread of `id` waits for I/O inside a synchronous call. Another
    /// one may take its place until `resumed`.
    pub fn waiting(&mut self, id: u64, waker: std::task::Waker) {
        self.pass_turn(id);
        self.external += 1;
        if let Some(task) = self.tasks.get_mut(id) {
            task.interrupt = Some(waker);
            if task.parent != 0 {
                self.running -= 1;
            }
        }
    }

    pub fn resumed(&mut self, id: u64) {
        self.external -= 1;
        if let Some(task) = self.tasks.get_mut(id) {
            task.interrupt = None;
            if task.parent != 0 {
                self.running += 1;
            }
        }
    }

    /// Forget a wait that ended before the task suspended.
    pub fn unpark(&mut self, id: u64) {
        if self.tasks.get(id).is_some() {
            self.unregister(id);
            self.task(id).woken = false;
        }
    }

    /// Start the next `width` children. A later batch waits for the whole
    /// previous one, as the interpreter's `Task.all` does. The branches of a
    /// `Task.select` start one by one, in argument order: one that ends without
    /// a wait wins over all later ones (ADR 0462).
    fn launch(&mut self, id: u64) {
        let serial = self.task(id).serial;
        let group = self.group(id);
        let select = group.kind == Kind::Select;
        let width = if select { 1 } else { group.width };
        let end = group.children.len().min(group.next.saturating_add(width));
        let batch = group.children[group.next..end].to_vec();
        let serial = serial || batch.len() > 1 || select && group.children.len() > 1;
        group.live += batch.len();
        group.next = end;
        for child in batch {
            self.task(child).serial = serial;
            self.ready(child);
        }
    }

    /// Stop a group: running children are cancelled, and so is a child that
    /// never started, because it may own a resource such as a WIT session. Its
    /// only poll ends it before its first step. The children of `Kind::All`
    /// can be many, so those that never started are dropped. The group settles
    /// once the last child has unwound.
    fn stop(&mut self, id: u64) {
        let group = self.group(id);
        if group.phase == Phase::Settled {
            return;
        }
        group.stopped = true;
        let (first, gate, permit) = (group.next, group.gate, group.permit);
        let children = group.children.clone();
        group.next = children.len();
        let unwind = group.kind != Kind::All;
        if unwind {
            group.live += children.len() - first;
        } else {
            group.done[first..].fill(true);
        }
        self.disarm(id);
        if !permit
            && gate != 0
            && let Some(Body::Gate { waiting, .. }) =
                self.resources.get_mut(gate).map(|r| &mut r.body)
        {
            waiting.retain(|&w| w != id);
        }
        for (i, &child) in children.iter().enumerate() {
            if i < first {
                self.cancel(child);
            } else if unwind {
                self.ready(child);
                self.cancel(child);
            } else {
                self.task(child).status = Status::Done;
            }
        }
        self.advance(id);
        let group = self.group(id);
        if group.live == 0 && group.phase != Phase::Settled {
            self.finish(id);
        }
    }

    fn cancel(&mut self, id: u64) {
        let task = self.task(id);
        if task.cancelled || task.status == Status::Done {
            return;
        }
        task.cancelled = true;
        if let Some(stopped) = &task.stopped {
            stopped.get_or_init(Instant::now);
        }
        let external = task.external;
        let status = task.status;
        let meeting = task.meeting;
        self.cancel_external(external);
        // No partner may choose it from now on. A running task may be about
        // to ask for the result of its offer, so a decided one stays.
        match (status, meeting) {
            (Status::Running, Meeting::Offered(_)) => {
                self.withdraw(id);
                self.task(id).meeting = Meeting::Withdrawn;
            }
            (Status::Running, Meeting::Taken | Meeting::Refused) => {}
            _ => self.withdraw(id),
        }
        let task = self.task(id);
        let grouped = task
            .group
            .as_ref()
            .is_some_and(|g| g.phase != Phase::Settled);
        // SAFETY: the flag outlives the task by the spawn contract.
        let interrupt = |t: &Task| unsafe { (*t.flag).store(1, Ordering::Release) };
        match task.status {
            Status::Running => {
                interrupt(task);
                // Only unparks a thread, so it is safe under the lock.
                if let Some(waker) = &task.interrupt {
                    waker.wake_by_ref();
                }
            }
            Status::Blocked => {
                interrupt(task);
                self.stop(id);
            }
            Status::Parked if grouped => self.stop(id),
            Status::Parked => self.ready(id),
            Status::Held | Status::Ready | Status::Done => {}
        }
    }

    /// The last child has finished: release the permit, then the parent.
    fn finish(&mut self, id: u64) {
        self.disarm(id);
        let group = self.group(id);
        group.phase = Phase::Settled;
        let (kind, gate) = (group.kind, group.gate);
        if std::mem::take(&mut group.permit) {
            self.unlock(gate, id);
        }
        if kind == Kind::Until
            && let Some(Body::Event { scopes, .. }) = self.body(gate)
        {
            scopes.retain(|&scope| scope != id);
        }
        let task = self.task(id);
        match task.status {
            Status::Parked => self.ready(id),
            Status::Blocked => {
                // Runnable from now on, so nobody mistakes this for a deadlock.
                task.status = Status::Running;
                let worker = task.parent != 0;
                if let Some(wake) = &task.wake {
                    wake.notify_all();
                }
                if worker {
                    self.running += 1;
                }
            }
            _ => {}
        }
    }

    fn gate_hold(&mut self, gate: u64, id: u64) {
        if let Some(Body::Gate { holders, .. }) = self.resources.get_mut(gate).map(|r| &mut r.body)
        {
            *holders.entry(id).or_insert(0) += 1;
        }
    }

    fn gate_release(&mut self, gate: u64, id: u64) {
        if let Some(Body::Gate { holders, .. }) = self.resources.get_mut(gate).map(|r| &mut r.body)
            && let Some(count) = holders.get_mut(&id)
        {
            *count -= 1;
            if *count == 0 {
                holders.remove(&id);
            }
        }
    }

    /// Whether `id` or a structured parent already holds every permit of
    /// `gate`. Such an acquire cannot ever be granted.
    fn gate_held_by(&self, gate: u64, id: u64) -> bool {
        let Some(Body::Gate {
            capacity, holders, ..
        }) = self.resources.get(gate).map(|r| &r.body)
        else {
            return false;
        };
        let total: usize = holders.values().sum();
        if total < *capacity {
            return false;
        }
        let mut held = 0;
        let mut current = id;
        while current != 0 {
            held += holders.get(&current).copied().unwrap_or(0);
            let Some(task) = self.tasks.get(current) else {
                break;
            };
            current = task.parent;
        }
        held >= *capacity
    }

    fn unlock(&mut self, gate: u64, owner: u64) {
        self.gate_release(gate, owner);
        let mut next = None;
        if let Some(Body::Gate {
            permits, waiting, ..
        }) = self.resources.get_mut(gate).map(|r| &mut r.body)
        {
            if let Some(waiter) = waiting.pop_front() {
                next = Some(waiter);
            } else {
                *permits += 1;
            }
        }
        if let Some(next) = next {
            self.gate_hold(gate, next);
            self.group(next).permit = true;
            self.launch(next);
        }
    }

    fn complete(&mut self, id: u64, end: u32) {
        self.withdraw(id);
        let task = self.task(id);
        task.status = Status::Done;
        let (parent, index, asked) = (task.parent, task.index, task.cancelled);
        // It ended between spawning children and reading their outcome:
        // none of them is running.
        if let Some(group) = task.group.take() {
            for child in group.children {
                self.tasks.remove(child);
            }
        }
        let clock = now();
        let group = self.group(parent);
        group.live -= 1;
        group.done[index] = true;
        // A task that was told to stop may still have failed on its own.
        let failed = end == FAILED || end != VALUE && !asked;
        group.failed[index] = failed;
        if !group.stopped {
            if failed {
                group.stopped = true;
            } else if group.kind == Kind::Select {
                group.winner = index;
                group.stopped = true;
            } else if group.kind == Kind::Timeout && clock >= group.deadline {
                group.error = Some(TIMEOUT);
            }
        }
        let (stopped, live) = (group.stopped, group.live);
        let more = group.next < group.children.len();
        self.advance(parent);
        if stopped {
            self.stop(parent);
        } else if live == 0 {
            if more {
                self.launch(parent);
            } else {
                self.finish(parent);
            }
        }
    }

    /// Consume a settled group. `Ok(winner)`, `Err(Ok(child))` when a child
    /// failed, or `Err(Err(text))`.
    pub fn outcome(&mut self, id: u64) -> Option<Result<usize, Result<usize, &'static CStr>>> {
        let task = self.tasks.get_mut(id)?;
        task.group
            .as_ref()
            .is_some_and(|g| g.phase == Phase::Settled)
            .then_some(())?;
        let group = task.group.take()?;
        for child in group.children {
            self.tasks.remove(child);
        }
        Some(if let Some(i) = group.failed.iter().position(|&f| f) {
            Err(Ok(i))
        } else if let Some(text) = group.error {
            Err(Err(text))
        } else {
            Ok(group.winner)
        })
    }

    // ---- scheduling --------------------------------------------------------

    /// Called at the end of every state change.
    fn settle(&mut self) {
        self.fire();
        self.staff();
    }

    /// Fire due timers, then resolve a deadlock.
    fn fire(&mut self) {
        let mut expired_turn = false;
        while let Some((&key, &id)) = self.timers.first_key_value() {
            if key.0 > now() {
                break;
            }
            self.timers.remove(&key);
            self.task(id).timer = None;
            let task = self.task(id);
            match &mut task.group {
                Some(group) if group.phase == Phase::Running => {
                    if group.kind == Kind::Select {
                        self.launch(id);
                        expired_turn = true;
                    } else {
                        group.error = Some(TIMEOUT);
                        self.stop(id);
                    }
                }
                _ if task.status == Status::Parked => self.ready(id),
                _ => {}
            }
        }
        if self.queue.is_empty()
            && self.running == 0
            && self.external == 0
            && self.timers.is_empty()
        {
            self.deadlock();
        }
        self.relieve(expired_turn);
    }

    fn full(&self) -> bool {
        self.running >= self.cap + self.lent
    }

    fn relieve(&mut self, expired_turn: bool) {
        if self.queue.is_empty() || !self.full() {
            self.relief = None;
            return;
        }
        let now = now();
        // A select turn already waited PATIENCE. If its next branch has
        // no worker, lend one now instead of starting a second interval.
        if !expired_turn {
            if let Some((at, _)) = self.relief
                && now < at
            {
                return;
            }
            if self.relief.is_none_or(|(_, polls)| polls != self.polls) {
                self.relief = Some((now + PATIENCE, self.polls));
                IDLE.notify_one();
                return;
            }
        }
        self.lent += 1;
        self.relief = None;
    }

    /// Provide a thread for what can run now or when the next timer fires.
    fn staff(&mut self) {
        let runnable = !self.queue.is_empty() && !self.full();
        if runnable && self.idle > 0 {
            IDLE.notify_one();
        } else if (runnable || !self.timers.is_empty() || self.relief.is_some())
            && self.idle == 0
            && self.threads < THREADS
            && self.callbacks.is_some()
        {
            // Without a thread the blocked parent runs the tasks itself.
            if let Ok(thread) = std::thread::Builder::new()
                .name("shiki-task".into())
                .stack_size(STACK)
                .spawn(worker)
            {
                self.threads += 1;
                self.started += 1;
                // Until it takes the lock it counts as idle: one thread is
                // started for one reason.
                self.idle += 1;
                self.workers.push(thread);
            }
        }
    }

    /// Nothing runs and no timer is armed, so no waiting task can continue.
    fn deadlock(&mut self) {
        let mut parked = vec![];
        let mut gated = vec![];
        for (id, task) in self.tasks.iter() {
            if task.status == Status::Parked && !task.waits.is_empty() {
                parked.push(id);
            }
            if let Some(group) = &task.group
                && group.phase == Phase::Running
                && group.kind == Kind::Guard
                && !group.permit
            {
                gated.push(id);
            }
        }
        for id in parked {
            self.task(id).dead = true;
            self.ready(id);
        }
        for id in gated {
            self.group(id).error = Some(DEADLOCK);
            self.stop(id);
        }
    }

    fn suspended(&mut self, id: u64, wake: u64) {
        let task = self.task(id);
        task.status = Status::Parked;
        let woken = std::mem::take(&mut task.woken);
        let (cancelled, group) = (task.cancelled, task.group.is_some());
        let waiting = !task.waits.is_empty();
        if cancelled {
            self.withdraw(id);
        }
        if !group {
            self.pass_turn(id);
        }
        if group && cancelled {
            self.stop(id);
        } else if group {
            self.start(id);
        } else if cancelled || woken || (wake == u64::MAX && !waiting) {
            self.ready(id);
        } else if wake != u64::MAX {
            self.arm(id, wake);
        }
    }

    pub fn counters(&self) -> [u64; 7] {
        let children = self.tasks.iter().filter(|(_, t)| t.parent != 0).count();
        let waiters = self.resources.iter().map(|(_, r)| {
            r.waiters.len()
                + match &r.body {
                    Body::Gate { waiting, .. } => waiting.len(),
                    _ => 0,
                }
        });
        [
            children as u64,
            waiters.sum::<usize>() as u64,
            self.resources.len() as u64,
            ITEMS.load(Ordering::Relaxed) as u64,
            self.timers.len() as u64,
            self.peak as u64,
            self.started as u64,
        ]
    }

    // ---- resources ---------------------------------------------------------

    pub fn insert(&mut self, body: Body) -> u64 {
        if let Body::Event { io: true, .. } = body {
            self.external += 1;
        }
        self.resources.insert(Resource {
            refs: 1,
            waiters: vec![],
            body,
        })
    }

    pub fn body(&mut self, handle: u64) -> Option<&mut Body> {
        self.resources.get_mut(handle).map(|r| &mut r.body)
    }

    pub fn retain(&mut self, handle: u64) {
        if let Some(resource) = self.resources.get_mut(handle) {
            resource.refs += 1;
        }
    }

    pub fn release(&mut self, handle: u64) -> bool {
        let Some(resource) = self.resources.get_mut(handle) else {
            return false;
        };
        resource.refs -= 1;
        if resource.refs > 0 {
            return true;
        }
        let body = self.resources.remove(handle).unwrap().body;
        self.graph.release(handle);
        match body {
            Body::Channel {
                items,
                offers,
                handoffs,
                ..
            } => {
                self.garbage.extend(items);
                let waiting = offers.into_iter().chain(handoffs);
                self.garbage.extend(waiting.map(|(_, item)| item));
            }
            Body::Topic { items, .. } => self.garbage.extend(items),
            Body::Gate { state, .. } => self.garbage.extend(state),
            Body::Receiver { topic, .. } => {
                if let Some(Body::Topic { subscribers, .. }) = self.body(topic) {
                    *subscribers -= 1;
                }
                self.release(topic);
            }
            Body::Event { io, .. } => self.external -= usize::from(io),
            Body::Atomic(_) | Body::External(_) => {}
        }
        true
    }

    /// Take ownership of an offered message for `holder`, or leave it with
    /// the caller.
    pub fn accept(&mut self, holder: u64, offer: &Offer) -> Result<Item, &'static CStr> {
        if offer.cost > LIMIT {
            return Err(c"message exceeds 64 KiB");
        }
        let Some(Callbacks { release, .. }) = self.callbacks else {
            return Err(c"the task executor is not open");
        };
        let mut edges = vec![];
        for &(handle, depth) in &offer.edges {
            match self.body(handle) {
                Some(Body::Receiver { topic, .. }) => edges.push((*topic, depth)),
                Some(
                    Body::Gate { state: None, .. }
                    | Body::Atomic(_)
                    | Body::Event { .. }
                    | Body::External(_),
                )
                | None => {}
                Some(_) => edges.push((handle, depth)),
            }
        }
        self.graph
            .attach(holder, &edges)
            .map_err(|text| match text {
                "cyclic resource ownership" => c"cyclic resource ownership",
                _ => c"resource ownership is too deep",
            })?;
        Ok(Item {
            payload: pin(Payload::new(offer.data, release)),
            cost: offer.cost,
            edges,
        })
    }

    pub fn discard(&mut self, holder: u64, item: Item) {
        self.graph.detach(holder, &item.edges);
        self.garbage.push(item);
    }

    /// Destroy a message that already left its holder, after unlocking.
    pub fn forget(&mut self, item: Item) {
        self.garbage.push(item);
    }

    /// Add a message to a queue that has room for it.
    pub fn push(&mut self, handle: u64, item: Item) {
        if let Some(Body::Channel { items, bytes, .. } | Body::Topic { items, bytes, .. }) =
            self.body(handle)
        {
            *bytes += item.cost;
            items.push_back(item);
        }
    }

    /// The next message of a channel: a queued one, or that of a waiting
    /// sender.
    pub fn pop(&mut self, handle: u64) -> Option<Item> {
        self.dequeue(handle).or_else(|| self.take_offer(handle))
    }

    fn dequeue(&mut self, handle: u64) -> Option<Item> {
        let Some(Body::Channel { items, bytes, .. } | Body::Topic { items, bytes, .. }) =
            self.body(handle)
        else {
            return None;
        };
        let item = items.pop_front()?;
        *bytes -= item.cost;
        self.graph.detach(handle, &item.edges);
        Some(item)
    }
}

pub const PENDING: u32 = 0;
pub const VALUE: u32 = 1;
pub const FAILED: u32 = 2;
pub const CANCELLED: u32 = 3;
const CANCEL: i64 = -1;

/// Poll one ready task on this thread. The guard is held again on return.
fn run(mut state: MutexGuard<'static, State>, id: u64) {
    let Some(callbacks) = state.callbacks else {
        return;
    };
    let task = state.task(id);
    task.status = Status::Running;
    let mode = if task.cancelled {
        // The request is delivered as a mode; its flag must not interrupt
        // the cleanup it starts.
        // SAFETY: the flag outlives the task by the spawn contract.
        unsafe { (*task.flag).store(0, Ordering::Release) };
        CANCEL
    } else if task.started {
        0
    } else {
        task.index as i64
    };
    let first = !task.started;
    task.started = true;
    let (data, serial) = (task.data, u32::from(task.serial));
    state.running += 1;
    state.polls += 1;
    state.peak = state.peak.max(state.running);
    if first {
        state.limit_turn(id);
    }
    state.settle();
    after(state);
    let mut wake = u64::MAX;
    // SAFETY: only this thread runs the task, and its data stays valid until
    // the parent reads the outcome, which follows `complete` below.
    let end = unsafe { (callbacks.poll)(data, id, mode, serial, &mut wake) };
    let mut state = lock();
    state.running -= 1;
    state.lent = state.lent.saturating_sub(1);
    state.task(id).dead = false;
    state.disarm(id);
    if end == PENDING && mode != CANCEL {
        state.suspended(id, wake);
    } else {
        state.unregister(id);
        state.complete(id, if end == PENDING { CANCELLED } else { end });
    }
    state.settle();
    after(state);
}

fn worker() {
    let mut state = lock();
    // The creator counted this thread as idle.
    state.idle -= 1;
    loop {
        state.fire();
        if !state.garbage.is_empty() || !state.stdout.is_empty() {
            after(state);
            state = lock();
            continue;
        }
        if !state.full()
            && let Some(id) = state.queue.pop_front()
        {
            run(state, id);
            state = lock();
            continue;
        }
        if state.closing {
            state.threads -= 1;
            return;
        }
        state.idle += 1;
        let timer = state.timers.first_key_value().map(|(key, _)| key.0);
        let next = timer.into_iter().chain(state.relief.map(|(at, _)| at));
        state = match next.min() {
            Some(at) => {
                let wait = Duration::from_nanos(at.saturating_sub(now()));
                IDLE.wait_timeout(state, wait)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => IDLE.wait(state).unwrap_or_else(PoisonError::into_inner),
        };
        state.idle -= 1;
    }
}

/// Run the pending group of `id` from inside a synchronous call. The thread
/// waits; another one takes its place, so waiting never uses up a worker.
pub fn block(id: u64) -> bool {
    let mut state = lock();
    let Some(task) = state.tasks.get_mut(id).filter(|t| {
        t.group
            .as_ref()
            .is_some_and(|g| g.phase == Phase::Collecting)
    }) else {
        return false;
    };
    let wake = task.wake.get_or_insert_with(Default::default).clone();
    task.status = Status::Blocked;
    let cancelled = task.cancelled;
    if task.parent != 0 {
        state.running -= 1;
    }
    state.disarm(id);
    if cancelled {
        state.stop(id);
    } else {
        state.start(id);
    }
    state.settle();
    after(state);
    state = lock();
    while state.group(id).phase != Phase::Settled {
        if state.threads > 0 {
            state = wake.wait(state).unwrap_or_else(PoisonError::into_inner);
            continue;
        }
        // No thread could be started: take turns on this one.
        state.settle();
        if let Some(next) = state.queue.pop_front() {
            run(state, next);
        } else {
            let pause = state
                .timers
                .first_key_value()
                .map_or(10_000_000, |(key, _)| key.0.saturating_sub(now()));
            let paused = wake
                .wait_timeout(state, Duration::from_nanos(pause.min(10_000_000)))
                .unwrap_or_else(PoisonError::into_inner);
            after(paused.0);
        }
        state = lock();
    }
    after(state);
    drain();
    true
}

pub fn open(callbacks: Callbacks, workers: usize) -> Option<u64> {
    now();
    let mut state = lock();
    if state.cap != 0 {
        return None;
    }
    state.callbacks = Some(callbacks);
    state.closing = false;
    state.broken = false;
    (state.peak, state.started) = (0, 0);
    state.cap = match workers {
        0 => std::thread::available_parallelism().map_or(1, usize::from),
        n => n,
    }
    .min(64);
    let root = Task {
        data: std::ptr::null_mut(),
        flag: std::ptr::null(),
        parent: 0,
        index: 0,
        serial: false,
        status: Status::Running,
        started: true,
        cancelled: false,
        woken: false,
        dead: false,
        waits: vec![],
        external: 0,
        meeting: Meeting::None,
        timer: None,
        group: None,
        out: vec![],
        wake: None,
        interrupt: None,
        stopped: None,
    };
    Some(state.tasks.insert(root))
}

/// Join every thread. Handles stay valid: a value that outlives the root
/// task may still hold one.
pub fn close(root: u64) -> bool {
    let mut state = lock();
    let idle = state
        .tasks
        .get(root)
        .is_some_and(|t| t.parent == 0 && t.group.is_none());
    if !idle || state.running > 0 || state.tasks.len() != 1 {
        return false;
    }
    state.tasks.remove(root);
    state.closing = true;
    (state.cap, state.lent, state.relief) = (0, 0, None);
    let workers = std::mem::take(&mut state.workers);
    after(state);
    IDLE.notify_all();
    for thread in workers {
        let _ = thread.join();
    }
    true
}
