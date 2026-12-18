use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::{Fallible, load};
use std::io::ErrorKind;

fn run(source: &str) -> Fallible<String> {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    let policy: Policy = serde_json::from_value(json!({})).unwrap();
    check(&program)?.run_with(&mut output, &policy)?;
    Ok(String::from_utf8(output).unwrap())
}

fn verify(source: &str) {
    assert_eq!(run(source).unwrap(), "");
}

#[test]
fn std_control_pid_state_space_and_kalman() {
    verify(
        r#"
import std.control
import std.linalg
import std.test

fn main() {
  let nan = 0.0 / 0.0
  let inf = 1.0 / 0.0

  // PID rejects invalid/non-finite config and inputs.
  assert control.pid_config(1.0, 0.5, 0.1, 10.0, -10.0).is_err()
  assert control.pid_config(nan, 0.5, 0.1, -5.0, 5.0).is_err()
  assert control.pid_config(1.0, inf, 0.1, -5.0, 5.0).is_err()
  let cfg = control.pid_config(2.0, 1.0, 0.05, -5.0, 5.0).unwrap()
  let mut pid = control.pid(cfg)
  assert pid.step(1.0, 0.0, 0.0).is_err()
  assert pid.step(1.0, 0.0, nan).is_err()
  assert pid.step(nan, 0.0, 0.1).is_err()
  assert pid.step(1.0, nan, 0.1).is_err()

  // PID step response converges toward setpoint with anti-windup clamping.
  let mut y = 0.0
  for _ in 0..<150 {
    let (u, next) = pid.step(1.0, y, 0.1).unwrap()
    assert u >= -5.0 && u <= 5.0
    pid = next
    y = y + 0.1 * (-y + u)
  }
  assert test.approx_eq(y, 1.0, 1e-2)
  assert pid.reset().integral == 0.0

  // Discrete StateSpace simulation: accumulator x[k+1] = x[k] + u[k], y = x.
  let a = linalg.from_rows([[1.0]]).unwrap()
  let b = linalg.from_rows([[1.0]]).unwrap()
  let c = linalg.from_rows([[1.0]]).unwrap()
  let d = linalg.from_rows([[0.0]]).unwrap()
  let ss = control.state_space(a, b, c, d).unwrap()
  let outs = ss.simulate([0.0], [[1.0], [2.0], [3.0]]).unwrap()
  assert outs.len() == 3
  assert test.approx_eq(outs[0][0], 0.0, 1e-12)
  assert test.approx_eq(outs[1][0], 1.0, 1e-12)
  assert test.approx_eq(outs[2][0], 3.0, 1e-12)
  assert ss.step([nan], [1.0]).is_err()

  // 1D Kalman filter rejects infinite variance / NaN measurements and tracks signal.
  assert control.kalman_1d(0.0, inf, 0.0, 1.0).is_err()
  assert control.kalman_1d(nan, 1.0, 0.0, 1.0).is_err()
  let mut kf1 = control.kalman_1d(0.0, 10.0, 0.01, 1.0).unwrap()
  assert kf1.update(nan).is_err()
  assert kf1.predict(inf).is_err()
  for z in [9.8, 10.2, 9.9, 10.1, 10.0, 10.0, 9.95, 10.05] {
    kf1 = kf1.predict(0.0).unwrap().update(z).unwrap()
  }
  assert test.approx_eq(kf1.state, 10.0, 0.2)
  assert kf1.variance < 1.0

  // Multivariate 2D Kalman filter (position + velocity) with Joseph covariance update.
  let f = linalg.from_rows([[1.0, 1.0], [0.0, 1.0]]).unwrap()
  let h = linalg.from_rows([[1.0, 0.0]]).unwrap()
  let q = linalg.from_rows([[0.01, 0.0], [0.0, 0.01]]).unwrap()
  let r = linalg.from_rows([[0.25]]).unwrap()
  let p0 = linalg.from_rows([[10.0, 0.0], [0.0, 10.0]]).unwrap()
  let mut kf = control.kalman_filter([0.0, 0.0], p0, f, h, q, r).unwrap()
  for k in 1..=12 {
    kf = kf.predict().unwrap().update([2.0 * k.to_f64()]).unwrap()
  }
  assert test.approx_eq(kf.x[0], 24.0, 0.5)
  assert test.approx_eq(kf.x[1], 2.0, 0.25)
}
"#,
    );
}

