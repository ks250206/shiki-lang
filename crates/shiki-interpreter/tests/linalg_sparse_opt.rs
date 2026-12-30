//! Comprehensive verification for ADR 0097 / Issue #162:
//! - General (non-symmetric) eigenvalue problem (`std.linalg.eig`, `eigvals`)
//! - SVD-based matrix analysis (`std.linalg.svd`, `pinv`, `rank`, `cond` + `SvdTolerance`)
//! - Sparse direct solvers with fill-reducing ordering (`std.sparse.cholesky`, `lu`, `solve`,
//!   `solve_spd`, `Ordering`) and direct PDE Poisson solves (`std.pde.poisson_direct`)
//! - Bound-constrained L-BFGS-B and Augmented Lagrangian constrained optimization
//!   (`std.optimize.lbfgsb`, `minimize_constrained` with autodiff & explicit gradients)
//! - Bounded `std.numeric.curve_fit_bounded` and `CurveFit` uncertainty/correlation helpers.

use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn run(src: &str) -> String {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut output = vec![];
    check(&program).unwrap().run(&mut output).unwrap();
    String::from_utf8(output).unwrap()
}

fn verify(src: &str) {
    assert_eq!(run(src), "");
}

#[test]
fn general_nonsymmetric_eig_and_eigvals_cover_real_complex_defective_and_8x8() {
    verify(
        r#"
import std.linalg as la

fn check_residuals(a: la.Matrix, e: la.ComplexEigen, tol: F64) {
  let n = a.row_count()
  assert e.len() == n
  assert e.vectors.len() == n
  let ad = a.to_flat()
  for k in 0..<n {
    let lam = e.values[k]
    let v = e.vectors[k]
    assert v.len() == n
    // Verify unit 2-norm.
    let mut norm2 = 0.0
    for r in 0..<n {
      let vr = v[r].real()
      let vi = v[r].imag()
      norm2 += vr * vr + vi * vi
    }
    assert (norm2.sqrt() - 1.0).abs() < 1e-11
    // Verify ||A v - lambda v||_2 <= tol * (1 + ||A||_F).
    let mut res2 = 0.0
    for i in 0..<n {
      let mut av = Complex(0.0, 0.0)
      for j in 0..<n {
        av = av + Complex(ad[i * n + j], 0.0) * v[j]
      }
      let diff = av - lam * v[i]
      let dr = diff.real()
      let di = diff.imag()
      res2 += dr * dr + di * di
    }
    let scale = 1.0 + a.frobenius_norm()
    assert res2.sqrt() <= tol * scale
  }
}

fn approx_c(a: Complex[F64], b: Complex[F64], tol: F64) -> Bool {
  (a - b).abs() <= tol
}

fn main() -> Result[Unit, String] {
  // 1x1 matrix.
  let m1 = la.from_rows([[7.5]])?
  let e1 = la.eig(m1)?
  assert approx_c(e1.values[0], Complex(7.5, 0.0), 1e-14)
  assert approx_c(e1.vectors[0][0], Complex(1.0, 0.0), 1e-14)
  assert la.eigvals(m1)? == e1.values

  // Zero matrix (4x4).
  let z4 = la.zeros(4, 4)?
  let ez = la.eig(z4)?
  for k in 0..<4 { assert approx_c(ez.values[k], Complex(0.0, 0.0), 1e-15) }
  check_residuals(z4, ez, 1e-14)

  // 2x2 real distinct non-symmetric: eigenvalues 5 and 2.
  let m2r = la.from_rows([[4.0, 1.0], [2.0, 3.0]])?
  let e2r = la.eig(m2r)?
  assert approx_c(e2r.values[0], Complex(5.0, 0.0), 1e-13)
  assert approx_c(e2r.values[1], Complex(2.0, 0.0), 1e-13)
  check_residuals(m2r, e2r, 1e-13)

  // 2x2 complex conjugate pair: eigenvalues 1 + 2i and 1 - 2i.
  let m2c = la.from_rows([[1.0, -2.0], [2.0, 1.0]])?
  let e2c = la.eig(m2c)?
  assert approx_c(e2c.values[0], Complex(1.0, 2.0), 1e-13)
  assert approx_c(e2c.values[1], Complex(1.0, -2.0), 1e-13)
  // Conjugate eigenvectors: v_1 == conj(v_0).
  for r in 0..<2 {
    assert approx_c(e2c.vectors[1][r], e2c.vectors[0][r].conj(), 1e-13)
  }
  check_residuals(m2c, e2c, 1e-13)

  // 2x2 defective Jordan block [[2, 1], [0, 2]]: repeated eigenvalue 2.
  let j2 = la.from_rows([[2.0, 1.0], [0.0, 2.0]])?
  let ej2 = la.eig(j2)?
  assert approx_c(ej2.values[0], Complex(2.0, 0.0), 1e-13)
  assert approx_c(ej2.values[1], Complex(2.0, 0.0), 1e-13)
  check_residuals(j2, ej2, 1e-12)

  // 3x3 cyclic permutation (all zero diagonals, tests exceptional Francis shifts).
  let cyc = la.from_rows([[0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]])?
  let ecyc = la.eig(cyc)?
  let s3 = 3.0.sqrt() / 2.0
  assert approx_c(ecyc.values[0], Complex(1.0, 0.0), 1e-12)
  assert approx_c(ecyc.values[1], Complex(-0.5, s3), 1e-12)
  assert approx_c(ecyc.values[2], Complex(-0.5, -s3), 1e-12)
  check_residuals(cyc, ecyc, 1e-12)

  // 4x4 companion matrix of (x - 3)(x + 2)(x^2 - 2x + 5) = x^4 - 3x^3 + x^2 + 7x - 30.
  // Exact roots: 3, 1 + 2i, 1 - 2i, -2.
  let comp4 = la.from_rows([
    [0.0, 0.0, 0.0, 30.0],
    [1.0, 0.0, 0.0, -7.0],
    [0.0, 1.0, 0.0, -1.0],
    [0.0, 0.0, 1.0,  3.0],
  ])?
  let ec4 = la.eig(comp4)?
  assert approx_c(ec4.values[0], Complex(3.0, 0.0), 1e-12)
  assert approx_c(ec4.values[1], Complex(1.0, 2.0), 1e-12)
  assert approx_c(ec4.values[2], Complex(1.0, -2.0), 1e-12)
  assert approx_c(ec4.values[3], Complex(-2.0, 0.0), 1e-12)
  check_residuals(comp4, ec4, 1e-12)
  assert la.eigvals(comp4)? == ec4.values

  // Badly scaled 2x2 matrix (verifies power-of-2 balancing): eigenvalues 2 and 0.
  let bal_m = la.from_rows([[1.0, 1.0e8], [1.0e-8, 1.0]])?
  let ebal = la.eig(bal_m)?
  assert approx_c(ebal.values[0], Complex(2.0, 0.0), 1e-12)
  assert approx_c(ebal.values[1], Complex(0.0, 0.0), 1e-12)
  check_residuals(bal_m, ebal, 1e-12)

  // 8x8 non-symmetric matrix constructed via similarity transform S * B * S^-1
  // with exact eigenvalues: -6, -3 +/- 4i (|.|=5), 4, 1 +/- 2i (|.|=sqrt(5)), -2, 0.5.
  let b8 = la.from_rows([
    [-6.0,  0.5,  0.0,  0.0,  0.0,  0.0,  0.0,  0.0],
    [ 0.0, -3.0, -4.0,  0.2,  0.0,  0.0,  0.0,  0.0],
    [ 0.0,  4.0, -3.0,  0.0,  0.3,  0.0,  0.0,  0.0],
    [ 0.0,  0.0,  0.0,  4.0,  0.0,  0.1,  0.0,  0.0],
    [ 0.0,  0.0,  0.0,  0.0,  1.0, -2.0,  0.4,  0.0],
    [ 0.0,  0.0,  0.0,  0.0,  2.0,  1.0,  0.0,  0.2],
    [ 0.0,  0.0,  0.0,  0.0,  0.0,  0.0, -2.0,  0.5],
    [ 0.0,  0.0,  0.0,  0.0,  0.0,  0.0,  0.0,  0.5],
  ])?
  // Invertible non-orthogonal shear/mixing matrix S.
  let mut s_rows: Array[Array[F64]] = []
  for i in 0..<8 {
    let mut row: Array[F64] = []
    for j in 0..<8 {
      let val = if i == j { 1.0 } else if j == i + 1 { 0.4 } else if i == j + 1 { -0.25 } else if (i + j) % 3 == 0 { 0.1 } else { 0.0 }
      row = row.push(val)
    }
    s_rows = s_rows.push(row)
  }
  let s8 = la.from_rows(s_rows)?
  let s8_inv = la.inv(s8)?
  let a8 = s8.matmul(b8)?.matmul(s8_inv)?
  let e8 = la.eig(a8)?
  let expected8 = [
    Complex(-6.0, 0.0),
    Complex(-3.0, 4.0),
    Complex(-3.0, -4.0),
    Complex(4.0, 0.0),
    Complex(1.0, 2.0),
    Complex(1.0, -2.0),
    Complex(-2.0, 0.0),
    Complex(0.5, 0.0),
  ]
  for k in 0..<8 {
    assert approx_c(e8.values[k], expected8[k], 1e-10)
  }
  // Trace equals sum of eigenvalues.
  let mut tr_sum = Complex(0.0, 0.0)
  for lam in e8.values { tr_sum = tr_sum + lam }
  assert (tr_sum.real() - a8.trace()?).abs() < 1e-10
  assert tr_sum.imag().abs() < 1e-10
  check_residuals(a8, e8, 1e-11)

  // Non-square matrix rejected.
  let rect = la.from_rows([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]])?
  assert la.eig(rect).is_err()
  assert la.eigvals(rect).is_err()
  Ok(())
}
"#,
    );
}

