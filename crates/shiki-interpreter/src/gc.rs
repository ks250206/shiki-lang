//! A nonmoving, per-heap tracing collector for the native interpreter and
//! Rust embedders. Nodes store only immutable UTF-8 and heap-local edges.
//! All graph mutations, root transitions and sweeps share one safepoint lock.
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, Weak},
};

pub const MAX_NODES: usize = 65_536;
pub const MAX_EDGES: usize = 262_144;
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_PAYLOAD: usize = 65_536;

type Id = i64;

/// Clones refer to the same arena. A heap handle does not root any node.
#[derive(Clone, Default)]
pub struct GcHeap(Arc<Mutex<Arena>>);

/// A registered root. Cloning registers another root, dropping unregisters it.
/// Guest value copies normally share one registration through an Arc.
pub struct GcRoot {
    heap: GcHeap,
    id: Id,
}

/// Neither the arena nor its node is retained by this handle.
#[derive(Clone)]
pub struct GcWeak {
    heap: Weak<Mutex<Arena>>,
    id: Id,
}

/// A read-only foreign buffer. Keep this guard alive until the consumer
/// finishes with the pointer, including any asynchronous work it started.
#[must_use = "dropping the guard unpins the foreign buffer"]
pub struct GcPin {
    heap: GcHeap,
    id: Id,
    payload: Arc<str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GcStats {
    pub nodes: usize,
    pub edges: usize,
    /// UTF-8 payload bytes, excluding allocator and graph metadata.
    pub bytes: usize,
    pub collections: i64,
    pub roots: usize,
    pub pins: usize,
    /// Subset of bytes covered by at least one active pin.
    pub pinned_bytes: usize,
}

struct Node {
    payload: Arc<str>,
    edges: BTreeSet<Id>,
    roots: usize,
    pins: usize,
}

struct Arena {
    last_id: Id,
    nodes: HashMap<Id, Node>,
    bytes: usize,
    edges: usize,
    collections: i64,
    next_nodes: usize,
    next_bytes: usize,
    next_edges: usize,
}

impl Default for Arena {
    fn default() -> Self {
        Self {
            last_id: 0,
            nodes: HashMap::new(),
            bytes: 0,
            edges: 0,
            collections: 0,
            next_nodes: 1024,
            next_bytes: 1024 * 1024,
            next_edges: 4096,
        }
    }
}

impl Arena {
    fn collect(&mut self) -> usize {
        let before = self.nodes.len();
        let mut live = HashSet::with_capacity(before);
        let mut work = Vec::new();
        for (&id, node) in &self.nodes {
            if node.roots != 0 || node.pins != 0 {
                live.insert(id);
                work.push(id);
            }
        }
        // Strong edges are IDs, never Rust ownership links. Even the last
        // back edge of a large dead cycle can be dropped without recursion.
        while let Some(id) = work.pop() {
            for &next in &self.nodes[&id].edges {
                if live.insert(next) {
                    work.push(next);
                }
            }
        }
        self.nodes.retain(|id, node| {
            if live.contains(id) {
                return true;
            }
            self.bytes -= node.payload.len();
            self.edges -= node.edges.len();
            false
        });
        self.collections = self.collections.saturating_add(1);
        self.next_nodes = (self.nodes.len() * 2).clamp(1024, MAX_NODES);
        self.next_bytes = (self.bytes * 2).clamp(1024 * 1024, MAX_BYTES);
        self.next_edges = (self.edges * 2).clamp(4096, MAX_EDGES);
        before - self.nodes.len()
    }
}

impl GcHeap {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Arena> {
        self.0.lock().expect("collector lock poisoned")
    }

    /// Allocate an immutable payload and register its first root atomically.
    pub fn alloc(&self, text: &str) -> Result<GcRoot, &'static str> {
        if text.len() > MAX_PAYLOAD {
            return Err("GC payload exceeds 64 KiB");
        }
        let mut arena = self.lock();
        if arena.nodes.len() >= arena.next_nodes || arena.bytes + text.len() > arena.next_bytes {
            arena.collect();
        }
        if arena.nodes.len() >= MAX_NODES {
            return Err("GC node limit exceeded");
        }
        if arena.bytes + text.len() > MAX_BYTES {
            return Err("GC payload budget exceeded");
        }
        let id = arena
            .last_id
            .checked_add(1)
            .ok_or("GC identity exhausted")?;
        arena.last_id = id;
        arena.bytes += text.len();
        arena.nodes.insert(
            id,
            Node {
                payload: Arc::from(text),
                edges: BTreeSet::new(),
                roots: 1,
                pins: 0,
            },
        );
        Ok(GcRoot {
            heap: self.clone(),
            id,
        })
    }

    /// A full collection returns the number of reclaimed nodes.
    pub fn collect(&self) -> usize {
        self.lock().collect()
    }

    pub fn stats(&self) -> GcStats {
        let arena = self.lock();
        let mut stats = GcStats {
            nodes: arena.nodes.len(),
            bytes: arena.bytes,
            edges: arena.edges,
            collections: arena.collections,
            roots: 0,
            pins: 0,
            pinned_bytes: 0,
        };
        for node in arena.nodes.values() {
            stats.roots += node.roots;
            stats.pins += node.pins;
            if node.pins > 0 {
                stats.pinned_bytes += node.payload.len();
            }
        }
        stats
    }

