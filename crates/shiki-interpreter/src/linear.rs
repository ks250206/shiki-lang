//! Dense square solves and full-column-rank least squares use the same
//! column-pivoted Householder QR. Factorizations use partial pivoting,
//! Cholesky or Jacobi rotations, without constructing AᵀA.
use shiki_syntax::Dtype;

const NONFINITE: &str = "non-finite linear system or solution";

fn columns(values: &[f64], rows: usize) -> Vec<f64> {
    let width = values.len() / rows;
    let mut out = vec![0.; values.len()];
    for (i, row) in values.chunks_exact(width).enumerate() {
        for (j, value) in row.iter().enumerate() {
            out[j * rows + i] = *value;
        }
    }
    out
}

// Normalize before squaring. A column of 1e-200 values still has nonzero norm.
fn norm(x: &[f64]) -> f64 {
    let scale = x.iter().fold(0.0_f64, |max, t| max.max(t.abs()));
    if scale == 0. {
        return 0.;
    }
    scale * x.iter().map(|v| (v / scale).powi(2)).sum::<f64>().sqrt()
}

// Apply I - (1 + c) v vᵀ with v[0] = 1. Compute the leading entry
// separately to avoid cancellation when c = |x[0]| / ‖x‖ is small.
fn reflect(tail: &[f64], c: f64, y: &mut [f64]) {
    let (first, rest) = y.split_first_mut().unwrap();
    let dot = tail
        .iter()
        .zip(rest.iter())
        .map(|(v, t)| v * t)
        .sum::<f64>();
    let next = -c * *first - (1. + c) * dot;
    for (t, v) in rest.iter_mut().zip(tail) {
        // first - next can overflow even for a finite reflection.
        *t = (*t - v * *first) + v * next;
    }
    *first = next;
}

fn epsilon(dtype: Dtype) -> f64 {
    match dtype {
        Dtype::F16 => 1. / 1024.,
        Dtype::BF16 => 1. / 128.,
        Dtype::F32 => f64::from(f32::EPSILON),
        Dtype::F64 => f64::EPSILON,
    }
}

pub(super) fn solve(
    dtype: Dtype,
    m: usize,
    n: usize,
    a: &[f64],
    b: &[f64],
) -> Result<Vec<f64>, &'static str> {
    if a.iter().chain(b).any(|x| !x.is_finite()) {
        return Err(NONFINITE);
    }
    let eps = epsilon(dtype);
    let mut r = columns(a, m);
    let mut rhs = columns(b, m);
    // Move extreme systems away from the exponent limits before forming
    // reflectors. In particular, rounding a subnormal norm to a single bit
    // can make two identical columns appear independent.
    let max = a.iter().fold(0.0_f64, |max, x| max.max(x.abs()));
    if max == 0. {
        return Err("rank-deficient linear system");
    }
    let headroom = 2.0_f64.powi(256);
    let limit = 2.0_f64.powi(768);
    if max < 1. / limit || max > limit {
        let scale = if max < 1. { headroom } else { 1. / headroom };
        for value in r.iter_mut().chain(&mut rhs) {
            *value *= scale;
            if !value.is_finite() {
                return Err(NONFINITE);
            }
        }
    }
    let mut cols: Vec<_> = r.chunks_exact_mut(m).collect();
    let mut order: Vec<_> = (0..n).collect();
    let mut largest = 0.;
    for k in 0..n {
        // Recompute trailing norms instead of downdating squared norms,
        // which loses precision precisely for nearly dependent columns.
        let mut best = k;
        let mut size = 0.;
        for (j, col) in cols.iter().enumerate().skip(k) {
            let length = norm(&col[k..]);
            if !length.is_finite() {
                return Err(NONFINITE);
            }
            if length > size {
                best = j;
                size = length;
            }
        }
        if k == 0 {
            largest = size;
        }
        if size == 0. || size / largest <= eps * m as f64 {
            return Err("rank-deficient linear system");
        }
        cols.swap(k, best);
        order.swap(k, best);
        let (done, rest) = cols.split_at_mut(k + 1);
        let x = &mut done[k][k..];
        // Opposite sign keeps the Householder denominator away from zero.
        let sign = 1.0_f64.copysign(x[0]);
        let c = x[0].abs() / size;
        x[0] = -sign * size;
        for t in &mut x[1..] {
            *t = (*t / size) * sign / (1. + c);
        }
        for col in rest {
            reflect(&x[1..], c, &mut col[k..]);
        }
        for col in rhs.chunks_exact_mut(m) {
            reflect(&x[1..], c, &mut col[k..]);
        }
    }

    // Solve R z = (Qᵀ b)[0..n] and undo the column permutation.
    let width = b.len() / m;
    let mut out = vec![0.; n * width];
    for (j, col) in rhs.chunks_exact(m).enumerate() {
        for i in (0..n).rev() {
            let mut y = col[i];
            for t in i + 1..n {
                y -= cols[t][i] * out[order[t] * width + j];
            }
            let value = y / cols[i][i];
            if !crate::science::round(dtype, value).is_finite() {
                return Err(NONFINITE);
            }
            out[order[i] * width + j] = value;
        }
    }
    Ok(out)
}

