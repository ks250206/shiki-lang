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
fn std_uncertain_propagation_and_monte_carlo() {
    verify(
        r#"
import std.uncertain
import std.test

fn main() {
  let v = uncertain.new(5.0, 0.1).unwrap()
  let i = uncertain.new(2.0, 0.05).unwrap()
  let r = v.div(i).unwrap()
  assert test.approx_eq(r.value, 2.5, 1e-12)
  // sigma(V/I) = sqrt((0.1/2)^2 + (5*0.05/4)^2) = sqrt(0.0025 + 0.00390625)
  assert test.approx_eq(r.sigma, (0.0025 + 0.00390625).sqrt(), 1e-12)
  assert v.is_compatible(uncertain.new(5.1, 0.1).unwrap(), 2.0) == Ok(true)
  assert uncertain.new(1.0, -0.1).is_err()

  // Correlated subtraction cancels identical uncertainty at rho = 1.0.
  let diff = uncertain.sub_correlated(v, v, 1.0).unwrap()
  assert test.approx_eq(diff.value, 0.0, 1e-12)
  assert test.approx_eq(diff.sigma, 0.0, 1e-12)

  // Weighted mean of independent measurements.
  let wm = uncertain.weighted_mean([
    uncertain.new(10.0, 1.0).unwrap(),
    uncertain.new(12.0, 1.0).unwrap(),
  ]).unwrap()
  assert test.approx_eq(wm.value, 11.0, 1e-12)
  assert test.approx_eq(wm.sigma, (0.5).sqrt(), 1e-12)

  // Autodiff propagation and reproducible Monte Carlo agree.
  let ad = uncertain.propagate(fn(xs: Array[F64]) { xs[0] * xs[1] }, [v, i]).unwrap()
  assert test.approx_eq(ad.value, 10.0, 1e-12)
  assert test.approx_eq(ad.sigma, (2.0 * 0.1).hypot(5.0 * 0.05), 1e-12)

  let mc1 = uncertain.monte_carlo(42, 400, fn(xs: Array[F64]) { xs[0] * xs[1] }, [v, i]).unwrap()
  let mc2 = uncertain.monte_carlo(42, 400, fn(xs: Array[F64]) { xs[0] * xs[1] }, [v, i]).unwrap()
  assert mc1.value == mc2.value && mc1.sigma == mc2.sigma
  assert test.approx_eq(mc1.value, 10.0, 0.2)
}
"#,
    );
}

#[test]
fn std_optimize_roots_bfgs_nelder_mead_de_and_simplex() {
    verify(
        r#"
import std.optimize
import std.test

fn main() {
  let ropts = optimize.default_root_options()
  let r_bis = optimize.bisect(fn(x: F64) { x * x - 2.0 }, 1.0, 2.0, ropts).unwrap()
  assert test.approx_eq(r_bis.root, (2.0).sqrt(), 1e-10)
  let r_brent = optimize.brent(fn(x: F64) { x * x * x - x - 2.0 }, 1.0, 2.0, ropts).unwrap()
  assert test.approx_eq(r_brent.value, 0.0, 1e-10)
  let r_newt = optimize.newton(fn(x: F64) { x * x - 9.0 }, fn(x: F64) { 2.0 * x }, 1.0, ropts).unwrap()
  assert test.approx_eq(r_newt.root, 3.0, 1e-10)
  assert optimize.brent(fn(x: F64) { x * x + 1.0 }, 0.0, 2.0, ropts).is_err()

  let mopts = optimize.default_minimize_options()
  // Rosenbrock-like quadratic bowl via BFGS (autodiff) and Nelder-Mead.
  let quad = fn(xs: Array[F64]) {
    let dx = xs[0] - 3.0
    let dy = xs[1] + 2.0
    dx * dx + 4.0 * dy * dy
  }
  let res_bfgs = optimize.bfgs(quad, [0.0, 0.0], mopts).unwrap()
  assert test.approx_eq(res_bfgs.x[0], 3.0, 1e-6)
  assert test.approx_eq(res_bfgs.x[1], -2.0, 1e-6)

  let res_nm = optimize.nelder_mead(quad, [0.0, 0.0], mopts).unwrap()
  assert test.approx_eq(res_nm.x[0], 3.0, 1e-3)
  assert test.approx_eq(res_nm.x[1], -2.0, 1e-3)

  // Reproducible differential evolution.
  let de_opts = optimize.default_de_options(7)
  let res_de = optimize.differential_evolution(quad, [-5.0, -5.0], [5.0, 5.0], de_opts).unwrap()
  assert res_de.value < 1e-3

  // LP: minimize -3x - 2y s.t. x + y <= 4, x <= 2, y <= 3, x,y >= 0 -> x=2, y=2, obj=-10.
  let lp = optimize.simplex([-3.0, -2.0], [[1.0, 1.0], [1.0, 0.0], [0.0, 1.0]], [4.0, 2.0, 3.0]).unwrap()
  assert test.approx_eq(lp.x[0], 2.0, 1e-9)
  assert test.approx_eq(lp.x[1], 2.0, 1e-9)
  assert test.approx_eq(lp.objective, -10.0, 1e-9)
}
"#,
    );
}

