//! std.linalg factor reuse and the pure-Shiki std.gp module (issue #134).
use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::{Fallible, load};
use std::io::ErrorKind;

fn run(source: &str) -> Fallible<String> {
    let source = source.to_owned();
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let program = load(&source, |_, _| Err(ErrorKind::NotFound.into()))?;
            let mut output = vec![];
            let policy: Policy = serde_json::from_value(json!({})).unwrap();
            check(&program)?.run_with(&mut output, &policy)?;
            Ok(String::from_utf8(output).unwrap())
        })
        .unwrap()
        .join()
        .unwrap()
}

fn verify(source: &str) {
    assert_eq!(run(source).unwrap(), "");
}

#[test]
fn std_gp_and_linalg_are_portable_without_runtime_features() {
    let program = load(
        r#"
import std.gp
import std.linalg

fn main() {
  let l = linalg.cholesky(linalg.from_rows([[4.0, 2.0], [2.0, 3.0]]).unwrap()).unwrap()
  assert linalg.cholesky_solve(l, [8.0, 7.0]).is_ok()
  let m = gp.fit([[0.0], [1.0]], [0.0, 1.0], gp.rbf(1.0, 1.0).unwrap(), 0.0).unwrap()
  assert gp.predict(m, [0.5]).is_ok()
}
"#,
        |_, _| Err(ErrorKind::NotFound.into()),
    )
    .unwrap();
    let checked = check(&program).unwrap();
    assert!(checked.runtime_features().is_empty());
}

#[test]
fn std_linalg_triangular_solves_reuse_factors() {
    verify(
        r#"
import std.linalg
import std.test

fn main() {
  let a = linalg.from_rows([[4.0, 2.0, 0.6], [2.0, 5.0, 1.0], [0.6, 1.0, 3.0]]).unwrap()
  let l = linalg.cholesky(a).unwrap()
  // One factorization, many right-hand sides.
  for b in [[1.0, 2.0, 3.0], [-4.0, 0.5, 7.25], [0.0, 0.0, 1.0]] {
    let x = linalg.cholesky_solve(l, b).unwrap()
    assert test.array_approx_eq(x, linalg.solve(a, b).unwrap(), 1e-12)
    assert test.array_approx_eq(a.mul_vec(x).unwrap(), b, 1e-12)
    // Forward then back substitution with the explicit transpose agrees.
    let y = linalg.solve_lower(l, b).unwrap()
    assert test.array_approx_eq(l.mul_vec(y).unwrap(), b, 1e-12)
    let x2 = linalg.solve_upper(l.transpose().unwrap(), y).unwrap()
    assert test.array_approx_eq(x2, x, 1e-12)
  }

  // LU factors are reusable too: P b, then L y = P b, then U x = y.
  let f = linalg.lu(a).unwrap()
  let b = [1.0, -2.0, 0.5]
  let mut pb: Array[F64] = []
  for i in 0..<3 { pb = pb.push(b[f.pivots[i]]) }
  let x = linalg.solve_upper(f.u, linalg.solve_lower(f.l, pb).unwrap()).unwrap()
  assert test.array_approx_eq(x, linalg.lu_solve(f, b).unwrap(), 1e-15)

  // Only the relevant triangle is read.
  let full = linalg.from_rows([[2.0, 99.0], [1.0, 4.0]]).unwrap()
  assert linalg.solve_lower(full, [2.0, 9.0]) == Ok([1.0, 2.0])
  let upper = linalg.from_rows([[2.0, 1.0], [99.0, 4.0]]).unwrap()
  assert linalg.solve_upper(upper, [4.0, 8.0]) == Ok([1.0, 2.0])

  // Errors: shape, length and zero pivots.
  let wide = linalg.from_rows([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]).unwrap()
  assert linalg.solve_lower(wide, [1.0, 1.0]) == Err("solve_lower requires a square matrix")
  assert linalg.solve_upper(wide, [1.0, 1.0]) == Err("solve_upper requires a square matrix")
  assert linalg.cholesky_solve(wide, [1.0, 1.0]) == Err("cholesky_solve requires a square factor")
  assert linalg.solve_lower(l, [1.0, 2.0]) == Err("RHS length mismatch")
  assert linalg.solve_upper(l, [1.0]) == Err("RHS length mismatch")
  assert linalg.cholesky_solve(l, [1.0, 2.0, 3.0, 4.0]) == Err("RHS length mismatch")
  let singular = linalg.from_rows([[1.0, 0.0], [3.0, 0.0]]).unwrap()
  assert linalg.solve_lower(singular, [1.0, 1.0]) == Err("matrix is singular")
  assert linalg.solve_upper(singular, [1.0, 1.0]) == Err("matrix is singular")
  assert linalg.cholesky_solve(singular, [1.0, 1.0]) == Err("matrix is singular")
}
"#,
    );
}

