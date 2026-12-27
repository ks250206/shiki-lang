//! Cancellation-aware synchronization primitives for the native interpreter.
mod storage;
use super::{Control, Result, Value, array, int};
use crate::{atomic::Atomic, channels};
use shiki_syntax::{Literal, Span, TUPLE};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
pub(crate) use storage::Graph;
use storage::{Item, Node};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Returned when a task or one of its structured ancestors holds every
/// permit of a gate it is trying to acquire again.
pub(crate) const REENTRANT_ACQUIRE: &str = "semaphore: re-entrant acquire";

static NEXT_TASK: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Current task id first, then its structured parents.
    static TASK_CHAIN: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn current_task_chain() -> Vec<u64> {
    TASK_CHAIN.with(|slot| {
        let mut chain = slot.borrow_mut();
        if chain.is_empty() {
            chain.push(NEXT_TASK.fetch_add(1, Ordering::Relaxed));
        }
        chain.clone()
    })
}

pub(crate) fn child_task_chain(parent: &[u64]) -> Vec<u64> {
    let mut chain = Vec::with_capacity(parent.len() + 1);
    chain.push(NEXT_TASK.fetch_add(1, Ordering::Relaxed));
    chain.extend_from_slice(parent);
    chain
}

pub(crate) fn with_task_chain<T>(chain: &[u64], f: impl FnOnce() -> T) -> T {
    struct Restore(Vec<u64>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TASK_CHAIN.with(|slot| *slot.borrow_mut() = std::mem::take(&mut self.0));
        }
    }
    TASK_CHAIN.with(|slot| {
        let old = std::mem::replace(&mut *slot.borrow_mut(), chain.to_vec());
        let _restore = Restore(old);
        f()
    })
}

struct Gate {
    semaphore: Arc<Semaphore>,
    capacity: usize,
    holders: Mutex<BTreeMap<u64, usize>>,
}

impl Gate {
    fn new(capacity: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(capacity)),
            capacity,
            holders: Mutex::new(BTreeMap::new()),
        }
    }
    fn acquire_holder(&self, owner: u64) {
        let mut holders = self.holders.lock().unwrap_or_else(|e| e.into_inner());
        *holders.entry(owner).or_insert(0) += 1;
    }
    fn release_holder(&self, owner: u64) {
        let mut holders = self.holders.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = holders.get_mut(&owner) {
            *count -= 1;
            if *count == 0 {
                holders.remove(&owner);
            }
        }
    }
    fn held_by(&self, chain: &[u64]) -> usize {
        let holders = self.holders.lock().unwrap_or_else(|e| e.into_inner());
        chain
            .iter()
            .map(|id| holders.get(id).copied().unwrap_or(0))
            .sum()
    }
}

pub(super) fn handle<T: Send + Sync + 'static>(v: &Value) -> Arc<T> {
    let Value::Handle(_, a) = v else {
        unreachable!("checked resource")
    };
    a.clone().downcast().expect("checked resource type")
}

fn capacity(v: &Value) -> Result<usize> {
    match v.integer() {
        n @ 1..=1024 => Ok(n as usize),
        _ => Err("expected a capacity of 1..1024".into()),
    }
}

type Channel = channels::Channel<Node>;

impl channels::Scheduler for &Control {
    fn changed(&self) {
        Control::changed(self);
    }
    fn probe(&self) -> channels::Probe {
        let control = Control::clone(self);
        Box::new(move || control.cancelled())
    }
}

pub(crate) struct Cell {
    node: Node,
    gate: Arc<Gate>,
    state: Mutex<Item>,
}

impl Cell {
    fn new(ctrl: &Control, value: &Value) -> Result<Self> {
        let state = Item::new(value)?;
        let node = Node::new(ctrl);
        node.attach(&state)?;
        Ok(Self {
            node,
            gate: Arc::new(Gate::new(1)),
            state: Mutex::new(state),
        })
    }
    pub(crate) fn from_handle(value: &Value) -> Option<&Self> {
        if let Value::Handle(_, data) = value {
            data.downcast_ref()
        } else {
            None
        }
    }
    pub(crate) fn read(&self) -> Value {
        self.state.lock().unwrap().value.clone()
    }
    pub(crate) fn commit(
        &self,
        control: &Control,
        value: &Value,
    ) -> std::result::Result<(), String> {
        let item = Item::new(value).map_err(|e| e.to_string())?;
        let mut state = self.state.lock().unwrap();
        if control.cancelled() {
            return Err("task cancelled".into());
        }
        self.node.attach(&item).map_err(|e| e.to_string())?;
        self.node.detach(&state);
        *state = item;
        Ok(())
    }
}

