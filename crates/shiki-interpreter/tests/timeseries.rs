use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn run(source: &str) -> String {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut output = Vec::new();
    check(&program).unwrap().run(&mut output).unwrap();
    String::from_utf8(output).unwrap()
}

#[test]
fn calibrated_samples_and_gaps() {
    assert_eq!(
        run(include_str!("../../../examples/timeseries.shiki")),
        "[Some(0), Some(1), None, Some(4)]\n[Some(-1), None, None, Some(1)]\n"
    );
}

#[test]
fn exact_utc_alignment_preserves_gaps_and_metadata() {
    run(r#"
import std.signal as sig
import std.time as time
fn verify() -> Result[Bool, String] {
  let start = time.parse("2026-01-01T09:00:00+09:00")?
  let a = time.parse("2026-01-01T00:00:00Z")?
  let b = time.from_millis(a.millis + 10)?
  let c = time.from_millis(a.millis + 20)?
  let d = time.from_millis(a.millis + 30)?
  let k = sig.Calibration { gain: -0.5, offset: 1.0 }
  let s: sig.TimeSeries[Int] = sig.series([start, b, c], [Some(1), None, Some(3)], "°C", k)?
  let target = [a, time.from_millis(a.millis + 9)?, b, c, d]
  let y = sig.align(s, target)?
  assert y.timestamps == target && y.unit == "°C" && y.calibration == k
  assert y.values == [Some(1), None, None, Some(3), None]
  assert sig.align(s, [c, d])?.values == [Some(3), None]
  assert sig.align(s, [a, start]).is_err()
  assert sig.align(s, [b, a]).is_err()
  assert sig.align(s, []).is_err()
  assert sig.series([a, a], [Some(1), Some(2)], "V", k).is_err()
  assert sig.series([a, b], [Some(2)], "V", k).is_err()
  assert sig.series([a], [Some(1)], " ", k).is_err()
  assert sig.series([a], [Some(1)], "V\0", k).is_err()
  let off_grid = sig.series([a, b, d], [Some(2.0), None, Some(3.0)], "V", k)?
  assert sig.regular(off_grid, time.Duration { millis: 10 }).is_err()
  let on_grid = sig.align(off_grid, [a, b, c, d])?
  let x = sig.regular(on_grid, time.Duration { millis: 10 })?
  assert sig.calibrated(x)? == [Some(0.0), None, None, Some(-0.5)]
  Ok(true)
}
fn main() { assert verify().unwrap_or(false) }
"#);
}

#[test]
fn regular_signals_reject_overflow_nonfinite_values_and_bad_metadata() {
    run(r#"
import std.signal as sig
import std.time as time
fn verify() -> Result[Bool, String] {
  let t = time.from_millis(1)?
  let p = time.Duration { millis: 1 }
  let huge = time.Duration { millis: 9223372036854775807 }
  let k = sig.Calibration { gain: 2.0, offset: 1.0 }
  let values = [Some(1.0), Some(2.0)]
  let nan = (-1.0).sqrt()
  assert sig.sampled(t, p, [], "V", k).is_err()
  assert sig.sampled(t, time.Duration { millis: 0 }, values, "V", k).is_err()
  assert sig.sampled(t, time.Duration { millis: -1 }, values, "V", k).is_err()
  assert sig.sampled(t, huge, values, "V", k).is_err()
  assert sig.sampled(t, huge, [None, None, None], "V", k).is_err()
  let outside = time.Timestamp { millis: 9223372036854775807 }
  assert sig.sampled(outside, p, [None], "V", k).is_err()
  assert sig.sampled(t, p, [Some(nan)], "V", k).is_err()
  assert sig.sampled(t, p, [Some(1.0e308)], "V", k).is_err()
  assert sig.sampled(t, p, values, "V", sig.Calibration { gain: 0.0, offset: 0.0 }).is_err()
  assert sig.sampled(t, p, values, "V", sig.Calibration { gain: 1.0, offset: nan }).is_err()
  let x = sig.sampled(t, p, values, "V", k)?
  let forged = sig.Signal { series: x.series, period: huge }
  assert sig.calibrated(forged).is_err()
  assert sig.smooth(forged, 0.5).is_err()
  let missing = sig.sampled(t, p, [None], "V", k)?
  assert sig.calibrated(missing)?[0].is_none()
  Ok(true)
}
fn main() { assert verify().unwrap_or(false) }
"#);
}

#[test]
fn subtraction_uses_both_calibrations_and_smoothing_restarts_after_gaps() {
    run(r#"
import std.signal as sig
import std.time as time
fn verify() -> Result[Bool, String] {
  let t = time.from_millis(-10)?
  let p = time.Duration { millis: 10 }
  let k = sig.Calibration { gain: 0.5, offset: -1.0 }
  let identity = sig.Calibration { gain: 1.0, offset: 0.0 }
  let values = [Some(2.0), Some(4.0), Some(6.0), None, Some(8.0)]
  let x = sig.sampled(t, p, values, "V", k)?
  let y = sig.sampled(t, p, [None, Some(0.0), Some(4.0), Some(5.0), Some(6.0)], "V", identity)?
  let z = sig.subtract(x, y)?
  assert z.series.calibration == identity
  assert sig.calibrated(z)? == [None, Some(1.0), Some(-2.0), None, Some(-3.0)]
  assert sig.subtract(x, sig.sampled(t, p, values, "mV", k)?).is_err()
  assert sig.subtract(x, sig.sampled(time.add(t, p)?, p, values, "V", k)?).is_err()
  assert sig.subtract(x, sig.sampled(t, time.Duration { millis: 5 }, values, "V", k)?).is_err()
  let smoothed = sig.smooth(x, 0.5)?
  assert smoothed.series.values == [Some(2.0), Some(3.0), Some(4.5), None, Some(8.0)]
  assert smoothed.period == p && smoothed.series.timestamps == x.series.timestamps
  assert smoothed.series.calibration == k && smoothed.series.unit == "V"
  assert sig.smooth(x, 1.0)? == x && x.series.values == values
  assert sig.smooth(x, 0.0).is_err() && sig.smooth(x, 1.1).is_err()
  assert sig.smooth(x, (-1.0).sqrt()).is_err()
  let large = sig.sampled(t, p, [Some(1.0e308), Some(-1.0e308)], "V", identity)?
  let opposite = sig.sampled(t, p, [Some(-1.0e308), Some(1.0e308)], "V", identity)?
  assert sig.smooth(large, 0.5)?.series.values[1] == Some(0.0)
  assert sig.subtract(large, opposite).is_err()
  Ok(true)
}
fn main() { assert verify().unwrap_or(false) }
"#);
}
