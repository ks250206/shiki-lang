//! Immutable Braun trees. Each node's left subtree has either as many
//! elements as the right or one more. Odd indices live on the left, even
//! nonzero indices on the right. A push or pop copies O(log n) nodes and
//! shares the rest, even when the previous queue is still live.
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
    // Key functions run once on insertion. Equal priorities are FIFO.
    fn before(&self, other: &Self, mode: Mode) -> bool {
        let cmp = order(
            self.key.as_ref().unwrap_or(&self.value),
            other.key.as_ref().unwrap_or(&other.value),
        );
        let priority = if mode == Mode::Max {
            cmp.reverse()
        } else {
            cmp
        };
        priority.then(self.serial.cmp(&other.serial)).is_lt()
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

fn append_mut(tree: &mut Tree, i: usize, mut item: Arc<Item>, mode: Mode) {
    let Some(root_arc) = tree else {
        debug_assert_eq!(i, 0);
        *tree = Some(branch(item, None, None));
        return;
    };
    let root = Arc::make_mut(root_arc);
    if mode != Mode::Deque && item.before(&root.item, mode) {
        std::mem::swap(&mut item, &mut root.item);
    }
    if i % 2 == 1 {
        append_mut(&mut root.left, i / 2, item, mode);
    } else {
        append_mut(&mut root.right, (i - 1) / 2, item, mode);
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

fn sift_mut(tree: &mut Tree, item: Arc<Item>, mode: Mode) {
    let root = Arc::make_mut(tree.as_mut().unwrap());
    let go_left = if let Some(a) = &root.left {
        a.item.before(&item, mode)
            && root
                .right
                .as_ref()
                .is_none_or(|b| a.item.before(&b.item, mode))
    } else {
        false
    };
    if go_left {
        let a_item = root.left.as_ref().unwrap().item.clone();
        root.item = a_item;
        sift_mut(&mut root.left, item, mode);
    } else if root
        .right
        .as_ref()
        .is_some_and(|b| b.item.before(&item, mode))
    {
        let b_item = root.right.as_ref().unwrap().item.clone();
        root.item = b_item;
        sift_mut(&mut root.right, item, mode);
    } else {
        root.item = item;
    }
    root.depth = root
        .item
        .depth
        .max(depth(&root.left))
        .max(depth(&root.right));
}

#[derive(Clone)]
pub struct Queue {
    mode: Mode,
    selector: Option<V>,
    selector_depth: usize,
    tree: Tree,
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
            len: 0,
            serial: 0,
        })
    }

    pub(crate) fn depth(&self) -> usize {
        self.selector_depth.max(depth(&self.tree))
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

    // Each traversal removes only the requested items from a private copy.
    pub(crate) fn priority_order(&self) -> impl Iterator<Item = V> + use<> {
        let mut heap = self.clone();
        std::iter::from_fn(move || heap.pop_mut(false))
    }

    fn get(&self, mut i: usize) -> Option<V> {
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
        if front {
            prepend_mut(&mut self.tree, item);
        } else {
            append_mut(&mut self.tree, self.len, item, self.mode);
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
        self.tree.as_ref()?;
        let len = self.len - 1;
        let item = if back {
            remove_last_mut(&mut self.tree, len)
        } else if self.mode == Mode::Deque {
            let head = self.tree.as_ref().unwrap().item.clone();
            remove_first_mut(&mut self.tree);
            head
        } else {
            let head = self.tree.as_ref().unwrap().item.clone();
            let tail = remove_last_mut(&mut self.tree, len);
            if self.tree.is_some() {
                sift_mut(&mut self.tree, tail, self.mode);
            }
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
