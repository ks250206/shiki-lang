use shiki_interpreter::check;
use shiki_syntax::{format_source, load};

const EXAMPLE: &str = include_str!("../../../examples/gpu_inference.shiki");
const OUTPUT: &str = "16\n式言語。\n式言語。\n";

fn run(src: &str) -> String {
    let program = load(src, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    let mut output = vec![];
    checked.run(&mut output).unwrap();
    String::from_utf8(output).unwrap()
}

#[test]
fn example_and_portable_lowering() {
    assert_eq!(format_source(EXAMPLE).unwrap(), EXAMPLE);
    assert_eq!(run(EXAMPLE), OUTPUT);
    let program = load(EXAMPLE, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    assert!(checked.runtime_features().is_empty());
    assert!(
        checked
            .lower()
            .unwrap()
            .contains("standard::inference::call")
    );
}

fn tiny() -> String {
    let bytes = include_bytes!("../../../examples/inference/tiny.safetensors");
    format!(
        r#"
import std.ai as ai
import std.safetensors as st
fn main() -> Result[Unit, String] effects {{ Console }} {{
  let vocab = ai.tokenizer(["式","言語","。","！"])?
  let bytes = {bytes:?}
  let e = st.load_as(bytes,"embedding","F32",[4,2])?
  let p = st.load_as(bytes,"output","F32",[2,4])?
  let model = ai.model(vocab,e,p)?
  let q = ai.quantize(model)?
  assert ai.packed_bytes(q) == 16
  assert q.embedding_scale == 1.0 / 127.0 && q.projection_scale == 2.0 / 127.0
  assert ai.infer(model,[0])? == 1 && ai.infer_quantized(q,[0])? == 1
  assert ai.generate(model,"式",2)? == "言語。"
  assert ai.generate_quantized(q,"式",2)? == "言語。"
  assert ai.generate_quantized(q,"",1).is_err()
  assert ai.generate_quantized(q,"?",1).is_err()
  assert ai.generate_quantized(q,"式",129).is_err()
  assert ai.infer_quantized(q,[]).is_err() && ai.infer_quantized(q,[4]).is_err()
  println(ai.logits(model,[0,1])?)
  println(ai.quantized_logits(q,[0,1])?)
  Ok(())
}}
"#
    )
}

fn rows(output: &str) -> Vec<Vec<f64>> {
    output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn quantized_scores_track_the_existing_safetensors_model() {
    let scores = rows(&run(&tiny()));
    assert_eq!(scores.len(), 2);
    let a = 1.0 / (1.0 + (1.0 / 2.0_f64.sqrt()).exp());
    let b = 1.0 - a;
    for (i, expected) in [-a, 2.0 * a - b, 2.0 * b, 0.0].into_iter().enumerate() {
        assert!((scores[0][i] - expected).abs() < 1e-12);
        assert!((scores[1][i] - expected).abs() < 0.008);
    }
    // The projection's -1 rounds to -64 * 2/127. This must not reuse
    // the original full precision weights.
    assert!((scores[1][0] + a * 128.0 / 127.0).abs() < 1e-12);
    assert_ne!(scores[0][0], scores[1][0]);
}

#[test]
fn symmetric_rounding_zero_weights_and_ties() {
    run(r#"
import std.ai as ai
import std.numpy as np
fn verify() -> Result[Bool, String] {
  let (words, scale) = Ai.quantize_i8([127.0,-127.0,0.5,-0.5,1.0])?
  assert scale == 1.0 && words == [0xff01817f,1]
  let e = np.array([0.0,0.0,0.0],[3,1])?
  let p = np.array([0.0,0.0,0.0],[1,3])?
  let m = ai.model(ai.tokenizer(["a","b","c"])?,e,p)?
  let q = ai.quantize(m)?
  assert q.embedding_scale == 1.0 && q.projection_scale == 1.0
  assert ai.packed_bytes(q) == 8
  assert ai.infer_quantized(q,[2,1])? == 0
  assert ai.quantized_logits(q,[1])? == [0.0,0.0,0.0]
  Ok(true)
}
fn main() { assert verify().unwrap_or(false) }
"#);
}

const MALFORMED: &str = r#"
fn main() {
  assert Ai.quantize_i8([]).is_err()
  assert Ai.quantize_i8([(-1.0).sqrt()]).is_err()
  assert Ai.logits([],[],0,0,[]).is_err()
  assert Ai.logits([1.0],[1.0],1025,1,[0]).is_err()
  assert Ai.logits([1.0],[1.0],1,257,[0]).is_err()
  assert Ai.logits([1.0],[1.0],1024,256,[0]).is_err()
  assert Ai.logits([1.0],[1.0],2,1,[0]).is_err()
  assert Ai.logits([1.0],[1.0],1,1,[-1]).is_err()
  assert Ai.logits([1.0],[1.0],1,1,[1]).is_err()
  assert Ai.logits([1.0],[1.0],1,1,(0..<129).map(fn(i: Int) { 0 }).collect()).is_err()
  assert Ai.logits([1.0],[(-1.0).sqrt()],1,1,[0]).is_err()
  assert Ai.logits([1.0e300],[1.0],1,1,[0]).is_err()
  assert Ai.logits_i8([1],[1],1,1,[0],0.0,1.0).is_err()
  assert Ai.logits_i8([1],[1],1,1,[0],1.0,-1.0).is_err()
  assert Ai.logits_i8([1],[1],1,1,[0],1.0,(-1.0).sqrt()).is_err()
  assert Ai.logits_i8([1],[],1,1,[0],1.0,1.0).is_err()
  assert Ai.logits_i8([1],[-1],1,1,[0],1.0,1.0).is_err()
  assert Ai.logits_i8([0x100000000],[1],1,1,[0],1.0,1.0).is_err()
  assert Ai.logits_i8([0x80],[1],1,1,[0],1.0,1.0).is_err()
  assert Ai.logits_i8([1],[0x100],1,1,[0],1.0,1.0).is_err()
}
"#;

#[test]
fn low_level_inputs_are_validated_independently_of_model_construction() {
    run(MALFORMED);
}

#[test]
fn model_types_prevent_swapping_dense_and_packed_inputs() {
    for (body, code) in [
        (
            "fn f(q: ai.QuantizedModel) { ai.infer(q, [0]); }",
            "SHK-T001",
        ),
        (
            "fn f(m: ai.Model) { ai.quantized_logits(m, [0]); }",
            "SHK-T001",
        ),
        ("fn f(q: ai.QuantizedModel) { q.embeddings; }", "SHK-N004"),
        ("fn f() { Ai.quantize_i8([1]); }", "SHK-T001"),
    ] {
        let src = format!("import std.ai as ai\n{body}");
        let program = load(&src, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
        let err = check(&program).err().unwrap();
        assert_eq!(err.code, code, "{body}: {err:?}");
    }
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter, including software Vulkan in CI"]
fn wgsl_attention_and_projection_match_cpu_dense_and_packed() {
    // Nonmultiples of four and more than 128 channels and tokens exercise
    // independent word padding, signed extraction and the second lane pass.
    let wide = r#"
fn main() -> Result[Unit, String] effects { Console } {
  let n = 131
  let w = 129
  let e = (0..<(n*w)).map(fn(i: Int) { ((i * 11 + 3) % 17 - 8).to_f64() / 16.0 }).collect()
  let p = (0..<(n*w)).map(fn(i: Int) { ((i * 7) % 13 - 6).to_f64() / 9.0 }).collect()
  let ids = (0..<128).map(fn(i: Int) { (i * 7 + 4) % n }).collect()
  let (qe, es) = Ai.quantize_i8(e)?
  let (qp, ps) = Ai.quantize_i8(p)?
  println(Ai.logits(e,p,n,w,ids)?)
  println(Ai.logits_i8(qe,qp,n,w,ids,es,ps)?)
  Ok(())
}
"#;
    let inputs = [tiny(), wide.to_string()];
    let cpu: Vec<_> = inputs.iter().map(|s| rows(&run(s))).collect();
    shiki_interpreter::gpu::with_device(|adapter| {
        eprintln!("adapter: {adapter}");
        assert_eq!(run(EXAMPLE), OUTPUT);
        run(MALFORMED);
        run(r#"
fn verify() -> Result[Bool,String] {
  // Verify F32 rounding on the device and no silent CPU retry on failure.
  assert Ai.logits([1.0],[1.0000000001],1,1,[0])? == [1.0]
  assert Ai.logits([1.0e30],[1.0],1,1,[0]).is_err()
  assert Ai.logits_i8([1],[1],1,1,[0],1.0e-60,1.0).is_err()
  Ok(true)
}
fn main() { assert verify().unwrap_or(false) }
"#);
        for (source, expected) in inputs.iter().zip(cpu) {
            let actual = rows(&run(source));
            assert_eq!(expected.len(), 2);
            assert_eq!(actual.len(), 2);
            for (a, b) in actual.iter().zip(expected) {
                assert_eq!(a.len(), b.len());
                let max = a
                    .iter()
                    .zip(b)
                    .map(|(x, y)| (x - y).abs())
                    .fold(0.0_f64, f64::max);
                eprintln!("{} logits, maximum absolute error {max:e}", a.len());
                assert!(max < 1e-5);
            }
        }
    })
    .unwrap();
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter, including software Vulkan in CI"]
fn projected_multi_head_matches_host_for_each_mask() {
    let src = r#"
import std.ai
import std.numpy as np
fn main() -> Result[Unit,String] effects { Console } {
  let x = np.array([1.0,2.0,0.0,-1.0,0.5,0.25,1.0,1.0,1.0,2.0,5.0,4.0],[3,4])?
  for mask in [false,true] {
    println(np.values(ai.multi_head(x,x,x,2,mask)?))
  }
  assert Ai.multi_head([],[],[],3,4,2,true).is_err()
  assert ai.multi_head(x,x,x,0,false).is_err()
  Ok(())
}"#;
    let cpu = rows(&run(src));
    shiki_interpreter::gpu::with_device(|_| {
        let gpu = rows(&run(src));
        assert_eq!(gpu.len(), 2);
        for (a, b) in cpu.iter().zip(&gpu) {
            assert_eq!(b.len(), 12);
            for (x, y) in a.iter().zip(b) {
                assert!((x - y).abs() < 2e-5);
            }
        }
    })
    .unwrap();
}

#[cfg(feature = "gpu")]
#[test]
fn shared_catalogue_validates_and_auto_layout_matches_web_bindings() {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };
    let catalogue = shiki_interpreter::wgsl::catalogue();
    assert_eq!(catalogue.len(), 58);
    for (name, source) in catalogue {
        let module = wgsl::parse_str(source).unwrap_or_else(|e| panic!("{name}: {e}"));
        let info = Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(module.entry_points.len(), 1);
        assert_eq!(module.entry_points[0].name, "kernel");
        let entry = info.get_entry_point(0);
        let mut bindings = Vec::new();
        for (id, global) in module.global_variables.iter() {
            if let Some(binding) = &global.binding
                && !entry[id].is_empty()
            {
                assert_eq!(binding.group, 0);
                bindings.push(binding.binding);
            }
        }
        let op = name.rsplit('.').next().unwrap();
        let binary = matches!(
            op,
            "Matmul"
                | "AddBias"
                | "AddRelu"
                | "AddTanh"
                | "Add"
                | "Sub"
                | "Mul"
                | "RowMul"
                | "Div"
                | "SoftmaxGrad"
                | "Attention"
                | "Inference"
        );
        assert_eq!(
            bindings,
            if op.starts_with("MatmulBias") || op.starts_with("MulAdd") {
                vec![0, 1, 2, 3]
            } else if binary {
                vec![0, 1, 2]
            } else {
                vec![0, 2]
            },
            "{name}"
        );
    }
}

#[cfg(feature = "gpu")]
fn executable(src: &str, disable: &str) -> shiki_interpreter::ir::Executable {
    use shiki_interpreter::ir;
    let ast = shiki_syntax::parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut core = ir::lower_checked_to_core(&checked).unwrap();
    let config = ir::opt::OptConfig::from_disable_list(disable).unwrap();
    let verified = ir::opt::verify_gpu(&mut core, &config).unwrap();
    ir::compile_with_config(&verified, &config).unwrap()
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter, including software Vulkan in CI"]
fn resident_fusion_observation_and_shared_inputs() {
    use shiki_interpreter::gpu::{telemetry, with_device};
    let source = r#"
fn layer() -> Tensor[F32, 2, 2] {
  let x = Tensor[F32, 2, 2]([1.0, -2.0, 3.0, 4.0])
  let w = Tensor[F32, 2, 2]([1.0, 0.0, 0.0, 1.0])
  let bias = Tensor[F32, 2]([1.0, -1.0])
  let z = x.matmul(w).add_bias(bias).relu()
  let y = (z * w + x).relu()
  (y + w).tanh()
}
"#;
    let fused = executable(source, "");
    let plain = executable(source, "tensor_fusion");
    with_device(|_| {
        let entry = fused.function("layer").unwrap();
        let result = fused.call_shown(entry, &[]).unwrap();
        let stats = telemetry();
        assert_eq!(stats.host_to_device_uploads, 3, "{stats:?}");
        assert_eq!(stats.device_to_host_readbacks, 1);
        assert_eq!(stats.kernel_dispatches, 3);
        assert_eq!(stats.pipeline_compilations, 3);
        assert_eq!(stats.live_device_buffers, 0);
        assert_eq!(fused.call_shown(entry, &[]).unwrap(), result);
        assert_eq!(telemetry().pipeline_compilations, 3);
        assert_eq!(
            plain
                .call_shown(plain.function("layer").unwrap(), &[])
                .unwrap(),
            result
        );
        assert_eq!(telemetry().kernel_dispatches, 14);
        assert_eq!(telemetry().device_to_host_readbacks, 3);
        assert_eq!(telemetry().live_device_buffers, 0);
        let s = r#"fn main() effects { Console } {
  let x = Tensor[F32, 2]([1.0, -2.0])
  let y = (x + x).relu()
  let z = y
  println(y.shape())
  println(y.data())
  println(z)
  println(y == Tensor[F32, 2]([2.0, 0.0]))
  println(x.data())
}"#;
        let before = telemetry();
        let out = run(s);
        assert!(out.contains("true") && out.ends_with("[1, -2]\n"), "{out}");
        assert_eq!(
            telemetry().device_to_host_readbacks - before.device_to_host_readbacks,
            1
        );
        assert_eq!(telemetry().live_device_buffers, 0);
    })
    .unwrap()
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter, including software Vulkan in CI"]
fn training_and_trap_release_every_buffer() {
    use shiki_interpreter::gpu::{telemetry, with_device};
    let train = executable(
        r#"
fn loss(p: Tensor[F32, 2, 2]) -> F64 {
  let b = Tensor[F32, 2]([1.0, -1.0])
  let y = p.matmul(p).add_bias(b).relu()
  (y * y).sum()
}
fn step() -> Result[Tensor[F32, 2, 2], String] {
  let p = Tensor[F32, 2, 2]([1.0, 0.0, 0.0, 1.0])
  p.grad(loss)
}
fn fail(i: Int) -> F64 {
  let p = Tensor[F32, 2]([1.0, 2.0])
  let y = p.relu()
  let n = 1 / i
  if n > 0 { y.sum() } else { 0.0 }
}
"#,
        "",
    );
    let step = train.function("step").unwrap();
    let fail = train.function("fail").unwrap();
    let reference = train.call_shown(step, &[]).unwrap();
    assert!(reference.starts_with("Ok("), "{reference}");
    with_device(|_| {
        for i in 0..210 {
            assert_eq!(train.call_shown(step, &[]).unwrap(), reference);
            assert_eq!(telemetry().live_device_buffers, 0, "iteration {i}");
            assert!(
                train
                    .call(fail, &[shiki_interpreter::ir::Literal::Int(0)])
                    .is_err()
            );
            assert_eq!(telemetry().live_device_buffers, 0, "trap {i}");
        }
        assert!(telemetry().kernel_dispatches >= 420);
        assert!(telemetry().pipeline_compilations < 20);
    })
    .unwrap()
}

#[cfg(feature = "gpu")]
#[test]
fn gpu_rewrites_preserve_cpu_results_and_shared_producers() {
    let source = ROUNDING_CASES;
    for dtype in ["F32", "F64"] {
        let src = source.replace("F32", dtype);
        let fused = executable(&src, "");
        let plain = executable(&src, "fusion");
        for name in ["shared", "dense", "rounded"] {
            let actual = fused
                .call_shown(fused.function(name).unwrap(), &[])
                .unwrap();
            let expected = plain
                .call_shown(plain.function(name).unwrap(), &[])
                .unwrap();
            assert_eq!(actual, expected, "{dtype} {name}");
        }
    }
}

#[cfg(feature = "gpu")]
const ROUNDING_CASES: &str = r#"
fn shared() -> Tensor[F32, 2] {
  let a = Tensor[F32, 2]([1.0, -2.0])
  let b = a * a
  let c = b + a
  c.relu() + b
}
fn dense() -> Tensor[F32, 2, 2] {
  let a = Tensor[F32, 2, 2]([1.0, 2.0, 3.0, -4.0])
  let b = Tensor[F32, 2]([1.0, -1.0])
  a.matmul(a).add_bias(b).tanh()
}
fn rounded() -> Tensor[F32, 1] {
  let a = Tensor[F32, 1]([1.0000001192092896])
  let c = Tensor[F32, 1]([-1.000000238418579])
  a * a + c
}
"#;

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter, including software Vulkan in CI"]
fn fused_product_rounds_before_addition_on_device() {
    shiki_interpreter::gpu::with_device(|_| {
        for dtype in ["F32", "F64"] {
            if dtype == "F64" && std::env::var_os("SHIKI_REQUIRE_GPU_F64").is_none() {
                continue;
            }
            let src = ROUNDING_CASES.replace("F32", dtype);
            let fused = executable(&src, "");
            let plain = executable(&src, "tensor_fusion");
            for name in ["rounded", "dense", "shared"] {
                let actual = fused
                    .call_shown(fused.function(name).unwrap(), &[])
                    .unwrap();
                let expected = plain
                    .call_shown(plain.function(name).unwrap(), &[])
                    .unwrap();
                assert_eq!(actual, expected, "{dtype} {name}");
            }
        }
    })
    .unwrap()
}

/// 1 + 2^-24 lies midway between two F32 values, so a device that receives
/// the scalar as F32 sees 1. ADR 0145 keeps an operation with a scalar, and
/// so its derivatives, in F64 on the host.
#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter, including software Vulkan in CI"]
fn scalar_operands_stay_f64_while_a_gpu_is_active() {
    use shiki_interpreter::gpu::{telemetry, with_device};
    let source = r#"
fn x() -> Tensor[F32, 1] { Tensor[F32, 1]([1.0]) }
fn s() -> F64 { 1.000000059604644775390625 }
fn minus() -> Array[F64] { (x() - s()).data() }
fn plus() -> Array[F64] { (s() + Tensor[F32, 1]([-1.0])).data() }
fn over() -> Array[F64] { (x() / s()).data() }
fn times() -> Array[F64] { (s() * Tensor[F32, 1]([1.5])).data() }

fn loss(x: Tensor[F32, 1]) -> F64 {
  let y = x - 1.000000059604644775390625
  (y * y).sum()
}
fn primal() -> F64 { loss(x()) }
fn gradient() -> Result[(F64, Tensor[F32, 1]), String] { x().value_and_grad(loss) }
fn hessian() -> Result[Tensor[F32, 1], String] { x().hvp(loss, x()) }

fn of_scalar(t: F64) -> F64 {
  let y = Tensor[F32, 1]([1.0]) - t
  (y * y).sum()
}
fn scalar_gradient() -> Result[(F64, F64), String] { s().value_and_grad(of_scalar) }
fn scalar_hessian() -> Result[F64, String] { s().second_derivative(of_scalar) }

fn quotient(x: Tensor[F32, 1]) -> F64 { (x / 1.000000059604644775390625).sum() }
fn squares(x: Tensor[F32, 1]) -> F64 {
  let y = x / 1.000000059604644775390625
  (y * y).sum()
}
fn slope() -> Result[Tensor[F32, 1], String] { x().grad(quotient) }
fn slope_tangent() -> Result[Tensor[F32, 1], String] { x().hvp(squares, x()) }
"#;
    let code = executable(source, "");
    let call = |name: &str| code.call_shown(code.function(name).unwrap(), &[]).unwrap();
    let cases = [
        ("minus", "[-0.00000005960464477539063]"),
        ("plus", "[0.00000005960464477539063]"),
        ("over", "[0.9999999403953552]"),
        ("times", "[1.5000001192092896]"),
        // loss = 2^-48, gradient = -2^-23 and Hessian = 2.
        ("primal", "0.000000000000003552713678800501"),
        (
            "gradient",
            "Ok((0.000000000000003552713678800501, Tensor[F32, 1] [-1.1920929e-7]))",
        ),
        ("hessian", "Ok(Tensor[F32, 1] [2.0])"),
        (
            "scalar_gradient",
            "Ok((0.000000000000003552713678800501, 0.00000011920928955078125))",
        ),
        ("scalar_hessian", "Ok(2)"),
        // 1/s is not 1 in F32 either, so a rounded scalar would show here.
        ("slope", "Ok(Tensor[F32, 1] [0.99999994])"),
        ("slope_tangent", "Ok(Tensor[F32, 1] [1.9999998])"),
    ];
    let show = || cases.map(|(name, _)| (name, call(name)));
    let expected = cases.map(|(name, value)| (name, value.to_owned()));
    assert_eq!(show(), expected, "host");
    with_device(|_| {
        assert_eq!(show(), expected, "device");
        // The tensor-tensor product and the sum still run on the device.
        let before = telemetry().kernel_dispatches;
        for name in ["minus", "plus", "over", "times"] {
            call(name);
        }
        assert_eq!(telemetry().kernel_dispatches, before);
        call("primal");
        assert_eq!(telemetry().kernel_dispatches, before + 2);
    })
    .unwrap()
}
