use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
const SAMPLE: &str = include_str!("../../../examples/eis/spectrum.csv");

fn run(dir: &Path, text: &str, fit: bool) -> Output {
    fs::write(dir.join("input.csv"), text).unwrap();
    fs::write(
        dir.join("policy.json"),
        r#"{"read_root":".","create_root":"."}"#,
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command.current_dir(dir).args([
        "run",
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/eis/main.shiki"),
        "--policy",
        "policy.json",
        "--",
        "input.csv",
        "out.json",
    ]);
    if fit {
        command.arg("--fit-rc");
    }
    command.output().unwrap()
}

#[test]
fn known_single_arc_matches_independent_values() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(dir.path(), SAMPLE, true);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, fs::read(dir.path().join("out.json")).unwrap());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let fit = &report["fit"];
    for (name, val) in [
        ("series_ohm", 2.0),
        ("parallel_ohm", 8.0),
        ("peak_hz", 100.0),
        ("capacitance_f", 1.0 / (std::f64::consts::TAU * 800.0)),
        ("rms_ohm", 0.0),
    ] {
        assert!((fit[name].as_f64().unwrap() - val).abs() < 1e-10, "{name}");
    }
    let points = report["points"].as_array().unwrap();
    assert_eq!(points.len(), 13);
    for p in points {
        let f = p["frequency_hz"].as_f64().unwrap() / 100.0;
        let re = 2.0 + 8.0 / (1.0 + f * f);
        let im = -8.0 * f / (1.0 + f * f);
        for (key, expected) in [
            ("real_ohm", re),
            ("imag_ohm", im),
            ("nyquist_y_ohm", -im),
            ("phase_deg", (im / re).atan().to_degrees()),
            ("magnitude_ohm", (re * re + im * im).sqrt()),
        ] {
            assert!(
                (p[key].as_f64().unwrap() - expected).abs() < 1e-10,
                "{key} {f}"
            );
        }
    }
}

#[test]
fn analysis_preserves_signed_phase_and_order_without_assuming_a_model() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        dir.path(),
        "real_ohm,imag_ohm,frequency_hz\n-1,1,1000\n0,-2,10",
        false,
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(report["fit"].is_null());
    let first = &report["points"][0];
    assert_eq!(first["frequency_hz"], 1000.0);
    assert_eq!(first["nyquist_y_ohm"], -1.0);
    assert!((first["phase_deg"].as_f64().unwrap() - 135.0).abs() < 1e-12);
}

#[test]
fn invalid_data_does_not_create_a_report() {
    let dir = tempfile::tempdir().unwrap();
    for (rows, fit, message) in [
        ("", false, "empty spectrum"),
        ("0,2,1", false, "positive"),
        ("10,0,0", false, "nonzero"),
        ("10,1,2\n10,2,1", false, "monotonic"),
        ("10,1,2\n5,2,1\n20,1,1", false, "record 4"),
        ("10,NaN,-1", false, "real_ohm"),
        ("10,1,-1", true, "three"),
        ("1,4,0\n2,3,0\n3,2,0", true, "degenerate"),
    ] {
        let out = run(
            dir.path(),
            &format!("frequency_hz,real_ohm,imag_ohm\n{rows}"),
            fit,
        );
        assert_eq!(out.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(message),
            "{out:?}"
        );
        assert!(!dir.path().join("out.json").exists());
    }
}

// Generate each spectrum independently of the Shiki circuit evaluator.
// Compare in SI units after checking the dimensions at the call site.
const FIT_PRELUDE: &str = r#"
import std.eis as eis
fn r(x: F64) -> eis.Circuit { eis.R(Quantity[F64, Ohm](x)) }
fn c(x: F64) -> eis.Circuit { eis.C(Quantity[F64, Farad](x)) }
fn l(x: F64) -> eis.Circuit { eis.L(Quantity[F64, Henry](x)) }
fn w(x: F64) -> eis.Circuit { eis.Warburg(Quantity[F64, Ohm](x)) }
fn q(x: F64, n: F64) -> eis.Circuit {
  eis.Cpe(Quantity[F64, Siemens](x), Quantity[F64, One](n))
}
fn arc(x: F64, y: F64) -> eis.Circuit { eis.Parallel(r(x), c(y)) }
fn concat(a: eis.Circuit, b: eis.Circuit) -> Array[F64] {
  let mut out = flatten(a)
  for x in flatten(b) { out = out.push(x) }
  out
}
fn flatten(model: eis.Circuit) -> Array[F64] {
  match model {
    eis.R(x) => [x.value()],
    eis.C(x) => [x.value()],
    eis.L(x) => [x.value()],
    eis.Warburg(x) => [x.value()],
    eis.Cpe(x, n) => [x.value(), n.value()],
    eis.Series(a, b) => concat(a, b),
    eis.Parallel(a, b) => concat(a, b),
  }
}
"#;

