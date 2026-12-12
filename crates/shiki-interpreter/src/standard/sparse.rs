//! Compact row storage. All internal rows are sorted with unique columns.
use super::Data;

pub(super) const N: usize = 65_536;
pub(super) const NNZ: usize = 524_288;
pub(super) const WORK: usize = 1_000_000_000;
pub(super) const NONFINITE: &str = "non-finite linear algebra result";

pub(super) fn finite(x: f64) -> Data<f64> {
    if x.is_finite() {
        Ok(x)
    } else {
        Err(NONFINITE.into())
    }
}

pub(super) struct Matrix {
    pub(super) cols: usize,
    pub(super) offsets: Vec<usize>,
    pub(super) columns: Vec<usize>,
    pub(super) values: Vec<f64>,
}

impl Matrix {
    pub(super) fn new(cols: usize) -> Self {
        Self {
            cols,
            offsets: vec![0],
            columns: vec![],
            values: vec![],
        }
    }
    pub(super) fn rows(&self) -> usize {
        self.offsets.len() - 1
    }
    pub(super) fn row(&self, i: usize) -> std::ops::Range<usize> {
        self.offsets[i]..self.offsets[i + 1]
    }
    pub(super) fn entry(&self, i: usize, j: usize) -> f64 {
        let range = self.row(i);
        self.columns[range.clone()]
            .binary_search(&j)
            .map_or(0., |k| self.values[range.start + k])
    }

    // Merge duplicates in input order, including periodic neighbours that
    // coincide on an axis with only one or two cells.
    pub(super) fn push(&mut self, row: &mut [(usize, f64)]) -> Data<()> {
        row.sort_by_key(|v| v.0);
        let mut k = 0;
        while k < row.len() {
            let j = row[k].0;
            if j >= self.cols {
                return Err("column outside sparse matrix".into());
            }
            let mut x = 0.;
            while k < row.len() && row[k].0 == j {
                x = finite(x + row[k].1)?;
                k += 1;
            }
            if x != 0. {
                self.columns.push(j);
                self.values.push(x);
            }
        }
        if self.values.len() > NNZ {
            return Err("sparse entry limit exceeded".into());
        }
        self.offsets.push(self.values.len());
        Ok(())
    }

    pub(super) fn assemble(
        rows: usize,
        cols: usize,
        indices: &[usize],
        columns: &[usize],
        values: &[f64],
        coo: bool,
    ) -> Data<Self> {
        if columns.len() != values.len() {
            return Err("sparse value count mismatch".into());
        }
        let mut a = Self::new(cols);
        if coo {
            if indices.len() != columns.len() {
                return Err("COO length mismatch".into());
            }
            let mut counts = vec![0usize; rows];
            for &i in indices {
                *counts.get_mut(i).ok_or("row outside sparse matrix")? += 1;
            }
            let mut starts = Vec::with_capacity(rows + 1);
            let mut total = 0usize;
            for &c in &counts {
                starts.push(total);
                total += c;
            }
            starts.push(total);
            let mut flat = vec![(0usize, 0.0f64); total];
            let mut pos = starts[..rows].to_vec();
            for ((&i, &j), &v) in indices.iter().zip(columns).zip(values) {
                flat[pos[i]] = (j, v);
                pos[i] += 1;
            }
            for i in 0..rows {
                a.push(&mut flat[starts[i]..starts[i + 1]])?;
            }
        } else {
            validate(rows, cols, indices, columns, values)?;
            let mut row = Vec::new();
            for i in 0..rows {
                row.clear();
                for k in indices[i]..indices[i + 1] {
                    row.push((columns[k], values[k]));
                }
                a.push(&mut row)?;
            }
        }
        Ok(a)
    }

    // Revalidate the raw arrays even when a guest bypasses the constructor.
    pub(super) fn checked(
        rows: usize,
        cols: usize,
        offsets: Vec<usize>,
        columns: Vec<usize>,
        values: Vec<f64>,
    ) -> Data<Self> {
        validate(rows, cols, &offsets, &columns, &values)?;
        for range in offsets.windows(2) {
            if columns[range[0]..range[1]].windows(2).any(|p| p[0] >= p[1]) {
                return Err("expected canonical CSR, construct with sparse.csr or coo".into());
            }
        }
        Ok(Self {
            cols,
            offsets,
            columns,
            values,
        })
    }

