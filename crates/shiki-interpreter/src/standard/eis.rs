//! Complex impedance and weighted Levenberg–Marquardt. The Shiki module
//! restores the measured SI units and circuit topology at the boundary.
use super::{Data, int, result};
use crate::value::Value as V;
use shiki_syntax::{Fallible, Literal, Span, TUPLE};
use std::{
    f64::consts::{FRAC_PI_2, TAU},
    ops::{Add, Mul, Sub},
};

const MAX: usize = 16;
const LIMIT: usize = 4096;
type Matrix = [[f64; MAX]; MAX];
type Vector = [f64; MAX];

#[derive(Clone, Copy, Default)]
struct Z(f64, f64);

impl Add for Z {
    type Output = Self;
    fn add(self, b: Self) -> Self {
        Self(self.0 + b.0, self.1 + b.1)
    }
}
impl Sub for Z {
    type Output = Self;
    fn sub(self, b: Self) -> Self {
        Self(self.0 - b.0, self.1 - b.1)
    }
}
impl Mul for Z {
    type Output = Self;
    fn mul(self, b: Self) -> Self {
        Self(self.0 * b.0 - self.1 * b.1, self.0 * b.1 + self.1 * b.0)
    }
}
impl Z {
    fn dot(self, b: Self) -> f64 {
        self.0 * b.0 + self.1 * b.1
    }
    fn ratio(self, b: Self) -> Self {
        let n = b.0.hypot(b.1);
        let u = Z(b.0 / n, b.1 / n);
        Z(self.dot(u) / n, (self.1 * u.0 - self.0 * u.1) / n)
    }
}

#[derive(Default)]
struct Response {
    z: Z,
    // Analytic sensitivities to log(component value), except CPE alpha.
    dz: [Z; MAX],
}

struct Circuit {
    ops: Vec<i64>,
    exponent: Vec<bool>,
}

impl Circuit {
    // Validate separately from the wrapper: the primitive can be called directly.
    fn new(ops: Vec<i64>, p: &[f64]) -> Data<Self> {
        let mut depth = 0;
        let mut exponent = Vec::new();
        for &op in &ops {
            match op {
                0..=4 => {
                    depth += 1;
                    exponent.push(false);
                    if op == 3 {
                        exponent.push(true);
                    }
                }
                5 | 6 if depth >= 2 => depth -= 1,
                _ => return Err("invalid impedance circuit".into()),
            }
        }
        let circuit = Self { ops, exponent };
        if depth != 1 || p.len() != circuit.exponent.len() || p.len() > MAX || !circuit.valid(p) {
            return Err(
                "expected 1..16 finite positive circuit parameters and CPE exponent <= 1".into(),
            );
        }
        Ok(circuit)
    }

    fn valid(&self, p: &[f64]) -> bool {
        p.iter()
            .zip(&self.exponent)
            .all(|(&x, &alpha)| x.is_finite() && x > 0.0 && (!alpha || x <= 1.0))
    }

    fn response(&self, p: &[f64], frequency: f64, stack: &mut Vec<Response>) -> Data<Response> {
        let omega = TAU * frequency;
        if !omega.is_finite() || omega <= 0.0 {
            return Err("expected positive finite frequency".into());
        }
        stack.clear();
        let mut index = 0;
        for &op in &self.ops {
            let mut out = Response::default();
            if op <= 4 {
                let value = p[index];
                let z = match op {
                    0 => Z(value, 0.0),
                    1 => Z(0.0, -1.0 / (omega * value)),
                    2 => Z(0.0, omega * value),
                    3 => {
                        let alpha = p[index + 1];
                        let scale = 1.0 / (value * omega.powf(alpha));
                        let (sin, cos) = (alpha * FRAC_PI_2).sin_cos();
                        Z(scale * cos, -scale * sin)
                    }
                    _ => {
                        let scale = value / omega.sqrt();
                        Z(scale, -scale)
                    }
                };
                out.z = z;
                out.dz[index] = if matches!(op, 1 | 3) {
                    Z(-z.0, -z.1)
                } else {
                    z
                };
                index += 1;
                if op == 3 {
                    out.dz[index] = z * Z(-omega.ln(), -FRAC_PI_2);
                    index += 1;
                }
            } else {
                let b = stack.pop().unwrap();
                let a = stack.pop().unwrap();
                let sum = a.z + b.z;
                if op == 5 {
                    out.z = sum;
                    for i in 0..index {
                        out.dz[i] = a.dz[i] + b.dz[i];
                    }
                } else {
                    // d(AB/(A+B)) = (B/(A+B))²dA + (A/(A+B))²dB.
                    let u = b.z.ratio(sum);
                    let v = a.z.ratio(sum);
                    let u2 = u * u;
                    let v2 = v * v;
                    out.z = a.z * u;
                    for i in 0..index {
                        out.dz[i] = u2 * a.dz[i] + v2 * b.dz[i];
                    }
                }
            }
            if !out.z.0.is_finite() || !out.z.1.is_finite() {
                return Err("singular or non-finite impedance".into());
            }
            stack.push(out);
        }
        Ok(stack.pop().unwrap())
    }
}