#[test]
fn std_linalg_matrix_accessors() {
    verify(
        r#"
import std.linalg

fn main() {
  let m = linalg.from_rows([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]).unwrap()
  assert !m.is_square()
  assert linalg.identity(2).unwrap().is_square()
  assert m.row(0) == Some([1.0, 2.0, 3.0])
  assert m.row(1) == Some([4.0, 5.0, 6.0])
  assert m.row(2) == None && m.row(-1) == None
  assert m.col(2) == Some([3.0, 6.0])
  assert m.col(3) == None && m.col(-1) == None
  assert m.to_flat() == [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]
  let back = linalg.from_flat(m.row_count(), m.col_count(), m.to_flat()).unwrap()
  assert back.to_rows() == m.to_rows()
}
"#,
    );
}

#[test]
fn std_gp_kernels_validate_and_evaluate() {
    verify(
        r#"
import std.gp
import std.test

fn main() {
  assert gp.rbf(0.0, 1.0).is_err()
  assert gp.rbf(1.0, 0.0).is_err()
  assert gp.matern32(-1.0, 1.0).is_err()
  assert gp.matern52(1.0, 0.0 / 0.0).is_err()
  let k = gp.rbf(2.0, 3.0).unwrap()
  assert k.kind == gp.Rbf && k.length_scale == 2.0 && k.variance == 3.0
  assert k.covariance([1.0, 2.0], [1.0, 2.0]) == Ok(3.0)
  assert test.approx_eq(gp.rbf(1.0, 1.0).unwrap().covariance([0.0], [1.0]).unwrap(), 0.6065306597126334, 1e-15)
  assert test.approx_eq(gp.matern32(1.0, 1.0).unwrap().covariance([0.0, 0.0], [0.6, 0.8]).unwrap(), 0.4833577245965077, 1e-15)
  assert test.approx_eq(gp.matern52(1.0, 2.0).unwrap().covariance([1.0], [2.0]).unwrap(), 2.0 * 0.5239941088318203, 1e-15)
  assert k.covariance([1.0], [1.0, 2.0]).is_err()
  assert k.covariance([], []).is_err()
  assert k.covariance([1.0 / 0.0], [1.0]).is_err()
}
"#,
    );
}

