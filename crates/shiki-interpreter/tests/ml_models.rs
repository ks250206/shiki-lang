use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn verify(body: &str) {
    let src = format!(
        r#"
import std.ml as ml
fn main() -> Result[Unit, String] {{
  {body}
  Ok(())
}}
"#
    );
    let program = load(&src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    check(&program).unwrap().run(&mut Vec::new()).unwrap();
}

#[test]
fn regression_coefficients_match_independent_least_squares_and_round_trip() {
    // The three standardized columns are orthogonal, each with squared
    // norm 4. X' y = [14, 2, 16]. The residual is [1, -1, -1, 1].
    verify(
        r#"
  let rows = [[2.0,5.0],[2.0,9.0],[4.0,5.0],[4.0,9.0]]
  let y = [1.0,0.0,6.0,9.0]
  let exact = ml.fit_linear_qr(rows, y)?
  let descent = ml.fit_linear(rows, y, 0.25, 50)?
  let restored = ml.decode_regressor(ml.encode_regressor(exact)?)?
  assert exact == restored
  assert ml.decode_classifier(ml.encode_regressor(exact)?).is_err()
  for model in [exact, descent, restored] {
    let c = ml.coefficients(model)
    let s = ml.regressor_scales(model)
    assert (s[0].mean - 3.0).abs() < 1.0e-12
    assert (s[1].scale - 2.0).abs() < 1.0e-12
    assert (c.weights[0] - 3.5).abs() < 1.0e-12
    assert (c.weights[1] - 0.5).abs() < 1.0e-12
    assert (c.intercept - 4.0).abs() < 1.0e-12
    let p = ml.original_coefficients(model)?
    assert (p.weights[0] - 3.5).abs() < 1.0e-12
    assert (p.weights[1] - 0.25).abs() < 1.0e-12
    assert (p.intercept + 8.25).abs() < 1.0e-12
    for row in rows {
      let y_hat = p.weights[0] * row[0] + p.weights[1] * row[1] + p.intercept
      assert (ml.predict_linear(model, row)? - y_hat).abs() < 1.0e-12
    }
  }
  let m = ml.linear([2.0,5.0,8.0],[3.0,9.0,15.0])?
  assert ml.decode_model(ml.encode_model(m)?)? == m
  assert ml.decode_regressor(ml.encode_model(m)?).is_err()
"#,
    );
}

#[test]
fn class_coefficients_in_original_units_reproduce_probabilities() {
    verify(
        r#"
  let rows = [[2.0,5.0],[2.0,9.0],[4.0,5.0],[4.0,9.0]]
  let model = ml.fit_softmax(rows,[0,1,1,2],3,0.2,10)?
  let saved = ml.encode_classifier(model)?
  let restored = ml.decode_classifier(saved)?
  assert restored == model
  assert ml.decode_regressor(saved).is_err()
  assert ml.decode_model(saved).is_err()
  assert ml.class_coefficients(model,-1).is_err()
  assert ml.original_class_coefficients(model,3).is_err()
  let row = [1.0,6.0]
  let scales = ml.classifier_scales(restored)
  let p = ml.probabilities(restored,row)?
  let mut z = [0.0,0.0,0.0]
  let mut total = 0.0
  for k in 0..<3 {
    let c = ml.class_coefficients(model,k)?
    let a = ml.original_class_coefficients(model,k)?
    let score = a.intercept + a.weights[0] * row[0] + a.weights[1] * row[1]
    let normalized = c.intercept + c.weights[0] * ml.transform(scales[0],row[0]) + c.weights[1] * ml.transform(scales[1],row[1])
    assert (normalized - score).abs() < 1.0e-12
    z[k] = score.exp()
    total += z[k]
  }
  for k in 0..<3 { assert (p[k] - z[k] / total).abs() < 1.0e-12 }
"#,
    );
}

#[test]
fn metrics_report_negative_r_squared_and_handle_constant_targets() {
    verify(
        r#"
  let y = [1.0,0.0,6.0,9.0]
  let y_hat = [0.0,1.0,7.0,8.0]
  let scores = ml.regression_scores(y,y_hat)?
  assert (scores.r2 - (1.0 - 4.0/54.0)).abs() < 1.0e-12
  assert scores.mae == 1.0 && scores.rmse == 1.0
  assert ml.r2(y,y)? == 1.0
  assert ml.r2([1.0,2.0],[2.0,1.0])? == -3.0
  assert ml.r2([1.0,1.0],[1.0,1.0]).is_err()
  assert ml.mae([1.0,1.0],[1.0,4.0])? == 1.5
  assert (ml.rmse([1.0,1.0],[1.0,4.0])? - 4.5.sqrt()).abs() < 1.0e-12
  assert ml.rmse([1.0e300],[0.0])? == 1.0e300
  assert ml.regression_scores(y,[]).is_err()
  assert ml.mae([],[]).is_err()
  assert ml.rmse([1.0],[(-1.0).sqrt()]).is_err()
"#,
    );
}

#[test]
fn checkpoints_reject_invalid_versions_kinds_scalers_and_shapes() {
    verify(
        r#"
  let invalid = [
    "{}",
    "{\"version\":2,\"kind\":\"linear\",\"classes\":1,\"scales\":[{\"mean\":0,\"scale\":1}],\"weights\":[1,2]}",
    "{\"version\":1,\"kind\":\"other\",\"classes\":1,\"scales\":[{\"mean\":0,\"scale\":1}],\"weights\":[1,2]}",
    "{\"version\":1,\"kind\":\"linear\",\"classes\":1,\"scales\":[],\"weights\":[1]}",
    "{\"version\":1,\"kind\":\"linear\",\"classes\":1,\"scales\":[{\"mean\":0,\"scale\":0}],\"weights\":[1,2]}",
    "{\"version\":1,\"kind\":\"linear\",\"classes\":1,\"scales\":[{\"mean\":0,\"scale\":1}],\"weights\":[1]}",
    "{\"version\":1,\"kind\":\"linear\",\"classes\":1,\"scales\":[{\"mean\":0,\"scale\":1}],\"weights\":[1e999,2]}",
    "{\"version\":1,\"kind\":\"single\",\"classes\":1,\"scales\":[{\"mean\":0,\"scale\":1},{\"mean\":0,\"scale\":1}],\"weights\":[1,2,3]}",
    "{\"version\":1,\"kind\":\"softmax\",\"classes\":1,\"scales\":[{\"mean\":0,\"scale\":1}],\"weights\":[1,2]}",
    "{\"version\":1,\"kind\":\"softmax\",\"classes\":9223372036854775807,\"scales\":[{\"mean\":0,\"scale\":1}],\"weights\":[1,2]}",
    "{\"version\":1,\"kind\":\"softmax\",\"classes\":2,\"scales\":[{\"mean\":0,\"scale\":-1}],\"weights\":[1,2,3,4]}",
    "{\"version\":1,\"kind\":\"softmax\",\"classes\":2,\"scales\":[{\"mean\":0,\"scale\":1}],\"weights\":[1,2,3]}",
  ]
  for text in invalid {
    assert ml.decode_classifier(text).is_err()
    assert ml.decode_regressor(text).is_err()
    assert ml.decode_model(text).is_err()
  }
  let forged = ml.Model { scaler: ml.Scaler { mean: 0.0, scale: 0.0 }, slope: 1.0, intercept: 2.0 }
  assert ml.encode_model(forged).is_err()
"#,
    );
}
