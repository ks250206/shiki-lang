//! Reference values come from SciPy 1.18 (`scipy.optimize.curve_fit` and
//! `scipy.stats`) on the same deterministic data.
use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn output(src: &str) -> String {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    String::from_utf8(out).unwrap()
}

fn verify(src: &str) {
    assert_eq!(output(src), "");
}

const GAUSSIAN: &str = r#"
import std.numeric as numeric

fn gaussian(x: F64, p: Array[F64]) -> F64 {
  let z = (x - p[1]) / p[2]
  p[0] * (-0.5 * z * z).exp() + p[3]
}

fn data() -> (Array[F64], Array[F64]) {
  let x = (0..<161).map(fn(i: Int) { 0.25 * i.to_f64() }).collect()
  let y = x.iter().map(fn(v: F64) { gaussian(v, [3.0, 18.0, 2.5, 0.4]) + 0.02 * (3.7 * v).sin() }).collect()
  (x, y)
}

fn near(actual: Array[F64], expected: Array[F64], tolerance: F64) -> Bool {
  if actual.len() != expected.len() { return false }
  for i in 0..<actual.len() {
    if (actual[i] - expected[i]).abs() > tolerance * (1.0 + expected[i].abs()) { return false }
  }
  true
}
"#;

#[test]
fn fits_and_statistics_are_stable_across_scales() {
    verify(
        r#"
import std.numeric
import std.stats
fn linear(x: F64, p: Array[F64]) -> F64 { x * p[0] }
fn main() {
  let x = [0.0, 1.0, 2.0]
  let o = numeric.fit_options(1)
  for s in [1.0e-8, 1.0, 1.0e8] {
    let opt = numeric.FitOptions { lower: o.lower, upper: o.upper, vary: o.vary,
      sigma: [s, s, s], max_iterations: o.max_iterations, tolerance: o.tolerance }
    let fit = numeric.curve_fit_with(linear, x, x, [0.0], opt).unwrap()
    assert (fit.params[0] - 1.0).abs() < 1.0e-9
  }
  let constant = numeric.curve_fit(linear, x, [1.0, 1.0, 1.0], [0.0]).unwrap()
  assert constant.r_squared == 0.0
  for s in [1.0e100, 1.0e-100] {
    let v = [s, 2.0*s, 3.0*s]
    assert stats.pearson(v, v).unwrap().statistic == 1.0
    assert stats.linregress(v, v).unwrap().r_squared == 1.0
    assert stats.ttest_ind(v, v, false).unwrap().p_value == 1.0
  }
  let line = stats.linregress([1.0,2.0,3.0,4.0,5.0],
    [100000001.0,199999999.0,300000001.0,399999999.0,500000001.0]).unwrap()
  assert (line.slope_error - 0.4).abs() < 1.0e-8
  assert (line.intercept_error - 0.4 * 11.0.sqrt()).abs() < 1.0e-8
}
"#,
    );
}

#[test]
fn curve_fit_matches_scipy_parameters_and_standard_errors() {
    verify(&format!(
        r#"{GAUSSIAN}
fn main() {{
  let (x, y) = data()
  let fit = numeric.curve_fit(gaussian, x, y, [2.0, 17.0, 3.0, 0.0]).unwrap()
  assert near(fit.params, [2.999766863239118, 18.00000000000493, 2.4996115439969655, 0.40032966686718113], 1.0e-8)
  assert near(fit.errors, [0.004263321726256043, 0.003994126427486038, 0.0043098499965293835, 0.0013740297047860318], 1.0e-6)
  assert fit.covariance[0][1] == fit.covariance[1][0]
  assert fit.residuals.len() == x.len() && fit.r_squared > 0.999
  assert (fit.reduced_chi_square - fit.chi_square / 157.0).abs() < 1.0e-15
  assert fit.iterations >= 1 && fit.iterations < 50
}}
"#
    ));
}