#[test]
fn std_interp_pchip_akima_grid2d_chebyshev_and_rbf() {
    verify(
        r#"
import std.interp
import std.test

fn main() {
  let nan = 0.0 / 0.0

  // PCHIP preserves monotonicity on a step-like curve and rejects NaN.
  assert interp.pchip([0.0, nan, 2.0], [0.0, 1.0, 2.0]).is_err()
  let xs = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0]
  let ys = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
  let p = interp.pchip(xs, ys).unwrap()
  for i in 0..=50 {
    let x = i.to_f64() * 0.1
    let v = p.eval(x).unwrap()
    assert v >= -1e-12 && v <= 1.0 + 1e-12
  }
  assert test.approx_eq(p.eval(3.0).unwrap(), 1.0, 1e-12)
  assert p.eval(6.0).is_err()
  assert p.eval(nan).is_err()

  // Akima interpolation reproduces linear and smooth data accurately.
  let ak = interp.akima([0.0, 1.0, 2.0, 3.0, 4.0], [1.0, 3.0, 5.0, 7.0, 9.0]).unwrap()
  assert test.approx_eq(ak.eval(2.5).unwrap(), 6.0, 1e-12)
  assert ak.eval(nan).is_err()

  // 2D Grid bilinear and bicubic interpolation of z = 2x + 3y.
  let gx = [0.0, 1.0, 2.0, 3.0]
  let gy = [0.0, 1.0, 2.0, 3.0]
  let mut gz: Array[F64] = []
  for y in gy {
    for x in gx { gz = gz.push(2.0 * x + 3.0 * y) }
  }
  let g = interp.grid2d(gx, gy, gz).unwrap()
  assert test.approx_eq(g.eval_bilinear(1.5, 2.25).unwrap(), 2.0 * 1.5 + 3.0 * 2.25, 1e-12)
  assert test.approx_eq(g.eval_bicubic(1.5, 1.5).unwrap(), 7.5, 1e-10)
  assert g.eval_bilinear(nan, 1.0).is_err()

  // Chebyshev approximation of sin(x) on [-1, 1].
  let ch = interp.chebyshev_fit(fn(x: F64) { x.sin() }, -1.0, 1.0, 12).unwrap()
  assert test.approx_eq(ch.eval(0.5).unwrap(), 0.5.sin(), 1e-10)
  assert ch.eval(1.5).is_err()
  assert ch.eval(nan).is_err()

  // 2D Thin-Plate Spline RBF reproduces affine plane z = 1 + 2x - 3y exactly.
  let pts = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.5, 0.5)]
  let mut vals: Array[F64] = []
  for pt in pts { vals = vals.push(1.0 + 2.0 * pt.0 - 3.0 * pt.1) }
  let rbf = interp.rbf_thin_plate(pts, vals).unwrap()
  assert test.approx_eq(rbf.eval(0.3, 0.7).unwrap(), 1.0 + 0.6 - 2.1, 1e-10)
  assert rbf.eval(nan, 0.0).is_err()
}
"#,
    );
}

#[test]
fn std_polynomial_arithmetic_calculus_fit_and_roots() {
    verify(
        r#"
import std.polynomial
import std.test

fn main() {
  let nan = 0.0 / 0.0

  // Preserve small SI-unit leading coefficients (e.g. 1e-20).
  let tiny = polynomial.from_coeffs([0.0, 0.0, 1e-20]).unwrap()
  assert tiny.degree() == 2
  assert polynomial.from_coeffs([1.0, nan]).is_err()

  // (x - 1)(x - 2)(x - 3) = -6 + 11x - 6x^2 + x^3
  let p1 = polynomial.from_coeffs([-1.0, 1.0]).unwrap()
  let p2 = polynomial.from_coeffs([-2.0, 1.0]).unwrap()
  let p3 = polynomial.from_coeffs([-3.0, 1.0]).unwrap()
  let p = p1.mul(p2).unwrap().mul(p3).unwrap()
  assert p.degree() == 3
  assert test.approx_eq(p.eval(2.0), 0.0, 1e-12)
  assert test.approx_eq(p.eval(4.0), 6.0, 1e-12)

  // Euclidean division: p / (x - 2) = (x - 1)(x - 3) with remainder 0.
  let (q, rem) = p.divmod(p2).unwrap()
  assert q.degree() == 2
  assert test.approx_eq(q.eval(1.0), 0.0, 1e-12)
  assert test.approx_eq(q.eval(3.0), 0.0, 1e-12)
  assert test.approx_eq(rem.eval(5.0), 0.0, 1e-12)

  // Derivative and integral round-trip.
  let dp = p.deriv().unwrap()
  let ip = dp.integrate(-6.0).unwrap()
  assert test.approx_eq(ip.eval(2.5), p.eval(2.5), 1e-12)

  // Least squares quadratic fit.
  let fitted = polynomial.fit([0.0, 1.0, 2.0, 3.0, 4.0], [1.0, 4.0, 9.0, 16.0, 25.0], 2).unwrap()
  assert test.approx_eq(fitted.eval(5.0), 36.0, 1e-9)

  // Real roots via Brent + critical points (catches double root (x-1)^2!).
  let rroots = polynomial.real_roots(p, 0.0, 4.0, 40).unwrap()
  assert rroots.len() == 3
  assert test.approx_eq(rroots[0], 1.0, 1e-9)
  assert test.approx_eq(rroots[1], 2.0, 1e-9)
  assert test.approx_eq(rroots[2], 3.0, 1e-9)
  let double_root = p1.mul(p1).unwrap()
  let dr = polynomial.real_roots(double_root, 0.0, 3.0, 30).unwrap()
  assert dr.len() == 1
  assert test.approx_eq(dr[0], 1.0, 1e-6)
  assert polynomial.real_roots(p, nan, 4.0, 10).is_err()

  // Complex roots of x^2 + 1 = 0 are +-i; non-convergence returns Err.
  let quad = polynomial.from_coeffs([1.0, 0.0, 1.0]).unwrap()
  let croots = polynomial.complex_roots(quad, 200, 1e-12).unwrap()
  assert croots.len() == 2
  for z in croots {
    assert test.approx_eq(z.0, 0.0, 1e-9)
    assert test.approx_eq(z.1.abs(), 1.0, 1e-9)
  }
  assert polynomial.complex_roots(quad, 1, 1e-12).is_err()
  assert polynomial.complex_roots(quad, 100, nan).is_err()
}
"#,
    );
}