pub(super) enum Factors {
    Determinant(f64),
    Square(Vec<f64>),
    Lu(Vec<f64>, Vec<f64>, Vec<f64>),
    Eigen(Vec<f64>, Vec<f64>),
    Svd(Vec<f64>, Vec<f64>, Vec<f64>),
}

fn identity(n: usize) -> Vec<f64> {
    let mut a = vec![0.; n * n];
    for i in 0..n {
        a[i * n + i] = 1.;
    }
    a
}

pub(super) fn factor(
    dt: Dtype,
    m: usize,
    n: usize,
    values: &[f64],
    op: &str,
) -> Result<Factors, &'static str> {
    use Factors::*;
    if values.iter().any(|x| !x.is_finite()) {
        return Err(NONFINITE);
    }
    if op == "inverse" {
        // Solve all unit right-hand sides with the same pivoted QR as solve.
        return solve(dt, n, n, values, &identity(n)).map(Square);
    }
    if op == "determinant" {
        let value = determinant(values, n);
        if !value.is_finite() {
            return Err(NONFINITE);
        }
        return Ok(Determinant(value));
    }
    // The homogeneous factorizations run on entries of magnitude <= 1,
    // retaining a single common scale to restore on the appropriate factor.
    let max = values.iter().fold(0_f64, |x, y| x.max(y.abs()));
    let scale = if max == 0. { 1. } else { max };
    let mut a: Vec<_> = values.iter().map(|v| v / scale).collect();
    let tol = epsilon(dt) * n as f64;
    let result = match op {
        "lu" => eliminate(a, n, scale, tol)?,
        "cholesky" | "eigh" => {
            for i in 0..n {
                for j in 0..i {
                    let (x, y) = (a[i * n + j], a[j * n + i]);
                    if (x - y).abs() > tol {
                        return Err("expected a symmetric matrix");
                    }
                    a[i * n + j] = (x + y) * 0.5;
                    a[j * n + i] = a[i * n + j];
                }
            }
            if op == "cholesky" {
                cholesky(a, n, scale, tol)?
            } else {
                eigh(a, n, scale)?
            }
        }
        "svd" => svd(a, m, n, scale)?,
        _ => unreachable!("checked factorization"),
    };
    let valid = |x: &[f64]| x.iter().all(|&v| crate::science::round(dt, v).is_finite());
    let ok = match &result {
        Determinant(x) => x.is_finite(),
        Square(x) => valid(x),
        Eigen(x, y) => valid(x) && valid(y),
        Lu(x, y, z) | Svd(x, y, z) => valid(x) && valid(y) && valid(z),
    };
    if ok { Ok(result) } else { Err(NONFINITE) }
}

