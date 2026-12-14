//! A graph operation owns its heap. Back edges never retain the target.
//! Ordinary Shiki values remain immutable snapshots, including node payloads.
use crate::value::Value;
use shiki_syntax::{Fallible, Literal, Span};
use std::{
    cell::OnceCell,
    rc::{Rc, Weak},
};

const MAX_NODES: usize = 65_536;
const MAX_EDGES: usize = 262_144;

struct Node {
    slot: usize,
    payload: Value,
    edges: OnceCell<Vec<Weak<Node>>>,
}

struct Heap(Vec<Rc<Node>>);

fn index(value: &Value, size: usize) -> Result<usize, &'static str> {
    usize::try_from(value.integer())
        .ok()
        .filter(|&i| i < size)
        .ok_or("graph index out of range")
}

impl Heap {
    fn new(values: &[Value], adjacency: &[Value]) -> Result<Self, &'static str> {
        if values.len() != adjacency.len() {
            return Err("expected one adjacency list per value");
        }
        if values.len() > MAX_NODES {
            return Err("graph node limit exceeded");
        }
        let nodes: Vec<_> = values
            .iter()
            .enumerate()
            .map(|(slot, payload)| {
                Rc::new(Node {
                    slot,
                    payload: payload.clone(),
                    edges: OnceCell::new(),
                })
            })
            .collect();
        let mut remaining = MAX_EDGES;
        for (node, row) in nodes.iter().zip(adjacency) {
            let Value::Array(ids, _) = row else {
                unreachable!("checked adjacency list")
            };
            remaining = remaining
                .checked_sub(ids.len())
                .ok_or("graph edge limit exceeded")?;
            let mut edges = Vec::with_capacity(ids.len());
            for id in ids.iter() {
                edges.push(Rc::downgrade(&nodes[index(id, nodes.len())?]));
            }
            node.edges.get_or_init(|| edges);
        }
        Ok(Self(nodes))
    }

    // Mark each node once. No strong edge escapes this pass, even if a
    // duplicate root, a shared child or a back edge is visited.
    fn collect(mut self, roots: &[Value]) -> Result<Vec<Rc<Node>>, &'static str> {
        if roots.len() > MAX_NODES {
            return Err("graph root limit exceeded");
        }
        let mut live = vec![false; self.0.len()];
        let mut work = Vec::new();
        for id in roots {
            let slot = index(id, self.0.len())?;
            if !std::mem::replace(&mut live[slot], true) {
                work.push(slot);
            }
        }
        while let Some(slot) = work.pop() {
            for edge in self.0[slot].edges.get().unwrap() {
                let target = edge.upgrade().expect("all nodes owned until sweep");
                if !std::mem::replace(&mut live[target.slot], true) {
                    work.push(target.slot);
                }
            }
        }
        self.0.retain(|node| live[node.slot]);
        Ok(self.0)
    }
}

pub fn reachable(values: &[Value], args: &[Value], span: Span) -> Fallible<Value> {
    let [Value::Array(adjacency, _), Value::Array(roots, _)] = args else {
        unreachable!("checked graph operands")
    };
    let result = Heap::new(values, adjacency)
        .and_then(|heap| heap.collect(roots))
        .map(|nodes| nodes.iter().map(|node| node.payload.clone()).collect());
    match result {
        Ok(values) => Value::variant("Ok", vec![Value::array(values, span)?], span),
        Err(message) => Value::variant(
            "Err",
            vec![Value::Lit(Literal::String(message.to_owned().into()))],
            span,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn id(x: i64) -> Value {
        Value::Lit(Literal::Int(x))
    }
    fn row(ids: &[i64]) -> Value {
        Value::array(ids.iter().copied().map(id).collect(), Span::default()).unwrap()
    }

    #[test]
    fn sweep_releases_unrooted_cycles_and_their_payloads() {
        let values = [row(&[10]), row(&[20]), row(&[30]), row(&[40]), row(&[50])];
        let payloads = values.each_ref().map(|value| {
            let Value::Array(crate::array::Buffer::Packed(array), _) = value else {
                unreachable!()
            };
            Arc::downgrade(array)
        });
        // Mutual cycle rooted at 1, isolated mutual cycle, and self-loop.
        let edges = [row(&[1]), row(&[0]), row(&[3]), row(&[2, 1]), row(&[4])];
        let heap = Heap::new(&values, &edges).unwrap();
        let nodes = heap.0.iter().map(Rc::downgrade).collect::<Vec<_>>();
        drop(values);
        let live = heap.collect(&[id(1), id(1)]).unwrap();
        for i in 0..5 {
            assert_eq!(nodes[i].upgrade().is_some(), i < 2);
            assert_eq!(payloads[i].upgrade().is_some(), i < 2);
        }
        drop(live);
        assert!(nodes.iter().all(|w| w.upgrade().is_none()));
        assert!(payloads.iter().all(|w| w.upgrade().is_none()));
    }

    #[test]
    fn deep_ring_does_not_recurse_or_leak_on_failure() {
        let values = vec![id(1); MAX_NODES];
        let edges: Vec<_> = (0..MAX_NODES)
            .map(|i| row(&[((i + 1) % MAX_NODES) as i64]))
            .collect();
        let heap = Heap::new(&values, &edges).unwrap();
        let witness = Rc::downgrade(&heap.0[0]);
        let live = heap.collect(&[id(0)]).unwrap();
        assert_eq!(live.len(), MAX_NODES);
        drop(live);
        assert!(witness.upgrade().is_none());
        assert!(Heap::new(&[id(1)], &[row(&[-1])]).is_err());
        assert!(Heap::new(&[id(1)], &[row(&[i64::MAX])]).is_err());
        assert!(Heap::new(&[id(1)], &[]).is_err());
        assert!(
            Heap::new(&[id(1)], &[row(&[0])])
                .unwrap()
                .collect(&[id(1)])
                .is_err()
        );
        assert!(Heap::new(&[id(1)], &[row(&vec![0; MAX_EDGES + 1])]).is_err());
    }
}