#[test]
fn std_color_spaces_wcag_and_colormaps() {
    verify(
        r##"
import std.color
import std.test

fn main() {
  let nan = 0.0 / 0.0
  let c = color.from_hex("#3366cc").unwrap()
  assert c.to_hex() == "#3366cc"
  assert c.to_u8() == (51, 102, 204)
  let short = color.from_hex("#f0a").unwrap()
  assert short.to_hex() == "#ff00aa"
  assert color.from_hex("zzzzzz").is_err()

  // HSL round-trip (via both from_hsl and Hsl.to_rgb) + NaN rejection.
  let hsl = c.to_hsl()
  let back = hsl.to_rgb()
  assert test.approx_eq(back.r, c.r, 1e-6)
  assert test.approx_eq(back.g, c.g, 1e-6)
  assert test.approx_eq(back.b, c.b, 1e-6)
  assert color.from_hsl(nan, 1.0, 0.5).is_err()
  assert color.from_hsl(120.0, nan, 0.5).is_err()

  // OKLab round-trip.
  let lab = c.to_oklab()
  let back_lab = color.from_oklab(lab).unwrap()
  assert test.approx_eq(back_lab.r, c.r, 1e-4)
  assert test.approx_eq(back_lab.g, c.g, 1e-4)
  assert test.approx_eq(back_lab.b, c.b, 1e-4)

  // WCAG contrast ratio: black vs white == 21.0.
  let black = color.from_hex("#000000").unwrap()
  let white = color.from_hex("#ffffff").unwrap()
  assert test.approx_eq(black.contrast_ratio(white), 21.0, 1e-9)

  // Mixing & 9-stop scientific colormaps + NaN rejection.
  let mid = black.mix(white, 0.5).unwrap()
  assert test.approx_eq(mid.r, 0.5, 1e-12)
  assert black.mix(white, nan).is_err()
  assert black.mix_oklab(white, nan).is_err()
  let mid_ok = black.mix_oklab(white, 0.5).unwrap()
  assert mid_ok.r > 0.0 && mid_ok.r < 1.0
  let v0 = color.viridis(0.0).unwrap()
  let v1 = color.viridis(1.0).unwrap()
  assert v1.luminance() > v0.luminance()
  assert color.viridis(nan).is_err()
  assert color.plasma(0.5).is_ok()
  assert color.inferno(0.5).is_ok()
  assert color.cividis(0.5).is_ok()
  assert color.coolwarm(0.5).is_ok()
  assert color.viridis(1.5).is_err()
}
"##,
    );
}

#[test]
fn std_geo_haversine_geohash_and_geojson() {
    verify(
        r#"
import std.geo
import std.test

fn main() {
  let nan = 0.0 / 0.0
  let tokyo = geo.lat_lon(35.6762, 139.6503).unwrap()
  let osaka = geo.lat_lon(34.6937, 135.5023).unwrap()
  assert geo.lat_lon(95.0, 0.0).is_err()
  assert geo.lat_lon(nan, 0.0).is_err()
  assert tokyo.destination(nan, 10.0).is_err()
  assert tokyo.destination(90.0, nan).is_err()

  // Tokyo-Osaka great-circle distance is ~397 km.
  let dist = tokyo.distance_km(osaka)
  assert dist > 390.0 && dist < 405.0

  // Bearing + destination round-trip, including antimeridian crossing and pole edge.
  let brng = tokyo.bearing_deg(osaka)
  let dest = tokyo.destination(brng, dist).unwrap()
  assert test.approx_eq(dest.lat, osaka.lat, 1e-3)
  assert test.approx_eq(dest.lon, osaka.lon, 1e-3)
  let near_idl = geo.lat_lon(0.0, 179.0).unwrap()
  let crossed = near_idl.destination(90.0, 250.0).unwrap()
  assert crossed.lon < -178.0 && crossed.lon >= -180.0
  let pole = geo.lat_lon(90.0, 180.0).unwrap()
  assert pole.to_geohash(5).is_ok()

  // Geohash encode/decode round-trip (rejects non-ASCII Unicode lookalikes like Kelvin sign).
  let gh = tokyo.to_geohash(7).unwrap()
  assert gh.len() == 7
  let box = geo.from_geohash(gh).unwrap()
  assert (box.center.lat - tokyo.lat).abs() <= box.lat_error
  assert (box.center.lon - tokyo.lon).abs() <= box.lon_error
  assert geo.from_geohash("\u{212A}").is_err()

  // GeoJSON Point round-trip.
  let gj = tokyo.to_geojson()
  let parsed = geo.from_geojson_point(gj).unwrap()
  assert test.approx_eq(parsed.lat, tokyo.lat, 1e-12)
  assert test.approx_eq(parsed.lon, tokyo.lon, 1e-12)
}
"#,
    );
}

