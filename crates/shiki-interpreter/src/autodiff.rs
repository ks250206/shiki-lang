//! Reverse-mode differentiation of synchronous, pure callbacks.
//! Leaves occupy 0..inputs, followed by operations in evaluation order.
//! Value copies share an index. The tape holds no Values or back references.
use crate::science::{self, Data};
use crate::tensor::{self, Kernel};
use crate::{operations::Operations, value::Value as V};
use shiki_syntax::{Fallible, Literal, Numeric, Span, TUPLE};
use std::cell::RefCell;

const MAX_INPUTS: usize = 65_536;
const MAX_OPS: usize = 262_144;
pub(super) const CONSTANT: usize = usize::MAX;
const NONFINITE: &str = "non-finite value or derivative";
const NESTED: &str = "differentiation is limited to second order";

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
    Layer(Box<Layer>),
    Rfft(Box<Rfft>),
    Nested(Box<Nested>),
}

struct Rfft {
    inputs: Vec<usize>,
    n: usize,
    bins: usize,
}

impl Rfft {
    fn out_count(&self) -> usize {
        self.bins * 2
    }

    fn tangent(&self, d: &Direction) -> Result<Vec<f64>, &'static str> {
        let mut buf: Vec<(f64, f64)> = self.inputs.iter().map(|&i| (d.get(i), 0.0)).collect();
        science::fft_transform(&mut buf, false);
        let mut out = Vec::with_capacity(self.bins * 2);
        for (k, &(re, im)) in buf.iter().take(self.bins).enumerate() {
            let im = if k == 0 || (self.n.is_multiple_of(2) && k == self.n / 2) {
                0.0
            } else {
                im
            };
            if !re.is_finite() || !im.is_finite() {
                return Err(NONFINITE);
            }
            out.push(re);
            out.push(im);
        }
        Ok(out)
    }

    fn backward(&self, adjoints: &mut [Option<f64>], start: usize) -> Result<(), &'static str> {
        let out_slice = &adjoints[start..start + self.bins * 2];
        if out_slice.iter().all(Option::is_none) {
            return Ok(());
        }
        let mut buf = vec![(0.0, 0.0); self.n];
        for k in 0..self.bins {
            let re = out_slice[k * 2].unwrap_or(0.0);
            let im = if k == 0 || (self.n.is_multiple_of(2) && k == self.n / 2) {
                0.0
            } else {
                out_slice[k * 2 + 1].unwrap_or(0.0)
            };
            buf[k] = (re, im);
        }
        science::fft_transform(&mut buf, true);
        let scale = self.n as f64;
        for (j, &node) in self.inputs.iter().enumerate() {
            if node != CONSTANT {
                accumulate(adjoints, node, buf[j].0 * scale)?;
            }
        }
        Ok(())
    }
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
    curves: Option<Vec<[[f64; 2]; 2]>>,
    inputs: usize,
    ops: Vec<Op>,
    outputs: usize,
    saved: usize,
    error: Option<&'static str>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Tape>> = const { RefCell::new(None) };
}

/// Whether a derivative is being recorded, so values may be tracked.
pub(crate) fn active() -> bool {
    ACTIVE.with_borrow(Option::is_some)
}

// Never hold a RefCell borrow across a callback. Cleanup also runs on traps.
struct Scope(Option<Tape>);

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.set(self.0.take());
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

fn record(value: f64, edges: [Edge; 2], differentiate: impl Fn(f64, f64, f64) -> [f64; 2]) -> V {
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
        if let Some(curves) = &mut tape.curves {
            curves.push([
                differentiate(1., 0., edges[0].partial),
                differentiate(0., 1., edges[1].partial),
            ]);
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
        "sin" => crate::fmath::sin(x),
        "cos" => crate::fmath::cos(x),
        "abs" => x.abs(),
        "sqrt" => x.sqrt(),
        "exp" => crate::fmath::exp(x),
        "ln" => crate::fmath::log(x),
        "tanh" => crate::fmath::tanh(x),
        "tan" => crate::fmath::tan(x),
        "asin" => crate::fmath::asin(x),
        "acos" => crate::fmath::acos(x),
        "atan" => crate::fmath::atan(x),
        "sinh" => crate::fmath::sinh(x),
        "cosh" => crate::fmath::cosh(x),
        "log2" => crate::fmath::log2(x),
        "log10" => crate::fmath::log10(x),
        _ => unreachable!("checked F64 method"),
    };
    let V::Tracked(_, index) = v else {
        return float(if op == "sqrt" && y.is_nan() {
            f64::from_bits(0x7ff8_0000_0000_0000)
        } else {
            y
        });
    };
    let partial = match op {
        "sin" => crate::fmath::cos(x),
        "cos" => -crate::fmath::sin(x),
        "abs" if x == 0. => f64::NAN,
        "abs" => x.signum(),
        "sqrt" => 0.5 / y,
        "exp" => y,
        "ln" => 1. / x,
        "tanh" => {
            // 1 - tanh(x)^2 rounds to zero prematurely for large |x|.
            let t = crate::fmath::exp(-2. * x.abs());
            4. * t / ((1. + t) * (1. + t))
        }
        "tan" => 1. + y * y,
        "asin" => 1. / (1. - x * x).sqrt(),
        "acos" => -1. / (1. - x * x).sqrt(),
        "atan" => 1. / (1. + x * x),
        "sinh" => crate::fmath::cosh(x),
        "cosh" => crate::fmath::sinh(x),
        "log2" => 1. / (x * std::f64::consts::LN_2),
        "log10" => 1. / (x * std::f64::consts::LN_10),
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
            // Directional derivative of `partial`, where dy = partial * dx.
            let dp = match op {
                "sin" | "cos" => -y * dx,
                "abs" => 0.,
                "sqrt" => -partial * (dy / y),
                "exp" => dy,
                "ln" => -dy / x,
                "tanh" => -2. * y * dy,
                "tan" => 2. * y * dy,
                "asin" | "acos" => x * partial * partial * partial * dx,
                "atan" => -2. * x * partial * partial * dx,
                "sinh" | "cosh" => y * dx,
                "log2" | "log10" => -partial * dx / x,
                _ => unreachable!(),
            };
            [dp, 0.]
        },
    )
}

