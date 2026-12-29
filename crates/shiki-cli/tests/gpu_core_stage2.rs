//! ADR 0338: exercise the installed route, including the embedded Stage 2 when linked.
use serde_json::Value;
use std::{
    fs,
    process::{Command, Output},
};

fn gpu(stage0: bool, args: &[&str]) -> Output {
    run_gpu(stage0, args, true)
}

fn run_gpu(stage0: bool, args: &[&str], mask_f64: bool) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trace.jsonl");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .env("SHIKI_PIPELINE_TRACE", &path)
        .env("SHIKI_PIPELINE", "core")
        .env_remove("SHIKI_GPU_DISABLE_F64")
        .env("CARGO", "/nonexistent/cargo")
        .env("RUSTC", "/nonexistent/rustc")
        .args(args)
        .args(["--target", "gpu", "--format", "json"]);
    if args[0] == "build" {
        cmd.env("SHIKI_DISABLE_GPU_ADAPTER", "1");
    }
    if mask_f64 {
        cmd.env("SHIKI_GPU_DISABLE_F64", "1");
    }
    if stage0 {
        cmd.args(["--frontend", "stage0"]);
    }
    let out = cmd.output().unwrap();
    if cfg!(feature = "gpu") {
        let line = fs::read_to_string(path)
            .unwrap_or_else(|_| panic!("missing trace for {args:?}: {out:?}"));
        let route: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(route["requestedPipeline"], "core");
        assert_eq!(route["command"], args[0]);
        assert_eq!(route["target"], "gpu");
        assert_eq!(route["actualRoute"], "core");
        assert_eq!(route["route"], "core");
        if cfg!(shiki_embedded_stage2) && !stage0 {
            assert_eq!(route["frontend"], "stage2")
        }
    }
    out
}

#[cfg(not(feature = "gpu"))]
#[test]
fn disabled_feature_is_a_diagnostic() {
    for stage0 in [false, true] {
        for args in [
            &["run", "examples/kernel.shiki"][..],
            &["build", "examples/kernel.shiki"],
            &["science"],
        ] {
            let output = gpu(stage0, args);
            assert!(!output.status.success());
            let error: Value = serde_json::from_slice(&output.stderr).unwrap();
            assert_eq!(error["code"], "SHK-B001", "{error}");
        }
    }
}