#[test]
fn weights_fixed_parameters_and_bounds() {
    verify(&format!(
        r#"{GAUSSIAN}
fn main() {{
  let (x, y) = data()
  let base = numeric.fit_options(4)
  let weighted = numeric.FitOptions {{ lower: base.lower, upper: base.upper, vary: base.vary, sigma: x.iter().map(fn(v: F64) {{ 0.01 + 0.002 * v }}).collect(), max_iterations: 200, tolerance: 1.0e-12 }}
  let w = numeric.curve_fit_with(gaussian, x, y, [2.0, 17.0, 3.0, 0.0], weighted).unwrap()
  assert near(w.params, [2.999146250357706, 17.999993168508894, 2.4983968437312454, 0.4012839627709205], 1.0e-7)
  assert near(w.errors, [0.006334947749797162, 0.0061531025664746915, 0.006156281068593901, 0.0012035737735061316], 1.0e-5)

  // A fixed baseline keeps its value and has no uncertainty.
  let fixed = numeric.FitOptions {{ lower: base.lower, upper: base.upper, vary: [true, true, true, false], sigma: [], max_iterations: 200, tolerance: 1.0e-12 }}
  let f = numeric.curve_fit_with(gaussian, x, y, [2.0, 17.0, 3.0, 0.4], fixed).unwrap()
  assert f.params[3] == 0.4 && f.errors[3] == 0.0 && f.covariance[3][0] == 0.0
  assert near([f.params[0], f.params[1], f.params[2]], [2.9999999999898423, 18.000000000005542, 2.500000000045254], 1.0e-8)
  assert near([f.errors[0], f.errors[1], f.errors[2]], [0.004138416321277718, 0.003982195898832863, 0.003982195870848308], 1.0e-6)

  // The width is held at its upper bound; the rest adapt as in SciPy's TRF.
  let bounded = numeric.FitOptions {{ lower: [0.0, 0.0, 0.1, -1.0], upper: [10.0, 40.0, 2.0, 1.0], vary: base.vary, sigma: [], max_iterations: 200, tolerance: 1.0e-12 }}
  let b = numeric.curve_fit_with(gaussian, x, y, [2.0, 17.0, 1.9, 0.0], bounded).unwrap()
  assert b.params[2] == 2.0
  assert near(b.params, [3.219122355636949, 18.000007329385216, 2.0, 0.46634318096457256], 1.0e-5)
}}
"#
    ));
}

#[test]
fn curve_fit_rejects_invalid_problems() {
    let out = output(&format!(
        r#"{GAUSSIAN}
fn main() effects {{ Console }} {{
  let (x, y) = data()
  let base = numeric.fit_options(4)
  println(numeric.curve_fit(gaussian, x, [1.0], [1.0, 1.0, 1.0, 1.0]))
  println(numeric.curve_fit(gaussian, [1.0, 2.0, 3.0], [1.0, 2.0, 3.0], [1.0, 1.0, 1.0, 1.0]))
  println(numeric.curve_fit_with(gaussian, x, y, [1.0, 1.0, 1.0, 1.0], numeric.FitOptions {{ lower: base.lower, upper: base.upper, vary: [false, false, false, false], sigma: [], max_iterations: 10, tolerance: 1.0e-9 }}))
  println(numeric.curve_fit_with(gaussian, x, y, [1.0, 1.0, 1.0, 1.0], numeric.FitOptions {{ lower: base.lower, upper: base.upper, vary: base.vary, sigma: [1.0], max_iterations: 10, tolerance: 1.0e-9 }}))
  println(numeric.curve_fit_with(gaussian, x, y, [1.0, 1.0, 1.0, 1.0], numeric.FitOptions {{ lower: [2.0, 0.0, 0.0, 0.0], upper: [1.0, 1.0, 1.0, 1.0], vary: base.vary, sigma: [], max_iterations: 10, tolerance: 1.0e-9 }}))
  println(numeric.curve_fit_with(gaussian, x, y, [2.0, 17.0, 3.0, 0.0], numeric.FitOptions {{ lower: base.lower, upper: base.upper, vary: base.vary, sigma: [], max_iterations: 1, tolerance: 1.0e-15 }}))
  // A parameter the model ignores cannot be estimated.
  println(numeric.curve_fit(fn(v: F64, p: Array[F64]) {{ p[0] * v }}, x, y, [1.0, 1.0]))
}}
"#
    ));
    assert_eq!(
        out,
        "Err(\"expected 1 to 65536 paired samples\")\n\
         Err(\"expected more samples than free parameters\")\n\
         Err(\"no free parameters\")\n\
         Err(\"sigma must be empty or match the sample count\")\n\
         Err(\"invalid initial value or bounds\")\n\
         Err(\"fit did not converge within 1 iterations\")\n\
         Err(\"parameters are not identifiable: singular normal matrix\")\n"
    );
}

