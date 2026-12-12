use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn verify(src: &str) {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "");
}

#[test]
fn imports_preserve_local_sources_and_io_errors() {
    assert_eq!(
        shiki_syntax::with_standard_module("std.nn", Ok("local".into())).unwrap(),
        "local"
    );
    assert_eq!(
        shiki_syntax::with_standard_module("std.nn", Err(ErrorKind::PermissionDenied.into()))
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    assert!(shiki_syntax::standard_module("std.unknown").is_none());
}

#[test]
fn optimizers_modes_and_weight_validation() {
    verify(
        r#"
import std.nn as nn
fn main() {
  let x = [2.0, 3.0]
  assert nn.uniform(42, 6) == nn.uniform(42, 6)
  assert nn.uniform(0, 6).is_err()
  assert nn.dense(x,[1.0,2.0,3.0,4.0],[-1.0,1.0]).unwrap_or([]) == [10.0,17.0]
  assert nn.dense(x,[1.0],x).is_err()
  assert nn.dropout(x,0.5,None).unwrap_or([]) == x
  assert nn.dropout(x,0.5,Some(42)).unwrap_or([]) == [0.0,6.0]
  assert nn.dropout(x,1.0,None).is_err()
  assert nn.dropout([1.0e308],0.5,Some(40000)).is_err()
  assert nn.dropout([(-1.0).sqrt()],0.5,None).is_err()
  assert nn.mse(x,[1.0,1.0]).unwrap_or(0.0) == 2.5
  assert nn.sgd(x,[1.0,-1.0],0.5).unwrap_or([]) == [1.5,3.5]
  assert nn.sgd(x,[1.0],0.5).is_err()
  let state = nn.adam(x)
  let first = nn.step(state, [2.0,-2.0],0.1).unwrap_or(state)
  assert (first.weights[0] - 1.9).abs() < 1.0e-8
  assert nn.step(first,x,0.0).is_err()
  assert nn.encode(x,[65536,65536]).is_err()
  let saved = nn.encode(x,[1,1]).unwrap_or("")
  assert nn.decode(saved,[1,2]).is_err()
  assert nn.decode("{\"dtype\":\"F32\",\"layers\":[1,1],\"weights\":[2,3]}",[1,1]).is_err()
  assert nn.decode(saved,[1,1]).unwrap_or([]) == x
}
"#,
    );
}

#[test]
fn numerical_domains_and_convergence() {
    verify(
        r#"
import std.numeric as num
fn main() {
  let f = fn(x: F64) { x * x }
  assert num.simpson(f, 1.0, 0.0, 10).unwrap_or(0.0) < -0.33
  assert num.simpson(f, 0.0, 1.0, 3).is_err()
  assert num.rk4(fn(t: F64,y: F64) { y },0.0,1.0,1.0,0).is_err()
  assert num.minimize(f, 0.0, 1.0, 1.0e-80).is_err()
  assert num.interpolate([1.0,1.0],[2.0,3.0],1.0).is_err()
  assert num.interpolate([0.0,1.0],[2.0,3.0],2.0).is_err()
  assert num.csr_mul([0,3,1],[0],[1.0],[1.0]).is_err()
  assert num.csr_mul([0,1],[-1],[1.0],[1.0]).is_err()
}
"#,
    );
}

#[test]
fn training_only_scaler_and_held_out_samples() {
    verify(
        r#"
import std.ml as ml
fn run() -> Result[Bool,String] {
  let mut count = [0,0,0,0,0,0,0]
  for i in 0..<3 {
    let part = ml.fold(7,3,i,9)?
    assert part.train.len() + part.test.len() == 7
    for j in part.test {
      for k in part.train { assert j != k }
      count[j] += 1
    }
  }
  assert count == [1,1,1,1,1,1,1]
  let data = [1000000001.0,1000000002.0,1000000004.0]
  let fit = ml.linear(data,data)?
  for v in data { assert (ml.predict(fit,v) - v).abs() < 1.0e-6 }
  let s = ml.scaler(ml.select([1.0,3.0,10000.0],[0,1])?)?
  assert s.mean == 2.0 && s.scale == 1.0 && ml.transform(s,10000.0) == 9998.0
  let m = ml.scores([1.0,1.0,0.0,0.0],[1.0,0.0,0.0,1.0])?
  assert m.precision == 0.5 && m.recall == 0.5 && m.f1 == 0.5 && m.accuracy == 0.5
  assert ml.scaler([1.0,1.0]).is_err()
  assert ml.logistic([1.0,2.0],[0.0,2.0],0.1,10).is_err()
  assert ml.split(3,3,1).is_err()
  assert ml.fold(4,2,2,1).is_err()
  Ok(true)
}
fn main() { assert run().unwrap_or(false) }
"#,
    );
}
