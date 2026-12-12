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

fn append(tree: &Tree, i: usize, mut item: Arc<Item>, mode: Mode) -> Arc<Node> {
    let Some(root) = tree else {
        debug_assert_eq!(i, 0);
        return branch(item, None, None);
    };
    let mut head = root.item.clone();
    if mode != Mode::Deque && item.before(&head, mode) {
        std::mem::swap(&mut item, &mut head);
    }
    if i % 2 == 1 {
        branch(
            head,
            Some(append(&root.left, i / 2, item, mode)),
            root.right.clone(),
        )
    } else {
        branch(
            head,
            root.left.clone(),
            Some(append(&root.right, (i - 1) / 2, item, mode)),
        )
    }
}

fn remove_last(root: &Node, i: usize) -> (Arc<Item>, Tree) {
    if i == 0 {
        (root.item.clone(), None)
    } else if i % 2 == 1 {
        let (item, left) = remove_last(root.left.as_deref().unwrap(), i / 2);
        (
            item,
            Some(branch(root.item.clone(), left, root.right.clone())),
        )
    } else {
        let (item, right) = remove_last(root.right.as_deref().unwrap(), (i - 1) / 2);
        (
            item,
            Some(branch(root.item.clone(), root.left.clone(), right)),
        )
    }
}

// Incrementing all indices exchanges the odd and even subtrees. Only
// the old even side (plus the old head) needs to be rebuilt.
fn prepend(tree: &Tree, item: Arc<Item>) -> Arc<Node> {
    match tree {
        None => branch(item, None, None),
        Some(n) => branch(
            item,
            Some(prepend(&n.right, n.item.clone())),
            n.left.clone(),
        ),
    }
}

fn remove_first(root: &Node) -> Tree {
    root.left
        .as_ref()
        .map(|left| branch(left.item.clone(), root.right.clone(), remove_first(left)))
}

fn sift(root: &Node, item: Arc<Item>, mode: Mode) -> Arc<Node> {
    let (left, right) = (&root.left, &root.right);
    if let Some(a) = left
        && a.item.before(&item, mode)
        && right.as_ref().is_none_or(|b| a.item.before(&b.item, mode))
    {
        branch(a.item.clone(), Some(sift(a, item, mode)), right.clone())
    } else if let Some(b) = right
        && b.item.before(&item, mode)
    {
        branch(b.item.clone(), left.clone(), Some(sift(b, item, mode)))
    } else {
        branch(item, left.clone(), right.clone())
    }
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

    pub(crate) fn value(self) -> V {
        let depth = self.selector_depth.max(depth(&self.tree));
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
        std::iter::from_fn(move || {
            let (value, next) = heap.pop(false)?;
            heap = next;
            Some(value)
        })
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

    pub(crate) fn push<M: Operations>(
        &self,
        vm: &mut M,
        value: V,
        front: bool,
        span: Span,
    ) -> Result<Self, M::Error> {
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
        let tree = if front {
            prepend(&self.tree, item)
        } else {
            append(&self.tree, self.len, item, self.mode)
        };
        Ok(Self {
            tree: Some(tree),
            len: self.len + 1,
            serial,
            ..self.clone()
        })
    }

    fn pop(&self, back: bool) -> Option<(V, Self)> {
        let root = self.tree.as_ref()?;
        let len = self.len - 1;
        let (item, tree) = if back {
            remove_last(root, len)
        } else if self.mode == Mode::Deque {
            (root.item.clone(), remove_first(root))
        } else {
            let (tail, rest) = remove_last(root, len);
            (root.item.clone(), rest.map(|n| sift(&n, tail, self.mode)))
        };
        Some((
            item.value.clone(),
            Self {
                tree,
                len,
                ..self.clone()
            },
        ))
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