/// `x.powi(n)` with an integer exponent that is never differentiated.
pub(super) fn powi(v: &V, n: i64) -> V {
    let x = v.float().unwrap();
    let y = crate::basics::powi(x, n);
    let V::Tracked(_, index) = v else {
        return float(y);
    };
    if n == 0 {
        return float(y);
    }
    let k = n as f64;
    // For negative n, n - 1 and n - 2 need not fit in i64. For positive
    // powers evaluate the lowered exponents directly, including at x = 0.
    let (partial, curvature) = if n < 0 {
        let partial = k * y / x;
        (partial, (k - 1.) * partial / x)
    } else if n == 1 {
        (1., 0.)
    } else {
        (
            k * crate::basics::powi(x, n - 1),
            k * (k - 1.) * crate::basics::powi(x, n - 2),
        )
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
        move |dx, _, _| [curvature * dx, 0.],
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
        "**" | "pow" => crate::fmath::pow(a, b),
        "atan2" => crate::fmath::atan2(a, b),
        "hypot" => crate::fmath::hypot(a, b),
        _ => unreachable!("checked float operator"),
    };
    let y = if matches!(op, "+" | "-" | "*" | "/" | "%") && y.is_nan() {
        f64::from_bits(0x7ff8_0000_0000_0000)
    } else {
        y
    };
    let (ta, tb) = (matches!(lhs, V::Tracked(..)), matches!(rhs, V::Tracked(..)));
    if !ta && !tb {
        return float(y);
    }
    let edge = |v: &V, partial| match v {
        V::Tracked(_, index) => Edge {
            index: *index,
            partial,
        },
        _ => NONE,
    };
    if op == "/" {
        // Differentiate the quotient directionally. Squaring the denominator
        // can underflow even when both the slope and curvature are finite.
        let db = -y / b;
        return record(y, [edge(lhs, 1. / b), edge(rhs, db)], |_, v, dy| {
            [
                if ta && tb { -(v / b) / b } else { 0. },
                if tb { -(dy + db * v) / b } else { 0. },
            ]
        });
    }
    // First partials, then the symmetric Hessian [[aa, ab], [ab, bb]].
    // Terms for an untracked operand stay zero, so a constant base or
    // exponent outside the real domain does not poison the tape.
    let (da, db, aa, ab, bb) = match op {
        "+" => (1., 1., 0., 0., 0.),
        "-" => (1., -1., 0., 0., 0.),
        "*" => (b, a, 0., 1., 0.),
        "**" | "pow" => {
            // Do not evaluate 0 * 0^(-1) for constant powers at the origin.
            if !tb && b == 0. {
                return float(y);
            }
            if !tb && b == 1. {
                return lhs.clone();
            }
            let lna = if tb { crate::fmath::log(a) } else { 0. };
            let pa = if ta {
                b * crate::fmath::pow(a, b - 1.)
            } else {
                0.
            };
            let aa = if ta {
                b * (b - 1.) * crate::fmath::pow(a, b - 2.)
            } else {
                0.
            };
            let ab = if ta && tb {
                crate::fmath::pow(a, b - 1.) * (1. + b * lna)
            } else {
                0.
            };
            (pa, y * lna, aa, ab, y * lna * lna)
        }
        "atan2" => {
            let scale = a.abs().max(b.abs());
            let (x, z) = (a / scale, b / scale);
            let r = x * x + z * z;
            let (da, db) = (z / r / scale, -x / r / scale);
            (
                da,
                db,
                2. * da * db,
                (x * x - z * z) / (r * r) / scale / scale,
                -2. * da * db,
            )
        }
        "hypot" => {
            let (da, db) = (a / y, b / y);
            (da, db, db * db / y, -da * db / y, da * da / y)
        }
        _ => {
            unsupported();
            return float(y);
        }
    };
    let (da, db) = (if ta { da } else { 0. }, if tb { db } else { 0. });
    let ab = if ta && tb { ab } else { 0. };
    record(y, [edge(lhs, da), edge(rhs, db)], move |u, v, _| {
        let (u, v) = (if ta { u } else { 0. }, if tb { v } else { 0. });
        [
            if ta { aa * u + ab * v } else { 0. },
            if tb { ab * u + bb * v } else { 0. },
        ]
    })
}