#[test]
fn svd_pinv_rank_and_cond_match_numpy_across_matrix_regimes() {
    verify(
        r#"
import std.linalg as la

fn mat_close(a: la.Matrix, b: la.Matrix, tol: F64) -> Bool {
  if a.row_count() != b.row_count() || a.col_count() != b.col_count() { return false }
  let ad = a.to_flat()
  let bd = b.to_flat()
  for i in 0..<ad.len() {
    if (ad[i] - bd[i]).abs() > tol { return false }
  }
  true
}

fn check_moore_penrose(a: la.Matrix, ap: la.Matrix, tol: F64) -> Result[Unit, String] {
  // 1. A * A+ * A == A
  let p1 = a.matmul(ap)?.matmul(a)?
  assert mat_close(p1, a, tol)
  // 2. A+ * A * A+ == A+
  let p2 = ap.matmul(a)?.matmul(ap)?
  assert mat_close(p2, ap, tol)
  // 3. (A * A+)^T == A * A+
  let aap = a.matmul(ap)?
  assert mat_close(aap, aap.transpose()?, tol)
  // 4. (A+ * A)^T == A+ * A
  let apa = ap.matmul(a)?
  assert mat_close(apa, apa.transpose()?, tol)
  Ok(())
}

fn main() -> Result[Unit, String] {
  // Full-rank symmetric 2x2: eigenvalues (7 +/- sqrt(17)) / 2.
  let m = la.from_rows([[4.0, 2.0], [2.0, 3.0]])?
  let s_hi = (7.0 + 17.0.sqrt()) / 2.0
  let s_lo = (7.0 - 17.0.sqrt()) / 2.0
  let f = la.svd(m)?
  assert (f.s[0] - s_hi).abs() < 1e-12
  assert (f.s[1] - s_lo).abs() < 1e-12
  assert mat_close(f.u.matmul(la.diagonal(f.s)?)?.matmul(f.vt)?, m, 1e-12)
  assert la.rank(m)? == 2
  assert (la.cond(m)? - s_hi / s_lo).abs() < 1e-12
  let mp = la.pinv(m)?
  assert mat_close(mp, la.inv(m)?, 1e-12)
  check_moore_penrose(m, mp, 1e-12)?

  // Rectangular tall (4x2, full column rank).
  let tall = la.from_rows([
    [1.0, 0.0],
    [1.0, 1.0],
    [1.0, 2.0],
    [1.0, 3.0],
  ])?
  let tall_p = la.pinv(tall)?
  assert tall_p.row_count() == 2 && tall_p.col_count() == 4
  assert la.rank(tall)? == 2
  check_moore_penrose(tall, tall_p, 1e-12)?
  // Compare with normal-equations solution A+ b == least_squares(A, b).
  let rhs = [0.0, 1.0, 3.0, 4.0]
  let x_pinv = tall_p.mul_vec(rhs)?
  let x_ls = la.least_squares(tall, rhs)?
  for i in 0..<2 { assert (x_pinv[i] - x_ls[i]).abs() < 1e-12 }

  // Rectangular wide (2x4, full row rank).
  let wide = tall.transpose()?
  let wide_p = la.pinv(wide)?
  assert wide_p.row_count() == 4 && wide_p.col_count() == 2
  assert la.rank(wide)? == 2
  assert (la.cond(wide)? - la.cond(tall)?).abs() < 1e-12
  check_moore_penrose(wide, wide_p, 1e-12)?

  // Rank-deficient 3x3 matrix (rank 2): [[1,2,3],[4,5,6],[7,8,9]].
  let rd3 = la.from_rows([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0], [7.0, 8.0, 9.0]])?
  assert la.rank(rd3)? == 2
  let c_rd3 = la.cond(rd3)?
  assert !c_rd3.is_finite() && c_rd3 > 0.0
  let rd3_p = la.pinv(rd3)?
  check_moore_penrose(rd3, rd3_p, 1e-11)?

  // Rank-1 2x2 matrix [[1, 2], [2, 4]]: exact pinv = [[1/25, 2/25], [2/25, 4/25]].
  let r1 = la.from_rows([[1.0, 2.0], [2.0, 4.0]])?
  assert la.rank(r1)? == 1
  let r1_p = la.pinv(r1)?
  let r1_expected = la.from_rows([[0.04, 0.08], [0.08, 0.16]])?
  assert mat_close(r1_p, r1_expected, 1e-13)
  check_moore_penrose(r1, r1_p, 1e-13)?

  // Ill-conditioned 4x4 Hilbert matrix: NumPy cond(H_4) = 15513.738738929038.
  let mut h4_rows: Array[Array[F64]] = []
  for i in 0..<4 {
    let mut row: Array[F64] = []
    for j in 0..<4 { row = row.push(1.0 / (i + j + 1).to_f64()) }
    h4_rows = h4_rows.push(row)
  }
  let h4 = la.from_rows(h4_rows)?
  assert la.rank(h4)? == 4
  assert (la.cond(h4)? - 15513.738738929038).abs() < 1e-5

  // Explicit tolerance control via SvdTolerance (rcond & atol).
  let ill = la.diagonal([1.0, 1.0e-5, 1.0e-10])?
  assert la.rank(ill)? == 3
  assert (la.cond(ill)? - 1.0e10).abs() / 1.0e10 < 1e-11
  assert la.rank_with(ill, la.atol(1.0e-4)?)? == 1
  assert la.rank_with(ill, la.atol(1.0e-8)?)? == 2
  assert la.rank_with(ill, la.atol(1.0e-12)?)? == 3
  assert la.rank_with(ill, la.rcond(1.0e-6)?)? == 2
  let ill_p = la.pinv_with(ill, la.rcond(1.0e-6)?)?
  assert mat_close(ill_p, la.diagonal([1.0, 1.0e5, 0.0])?, 1e-7)
  let c_cut = la.cond_with(ill, la.rcond(1.0e-8)?)?
  assert !c_cut.is_finite() && c_cut > 0.0

  // Zero matrix (3x4): rank = 0, cond = +inf, pinv = zeros(4, 3).
  let z = la.zeros(3, 4)?
  assert la.rank(z)? == 0
  let cz = la.cond(z)?
  assert !cz.is_finite() && cz > 0.0
  assert mat_close(la.pinv(z)?, la.zeros(4, 3)?, 1e-15)

  // Invalid tolerances rejected.
  assert la.rcond(-1.0).is_err()
  assert la.atol(-0.1).is_err()
  assert la.rcond(1.0 / 0.0).is_err()
  assert la.atol((-1.0).sqrt()).is_err()
  Ok(())
}
"#,
    );
}