    fn register(&self, arena: &mut Arena, id: Id) -> Option<GcRoot> {
        arena.nodes.get_mut(&id)?.roots += 1;
        Some(GcRoot {
            heap: self.clone(),
            id,
        })
    }
}

impl Clone for GcRoot {
    fn clone(&self) -> Self {
        self.heap
            .register(&mut self.heap.lock(), self.id)
            .expect("live root")
    }
}

impl Drop for GcRoot {
    fn drop(&mut self) {
        self.heap
            .lock()
            .nodes
            .get_mut(&self.id)
            .expect("live root")
            .roots -= 1;
    }
}

impl GcRoot {
    /// Stable within this heap, including across collections. IDs are never reused.
    pub fn id(&self) -> i64 {
        self.id
    }

    pub fn get(&self) -> String {
        self.heap.lock().nodes[&self.id].payload.to_string()
    }

    pub fn weak(&self) -> GcWeak {
        GcWeak {
            heap: Arc::downgrade(&self.heap.0),
            id: self.id,
        }
    }

    /// Return a rooted outgoing target in ascending ID order, starting at zero.
    pub fn child(&self, index: usize) -> Option<Self> {
        let mut arena = self.heap.lock();
        let id = *arena.nodes[&self.id].edges.iter().nth(index)?;
        self.heap.register(&mut arena, id)
    }

    /// Add a strong edge. Duplicate links are idempotent.
    pub fn link(&self, target: &Self) -> Result<bool, &'static str> {
        if !Arc::ptr_eq(&self.heap.0, &target.heap.0) {
            return Err("GC handles belong to different heaps");
        }
        let mut arena = self.heap.lock();
        if arena.nodes[&self.id].edges.contains(&target.id) {
            return Ok(false);
        }
        if arena.edges >= arena.next_edges {
            arena.collect();
        }
        if arena.edges >= MAX_EDGES {
            return Err("GC edge limit exceeded");
        }
        arena
            .nodes
            .get_mut(&self.id)
            .expect("live root")
            .edges
            .insert(target.id);
        arena.edges += 1;
        Ok(true)
    }

    pub fn unlink(&self, target: &Self) -> Result<bool, &'static str> {
        if !Arc::ptr_eq(&self.heap.0, &target.heap.0) {
            return Err("GC handles belong to different heaps");
        }
        let mut arena = self.heap.lock();
        let removed = arena
            .nodes
            .get_mut(&self.id)
            .expect("live root")
            .edges
            .remove(&target.id);
        if removed {
            arena.edges -= 1;
        }
        Ok(removed)
    }

    /// Pin the node and its transitive closure. The payload is never moved
    /// or replaced, and no lock is held during foreign code execution.
    pub fn pin(&self) -> GcPin {
        let mut arena = self.heap.lock();
        let node = arena.nodes.get_mut(&self.id).expect("live root");
        node.pins += 1;
        GcPin {
            heap: self.heap.clone(),
            id: self.id,
            payload: node.payload.clone(),
        }
    }
}

impl GcWeak {
    /// Promotion and sweep are serialized. An unreachable node may still be
    /// promoted until the collection that actually removes it.
    pub fn upgrade(&self) -> Option<GcRoot> {
        let heap = GcHeap(self.heap.upgrade()?);
        heap.register(&mut heap.lock(), self.id)
    }
}

impl GcPin {
    pub fn as_bytes(&self) -> &[u8] {
        self.payload.as_bytes()
    }

    /// UTF-8 bytes, possibly containing NUL and without a terminator.
    /// Foreign consumers must read at most len() bytes and may not mutate,
    /// retain beyond the guard's lifetime, or free this pointer.
    pub fn as_ptr(&self) -> *const u8 {
        self.payload.as_ptr()
    }

    pub fn len(&self) -> usize {
        self.payload.len()
    }

    pub fn is_empty(&self) -> bool {
        self.payload.is_empty()
    }

    pub fn unpin(self) {
        drop(self);
    }
}

impl Drop for GcPin {
    fn drop(&mut self) {
        self.heap
            .lock()
            .nodes
            .get_mut(&self.id)
            .expect("pinned node")
            .pins -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_payload_and_never_wrap_exhausted_ids() {
        let heap = GcHeap::new();
        heap.lock().last_id = i64::MAX - 1;
        let node = heap.alloc("held").unwrap();
        assert_eq!(node.id(), i64::MAX);
        let weak = node.weak();
        let pin = node.pin();
        let bytes = Arc::downgrade(&pin.payload);
        drop(node);
        assert_eq!(heap.collect(), 0);
        assert!(bytes.upgrade().is_some());
        drop(pin);
        assert_eq!(heap.collect(), 1);
        assert!(bytes.upgrade().is_none());
        assert_eq!(heap.alloc("again").err(), Some("GC identity exhausted"));
        assert!(weak.upgrade().is_none());
        assert_eq!(heap.stats().nodes, 0);
    }
}