#[test]
fn std_geometry_vectors_quaternions_hull_and_spatial_grid() {
    verify(
        r#"
import std.geometry as geo
import std.math
import std.test

fn main() {
  let a = geo.vec2(3.0, 4.0)
  assert test.approx_eq(a.norm(), 5.0, 1e-12)
  let rot = geo.vec2(1.0, 0.0).rotate(0.5 * math.pi())
  assert test.approx_eq(rot.x, 0.0, 1e-12) && test.approx_eq(rot.y, 1.0, 1e-12)

  // 90-degree rotation around Z maps (1, 0, 0) -> (0, 1, 0).
  let q = geo.quaternion_from_axis_angle(geo.vec3(0.0, 0.0, 1.0), 0.5 * math.pi()).unwrap()
  let rv = q.rotate_vec3(geo.vec3(1.0, 0.0, 0.0)).unwrap()
  assert test.approx_eq(rv.x, 0.0, 1e-12) && test.approx_eq(rv.y, 1.0, 1e-12) && test.approx_eq(rv.z, 0.0, 1e-12)

  let square = [geo.vec2(0.0, 0.0), geo.vec2(2.0, 0.0), geo.vec2(2.0, 2.0), geo.vec2(0.0, 2.0)]
  assert test.approx_eq(geo.polygon_area(square).unwrap(), 4.0, 1e-12)
  assert geo.point_in_polygon(geo.vec2(1.0, 1.0), square) == Ok(true)
  assert geo.point_in_polygon(geo.vec2(3.0, 1.0), square) == Ok(false)
  assert geo.segments_intersect(geo.vec2(0.0, 0.0), geo.vec2(2.0, 2.0), geo.vec2(0.0, 2.0), geo.vec2(2.0, 0.0))

  let pts = [geo.vec2(0.0, 0.0), geo.vec2(2.0, 0.0), geo.vec2(1.0, 1.0), geo.vec2(2.0, 2.0), geo.vec2(0.0, 2.0)]
  assert geo.convex_hull(pts).len() == 4

  let cloud = [geo.vec3(0.0, 0.0, 0.0), geo.vec3(0.5, 0.0, 0.0), geo.vec3(5.0, 5.0, 5.0)]
  let grid = geo.spatial_grid3d(cloud, 1.0).unwrap()
  assert grid.neighbors_within(geo.vec3(0.1, 0.0, 0.0), 1.0) == Ok([0, 1])
  assert geo.nearest_point(cloud, geo.vec3(4.9, 5.0, 5.0)) == Some(2)
}
"#,
    );
}