#[cfg(feature = "gpu")]
fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[cfg(feature = "gpu")]
#[test]
fn build_verifies_core_without_a_device() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("model.exe");
    for stage0 in [true, false] {
        success(gpu(
            stage0,
            &[
                "build",
                "--pipeline",
                "core",
                "examples/tensor_grad.shiki",
                "-o",
                file.to_str().unwrap(),
            ],
        ));
        let out = Command::new(&file)
            .env("SHIKI_DISABLE_GPU_ADAPTER", "1")
            .arg("--format=json")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty());
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B002", "{d}");
        assert_eq!(d["message"], "no compatible WebGPU adapter: disabled");
        fs::remove_file(&file).unwrap();
    }
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter"]
fn standalone_gpu_executes_gradients_and_reports_missing_f64() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("standalone.exe");
    let source = dir.path().join("model.shiki");
    for stage0 in [true, false] {
        fs::write(&source, include_str!("../../../examples/tensor_grad.shiki")).unwrap();
        let build = || {
            success(gpu(
                stage0,
                &[
                    "build",
                    source.to_str().unwrap(),
                    "-o",
                    file.to_str().unwrap(),
                ],
            ))
        };
        build();
        fs::remove_file(&source).unwrap();
        let out = Command::new(&file)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(
            success(out),
            "112.75\n[2.5, 3.5, 9.5, 5.5, 8, 21.5]\nOk([8, 12, 8, 12])\n"
        );
        fs::write(
            &source,
            "fn main() { let x = Tensor[F64, 1]([1.0])\n let unused = x.relu() }",
        )
        .unwrap();
        build();
        let out = Command::new(&file)
            .env("SHIKI_GPU_DISABLE_F64", "1")
            .arg("--format=json")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B002", "{d}");
        assert!(d["message"].as_str().unwrap().contains("SHADER_F64"));
    }
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter"]
fn examples_and_science_run_only_on_core() {
    for stage0 in [true, false] {
        for (name, expected) in [
            ("kernel", "[1.5, 4.5, 9.5]\n"),
            (
                "tensor_grad",
                "112.75\n[2.5, 3.5, 9.5, 5.5, 8, 21.5]\nOk([8, 12, 8, 12])\n",
            ),
            ("gpu_inference", "16\n式言語。\n式言語。\n"),
            ("cnn", "1\n"),
        ] {
            assert_eq!(
                success(gpu(stage0, &["run", &format!("examples/{name}.shiki")])),
                expected
            )
        }
        // Only Stage 2 lowers the autodiff example’s linear solver.
        // The neural example reaches a supported matmul on a masked device.
        for (name, code, reason) in [
            ("autodiff", "SHK-B001", "least_squares"),
            ("neural", "SHK-B002", "SHADER_F64"),
        ] {
            let out = gpu(stage0, &["run", &format!("examples/{name}/main.shiki")]);
            if name == "autodiff" && !stage0 && cfg!(shiki_embedded_stage2) {
                assert_eq!(success(out), "Ok((38, [37, 24]))\n50.00 Ohm\n0.100 V\n");
                continue;
            }
            assert!(!out.status.success(), "{out:?}");
            let d: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(d["code"], code, "{d}");
            assert!(d["message"].as_str().unwrap().contains(reason), "{d}");
        }
        let report: Value =
            serde_json::from_str(&success(gpu(stage0, &["science", "--seed", "7"]))).unwrap();
        assert_eq!(report["seed"], 7);
        assert_eq!(report["passed"], true);
        assert!(report["maxAbsoluteError"].as_f64().unwrap() <= 1e-6);
    }
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter"]
fn unsupported_dtypes_and_unused_device_errors_survive_dce() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("input.shiki");
    for dtype in ["F16", "BF16", "F64"] {
        fs::write(
            &file,
            format!("fn main() {{ let x = Tensor[{dtype}, 1]([1.0])\n let unused = x.relu() }}"),
        )
        .unwrap();
        let check = |stage0| {
            let out = gpu(stage0, &["run", file.to_str().unwrap()]);
            assert!(!out.status.success());
            let d: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(
                d["code"],
                if dtype == "F64" {
                    "SHK-B002"
                } else {
                    "SHK-B001"
                },
                "{d}"
            );
            assert!(d["message"].as_str().unwrap().contains("SHADER_F64"), "{d}");
            d
        };
        assert_eq!(check(false), check(true));
    }
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter"]
fn binary_weights_attention_and_onnx_share_the_core_route() {
    let weights = include_bytes!("../../../examples/inference/tiny.safetensors");
    let model = include_bytes!("../../shiki-interpreter/tests/fixtures/cnn.onnx");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("model.shiki");
    let source = r#"
import std.ai as ai
import std.numpy as np
import std.safetensors as st
import std.nn as nn
fn main() -> Result[Unit,String] effects { Console } {
  let weights = st.load_as(WEIGHTS,"embedding","F32",[4,2])?
  let a = np.values(ai.multi_head(weights,weights,weights,2,true)?)
  assert a.len() == 8 && (a[3] - 0.73105858).abs() < 1.0e-6
  let m = nn.load_onnx(MODEL,65536)?
  let v = (0..<16).map(fn(i:Int){ (i * 7 % 19).to_f64()/20.0 }).collect()
  let result = nn.infer_onnx(m, nn.batch([1,1,4,4],v)?)?
  assert (result.values[0] - 0.17479758).abs() < 1.0e-6
  println(result.shape)
  Ok(())
}
"#;
    fs::write(
        &file,
        source
            .replace("WEIGHTS", &format!("{weights:?}"))
            .replace("MODEL", &format!("{model:?}")),
    )
    .unwrap();
    for stage0 in [true, false] {
        assert_eq!(
            success(gpu(stage0, &["run", file.to_str().unwrap()])),
            "[1, 2]\n"
        );
    }
}

#[cfg(all(feature = "gpu", shiki_embedded_stage2))]
#[test]
#[ignore = "requires a WebGPU adapter"]
fn stage2_static_constructors_and_hvp() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("constructor.shiki");
    fs::write(
        &file,
        r#"
fn main() effects { Console } {
  let x = Tensor[F32, 2].zeros() + Tensor[F32, 2].ones()
  let y = Tensor[F32, 2].filled(2.0) * x
  println((-y + 3.0).log().data())
  println(y.reshape([1, 2]).transpose().shape())
  println(Tensor[F32, 1].from_array([7.0]).item())
  println(3.0.hvp(fn(x: F64) { x * x * x }, 2.0))
  let point = Tensor[F32, 1]([2.0])
  let f = fn(v: Tensor[F32, 1]) { v.log().sum() }
  println(point.grad(f).unwrap_or(point).item())
  println(point.hvp(f, point).unwrap_or(point).item())
}
"#,
    )
    .unwrap();
    assert_eq!(
        success(gpu(false, &["run", file.to_str().unwrap()])),
        "[0, 0]\n[2, 1]\n7\nOk(36)\n0.5\n-0.5\n"
    );
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter"]
fn failures_from_main_are_reported_once() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("result.shiki");
    fs::write(
        &file,
        r#"
fn main() -> Result[Unit, String] effects { Console } {
  println("once")
  Err("invalid model")
}
"#,
    )
    .unwrap();
    for stage0 in [true, false] {
        let out = gpu(stage0, &["run", file.to_str().unwrap()]);
        assert!(!out.status.success());
        assert_eq!(out.stdout, b"once\n");
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-R011", "{d}");
        assert_eq!(d["message"], "invalid model");
    }
}

