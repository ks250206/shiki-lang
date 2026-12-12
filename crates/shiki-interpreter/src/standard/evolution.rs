//! Cell-centred differences. K and load satisfy -Δu = K u - load.
use super::{
    Data,
    sparse::{Matrix, Method, N, Solver, WORK, finite},
};

pub(super) fn laplacian(
    dims: &[usize],
    h: &[f64],
    modes: &[usize],
    g: &[f64],
) -> Data<(Matrix, Vec<f64>)> {
    let rank = dims.len();
    if !(1..=3).contains(&rank) || h.len() != rank || modes.len() != 2 * rank || g.len() != 2 * rank
    {
        return Err("expected two boundary faces per axis".into());
    }
    let mut cells = 1_usize;
    let mut weights = vec![];
    for (axis, &n) in dims.iter().enumerate() {
        cells = cells.saturating_mul(n);
        if n == 0 || cells > N {
            return Err("expected 1..65536 grid cells".into());
        }
        let (lo, hi) = (modes[2 * axis], modes[2 * axis + 1]);
        if lo > 2 || hi > 2 || (lo == 2) != (hi == 2) {
            return Err("periodic faces must come in pairs".into());
        }
        let w = finite(h[axis].recip().powi(2))?;
        if h[axis] <= 0. || w == 0. {
            return Err("invalid cell spacing".into());
        }
        weights.push(w);
    }
    let mut a = Matrix::new(cells);
    let mut load = vec![0.; cells];
    let mut row = Vec::with_capacity(2 * rank + 1);
    for (i, rhs) in load.iter_mut().enumerate() {
        row.clear();
        let mut stride = 1;
        let mut diagonal = 0.;
        for (axis, &n) in dims.iter().enumerate() {
            // A wrapped neighbour on a singleton axis is the cell itself.
            // Drop it before summation to avoid cancellation on anisotropic grids.
            if n == 1 && modes[2 * axis] == 2 {
                continue;
            }
            let k = (i / stride) % n;
            let w = weights[axis];
            for side in 0..=1 {
                let face = 2 * axis + side;
                if (side == 0 && k != 0) || (side == 1 && k + 1 < n) {
                    row.push((if side == 0 { i - stride } else { i + stride }, -w));
                    diagonal += w;
                } else {
                    match modes[face] {
                        // Mirror through a prescribed face value.
                        0 => {
                            diagonal += 2. * w;
                            *rhs = finite(*rhs + 2. * w * g[face])?;
                        }
                        // Difference to the ghost cell = h * outward derivative.
                        1 => *rhs = finite(*rhs + g[face] / h[axis])?,
                        _ => {
                            let shift = (n - 1) * stride;
                            row.push((if side == 0 { i + shift } else { i - shift }, -w));
                            diagonal += w;
                        }
                    }
                }
            }
            stride *= n;
        }
        row.push((i, diagonal));
        a.push(&mut row)?;
    }
    Ok((a, load))
}

pub(super) struct Stepper {
    pub(super) diffusivity: f64,
    pub(super) dt: f64,
    pub(super) steps: usize,
    pub(super) implicit: bool,
    pub(super) tolerance: f64,
    pub(super) iterations: usize,
    pub(super) preconditioner: i64,
}

impl Stepper {
    pub(super) fn evolve(&self, a: Matrix, load: &[f64], mut u: Vec<f64>) -> Data<Vec<f64>> {
        let n = u.len();
        if n != a.rows() || n != a.cols || load.len() != n {
            return Err("field size mismatch".into());
        }
        if self.diffusivity < 0.
            || self.dt <= 0.
            || self.steps > 1_000_000
            || self.steps.saturating_mul(n + a.values.len()) > WORK
        {
            return Err("invalid or excessive diffusion steps".into());
        }
        let scale = finite(self.diffusivity * self.dt)?;
        if self.steps == 0 || scale == 0. {
            return Ok(u);
        }
        let mut rhs = vec![0.; n];
        if !self.implicit {
            // A sufficient stability condition using an upper bound on λmax.
            for i in 0..n {
                let bound = a.row(i).map(|k| a.values[k].abs()).sum::<f64>();
                if scale * bound > 2. + 1e-14 {
                    return Err("explicit step exceeds stability bound".into());
                }
            }
            for _ in 0..self.steps {
                a.mul(&u, &mut rhs)?;
                for i in 0..n {
                    u[i] = finite(u[i] + scale * (load[i] - rhs[i]))?;
                }
            }
            return Ok(u);
        }
        // Reuse I + k dt K/2 and its preconditioner across the time loop.
        let mut left = Matrix::new(n);
        let mut row = vec![];
        for i in 0..n {
            row.clear();
            row.extend(a.row(i).map(|k| (a.columns[k], scale * 0.5 * a.values[k])));
            row.push((i, 1.));
            left.push(&mut row)?;
        }
        let mut solver = Solver::new(
            left,
            self.preconditioner,
            self.tolerance,
            self.iterations,
            Method::Cg,
        )?;
        for _ in 0..self.steps {
            a.mul(&u, &mut rhs)?;
            for i in 0..n {
                rhs[i] = finite(u[i] + scale * (load[i] - 0.5 * rhs[i]))?;
            }
            u = solver.solve(&rhs, u)?.x;
        }
        Ok(u)
    }
}