#[test]
fn std_dsp_linalg_and_spectroscopy() {
    verify(
        r#"
import std.dsp
import std.linalg
import std.spectroscopy as spec
import std.math
import std.test

fn main() {
  // DSP: lowpass, filtfilt, convolve, median_filter, Welch PSD, STFT, resample.
  let lp = dsp.butterworth_lowpass(10.0, 100.0).unwrap()
  let mut sig: Array[F64] = []
  for i in 0..<64 {
    let t = i.to_f64() / 100.0
    sig = sig.push((math.tau() * 5.0 * t).sin() + 0.5 * (math.tau() * 40.0 * t).sin())
  }
  let clean = dsp.filtfilt(sig, lp)
  assert clean.len() == 64
  assert dsp.convolve([1.0, 2.0], [3.0, 4.0]) == Ok([3.0, 10.0, 8.0])
  assert dsp.median_filter([1.0, 100.0, 2.0, 3.0, 4.0], 3) == Ok([1.0, 2.0, 3.0, 3.0, 4.0])
  let wopts = dsp.default_welch_options(32).unwrap()
  let psd = dsp.welch_psd(sig, 100.0, wopts).unwrap()
  assert psd.frequencies.len() == 17
  let stft = dsp.stft_magnitude(sig, 16, 8).unwrap()
  assert stft.len() == 7
  assert dsp.resample_linear([0.0, 10.0], 5) == Ok([0.0, 2.5, 5.0, 7.5, 10.0])

  // linalg: LU, det, inv, Cholesky, QR, least_squares, Jacobi eigen.
  let m = linalg.from_rows([[4.0, 2.0], [2.0, 3.0]]).unwrap()
  assert test.approx_eq(linalg.det(m).unwrap(), 8.0, 1e-12)
  let x = linalg.solve(m, [8.0, 7.0]).unwrap()
  assert test.array_approx_eq(x, [1.25, 1.5], 1e-12)
  let mi = linalg.inv(m).unwrap()
  let eye = m.matmul(mi).unwrap()
  assert test.approx_eq(eye.get(0, 0).unwrap(), 1.0, 1e-12)
  assert test.approx_eq(eye.get(0, 1).unwrap(), 0.0, 1e-12)
  let chol = linalg.cholesky(m).unwrap()
  let recon = chol.matmul(chol.transpose().unwrap()).unwrap()
  assert test.approx_eq(recon.get(1, 1).unwrap(), 3.0, 1e-12)
  let qrf = linalg.qr(m).unwrap()
  let qr_prod = qrf.q.matmul(qrf.r).unwrap()
  assert test.approx_eq(qr_prod.get(0, 1).unwrap(), 2.0, 1e-11)
  let eig = linalg.jacobi_eigen(m, 100, 1e-12).unwrap()
  assert test.approx_eq(eig.values[0] + eig.values[1], m.trace().unwrap(), 1e-11)

  // spectroscopy: peaks, Shirley background, cubic XRD, XYZ parser.
  assert test.approx_eq(spec.pseudo_voigt(5.0, 10.0, 5.0, 2.0, 0.5).unwrap(), 10.0, 1e-12)
  assert spec.doniach_sunjic(0.0, 1.0, 0.0, 0.5, 0.1).unwrap() > 0.0
  let bg = spec.shirley_background([10.0, 9.0, 8.0, 7.0, 6.0], [5.0, 6.0, 15.0, 4.0, 2.0], 20, 1e-6).unwrap()
  assert bg.len() == 5 && test.approx_eq(bg[0], 5.0, 1e-6) && test.approx_eq(bg[4], 2.0, 1e-6)
  let si = spec.cubic_lattice(5.431).unwrap()
  assert test.approx_eq(spec.d_spacing(si, 1, 1, 1).unwrap(), 5.431 / (3.0).sqrt(), 1e-12)
  let refs = spec.generate_hkl(si, 1.5406, 60.0, 3).unwrap()
  assert !refs.is_empty()
  assert spec.atomic_mass("Si") == Some(28.085)
  let atoms = spec.parse_xyz("2\nH2\nH 0.0 0.0 0.0\nH 0.0 0.0 0.74\n").unwrap()
  assert atoms.len() == 2 && atoms[0].symbol == "H"
}
"#,
    );
}

