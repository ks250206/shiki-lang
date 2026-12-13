//! Immutable Braun trees. Each node's left subtree has either as many
//! elements as the right or one more. Odd indices live on the left, even
//! nonzero indices on the right. A push or pop copies O(log n) nodes and
//! shares the rest, even when the previous queue is still live.
//!
//! A heap keeps its items in a persistent treap ordered by priority, then
//! by insertion. Only an insertion compares priorities, through the hooks
//! of the standard `Ord` trait for nominal values (ADR 0104), so popping,
//! iterating and printing a heap never run guest code.
use crate::operations::{Operations, optional, order};
use crate::value::Value as V;
use shiki_syntax::{Diagnostic, Fallible, Literal, Span, TUPLE};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Deque,
    Min,
    Max,
}

struct Item {
    value: V,
    key: Option<V>,
    serial: u64,
    depth: usize,
}

impl Item {
    fn priority(&self) -> &V {
        self.key.as_ref().unwrap_or(&self.value)
    }
}

type Tree = Option<Arc<Node>>;
#[derive(Clone)]
struct Node {
    item: Arc<Item>,
    left: Tree,
    right: Tree,
    depth: usize,
}

fn depth(tree: &Tree) -> usize {
    tree.as_ref().map_or(0, |node| node.depth)
}

fn branch(item: Arc<Item>, left: Tree, right: Tree) -> Arc<Node> {
    let depth = item.depth.max(depth(&left)).max(depth(&right));
    Arc::new(Node {
        item,
        left,
        right,
        depth,
    })
}

fn append_mut(tree: &mut Tree, i: usize, item: Arc<Item>) {
    let Some(root_arc) = tree else {
        debug_assert_eq!(i, 0);
        *tree = Some(branch(item, None, None));
        return;
    };
    let root = Arc::make_mut(root_arc);
    if i % 2 == 1 {
        append_mut(&mut root.left, i / 2, item);
    } else {
        append_mut(&mut root.right, (i - 1) / 2, item);
    }
    root.depth = root
        .item
        .depth
        .max(depth(&root.left))
        .max(depth(&root.right));
}

fn remove_last_mut(tree: &mut Tree, i: usize) -> Arc<Item> {
    if i == 0 {
        let root_arc = tree.take().unwrap();
        return match Arc::try_unwrap(root_arc) {
            Ok(node) => node.item,
            Err(arc) => arc.item.clone(),
        };
    }
    let root = Arc::make_mut(tree.as_mut().unwrap());
    let item = if i % 2 == 1 {
        remove_last_mut(&mut root.left, i / 2)
    } else {
        remove_last_mut(&mut root.right, (i - 1) / 2)
    };
    root.depth = root
        .item
        .depth
        .max(depth(&root.left))
        .max(depth(&root.right));
    item
}

// Incrementing all indices exchanges the odd and even subtrees. Only
// the old even side (plus the old head) needs to be updated.
fn prepend_mut(tree: &mut Tree, item: Arc<Item>) {
    match tree {
        None => *tree = Some(branch(item, None, None)),
        Some(n_arc) => {
            let n = Arc::make_mut(n_arc);
            let old_item = std::mem::replace(&mut n.item, item);
            std::mem::swap(&mut n.left, &mut n.right);
            prepend_mut(&mut n.left, old_item);
            n.depth = n.item.depth.max(depth(&n.left)).max(depth(&n.right));
        }
    }
}

fn remove_first_mut(tree: &mut Tree) {
    let Some(root_arc) = tree else {
        return;
    };
    if root_arc.left.is_none() {
        *tree = None;
        return;
    }
    let root = Arc::make_mut(root_arc);
    let left_item = root.left.as_ref().unwrap().item.clone();
    root.item = left_item;
    std::mem::swap(&mut root.left, &mut root.right);
    remove_first_mut(&mut root.right);
    root.depth = root
        .item
        .depth
        .max(depth(&root.left))
        .max(depth(&root.right));
}

type Link = Option<Arc<Heap>>;
struct Heap {
    item: Arc<Item>,
    weight: u64,
    left: Link,
    right: Link,
    depth: usize,
}

fn link_depth(link: &Link) -> usize {
    link.as_ref().map_or(0, |n| n.depth)
}

fn heap_node(item: Arc<Item>, weight: u64, left: Link, right: Link) -> Arc<Heap> {
    let depth = item.depth.max(link_depth(&left)).max(link_depth(&right));
    Arc::new(Heap {
        item,
        weight,
        left,
        right,
        depth,
    })
}