pub(super) fn node(v: &V) -> usize {
    match v {
        V::Tracked(_, i) => *i,
        _ => CONSTANT,
    }
}

pub(super) fn rfft(inputs: Vec<usize>, values: &[f64]) -> Option<Vec<(f64, f64, usize, usize)>> {
    let n = values.len();
    let bins = n / 2 + 1;
    let mut buf: Vec<(f64, f64)> = values.iter().map(|&x| (x, 0.0)).collect();
    science::fft_transform(&mut buf, false);
    if buf.iter().any(|(a, b)| !a.is_finite() || !b.is_finite()) {
        return None;
    }
    buf.truncate(bins);
    buf[0].1 = 0.0;
    if n.is_multiple_of(2) {
        buf[n / 2].1 = 0.0;
    }
    let out_count = bins * 2;
    let start = ACTIVE.with_borrow_mut(|slot| {
        let tape = slot.as_mut().expect("active derivative");
        if tape.outputs + out_count > MAX_OPS {
            tape.error.get_or_insert("gradient tape limit exceeded");
        }
        if tape.error.is_some() {
            return None;
        }
        let start = tape.inputs + tape.outputs;
        let op = Rfft { inputs, n, bins };
        if let Some(d) = &mut tape.direction {
            match op.tangent(d) {
                Ok(t) => {
                    d.tangent.extend(t);
                    d.partials.push([0., 0.]);
                }
                Err(e) => {
                    tape.error.get_or_insert(e);
                    return None;
                }
            }
        }
        tape.outputs += out_count;
        tape.ops.push(Op::Rfft(Box::new(op)));
        Some(start)
    });
    let out = buf
        .into_iter()
        .enumerate()
        .map(|(k, (re, im))| match start {
            Some(base) => {
                let re_node = base + k * 2;
                let im_node = if k == 0 || (n.is_multiple_of(2) && k == n / 2) {
                    CONSTANT
                } else {
                    base + k * 2 + 1
                };
                (re, im, re_node, im_node)
            }
            None => (re, im, CONSTANT, CONSTANT),
        })
        .collect();
    Some(out)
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
        let product = Product {
            left: a.clone(),
            right: b.clone(),
            dims,
        };
        if let Some(d) = &mut tape.direction {
            match product.tangent(d) {
                Ok(t) => d.tangent.extend(t),
                Err(e) => {
                    tape.error.get_or_insert(e);
                    return None;
                }
            }
            d.partials.push([0.; 2]);
        }
        tape.ops.push(Op::Product(Box::new(product)));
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

struct Layer {
    op: Kernel,
    a: Data,
    b: Option<Data>,
    output: Vec<f64>,
    width: usize,
    /// Every derivative kernel runs in F64 on the host, as the primal did.
    host: bool,
}

impl Layer {
    fn run(&self, op: Kernel, a: &[f64], b: &[f64]) -> Result<Vec<f64>, &'static str> {
        if self.host {
            return tensor::host(op, a, b, self.width);
        }
        let Numeric::Tensor(dt, _) = self.a.spec else {
            unreachable!()
        };
        tensor::compute(dt, op, a, b, self.width)
    }

    // One diagonal per operand. Reductions combine rows after their
    // diagonal; the transpose broadcasts the incoming row adjoint.
    fn slope(&self, right: bool) -> Result<Vec<f64>, &'static str> {
        use Kernel::*;
        let a = &self.a.values;
        let b = || &self.b.as_ref().unwrap().values;
        let fill = |x| vec![x; a.len()];
        Ok(match self.op {
            Add | Sum => fill(1.),
            Mean => fill(1. / self.width as f64),
            Sub => fill(if right { -1. } else { 1. }),
            Mul => {
                if right {
                    a.to_vec()
                } else {
                    b().to_vec()
                }
            }
            Div if right => self.run(Div, &self.run(Mul, &self.output, &fill(-1.))?, b())?,
            Div => self.run(Div, &fill(1.), b())?,
            Relu => self.run(ReluSlope, a, &[])?,
            Tanh => self.run(TanhSlope, a, &[])?,
            Exp => self.output.clone(),
            Log => self.run(Div, &fill(1.), a)?,
            Sqrt => self.run(SqrtSlope, &self.output, &[])?,
            Max => self.run(MaxWeight, a, &[])?,
            _ => unreachable!("non-diagonal layer"),
        })
    }

    fn tangent(&self, d: &Direction) -> Result<Vec<f64>, &'static str> {
        use Kernel::*;
        if self.op == Softmax {
            return self.run(SoftmaxGrad, &self.output, &d.tensor(&self.a));
        }
        let term = |arg: &Data, right| {
            let Some(ids) = &arg.nodes else {
                return Ok(vec![0.; arg.values.len()]);
            };
            let mut p = self.slope(right)?;
            let mut dx = d.tensor(arg);
            for (i, &id) in ids.iter().enumerate() {
                // A constant entry, e.g. sqrt(0) in a mixed tensor, has
                // no derivative edge. Keep infinity * 0 out of later sums.
                if id == CONSTANT {
                    p[i] = 0.;
                }
                if matches!(self.op, Relu | Max) && p[i] == 0. {
                    dx[i] = 0.;
                }
            }
            self.run(Mul, &p, &dx)
        };
        let mut t = term(&self.a, false)?;
        if let Some(b) = &self.b {
            t = self.run(Add, &t, &term(b, true)?)?;
        }
        if self.op.reduction() {
            self.run(Sum, &t, &[])
        } else {
            Ok(t)
        }
    }

    fn slope_change(
        &self,
        right: bool,
        d: &Direction,
        dy: &[f64],
        slope: &[f64],
    ) -> Result<Option<Vec<f64>>, &'static str> {
        use Kernel::*;
        let neg = |v: &[f64]| self.run(Mul, v, &vec![-1.; v.len()]);
        Ok(Some(match self.op {
            Mul if right => d.tensor(&self.a),
            Mul => d.tensor(self.b.as_ref().unwrap()),
            Div => {
                let b = self.b.as_ref().unwrap();
                let v = self.run(Mul, slope, &d.tensor(b))?;
                let num = if right { self.run(Add, dy, &v)? } else { v };
                self.run(Div, &neg(&num)?, &b.values)?
            }
            Exp => dy.to_vec(),
            Log => neg(&self.run(Mul, slope, dy)?)?,
            Sqrt => self.run(Mul, slope, &neg(&self.run(Div, dy, &self.output)?)?)?,
            Tanh => self.run(Mul, &self.run(Mul, &self.output, dy)?, &vec![-2.; dy.len()])?,
            _ => return Ok(None),
        }))
    }

    // d(P * (g - sum(P*g))) with g fixed. The separate pullback
    // on second-order adjoints accounts for the variation in g.
    fn softmax_change(&self, g: &[f64], dp: &[f64]) -> Result<Vec<f64>, &'static str> {
        use Kernel::*;
        let p = &self.output;
        let dot = |v| self.run(Sum, &self.run(Mul, v, g)?, &[]);
        let direct = self.run(Mul, dp, g)?;
        let left = self.run(Mul, dp, &dot(p)?)?;
        let right = self.run(Mul, p, &dot(dp)?)?;
        self.run(Sub, &self.run(Sub, &direct, &left)?, &right)
    }

    fn pullback(
        &self,
        parents: &mut [Option<f64>],
        incoming: &[Option<f64>],
        change: Option<(&Direction, &[f64])>,
    ) -> Result<(), &'static str> {
        use Kernel::*;
        if incoming.iter().all(Option::is_none) {
            return Ok(());
        }
        let g: Vec<_> = incoming.iter().map(|v| v.unwrap_or(0.)).collect();
        if self.op == Softmax {
            let dx = match change {
                None => self.run(SoftmaxGrad, &self.output, &g)?,
                Some((_, dp)) => self.softmax_change(&g, dp)?,
            };
            let ids = self.a.nodes.as_ref().unwrap();
            for (row, seeds) in incoming.chunks_exact(self.width).enumerate() {
                if seeds.iter().any(Option::is_some) {
                    let start = row * self.width;
                    for i in start..start + self.width {
                        accumulate(parents, ids[i], dx[i])?;
                    }
                }
            }
            return Ok(());
        }
        // The finite saved primal determines which branches receive an
        // adjoint. Keep the slope buffer on the device until multiplication.
        #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
        if self.op == Relu && change.is_none() && crate::gpu::active() {
            let Numeric::Tensor(dt, _) = self.a.spec else {
                unreachable!()
            };
            let slope = crate::gpu::kernel(dt, ReluSlope, &self.a.values, None, self.width)
                .map_err(|_| "GPU tensor operation failed")?;
            let dx = crate::gpu::kernel(dt, Mul, &slope, Some(&g.into()), self.width)
                .map_err(|_| "GPU tensor operation failed")?;
            for (i, &id) in self.a.nodes.as_ref().unwrap().iter().enumerate() {
                if incoming[i].is_some() && self.a.values[i] > 0.0 {
                    accumulate(parents, id, dx[i])?;
                }
            }
            return Ok(());
        }
        let stride = if self.op.reduction() { self.width } else { 1 };
        for (right, operand) in [(false, Some(&self.a)), (true, self.b.as_ref())] {
            let Some(ids) = operand.and_then(|x| x.nodes.as_ref()) else {
                continue;
            };
            let mut p = self.slope(right)?;
            if let Some((d, dy)) = change {
                let Some(dp) = self.slope_change(right, d, dy, &p)? else {
                    continue;
                };
                p = dp;
            }
            let dx = self.run(Mul, &p, &g)?;
            for (i, &id) in ids.iter().enumerate() {
                if incoming[i / stride].is_none() || matches!(self.op, Relu | Max) && p[i] == 0. {
                    continue;
                }
                if id != CONSTANT && !p[i].is_finite() {
                    return Err("undefined or non-finite local derivative");
                }
                accumulate(parents, id, dx[i])?;
            }
        }
        Ok(())
    }

    fn backward(&self, adjoints: &mut [Option<f64>], start: usize) -> Result<(), &'static str> {
        let (parents, tail) = adjoints.split_at_mut(start);
        self.pullback(parents, &tail[..self.output.len()], None)
    }
}

