use serde_json::Value;
use std::{
    fs,
    process::{Command, Output},
};

fn sample(source: &str, target: &str) -> Output {
    sample_on(source, target, false)
}

fn sample_on(source: &str, target: &str, mask_f64: bool) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main.shiki");
    fs::write(&main, source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    if mask_f64 {
        command.env("SHIKI_GPU_DISABLE_F64", "1");
    }
    command
        .arg("run")
        .arg(&main)
        .args(["--target", target, "--format", "json"])
        .output()
        .unwrap()
}

fn compare(target: &str, seed: &str) {
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args([
            "science", "--seed", seed, "--target", target, "--format", "json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["backend"], target);
    assert_eq!(report["seed"], seed.parse::<u64>().unwrap());
    assert_eq!(report["passed"], true);
    assert!(report["maxAbsoluteError"].as_f64().unwrap() <= 1e-6);
}

#[test]
fn cpu_matches_reference_including_the_simd_tail() {
    for seed in ["0", "42", "18446744073709551615"] {
        compare("cpu", seed);
    }
}
#[test]
fn typed_product_transpose_and_numeric_csv() {
    let out = sample(
        include_str!("../../../examples/science.shiki"),
        "interpreter",
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"7.4 Watt\n[14, 32, 32, 77]\n3.5\n2,4\n6,8\n");
    let out = sample(
        r#"
fn main() effects { Console } {
  let distance = Quantity[F64, Meter](100.0)
  let speed: Quantity[F64, MeterPerSecond] = distance / Quantity[F64, Second](4.0)
  println(speed.value())
  let x = Tensor[F64, 2, 2]([1.0, 2.0, 3.0, 4.0])
  assert Tensor[F64, 2, 2].from_csv(x.to_csv()) == Ok(x)
  println(x.shape())
  println(Tensor[F64, 2, 2].from_csv("1,2"))
  println(Tensor[F64, 1, 1].from_csv("NaN"))
}
"#,
        "interpreter",
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        out.stdout,
        b"25\n[2, 2]\nErr(\"wrong row count\")\nErr(\"non-finite numeric cell\")\n"
    );
}
#[test]
fn complex_dimensions_and_constructor_errors_are_static() {
    for (body, code) in [
        ("let z = Complex(1, 2)", "SHK-T010"),
        (
            "let z = Complex(Quantity[F64, Ohm](1.0), Quantity[F64, Volt](1.0))",
            "SHK-T010",
        ),
        (
            "let z = Complex(1.0,2.0) + Complex(Quantity[F64, One](1.0),Quantity[F64, One](1.0))",
            "SHK-T010",
        ),
        (
            "let z = Quantity[F64, Volt](1.0) + Quantity[F64, Ohm](1.0)",
            "SHK-T010",
        ),
        (
            "let z = Quantity[F64, Meter ^ 32767 * Meter](1.0)",
            "SHK-T010",
        ),
        (
            "let z = Quantity[F64, Meter ^ 32767](1.0) * Quantity[F64, Meter](1.0)",
            "SHK-T010",
        ),
        ("let z = Quantity[F64, Meter].from_unknown(1.0)", "SHK-T010"),
        ("let z = Complex(1.0)", "SHK-T002"),
        ("let z = Complex(1.0, 2.0) < Complex(1.0, 3.0)", "SHK-T001"),
    ] {
        let out = sample(&format!("fn main() {{ {body} }}"), "interpreter");
        assert!(!out.status.success(), "{body}");
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
            code,
            "{body}"
        );
    }
}

#[test]
fn invalid_sizes_and_units_do_not_reach_a_kernel() {
    for (body, code) in [
        ("let x = Tensor[F64, 2]([1.0])", "SHK-T009"),
        ("let x = Tensor[F64, 65536, 65536]([])", "SHK-T009"),
        ("let x = Tensor[F64, 0]([])", "SHK-T009"),
        ("let x = Quantity[F64, Missing](2.0)", "SHK-T010"),
        ("let a = [1.0]\nlet x = Tensor[F64, 2](a)", "SHK-R008"),
        (
            "let x = Tensor[F32, 1]([1.0]) + Tensor[F64, 1]([1.0])",
            "SHK-T009",
        ),
    ] {
        let out = sample(&format!("fn main() {{ {body} }}"), "interpreter");
        assert!(!out.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
            code,
            "{body}"
        );
    }
}
#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter, including software Vulkan in CI"]
fn dispatches_wgsl_and_rejects_unsupported_operations() {
    compare("gpu", "42");
    for dt in ["F16", "BF16"] {
        for expr in [
            "a + a",
            "a.matmul(a)",
            "a.sqrt()",
            "a.row_sum()",
            "a.softmax()",
        ] {
            let body = format!("fn main() {{ let a = Tensor[{dt}, 1, 1]([1.0]); let b = {expr} }}");
            let out = sample(&body, "gpu");
            assert_eq!(
                serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
                "SHK-B001"
            );
        }
    }
    for method in [
        "solve(Tensor[F32,1]([1.0]))",
        "least_squares(Tensor[F32,1]([1.0]))",
        "inverse()",
        "determinant()",
        "lu()",
        "cholesky()",
        "eigh()",
        "svd()",
    ] {
        let body = format!("fn main() {{ let x = Tensor[F32,1,1]([1.0]).{method} }}");
        let out = sample(&body, "gpu");
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
            "SHK-B001"
        );
    }
    let out = sample(include_str!("../../../examples/kernel.shiki"), "gpu");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"[1.5, 4.5, 9.5]\n");
    let out = sample(
        "fn main(){let x=Tensor[F32,1]([1.0]); assert (x/x)==x}",
        "gpu",
    );
    assert!(out.status.success());
}
#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter, including software Vulkan in CI"]
fn local_generation_matches_cpu_with_dense_and_packed_weights() {
    let src = include_str!("../../../examples/gpu_inference.shiki");
    for target in ["interpreter", "gpu"] {
        let out = sample(src, target);
        assert!(
            out.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, "16\n式言語。\n式言語。\n".as_bytes());
    }
}

