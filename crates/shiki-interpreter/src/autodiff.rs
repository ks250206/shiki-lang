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

// Forward-over-reverse. Allocated only for a Hessian-vector product.
// Tangents are indexed by value, directional partials by operation.
struct Direction {
    tangent: Vec<f64>,
    partials: Vec<[f64; 2]>,
}

impl Direction {
    fn get(&self, i: usize) -> f64 {
        if i == CONSTANT { 0. } else { self.tangent[i] }
    }
    fn tensor(&self, a: &Data) -> Vec<f64> {
        match &a.nodes {
            Some(ids) => ids.iter().map(|&i| self.get(i)).collect(),
            None => vec![0.; a.values.len()],
        }
    }
}

struct Tape {
    direction: Option<Direction>,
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

fn record(
    value: f64,
    edges: [Edge; 2],
    differentiate: impl FnOnce(f64, f64, f64) -> [f64; 2],
) -> V {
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
        if let Some(d) = &mut tape.direction {
            let [a, b] = edges;
            let (da, db) = (d.get(a.index), d.get(b.index));
            let dy = a.partial * da + b.partial * db;
            d.tangent.push(dy);
            d.partials.push(differentiate(da, db, dy));
        }
        tape.ops.push(Op::Scalar(edges));
        V::Tracked(value, index)
    })
}

