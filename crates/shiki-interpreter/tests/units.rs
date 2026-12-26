use shiki_interpreter::check;
use shiki_syntax::{Fallible, load};
use std::io::ErrorKind;

fn run(src: &str) -> Fallible<String> {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

#[test]
fn battery_example_and_significant_figures() {
    assert_eq!(
        run(include_str!("../../../examples/units.shiki")).unwrap(),
        "100\n100.0 mAh/g\n0.625 mA/cm²\n1.20 mS/cm\n4.1164049935e-21 Joule\n0.025693 eV\n"
    );
    let src = r#"
fn main() effects { Console } {
  println(Quantity[F64, Joule](1.0e-9))
  println(Quantity[F64, Meter](1.0e10))
  println(Quantity[F64, Meter](0.0).format_unit(Meter, 3))
  println(Quantity[F64, Milli[Volt]](-12.5).format_unit(Milli[Volt], 2))
  println(Quantity[F64, Volt](9.9999).format_unit(Volt, 3))
  println(Quantity[F64, eV](1.0).format_unit(Joule, 5))
}
"#;
    assert_eq!(
        run(src).unwrap(),
        "1e-9 Joule\n1e10 Meter\n0.00 m\n-12 mV\n10.0 V\n1.6022e-19 J\n"
    );
    for n in [0, 18] {
        let src = format!("fn main() {{ let s = Quantity[F64, Ohm](1.0).format_unit(Ohm, {n}) }}");
        assert_eq!(run(&src).unwrap_err().code, "SHK-R007");
    }
}

#[test]
fn normalize_scaling_at_construction_and_convert_arbitrary_expressions() {
    run(r#"
fn voltage(v: Quantity[F64, Milli[Volt]]) -> Quantity[F64, Volt] { v }
fn main() {
  let v: Quantity[F64, Milli[Volt]] = voltage(Quantity[F64, Volt](1.25))
  assert v.to(Milli[Volt]) == 1250.0
  assert v == Quantity[F64, Milli[Volt]](1250.0)
  assert v == Quantity[F64, Volt].from_milli(1250.0)
  assert Quantity[F64, Milli[Ampere] * Hour / Gram](1.0).to(Coulomb / Kilogram) == 3600.0
  let conductance = Quantity[F64, Milli[Siemens] / Centi[Meter]](12.5)
  assert (conductance.to(SiemensPerMeter) - 1.25).abs() < 1e-14
  assert (conductance.to(Milli[Siemens] / Centi[Meter]) - 12.5).abs() < 1e-14
  let one = Quantity[F64, ElectronVolt](1.0)
  assert one.to(Joule) == 1.602176634e-19
  assert Quantity[F64, Joule](1.602176634e-19).to(eV) == 1.0
  assert Quantity[F64, Minute](60.0).to(Hour) == 1.0
  assert Quantity[F64, Milli[Liter]](1000.0).to(CubicMeter) == 0.001
  assert Quantity[F64, Angstrom](1.0).to(Meter) == 1.0e-10
  assert Quantity[F64, Å](1.0).to(Pico[Meter]) == 100.0
  assert Quantity[F64, atm](1.0).to(bar) == 1.01325
  let volume = Quantity[F64, Centi[Meter] ^ 3](10.0)
  assert (volume.to(Milli[Liter]) - 10.0).abs() < 1e-12
  assert Quantity[F64, Joule / (Ampere * Second)](1.0).to(Volt) == 1.0
}
"#)
    .unwrap();
}

#[test]
fn absolute_temperature_and_differences_are_distinct() {
    run(r#"
fn main() {
  let ice: Quantity[F64, Kelvin] = Quantity[F64, Celsius](0.0)
  assert ice.to(Kelvin) == 273.15
  assert (ice.to(Fahrenheit) - 32.0).abs() < 1.0e-10
  let steam = Quantity[F64, Fahrenheit](212.0)
  assert (steam.to(Celsius) - 100.0).abs() < 1.0e-10
  let difference: Quantity[F64, DeltaCelsius] = steam - ice
  assert (difference.to(DeltaFahrenheit) - 180.0).abs() < 1.0e-10
  let step = Quantity[F64, DeltaFahrenheit](18.0)
  assert step.to(DeltaKelvin) == 10.0
  assert (ice + step).to(Celsius) == 10.0
  assert (step + ice).to(Celsius) == 10.0
  assert (ice - step).to(Celsius) == -10.0
}
"#)
    .unwrap();
}

#[test]
fn powers_and_constants_preserve_dimensions() {
    run(r#"
import std.constants as c
fn main() {
  let v = Quantity[F64, Meter](-4.0)
  assert (v ** 2).sqrt() == v.abs()
  assert v.pow(0).to(One) == 1.0
  assert v.powi(-2).to(One / SquareMeter) == 0.0625
  assert v.min(Quantity[F64, Centi[Meter]](-500.0)).to(Meter) == -5.0
  assert v.max(v.abs()).to(Meter) == 4.0
  let speed = Quantity[F64, SquareMeter / Second ^ 2](25.0).sqrt()
  assert speed.to(MeterPerSecond) == 5.0
  assert (c.F().to(Coulomb / Mole) - 96485.33212331).abs() < 1e-7
  assert (c.R().to(Joule / (Mole * Kelvin)) - 8.31446261815324).abs() < 1e-13
  assert c.R() == c.k_B() * c.N_A()
  assert c.e() * Quantity[F64, Volt](1.0) == Quantity[F64, eV](1.0)
  assert c.h().to(Joule * Second) == 6.62607015e-34
  assert c.c().to(MeterPerSecond) == 299792458.0
}
"#)
    .unwrap();
}

#[test]
fn dimensional_errors_are_static() {
    for expr in [
        "Quantity[F64, Volt](1.0).to(Milli[Ampere])",
        "Quantity[F64, Milli[Siemens]](1.0).format_unit(SiemensPerMeter, 4)",
        "Quantity[F64, Celsius](1.0).to(DeltaKelvin)",
        "Quantity[F64, DeltaKelvin](1.0).to(Fahrenheit)",
        "Quantity[F64, Kelvin](1.0) + Quantity[F64, Celsius](1.0)",
        "Quantity[F64, DeltaKelvin](1.0) - Quantity[F64, Kelvin](1.0)",
        "Quantity[F64, Milli[Celsius]](1.0)",
        "Quantity[F64, Joule / Fahrenheit](1.0)",
        "Quantity[F64, Celsius ^ 2](1.0)",
        "Quantity[F64, Volt](1.0).sqrt()",
        "Quantity[F64, Volt](1.0).min(Quantity[F64, Watt](1.0))",
        "Quantity[F64, Meter](1.0).powi(n)",
        "Quantity[F64, Meter](1.0) ** n",
        "Quantity[F64, SquareMeter](1.0).powi(32767)",
        "Quantity[F64, Milli[Meter] ^ 200](1.0)",
        "Quantity[F64, Hour ^ 200](1.0)",
    ] {
        let src = format!("fn main() {{ let n = 2; let x = {expr} }}");
        let err = load(&src, |_, _| Err(ErrorKind::NotFound.into()))
            .and_then(|p| check(&p).map(|_| ()))
            .unwrap_err();
        assert_eq!(err.code, "SHK-T010", "{expr}: {err:?}");
    }
}

#[test]
fn ordinary_to_method_can_still_take_variables_and_parentheses() {
    run(r#"
struct Sample { x: Int }
impl Sample { fn to(self: Sample, n: Int) -> Int { self.x + n } }
fn main() {
  let h = 4
  let s = Sample { x: 5 }
  assert s.to(h) == 9
  assert s.to((h)) == 9
  assert Quantity[F64, Watt](2.0).to((Joule / Second)) == 2.0
}
"#)
    .unwrap();
}

#[test]
fn ratio_of_like_quantities_prints_as_a_plain_number() {
    let src = r#"
fn main() effects { Console } {
  let ratio = Quantity[F64, Meter](3.0) / Quantity[F64, Meter](2.0)
  println(ratio)
  println([ratio, Quantity[F64, One](2.0e10)])
  println(Quantity[F64, Hertz](2.0) * Quantity[F64, Second](4.0))
}
"#;
    assert_eq!(run(src).unwrap(), "1.5\n[1.5, 2e10]\n8\n");
}

#[test]
fn quantity_nan_observes_arithmetic_but_preserves_the_input_sign() {
    let src = r#"
fn main() effects { Console } {
  let n = -(0.0 / 0.0)
  let a = Quantity[F64, SquareMeter](n)
  let b = Quantity[F64, SquareMeter](1.0)
  println(a.value().to_bits())
  println((-a).value().to_bits())
  println(n.sqrt().to_bits())
  println(a.sqrt().value().to_bits())
  println((a + b).value().to_bits())
  println((a - b).value().to_bits())
  println((a * b).value().to_bits())
  println((a / b).value().to_bits())
  println((a * 2.0).value().to_bits())
  println((2.0 * a).value().to_bits())
  println((a / 2.0).value().to_bits())
  println((2.0 / a).value().to_bits())
}
"#;
    assert_eq!(
        run(src).unwrap(),
        format!(
            "18444492273895866368\n{}",
            "9221120237041090560\n".repeat(11)
        )
    );

    // The direct Rust subset does not include U64. Check that the same
    // expressions use the scalar guard before being printed as F64.
    let direct = src.replace(".to_bits()", "");
    let program = load(&direct, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let (code, _) = check(&program).unwrap().lower_native().unwrap();
    // The initial division, both square roots and eight binary operations.
    assert_eq!(code.matches("bulk::canon_nan(").count(), 11);
}
