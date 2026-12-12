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
