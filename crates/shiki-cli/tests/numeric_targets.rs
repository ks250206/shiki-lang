//! Cross-target tests need Node, Wasmtime and the WASI artifacts supplied by the Rust CI job.
use serde_json::Value;
use std::process::Command;

fn shiki_command() -> Command {
    let mut command = Command::new(
        std::env::var_os("SHIKI_TEST_CLI").unwrap_or_else(|| env!("CARGO_BIN_EXE_shiki").into()),
    );
    if std::env::var_os("SHIKI_TEST_CLI").is_some() {
        command
            .env("RUSTC", "/nonexistent/rustc")
            .env("CARGO", "/nonexistent/cargo");
    }
    command
}

/// The same numerical assertions run under `shiki test` and in the emitted
/// program. SHIKI_STAGE2_BIN selects a separate Stage 2 during bootstrap.
fn numerical_standard_module(module: &str, api: &str) {
    let dir = tempfile::tempdir().unwrap();
    let source = format!(
        "{}/../../tests/science/{module}.shiki",
        env!("CARGO_MANIFEST_DIR")
    );
    let run = |args: &[&str]| {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let doc = run(&["doc", &format!("std.{module}"), "--format=json"]);
    let doc: Value = serde_json::from_slice(&doc).unwrap();
    assert!(
        doc["functions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["name"] == api),
        "missing std.{module}.{api}"
    );
    run(&["check", &source]);
    run(&["test", &source]);
    for target in ["interpreter", "native", "js", "wasm-gc", "wasm"] {
        let out = run(&["run", &source, "--target", target, "--no-cache"]);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("{module}\n"),
            "{target}"
        );
    }
}

// One test for each module, so that CI can run them in different shards.
#[test]
fn numerical_standard_module_special() {
    numerical_standard_module("special", "fermi_dirac");
}

#[test]
fn numerical_standard_module_fft() {
    numerical_standard_module("fft", "kramers_kronig");
}

#[test]
fn numerical_standard_module_integrate() {
    numerical_standard_module("integrate", "lebedev_grid");
}

#[test]
fn numerical_standard_module_autodiff() {
    numerical_standard_module("autodiff", "sparse_jacobian");
}

/// The fixtures assert intermediate values so that identical formatting
/// cannot hide a wrong root, a rounded lane or a view that lost its owner.
#[test]
fn packed_numeric_targets() {
    let stage2 = std::env::var_os("SHIKI_PACKED_STAGE2");
    for (name, output) in [
        ("complex", "13\n"),
        ("foundation", "4 0.1 1 1\n"),
        ("shadow", "42\n"),
        (
            "arrays",
            "[Complex(2, 0), Complex(0, -1), Complex(2, -3), Complex(0, 0)]\n[1, 2, 3, 4]\n",
        ),
        (
            "matrix",
            "Tensor[F64, 2, 2] [1.0, 2.0, 3.0, 4.0]\n[1, 2, 3, 4]\n",
        ),
        ("large", "90000\n"),
        ("narrow", "[2.5, 6, -9]\n"),
        ("minmax", "true\ntrue\n1\n1\n"),
        ("raw_minmax", "1\n1\n1\n1\n"),
        ("wrapped", "true\n"),
        ("literals", "[0.1, 0.1]\n"),
        (
            "display",
            "0.1\n0.33333334\n[0.1, 0.2, 0.3]\n0.1\nSome(0.1)\nOk(0.1)\n[Some(0.2)]\n0.3\n[0.1, 0.2]\n[0.333251953125]\n[0.0000001, -0]\n[0.000001, 2097152.3, 0.00024414063, 41538708]\n",
        ),
        (
            "standalone",
            "[1, 2, 3, 4]\nTensor[F64, 2, 2] [1.0, 2.0, 3.0, 4.0]\nTensor[F32, 2] [0.1, 2.0]\n",
        ),
        (
            "operations",
            "Tensor[F64, 2, 2] [1.0, 2.0, 3.0, 4.0]\n10\nTensor[F64, 2, 2] [1.0, 3.0, 2.0, 4.0]\nTensor[F64, 2, 2] [2.0, 4.0, 6.0, 8.0]\nTensor[F64, 2, 2] [7.0, 10.0, 15.0, 22.0]\nTensor[F64, 2, 2] [1.0, 2.0, 3.0, 4.0]\n",
        ),
    ] {
        let path = format!(
            "{}/../../tests/packed-numeric/{name}.shiki",
            env!("CARGO_MANIFEST_DIR")
        );
        let seed = std::env::var_os("SHIKI_TEST_CLI")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_shiki").into());
        if name == "operations" {
            // Source maps must use the same expanded prelude as the Core spans.
            let dir = tempfile::tempdir().unwrap();
            let module = dir.path().join("tensor.mjs");
            let built = Command::new(&seed)
                .env_remove("SHIKI_FRONTEND")
                .args([
                    "build",
                    &path,
                    "--pipeline",
                    "core",
                    "--target",
                    "js",
                    "--no-cache",
                    "-o",
                ])
                .arg(&module)
                .output()
                .unwrap();
            assert!(
                built.status.success(),
                "{}",
                String::from_utf8_lossy(&built.stderr)
            );
            assert!(dir.path().join("tensor.mjs.map").is_file());
        }
        if name == "display" {
            // JS, JIT and WasmGC only expose the Core pipeline.
            for target in ["interpreter", "native", "wasm"] {
                let out = Command::new(&seed)
                    .env("SHIKI_FRONTEND", "stage0")
                    .args([
                        "run",
                        &path,
                        "--target",
                        target,
                        "--pipeline",
                        "legacy",
                        "--no-cache",
                    ])
                    .output()
                    .unwrap();
                assert!(
                    out.status.success(),
                    "legacy {target}: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                assert_eq!(
                    String::from_utf8_lossy(&out.stdout),
                    output,
                    "legacy {target}"
                );
            }
        }
        for compiler in std::iter::once(&seed).chain(stage2.iter()) {
            for target in ["interpreter", "native", "jit", "js", "wasm-gc", "wasm"] {
                if name == "operations" && target.starts_with("wasm") {
                    continue;
                }
                let mut command = Command::new(compiler);
                command.args(["run", &path, "--target", target, "--no-cache"]);
                if target == "js" {
                    command
                        .env_remove("SHIKI_FRONTEND")
                        .args(["--pipeline", "core"]);
                } else if compiler == &seed {
                    command.env("SHIKI_FRONTEND", "stage0");
                }
                let out = command.output().unwrap();
                assert!(
                    out.status.success(),
                    "{name} on {target} ({compiler:?}): {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                assert_eq!(
                    String::from_utf8_lossy(&out.stdout),
                    output,
                    "{name} on {target} ({compiler:?})"
                );
            }
        }
    }
}

/// Numeric lowering must typecheck every imported wrapper before dropping
/// unused host operations such as CSV streaming, TIFF and sparse solvers.
#[test]
fn numeric_modules_with_unused_host_wrappers() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/packed-numeric/cross_modules.shiki"
    );
    for target in ["interpreter", "native", "jit", "js", "wasm-gc"] {
        let out = shiki_command()
            .args(["run", path, "--target", target, "--no-cache"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, b"ok\n", "{target}");
    }
}