    pub(super) fn mul(&self, x: &[f64], out: &mut [f64]) -> Data<()> {
        if self.cols != x.len() || self.rows() != out.len() {
            return Err("matrix/vector size mismatch".into());
        }
        for (i, y) in out.iter_mut().enumerate() {
            let mut sum = 0.;
            for k in self.row(i) {
                sum += self.values[k] * x[self.columns[k]];
            }
            *y = finite(sum)?;
        }
        Ok(())
    }

    fn symmetric(&self) -> Data<()> {
        for i in 0..self.rows() {
            for k in self.row(i) {
                let j = self.columns[k];
                if j == i {
                    continue;
                }
                let (x, y) = (self.values[k], self.entry(j, i));
                if (x - y).abs() > 1e-12 * x.abs().max(y.abs()) {
                    return Err("expected symmetric matrix".into());
                }
            }
        }
        Ok(())
    }
}

fn validate(rows: usize, cols: usize, p: &[usize], j: &[usize], x: &[f64]) -> Data<()> {
    if p.len() != rows + 1
        || p[0] != 0
        || p[rows] != x.len()
        || j.len() != x.len()
        || p.windows(2).any(|a| a[0] > a[1])
        || j.iter().any(|&c| c >= cols)
    {
        return Err("invalid CSR dimensions, offsets or columns".into());
    }
    Ok(())
}

// Compact bands are stored by row. Entry (i,j) is in slot lower+j-i.
// This is Thomas elimination for lower=upper=1. No dense expansion.
pub(super) fn banded(
    lower: usize,
    upper: usize,
    mut a: Vec<f64>,
    mut b: Vec<f64>,
) -> Data<Vec<f64>> {
    let n = b.len();
    if n == 0 || lower >= n || upper >= n {
        return Err("invalid bandwidth".into());
    }
    let width = lower + upper + 1;
    if n.checked_mul(width) != Some(a.len()) || a.len().saturating_mul(upper + 1) > WORK {
        return Err("invalid or excessive band storage".into());
    }
    let at = |i: usize, j: usize| i * width + lower + j - i;
    for i in 0..n {
        let pivot = a[at(i, i)];
        let end = (i + upper + 1).min(n);
        let scale = (i..end).map(|j| a[at(i, j)].abs()).fold(0., f64::max);
        if pivot.abs() <= f64::EPSILON * scale {
            return Err("unsafe band pivot, use a pivoted solve".into());
        }
        for j in i + 1..(i + lower + 1).min(n) {
            let multiplier = finite(a[at(j, i)] / pivot)?;
            for k in i + 1..end {
                let t = at(j, k);
                a[t] = finite(a[t] - multiplier * a[at(i, k)])?;
            }
            b[j] = finite(b[j] - multiplier * b[i])?;
        }
    }
    for i in (0..n).rev() {
        let mut x = b[i];
        for j in i + 1..(i + upper + 1).min(n) {
            x -= a[at(i, j)] * b[j];
        }
        b[i] = finite(x / a[at(i, i)])?;
    }
    Ok(b)
}