#[test]
fn std_gp_regression_interpolates_and_reports_uncertainty() {
    verify(
        r#"
import std.gp
import std.linalg
import std.test

fn main() {
  let mut xs: Array[Array[F64]] = []
  let mut ys: Array[F64] = []
  for i in 0..<9 {
    let t = i.to_f64() * 0.75
    xs = xs.push([t])
    ys = ys.push(t.sin() + 2.0)
  }
  for kern in [gp.rbf(1.0, 1.0).unwrap(), gp.matern52(1.5, 1.0).unwrap(), gp.matern32(2.0, 1.0).unwrap()] {
    let m = gp.fit(xs, ys, kern, 0.0).unwrap()
    assert m.len() == 9 && m.dim() == 1
    assert test.approx_eq(m.prior_mean(), m.train_y().iter().sum() / 9.0, 1e-12)
    // Noise-free fit: the posterior passes through the data and the
    // uncertainty collapses there.
    for i in 0..<9 {
      let (mean, variance) = gp.predict(m, xs[i]).unwrap()
      assert (mean - ys[i]).abs() < 1e-6
      assert variance >= 0.0 && variance < 1e-6
    }
    // Between samples the posterior tracks sin(t) and is uncertain.
    let (mid, mid_var) = gp.predict(m, [2.625]).unwrap()
    assert (mid - ((2.625).sin() + 2.0)).abs() < 2e-2
    assert mid_var > 1e-8
    // Far away the posterior reverts to the prior.
    let (far, far_var) = gp.predict(m, [100.0]).unwrap()
    assert test.approx_eq(far, m.prior_mean(), 1e-9)
    assert test.approx_eq(far_var, kern.variance, 1e-9)
    // predict_many is the batched predict.
    let batch = gp.predict_many(m, [[0.1], [2.2], [5.9]]).unwrap()
    assert batch.len() == 3 && batch[1] == gp.predict(m, [2.2]).unwrap()
    // The stored factor and weights solve (K + noise I) alpha = y - mean.
    let mut centered: Array[F64] = []
    for y in ys { centered = centered.push(y - m.prior_mean()) }
    assert test.array_approx_eq(linalg.cholesky_solve(m.cholesky_factor(), centered).unwrap(), m.alpha(), 1e-9)
    assert m.noise() > 0.0 && m.noise() < 1e-9
  }

  // Observation noise smooths instead of interpolating.
  let noisy = gp.fit(xs, ys, gp.rbf(1.0, 1.0).unwrap(), 0.1).unwrap()
  let (m0, v0) = gp.predict(noisy, xs[0]).unwrap()
  assert (m0 - ys[0]).abs() > 1e-4
  assert v0 > 1e-3 && v0 < 0.1

  // Two-dimensional inputs.
  let x2 = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0], [0.5, 0.5]]
  let y2 = [0.0, 1.0, 1.0, 2.0, 1.0]
  let m2 = gp.fit(x2, y2, gp.matern52(1.0, 1.0).unwrap(), 0.0).unwrap()
  assert m2.dim() == 2
  let (c, _) = gp.predict(m2, [1.0, 1.0]).unwrap()
  assert test.approx_eq(c, 2.0, 1e-6)

  // Validation.
  let k = gp.rbf(1.0, 1.0).unwrap()
  assert gp.fit([], [], k, 0.0).is_err()
  assert gp.fit([[0.0], [1.0]], [0.0], k, 0.0) == Err("x and y length mismatch")
  assert gp.fit([[0.0], [1.0, 2.0]], [0.0, 1.0], k, 0.0) == Err("training points must share one dimension")
  assert gp.fit([[]], [0.0], k, 0.0) == Err("training points must have nonzero dimension")
  assert gp.fit([[0.0 / 0.0]], [0.0], k, 0.0) == Err("inputs must be finite")
  assert gp.fit([[0.0]], [1.0 / 0.0], k, 0.0) == Err("targets must be finite")
  assert gp.fit([[0.0]], [1.0], k, -1.0) == Err("noise must be finite and >= 0")
  let m = gp.fit(xs, ys, k, 0.0).unwrap()
  assert gp.predict(m, [1.0, 2.0]) == Err("x_star dimension mismatch")
  assert gp.predict(m, [0.0 / 0.0]) == Err("inputs must be finite")
  assert gp.predict_many(m, [[1.0], []]).is_err()

  // Duplicate inputs stay factorizable thanks to the jitter.
  let dup = gp.fit([[1.0], [1.0], [2.0]], [0.5, 0.5, 1.0], k, 0.0).unwrap()
  let (dm, _) = gp.predict(dup, [1.0]).unwrap()
  assert (dm - 0.5).abs() < 1e-4
}
"#,
    );
}