#[test]
fn std_schema_json_validation() {
    verify(
        r##"
import std.schema

fn main() {
  let schema_json = "{\"$schema\":\"https://json-schema.org/draft/2020-12/schema\",\"title\":\"User\",\"type\":\"object\",\"required\":[\"name\",\"age\"],\"additionalProperties\":false,\"properties\":{\"name\":{\"type\":\"string\",\"minLength\":2},\"age\":{\"type\":\"integer\",\"minimum\":0,\"maximum\":150},\"tags\":{\"type\":\"array\",\"uniqueItems\":true,\"items\":{\"type\":\"string\"}}}}"
  let ok_doc = "{\"name\":\"Ada\",\"age\":36,\"tags\":[\"math\",\"code\"]}"
  let errs_ok = schema.validate_json(schema_json, ok_doc).unwrap()
  assert errs_ok.is_empty()

  // Unicode scalar value minLength (2 Japanese characters satisfy minLength: 2).
  let jp_doc = "{\"name\":\"四季\",\"age\":1}"
  assert schema.validate_json(schema_json, jp_doc).unwrap().is_empty()

  let bad_doc = "{\"name\":\"A\",\"age\":-5,\"tags\":[\"x\",\"x\"],\"extra\":true}"
  let errs_bad = schema.validate_json(schema_json, bad_doc).unwrap()
  assert errs_bad.len() == 4

  // Root pointer is "" per RFC 6901 (not "/").
  let root_errs = schema.validate_json("{\"type\":\"string\"}", "123").unwrap()
  assert root_errs.len() == 1
  assert root_errs[0].path == ""

  // Supported Draft 2020-12 keywords ($ref, pattern) validate cleanly; unimplemented keywords still fail closed.
  assert !schema.validate_json("{\"$ref\":\"#/$defs/x\",\"$defs\":{\"x\":{\"type\":\"string\"}}}", "42").unwrap().is_empty()
  assert schema.validate_json("{\"$ref\":\"#/$defs/x\",\"$defs\":{\"x\":{\"type\":\"string\"}}}", "\"ok\"").unwrap().is_empty()
  assert !schema.validate_json("{\"type\":\"string\",\"pattern\":\"^a$\"}", "\"zzz\"").unwrap().is_empty()
  assert schema.validate_json("{\"type\":\"string\",\"pattern\":\"^a$\"}", "\"a\"").unwrap().is_empty()
  assert schema.validate_json("{\"dependentRequired\":{\"a\":[\"b\"]}}", "{\"a\":1}").is_err()
  assert schema.validate_json("{\"unevaluatedProperties\":false}", "{}").is_err()

  // multipleOf: exact for Ints, tight ULP tolerance for floats (10000000000.5 fails multipleOf: 1).
  assert schema.validate_json("{\"multipleOf\":1}", "10000000000.5").unwrap().len() == 1
  assert schema.validate_json("{\"multipleOf\":0.1}", "0.3").unwrap().is_empty()
  assert schema.validate_json("{\"multipleOf\":7}", "21").unwrap().is_empty()
  assert schema.validate_json("{\"multipleOf\":7}", "22").unwrap().len() == 1

  // Combinators: oneOf and not.
  let comb = "{\"oneOf\":[{\"type\":\"integer\",\"multipleOf\":3},{\"type\":\"integer\",\"multipleOf\":5}],\"not\":{\"const\":9}}"
  assert schema.validate_json(comb, "6").unwrap().is_empty()
  assert !schema.validate_json(comb, "15").unwrap().is_empty()
  assert !schema.validate_json(comb, "9").unwrap().is_empty()
}
"##,
    );
}

#[test]
fn std_ip_v4_v6_and_cidr() {
    verify(
        r#"
import std.ip

fn main() {
  let lo = ip.parse_v4("127.0.0.1").unwrap()
  assert lo.is_loopback()
  assert !lo.is_private()
  assert lo.to_string() == "127.0.0.1"
  assert ip.from_u32(lo.to_u32()).unwrap().to_string() == "127.0.0.1"
  assert ip.parse_v4("01.2.3.4").is_err()
  assert ip.parse_v4("256.0.0.1").is_err()

  let priv_ip = ip.parse_v4("192.168.1.42").unwrap()
  assert priv_ip.is_private()
  let net4 = ip.parse_cidr4("192.168.1.99/24").unwrap()
  assert net4.to_string() == "192.168.1.0/24"
  assert net4.netmask().to_string() == "255.255.255.0"
  assert net4.broadcast_address().to_string() == "192.168.1.255"
  assert net4.address_count() == 256
  assert net4.contains(priv_ip)
  assert !net4.contains(ip.parse_v4("192.168.2.1").unwrap())

  // Invariant rejects unmasked Cidr4.try_from, and strict prefix parsing rejects +24 / 024.
  assert ip.Cidr4.try_from(priv_ip, 24).is_err()
  assert ip.parse_cidr4("10.0.0.0/+24").is_err()
  assert ip.parse_cidr4("10.0.0.0/024").is_err()
  assert ip.parse_cidr4("0.0.0.0/0").unwrap().address_count() == 4294967296
  assert ip.parse_cidr4("10.1.2.3/32").unwrap().address_count() == 1

  // IPv6 RFC 5952 compression, tie-break, ::, IPv4-mapped addresses, and CIDR6 edges.
  let v6_unspec = ip.parse_v6("::").unwrap()
  assert v6_unspec.is_unspecified()
  assert v6_unspec.to_string() == "::"
  let v6_lo = ip.parse_v6("::1").unwrap()
  assert v6_lo.is_loopback()
  assert v6_lo.to_string() == "::1"
  assert v6_lo.to_expanded_string() == "0000:0000:0000:0000:0000:0000:0000:0001"
  let v6_doc = ip.parse_v6("2001:0db8:0000:0000:0000:0000:0000:0001").unwrap()
  assert v6_doc.to_string() == "2001:db8::1"
  // Equal-length zero runs: first run wins per RFC 5952 §4.2.3.
  let v6_tie = ip.parse_v6("2001:0:0:1:0:0:0:1").unwrap()
  assert v6_tie.to_string() == "2001:0:0:1::1"
  let v6_tie2 = ip.parse_v6("2001:db8:0:0:1:0:0:1").unwrap()
  assert v6_tie2.to_string() == "2001:db8::1:0:0:1"
  // IPv4-mapped IPv6 (RFC 4291 / RFC 5952 §5).
  let v6_mapped = ip.parse_v6("::ffff:192.0.2.1").unwrap()
  assert v6_mapped.to_string() == "::ffff:192.0.2.1"
  assert v6_mapped.to_ipv4_mapped().unwrap().to_string() == "192.0.2.1"

  let net6 = ip.parse_cidr6("2001:db8::/32").unwrap()
  assert net6.contains(v6_doc)
  assert !net6.contains(v6_lo)
  assert ip.parse_cidr6("::1/128").unwrap().contains(v6_lo)
  assert ip.parse_cidr6("::/0").unwrap().contains(v6_doc)
  assert ip.parse_v6("2001::db8::1").is_err()
}
"#,
    );
}