#[test]
fn statistics_match_scipy() {
    verify(
        r#"
import std.stats as stats

fn close(actual: F64, expected: F64, tolerance: F64) -> Bool {
  (actual - expected).abs() <= tolerance * (1.0 + expected.abs())
}

fn main() {
  let a = [1.02e-3, 1.10e-3, 0.98e-3, 1.05e-3, 1.07e-3]
  let b = [1.21e-3, 1.18e-3, 1.25e-3, 1.19e-3, 1.23e-3, 1.30e-3]
  assert close(stats.mean(a).unwrap(), 0.001044, 1.0e-15)
  assert close(stats.std(a, 1).unwrap(), 4.615192303685732e-05, 1.0e-12)
  assert close(stats.sem(a).unwrap(), 2.06397674405503e-05, 1.0e-12)
  assert stats.median(b).unwrap() == 0.00122
  assert close(stats.quantile(b, 0.9).unwrap(), 0.001275, 1.0e-15)
  let welch = stats.ttest_ind(a, b, false).unwrap()
  assert close(welch.statistic, -6.668068157888535, 1.0e-12) && close(welch.p_value, 0.0001210622176597972, 1.0e-10)
  assert close(welch.dof, 8.478639983242156, 1.0e-12)
  let student = stats.ttest_ind(a, b, true).unwrap()
  assert close(student.statistic, -6.69844122278167, 1.0e-12) && close(student.p_value, 8.869425544730306e-05, 1.0e-10)
  let one = stats.ttest_1samp(a, 1.0e-3).unwrap()
  assert close(one.statistic, 2.131806965690639, 1.0e-12) && close(one.p_value, 0.10000447794944256, 1.0e-10)
  let x = [1.0, 2.0, 3.0, 4.0, 5.0]
  let y = [2.0, 4.1, 5.9, 8.3, 9.7]
  let r = stats.pearson(x, y).unwrap()
  assert close(r.statistic, 0.9976137331762038, 1.0e-14) && close(r.p_value, 0.00013988039499708278, 1.0e-10)
  let rho = stats.spearman([1.0, 2.0, 2.0, 4.0, 5.0], [5.0, 6.0, 7.0, 7.0, 8.0]).unwrap()
  assert close(rho.statistic, 0.9210526315789475, 1.0e-14) && close(rho.p_value, 0.026310519685577904, 1.0e-10)
  let fit = stats.linregress(x, y).unwrap()
  assert close(fit.slope, 1.9600000000000002, 1.0e-14) && close(fit.intercept, 0.11999999999999922, 1.0e-12)
  assert close(fit.slope_error, 0.07831560082980175, 1.0e-10) && close(fit.intercept_error, 0.2597434631836984, 1.0e-10)
  assert close(fit.p_value, 0.00013988039499708273, 1.0e-10)
  assert close(stats.normal_cdf(1.96).unwrap(), 0.9750021048517795, 1.0e-14)
  assert close(stats.normal_cdf(-3.5).unwrap(), 0.00023262907903552502, 1.0e-12)
  assert close(stats.t_cdf(2.0, 3.5).unwrap(), 0.9369307387120432, 1.0e-13)
  assert stats.rank([3.0, 1.0, 3.0, 2.0]).unwrap() == [3.5, 1.0, 3.5, 2.0]
  assert stats.mean([]).is_err() && stats.variance([1.0], 1).is_err()
  assert stats.pearson([1.0, 1.0, 1.0], [1.0, 2.0, 3.0]).is_err()
  assert stats.ttest_1samp([2.0, 2.0, 2.0], 1.0).is_err()
  assert stats.quantile([1.0], 1.5).is_err()
}
"#,
    );
}