#[test]
fn std_gp_marginal_likelihood_and_hyperparameter_tuning() {
    verify(
        r#"
import std.gp
import std.test

fn main() {
  // Closed form for two points: y = [1, -1] has mean 0, K = [[1.1, e^-1/2], [e^-1/2, 1.1]].
  let k = gp.rbf(1.0, 1.0).unwrap()
  let lml = gp.log_marginal_likelihood([[0.0], [1.0]], [1.0, -1.0], k, 0.1).unwrap()
  assert test.approx_eq(lml, -3.7784293700981557, 1e-8)
  assert gp.fit([[0.0], [1.0]], [1.0, -1.0], k, 0.1).unwrap().log_marginal_likelihood() == lml

  let mut xs: Array[Array[F64]] = []
  let mut ys: Array[F64] = []
  for i in 0..<12 {
    let t = i.to_f64() / 11.0
    xs = xs.push([t])
    ys = ys.push(3.0 * (6.0 * t).sin())
  }
  let start = gp.rbf(0.02, 0.1).unwrap()
  let before = gp.log_marginal_likelihood(xs, ys, start, 0.0).unwrap()
  let h = gp.optimize_hyperparameters(xs, ys, start, 0.0).unwrap()
  assert h.log_marginal_likelihood > before + 10.0
  assert h.noise == 0.0 && h.evaluations > 10
  assert h.kernel.kind == gp.Rbf
  assert h.kernel.length_scale > 0.05 && h.kernel.length_scale < 2.0
  assert test.approx_eq(gp.log_marginal_likelihood(xs, ys, h.kernel, h.noise).unwrap(), h.log_marginal_likelihood, 1e-9)
  let tuned = gp.fit_tuned(xs, ys, start, 0.0).unwrap()
  assert tuned.log_marginal_likelihood() == h.log_marginal_likelihood
  let (mid, _) = gp.predict(tuned, [0.5 / 11.0]).unwrap()
  assert (mid - 3.0 * (6.0 * 0.5 / 11.0).sin()).abs() < 0.05

  // A positive initial noise is tuned as well.
  let mut noisy: Array[F64] = []
  for i in 0..<12 { noisy = noisy.push(ys[i] + if i % 2 == 0 { 0.2 } else { -0.2 }) }
  let hn = gp.optimize_hyperparameters(xs, noisy, gp.matern52(0.3, 1.0).unwrap(), 1.0).unwrap()
  assert hn.noise > 0.0 && hn.noise < 1.0
  assert hn.log_marginal_likelihood >= gp.log_marginal_likelihood(xs, noisy, gp.matern52(0.3, 1.0).unwrap(), 1.0).unwrap()
  assert gp.optimize_hyperparameters(xs, ys, start, -1.0).is_err()
}
"#,
    );
}

#[test]
fn std_gp_acquisition_functions() {
    verify(
        r#"
import std.gp
import std.test

fn main() {
  // EI at z = 0 is s * phi(0); zero variance reduces to max(improvement, 0).
  assert test.approx_eq(gp.expected_improvement(0.0, 1.0, 0.0, 0.0).unwrap(), 0.3989422804014327, 1e-15)
  assert test.approx_eq(gp.expected_improvement(1.0, 4.0, 1.0, 0.0).unwrap(), 2.0 * 0.3989422804014327, 1e-15)
  assert gp.expected_improvement(1.0, 0.0, 3.0, 0.5) == Ok(1.5)
  assert gp.expected_improvement(4.0, 0.0, 3.0, 0.0) == Ok(0.0)
  // Accurate lower tail: s * (z Phi(z) + phi(z)) with z = -3, -7 and -10.
  let ei3 = gp.expected_improvement(3.0, 1.0, 0.0, 0.0).unwrap()
  assert (ei3 / 0.00038215431704772360 - 1.0).abs() < 1e-13
  let ei59 = gp.expected_improvement(5.9, 1.0, 0.0, 0.0).unwrap()
  assert (ei59 / 2.9246723239566936e-10 - 1.0).abs() < 1e-11
  let ei7 = gp.expected_improvement(14.0, 4.0, 0.0, 0.0).unwrap()
  assert (ei7 / (2.0 * 1.7603260116374831e-13) - 1.0).abs() < 1e-9
  let ei10 = gp.expected_improvement(10.0, 1.0, 0.0, 0.0).unwrap()
  assert ei10 > 0.0 && (ei10 / 7.474560254589328e-25 - 1.0).abs() < 1e-9
  assert gp.expected_improvement(1.0e6, 1.0, 0.0, 0.0) == Ok(0.0)
  // EI decreases with the mean and increases with the variance; xi lowers it.
  let base = gp.expected_improvement(0.2, 0.5, 0.0, 0.0).unwrap()
  assert gp.expected_improvement(0.4, 0.5, 0.0, 0.0).unwrap() < base
  assert gp.expected_improvement(0.2, 0.9, 0.0, 0.0).unwrap() > base
  assert gp.expected_improvement(0.2, 0.5, 0.0, 0.1).unwrap() < base

  // PI = Phi((best - xi - mean) / s), including the far tail.
  assert test.approx_eq(gp.probability_of_improvement(0.0, 1.0, 0.0, 0.0).unwrap(), 0.5, 1e-16)
  assert test.approx_eq(gp.probability_of_improvement(1.959963984540054, 1.0, 0.0, 0.0).unwrap(), 0.025, 1e-15)
  assert test.approx_eq(gp.probability_of_improvement(-1.5, 1.0, 0.0, 0.0).unwrap(), 0.9331927987311419, 1e-15)
  let tail = gp.probability_of_improvement(10.0, 1.0, 0.0, 0.0).unwrap()
  assert (tail / 7.619853024160526e-24 - 1.0).abs() < 1e-12
  assert test.approx_eq(gp.probability_of_improvement(0.0, 1.0, 3.0, 0.0).unwrap(), 1.0 - 0.0013498980316300945, 1e-15)
  let p3 = gp.probability_of_improvement(3.0, 1.0, 0.0, 0.0).unwrap()
  assert (p3 / 0.0013498980316300945 - 1.0).abs() < 1e-14
  assert gp.probability_of_improvement(1.0, 0.0, 2.0, 0.0) == Ok(1.0)
  assert gp.probability_of_improvement(1.0, 0.0, 1.0, 0.0) == Ok(0.0)

  // UCB for minimization: kappa * s - mean.
  assert gp.upper_confidence_bound(1.0, 4.0, 2.0) == Ok(3.0)
  assert gp.upper_confidence_bound(1.0, 4.0, 0.0) == Ok(-1.0)

  // Validation.
  assert gp.expected_improvement(0.0, -1.0, 0.0, 0.0).is_err()
  assert gp.expected_improvement(0.0 / 0.0, 1.0, 0.0, 0.0).is_err()
  assert gp.expected_improvement(0.0, 1.0, 1.0 / 0.0, 0.0).is_err()
  assert gp.probability_of_improvement(0.0, 1.0, 0.0, -0.1).is_err()
  assert gp.upper_confidence_bound(0.0, 1.0, -1.0).is_err()
  assert gp.upper_confidence_bound(0.0, 1.0 / 0.0, 1.0).is_err()
}
"#,
    );
}