pub(super) fn layer(
    op: Kernel,
    a: &Data,
    b: Option<&Data>,
    values: &[f64],
    width: usize,
    host: bool,
) -> Option<Vec<usize>> {
    if a.nodes.is_none() && b.is_none_or(|b| b.nodes.is_none()) {
        return None;
    }
    check_tensor(values);
    ACTIVE.with_borrow_mut(|slot| {
        let tape = slot.as_mut().unwrap();
        let saved = a.values.len() + b.map_or(0, |b| b.values.len()) + values.len();
        if tape.outputs + values.len() > MAX_OPS || tape.saved + saved > 1_048_576 {
            tape.error.get_or_insert("gradient tape limit exceeded");
        }
        if tape.error.is_some() {
            return None;
        }
        let layer = Layer {
            op,
            a: a.clone(),
            b: b.cloned(),
            output: values.to_vec(),
            width,
            host,
        };
        if let Some(d) = &mut tape.direction {
            match layer.tangent(d) {
                Ok(t) => d.tangent.extend(t),
                Err(e) => {
                    tape.error.get_or_insert(e);
                    return None;
                }
            }
            d.partials.push([0.; 2]);
        }
        let start = tape.inputs + tape.outputs;
        tape.outputs += values.len();
        tape.saved += saved;
        tape.ops.push(Op::Layer(Box::new(layer)));
        Some((start..start + values.len()).collect())
    })
}