#[test]
fn std_otp_rfc_test_vectors_and_uri() {
    verify(
        r#"
import std.bytes
import std.otp

fn main() {
  // RFC 4648 Base32 test vector: "foobar" -> "MZXW6YTBOI======"
  let raw = bytes.utf8("foobar").unwrap()
  assert otp.to_base32(raw).unwrap() == "MZXW6YTBOI======"
  assert otp.to_base32_unpadded(raw).unwrap() == "MZXW6YTBOI"
  assert otp.from_base32("mzxw-6ytb-oi======").unwrap() == raw
  assert otp.from_base32("MZXW6YTBOI").unwrap() == raw
  // Reject non-ASCII Unicode fold lookalikes, mid-stream '=', and invalid lengths.
  assert otp.from_base32("\u{0131}\u{017F}").is_err()
  assert otp.from_base32("MZXW=6YT").is_err()
  assert otp.from_base32("A").is_err()

  // Reject short (< 16 bytes) secrets per RFC 4226 R6.
  assert otp.hotp([1, 2, 3], 0, 6, otp.Sha1).is_err()

  // RFC 4226 Appendix D HOTP-SHA1 test vector (secret = "12345678901234567890").
  let sec20 = bytes.utf8("12345678901234567890").unwrap()
  assert otp.hotp(sec20, 0, 6, otp.Sha1).unwrap() == "755224"
  assert otp.hotp(sec20, 1, 6, otp.Sha1).unwrap() == "287082"
  assert otp.hotp(sec20, 2, 6, otp.Sha1).unwrap() == "359152"

  // RFC 6238 Appendix B TOTP-SHA1 vectors (8 digits).
  let opts_sha1_8 = otp.TotpOptions.try_from(8, 30, 1, otp.Sha1).unwrap()
  assert otp.totp(sec20, 59, opts_sha1_8).unwrap() == "94287082"
  assert otp.totp(sec20, 1111111109, opts_sha1_8).unwrap() == "07081804"
  assert otp.totp(sec20, 2000000000, opts_sha1_8).unwrap() == "69279037"
  assert otp.totp(sec20, 20000000000, opts_sha1_8).unwrap() == "65353130"

  // RFC 6238 Appendix B TOTP-SHA256 vectors (32-byte secret, 8 digits).
  let sec32 = bytes.utf8("12345678901234567890123456789012").unwrap()
  let opts_sha256_8 = otp.TotpOptions.try_from(8, 30, 1, otp.Sha256).unwrap()
  assert otp.totp(sec32, 59, opts_sha256_8).unwrap() == "46119246"
  assert otp.totp(sec32, 1111111109, opts_sha256_8).unwrap() == "68084774"
  assert otp.totp(sec32, 2000000000, opts_sha256_8).unwrap() == "90698825"
  assert otp.totp(sec32, 20000000000, opts_sha256_8).unwrap() == "77737706"

  // HMAC key > 64 bytes exercises key-hashing branch cleanly.
  let long_sec = bytes.utf8("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef").unwrap()
  assert otp.hotp(long_sec, 0, 6, otp.Sha256).unwrap().len() == 6

  // Skew-tolerant verification returns matched time step for replay protection.
  let opts = otp.default_totp_options().unwrap()
  let code = otp.totp(sec20, 1000, opts).unwrap()
  assert otp.verify_totp(sec20, code, 1000, opts).unwrap() == Some(33)
  assert otp.verify_totp(sec20, code, 1025, opts).unwrap() == Some(33)
  assert otp.verify_totp(sec20, "000000", 1000, opts).unwrap() == None

  // otpauth:// URI round-trip for both TOTP and HOTP (with counter).
  let uri = otp.to_otpauth_uri("Shiki:alice@example.com", sec20, Some("Shiki"), opts).unwrap()
  let parsed = otp.from_otpauth_uri(uri).unwrap()
  assert parsed.label == "Shiki:alice@example.com"
  assert parsed.issuer == Some("Shiki")
  assert parsed.secret == sec20
  assert parsed.digits == 6
  assert parsed.period_secs == 30
  let hotp_uri = otp.OtpAuthUri.try_from("hotp", "Shiki:bob", Some("Shiki"), sec20, otp.Sha1, 6, 30, Some(42)).unwrap()
  let hotp_parsed = otp.from_otpauth_uri(hotp_uri.to_string().unwrap()).unwrap()
  assert hotp_parsed.kind == "hotp" && hotp_parsed.counter == Some(42)
}
"#,
    );
}