#[test]
fn std_gp_latin_hypercube_is_stratified_and_seeded() {
    verify(
        r#"
import std.gp

fn main() {
  let bounds = [(-5.0, 10.0), (0.0, 15.0), (1.0, 2.0)]
  let pts = gp.latin_hypercube(10, bounds, 42).unwrap()
  assert pts.len() == 10
  for j in 0..<3 {
    let (lo, hi) = bounds[j]
    let mut seen: Array[Bool] = []
    for _ in 0..<10 { seen = seen.push(false) }
    for p in pts {
      assert p.len() == 3 && p[j] >= lo && p[j] < hi
      let stratum = ((p[j] - lo) / (hi - lo) * 10.0).floor().to_int().unwrap()
      assert !seen[stratum]
      seen[stratum] = true
    }
  }
  assert gp.latin_hypercube(10, bounds, 42).unwrap() == pts
  assert gp.latin_hypercube(10, bounds, 43).unwrap() != pts
  assert gp.latin_hypercube(0, bounds, 1).is_err()
  assert gp.latin_hypercube(3, [], 1).is_err()
  assert gp.latin_hypercube(3, [(1.0, 1.0)], 1).is_err()
  assert gp.latin_hypercube(3, [(0.0, 1.0 / 0.0)], 1).is_err()
}
"#,
    );
}

