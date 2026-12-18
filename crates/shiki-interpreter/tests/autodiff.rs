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
fn powers_and_scaled_derivatives_avoid_spurious_nonfinite_terms() {
    run(r#"
        assert 0.0.grad(fn(x:F64) { x.pow(0.0) }) == Ok(0.0)
        assert 0.0.second_derivative(fn(x:F64) { x ** 0.0 }) == Ok(0.0)
        assert 0.0.grad(fn(x:F64) { x ** 1.0 }) == Ok(1.0)
        assert 0.0.second_derivative(fn(x:F64) { x.pow(1.0) }) == Ok(0.0)
        assert 0.0.second_derivative(fn(x:F64) { x.pow(2.0) }) == Ok(2.0)
        assert 1.0.grad(fn(x:F64) { x.powi(Int.MIN) }) == Ok(Int.MIN.to_f64())
        let k = Int.MIN.to_f64()
        assert (-1.0).second_derivative(fn(x:F64) { x.powi(Int.MIN + 1) }) == Ok(-k*k)
        assert 1.0.second_derivative(fn(x:F64) { x / 1.0e-200 }) == Ok(0.0)
        assert 1.0e-200.second_derivative(fn(x:F64) { x.hypot(0.0) }) == Ok(0.0)
        assert 0.0.grad(fn(x:F64) { x.atan2(1.0e200) }) == Ok(1.0e-200)
        assert 0.0.grad(fn(x:F64) { x.atan2(0.0) }).is_err()
    "#)
    .unwrap();
}

#[test]
fn shared_nodes_captures_and_unused_parameters() {
    let out = run(r#"
        let c = 5.0
        let loss = fn(p: Array[F64]) {
          let xy = p[0] * p[1]
          let square = xy * xy
          square + square - p[0] * c
        }
        println([2.0, 3.0, 9.0].value_and_grad(loss))
        println(4.0.grad(fn(x: F64) { x * x.stop_gradient() }))
        println(1.0.value_and_grad(fn(x: F64) { 4.0 }))
        let empty: Array[F64] = []
        println(empty.grad(fn(p: Array[F64]) { c }))
        println([3.0, 4.0].grad(fn(p: Array[F64]) {
          p.iter().map(fn(x: F64) { x * x }).fold(0.0, fn(a: F64, b: F64) { a + b })
        }))
    "#)
    .unwrap();
    assert_eq!(
        out,
        "Ok((62, [67, 48, 0]))\nOk(4)\nOk((4, 0))\nOk([])\nOk([6, 8])\n"
    );
}

#[test]
fn arithmetic_and_smooth_functions_match_centered_differences() {
    for expr in [
        "-x",
        "x + 2.0 - x * x",
        "x / (1.0 + x)",
        "2.0 / x",
        "x / x",
        "x.exp()",
        "x.ln()",
        "x.tanh()",
        "x.abs()",
        "(-x).abs()",
        "x.sin()",
        "x.cos()",
        "x.sqrt()",
        "x.sin().exp() / x.sqrt()",
    ] {
        let src = format!(
            r#"
          let f = fn(x: F64) {{ {expr} }}
          for x in [0.1, 0.8, 1.6] {{
            let h = 1.0e-6
            let approx = (f(x + h) - f(x - h)) / (2.0 * h)
            match x.value_and_grad(f) {{
              Ok(pair) => {{
                assert pair.0 == f(x)
                assert (pair.1 - approx).abs() < 1.0e-7
              }},
              Err(e) => println(e),
            }}
          }}
        "#
        );
        assert_eq!(run(&src).unwrap(), "", "{expr}");
    }
}

#[test]
fn library_math_functions_match_centered_differences() {
    // First and second derivatives of the F64 methods added for fitting.
    for expr in [
        "x.tan()",
        "x.asin()",
        "x.acos()",
        "x.atan()",
        "x.sinh()",
        "x.cosh()",
        "x.log2()",
        "x.log10()",
        "x.powi(3)",
        "x.powi(-2)",
        "x.powi(1) + x.powi(0)",
        "x.pow(2.5)",
        "(2.0).pow(x)",
        "x.pow(x)",
        "x ** 2.5",
        "x.atan2(1.2)",
        "(1.2).atan2(x)",
        "(x * x).atan2(x + 1.0)",
        "x.hypot(1.7)",
        "(2.0 * x).hypot(x * x)",
        "(x * x).max(0.05) + (x * 3.0).min(2.0)",
        "(x * 3.0).clamp(0.0, 1.0) + x.clamp(0.5, 2.0)",
        "x * x + x.floor() + x.round() + x.signum()",
        "(x * x + 1.0) / (x + 2.0)",
    ] {
        let src = format!(
            r#"
          let f = fn(x: F64) {{ {expr} }}
          for x in [0.2, 0.7, 0.9] {{
            let h = 1.0e-5
            let slope = (f(x + h) - f(x - h)) / (2.0 * h)
            let bend = (f(x + h) - 2.0 * f(x) + f(x - h)) / (h * h)
            match x.value_and_grad(f) {{
              Ok(pair) => {{
                assert pair.0 == f(x)
                assert (pair.1 - slope).abs() < 1.0e-6 * (1.0 + slope.abs())
              }},
              Err(e) => println(e),
            }}
            match x.second_derivative(f) {{
              Ok(d2) => {{ assert (d2 - bend).abs() < 1.0e-3 * (1.0 + bend.abs()) }},
              Err(e) => println(e),
            }}
          }}
        "#
        );
        assert_eq!(run(&src).unwrap(), "", "{expr}");
    }
}

#[test]
fn binary_library_functions_have_symmetric_mixed_partials() {
    let out = run(r#"
        let f = fn(p: Array[F64]) { p[0].pow(p[1]) + p[0].atan2(p[1]) + p[0].hypot(p[1]) }
        let h = 1.0e-4
        let a = 1.3
        let b = 0.7
        let ab = (f([a + h, b + h]) - f([a + h, b - h]) - f([a - h, b + h]) + f([a - h, b - h])) / (4.0 * h * h)
        let aa = (f([a + h, b]) - 2.0 * f([a, b]) + f([a - h, b])) / (h * h)
        let bb = (f([a, b + h]) - 2.0 * f([a, b]) + f([a, b - h])) / (h * h)
        let row0 = [a, b].hvp(f, [1.0, 0.0]).unwrap()
        let row1 = [a, b].hvp(f, [0.0, 1.0]).unwrap()
        assert row0[1] == row1[0]
        assert (row0[0] - aa).abs() < 1.0e-5 && (row0[1] - ab).abs() < 1.0e-5 && (row1[1] - bb).abs() < 1.0e-5
        // A negative constant base with a constant exponent stays finite.
        println((-2.0).grad(fn(x: F64) { x.pow(2.0) }))
        // A tracked exponent of a negative base has no real derivative.
        println(1.0.grad(fn(x: F64) { (-2.0).pow(x) }).is_err())
        println(0.5.grad(fn(x: F64) { x.to_int().unwrap_or(0).to_f64() }).is_err())
    "#);
    assert_eq!(out.unwrap(), "Ok(-4)\ntrue\ntrue\n");
}

#[test]
fn executed_path_and_aliases_are_preserved() {
    let out = run(r#"
        println([3.0,1.0].grad(fn(p: Array[F64]) {
          let mut copy = p
          copy[1] = copy[0] * 2.0
          if p[0] >= 3.0 && p == [3.0,1.0] { copy[1] } else { p[1] }
        }))
        println([3.0,1.0].grad(fn(p: Array[F64]) { p.sorted()[0] }))
        println(0.0.grad(fn(x: F64) { let ignored = x.abs(); x + x }))
        println(0.0.grad(fn(x: F64) { x.sqrt().stop_gradient() + x }))
        println(0.0.grad(fn(x: F64) { x.sin() + x.cos() }))
    "#)
    .unwrap();
    assert_eq!(out, "Ok([2, 0])\nOk([0, 1])\nOk(2)\nOk(1)\nOk(1)\n");
}

#[test]
fn singular_gradients_and_unsupported_paths_fail_closed() {
    for expr in [
        "x.sqrt()",
        "x.abs()",
        "x.ln()",
        "1.0 / x",
        "x % 2.0",
        "(-1.0).sqrt()",
        "x.second_derivative(fn(y: F64) { y }).unwrap_or(0.0)",
        "x.to_string().to_f64().unwrap_or(0.0)",
        "x.to_fixed(1).unwrap_or(\"0\").to_f64().unwrap_or(0.0)",
        "Quantity[F64, Volt](x).value()",
        "Complex(x, 0.0).abs()",
        "[x, 0.0, 0.0, 0.0].rfft().unwrap().ifft().unwrap()[0].real()",
        "[Complex(x, 0.0), Complex(0.0, 0.0)].ifft().unwrap()[0].real()",
        "[Complex(x, 1.0)].fft().unwrap()[0].real()",
        "(Complex(x, 1.0) * Complex(Quantity[F64, Volt](2.0), Quantity[F64, Volt](0.0))).real().value()",
        "Complex(x, 1.0).to_string().len().to_f64()",
        "{ let z = [x].fft(); x }",
        "{ let a = Json.encode([x]); x }",
    ] {
        let src = format!("println(0.0.grad(fn(x: F64) {{ {expr} }}).is_err())");
        assert_eq!(run(&src).unwrap(), "true\n", "{expr}");
    }
    let out = run(r#"
        println((-1.0).sqrt().grad(fn(x: F64) { 1.0 }).is_err())
        println(0.0.grad(fn(x: F64) { let z = x * 1.0e308; z + z }).is_err())
        println(1.0.grad(fn(x: F64) { x }))
    "#)
    .unwrap();
    assert_eq!(out, "true\ntrue\nOk(1)\n");
}

#[test]
fn traps_unwind_the_scope_and_effects_are_checked() {
    assert_eq!(
        run("let a = 1.0.grad(fn(x: F64) { assert x < 0.0; x })")
            .unwrap_err()
            .code,
        "SHK-R003"
    );
    assert_eq!(
        run("println(2.0.grad(fn(x: F64) { x + x }))").unwrap(),
        "Ok(2)\n"
    );
    for (body, code) in [
        ("let a = 1.0.grad(fn(x: F64) { println(x); x })", "SHK-E001"),
        ("let a = 1.0.grad(fn(x: F64) { true })", "SHK-T001"),
        ("let a = [2.0].grad(fn(x: F64) { x })", "SHK-T001"),
        ("let a = [1].grad(fn(x: Array[Int]) { 1.0 })", "SHK-T001"),
    ] {
        assert_eq!(run(body).unwrap_err().code, code, "{body}");
    }
}

#[test]
fn bounded_tape_handles_long_chains_iteratively() {
    let out = run(r#"
        let long = fn(x: F64) {
          let mut y = x
          for i in 0..<262144 { y = y + 1.0 }
          y
        }
        println(0.0.grad(long))
        println(1.0.grad(fn(x: F64) { long(x) + 1.0 }).is_err())
        let p = (0..<65537).map(fn(i: Int) { 0.0 }).collect()
        println(p.grad(fn(x: Array[F64]) { x[0] }).is_err())
    "#)
    .unwrap();
    assert_eq!(out, "Ok(1)\ntrue\ntrue\n");
}

#[test]
fn tensor_loss_matches_finite_differences_with_shared_weights() {
    assert_eq!(
        run(r#"
        let f = fn(p: Array[F64]) {
          let a = Tensor[F64, 2, 3](p)
          let z = a.matmul(a.transpose()).add_bias(Tensor[F64, 2]([p[2], p[4]]))
          let h = z.tanh()
          (h * h + z).mean()
        }
        let p = [0.1, 0.2, 0.8, -0.4, 0.5, 0.0]
        let eps = 1.0e-6
        match p.value_and_grad(f) {
          Ok(pair) => {
            assert pair.0 == f(p)
            for i in 0..<6 {
              let mut hi = p
              let mut lo = p
              hi[i] = hi[i] + eps
              lo[i] = lo[i] - eps
              assert ((f(hi) - f(lo)) / (2.0 * eps) - pair.1[i]).abs() < 1.0e-7
            }
          },
          Err(e) => println(e),
        }
        let a = Tensor[F64, 3]([-2.0, 0.0, 3.0])
        match a.grad(fn(t: Tensor[F64, 3]) { (t.relu() * t.stop_gradient()).sum() }) {
          Ok(g) => println(g.data()),
          Err(e) => println(e),
        }
    "#)
        .unwrap(),
        "[0, 0, 3]\n"
    );
}

#[test]
fn tensor_losses_reject_unsupported_paths_and_shapes() {
    for expr in [
        "a.solve(Tensor[F64, 1]([1.0]))",
        "a.least_squares(Tensor[F64, 1]([1.0]))",
        "a.to_csv()",
    ] {
        let src = format!(
            "println(1.0.grad(fn(x: F64) {{ let a = Tensor[F64,1,1]([x]); let z = {expr}; x }}).is_err())"
        );
        assert_eq!(run(&src).unwrap(), "true\n", "{expr}");
    }
    for expr in [
        "a.add_bias(Tensor[F32, 2]([1.0, 2.0]))",
        "a.add_bias(Tensor[F64, 1]([1.0]))",
        "a.grad(fn(t: Tensor[F64,1,1]) { t.sum() })",
    ] {
        let src = format!("let a = Tensor[F32,1,1]([1.0]); let z = {expr}");
        assert!(run(&src).is_err(), "{expr}");
    }
}

#[test]
fn hessian_products_respect_mixed_partials_and_matrix_sharing() {
    run(r#"
        let p = [2.0,3.0]
        let f = fn(x: Array[F64]) { x[0]*x[0]*x[1] + x[1]*x[1] }
        assert p.hvp(f,[1.0,0.0]) == Ok([6.0,4.0])
        assert p.hvp(f,[0.0,1.0]) == Ok([4.0,2.0])
        assert p.hvp(f,[1.0]).is_err()
        assert p.hvp(f,[1.0,(-1.0).sqrt()]).is_err()
        assert 0.0.second_derivative(fn(x:F64){ x.abs() }).is_err()
        assert 0.0.second_derivative(fn(x:F64){ let unused=x.sqrt(); x*x }) == Ok(2.0)
        assert 3.0.second_derivative(fn(x:F64){ x*x.stop_gradient() }) == Ok(0.0)
        assert 1.0.hvp(fn(x:F64){ x*x*x },2.0) == Ok(12.0)
        let loss = fn(x:Array[F64]) {
          let t=Tensor[F64,1,2](x)
          let s=t.matmul(t.transpose()).sum()
          s*s
        }
        assert p.hvp(loss,[1.0,-1.0]) == Ok([36.0,-76.0])
        let empty:Array[F64]=[]
        assert empty.hvp(fn(x:Array[F64]){1.0},empty) == Ok([])
    "#)
    .unwrap();
    assert!(run("let a=Tensor[F32,2]([1.0,2.0]); let z=a.hvp(fn(t: Tensor[F32,2]){t.sum()},Tensor[F32,1]([1.0]))").is_err());
    assert!(run("let z=2.0.hvp(fn(t:F64){ t }, [1.0])").is_err());
}

#[test]
fn directional_gradient_agrees_with_independent_centered_differences() {
    let out = run(r#"
       let f = fn(p:Array[F64]){
         let x=p[0]
         let y=p[1]
         x.sin()*y.cos() + x.exp()/y + x.sqrt() + y.ln() - (x*y).tanh()
       }
       let p = [0.75,1.25]
       println(p.hvp(f,[2.0,-3.0]).unwrap_or([]))
       println([0.750002,1.249997].grad(f).unwrap_or([]))
       println([0.749998,1.250003].grad(f).unwrap_or([]))
    "#)
    .unwrap();
    let rows: Vec<[f64; 2]> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    for j in 0..2 {
        let expected = (rows[1][j] - rows[2][j]) / 2e-6;
        assert!((rows[0][j] - expected).abs() < 1e-8, "{rows:?}");
    }
}

#[test]
fn unreachable_singular_tangents_do_not_enter_dense_hessian_products() {
    run(r#"
        let f = fn(x: F64) {
          let a = Tensor[F64,1,1]([x + 1.0])
          let b = Tensor[F64,1,2]([x,x.sqrt()])
          a.matmul(b).data()[0] + b.transpose().matmul(a).data()[0]
        }
        assert 0.0.grad(f) == Ok(2.0)
        assert 0.0.second_derivative(f) == Ok(4.0)
        let reachable = fn(x: F64) {
          let b = Tensor[F64,1,2]([x,x.sqrt()])
          let y = Tensor[F64,1,1]([x+1.0]).matmul(b).data()
          y[0] + 0.0 * y[1]
        }
        assert 0.0.second_derivative(reachable).is_err()
        let mixed = fn(x:F64) {
          let y=Tensor[F64,2]([0.0,x]).sqrt().sum()
          y*y
        }
        assert 1.0.second_derivative(mixed) == Ok(0.0)
        assert 0.0.grad(mixed).is_err()
    "#)
    .unwrap();
}

#[test]
fn nested_grad_agrees_with_hvp_and_centered_differences() {
    run(r#"
        let f = fn(x:F64){ x.sin().exp()/x.sqrt() - x.tanh() + x*x*x }
        let g = fn(x:F64){ x.grad(f).unwrap_or(0.0) }
        for x in [0.25, 0.75, 1.5] {
          let h = 1.0e-5
          let expected = (g(x+h)-g(x-h))/(2.0*h)
          let nested = x.grad(g).unwrap_or(-9999.0)
          assert (nested-expected).abs() < 1.0e-7
          assert (nested-x.second_derivative(f).unwrap_or(0.0)).abs() < 1.0e-12
        }
        let p = [0.75,1.25]
        let loss = fn(v:Array[F64]) {
          let a = Tensor[F64,1,2](v)
          let q = a.matmul(a.transpose()).sum()
          q*q + v[0].sin()/v[1]
        }
        let dot = fn(x:Array[F64]) {
          let v = x.grad(loss).unwrap_or([])
          2.0*v[0]-3.0*v[1]
        }
        let nested = p.grad(dot).unwrap_or([])
        let hv = p.hvp(loss,[2.0,-3.0]).unwrap_or([])
        let hi = [0.750002,1.249997].grad(loss).unwrap_or([])
        let lo = [0.749998,1.250003].grad(loss).unwrap_or([])
        for i in 0..<2 {
          assert (nested[i]-hv[i]).abs() < 1.0e-12
          assert (nested[i]-(hi[i]-lo[i])/2.0e-6).abs() < 1.0e-7
        }
    "#)
    .unwrap();
}

#[test]
fn inner_inputs_are_distinct_from_captures_and_errors_restore_the_parent() {
    run(r#"
        assert 3.0.grad(fn(x:F64) {
          x.grad(fn(y:F64){ x*y }).unwrap_or(0.0)
        }) == Ok(1.0)
        assert 3.0.grad(fn(x:F64) {
          let a=x*x
          let b=a.grad(fn(y:F64){ y*y*x }).unwrap_or(0.0)
          let c=a.grad(fn(y:F64){ y*y*x.stop_gradient() }).unwrap_or(0.0)
          b+c
        }) == Ok(90.0)
        assert 2.0.grad(fn(x:F64) {
          let pair=x.value_and_grad(fn(y:F64){ y*y*x }).unwrap_or((0.0,0.0))
          pair.0+pair.1
        }) == Ok(20.0)
        assert 2.0.grad(fn(x:F64) {
          x.grad(fn(y:F64){ y.grad(fn(z:F64){z}).unwrap_or(0.0) }).unwrap_or(0.0)
        }).is_err()
        assert 1.0.grad(fn(x:F64){ x*x }) == Ok(2.0)
    "#)
    .unwrap();
    let trap = "let a=2.0.grad(fn(x:F64){ x.grad(fn(y:F64){ assert false; y }).unwrap_or(0.0) })";
    assert_eq!(run(trap).unwrap_err().code, "SHK-R003");
    assert_eq!(run("println(1.0.grad(fn(x:F64){x}))").unwrap(), "Ok(1)\n");
}

#[test]
fn tensor_pullbacks_match_first_and_second_centered_differences() {
    run(r#"
        let f=fn(v:Tensor[F64,2,3]) {
          let p=(v.exp()/v.sqrt()).softmax()
          (p*v.tanh().relu()).row_sum().mean()+v.row_max().sum()+v.row_mean().max()
        }
        let x=Tensor[F64,2,3]([0.1,0.25,1.0,0.5,1.7,0.75])
        let d=Tensor[F64,2,3]([1.0,-2.0,1.0,0.0,1.0,-1.0])
        let e=Tensor[F64,2,3]([1.0e-6,-2.0e-6,1.0e-6,0.0,1.0e-6,-1.0e-6])
        let g=fn(v:Tensor[F64,2,3]) { v.grad(f).unwrap_or(v) }
        let nested=x.grad(fn(v:Tensor[F64,2,3]){(g(v)*d).sum()}).unwrap_or(x).data()
        let hv=x.hvp(f,d).unwrap_or(d).data()
        assert ((g(x)*d).sum()-(f(x+e)-f(x-e))/2.0e-6).abs()<1.0e-8
        let diff=(g(x+e)-g(x-e)).data()
        for i in 0..<6 {
          assert (nested[i]-hv[i]).abs()<1.0e-12
          assert (hv[i]-diff[i]/2.0e-6).abs()<1.0e-7
        }
        let a=Tensor[F64,3]([3.0,3.0,-1.0])
        assert a.grad(fn(t:Tensor[F64,3]){t.max()}).unwrap_or(a).data()==[0.5,0.5,0.0]
    "#)
    .unwrap();
    assert!(run("let t=Tensor[F64,1]([1.0]).row_sum()").is_err());
}

fn run_program(src: &str) -> Fallible<String> {
    let program = parse(src)?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn struct_parameters_differentiate_field_by_field() {
    // ADR 0165: one grad over a struct equals one grad per field.
    let out = run_program(
        r#"
struct Layer { w: Tensor[F64, 2, 2], b: Tensor[F64, 2] }
struct Model { layer: Layer, scale: F64, extra: Array[F64], pair: (F64, Tensor[F32, 1]) }

fn loss(m: Model) -> F64 {
  let x = Tensor[F64, 1, 2]([1.0, 2.0])
  let h = x.matmul(m.layer.w).add_bias(m.layer.b).tanh()
  let s = m.extra[0] * m.extra[1]
  h.sum() * m.scale + s * s + m.pair.0 * m.pair.1.sum()
}

fn main() effects { Console } {
  let m = Model {
    layer: Layer { w: Tensor[F64, 2, 2]([0.1, -0.2, 0.3, 0.4]), b: Tensor[F64, 2]([0.0, 0.5]) },
    scale: 2.0,
    extra: [1.5, -1.0],
    pair: (3.0, Tensor[F32, 1]([0.25])),
  }
  let (l, g) = m.value_and_grad(loss).unwrap()
  assert l == loss(m)
  let gw = m.layer.w.grad(fn(w: Tensor[F64, 2, 2]) { loss(Model { layer: Layer { w: w, ..m.layer }, ..m }) }).unwrap()
  let gb = m.layer.b.grad(fn(b: Tensor[F64, 2]) { loss(Model { layer: Layer { b: b, ..m.layer }, ..m }) }).unwrap()
  let gs = m.scale.grad(fn(s: F64) { loss(Model { scale: s, ..m }) }).unwrap()
  let ge = m.extra.grad(fn(e: Array[F64]) { loss(Model { extra: e, ..m }) }).unwrap()
  assert g.layer.w == gw && g.layer.b == gb && g.scale == gs && g.extra == ge
  assert g.pair.0 == 0.25 && g.pair.1.data() == [3.0]
  println(g.extra)
  // H v with v = m: the Array block of the Hessian is [[2, -6], [-6, 4.5]].
  let hv = m.hvp(loss, m).unwrap()
  println((hv.extra, hv.pair.0, hv.pair.1.data()))
  // An inner grad inside a struct grad records a nested derivative.
  let pair = (2.0, 5.0)
  println(pair.grad(fn(q: (F64, F64)) { q.0.grad(fn(x: F64) { x * x * q.1 }).unwrap_or(0.0) }))
  // Non-finite inputs are rejected like any other gradient input.
  println((1.0, [0.0 / 0.0]).grad(fn(q: (F64, Array[F64])) { q.0 }))
}
"#,
    )
    .unwrap();
    assert_eq!(
        out,
        "[3, -4.5]\n([9, -13.5], 0.25, [3])\nOk((10, 4))\nErr(\"non-finite value or derivative\")\n"
    );
}

#[test]
fn struct_gradients_reject_fields_that_are_not_parameters() {
    let fails = |src: &str, needle: &str| {
        let message = run_program(src).unwrap_err().message;
        assert!(message.contains(needle), "{message}");
    };
    fails(
        "struct B { w: F64, name: String }\nfn main() { let _ = B { w: 1.0, name: \"x\" }.grad(fn(b: B) { b.w }) }",
        "B contains String",
    );
    fails(
        "struct P { w: F64, invariant w > 0.0 }\nfn main() { let _ = P.try_from(1.0).unwrap().grad(fn(p: P) { p.w }) }",
        "invariant",
    );
    fails(
        "fn main() { let _ = (1.0, 2).grad(fn(p: (F64, Int)) { p.0 }) }",
        "contains Int",
    );
    // A field named grad is still called like a function field.
    let out = run_program(
        "struct F { grad: fn(F64) -> F64 }\nfn main() effects { Console } { println(F { grad: fn(x: F64) { x + 1.0 } }.grad(1.0)) }",
    )
    .unwrap();
    assert_eq!(out, "2\n");
}

#[test]
fn tensor_map_records_each_element_for_gradients() {
    // ADR 0165: map applies an F64 callback per element, inside grad too.
    let out = run_program(
        r#"
fn main() effects { Console } {
  let t = Tensor[F64, 2, 2]([0.5, -1.0, 2.0, 0.0])
  assert t.map(fn(x: F64) { x.tanh() }) == t.tanh()
  let g1 = t.grad(fn(p: Tensor[F64, 2, 2]) { p.map(fn(x: F64) { x.tanh() * 3.0 }).sum() }).unwrap()
  let g2 = t.grad(fn(p: Tensor[F64, 2, 2]) { (p.tanh() * 3.0).sum() }).unwrap()
  assert g1 == g2
  let h1 = t.hvp(fn(p: Tensor[F64, 2, 2]) { p.map(fn(x: F64) { x * x * x }).sum() }, t).unwrap()
  println(h1.data())
  println(Tensor[F32, 2]([1.0, 3.0]).map(fn(x: F64) { x / 3.0 }).data())
  println(t.grad(fn(p: Tensor[F64, 2, 2]) { p.map(fn(x: F64) { x.sqrt() }).sum() }))
}
"#,
    )
    .unwrap();
    assert_eq!(
        out,
        "[1.5, 6, 24, 0]\n[0.3333333432674408, 1]\nErr(\"non-finite value or derivative\")\n"
    );
}
