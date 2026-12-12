//! No resource holds a guest value. This keeps the ownership graph acyclic
//! even when an immutable closure captures several handles.
use super::{Control, LIMIT, Result, Value, array, int, string, text};
use shiki_syntax::{Literal, Span, TUPLE};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering::SeqCst},
    },
};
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

struct Queue {
    capacity: usize,
    items: VecDeque<String>,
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
    fn try_send(&mut self, msg: &str) -> Result<bool> {
        if self.closed {
            return Err("channel closed".into());
        }
        if self.items.len() == self.capacity || self.bytes + msg.len() > LIMIT {
            return Ok(false);
        }
        self.items.push_back(msg.to_owned());
        self.bytes += msg.len();
        Ok(true)
    }
    fn try_receive(&mut self) -> Option<Option<String>> {
        match self.items.pop_front() {
            Some(v) => {
                self.bytes -= v.len();
                Some(Some(v))
            }
            None if self.closed => Some(None),
            None => None,
        }
    }
}

impl Control {
    pub(crate) fn acquire(
        &self,
        gate: &Value,
    ) -> std::result::Result<OwnedSemaphorePermit, String> {
        let gate = handle::<Semaphore>(gate);
        if let Ok(permit) = gate.clone().try_acquire_owned() {
            return Ok(permit);
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(|e| e.to_string())?
            .block_on(async {
                tokio::select! {
                    biased;
                    _=self.interrupt()=>Err("timeout or cancellation".into()),
                    result=gate.acquire_owned()=>result.map_err(|e| e.to_string()),
                }
            })
    }

    pub(super) async fn resource(&self, op: &str, a: &[Value]) -> Result<Value> {
        let unit = Value::Lit(Literal::Unit);
        match op {
            "Atomic.new" => Ok(Value::Handle(
                "Atomic",
                Arc::new(AtomicI64::new(a[0].integer())),
            )),
            "Atomic.load" => Ok(int(handle::<AtomicI64>(&a[0]).load(SeqCst))),
            "Atomic.fetch_add" => {
                let delta = a[1].integer();
                let prior = handle::<AtomicI64>(&a[0])
                    .try_update(SeqCst, SeqCst, |v| v.checked_add(delta))
                    .map_err(|_| "atomic integer overflow")?;
                Ok(int(prior))
            }
            "Atomic.compare_exchange" => {
                let changed = handle::<AtomicI64>(&a[0])
                    .compare_exchange(a[1].integer(), a[2].integer(), SeqCst, SeqCst)
                    .is_ok();
                Ok(Value::Lit(Literal::Bool(changed)))
            }
            "Mutex.new" => Ok(Value::Handle("Mutex", Arc::new(Semaphore::new(1)))),
            "Semaphore.new" => Ok(Value::Handle(
                "Semaphore",
                Arc::new(Semaphore::new(capacity(&a[0])?)),
            )),
            "Channel.new" => Ok(Value::Handle(
                "Channel",
                Arc::new(Mutex::new(Queue::new(capacity(&a[0])?))),
            )),
            "Channel.close" => {
                handle::<Mutex<Queue>>(&a[0]).lock().unwrap().closed = true;
                self.ready.notify_waiters();
                Ok(unit)
            }
            "Channel.send" => {
                let channel = handle::<Mutex<Queue>>(&a[0]);
                let msg = text(&a[1]);
                if msg.len() > LIMIT {
                    return Err("message exceeds 64 KiB".into());
                }
                loop {
                    // Register before checking capacity so a receive between
                    // the check and the await cannot be missed.
                    let ready = self.ready.notified();
                    if channel.lock().unwrap().try_send(msg)? {
                        self.ready.notify_waiters();
                        return Ok(unit);
                    }
                    ready.await;
                }
            }
            "Channel.recv" | "Channel.select" => {
                let select = op == "Channel.select";
                let channels = if select { array(&a[0]) } else { a };
                if !(1..=crate::check::MAX_TASKS).contains(&channels.len()) {
                    return Err("expected 1..32 channels".into());
                }
                let queues: Vec<_> = channels.iter().map(handle::<Mutex<Queue>>).collect();
                loop {
                    let ready = self.ready.notified();
                    for (i, q) in queues.iter().enumerate() {
                        if let Some(item) = q.lock().unwrap().try_receive() {
                            self.ready.notify_waiters();
                            let span = Span::default();
                            let v = match item {
                                Some(s) => Value::variant("Some", vec![string(s)], span),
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
                    ready.await;
                }
            }
            _ => unreachable!("checked resource operation"),
        }
    }
}
