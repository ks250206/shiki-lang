use std::process::Command;

#[test]
fn weights_round_trip_through_authorized_files() {
    let dir = tempfile::tempdir().unwrap();
    let policy = dir.path().join("access.json");
    std::fs::write(&policy, r#"{"read_root":".","create_root":"."}"#).unwrap();
    let sample = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/neural/checkpoint.shiki"
    );
    let run = |file: &str| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .args(["run", sample, "--policy", "access.json", "--", file])
            .output()
            .unwrap()
    };
    let out = run("weights.json");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let y: Vec<f64> = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(y.len(), 4);
    for (v, expected) in y.into_iter().zip([-1., 1., 1., -1.]) {
        assert!((v - expected).abs() < 0.01);
    }
    assert!(!run("weights.json").status.success());
}
