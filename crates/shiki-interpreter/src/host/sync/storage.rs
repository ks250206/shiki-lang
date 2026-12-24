//! Messages can include other channels and state cells, even inside
//! recursive records. The per-run graph of their strong references and the
//! size of a message follow `crate::ownership`, which AOT programs share.
//! No graph operation takes a queue or cell lock. This makes inserts atomic
//! across competing workers.
use super::{Control, Result, Value};
use std::sync::{Arc, Mutex};

pub(crate) use crate::ownership::Graph;

pub(super) struct Node {
    id: usize,
    graph: Arc<Mutex<Graph>>,
}

impl Node {
    pub(super) fn new(control: &Control) -> Self {
        let id = control.storage.lock().unwrap().node();
        Self {
            id,
            graph: control.storage.clone(),
        }
    }

    pub(super) fn attach(&self, item: &Item) -> Result<()> {
        if item.targets.is_empty() {
            return Ok(());
        }
        Ok(self.graph.lock().unwrap().attach(self.id, &item.targets)?)
    }

    pub(super) fn detach(&self, item: &Item) {
        if item.targets.is_empty() {
            return;
        }
        self.graph.lock().unwrap().detach(self.id, &item.targets);
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.graph.lock().unwrap().release(self.id);
    }
}

pub(super) struct Item {
    pub value: Value,
    pub bytes: usize,
    targets: Vec<(usize, usize)>,
}

impl Item {
    pub(super) fn new(value: &Value) -> Result<Self> {
        let (bytes, targets) = crate::ownership::measure(value, |data| {
            if let Some(channel) = data.downcast_ref::<super::Channel>() {
                Some(channel.id())
            } else {
                data.downcast_ref::<super::Cell>()
                    .map(|cell| cell.node.id)
                    .or_else(|| crate::pubsub::node::<Node>(data))
            }
        })?;
        Ok(Self {
            value: value.clone(),
            bytes,
            targets,
        })
    }
}

impl crate::pubsub::Storage for Node {
    type Item = Item;
    fn id(&self) -> usize {
        self.id
    }
    fn measure(value: &Value) -> std::result::Result<Item, String> {
        Item::new(value).map_err(|e| e.to_string())
    }
    fn attach(&self, item: &Item) -> std::result::Result<(), String> {
        Node::attach(self, item).map_err(|e| e.to_string())
    }
    fn remove(&self, item: &Item) {
        self.detach(item)
    }
    fn read(item: &Item) -> (&Value, usize) {
        (&item.value, item.bytes)
    }
    fn take(item: Item) -> Value {
        item.value
    }
}