#[cfg(not(feature = "gpu"))]
#[test]
fn default_build_rejects_gpu_requests() {
    let out = sample(include_str!("../../../examples/kernel.shiki"), "gpu");
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
        "SHK-B001"
    );
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter, including software Vulkan in CI"]
fn matrix_and_reverse_products_match_cpu_across_workgroups() {
    for src in [
        include_str!("../../../examples/tensor_grad.shiki"),
        r#"fn main() effects { Console } {
          let v = (0..<34).map(fn(i: Int) { (i % 5).to_f64() }).collect()
          println(v.grad(fn(p: Array[F64]) {
            let a = Tensor[F32, 17, 2](p)
            a.matmul(a.transpose()).sum()
          }))
        }"#,
    ] {
        let cpu = sample(src, "interpreter");
        let gpu = sample(src, "gpu");
        for result in [&cpu, &gpu] {
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert!(!String::from_utf8_lossy(&result.stdout).contains("Err("));
        }
        assert_eq!(cpu.stdout, gpu.stdout);
    }
    // This increment disappears if either buffer or the accumulator is F32.
    let src = r#"fn main() effects { Console } {
        let a = Tensor[F64,1,2]([1.0000000002328306, -1.0])
        let b = Tensor[F64,2,1]([1.0, 1.0])
        println(a.matmul(b).sum())
        println(b.grad(fn(x: Tensor[F64,2,1]) { (a.matmul(x) + a.matmul(x)).sum() }))
        println(b.hvp(fn(x: Tensor[F64,2,1]) { x.matmul(x.transpose()).sum() }, b))
    }"#;
    let cpu = sample(src, "interpreter");
    assert!(cpu.status.success());
    let gpu = sample(src, "gpu");
    if !gpu.status.success() {
        let d: Value = serde_json::from_slice(&gpu.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B002");
        assert!(d["message"].as_str().unwrap().contains("SHADER_F64"));
        assert!(std::env::var_os("SHIKI_REQUIRE_GPU_F64").is_none(), "{d}");
        return;
    }
    assert_eq!(cpu.stdout, gpu.stdout);
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter, including software Vulkan in CI"]
fn tensor_layers_and_gradients_agree_with_cpu() {
    let program = r#"fn main() effects { Console } {
        let x=Tensor[F64,2,3]([0.1,0.25,1.0000000002328306,0.5,1.7,0.75])
        let d=Tensor[F64,2,3]([1.0,-2.0,1.0,0.0,1.0,-1.0])
        println((d/x).data())
        println(d.relu().data())
        println(x.sqrt().data())
        println(d.tanh().data())
        println(x.exp().data())
        let a=Tensor[F64,2,3]([1000.0,1001.0,1001.0,-1000.0,-1001.0,-1010.0])
        println(a.softmax().data())
        let peaks=a.grad(fn(t:Tensor[F64,2,3]){t.max()+t.row_max().sum()})
        assert !peaks.is_err()
        println(peaks.unwrap_or(a).data())
        let f=fn(v:Tensor[F64,2,3]) {
          let p=(v.exp()/v.sqrt()).softmax()
          (p*(v.tanh()+d).relu()).row_sum().mean()+v.row_max().sum()+v.row_mean().max()
        }
        let g=fn(v:Tensor[F64,2,3]) {
          let grad=v.grad(f)
          assert !grad.is_err()
          grad.unwrap_or(v)
        }
        println(g(x).data())
        let hv=x.hvp(f,d)
        let nested=x.grad(fn(v:Tensor[F64,2,3]){(g(v)*d).sum()})
        assert !hv.is_err() && !nested.is_err()
        println(hv.unwrap_or(d).data())
        println(nested.unwrap_or(x).data())
        let big = Tensor[F64,3,131]((0..<393).map(fn(i:Int){(i%11).to_f64()-20.0}).collect())
        println(big.row_sum().data())
        println(big.row_mean().data())
        println(big.row_max().data())
        println([big.sum(),big.mean(),big.max()])
        println(big.softmax().data())
    }"#;
    for (dtype, tol) in [("F32", 5e-5), ("F64", 1e-11)] {
        let src = program.replace("Tensor[F64", &format!("Tensor[{dtype}"));
        let cpu = sample(&src, "interpreter");
        let gpu = sample(&src, "gpu");
        assert!(
            cpu.status.success(),
            "{}",
            String::from_utf8_lossy(&cpu.stderr)
        );
        if !gpu.status.success()
            && dtype == "F64"
            && std::env::var_os("SHIKI_REQUIRE_GPU_F64").is_none()
        {
            let d: Value = serde_json::from_slice(&gpu.stderr).unwrap();
            assert_eq!(d["code"], "SHK-B002");
            assert!(d["message"].as_str().unwrap().contains("SHADER_F64"));
            continue;
        }
        assert!(
            gpu.status.success(),
            "{}",
            String::from_utf8_lossy(&gpu.stderr)
        );
        let parse = |out: Output| {
            String::from_utf8(out.stdout)
                .unwrap()
                .lines()
                .map(|s| serde_json::from_str::<Vec<f64>>(s).unwrap())
                .collect::<Vec<_>>()
        };
        let (cpu, gpu) = (parse(cpu), parse(gpu));
        assert_eq!(cpu.len(), 15);
        assert_eq!(cpu.len(), gpu.len());
        for (row, (a, b)) in cpu.iter().zip(&gpu).enumerate() {
            assert_eq!(a.len(), b.len());
            for (x, y) in a.iter().zip(b) {
                assert!(
                    (x - y).abs() <= tol * (1. + x.abs()),
                    "{dtype} row {row}: {x} vs {y}"
                );
            }
        }
    }
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter, including software Vulkan in CI"]
fn tensor_layers_refuse_an_adapter_without_shader_f64() {
    for expr in [
        "x/x",
        "x.relu()",
        "x.tanh()",
        "x.exp()",
        "x.sqrt()",
        "x.row_sum()",
        "x.max()",
        "x.softmax()",
    ] {
        let src = format!("fn main() {{ let x=Tensor[F64,1,1]([1.0]); let y={expr} }}");
        let out = sample_on(&src, "gpu", true);
        assert!(!out.status.success(), "{expr}");
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B002");
        assert!(d["message"].as_str().unwrap().contains("SHADER_F64"), "{d}");
    }
    assert!(
        sample_on(
            "fn main(){let x=Tensor[F32,1]([1.0]); assert x.softmax()==x}",
            "gpu",
            true
        )
        .status
        .success()
    );
}

/// The same numerical assertions run under `shiki test` and in the emitted
/// program. SHIKI_STAGE2_BIN selects a separate Stage 2 during bootstrap.
#[test]
fn numerical_standard_modules() {
    let dir = tempfile::tempdir().unwrap();
    for (module, api) in [
        ("special", "fermi_dirac"),
        ("fft", "kramers_kronig"),
        ("integrate", "lebedev_grid"),
        ("autodiff", "sparse_jacobian"),
    ] {
        let source = format!(
            "{}/../../tests/science/{module}.shiki",
            env!("CARGO_MANIFEST_DIR")
        );
        let run = |args: &[&str]| {
            let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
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
        let seed = std::ffi::OsString::from(env!("CARGO_BIN_EXE_shiki"));
        if name == "operations" {
            // Source maps must use the same expanded prelude as the Core spans.
            let dir = tempfile::tempdir().unwrap();
            let module = dir.path().join("tensor.mjs");
            let built = Command::new(&seed)
                .env("SHIKI_FRONTEND", "stage0")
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
            // JIT and WasmGC only expose the Core pipeline.
            for target in ["interpreter", "native", "js", "wasm"] {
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
                if compiler == &seed {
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

#[test]
fn dependencies_share_bundled_types_and_byte_statics() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (name, dependencies) in [
        ("app", "[dependencies]\ncorelib = { path = \"../corelib\" }"),
        ("corelib", ""),
    ] {
        fs::create_dir_all(root.join(name).join("src")).unwrap();
        fs::write(
            root.join(name).join("shiki.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n{dependencies}\n"),
        ).unwrap();
    }
    fs::write(
        root.join("corelib/src/lib.shiki"),
        r#"import std.csv
import std.bytes
pub fn settings() -> csv.Options { csv.options() }
pub fn buffer(b: bytes.Bytes) -> bytes.ByteBuf { bytes.ByteBuf.from_bytes(b) }
"#,
    )
    .unwrap();
    fs::write(
        root.join("app/src/main.shiki"),
        r#"import corelib
import std.csv
import std.bytes
fn main() {
  let options: csv.Options = corelib.settings()
  assert options == csv.options()
  let b = bytes.from_array([65]).unwrap()
  assert corelib.buffer(b).to_bytes() == b
  assert Bytes.from_utf8([]) == Ok("")
}
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(root)
        .args(["run", "app", "--frontend", "stage0", "--no-cache"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn scientific_image_filters_and_indexed_geometry() {
    let output = sample(
        r#"import std.signal
import std.geometry as g
import std.ml
fn main() -> Result[Unit, String] {
  let mask = [true, false, false, true]
  assert signal.connected_components2d(mask, 2, 2, false)?.labels == [1, 0, 0, 2]
  assert signal.connected_components2d(mask, 2, 2, true)?.areas == [2]
  assert signal.connected_components2d(mask, 1, 2, true).is_err()
  assert signal.median_filter2d([1.0, 9.0, 2.0], 1, 3, 1, 3)? == [1.0, 2.0, 2.0]
  assert signal.median_filter2d([1.0], 1, 1, 2, 3).is_err()
  let blurred = signal.gaussian_filter2d([1.0, 0.0, 0.0, 1.0], 2, 2, 0.5, 1.0, 3.0)?
  assert blurred[0] > blurred[1] && (blurred[0] + blurred[1] - 1.0).abs() < 1e-12
  let points = [g.vec2(0.0, 1.0), g.vec2(0.0, 0.0), g.vec2(1.0, 0.0), g.vec2(0.0, 0.0)]
  assert g.convex_hull_2d(points) == [1, 2, 0]
  assert g.convex_hull(points) == [points[1], points[2], points[0]]
  let scaler = ml.fit_scaler([[1.0, 5.0], [5.0, 5.0]], ml.Standard)?
  assert scaler.centers() == [3.0, 5.0] && scaler.scales() == [2.0, 1.0]
  Ok(())
}"#,
        "interpreter",
    );
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