pub(super) fn thomas(lo: &[f64], diag: &[f64], up: &[f64], b: Vec<f64>) -> Data<Vec<f64>> {
    let n = b.len();
    if diag.len() != n || lo.len() + 1 != n || up.len() + 1 != n {
        return Err("expected tridiagonal lengths n-1,n,n-1 and n".into());
    }
    if n == 1 {
        return banded(0, 0, diag.to_vec(), b);
    }
    let mut a = vec![0.; 3 * n];
    for i in 0..n {
        if i > 0 {
            a[3 * i] = lo[i - 1];
        }
        a[3 * i + 1] = diag[i];
        if i + 1 < n {
            a[3 * i + 2] = up[i];
        }
    }
    banded(1, 1, a, b)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Method {
    Cg,
    MeanZeroCg,
    Bicgstab,
}

enum Preconditioner {
    Identity,
    Jacobi(Vec<f64>),
    // Flat CSR IC(0) keeps exactly the original strictly lower sparsity pattern.
    Cholesky {
        offsets: Vec<usize>,
        cols: Vec<usize>,
        vals: Vec<f64>,
        diag: Vec<f64>,
    },
}

impl Preconditioner {
    fn build(a: &Matrix, mode: i64, method: Method) -> Data<Self> {
        let cg = method != Method::Bicgstab;
        if a.rows() != a.cols {
            return Err("expected square sparse matrix".into());
        }
        if cg || mode == 2 {
            a.symmetric()?;
        }
        let mut diag: Vec<_> = (0..a.cols).map(|i| a.entry(i, i)).collect();
        // The one-cell Neumann/periodic operator is identically zero.
        if method == Method::MeanZeroCg && a.cols == 1 {
            diag[0] = 1.;
        }
        if cg && diag.iter().any(|&x| x <= 0.) {
            return Err("CG requires positive definite input".into());
        }
        match mode {
            0 => Ok(Self::Identity),
            1 if diag.contains(&0.) => Err("zero Jacobi diagonal".into()),
            1 => Ok(Self::Jacobi(diag)),
            2 => {
                // Anchor one cell in the *preconditioner only*. The actual
                // system remains singular and is solved on the mean-zero space.
                if method == Method::MeanZeroCg {
                    diag[0] = finite(2. * diag[0])?;
                }
                let est = a.values.len() / 2 + 1;
                let mut offsets = Vec::with_capacity(a.cols + 1);
                offsets.push(0);
                let mut cols = Vec::with_capacity(est);
                let mut vals = Vec::with_capacity(est);
                let mut work = 0;
                for i in 0..a.cols {
                    let row_start = cols.len();
                    let mut d = diag[i];
                    for k in a.row(i) {
                        let j = a.columns[k];
                        if j >= i {
                            break;
                        }
                        let mut v = a.values[k];
                        let prev_start = offsets[j];
                        let prev_end = offsets[j + 1];
                        let row_len = cols.len() - row_start;
                        let prev_len = prev_end - prev_start;
                        work += row_len + prev_len;
                        if work > WORK {
                            return Err("IC(0) work limit exceeded".into());
                        }
                        let (mut p, mut q) = (row_start, prev_start);
                        let row_end = cols.len();
                        while p < row_end && q < prev_end {
                            let (l, r) = (cols[p], cols[q]);
                            if l == r {
                                v -= vals[p] * vals[q];
                            }
                            if l <= r {
                                p += 1;
                            }
                            if r <= l {
                                q += 1;
                            }
                        }
                        v = finite(v / diag[j])?;
                        d -= v * v;
                        cols.push(j);
                        vals.push(v);
                    }
                    if d <= 0. {
                        return Err("nonpositive incomplete Cholesky pivot".into());
                    }
                    diag[i] = finite(d.sqrt())?;
                    offsets.push(cols.len());
                }
                Ok(Self::Cholesky {
                    offsets,
                    cols,
                    vals,
                    diag,
                })
            }
            _ => Err("unknown preconditioner".into()),
        }
    }
    fn apply(&self, r: &[f64], z: &mut [f64]) -> Data<()> {
        match self {
            Self::Identity => z.copy_from_slice(r),
            Self::Jacobi(d) => {
                for ((x, y), t) in z.iter_mut().zip(r).zip(d) {
                    *x = finite(y / t)?;
                }
            }
            Self::Cholesky {
                offsets,
                cols,
                vals,
                diag,
            } => {
                for i in 0..r.len() {
                    let mut x = r[i];
                    for k in offsets[i]..offsets[i + 1] {
                        x -= vals[k] * z[cols[k]];
                    }
                    z[i] = finite(x / diag[i])?;
                }
                for i in (0..r.len()).rev() {
                    let zi = finite(z[i] / diag[i])?;
                    z[i] = zi;
                    for k in offsets[i]..offsets[i + 1] {
                        z[cols[k]] -= vals[k] * zi;
                    }
                }
            }
        }
        Ok(())
    }
}

fn dot(a: &[f64], b: &[f64]) -> Data<f64> {
    finite(a.iter().zip(b).map(|(x, y)| x * y).sum())
}
fn norm(x: &[f64]) -> Data<f64> {
    let scale = x.iter().fold(0_f64, |m, v| m.max(v.abs()));
    if scale == 0. {
        return Ok(0.);
    }
    finite(scale * x.iter().map(|v| (v / scale).powi(2)).sum::<f64>().sqrt())
}
fn mean(x: &[f64]) -> Data<f64> {
    let (mut sum, mut correction) = (0., 0.);
    for v in x {
        let y = v - correction;
        let next = finite(sum + y)?;
        correction = (next - sum) - y;
        sum = next;
    }
    Ok(sum / x.len() as f64)
}
fn project(x: &mut [f64]) -> Data<()> {
    let m = mean(x)?;
    for v in x {
        *v = finite(*v - m)?;
    }
    Ok(())
}

pub(super) struct Solution {
    pub(super) x: Vec<f64>,
    pub(super) iterations: usize,
    pub(super) relative: f64,
}

pub(super) struct Solver {
    a: Matrix,
    pc: Preconditioner,
    tolerance: f64,
    iterations: usize,
    method: Method,
    remaining: usize,
}
impl Solver {
    pub(super) fn new(
        a: Matrix,
        mode: i64,
        tol: f64,
        iterations: usize,
        method: Method,
    ) -> Data<Self> {
        if !(0. < tol && tol < 1.) || !(1..=1_000_000).contains(&iterations) {
            return Err("invalid relative tolerance or iteration limit".into());
        }
        let pc = Preconditioner::build(&a, mode, method)?;
        let remaining = WORK / (a.cols + a.values.len());
        Ok(Self {
            a,
            pc,
            tolerance: tol,
            iterations,
            method,
            remaining,
        })
    }
    fn step(&mut self) -> Data<()> {
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or("sparse work limit exceeded")?;
        Ok(())
    }
    fn residual(&self, b: &[f64], x: &[f64], out: &mut [f64]) -> Data<f64> {
        self.a.mul(x, out)?;
        for (r, t) in out.iter_mut().zip(b) {
            *r = finite(t - *r)?;
        }
        norm(out)
    }
    pub(super) fn solve(&mut self, b: &[f64], x: Vec<f64>) -> Data<Solution> {
        if b.len() != self.a.cols || x.len() != b.len() {
            return Err("right-hand side size mismatch".into());
        }
        let length = norm(b)?;
        if length == 0. {
            return Ok(Solution {
                x: vec![0.; b.len()],
                iterations: 0,
                relative: 0.,
            });
        }
        if self.method == Method::MeanZeroCg
            && mean(b)?.abs() * (b.len() as f64).sqrt() > 1e-12 * length
        {
            return Err("Poisson source plus boundary load must have zero mean".into());
        }
        let mut r = vec![0.; b.len()];
        let initial = self.residual(b, &x, &mut r)? / length;
        if initial <= self.tolerance {
            return Ok(Solution {
                x,
                iterations: 0,
                relative: initial,
            });
        }
        if self.method != Method::Bicgstab {
            self.conjugate(b, length, x, r)
        } else {
            self.bicgstab(b, length, x, r)
        }
    }

    fn conjugate(
        &mut self,
        b: &[f64],
        length: f64,
        mut x: Vec<f64>,
        mut r: Vec<f64>,
    ) -> Data<Solution> {
        let n = b.len();
        let mut p = vec![0.; n];
        let mut ap = p.clone();
        let mut z = p.clone();
        let mut previous: Option<f64> = None;
        for iterations in 1..=self.iterations {
            self.step()?;
            // Restrict both sides of M⁻¹ to the space orthogonal to constants.
            if self.method == Method::MeanZeroCg {
                project(&mut r)?;
            }
            self.pc.apply(&r, &mut z)?;
            if self.method == Method::MeanZeroCg {
                project(&mut z)?;
            }
            let rho = dot(&r, &z)?;
            if rho <= 0. {
                return Err("CG breakdown".into());
            }
            if let Some(old) = previous {
                let beta = rho / old;
                for i in 0..n {
                    p[i] = z[i] + beta * p[i];
                }
            } else {
                p.copy_from_slice(&z);
            }
            self.a.mul(&p, &mut ap)?;
            let curvature = dot(&p, &ap)?;
            if curvature <= 0. {
                return Err("nonpositive CG curvature".into());
            }
            let alpha = finite(rho / curvature)?;
            let mut r_sq = 0.0;
            let mut x_acc = 0.0;
            for i in 0..n {
                let xi = x[i] + alpha * p[i];
                let ri = r[i] - alpha * ap[i];
                x[i] = xi;
                r[i] = ri;
                x_acc += xi;
                r_sq += ri * ri;
            }
            if !x_acc.is_finite() {
                for &xi in &x {
                    finite(xi)?;
                }
            }
            let r_norm = if r_sq.is_finite() && r_sq > 1e-280 && r_sq < 1e280 {
                r_sq.sqrt()
            } else {
                for &ri in &r {
                    finite(ri)?;
                }
                norm(&r)?
            };
            previous = Some(rho);
            if r_norm / length <= self.tolerance {
                if self.method == Method::MeanZeroCg {
                    project(&mut x)?;
                }
                // Check the actual residual, restarting on round-off drift.
                let relative = self.residual(b, &x, &mut r)? / length;
                if relative <= self.tolerance {
                    return Ok(Solution {
                        x,
                        iterations,
                        relative,
                    });
                }
                previous = None;
            }
        }
        Err("CG iteration limit reached".into())
    }

    fn bicgstab(
        &mut self,
        b: &[f64],
        length: f64,
        mut x: Vec<f64>,
        mut r: Vec<f64>,
    ) -> Data<Solution> {
        let n = b.len();
        let shadow = r.clone();
        let mut p = vec![0.; n];
        let mut v = p.clone();
        let mut z = p.clone();
        let mut t = p.clone();
        let mut work = p.clone();
        let (mut last, mut alpha, mut omega) = (1., 1., 1.);
        for iterations in 1..=self.iterations {
            self.step()?;
            let rho = dot(&shadow, &r)?;
            if rho == 0. || omega == 0. {
                return Err("BiCGSTAB breakdown".into());
            }
            let beta = finite((rho / last) * (alpha / omega))?;
            for i in 0..n {
                p[i] = r[i] + beta * (p[i] - omega * v[i]);
            }
            self.pc.apply(&p, &mut z)?;
            self.a.mul(&z, &mut v)?;
            alpha = finite(rho / dot(&shadow, &v)?)?;
            for i in 0..n {
                x[i] = finite(x[i] + alpha * z[i])?;
                r[i] = finite(r[i] - alpha * v[i])?;
            }
            if norm(&r)? / length <= self.tolerance {
                let relative = self.residual(b, &x, &mut work)? / length;
                if relative <= self.tolerance {
                    return Ok(Solution {
                        x,
                        iterations,
                        relative,
                    });
                }
            }
            self.pc.apply(&r, &mut z)?;
            self.a.mul(&z, &mut t)?;
            omega = finite(dot(&t, &r)? / dot(&t, &t)?)?;
            for i in 0..n {
                x[i] = finite(x[i] + omega * z[i])?;
                r[i] = finite(r[i] - omega * t[i])?;
            }
            if norm(&r)? / length <= self.tolerance {
                let relative = self.residual(b, &x, &mut work)? / length;
                if relative <= self.tolerance {
                    return Ok(Solution {
                        x,
                        iterations,
                        relative,
                    });
                }
            }
            last = rho;
        }
        Err("BiCGSTAB iteration limit reached".into())
    }
}
