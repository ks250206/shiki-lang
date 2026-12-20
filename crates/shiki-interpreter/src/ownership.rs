//! Messages can include other channels and state cells, even inside
//! recursive records. Keep a per-run graph of their strong references.
//! Graph entries never own a Value, and no graph operation takes a queue
//! or cell lock. The native interpreter and the cooperative runtime of AOT
//! programs share these rules, so a message is charged and checked the same
//! way on every target (ADR 0181).
use crate::value::Value;
use shiki_syntax::Literal;
use std::{any::Any, collections::HashMap};

/// Bytes a message and a channel's queue may hold.
pub const LIMIT: usize = 65536;

#[derive(Default)]
pub struct Graph {
    next: usize,
    // source -> (target, depth charged to the edge) -> reference count
    edges: HashMap<usize, HashMap<(usize, usize), usize>>,
}

impl Graph {
    /// A fresh node for a new channel or cell.
    pub fn node(&mut self) -> usize {
        let id = self.next;
        self.next += 1;
        id
    }

    /// Record that `id` now holds `targets`, or leave the graph unchanged
    /// when that would create a cycle or a chain deeper than 512.
    pub fn attach(&mut self, id: usize, targets: &[(usize, usize)]) -> Result<(), &'static str> {
        if targets.is_empty() {
            return Ok(());
        }
        let edges = self.edges.entry(id).or_default();
        for &target in targets {
            *edges.entry(target).or_default() += 1;
        }
        let result = self.validate();
        if result.is_err() {
            self.detach(id, targets);
        }
        result
    }

    /// `id` no longer holds `targets`.
    pub fn detach(&mut self, id: usize, targets: &[(usize, usize)]) {
        if targets.is_empty() {
            return;
        }
        let edges = self.edges.get_mut(&id).unwrap();
        for key in targets {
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

    /// The channel or cell `id` is gone, with everything it held.
    pub fn release(&mut self, id: usize) {
        self.edges.remove(&id);
    }

    // Acyclic alone would allow constructing a long chain iteratively
    // and then overflowing the Rust stack on its final Arc drop. Check
    // both cycles and maximum weighted depth in one topological pass.
    fn validate(&self) -> Result<(), &'static str> {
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
                        return Err("resource ownership is too deep");
                    }
                    *count -= 1;
                    if *count == 0 {
                        ready.push(target);
                    }
                }
            }
        }
        if remaining != 0 {
            return Err("cyclic resource ownership");
        }
        Ok(())
    }
}

/// The bytes charged to a message, and the graph nodes it holds, each with
/// its nesting depth.
pub type Measured = (usize, Vec<(usize, usize)>);

/// Measure a message. `node` names the graph node of a channel or cell handle.
pub fn measure(
    value: &Value,
    node: impl Fn(&(dyn Any + Send + Sync)) -> Option<usize>,
) -> Result<Measured, &'static str> {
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
                if let Some(id) = node(&**data) {
                    targets.push((id, depth));
                }
                8
            }
            Value::Array(crate::array::Buffer::Bytes(d), _) => d.bytes().len(),
            Value::Array(crate::array::Buffer::Dense(xs), _) => {
                xs.len().saturating_mul(xs.charge() + 1)
            }
            Value::Array(crate::array::Buffer::Packed(xs), _) => xs.data.len().saturating_mul(9),
            // As the boxed `Some(x)` / `None` values would be charged: one
            // slot per item, one per payload and the payloads themselves.
            Value::Array(crate::array::Buffer::Nullable(n), _) => {
                let present = n.len() - n.null_count();
                if n.len() <= LIMIT {
                    match &n.inner {
                        crate::array::Buffer::Values(items) => pending.extend(
                            items
                                .iter()
                                .enumerate()
                                .filter(|(i, _)| n.is_present(*i))
                                .map(|(_, value)| (value, depth + 2)),
                        ),
                        crate::array::Buffer::Dense(xs) => {
                            bytes += present.saturating_mul(xs.charge())
                        }
                        crate::array::Buffer::Packed(_) => bytes += present.saturating_mul(8),
                        crate::array::Buffer::Bytes(_) | crate::array::Buffer::Nullable(_) => {
                            return Err("value cannot be transferred");
                        }
                    }
                }
                n.len() + present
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
                    return Err("message exceeds 64 KiB");
                }
                pending.extend(items.raw_values().map(|value| (value, depth + 1)));
                items.len() + items.raw_keys().map(key_size).sum::<usize>()
            }
            Value::Set(items) => items.len() + items.iter().map(key_size).sum::<usize>(),
            Value::EnumSet(set) => set.words.len() * 8 + 8,
            Value::EnumMap(map, _) => {
                if map.values.len() > LIMIT {
                    return Err("message exceeds 64 KiB");
                }
                pending.extend(map.values.iter().map(|value| (value, depth + 1)));
                map.values.len() * 8 + 8
            }
            Value::Soa(soa, _) => {
                if soa.len() > LIMIT {
                    return Err("message exceeds 64 KiB");
                }
                pending.extend(soa.columns().map(|col| (col, depth + 1)));
                soa.column_count().max(1) * 8
            }
            _ => return Err("value cannot be transferred"),
        };
        if bytes > LIMIT {
            return Err("message exceeds 64 KiB");
        }
    }
    Ok((bytes, targets))
}

fn key_size(k: &crate::value::Key) -> usize {
    if let crate::value::Key::String(s) = k {
        s.len()
    } else {
        8
    }
}
