//! Dense square solves and full-column-rank least squares use the same
//! column-pivoted Householder QR. Never form AᵀA or an explicit inverse.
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
    let eps = match dtype {
        Dtype::F16 => 1. / 1024.,
        Dtype::BF16 => 1. / 128.,
        Dtype::F32 => f64::from(f32::EPSILON),
        Dtype::F64 => f64::EPSILON,
    };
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