const DECAY: &str = r#"
import std.numeric

fn decay(x: F64, p: Array[F64]) -> F64 { p[0] * (-p[1] * x).exp() + p[2] }

fn grid() -> Array[F64] { (0..<9).map(fn(i: Int) { 0.25 * i.to_f64() }).collect() }

fn lm(residual: fn(Array[F64]) -> Result[Array[F64], String], start: Array[F64]) -> numeric.LeastSquaresResult {
  let params = start.iter().map(fn(v: F64) { numeric.parameter(v, -1.0e9, 1.0e9).unwrap() }).collect()
  numeric.levenberg_marquardt(residual, params, numeric.LmOptions { max_iterations: 200, max_evaluations: 10000, tolerance: 1.0e-10 }).unwrap()
}

fn close(actual: Array[F64], expected: Array[F64], tolerance: F64) -> Bool {
  for i in 0..<expected.len() {
    if (actual[i] - expected[i]).abs() > tolerance { return false }
  }
  actual.len() == expected.len()
}
"#;

/// #694: residuals at the roundoff of `y` used to look like a stall.
#[test]
fn near_exact_fits_converge_from_any_start() {
    verify(&format!(
        r#"{DECAY}
fn main() {{
  let x = grid()
  for offset in [0.0, 1.0, 100.0] {{
    let truth = [2.0, 1.3, offset]
    let y = x.iter().map(fn(t: F64) {{ decay(t, truth) }}).collect()
    let tolerance = 1.0e-14 * (1.0 + 10.0 * offset)
    for near in [0.0, 0.1, 1.0e-3, 1.0e-5, 1.0e-7, 1.0e-9, 1.0e-12] {{
      let start = truth.iter().map(fn(v: F64) {{ v + near }}).collect()
      let fit = numeric.curve_fit(decay, x, y, start).unwrap()
      assert close(fit.params, truth, tolerance) && fit.iterations < 20
      let general = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{
        let mut r: Array[F64] = []
        for i in 0..<x.len() {{ r = r.push(y[i] - decay(x[i], p)) }}
        Ok(r)
      }}, start)
      assert general.converged && close(general.values, truth, tolerance)
      assert general.iterations < 20
    }}
  }}
}}
"#
    ));
}

#[test]
fn near_exact_weighted_fits_converge() {
    verify(&format!(
        r#"{DECAY}
fn main() {{
  let x = grid()
  let truth = [2.0, 1.3, 100.0]
  let y = x.iter().map(fn(t: F64) {{ decay(t, truth) }}).collect()
  let base = numeric.fit_options(3)
  for scale in [1.0e-9, 1.0, 1.0e9] {{
    let options = numeric.FitOptions {{ sigma: x.iter().map(fn(t: F64) {{ scale * (1.0 + t) }}).collect(), ..base }}
    for near in [0.0, 0.1, 1.0e-3, 1.0e-5, 1.0e-7, 1.0e-9] {{
      let start = truth.iter().map(fn(v: F64) {{ v + near }}).collect()
      let fit = numeric.curve_fit_with(decay, x, y, start, options).unwrap()
      assert close(fit.params, truth, 1.0e-11)
    }}
  }}
}}
"#
    ));
}

