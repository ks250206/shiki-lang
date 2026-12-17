//! Regression tests for Batch 2 bug fixes (#288, #290, #304, #305, #315, #316,
//! #345, #346, #367, #368, #370, #371, #372, #373, #375, #376, #380, #383).

use shiki_interpreter::check;
use shiki_syntax::{Diagnostic, Fallible, load};
use std::io::ErrorKind;

fn run(src: &str) -> Fallible<String> {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

fn check_err(src: &str) -> Diagnostic {
    let program = match load(src, |_, _| Err(ErrorKind::NotFound.into())) {
        Ok(p) => p,
        Err(d) => return d,
    };
    check(&program).err().expect("expected diagnostic")
}

#[test]
fn no_alloc_trait_default_methods_checked_and_callable_288_290() {
    // #288: allocating body inside `@no_alloc` trait default method must fail with SHK-T014
    let err = check_err(
        r#"
trait Tr {
  @no_alloc
  fn bad_default(self: Self) -> Int {
    let a = [1, 2, 3]
    a.len()
  }
}
struct S {}
impl Tr for S {}
@no_alloc fn call_gen[T: Tr](x: T) -> Int { x.bad_default() }
@no_alloc fn call_dyn(x: dyn Tr) -> Int { x.bad_default() }
fn main() {
  let s = S {}
  let _ = call_gen(s) + call_dyn(s)
}
"#,
    );
    assert_eq!(err.code, "SHK-T014", "{err:?}");
    assert!(
        err.message.contains("bad_default"),
        "expected bad_default in message: {err:?}"
    );

    // #290: valid `@no_alloc` trait default method callable on concrete type
    let out = run(r#"
trait Tr {
  @no_alloc
  fn ok_default(self: Self) -> Int { 42 }
}
struct S {}
impl Tr for S {}
@no_alloc fn call_concrete(s: S) -> Int { s.ok_default() }
fn main() effects { Console } {
  println(call_concrete(S {}))
}
"#)
    .unwrap();
    assert_eq!(out, "42\n");
}

#[test]
fn empty_match_accepts_never_and_uninhabited_products_304() {
    let out = run(r#"
enum Void {}
struct Wrap { v: Void, n: Int }
fn f_never() -> Int {
  let _ = match (return 42) {}
  0
}
fn f_pair(p: (Void, Int)) -> Int { match p {} }
fn f_wrap(w: Wrap) -> Int { match w {} }
fn f_res(r: Result[Void, Void]) -> Int { match r {} }
fn main() effects { Console } {
  let _ = f_pair
  let _ = f_wrap
  let _ = f_res
  println(f_never())
}
"#)
    .unwrap();
    assert_eq!(out, "42\n");
}

#[test]
fn diagnostics_mention_actual_float_type_and_clean_default_field_305() {
    let err1 = check_err(
        r#"
@derive(Eq, Ord)
struct N32 { v: F32 }
fn main() { let _ = N32 { v: 1.0 } }
"#,
    );
    assert_eq!(err1.code, "SHK-T007", "{err1:?}");
    assert!(err1.message.contains("F32 has no total order"), "{err1:?}");
    assert!(err1.message.contains("a.total_cmp(b)"), "{err1:?}");
    assert!(!err1.message.contains("F64.total_cmp"), "{err1:?}");

    let err2 = check_err(
        r#"
fn make_id() -> Int effects { Console } { println("hi"); 1 }
struct Item { id: Int = make_id() }
fn main() { let _ = Item {} }
"#,
    );
    assert_eq!(err2.code, "SHK-E001", "{err2:?}");
    assert!(!err2.message.contains("@default$"), "{err2:?}");
    assert!(
        err2.message
            .contains("default value for field 'id' of Item cannot perform effects"),
        "{err2:?}"
    );
}

#[test]
fn soa_transferable_and_async_closures_rejected_in_shared_containers_315_316() {
    // #315: Soa[Pt] transfers through Channel.send and Mutex.new
    let out = run(r#"
import std.sync
struct Pt { x: Int, y: Int }
async fn main() effects { Async, Console } {
  let s = Soa.from_array([Pt { x: 1, y: 2 }])
  let ch = (await Channel.new[Soa[Pt]](2)).unwrap()
  assert (await Channel.send(ch, s)).is_ok()
  let received = (await Channel.recv(ch)).unwrap().unwrap()
  assert received.len() == 1
  let mtx = (await Mutex.new(s)).unwrap()
  let got = (await sync.mutex_update(mtx, fn(v: Soa[Pt]) -> (Soa[Pt], Int) { (v, v.len()) })).unwrap()
  println(got)
}
"#)
    .unwrap();
    assert_eq!(out, "1\n");

    // #316: async fn closure rejected statically in Mutex.new / Channel.new / Cell.new
    for bad in [
        r#"
async fn main() effects { Async } {
  let f = async fn(x: Int) -> Int effects { Async } { x + 1 }
  let _ = await Mutex.new(f)
}
"#,
        r#"
async fn send_any[T: Send](v: T) -> Result[Unit, String] effects { Async } {
  let ch = (await Channel.new[T](1))?
  await Channel.send(ch, v)
}
async fn main() effects { Async } {
  let f = async fn(x: Int) -> Int effects { Async } { x + 1 }
  let _ = await send_any(f)
}
"#,
        r#"
fn main() effects { State } {
  let f = async fn(x: Int) -> Int effects { Async } { x + 1 }
  let _ = Cell.new(f)
}
"#,
    ] {
        let err = check_err(bad);
        assert_eq!(err.code, "SHK-T007", "{err:?}\n{bad}");
    }
}

#[test]
fn stdlib_retry_and_log_fixes_345_346() {
    let out = run(r#"
import std.retry
import std.log
import std.serde

fn main() effects { Console } {
  // #345: TokenBucket rejects Inf/NaN and avoids Int subtraction overflow
  assert retry.token_bucket(10.0, 1.0 / 0.0, 0).is_err()
  assert retry.token_bucket(0.0 / 0.0, 1.0, 0).is_err()
  let tb = retry.token_bucket(10.0, 1.0, 0).unwrap()
  assert tb.allow(0.0 / 0.0, 0).is_err()
  assert tb.allow(1.0 / 0.0, 0).is_err()
  let tb_neg = retry.token_bucket(10.0, 1.0, -9223372036854775807).unwrap()
  assert tb_neg.available(1000) == 10.0

  // #346: format_text escapes CR/LF (no log injection) and format_json deduplicates keys
  let r = log.record(log.Info, "app\nfake", "line1\n[ERROR] forged\r", [("k", "a\r[ERROR]fake"), ("k", "dup")])
  let txt = log.format_text(r)
  assert !txt.contains("\n") && !txt.contains("\r")
  let js = log.format_json(r)
  let parsed = serde.parse_json(js).unwrap()
  assert serde.get_path(parsed, "/fields/k").unwrap().unwrap() == serde.Text("dup")
  println("ok")
}
"#)
    .unwrap();
    assert_eq!(out, "ok\n");
}

#[test]
fn stdlib_math_stats_linalg_optimize_geometry_dsp_fixes_367_to_383() {
    let out = run(r#"
import std.linalg
import std.math
import std.stats
import std.optimize
import std.geometry
import std.dsp

fn main() effects { Console } {
  let nan = 0.0 / 0.0
  let inf = 1.0 / 0.0

  // #367: linalg rejects NaN matrices/RHS
  let bad_m = linalg.from_rows([[nan, 1.0], [1.0, 2.0]]).unwrap()
  assert linalg.lu(bad_m).is_err()
  assert linalg.det(bad_m).is_err()
  assert linalg.solve(bad_m, [1.0, 2.0]).is_err()
  assert linalg.inv(bad_m).is_err()
  assert linalg.least_squares(bad_m, [1.0, 2.0]).is_err()
  let good_m = linalg.from_rows([[2.0, 1.0], [1.0, 2.0]]).unwrap()
  assert linalg.solve(good_m, [nan, 1.0]).is_err()

  // #368: jacobi_eigen rejects NaN tol and NaN matrix
  assert linalg.jacobi_eigen(good_m, 10, nan).is_err()
  assert linalg.jacobi_eigen(bad_m, 10, 1e-9).is_err()

  // #370: math special values & NaN domain checks
  assert math.cbrt(inf) == inf
  assert math.cbrt(-inf) == -inf
  assert math.cbrt(nan).is_nan()
  assert math.lgamma(inf).unwrap() == inf
  assert math.clamp(5.0, nan, 10.0).is_err()
  assert math.clamp(nan, 0.0, 10.0).is_err()
  assert math.ln_1p(nan).is_err()
  assert math.acosh(nan).is_err()
  assert math.atanh(nan).is_err()

  // #371: erf(0.0) == 0.0 exact and erfc(6.0) accurate without cancellation
  assert math.erf(0.0) == 0.0
  assert math.erfc(0.0) == 1.0
  let e6 = math.erfc(6.0)
  assert e6 > 2.15e-17 && e6 < 2.16e-17
  assert math.erf(nan).is_nan()
  assert math.erfc(nan).is_nan()

  // #372: median/quantile and Uniform on [-1e308, 1e308]
  assert stats.median([-1e308, 1e308]).unwrap() == 0.0
  let u = stats.uniform_dist(-1e308, 1e308).unwrap()
  assert u.mean().unwrap() == 0.0
  assert (u.cdf(0.0).unwrap() - 0.5).abs() < 1e-12
  assert u.ppf(0.5).unwrap() == 0.0

  // #373: normal_cdf matches Normal.cdf at +-1e200
  assert stats.normal_cdf(1e200).unwrap() == 1.0
  assert stats.normal_cdf(-1e200).unwrap() == 0.0

  // #375: bisect/brent reject NaN objective values
  let ropts = optimize.default_root_options()
  assert optimize.bisect(fn(x: F64) { let _ = x; nan }, 0.0, 1.0, ropts).is_err()
  assert optimize.brent(fn(x: F64) { let _ = x; nan }, 0.0, 1.0, ropts).is_err()

  // #376: simplex/differential_evolution reject NaN inputs
  assert optimize.simplex([nan], [[1.0]], [1.0]).is_err()
  assert optimize.simplex([1.0], [[nan]], [1.0]).is_err()
  assert optimize.simplex([1.0], [[1.0]], [nan]).is_err()
  assert optimize.differential_evolution(fn(xs: Array[F64]) { xs[0] * xs[0] }, [nan], [1.0], optimize.default_de_options(1)).is_err()

  // #380: Vec2/Vec3/Quaternion normalize handles 1e200, 1e-200, and rejects NaN
  let v_big = geometry.vec3(1e200, 0.0, 0.0).normalize().unwrap()
  assert (v_big.x - 1.0).abs() < 1e-12
  let v_tiny = geometry.vec3(1e-200, 0.0, 0.0).normalize().unwrap()
  assert (v_tiny.x - 1.0).abs() < 1e-12
  assert geometry.vec2(nan, 1.0).normalize().is_err()
  assert geometry.vec3(nan, 0.0, 0.0).normalize().is_err()
  let q_big = geometry.Quaternion { w: 1e200, x: 0.0, y: 0.0, z: 0.0 }.normalize().unwrap()
  assert (q_big.w - 1.0).abs() < 1e-12
  assert geometry.Quaternion { w: nan, x: 0.0, y: 0.0, z: 0.0 }.normalize().is_err()

  // #383: dsp rejects NaN parameters
  assert dsp.butterworth_lowpass(nan, 1000.0).is_err()
  assert dsp.butterworth_highpass(100.0, nan).is_err()
  assert dsp.butterworth_bandpass(100.0, 1000.0, nan).is_err()
  let wopts = dsp.default_welch_options(4).unwrap()
  assert dsp.welch_psd([1.0, 2.0, 3.0, 4.0], nan, wopts).is_err()

  println("ok")
}
"#)
    .unwrap();
    assert_eq!(out, "ok\n");
}