#[cfg(all(feature = "gpu", shiki_embedded_stage2))]
#[test]
#[ignore = "requires a WebGPU adapter"]
fn f64_log_uses_the_advertised_capability() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("log.shiki");
    fs::write(
        &file,
        r#"
fn main() effects { Console } {
  let x = Tensor[F64, 5]([1.0e-100, 0.9, 1.0000000002328306, 7.5, 1.0e100])
  println(x.log().data())
}
"#,
    )
    .unwrap();
    let out = run_gpu(false, &["run", file.to_str().unwrap()], false);
    if !out.status.success() && std::env::var_os("SHIKI_REQUIRE_GPU_F64").is_none() {
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B002", "{d}");
        assert!(d["message"].as_str().unwrap().contains("SHADER_F64"), "{d}");
        return;
    }
    let ys: Vec<f64> = serde_json::from_str(&success(out)).unwrap();
    let xs = [1.0e-100_f64, 0.9, 1.0000000002328306, 7.5, 1.0e100];
    assert_eq!(ys.len(), xs.len());
    for (x, y) in xs.into_iter().zip(ys) {
        assert!((x.ln() - y).abs() < 1e-12, "log({x}) = {y}");
    }
}

#[test]
fn legacy_is_rejected_before_gpu_build_or_science() {
    let dir = tempfile::tempdir().unwrap();
    for stage0 in [false, true] {
        for flag in [false, true] {
            for action in ["build", "science"] {
                let path = dir.path().join("trace");
                let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
                cmd.env_remove("SHIKI_FRONTEND")
                    .env_remove("SHIKI_STAGE2_BIN")
                    .env_remove("SHIKI_TEST_EMITTER")
                    .env("SHIKI_PIPELINE_TRACE", &path)
                    .env("SHIKI_PIPELINE", if flag { "core" } else { "legacy" })
                    .current_dir(dir.path())
                    .arg(action);
                if action == "build" {
                    cmd.arg("unavailable.shiki");
                }
                if flag {
                    cmd.args(["--pipeline", "legacy"]);
                }
                if stage0 {
                    cmd.args(["--frontend", "stage0"]);
                }
                let out = cmd
                    .args(["--target", "gpu", "--format", "json"])
                    .output()
                    .unwrap();
                assert!(!out.status.success());
                let d: Value = serde_json::from_slice(&out.stderr).unwrap();
                assert_eq!(d["code"], "SHK-B001", "{d}");
                assert!(d["message"].as_str().unwrap().contains("--pipeline legacy"));
                let route: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                assert_eq!(route["command"], action);
                assert_eq!(route["requestedPipeline"], "legacy");
                assert_eq!(route["actualRoute"], "unsupported");
                assert_eq!(route["reason"], "legacy_pipeline_unsupported");
                fs::remove_file(path).unwrap();
            }
        }
    }
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter"]
fn json_strings_agree_across_frontends() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.shiki");
    let controls: String = (0..=31).map(|n| format!(r"\u{{{n:x}}}")).collect();
    fs::write(
        &file,
        format!(r#"fn main() effects {{ Console }} {{ println(Json.encode("hello{controls}").unwrap()) }}"#),
    )
    .unwrap();
    let expected = success(
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .arg("run")
            .arg(&file)
            .args([
                "--target",
                "interpreter",
                "--frontend",
                "stage0",
                "--pipeline",
                "legacy",
            ])
            .output()
            .unwrap(),
    );
    assert!(expected.contains(r"\u0008\t\n\u000b\u000c\r"));
    for stage0 in [true, false] {
        assert_eq!(
            success(gpu(stage0, &["run", file.to_str().unwrap()])),
            expected
        );
    }
}

#[cfg(all(feature = "gpu", shiki_embedded_stage2))]
#[test]
#[ignore = "requires a WebGPU adapter"]
fn stage2_user_variants_are_successful_main_results() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.shiki");
    for source in [
        "enum MyRes { Good, Err }\nfn main() -> MyRes { MyRes.Err }",
        "enum Choice { None, Some(Int) }\nfn main() -> Choice { Choice.None }",
    ] {
        fs::write(&file, source).unwrap();
        assert_eq!(success(gpu(false, &["run", file.to_str().unwrap()])), "");
    }
}