#[test]
fn std_mime_parsing_extensions_and_negotiation() {
    verify(
        r#"
import std.mime

fn main() {
  let mt = mime.parse("Text/HTML; Charset=\"utf-8\"; Version=1").unwrap()
  assert mt.essence() == "text/html"
  assert mt.charset() == Some("utf-8")
  assert mt.param("version") == Some("1")
  assert mt.to_string() == "text/html; charset=utf-8; version=1"
  assert mt.matches(mime.parse("text/*").unwrap())
  assert mt.matches(mime.parse("*/*").unwrap())
  assert !mt.matches(mime.parse("application/json").unwrap())

  // Quoted parameter containing semicolons and spaces round-trips cleanly.
  let mp = mime.parse("multipart/form-data; boundary=\"a b;c\"").unwrap()
  assert mp.param("boundary") == Some("a b;c")
  assert mp.to_string() == "multipart/form-data; boundary=\"a b;c\""
  assert mime.parse(mp.to_string()).unwrap().param("boundary") == Some("a b;c")
  assert mime.parse("*/html").is_err()

  assert mime.from_extension(".wasm") == Some("application/wasm")
  assert mime.from_path("/assets/plot.svg") == Some("image/svg+xml")
  assert mime.from_path("Makefile") == None

  let best = mime.negotiate("text/html;q=0.8, application/json;q=0.95, */*;q=0.1", ["text/html", "application/json"]).unwrap()
  assert best == Some("application/json")
  // Legacy malformed ranges (like Java's `*; q=.2`) are skipped rather than failing negotiation.
  let java_hdr = "text/html, image/gif, image/jpeg, *; q=.2, */*; q=.2"
  assert mime.negotiate(java_hdr, ["application/json", "text/html"]).unwrap() == Some("text/html")
  assert mime.negotiate(java_hdr, ["application/json"]).unwrap() == Some("application/json")
  let rejected = mime.negotiate("application/json;q=0, text/plain;q=0", ["application/json"]).unwrap()
  assert rejected == None
}
"#,
    );
}

#[test]
fn std_cache_ttl_lru_and_http_headers() {
    verify(
        r#"
import std.cache

fn main() {
  let c0 = cache.ttl_cache[Int](2).unwrap()
  // Overflow & negative timestamp protection.
  assert c0.put("k", 1, 9223372036854775807, 1000).is_err()
  assert c0.put("k", 1, 100, -1).is_err()

  let c1 = c0.put("a", 1, 1000, 100).unwrap()
  let c2 = c1.put("b", 2, 500, 100).unwrap()
  let (va, c3) = c2.get("a", 200)
  assert va == Some(1)
  let c4 = c3.put("c", 3, 1000, 200).unwrap()
  assert c4.peek("b", 200) == None
  assert c4.peek("a", 200) == Some(1)
  assert c4.peek("c", 200) == Some(3)
  let c5 = c4.prune(1150)
  assert c5.keys(1150) == ["c"]

  // Cache-Control: qualified directives, oversized delta-seconds saturation, shared cacheability.
  let cc = cache.parse_cache_control("public, max-age=3600, immutable").unwrap()
  assert cc.is_public && cc.immutable && cc.is_cacheable() && cc.is_shared_cacheable()
  assert cc.max_age == Some(3600)
  let qual = cache.parse_cache_control("private=\"X-Auth, X-Secret\", no-cache=\"Set-Cookie\", max-age=99999999999999999999").unwrap()
  assert qual.is_private && qual.no_cache && !qual.is_shared_cacheable()
  assert qual.max_age == Some(2147483648)

  // ETag matching (quote-aware, rejects empty).
  let tag = cache.etag("hello world", false).unwrap()
  let wtag = cache.etag("hello world", true).unwrap()
  assert cache.etag_matches(wtag, tag)
  assert cache.etag_matches("*", tag)
  assert cache.etag_matches("\"a,b\", " + tag, tag)
  assert !cache.etag_matches("", "")
  assert !cache.etag_matches("\"other\"", tag)
}
"#,
    );
}

#[test]
fn std_ini_parse_query_and_serialize() {
    verify(
        r#"
import std.ini

fn main() {
  // UTF-8 BOM + CRLF + comments + quoted values.
  let src = "\u{FEFF}; global\r\napp = shiki\r\n\r\n[server]\r\nhost = 127.0.0.1 # comment\r\nport = 8080\r\ntls = yes\r\nbanner = \"hello ; world\"\r\n"
  let doc = ini.parse(src).unwrap()
  assert doc.get("", "app") == Some("shiki")
  assert doc.get("server", "host") == Some("127.0.0.1")
  assert doc.get_int("server", "port").unwrap() == Some(8080)
  assert doc.get_bool("server", "tls").unwrap() == Some(true)
  assert doc.get("server", "banner") == Some("hello ; world")

  // Backslash + escape round-trip (C:\new;x and tabs must not corrupt).
  let doc2 = doc.set("server", "path", "C:\\new;x\t1").unwrap().set("server", "port", "9090").unwrap().set("", "late_root", "ok").unwrap()
  let rendered = doc2.to_string()
  let reparsed = ini.parse(rendered).unwrap()
  assert reparsed.get_int("server", "port").unwrap() == Some(9090)
  assert reparsed.get("server", "path") == Some("C:\\new;x\t1")
  assert reparsed.get("", "late_root") == Some("ok")

  // Injection protection on keys and section names.
  assert doc.set("server", "a = 1\n[admin]\nrole", "root").is_err()
  assert doc.set("bad]\n[evil", "k", "v").is_err()
  assert ini.parse("[unclosed").is_err()
}
"#,
    );
}