// Run with the separate Stage 2 driver during bootstrap, or with the
// packaged CLI. A runner handoff must never satisfy this regression test.
#[test]
fn native_columnar_matches_interpreter() {
    let Some(stage) = std::env::var_os("SHIKI_PACKED_STAGE2")
        .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
        .or_else(|| std::env::var_os("SHIKI_TEST_CLI"))
        .or_else(|| cfg!(shiki_embedded_stage2).then(|| env!("CARGO_BIN_EXE_shiki").into()))
    else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/data-native.shiki");
    let program = dir
        .path()
        .join(format!("frame{}", std::env::consts::EXE_SUFFIX));
    let reference = shiki_command()
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .env("SHIKI_FRONTEND", "stage0")
        .arg("run")
        .arg(&source)
        .args(["--target", "interpreter", "--pipeline", "legacy"])
        .output()
        .unwrap();
    assert!(
        reference.status.success(),
        "{}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let build = Command::new(stage)
        .arg("build")
        .arg(&source)
        .args([
            "--target",
            "native",
            "--pipeline",
            "core",
            "--explain",
            "-o",
        ])
        .arg(&program)
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&build.stderr);
    assert!(
        build.status.success() && report.contains("stage2 core"),
        "{report}"
    );
    for threads in ["1", "4"] {
        let run = Command::new(&program)
            .env("SHIKI_DATA_THREADS", threads)
            .env("SHIKI_NATIVE_COUNTS", "1")
            .env("SHIKI_DATA_TRACE", "1")
            .output()
            .unwrap();
        let trace = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "{trace}");
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&reference.stdout)
        );
        for op in 1..=18 {
            assert!(trace.contains(&format!("columnar op={op} ")), "{trace}");
        }
        assert!(!trace.contains("status=-1"), "{trace}");
        assert!(trace.contains("partitions=1 rows=6"), "{trace}");
        if threads == "1" {
            assert!(trace.contains("partitions=1 rows=270001"), "{trace}");
        }
        let counts = trace
            .split_once("alloc_count=")
            .unwrap()
            .1
            .lines()
            .next()
            .unwrap();
        let (allocated, freed) = counts.split_once(" free_count=").unwrap();
        assert_eq!(allocated, freed);
    }
}

