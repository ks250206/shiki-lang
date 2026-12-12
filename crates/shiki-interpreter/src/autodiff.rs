//! Reverse-mode differentiation of a single, synchronous, pure callback.
//! Leaves occupy 0..inputs, followed by operations in evaluation order.
//! Value copies share an index. The tape holds no Values or back references.
use crate::science::{self, Data};
use crate::{operations::Operations, value::Value as V};
use shiki_syntax::{Literal, Numeric, Span, TUPLE};
use std::cell::RefCell;

const MAX_INPUTS: usize = 65_536;
const MAX_OPS: usize = 262_144;
pub(super) const CONSTANT: usize = usize::MAX;
const NONFINITE: &str = "non-finite value or derivative";
const NESTED: &str = "nested differentiation is not supported";

#[derive(Clone, Copy)]
struct Edge {
    index: usize,
    partial: f64,
}
const NONE: Edge = Edge {
    index: CONSTANT,
    partial: 0.,
};

enum Op {
    Scalar([Edge; 2]),
    Product(Box<Product>),
}

struct Product {
    left: Data,
    right: Data,
    dims: [usize; 3],
}

struct Tape {
    inputs: usize,
    ops: Vec<Op>,
    outputs: usize,
    saved: usize,
    error: Option<&'static str>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Tape>> = const { RefCell::new(None) };
}

// Never hold a RefCell borrow across a callback. Cleanup also runs on traps.
struct Scope;

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.set(None);
    }
}

fn reject(message: &'static str) {
    ACTIVE.with_borrow_mut(|slot| {
        slot.as_mut()
            .expect("active derivative")
            .error
            .get_or_insert(message);
    });
}

pub(super) fn unsupported() {
    reject("unsupported operation on a differentiated F64; use stop_gradient() to detach");
}

fn float(x: f64) -> V {
    V::Lit(Literal::Float(x))
}

fn record(value: f64, edges: [Edge; 2]) -> V {
    ACTIVE.with_borrow_mut(|slot| {
        let tape = slot.as_mut().expect("active derivative");
        if !value.is_finite() {
            tape.error.get_or_insert(NONFINITE);
        }
        if tape.outputs >= MAX_OPS {
            tape.error.get_or_insert("gradient tape limit exceeded");
        }
        if tape.error.is_some() {
            return float(value);
        }
        let index = tape.inputs + tape.outputs;
        tape.outputs += 1;
        tape.ops.push(Op::Scalar(edges));
        V::Tracked(value, index)
    })
}

pub(super) fn unary(y: f64, index: usize, partial: f64) -> V {
    record(y, [Edge { index, partial }, NONE])
}

pub(super) fn function(op: &str, v: &V) -> V {
    let x = v.float().unwrap();
    let y = match op {
        "stop_gradient" => return float(x),
        "sin" => x.sin(),
        "cos" => x.cos(),
        "abs" => x.abs(),
        "sqrt" => x.sqrt(),
        "exp" => x.exp(),
        "ln" => x.ln(),
        "tanh" => x.tanh(),
        _ => unreachable!("checked F64 method"),
    };
    let V::Tracked(_, index) = v else {
        return float(y);
    };
    let partial = match op {
        "sin" => x.cos(),
        "cos" => -x.sin(),
        "abs" if x == 0. => f64::NAN,
        "abs" => x.signum(),
        "sqrt" => 0.5 / y,
        "exp" => y,
        "ln" => 1. / x,
        "tanh" => {
            // 1 - tanh(x)^2 rounds to zero prematurely for large |x|.
            let t = (-2. * x.abs()).exp();
            4. * t / ((1. + t) * (1. + t))
        }
        _ => unreachable!(),
    };
    unary(y, *index, partial)
}

