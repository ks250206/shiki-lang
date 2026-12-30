//! Compact row storage. All internal rows are sorted with unique columns.
use super::Data;

// Enough for 512 x 512 five-point and 64^3 seven-point operators (ADR 0090);
// WORK still bounds the time of every solve and time step.
pub(super) const N: usize = 262_144;
pub(super) const NNZ: usize = 2_097_152;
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

fn symmetric_adjacency(a: &Matrix) -> Vec<Vec<usize>> {
    let n = a.cols;
    let mut adj = vec![Vec::<usize>::new(); n];
    for i in 0..n {
        for k in a.row(i) {
            let j = a.columns[k];
            if i != j {
                adj[i].push(j);
                adj[j].push(i);
            }
        }
    }
    for nbrs in &mut adj {
        nbrs.sort_unstable();
        nbrs.dedup();
    }
    adj
}

fn rcm_ordering(adj: &[Vec<usize>]) -> Vec<usize> {
    use std::collections::VecDeque;
    let n = adj.len();
    let mut visited = vec![false; n];
    let mut dist = vec![0usize; n];
    let mut seen_stamp = vec![0usize; n];
    let mut stamp = 0usize;
    let mut queue = VecDeque::new();
    let mut perm = Vec::with_capacity(n);

    // Process every connected component independently.
    for seed in 0..n {
        if visited[seed] {
            continue;
        }
        // George-Liu pseudo-peripheral start node search.
        let mut start = seed;
        let mut best_depth = 0usize;
        for _ in 0..6 {
            stamp += 1;
            queue.clear();
            seen_stamp[start] = stamp;
            dist[start] = 0;
            queue.push_back(start);
            let mut max_d = 0usize;
            let mut candidate = start;
            let mut cand_deg = usize::MAX;
            while let Some(u) = queue.pop_front() {
                let du = dist[u];
                if du > max_d {
                    max_d = du;
                    candidate = u;
                    cand_deg = adj[u].len();
                } else if du == max_d
                    && (adj[u].len() < cand_deg || (adj[u].len() == cand_deg && u < candidate))
                {
                    candidate = u;
                    cand_deg = adj[u].len();
                }
                for &v in &adj[u] {
                    if !visited[v] && seen_stamp[v] != stamp {
                        seen_stamp[v] = stamp;
                        dist[v] = du + 1;
                        queue.push_back(v);
                    }
                }
            }
            if max_d > best_depth {
                best_depth = max_d;
                start = candidate;
            } else {
                break;
            }
        }

        // Cuthill-McKee BFS ordering, then reverse for RCM.
        let comp_start = perm.len();
        queue.clear();
        visited[start] = true;
        queue.push_back(start);
        let mut nbr_buf = Vec::new();
        while let Some(u) = queue.pop_front() {
            perm.push(u);
            nbr_buf.clear();
            for &v in &adj[u] {
                if !visited[v] {
                    visited[v] = true;
                    nbr_buf.push(v);
                }
            }
            nbr_buf.sort_unstable_by_key(|&v| (adj[v].len(), v));
            for &v in &nbr_buf {
                queue.push_back(v);
            }
        }
        perm[comp_start..].reverse();
    }
    perm
}