impl Product {
    fn tangent(&self, d: &Direction) -> Result<Vec<f64>, &'static str> {
        // D(AB) = (DA)B + A(DB), without materializing a Jacobian.
        let left = science::matmul(
            self.dtype(),
            &d.tensor(&self.left),
            &self.right.values,
            self.dims,
        )?;
        let right = science::matmul(
            self.dtype(),
            &self.left.values,
            &d.tensor(&self.right),
            self.dims,
        )?;
        Ok(left.into_iter().zip(right).map(|(a, b)| a + b).collect())
    }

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

// The child's prefix mirrors the parent tape indices. Captured values keep
// their old indices. Only fresh input leaves are differentiated by the inner
// grad, even when its argument and a captured value alias one another.
struct Nested {
    tape: Tape,
    base: Vec<usize>,
    root: usize,
    value: bool,
}

impl Nested {
    fn count(&self) -> usize {
        self.base.len() + usize::from(self.value)
    }

    fn pullback(
        &self,
        parents: &mut [Option<f64>],
        incoming: &[Option<f64>],
    ) -> Result<(), &'static str> {
        if incoming.iter().all(Option::is_none) {
            return Ok(());
        }
        let n = self.base.len();
        let value_seed = incoming.get(n).copied().flatten().unwrap_or(0.);
        // The incoming adjoints of the gradient are the direction in H v.
        // Captures have zero direction but can receive mixed partials.
        let mut tangent = vec![0.; self.tape.inputs];
        for (target, weight) in tangent[parents.len()..].iter_mut().zip(&incoming[..n]) {
            *target = weight.unwrap_or(0.);
        }
        let direction = self.tape.replay(tangent)?;
        let pull = self
            .tape
            .backward(self.root, Some(&direction), value_seed)?;
        for (i, weight) in pull.into_iter().enumerate() {
            if let Some(delta) = weight {
                let parent = if i < parents.len() {
                    i
                } else {
                    self.base[i - parents.len()]
                };
                accumulate(parents, parent, delta)?;
            }
        }
        Ok(())
    }
}