/// The residuals hide an offset that neither they nor the parameters show.
#[test]
fn cancelled_offsets_and_degenerate_roots_converge() {
    verify(&format!(
        r#"{DECAY}
fn main() {{
  let x = grid()
  for near in [0.1, 1.0e-3, 1.0e-5, 1.0e-7] {{
    let fit = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{
      Ok(x.iter().map(fn(t: F64) {{ (p[0] * (-p[1] * t).exp() + 1.0e6) - (2.0 * (-1.3 * t).exp() + 1.0e6) }}).collect())
    }}, [2.0 + near, 1.3 + near])
    assert fit.converged && close(fit.values, [2.0, 1.3], 1.0e-9)
  }}
  let zeros = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([p[0], 3.0 * p[1]]) }}, [5.0, 1.0e5])
  assert zeros.converged && close(zeros.values, [0.0, 0.0], 1.0e-12)
  let square = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([p[0] * p[0]]) }}, [1.0])
  assert square.converged && close(square.values, [0.0], 1.0e-7)
}}
"#
    ));
}

#[test]
fn noisy_fits_keep_their_solution() {
    verify(&format!(
        r#"{DECAY}
fn main() {{
  let x = grid()
  for offset in [0.0, 1.0, 100.0] {{
    let y = x.iter().map(fn(t: F64) {{ decay(t, [2.0, 1.3, offset]) + 0.01 * (17.0 * t).sin() }}).collect()
    let fit = numeric.curve_fit(decay, x, y, [2.1, 1.4, offset + 0.1]).unwrap()
    assert close(fit.params, [1.99807082, 1.29865951, offset - 0.00014222], 1.0e-7)
    assert fit.reduced_chi_square > 1.0e-6
  }}
}}
"#
    ));
}

#[test]
fn stalled_and_diverging_fits_are_not_converged() {
    let out = output(&format!(
        r#"{DECAY}
fn main() effects {{ Console }} {{
  // The gradient points into a jump, so every step raises the cost.
  let jump = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([if p[0] <= 1.0 {{ 3.0 - p[0] }} else {{ 5.0 }}]) }}, [1.0])
  // The same with a parameter far below 1: tolerances must be relative.
  let tiny = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([if p[0] <= 1.0e-18 {{ 3.0 - p[0] * 1.0e18 }} else {{ 5.0 }}]) }}, [1.0e-18])
  let kink = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([p[0].abs().sqrt() + 1.0]) }}, [0.7])
  let diverging = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([(-p[0]).exp()]) }}, [0.0])
  println([jump.converged, tiny.converged, kink.converged, diverging.converged])
  let x = [0.0, 1.0, 2.0]
  println(numeric.curve_fit(fn(_: F64, p: Array[F64]) {{ if p[0] <= 1.0 {{ p[0] }} else {{ 10.0 }} }}, x, [2.0, 2.0, 2.0], [1.0]).map(fn(f: numeric.CurveFit) {{ f.params }}))
  println(numeric.curve_fit(fn(_: F64, p: Array[F64]) {{ (-p[0]).exp() }}, x, [0.0, 0.0, 0.0], [0.0]).map(fn(f: numeric.CurveFit) {{ f.params }}))
}}
"#
    ));
    assert_eq!(
        out,
        "[false, false, false, false]\n\
         Err(\"fit did not converge: no step reduces the residuals after 19 iterations\")\n\
         Err(\"fit did not converge within 200 iterations\")\n"
    );
}

