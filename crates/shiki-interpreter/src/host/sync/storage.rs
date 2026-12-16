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
                Some(channel.node.id)
            } else {
                data.downcast_ref::<super::Cell>().map(|cell| cell.node.id)
            }
        })?;
        Ok(Self {
            value: value.clone(),
            bytes,
            targets,
        })
    }
}