// The determinant can be small even when matrix entries, pivot ratios
// or partial products differ by more than the entire binary64 exponent
// range. Keep each nonzero value in [1, 2) in magnitude, with a separate
// exponent, until the final conversion. Scaling an entire row can erase
// a small entry that is essential to the rank.
#[derive(Clone, Copy)]
struct Scaled {
    fraction: f64,
    exponent: i32,
}

impl Scaled {
    fn new(mut fraction: f64, mut exponent: i32) -> Self {
        if fraction == 0. {
            return Self {
                fraction,
                exponent: i32::MIN,
            };
        }
        if fraction.is_subnormal() {
            fraction *= (1u64 << 52) as f64;
            exponent -= 52;
        }
        let bits = fraction.to_bits();
        let mask = 0x7ff_u64 << 52;
        exponent += ((bits & mask) >> 52) as i32 - 1023;
        Self {
            fraction: f64::from_bits((bits & !mask) | (1023u64 << 52)),
            exponent,
        }
    }

    fn product(self, rhs: Self) -> Self {
        if self.fraction == 0. {
            return self;
        }
        if rhs.fraction == 0. {
            return rhs;
        }
        Self::new(self.fraction * rhs.fraction, self.exponent + rhs.exponent)
    }

    fn subtract(self, rhs: Self) -> Self {
        if rhs.fraction == 0. {
            return self;
        }
        if self.fraction == 0. {
            return Self {
                fraction: -rhs.fraction,
                ..rhs
            };
        }
        #[inline]
        fn exp2_neg(e: i32) -> f64 {
            f64::from_bits(((1023 + e.max(-60)) as u64) << 52)
        }
        if self.exponent >= rhs.exponent {
            let diff = rhs.exponent - self.exponent;
            let b = if diff == 0 {
                rhs.fraction
            } else {
                rhs.fraction * exp2_neg(diff)
            };
            Self::new(self.fraction - b, self.exponent)
        } else {
            let diff = self.exponent - rhs.exponent;
            let a = self.fraction * exp2_neg(diff);
            Self::new(a - rhs.fraction, rhs.exponent)
        }
    }

    fn value(self) -> f64 {
        if self.exponent < -1075 {
            return 0.;
        }
        if self.exponent > 1023 {
            return f64::INFINITY;
        }
        if self.exponent < -1022 {
            return self.fraction * 2.0_f64.powi(self.exponent + 1022) * f64::MIN_POSITIVE;
        }
        self.fraction * 2.0_f64.powi(self.exponent)
    }
}

fn determinant(values: &[f64], n: usize) -> f64 {
    let mut a: Vec<_> = values.iter().map(|&x| Scaled::new(x, 0)).collect();
    let mut product = Scaled::new(1., 0);
    for k in 0..n {
        let mut pivot = k;
        for i in k + 1..n {
            let x = a[i * n + k];
            let best = a[pivot * n + k];
            if (x.exponent, x.fraction.abs()) > (best.exponent, best.fraction.abs()) {
                pivot = i;
            }
        }
        let diagonal = a[pivot * n + k];
        if diagonal.fraction == 0. {
            return 0.;
        }
        product = product.product(diagonal);
        if pivot != k {
            product.fraction = -product.fraction;
            for j in k..n {
                a.swap(k * n + j, pivot * n + j);
            }
        }
        for i in k + 1..n {
            let x = a[i * n + k];
            if x.fraction == 0. {
                continue;
            }
            let multiplier = Scaled::new(
                x.fraction / diagonal.fraction,
                x.exponent - diagonal.exponent,
            );
            for j in k + 1..n {
                a[i * n + j] = a[i * n + j].subtract(multiplier.product(a[k * n + j]));
            }
        }
    }
    product.value()
}

