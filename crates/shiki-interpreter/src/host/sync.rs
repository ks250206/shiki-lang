//! Cancellation-aware synchronization primitives for the native interpreter.
mod storage;
use super::{Control, LIMIT, Result, Value, array, int};
use crate::atomic::Atomic;
use shiki_syntax::{Literal, Span, TUPLE};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
pub(crate) use storage::Graph;
use storage::{Item, Node};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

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

struct Channel {
    node: Node,
    queue: Mutex<Queue>,
}

pub(crate) struct Cell {
    node: Node,
    gate: Arc<Semaphore>,
    state: Mutex<Item>,
}

impl Cell {
    fn new(ctrl: &Control, value: &Value) -> Result<Self> {
        let state = Item::new(value)?;
        let node = Node::new(ctrl);
        node.attach(&state)?;
        Ok(Self {
            node,
            gate: Arc::new(Semaphore::new(1)),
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

struct Queue {
    capacity: usize,
    items: VecDeque<Item>,
    bytes: usize,
    closed: bool,
}

impl Queue {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            items: VecDeque::new(),
            bytes: 0,
            closed: false,
        }
    }
    fn try_send(&mut self, node: &Node, msg: &mut Option<Item>) -> Result<bool> {
        if self.closed {
            return Err("channel closed".into());
        }
        if self.items.len() == self.capacity || self.bytes + msg.as_ref().unwrap().bytes > LIMIT {
            return Ok(false);
        }
        let item = msg.take().unwrap();
        node.attach(&item)?;
        self.bytes += item.bytes;
        self.items.push_back(item);
        Ok(true)
    }
    fn try_receive(&mut self, node: &Node) -> Option<Option<Value>> {
        match self.items.pop_front() {
            Some(v) => {
                node.detach(&v);
                self.bytes -= v.bytes;
                Some(Some(v.value))
            }
            None if self.closed => Some(None),
            None => None,
        }
    }
}

/// A held lock or semaphore permit. Releasing it is progress: a waiter
/// may take it next (ADR 0136).
pub(crate) struct Permit {
    permit: Option<OwnedSemaphorePermit>,
    waits: std::sync::Arc<super::Waits>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        drop(self.permit.take());
        self.waits.progress();
    }
}

impl Control {
    pub(crate) fn acquire(&self, gate: &Value) -> std::result::Result<Permit, String> {
        let gate = Cell::from_handle(gate)
            .map_or_else(|| handle::<Semaphore>(gate), |cell| cell.gate.clone());
        let permit = |permit| Permit {
            permit: Some(permit),
            waits: self.waits.clone(),
        };
        if let Ok(held) = gate.clone().try_acquire_owned() {
            return Ok(permit(held));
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
            let acquired = gate.acquire_owned();
            tokio::pin!(interrupt, acquired);
            loop {
                let changed = self.waits.changed();
                let seen = self.waits.generation();
                let _blocked = (!timed).then(|| self.waits.blocked(seen));
                tokio::select! {
                    biased;
                    _ = &mut interrupt => return Err("timeout or cancellation".into()),
                    result = &mut acquired => {
                        return result.map(permit).map_err(|e| e.to_string());
                    }
                    _ = self.waits.deadlock(), if !timed => return Err(super::DEADLOCK.into()),
                    _ = changed => {}
                }
            }
        })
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
        let _blocked = self.waits.blocked(seen);
        let woke = tokio::select! {
            biased;
            _ = ready => true,
            _ = changed => true,
            _ = self.waits.deadlock() => false,
        };
        if woke {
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
            "Mutex.new" => Ok(Value::Handle("Mutex", Arc::new(Semaphore::new(1)))),
            "Semaphore.new" => Ok(Value::Handle(
                "Semaphore",
                Arc::new(Semaphore::new(capacity(&a[0])?)),
            )),
            op if op.starts_with("Watch.") || op.starts_with("Broadcast.") => loop {
                let ready = self.ready.notified();
                let seen = self.waits.generation();
                if let Some(value) = crate::pubsub::attempt(op, a, || Node::new(self))? {
                    if op.ends_with(".send") || op.ends_with(".close") {
                        self.waits.progress();
                        self.ready.notify_waiters();
                    }
                    return Ok(value);
                }
                self.park(ready, seen).await?;
            },
            "Channel.len" => Ok(int(
                handle::<Channel>(&a[0]).queue.lock().unwrap().items.len() as i64,
            )),
            "Channel.is_closed" => Ok(Value::Lit(Literal::Bool(
                handle::<Channel>(&a[0]).queue.lock().unwrap().closed,
            ))),
            "Channel.new" => Ok(Value::Handle(
                "Channel",
                Arc::new(Channel {
                    node: Node::new(self),
                    queue: Mutex::new(Queue::new(capacity(&a[0])?)),
                }),
            )),
            "Channel.close" => {
                handle::<Channel>(&a[0]).queue.lock().unwrap().closed = true;
                self.waits.progress();
                self.ready.notify_waiters();
                Ok(unit)
            }
            "Channel.send" | "Channel.try_send" => {
                let channel = handle::<Channel>(&a[0]);
                let mut msg = Some(Item::new(&a[1])?);
                loop {
                    // Register before checking capacity so a receive between
                    // the check and the await cannot be missed.
                    let ready = self.ready.notified();
                    let seen = self.waits.generation();
                    if channel
                        .queue
                        .lock()
                        .unwrap()
                        .try_send(&channel.node, &mut msg)?
                    {
                        self.waits.progress();
                        self.ready.notify_waiters();
                        return Ok(if op == "Channel.try_send" {
                            Value::Lit(Literal::Bool(true))
                        } else {
                            unit
                        });
                    }
                    if op == "Channel.try_send" {
                        return Ok(Value::Lit(Literal::Bool(false)));
                    }
                    self.park(ready, seen).await?;
                }
            }
            "Channel.recv" | "Channel.try_recv" | "Channel.select" | "Channel.select_from" => {
                let select = op.starts_with("Channel.select");
                let channels = if select { array(&a[0]) } else { a };
                if !(1..=crate::check::MAX_TASKS).contains(&channels.len()) {
                    return Err("expected 1..32 channels".into());
                }
                let queues: Vec<_> = channels.iter().map(handle::<Channel>).collect();
                let start = if op == "Channel.select_from" {
                    a[1].integer().rem_euclid(queues.len() as i64) as usize
                } else {
                    0
                };
                loop {
                    let ready = self.ready.notified();
                    let seen = self.waits.generation();
                    for offset in 0..queues.len() {
                        let i = (start + offset) % queues.len();
                        let q = &queues[i];
                        if let Some(item) = q.queue.lock().unwrap().try_receive(&q.node) {
                            self.waits.progress();
                            self.ready.notify_waiters();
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
                    }
                    if op == "Channel.try_recv" {
                        return Value::variant("None", vec![], Span::default())
                            .map_err(|e| e.message.into());
                    }
                    self.park(ready, seen).await?;
                }
            }
            _ => unreachable!("checked resource operation"),
        }
    }
}