#[test]
fn std_text_collections_semver_archive_binary_xml() {
    verify(
        r#"
import std.text
import std.collections as col
import std.semver
import std.archive
import std.binary
import std.bytes
import std.serde
import std.xml

fn main() {
  // std.text
  assert text.to_snake_case("HTTPResponseCode") == "http_response_code"
  assert text.to_camel_case("hello_world_test") == "helloWorldTest"
  assert text.to_pascal_case("hello-world") == "HelloWorld"
  assert text.to_kebab_case("HelloWorld") == "hello-world"
  assert text.display_width("abc") == 3
  assert text.display_width("式言語") == 6
  assert text.levenshtein("kitten", "sitting") == Ok(3)
  assert text.natural_compare("file2", "file10") < 0
  let diff = text.diff_lines(["a", "b", "c"], ["a", "x", "c"]).unwrap()
  assert diff.len() == 4

  // std.collections
  let uf = col.union_find(5).unwrap().union(0, 1).unwrap().union(1, 2).unwrap()
  assert uf.is_connected(0, 2) == Ok(true)
  assert uf.component_count() == 3
  let bs = col.bit_set(128).unwrap().insert(5).unwrap().insert(70).unwrap()
  assert bs.contains(5) == Ok(true) && bs.contains(70) == Ok(true) && bs.count_ones() == 2
  let cache = col.lru_cache[String, Int](2).unwrap().put("a", 1).put("b", 2)
  let (got, cache2) = cache.get("a")
  assert got == Some(1)
  let cache3 = cache2.put("c", 3)
  assert !cache3.contains_key("b") && cache3.contains_key("a") && cache3.contains_key("c")
  let rb = col.ring_buffer[Int](2).unwrap().push(10).push(20).push(30)
  assert rb.to_array() == [20, 30]
  // Issue #220: sizes up to 1048576 (ADR 0144); the LRU cache has no upper
  // bound and takes any hashable key (ADR 0164).
  let wide = col.bit_set(1048576).unwrap().insert(1048575).unwrap()
  assert wide.contains(1048575) == Ok(true) && wide.count_ones() == 1
  assert col.bit_set(1048577).is_err() && col.union_find(1048577).is_err()
  assert col.ring_buffer[Int](1048576).is_ok() && col.ring_buffer[Int](1048577).is_err()
  assert col.lru_cache[String, Int](4097).is_ok() && col.lru_cache[String, Int](0).is_err()
  let pairs = col.lru_cache[(Int, Char), F64](2).unwrap().put((1, 'a'), 0.5).put((2, 'b'), 1.5)
  let (hit, pairs2) = pairs.get((1, 'a'))
  assert hit == Some(0.5) && pairs2.put((3, 'c'), 2.5).keys() == [(1, 'a'), (3, 'c')]
  let ps = col.prefix_set().insert("apple").insert("app").insert("banana")
  assert ps.with_prefix("app") == ["app", "apple"]

  // std.semver
  let v1 = semver.parse("1.2.3-alpha.1+build.5").unwrap()
  let v2 = semver.parse("1.2.3").unwrap()
  assert v1.is_prerelease() && v1.compare(v2) < 0
  let req = semver.parse_req("^1.2.0, <2.0.0").unwrap()
  assert v2.satisfies(req)
  assert !semver.parse("2.0.0").unwrap().satisfies(req)

  // std.archive (tar & tar.gz + path traversal guard)
  let e1 = archive.entry("docs/hello.txt", bytes.utf8("hello tar").unwrap()).unwrap()
  assert archive.entry("../escape.txt", [1]).is_err()
  let tgz = archive.to_tar_gz([e1]).unwrap()
  let extracted = archive.from_tar_gz(tgz, archive.default_extract_options()).unwrap()
  assert extracted.len() == 1 && extracted[0].name == "docs/hello.txt"
  assert bytes.from_utf8(extracted[0].data) == Ok("hello tar")

  // std.binary (Reader/Writer + CBOR)
  let buf = binary.writer().write_u16_be(513).unwrap().write_f64_le(2.5).unwrap().write_utf8("ok").unwrap().to_bytes()
  let r0 = binary.reader(buf).unwrap()
  let (n, r1) = r0.read_u16_be().unwrap()
  let (x, r2) = r1.read_f64_le().unwrap()
  let (s, r3) = r2.read_utf8(2).unwrap()
  assert n == 513 && x == 2.5 && s == "ok" && r3.is_eof()
  let doc = serde.Object([("a", serde.Int(-42)), ("b", serde.List([serde.Bool(true), serde.Text("式")]))])
  let cbor = binary.to_cbor(doc).unwrap()
  assert binary.from_cbor(cbor) == Ok(doc)

  // std.xml
  let root = xml.parse("<?xml version=\"1.0\"?><!-- note --><root id=\"1\"><item>A &amp; B</item><empty/></root>").unwrap()
  assert root.name == "root" && root.attr("id") == Some("1")
  assert root.first_child("item").unwrap().text_content() == "A & B"
  assert xml.parse("<a></b>").is_err()
}
"#,
    );
}