fn min_degree_ordering(mut adj: Vec<Vec<usize>>) -> Vec<usize> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let n = adj.len();
    let mut eliminated = vec![false; n];
    let mut heap = BinaryHeap::with_capacity(n);
    for (u, nbrs) in adj.iter().enumerate() {
        heap.push(Reverse((nbrs.len(), u)));
    }
    let mut perm = Vec::with_capacity(n);
    let mut merged = Vec::new();
    let mut work = 0usize;
    let work_cap = WORK / 16;

    while let Some(Reverse((deg, u))) = heap.pop() {
        if eliminated[u] || adj[u].len() != deg {
            continue;
        }
        if deg > 512 || work > work_cap {
            // Fall back cleanly for dense fill-in graphs: append remaining nodes by degree.
            let mut rest: Vec<usize> = (0..n).filter(|&i| !eliminated[i]).collect();
            rest.sort_unstable_by_key(|&i| (adj[i].len(), i));
            perm.extend(rest);
            break;
        }
        eliminated[u] = true;
        perm.push(u);
        let nbrs = std::mem::take(&mut adj[u]);
        for &v in &nbrs {
            if eliminated[v] {
                continue;
            }
            // Merge sorted adj[v] (without u) and nbrs (without v).
            let old = &adj[v];
            work += old.len() + nbrs.len() + 1;
            merged.clear();
            merged.reserve(old.len() + nbrs.len());
            let (mut i, mut j) = (0usize, 0usize);
            while i < old.len() && j < nbrs.len() {
                let a = old[i];
                let b = nbrs[j];
                if a == u || eliminated[a] {
                    i += 1;
                    continue;
                }
                if b == v || eliminated[b] {
                    j += 1;
                    continue;
                }
                if a < b {
                    merged.push(a);
                    i += 1;
                } else if b < a {
                    merged.push(b);
                    j += 1;
                } else {
                    merged.push(a);
                    i += 1;
                    j += 1;
                }
            }
            while i < old.len() {
                let a = old[i];
                if a != u && !eliminated[a] {
                    merged.push(a);
                }
                i += 1;
            }
            while j < nbrs.len() {
                let b = nbrs[j];
                if b != v && !eliminated[b] {
                    merged.push(b);
                }
                j += 1;
            }
            adj[v].clear();
            adj[v].extend_from_slice(&merged);
            heap.push(Reverse((adj[v].len(), v)));
        }
    }
    perm
}

pub(super) fn compute_ordering(a: &Matrix, mode: i64) -> Data<Vec<usize>> {
    if a.rows() != a.cols {
        return Err("expected square sparse matrix".into());
    }
    let n = a.cols;
    match mode {
        0 => Ok((0..n).collect()),
        1 => Ok(rcm_ordering(&symmetric_adjacency(a))),
        2 => Ok(min_degree_ordering(symmetric_adjacency(a))),
        _ => Err("unknown sparse ordering".into()),
    }
}

fn check_permutation(perm: &[usize], n: usize) -> Data<()> {
    if perm.len() != n {
        return Err("sparse permutation length mismatch".into());
    }
    let mut seen = vec![false; n];
    for &p in perm {
        if p >= n || seen[p] {
            return Err("invalid sparse permutation".into());
        }
        seen[p] = true;
    }
    Ok(())
}

pub(super) struct CholeskyFactor {
    pub(super) l: Matrix,
    pub(super) perm: Vec<usize>,
}