#[cfg(feature = "gpu")]
#[test]
fn gpu_build_diagnostic_keeps_the_input_path() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("input.shiki");
    fs::write(
        &file,
        "fn main() { let a = Tensor[F16, 1]([1.0])\n let unused = a.relu() }",
    )
    .unwrap();
    for stage0 in [true, false] {
        let out = gpu(stage0, &["build", file.to_str().unwrap()]);
        assert!(!out.status.success(), "{out:?}");
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B001", "{d}");
        assert_eq!(d["span"]["file"], file.to_str().unwrap());
    }
}

#[cfg(feature = "gpu")]
fn bench(target: &str, json: bool, disable: bool) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sample.shiki");
    fs::write(
        &file,
        if target == "native,gpu" {
            // Native AOT accepts scalar Core, but has no Tensor ABI.
            "import std.bench\n@bench fn step() { let _ = bench.black_box(41 + 1) }"
        } else {
            r#"import std.bench
@bench fn step() {
  let x = Tensor[F32, 2]([1.0, -2.0])
  let _ = bench.black_box((x + x).relu())
}"#
        },
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .env_remove("SHIKI_FRONTEND")
        .env("SHIKI_GPU_STATS", "1")
        .env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo")
        .arg("bench")
        .arg(file)
        .args(["--target", target, "--warmup", "1", "--iterations", "2"]);
    if json {
        command.args(["--format", "json"]);
    }
    if disable {
        command.env("SHIKI_GPU_DISABLE_ADAPTER", "1");
    }
    command.output().unwrap()
}

#[cfg(feature = "gpu")]
#[test]
fn bench_gpu_no_adapter_is_structured() {
    for json in [false, true] {
        let out = bench("gpu", json, true);
        assert!(!out.status.success(), "{out:?}");
        assert!(out.stdout.is_empty());
        if json {
            let err: Value =
                serde_json::from_slice(&out.stderr).unwrap_or_else(|_| panic!("{out:?}"));
            assert_eq!(err["code"], "SHK-B002");
        } else {
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("SHK-B002"),
                "{out:?}"
            );
        }
    }
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter, including software Vulkan in CI"]
fn bench_gpu_and_cpu_gpu_offline() {
    for target in ["gpu", "cpu,gpu", "interpreter,gpu", "native,gpu"] {
        let out = bench(target, true, false);
        let stats = String::from_utf8_lossy(&out.stderr);
        let (dispatches, compilations) = if target == "native,gpu" {
            (0, 0)
        } else {
            (21, 1)
        };
        assert!(out.status.success(), "{out:?}");
        assert!(
            stats.contains("device_to_host_readbacks: 0")
                && stats.contains(&format!("kernel_dispatches: {dispatches},"))
                && stats.contains(&format!("pipeline_compilations: {compilations},"))
                && stats.contains("live_device_buffers: 0"),
            "{stats}"
        );
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["target"], target);
        let rows = report["benchmarks"].as_array().unwrap();
        assert_eq!(rows.len(), target.split(',').count());
        for (row, engine) in rows.iter().zip(target.split(',')) {
            assert_eq!(row["name"], "step");
            assert_eq!(row["target"], engine);
            assert_eq!(row["samples"], 10);
            assert_eq!(row["iterations"], 2);
            assert!(row["medianNs"].as_f64().unwrap() > 0.);
        }
    }
    assert!(success(bench("gpu", false, false)).contains("gpu step 2 1 10"));
}