pub(super) fn binary(op: &str, lhs: &V, rhs: &V) -> V {
    let (a, b) = (lhs.float().unwrap(), rhs.float().unwrap());
    let y = match op {
        "+" => a + b,
        "-" => a - b,
        "*" => a * b,
        "/" => a / b,
        "%" => a % b,
        _ => unreachable!("checked float operator"),
    };
    if !matches!(lhs, V::Tracked(..)) && !matches!(rhs, V::Tracked(..)) {
        return float(y);
    }
    let (da, db) = match op {
        "+" => (1., 1.),
        "-" => (1., -1.),
        "*" => (b, a),
        "/" => (1. / b, -y / b),
        _ => {
            unsupported();
            return float(y);
        }
    };
    let edge = |v: &V, partial| match v {
        V::Tracked(_, index) => Edge {
            index: *index,
            partial,
        },
        _ => NONE,
    };
    record(y, [edge(lhs, da), edge(rhs, db)])
}

pub(super) fn node(v: &V) -> usize {
    match v {
        V::Tracked(_, i) => *i,
        _ => CONSTANT,
    }
}

pub(super) fn check_tensor(values: &[f64]) {
    if !values.iter().all(|x| x.is_finite()) {
        reject(NONFINITE);
    }
}

// Reserve one index per output, but record a single matrix operation.
// The separate bound on saved operands covers tall, narrow products.
pub(super) fn product(a: &Data, b: &Data, dims: [usize; 3]) -> Option<Vec<usize>> {
    if a.nodes.is_none() && b.nodes.is_none() {
        return None;
    }
    ACTIVE.with_borrow_mut(|slot| {
        let tape = slot.as_mut().unwrap();
        let count = dims[0] * dims[2];
        let saved = a.values.len() + b.values.len();
        if tape.outputs + count > MAX_OPS || tape.saved + saved > 1_048_576 {
            tape.error.get_or_insert("gradient tape limit exceeded");
            return None;
        }
        let start = tape.inputs + tape.outputs;
        tape.outputs += count;
        tape.saved += saved;
        tape.ops.push(Op::Product(Box::new(Product {
            left: a.clone(),
            right: b.clone(),
            dims,
        })));
        Some((start..start + count).collect())
    })
}

fn accumulate(adjoints: &mut [Option<f64>], index: usize, delta: f64) -> Result<(), &'static str> {
    if index != CONSTANT {
        let dx = adjoints[index].get_or_insert(0.);
        *dx += delta;
        if !dx.is_finite() {
            return Err(NONFINITE);
        }
    }
    Ok(())
}