/// ADR 0385. The numerical route checks a package with Stage 2, so `std.text`
/// and the like have their provider form there. The Core VM handles Unicode
/// and binary calls. Only unsupported providers fall back under `auto`.
#[test]
fn numeric_programs_can_use_providers() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    std::fs::write(
        dir.join("helper.shiki"),
        "pub fn third(xs: Array[Int]) -> Int { xs[3] }\n",
    )
    .unwrap();
    let run = |module: &str, body: &str, options: &[&str]| {
        let source = format!(
            "import std.numpy\nimport {module}\nimport helper\n\nfn main() effects {{ Console }} {{\n  println(Tensor[F64, 2]([1.0, 2.0]).sum())\n{body}  println(helper.third([1]))\n}}\n"
        );
        std::fs::write(dir.join("main.shiki"), source).unwrap();
        // Every run appends a line.
        let trace = dir.join("trace.json");
        let _ = std::fs::remove_file(&trace);
        let out = shiki_command()
            .current_dir(dir)
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args(["run", "main.shiki", "--no-cache"])
            .args(options)
            .output()
            .unwrap();
        let route: Value = serde_json::from_slice(&std::fs::read(&trace).unwrap()).unwrap();
        (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
            route["actualRoute"].as_str().unwrap().to_owned(),
        )
    };
    let normalize = "  println(text.is_nfc(\"が\"))\n  println(text.nfc(\"か\\u{3099}\"))\n  println(text.nfkd(\"\\u{FDFA}\".repeat(31776)))\n";
    let base64 = "  println(bytes.base64([1, 2, 3]))\n";
    let compress = "  println(compress.gzip_compress([1, 2, 3]).is_ok())\n";
    for (module, body, options, expected, taken) in [
        (
            "std.text",
            normalize,
            &[][..],
            "3\ntrue\nOk(\"が\")\nErr(\"normalization input or output exceeds 1 MiB\")\n",
            "core",
        ),
        ("std.bytes", base64, &[], "3\nOk(\"AQID\")\n", "core"),
        (
            "std.bytes",
            base64,
            &["--pipeline", "core"],
            "3\nOk(\"AQID\")\n",
            "core",
        ),
        (
            "std.compress",
            compress,
            &[],
            "3\ntrue\n",
            "legacy_fallback",
        ),
    ] {
        let (out, err, route) = run(module, body, options);
        assert_eq!((&*out, &*route), (expected, taken), "{module}: {err}");
        // The provider form adds files. A trap still names the user's.
        assert!(err.starts_with("helper.shiki:1:"), "{module}: {err}");
        assert!(err.contains("SHK-R007"), "{module}: {err}");
    }
    // Refused before the first line is printed.
    for (module, body, options) in [
        ("std.compress", compress, ["--pipeline", "core"]),
        ("std.text", normalize, ["--target", "jit"]),
    ] {
        let (out, err, route) = run(module, body, &options);
        assert_eq!((&*out, &*route), ("", "unsupported"), "{options:?}: {err}");
        assert!(err.contains("SHK-B001"), "{options:?}: {err}");
        assert!(err.contains("provider call"), "{options:?}: {err}");
    }
}

/// Runs a fixture of `v0143` on every target. The Stage 0 front end reaches the
/// evaluator of `eval/tasks.rs` and the Rust lowering.
fn fixture_prints(name: &str, expected: &str) {
    fixture_prints_with(name, expected, &["interpreter", "native"]);
}