#[test]
fn std_markdown_jwt_template_retry_cron_and_prompt() {
    verify(
        r##"
import std.markdown as md
import std.jwt
import std.template as tpl
import std.retry
import std.cron
import std.time
import std.prompt
import std.serde
import std.crypto

fn main() {
  // std.markdown (with XSS-safe link handling)
  let html_out = md.to_html("# Title\n\nHello **world** and [safe](https://example.com) and [bad](javascript:alert(1)).\n\n- one\n- two\n").unwrap()
  assert html_out.contains("<h1>Title</h1>")
  assert html_out.contains("<strong>world</strong>")
  assert html_out.contains("<a href=\"https://example.com\">safe</a>")
  assert !html_out.contains("javascript:")

  // std.jwt (HS256 and Ed25519 + expiration + alg mismatch rejection)
  let mut secret: Array[Int] = []
  for i in 0..<32 { secret = secret.push(i + 1) }
  let claims = jwt.Claims {
    sub: Some("user-1"),
    iss: Some("shiki"),
    aud: Some("api"),
    exp: Some(2000),
    iat: Some(1000),
    nbf: Some(1000),
    extra: [("role", serde.Text("admin"))],
  }
  let tok = jwt.sign_hs256(secret, claims).unwrap()
  let opts = jwt.VerifyOptions.try_from(1500, 0, Some("shiki"), Some("api")).unwrap()
  let verified = jwt.verify_hs256(secret, tok, opts).unwrap()
  assert verified.sub == Some("user-1")
  // Expired token rejected
  let expired_opts = jwt.verify_options(2500).unwrap()
  assert jwt.verify_hs256(secret, tok, expired_opts).is_err()
  // Ed25519 round-trip
  let pubkey = crypto.ed25519_public(secret).unwrap()
  let ed_tok = jwt.sign_ed25519(secret, claims).unwrap()
  assert jwt.verify_ed25519(pubkey, ed_tok, opts).is_ok()
  assert jwt.verify_hs256(secret, ed_tok, opts).is_err()

  // std.template (if/else, for loop, HTML escaping)
  let ctx = serde.Object([
    ("show", serde.Bool(true)),
    ("user", serde.Object([("name", serde.Text("<Alice>"))])),
    ("items", serde.List([serde.Text("x"), serde.Text("y")])),
  ])
  let rendered = tpl.render_html("{% if show %}Hi {{ user.name }}:{% for i in items %}[{{ i }}]{% endfor %}{% else %}nope{% endif %}", ctx).unwrap()
  assert rendered == "Hi &lt;Alice&gt;:[x][y]"

  // std.retry (backoff schedule, token bucket, circuit breaker)
  let bo = retry.default_backoff_options(42)
  let sched1 = retry.schedule(bo).unwrap()
  let sched2 = retry.schedule(bo).unwrap()
  assert sched1 == sched2 && sched1.len() == 3
  let tb = retry.token_bucket(2.0, 1.0, 0).unwrap()
  let (ok1, tb1) = tb.allow(2.0, 0).unwrap()
  let (ok2, tb2) = tb1.allow(1.0, 0).unwrap()
  let (ok3, _) = tb2.allow(1.0, 1000).unwrap()
  assert ok1 && !ok2 && ok3
  let cb = retry.circuit_breaker(2, 5000).unwrap().record_failure(100).unwrap().record_failure(200).unwrap()
  assert !cb.is_allowed(1000) && cb.is_allowed(5200)

  // std.cron (IANA timezone aware)
  let expr = cron.parse("30 9 * * 1-5").unwrap()
  let start = time.parse("2024-06-03T00:00:00Z").unwrap()
  // 2024-06-03 is Monday; 09:30 Asia/Tokyo == 00:30Z
  let next = expr.next_after(start, "Asia/Tokyo", 7).unwrap().unwrap()
  assert time.format(next, "Asia/Tokyo") == Ok("2024-06-03T09:30:00+09:00")

  // std.prompt (token budget trimming + JSON Schema tool)
  let schema = prompt.schema_object([("city", prompt.schema_string("City name"))], ["city"])
  let tool = prompt.tool_spec("get_weather", "Lookup weather", schema).unwrap()
  let pb = prompt.builder().system("Be concise.").user("Old msg 1").assistant("Old reply 1").user("Latest question").with_tool(tool)
  let trimmed = pb.fit_budget(120).unwrap()
  assert trimmed.to_messages().len() >= 2
  assert trimmed.to_json().contains("get_weather")
}
"##,
    );
}

