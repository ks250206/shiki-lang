//! Dense square solves and full-column-rank least squares use the same
//! column-pivoted Householder QR. Factorizations use partial pivoting,
//! Cholesky or Jacobi rotations, without constructing AᵀA.
use shiki_syntax::Dtype;

const NONFINITE: &str = "non-finite linear system or solution";

pub(crate) fn transpose<T: Copy>(a: &[T], m: usize, n: usize) -> Vec<T> {
    let mut out = a.to_vec();
    for i in 0..m {
        for j in 0..n {
            out[j * m + i] = a[i * n + j];
        }
    }
    out
}

/// The product of an m×k and a k×n matrix, in one fixed order of additions.
pub(crate) fn matmul(a: &[f64], b: &[f64], dims: [usize; 3]) -> Vec<f64> {
    let [m, k, n] = dims;
    let mut out = vec![0.; m * n];
    if m == 0 || k == 0 || n == 0 {
        return out;
    }
    // A block of 256 x 64 entries of `b` stays in L2. Every cell still sums its
    // products in order of `t` (ADR 0473).
    const JB: usize = 64;
    const TB: usize = 256;
    let blocks = (0..n)
        .step_by(JB)
        .flat_map(|j0| (0..k).step_by(TB).map(move |t0| (j0, t0)));
    for (j0, t0) in blocks {
        let j1 = (j0 + JB).min(n);
        let jlen = j1 - j0;
        let t1 = (t0 + TB).min(k);
        let mut i = 0;
        while i + 4 <= m {
            let (a0, rest) = a[i * k..(i + 4) * k].split_at(k);
            let (a1, rest) = rest.split_at(k);
            let (a2, a3) = rest.split_at(k);
            let (o0, rest) = out[i * n..(i + 4) * n].split_at_mut(n);
            let (o1, rest) = rest.split_at_mut(n);
            let (o2, o3) = rest.split_at_mut(n);
            let c0 = &mut o0[j0..j1];
            let c1 = &mut o1[j0..j1];
            let c2 = &mut o2[j0..j1];
            let c3 = &mut o3[j0..j1];
            for t in t0..t1 {
                let bt = &b[t * n + j0..t * n + j1];
                let x0 = a0[t];
                let x1 = a1[t];
                let x2 = a2[t];
                let x3 = a3[t];
                for j in 0..jlen {
                    let bv = bt[j];
                    c0[j] += x0 * bv;
                    c1[j] += x1 * bv;
                    c2[j] += x2 * bv;
                    c3[j] += x3 * bv;
                }
            }
            i += 4;
        }
        while i < m {
            let ai = &a[i * k..(i + 1) * k];
            let ci = &mut out[i * n + j0..i * n + j1];
            for t in t0..t1 {
                let x = ai[t];
                let bt = &b[t * n + j0..t * n + j1];
                for j in 0..jlen {
                    ci[j] += x * bt[j];
                }
            }
            i += 1;
        }
    }
    out
}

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
    let scale = peak(x);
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

fn peak(x: &[f64]) -> f64 {
    x.iter().fold(0.0_f64, |max, t| max.max(t.abs()))
}