#[test]
fn std_gp_bayesian_optimization_minimizes_forrester() {
    verify(
        r#"
import std.gp

// Forrester et al. (2008): global minimum -6.020740 at x = 0.757249.
fn forrester(x: Array[F64]) -> F64 {
  let t = 6.0 * x[0] - 2.0
  t * t * (12.0 * x[0] - 4.0).sin()
}

fn main() {
  for acq in [gp.ExpectedImprovement, gp.ProbabilityOfImprovement, gp.UpperConfidenceBound] {
    let r = gp.minimize(forrester, [(0.0, 1.0)], gp.bayes_options(5, 20, acq, 4).unwrap()).unwrap()
    assert r.evaluations == 20 && r.history_x.len() == 20 && r.history_y.len() == 20
    assert r.best_y < -6.0
    assert (r.best_x[0] - 0.757249).abs() < 0.01
    assert forrester(r.best_x) == r.best_y
    for y in r.history_y { assert y >= r.best_y }
  }

  // Deterministic for a fixed seed, and the design starts with the LHS.
  let opts = gp.bayes_options(3, 5, gp.ExpectedImprovement, 5).unwrap()
  let a = gp.minimize(forrester, [(0.0, 1.0)], opts).unwrap()
  assert gp.minimize(forrester, [(0.0, 1.0)], opts).unwrap().history_x == a.history_x
  let design = gp.latin_hypercube(3, [(0.0, 1.0)], 5).unwrap()
  for i in 0..<3 { assert a.history_x[i] == design[i] }

  // Validation.
  assert gp.bayes_options(0, 5, gp.ExpectedImprovement, 1).is_err()
  assert gp.bayes_options(6, 5, gp.ExpectedImprovement, 1).is_err()
  assert gp.bayes_options(1, 257, gp.ExpectedImprovement, 1).is_err()
  assert gp.minimize(forrester, [], opts).is_err()
  assert gp.minimize(forrester, [(1.0, 0.0)], opts).is_err()
  let bad = fn(x: Array[F64]) { if x[0] > 0.5 { 0.0 / 0.0 } else { x[0] } }
  assert gp.minimize(bad, [(0.0, 1.0)], gp.bayes_options(4, 10, gp.ExpectedImprovement, 1).unwrap()) == Err("objective returned a non-finite value")
}
"#,
    );
}

#[test]
fn std_gp_bayesian_optimization_minimizes_branin() {
    verify(
        r#"
import std.gp

// Branin-Hoo: global minimum 0.397887 at (-pi, 12.275), (pi, 2.275), (9.42478, 2.475).
fn branin(x: Array[F64]) -> F64 {
  let pi = 3.141592653589793
  let b = 5.1 / (4.0 * pi * pi)
  let c = 5.0 / pi
  let t = 1.0 / (8.0 * pi)
  let u = x[1] - b * x[0] * x[0] + c * x[0] - 6.0
  u * u + 10.0 * (1.0 - t) * x[0].cos() + 10.0
}

fn main() {
  let r = gp.minimize(branin, [(-5.0, 10.0), (0.0, 15.0)], gp.bayes_options(8, 40, gp.ExpectedImprovement, 1).unwrap()).unwrap()
  assert r.best_y < 0.41
  let pi = 3.141592653589793
  let mut near = false
  for m in [[-pi, 12.275], [pi, 2.275], [9.42478, 2.475]] {
    if (r.best_x[0] - m[0]).abs() < 0.3 && (r.best_x[1] - m[1]).abs() < 0.5 { near = true }
  }
  assert near
  assert r.evaluations == 40
}
"#,
    );
}

#[test]
fn review_fix_kernels_never_return_nan() {
    verify(
        r#"
import std.gp
import std.test

fn main() {
  // Identical points give the variance even when length_scale^2 underflows.
  assert gp.rbf(1e-200, 1.0).unwrap().covariance([0.0], [0.0]) == Ok(1.0)
  assert gp.matern32(1e-200, 2.0).unwrap().covariance([3.0, 4.0], [3.0, 4.0]) == Ok(2.0)
  // Distances whose squares underflow are rescaled.
  assert test.approx_eq(gp.rbf(1e-200, 1.0).unwrap().covariance([0.0], [1e-200]).unwrap(), 0.6065306597126334, 1e-15)
  // Huge scaled distances and overflowing differences decay to 0, not NaN.
  assert gp.matern52(1e-160, 1.0).unwrap().covariance([0.0], [1.0]) == Ok(0.0)
  assert gp.matern32(1.0, 1.0).unwrap().covariance([-1e200], [1e200]) == Ok(0.0)
  assert gp.matern32(1.0, 1.0).unwrap().covariance([-1e308], [1e308]) == Ok(0.0)
  assert gp.rbf(1.0, 1.0).unwrap().covariance([-1e308], [1e308]) == Ok(0.0)
  // Squares that overflow are rescaled when the kernel is long enough.
  assert test.approx_eq(gp.matern52(1e200, 1.0).unwrap().covariance([-1e200, 0.0], [1e200, 0.0]).unwrap(), 0.13866021913850426, 1e-14)
}
"#,
    );
}