// Partial row pivoting gives P A = L U. Keep L below U in the same
// storage so subsequent swaps also permute the multipliers already found.
fn eliminate(mut a: Vec<f64>, n: usize, scale: f64, tol: f64) -> Result<Factors, &'static str> {
    let mut order: Vec<_> = (0..n).collect();
    for k in 0..n {
        let mut pivot = k;
        for i in k + 1..n {
            if a[i * n + k].abs() > a[pivot * n + k].abs() {
                pivot = i;
            }
        }
        let size = a[pivot * n + k].abs();
        if !size.is_finite() {
            return Err(NONFINITE);
        }
        if size <= tol {
            return Err("rank-deficient matrix");
        }
        if pivot != k {
            for j in 0..n {
                a.swap(k * n + j, pivot * n + j);
            }
            order.swap(pivot, k);
        }
        for i in k + 1..n {
            a[i * n + k] /= a[k * n + k];
            for j in k + 1..n {
                a[i * n + j] -= a[i * n + k] * a[k * n + j];
            }
        }
    }
    let mut p = vec![0.; n * n];
    let mut l = identity(n);
    for i in 0..n {
        p[i * n + order[i]] = 1.;
        for j in 0..n {
            if j < i {
                l[i * n + j] = a[i * n + j];
                a[i * n + j] = 0.;
            } else {
                a[i * n + j] *= scale;
            }
        }
    }
    Ok(Factors::Lu(p, l, a))
}

fn cholesky(a: Vec<f64>, n: usize, scale: f64, tol: f64) -> Result<Factors, &'static str> {
    let mut l = vec![0.; n * n];
    for i in 0..n {
        for j in 0..=i {
            let mut x = a[i * n + j];
            for k in 0..j {
                x -= l[i * n + k] * l[j * n + k];
            }
            l[i * n + j] = if i == j {
                if x <= tol {
                    return Err("expected a positive definite matrix");
                }
                x.sqrt()
            } else {
                x / l[j * n + j]
            };
        }
    }
    let root = scale.sqrt();
    for v in &mut l {
        *v *= root;
    }
    Ok(Factors::Square(l))
}

// A Jacobi rotation diagonalizes the symmetric 2x2 block [a b; b d].
// Use the smaller tangent to avoid cancellation for nearly equal diagonals.
fn rotation(a: f64, d: f64, b: f64) -> (f64, f64, f64) {
    let tau = (d - a) / (2. * b);
    let t = tau.signum() / (tau.abs() + tau.hypot(1.));
    let c = 1. / (1. + t * t).sqrt();
    (c, c * t, t)
}

fn rotate(x: &mut [f64], y: &mut [f64], c: f64, s: f64) {
    for (a, b) in x.iter_mut().zip(y) {
        (*a, *b) = (c * *a - s * *b, s * *a + c * *b);
    }
}

const MAX_SWEEPS: usize = 64;
const CONVERGENCE: &str = "Jacobi iteration did not converge";

fn eigh(mut a: Vec<f64>, n: usize, scale: f64) -> Result<Factors, &'static str> {
    let mut vectors = identity(n);
    for _ in 0..MAX_SWEEPS {
        let mut changed = false;
        for p in 0..n {
            for q in p + 1..n {
                let b = a[p * n + q];
                if b.abs() <= f64::EPSILON {
                    continue;
                }
                changed = true;
                let (c, s, t) = rotation(a[p * n + p], a[q * n + q], b);
                a[p * n + p] -= t * b;
                a[q * n + q] += t * b;
                a[p * n + q] = 0.;
                a[q * n + p] = 0.;
                for i in 0..n {
                    if i != p && i != q {
                        let (x, y) = (a[i * n + p], a[i * n + q]);
                        a[i * n + p] = c * x - s * y;
                        a[i * n + q] = s * x + c * y;
                        a[p * n + i] = a[i * n + p];
                        a[q * n + i] = a[i * n + q];
                    }
                }
                let (left, right) = vectors.split_at_mut(q * n);
                rotate(&mut left[p * n..(p + 1) * n], &mut right[..n], c, s);
            }
        }
        if !changed {
            let mut order: Vec<_> = (0..n).collect();
            order.sort_by(|&i, &j| a[i * n + i].total_cmp(&a[j * n + j]));
            let mut values = vec![0.; n];
            for (j, &k) in order.iter().enumerate() {
                values[j] = a[k * n + k] * scale;
            }
            // Eigenvectors are accumulated as rows, returned as columns.
            for i in 0..n {
                for (j, &k) in order.iter().enumerate() {
                    a[i * n + j] = vectors[k * n + i];
                }
            }
            return Ok(Factors::Eigen(values, a));
        }
    }
    Err(CONVERGENCE)
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