#[test]
fn sparse_direct_cholesky_lu_orderings_and_2d_pde_fill_reduction() {
    verify(
        r#"
import std.numpy as np
import std.sparse as sp
import std.pde as pde

fn same_vec(x: Array[F64], y: Array[F64], tol: F64) {
  assert x.len() == y.len()
  for i in 0..<x.len() {
    assert (x[i] - y[i]).abs() <= tol * (1.0 + y[i].abs())
  }
}

fn rel_residual(a: sp.CSR, x: Array[F64], b: Array[F64]) -> Result[F64, String] {
  let ax = sp.mul(a, x)?
  let mut r2 = 0.0
  let mut b2 = 0.0
  for i in 0..<b.len() {
    let d = ax[i] - b[i]
    r2 += d * d
    b2 += b[i] * b[i]
  }
  Ok(r2.sqrt() / b2.sqrt().max(1e-300))
}

fn main() -> Result[Unit, String] {
  // 1. Small SPD system compared against dense pivoted QR (np.solve).
  let b3 = [1.0, 2.0, -1.0]
  let a3_dense = np.array([4.0, -1.0, 0.0, -1.0, 5.0, 2.0, 0.0, 2.0, 3.0], [3, 3])?
  let x3_ref = np.values(np.solve(a3_dense, np.array(b3, [3])?)?)
  let a3_sp = sp.csr(3, 3, [0, 2, 5, 7], [0, 1, 0, 1, 2, 1, 2], [4.0, -1.0, -1.0, 5.0, 2.0, 2.0, 3.0])?

  for ord in [sp.Natural, sp.Rcm, sp.MinDegree] {
    let fc = sp.cholesky_with(a3_sp, ord)?
    same_vec(fc.solve(b3)?, x3_ref, 1e-12)
    let fl = sp.lu_with(a3_sp, ord)?
    same_vec(fl.solve(b3)?, x3_ref, 1e-12)
  }
  same_vec(sp.solve_spd(a3_sp, b3)?, x3_ref, 1e-12)
  same_vec(sp.solve(a3_sp, b3)?, x3_ref, 1e-12)

  // Reuse one factorization across multiple RHS.
  let b3_alt = [-3.0, 7.0, 4.0]
  let x3_alt = np.values(np.solve(a3_dense, np.array(b3_alt, [3])?)?)
  let chol3 = sp.cholesky(a3_sp)?
  same_vec(chol3.solve(b3)?, x3_ref, 1e-12)
  same_vec(chol3.solve(b3_alt)?, x3_alt, 1e-12)

  // 2. Non-symmetric system with zero diagonal entries (forces partial pivoting!).
  let ns_vals = [
    0.0,  2.0,  0.0,  1.0,
    3.0,  0.0, -1.0,  0.0,
    0.0,  1.0,  0.0, -2.0,
    1.0,  0.0,  4.0,  0.0,
  ]
  let ns_dense = np.array(ns_vals, [4, 4])?
  let b4 = [5.0, -2.0, 3.0, 7.0]
  let x4_ref = np.values(np.solve(ns_dense, np.array(b4, [4])?)?)
  let ns_sp = sp.coo(
    4, 4,
    [0, 0, 1, 1, 2, 2, 3, 3],
    [1, 3, 0, 2, 1, 3, 0, 2],
    [2.0, 1.0, 3.0, -1.0, 1.0, -2.0, 1.0, 4.0],
  )?
  // Non-symmetric matrix must be rejected by sparse Cholesky, solved accurately by sparse LU.
  assert sp.cholesky(ns_sp).is_err()
  for ord in [sp.Natural, sp.Rcm, sp.MinDegree] {
    let lu4 = sp.lu_with(ns_sp, ord)?
    same_vec(lu4.solve(b4)?, x4_ref, 1e-12)
    assert rel_residual(ns_sp, lu4.solve(b4)?, b4)? < 1e-13
  }

  // 3. 2D Dirichlet Laplacian grid (20x20 = 400 unknowns): verify fill-in reduction and accuracy.
  let n = 20
  let h = 1.0 / n.to_f64()
  let d = pde.Dirichlet(0.0)
  let grid = pde.grid2d(n, n, h, h)?
  let op = grid.laplacian([d, d, d, d])?
  let pi = 3.141592653589793
  let src = grid.sample(fn(x: F64, y: F64) { 2.0 * pi * pi * (pi * x).sin() * (pi * y).sin() })?

  let f_nat = sp.cholesky_with(op.matrix, sp.Natural)?
  let f_rcm = sp.cholesky_with(op.matrix, sp.Rcm)?
  let f_md = sp.cholesky_with(op.matrix, sp.MinDegree)?
  // Minimum-degree ordering dramatically reduces Cholesky fill-in vs Natural on 2D grids.
  assert f_md.nnz_l < f_nat.nnz_l
  assert f_rcm.fill_ratio() > 0.0 && f_md.fill_ratio() < f_nat.fill_ratio()

  let u_direct = op.solve_poisson_direct(src)?
  let u_rcm = pde.poisson_direct_with(op, src, sp.Rcm)?
  let u_cg = pde.poisson(op, src, 1e-12, n * n, sp.IC0)?
  same_vec(u_direct, u_cg.x, 1e-10)
  same_vec(u_rcm, u_cg.x, 1e-10)

  // Sparse LU also agrees on the 2D Laplacian.
  let lu_lap = sp.lu_with(op.matrix, sp.MinDegree)?
  let mut rhs_lap = src
  for i in 0..<rhs_lap.len() { rhs_lap[i] += op.load[i] }
  let u_lu = lu_lap.solve(rhs_lap)?
  same_vec(u_lu, u_direct, 1e-11)
  assert rel_residual(op.matrix, u_direct, rhs_lap)? < 1e-12

  // Factor reuse via Operator.factor_cholesky().
  let op_chol = op.factor_cholesky()?
  same_vec(op_chol.solve(rhs_lap)?, u_direct, 1e-12)

  // 4. Mean-zero pure Periodic/Neumann 2D Laplacian solved directly!
  let per_g = pde.grid2d(8, 8, 0.125, 0.125)?
  let per_op = per_g.laplacian([pde.Periodic, pde.Periodic, pde.Periodic, pde.Periodic])?
  assert per_op.factor_cholesky().is_err()
  let per_src = per_g.sample(fn(x: F64, y: F64) { (2.0 * pi * x).cos() + (2.0 * pi * y).cos() })?
  let per_dir = per_op.solve_poisson_direct(per_src)?
  let per_cg = pde.poisson(per_op, per_src, 1e-12, 200, sp.IC0)?
  same_vec(per_dir, per_cg.x, 1e-10)
  // Reject non-zero-mean source on pure periodic operator.
  let bad_src = (0..<64).map(fn(_i: Int) { 1.0 }).collect()
  assert per_op.solve_poisson_direct(bad_src).is_err()

  // 5. Singular sparse matrix rejected by sparse LU.
  let sing = sp.csr(2, 2, [0, 2, 4], [0, 1, 0, 1], [1.0, 2.0, 2.0, 4.0])?
  assert sp.lu(sing).is_err()
  // The units of the equations and unknowns do not make a matrix singular.
  let mixed = sp.csr(2, 2, [0, 1, 2], [0, 1], [1e-10, 1e10]).unwrap()
  let scaled = sp.csr(2, 2, [0, 2, 4], [0, 1, 0, 1], [1e10, 2e10, 2e-10, 4e-10]).unwrap()
  for order in [sp.Natural, sp.Rcm, sp.MinDegree] {
    assert sp.lu_with(mixed, order).unwrap().solve([1e-10, 1e10]).unwrap() == [1.0, 1.0]
    assert sp.lu_with(scaled, order).is_err()
  }
  assert sp.cholesky(sing).is_err()
  Ok(())
}
"#,
    );
}

