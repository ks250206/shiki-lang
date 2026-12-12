use shiki_interpreter::check;
use shiki_syntax::{Fallible, parse};

fn run(body: &str) -> Fallible<String> {
    let src = format!("fn main() effects {{ Console }} {{\n{body}\n}}");
    let program = parse(&src)?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn square_pivot_and_multiple_right_hand_sides_keep_their_original_order() {
    let out = run(r#"
        let a = Tensor[F64, 3, 3]([0.0, 4.0, 1.0, 1.0, 0.0, 2.0, 1.0, 2.0, 0.0])
        let x = Tensor[F64, 3, 2]([1.0, -2.0, 3.0, 4.0, 5.0, -6.0])
        let b = a.matmul(x)
        let answer: Result[Tensor[F64, 3, 2], String] = a.solve(b)
        match answer {
          Ok(y) => {
            println(y.shape())
            for r in (y - x).data() { assert r.abs() < 1.0e-13 }
          },
          Err(msg) => println(msg),
        }
        assert b == a.matmul(x)
        let p = Tensor[F32, 2, 2]([0.0, 2.0, 1.0, 0.0])
        let v = Tensor[F32, 2]([8.0, 3.0])
        assert p.solve(v) == Ok(Tensor[F32, 2]([3.0, 4.0]))
        assert p.solve(v) == p.least_squares(v)
    "#)
    .unwrap();
    assert_eq!(out, "[3, 2]\n");
}

#[test]
fn tall_system_has_an_orthogonal_residual() {
    let out = run(r#"
        let a = Tensor[F64, 4, 2]([1.0, 0.0, 1.0, 1.0, 1.0, 2.0, 1.0, 3.0])
        let b = Tensor[F64, 4, 2]([0.0, 2.0, 1.0, 3.0, 3.0, 7.0, 4.0, -2.0])
        let fit: Result[Tensor[F64, 2, 2], String] = a.least_squares(b)
        match fit {
          Ok(x) => {
            let residual = a.matmul(x) - b
            for v in a.transpose().matmul(residual).data() { assert v.abs() < 1.0e-12 }
            println(x.shape())
          },
          Err(e) => println(e),
        }
        let y: Result[Tensor[F64, 2], String] = a.least_squares(Tensor[F64, 4]([0.0, 1.0, 3.0, 4.0]))
        match y {
          Ok(x) => {
            assert (x.data()[0] + 0.1).abs() < 1.0e-12
            assert (x.data()[1] - 1.4).abs() < 1.0e-12
            println(x.shape())
          },
          Err(e) => println(e),
        }
    "#).unwrap();
    assert_eq!(out, "[2, 2]\n[2]\n");
}

#[test]
fn rank_detection_is_relative_and_uses_the_declared_precision() {
    for scale in ["1.0e200", "1.0e-200", "5.0e-324", "5.0e307"] {
        let src = format!(
            r#"
            let s = {scale}
            let same = Tensor[F64, 2, 2]([s, s, s, s])
            assert same.solve(Tensor[F64, 2]([s, s])).is_err()
            let a = Tensor[F64, 2, 2]([s, s, 0.0, s])
            match a.solve(Tensor[F64, 2]([3.0 * s, s])) {{
              Ok(x) => {{
                assert (x.data()[0] - 2.0).abs() < 1.0e-12
                assert (x.data()[1] - 1.0).abs() < 1.0e-12
                println(true)
              }},
              Err(e) => println(e),
            }}
        "#
        );
        assert_eq!(run(&src).unwrap(), "true\n");
    }
    let out = run(r#"
        let a = [1.0, 0.0, 0.0, 1.0e-8]
        println(Tensor[F32,2,2](a).solve(Tensor[F32,2]([1.0, 1.0])).is_err())
        println(Tensor[F64,2,2](a).solve(Tensor[F64,2]([1.0, 1.0])).is_ok())
        let large = Tensor[F64,1,1]([1.7e308])
        println(large.solve(Tensor[F64,1]([1.7e308])) == Ok(Tensor[F64,1]([1.0])))
    "#)
    .unwrap();
    assert_eq!(out, "true\n".repeat(3));
}

#[test]
fn invalid_data_and_unrepresentable_answers_return_err() {
    let out = run(r#"
        let nan = (-1.0).sqrt()
        let b = Tensor[F64, 2]([1.0, 2.0])
        println(Tensor[F64,2,2]([1.0,2.0,2.0,4.0]).solve(b).is_err())
        println(Tensor[F64,2,2]([0.0,0.0,0.0,0.0]).solve(b).is_err())
        println(Tensor[F64,3,2]([1.0,2.0,2.0,4.0,3.0,6.0]).least_squares(Tensor[F64,3]([0.0,0.0,1.0])).is_err())
        println(Tensor[F64,2,2]([1.0,0.0,0.0,nan]).solve(b).is_err())
        println(Tensor[F64,1,1]([2.0]).solve(Tensor[F64,1]([nan])).is_err())
        println(Tensor[F32,1,1]([1.0e-20]).solve(Tensor[F32,1]([1.0e30])).is_err())
        println(Tensor[F64,1,1]([1.0e-200]).solve(Tensor[F64,1]([1.0e200])).is_err())
    "#).unwrap();
    assert_eq!(out, "true\n".repeat(7));
}

#[test]
fn wrong_rank_shape_and_precision_are_static_errors() {
    for expr in [
        "a.solve(b)",
        "a.least_squares(Tensor[F64,2]([0.0,1.0]))",
        "a.least_squares(Tensor[F32,3]([0.0,1.0,2.0]))",
        "a.least_squares(Tensor[F64,3,1,1]([0.0,1.0,2.0]))",
        "a.transpose().least_squares(Tensor[F64,2]([0.0,1.0]))",
        "b.solve(b)",
        "a.least_squares(1)",
    ] {
        let src = format!(
            "let a = Tensor[F64,3,2]([0.0,0.0,0.0,0.0,0.0,0.0])\nlet b = Tensor[F64,3]([0.0,1.0,2.0])\nlet x = {expr}"
        );
        assert_eq!(run(&src).unwrap_err().code, "SHK-T009", "{expr}");
    }
}
