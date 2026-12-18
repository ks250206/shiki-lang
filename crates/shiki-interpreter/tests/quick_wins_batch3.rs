//! Regression tests for Batch 3 stdlib fixes:
//! #336, #338, #344, #352, #354, #355, #356, #357,
//! #366, #369, #374, #377, #378, #379, #381, #382.

use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn run(source: &str) {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))
        .unwrap_or_else(|e| panic!("load: {e:?}"));
    let mut output = vec![];
    check(&program)
        .unwrap_or_else(|e| panic!("check: {e:?}"))
        .run(&mut output)
        .unwrap_or_else(|e| panic!("run: {e:?}"));
}

#[test]
fn science_stdlib_batch3_366_369_374_377_378_379_381_382() {
    run(r#"
import std.linalg
import std.math
import std.stats
import std.uncertain
import std.optimize
import std.numeric
import std.graph
import std.geo
import std.plot

fn main() {
  // #366: linalg.qr and least_squares scale large columns without overflow
  let a = linalg.from_rows([[1e200, 1e200], [1e200, 0.0]]).unwrap()
  let f = linalg.qr(a).unwrap()
  let sub = f.r.get(1, 0).unwrap()
  assert sub.abs() < 1e186
  let sol = linalg.least_squares(a, [2e200, 1e200]).unwrap()
  assert (sol[0] - 1.0).abs() < 1e-9
  assert (sol[1] - 1.0).abs() < 1e-9

  // #369: incomplete gamma & beta reject NaN and converge for large (a, x)
  let nan = 0.0 / 0.0
  assert math.regularized_incomplete_gamma_p(1.0, nan).is_err()
  assert math.regularized_incomplete_gamma_p(nan, 1.0).is_err()
  assert math.regularized_incomplete_beta(1.0, 1.0, nan).is_err()
  assert math.regularized_incomplete_beta(nan, 1.0, 0.5).is_err()
  let g_math = math.regularized_incomplete_gamma_p(50000.0, 50000.0).unwrap()
  let g_stats = stats.gamma_inc(50000.0, 50000.0).unwrap()
  assert (g_math - g_stats).abs() < 1e-12
  assert (g_math - 0.5005947080663908).abs() < 1e-9

  // #374: uncertain finiteness, singular pow, NaN rho/coverage, tiny sigma weighted_mean
  let u0 = uncertain.new(0.0, 0.1).unwrap()
  let u1 = uncertain.new(1.0, 0.1).unwrap()
  let ut = uncertain.new(5.0, 1e-200).unwrap()
  assert u0.pow(0.5).is_err()
  assert uncertain.add_correlated(u1, u1, nan).is_err()
  assert u1.interval(nan).is_err()
  assert u1.is_compatible(u1, nan).is_err()
  let wm = uncertain.weighted_mean([ut, ut]).unwrap()
  assert (wm.value - 5.0).abs() < 1e-12
  assert wm.sigma > 0.0 && wm.sigma.is_finite()
  assert (wm.sigma - 1e-200 / 2.0.sqrt()).abs() < 1e-212

  // #377: optimize.bfgs backtracks when f returns NaN outside domain
  let opts = optimize.default_minimize_options()
  let bfgs_res = optimize.bfgs(fn(xs: Array[F64]) {
    if xs[0] < 0.0 { nan } else { xs[0] * xs[0] }
  }, [0.5], opts).unwrap()
  assert bfgs_res.x[0] >= 0.0 && bfgs_res.x[0] < 1e-4

  // #378: numeric.minimize_nd handles large gradient scales (1e160 * x^2)
  // AND preserves fast convergence on well-scaled offset quadratics
  let min_x = numeric.minimize_nd(fn(xs: Array[F64]) { 1e160 * xs[0] * xs[0] }, [1.0], 1e-6, 100).unwrap()
  assert min_x[0].abs() < 1e-4
  let min_off = numeric.minimize_nd(fn(xs: Array[F64]) { (xs[0] - 1000.0) * (xs[0] - 1000.0) }, [0.0], 1e-6, 100).unwrap()
  assert (min_off[0] - 1000.0).abs() < 1e-4
  let min_2d = numeric.minimize_nd(fn(xs: Array[F64]) {
    (xs[0] - 50.0) * (xs[0] - 50.0) + (xs[1] + 30.0) * (xs[1] + 30.0)
  }, [0.0, 0.0], 1e-6, 40).unwrap()
  assert (min_2d[0] - 50.0).abs() < 1e-4 && (min_2d[1] + 30.0).abs() < 1e-4
  let big_u = uncertain.new(1e308, 1.0).unwrap()
  assert big_u.z_score(-1e308).is_err()

  // #379: graph.connected_components is invariant under vertex relabeling on directed graphs
  let g1 = graph.from_edges(2, true, [graph.Edge { from: 0, to: 1, weight: 1.0 }]).unwrap()
  let g2 = graph.from_edges(2, true, [graph.Edge { from: 1, to: 0, weight: 1.0 }]).unwrap()
  assert g1.connected_components().len() == 1
  assert g2.connected_components().len() == 1
  assert g1.connected_components()[0].len() == 2
  assert g2.connected_components()[0].len() == 2

  // #381: World Mercator (EPSG:3395) large northing & degenerate conic (lat1 = -lat2)
  let wmerc = geo.epsg(3395).unwrap()
  let ll = geo.unproject(wmerc, geo.Projected { easting: 0.0, northing: 1e10 }).unwrap()
  assert ll.lat == 90.0 && ll.lon == 0.0
  let ll_south = geo.unproject(wmerc, geo.Projected { easting: 0.0, northing: -1e10 }).unwrap()
  assert ll_south.lat == -90.0
  let albers = geo.albers_equal_area(geo.wgs84(), geo.ConicParams {
    lat1: 30.0, lat2: -30.0, lat0: 0.0, lon0: 0.0, false_easting: 0.0, false_northing: 0.0
  })
  assert geo.project(albers, geo.lat_lon(10.0, 10.0).unwrap()).is_err()
  let lcc = geo.lambert_conformal_conic(geo.wgs84(), geo.ConicParams {
    lat1: 30.0, lat2: -30.0, lat0: 0.0, lon0: 0.0, false_easting: 0.0, false_northing: 0.0
  })
  assert geo.project(lcc, geo.lat_lon(10.0, 10.0).unwrap()).is_err()

  // #382: plot.auto_panel + unit suffix renders cleanly via plot.svg
  let long_label = "a".repeat(75)
  let s = plot.line("s", ("meters/sec", [0.0, 1.0]), ("m", [0.0, 1.0]))
  let p = plot.auto_panel(long_label, "y", [s], false, false).unwrap()
  let svg = plot.svg("title", [p]).unwrap()
  assert svg.contains("<svg")
}
"#);
}

#[test]
fn data_text_time_cli_stdlib_batch3_336_338_344_352_354_355_356_357() {
    run(r#"
import std.semver
import std.jwt
import std.bytes
import std.crypto
import std.serde
import std.path
import std.ini
import std.cache
import std.time
import std.cli
import std.diag
import std.text

fn main() {
  // #336: semver rejects leading-zero prerelease, compares >i64 digits, checks bump overflow
  assert semver.parse("1.0.0-01").is_err()
  assert semver.parse("1.0.0+01").is_ok()
  let c = semver.parse("1.0.0-99999999999999999999").unwrap()
  let d = semver.parse("1.0.0-100000000000000000000").unwrap()
  assert c.compare(d) == -1
  assert d.compare(c) == 1
  assert semver.parse("9223372036854775807.0.0").unwrap().bump_major().is_err()
  assert semver.parse("0.9223372036854775807.0").unwrap().bump_minor().is_err()
  assert semver.parse("0.0.9223372036854775807").unwrap().bump_patch().is_err()

  // #338: jwt overflow-free leeway, array aud, fractional NumericDate
  let key32 = bytes.utf8("0123456789abcdef0123456789abcdef").unwrap()
  let c1 = jwt.Claims { exp: Some(1000), nbf: Some(500), ..jwt.empty_claims() }
  let tok1 = jwt.sign_hs256(key32, c1).unwrap()
  let opts_min = jwt.VerifyOptions.try_from(Int.MIN, 1, None, None).unwrap()
  assert jwt.verify_hs256(key32, tok1, opts_min).is_err() // not yet valid, no overflow crash
  let opts_max = jwt.VerifyOptions.try_from(Int.MAX, 1, None, None).unwrap()
  assert jwt.verify_hs256(key32, tok1, opts_max).is_err() // expired, no overflow crash

  // Construct RFC 7519 token with array aud and fractional exp/nbf/iat
  let h64 = bytes.base64url(bytes.utf8("{\"alg\":\"HS256\",\"typ\":\"JWT\"}").unwrap()).unwrap()
  let p64 = bytes.base64url(bytes.utf8("{\"aud\":[\"api\",\"web\"],\"exp\":1700000000.5,\"nbf\":1600000000.25,\"iat\":1600000000.75}").unwrap()).unwrap()
  let sig = crypto.hmac_sha256(key32, bytes.utf8(h64 + "." + p64).unwrap()).unwrap()
  let rfc_tok = h64 + "." + p64 + "." + bytes.base64url(sig).unwrap()
  let dec = jwt.decode_unverified(rfc_tok).unwrap()
  assert dec.claims.exp == Some(1700000000)
  // nbf rounds up (ceil) so 1600000000.25 is not accepted early at 1600000000
  assert dec.claims.nbf == Some(1600000001)
  let dup_aud = jwt.Claims {
    extra: [("aud", serde.List([serde.Text("a")])), ("aud", serde.List([serde.Text("b")]))],
    ..jwt.empty_claims()
  }
  assert jwt.sign_hs256(key32, dup_aud).is_err()
  let opts_web = jwt.VerifyOptions.try_from(1650000000, 0, None, Some("web")).unwrap()
  assert jwt.verify_hs256(key32, rfc_tok, opts_web).is_ok()
  let opts_other = jwt.VerifyOptions.try_from(1650000000, 0, None, Some("admin")).unwrap()
  assert jwt.verify_hs256(key32, rfc_tok, opts_other).is_err()

  // #344: path edge cases
  assert path.relative_to("a", "../b").is_err()
  assert path.relative_to("../a", "../b") == Ok("../a")
  assert !path.matches_glob("etc/*", "/etc/passwd")
  assert path.matches_glob("/etc/*", "/etc/passwd")
  assert path.with_file_name("/", "foo").is_err()
  assert path.parent("///a") == Some("/")

  // #352: ini & cache quoted parsing and ETag quotes
  assert ini.parse("a = \"hello\" \"world\"").is_err()
  assert ini.parse("b = \"unclosed").is_err()
  assert ini.parse("c = 'hello' 'world'").is_err()
  assert ini.parse("d = 'unclosed").is_err()
  assert ini.parse("ok = \"hello\\nworld\"").unwrap().get("", "ok") == Some("hello\nworld")
  assert cache.parse_cache_control("max-age=1\"2\"3").is_err()
  assert cache.parse_cache_control("max-age=\"123\"").unwrap().max_age == Some(123)
  assert !cache.etag_matches("abc", "abc")
  assert cache.etag_matches("\"abc\"", "\"abc\"")
  assert cache.etag_matches("W/\"abc\"", "\"abc\"")

  // #354: std.time accepts -00:00 and lowercase z, validates zone in parse_with
  let t_minus = time.parse("2024-01-01T00:00:00-00:00").unwrap()
  let t_z = time.parse("2024-01-01T00:00:00z").unwrap()
  let t_Z = time.parse("2024-01-01T00:00:00Z").unwrap()
  assert t_minus == t_Z && t_z == t_Z
  assert time.parse_with("2024-01-01 00:00:00 +09:00", "%Y-%m-%d %H:%M:%S %:z", "Not/A_Zone").is_err()
  assert time.parse_with("2024-01-01 00:00:00 +09:00", "%Y-%m-%d %H:%M:%S %:z", "UTC").is_ok()

  // #355: std.cli.format_table uses display width for CJK characters
  let table = cli.format_table(["名前", "値"], [["日本語", "1"], ["a", "20"]]).unwrap()
  let tlines = table.split("\n")
  assert text.display_width(tlines[0]) == text.display_width(tlines[1])
  assert text.display_width(tlines[1]) == text.display_width(tlines[2])
  assert text.display_width(tlines[1]) == text.display_width(tlines[3])

  // #356: std.diag.render handles zero-width combining marks without shifting caret
  let src = "e\u{0301}x"
  // "e" (col 0) + "\u{0301}" (col 1) -> scalar index 2..3 is "x"
  let sp = diag.Span.try_from(2, 3).unwrap()
  let d_err = diag.error("bad", "test.shiki", sp)
  let rendered = diag.render(src, d_err).unwrap()
  let rlines = rendered.split("\n")
  // rlines[4] is "  |  ^" (1 space after "| " because display width of "e\u{0301}" is 1)
  assert rlines[4].ends_with("|  ^")

  // #357: std.text.natural_compare >18 digits and pad_display_end multi-char fill
  assert text.natural_compare("a99999999999999999999", "a100000000000000000000") == -1
  assert text.natural_compare("a100000000000000000000", "a99999999999999999999") == 1
  assert text.pad_display_end("a", 5, "ab") == "aabab"
  assert text.display_width(text.pad_display_end("a", 5, "ab")) == 5
  assert text.pad_display_end("a", 4, "ab") == "aaba"
  assert text.display_width(text.pad_display_end("a", 4, "あ")) <= 4
}
"#);
}