/// One tightly weighted observation must not hide what the others say about
/// a parameter that it does not depend on.
#[test]
fn a_dominant_weight_does_not_hide_other_parameters() {
    let out = output(
        r#"
import std.numeric

fn mixed(t: F64, p: Array[F64]) -> F64 { (1.0 - t) * p[0] + t * p[1] * p[1] }

fn fit(sigma: F64, start: F64) -> Result[numeric.CurveFit, String] {
  let options = numeric.FitOptions { sigma: [sigma, 1.0, 1.0], ..numeric.fit_options(2) }
  numeric.curve_fit_with(mixed, [0.0, 1.0, 1.0], [1.0, 1.0, 1.0], [1.0, start], options)
}

fn main() effects { Console } {
  for sigma in [1.0e-16, 1.0e-12, 1.0e-6, 1.0] {
    for start in [0.1, 1.0e-3, 0.9999] {
      let p = fit(sigma, start).unwrap().params
      assert (p[0] - 1.0).abs() < 1.0e-12 && (p[1] - 1.0).abs() < 1.0e-12
    }
  }
  println(fit(1.0e-12, 1.0e-18).map(fn(f: numeric.CurveFit) { f.params }))
  // Conflicting tight observations leave a residual so large that the cost
  // does not show the other parameter.
  let heavy = numeric.FitOptions { sigma: [1.0e-12, 1.0e-12, 1.0, 1.0], ..numeric.fit_options(2) }
  let p = numeric.curve_fit_with(mixed, [0.0, 0.0, 1.0, 1.0], [1.0, 2.0, 1.0, 1.1], [1.0, 0.1], heavy).unwrap().params
  assert (p[0] - 1.5).abs() < 1.0e-12 && (p[1] - 1.05.sqrt()).abs() < 1.0e-9
}
"#,
    );
    assert_eq!(
        out,
        "Err(\"fit did not converge: no step reduces the residuals after 19 iterations\")\n"
    );
}

/// A settled parameter must not hide one that still moves.
#[test]
fn every_parameter_must_settle() {
    verify(&format!(
        r#"{DECAY}
fn main() {{
  let mixed = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([p[0] - 1.0, (-p[1]).exp()]) }}, [0.0, 0.0])
  assert !mixed.converged && mixed.values[0] == 1.0
  // The first two residuals stay at a rounding error, or stay large.
  let rounded = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([3.0 * p[0] - 1.0, 7.0 * p[0] - 7.0 / 3.0, (-p[1]).exp()]) }}, [0.0, 0.0])
  assert !rounded.converged
  let noisy = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([p[0] - 1.0, p[0] - 1.1, (-p[1]).exp()]) }}, [0.0, 0.0])
  assert !noisy.converged
  let scaled = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([1.0e9 * p[0] - 1.0e9, 1.0e-6 * (-p[1]).exp()]) }}, [0.0, 0.0])
  assert !scaled.converged
  // Parameters without influence do not prevent convergence.
  let unused = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([p[0] - 3.1, 0.7 * p[0] - 0.7 * 3.1]) }}, [2.0, 0.9])
  assert unused.converged && close(unused.values, [3.1, 0.9], 1.0e-14)
}}
"#
    ));
}

