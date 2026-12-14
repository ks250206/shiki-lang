//! Stiff initial value problems. Reference values come from SciPy 1.18
//! `solve_ivp(method="Radau", rtol=1e-12, atol=1e-16)`.
use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn output(src: &str) -> String {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    String::from_utf8(out).unwrap()
}

const ROBERTSON: &str = r#"
import std.numeric as numeric

// A -> B (0.04), 2B -> B + C (3e7), B + C -> A + C (1e4)
fn robertson(t: F64, y: Array[F64]) -> Array[F64] {
  let a = -0.04 * y[0] + 1.0e4 * y[1] * y[2]
  let c = 3.0e7 * y[1] * y[1]
  [a, -a - c, c]
}

fn close(actual: Array[F64], expected: Array[F64], relative: F64) -> Bool {
  for i in 0..<actual.len() {
    if (actual[i] - expected[i]).abs() > relative * expected[i].abs() { return false }
  }
  actual.len() == expected.len()
}
"#;

#[test]
fn stage_dimensions_and_representable_time_steps() {
    let out = output(
        r#"
import std.numeric
fn main() effects { Console } {
  for extra in [false, true] {
    let changing = fn(t:F64, v:Array[F64]) {
      if t == 0.0 { [0.0] } else if extra { [0.0, 0.0] } else { [] }
    }
    println(numeric.stiff(changing, 0.0, 1.0, [1.0], 1.0e-10, 1.0e-6))
  }
  let decay = fn(t:F64, y:Array[F64]) { [-1000.0*y[0]] }
  let a = 1700000000.0
  let b = a + 0.001
  let y = numeric.stiff(decay, a, b, [1.0], 1.0e-10, 1.0e-6).unwrap()
  assert (y[0] - (-1000.0*(b-a)).exp()).abs() < 1.0e-6
  let linear = fn(t:F64, y:Array[F64]) { [1.0] }
  let path = numeric.stiff_path(linear, [2.0e-200,1.0e-200,0.0], [0.0], 1.0e-10, 1.0e-6).unwrap()
  assert path[2][0] == -2.0e-200
}
"#,
    );
    assert_eq!(out, "Err(\"derivative dimension mismatch\")\n".repeat(2));
}

#[test]
fn robertson_kinetics_match_radau() {
    let out = output(&format!(
        r#"{ROBERTSON}
fn main() effects {{ Console }} {{
  let y = numeric.stiff(robertson, 0.0, 4.0, [1.0, 0.0, 0.0], 1.0e-12, 1.0e-6).unwrap()
  assert close(y, [0.9055186785842593, 2.240475687560306e-05, 0.09445891665886443], 1.0e-4)
  // Mass is conserved by the reactions.
  assert (y[0] + y[1] + y[2] - 1.0).abs() < 1.0e-9
  // The explicit solver now shrinks the first step instead of failing.
  let early = numeric.rk45(robertson, 0.0, 0.4, [1.0, 0.0, 0.0], 1.0e-12, 1.0e-8).unwrap()
  assert close(early, [0.9851721138609899, 3.386395378974906e-05, 0.014794022185220383], 1.0e-5)
  println("ok")
}}
"#
    ));
    assert_eq!(out, "ok\n");
}

#[test]
fn time_dependent_stiff_problem_and_output_times() {
    let out = output(
        r#"
import std.numeric as numeric

// y' = -1000 (y - cos t) - sin t has the smooth solution y = cos t.
fn forced(t: F64, y: Array[F64]) -> Array[F64] {
  [-1000.0 * (y[0] - t.cos()) - t.sin()]
}

fn main() effects { Console } {
  let y = numeric.stiff(forced, 0.0, 2.0, [1.0], 1.0e-10, 1.0e-6).unwrap()
  assert (y[0] - 2.0.cos()).abs() < 1.0e-5
  // Integrating backwards works for a well-posed problem (y' = -y).
  let back = numeric.stiff(fn(t: F64, v: Array[F64]) { [-v[0]] }, 1.0, 0.0, [(-1.0).exp()], 1.0e-12, 1.0e-8).unwrap()
  assert (back[0] - 1.0).abs() < 1.0e-6
  let path = numeric.stiff_path(forced, [0.0, 0.5, 1.0, 1.5], [1.0], 1.0e-10, 1.0e-6).unwrap()
  assert path.len() == 4 && path[0] == [1.0]
  for i in 1..<4 {
    let t = 0.5 * i.to_f64()
    assert (path[i][0] - t.cos()).abs() < 1.0e-5
  }
  println(numeric.stiff(forced, 0.0, 1.0, [], 1.0e-8, 1.0e-6))
  println(numeric.stiff(forced, 0.0, 1.0, [1.0], 0.0, 1.0e-6))
  println(numeric.stiff(forced, 0.0, 1.0, [(-1.0).sqrt()], 1.0e-8, 1.0e-6))
  println(numeric.stiff(forced, 1.0, 1.0, [3.0], 1.0e-8, 1.0e-6))
  println(numeric.stiff_path(forced, [0.0, 1.0, 1.0], [1.0], 1.0e-8, 1.0e-6))
  println(numeric.stiff(fn(t: F64, y: Array[F64]) { [y[0], 1.0] }, 0.0, 1.0, [1.0], 1.0e-8, 1.0e-6))
}
"#,
    );
    assert_eq!(
        out,
        "Err(\"invalid stiff solver input\")\n\
         Err(\"invalid stiff solver input\")\n\
         Err(\"invalid initial value\")\n\
         Ok([3])\n\
         Err(\"output times must be strictly monotonic\")\n\
         Err(\"derivative dimension mismatch\")\n"
    );
}