/// A held lock or semaphore permit. Releasing it is progress: a waiter
/// may take it next (ADR 0136).
pub(crate) struct Permit {
    permit: Option<OwnedSemaphorePermit>,
    gate: Arc<Gate>,
    owner: u64,
    waits: std::sync::Arc<super::Waits>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(permit) = self.permit.take() {
            self.gate.release_holder(self.owner);
            drop(permit);
        }
        self.waits.progress();
    }
}

impl Control {
    pub(crate) fn acquire(&self, gate: &Value) -> std::result::Result<Permit, String> {
        let gate =
            Cell::from_handle(gate).map_or_else(|| handle::<Gate>(gate), |cell| cell.gate.clone());
        let chain = current_task_chain();
        let owner = chain[0];
        let permit = |permit, gate: Arc<Gate>| Permit {
            permit: Some(permit),
            gate,
            owner,
            waits: self.waits.clone(),
        };
        if let Ok(held) = gate.semaphore.clone().try_acquire_owned() {
            gate.acquire_holder(owner);
            return Ok(permit(held, gate));
        }
        if gate.held_by(&chain) >= gate.capacity {
            return Err(REENTRANT_ACQUIRE.into());
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(|e| e.to_string())?;
        // A wait under a real Task.timeout resumes on its own when the
        // timer fires, so it neither counts as blocked nor reports a
        // deadlock. A virtual deadline under Clock.handle never fires alone.
        let timed = self.timed();
        runtime.block_on(async {
            let interrupt = self.interrupt();
            let acquired = gate.semaphore.clone().acquire_owned();
            let owner_gate = gate.clone();
            tokio::pin!(interrupt, acquired);
            loop {
                let changed = self.waits.changed();
                let seen = self.waits.generation();
                let blocked = if timed {
                    None
                } else if let Some(guard) = self.waits.blocked(seen) {
                    Some(guard)
                } else {
                    continue;
                };
                let result = tokio::select! {
                    biased;
                    _ = &mut interrupt => return Err("timeout or cancellation".into()),
                    result = &mut acquired => Some(result),
                    _ = self.waits.deadlock(), if !timed => return Err(super::DEADLOCK.into()),
                    _ = changed => None,
                };
                // Both the permit and the notification may be ready after
                // the owner unwinds. Neither supersedes a committed deadlock.
                if blocked.as_ref().is_some_and(super::Blocked::deadlocked) {
                    // A just-acquired permit has no Permit guard to signal its release.
                    if matches!(result, Some(Ok(_))) {
                        drop(result);
                        self.waits.progress();
                    }
                    return Err(super::DEADLOCK.into());
                }
                if let Some(result) = result {
                    let held = result.map_err(|e| e.to_string())?;
                    owner_gate.acquire_holder(owner);
                    return Ok(permit(held, owner_gate.clone()));
                }
            }
        })
    }

    /// Something changed that a waiter may have waited for.
    fn changed(&self) {
        self.waits.progress();
        self.ready.notify_waiters();
    }

    /// `park`, where the outer error is a cancellation: the operation must not
    /// complete any more. The inner one leaves that to the caller.
    async fn wait(
        &self,
        ready: tokio::sync::futures::Notified<'_>,
        seen: u64,
    ) -> Result<Result<()>> {
        let parked = self.park(ready, seen).await;
        if self.cancelled() {
            return Err(channels::CANCELLED.into());
        }
        Ok(parked)
    }

    /// Wait for a channel change, or report a deadlock when no task can
    /// make progress (ADR 0136). `seen` is the generation read before the
    /// caller checked its queues. A wait under Task.timeout is bounded by
    /// its real timer, which lets the task continue, so it is not counted.
    async fn park(&self, ready: tokio::sync::futures::Notified<'_>, seen: u64) -> Result<()> {
        if self.timed() {
            ready.await;
            return Ok(());
        }
        let changed = self.waits.changed();
        // The guard also uncounts the waiter when a timeout drops this future.
        let Some(blocked) = self.waits.blocked(seen) else {
            return Ok(());
        };
        let woke = tokio::select! {
            biased;
            _ = ready => true,
            _ = changed => true,
            _ = self.waits.deadlock() => false,
        };
        if woke && !blocked.deadlocked() {
            Ok(())
        } else {
            Err(super::DEADLOCK.into())
        }
    }

    pub(super) async fn resource(&self, op: &str, a: &[Value]) -> Result<Value> {
        let unit = Value::Lit(Literal::Unit);
        match op {
            "Atomic.new" => Ok(Value::Handle("Atomic", Arc::new(Atomic::new(&a[0])))),
            "Atomic.load" => Ok(handle::<Atomic>(&a[0]).load()),
            "Atomic.store" => {
                handle::<Atomic>(&a[0]).store(&a[1]);
                Ok(unit)
            }
            "Atomic.fetch_add" => Ok(int(handle::<Atomic>(&a[0]).fetch_add(a[1].integer())?)),
            "Atomic.compare_exchange" => Ok(Value::Lit(Literal::Bool(
                handle::<Atomic>(&a[0]).compare_exchange(&a[1], &a[2]),
            ))),
            "Mutex.new" if !a.is_empty() => {
                Ok(Value::Handle("Mutex", Arc::new(Cell::new(self, &a[0])?)))
            }
            "Mutex.new" => Ok(Value::Handle("Mutex", Arc::new(Gate::new(1)))),
            "Semaphore.new" => Ok(Value::Handle(
                "Semaphore",
                Arc::new(Gate::new(capacity(&a[0])?)),
            )),
            op if op.starts_with("Watch.") || op.starts_with("Broadcast.") => loop {
                let ready = self.ready.notified();
                let seen = self.waits.generation();
                if let Some(value) = crate::pubsub::attempt(op, a, || Node::new(self))? {
                    if op.ends_with(".send") || op.ends_with(".close") {
                        self.changed();
                    }
                    return Ok(value);
                }
                self.park(ready, seen).await?;
            },
            "Channel.len" => Ok(int(handle::<Channel>(&a[0]).len() as i64)),
            "Channel.is_closed" => Ok(Value::Lit(Literal::Bool(
                handle::<Channel>(&a[0]).is_closed(),
            ))),
            "Channel.new" => {
                let capacity = channels::capacity(a[0].integer())?;
                Ok(Value::Handle(
                    "Channel",
                    Arc::new(Channel::new(Node::new(self), capacity)),
                ))
            }
            "Channel.close" => {
                handle::<Channel>(&a[0]).close();
                self.changed();
                Ok(unit)
            }
            "Channel.send" | "Channel.try_send" => {
                let channel = handle::<Channel>(&a[0]);
                let mut sender = channels::Sender::new(channel, &a[1], self)?;
                let wait = op == "Channel.send";
                loop {
                    // Register before checking capacity so a receive between
                    // the check and the await cannot be missed.
                    let ready = self.ready.notified();
                    let seen = self.waits.generation();
                    let sent = sender.attempt(wait)?;
                    if sent {
                        self.changed();
                    }
                    if !wait {
                        return Ok(Value::Lit(Literal::Bool(sent)));
                    }
                    if sent {
                        return Ok(unit);
                    }
                    // A transfer that has happened is never reported as a
                    // deadlock.
                    if let Err(deadlock) = self.wait(ready, seen).await? {
                        return if sender.abandon() {
                            Ok(unit)
                        } else {
                            Err(deadlock)
                        };
                    }
                }
            }
            "Channel.recv" | "Channel.try_recv" | "Channel.select" | "Channel.select_from" => {
                let select = op.starts_with("Channel.select");
                let start = if op == "Channel.select_from" {
                    a[1].integer()
                } else {
                    0
                };
                let channels = if select { array(&a[0]) } else { a };
                let channels = channels.iter().map(handle::<Channel>).collect();
                let mut receiver = channels::Receiver::new(channels, start, self)?;
                let mut answer = None;
                loop {
                    let ready = self.ready.notified();
                    let seen = self.waits.generation();
                    if answer.is_none() {
                        answer = receiver.attempt(op != "Channel.try_recv")?;
                    }
                    if let Some((i, item)) = answer {
                        self.changed();
                        let span = Span::default();
                        let v = match item {
                            Some(v) => Value::variant("Some", vec![v], span),
                            None if op == "Channel.try_recv" => {
                                return Err("channel closed".into());
                            }
                            None => Value::variant("None", vec![], span),
                        }
                        .map_err(|e| e.message)?;
                        return if select {
                            Value::variant(TUPLE, vec![int(i as i64), v], span)
                                .map_err(|e| e.message.into())
                        } else {
                            Ok(v)
                        };
                    }
                    if op == "Channel.try_recv" {
                        return Value::variant("None", vec![], Span::default())
                            .map_err(|e| e.message.into());
                    }
                    if let Err(deadlock) = self.wait(ready, seen).await? {
                        answer = Some(receiver.abandon().ok_or(deadlock)?);
                    }
                }
            }
            _ => unreachable!("checked resource operation"),
        }
    }
}