#[test]
fn review_fix_acquisitions_handle_extreme_tails() {
    verify(
        r#"
import std.gp

fn main() {
  // z = +inf: EI is the improvement itself; z = -inf: EI is 0.
  assert gp.expected_improvement(0.0, 1e-250, 1e200, 0.0) == Ok(1e200)
  assert gp.expected_improvement(1e200, 1e-250, 0.0, 0.0) == Ok(0.0)
  assert gp.expected_improvement(0.0, 1.0, 50.0, 0.0) == Ok(50.0)
  assert gp.expected_improvement(50.0, 1.0, 0.0, 0.0) == Ok(0.0)
  // Overflowing improvement or bound is an error, never Ok(inf).
  assert gp.expected_improvement(-1e308, 1.0, 1e308, 0.0) == Err("best - mean - xi overflows")
  assert gp.upper_confidence_bound(-1e308, 1e308, 1e154) == Err("kappa * sd - mean overflows")
  // PI stays a probability.
  assert gp.probability_of_improvement(-1e308, 1.0, 1e308, 0.0) == Ok(1.0)
  assert gp.probability_of_improvement(1e308, 1.0, -1e308, 0.0) == Ok(0.0)
  assert gp.probability_of_improvement(1e200, 1e-250, 0.0, 0.0) == Ok(0.0)
}
"#,
    );
}

#[test]
fn review_fix_random_counts_and_wide_bounds() {
    verify(
        r#"
import std.gp

fn main() {
  // n * d above std.random's 65,536 limit (5,000 x 15 = 75,000 draws).
  let mut bounds: Array[(F64, F64)] = []
  for _ in 0..<15 { bounds = bounds.push((0.0, 1.0)) }
  let pts = gp.latin_hypercube(5000, bounds, 1).unwrap()
  assert pts.len() == 5000 && pts[4999].len() == 15
  // Bounds whose width overflows still give finite points inside them.
  for p in gp.latin_hypercube(16, [(-1e308, 1e308), (-1.7e308, 1.7e308)], 3).unwrap() {
    assert p[0].is_finite() && p[0] >= -1e308 && p[0] <= 1e308
    assert p[1].is_finite() && p[1] >= -1.7e308 && p[1] <= 1.7e308
  }
  let wide = gp.minimize(fn(x: Array[F64]) { x[0] / 1e308 }, [(-1e308, 1e308)], gp.bayes_options(3, 5, gp.ExpectedImprovement, 2).unwrap()).unwrap()
  for x in wide.history_x { assert x[0].is_finite() }
  // Candidate draws above 65,536 (22,500 uniform draws x 3 dimensions).
  let opts = gp.BayesOptions.try_from(2, 3, gp.ExpectedImprovement, gp.matern52(0.2, 1.0).unwrap(), 1e-6, 0.0, 2.0, 30000, false, 7).unwrap()
  let r = gp.minimize(fn(x: Array[F64]) { x[0] + x[1] + x[2] }, [(0.0, 1.0), (0.0, 1.0), (0.0, 1.0)], opts).unwrap()
  assert r.evaluations == 3
  assert gp.BayesOptions.try_from(2, 3, gp.ExpectedImprovement, gp.matern52(0.2, 1.0).unwrap(), 1e-6, 0.0, 2.0, 65537, false, 7).is_err()
}
"#,
    );
}

