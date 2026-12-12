use shiki_interpreter::check;
use shiki_syntax::{format_source, load};
use std::io::ErrorKind;

fn run(source: &str) -> String {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    String::from_utf8(out).unwrap()
}

const EXAMPLE: &str = include_str!("../../../examples/cnn.shiki");

#[test]
fn learns_on_40_noisy_strokes_and_generalizes_to_20_unseen_images() {
    assert_eq!(format_source(EXAMPLE).unwrap(), EXAMPLE);
    // The example asserts at least 95% accuracy and compares all logits
    // before and after a complete Safetensors round trip.
    assert_eq!(run(EXAMPLE), "1\n");
}

#[test]
fn layers_and_cross_entropy_match_known_values() {
    run(r#"
import std.nn
fn main() -> Result[Unit,String] {
  let x = nn.batch([1,1,3,3],[1.0,2.0,3.0,4.0,5.0,6.0,7.0,8.0,9.0])?
  let y = nn.conv2d(x,[1.0,2.0,3.0,4.0],[1.0],2,1,0)?
  assert y.shape == [1,1,2,2] && y.values == [38.0,48.0,68.0,78.0]
  assert nn.max_pool2d(y,2,1)?.values == [78.0]
  assert nn.avg_pool2d(y,2,1)?.values == [58.0]
  let logits = nn.flatten(y)?
  assert logits.shape == [1,4] && logits.values == y.values
  let z = nn.batch([2,2],[1000.0,-1000.0,-2.0,-2.0])?
  assert nn.relu(z)?.values == [1000.0,0.0,0.0,0.0]
  assert nn.softmax(z)?.values == [1.0,0.0,0.5,0.5]
  assert nn.cross_entropy_gradient(z,[1,0])?.values == [0.5,-0.5,-0.25,0.25]
  assert (nn.cross_entropy(z,[1,0])? - (2000.0 + 2.0.ln()) * 0.5).abs() < 1.0e-10
  let reversed = nn.select(nn.dataset(z,[0,1])?,[1,0])?
  assert reversed.labels == [1,0] && reversed.inputs.values == [-2.0,-2.0,1000.0,-1000.0]
  Ok(())
}
"#);
}

#[test]
fn gradient_matches_central_differences_for_every_weight_and_pixel() {
    run(r#"
import std.nn
fn loss(m: nn.Model, w: Array[F64], x: Array[F64]) -> Result[F64,String] {
  let net = nn.from_weights(m.input, m.layers, w, m.limit)?
  let batch = nn.batch([2,1,4,4], x)?
  nn.cross_entropy(nn.forward(net, batch)?, [1,0])
}
fn main() -> Result[Unit,String] {
  let m = nn.sequential([1,4,4], [nn.Conv2d(2,2,1,1),nn.Tanh,nn.MaxPool2d(2,2),
      nn.AvgPool2d(2,1),nn.Flatten,nn.Linear(3)], 931)?
  let values = nn.uniform(237,32)?
  let x = nn.batch([2,1,4,4],values)?
  let g = nn.backward(m,x,[1,0])?
  let eps = 1.0e-5
  for i in 0..<m.weights.len() {
    let mut w = m.weights
    w[i] += eps
    let plus = loss(m,w,values)?
    w[i] -= 2.0 * eps
    let minus = loss(m,w,values)?
    assert ((plus - minus) / (2.0 * eps) - g.weights[i]).abs() < 1.0e-7
  }
  for i in 0..<values.len() {
    let mut v = values
    v[i] += eps
    let plus = loss(m,m.weights,v)?
    v[i] -= 2.0 * eps
    let minus = loss(m,m.weights,v)?
    assert ((plus - minus) / (2.0 * eps) - g.input.values[i]).abs() < 1.0e-7
  }
  Ok(())
}
"#);
}

#[test]
fn batch_normalization_gradients_and_shuffle_are_reproducible() {
    run(r#"
import std.nn
fn main() -> Result[Unit,String] {
  let model = nn.sequential([2,2,2],[nn.BatchNorm2d,nn.Sigmoid,nn.Flatten,nn.Linear(2)],9)?
  let pixels = nn.uniform(727,40)?
  let labels = [0,1,0,1,0]
  let x = nn.batch([5,2,2,2],pixels)?
  let data = nn.dataset(x,labels)?
  let g = nn.backward(model,x,labels)?
  let eps = 1.0e-5
  for i in 0..<pixels.len() {
    let mut z = pixels
    z[i] += eps
    let plus = nn.backward(model,nn.batch(x.shape,z)?,labels)?.loss
    z[i] -= 2.0 * eps
    let minus = nn.backward(model,nn.batch(x.shape,z)?,labels)?.loss
    assert ((plus - minus) / (2.0 * eps) - g.input.values[i]).abs() < 1.0e-7
  }
  let a = nn.train(model,data,data,2,3,42,0.05)?
  let b = nn.train(model,data,data,2,3,42,0.05)?
  let c = nn.train(model,data,data,2,3,43,0.05)?
  assert a == b && a != c && a.loss.len() == 3
  assert a.model.weights[4] != 0.0 && a.model.weights[6] != 1.0
  Ok(())
}
"#);
}

#[test]
fn single_channel_layout_and_augmentation_preserve_image_axes() {
    run(r#"
import std.image as im
fn main() -> Result[Unit,String] {
  let source = im.rgb(2,1,[255,0,0,0,255,0])?
  let gray = im.gray1(source)?
  assert gray.width == 2 && gray.height == 1 && gray.pixels == [54,182]
  assert im.gray(source)?.pixels == [54,54,54,182,182,182]
  let flipped = im.flip_horizontal(source)?
  assert flipped.pixels == [0,255,0,255,0,0]
  let rotated = im.rotate90(flipped)?
  assert rotated.width == 1 && rotated.height == 2
  assert im.flip_vertical(rotated)?.pixels == source.pixels
  assert im.crop(rotated,0,1,1,1)?.pixels == [255,0,0]
  let batch = im.nchw([source,flipped],false,12)?
  assert batch.shape == [2,3,1,2]
  assert batch.values == [1.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0,1.0,0.0,0.0,0.0]
  let pixels = im.nhwc([source,flipped],false,12)?
  assert pixels.shape == [2,1,2,3] && im.to_nhwc(batch)? == pixels
  assert im.to_nchw(pixels,12)? == batch
  let g = im.nchw([source],true,2)?
  assert g.shape == [1,1,1,2] && g.values == [54.0/255.0,182.0/255.0]
  assert im.nhwc([source,rotated],true,12).is_err()
  assert im.nchw([source],false,5).is_err()
  Ok(())
}
"#);
}

#[test]
fn explicit_limit_allows_more_than_83_images_and_warns_for_constant_pixels() {
    run(r#"
import std.nn
import std.ml
fn main() -> Result[Unit,String] {
  let legacy = "{\"version\":1,\"kind\":\"softmax\",\"classes\":2,\"scales\":[{\"mean\":0,\"scale\":1}],\"weights\":[1,2,3,4]}"
  assert ml.decode_classifier(legacy)?.constant_features == []
  let forged = "{\"version\":1,\"kind\":\"softmax\",\"classes\":2,\"constant_features\":[0],\"scales\":[{\"mean\":0,\"scale\":1}],\"weights\":[1,2,3,4]}"
  assert ml.decode_classifier(forged).is_err()
  let constant = [[0.0,-1.0,2.0],[0.0,1.0,2.0],[0.0,-2.0,2.0],[0.0,2.0,2.0]]
  let small = ml.fit_softmax(constant,[0,1,0,1],2,0.5,10)?
  assert small.constant_features == [0,2]
  let w = ml.class_coefficients(small,0)?.weights
  assert w[0] == 0.0 && w[2] == 0.0
  assert ml.decode_classifier(ml.encode_classifier(small)?)? == small
  assert ml.classify(small,[10.0,-1.0,20.0])? == 0
  let pixels = (0..<65856).map(fn(i:Int) { 0.0 }).collect()
  assert nn.batch([84,1,28,28],pixels).is_err()
  let b = nn.batch_with_limit([84,1,28,28],pixels,65856)?
  assert b.values.len() == 65856
  let rows = (0..<84).map(fn(i:Int) {
    (0..<784).map(fn(j:Int) { if j == 12 { (i % 2).to_f64() } else { 0.0 } }).collect()
  }).collect()
  let labels = (0..<84).map(fn(i:Int) { i % 2 }).collect()
  assert ml.fit_softmax(rows,labels,2,0.3,3).is_err()
  let model = ml.fit_softmax_with_limit(rows,labels,2,0.3,3,65856)?
  assert model.constant_features.len() == 783
  assert ml.classify(model,rows[2])? == 0
  assert ml.classify(model,rows[3])? == 1
  Ok(())
}
"#);
}

#[test]
fn invalid_models_batches_and_checkpoints_are_rejected() {
    run(r#"
import std.nn
import std.safetensors as st
fn main() -> Result[Unit,String] {
  assert nn.batch([1,1,2,2],[0.0]).is_err()
  assert nn.batch([1,1],[(-1.0).sqrt()]).is_err()
  assert nn.batch_with_limit([1,1],[1.0],1048577).is_err()
  assert nn.sequential([1,4,4],[nn.Linear(2)],42).is_err()
  assert nn.sequential([1,4,4],[nn.Conv2d(0,2,1,0)],42).is_err()
  assert nn.sequential([1,4,4],[nn.Conv2d(1,2,0,0)],42).is_err()
  assert nn.sequential([1,4,4],[nn.MaxPool2d(6,1)],42).is_err()
  assert nn.from_weights([2],[nn.Linear(2)],[0.0],100).is_err()
  let m = nn.sequential([2],[nn.Linear(2)],43)?
  let x = nn.batch([2,2],[0.0,1.0,1.0,0.0])?
  assert nn.backward(m,x,[2,0]).is_err()
  assert nn.cross_entropy(x,[0]).is_err()
  assert nn.dataset(x,[0,-1]).is_err()
  let d = nn.dataset(x,[0,1])?
  assert nn.train(m,d,d,0,2,1,0.1).is_err()
  assert nn.train(m,d,d,1,2,1,0.0).is_err()
  let bytes = st.save_cnn(m)?
  assert st.load_cnn(bytes,65536)? == m
  assert st.load(bytes,"parameters")?.tensor.shape == [6]
  assert st.load_cnn(bytes,5).is_err()
  let stale = Safetensors.save_cnn("{\"version\":2,\"input\":[2],\"layers\":[{\"Linear\":[2]}]}",m.weights)?
  assert st.load_cnn(stale,65536).is_err()
  let (spec, weights) = Safetensors.load_cnn(bytes)?
  let bad = Safetensors.save_cnn(spec,[1.0])?
  assert st.load_cnn(bad,65536).is_err()
  assert st.load_cnn(bytes.push(0),65536).is_err()
  let mut broken = bytes
  broken[0] = 255
  assert st.load_cnn(broken,65536).is_err()
  assert nn.load_onnx([8,9,255],100).is_err()
  Ok(())
}
"#);
}

#[test]
fn reads_onnx_opset_13_classifier_and_matches_reference_evaluator() {
    // Exported by onnx 1.17.0 helper.make_model, validated by checker.check_model.
    // Conv -> Relu -> MaxPool -> Flatten -> Gemm(transB=1) -> Softmax.
    let bytes = include_bytes!("fixtures/cnn.onnx");
    let src = r#"
import std.nn
fn main() -> Result[Unit,String] {
  let bytes = BYTES
  let model = nn.load_onnx(bytes,65536)?
  let v = (0..<16).map(fn(i:Int){ (i * 7 % 19).to_f64()/20.0 }).collect()
  let x = nn.batch([1,1,4,4],v)?
  let result = nn.infer_onnx(model,x)?
  assert result.shape == [1,2]
  assert (result.values[0] - 0.17479758).abs() < 1.0e-6
  assert (result.values[1] - 0.82520247).abs() < 1.0e-6
  assert nn.infer_onnx(model,nn.batch([2,1,4,4],nn.uniform(9,32)?)?).is_err()
  assert nn.load_onnx(bytes,10).is_err()
  assert nn.load_onnx(UNKNOWN,65536).is_err()
  assert nn.load_onnx(bytes.push(128),65536).is_err()
  Ok(())
}
"#;
    let mut unknown = bytes.to_vec();
    let op = unknown.windows(4).position(|s| s == b"Relu").unwrap();
    unknown[op..op + 4].copy_from_slice(b"Test");
    run(&src
        .replace("BYTES", &format!("{bytes:?}"))
        .replace("UNKNOWN", &format!("{unknown:?}")));
}

#[cfg(feature = "gpu")]
#[test]
#[ignore = "requires a WebGPU adapter"]
fn device_convolution_and_both_adjoints_follow_the_cpu() {
    let source = r#"
import std.nn
fn main() -> Result[Unit,String] effects {Console} {
  let m = nn.sequential([2,4,5],[nn.Conv2d(3,3,2,1),nn.Tanh,nn.Flatten,nn.Linear(2)],42)?
  let x = nn.batch([2,2,4,5],nn.uniform(41,80)?)?
  let g = nn.backward(m,x,[1,0])?
  println(Json.encode(nn.forward(m,x)?.values)?)
  println(Json.encode(g.weights)?)
  println(Json.encode(g.input.values)?)
  Ok(())
}
"#;
    let cpu = run(source);
    shiki_interpreter::gpu::with_device(|_| {
        let device = run(source);
        assert_eq!(cpu.lines().count(), device.lines().count());
        for (a, b) in cpu.lines().zip(device.lines()) {
            let r = |v: &str| serde_json::from_str::<Vec<f64>>(v).unwrap();
            let (left, right) = (r(a), r(b));
            assert_eq!(left.len(), right.len());
            for (x, y) in left.into_iter().zip(right) {
                assert!((x - y).abs() < 5e-6, "{x} vs {y}");
            }
        }
        assert_eq!(run(EXAMPLE), "1\n");
    })
    .unwrap();
}
