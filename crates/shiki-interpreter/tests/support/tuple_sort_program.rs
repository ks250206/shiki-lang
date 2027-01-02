//! Sorts by pairs of scalars (issue #1265), shared by the JIT and the AOT
//! tests. The evaluator is the reference. The last sort traps in its closure.
const HEAD: &str = r#"fn int(i: Int) -> Int {
  [Int.MIN, Int.MAX, -1, 0, 1, 0, Int.MIN + 1][i * 5 % 7]
}
fn real(i: Int) -> F64 {
  let inf = 1.0 / 0.0
  let nan = inf - inf
  [0.0, -0.0, nan, -nan, 0.0 / 0.0, inf, -inf, 1.5, -1.5, 5e-324, -5e-324][i * 7 % 11]
}
fn text(i: Int) -> String { "key" + (i % 13).to_string() }
"#;
// The same order three times: keys from a captured array, from a call, and
// behind a reference, which no radix sort takes. The source and the keys keep
// their elements, and the result is an array of its own.
const CHECK: &str = r#"fn check_NAME(n: Int) effects { Console } {
  let mut ks: Array[TYPE] = []
  let mut xs: Array[Int] = []
  for i in 0..<n {
    ks = ks.push(KEY)
    xs = xs.push(i * 37 % n)
  }
  let shared = xs
  let order = xs.sort_by_key(fn(i: Int) { ks[i] })
  println("NAME " + n.to_string())
  println(order)
  assert order == xs.sort_by_key(fn(i: Int) { KEY })
  assert order == xs.sort_by_key(fn(i: Int) { [KEY] })
  if n > 8 {
    let part = order[2..<8]
    assert part == part.sort_by_key(fn(i: Int) { ks[i] })
  }
  let mut edited = order
  if n > 0 { edited[0] = -7 }
  assert shared == xs && (n == 0 || order[0] >= 0) && ks.len() == n
}
"#;
const TAIL: &str = r#"  }
  // Repeated indices, a part of an array as the keys, and two captures.
  let ks = [(2, 0.0), (1, -0.0), (1, 0.0), (0, 9.0), (2, -0.0)]
  let tail = ks[1..<5]
  let other = [(0, 1.0), (0, 0.0)]
  println([3, 0, 3, 1, 0, 2].sort_by_key(fn(i: Int) { tail[i] }))
  println([1, 0, 1].sort_by_key(fn(i: Int) { if tail.len() > 9 { tail[i] } else { other[i] } }))
  let none: Array[(Int, Int)] = []
  let empty: Array[Int] = []
  println(empty.sort_by_key(fn(i: Int) { none[i] }))
  let bad = [0, 4, 1]
  println(bad.sort_by_key(fn(i: Int) { tail[i] }))
}
"#;

pub fn sorts() -> String {
    let mut out = HEAD.to_owned();
    let mut calls = String::new();
    for (name, ty, key) in [
        ("ii", "(Int, Int)", "(int(i), int(i / 7))"),
        ("ir", "(Int, F64)", "(int(i), real(i / 7))"),
        ("ri", "(F64, Int)", "(real(i), int(i / 11))"),
        ("rr", "(F64, F64)", "(real(i), real(i / 11))"),
        ("equal", "(Int, F64)", "(1, 0.5)"),
        ("rising", "(Int, Int)", "(i / 3, i)"),
        ("int", "Int", "int(i)"),
        ("real", "F64", "real(i)"),
        ("text", "String", "text(i)"),
        ("mixed", "(Int, String)", "(i % 3, text(i))"),
    ] {
        let body = CHECK.replace("NAME", name).replace("TYPE", ty);
        out += &body.replace("KEY", key);
        calls += &format!("    check_{name}(n)\n");
    }
    out + "fn main() effects { Console } {\n  for n in [0, 1, 2, 3, 63, 64, 65, 300] {\n"
        + &calls
        + TAIL
}