/// A deterministic treap weight (SplitMix64 of the insertion serial).
fn weight(serial: u64) -> u64 {
    let mut z = serial.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

type Before<'f, E> = dyn FnMut(&Item, &Item) -> Result<bool, E> + 'f;

fn insert<E>(
    link: &Link,
    item: Arc<Item>,
    w: u64,
    before: &mut Before<'_, E>,
) -> Result<Arc<Heap>, E> {
    let Some(n) = link else {
        return Ok(heap_node(item, w, None, None));
    };
    if w > n.weight {
        let (left, right) = split(link, &item, before)?;
        return Ok(heap_node(item, w, left, right));
    }
    Ok(if before(&item, &n.item)? {
        let left = insert(&n.left, item, w, before)?;
        heap_node(n.item.clone(), n.weight, Some(left), n.right.clone())
    } else {
        let right = insert(&n.right, item, w, before)?;
        heap_node(n.item.clone(), n.weight, n.left.clone(), Some(right))
    })
}

/// The items before `item` and the items after it.
fn split<E>(link: &Link, item: &Item, before: &mut Before<'_, E>) -> Result<(Link, Link), E> {
    let Some(n) = link else {
        return Ok((None, None));
    };
    Ok(if before(item, &n.item)? {
        let (left, right) = split(&n.left, item, before)?;
        (
            left,
            Some(heap_node(n.item.clone(), n.weight, right, n.right.clone())),
        )
    } else {
        let (left, right) = split(&n.right, item, before)?;
        (
            Some(heap_node(n.item.clone(), n.weight, n.left.clone(), left)),
            right,
        )
    })
}

/// Remove the first (or last) item in priority order.
fn take_end(n: &Arc<Heap>, last: bool) -> (Arc<Item>, Link) {
    let (near, far) = if last {
        (&n.right, &n.left)
    } else {
        (&n.left, &n.right)
    };
    match near {
        None => (n.item.clone(), far.clone()),
        Some(child) => {
            let (item, rest) = take_end(child, last);
            let (left, right) = if last {
                (n.left.clone(), rest)
            } else {
                (rest, n.right.clone())
            };
            (item, Some(heap_node(n.item.clone(), n.weight, left, right)))
        }
    }
}

/// The items of a heap in priority order, without comparisons.
struct InOrder {
    stack: Vec<Arc<Heap>>,
}

impl InOrder {
    fn new(root: &Link) -> Self {
        let mut walk = Self { stack: vec![] };
        walk.descend(root.clone());
        walk
    }
    fn descend(&mut self, mut link: Link) {
        while let Some(n) = link {
            link = n.left.clone();
            self.stack.push(n);
        }
    }
}

impl Iterator for InOrder {
    type Item = V;
    fn next(&mut self) -> Option<V> {
        let n = self.stack.pop()?;
        self.descend(n.right.clone());
        Some(n.item.value.clone())
    }
}

#[derive(Clone)]
pub struct Queue {
    mode: Mode,
    selector: Option<V>,
    selector_depth: usize,
    tree: Tree,
    heap: Link,
    len: usize,
    serial: u64,
}

impl Queue {
    pub(crate) fn empty(op: &str, args: &[V], span: Span) -> Fallible<Self> {
        let mode = match op {
            "Deque.new" | "to_deque" => Mode::Deque,
            "BinaryHeap.min" | "BinaryHeap.min_by_key" | "to_min_heap" | "to_min_heap_by_key" => {
                Mode::Min
            }
            _ => Mode::Max,
        };
        Ok(Self {
            mode,
            selector: args.first().cloned(),
            selector_depth: V::depth(args.iter(), span)?,
            tree: None,
            heap: None,
            len: 0,
            serial: 0,
        })
    }

    pub(crate) fn depth(&self) -> usize {
        self.selector_depth
            .max(depth(&self.tree))
            .max(link_depth(&self.heap))
    }

    pub(crate) fn value(self) -> V {
        let depth = self.depth();
        V::Queue(Arc::new(self), depth)
    }

    pub(crate) fn is_heap(&self) -> bool {
        self.mode != Mode::Deque
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    // A traversal walks the shared treap; it copies nothing.
    pub(crate) fn priority_order(&self) -> impl Iterator<Item = V> + use<> {
        InOrder::new(&self.heap)
    }

    fn get(&self, mut i: usize) -> Option<V> {
        if self.is_heap() {
            return self.priority_order().nth(i);
        }
        let mut tree = &self.tree;
        while let Some(node) = tree {
            if i == 0 {
                return Some(node.item.value.clone());
            }
            tree = if i % 2 == 1 { &node.left } else { &node.right };
            i = (i - 1) / 2;
        }
        None
    }

    pub(crate) fn push_in_place<M: Operations>(
        &mut self,
        vm: &mut M,
        value: V,
        front: bool,
        span: Span,
    ) -> Result<(), M::Error> {
        let key = self
            .selector
            .as_ref()
            .map(|f| vm.apply(f, vec![value.clone()], span))
            .transpose()?;
        let depth = V::depth(std::iter::once(&value), span)?;
        let serial = self
            .serial
            .checked_add(1)
            .ok_or_else(|| Diagnostic::new("SHK-R001", span, "queue insertion counter overflow"))?;
        let item = Arc::new(Item {
            value,
            key,
            serial,
            depth,
        });
        if self.is_heap() {
            let mode = self.mode;
            let mut before = |a: &Item, b: &Item| -> Result<bool, M::Error> {
                let (x, y) = (a.priority(), b.priority());
                let o = if crate::hooks::hooked(x) {
                    crate::hooks::compare(vm, x, y, span)?
                } else {
                    order(x, y)
                };
                let o = if mode == Mode::Max { o.reverse() } else { o };
                Ok(o.then(a.serial.cmp(&b.serial)).is_lt())
            };
            self.heap = Some(insert(&self.heap, item, weight(serial), &mut before)?);
        } else if front {
            prepend_mut(&mut self.tree, item);
        } else {
            append_mut(&mut self.tree, self.len, item);
        }
        self.len += 1;
        self.serial = serial;
        Ok(())
    }

    pub(crate) fn push<M: Operations>(
        &self,
        vm: &mut M,
        value: V,
        front: bool,
        span: Span,
    ) -> Result<Self, M::Error> {
        let mut next = self.clone();
        next.push_in_place(vm, value, front, span)?;
        Ok(next)
    }

    fn pop_mut(&mut self, back: bool) -> Option<V> {
        let len = self.len.checked_sub(1)?;
        let item = if self.is_heap() {
            let (item, rest) = take_end(self.heap.as_ref()?, back);
            self.heap = rest;
            item
        } else if back {
            remove_last_mut(&mut self.tree, len)
        } else {
            let head = self.tree.as_ref()?.item.clone();
            remove_first_mut(&mut self.tree);
            head
        };
        self.len = len;
        Some(match Arc::try_unwrap(item) {
            Ok(i) => i.value,
            Err(arc) => arc.value.clone(),
        })
    }

    fn pop(&self, back: bool) -> Option<(V, Self)> {
        let mut next = self.clone();
        let item = next.pop_mut(back)?;
        Some((item, next))
    }

    pub(crate) fn items(&self) -> Vec<V> {
        fn fill(tree: &Tree, out: &mut [V], i: usize, stride: usize) {
            if let Some(node) = tree {
                out[i] = node.item.value.clone();
                fill(&node.left, out, i + stride, 2 * stride);
                fill(&node.right, out, i + 2 * stride, 2 * stride);
            }
        }
        if self.mode == Mode::Deque {
            let mut out = vec![V::Lit(Literal::Unit); self.len];
            fill(&self.tree, &mut out, 0, 1);
            out
        } else {
            self.priority_order().collect()
        }
    }

    pub(crate) fn method<M: Operations>(
        &self,
        vm: &mut M,
        op: &str,
        mut args: Vec<V>,
        span: Span,
    ) -> Result<V, M::Error> {
        Ok(match op {
            "len" => V::Lit(Literal::Int(self.len as i64)),
            "is_empty" => V::Lit(Literal::Bool(self.len == 0)),
            "peek" | "front" => optional(self.get(0), span)?,
            "back" => optional(self.len.checked_sub(1).and_then(|i| self.get(i)), span)?,
            "get" => optional(
                usize::try_from(args[0].integer())
                    .ok()
                    .and_then(|i| self.get(i)),
                span,
            )?,
            "push" | "push_front" | "push_back" => self
                .push(vm, args.pop().unwrap(), op == "push_front", span)?
                .value(),
            "pop" | "pop_front" | "pop_back" => {
                let pair = self
                    .pop(op == "pop_back")
                    .map(|(item, rest)| V::variant(TUPLE, vec![item, rest.value()], span))
                    .transpose()?;
                optional(pair, span)?
            }
            _ => unreachable!("checked queue method"),
        })
    }
}