#[test]
fn review_fixes_for_cron_archive_linalg_optimize_semver_and_text() {
    verify(
        r#"
import std.cron
import std.time
import std.archive
import std.bytes
import std.linalg
import std.optimize
import std.semver
import std.text
import std.collections as col

fn main() {
  // Both day fields restricted: either one matches (POSIX cron).
  let e = cron.parse("0 0 1 * 1").unwrap()
  assert e.matches(time.parse("2026-12-07T00:00:00Z").unwrap(), "UTC").unwrap()
  assert e.matches(time.parse("2026-12-01T00:00:00Z").unwrap(), "UTC").unwrap()
  assert !e.matches(time.parse("2026-12-08T00:00:00Z").unwrap(), "UTC").unwrap()
  let next = e.next_after(time.parse("2026-12-01T00:00:00Z").unwrap(), "UTC", 31).unwrap().unwrap()
  assert time.format(next, "UTC").unwrap() == time.format(time.parse("2026-12-07T00:00:00Z").unwrap(), "UTC").unwrap()
  // "5/20" runs from 5 to the end of the field.
  assert cron.parse("5/20 * * * *").unwrap().matches(time.parse("2026-12-08T03:45:00Z").unwrap(), "UTC").unwrap()

  // A one-byte entry fits options of exactly one entry and one byte.
  let tgz = archive.to_tar_gz([archive.entry("a", [65]).unwrap()]).unwrap()
  assert archive.from_tar_gz(tgz, archive.ExtractOptions.try_from(1, 1).unwrap()).unwrap().len() == 1
  // The ustar prefix field is part of the path.
  let mut tar = archive.to_tar([archive.entry("b.txt", [66]).unwrap()]).unwrap()
  let prefix = bytes.utf8("dir").unwrap()
  for i in 0..<prefix.len() { tar[345 + i] = prefix[i] }
  let mut sum = 0
  for i in 0..<512 { sum += if i >= 148 && i < 156 { 32 } else { tar[i] } }
  // Rewrite the checksum: six octal digits, NUL, space.
  let mut v = sum
  let mut pos = 153
  while pos >= 148 {
    tar[pos] = 48 + v % 8
    v = v / 8
    pos -= 1
  }
  tar[154] = 0
  tar[155] = 32
  let entries = archive.from_tar(tar, archive.default_extract_options()).unwrap()
  assert entries[0].name == "dir/b.txt"

  // Singular matrices have determinant 0; scale does not decide singularity.
  assert linalg.det(linalg.from_rows([[1.0, 2.0], [2.0, 4.0]]).unwrap()).unwrap() == 0.0
  let tiny = linalg.from_rows([[1e-20, 0.0], [0.0, 2e-20]]).unwrap()
  assert linalg.solve(tiny, [1e-20, 2e-20]).unwrap() == [1.0, 1.0]
  // Nor do different scales of the equations and of the unknowns.
  let mixed = linalg.from_rows([[1e10, 0.0], [0.0, 1e-10]]).unwrap()
  assert (linalg.det(mixed).unwrap() - 1.0).abs() < 1e-12
  assert linalg.solve(mixed, [1e10, 1e-10]).unwrap() == [1.0, 1.0]
  assert (linalg.inv(mixed).unwrap().get(1, 1).unwrap() - 1e10).abs() < 1e-2
  assert linalg.least_squares(mixed, [1e10, 1e-10]).unwrap() == [1.0, 1.0]
  assert linalg.det(linalg.from_rows([[1.0, 0.0], [0.0, 1e-16]]).unwrap()).unwrap() == 1e-16
  // Every row and column has its own unit: D A E with det(A) = -2.
  let units = linalg.from_rows([[1e12, 2e-3], [3e4, 4e-11]]).unwrap()
  assert (linalg.det(units).unwrap() + 20.0).abs() < 1e-9
  // Dependent rows and columns stay singular in any unit.
  for m in [
    [[1e10, 2e10], [2e-10, 4e-10]],
    [[1e10, 1e-10], [2e10, 2e-10]],
    [[0.0, 0.0], [1e-10, 1.0]],
  ] {
    let a = linalg.from_rows(m).unwrap()
    assert linalg.det(a).unwrap() == 0.0
    assert linalg.solve(a, [1.0, 1.0]) == Err("matrix is singular")
  }
  let rounded = linalg.from_rows([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0], [7.0, 8.0, 9.0]]).unwrap()
  assert linalg.det(rounded).unwrap() == 0.0
  // The limit of a pivot neither overflows nor vanishes at the ends of F64.
  let wide = linalg.from_rows([[1e308, 0.0], [0.0, 1e-308]]).unwrap()
  assert (linalg.det(wide).unwrap() - 1.0).abs() < 1e-15
  assert linalg.solve(wide, [1e308, 1e-308]).unwrap() == [1.0, 1.0]
  assert linalg.inv(wide).unwrap().to_flat() == [1.0 / 1e308, 0.0, 0.0, 1.0 / 1e-308]
  assert linalg.least_squares(wide, [1e308, 1e-308]).unwrap() == [1.0, 1.0]
  let mut huge = Array.filled(40000, 0.0)
  for i in 0..<200 { huge[i * 201] = 1e306 }
  let huge = linalg.from_flat(200, 200, huge).unwrap()
  assert linalg.solve(huge, Array.filled(200, 1e306)).unwrap() == Array.filled(200, 1.0)
  assert linalg.least_squares(huge, Array.filled(200, 1e306)).unwrap() == Array.filled(200, 1.0)
  let subnormal = linalg.from_rows([[1e-310, 3e-310], [1e-310 / 3.0, 1e-310]]).unwrap()
  assert linalg.det(subnormal).unwrap() == 0.0
  assert linalg.solve(subnormal, [1e-310, 1e-310]) == Err("matrix is singular")
  assert linalg.inv(subnormal).is_err()
  assert linalg.least_squares(subnormal, [1e-310, 1e-310]) == Err("rank-deficient matrix in least_squares")
  // Running out of Jacobi sweeps is an error.
  let m = linalg.from_rows([[2.0, 1.0, 1.0], [1.0, 2.0, 1.0], [1.0, 1.0, 2.0]]).unwrap()
  assert linalg.jacobi_eigen(m, 1, 1e-12).is_err()
  assert optimize.bisect(fn(x: F64) { x * x - 2.0 }, 1.0, 2.0, optimize.RootOptions.try_from(1e-15, 3).unwrap()).is_err()

  // Prereleases only match when a comparator names that version.
  let req = semver.parse_req("^1.2.3").unwrap()
  assert !semver.parse("1.3.0-alpha").unwrap().satisfies(req)
  assert semver.parse("1.2.3-rc.1").unwrap().satisfies(semver.parse_req(">=1.2.3-rc.0, <2.0.0").unwrap())
  assert semver.parse("1.0.0-alpha.-1").unwrap().compare(semver.parse("1.0.0-alpha.2").unwrap()) == 1

  assert text.levenshtein("kitten", "sitting").unwrap() == 3
  assert col.UnionFind.try_from([1, 0], [0, 0], 2).unwrap().find(0).is_err()
}
"#,
    );
}