#[test]
fn lbfgsb_constrained_opt_and_bounded_curve_fit_verify_kkt_and_uncertainties() {
    verify(
        r#"
import std.optimize as opt
import std.numeric as num

fn approx(a: F64, b: F64, tol: F64) -> Bool {
  (a - b).abs() <= tol
}

fn main() -> Result[Unit, String] {
  let inf = num.inf()
  let lopts = opt.default_lbfgsb_options()

  // 1. Box-constrained quadratic with active lower, active upper, interior, and fixed variables.
  let q_fn = fn(x: Array[F64]) -> F64 {
    let a = x[0] - 5.0
    let b = x[1] + 4.0
    let c = x[2] - 1.5
    let d = x[3] - 10.0
    a * a + 2.0 * b * b + 3.0 * c * c + d * d
  }
  let q_grad = fn(x: Array[F64]) -> Array[F64] {
    [2.0 * (x[0] - 5.0), 4.0 * (x[1] + 4.0), 6.0 * (x[2] - 1.5), 2.0 * (x[3] - 10.0)]
  }
  let lo = [0.0, -2.0, -5.0, 1.0]
  let hi = [3.0,  5.0,  5.0, 1.0]
  let r_ad = opt.lbfgsb(q_fn, [0.5, 0.5, -3.0, 1.0], lo, hi, lopts)?
  let r_gr = opt.lbfgsb_with_grad(q_fn, q_grad, [0.5, 0.5, -3.0, 1.0], lo, hi, lopts)?
  // Exact box optimum: (3.0, -2.0, 1.5, 1.0).
  assert approx(r_ad.x[0], 3.0, 1e-8) && approx(r_ad.x[1], -2.0, 1e-8)
  assert approx(r_ad.x[2], 1.5, 1e-8) && approx(r_ad.x[3], 1.0, 1e-12)
  for i in 0..<4 { assert approx(r_ad.x[i], r_gr.x[i], 1e-8) }

  // 2. Unbounded & box-constrained 2D Rosenbrock via L-BFGS-B + autodiff.
  let rosen = fn(x: Array[F64]) -> F64 {
    let a = 1.0 - x[0]
    let b = x[1] - x[0] * x[0]
    a * a + 100.0 * b * b
  }
  let r_unb = opt.lbfgsb(rosen, [-1.2, 1.0], [-inf, -inf], [inf, inf], opt.LbfgsbOptions.try_from(1e-8, 500, 10)?)?
  assert approx(r_unb.x[0], 1.0, 1e-6) && approx(r_unb.x[1], 1.0, 1e-6)
  assert r_unb.value < 1e-12

  // Box x0 in [1.5, 3.0], x1 in [-2.0, 3.0]: exact optimum is (1.5, 2.25) with f = 0.25.
  let r_box = opt.lbfgsb(rosen, [2.0, 0.0], [1.5, -2.0], [3.0, 3.0], opt.LbfgsbOptions.try_from(1e-8, 500, 10)?)?
  assert approx(r_box.x[0], 1.5, 1e-6) && approx(r_box.x[1], 2.25, 1e-6)
  assert approx(r_box.value, 0.25, 1e-10)

  // 3. Higher-dimensional (n = 20) box-constrained quadratic.
  let mut x20_0: Array[F64] = []
  let mut lo20: Array[F64] = []
  let mut hi20: Array[F64] = []
  for i in 0..<20 {
    x20_0 = x20_0.push(0.0)
    lo20 = lo20.push(-1.0)
    hi20 = hi20.push(1.0)
  }
  let q20 = fn(x: Array[F64]) -> F64 {
    let mut s = 0.0
    for i in 0..<20 {
      let target = (i - 10).to_f64() * 0.25
      let d = x[i] - target
      s += 0.5 * (i + 1).to_f64() * d * d
    }
    s
  }
  let r20 = opt.lbfgsb(q20, x20_0, lo20, hi20, lopts)?
  for i in 0..<20 {
    let expected = ((i - 10).to_f64() * 0.25).clamp(-1.0, 1.0)
    assert approx(r20.x[i], expected, 1e-7)
  }

  // 4. Equality-constrained NLP: min x^2 + y^2 s.t. x + y - 2 = 0 -> (1, 1), lam = -2.
  let copts = opt.default_constrained_options()
  let eq_res = opt.minimize_constrained(
    fn(x: Array[F64]) { x[0] * x[0] + x[1] * x[1] },
    [fn(x: Array[F64]) { x[0] + x[1] - 2.0 }],
    [],
    [0.0, 0.0],
    [-inf, -inf],
    [inf, inf],
    copts,
  )?
  assert approx(eq_res.x[0], 1.0, 1e-6) && approx(eq_res.x[1], 1.0, 1e-6)
  assert approx(eq_res.value, 2.0, 1e-6)
  assert approx(eq_res.eq_multipliers[0], -2.0, 1e-5)
  assert eq_res.max_violation < 1e-6

  // 5. Nonlinear equality: min x + y s.t. x^2 + y^2 - 1 = 0 -> (-1/sqrt(2), -1/sqrt(2)).
  let circ_res = opt.minimize_constrained(
    fn(x: Array[F64]) { x[0] + x[1] },
    [fn(x: Array[F64]) { x[0] * x[0] + x[1] * x[1] - 1.0 }],
    [],
    [0.5, -0.5],
    [-inf, -inf],
    [inf, inf],
    copts,
  )?
  let inv_s2 = 1.0 / 2.0.sqrt()
  assert approx(circ_res.x[0], -inv_s2, 1e-5) && approx(circ_res.x[1], -inv_s2, 1e-5)
  assert approx(circ_res.value, -2.0.sqrt(), 1e-5)
  assert circ_res.max_violation < 1e-6

  // 6. Active inequality constraint: min (x - 3)^2 + (y - 3)^2 s.t. x + y - 2 <= 0 -> (1, 1), mu = 4.
  let ineq_act = opt.minimize_constrained(
    fn(x: Array[F64]) { (x[0] - 3.0) * (x[0] - 3.0) + (x[1] - 3.0) * (x[1] - 3.0) },
    [],
    [fn(x: Array[F64]) { x[0] + x[1] - 2.0 }],
    [0.0, 0.0],
    [-inf, -inf],
    [inf, inf],
    copts,
  )?
  assert approx(ineq_act.x[0], 1.0, 1e-5) && approx(ineq_act.x[1], 1.0, 1e-5)
  assert approx(ineq_act.value, 8.0, 1e-5)
  assert approx(ineq_act.ineq_multipliers[0], 4.0, 1e-4)

  // 7. Inactive inequality constraint: min (x - 0.5)^2 + (y - 0.5)^2 s.t. x + y - 2 <= 0 -> (0.5, 0.5), mu = 0.
  let ineq_inact = opt.minimize_constrained(
    fn(x: Array[F64]) { (x[0] - 0.5) * (x[0] - 0.5) + (x[1] - 0.5) * (x[1] - 0.5) },
    [],
    [fn(x: Array[F64]) { x[0] + x[1] - 2.0 }],
    [0.0, 0.0],
    [-inf, -inf],
    [inf, inf],
    copts,
  )?
  assert approx(ineq_inact.x[0], 0.5, 1e-6) && approx(ineq_inact.x[1], 0.5, 1e-6)
  assert approx(ineq_inact.ineq_multipliers[0], 0.0, 1e-6)

  // 8. Combined equality + inequality + box bounds with explicit gradients AND autodiff:
  // min (x - 3)^2 + (y - 2)^2 + (z - 1)^2 s.t. x + y + z = 3, x <= 1.5, 0 <= x,y,z <= 10.
  // Exact KKT optimum: (1.5, 1.25, 0.25).
  let f3 = fn(x: Array[F64]) {
    (x[0] - 3.0) * (x[0] - 3.0) + (x[1] - 2.0) * (x[1] - 2.0) + (x[2] - 1.0) * (x[2] - 1.0)
  }
  let gf3 = fn(x: Array[F64]) {
    [2.0 * (x[0] - 3.0), 2.0 * (x[1] - 2.0), 2.0 * (x[2] - 1.0)]
  }
  let h3 = fn(x: Array[F64]) { x[0] + x[1] + x[2] - 3.0 }
  let gh3 = fn(_x: Array[F64]) { [1.0, 1.0, 1.0] }
  let g3 = fn(x: Array[F64]) { x[0] - 1.5 }
  let gg3 = fn(_x: Array[F64]) { [1.0, 0.0, 0.0] }

  let comb_ad = opt.minimize_constrained(f3, [h3], [g3], [0.5, 0.5, 0.5], [0.0, 0.0, 0.0], [10.0, 10.0, 10.0], copts)?
  let comb_gr = opt.minimize_constrained_with_grad(f3, gf3, [h3], [gh3], [g3], [gg3], [0.5, 0.5, 0.5], [0.0, 0.0, 0.0], [10.0, 10.0, 10.0], copts)?
  assert approx(comb_ad.x[0], 1.5, 1e-5) && approx(comb_ad.x[1], 1.25, 1e-5) && approx(comb_ad.x[2], 0.25, 1e-5)
  for i in 0..<3 { assert approx(comb_ad.x[i], comb_gr.x[i], 1e-5) }

  // 9. Bounded curve_fit_bounded + exact analytical OLS covariance & correlation check.
  // Data: x = [1, 2, 3, 4, 5], y = [2.1, 3.9, 6.2, 7.8, 10.1].
  // Exact OLS: slope = 1.99, intercept = 0.05, residuals = [0.06, -0.13, 0.18, -0.21, 0.10],
  // SSR = 0.1070, s^2 = 0.1070 / 3, (X^T X)^-1 = [[0.1, -0.3], [-0.3, 1.1]].
  let xs = [1.0, 2.0, 3.0, 4.0, 5.0]
  let ys = [2.1, 3.9, 6.2, 7.8, 10.1]
  let lin = fn(x: F64, p: Array[F64]) -> F64 { p[0] * x + p[1] }
  let fit = num.curve_fit_bounded(lin, xs, ys, [1.0, 0.0], [0.0, -5.0], [5.0, 5.0])?
  assert approx(fit.params[0], 1.99, 1e-5)
  assert approx(fit.params[1], 0.05, 1e-5)
  let s2 = 0.107 / 3.0
  assert approx(fit.covariance[0][0], 0.1 * s2, 1e-7)
  assert approx(fit.covariance[0][1], -0.3 * s2, 1e-7)
  assert approx(fit.covariance[1][0], -0.3 * s2, 1e-7)
  assert approx(fit.covariance[1][1], 1.1 * s2, 1e-7)
  let se = fit.standard_errors()
  assert approx(se[0], (0.1 * s2).sqrt(), 1e-7)
  assert approx(se[1], (1.1 * s2).sqrt(), 1e-7)
  let corr = fit.correlation()
  assert approx(corr[0][0], 1.0, 1e-14) && approx(corr[1][1], 1.0, 1e-14)
  assert approx(corr[0][1], -3.0 / 11.0.sqrt(), 1e-10)
  assert corr[0][1] == corr[1][0]

  // Active bound on curve_fit_bounded (slope capped at 1.5).
  let capped = num.curve_fit_bounded(lin, xs, ys, [1.0, 0.0], [0.0, -5.0], [1.5, 5.0])?
  assert approx(capped.params[0], 1.5, 1e-12)
  // Best intercept when slope = 1.5 is mean(y) - 1.5 * mean(x) = 6.02 - 4.5 = 1.52.
  assert approx(capped.params[1], 1.52, 1e-5)

  // Invalid bounds rejected.
  assert num.fit_options_bounded([], []).is_err()
  assert num.fit_options_bounded([2.0], [1.0]).is_err()
  assert num.fit_options_bounded([0.0], [1.0, 2.0]).is_err()
  assert opt.lbfgsb(q_fn, [0.0, 0.0, 0.0, 0.0], [2.0, 0.0, 0.0, 0.0], [1.0, 1.0, 1.0, 1.0], lopts).is_err()
  Ok(())
}
"#,
    );
}

