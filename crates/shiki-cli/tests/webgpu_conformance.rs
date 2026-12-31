//! ADR 0340. The GPU CI job supplies the verified embedded compiler. A
//! standalone GPU test can use the same Stage 1 builder as selfhost_cli.
#![cfg(all(
    not(target_family = "wasm"),
    any(feature = "gpu", shiki_embedded_stage2)
))]

#[cfg(not(shiki_embedded_stage2))]
#[path = "selfhost/stage1.rs"]
mod stage1;

use serde_json::Value;
use std::{
    env, fs,
    path::Path,
    process::{Command, Output},
};

const SHIKI: &str = env!("CARGO_BIN_EXE_shiki");
const SOURCE: &str = include_str!("webgpu/workload.shiki");
/// The F32 values select the numeric prelude, which must not be the one of
/// `--target wasm-gc`.
const DOUBLE: &str = r#"fn main() effects { Console } {
  let v = Tensor[F64, 3]([0.125, 0.75, 2.0000000002])
  println((v * v).exp().data())
  let x = [1.5, 2.5, 3.5].iter().map(fn(n: F64) { n.to_f32() }).collect()
  println(x.chunks(2).iter().map(fn(c: Array[F32]) { c.len() }).collect())
}"#;

fn success(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn compare(expected: &str, actual: &str, tolerance: f64) {
    assert_eq!(expected.lines().count(), actual.lines().count(), "{actual}");
    for (row, (a, b)) in expected.lines().zip(actual.lines()).enumerate() {
        let a: Vec<f64> = serde_json::from_str(a).unwrap();
        let b: Vec<f64> = serde_json::from_str(b).unwrap();
        assert_eq!(a.len(), b.len());
        for (x, y) in a.into_iter().zip(b) {
            assert!(
                (x - y).abs() <= tolerance * (1.0 + x.abs()),
                "row {row}: {x} vs {y}"
            );
        }
    }
}

fn preload(cmd: &mut Command, mode: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/webgpu/adapter.mjs");
    let url = url::Url::from_file_path(path).unwrap();
    cmd.env("NODE_OPTIONS", format!("--import={url}"))
        .env("SHIKI_TEST_WEBGPU", mode);
}

fn check_error(output: Output, needle: &str) {
    assert!(!output.status.success(), "{output:?}");
    let err = String::from_utf8(output.stderr).unwrap();
    assert!(!err.contains("TypeError"), "{err}");
    let d: Value = serde_json::from_str(&err).unwrap_or_else(|_| panic!("{err}"));
    assert_eq!(d["code"], "SHK-B002", "{d}");
    let message = d["message"].as_str().unwrap();
    assert!(
        message.starts_with("WebGPU: ") && message.contains(needle) && message.contains("CPU"),
        "{message}"
    );
}

fn build(compiler: &Path, target: &str, file: &Path, pipeline: &str) -> Command {
    let mut cmd = Command::new(SHIKI);
    cmd.env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_TEST_EMITTER")
        .env_remove("SHIKI_PIPELINE_TRACE")
        .env_remove("NODE_OPTIONS");
    if !cfg!(shiki_embedded_stage2) {
        cmd.env("SHIKI_STAGE2_BIN", compiler);
    }
    cmd.arg("build")
        .arg(file)
        .args(["--target", target, "--webgpu", "--pipeline", pipeline]);
    cmd
}

#[test]
fn webgpu_conformance() {
    let dir = tempfile::tempdir().unwrap();
    let compiler = dir
        .path()
        .join(format!("stage1{}", env::consts::EXE_SUFFIX));
    #[cfg(not(shiki_embedded_stage2))]
    stage1::build(&compiler);
    let file = dir.path().join("model.shiki");
    let mut legacy = Command::new(SHIKI);
    if !cfg!(shiki_embedded_stage2) {
        legacy.env("SHIKI_STAGE2_BIN", &compiler);
    }
    let out = legacy
        .args([
            "build",
            "model.shiki",
            "--target",
            "js",
            "--webgpu",
            "--pipeline",
            "legacy",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
        "SHK-B001"
    );
    for (source, mode, tolerance) in [(SOURCE, "workload", 2e-5), (DOUBLE, "f64", 1e-12)] {
        fs::write(&file, source).unwrap();
        let reference = success(
            Command::new(SHIKI)
                .arg("run")
                .arg(&file)
                .args(["--target", "interpreter"])
                .output()
                .unwrap(),
        );
        assert_eq!(
            reference.lines().count(),
            if mode == "workload" { 12 } else { 2 }
        );
        #[cfg(feature = "gpu")]
        if mode == "workload" {
            let gpu = Command::new(SHIKI)
                .arg("run")
                .arg(&file)
                .args(["--target", "gpu"])
                .output()
                .unwrap();
            if !gpu.status.success()
                && String::from_utf8_lossy(&gpu.stderr).contains("no compatible WebGPU adapter")
                && env::var_os("SHIKI_REQUIRE_GPU_F64").is_none()
            {
                eprintln!("No native GPU adapter. Still running both web hosts.");
            } else {
                compare(&reference, &success(gpu), tolerance);
            }
        }
        for target in ["js", "wasm-gc"] {
            let gc = target == "wasm-gc";
            let artifact = dir.path().join(if gc { "model.wasm" } else { "model.mjs" });
            let mut previous = None;
            for pipeline in ["auto", "core"] {
                let trace = dir.path().join(format!("{mode}-{target}-{pipeline}.jsonl"));
                success(
                    build(&compiler, target, &file, pipeline)
                        .env("SHIKI_PIPELINE_TRACE", &trace)
                        .arg("-o")
                        .arg(&artifact)
                        .output()
                        .unwrap(),
                );
                let route: Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
                assert_eq!(route["frontend"], "stage2");
                assert_eq!(route["requestedPipeline"], pipeline);
                assert_eq!(route["actualRoute"], "core");
                assert_eq!(route["target"], target);
                assert_eq!(route["events"].as_array().unwrap().len(), 1, "{route}");
                assert_eq!(route["events"][0]["by"], "stage2", "{route}");
                let bytes = fs::read(&artifact).unwrap();
                if let Some(auto) = previous {
                    assert!(auto == bytes, "{target} changed with --pipeline core");
                }
                previous = Some(bytes);
            }
            let host = if gc {
                artifact.with_added_extension("mjs")
            } else {
                artifact.clone()
            };
            let text = fs::read_to_string(&host).unwrap();
            let catalog = text
                .split_once("const webShaders = Object.freeze(")
                .unwrap()
                .1
                .split_once(");\n")
                .unwrap()
                .0;
            assert_eq!(
                serde_json::from_str::<Value>(catalog).unwrap(),
                serde_json::json!(shiki_interpreter::wgsl::catalogue())
            );
            if gc {
                let wasm = fs::read(&artifact).unwrap();
                assert!(wasm.windows(12).any(|s| s == b"shiki:webgpu"));
                wasmparser::Validator::new().validate_all(&wasm).unwrap();
            }
            let run = |kind: &str| {
                let mut node = Command::new("node");
                preload(&mut node, kind);
                node.env("SHIKI_DIAGNOSTIC_FORMAT", "json").arg(&host);
                if gc {
                    node.arg(&artifact);
                }
                node.output().unwrap()
            };
            compare(&reference, &success(run(mode)), tolerance);
            if mode == "f64" {
                check_error(run("no-f64"), "shader-f64");
                continue;
            }
            for (kind, message) in [
                ("missing", "navigator.gpu"),
                ("null", "adapter"),
                ("rejected", "device denied"),
                ("unisolated", "SharedArrayBuffer"),
                ("map-error", "readback failed"),
            ] {
                check_error(run(kind), message);
            }
            let mut imported = Command::new("node");
            preload(&mut imported, mode);
            imported
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/webgpu/import.mjs"
                ))
                .arg(&host);
            if gc {
                imported.arg(&artifact);
            }
            compare(&reference, &success(imported.output().unwrap()), tolerance);
            // Also exercise the CLI's temporary artifact and diagnostic channel.
            let cli = |kind: &str| {
                let mut cmd = Command::new(SHIKI);
                if !cfg!(shiki_embedded_stage2) {
                    cmd.env("SHIKI_STAGE2_BIN", &compiler);
                }
                preload(&mut cmd, kind);
                cmd.arg("run")
                    .arg(&file)
                    .args(["--target", target, "--webgpu", "--format", "json"])
                    .output()
                    .unwrap()
            };
            check_error(cli("missing"), "navigator.gpu");
            compare(&reference, &success(cli(mode)), tolerance);
            // Optional real Dawn, or another WebGPU implementation exposed by
            // a Node preload module. No npm/network dependency on CPU runners.
            if let Some(init) = env::var_os("SHIKI_WEBGPU_PRELOAD") {
                let mut node = Command::new("node");
                node.arg("--import").arg(init).arg(&host);
                if gc {
                    node.arg(&artifact);
                }
                compare(&reference, &success(node.output().unwrap()), tolerance);
            }
        }
    }
}
