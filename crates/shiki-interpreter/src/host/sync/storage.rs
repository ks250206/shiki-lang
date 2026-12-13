//! Messages can include other channels and state cells, even inside
//! recursive records. Keep a per-run graph of their strong references.
//! Graph entries never own a Value, and no graph operation takes a queue
//! or cell lock. This makes inserts atomic across competing workers.
use super::{Control, LIMIT, Result, Value};
use shiki_syntax::Literal;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub(crate) struct Graph {
    next: usize,
    // source -> (target, depth charged to the edge) -> reference count
    edges: HashMap<usize, HashMap<(usize, usize), usize>>,
}

impl Graph {
    // Acyclic alone would allow constructing a long chain iteratively
    // and then overflowing the Rust stack on its final Arc drop. Check
    // both cycles and maximum weighted depth in one topological pass.
    fn validate(&self) -> Result<()> {
        let mut degrees = HashMap::<usize, (usize, usize)>::new();
        for (&source, links) in &self.edges {
            degrees.entry(source).or_default();
            for &(target, _) in links.keys() {
                degrees.entry(target).or_default().0 += 1;
            }
        }
        let mut ready: Vec<_> = degrees
            .iter()
            .filter_map(|(&id, &(count, _))| (count == 0).then_some(id))
            .collect();
        let mut remaining = degrees.len();
        while let Some(id) = ready.pop() {
            remaining -= 1;
            if let Some(links) = self.edges.get(&id) {
                let depth = degrees[&id].1;
                for &(target, weight) in links.keys() {
                    let (count, height) = degrees.get_mut(&target).unwrap();
                    *height = (*height).max(depth + weight);
                    if *height > 512 {
                        return Err("resource ownership is too deep".into());
                    }
                    *count -= 1;
                    if *count == 0 {
                        ready.push(target);
                    }
                }
            }
        }
        if remaining != 0 {
            return Err("cyclic resource ownership".into());
        }
        Ok(())
    }

    fn remove(&mut self, id: usize, item: &Item) {
        let edges = self.edges.get_mut(&id).unwrap();
        for key in &item.targets {
            let count = edges.get_mut(key).unwrap();
            *count -= 1;
            if *count == 0 {
                edges.remove(key);
            }
        }
        if edges.is_empty() {
            self.edges.remove(&id);
        }
    }
}

pub(super) struct Node {
    id: usize,
    graph: Arc<Mutex<Graph>>,
}

impl Node {
    pub(super) fn new(control: &Control) -> Self {
        let mut graph = control.storage.lock().unwrap();
        let id = graph.next;
        graph.next += 1;
        Self {
            id,
            graph: control.storage.clone(),
        }
    }

    pub(super) fn attach(&self, item: &Item) -> Result<()> {
        if item.targets.is_empty() {
            return Ok(());
        }
        let mut graph = self.graph.lock().unwrap();
        let edges = graph.edges.entry(self.id).or_default();
        for &id in &item.targets {
            *edges.entry(id).or_default() += 1;
        }
        let result = graph.validate();
        if result.is_err() {
            graph.remove(self.id, item);
        }
        result
    }

    pub(super) fn detach(&self, item: &Item) {
        if item.targets.is_empty() {
            return;
        }
        self.graph.lock().unwrap().remove(self.id, item);
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.graph.lock().unwrap().edges.remove(&self.id);
    }
}

pub(super) struct Item {
    pub value: Value,
    pub bytes: usize,
    targets: Vec<(usize, usize)>,
}

impl Item {
    pub(super) fn new(value: &Value) -> Result<Self> {
        let mut bytes = 0;
        let mut targets = Vec::new();
        // Include host-side queue, mutex and Arc frames in the depth budget.
        let mut pending = vec![(value, 8usize)];
        // Charge at least one byte per container slot, including empty
        // strings. Traversal is bounded even for arrays with shared subtrees.
        while let Some((v, depth)) = pending.pop() {
            bytes += match v {
                Value::Lit(Literal::String(s)) => s.len(),
                Value::Data(d) => d.values.len() * 8,
                Value::Lit(_) => 8,
                Value::Handle(_, data) => {
                    if let Some(channel) = data.downcast_ref::<super::Channel>() {
                        targets.push((channel.node.id, depth));
                    } else if let Some(cell) = data.downcast_ref::<super::Cell>() {
                        targets.push((cell.node.id, depth));
                    }
                    8
                }
                Value::Array(crate::array::Buffer::Packed(xs), _) => {
                    xs.data.len().saturating_mul(9)
                }
                Value::Array(crate::array::Buffer::Values(items), _) => {
                    if items.len() <= LIMIT {
                        pending.extend(items.iter().map(|value| (value, depth + 1)));
                    }
                    items.len()
                }
                Value::Variant(_, items, _) => {
                    if items.len() <= LIMIT {
                        pending.extend(items.iter().map(|value| (value, depth + 1)));
                    }
                    items.len()
                }
                Value::Record(_, items, _) => {
                    pending.extend(items.values().map(|value| (value, depth + 1)));
                    items.len()
                }
                Value::Map(items, _) => {
                    if items.len() > LIMIT {
                        return Err("message exceeds 64 KiB".into());
                    }
                    pending.extend(items.values().map(|value| (value, depth + 1)));
                    items.len() + items.keys().map(key_size).sum::<usize>()
                }
                Value::Set(items) => items.len() + items.iter().map(key_size).sum::<usize>(),
                Value::EnumSet(set) => set.words.len() * 8 + 8,
                Value::EnumMap(map, _) => {
                    if map.values.len() > LIMIT {
                        return Err("message exceeds 64 KiB".into());
                    }
                    pending.extend(map.values.iter().map(|value| (value, depth + 1)));
                    map.values.len() * 8 + 8
                }
                _ => return Err("value cannot be transferred".into()),
            };
            if bytes > LIMIT {
                return Err("message exceeds 64 KiB".into());
            }
        }
        Ok(Self {
            value: value.clone(),
            bytes,
            targets,
        })
    }
}

fn key_size(k: &crate::value::Key) -> usize {
    if let crate::value::Key::String(s) = k {
        s.len()
    } else {
        8
    }
}