struct Measurement {
    frequency: f64,
    z: Z,
    weight: f64,
}

struct System {
    curvature: Matrix,
    scale: Vector,
    rhs: Vector,
    cost: f64,
    residuals: Vec<Z>,
}

impl System {
    fn assemble(circuit: &Circuit, p: &[f64], rows: &[Measurement]) -> Data<Self> {
        let mut h = [[0.0; MAX]; MAX];
        let mut rhs = [0.0; MAX];
        let mut cost = 0.0;
        let mut residuals = Vec::with_capacity(rows.len());
        let n = p.len();
        let mut stack = Vec::with_capacity(n);
        for row in rows {
            let response = circuit.response(p, row.frequency, &mut stack)?;
            let residual = row.z - response.z;
            residuals.push(residual);
            cost += row.weight * residual.dot(residual);
            for i in 0..n {
                let di = response.dz[i];
                rhs[i] += row.weight * di.dot(residual);
                for (hij, dj) in h[i].iter_mut().zip(&response.dz[..=i]) {
                    *hij += row.weight * di.dot(*dj);
                }
            }
        }
        if !cost.is_finite() {
            return Err("non-finite weighted residual".into());
        }
        let mut scale = [0.0; MAX];
        for i in 0..n {
            scale[i] = h[i][i].sqrt();
            if !scale[i].is_normal() || !rhs[i].is_finite() {
                return Err("unidentifiable impedance parameter".into());
            }
            // Work with unit-norm Jacobian columns to avoid fitting in a
            // mixture of farads, ohms and henries with a common step size.
            rhs[i] /= scale[i];
            for j in 0..=i {
                h[i][j] = h[i][j] / scale[i] / scale[j];
            }
        }
        Ok(Self {
            curvature: h,
            scale,
            rhs,
            cost,
            residuals,
        })
    }

    // Cholesky on the scaled, damped normal matrix. The undamped
    // factorization separately tests identifiability before reporting errors.
    fn factor(&self, n: usize, damping: f64) -> Data<Matrix> {
        let mut l = self.curvature;
        for i in 0..n {
            l[i][i] += damping;
            for j in 0..=i {
                let sum = (0..j).map(|k| l[i][k] * l[j][k]).sum::<f64>();
                let pivot = l[i][j] - sum;
                l[i][j] = if i == j {
                    if pivot <= 1.0e-12 || !pivot.is_finite() {
                        return Err("rank-deficient impedance fit".into());
                    }
                    pivot.sqrt()
                } else {
                    pivot / l[j][j]
                };
            }
        }
        Ok(l)
    }

    fn finish(self, circuit: &Circuit, p: Vec<f64>, steps: usize) -> Data<V> {
        let n = p.len();
        let l = self.factor(n, 0.0)?;
        let variance = self.cost / (2 * self.residuals.len() - n) as f64;
        let mut errors = Vec::with_capacity(n);
        for i in 0..n {
            let mut basis = [0.0; MAX];
            basis[i] = 1.0;
            let diag = solve(&l, basis, n)[i];
            let derivative = if circuit.exponent[i] { 1.0 } else { p[i] };
            let error = derivative / self.scale[i] * (variance * diag).sqrt();
            if !error.is_finite() {
                return Err("non-finite parameter error".into());
            }
            errors.push(error);
        }
        let rms = (self.residuals.iter().map(|&r| r.dot(r)).sum::<f64>()
            / self.residuals.len() as f64)
            .sqrt();
        if !rms.is_finite() {
            return Err("non-finite RMS residual".into());
        }
        tuple(vec![
            array(p.into_iter())?,
            array(errors.into_iter())?,
            array(self.residuals.iter().map(|r| r.0))?,
            array(self.residuals.iter().map(|r| r.1))?,
            float(rms),
            int(steps as i64),
        ])
    }
}

fn solve(l: &Matrix, mut x: Vector, n: usize) -> Vector {
    for i in 0..n {
        x[i] = (x[i] - (0..i).map(|j| l[i][j] * x[j]).sum::<f64>()) / l[i][i];
    }
    for i in (0..n).rev() {
        x[i] = (x[i] - (i + 1..n).map(|j| l[j][i] * x[j]).sum::<f64>()) / l[i][i];
    }
    x
}

