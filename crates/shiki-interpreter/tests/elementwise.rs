//! Elementwise operators on arrays, `Vector[T, N]` and `Matrix[T, M, N]`
//! (ADR 0107).
use shiki_interpreter::check;
use shiki_syntax::{Fallible, load};
use std::io::ErrorKind;

fn run(src: &str) -> Fallible<String> {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

fn main(body: &str) -> String {
    format!("fn main() effects {{ Console }} {{\n{body}\n}}")
}

/// The code and the source text of the diagnostic for `body`.
fn error(body: &str) -> (&'static str, String) {
    let src = main(body);
    let d = run(&src).unwrap_err();
    (d.code, src[d.span.start..d.span.end].to_owned())
}

#[test]
fn arrays_combine_element_by_element_and_broadcast_scalars() {
    let out = run(&main(
        r#"
  let a = [1.0, 2.0, 3.0]
  let b = [0.5, 0.25, 4.0]
  println(a + b)
  println(a * 2.0 - b / 4.0)
  println(10.0 - a)
  println(-a)
  println(a < b)
  println(2.0 >= a)
  let xs = [1, 2, 3]
  println(xs * 3 + xs)
  println(10 / xs)
  println(-xs)
  println([[1, 2], [3, 4]] * 10)
  let mut acc = [0.0, 0.0, 0.0]
  acc += a
  acc *= 2.0
  acc -= b
  println(acc)
  let f = [1.0f32, 3.0f32]
  println(f / 3.0f32)"#,
    ))
    .unwrap();
    assert_eq!(
        out,
        "[1.5, 2.25, 7]\n[1.875, 3.9375, 5]\n[9, 8, 7]\n[-1, -2, -3]\n\
         [false, false, true]\n[true, true, false]\n[4, 8, 12]\n[10, 5, 3]\n\
         [-1, -2, -3]\n[[10, 20], [30, 40]]\n[1.5, 3.75, 2]\n\
         [0.3333333432674408, 1]\n"
    );
}

/// `==` and `!=` keep comparing whole values and return Bool, as in
/// Edition 2026; only the orderings are elementwise.
#[test]
fn equality_still_compares_whole_values() {
    let out = run(&main(
        r#"
  let a = [1.0, 2.0]
  let same: Bool = a == [1.0, 2.0]
  let other: Bool = a != [1.0]
  let v: Vector[Int, 2] = [1, 2]
  let w: Vector[Int, 2] = [1, 3]
  assert v != w
  if a == [1.0, 2.0] { println((same, other, v == w)) }"#,
    ))
    .unwrap();
    assert_eq!(out, "(true, true, false)\n");
    // `==` is never lifted, so its result cannot be used as an array.
    assert_eq!(error("  let x: Array[Bool] = [1] == [1]").0, "SHK-T001");
}

#[test]
fn dynamic_arrays_check_lengths_and_scalar_rules_at_run_time() {
    for (body, code, text) in [
        (
            "  println([1.0, 2.0] + [1.0])",
            "SHK-R007",
            "[1.0, 2.0] + [1.0]",
        ),
        ("  println([1, 2] / [1, 0])", "SHK-R002", "[1, 2] / [1, 0]"),
        (
            "  println([1, Int.MAX] + 1)",
            "SHK-R001",
            "[1, Int.MAX] + 1",
        ),
        ("  let mut xs = [1.0]\n  xs += [1.0, 2.0]", "SHK-R007", "xs"),
    ] {
        assert_eq!(error(body), (code, text.to_owned()), "{body}");
    }
}

#[test]
fn vectors_and_matrices_have_static_shapes() {
    let out = run(r#"
fn add[const N: Nat](a: Vector[F64, N], b: Vector[F64, N]) -> Vector[F64, N] { a + b }
fn main() effects { Console } {
  let v: Vector[F64, 3] = [1.0, 2.0, 2.0]
  let w: Vector[F64, 3] = [0.0, 1.0, 0.0]
  println(add(v, w))
  println((v.dot(w), v.norm(), v.sum(), v.len(), v[2]))
  println(v * [2.0, 2.0, 2.0] < 3.0)
  let m: Matrix[F64, 2, 3] = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]
  println(m.matmul(m.transpose()))
  println(m.mul_vec(v))
  println(m * 2.0 + m)
  println((m[1][2], m.rows(), m.cols(), m[0].len()))
  let mut q = v
  q[0] = 5.0
  q += w
  println(q.to_array())
  for row in m { println(row.sum()) }
  let ints: Matrix[Int, 2, 2] = [[1, 2], [3, 4]]
  println(ints.matmul(ints))
}
"#)
    .unwrap();
    assert_eq!(
        out,
        "[1, 3, 2]\n(2, 3, 5, 3, 2)\n[true, false, false]\n\
         [[14, 32], [32, 77]]\n[11, 26]\n[[3, 6, 9], [12, 15, 18]]\n\
         (6, 2, 3, 3)\n[5, 3, 2]\n6\n15\n[[7, 10], [15, 22]]\n"
    );
}

#[test]
fn shapes_and_element_types_are_checked_at_compile_time() {
    let v3 = "  let v: Vector[F64, 3] = [1.0, 2.0, 3.0]\n";
    for (body, code) in [
        (
            format!("{v3}  let w: Vector[F64, 4] = [1.0, 2.0, 3.0, 4.0]\n  let x = v + w"),
            "SHK-T009",
        ),
        ("  let v: Vector[F64, 3] = [1.0, 2.0]".into(), "SHK-T009"),
        (
            "  let m: Matrix[F64, 2, 2] = [[1.0, 2.0], [3.0]]".into(),
            "SHK-T009",
        ),
        (format!("{v3}  let x = v + [1.0, 2.0]"), "SHK-T009"),
        (format!("{v3}  let x = v + v.to_array()"), "SHK-T001"),
        (
            format!(
                "{v3}  let m: Matrix[F64, 2, 2] = [[1.0, 0.0], [0.0, 1.0]]\n  let x = m.mul_vec(v)"
            ),
            "SHK-T009",
        ),
        (
            format!("{v3}  let m: Matrix[F64, 2, 2] = [[1.0, 0.0], [0.0, 1.0]]\n  let x = m + v"),
            "SHK-T009",
        ),
        ("  let x = [1, 2] * 2.0".into(), "SHK-T001"),
        ("  let x = [\"a\"] + [\"b\"]".into(), "SHK-T001"),
        ("  let x = [1.0] % [2.0]".into(), "SHK-T001"),
        ("  let x = -[true]".into(), "SHK-T001"),
        ("  let v: Vector[F64, 0] = []".into(), "SHK-T009"),
        ("  let v: Vector[F64] = [1.0]".into(), "SHK-T002"),
        (
            format!("{v3}  let x = v.dot([1.0, 2.0, 3.0].iter())"),
            "SHK-T009",
        ),
    ] {
        assert_eq!(error(&body).0, code, "{body}");
    }
}

#[test]
fn quantities_keep_their_dimensions_element_by_element() {
    let out = run(&main(
        r#"
  let d = [Quantity[F64, Meter](1.0), Quantity[F64, Meter](3.0)]
  let t = [Quantity[F64, Second](2.0), Quantity[F64, Second](4.0)]
  let speed: Array[Quantity[F64, Meter / Second]] = d / t
  println(speed)
  println(d + d)
  println(d * 3.0)
  println(2.0 * d)
  println(d / Quantity[F64, Second](2.0))
  let r: Vector[Quantity[F64, Meter], 2] = [Quantity[F64, Meter](3.0), Quantity[F64, Meter](4.0)]
  println(r.norm())
  let area: Quantity[F64, Meter ^ 2] = r.dot(r)
  println(area)
  let mut x = d
  x -= d
  println(-x)"#,
    ))
    .unwrap();
    assert_eq!(
        out,
        "[0.5 MeterPerSecond, 0.75 MeterPerSecond]\n[2 Meter, 6 Meter]\n\
         [3 Meter, 9 Meter]\n[2 Meter, 6 Meter]\n[0.5 MeterPerSecond, 1.5 MeterPerSecond]\n\
         5 Meter\n25 SquareMeter\n[-0 Meter, -0 Meter]\n"
    );
    let d = "  let d = [Quantity[F64, Meter](1.0)]\n";
    for body in [
        format!("{d}  let x = d + [Quantity[F64, Second](1.0)]"),
        format!("{d}  let x = d - Quantity[F64, Second](1.0)"),
        format!("{d}  let mut y = d\n  y *= Quantity[F64, Second](1.0)"),
        format!("{d}  let x: Array[Quantity[F64, Meter]] = d * d"),
    ] {
        let code = error(&body).0;
        assert!(code == "SHK-T010" || code == "SHK-T001", "{body}: {code}");
    }
}

/// A user declaration named Vector or Matrix keeps its meaning.
#[test]
fn user_types_named_vector_or_matrix_take_precedence() {
    let out = run(r#"
struct Vector { x: Int }
fn main() effects { Console } {
  let v = Vector { x: 1 }
  println(v.x)
}
"#)
    .unwrap();
    assert_eq!(out, "1\n");
}

#[test]
fn review_regressions_norm_units_compound_literals_and_symbolic_shapes() {
    // P0-2: affine Kelvin and exponent-overflowing Quantity vectors reject `.norm()` with SHK-T010.
    let (code, _) = error(
        "  let v: Vector[Quantity[F64, Kelvin], 2] = [Quantity[F64, Kelvin](3.0), Quantity[F64, Kelvin](4.0)]\n  let _ = v.norm()",
    );
    assert_eq!(code, "SHK-T010");
    let (code, _) = error(
        "  let v: Vector[Quantity[F64, Meter ^ 20000], 2] = [Quantity[F64, Meter ^ 20000](3.0), Quantity[F64, Meter ^ 20000](4.0)]\n  let _ = v.norm()",
    );
    assert_eq!(code, "SHK-T010");

    // P1-3: compound assignment accepts array literals for Vector and Matrix (and matrix rows).
    let out = run(&main(
        r#"
  let mut v: Vector[F64, 3] = [1.0, 2.0, 3.0]
  v += [1.0, 0.0, -1.0]
  println(v)
  let mut m: Matrix[F64, 2, 2] = [[1.0, 2.0], [3.0, 4.0]]
  m += [[10.0, 20.0], [30.0, 40.0]]
  m[0] += [1.0, 1.0]
  println(m)"#,
    ))
    .unwrap();
    assert_eq!(out, "[2, 2, 2]\n[[12, 23], [33, 44]]\n");

    // P2-1: symbolic shape mismatches report SHK-T009.
    for src in [
        "fn f[const N: Nat](a: Vector[F64, N], b: Vector[F64, 3]) -> Vector[F64, N] { a + b }",
        "fn g[const K: Nat, const N: Nat](a: Matrix[F64, 2, K], b: Matrix[F64, N, 4]) -> Matrix[F64, 2, 4] { a.matmul(b) }",
    ] {
        let program = shiki_syntax::parse(src).unwrap();
        let Err(err) = shiki_interpreter::check(&program) else {
            panic!("expected error: {src}");
        };
        assert_eq!(err.code, "SHK-T009", "{src}: {err:?}");
    }
}

#[test]
fn operator_traits_leave_elementwise_operators_unchanged() {
    // ADR 0104 operator traits apply to user types only (ADR 0107).
    let src = r#"struct W { x: F64 }
impl Add for W { type Output = W
  fn add(self: W, other: W) -> W { W { x: self.x + other.x } } }
impl Neg for W { type Output = W
  fn neg(self: W) -> W { W { x: -self.x } } }
fn main() effects { Console } {
  let a: Vector[F64, 2] = [1.0, 2.0]
  println((a + [3.0, 4.0], -a, a * 2.0, [1, 2] + [10, 20], -[1, 2]))
  let m: Matrix[Int, 2, 2] = [[1, 2], [3, 4]]
  println((m - m, -m))
  let w = W { x: 1.5 } + W { x: 2.0 }
  println((w.x, (-w).x))
}"#;
    assert_eq!(
        run(src).unwrap(),
        "([4, 6], [-1, -2], [2, 4], [11, 22], [-1, -2])\n([[0, 0], [0, 0]], [[-1, -2], [-3, -4]])\n(3.5, -3.5)\n"
    );
}
