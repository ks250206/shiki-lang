//! Which channels, topics and typed mutexes hold which others (ADR 0327).
//! A message may contain handles, so queues can form ownership chains. An
//! insert that would close a cycle or build a chain deeper than 512 is
//! refused before the queue changes. The same rules apply on every target.
use std::collections::HashMap;

/// Bytes one message, and all messages queued in one channel, may hold.
pub const LIMIT: u64 = 65536;

#[derive(Default)]
pub struct Graph {
    // source -> (target, depth of the handle inside the message) -> count
    edges: HashMap<u64, HashMap<(u64, u64), usize>>,
}

impl Graph {
    pub fn attach(&mut self, id: u64, targets: &[(u64, u64)]) -> Result<(), &'static str> {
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

    pub fn detach(&mut self, id: u64, targets: &[(u64, u64)]) {
        let Some(edges) = self.edges.get_mut(&id) else {
            return;
        };
        for key in targets {
            if let Some(count) = edges.get_mut(key) {
                *count -= 1;
                if *count == 0 {
                    edges.remove(key);
                }
            }
        }
        if edges.is_empty() {
            self.edges.remove(&id);
        }
    }

    pub fn release(&mut self, id: u64) {
        self.edges.remove(&id);
    }

    // One topological pass finds cycles and the longest weighted chain.
    fn validate(&self) -> Result<(), &'static str> {
        let mut degrees = HashMap::<u64, (usize, u64)>::new();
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
            let Some(links) = self.edges.get(&id) else {
                continue;
            };
            let depth = degrees[&id].1;
            for &(target, weight) in links.keys() {
                let entry = degrees.entry(target).or_default();
                entry.1 = entry.1.max(depth + weight);
                if entry.1 > 512 {
                    return Err("resource ownership is too deep");
                }
                entry.0 -= 1;
                if entry.0 == 0 {
                    ready.push(target);
                }
            }
        }
        if remaining == 0 {
            Ok(())
        } else {
            Err("cyclic resource ownership")
        }
    }
}
