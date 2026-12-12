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
    for n in [
        1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 15, 16, 23, 30, 31, 32, 63, 64, 97,
    ] {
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
          println([1.0,2.0,3.0].fft().is_ok())
          println((0..<131072).map(fn(i: Int) { 1.0 }).collect().fft().is_err())
          println([Complex(0.0,(-1.0).sqrt())].ifft().is_err())
          println([1.7e308,1.7e308].fft().is_err())
          println((0..<65536).map(fn(i: Int) { 1.0 }).collect().fft().is_ok())
        }"#)
    .unwrap();
    assert_eq!(out, "true\n".repeat(6));
}

#[test]
fn one_sided_coefficients_and_windows_preserve_dimensions() {
    let out = run(r#"
        fn inspect() -> Result[Int,String] {
          let u=Quantity[F64,Volt](1.0)
          let ones=[u,u,u,u]
          let black: Array[Quantity[F64,Volt]]=ones.window("blackman")?
          let ham=ones.window("hamming")?
          let hann=ones.window("hann")?
          assert ones.window("rectangular")? == ones
          for i in 0..<4 {
            assert (black[i].value()-[0.0,0.34,1.0,0.34][i]).abs() < 1.0e-14
            assert (ham[i].value()-[0.08,0.54,1.0,0.54][i]).abs() < 1.0e-14
            assert (hann[i].value()-[0.0,0.5,1.0,0.5][i]).abs() < 1.0e-14
          }
          let xs=[u,u*2.0,u*3.0,u*4.0,u*5.0]
          let full=xs.fft()?
          let half:Array[Complex[Quantity[F64,Volt]]]=xs.rfft()?
          assert half.len()==3
          assert half[0].imag().value()==0.0
          for i in 0..<3 { assert (half[i]-full[i]).abs().value()<1.0e-12 }
          let f32=[1.0.to_f32(),1.0.to_f32(),1.0.to_f32()]
          let weights: Array[F32]=f32.window("hamming")?
          assert (weights[0].to_f64()-0.08).abs()<1.0e-7
          let coeff: Array[Complex[F64]]=f32.rfft()?
          assert (coeff[0].real()-3.0).abs()<1.0e-12
          let even=[1.0,-1.0,1.0,-1.0].rfft()?
          assert even[2] == Complex(4.0,0.0)
          let c=[Complex(u,u)].window("hann")?
          assert c[0]==Complex(u,u)
          assert ones.window("invalid").is_err()
          assert [(-1.0).sqrt()].window("hann").is_err()
          let empty:Array[F64]=[]
          assert empty.window("blackman").is_err()
          assert empty.rfft().is_err()
          let extreme=Complex(1.7e308,0.0)
          let inv=[extreme,extreme,extreme].ifft()?
          assert (inv[0].real()/1.7e308-1.0).abs()<1.0e-12
          Ok(even.len())
        }
        fn main() effects { Console } {println(inspect())}
    "#)
    .unwrap();
    assert_eq!(out, "Ok(3)\n");
    for expr in [
        "[Complex(1.0,2.0)].rfft()",
        "[1,2].rfft()",
        "[true].window(\"hann\")",
    ] {
        let src = format!("fn main() {{ let x={expr} }}");
        assert_eq!(run(&src).unwrap_err().code, "SHK-T001");
    }
}

#[test]
fn odd_voltage_spectrum_doubles_the_last_bin_and_compensates_window_gain() {
    let src = r#"
        import signal
        fn inspect() -> Result[Int,String] {
          let rate=Quantity[F64,Hz](9.0)
          let wave=(0..<9).map(fn(i:Int) {
            Quantity[F64,Volt]((6.283185307179586*4.0*i.to_f64()/9.0).cos())
          }).collect()
          let r=signal.analyze(wave,rate,false)?
          assert r.max_error_v<1.0e-12
          assert (r.bins[4].amplitude_v-1.0).abs()<1.0e-12
          let dc=(0..<9).map(fn(i:Int) { Quantity[F64,Volt](2.0) }).collect()
          for w in ["rectangular","hann","hamming","blackman"] {
            let t=signal.analyze_window(dc,rate,w)?
            assert (t.bins[0].amplitude_v-2.0).abs()<1.0e-12
          }
          Ok(r.bins.len())
        }
        fn main() effects { Console } { println(inspect()) }
    "#;
    let program = shiki_syntax::load(src, |_, _| {
        Ok(include_str!("../../../examples/fft/signal.shiki").to_owned())
    })
    .unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(out, b"Ok(5)\n");
}

#[test]
fn largest_bluestein_embedding_round_trips_a_shifted_impulse() {
    let out = run(r#"
        fn inspect()->Result[Int,String] {
            let x=(0..<65535).map(fn(i:Int) { if i==65534 {1.0} else {0.0} }).collect()
            let bins=x.fft()?
            let y=bins.ifft()?
            assert (bins[32767].abs()-1.0).abs()<1.0e-10
            assert (y[65534].real()-1.0).abs()<1.0e-10
            assert y[0].abs()<1.0e-10
            Ok(y.len())
        }
        fn main() effects {Console} {println(inspect())}
    "#)
    .unwrap();
    assert_eq!(out, "Ok(65535)\n");
}