/// `stage0` lists the targets to repeat with the Stage 0 front end.
fn fixture_prints_with(name: &str, expected: &str, stage0: &[&str]) {
    let source = format!(
        "{}/tests/fixtures/v0143/{name}.shiki",
        env!("CARGO_MANIFEST_DIR")
    );
    let run = |target: &str, stage0: bool| {
        let mut command = shiki_command();
        if stage0 {
            command.env("SHIKI_FRONTEND", "stage0");
        }
        let output = command
            .args(["run", &source, "--target", target, "--no-cache"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{name} {target} stage0={stage0}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            expected,
            "{name} {target} stage0={stage0}"
        );
    };
    let run = &run;
    std::thread::scope(|scope| {
        for target in ["interpreter", "native", "js", "wasm-gc", "wasm"] {
            scope.spawn(move || run(target, false));
        }
        for &target in stage0 {
            scope.spawn(move || run(target, true));
        }
    });
}

/// Issue #1125: an argument may read the variable that is also the receiver
/// of an awaited, joined or timed async method.
#[test]
fn async_method_arguments_reuse_the_receiver() {
    fixture_prints("receiver", include_str!("fixtures/v0143/receiver.txt"));
}

/// Issue #1155: tails, extreme exponents, shifted samples and Complex.abs.
#[test]
fn extreme_values_keep_their_accuracy() {
    let expected = include_str!("fixtures/v0143/precision.txt");
    assert!(!expected.contains("BAD") && expected.contains("abs 20000 0\n"));
    fixture_prints("precision", expected);
}

/// Issue #1158: the native kernels return the bits of the portable loops.
#[test]
fn blocked_dense_kernels_keep_every_bit() {
    fixture_prints("dense", include_str!("fixtures/v0143/dense.txt"));
}

/// Issue #1161: operators, `a[(i, j)]` and the added functions of std.numpy.
#[test]
fn array_operators_and_functions() {
    fixture_prints("ndarray", include_str!("fixtures/v0143/ndarray.txt"));
}

/// With a Tensor, Stage 0 interprets the whole Core emitter, which takes
/// 25 seconds a target.
#[test]
fn tensors_convert_to_arrays_of_every_rank() {
    fixture_prints_with(
        "tensor_arrays",
        include_str!("fixtures/v0143/tensor_arrays.txt"),
        &[],
    );
}

#[test]
fn sparse_matrices_convert_to_dense_and_back() {
    fixture_prints(
        "sparse_dense",
        include_str!("fixtures/v0143/sparse_dense.txt"),
    );
}

/// Issue #1161: operators and `a[(i, j)]` stop the program when the shapes do
/// not fit. The functions and methods return `Err` for the same operands.
#[test]
fn array_operators_trap_on_a_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let cases = [
        (
            "(a + b).size",
            "NDArray [2, 3] + [2]: incompatible broadcast dimensions",
        ),
        (
            "(a - b).size",
            "NDArray [2, 3] - [2]: incompatible broadcast dimensions",
        ),
        (
            "(a * b).size",
            "NDArray [2, 3] * [2]: incompatible broadcast dimensions",
        ),
        (
            "(a / b).size",
            "NDArray [2, 3] / [2]: incompatible broadcast dimensions",
        ),
        (
            "(m + w).row_count()",
            "Matrix [2, 2] + [2, 3]: matrix shape mismatch",
        ),
        (
            "(m - w).row_count()",
            "Matrix [2, 2] - [2, 3]: matrix shape mismatch",
        ),
        (
            "(m * w).row_count()",
            "Matrix [2, 2] * [2, 3]: matrix shape mismatch",
        ),
        (
            "(m / w).row_count()",
            "Matrix [2, 2] / [2, 3]: matrix shape mismatch",
        ),
        (
            "a[(2, 0)]",
            "index (2, 0) is out of bounds for shape [2, 3]",
        ),
        (
            "a[(0, -1)]",
            "index (0, -1) is out of bounds for shape [2, 3]",
        ),
        (
            "b[(0, 1)]",
            "index (0, 1) needs an NDArray of rank 2, found shape [2]",
        ),
        (
            "m[(0, 2)]",
            "index (0, 2) is out of bounds for shape [2, 2]",
        ),
    ];
    let dir = dir.path();
    std::thread::scope(|scope| {
        // Each case is a program of its own. The later targets take a third.
        for (target, every) in [("interpreter", 1), ("native", 1), ("js", 3), ("wasm-gc", 3)] {
            scope.spawn(move || {
                for (i, (code, message)) in cases.iter().enumerate().step_by(every) {
                    let file = dir.join(format!("{target}{i}.shiki"));
                    let source = format!(
                        "import std.numpy as np\nimport std.linalg as la\nfn main() effects {{ Console }} {{\n  let a = np.linspace(0.0, 1.0, 6).unwrap().reshape([2, 3]).unwrap()\n  let b = np.linspace(0.0, 1.0, 2).unwrap()\n  let m = la.identity(2).unwrap()\n  let w = la.zeros(2, 3).unwrap()\n  println((np.add(a, b).is_err(), a.mul(b).is_err(), m.add(w).is_err()))\n  println({code})\n}}\n"
                    );
                    std::fs::write(&file, source).unwrap();
                    let output = shiki_command()
                        .args(["run", file.to_str().unwrap(), "--target", target])
                        .output()
                        .unwrap();
                    let error = String::from_utf8_lossy(&output.stderr);
                    assert!(!output.status.success(), "{code} {target}");
                    assert_eq!(output.stdout, b"(true, true, true)\n", "{code} {target}: {error}");
                    assert!(
                        error.contains("SHK-R012") && error.contains(message),
                        "{code} {target}: {error}"
                    );
                }
            });
        }
    });
}