// An exact factor that moves a column away from the exponent limits. In
// particular, rounding a subnormal norm to a single bit can make two
// identical columns appear independent. `high` is the factor for a column
// near the overflow threshold.
fn guard(x: &[f64], high: f64) -> f64 {
    let peak = peak(x);
    if peak < 2.0_f64.powi(-768) {
        2.0_f64.powi(512)
    } else if peak > 2.0_f64.powi(768) {
        high
    } else {
        1.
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
    let tol = epsilon(dtype) * m as f64;
    let mut r = columns(a, m);
    let mut cols: Vec<_> = r.chunks_exact_mut(m).collect();
    // The unit of an unknown scales its column. Pivot on the fraction of each
    // column that is independent of those already chosen, so neither the
    // order nor the rank depends on units (ADR 0477).
    let mut scales = Vec::with_capacity(n);
    let mut full = Vec::with_capacity(n);
    for col in &mut cols {
        let scale = guard(col, 2.0_f64.powi(-512));
        for value in col.iter_mut() {
            *value *= scale;
        }
        scales.push(scale);
        full.push(norm(col));
    }
    let mut order: Vec<_> = (0..n).collect();
    let mut coefficients = Vec::with_capacity(n);
    for k in 0..n {
        // Recompute trailing norms instead of downdating squared norms,
        // which loses precision precisely for nearly dependent columns.
        let (mut best, mut size, mut share) = (k, 0., 0.);
        for (j, col) in cols.iter().enumerate().skip(k) {
            let length = norm(&col[k..]);
            // A zero column gives NaN, which is never larger.
            let part = length / full[order[j]];
            if part > share {
                (best, size, share) = (j, length, part);
            }
        }
        if share <= tol {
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
        coefficients.push(c);
    }

    // Solve R z = (Qᵀ b)[0..n], then undo the scales and the permutation.
    let width = b.len() / m;
    let mut out = vec![0.; n * width];
    for (j, source) in columns(b, m).chunks_exact(m).enumerate() {
        // Scaling down can erase a tiny entry which alone determines an
        // unknown. Do it only after an overflow.
        let mut shift = guard(source, 1.);
        loop {
            let mut y: Vec<_> = source.iter().map(|v| v * shift).collect();
            for (k, &c) in coefficients.iter().enumerate() {
                reflect(&cols[k][k + 1..], c, &mut y[k..]);
            }
            let mut finite = true;
            for i in (0..n).rev() {
                for t in i + 1..n {
                    y[i] -= cols[t][i] * y[t];
                }
                y[i] /= cols[i][i];
                let value = y[i] * (scales[order[i]] / shift);
                finite &= crate::science::round(dtype, value).is_finite();
                out[order[i] * width + j] = value;
            }
            if finite {
                break;
            }
            if shift != 1. {
                return Err(NONFINITE);
            }
            shift = 2.0_f64.powi(-128);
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
    let max = peak(values);
    let scale = if max == 0. { 1. } else { max };
    let mut a: Vec<_> = values.iter().map(|v| v / scale).collect();
    let tol = epsilon(dt) * n as f64;
    let result = match op {
        "lu" => eliminate(values, n, scale, tol)?,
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
// Compare each pivot with the largest entry of its original column, which
// has the same unit (ADR 0477). A column that would underflow at the common
// scale gets its own.
fn eliminate(values: &[f64], n: usize, scale: f64, tol: f64) -> Result<Factors, &'static str> {
    let mut a = values.to_vec();
    let mut scales = vec![scale; n];
    let mut limits = vec![tol; n];
    for j in 0..n {
        let max = (0..n).fold(0.0_f64, |max, i| max.max(values[i * n + j].abs()));
        if max != 0. && max / scale < 2.0_f64.powi(-512) {
            scales[j] = max;
        }
        limits[j] = tol * (max / scales[j]);
        for i in 0..n {
            a[i * n + j] /= scales[j];
        }
    }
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
        if size <= limits[k] {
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
                a[i * n + j] *= scales[j];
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
    let t = tau.signum() / (tau.abs() + crate::fmath::hypot(tau, 1.));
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

#[allow(dead_code)]
pub(super) struct ComplexEigen {
    pub(super) values_re: Vec<f64>,
    pub(super) values_im: Vec<f64>,
    pub(super) vectors_re: Vec<f64>,
    pub(super) vectors_im: Vec<f64>,
}

// Overflow-safe complex division (a + i b) / (c + i d) using Smith's formula.
#[allow(dead_code)]
fn cdiv(a: f64, b: f64, c: f64, d: f64) -> (f64, f64) {
    if c.abs() >= d.abs() {
        let r = d / c;
        let den = c + d * r;
        ((a + b * r) / den, (b - a * r) / den)
    } else {
        let r = c / d;
        let den = d + c * r;
        ((a * r + b) / den, (b * r - a) / den)
    }
}

// Canonicalize a 2x2 real block [a b; c d] via orthogonal similarity
// G^T [a b; c d] G with G = [cs -sn; sn cs] (LAPACK DLANV2).
// Returns (cs, sn, is_real_pair).
#[allow(dead_code)]
fn dlanv2(a: f64, b: f64, c: f64, d: f64) -> (f64, f64, bool) {
    if c == 0.0 {
        return (1.0, 0.0, true);
    }
    if b == 0.0 {
        return (0.0, 1.0, true);
    }
    if a == d && (b >= 0.0) != (c >= 0.0) {
        return (1.0, 0.0, false);
    }
    let temp = a - d;
    let p = 0.5 * temp;
    let bcmax = b.abs().max(c.abs());
    let bcmis = b.abs().min(c.abs())
        * (if b >= 0.0 { 1.0 } else { -1.0 })
        * (if c >= 0.0 { 1.0 } else { -1.0 });
    let scale = p.abs().max(bcmax);
    let z = (p / scale) * p + (bcmax / scale) * bcmis;
    if z >= 4.0 * f64::EPSILON {
        let root = scale.sqrt() * z.sqrt();
        let z1 = p + if p >= 0.0 { root } else { -root };
        let tau = crate::fmath::hypot(c, z1);
        return (z1 / tau, c / tau, true);
    }
    let sigma = b + c;
    let tau = crate::fmath::hypot(sigma, temp);
    let mut cs = (0.5 * (1.0 + sigma.abs() / tau)).sqrt();
    let mut sn = -(p / (tau * cs)) * (if sigma >= 0.0 { 1.0 } else { -1.0 });
    let aa = a * cs + b * sn;
    let bb = -a * sn + b * cs;
    let cc = c * cs + d * sn;
    let dd = -c * sn + d * cs;
    let b1 = bb * cs + dd * sn;
    let c1 = -aa * sn + cc * cs;
    if c1 != 0.0 && (b1 == 0.0 || (b1 > 0.0) == (c1 > 0.0)) {
        // Real eigenvalues that nearly coalesced (or lower-triangular defective [m 0; c1 m]):
        // triangularize [m b1; c1 m].
        let (cs2, sn2) = if b1 == 0.0 {
            (0.0, 1.0)
        } else {
            let ab = b1.abs();
            let ac = c1.abs();
            let denom = (ab + ac).sqrt();
            (
                ab.sqrt() / denom,
                ac.sqrt() / denom * (if b1 >= 0.0 { 1.0 } else { -1.0 }),
            )
        };
        let ncs = cs * cs2 - sn * sn2;
        let nsn = sn * cs2 + cs * sn2;
        cs = ncs;
        sn = nsn;
        return (cs, sn, true);
    }
    (cs, sn, c1 == 0.0)
}

#[allow(dead_code)]
fn apply_givens_schur(
    h: &mut [f64],
    q: Option<&mut [f64]>,
    n: usize,
    lo: usize,
    hi: usize,
    cs: f64,
    sn: f64,
) {
    // Left multiply rows lo, hi of H by G^T = [cs sn; -sn cs] for cols lo..n.
    for j in lo..n {
        let x = h[lo * n + j];
        let y = h[hi * n + j];
        h[lo * n + j] = cs * x + sn * y;
        h[hi * n + j] = -sn * x + cs * y;
    }
    // Right multiply cols lo, hi of H by G = [cs -sn; sn cs] for rows 0..=hi.
    for i in 0..=hi {
        let x = h[i * n + lo];
        let y = h[i * n + hi];
        h[i * n + lo] = cs * x + sn * y;
        h[i * n + hi] = -sn * x + cs * y;
    }
    if let Some(q) = q {
        for i in 0..n {
            let x = q[i * n + lo];
            let y = q[i * n + hi];
            q[i * n + lo] = cs * x + sn * y;
            q[i * n + hi] = -sn * x + cs * y;
        }
    }
}

// General (non-symmetric) real eigenvalue decomposition via diagonal balancing,
// Householder upper Hessenberg reduction, Francis implicit double-shift QR to
// canonical real Schur form, and Schur backsubstitution for right eigenvectors.
#[allow(dead_code)]
pub(super) fn eig(
    values: &[f64],
    n: usize,
    compute_vectors: bool,
) -> Result<ComplexEigen, &'static str> {
    if n == 0 || values.len() != n * n {
        return Err("expected a square matrix");
    }
    if values.iter().any(|x| !x.is_finite()) {
        return Err(NONFINITE);
    }
    if n == 1 {
        return Ok(ComplexEigen {
            values_re: vec![values[0]],
            values_im: vec![0.0],
            vectors_re: if compute_vectors { vec![1.0] } else { vec![] },
            vectors_im: if compute_vectors { vec![0.0] } else { vec![] },
        });
    }
    let max_abs = values.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
    if max_abs == 0.0 {
        let mut vre = if compute_vectors {
            vec![0.0; n * n]
        } else {
            vec![]
        };
        if compute_vectors {
            for i in 0..n {
                vre[i * n + i] = 1.0;
            }
        }
        return Ok(ComplexEigen {
            values_re: vec![0.0; n],
            values_im: vec![0.0; n],
            vectors_re: vre,
            vectors_im: if compute_vectors {
                vec![0.0; n * n]
            } else {
                vec![]
            },
        });
    }

    let mut h: Vec<f64> = values.iter().map(|&v| v / max_abs).collect();

    // 1. Parlett-Reinsch / Osborne diagonal similarity balancing by powers of 2.
    let mut bal = vec![1.0; n];
    for _ in 0..64 {
        let mut changed = false;
        for i in 0..n {
            let mut c = 0.0;
            let mut r = 0.0;
            for j in 0..n {
                if i != j {
                    c += h[j * n + i].abs();
                    r += h[i * n + j].abs();
                }
            }
            if c == 0.0 || r == 0.0 {
                continue;
            }
            let mut g = r * 0.5;
            let mut f = 1.0;
            let s = c + r;
            let max_f = 2.0_f64.powi(256);
            let min_f = 2.0_f64.powi(-256);
            let max_bal = 2.0_f64.powi(512);
            let min_bal = 2.0_f64.powi(-512);
            while c < g && f < max_f && c < max_bal {
                f *= 2.0;
                c *= 4.0;
            }
            g = r * 2.0;
            while c >= g && f > min_f && c > min_bal {
                f *= 0.5;
                c *= 0.25;
            }
            let next_bal = bal[i] * f;
            if (c + r) / f < 0.95 * s
                && next_bal.is_finite()
                && next_bal > min_bal
                && next_bal < max_bal
            {
                changed = true;
                let inv_f = 1.0 / f;
                bal[i] = next_bal;
                for j in 0..n {
                    if j != i {
                        h[i * n + j] *= inv_f;
                        h[j * n + i] *= f;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    // 2. Householder upper Hessenberg reduction: H_bal = Q * H * Q^T.
    let mut q = if compute_vectors {
        identity(n)
    } else {
        Vec::new()
    };
    let mut work_v = vec![0.0; n];
    for k in 0..n.saturating_sub(2) {
        let m = n - k - 1;
        let mut col_norm = 0.0_f64;
        let mut col_max = 0.0_f64;
        for i in (k + 1)..n {
            col_max = col_max.max(h[i * n + k].abs());
        }
        if col_max == 0.0 {
            continue;
        }
        for i in (k + 1)..n {
            let s = h[i * n + k] / col_max;
            col_norm += s * s;
        }
        let sigma = col_max * col_norm.sqrt();
        if sigma == 0.0 {
            continue;
        }
        let x0 = h[(k + 1) * n + k];
        let sign = if x0 >= 0.0 { 1.0 } else { -1.0 };
        let u0 = x0 + sign * sigma;
        work_v[0] = 1.0;
        let mut v_sq = 1.0;
        for i in 1..m {
            let vi = h[(k + 1 + i) * n + k] / u0;
            work_v[i] = vi;
            v_sq += vi * vi;
        }
        let beta = 2.0 / v_sq;
        // Left apply: H[k+1..n, k..n] -= beta * v * (v^T * H[k+1..n, k..n]).
        for j in k..n {
            let mut acc = 0.0;
            for i in 0..m {
                acc += work_v[i] * h[(k + 1 + i) * n + j];
            }
            let factor = beta * acc;
            for i in 0..m {
                h[(k + 1 + i) * n + j] -= factor * work_v[i];
            }
        }
        for i in (k + 2)..n {
            h[i * n + k] = 0.0;
        }
        // Right apply: H[0..n, k+1..n] -= beta * (H[0..n, k+1..n] * v) * v^T.
        for i in 0..n {
            let row = i * n + (k + 1);
            let mut acc = 0.0;
            for j in 0..m {
                acc += h[row + j] * work_v[j];
            }
            let factor = beta * acc;
            for j in 0..m {
                h[row + j] -= factor * work_v[j];
            }
        }
        if compute_vectors {
            for i in 0..n {
                let row = i * n + (k + 1);
                let mut acc = 0.0;
                for j in 0..m {
                    acc += q[row + j] * work_v[j];
                }
                let factor = beta * acc;
                for j in 0..m {
                    q[row + j] -= factor * work_v[j];
                }
            }
        }
    }

    // 3. Francis implicit double-shift QR iteration to canonical real Schur form.
    let norm_h: f64 = h.iter().map(|v| v.abs()).sum::<f64>().max(1.0);
    let mut hi = n - 1;
    let mut iter_since_deflate = 0usize;
    let mut total_iter = 0usize;
    let max_iter = 60 * n.max(10);

    while hi > 0 {
        // Scan backwards for a negligible subdiagonal entry.
        let mut lo = 0usize;
        for l in (1..=hi).rev() {
            let mut s = h[(l - 1) * n + (l - 1)].abs() + h[l * n + l].abs();
            if s == 0.0 {
                s = norm_h;
            }
            if h[l * n + (l - 1)].abs() <= f64::EPSILON * s {
                h[l * n + (l - 1)] = 0.0;
                lo = l;
                break;
            }
        }

        if lo == hi {
            // 1x1 real block deflated.
            hi -= 1;
            iter_since_deflate = 0;
            continue;
        }

        if lo == hi - 1 {
            // 2x2 block deflated: put in canonical real Schur form.
            let a = h[lo * n + lo];
            let b = h[lo * n + hi];
            let c = h[hi * n + lo];
            let d = h[hi * n + hi];
            let (cs, sn, is_real) = dlanv2(a, b, c, d);
            if sn != 0.0 || cs != 1.0 {
                let q_opt = if compute_vectors {
                    Some(q.as_mut_slice())
                } else {
                    None
                };
                apply_givens_schur(&mut h, q_opt, n, lo, hi, cs, sn);
            }
            if is_real {
                h[hi * n + lo] = 0.0;
            } else {
                // Equalize diagonals cleanly to enforce canonical 2x2 complex block.
                let mid = 0.5 * (h[lo * n + lo] + h[hi * n + hi]);
                h[lo * n + lo] = mid;
                h[hi * n + hi] = mid;
            }
            if lo == 0 {
                break;
            }
            hi = lo - 1;
            iter_since_deflate = 0;
            continue;
        }

        total_iter += 1;
        iter_since_deflate += 1;
        if total_iter > max_iter {
            return Err("QR eigenvalue iteration did not converge");
        }

        // Compute double-shift trace (s) and determinant (t).
        let (s, t) = if iter_since_deflate.is_multiple_of(10) {
            let w = h[hi * n + (hi - 1)].abs() + h[(hi - 1) * n + (hi - 2)].abs();
            let (c1, c2) = if (iter_since_deflate / 10) % 2 == 1 {
                (0.75, -0.4375)
            } else {
                (0.964, -0.371)
            };
            let diag = c1 * w + h[hi * n + hi];
            (2.0 * diag, diag * diag - c2 * w * w)
        } else {
            let a = h[(hi - 1) * n + (hi - 1)];
            let b = h[(hi - 1) * n + hi];
            let c = h[hi * n + (hi - 1)];
            let d = h[hi * n + hi];
            (a + d, a * d - b * c)
        };

        // Locate two consecutive small subdiagonals to start bulge chasing at m.
        let mut m = hi - 2;
        let mut p;
        let mut qv;
        let mut rv;
        loop {
            let h_mm = h[m * n + m];
            let h_m1m = h[(m + 1) * n + m];
            let h_mm1 = h[m * n + (m + 1)];
            let h_m1m1 = h[(m + 1) * n + (m + 1)];
            let h_m2m1 = h[(m + 2) * n + (m + 1)];
            p = h_mm * (h_mm - s) + t + h_mm1 * h_m1m;
            qv = h_m1m * (h_mm + h_m1m1 - s);
            rv = h_m1m * h_m2m1;
            let sc = p.abs() + qv.abs() + rv.abs();
            if sc != 0.0 {
                p /= sc;
                qv /= sc;
                rv /= sc;
            }
            if m == lo {
                break;
            }
            let lhs = h[m * n + (m - 1)].abs() * (qv.abs() + rv.abs());
            let rhs = f64::EPSILON
                * p.abs()
                * (h[(m - 1) * n + (m - 1)].abs() + h_mm.abs() + h_m1m1.abs());
            if lhs <= rhs {
                break;
            }
            m -= 1;
        }

        for i in (m + 2)..=hi {
            h[i * n + (i - 2)] = 0.0;
            if i > m + 2 {
                h[i * n + (i - 3)] = 0.0;
            }
        }

        // Bulge chasing with 3x3 (and trailing 2x2) Householder reflectors.
        for k in m..hi {
            let not_last = k != hi - 1;
            if k > m {
                p = h[k * n + (k - 1)];
                qv = h[(k + 1) * n + (k - 1)];
                rv = if not_last {
                    h[(k + 2) * n + (k - 1)]
                } else {
                    0.0
                };
            }
            let x = p.abs() + qv.abs() + rv.abs();
            if x == 0.0 {
                continue;
            }
            p /= x;
            qv /= x;
            rv /= x;
            let mut s_norm = (p * p + qv * qv + rv * rv).sqrt();
            if p < 0.0 {
                s_norm = -s_norm;
            }
            if k > m {
                h[k * n + (k - 1)] = -s_norm * x;
                h[(k + 1) * n + (k - 1)] = 0.0;
                if not_last {
                    h[(k + 2) * n + (k - 1)] = 0.0;
                }
            } else if lo != m {
                h[k * n + (k - 1)] = -h[k * n + (k - 1)];
            }
            p += s_norm;
            let vp = p / s_norm;
            let vq = qv / s_norm;
            let vr = rv / s_norm;
            let qq = qv / p;
            let rr = rv / p;

            // Row modification: cols k..n.
            for j in k..n {
                let mut t_val = h[k * n + j] + qq * h[(k + 1) * n + j];
                if not_last {
                    t_val += rr * h[(k + 2) * n + j];
                    h[(k + 2) * n + j] -= t_val * vr;
                }
                h[k * n + j] -= t_val * vp;
                h[(k + 1) * n + j] -= t_val * vq;
            }
            // Column modification: rows 0..=min(k+3, hi).
            let r_end = (k + 3).min(hi);
            for i in 0..=r_end {
                let mut t_val = vp * h[i * n + k] + vq * h[i * n + (k + 1)];
                if not_last {
                    t_val += vr * h[i * n + (k + 2)];
                    h[i * n + (k + 2)] -= t_val * rr;
                }
                h[i * n + k] -= t_val;
                h[i * n + (k + 1)] -= t_val * qq;
            }
            if compute_vectors {
                for i in 0..n {
                    let mut t_val = vp * q[i * n + k] + vq * q[i * n + (k + 1)];
                    if not_last {
                        t_val += vr * q[i * n + (k + 2)];
                        q[i * n + (k + 2)] -= t_val * rr;
                    }
                    q[i * n + k] -= t_val;
                    q[i * n + (k + 1)] -= t_val * qq;
                }
            }
        }
    }

    // 4. Extract eigenvalues (and optional right eigenvectors via Schur backsubstitution).
    let mut vals_re = vec![0.0; n];
    let mut vals_im = vec![0.0; n];
    let mut is_pair_start = vec![false; n];
    let mut idx = 0usize;
    while idx < n {
        if idx + 1 < n && h[(idx + 1) * n + idx] != 0.0 {
            let a = h[idx * n + idx];
            let b = h[idx * n + (idx + 1)];
            let c = h[(idx + 1) * n + idx];
            let d = h[(idx + 1) * n + (idx + 1)];
            let mu = 0.5 * (a + d);
            let disc = 0.25 * (a - d) * (a - d) + b * c;
            if disc < 0.0 {
                let nu = (-disc).sqrt();
                vals_re[idx] = mu;
                vals_im[idx] = nu;
                vals_re[idx + 1] = mu;
                vals_im[idx + 1] = -nu;
                is_pair_start[idx] = true;
            } else {
                // Rotate the 2x2 real block into upper-triangular Schur form while preserving Q H Q^T.
                let (cs, sn, _) = dlanv2(a, b, c, d);
                if sn != 0.0 || cs != 1.0 {
                    let q_opt = if compute_vectors {
                        Some(q.as_mut_slice())
                    } else {
                        None
                    };
                    apply_givens_schur(&mut h, q_opt, n, idx, idx + 1, cs, sn);
                }
                h[(idx + 1) * n + idx] = 0.0;
                vals_re[idx] = h[idx * n + idx];
                vals_im[idx] = 0.0;
                vals_re[idx + 1] = h[(idx + 1) * n + (idx + 1)];
                vals_im[idx + 1] = 0.0;
            }
            idx += 2;
        } else {
            vals_re[idx] = h[idx * n + idx];
            vals_im[idx] = 0.0;
            idx += 1;
        }
    }

    let mut vecs_re = if compute_vectors {
        vec![0.0; n * n]
    } else {
        Vec::new()
    };
    let mut vecs_im = if compute_vectors {
        vec![0.0; n * n]
    } else {
        Vec::new()
    };

    if compute_vectors {
        let eps_norm = (f64::EPSILON * norm_h).max(f64::MIN_POSITIVE);
        let mut y_re = vec![0.0; n];
        let mut y_im = vec![0.0; n];
        let mut k = 0usize;
        while k < n {
            if !is_pair_start[k] {
                // Real eigenvalue lambda = vals_re[k].
                let lam = vals_re[k];
                y_re.fill(0.0);
                y_re[k] = 1.0;
                let mut i = k;
                while i > 0 {
                    i -= 1;
                    if i > 0 && is_pair_start[i - 1] {
                        // 2x2 real block (i-1, i).
                        let m0 = i - 1;
                        let m1 = i;
                        let mut r0 = 0.0;
                        let mut r1 = 0.0;
                        for j in (m1 + 1)..=k {
                            r0 -= h[m0 * n + j] * y_re[j];
                            r1 -= h[m1 * n + j] * y_re[j];
                        }
                        let a00 = h[m0 * n + m0] - lam;
                        let a01 = h[m0 * n + m1];
                        let a10 = h[m1 * n + m0];
                        let a11 = h[m1 * n + m1] - lam;
                        let mut det = a00 * a11 - a01 * a10;
                        if det.abs() < eps_norm * eps_norm {
                            det = if det >= 0.0 {
                                eps_norm * eps_norm
                            } else {
                                -eps_norm * eps_norm
                            };
                        }
                        y_re[m0] = (a11 * r0 - a01 * r1) / det;
                        y_re[m1] = (-a10 * r0 + a00 * r1) / det;
                        let mx = y_re[m0].abs().max(y_re[m1].abs());
                        if mx > 1e100 {
                            let inv = 1.0 / mx;
                            for v in &mut y_re[m0..=k] {
                                *v *= inv;
                            }
                        }
                        i = m0;
                    } else {
                        let mut rhs = 0.0;
                        for j in (i + 1)..=k {
                            rhs -= h[i * n + j] * y_re[j];
                        }
                        let mut denom = h[i * n + i] - lam;
                        if denom.abs() < eps_norm {
                            denom = eps_norm;
                        }
                        y_re[i] = rhs / denom;
                        if y_re[i].abs() > 1e100 {
                            let inv = 1.0 / y_re[i].abs();
                            for v in &mut y_re[i..=k] {
                                *v *= inv;
                            }
                        }
                    }
                }
                // Back-transform v = D * Q * y_re and normalize.
                let base = k * n;
                for r in 0..n {
                    let mut acc = 0.0;
                    for j in 0..=k {
                        acc += q[r * n + j] * y_re[j];
                    }
                    vecs_re[base + r] = acc * bal[r];
                }
                let vnorm = norm(&vecs_re[base..base + n]);
                if vnorm > 0.0 {
                    let mut best_r = 0;
                    let mut best_a = 0.0;
                    for r in 0..n {
                        let a = vecs_re[base + r].abs();
                        if a > best_a {
                            best_a = a;
                            best_r = r;
                        }
                    }
                    let sign = if vecs_re[base + best_r] < 0.0 {
                        -1.0
                    } else {
                        1.0
                    };
                    let inv = sign / vnorm;
                    for r in 0..n {
                        vecs_re[base + r] *= inv;
                    }
                }
                k += 1;
            } else {
                // Complex conjugate pair at (k, k+1): lambda = mu + i * nu (nu > 0).
                let mu = vals_re[k];
                let nu = vals_im[k];
                let k1 = k + 1;
                y_re.fill(0.0);
                y_im.fill(0.0);
                let b = h[k * n + k1];
                let c = h[k1 * n + k];
                if b.abs() >= c.abs() {
                    y_re[k] = -b;
                    y_im[k] = 0.0;
                    y_re[k1] = h[k * n + k] - mu;
                    y_im[k1] = -nu;
                } else {
                    y_re[k] = h[k1 * n + k1] - mu;
                    y_im[k] = -nu;
                    y_re[k1] = -c;
                    y_im[k1] = 0.0;
                }
                let mut i = k;
                while i > 0 {
                    i -= 1;
                    if i > 0 && is_pair_start[i - 1] {
                        let m0 = i - 1;
                        let m1 = i;
                        let (mut r0_re, mut r0_im) = (0.0, 0.0);
                        let (mut r1_re, mut r1_im) = (0.0, 0.0);
                        for j in (m1 + 1)..=k1 {
                            let h0 = h[m0 * n + j];
                            let h1 = h[m1 * n + j];
                            r0_re -= h0 * y_re[j];
                            r0_im -= h0 * y_im[j];
                            r1_re -= h1 * y_re[j];
                            r1_im -= h1 * y_im[j];
                        }
                        // Solve 2x2 complex system (T_block - (mu+i*nu)I) z = r.
                        let a00_re = h[m0 * n + m0] - mu;
                        let a00_im = -nu;
                        let a01_re = h[m0 * n + m1];
                        let a10_re = h[m1 * n + m0];
                        let a11_re = h[m1 * n + m1] - mu;
                        let a11_im = -nu;
                        // det = (a00_re + i*a00_im)*(a11_re + i*a11_im) - a01_re*a10_re
                        let mut det_re = a00_re * a11_re - a00_im * a11_im - a01_re * a10_re;
                        let mut det_im = a00_re * a11_im + a00_im * a11_re;
                        if det_re.abs() + det_im.abs() < eps_norm * eps_norm {
                            det_re = eps_norm * eps_norm;
                            det_im = 0.0;
                        }
                        // num0 = a11 * r0 - a01 * r1
                        let n0_re = a11_re * r0_re - a11_im * r0_im - a01_re * r1_re;
                        let n0_im = a11_re * r0_im + a11_im * r0_re - a01_re * r1_im;
                        // num1 = -a10 * r0 + a00 * r1
                        let n1_re = -a10_re * r0_re + (a00_re * r1_re - a00_im * r1_im);
                        let n1_im = -a10_re * r0_im + (a00_re * r1_im + a00_im * r1_re);
                        let (z0_re, z0_im) = cdiv(n0_re, n0_im, det_re, det_im);
                        let (z1_re, z1_im) = cdiv(n1_re, n1_im, det_re, det_im);
                        y_re[m0] = z0_re;
                        y_im[m0] = z0_im;
                        y_re[m1] = z1_re;
                        y_im[m1] = z1_im;
                        let mx = z0_re
                            .abs()
                            .max(z0_im.abs())
                            .max(z1_re.abs())
                            .max(z1_im.abs());
                        if mx > 1e100 {
                            let inv = 1.0 / mx;
                            for j in m0..=k1 {
                                y_re[j] *= inv;
                                y_im[j] *= inv;
                            }
                        }
                        i = m0;
                    } else {
                        let (mut rhs_re, mut rhs_im) = (0.0, 0.0);
                        for j in (i + 1)..=k1 {
                            let hij = h[i * n + j];
                            rhs_re -= hij * y_re[j];
                            rhs_im -= hij * y_im[j];
                        }
                        let mut d_re = h[i * n + i] - mu;
                        let d_im = -nu;
                        if d_re.abs() + d_im.abs() < eps_norm {
                            d_re = eps_norm;
                        }
                        let (zi_re, zi_im) = cdiv(rhs_re, rhs_im, d_re, d_im);
                        y_re[i] = zi_re;
                        y_im[i] = zi_im;
                        let mx = zi_re.abs().max(zi_im.abs());
                        if mx > 1e100 {
                            let inv = 1.0 / mx;
                            for j in i..=k1 {
                                y_re[j] *= inv;
                                y_im[j] *= inv;
                            }
                        }
                    }
                }
                let base0 = k * n;
                let base1 = k1 * n;
                let mut max_elem = 0.0_f64;
                let mut best_r = 0usize;
                for r in 0..n {
                    let mut ar = 0.0;
                    let mut ai = 0.0;
                    for j in 0..=k1 {
                        let q_rj = q[r * n + j];
                        ar += q_rj * y_re[j];
                        ai += q_rj * y_im[j];
                    }
                    ar *= bal[r];
                    ai *= bal[r];
                    vecs_re[base0 + r] = ar;
                    vecs_im[base0 + r] = ai;
                    let mag = crate::fmath::hypot(ar, ai);
                    if mag > max_elem {
                        max_elem = mag;
                        best_r = r;
                    }
                }
                // Normalize to unit complex 2-norm and rotate phase so largest entry is real positive.
                if max_elem > 0.0 {
                    let mut sum_sq = 0.0;
                    for r in 0..n {
                        let ar = vecs_re[base0 + r] / max_elem;
                        let ai = vecs_im[base0 + r] / max_elem;
                        sum_sq += ar * ar + ai * ai;
                    }
                    let inv_norm = 1.0 / (max_elem * sum_sq.sqrt());
                    let br = vecs_re[base0 + best_r];
                    let bi = vecs_im[base0 + best_r];
                    let bmag = crate::fmath::hypot(br, bi);
                    let pr = (br / bmag) * inv_norm;
                    let pi = (-bi / bmag) * inv_norm;
                    for r in 0..n {
                        let ar = vecs_re[base0 + r];
                        let ai = vecs_im[base0 + r];
                        let nr = ar * pr - ai * pi;
                        let ni = ar * pi + ai * pr;
                        vecs_re[base0 + r] = nr;
                        vecs_im[base0 + r] = ni;
                        vecs_re[base1 + r] = nr;
                        vecs_im[base1 + r] = -ni;
                    }
                }
                k += 2;
            }
        }
    }

    // Restore scale max_abs on eigenvalues and sort deterministically by (-|lambda|, -re, -im).
    for i in 0..n {
        vals_re[i] *= max_abs;
        vals_im[i] *= max_abs;
        if !vals_re[i].is_finite() || !vals_im[i].is_finite() {
            return Err(NONFINITE);
        }
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&i, &j| {
        let mi = crate::fmath::hypot(vals_re[i], vals_im[i]);
        let mj = crate::fmath::hypot(vals_re[j], vals_im[j]);
        mj.total_cmp(&mi)
            .then_with(|| vals_re[j].total_cmp(&vals_re[i]))
            .then_with(|| vals_im[j].total_cmp(&vals_im[i]))
    });

    let mut out_re = Vec::with_capacity(n);
    let mut out_im = Vec::with_capacity(n);
    let mut out_vre = if compute_vectors {
        Vec::with_capacity(n * n)
    } else {
        Vec::new()
    };
    let mut out_vim = if compute_vectors {
        Vec::with_capacity(n * n)
    } else {
        Vec::new()
    };
    for &i in &order {
        out_re.push(vals_re[i]);
        out_im.push(vals_im[i]);
        if compute_vectors {
            out_vre.extend_from_slice(&vecs_re[i * n..(i + 1) * n]);
            out_vim.extend_from_slice(&vecs_im[i * n..(i + 1) * n]);
        }
    }
    Ok(ComplexEigen {
        values_re: out_re,
        values_im: out_im,
        vectors_re: out_vre,
        vectors_im: out_vim,
    })
}