/// Near an optimum at zero every step is as large as the parameter, and a
/// residual that cannot vanish hides the parameter from the rounded cost.
#[test]
fn zero_optima_converge_beside_an_irreducible_residual() {
    verify(&format!(
        r#"{DECAY}
fn main() {{
  for start in [1.0, -3.0, 1.0e6, 1.0e-3, 1.0e-9, 1.0e-20, 0.0] {{
    let slope = numeric.curve_fit(fn(t: F64, p: Array[F64]) {{ t * p[0] }}, [0.0, 1.0], [1.0, 0.0], [start]).unwrap()
    assert close(slope.params, [0.0], 1.0e-12) && slope.chi_square == 1.0
    let two = numeric.curve_fit(fn(t: F64, p: Array[F64]) {{ if t < 2.0 {{ t * p[0] }} else {{ p[1] }} }}, [0.0, 1.0, 2.0, 3.0], [1.0, 0.0, 2.0, 2.0], [start, 1.0]).unwrap()
    assert close(two.params, [0.0, 2.0], 1.0e-12)
    for floor in [1.0, 1.0e8] {{
      let single = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([floor, p[0]]) }}, [start])
      assert single.converged && close(single.values, [0.0], 1.0e-12)
      let pair = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([floor, p[0], p[1] - 2.0]) }}, [start, 1.0])
      assert pair.converged && close(pair.values, [0.0, 2.0], 1.0e-12)
    }}
    let noisy = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([p[0], p[1] - 2.0, p[1] - 2.1]) }}, [start, 1.0])
    assert noisy.converged && close(noisy.values, [0.0, 2.05], 1.0e-12)
    let tiny = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([1.0, 1.0e18 * p[0] - 1.0]) }}, [start * 1.0e-18])
    assert tiny.converged && close(tiny.values, [1.0e-18], 1.0e-28)
    // A degenerate optimum: the steps shrink with the parameter.
    let square = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([1.0, p[0] * p[0]]) }}, [start])
    assert square.converged && close(square.values, [0.0], 1.0e-9 * start.abs() + 1.0e-4)
  }}
  // One step from here is far from enough: 5 is not reached at once.
  let far = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([1.0e10, p[0] - 5.0]) }}, [0.0])
  assert far.converged && close(far.values, [5.0], 1.0e-9)
}}
"#
    ));
}

/// The same residual must not turn a parameter that drifts to infinity into
/// a converged one, wherever it starts.
#[test]
fn drifting_parameters_are_not_converged_beside_an_irreducible_residual() {
    verify(&format!(
        r#"{DECAY}
fn main() {{
  for start in [0.0, 1.0, -3.0] {{
    assert !lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([1.0, (-p[0]).exp()]) }}, [start]).converged
    assert !lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([1.0, p[0], (-p[1]).exp()]) }}, [1.0, start]).converged
    assert !lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([1.0, (1.0e6 - p[0]).exp()]) }}, [1.0e6 + start]).converged
  }}
  for start in [1.0, -3.0, 1000.0] {{
    assert !lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([1.0, 1.0 / (1.0 + p[0] * p[0])]) }}, [start]).converged
  }}
}}
"#
    ));
}

/// A distant start must not make the remaining steps look short.
#[test]
fn distant_starts_reach_the_optimum() {
    verify(&format!(
        r#"{DECAY}
fn main() {{
  for start in [3.0, -40.0, 1.0e6, 1.0e8] {{
    for floor in [0.0, 1.0, 1.0e4, 1.0e8, 1.0e12] {{
      let root = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([floor, p[0] * p[0] - 1.0]) }}, [start])
      assert root.converged && (root.values[0].abs() - 1.0).abs() < 1.0e-9
      let pair = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([floor, p[0] * p[0] - 1.0, p[1] - 2.0]) }}, [start, start])
      assert pair.converged && (pair.values[0].abs() - 1.0).abs() < 1.0e-9 && (pair.values[1] - 2.0).abs() < 1.0e-9
      // The square is lost in the rounding of the other residual. Without
      // one, only the start gives a scale.
      let reach = 1.0e-15 * start
      let square = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([floor, p[0] * p[0]]) }}, [start])
      assert square.converged && square.values[0] * square.values[0] <= (F64.EPSILON * floor).max(reach * reach)
      let drift = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([floor, p[0] - 1.0, (-p[1]).exp()]) }}, [start, 0.0])
      assert !drift.converged
    }}
  }}
  let cube = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([p[0] * p[0] * p[0] - 1.0]) }}, [1.0e9])
  assert cube.converged && close(cube.values, [1.0], 1.0e-9)
  for start in [3.0, 1.0e6] {{
    let flat = lm(fn(p: Array[F64]) -> Result[Array[F64], String] {{ Ok([p[0].powi(4)]) }}, [start])
    assert flat.converged && flat.values[0].abs() <= 1.0e-7 * start
  }}
}}
"#
    ));
}
