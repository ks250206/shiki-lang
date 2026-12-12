//! Reverse-mode differentiation of a single, synchronous, pure callback.
//! Leaves occupy 0..inputs, followed by operations in evaluation order.
//! Value copies share an index. The tape holds no Values or back references.
use crate::{operations::Operations, value::Value as V};
use shiki_syntax::{Literal, Span, TUPLE};
use std::cell::RefCell;

const MAX_INPUTS: usize = 65_536;
const MAX_OPS: usize = 262_144;
const CONSTANT: usize = usize::MAX;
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

struct Tape {
    inputs: usize,
    ops: Vec<[Edge; 2]>,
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
        if tape.ops.len() >= MAX_OPS {
            tape.error.get_or_insert("gradient tape limit exceeded");
        }
        if tape.error.is_some() {
            return float(value);
        }
        let index = tape.inputs + tape.ops.len();
        tape.ops.push(edges);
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
        let mut adjoints = vec![None; self.inputs + self.ops.len()];
        adjoints[*root] = Some(1.);
        for (i, edges) in self.ops.iter().enumerate().rev() {
            let Some(dy) = adjoints[self.inputs + i] else {
                continue;
            };
            for edge in edges {
                if edge.index == CONSTANT {
                    continue;
                }
                if !edge.partial.is_finite() {
                    return Err("undefined or non-finite local derivative");
                }
                let dx = adjoints[edge.index].get_or_insert(0.);
                *dx += dy * edge.partial;
                if !dx.is_finite() {
                    return Err(NONFINITE);
                }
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
    let inputs = match base {
        V::Array(xs, _) => xs.as_ref(),
        _ => std::slice::from_ref(base),
    };
    if inputs.len() > MAX_INPUTS {
        return bad("gradient input exceeds 65536 elements");
    }
    if !inputs.iter().all(|v| v.float().unwrap().is_finite()) {
        return bad(NONFINITE);
    }
    let array = matches!(base, V::Array(..));
    let point = if array {
        V::array(
            inputs
                .iter()
                .enumerate()
                .map(|(i, v)| V::Tracked(v.float().unwrap(), i))
                .collect(),
            span,
        )?
    } else {
        V::Tracked(base.float().unwrap(), 0)
    };
    ACTIVE.set(Some(Tape {
        inputs: inputs.len(),
        ops: vec![],
        error: None,
    }));
    let _scope = Scope;
    let output = vm.apply(loss, vec![point], span)?;
    let gradient = match ACTIVE.with_borrow(|slot| slot.as_ref().unwrap().backward(&output)) {
        Ok(g) => g,
        Err(error) => return bad(error),
    };
    let grad = if array {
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