impl Tape {
    // Replay only saved numerical operations, never the guest callback.
    fn replay(&self, tangent: Vec<f64>) -> Result<Direction, &'static str> {
        let mut d = Direction {
            tangent,
            partials: Vec::with_capacity(self.ops.len()),
        };
        let mut curves = self.curves.as_ref().unwrap().iter();
        for op in &self.ops {
            let mut slope_change = [0.; 2];
            match op {
                Op::Scalar(edges) => {
                    let [a, b] = *edges;
                    let (da, db) = (d.get(a.index), d.get(b.index));
                    d.tangent.push(da * a.partial + db * b.partial);
                    let [left, right] = *curves.next().unwrap();
                    // An inactive direction contributes exactly zero, even
                    // when a disconnected second derivative is singular.
                    for i in 0..2 {
                        if da != 0. {
                            slope_change[i] += da * left[i];
                        }
                        if db != 0. {
                            slope_change[i] += db * right[i];
                        }
                    }
                }
                Op::Product(p) => d.tangent.extend(p.tangent(&d)?),
                Op::Layer(layer) => d.tangent.extend(layer.tangent(&d)?),
                Op::Rfft(rfft) => d.tangent.extend(rfft.tangent(&d)?),
                Op::Nested(_) => return Err(NESTED),
            }
            d.partials.push(slope_change);
        }
        Ok(d)
    }

    fn save_nested(&mut self, child: Nested) -> Result<(), &'static str> {
        let count = child.count();
        if count == 0 {
            return Ok(());
        }
        // Include the mirrored input prefix and every retained child result
        // so repeated inner gradients cannot hide unbounded tapes.
        let saved = child.tape.saved + child.tape.inputs + child.tape.outputs;
        if self.outputs + count > MAX_OPS || self.saved + saved > 1_048_576 {
            return Err("gradient tape limit exceeded");
        }
        self.saved += saved;
        self.outputs += count;
        self.ops.push(Op::Nested(Box::new(child)));
        Ok(())
    }
}

impl Tape {
    fn backward(
        &self,
        root: usize,
        direction: Option<&Direction>,
        value_seed: f64,
    ) -> Result<Vec<Option<f64>>, &'static str> {
        if let Some(e) = self.error {
            return Err(e);
        }
        if root == CONSTANT {
            return Ok(vec![None; self.inputs]);
        }
        // None is unreachable, distinct from a reachable cotangent of zero.
        // A disconnected sqrt(0) must not pollute an unrelated derivative.
        let mut adjoints = vec![None; self.inputs + self.outputs];
        adjoints[root] = Some(1.);
        let mut second = direction.map(|_| {
            let mut h = vec![None; adjoints.len()];
            h[root] = Some(value_seed);
            h
        });
        let mut end = adjoints.len();
        for (i, op) in self.ops.iter().enumerate().rev() {
            let next = end;
            let edges = match op {
                Op::Nested(child) => {
                    end -= child.count();
                    let (parents, tail) = adjoints.split_at_mut(end);
                    child.pullback(parents, &tail[..child.count()])?;
                    continue;
                }
                Op::Layer(layer) => {
                    end -= layer.output.len();
                    if let (Some(h), Some(d)) = (&mut second, direction) {
                        layer.backward(h, end)?;
                        layer.pullback(
                            &mut h[..end],
                            &adjoints[end..next],
                            Some((d, &d.tangent[end..next])),
                        )?;
                    }
                    layer.backward(&mut adjoints, end)?;
                    continue;
                }
                Op::Product(p) => {
                    end -= p.dims[0] * p.dims[2];
                    if let (Some(h), Some(d)) = (&mut second, direction) {
                        // D(G Bᵀ) = (DG) Bᵀ + G (DB)ᵀ, similarly for Aᵀ G.
                        p.backward(h, end)?;
                        p.directional_pullback(&mut h[..end], &adjoints[end..next], d)?;
                    }
                    p.backward(&mut adjoints, end)?;
                    continue;
                }
                Op::Rfft(rfft) => {
                    end -= rfft.out_count();
                    if let Some(h) = &mut second {
                        // Rfft is linear: second-order derivative is identical adjoint on `h`.
                        rfft.backward(h, end)?;
                    }
                    rfft.backward(&mut adjoints, end)?;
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
                if let (Some(h), Some(d)) = (&mut second, direction) {
                    let delta = h[end].unwrap_or(0.) * edge.partial + dy * d.partials[i][j];
                    accumulate(h, edge.index, delta)?;
                }
                accumulate(&mut adjoints, edge.index, dy * edge.partial)?;
            }
        }
        let mut gradient = second.unwrap_or(adjoints);
        gradient.truncate(self.inputs);
        Ok(gradient)
    }
}