impl Product {
    fn backward(&self, adjoints: &mut [Option<f64>], start: usize) -> Result<(), &'static str> {
        let [m, k, n] = self.dims;
        let (parents, rest) = adjoints.split_at_mut(start);
        let incoming = &rest[..m * n];
        if incoming.iter().all(Option::is_none) {
            return Ok(());
        }
        let g: Vec<_> = incoming.iter().map(|x| x.unwrap_or(0.)).collect();
        // For C = A B, dA = dC Bᵀ, dB = Aᵀ dC. Skip unreachable rows and
        // columns so unrelated singular scalar derivatives stay disconnected.
        if let Some(ids) = &self.left.nodes {
            let bt = science::transpose(&self.right.values, k, n);
            let da = science::matmul(&g, &bt, [m, n, k])?;
            for row in 0..m {
                if incoming[row * n..(row + 1) * n].iter().any(Option::is_some) {
                    for col in 0..k {
                        let i = row * k + col;
                        accumulate(parents, ids[i], da[i])?;
                    }
                }
            }
        }
        if let Some(ids) = &self.right.nodes {
            let at = science::transpose(&self.left.values, m, k);
            let db = science::matmul(&at, &g, [k, m, n])?;
            for col in 0..n {
                if incoming[col..].iter().step_by(n).any(Option::is_some) {
                    for row in 0..k {
                        let i = row * n + col;
                        accumulate(parents, ids[i], db[i])?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl Tape {
    fn backward(&self, result: &V) -> Result<Vec<f64>, &'static str> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if !result.float().unwrap().is_finite() {
            return Err(NONFINITE);
        }
        let V::Tracked(_, root) = result else {
            return Ok(vec![0.; self.inputs]);
        };
        // None is unreachable, distinct from a reachable cotangent of zero.
        // A disconnected sqrt(0) must not pollute an unrelated derivative.
        let mut adjoints = vec![None; self.inputs + self.outputs];
        adjoints[*root] = Some(1.);
        let mut end = adjoints.len();
        for op in self.ops.iter().rev() {
            let edges = match op {
                Op::Product(p) => {
                    end -= p.dims[0] * p.dims[2];
                    p.backward(&mut adjoints, end)?;
                    continue;
                }
                Op::Scalar(edges) => edges,
            };
            end -= 1;
            let Some(dy) = adjoints[end] else {
                continue;
            };
            for edge in edges {
                if edge.index == CONSTANT {
                    continue;
                }
                if !edge.partial.is_finite() {
                    return Err("undefined or non-finite local derivative");
                }
                accumulate(&mut adjoints, edge.index, dy * edge.partial)?;
            }
        }
        Ok(adjoints[..self.inputs]
            .iter()
            .map(|v| v.unwrap_or(0.))
            .collect())
    }
}

pub(super) fn differentiate<M: Operations>(
    vm: &mut M,
    base: &V,
    loss: &V,
    op: &str,
    span: Span,
) -> Result<V, M::Error> {
    let bad = |message: &str| -> Result<V, M::Error> {
        Ok(V::variant(
            "Err",
            vec![V::Lit(Literal::String(message.into()))],
            span,
        )?)
    };
    if ACTIVE.with_borrow(Option::is_some) {
        reject(NESTED);
        return bad(NESTED);
    }
    let len = match base {
        V::Array(xs, _) => xs.len(),
        V::Data(t) => t.values.len(),
        _ => 1,
    };
    if len > MAX_INPUTS {
        return bad("gradient input exceeds 65536 elements");
    }
    let point = match base {
        V::Data(t) => {
            if !t.values.iter().all(|x| x.is_finite()) {
                return bad(NONFINITE);
            }
            science::tracked(t.spec.clone(), t.values.clone(), Some((0..len).collect()))
        }
        V::Array(xs, _) => {
            if !xs.iter().all(|v| v.float().unwrap().is_finite()) {
                return bad(NONFINITE);
            }
            V::array(
                xs.iter()
                    .enumerate()
                    .map(|(i, v)| V::Tracked(v.float().unwrap(), i))
                    .collect(),
                span,
            )?
        }
        _ => {
            let x = base.float().unwrap();
            if !x.is_finite() {
                return bad(NONFINITE);
            }
            V::Tracked(x, 0)
        }
    };
    ACTIVE.set(Some(Tape {
        inputs: len,
        outputs: 0,
        saved: 0,
        ops: vec![],
        error: None,
    }));
    let _scope = Scope;
    let output = vm.apply(loss, vec![point], span)?;
    let gradient = match ACTIVE.with_borrow(|slot| slot.as_ref().unwrap().backward(&output)) {
        Ok(g) => g,
        Err(error) => return bad(error),
    };
    let grad = if let V::Data(t) = base {
        let Numeric::Tensor(dtype, _) = t.spec else {
            unreachable!()
        };
        if !gradient
            .iter()
            .all(|&x| science::round(dtype, x).is_finite())
        {
            return bad(NONFINITE);
        }
        science::tracked(t.spec.clone(), gradient, None)
    } else if matches!(base, V::Array(..)) {
        V::array(gradient.into_iter().map(float).collect(), span)?
    } else {
        float(gradient[0])
    };
    let result = if op == "grad" {
        grad
    } else {
        V::variant(TUPLE, vec![float(output.float().unwrap()), grad], span)?
    };
    Ok(V::variant("Ok", vec![result], span)?)
}
