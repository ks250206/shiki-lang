use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn verify(body: &str) {
    let src = format!(
        r#"
import std.signal as sig
import std.numeric as num
fn main() -> Result[Unit, String] {{
  {body}
  Ok(())
}}
"#
    );
    let program = load(&src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    check(&program).unwrap().run(&mut Vec::new()).unwrap();
}

#[test]
fn noisy_gaussian_recovers_position_area_height_and_fwhm() {
    verify(
        r#"
  let x = (0..<241).map(fn(i: Int) { (i - 120).to_f64() * 0.05 }).collect()
  let y = (0..<241).map(fn(i: Int) {
    let z = x[i] - 0.5
    let noise = ((i * 47) % 31 - 15).to_f64() * 0.001
    3.0 * (-0.5 * z * z).exp() + 0.4 + 0.1 * x[i] + 0.02 * x[i] * x[i] + noise
  }).collect()
  let anchors = (0..<241).filter(fn(i: Int) { x[i].abs() > 5.0 }).collect()
  let centered = sig.subtract_baseline(x, y, anchors, 2)?
  let smooth = sig.savitzky_golay(centered, 15, 3, 0, 0.05)?
  let peaks = sig.find_peaks(smooth, 2.0, 20.0, 2.5)?
  assert peaks.len() == 1
  let p = peaks[0]
  assert (x[p.index] - 0.5).abs() <= 0.05
  assert (p.height - 3.0).abs() < 0.01
  assert (p.prominence - 3.0).abs() < 0.01
  assert (p.width * 0.05 - 2.0 * (2.0 * 2.0.ln()).sqrt()).abs() < 0.02
  let area = num.trapezoid(x, smooth)?
  let expected = 3.0 * 6.283185307179586.sqrt()
  assert (area / expected - 1.0).abs() < 0.005
  assert num.cumulative_trapezoid(x, smooth)?[240] == area
"#,
    );
}

#[test]
fn prominence_stops_at_higher_peaks_and_plateaus_count_once() {
    verify(
        r#"
  let y = [0.0,4.0,4.0,2.0,3.0,0.0]
  let p = sig.find_peaks(y, 0.0, 0.0, 0.0)?
  assert p.len() == 2
  assert p[0].index == 1 && p[0].prominence == 4.0
  assert p[0].left == 0.5 && p[0].right == 3.0 && p[0].width == 2.5
  assert p[1].index == 4 && p[1].prominence == 1.0
  assert (p[1].width - 2.0 / 3.0).abs() < 1.0e-12
  assert sig.find_peaks(y, 4.0, 0.0, 0.0)? == [p[0]]
  assert sig.find_peaks(y, 0.0, 2.5, 0.0)? == [p[0]]
  assert sig.find_peaks(y, 0.0, 0.0, 1.1)? == [p[0]]
  let twins = sig.find_peaks([0.0,3.0,2.0,3.0,0.0], 3.0, 0.0, 3.0)?
  assert twins.len() == 2 && twins[0].width == 3.0 && twins[1].width == 3.0
  assert sig.find_peaks([2.0,2.0,2.0,1.0],0.0,0.0,0.0)?.is_empty()
"#,
    );
}

#[test]
fn exact_polynomial_derivatives_include_both_edges() {
    verify(
        r#"
  let x = (0..<17).map(fn(i: Int) { (i - 8).to_f64() * 0.25 }).collect()
  let y = x.iter().map(fn(t: F64) { t * t * t - 2.0 * t + 1.0 }).collect()
  let smooth = sig.savitzky_golay(y, 7, 3, 0, 0.25)?
  let first = sig.savitzky_golay(y, 7, 3, 1, 0.25)?
  let second = sig.savitzky_golay(y, 7, 3, 2, 0.25)?
  let third = sig.savitzky_golay(y, 7, 3, 3, 0.25)?
  for i in 0..<x.len() {
    assert (smooth[i] - y[i]).abs() < 1.0e-11
    assert (first[i] - 3.0 * x[i] * x[i] + 2.0).abs() < 1.0e-11
    assert (second[i] - 6.0 * x[i]).abs() < 1.0e-11
    assert (third[i] - 6.0).abs() < 1.0e-11
  }
  let axis = [4.0,3.0,1.0,-2.0]
  assert num.gradient(axis, [16.0,9.0,1.0,4.0])? == [8.0,6.0,2.0,-4.0]
  assert num.gradient([2.0,4.0], [4.0,7.0])? == [1.5,1.5]
  let corrected = sig.subtract_linear_baseline(axis, [9.0,8.0,3.0,-3.0],0,3)?
  for i in 0..<axis.len() { assert (corrected[i] - [0.0,1.0,0.0,0.0][i]).abs() < 1.0e-11 }
"#,
    );
}

#[test]
fn trapezoid_preserves_signed_scan_order_and_rejects_bad_input() {
    verify(
        r#"
  let x = [0.0,1.0,3.0,3.0,0.0]
  let y = [0.0,2.0,4.0,1.0,0.0]
  let areas = num.cumulative_trapezoid(x,y)?
  assert areas == [0.0,1.0,7.0,7.0,5.5]
  assert num.trapezoid(x,y)? == 5.5
  assert num.trapezoid([0.0,0.5],[1.0e308,1.0e308])? == 5.0e307
  let nan = (-1.0).sqrt()
  assert num.trapezoid(x, [1.0]).is_err()
  assert num.trapezoid([0.0,1.0],[nan,1.0]).is_err()
  assert num.cumulative_trapezoid([0.0,nan],[0.0,1.0]).is_err()
  assert num.gradient(x, y).is_err()
  assert num.gradient([0.0,1.0,0.0],[0.0,1.0,0.0]).is_err()
  assert sig.find_peaks([1.0,nan],0.0,0.0,0.0).is_err()
  assert sig.find_peaks(y,0.0,-1.0,0.0).is_err()
  assert sig.find_peaks(y,0.0,0.0,nan).is_err()
  assert sig.savitzky_golay(y,4,2,1,1.0).is_err()
  assert sig.savitzky_golay(y,7,2,1,1.0).is_err()
  assert sig.savitzky_golay(y,3,3,1,1.0).is_err()
  assert sig.savitzky_golay(y,3,1,2,1.0).is_err()
  assert sig.savitzky_golay(y,3,1,1,0.0).is_err()
  assert sig.subtract_baseline(x,y,[2,3],1).is_err()
  assert sig.subtract_baseline(x,y,[0,1,2,3],3).is_err()
  assert sig.subtract_baseline(x,y,[0,1,1],1).is_err()
  assert sig.subtract_baseline(x,y,[-1,2],1).is_err()
  assert sig.subtract_baseline(x,y,[1,5],1).is_err()
"#,
    );
}