#[test]
fn review_regressions_for_eig_lbfgsb_bounds_and_sparse_direct() {
    verify(
        r#"
import std.linalg as la
import std.optimize as opt
import std.numeric as num
import std.pde as pde
import std.sparse as sp

fn check_eig_residuals(a: la.Matrix, e: la.ComplexEigen, tol: F64) {
  let n = a.row_count()
  let ad = a.to_flat()
  let scale = 1.0 + a.frobenius_norm()
  for k in 0..<n {
    let lam = e.values[k]
    let v = e.vectors[k]
    let mut res2 = 0.0
    for i in 0..<n {
      let mut av = Complex(0.0, 0.0)
      for j in 0..<n {
        av = av + Complex(ad[i * n + j], 0.0) * v[j]
      }
      let diff = av - lam * v[i]
      res2 += diff.real() * diff.real() + diff.imag() * diff.imag()
    }
    assert res2.sqrt() <= tol * scale
  }
}

fn main() -> Result[Unit, String] {
  let inf = num.inf()

  // P1 #2: Lower-triangular defective block [2 0; -1 2] and rotated defective blocks
  // (hitting dlanv2 b1 == 0 && c1 < 0 and preserving Q H Q^T).
  for mat in [
    la.from_rows([[2.0, 0.0], [-1.0, 2.0]])?,
    la.from_rows([[2.5, -0.5], [0.5, 1.5]])?,
    la.from_rows([[1.5, -0.5], [0.5, 2.5]])?,
  ] {
    let e = la.eig(mat)?
    assert (e.values[0] - Complex(2.0, 0.0)).abs() < 1e-12
    assert (e.values[1] - Complex(2.0, 0.0)).abs() < 1e-12
    check_eig_residuals(mat, e, 1e-12)
  }

  // P2 #3: Balancing skips diagonal j == i and guards exponent overflow/underflow.
  let extreme = la.from_rows([[1.0, 1.0e150], [1.0e-150, 1.0]])?
  let e_ext = la.eig(extreme)?
  assert (e_ext.values[0] - Complex(2.0, 0.0)).abs() < 1e-12
  assert e_ext.values[1].abs() < 1e-12
  check_eig_residuals(extreme, e_ext, 1e-12)

  // P1 #1: minimize_constrained with a log objective that overshoots into x <= 0
  // (NaN / -inf) on alpha = 1.0 must backtrack/bisect cleanly instead of aborting.
  let copts = opt.default_constrained_options()
  let log_res = opt.minimize_constrained(
    fn(x: Array[F64]) { -(x[0].ln()) - (x[1].ln()) },
    [fn(x: Array[F64]) { x[0] + x[1] - 2.0 }],
    [],
    [0.2, 1.8],
    [-inf, -inf],
    [inf, inf],
    copts,
  )?
  assert (log_res.x[0] - 1.0).abs() < 1e-5
  assert (log_res.x[1] - 1.0).abs() < 1e-5
  assert log_res.max_violation < 1e-6

  // Also test lbfgsb directly with a domain-restricted log barrier that overshoots on alpha = 1.0.
  let log_lbfgs = opt.lbfgsb(
    fn(x: Array[F64]) { -(x[0].ln()) + 2.0 * x[0] },
    [5.0],
    [-inf],
    [inf],
    opt.default_lbfgsb_options(),
  )?
  assert (log_lbfgs.x[0] - 0.5).abs() < 1e-7

  // Non-finite at initial point must still be rejected.
  assert opt.lbfgsb(
    fn(x: Array[F64]) { x[0].ln() },
    [-1.0],
    [-inf],
    [inf],
    opt.default_lbfgsb_options(),
  ).is_err()

  // P2 #4: Reject degenerate (+inf, +inf) and (-inf, -inf) bounds in optimize & numeric.
  let f1 = fn(x: Array[F64]) { x[0] * x[0] }
  let lopts = opt.default_lbfgsb_options()
  assert opt.lbfgsb(f1, [0.0], [inf], [inf], lopts).is_err()
  assert opt.lbfgsb(f1, [0.0], [-inf], [-inf], lopts).is_err()
  assert opt.minimize_constrained(f1, [], [], [0.0], [inf], [inf], copts).is_err()
  assert opt.minimize_constrained(f1, [], [], [0.0], [-inf], [-inf], copts).is_err()
  assert num.fit_options_bounded([inf], [inf]).is_err()
  assert num.fit_options_bounded([-inf], [-inf]).is_err()
  assert num.curve_fit_bounded(fn(x: F64, p: Array[F64]) { p[0] * x }, [1.0, 2.0, 3.0], [2.0, 4.0, 6.0], [1.0], [inf], [inf]).is_err()
  assert num.curve_fit_bounded(fn(x: F64, p: Array[F64]) { p[0] * x }, [1.0, 2.0, 3.0], [2.0, 4.0, 6.0], [1.0], [-inf], [-inf]).is_err()
  // Unbounded (-inf, +inf) stays accepted.
  assert num.fit_options_bounded([-inf], [inf]).is_ok()

  // P2 #5: Tight tolerance (tol = 1e-14 < 1e-12) near a lower bound must not stall
  // prematurely because Bertsekas active-set margin shrinks with min(1e-12*(1+|x|), pg).
  let near_bound = opt.lbfgsb(
    fn(x: Array[F64]) { (x[0] - 5.0e-13) * (x[0] - 5.0e-13) },
    [2.0e-13],
    [0.0],
    [10.0],
    opt.LbfgsbOptions.try_from(1e-14, 200, 5)?,
  )?
  assert (near_bound.x[0] - 5.0e-13).abs() < 1e-13

  // P2 #6: sparse_mean_zero_direct validates ordering even when RHS is identically zero.
  let cycle = pde.laplacian1d(4, 1.0, [pde.Periodic, pde.Periodic])?
  assert Linear.mean_zero_direct(sp.parts(cycle.matrix), [0.0, 0.0, 0.0, 0.0], 99).is_err()
  assert Linear.mean_zero_direct(sp.parts(cycle.matrix), [0.0, 0.0, 0.0, 0.0], 2)? == [0.0, 0.0, 0.0, 0.0]
  Ok(())
}
"#,
    );
}
