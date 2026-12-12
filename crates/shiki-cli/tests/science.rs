use serde_json::Value;
use std::{
    fs,
    process::{Command, Output},
};

fn sample(source: &str, target: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main.shiki");
    fs::write(&main, source).unwrap();
    Command::new(env!("CARGO_BIN_EXE_shiki"))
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
        b"25\n[2, 2]\nErr(wrong row count)\nErr(non-finite numeric cell)\n"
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
        for expr in ["a + a", "a.matmul(a)"] {
            let body = format!("fn main() {{ let a = Tensor[{dt}, 1, 1]([1.0]); let b = {expr} }}");
            let out = sample(&body, "gpu");
            assert_eq!(
                serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
                "SHK-B001"
            );
        }
    }
    for method in ["solve", "least_squares"] {
        let body = format!(
            "fn main() {{ let x = Tensor[F32,1,1]([1.0]).{method}(Tensor[F32,1]([1.0])) }}"
        );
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
    let out = sample("fn main(){let x=Tensor[F32,1]([1.0])\nlet y=x/x}", "gpu");
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
        "SHK-B001"
    );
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
        assert_eq!(d["code"], "SHK-B001");
        assert!(d["message"].as_str().unwrap().contains("SHADER_F64"));
        assert!(std::env::var_os("SHIKI_REQUIRE_GPU_F64").is_none(), "{d}");
        return;
    }
    assert_eq!(cpu.stdout, gpu.stdout);
}