// Up-looking sparse Cholesky factorization P A P^T = L L^T for SPD CSR matrices.
pub(super) fn sparse_cholesky(a: &Matrix, ordering: i64) -> Data<CholeskyFactor> {
    if a.rows() != a.cols {
        return Err("sparse Cholesky requires a square matrix".into());
    }
    a.symmetric()?;
    let n = a.cols;
    let perm = compute_ordering(a, ordering)?;
    let mut inv_perm = vec![0usize; n];
    for (new_i, &old_i) in perm.iter().enumerate() {
        inv_perm[old_i] = new_i;
    }

    // Build upper triangle of B = P A P^T by column (i <= j) and extract diagonals.
    let mut b_upper = vec![Vec::<(usize, f64)>::new(); n];
    let mut b_diag = vec![0.0_f64; n];
    for old_i in 0..n {
        let ni = inv_perm[old_i];
        for k in a.row(old_i) {
            let nj = inv_perm[a.columns[k]];
            let val = finite(a.values[k])?;
            if ni == nj {
                b_diag[ni] = val;
            } else if ni < nj {
                b_upper[nj].push((ni, val));
            }
        }
    }
    for col in &mut b_upper {
        col.sort_unstable_by_key(|&(i, _)| i);
    }
    if b_diag.iter().any(|&d| d <= 0.0) {
        return Err("matrix is not positive definite".into());
    }

    // Elimination tree parent[0..n] via path compression (Liu 1990).
    let mut parent = vec![usize::MAX; n];
    let mut ancestor = vec![usize::MAX; n];
    for (k, col) in b_upper.iter().enumerate() {
        for &(i, _) in col {
            let mut r = i;
            while r != usize::MAX && r < k {
                let next = ancestor[r];
                ancestor[r] = k;
                if next == usize::MAX {
                    parent[r] = k;
                }
                r = next;
            }
        }
    }

    // Up-looking Cholesky: compute row k of L in sorted CSR order while maintaining
    // strictly lower columns of L for O(flops) sparse forward substitution.
    let mut l_col = vec![Vec::<(usize, f64)>::new(); n];
    let mut l_diag = vec![0.0_f64; n];
    let mut l_offsets = Vec::with_capacity(n + 1);
    l_offsets.push(0);
    let mut l_cols = Vec::with_capacity(a.values.len());
    let mut l_vals = Vec::with_capacity(a.values.len());

    let mut x = vec![0.0_f64; n];
    let mut mark = vec![0usize; n];
    let mut pattern = Vec::new();
    let mut work = 0usize;

    for k in 0..n {
        pattern.clear();
        let stamp = k + 1;
        for &(i, val) in &b_upper[k] {
            x[i] = val;
            let mut r = i;
            while r != usize::MAX && r < k && mark[r] != stamp {
                mark[r] = stamp;
                pattern.push(r);
                r = parent[r];
            }
        }
        pattern.sort_unstable();

        let mut d = b_diag[k];
        for &j in &pattern {
            let l_kj = finite(x[j] / l_diag[j])?;
            x[j] = 0.0;
            work += l_col[j].len() + 1;
            if work > WORK {
                return Err("sparse Cholesky work limit exceeded".into());
            }
            for &(r, l_rj) in &l_col[j] {
                x[r] -= l_rj * l_kj;
            }
            d -= l_kj * l_kj;
            if l_kj != 0.0 {
                l_col[j].push((k, l_kj));
                l_cols.push(j);
                l_vals.push(l_kj);
            }
        }
        if !d.is_finite() || d <= 0.0 {
            return Err("matrix is not positive definite".into());
        }
        let dk = finite(d.sqrt())?;
        l_diag[k] = dk;
        l_cols.push(k);
        l_vals.push(dk);
        if l_vals.len() > NNZ {
            return Err("sparse Cholesky fill-in limit exceeded".into());
        }
        l_offsets.push(l_vals.len());
    }

    Ok(CholeskyFactor {
        l: Matrix {
            cols: n,
            offsets: l_offsets,
            columns: l_cols,
            values: l_vals,
        },
        perm,
    })
}

pub(super) fn sparse_cholesky_solve(l: &Matrix, perm: &[usize], b: &[f64]) -> Data<Vec<f64>> {
    if l.rows() != l.cols {
        return Err("sparse Cholesky factor must be square".into());
    }
    let n = l.cols;
    check_permutation(perm, n)?;
    if b.len() != n {
        return Err("right-hand side size mismatch".into());
    }
    let mut y = vec![0.0_f64; n];
    for i in 0..n {
        y[i] = finite(b[perm[i]])?;
    }
    // Forward solve L * y = P * b.
    for i in 0..n {
        let range = l.row(i);
        if range.is_empty() || l.columns[range.end - 1] != i {
            return Err("expected lower triangular sparse Cholesky factor with diagonal".into());
        }
        let mut sum = y[i];
        for k in range.start..range.end - 1 {
            sum -= l.values[k] * y[l.columns[k]];
        }
        let diag = l.values[range.end - 1];
        if diag == 0.0 || !diag.is_finite() {
            return Err("singular sparse Cholesky factor".into());
        }
        y[i] = finite(sum / diag)?;
    }
    // Back solve L^T * z = y.
    for i in (0..n).rev() {
        let range = l.row(i);
        let diag = l.values[range.end - 1];
        let zi = finite(y[i] / diag)?;
        y[i] = zi;
        for k in range.start..range.end - 1 {
            y[l.columns[k]] -= l.values[k] * zi;
        }
    }
    let mut x = vec![0.0_f64; n];
    for i in 0..n {
        x[perm[i]] = finite(y[i])?;
    }
    Ok(x)
}