fn fit(circuit: Circuit, mut p: Vec<f64>, rows: Vec<Measurement>) -> Data<V> {
    let n = p.len();
    if 2 * rows.len() <= n {
        return Err("insufficient data for parameter uncertainty".into());
    }
    let power = rows.iter().map(|r| r.weight * r.z.dot(r.z)).sum::<f64>();
    if !power.is_finite() || power <= 0.0 {
        return Err("invalid weighted signal power".into());
    }
    let mut state = System::assemble(&circuit, &p, &rows)?;
    let mut lambda = 1.0e-3;
    for step in 0..100 {
        let grad = state.rhs[..n].iter().fold(0.0_f64, |m, x| m.max(x.abs()));
        if state.cost <= power * 1.0e-24 || grad <= state.cost.sqrt() * 1.0e-9 {
            return state.finish(&circuit, p, step);
        }
        let delta = solve(&state.factor(n, lambda)?, state.rhs, n);
        let trial: Vec<_> = (0..n)
            .map(|i| {
                let d = delta[i] / state.scale[i];
                if circuit.exponent[i] {
                    p[i] + d
                } else {
                    p[i] * d.exp()
                }
            })
            .collect();
        if circuit.valid(&trial)
            && let Ok(candidate) = System::assemble(&circuit, &trial, &rows)
            && candidate.cost < state.cost
        {
            // A heavily damped update can be arbitrarily small even when
            // far from the solution. Require a near-Gauss–Newton step.
            let stable = lambda <= 1.0e-2 && state.cost - candidate.cost <= state.cost * 1.0e-12;
            state = candidate;
            p = trial;
            if stable {
                return state.finish(&circuit, p, step + 1);
            }
            lambda = (lambda * 0.3).max(1.0e-12);
        } else {
            lambda *= 10.0;
            if lambda > 1.0e14 {
                break;
            }
        }
    }
    Err("impedance fit did not converge; check initial values and circuit".into())
}

fn float(x: f64) -> V {
    V::Lit(Literal::Float(x))
}
fn array(values: impl Iterator<Item = f64>) -> Data<V> {
    Ok(V::packed_floats(values.collect()))
}
fn tuple(values: Vec<V>) -> Data<V> {
    V::variant(TUPLE, values, Span::default()).map_err(|d| d.message)
}
fn floats(v: &V, max: usize) -> Data<Vec<f64>> {
    let V::Array(xs, _) = v else {
        unreachable!("checked impedance array")
    };
    if xs.len() > max {
        return Err("impedance input limit exceeded".into());
    }
    match xs {
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Float => {
            let mut out = Vec::with_capacity(p.data.len());
            for &w in &p.data {
                let x = f64::from_bits(w);
                if !x.is_finite() {
                    return Err("expected finite, untracked impedance data".into());
                }
                out.push(x);
            }
            Ok(out)
        }
        _ => xs[..].iter().map(finite).collect(),
    }
}
fn ints(v: &V, max: usize) -> Data<Vec<i64>> {
    let V::Array(xs, _) = v else {
        unreachable!("checked impedance array")
    };
    if xs.len() > max {
        return Err("impedance input limit exceeded".into());
    }
    match xs {
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Int => {
            Ok(p.data.iter().map(|&w| w as i64).collect())
        }
        _ => Ok(xs[..].iter().map(V::integer).collect()),
    }
}
fn finite(v: &V) -> Data<f64> {
    match v {
        V::Lit(Literal::Float(x)) if x.is_finite() => Ok(*x),
        _ => Err("expected finite, untracked impedance data".into()),
    }
}
fn run(args: &[V]) -> Data<V> {
    let ops = ints(&args[0], MAX * 2 - 1)?;
    let p = floats(&args[1], MAX)?;
    let circuit = Circuit::new(ops, &p)?;
    if args.len() == 3 {
        let mut stack = Vec::with_capacity(p.len());
        let z = circuit.response(&p, finite(&args[2])?, &mut stack)?.z;
        return tuple(vec![float(z.0), float(z.1)]);
    }
    let f = floats(&args[2], LIMIT)?;
    let x = floats(&args[3], LIMIT)?;
    let y = floats(&args[4], LIMIT)?;
    let w = floats(&args[5], LIMIT)?;
    if f.len() != x.len() || f.len() != y.len() || f.len() != w.len() {
        return Err("impedance input length mismatch".into());
    }
    let mut rows = Vec::with_capacity(f.len());
    for i in 0..f.len() {
        let weight = w[i];
        if weight <= 0.0 {
            return Err("expected positive impedance weights".into());
        }
        rows.push(Measurement {
            frequency: f[i],
            z: Z(x[i], y[i]),
            weight,
        });
    }
    fit(circuit, p, rows)
}

pub fn call(_: &str, args: &[V], span: Span) -> Fallible<V> {
    result(run(args), span)
}