#[test]
fn std_expr_parse_eval_diff_and_simplify() {
    verify(
        r#"
import std.expr
import std.test

fn main() {
  // Precedence: unary '-' binds looser than '^', and '^' is right-associative.
  assert test.approx_eq(expr.parse("-x^2").unwrap().eval([("x", 3.0)]).unwrap(), -9.0, 1e-12)
  assert test.approx_eq(expr.parse("(-x)^2").unwrap().eval([("x", 3.0)]).unwrap(), 9.0, 1e-12)
  assert test.approx_eq(expr.parse("exp(-x^2 / 2)").unwrap().eval([("x", 3.0)]).unwrap(), (-4.5).exp(), 1e-12)
  assert test.approx_eq(expr.parse("2^-x").unwrap().eval([("x", 2.0)]).unwrap(), 0.25, 1e-12)
  assert test.approx_eq(expr.parse("2^3^2").unwrap().eval([]).unwrap(), 512.0, 1e-12)

  // Format round-trip preserves semantics for (x^2)^3, (-x)^2, -x^2.
  for s in ["(x^2)^3", "(-x)^2", "-x^2", "2^3^2"] {
    let e = expr.parse(s).unwrap()
    let re = expr.parse(e.to_string()).unwrap()
    assert test.approx_eq(e.eval([("x", 2.0)]).unwrap(), re.eval([("x", 2.0)]).unwrap(), 1e-12)
  }

  // Symbolic differentiation of x^-1 works at negative x without ln domain error.
  let inv = expr.parse("x^-1").unwrap()
  let dinv = inv.diff("x").unwrap()
  assert test.approx_eq(dinv.eval([("x", -2.0)]).unwrap(), -0.25, 1e-12)

  // Symbolic differentiation & simplification: d/dx (x^3 + sin(2*x)) = 3*x^2 + 2*cos(2*x).
  let e = expr.parse("x^3 + sin(2 * x)").unwrap()
  assert e.variables() == ["x"]
  let de = e.diff("x").unwrap().simplify()
  let x = 0.7
  let expected = 3.0 * x * x + 2.0 * (2.0 * x).cos()
  assert test.approx_eq(de.eval([("x", x)]).unwrap(), expected, 1e-12)
  assert test.approx_eq(expr.parse(de.to_string()).unwrap().eval([("x", x)]).unwrap(), expected, 1e-12)

  // Depth guards: 20 nested parens succeed, 200 unary '-' or '^' return Err cleanly (no crash).
  let nested20 = "(".repeat(20) + "x" + ")".repeat(20)
  assert test.approx_eq(expr.parse(nested20).unwrap().eval([("x", 5.0)]).unwrap(), 5.0, 1e-12)
  assert expr.parse("-".repeat(200) + "x").is_err()
  assert expr.parse("x" + "^x".repeat(200)).is_err()

  // Domain, overflow, unknown function, and syntax error checks.
  assert expr.parse("1 / 0").unwrap().eval([]).is_err()
  assert expr.parse("ln(-1)").unwrap().eval([]).is_err()
  assert expr.parse("exp(1000)").unwrap().eval([]).is_err()
  assert expr.parse("bogus(1)").is_err()
  assert expr.parse("(1 + 2").is_err()
}
"#,
    );
}

#[test]
fn std_fsm_transitions_analysis_and_mermaid() {
    verify(
        r#"
import std.fsm

fn main() {
  let m = fsm.machine(
    "idle",
    ["idle", "running", "done", "orphan"],
    [
      fsm.transition("idle", "start", "running"),
      fsm.transition("running", "finish", "done"),
      fsm.transition("running", "abort", "idle"),
    ],
  ).unwrap()

  assert m.step("idle", "start") == Ok("running")
  assert m.step("idle", "finish").is_err()
  assert m.can_trigger("running", "abort")
  assert m.run(["start", "abort", "start", "finish"]) == Ok(["idle", "running", "idle", "running", "done"])
  assert m.unreachable_states() == ["orphan"]
  assert m.deadlock_states() == ["done"]
  assert m.terminal_states() == ["done", "orphan"]
  let diagram = m.to_mermaid()
  assert diagram.contains("stateDiagram-v2")
  assert diagram.contains("state \"idle\" as s0")
  assert diagram.contains("s0 --> s1: start")
  // A generated id never collides with another state's own name.
  let clash = fsm.machine("Wait Auth", ["Wait Auth", "s0"], [fsm.transition("Wait Auth", "go", "s0")]).unwrap()
  assert clash.to_mermaid().contains("s0 --> s1: go")

  // Safe Mermaid aliasing for state names with spaces; newlines rejected.
  let spaced = fsm.machine(
    "Wait Auth",
    ["Wait Auth", "Logged In"],
    [fsm.transition("Wait Auth", "ok", "Logged In")],
  ).unwrap()
  let md = spaced.to_mermaid()
  assert md.contains("state \"Wait Auth\" as s0")
  assert md.contains("s0 --> s1: ok")
  assert fsm.machine("a\nb", ["a\nb"], []).is_err()

  // Reject non-deterministic duplicate (state, event) transitions even via try_from.
  assert fsm.machine(
    "a",
    ["a", "b"],
    [fsm.transition("a", "go", "a"), fsm.transition("a", "go", "b")],
  ).is_err()
  assert fsm.Machine.try_from(
    "a",
    ["a", "b"],
    [fsm.transition("a", "go", "a"), fsm.transition("a", "go", "b")],
  ).is_err()
}
"#,
    );
}