// One-sided Jacobi: orthogonalize pairs of columns, applying the same
// rotations to V. AᵀA is never materialized. For wide input factor Aᵀ.
fn svd(a: Vec<f64>, rows: usize, cols: usize, scale: f64) -> Result<Factors, &'static str> {
    let (m, n) = (rows.max(cols), rows.min(cols));
    let wide = cols > rows;
    let mut b = if wide { a } else { columns(&a, m) };
    let mut vt = identity(n);
    let tol = f64::EPSILON * m as f64;
    let mut norms: Vec<f64> = b.chunks_exact(m).map(|col| dot(col, col)).collect();
    for _ in 0..MAX_SWEEPS {
        let mut changed = false;
        for p in 0..n {
            for q in p + 1..n {
                let (xx, yy) = (norms[p], norms[q]);
                if xx.min(yy) <= tol * tol {
                    continue;
                }
                let (left, right) = b.split_at_mut(q * m);
                let (x, y) = (&mut left[p * m..(p + 1) * m], &mut right[..m]);
                let xy = dot(x, y);
                if xy.abs() <= tol * (xx * yy).sqrt() {
                    continue;
                }
                changed = true;
                let (c, s, _) = rotation(xx, yy, xy);
                rotate(x, y, c, s);
                norms[p] = dot(x, x);
                norms[q] = dot(y, y);
                let (left, right) = vt.split_at_mut(q * n);
                rotate(&mut left[p * n..(p + 1) * n], &mut right[..n], c, s);
            }
        }
        if changed {
            continue;
        }
        let sizes: Vec<_> = b.chunks_exact(m).map(norm).collect();
        let mut order: Vec<_> = (0..n).collect();
        order.sort_by(|&i, &j| sizes[j].total_cmp(&sizes[i]));
        let mut ut = Vec::with_capacity(m * n);
        let mut singular = Vec::with_capacity(n);
        let mut right = Vec::with_capacity(n * n);
        let mut energy = vec![0_f64; m];
        for k in order {
            right.extend_from_slice(&vt[k * n..(k + 1) * n]);
            let u = &mut b[k * m..(k + 1) * m];
            let size = if sizes[k] <= tol {
                // Complete an orthonormal basis for deficient inputs.
                // Project the least occupied coordinate twice for stability.
                singular.push(0.);
                u.fill(0.);
                let axis = (0..m)
                    .min_by(|&i, &j| energy[i].total_cmp(&energy[j]))
                    .unwrap();
                u[axis] = 1.;
                for _ in 0..2 {
                    for prev in ut.chunks_exact(m) {
                        let projection = dot(u, prev);
                        for (x, y) in u.iter_mut().zip(prev) {
                            *x -= projection * y;
                        }
                    }
                }
                norm(u)
            } else {
                singular.push(sizes[k] * scale);
                sizes[k]
            };
            for (x, sum) in u.iter_mut().zip(&mut energy) {
                *x /= size;
                *sum += *x * *x;
            }
            ut.extend_from_slice(u);
        }
        return Ok(if wide {
            Factors::Svd(columns(&right, n), singular, ut)
        } else {
            Factors::Svd(columns(&ut, n), singular, right)
        });
    }
    Err(CONVERGENCE)
}