pub(super) fn differentiate<M: Operations>(
    vm: &mut M,
    base: &V,
    args: &[V],
    op: &str,
    span: Span,
) -> Result<V, M::Error> {
    differentiate_with(base, args, op, span, |point| {
        vm.apply(&args[0], vec![point], span)
    })
}

pub(super) fn differentiate_with<E: From<shiki_syntax::Diagnostic>>(
    base: &V,
    args: &[V],
    op: &str,
    span: Span,
    apply: impl FnOnce(V) -> Result<V, E>,
) -> Result<V, E> {
    let parent = ACTIVE.with_borrow(|slot| {
        slot.as_ref().map(|t| {
            (
                t.inputs + t.outputs,
                t.direction.is_some() || t.curves.is_some(),
            )
        })
    });
    let bad = |message: &'static str| -> Result<V, E> {
        // An unsupported higher order operation cannot silently become a
        // constant via unwrap_or in the surrounding differentiated callback.
        if parent.is_some() {
            reject(message);
        }
        Ok(V::variant(
            "Err",
            vec![V::Lit(Literal::String(message.into()))],
            span,
        )?)
    };
    let higher = matches!(op, "hvp" | "second_derivative");
    if parent.is_some_and(|(_, nested)| nested || higher) {
        return bad(NESTED);
    }
    let offset = parent.map_or(0, |(n, _)| n);
    // A struct or tuple of parameters is differentiated as the sequence of
    // its scalars, field by field in name order (ADR 0165).
    let mut values = vec![];
    let mut nodes = vec![];
    let mut shape = vec![];
    leaves(base, &mut |leaf| {
        shape.push(leaf.values.len());
        values.extend_from_slice(&leaf.values);
        nodes.extend(leaf.nodes);
    });
    let len = values.len();
    if len > MAX_INPUTS {
        return bad("gradient input exceeds 65536 elements");
    }
    if !values.iter().all(|x| x.is_finite()) {
        return bad(NONFINITE);
    }
    let inputs = offset + len;
    let mut next = offset;
    let point = rebuild(base, span, &mut |leaf| {
        let start = next;
        next += leaf.len;
        Leaf::tracked(leaf, start, span)
    })?;
    let direction = if higher {
        let tangent = match args.get(1) {
            None => vec![1.],
            Some(direction) => {
                // Each leaf of the direction matches the parameter's leaf,
                // not only the total length.
                let mut tangent = vec![];
                let mut lengths = vec![];
                leaves(direction, &mut |leaf| {
                    lengths.push(leaf.values.len());
                    tangent.extend_from_slice(&leaf.values)
                });
                if lengths != shape {
                    return bad("direction length mismatch");
                }
                tangent
            }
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
    let (output, tape) = {
        let _scope = Scope(ACTIVE.replace(Some(Tape {
            direction,
            inputs,
            outputs: 0,
            saved: 0,
            ops: vec![],
            error: None,
            curves: parent.map(|_| Vec::new()),
        })));
        let out = apply(point)?;
        (out, ACTIVE.take().unwrap())
    };
    let y = output.float().unwrap();
    if !y.is_finite() {
        return bad(NONFINITE);
    }
    let root = node(&output);
    let gradient: Vec<f64> = match tape.backward(root, tape.direction.as_ref(), 0.) {
        Ok(g) => g[offset..].iter().map(|v| v.unwrap_or(0.)).collect(),
        Err(e) => return bad(e),
    };
    let mut position = 0;
    let mut rounded = true;
    leaves(base, &mut |leaf| {
        if let Some(dtype) = leaf.dtype {
            let part = &gradient[position..position + leaf.len];
            rounded &= part.iter().all(|&x| science::round(dtype, x).is_finite());
        }
        position += leaf.len;
    });
    if !rounded {
        return bad(NONFINITE);
    }
    let value = op == "value_and_grad";
    if parent.is_some() {
        let child = Nested {
            tape,
            base: nodes,
            root,
            value,
        };
        if let Err(e) = ACTIVE.with_borrow_mut(|slot| slot.as_mut().unwrap().save_nested(child)) {
            return bad(e);
        }
    }
    let wrap = |x, i| {
        if parent.is_some() {
            V::Tracked(x, offset + i)
        } else {
            float(x)
        }
    };
    let mut next = 0;
    let grad = rebuild(base, span, &mut |leaf| {
        let start = next;
        next += leaf.len;
        let part = gradient[start..next].to_vec();
        match leaf.dtype {
            Some(_) => Ok(science::tracked(
                leaf.spec.clone().unwrap(),
                part,
                parent.map(|_| (offset + start..offset + next).collect()),
            )),
            None if leaf.array => V::array(
                part.into_iter()
                    .enumerate()
                    .map(|(i, x)| wrap(x, start + i))
                    .collect(),
                span,
            ),
            None => Ok(wrap(part[0], start)),
        }
    })?;
    let result = if value {
        V::variant(TUPLE, vec![wrap(y, len), grad], span)?
    } else {
        grad
    };
    Ok(V::variant("Ok", vec![result], span)?)
}

/// One differentiable part of a gradient input: an F64, an `Array[F64]` or
/// a tensor, with its values and their tape nodes.
struct Leaf {
    values: Vec<f64>,
    nodes: Vec<usize>,
    len: usize,
    array: bool,
    dtype: Option<shiki_syntax::Dtype>,
    spec: Option<Numeric>,
}

impl Leaf {
    fn of(v: &V) -> Leaf {
        match v {
            V::Data(t) => Leaf {
                len: t.values.len(),
                values: t.values.to_vec(),
                nodes: t
                    .nodes
                    .clone()
                    .unwrap_or_else(|| vec![CONSTANT; t.values.len()]),
                array: false,
                dtype: match t.spec {
                    Numeric::Tensor(dtype, _) => Some(dtype),
                    _ => unreachable!("checked gradient input"),
                },
                spec: Some(t.spec.clone()),
            },
            V::Array(xs, _) => Leaf {
                len: xs.len(),
                values: xs.iter().map(|v| v.float().unwrap()).collect(),
                nodes: xs.iter().map(node).collect(),
                array: true,
                dtype: None,
                spec: None,
            },
            _ => Leaf {
                len: 1,
                values: vec![v.float().unwrap()],
                nodes: vec![node(v)],
                array: false,
                dtype: None,
                spec: None,
            },
        }
    }

    /// The leaf with its scalars recorded as tape inputs `start..`.
    fn tracked(leaf: &Leaf, start: usize, span: Span) -> Fallible<V> {
        let ids = start..start + leaf.len;
        Ok(match &leaf.spec {
            Some(spec) => science::tracked(spec.clone(), leaf.values.clone(), Some(ids.collect())),
            None if leaf.array => V::array(
                leaf.values
                    .iter()
                    .zip(ids)
                    .map(|(&x, i)| V::Tracked(x, i))
                    .collect(),
                span,
            )?,
            None => V::Tracked(leaf.values[0], start),
        })
    }
}

/// Visit the leaves of a gradient input in order: the fields of a struct
/// by name, the items of a tuple by position.
fn leaves(v: &V, visit: &mut dyn FnMut(Leaf)) {
    match v {
        V::Record(_, fields, _) => fields.values().for_each(|f| leaves(f, visit)),
        V::Variant(tag, items, _) if tag == TUPLE => items.iter().for_each(|x| leaves(x, visit)),
        _ => visit(Leaf::of(v)),
    }
}

/// A value of the same shape as `v` with each leaf replaced, in the order
/// of [`leaves`].
fn rebuild(v: &V, span: Span, replace: &mut dyn FnMut(&Leaf) -> Fallible<V>) -> Fallible<V> {
    match v {
        V::Record(name, fields, _) => {
            let mut out = std::collections::BTreeMap::new();
            for (k, f) in fields.iter() {
                out.insert(k.clone(), rebuild(f, span, replace)?);
            }
            V::record(name, out, span)
        }
        V::Variant(tag, items, _) if tag == TUPLE => {
            let items = items
                .iter()
                .map(|x| rebuild(x, span, replace))
                .collect::<Fallible<Vec<_>>>()?;
            V::variant(TUPLE, items, span)
        }
        _ => replace(&Leaf::of(v)),
    }
}

// The derivative of a broadcast addition is independent of the primal
// operands. Reconstruct the same two unit edges from the fused output.
#[cfg(all(feature = "gpu", not(target_family = "wasm")))]
pub(super) fn bias_nodes(
    product: Option<&[usize]>,
    bias: &Data,
    values: &[f64],
) -> Option<Vec<usize>> {
    check_tensor(values);
    let edge = |index| {
        if index == CONSTANT {
            NONE
        } else {
            Edge { index, partial: 1. }
        }
    };
    let ids: Vec<_> = values
        .iter()
        .enumerate()
        .map(|(i, &value)| {
            let a = product.map_or(CONSTANT, |ids| ids[i]);
            let b = bias
                .nodes
                .as_ref()
                .map_or(CONSTANT, |ids| ids[i % ids.len()]);
            if a == CONSTANT && b == CONSTANT {
                CONSTANT
            } else {
                node(&record(value, [edge(a), edge(b)], |_, _, _| [0.; 2]))
            }
        })
        .collect();
    ids.iter().any(|&i| i != CONSTANT).then_some(ids)
}