fn execute(src: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("model.shiki"),
        format!("{FIT_PRELUDE}\n{src}"),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir.path())
        .args(["run", "model.shiki"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn fit_synthetic(
    model: &str,
    expected: &[f64],
    weight: &str,
    noise: f64,
    evaluate: impl Fn(f64) -> (f64, f64),
) {
    let mut rows = String::new();
    for i in 0..41 {
        let f = 10_f64.powf(-1.0 + f64::from(i) * 0.15);
        let (re, im) = evaluate(f * std::f64::consts::TAU);
        let re = re + noise * f64::from(i * 5 % 11 - 5);
        let im = im + noise * f64::from(i * 7 % 13 - 6);
        rows.push_str(&format!(
            "eis.Row {{ frequency_hz: {f:?}, real_ohm: {re:?}, imag_ohm: {im:?} }},\n"
        ));
    }
    let result = execute(&format!(
        r#"
fn main() -> Result[Unit,String] effects {{ Console }} {{
  let rows = [{rows}]
  let estimate = eis.fit({model}, rows, {weight})?
  let rms: Quantity[F64, Ohm] = estimate.rms
  let residuals: Array[Complex[Quantity[F64, Ohm]]] = estimate.residuals
  assert residuals.len() == rows.len()
  let mut sum = 0.0
  for (i,row) in rows.iter().enumerate() {{
    let prediction = eis.impedance(estimate.parameters, Quantity[F64, Hz](row.frequency_hz))?
    let diff = residuals[i]
    assert (row.real_ohm - prediction.real().value() - diff.real().value()).abs() < 1.0e-10
    assert (row.imag_ohm - prediction.imag().value() - diff.imag().value()).abs() < 1.0e-10
    sum += diff.abs().value() * diff.abs().value()
  }}
  assert ((sum / rows.len().to_f64()).sqrt() - rms.value()).abs() < 1.0e-10
  println(Json.encode((flatten(estimate.parameters),flatten(estimate.standard_errors),rms.value(),estimate.iterations))?)
  Ok(())
}}
"#
    ));
    let params = result[0].as_array().unwrap();
    let errors = result[1].as_array().unwrap();
    assert_eq!(params.len(), expected.len());
    assert_eq!(errors.len(), expected.len());
    let tolerance = if noise == 0.0 { 1.0e-7 } else { 0.01 };
    for (i, x) in expected.iter().enumerate() {
        let delta = (params[i].as_f64().unwrap() / x - 1.0).abs();
        assert!(delta < tolerance, "{model} {i} {result}");
        let error = errors[i].as_f64().unwrap();
        assert!(
            error >= 0.0 && error / x < tolerance,
            "{model} {i} {result}"
        );
        if noise != 0.0 {
            assert!(error > 0.0);
        }
    }
    let rms = result[2].as_f64().unwrap();
    assert!(rms < noise * 10.0 + 1.0e-8, "{result}");
    assert!((1..=100).contains(&result[3].as_i64().unwrap()));
}

fn arc(omega: f64, r: f64, c: f64) -> (f64, f64) {
    let x = omega * r * c;
    let re = r / (1.0 + x * x);
    (re, -x * re)
}

#[test]
fn nonlinear_rc_and_weighted_noisy_recovery() {
    let rc = |omega| {
        let (x, y) = arc(omega, 8.0, 0.0002);
        (x + 2.0, y)
    };
    for (weight, noise) in [
        ("eis.Uniform", 0.0),
        ("eis.Modulus", 0.0005),
        (
            "eis.Coefficients((0..<41).map(fn(i: Int) { 1.0 + i.to_f64() }).collect())",
            0.0005,
        ),
    ] {
        fit_synthetic(
            "eis.Series(r(1.7),arc(7.0,0.0003))",
            &[2.0, 8.0, 0.0002],
            weight,
            noise,
            rc,
        );
    }
}

#[test]
fn randles_cpe_warburg_inductor_and_two_relaxation_times() {
    fit_synthetic(
        "eis.Series(r(2.4),eis.Parallel(c(0.0003),eis.Series(r(7.0),w(2.6))))",
        &[2.0, 0.0002, 8.0, 3.0],
        "eis.Modulus",
        0.0,
        |omega| {
            let a = 8.0 + 3.0 / omega.sqrt();
            let b = -3.0 / omega.sqrt();
            let t = omega * 0.0002;
            let d = (1.0 - t * b).powi(2) + (t * a).powi(2);
            (2.0 + a / d, (b - t * (a * a + b * b)) / d)
        },
    );
    fit_synthetic(
        "eis.Series(r(1.8),eis.Parallel(r(9.0),q(0.002,0.75)))",
        &[2.0, 8.0, 0.001, 0.82],
        "eis.Uniform",
        0.0,
        |omega| {
            let phase = 0.82 * std::f64::consts::FRAC_PI_2;
            let y = 0.001 * omega.powf(0.82);
            let g = 1.0 / 8.0 + y * phase.cos();
            let b = y * phase.sin();
            (2.0 + g / (g * g + b * b), -b / (g * g + b * b))
        },
    );
    fit_synthetic(
        "eis.Series(r(1.7),w(3.2))",
        &[2.0, 3.0],
        "eis.Uniform",
        0.0,
        |omega| (2.0 + 3.0 / omega.sqrt(), -3.0 / omega.sqrt()),
    );
    fit_synthetic(
        "eis.Series(r(1.7),l(0.00003))",
        &[2.0, 0.00002],
        "eis.Uniform",
        0.0,
        |omega| (2.0, omega * 0.00002),
    );
    fit_synthetic(
        "eis.Series(r(1.7),eis.Series(arc(9.0,0.015),arc(3.5,0.00003)))",
        &[2.0, 8.0, 0.01, 4.0, 0.00002],
        "eis.Uniform",
        0.0,
        |omega| {
            let a = arc(omega, 8.0, 0.01);
            let b = arc(omega, 4.0, 0.00002);
            (2.0 + a.0 + b.0, a.1 + b.1)
        },
    );
}

#[test]
fn invalid_frequencies_guesses_weights_and_singular_fits_fail() {
    assert_eq!(
        execute(
            r#"
fn main() effects { Console } {
  let row = eis.Row { frequency_hz: 1.0, real_ohm: 1.0, imag_ohm: -1.0 }
  let rows = [row, eis.Row { frequency_hz: 2.0, real_ohm: 1.0, imag_ohm: -0.5 }]
  assert eis.fit(r(-1.0), rows, eis.Uniform).is_err()
  // A positive, finite guess so poor that no step can be accepted.
  assert eis.fit(r(1.0e-50), rows, eis.Uniform).is_err()
  assert Eis.impedance([5],[1.0],1.0).is_err()
  assert Eis.impedance([3],[1.0],1.0).is_err()
  assert Eis.impedance([0,0],[1.0,1.0],1.0).is_err()
  assert eis.fit(arc(1.0e300,1.0e300), rows, eis.Uniform).is_err()
  assert eis.fit(q(0.1,1.1), rows, eis.Uniform).is_err()
  assert eis.fit(eis.Series(r(1.0),r(2.0)), rows, eis.Uniform).is_err()
  assert eis.fit(r(1.0), rows, eis.Coefficients([1.0])).is_err()
  assert eis.fit(r(1.0), rows, eis.Coefficients([0.0,1.0])).is_err()
  assert eis.fit(r(1.0), [row,row], eis.Uniform).is_err()
  for f in [-1.0, 0.0, (-1.0).sqrt()] {
    let bad = eis.Row { frequency_hz: f, real_ohm: 1.0, imag_ohm: 1.0 }
    assert eis.point(bad).is_err()
    assert eis.impedance(c(1.0), Quantity[F64, Hz](f)).is_err()
    assert eis.fit(r(1.0), [bad,row], eis.Uniform).is_err()
  }
  println(true)
}
"#
        ),
        true
    );
}

#[test]
fn relative_weights_scale_covariance_in_ohms() {
    // Z=R, observations 1+j and 3-j with weights 1,3. Weighted mean 2.5,
    // residual sum of squares 7, three degrees of freedom, J'WJ=4.
    assert_eq!(
        execute(
            r#"
fn main() -> Result[Unit, String] effects { Console } {
  let rows = [
    eis.Row { frequency_hz: 1.0, real_ohm: 1.0, imag_ohm: 1.0 },
    eis.Row { frequency_hz: 2.0, real_ohm: 3.0, imag_ohm: -1.0 },
  ]
  let fit = eis.fit(r(2.1), rows, eis.Coefficients([1.0,3.0]))?
  let expected = Quantity[F64, Ohm]((7.0 / 12.0).sqrt())
  match fit.standard_errors {
    eis.R(s) => assert_error(s, expected),
    _ => return Err("wrong units"),
  }
  assert (flatten(fit.parameters)[0] - 2.5).abs() < 1.0e-7
  println(true)
  Ok(())
}
fn assert_error(value: Quantity[F64, Ohm], target: Quantity[F64, Ohm]) {
  assert (value - target).value().abs() < 1.0e-9
}
"#
        ),
        true
    );
}

#[test]
fn element_dimensions_are_checked_before_execution() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("units.shiki");
    fs::write(
        &input,
        "import std.eis as eis\nfn main() { let invalid = eis.C(Quantity[F64, Ohm](1.0)) }",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("check")
        .arg(&input)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("SHK-T001"),
        "{out:?}"
    );
}