#[test]
fn review_fix_standardize_and_fit_overflow() {
    verify(
        r#"
import std.gp

fn main() {
  let k = gp.rbf(1.0, 1.0).unwrap()
  // The mean of huge targets does not overflow.
  let m = gp.fit([[0.0], [1.0]], [1e308, 1e308], k, 0.0).unwrap()
  assert m.prior_mean() == 1e308 && m.log_marginal_likelihood().is_finite()
  for w in m.alpha() { assert w.is_finite() }
  let (mean, _) = gp.predict(m, [0.5]).unwrap()
  assert mean == 1e308
  let spread = gp.fit([[0.0], [100.0]], [5e153, -5e153], k, 0.0).unwrap()
  assert spread.prior_mean() == 0.0 && spread.log_marginal_likelihood().is_finite()
  // Weights or likelihood that overflow are an error, never Ok with NaN.
  assert gp.fit([[0.0], [1.0]], [1.7e308, -1.7e308], k, 0.0) == Err("covariance matrix is not positive definite, or the fit overflows, even with jitter")
  assert gp.log_marginal_likelihood([[0.0], [100.0]], [1e200, -1e200], k, 0.0).is_err()
  // Deviations beyond the F64 range are rejected instead of yielding NaN.
  assert gp.fit([[0.0], [1.0], [2.0]], [1.7e308, -1.7e308, -1.7e308], k, 0.0) == Err("targets are too widely spread to fit")
  // A subnormal variance still receives a positive jitter.
  let tiny = gp.fit([[0.0], [1.0]], [0.0, 1e-300], gp.rbf(1.0, 1e-320).unwrap(), 0.0).unwrap()
  assert tiny.noise() > 0.0 && tiny.log_marginal_likelihood().is_finite()

  // Bayesian optimization standardizes huge and subnormal-spread objectives.
  for scale in [1e300, 1e-310] {
    let r = gp.minimize(fn(x: Array[F64]) { scale * (x[0] - 0.3) * (x[0] - 0.3) }, [(0.0, 1.0)], gp.bayes_options(4, 8, gp.ExpectedImprovement, 3).unwrap()).unwrap()
    assert r.best_y.is_finite() && r.evaluations == 8
  }
  let offset = gp.minimize(fn(x: Array[F64]) { 1e308 - 1e307 * x[0] }, [(0.0, 1.0)], gp.bayes_options(4, 8, gp.ExpectedImprovement, 3).unwrap()).unwrap()
  assert offset.best_x[0] > 0.9
}
"#,
    );
}

#[test]
fn review_fix_triangular_solves_reject_non_finite() {
    verify(
        r#"
import std.linalg

fn main() {
  let eye = linalg.identity(2).unwrap()
  assert linalg.solve_lower(eye, [0.0 / 0.0, 1.0]) == Err("RHS must be finite")
  assert linalg.solve_upper(eye, [1.0, 1.0 / 0.0]) == Err("RHS must be finite")
  assert linalg.cholesky_solve(eye, [1.0, -1.0 / 0.0]) == Err("RHS must be finite")
  let nan_diag = linalg.from_rows([[1.0, 0.0], [0.0, 0.0 / 0.0]]).unwrap()
  assert linalg.solve_lower(nan_diag, [1.0, 1.0]) == Err("matrix entries must be finite")
  assert linalg.solve_upper(nan_diag, [1.0, 1.0]) == Err("matrix entries must be finite")
  assert linalg.cholesky_solve(nan_diag, [1.0, 1.0]) == Err("matrix entries must be finite")
  // Subnormal pivots that overflow the solution are errors, not Ok(inf).
  let tiny = linalg.from_rows([[1e-320]]).unwrap()
  assert linalg.solve_lower(tiny, [1.0]) == Err("triangular solve produced a non-finite value")
  assert linalg.solve_upper(tiny, [1.0]) == Err("triangular solve produced a non-finite value")
  assert linalg.cholesky_solve(tiny, [1.0]) == Err("triangular solve produced a non-finite value")
  // Non-finite off-diagonal entries surface the same way.
  let nan_off = linalg.from_rows([[1.0, 0.0], [0.0 / 0.0, 1.0]]).unwrap()
  assert linalg.solve_lower(nan_off, [1.0, 1.0]) == Err("triangular solve produced a non-finite value")
}
"#,
    );
}

#[test]
fn review_fix_matern_attenuation_before_variance() {
    verify(
        r#"
import std.gp

fn main() {
  let c32 = gp.matern32(1.0, 1e308).unwrap().covariance([0.0], [1.0]).unwrap()
  assert c32.is_finite() && (c32 / 4.833577245965077e307 - 1.0).abs() < 1e-12
  let c52 = gp.matern52(1.0, 1e308).unwrap().covariance([0.0], [1.0]).unwrap()
  assert c52.is_finite() && (c52 / 5.239941088318203e307 - 1.0).abs() < 1e-12
}
"#,
    );
}

#[test]
fn optimize_hyperparameters_extreme_spread_reports_non_finite_lml() {
    verify(
        r#"
import std.gp

fn main() {
  let k = gp.rbf(1.0, 1.0).unwrap()
  let res = gp.optimize_hyperparameters([[0.0], [1.0], [2.0]], [1.7e308, 1.7e308, -1.7e308], k, 0.01)
  assert res == Err("log marginal likelihood is not finite")
}
"#,
    );
}
