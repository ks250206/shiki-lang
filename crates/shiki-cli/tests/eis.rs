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