#[test]
fn std_diag_spans_and_rendering() {
    verify(
        r#"
import std.diag

fn main() {
  let src = "let x = 1\nlet y = bad_name + 2\n"
  let start = src.find("bad_name").unwrap()
  let sp = diag.span(start, start + 8).unwrap()
  assert sp.len() == 8
  assert sp.slice(src) == Some("bad_name")

  let loc = diag.line_col(src, start).unwrap()
  assert loc.line == 2 && loc.col == 9

  let d = diag.error("undefined identifier", "main.shiki", sp).with_code("E001").with_label("not found in scope").with_help("did you mean 'x'?")
  let out = diag.render(src, d).unwrap()
  assert out.contains("error[E001]: undefined identifier")
  assert out.contains("--> main.shiki:2:9")
  assert out.contains("^^^^^^^^ not found in scope")
  assert out.contains("= help: did you mean 'x'?")

  // Tab and CJK wide-character alignment + EOF span.
  let tab_src = "\tfoo = 1"
  let tab_out = diag.render(tab_src, diag.warning("unused", "t.shiki", diag.span(1, 4).unwrap())).unwrap()
  assert tab_out.contains(" | \t^^^")

  let cjk_src = "四季 = x"
  let cjk_start = cjk_src.find("x").unwrap()
  let cjk_out = diag.render(cjk_src, diag.note("here", "cjk.shiki", diag.span(cjk_start, cjk_start + 1).unwrap())).unwrap()
  // "四季" has display width 4, " = " has width 3 -> 7 spaces before '^'.
  assert cjk_out.contains(" |        ^")

  let eof = diag.span(src.len(), src.len()).unwrap()
  assert diag.render(src, diag.error("unexpected eof", "main.shiki", eof)).is_ok()
  assert diag.span(5, 2).is_err()
}
"#,
    );
}

#[test]
fn review_fixes_for_expr_schema_and_colormaps() {
    verify(
        r##"
import std.expr
import std.schema
import std.serde
import std.color
import std.polynomial
import std.interp
import std.mime
import std.test

fn chain(n: Int, op: String) -> String {
  let mut src = "x"
  for _ in 0..<n { src = src + " " + op + " x" }
  src
}

fn main() {
  // A flat chain is as tall as it is long: 99 terms evaluate, print and
  // differentiate; a taller tree is an Err, never a runtime trap.
  let sum = expr.parse(chain(98, "+")).unwrap()
  assert sum.eval([("x", 2.0)]).unwrap() == 198.0
  assert sum.to_string() == chain(98, "+")
  assert sum.diff("x").unwrap().simplify().eval([("x", 2.0)]).unwrap() == 99.0
  assert sum.variables() == ["x"]
  assert expr.parse(chain(400, "*")).is_err()
  assert expr.parse(chain(400, "-")).is_err()

  // format is an annotation in Draft 2020-12; $ref still fails closed.
  let s = serde.parse_json("{\"type\":\"string\",\"format\":\"email\"}").unwrap()
  assert schema.is_valid(s, serde.Text("not checked")).unwrap()
  assert schema.validate(serde.parse_json("{\"$ref\":\"#/a\"}").unwrap(), serde.Null).is_err()

  // Colormap stops match matplotlib at t = 0.5.
  let v = color.viridis(0.5).unwrap()
  assert test.approx_eq(v.r, 0.1276, 1e-4) && test.approx_eq(v.g, 0.5669, 1e-4) && test.approx_eq(v.b, 0.5506, 1e-4)
  let p = color.plasma(0.25).unwrap()
  assert test.approx_eq(p.r, 0.4949, 1e-4) && test.approx_eq(p.g, 0.0120, 1e-4)

  // Integer bounds compare exactly beyond 2^53.
  assert !schema.validate_json("{\"maximum\":9007199254740992}", "9007199254740993").unwrap().is_empty()
  assert schema.validate_json("{\"exclusiveMinimum\":9007199254740992}", "9007199254740993").unwrap().is_empty()

  // Scaling a polynomial does not change its roots.
  let tiny = polynomial.from_coeffs([1e-13, 0.0, 1e-13]).unwrap()
  assert polynomial.real_roots(tiny, -1.0, 1.0, 2).unwrap() == []
  let scaled = polynomial.from_coeffs([-2e-12, 0.0, 1e-12]).unwrap()
  let roots = polynomial.real_roots(scaled, -2.0, 2.0, 64).unwrap()
  assert roots.len() == 2 && test.approx_eq(roots[1], 2.0.sqrt(), 1e-9)

  // Bicubic interpolation keeps a linear field linear on a nonuniform grid.
  let xs = [0.0, 1.0, 3.0, 4.0]
  let g = interp.grid2d(xs, [0.0, 1.0, 2.0], xs.concat(xs).concat(xs)).unwrap()
  assert test.approx_eq(g.eval_bicubic(1.5, 0.5).unwrap(), 1.5, 1e-12)
  assert test.approx_eq(g.eval_bicubic(3.5, 2.0).unwrap(), 3.5, 1e-12)

  // Accept ranges with parameters only match those parameters.
  assert mime.negotiate("text/html;level=1", ["text/html;level=2"]).unwrap() == None
  assert mime.negotiate("text/html;level=1, text/html;q=0.5", ["text/html;level=2", "text/html;level=1"]).unwrap() == Some("text/html;level=1")
  assert mime.negotiate("text/plain;charset=UTF-8", ["text/plain; charset=utf-8"]).unwrap() == Some("text/plain; charset=utf-8")
}
"##,
    );
}
