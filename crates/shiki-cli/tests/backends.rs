use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn rejects_unavailable_target_before_invoking_a_toolchain() {
    let out = cli(&[
        "build",
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/hello.shiki"),
        "--target",
        "bogus",
        "--format",
        "json",
    ]);
    assert!(!out.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stderr).unwrap()["code"],
        "SHK-B001"
    );
}

#[test]
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
fn differential_execution() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempdir().unwrap();
    let fixture = dir.path().join("trap.shiki");
    fs::write(
        &fixture,
        "fn main() effects { Console } { println(1); println(Int.MAX+1) }",
    )
    .unwrap();
    let mut cases: Vec<_> = fs::read_dir(root.join("tests/conformance"))
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|f| f.extension().is_some_and(|e| e == "shiki"))
        .collect();
    assert!(!cases.is_empty());
    cases.push(root.join("examples/modules/main.shiki"));
    cases.push(root.join("examples/traits.shiki"));
    cases.push(root.join("examples/type_system.shiki"));
    cases.push(root.join("examples/effects.shiki"));
    cases.push(root.join("examples/collections.shiki"));
    cases.push(root.join("examples/cycles.shiki"));
    cases.push(root.join("examples/science.shiki"));
    cases.push(root.join("examples/precision.shiki"));
    cases.push(root.join("examples/neutrality.shiki"));
    cases.push(root.join("examples/bounds.shiki"));
    cases.push(root.join("examples/typestate/main.shiki"));
    cases.push(root.join("examples/iterators.shiki"));
    cases.push(root.join("examples/fft/main.shiki"));
    cases.push(root.join("examples/calibration/main.shiki"));
    cases.push(root.join("examples/autodiff/main.shiki"));
    cases.push(root.join("examples/tensor_grad.shiki"));
    cases.push(root.join("examples/curvature.shiki"));
    cases.push(root.join("examples/multivariate.shiki"));
    cases.push(root.join("examples/neural/main.shiki"));
    cases.push(root.join("examples/gpu_inference.shiki"));
    cases.push(root.join("examples/numerics.shiki"));
    cases.push(root.join("examples/classification.shiki"));
    cases.push(root.join("examples/plot/main.shiki"));
    cases.push(root.join("examples/kernel.shiki"));
    cases.push(root.join("examples/equality.shiki"));
    cases.push(fixture.clone());
    for path in &cases {
        let file = path.to_str().unwrap();
        let run = |target| cli(&["run", file, "--target", target, "--format", "json"]);
        let reference = run("interpreter");
        assert_eq!(reference.status.success(), *path != fixture);
        for target in ["native", "wasm"] {
            let out = run(target);
            assert_eq!(
                out.status.code(),
                reference.status.code(),
                "{target} {file}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(out.stdout, reference.stdout, "{target} {file}");
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&reference.stderr),
                "{target} {file}"
            );
        }
    }
    for target in ["wasm", "native", "mir"] {
        let output = dir.path().join(target);
        let r = cli(&[
            "build",
            cases[0].to_str().unwrap(),
            "--target",
            target,
            "-o",
            output.to_str().unwrap(),
        ]);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        let data = fs::read(&output).unwrap();
        match target {
            "wasm" => assert!(data.starts_with(b"\0asm")),
            "native" => assert!(Command::new(output).output().unwrap().status.success()),
            _ => assert!(String::from_utf8(data).unwrap().contains("fn dispatch(")),
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "uses /dev/full, rustc and Node.js in CI"]
fn write_failure_keeps_imported_call_span() {
    let dir = tempdir().unwrap();
    let main = dir.path().join("main.shiki");
    let lib = dir.path().join("io.shiki");
    fs::write(
        &main,
        "import io\nfn main() effects { Console } { io.emit() }",
    )
    .unwrap();
    let source = "pub fn emit() effects { Console } { println(42) }";
    fs::write(&lib, source).unwrap();
    for target in ["interpreter", "native", "wasm"] {
        let result = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .arg("run")
            .arg(&main)
            .args(["--target", target, "--format", "json"])
            .stdout(
                fs::OpenOptions::new()
                    .write(true)
                    .open("/dev/full")
                    .unwrap(),
            )
            .output()
            .unwrap();
        assert!(!result.status.success(), "{target}");
        let diag: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
        assert_eq!(diag["code"], "SHK-R006", "{target}: {diag}");
        assert_eq!(diag["span"]["file"], lib.to_str().unwrap());
        assert_eq!(diag["span"]["startByte"], source.find("println").unwrap());
    }
}

#[test]
#[ignore = "requires cached runtime dependencies, rustc, wasm32-wasip1 and Node.js"]
fn standalone_modules_match_without_host_access() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/portable.shiki");
    for target in ["interpreter", "native", "wasm"] {
        let result = cli(&["run", file, "--target", target]);
        assert!(
            result.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            result.stdout,
            "Ok(2026年01月01日 09:00:00+09:00)\n".as_bytes()
        );
        assert!(result.stderr.is_empty());
    }
}

#[test]
#[ignore = "requires Cargo"]
fn missing_dependencies_give_an_offline_diagnostic() {
    let empty = tempdir().unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("CARGO_HOME", empty.path())
        .args([
            "run",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/formats.shiki"),
            "--target",
            "native",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(!result.status.success());
    let d: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
    assert_eq!(d["code"], "SHK-B002");
    assert!(
        d["message"]
            .as_str()
            .unwrap()
            .contains("shiki runtime fetch")
    );
}