pub(super) fn unary(y: f64, index: usize, partial: f64) -> V {
    record(y, [Edge { index, partial }, NONE], |_, _, _| [0.; 2])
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
    record(
        y,
        [
            Edge {
                index: *index,
                partial,
            },
            NONE,
        ],
        |dx, _, dy| {
            let dp = match op {
                "sin" | "cos" => -y * dx,
                "abs" => 0.,
                "sqrt" => -partial * (dy / y),
                "exp" => dy,
                "ln" => -dy / x,
                "tanh" => -2. * y * dy,
                _ => unreachable!(),
            };
            [dp, 0.]
        },
    )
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
    record(y, [edge(lhs, da), edge(rhs, db)], |u, v, dy| match op {
        "*" => [v, u],
        "/" => [-(v / b) / b, -(dy + db * v) / b],
        _ => [0.; 2],
    })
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
        if tape.error.is_some() {
            return None;
        }
        let count = dims[0] * dims[2];
        let saved = a.values.len() + b.values.len();
        if tape.outputs + count > MAX_OPS || tape.saved + saved > 1_048_576 {
            tape.error.get_or_insert("gradient tape limit exceeded");
            return None;
        }
        let start = tape.inputs + tape.outputs;
        tape.outputs += count;
        tape.saved += saved;
        if let Some(d) = &mut tape.direction {
            // D(AB) = (DA)B + A(DB), without materializing a Jacobian.
            let Numeric::Tensor(dt, _) = a.spec else {
                unreachable!()
            };
            let left = science::matmul(dt, &d.tensor(a), &b.values, dims);
            let right = science::matmul(dt, &a.values, &d.tensor(b), dims);
            match (left, right) {
                (Ok(u), Ok(v)) => d.tangent.extend(u.into_iter().zip(v).map(|(x, y)| x + y)),
                (Err(e), _) | (_, Err(e)) => {
                    tape.error.get_or_insert(e);
                    return None;
                }
            }
            d.partials.push([0.; 2]);
        }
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
    fn dtype(&self) -> shiki_syntax::Dtype {
        let Numeric::Tensor(dt, _) = self.left.spec else {
            unreachable!()
        };
        dt
    }

    fn backward(&self, adjoints: &mut [Option<f64>], start: usize) -> Result<(), &'static str> {
        let [m, _, n] = self.dims;
        let (parents, rest) = adjoints.split_at_mut(start);
        self.pullback(
            parents,
            &rest[..m * n],
            &self.left.values,
            &self.right.values,
        )
    }

    fn directional_pullback(
        &self,
        parents: &mut [Option<f64>],
        incoming: &[Option<f64>],
        d: &Direction,
    ) -> Result<(), &'static str> {
        if incoming.iter().all(Option::is_none) {
            return Ok(());
        }
        // An unused row or column can contain a singular tangent such as
        // D sqrt(0). Zero it before the dense multiply to avoid 0 * infinity.
        // Some(0) still denotes a reachable path and must not be masked.
        let [_, k, n] = self.dims;
        let mut a = d.tensor(&self.left);
        let mut b = d.tensor(&self.right);
        for (row, values) in incoming.chunks_exact(n).enumerate() {
            if values.iter().all(Option::is_none) {
                a[row * k..(row + 1) * k].fill(0.);
            }
        }
        for col in 0..n {
            if incoming[col..].iter().step_by(n).all(Option::is_none) {
                for value in b[col..].iter_mut().step_by(n) {
                    *value = 0.;
                }
            }
        }
        self.pullback(parents, incoming, &a, &b)
    }

    fn pullback(
        &self,
        parents: &mut [Option<f64>],
        incoming: &[Option<f64>],
        a: &[f64],
        b: &[f64],
    ) -> Result<(), &'static str> {
        let [m, k, n] = self.dims;
        if incoming.iter().all(Option::is_none) {
            return Ok(());
        }
        let g: Vec<_> = incoming.iter().map(|x| x.unwrap_or(0.)).collect();
        // For C = A B, dA = dC Bᵀ, dB = Aᵀ dC. Skip unreachable rows and
        // columns so unrelated singular scalar derivatives stay disconnected.
        if let Some(ids) = &self.left.nodes {
            let bt = science::transpose(b, k, n);
            let da = science::matmul(self.dtype(), &g, &bt, [m, n, k])?;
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
            let at = science::transpose(a, m, k);
            let db = science::matmul(self.dtype(), &at, &g, [k, m, n])?;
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
        let mut second = self.direction.as_ref().map(|_| {
            let mut h = vec![None; adjoints.len()];
            h[*root] = Some(0.);
            h
        });
        let mut end = adjoints.len();
        for (i, op) in self.ops.iter().enumerate().rev() {
            let next = end;
            let edges = match op {
                Op::Product(p) => {
                    end -= p.dims[0] * p.dims[2];
                    if let (Some(h), Some(d)) = (&mut second, &self.direction) {
                        // D(G Bᵀ) = (DG) Bᵀ + G (DB)ᵀ, similarly for Aᵀ G.
                        p.backward(h, end)?;
                        p.directional_pullback(&mut h[..end], &adjoints[end..next], d)?;
                    }
                    p.backward(&mut adjoints, end)?;
                    continue;
                }
                Op::Scalar(edges) => edges,
            };
            end -= 1;
            let Some(dy) = adjoints[end] else {
                continue;
            };
            for (j, edge) in edges.iter().enumerate() {
                if edge.index == CONSTANT {
                    continue;
                }
                if !edge.partial.is_finite() {
                    return Err("undefined or non-finite local derivative");
                }
                if let (Some(h), Some(d)) = (&mut second, &self.direction) {
                    let delta = h[end].unwrap_or(0.) * edge.partial + dy * d.partials[i][j];
                    accumulate(h, edge.index, delta)?;
                }
                accumulate(&mut adjoints, edge.index, dy * edge.partial)?;
            }
        }
        Ok(second.as_ref().unwrap_or(&adjoints)[..self.inputs]
            .iter()
            .map(|v| v.unwrap_or(0.))
            .collect())
    }
}

pub(super) fn differentiate<M: Operations>(
    vm: &mut M,
    base: &V,
    args: &[V],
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
    let direction = if op == "hvp" || op == "second_derivative" {
        let tangent = match args.get(1) {
            None => vec![1.],
            Some(V::Data(t)) => t.values.clone(),
            Some(V::Array(xs, _)) => {
                if xs.len() != len {
                    return bad("direction length mismatch");
                }
                xs.iter().map(|v| v.float().unwrap()).collect()
            }
            Some(x) => vec![x.float().unwrap()],
        };
        if !tangent.iter().all(|x| x.is_finite()) {
            return bad(NONFINITE);
        }
        Some(Direction {
            tangent,
            partials: vec![],
        })
    } else {
        None
    };
    ACTIVE.set(Some(Tape {
        direction,
        inputs: len,
        outputs: 0,
        saved: 0,
        ops: vec![],
        error: None,
    }));
    let _scope = Scope;
    let output = vm.apply(&args[0], vec![point], span)?;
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
    let result = if op != "value_and_grad" {
        grad
    } else {
        V::variant(TUPLE, vec![float(output.float().unwrap()), grad], span)?
    };
    Ok(V::variant("Ok", vec![result], span)?)
}