pub(super) struct LuFactor {
    pub(super) l: Matrix,
    pub(super) u: Matrix,
    pub(super) row_perm: Vec<usize>,
    pub(super) col_perm: Vec<usize>,
}

fn csc_to_csr(n: usize, cols: &[Vec<(usize, f64)>]) -> Data<Matrix> {
    let mut row_counts = vec![0usize; n];
    let mut total = 0usize;
    for col in cols {
        for &(r, _) in col {
            row_counts[r] += 1;
            total += 1;
        }
    }
    if total > NNZ {
        return Err("sparse LU fill-in limit exceeded".into());
    }
    let mut offsets = Vec::with_capacity(n + 1);
    let mut acc = 0usize;
    for &c in &row_counts {
        offsets.push(acc);
        acc += c;
    }
    offsets.push(acc);
    let mut pos = offsets[..n].to_vec();
    let mut csr_cols = vec![0usize; total];
    let mut csr_vals = vec![0.0_f64; total];
    for (j, col) in cols.iter().enumerate() {
        for &(r, v) in col {
            let idx = pos[r];
            csr_cols[idx] = j;
            csr_vals[idx] = v;
            pos[r] += 1;
        }
    }
    Ok(Matrix {
        cols: n,
        offsets,
        columns: csr_cols,
        values: csr_vals,
    })
}