#[test]
fn review_fixes_for_jwt_template_markdown_and_xml() {
    verify(
        r#"
import std.template as tpl
import std.markdown as md
import std.xml
import std.serde

fn main() {
  let xs = serde.List([serde.Int(1), serde.Int(2), serde.Int(3), serde.Int(4), serde.Int(5), serde.Int(6), serde.Int(7), serde.Int(8), serde.Int(9), serde.Int(10)])
  let ctx = serde.Object([("xs", xs)])
  let deep = "{% for a in xs %}{% for b in xs %}{% for c in xs %}{% for d in xs %}{% for e in xs %}{% for f in xs %}{% endfor %}{% endfor %}{% endfor %}{% endfor %}{% endfor %}{% endfor %}"
  assert tpl.render_text(deep, ctx).is_err()
  assert tpl.render_text("{% for a in xs %}{{ a }}{% endfor %}", ctx).unwrap() == "12345678910"

  assert md.to_html("ü*é* [ä](/p) `<ö>` **x** a*").unwrap() == "<p>ü<em>é</em> <a href=\"/p\">ä</a> <code>&lt;ö&gt;</code> <strong>x</strong> a*</p>"
  assert md.to_html("[x](javascript:alert)").unwrap() == "<p>x</p>"

  let doc = xml.parse("<r><![CDATA[a < b & c]]><?pi data?><c>&amp;</c></r>").unwrap()
  assert doc.text_content() == "a < b & c&"
}
"#,
    );
}
