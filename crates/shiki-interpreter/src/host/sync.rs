//! Cancellation-aware synchronization primitives for the native interpreter.
mod storage;
use super::{Control, Result, Value, array, int};
use crate::{atomic::Atomic, channels};
use shiki_syntax::{Literal, Span, TUPLE};
use std::sync::{Arc, Mutex};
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