// Gilbert-Peierls left-looking sparse LU factorization with partial pivoting:
// P_r * A * P_c = L * U, where P_c is a fill-reducing ordering.
pub(super) fn sparse_lu(a: &Matrix, ordering: i64) -> Data<LuFactor> {
    if a.rows() != a.cols {
        return Err("sparse LU requires a square matrix".into());
    }
    let n = a.cols;
    let max_a = a.values.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
    if max_a == 0.0 || !max_a.is_finite() {
        return Err("sparse matrix is singular".into());
    }
    // As the dense LU of std.linalg: judge a pivot against its row and column.
    let mut row_scale = vec![0.0_f64; n];
    for (i, scale) in row_scale.iter_mut().enumerate() {
        *scale = a.row(i).fold(0.0, |m, k| m.max(a.values[k].abs()));
    }
    let mut col_scale = vec![0.0_f64; n];
    for (i, &scale) in row_scale.iter().enumerate() {
        for k in a.row(i) {
            let c = &mut col_scale[a.columns[k]];
            *c = c.max(a.values[k].abs() / scale);
        }
    }
    let perm = compute_ordering(a, ordering)?;
    let mut inv_perm = vec![0usize; n];
    for (new_i, &old_i) in perm.iter().enumerate() {
        inv_perm[old_i] = new_i;
    }

    // Build CSC of B = P A P^T (symmetric pre-ordering keeps diagonal dominance intact).
    let mut b_col = vec![Vec::<(usize, f64)>::new(); n];
    for old_i in 0..n {
        let ni = inv_perm[old_i];
        for k in a.row(old_i) {
            let nj = inv_perm[a.columns[k]];
            b_col[nj].push((ni, finite(a.values[k])?));
        }
    }

    let mut l_col = vec![Vec::<(usize, f64)>::new(); n];
    let mut u_col = vec![Vec::<(usize, f64)>::new(); n];
    let mut pinv = vec![usize::MAX; n];
    let mut col_to_row = vec![0usize; n];

    let mut x = vec![0.0_f64; n];
    let mut in_x = vec![usize::MAX; n];
    let mut touched = Vec::new();
    let mut dfs_mark = vec![usize::MAX; n];
    let mut dfs_iter = vec![0usize; n];
    let mut dfs_stack = Vec::new();
    let mut xi = Vec::new();
    let mut work = 0usize;
    let mut nnz_l = n; // include unit diagonals
    let mut nnz_u = 0usize;

    for k in 0..n {
        xi.clear();
        touched.clear();

        // Scatter column k of B and run iterative DFS reach over already-factored L[:, 0..k].
        for &(r, v) in &b_col[k] {
            if in_x[r] != k {
                in_x[r] = k;
                touched.push(r);
            }
            x[r] += v;
            let p = pinv[r];
            if p != usize::MAX && dfs_mark[p] != k {
                dfs_mark[p] = k;
                dfs_iter[p] = 0;
                dfs_stack.push(p);
                while let Some(&cur) = dfs_stack.last() {
                    let mut pushed = false;
                    let col_l = &l_col[cur];
                    while dfs_iter[cur] < col_l.len() {
                        let next_r = col_l[dfs_iter[cur]].0;
                        dfs_iter[cur] += 1;
                        let next_p = pinv[next_r];
                        if next_p != usize::MAX && dfs_mark[next_p] != k {
                            dfs_mark[next_p] = k;
                            dfs_iter[next_p] = 0;
                            dfs_stack.push(next_p);
                            pushed = true;
                            break;
                        }
                    }
                    if !pushed {
                        dfs_stack.pop();
                        xi.push(cur);
                    }
                }
            }
        }

        // Sparse forward substitution in topological order (reverse of DFS postorder).
        for &j in xi.iter().rev() {
            let p_row = col_to_row[j];
            let xj = x[p_row];
            if xj == 0.0 {
                continue;
            }
            work += l_col[j].len() + 1;
            if work > WORK {
                return Err("sparse LU work limit exceeded".into());
            }
            for &(r, l_rj) in &l_col[j] {
                if in_x[r] != k {
                    in_x[r] = k;
                    touched.push(r);
                }
                x[r] -= l_rj * xj;
            }
        }

        // Partial pivoting over unpivoted nonzero entries.
        let mut piv_row = usize::MAX;
        let mut piv_abs = 0.0_f64;
        for &r in &touched {
            if pinv[r] == usize::MAX {
                let mag = x[r].abs();
                if mag > piv_abs || (mag == piv_abs && r == k) {
                    piv_abs = mag;
                    piv_row = r;
                }
            }
        }
        if piv_row == usize::MAX || !piv_abs.is_finite() {
            return Err("sparse matrix is singular".into());
        }
        let scale = row_scale[perm[piv_row]] * col_scale[perm[k]];
        if piv_abs <= scale * (n as f64) * 1e-15 {
            return Err("sparse matrix is singular".into());
        }

        let u_kk = finite(x[piv_row])?;
        pinv[piv_row] = k;
        col_to_row[k] = piv_row;

        let mut u_entries = Vec::new();
        let mut l_entries = Vec::new();
        for &r in &touched {
            let val = x[r];
            x[r] = 0.0;
            if r == piv_row {
                u_entries.push((k, u_kk));
            } else if pinv[r] != usize::MAX {
                if val != 0.0 {
                    u_entries.push((pinv[r], finite(val)?));
                }
            } else if val != 0.0 {
                l_entries.push((r, finite(val / u_kk)?));
            }
        }
        u_entries.sort_unstable_by_key(|&(row, _)| row);
        nnz_u += u_entries.len();
        nnz_l += l_entries.len();
        if nnz_u > NNZ || nnz_l > NNZ {
            return Err("sparse LU fill-in limit exceeded".into());
        }
        u_col[k] = u_entries;
        l_col[k] = l_entries;
    }

    // Re-index L rows by pinv and insert explicit unit diagonals.
    let mut l_final = Vec::with_capacity(n);
    for (k, col) in l_col.into_iter().enumerate() {
        let mut mapped = Vec::with_capacity(col.len() + 1);
        mapped.push((k, 1.0));
        for (old_r, v) in col {
            mapped.push((pinv[old_r], v));
        }
        mapped.sort_unstable_by_key(|&(row, _)| row);
        l_final.push(mapped);
    }
    let l = csc_to_csr(n, &l_final)?;
    let u = csc_to_csr(n, &u_col)?;

    let mut row_perm = Vec::with_capacity(n);
    for &b_row in &col_to_row {
        row_perm.push(perm[b_row]);
    }
    Ok(LuFactor {
        l,
        u,
        row_perm,
        col_perm: perm,
    })
}

