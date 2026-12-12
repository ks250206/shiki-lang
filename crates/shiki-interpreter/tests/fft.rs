use shiki_interpreter::check;
use shiki_syntax::{Fallible, parse};

fn run(src: &str) -> Fallible<String> {
    let program = parse(src)?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn forward_and_inverse_match_the_direct_complex_dft() {
    for n in [1, 2, 4, 8, 16, 32, 64] {
        let input: Vec<_> = (0..n)
            .map(|i| {
                (
                    ((17 * i + 2) % 11) as f64 - 5.0,
                    ((7 * i + 1) % 13) as f64 - 6.0,
                )
            })
            .collect();
        let items = input
            .iter()
            .map(|(re, im)| format!("Complex({re:?},{im:?})"))
            .collect::<Vec<_>>()
            .join(",");
        for (method, sign, scale) in [("fft", -1.0, 1.0), ("ifft", 1.0, 1.0 / n as f64)] {
            let src = format!(
                r#"
                fn main() effects {{ Console }} {{
                  match [{items}].{method}() {{
                    Ok(zs) => for z in zs {{ println(z.real()); println(z.imag()) }},
                    Err(e) => println(e),
                  }}
                }}"#
            );
            let actual = run(&src)
                .unwrap()
                .lines()
                .map(|x| x.parse::<f64>().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(actual.len(), 2 * n);
            for k in 0..n {
                let mut expected = (0.0, 0.0);
                for (i, (a, b)) in input.iter().enumerate() {
                    let theta = sign * std::f64::consts::TAU * (i * k) as f64 / n as f64;
                    expected.0 += a * theta.cos() - b * theta.sin();
                    expected.1 += a * theta.sin() + b * theta.cos();
                }
                for (x, y) in [(actual[2 * k], expected.0), (actual[2 * k + 1], expected.1)] {
                    assert!(
                        (x - y * scale).abs() < 1e-10,
                        "{n} {method} bin {k}: {x}, {y}"
                    );
                }
            }
        }
    }
}

#[test]
fn real_input_retains_dimensions_and_inverse_normalizes() {
    let source = r#"
        fn test() -> Result[Int,String] {
            let u = Quantity[F64, Volt](2.0)
            let z: Array[Complex[Quantity[F64, Volt]]] = [u,u,u,u].fft()?
            assert z[0].real() == u * 4.0
            assert z[2].abs().value() == 0.0
            let w = z.ifft()?
            assert w.iter().all(fn(x: Complex[Quantity[F64, Volt]]) { x.real() == u })
            let h = Complex(1.7e308, 0.0)
            let big = [h,h].ifft()?
            assert big[0].real() == h.real()
            let y = [1.0, -1.0, 1.0, -1.0].fft()?
            assert y[2].real() == 4.0
            Ok(y.len())
        }
        fn main() effects { Console } { println(test()) }
    "#;
    assert_eq!(run(source).unwrap(), "Ok(4)\n");
    for expr in [
        "[1,2].fft()",
        "[1.0].ifft()",
        "[true].fft()",
        "1.sin()",
        "Quantity[F64, Volt](0.0).sin()",
    ] {
        let src = format!("fn main() {{ let x = {expr} }}");
        assert_eq!(run(&src).unwrap_err().code, "SHK-T001", "{expr}");
    }
    let wrong_unit = source.replace(
        "Array[Complex[Quantity[F64, Volt]]]",
        "Array[Complex[Quantity[F64, Ohm]]]",
    );
    assert_eq!(run(&wrong_unit).unwrap_err().code, "SHK-T001");
}

#[test]
fn dynamic_lengths_and_nonfinite_components_return_errors() {
    let out = run(r#"
        fn main() effects { Console } {
          let empty: Array[F64] = []
          println(empty.fft().is_err())
          println([1.0,2.0,3.0].fft().is_err())
          println((0..<131072).map(fn(i: Int) { 1.0 }).collect().fft().is_err())
          println([Complex(0.0,(-1.0).sqrt())].ifft().is_err())
          println([1.7e308,1.7e308].fft().is_err())
          println((0..<65536).map(fn(i: Int) { 1.0 }).collect().fft().is_ok())
        }"#)
    .unwrap();
    assert_eq!(out, "true\n".repeat(6));
}
