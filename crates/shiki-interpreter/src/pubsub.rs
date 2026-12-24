//! One implementation for threaded and cooperative schedulers. An attempt
//! returns None only while blocked. No pending future owns a delivery.
use crate::value::Value;
use shiki_syntax::{Literal, Span, TUPLE};
use std::{
    any::Any,
    collections::VecDeque,
    sync::{Arc, Mutex},
};

pub(crate) trait Storage: Send + Sync + 'static {
    type Item: Send + Sync;
    fn id(&self) -> usize;
    fn measure(value: &Value) -> Result<Self::Item, String>;
    fn attach(&self, item: &Self::Item) -> Result<(), String>;
    fn store(&self, value: &Value) -> Result<Self::Item, String> {
        let item = Self::measure(value)?;
        self.attach(&item)?;
        Ok(item)
    }
    fn remove(&self, item: &Self::Item);
    fn read(item: &Self::Item) -> (&Value, usize);
    fn take(item: Self::Item) -> Value;
}

struct Topic<N: Storage> {
    node: N,
    state: Mutex<State<N::Item>>,
}
struct State<I> {
    capacity: usize,
    items: VecDeque<I>,
    bytes: usize,
    tail: u64,
    closed: bool,
    subscribers: i64,
}
struct Receiver<N: Storage> {
    topic: Arc<Topic<N>>,
    cursor: Mutex<u64>,
}
impl<N: Storage> Drop for Receiver<N> {
    fn drop(&mut self) {
        self.topic.state.lock().unwrap().subscribers -= 1
    }
}

pub(crate) fn node<N: Storage>(data: &(dyn Any + Send + Sync)) -> Option<usize> {
    data.downcast_ref::<Topic<N>>()
        .map(|t| t.node.id())
        .or_else(|| {
            data.downcast_ref::<Receiver<N>>()
                .map(|r| r.topic.node.id())
        })
}

fn int(n: i64) -> Value {
    Value::Lit(Literal::Int(n))
}
fn variant(tag: &str, fields: Vec<Value>) -> Result<Value, String> {
    Value::variant(tag, fields, Span::default()).map_err(|e| e.message)
}
fn handle<T: Any + Send + Sync>(value: &Value) -> Result<Arc<T>, String> {
    if let Value::Handle(_, v) = value
        && let Ok(v) = v.clone().downcast()
    {
        return Ok(v);
    }
    Err("invalid subscription handle".into())
}

impl<N: Storage> Topic<N> {
    fn append(&self, s: &mut State<N::Item>, value: &Value) -> Result<(), String> {
        let item = self.node.store(value)?;
        let bytes = N::read(&item).1;
        while s.items.len() == s.capacity || s.bytes + bytes > crate::ownership::LIMIT {
            let old = s.items.pop_front().unwrap();
            s.bytes -= N::read(&old).1;
            self.node.remove(&old);
        }
        s.items.push_back(item);
        s.bytes += bytes;
        Ok(())
    }
}

pub(crate) fn attempt<N: Storage>(
    op: &str,
    a: &[Value],
    new: impl FnOnce() -> N,
) -> Result<Option<Value>, String> {
    let watch = op.starts_with("Watch.");
    if matches!(op, "Watch.new" | "Broadcast.new") {
        let capacity = if watch {
            1
        } else {
            match a[0].integer() {
                1..=1024 => a[0].integer() as usize,
                ..=0 => return Err("broadcast capacity must be positive".into()),
                _ => return Err("expected a capacity of 1..1024".into()),
            }
        };
        let topic = Arc::new(Topic {
            node: new(),
            state: Mutex::new(State {
                capacity,
                items: VecDeque::new(),
                bytes: 0,
                tail: 0,
                closed: false,
                subscribers: 0,
            }),
        });
        if watch {
            topic.append(&mut topic.state.lock().unwrap(), &a[0])?
        }
        return Ok(Some(Value::Handle(
            if watch { "Watch" } else { "Broadcast" },
            topic,
        )));
    }
    if matches!(op, "Broadcast.recv" | "Broadcast.try_recv") {
        let rx = handle::<Receiver<N>>(&a[0])?;
        let s = rx.topic.state.lock().unwrap();
        let mut cursor = rx.cursor.lock().unwrap();
        let oldest = s.tail - s.items.len() as u64;
        let (out, next) = if *cursor < oldest {
            (
                variant("Lagged", vec![int((oldest - *cursor) as i64)])?,
                oldest,
            )
        } else if *cursor < s.tail {
            let item = &s.items[(*cursor - oldest) as usize];
            (variant("Item", vec![N::read(item).0.clone()])?, *cursor + 1)
        } else if s.closed {
            (variant("Closed", vec![])?, *cursor)
        } else if op == "Broadcast.try_recv" {
            return variant("None", vec![]).map(Some);
        } else {
            return Ok(None);
        };
        let out = if op == "Broadcast.try_recv" {
            variant("Some", vec![out])?
        } else {
            out
        };
        *cursor = next;
        return Ok(Some(out));
    }
    let topic = handle::<Topic<N>>(&a[0])?;
    let mut s = topic.state.lock().unwrap();
    let version = s.tail as i64;
    let unit = Value::Lit(Literal::Unit);
    Ok(Some(match op {
        "Watch.get" => N::read(&s.items[0]).0.clone(),
        "Watch.version" => int(version),
        "Watch.is_closed" => Value::Lit(Literal::Bool(s.closed)),
        "Watch.changed" if version > a[1].integer() => variant(
            "Some",
            vec![variant(
                TUPLE,
                vec![int(version), N::read(&s.items[0]).0.clone()],
            )?],
        )?,
        "Watch.changed" if s.closed => variant("None", vec![])?,
        "Watch.changed" => return Ok(None),
        "Broadcast.subscribe" => {
            s.subscribers += 1;
            Value::Handle(
                "BroadcastReceiver",
                Arc::new(Receiver {
                    topic: topic.clone(),
                    cursor: Mutex::new(s.tail),
                }),
            )
        }
        "Watch.close" | "Broadcast.close" => {
            s.closed = true;
            unit
        }
        "Watch.send" | "Broadcast.send" => {
            if s.closed {
                return Err(if watch {
                    "watch closed"
                } else {
                    "broadcast closed"
                }
                .into());
            }
            if version == i64::MAX {
                return Err("sequence exhausted".into());
            }
            topic.append(&mut s, &a[1])?;
            s.tail += 1;
            if watch { unit } else { int(s.subscribers) }
        }
        _ => unreachable!("checked pub/sub operation"),
    }))
}