pub(super) fn sparse_lu_solve(
    l: &Matrix,
    u: &Matrix,
    row_perm: &[usize],
    col_perm: &[usize],
    b: &[f64],
) -> Data<Vec<f64>> {
    if l.rows() != l.cols || u.rows() != u.cols || l.cols != u.cols {
        return Err("sparse LU factors must be square and matching size".into());
    }
    let n = l.cols;
    check_permutation(row_perm, n)?;
    check_permutation(col_perm, n)?;
    if b.len() != n {
        return Err("right-hand side size mismatch".into());
    }
    let mut y = vec![0.0_f64; n];
    for i in 0..n {
        y[i] = finite(b[row_perm[i]])?;
    }
    // Forward substitution L * y = P_r * b.
    for i in 0..n {
        let range = l.row(i);
        if range.is_empty() || l.columns[range.end - 1] != i {
            return Err("expected lower triangular sparse L factor".into());
        }
        let mut sum = y[i];
        for k in range.start..range.end - 1 {
            sum -= l.values[k] * y[l.columns[k]];
        }
        let diag = l.values[range.end - 1];
        if diag == 0.0 || !diag.is_finite() {
            return Err("singular sparse L factor".into());
        }
        y[i] = finite(sum / diag)?;
    }
    // Back substitution U * z = y.
    for i in (0..n).rev() {
        let range = u.row(i);
        if range.is_empty() || u.columns[range.start] != i {
            return Err("expected upper triangular sparse U factor".into());
        }
        let mut sum = y[i];
        for k in range.start + 1..range.end {
            sum -= u.values[k] * y[u.columns[k]];
        }
        let diag = u.values[range.start];
        if diag == 0.0 || !diag.is_finite() {
            return Err("singular sparse U factor".into());
        }
        y[i] = finite(sum / diag)?;
    }
    let mut x = vec![0.0_f64; n];
    for i in 0..n {
        x[col_perm[i]] = finite(y[i])?;
    }
    Ok(x)
}

// Direct sparse Cholesky solve for mean-zero singular symmetric PSD operators
// (pure Neumann/Periodic PDE Laplacians). Pins cell 0 to zero, solves the
// (n - 1) x (n - 1) SPD principal submatrix, and projects out the mean.
pub(super) fn sparse_mean_zero_direct(a: &Matrix, b: &[f64], ordering: i64) -> Data<Vec<f64>> {
    if a.rows() != a.cols {
        return Err("expected square sparse matrix".into());
    }
    let n = a.cols;
    if b.len() != n {
        return Err("right-hand side size mismatch".into());
    }
    a.symmetric()?;
    if !(0..=2).contains(&ordering) {
        return Err("unknown sparse ordering".into());
    }
    let length = norm(b)?;
    if length == 0.0 {
        return Ok(vec![0.0; n]);
    }
    if mean(b)?.abs() * (n as f64).sqrt() > 1e-12 * length {
        return Err("Poisson source plus boundary load must have zero mean".into());
    }
    if n == 1 {
        return Ok(vec![0.0]);
    }
    // Build (n - 1) x (n - 1) principal submatrix dropping row 0 and col 0.
    let m = n - 1;
    let mut sub = Matrix::new(m);
    let mut row_buf = Vec::new();
    for i in 1..n {
        row_buf.clear();
        for k in a.row(i) {
            let j = a.columns[k];
            if j > 0 {
                row_buf.push((j - 1, a.values[k]));
            }
        }
        sub.push(&mut row_buf)?;
    }
    let factor = sparse_cholesky(&sub, ordering)?;
    let u_sub = sparse_cholesky_solve(&factor.l, &factor.perm, &b[1..])?;
    let mut u = Vec::with_capacity(n);
    u.push(0.0);
    u.extend(u_sub);
    project(&mut u)?;
    Ok(u)
}
