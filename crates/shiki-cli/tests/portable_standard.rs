#![cfg(not(target_family = "wasm"))]

use std::{fs, process::Command};
use tempfile::tempdir;

fn stage2_available() -> bool {
    cfg!(shiki_embedded_stage2)
        || std::env::var_os("SHIKI_TEST_CLI").is_some()
        || std::env::var_os("SHIKI_STAGE2_BIN").is_some()
}

#[test]
fn the_environment_grant_is_exact_and_distinguishes_unset_values() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.env
async fn main() effects { Async, Environment, Console } {
  println(await env.get("SHIKI_MODE"))
  println(await env.get("SHIKI_MISSING"))
  println(await env.get("SHIKI_MODE_EXTRA"))
}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("policy.json"),
        r#"{"environment":["SHIKI_MODE","SHIKI_MISSING"]}"#,
    )
    .unwrap();
    let mut targets = vec!["interpreter"];
    if stage2_available() && Command::new("wasmtime").arg("--version").output().is_ok() {
        targets.push("wasm");
    }
    for target in targets {
        let output = shiki_command()
            .current_dir(dir.path())
            .env("SHIKI_MODE", "日本語")
            .env("SHIKI_MODE_EXTRA", "ungranted")
            .env_remove("SHIKI_MISSING")
            .env("RUSTC", "/nonexistent/rustc")
            .env("CARGO", "/nonexistent/cargo")
            .args([
                "run",
                "main.shiki",
                "--target",
                target,
                "--policy",
                "policy.json",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            output.stdout,
            "Ok(Some(\"日本語\"))\nOk(None)\nErr(\"permission denied: Env.get\")\n".as_bytes()
        );
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn nanoid_native_core_build_matches_interpreter() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.nanoid

async fn main() -> Result[Unit, String] effects { Async, Console, Random } {
  println(nanoid.step(nanoid.url_alphabet(), 21)?)
  println(nanoid.from_random("ab", 4, [0, 1, 0, 1])?.unwrap())
  println(await nanoid.new()?.len())
  Ok(())
}
"#,
    )
    .unwrap();
    fs::write(dir.path().join("policy.json"), r#"{"random":true}"#).unwrap();
    let policy = ["--policy", "policy.json"];
    let reference = shiki_command()
        .current_dir(dir.path())
        .args(["run", "main.shiki", "--target", "interpreter"])
        .args(policy)
        .output()
        .unwrap();
    assert!(reference.status.success(), "{reference:?}");
    assert_eq!(reference.stdout, b"34\nbaba\n21\n");

    if !stage2_available() {
        return;
    }

    // A successful run alone can miss an unsupported Core call in the native build.
    let app = dir
        .path()
        .join(format!("app{}", std::env::consts::EXE_SUFFIX));
    let build = shiki_command()
        .current_dir(dir.path())
        .args(["build", "main.shiki", "--target", "native"])
        .args(["--pipeline", "core", "-o"])
        .arg(&app)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let native = Command::new(app)
        .current_dir(dir.path())
        .args(policy)
        .output()
        .unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_eq!(native.stdout, reference.stdout);
}

#[test]
fn portable_hash_regex_and_exact_arithmetic_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.url
import std.bytes
import std.regex
import std.hash
import std.uuid
import std.exact
import std.random

fn run() -> Result[String, String] {
  assert url.decode(url.encode("式 +")?)? == "式 +"
  assert random.shuffle(0, [101, 102, 103, 104])? == [104, 102, 101, 103]
  assert bytes.from_latin1([128,181])? == "\u{80}µ"
  assert bytes.from_windows1252([128,181])? == "€µ"
  assert bytes.from_shift_jis([147,250,150,123])? == "日本"
  assert bytes.from_shift_jis([130]).is_err()
  let match_text = regex.find("[a-z]+", "式abc")?.unwrap_or("")
  let hash_text = hash.sha256(bytes.utf8(match_text)?)?
  let id = uuid.v7(0, [0,0,0,0,0,0,0,0,0,0])?
  let bounds = exact.interval(0.1, 0.1)?.add(exact.interval(0.2, 0.2)?)?
  assert bounds.lower() == 0.3 && bounds.upper() == 0.30000000000000004
  let seventh = exact.rational("1/7")?.to_bigfloat(128, exact.HalfEven)?
  let seven = exact.bigfloat("7", 3, exact.Ceil)?
  assert seventh.mul(seven, 128, exact.HalfEven)?.format() == "1"
  assert seventh.to_decimal(30, exact.HalfEven)?.format() == "0.142857142857142857142857142857"
  let amount = exact.rational("1/8")?.to_decimal(2, exact.HalfEven)?
  Ok(uuid.format(id) + " " + amount.format() + " " + hash_text)
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"Ok(\"00000000-0000-7000-8000-000000000000 0.12 ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\")\n");
    }
}

#[test]
fn portable_exact_operators_number_theory_and_quad_agree() {
    // ADR 0086. The integrands use only +, -, *, / and sqrt, which IEEE 754
    // rounds identically everywhere, so values and error estimates match.
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.exact as e
import std.math
import std.numeric

fn run() -> Result[Unit, String] effects { Console } {
  let a = e.bigint("123456789012345678901234567890")?
  let b = e.bigint_from_int(-97)
  println([a + b, a - b, a * b, a / b, a % b, -a])
  println([a < b, a >= b, a == a, a != b])
  let mut f = e.bigint_from_int(1)
  for i in 1..=30 { f *= e.bigint_from_int(i) }
  f = f + e.bigint_from_int(0)
  println(f)
  println(e.bigint_from_int(2).pow(200)?)
  println(e.bigint_from_int(2).pow(100000000))
  println(e.bigint("1000000000000000000000")?.isqrt()?.to_string() + " " + e.bigint_from_int(-48).gcd(e.bigint_from_int(18))?.to_string())
  println((e.bigint_from_int(Int.MAX) + e.bigint_from_int(1)).to_int())
  let half = e.ratio(1, 2)?
  let third = e.ratio(-2, -6)?
  println([half + third, half - third, half * third, half / third, -half])
  println(third < half)
  let d = e.decimal("0.10")? + e.decimal("0.20")?
  println([d, d * e.decimal("1.5")?, -d])
  println([d == e.decimal("0.3")?, d < e.decimal("0.31")?])
  println(math.mod_pow(123456789, 987654321, 9223372036854775783))
  println(math.mod_pow(3, Int.MIN, 7))
  println(math.mod_inverse(Int.MIN, Int.MAX))
  println(math.factorize(Int.MAX))
  println(math.factorize(1000000016000000063))
  println(math.is_prime(9223372036854775783))
  println(math.primes_up_to(60))
  let inf = numeric.inf()
  println(numeric.quad_error(fn(x: F64) { 1.0 / x.sqrt() }, 0.0, 1.0, 1e-10))
  println(numeric.quad_error(fn(x: F64) { 1.0 / (1.0 + x * x) }, -inf, inf, 1e-12))
  println(numeric.quad_error(fn(x: F64) { 1.0 / (x * x) }, 1.0, inf, 1e-12))
  println(numeric.quad(fn(x: F64) { 1.0 / x }, -1.0, 1.0, 1e-10))
  let one = e.bigint_from_int(1)
  let nines = e.bigint_from_int(10).pow(1048575)? - one
  let most = nines * e.bigint_from_int(10) + e.bigint_from_int(9)
  println([most > nines, (-nines).add(one).is_ok(), most.to_int() == None])
  println(most.add(one))
  println((-nines).sub(one))
  let c = a * b
  let keys: Map[String, Int] = Map.new().insert(c.to_string(), 1)
  println([c == e.bigint("-11975308534197530853419753085330")?, (-c).abs() == -c, c.abs() == -c, c.to_string().len() == 33])
  println(keys.get("-11975308534197530853419753085330"))
  println(c.to_rational().to_decimal(2, e.HalfEven)?.to_rational()?.numerator())
  Ok(())
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    let mut outputs = vec![];
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        outputs.push(String::from_utf8(output.stdout).unwrap());
    }
    let first = outputs[0].lines().collect::<Vec<_>>();
    assert_eq!(
        first[0],
        "[123456789012345678901234567793, 123456789012345678901234567987, -11975308534197530853419753085330, -1272750402189130710322005854, 52, -123456789012345678901234567890]"
    );
    assert_eq!(first[1], "[false, true, true, true]");
    assert_eq!(first[2], "265252859812191058636308480000000");
    assert_eq!(first[4], "Err(\"exact number exceeds 1048576 bytes\")");
    assert_eq!(first[5], "31622776601 6");
    assert_eq!(first[7], "[5/6, 1/6, 1/6, 3/2, -1/2]");
    assert_eq!(first[9], "[0.30, 0.450, -0.30]");
    assert_eq!(first[10], "[false, true]");
    assert_eq!(first[11], "Ok(7304489514424542795)");
    assert_eq!(first[14], "Ok([7, 7, 73, 127, 337, 92737, 649657])");
    assert_eq!(first[15], "Ok([1000000007, 1000000009])");
    assert_eq!(first[20], "Ok((1, 0))");
    assert_eq!(first[21], "Err(\"quad integrand is not finite at x = 0\")");
    // At the 1 MiB cap and one byte over it, and results kept in binary
    // (ADR 0245).
    assert_eq!(first[22], "[true, true, true]");
    assert_eq!(first[23], "Err(\"exact number exceeds 1048576 bytes\")");
    assert_eq!(first[24], first[23]);
    assert_eq!(first[25], "[true, true, true, true]");
    assert_eq!(first[26], "Some(1)");
    assert_eq!(first[27], "-11975308534197530853419753085330");
    assert_eq!(
        outputs[1], outputs[0],
        "native differs from the interpreter"
    );
    assert_eq!(outputs[2], outputs[0], "wasm differs from the interpreter");
}

#[test]
fn portable_expanded_stdlib_modules_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.math
import std.path
import std.compress
import std.graph
import std.bytes
import std.hash
import std.regex
import std.time
import std.serde

fn run() -> Result[String, String] {
  assert math.gcd(48, 18)? == 6
  assert math.gcd(Int.MIN, -1)? == 1
  assert path.normalize("/a/b/../c") == "/a/c"
  let gz = compress.gzip_text("shiki-portable-compress")?
  assert compress.gunzip_text(gz)? == "shiki-portable-compress"
  assert hash.crc32(bytes.utf8("123456789")?)? == 3421780262
  assert bytes.from_base64url(bytes.base64url([255, 254, 253])?)? == [255, 254, 253]
  assert regex.replace("[0-9]+", "a1 b2", "X")? == "aX b2"
  let g = graph.from_edges(3, true, [
    graph.Edge { from: 0, to: 1, weight: 1.0 },
    graph.Edge { from: 1, to: 2, weight: 2.0 },
  ])?
  assert graph.topological_sort(g)? == [0, 1, 2]
  let d = time.add_months(time.from_ymd(2024, 1, 31)?, 1)?
  let escaped = serde.parse_json("\"\\u0000\\uD83D\\uDE00\"")?
  assert escaped == serde.Text("\u{0}😀")
  assert serde.parse_json(serde.stringify_json(escaped))? == escaped
  let doc = serde.parse_json("{\"k\":42}")?
  Ok(d.iso + " " + serde.stringify_json(doc))
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"Ok(\"2024-02-29 {\\\"k\\\":42}\")\n");
    }
}

#[test]
fn portable_cron_vector_cache_template_and_lossless_xml_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        include_str!("fixtures/stdlib_roundtrip.shiki"),
    )
    .unwrap();
    for target in ["interpreter", "native", "wasm-gc", "wasm", "js"] {
        // The generic TtlCache impl needs Stage 2 on WasmGC.
        if !stage2_available() && target != "interpreter" {
            continue;
        }
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"ok\n", "{target}");
    }
}

#[test]
fn portable_xml_parse_options_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"import std.xml

fn main() -> Result[Unit, String] effects { Console } {
  let opts = xml.ParseOptions { max_bytes: 16777216, .. }
  assert opts.max_depth == 64
  assert xml.default_parse_options() == xml.ParseOptions.default()
  let shallow = xml.ParseOptions { max_bytes: 64, max_depth: 1 }
  assert xml.parse_with("<r><a/></r>", shallow).is_ok()
  assert xml.parse_with("<r><a><b/></a></r>", shallow) == Err("XML nesting depth exceeded")
  for n in [-1, 0, 67108865] { assert xml.ParseOptions.try_from(n, 1).is_err() }
  for n in [-1, 0, 257] { assert xml.ParseOptions.try_from(1, n).is_err() }

  // #1033: a worksheet just over the default limit.
  let body = "<row r=\"1\"><c r=\"A1\" s=\"1\"><v>1234.5</v></c></row>".repeat(5300)
  let doc = "<d>" + body + "</d>"
  assert xml.parse(doc) == Err("XML input exceeds 256 KiB")
  assert xml.parse_with(doc, xml.ParseOptions.default()) == Err("XML input exceeds 256 KiB")
  println(xml.parse_with(doc, opts)?.children.len())

  // Distinct siblings on either side of a full block and in the final tail.
  let pad = "<x/>".repeat(1023)
  let mixed = xml.parse("<d>" + pad + "A<![CDATA[B]]>" + pad + "C</d>")?
  assert mixed.children.len() == 2049
  assert mixed.children[1023] == xml.Text("A")
  assert mixed.children[1024] == xml.Text("B")
  assert mixed.children[2048] == xml.Text("C")

  // String.repeat is capped at 1 MiB. Make a single larger span with the
  // midpoint inside a multibyte scalar, then decode references at its end.
  let half = "abc日本語🌸".repeat(49152)
  let text = half + "🌸" + half
  assert xml.escape("a<".repeat(20000)) == "a&lt;".repeat(20000)
  assert xml.escape(text + "<&") == text + "&lt;&amp;"
  let large = "<根 名='日本&amp;🌸'><!-- コメント --><子>" + text + "&amp;&#x1F600;</子><![CDATA[<日本>&🌸]]></根>"
  let root = xml.parse_with(large, opts)?
  assert root.name == "根" && root.children.len() == 2
  assert root.text_content() == text + "&😀<日本>&🌸"
  println(root.attr("名").unwrap())
  Ok(())
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "wasm-gc", "wasm", "js"] {
        // Stage 0 WasmGC cannot lower `..` or `.default()` on structs.
        if target == "wasm-gc" && !stage2_available() {
            continue;
        }
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, "5300\n日本&🌸\n".as_bytes(), "{target}");
    }
}

#[test]
fn portable_tier2_stdlib_modules_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.uncertain
import std.optimize
import std.geometry as geo
import std.dsp
import std.linalg
import std.spectroscopy as spec
import std.text
import std.collections as col
import std.semver
import std.archive
import std.binary
import std.bytes
import std.serde
import std.xml
import std.markdown as md
import std.template as tpl
import std.retry
import std.cron
import std.time
import std.prompt

fn run() -> Result[String, String] {
  let r = uncertain.new(5.0, 0.1)?.div(uncertain.new(2.0, 0.05)?)?
  assert (r.value - 2.5).abs() < 1e-12
  let root = optimize.brent(fn(x: F64) { x * x - 4.0 }, 0.0, 5.0, optimize.default_root_options())?
  assert (root.root - 2.0).abs() < 1e-9
  assert geo.vec2(3.0, 4.0).norm() == 5.0
  assert dsp.convolve([1.0, 2.0], [3.0, 4.0])? == [3.0, 10.0, 8.0]
  assert linalg.det(linalg.from_rows([[4.0, 2.0], [2.0, 3.0]])?)? == 8.0
  assert spec.atomic_mass("Si") == Some(28.085)
  assert text.to_snake_case("HTTPStatus") == "http_status"
  assert col.union_find(3)?.union(0, 2)?.component_count() == 2
  assert semver.parse("1.2.3")?.satisfies(semver.parse_req("^1.0.0")?)
  let tgz = archive.to_tar_gz([archive.entry("a.txt", bytes.utf8("hi")?)?])?
  assert archive.from_tar_gz(tgz, archive.default_extract_options())?.len() == 1
  let cbor = binary.to_cbor(serde.Int(99))?
  assert binary.from_cbor(cbor)? == serde.Int(99)
  assert xml.parse("<x>ok</x>")?.text_content() == "ok"
  assert md.to_html("**hi**")? == "<p><strong>hi</strong></p>"
  assert tpl.render_html("{{ a }}", serde.Object([("a", serde.Text("ok"))]))? == "ok"
  assert retry.schedule(retry.default_backoff_options(1))?.len() == 3
  let next = cron.parse("0 9 * * *")?.next_after(time.parse("2024-06-03T08:00:00Z")?, "UTC", 2)?.unwrap()
  let p = prompt.builder().system("s").user("u").fit_budget(100)?
  Ok(time.format(next, "UTC")? + " " + p.to_messages().len().to_string())
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"Ok(\"2024-06-03T09:00:00Z 2\")\n");
    }
}

#[test]
fn portable_tier3_stdlib_modules_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r##"
import std.bytes
import std.cache
import std.color
import std.control
import std.diag
import std.expr
import std.fsm
import std.geo
import std.ini
import std.interp
import std.ip
import std.mime
import std.otp
import std.polynomial
import std.schema

fn run() -> Result[String, String] {
  // control
  let cfg = control.pid_config(1.0, 0.5, 0.0, -10.0, 10.0)?
  let (u, _) = control.pid(cfg).step(2.0, 0.0, 0.5)?
  assert u > 2.0

  // interp
  let p = interp.pchip([0.0, 1.0, 2.0], [0.0, 1.0, 2.0])?
  assert (p.eval(0.5)? - 0.5).abs() < 1e-12

  // polynomial
  let poly = polynomial.from_coeffs([-6.0, 11.0, -6.0, 1.0])?
  let roots = polynomial.real_roots(poly, 0.0, 4.0, 32)?
  assert roots.len() == 3

  // color
  let hex = color.from_hex("#3366cc")?.to_hex()
  assert hex == "#3366cc"

  // geo
  let gh = geo.to_geohash(geo.lat_lon(35.6762, 139.6503)?, 5)?
  assert gh.len() == 5

  // schema
  let errs = schema.validate_json("{\"type\":\"integer\",\"minimum\":1}", "42")?
  assert errs.is_empty()

  // ip
  let net = ip.parse_cidr4("10.0.0.5/24")?
  assert net.contains(ip.parse_v4("10.0.0.200")?)

  // otp (SHA-1 & SHA-256 RFC vectors)
  let sec = bytes.utf8("12345678901234567890")?
  let code = otp.hotp(sec, 0, 6, otp.Sha1)?
  assert code == "755224"
  let sec32 = bytes.utf8("12345678901234567890123456789012")?
  let opts256 = otp.TotpOptions.try_from(8, 30, 1, otp.Sha256)?
  let totp256 = otp.totp(sec32, 59, opts256)?
  assert totp256 == "46119246"

  // mime
  let best = mime.negotiate("text/html;q=0.5, application/json;q=0.9", ["text/html", "application/json"])?
  assert best == Some("application/json")

  // cache
  let c = cache.ttl_cache[Int](2)?.put("k", 7, 100, 0)?
  assert c.peek("k", 50) == Some(7)

  // ini
  let doc = ini.parse("[app]\nport = 8080\n")?
  assert doc.get_int("app", "port")? == Some(8080)

  // expr
  let neg_sq = expr.parse("-x^2")?.eval([("x", 3.0)])?
  assert (neg_sq + 9.0).abs() < 1e-12
  let de = expr.parse("x^2 + 3*x")?.diff("x")?.simplify()
  assert (de.eval([("x", 4.0)])? - 11.0).abs() < 1e-12

  // fsm
  let m = fsm.machine("a", ["a", "b"], [fsm.transition("a", "go", "b")])?
  assert m.step("a", "go")? == "b"

  // diag
  let sp = diag.span(0, 3)?
  let rendered = diag.render("foo = 1", diag.error("bad", "t.shiki", sp).with_code("E1"))?
  assert rendered.contains("^^^")

  Ok(code + " " + totp256 + " " + gh)
}

fn main() effects { Console } { println(run()) }
"##,
    )
    .unwrap();
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"Ok(\"755224 46119246 xn76c\")\n");
    }
}

#[test]
fn portable_gp_and_linalg_factor_reuse_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.gp
import std.linalg

fn forrester(x: Array[F64]) -> F64 {
  let t = 6.0 * x[0] - 2.0
  t * t * (12.0 * x[0] - 4.0).sin()
}

fn run() -> Result[String, String] {
  let a = linalg.from_rows([[4.0, 2.0, 0.6], [2.0, 5.0, 1.0], [0.6, 1.0, 3.0]])?
  let l = linalg.cholesky(a)?
  let x = linalg.cholesky_solve(l, [1.0, 2.0, 3.0])?
  let y = linalg.solve_upper(l.transpose()?, linalg.solve_lower(l, [1.0, 2.0, 3.0])?)?
  assert (x[2] - y[2]).abs() < 1e-12
  assert l.row(1).unwrap_or([]).len() == 3 && l.col(0) == Some([l.get(0, 0).unwrap_or(0.0), l.get(1, 0).unwrap_or(0.0), l.get(2, 0).unwrap_or(0.0)])
  let xs = [[0.0], [0.2], [0.4], [0.6], [0.8], [1.0]]
  let mut ys: Array[F64] = []
  for p in xs { ys = ys.push(forrester(p)) }
  let m = gp.fit_tuned(xs, ys, gp.matern52(0.2, 10.0)?, 0.0)?
  let (mean, variance) = gp.predict(m, [0.4])?
  assert (mean - ys[2]).abs() < 1e-6 && variance < 1e-6
  let ei = gp.expected_improvement(0.0, 1.0, 0.0, 0.0)?
  let r = gp.minimize(forrester, [(0.0, 1.0)], gp.bayes_options(5, 12, gp.ExpectedImprovement, 4)?)?
  Ok(ei.to_fixed(6).unwrap_or("?") + " " + r.best_y.to_fixed(3).unwrap_or("?") + " " + r.best_x[0].to_fixed(3).unwrap_or("?") + " " + m.log_marginal_likelihood().to_fixed(6).unwrap_or("?"))
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"Ok(\"0.398942 -6.021 0.757 -19.767971\")\n");
    }
}

#[test]
fn portable_adr0067_conformance_agrees() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.url
import std.uuid
import std.time
import std.serde
import std.exact
import std.graph
import std.http
import std.cli
import std.log
import std.process
import std.regex
import std.i18n
import std.data
import std.image
import std.signal
import std.plot
import std.numpy as np
import std.numeric
import std.stats
import std.ai
import std.ml
import std.math
import std.test
import std.random

fn run() -> Result[String, String] {
  let u = url.parse("https://example.com/a?x=1")?
  assert u.origin() == "https://example.com"
  let id = uuid.parse("550e8400-e29b-41d4-a716-446655440000")?
  assert id.to_string() == "550e8400-e29b-41d4-a716-446655440000"
  let d = time.from_ymd(2024, 1, 31)?.add_months(1)?
  assert d.to_string() == "2024-02-29"
  let doc = serde.parse_json("{\"k\":7}")?
  assert doc.get("k").unwrap().as_int() == Some(7)
  assert exact.interval(1.0, 5.0)?.midpoint() == 3.0
  let g = graph.directed(2)?.add_edge(0, 1, 3.0)?
  assert g.dijkstra(0)?.distance(1)? == Some(3.0)
  let resp = http.StatusOk.text("ok")?.with_cors_options(http.cors_options("https://example.com"))?
  assert resp.is_success() && resp.status_code()? == http.StatusOk && resp.header("access-control-allow-origin") == Some("https://example.com")
  assert http.status_from_code(418)? == http.StatusImATeapot && http.StatusNotFound.empty().is_client_error()
  assert cli.parse_flags(["--v"], [])?.has_flag("v")
  let rec = log.record(log.Info, "svc", "hi", []).with_field("k", "v")
  assert rec.to_json().contains("\"k\":\"v\"")
  assert process.command("sh").with_arg("-c").args == ["-c"]
  assert regex.find_span("本+", "日本本")?.unwrap().byte_len() == 6
  assert i18n.locale("ja-JP")?.to_string() == "ja-JP"
  let df = data.read_csv("k,v\na,1\nb,2\n")?
  assert df.row_count() == 2
  let im = image.rgb(2, 2, [255,0,0, 0,255,0, 0,0,255, 255,255,255])?
  assert im.crop_rect(image.CropRect { x: 0, y: 0, width: 1, height: 1 })?.width == 1
  assert signal.find_peaks_with([0.0, 2.0, 0.0], signal.default_peak_options())?.len() == 1
  let ser = plot.line("s", ("x", [0.0, 1.0]), ("y", [1.0, 2.0]))
  assert ser.to_trace().with_stroke(plot.default_stroke_options()).on_secondary_axis() == plot.secondary(plot.stroke(plot.trace(ser), 0.8, "none", "solid"))
  let arr = np.array([1.0, 2.0, 3.0, 4.0], [2, 2])?
  assert arr.slice_range(np.SliceRange { axis: 1, start: 1, stop: -1, step: -1 })?.to_values() == [2.0, 1.0, 4.0, 3.0]
  assert numeric.rk45_with(fn(t: F64, y: Array[F64]) { [-y[0]] }, 0.0, 1.0, [1.0], numeric.default_ode_options())?.len() == 1
  assert math.is_close_with(1.0, 1.0 + 1e-12, math.default_close_options())?
  test.for_all_ints_with(test.IntPropertyOptions { seed: 1, cases: 10, low: 0, high: 5 }, fn(x: Int) { x >= 0 && x < 5 })?
  let dice = random.integers_in(7, 5, random.IntRange { low: 1, high: 7 })?
  assert dice.len() == 5
  let reg = stats.linregress([1.0, 2.0, 3.0], [2.0, 4.0, 6.0])?
  assert (reg.predict(4.0)? - 8.0).abs() < 1e-9
  assert ai.sample_with([0.1, 2.0], ai.default_sample_options(1))? >= 0
  assert ml.scaler([1.0, 2.0, 3.0])?.transform(2.0) == 0.0
  // Regression guards across all 3 targets (including wasm32 32-bit usize):
  assert "abcdef".substring(0, 4294967299).is_none()
  assert "日本語".substring(4294967296, 4294967298).is_none()
  assert "日本語".substring(3, 3) == Some("")
  assert math.linspace(-1.0e308, 1.0e308, 3)? == [-1.0e308, 0.0, 1.0e308]
  Ok(d.to_string() + " " + doc.to_json())
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"Ok(\"2024-02-29 {\\\"k\\\":7}\")\n");
    }
}

#[test]
fn portable_data_frame_csv_tables_and_aggregations_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.data as d

fn run() -> Result[String, String] {
  let df = d.frame([
    d.Strings(d.nullable("地点", [Some("海"), Some("a,\"b\"\nc"), None, Some("")])),
    d.Ints(d.series("n", [3, -20, 9223372036854775807, 4])),
    d.Floats(d.nullable("x", [Some(1.0), Some(-0.0), None, Some(0.30000000000000004)])),
    d.Bools(d.series("ok", [true, false, true, false])),
  ])?
  let opts = d.CsvOptions { delimiter: ';', decimal: ',' }
  let csv = df.to_csv_options(opts)?
  assert d.read_csv_options(csv, opts)? == df && d.read_csv(df.to_csv()?)? == df
  assert df.float_values("x").is_err() && df.int_values("n")?[2] == 9223372036854775807
  // The out-of-range integer is paired with a missing measurement.
  let product = df.column("n")?.mul(df.column("x")?, "p")?
  assert df.with_column(product)?.floats("p")?.values[2].is_none()
  let ratio = d.div(df.column("x")?, d.Floats(d.series("w", [4.0, 2.0, 1.0, 1.0])), "ratio")?
  let scaled = d.Ints(d.map(df.ints("n")?, "scaled", fn(v: Int) { v / 2 }))
  let wide = df.with_column(ratio)?.with_column(scaled)?
  assert d.add(df.column("n")?, df.column("n")?, "o").is_err()
  let g = d.frame([
    d.Strings(d.series("k", ["東", "西", "東"])),
    d.Floats(d.series("v", [1.5, 2.0, 4.0])),
  ])?.group_by("k")?
  let totals = g.count_rows("rows")?
  assert totals.int_values("rows")? == [2, 1]
  let mean = g.sum("v")?.column("v")?.div(totals.column("rows")?, "mean")?
  assert mean == d.Floats(d.nullable("mean", [Some(2.75), Some(2.0)]))
  let summary = g.agg([("v", d.Sum), ("v", d.Mean), ("v", d.Count)])?
  Ok(csv + wide.to_table(3)? + "\n" + summary.to_string())
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    let expected = shiki_ok("地点;n;x;ok\r\n海;3;1,0;true\r\n\"a,\"\"b\"\"\nc\";-20;-0,0;false\r\n;9223372036854775807;;true\r\n\"\";4;0,30000000000000004;false\r\n\
| 地点     |                   n |    x | ok    | ratio |              scaled |
| :------- | ------------------: | ---: | :---- | ----: | ------------------: |
| 海       |                   3 |  1.0 | true  |  0.25 |                   1 |
| a,\"b\"\\nc |                 -20 | -0.0 | false |  -0.0 |                 -10 |
| null     | 9223372036854775807 | null | true  |  null | 4611686018427387903 |
| ...      |                 ... |  ... | ...   |   ... |                 ... |
(3 of 4 rows)
| k   | v_sum | v_mean | v_count |
| :-- | ----: | -----: | ------: |
| 東  |   5.5 |   2.75 |       2 |
| 西  |   2.0 |    2.0 |       1 |") + "\n";
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{target}"
        );
    }
}

#[test]
fn portable_random_streams_agree_bit_for_bit() {
    // Issue #119: one SplitMix64 kernel and one fdlibm log/exp/cos on every
    // target, so 200,000-sample streams match exactly, not within tolerance.
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.random

fn floats(xs: Array[F64]) -> String {
  let mut s = 0.0
  for x in xs { s = s + x }
  s.to_string() + "/" + xs[xs.len() - 1].to_string()
}

fn ints(xs: Array[Int]) -> String {
  let mut s = 0
  let mut h = 0
  for x in xs {
    s = s + x
    h = (h * 31 + x) % 1000000007
  }
  s.to_string() + "/" + h.to_string()
}

fn run() -> Result[String, String] effects { Console } {
  let n = 200000
  println(floats(random.uniform(2026, n)?))
  println(ints(random.integers(2026, n, -5, 1000)?))
  println(floats(random.normal(2026, n, 1.5, 2.0)?))
  println(floats(random.exponential(2026, n, 0.75)?))
  println(ints(random.poisson(2026, n, 3.5)?))
  println(ints(random.poisson(2026, n, 123.25)?))
  println(ints(random.sample_indices(2026, n, 1000)?))
  println(ints(random.weighted_choice(2026, [1, 2, 3, 4], [0.5, 0.0, 2.0, 1.25], n)?))
  let mut r = random.rng(-1)
  let mut inside = 0
  for i in 0..<n {
    let (x, r1) = r.next_f64()
    let (y, r2) = r1.next_f64()
    if x * x + y * y < 1.0 { inside = inside + 1 }
    r = r2
  }
  let (z, r3) = r.next_normal(0.0, 1.0)?
  let (e, r4) = r3.next_exponential(3.0)?
  let (p, r5) = r4.next_poisson(42.0)?
  let (u, r6) = r5.next_u64()
  let (w, r7) = random.next_weighted_choice(r6, ["a", "b"], [1.0, 3.0])?
  println(inside.to_string() + " " + z.to_string() + " " + e.to_string() + " " + p.to_string() + " " + u.to_string() + " " + w + " " + r7.state().to_string())
  println(random.uniform(1, 16777217))
  Ok("done")
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    let mut reference = None;
    for target in ["interpreter", "js", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let reference = reference.get_or_insert_with(|| output.stdout.clone());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(reference),
            "{target}"
        );
    }
    assert_eq!(
        String::from_utf8(reference.unwrap()).unwrap(),
        "99885.23957603672/0.20720905560603398
99340466/978771055
299771.26469759323/4.586102335615778
266068.9390029558/0.3095942911198816
699201/164286871
24645878/933131036
100949249/184822854
612937/613512412
157196 -1.359212558864461 0.036432288596315913 34 6935990996951503568 a -1443681313275014894
Err(\"expected a count in 0..=16777216\")
Ok(\"done\")
"
    );
}

#[test]
fn portable_audio_wav_and_dsp_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.audio
import std.bytes
import std.dsp

fn run() -> Result[String, String] {
  let a = audio.from_channels(8000, [[0.0, 0.5, -0.5, 1.0, -1.0, 0.3], [0.25, -0.25, 0.125, 1.5, -2.0, -0.7]])?
  let mut sizes: Array[Int] = []
  let mut digest = ""
  for f in [audio.Pcm8, audio.Pcm16, audio.Pcm24, audio.Pcm32, audio.Float32] {
    let w = a.to_wav(f)?
    sizes = sizes.push(w.len())
    digest = digest + bytes.hex(w.slice(w.len() - 4, w.len()).unwrap_or([]))? + ","
    let b = audio.decode_wav(w)?
    assert b.channels == 2 && b.frame_count() == 6
    assert b.channel(0)?[1] == 0.5
  }
  let junk = [74, 85, 78, 75, 3, 0, 0, 0, 1, 2, 3, 0]
  let w = audio.mono(16000, [0.5, -0.5])?.to_wav(audio.Pcm16)?
  let mut spliced = w.slice(0, 12).unwrap_or([])
  for b in junk { spliced = spliced.push(b) }
  for b in w.slice(12, w.len()).unwrap_or([]) { spliced = spliced.push(b) }
  spliced[4] = spliced[4] + junk.len()
  assert audio.decode_wav(spliced)?.samples == [0.5, -0.5]
  assert audio.decode_wav(w.slice(0, 40).unwrap_or([])).is_err()
  let s = audio.sine(8000, 500.0, 0.125, 0.5)?
  let bq = dsp.butterworth_lowpass(1000.0, 8000.0)?
  let y = s.map_channels(fn(x: Array[F64]) { dsp.filter_iir(x, bq) })?
  let psd = dsp.welch_psd(audio.decode_wav(y.to_wav(audio.Float32)?)?.samples, 8000.0, dsp.default_welch_options(256)?)?
  let mut best = 0
  for k in 0..<psd.power.len() { if psd.power[k] > psd.power[best] { best = k } }
  let mut size_text = ""
  for n in sizes { size_text = size_text + n.to_string() + "," }
  Ok(size_text + " " + digest + " " + psd.frequencies[best].to_string())
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    let mut first: Option<Vec<u8>> = None;
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        match &first {
            None => first = Some(output.stdout),
            Some(expected) => assert_eq!(&output.stdout, expected, "{target}"),
        }
    }
    assert_eq!(
        first.unwrap(),
        b"Ok(\"56,68,80,92,106, 0000a626,662666a6,266666a6,666666a6,333333bf, 500\")\n".to_vec()
    );
}

#[test]
fn portable_ode_trajectories_events_and_symplectic_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.numeric as num
import std.plot as plot

fn run() -> Result[String, String] {
  let drag = fn(t: F64, s: Array[F64]) {
    let speed = (s[2] * s[2] + s[3] * s[3]).sqrt()
    [s[2], s[3], -0.02 * speed * s[2], -9.81 - 0.02 * speed * s[3]]
  }
  let ground = num.OdeEventSpec { eval: fn(t: F64, s: Array[F64]) { s[1] }, direction: num.Falling, terminal: true }
  let apex = num.OdeEventSpec { eval: fn(t: F64, s: Array[F64]) { s[3] }, direction: num.Any, terminal: false }
  let opts = num.OdeOptions { atol: 1.0e-12, rtol: 1.0e-12 }
  let v = 30.0 / 2.0.sqrt()
  let sol = num.rk45_solve(drag, 0.0, 100.0, [0.0, 0.0, v, v], [ground, apex], opts)?
  let times = (0..<9).map(fn(i: Int) { 0.5 * i.to_f64() }).collect()
  let path = num.rk45_path(drag, times, [0.0, 0.0, v, v], [ground], opts)?
  let (t, x) = path.series(0)?
  let svg = plot.svg("flight", [plot.auto_panel("t", "x", [plot.line("x", ("s", t), ("m", x))], false, false)?])?
  let orbit = num.leapfrog(fn(t: F64, q: Array[F64]) { [-q[0].sin()] }, 0.0, 100.0, [2.0], [0.0], 1000, 500)?
  let kick = num.verlet(fn(t: F64, q: Array[F64]) { [-q[0].sin()] }, 0.0, 100.0, [2.0], [0.0], 1000, 1000)?
  Ok(format("{} {:.9f} {:.9f} {:.6f} {} {} {} {:.9f} {:.9f}",
    sol.terminated, sol.events[0].t, sol.events[1].t, sol.events[1].y[0],
    path.t.len(), path.terminated, svg.starts_with("<svg"),
    orbit.q[2][0], kick.v[1][0]))
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    let mut first: Option<Vec<u8>> = None;
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            text.starts_with("Ok(\"true 1.538497533 3.365159786 41.553487 8 true true "),
            "{target}: {text}"
        );
        match &first {
            Some(expected) => assert_eq!(&output.stdout, expected, "{target}"),
            None => first = Some(output.stdout),
        }
    }
}

#[test]
fn portable_vector_search_chunking_and_bm25_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.vector

fn ids(hits: Array[vector.SearchHit]) -> String {
  hits.iter().map(fn(h: vector.SearchHit) { h.id + "=" + h.score.to_fixed(6).unwrap_or("?") }).collect().join(",")
}

fn run() -> Result[String, String] {
  let mut ids_in: Array[String] = []
  let mut rows: Array[Array[F64]] = []
  for i in 0..<60 {
    let t = i.to_f64()
    ids_in = ids_in.push("p" + i.to_string())
    rows = rows.push([(t * 0.37).sin(), (t * 0.11).cos(), (t * 0.05) - 1.0, 0.25])
  }
  let exact = vector.index(4, vector.Cosine)?.add_batch(ids_in, rows)?
  let config = vector.HnswConfig { m: 4, ef_construction: 16, ef_search: 16, seed: 2026 }
  let approx = vector.hnsw(4, vector.Cosine, config)?.add_batch(ids_in, rows)?.remove("p3")?
  let restored = vector.hnsw_from_json(approx.to_json()?)?
  assert restored.to_json()? == approx.to_json()?
  assert vector.from_json(exact.to_json()?)?.to_json()? == exact.to_json()?
  let q = [0.3, 0.9, -0.5, 0.25]
  let chunks = vector.texts(vector.chunk_sentences("吾輩は猫である。名前はまだ無い。どこで生れたか見当がつかぬ！Is it? Yes.", 18, 1)?)
  let bm = vector.bm25(vector.bm25_options())?.add_batch(["a", "b", "c"], ["東京の天気は晴れ", "大阪の天気は雨", "quick brown fox"])?
  let fused = vector.hybrid_search(exact.search(q, 5)?, approx.search(q, 5)?, 4)?
  Ok([
    vector.cosine([1.0, 2.0], [2.0, 1.0])?.to_fixed(12).unwrap_or("?"),
    vector.l2([0.0, 0.0], [3.0, 4.0])?.to_string(),
    ids(exact.search(q, 3)?),
    ids(restored.search_ef(q, 3, 60)?),
    chunks.join("|"),
    bm.search("天気", 2)?.len().to_string(),
    bm.search("東京", 2)?[0].id,
    ids(fused),
  ].join("\n"))
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    let mut outputs = vec![];
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        outputs.push(String::from_utf8(output.stdout).unwrap());
    }
    assert_eq!(
        outputs[0],
        shiki_ok(
            "0.800000000000\n5\n\
p1=0.969202,p8=0.969000,p2=0.958246\n\
p1=0.969202,p8=0.969000,p2=0.958246\n\
吾輩は猫である。名前はまだ無い。|どこで生れたか見当がつかぬ！|Is it? Yes.\n\
2\na\n\
p1=0.032787,p8=0.032258,p2=0.031746,p7=0.031250"
        ) + "\n"
    );
    assert_eq!(outputs[1], outputs[0], "native");
    assert_eq!(outputs[2], outputs[0], "wasm");
}

#[test]
fn smtp_sending_reports_a_clear_error_outside_the_interpreter() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.email
async fn main() effects { Console, Async, Network } {
  let from = email.address("", "a@example.com").unwrap()
  let m = email.message(from, [from], "hi").with_text("x")
  println(await email.send(email.smtp_server("mail.test", "127.0.0.1:2525"), m))
}"#,
    )
    .unwrap();
    // Native compiles Smtp.send via shiki-host-providers since #590;
    // WASM and JS still reject it with SHK-B001.
    for args in [
        &["run", "main.shiki", "--target", "wasm", "--format=json"][..],
        &["build", "main.shiki", "--target", "js", "--format=json"],
    ] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        let diagnostic: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(diagnostic["code"], "SHK-B001", "{args:?}: {diagnostic}");
        assert!(
            diagnostic["message"]
                .as_str()
                .unwrap()
                .contains("Smtp.send"),
            "{diagnostic}"
        );
    }
    assert!(!dir.path().join("main.js").exists());
}

#[test]
fn portable_email_formatting_and_parsing_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.email
import std.hash

fn run() -> Result[String, String] {
  assert email.is_valid_address("\"Doe, J.\" <j@example.com>")
  assert !email.is_valid_address("a@b.com\r\nBcc: c@d.com")
  let from = email.address("山田 太郎", "taro@example.jp")?
  let to = email.validate_address("Bob <bob@example.com>")?
  let file = email.attachment("報告書.csv", "text/csv; charset=utf-8", Bytes.utf8("a,b\n1,2\n")?)?
  let m = email.message(from, [to], "【重要】日本語の件名 🎉").with_text("こんにちは\n.dot\n").with_html("<p>Hi</p>").with_attachment(file).with_date(email.format_date(1797132105, 540)?).with_message_id("<p1@example.jp>")
  let raw = email.format_message(m)?
  let p = email.parse_message(raw)?
  assert p.subject == Some("【重要】日本語の件名 🎉")
  assert p.text == Some("こんにちは\n.dot\n")
  assert p.html == Some("<p>Hi</p>")
  assert p.attachments[0].filename == Some("報告書.csv")
  assert email.decode_header("=?iso-2022-jp?B?GyRCRnxLXDhsGyhC?= =?ISO-8859-1?Q?Andr=E9?=") == "日本語André"
  assert email.decode_quoted_printable("caf=C3=A9=\r\n!")? == Bytes.utf8("café!")?
  assert email.parse_message("Subject: x\r\nContent-Type: multipart/mixed\r\n\r\n").is_err()
  // Bodies past the 64 KiB per-call Bytes limit of Wasm.
  let mut sjis: Array[Int] = [177]
  for i in 0..<12000 { sjis = sjis.concat([147, 250, 150, 123, 140, 234]) }
  let big_sjis = "Subject: x\r\nContent-Type: text/plain; charset=Shift_JIS\r\nContent-Transfer-Encoding: base64\r\n\r\n" + email.base64_lines(sjis)?
  assert email.parse_message(big_sjis)?.text == Some("ｱ" + "日本語".repeat(12000))
  let mut latin: Array[Int] = []
  for i in 0..<20000 { latin = latin.concat([67, 97, 102, 233]) }
  assert email.decode_charset(latin, "iso-8859-1") == Some("Café".repeat(20000))
  let html = "<p>" + "あ".repeat(25000) + "</p>"
  let big = email.format_message(email.message(from, [to], "big").with_html(html))?
  assert email.parse_message(big)?.html == Some(html)
  Ok(p.from.unwrap().to_string() + " " + hash.sha256(Bytes.utf8(raw)?)? + " " + hash.sha256(Bytes.utf8(big.substring(0, 2000).unwrap_or(""))?)?)
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    let mut outputs = vec![];
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(
            text.starts_with("Ok(\"山田 太郎 <taro@example.jp> "),
            "{target}: {text}"
        );
        outputs.push(text);
    }
    assert_eq!(outputs[0], outputs[1]);
    assert_eq!(outputs[0], outputs[2]);
}

#[test]
fn portable_hashes_and_identifiers_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"import std.bytes
import std.hash
import std.uuid
import std.ulid
import std.nanoid

fn run() -> Result[String, String] {
  let abc = bytes.utf8("abc")?
  let mut data: Array[Int] = []
  for i in 0..<3000 { data = data.push(i % 251) }
  let mut out: Array[String] = []
  for alg in [hash.Md5, hash.Sha1, hash.Sha256, hash.Sha512, hash.Sha3_256, hash.Sha3_512, hash.Blake3, hash.Xxh64, hash.Xxh3_128] {
    let mut h = hash.hasher(alg)
    for piece in data.chunks(700) { h = h.update(piece)? }
    let streamed = h.finish_hex()?
    assert streamed == hash.digest_hex(alg, data)?
    out = out.push(hash.name(alg) + "=" + hash.digest_hex(alg, abc)? + "/" + streamed)
  }
  out = out.push(bytes.hex(hash.hmac_sha512(bytes.utf8("Jefe")?, bytes.utf8("what do ya want for nothing?")?)?)?)
  out = out.push(hash.siphash24([0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15], abc)?.to_string())
  out = out.push(hash.xxh64(abc, 2654435761)?.to_string() + " " + hash.xxh3_128(data, -7046029288634856819)?)
  out = out.push(bytes.hex(hash.blake3_keyed(bytes.utf8("whats the Elvish word for friend")?, abc)?)?)
  out = out.push(bytes.hex(hash.blake3_derive_key("ctx", abc)?)? + " " + bytes.hex(hash.blake3_xof(abc, 40)?)?)
  out = out.push(uuid.v5_text(uuid.namespace_dns(), "www.example.com")?.to_string() + " " + uuid.v3_text(uuid.namespace_dns(), "www.example.com")?.to_string())
  out = out.push(uuid.v4_from([1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16])?.to_string() + " " + uuid.max().version().to_string())
  let (a, g) = ulid.monotonic().next(1469918176385, [247, 189, 239, 123, 222, 247, 189, 239, 123, 222])?
  let (b, _) = g.next(1469918176385, [0,0,0,0,0,0,0,0,0,0])?
  out = out.push(a.to_string() + " " + b.to_string() + " " + ulid.parse("01aryz6s41yyyyyyyyyyyyyyyy")?.timestamp_millis().to_string())
  out = out.push(nanoid.from_random("abcde", 4, [2, 255, 3, 7, 7, 7, 7, 7, 0, 2, 255, 3, 7, 7, 7, 7, 7, 0])?.unwrap_or("?"))
  assert Digest.finish([1, 2, 3]).is_err()
  Ok(out.join("\n"))
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    let expected = shiki_ok(concat!(
        "md5=900150983cd24fb0d6963f7d28e17f72/a216503cb86d01a23e71e047d4ccf001\n",
        "sha1=a9993e364706816aba3e25717850c26c9cd0d89d/5e25a94c1eb80894140b670c6ae18f72d3358eec\n",
        "sha256=ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad/e8ca4bf83f56152c01649f88bd7c91b15ae8137d9a709572e04fae55894ea75e\n",
        "sha512=ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f/6be2d416221e4e20109412f5ebea5595eff4a0deb9d6bb2ebf31cf3bd02cd76ef1c85b2c8a963f018f1f1431b34527ca914dd799d27c7ed7cd3d579907015951\n",
        "sha3-256=3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532/509bb1395d62e87a72110a36149d925343c18da098f0971c8fc3a09d87a3b60c\n",
        "sha3-512=b751850b1a57168a5693cd924b6b096e08f621827444f70d884f5d0240d2712e10e116e9192af3c91a7ec57647e3934057340b4cf408d5a56592f8274eec53f0/1b91fdbb3ee5a4a37dca493c141d9a6e82a913458805f3fb5b61e432492960ca428241de6ad19a59629c18e2e2c08c8ac83de936c4ce34574058d26b39ade07f\n",
        "blake3=6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85/5fade288bf27444bee55ba2babb98c3c922c1e84c2e445e7d1f6da24756f5060\n",
        "xxh64=44bc2cf5ad770999/0bf839809bf7d3b8\n",
        "xxh3-128=06b05ab6733a618578af5f94892f3950/d324b9e72fa9fb271b846747012c24aa\n",
        "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea2505549758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737\n",
        "6754548778392356773\n",
        "1376095083568989693 8676f3d301d6543eec45d7fb421534af\n",
        "157f8b4b104070014ab0b3b7aff364f794e010e92b1c976318e892f380b53406\n",
        "51b03b2a289e3f32acf87f00c3620dd6cc2c29706de6f8184386550dab656d36 6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d851fb250ae7393f5d0\n",
        "2ed6657d-e927-568b-95e1-2665a8aea6a2 5df41881-3aed-3515-88a7-2f4a814cf09e\n",
        "01020304-0506-4708-890a-0b0c0d0e0f10 15\n",
        "01ARYZ6S41YYYYYYYYYYYYYYYY 01ARYZ6S41YYYYYYYYYYYYYYYZ 1469918176385\n",
        "adca",
    )) + "\n";
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{target}"
        );
    }
}

#[test]
fn portable_byte_chunks_join_in_order_and_keep_their_errors() {
    // Issue #1085: chunks join in nested groups, so cross every group size.
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"import std.bytes

fn main() effects { Console } {
  for count in [0, 1, 2, 63, 64, 65, 127, 128, 129, 4095, 4096, 4097] {
    let mut chunks: Array[Array[Int]] = []
    let mut expected: Array[Int] = []
    for i in 0..<count {
      let mut chunk: Array[Int] = []
      for k in 0..<i % 4 {
        chunk = chunk.push((i + k) % 256)
        expected = expected.push((i + k) % 256)
      }
      chunks = chunks.push(chunk)
    }
    println(count.to_string() + " " + (bytes.concat(chunks).unwrap() == expected).to_string())
  }
  let shared = [1, 2]
  println(bytes.concat([shared, [], shared]).unwrap().push(3).to_string() + shared.to_string())
  println(bytes.concat([[0], [255, 256]]).to_string() + bytes.concat([[-1]]).to_string())
}
"#,
    )
    .unwrap();
    let mut expected = String::new();
    for count in [0, 1, 2, 63, 64, 65, 127, 128, 129, 4095, 4096, 4097] {
        expected += &format!("{count} true\n");
    }
    expected += "[1, 2, 1, 2, 3][1, 2]\n";
    expected += "Err(\"byte outside 0..255\")Err(\"byte outside 0..255\")\n";
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{target}"
        );
    }
}

#[test]
fn portable_classical_ml_agrees_bit_for_bit() {
    // Issue #133: std.learn draws from std.random (SplitMix64) and computes its
    // own exp/log, so clustering, PCA, trees, forests, boosting, k-NN and the
    // metrics match exactly on every target, not within a tolerance.
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.learn
import std.random

fn blobs(seed: Int, per: Int) -> Result[(Array[Array[F64]], Array[Int]), String] {
  let centers = [[0.0, 0.0], [4.0, 4.0], [0.0, 5.0]]
  let mut r = random.rng(seed)
  let mut rows: Array[Array[F64]] = []
  let mut labels: Array[Int] = []
  for c in 0..<3 {
    for i in 0..<per {
      let (a, r1) = r.next_normal(centers[c][0], 1.2)?
      let (b, r2) = r1.next_normal(centers[c][1], 1.2)?
      r = r2
      rows = rows.push([a, b])
      labels = labels.push(c)
    }
  }
  Ok((rows, labels))
}

fn run() -> Result[String, String] effects { Console } {
  let (rows, labels) = blobs(2026, 12)?
  let km = learn.kmeans(rows, learn.kmeans_options(3, 7))?
  println("kmeans " + km.inertia.to_string() + " " + km.iterations.to_string() + " " + km.centroids[0][0].to_string())
  let db = learn.dbscan(rows, 1.1, 4)?
  println("dbscan " + db.clusters.to_string() + " " + db.noise.to_string())
  let p = learn.pca(rows, 2)?
  println("pca " + p.explained_variance[0].to_string() + " " + p.components[0][1].to_string() + " " + p.transform(rows[3])?[1].to_string())
  let tree = learn.fit_tree_classifier(rows, labels, 3, learn.TreeOptions { max_depth: 4, min_samples_split: 2, min_samples_leaf: 2, max_features: 1, seed: 3 })?
  println("tree " + tree.node_count().to_string() + " " + tree.feature_importances()[0].to_string())
  let ys: Array[F64] = rows.iter().map(fn(r: Array[F64]) { r[0] * r[1] - r[1] }).collect()
  let forest = learn.fit_forest_regressor(rows, ys, learn.ForestOptions { trees: 8, max_depth: 5, min_samples_leaf: 1, max_features: 1, bootstrap: true, seed: 11 })?
  println("forest " + forest.predict([1.5, 2.5])?.to_string())
  let fc = learn.fit_forest_classifier(rows, labels, 3, learn.ForestOptions { trees: 8, max_depth: 5, min_samples_leaf: 1, max_features: 0, bootstrap: true, seed: 12 })?
  println("forest_cls " + fc.probabilities([2.0, 2.5])?[1].to_string())
  let bo = learn.BoostingOptions { rounds: 6, learning_rate: 0.3, max_depth: 2, min_samples_leaf: 1, subsample: 0.8, max_features: 0, seed: 5 }
  let gr = learn.fit_boosting_regressor(rows, ys, bo)?
  println("gb_reg " + gr.train_loss[5].to_string() + " " + gr.predict([1.0, 1.0])?.to_string())
  let gc = learn.fit_boosting_classifier(rows, labels, 3, bo)?
  println("gb_cls " + gc.train_loss[5].to_string() + " " + gc.probabilities([2.0, 2.5])?[2].to_string())
  let bin: Array[Int] = labels.iter().map(fn(c: Int) { if c == 1 { 1 } else { 0 } }).collect()
  let gb = learn.fit_boosting_classifier(rows, bin, 2, bo)?
  println("gb_bin " + gb.decision_function([2.0, 2.5])?[0].to_string())
  let knn = learn.knn_regressor(rows, ys, 4, learn.InverseDistance)?
  println("knn " + knn.predict([1.5, 2.5])?.to_string() + " " + learn.knn_classifier(rows, labels, 3, 5, learn.Uniform)?.classify([2.0, 2.5])?.to_string())
  let mut pred: Array[Int] = []
  for row in rows { pred = pred.push(fc.classify(row)?) }
  let rep = learn.classification_report(labels, pred, 3)?
  let scores: Array[F64] = rows.iter().map(fn(r: Array[F64]) { r[0] + r[1] }).collect()
  println("metrics " + rep.macro_f1.to_string() + " " + learn.roc_auc(bin, scores)?.to_string() + " " + learn.roc_auc_ovr(labels, rows.iter().map(fn(r: Array[F64]) { fc.probabilities(r).unwrap_or([0.0, 0.0, 0.0]) }).collect(), 3)?.to_string())
  println(learn.roc_auc([1, 1], [0.0, 1.0]))
  Ok("done")
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    for target in ["interpreter", "js", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "kmeans 90.23860762717368 2 -0.8052103147991757\ndbscan 4 16\npca 8.337404157725542 0.7731654864690691 0.5322388228587019\ntree 11 0.15979672501411632\nforest 2.0072633273482485\nforest_cls 0.75\ngb_reg 9.968958053560346 -0.40869912223971405\ngb_cls 0.09959982393473024 0.08778068206262057\ngb_bin 0.5898291538174658\nknn 4.777445600118261 1\nmetrics 1 0.9166666666666666 1\nErr(\"ROC is undefined without both positive and negative labels\")\nOk(\"done\")\n",
            "{target}"
        );
    }
}

#[test]
fn streams_and_udp_report_a_clear_error_outside_the_interpreter() {
    for (op, body) in [
        ("Io.buffer", "println(await Io.buffer())"),
        ("Udp.bind", "println(await Udp.bind(\"127.0.0.1:0\"))"),
        (
            "Fs.create_writer",
            "println(await Fs.create_writer(\"out.txt\"))",
        ),
    ] {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("main.shiki"),
            format!(
                "async fn main() effects {{ Console, Async, Network, FileSystem }} {{\n  {body}\n}}\n"
            ),
        )
        .unwrap();
        for args in [
            &["run", "main.shiki", "--target", "native", "--format=json"][..],
            &["run", "main.shiki", "--target", "wasm", "--format=json"],
            &["build", "main.shiki", "--target", "js", "--format=json"],
        ] {
            // Native Stage 2 runs file, buffer and UDP operations (ADR 0183,
            // ADR 0349); WASI runs every stream but a socket (ADR 0358).
            if op != "Udp.bind" && args[3] == "wasm" {
                continue;
            }
            let mut command = shiki_command();
            command.current_dir(dir.path()).args(args);
            if args[3] == "native" {
                if stage2_available() || op == "Fs.create_writer" {
                    let output = command.output().unwrap();
                    assert!(output.status.success(), "{op}: {output:?}");
                    let expected = if op == "Io.buffer" {
                        "Ok(<ByteBuffer>)".to_owned()
                    } else {
                        format!("Err(\"permission denied: {op}\")")
                    };
                    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
                }
                if op == "Fs.create_writer" {
                    continue;
                }
                // Keep testing the seed's unsupported operation diagnostic.
                command.env("SHIKI_FRONTEND", "stage0");
            }
            let output = command.output().unwrap();
            assert!(!output.status.success(), "{op} {args:?}");
            let diagnostic: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
            assert_eq!(diagnostic["code"], "SHK-B001", "{args:?}: {diagnostic}");
            assert!(
                diagnostic["message"].as_str().unwrap().contains(op),
                "{diagnostic}"
            );
        }
        assert!(!dir.path().join("main.js").exists());
    }
}

/// ADR 0381. A target without random file access says so at build time, also
/// when a program reaches the operation through std.io or std.fs.
#[test]
fn random_file_access_is_rejected_on_other_targets() {
    let reader = "let r = await Fs.open_reader(\"f\")?\n  ";
    for (op, body) in [
        (
            "read_at",
            format!("{reader}println(await io.read_at(r, 0, 1)?)"),
        ),
        (
            "seek",
            format!("{reader}println(await io.seek(r, io.SeekFrom.End(0))?)"),
        ),
        (
            "position",
            format!("{reader}println(await Fs.position(r)?)"),
        ),
        ("write_at", "await fs.write_at(\"f\", 0, [1])?".into()),
    ] {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("main.shiki"),
            format!(
                "import std.io\nimport std.fs\nasync fn main() -> Result[Unit, String] effects {{ Console, Async, FileSystem }} {{\n  {body}\n  Ok(())\n}}\n"
            ),
        )
        .unwrap();
        // The compiler rejects the operations together, by name. Two of them
        // cover both modules on the targets that it generates.
        let targets: &[&str] = match op {
            "seek" | "write_at" => &["js", "wasm", "wasip2", "wasm-gc"],
            _ => &["js"],
        };
        for target in targets {
            let out = if *target == "js" { "out.js" } else { "out" };
            let output = shiki_command()
                .current_dir(dir.path())
                .args(["build", "main.shiki", "--target", target, "--format=json"])
                .args(["-o", out])
                .output()
                .unwrap();
            assert!(!output.status.success(), "{op} {target}");
            let diagnostic: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
            assert_eq!(
                diagnostic["code"], "SHK-B001",
                "{op} {target}: {diagnostic}"
            );
            // A program that opens a reader stops there on JS, and Wasm-GC has
            // no async functions.
            let expected = match *target {
                "wasm-gc" => "async",
                "js" if op != "write_at" => "Fs.open_reader",
                _ => &format!("Fs.{op}"),
            };
            let message = diagnostic["message"].as_str().unwrap();
            assert!(message.contains(expected), "{op} {target}: {diagnostic}");
            assert!(!dir.path().join(out).exists(), "{op} {target}");
        }
    }
}

/// ADR 0382. `--pipeline legacy` bundles the interpreter for programs that use
/// files, so their streams work there.
#[test]
fn streaming_compression_over_files_agrees_in_bundled_builds() {
    let dir = tempdir().unwrap();
    let main = include_str!("fixtures/host/streaming_files.shiki");
    fs::write(dir.path().join("main.shiki"), main).unwrap();
    for name in ["run", "native"] {
        fs::create_dir(dir.path().join(name)).unwrap();
        fs::write(
            dir.path().join(format!("{name}.json")),
            format!(r#"{{"files":{{"root":"{name}","allow":["read","create","modify"]}}}}"#),
        )
        .unwrap();
    }
    let run = shiki_command()
        .current_dir(dir.path())
        .args(["run", "main.shiki", "--policy", "run.json"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    let build = shiki_command()
        .current_dir(dir.path())
        .args(["build", "main.shiki", "--target", "native"])
        .args(["--pipeline", "legacy", "-o", "out"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let native = std::process::Command::new(dir.path().join("out"))
        .current_dir(dir.path())
        .args(["--policy", "native.json"])
        .output()
        .unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_eq!(
        String::from_utf8_lossy(&native.stdout),
        String::from_utf8_lossy(&run.stdout)
    );
    for file in ["a.gz", "cut.zst", "a.tar.gz", "a.zip"] {
        assert_eq!(
            fs::read(dir.path().join("native").join(file)).unwrap(),
            fs::read(dir.path().join("run").join(file)).unwrap(),
            "{file}"
        );
    }
}

/// A bundled build must not turn the library's modules into local ones, nor a
/// package's own `std` module into the library's.
#[test]
fn bundled_builds_keep_local_and_library_modules_apart() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("std")).unwrap();
    for (name, text) in [
        (
            "std/path.shiki",
            "module std.path\npub fn join(a: String, b: String) -> String { \"own\" }\n",
        ),
        (
            "main.shiki",
            "import std.bytes\nimport std.path\nfn main() effects { Console } {\n  \
             println(bytes.hex(bytes.utf8(\"ab\").unwrap()))\n  println(path.join(\"a\", \"b\"))\n}\n",
        ),
    ] {
        fs::write(dir.path().join(name), text).unwrap();
    }
    let build = shiki_command()
        .current_dir(dir.path())
        .args(["build", "main.shiki", "--target", "native"])
        .args(["--pipeline", "legacy", "-o", "out"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    // The runner needs none of the files that the build read.
    fs::remove_dir_all(dir.path().join("std")).unwrap();
    let native = std::process::Command::new(dir.path().join("out"))
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_eq!(
        String::from_utf8_lossy(&native.stdout),
        "Ok(\"6162\")\nown\n"
    );
}

/// ADR 0382. Generated code has no streaming codecs. The buffered functions of
/// the same modules still build; `wasm_provider_contract` covers them on Wasm.
#[test]
fn streaming_compression_is_rejected_on_other_targets() {
    let dir = tempdir().unwrap();
    let build = |source: &str, target: &[&str], out: &str| {
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        shiki_command()
            .current_dir(dir.path())
            .args(["build", "main.shiki", "--format=json", "-o", out])
            .arg("--target")
            .args(target)
            .output()
            .unwrap()
    };
    for (op, body) in [
        (
            "Compress.open_reader",
            "let r = await compress.gzip_reader(await Fs.open_reader(\"f\")?, 10)?\n  println(await Io.read(r, 1)?)",
        ),
        (
            "Compress.open_writer",
            "let t = await archive.tar_writer(await Fs.create_writer(\"f\")?)?\n  await archive.tar_finish(t)?",
        ),
    ] {
        let source = format!(
            "import std.archive\nimport std.compress\nasync fn main() -> Result[Unit, String] effects {{ Console, Async, FileSystem }} {{\n  {body}\n  Ok(())\n}}\n"
        );
        for target in [&["js"][..], &["wasm"], &["wasip2"], &["wasm-gc"]] {
            let out = if target[0] == "js" { "out.js" } else { "out" };
            let output = build(&source, target, out);
            assert!(!output.status.success(), "{op} {target:?}");
            let diagnostic: serde_json::Value = serde_json::from_slice(&output.stderr)
                .unwrap_or_else(|e| panic!("{op} {target:?}: {e} {output:?}"));
            assert_eq!(diagnostic["code"], "SHK-B001", "{target:?}: {diagnostic}");
            // JavaScript has no file streams and Wasm-GC no async functions.
            let expected = match target[0] {
                "wasm-gc" => "async",
                "js" => "",
                _ => op,
            };
            let message = diagnostic["message"].as_str().unwrap();
            assert!(message.contains(expected), "{op} {target:?}: {diagnostic}");
            assert!(!dir.path().join(out).exists(), "{op} {target:?}");
        }
    }
    let buffered = "import std.archive\nfn main() effects { Console } {\n  println(archive.to_tar([]).map(fn(b: Array[Int]) { b.len() }))\n}\n";
    let output = build(buffered, &["js"], "out.js");
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn portable_nn_regression_agrees_bit_for_bit() {
    // Issue #133: MSE training shares the CNN runtime, so a ReLU network trains
    // to the same weights in the interpreter, native and Wasm builds.
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.nn as nn

fn data(n: Int, phase: F64) -> Result[nn.RegressionDataset, String] {
  let mut xs: Array[F64] = []
  let mut ys: Array[F64] = []
  for i in 0..<n {
    let x = -1.0 + 2.0 * (i.to_f64() + phase) / n.to_f64()
    xs = xs.push(x)
    xs = xs.push(x * 0.5)
    ys = ys.push(x * x - 0.5 * x)
    ys = ys.push(1.0 - x)
  }
  nn.regression_dataset(nn.batch([n, 2], xs)?, ys)
}

fn run() -> Result[String, String] {
  let train = data(32, 0.0)?
  let valid = data(8, 0.5)?
  let model = nn.sequential([2], [nn.Linear(16), nn.Relu, nn.Linear(8), nn.Relu, nn.Linear(2)], 42)?
  let r = nn.train_regression(model, train, valid, 8, 40, 7, 0.05)?
  let g = nn.backward_mse(r.model, valid.inputs, valid.targets)?
  let p = nn.predict(r.model, valid.inputs)?
  Ok(r.loss[0].to_string() + " " + r.loss[39].to_string() + " " + r.validation_mse[39].to_string() + " " + g.weights[3].to_string() + " " + p[5].to_string())
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "Ok(\"0.7428356572926678 0.02779489368362891 0.022830920242837727 0.0025843695439817576 1.416251556918016\")\n",
            "{target}"
        );
    }
}

#[test]
fn portable_brace_globs_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.path

fn run() -> Result[String, String] {
  let a = path.expand_braces("{src,tests/unit}/*.{rs,md}")?
  let b = path.expand_braces("x{a,{b,c}}y{,.bak}")?
  assert path.matches_glob_braces("src/**/*.{rs,md}", "src/a/b.md")?
  assert !path.matches_glob_braces("src/**/*.{rs,md}", "src/a/b.txt")?
  assert path.matches_glob("{a,b}", "{a,b}")
  let wide = path.expand_braces("{a,b}".repeat(10))?
  Ok(a.join(" ") + "|" + b.join(" ") + "|" + wide.len().to_string())
}

fn main() effects { Console } {
  println(run())
  println(path.expand_braces("x}a{"))
  println(path.expand_braces("{a,b}".repeat(11)))
  println(path.expand_braces("{".repeat(2000) + "}".repeat(2000)))
  println(path.expand_braces("{a}".repeat(1300)))
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "js", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "Ok(\"src/*.rs src/*.md tests/unit/*.rs tests/unit/*.md|xay xay.bak xby xby.bak xcy xcy.bak|1024\")\n\
             Err(\"unbalanced '}' in glob pattern\")\n\
             Err(\"glob brace expansion exceeds 1024 patterns\")\n\
             Err(\"glob braces nest deeper than 16 levels\")\n\
             Err(\"glob pattern has more than 64 brace groups\")\n",
            "{target}"
        );
    }
}

#[test]
fn portable_scientific_formats_agree() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"
import std.tiff
import std.parquet as pq
import std.netcdf as nc
import std.zarr
import std.msgpack as mp
import std.protobuf as pb
import std.geo
import std.data as data

fn run() -> Result[Unit, String] effects { Console } {
  let g = tiff.image(3, 1, 1, 16, tiff.Unsigned, [1.0, 2.0, 65535.0])?
  let pages = tiff.decode(tiff.encode([g, g], tiff.Deflate, tiff.BigEndian)?)?
  let df = data.frame([data.Ints(data.nullable("a", [Some(1), None, Some(3)]))])?
  let t = pq.decode(pq.encode_frame(df, pq.WriteOptions { compression: pq.Gzip, dictionary: true, metadata: [] })?)?
  let ds = nc.dataset().with_unlimited("t").with_variable(nc.variable("v", nc.NcShort, ["t"], [1.0, -2.0]))
  let v = nc.decode(nc.encode(ds)?)?.variable("v")?.values
  let z = zarr.read(zarr.write(zarr.store(), "", zarr.array_v3([3], [2], "int16", zarr.GzipCodec)?, [4.0, 5.0, 6.0])?, "")?.values
  let m = mp.encode(mp.List([mp.Int(-33), mp.Str("式")]))?
  let p = pb.encode_fields([pb.varint(1, 150), pb.sint(2, -3)])?
  let xy = geo.project(geo.epsg(32654)?, geo.lat_lon(35.6812, 139.7671)?)?
  println((pages.len(), pages[1].data, t.rows, v, z))
  println((m, p, (xy.easting * 1000.0).round()))
  Ok(())
}

fn main() effects { Console } { println(run()) }
"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "wasm"] {
        let output = shiki_command()
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "(2, [1, 2, 65535], 3, [1, -2], [4, 5, 6])\n([146, 208, 223, 163, 229, 188, 143], [8, 150, 1, 16, 5], 388433375)\nOk(())\n",
            "{target}"
        );
    }
}

/// `println(Ok(text))`: the string nested in `Ok` prints quoted (ADR 0121).
fn shiki_ok(text: &str) -> String {
    let mut out = String::from("Ok(\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push_str("\")");
    out
}

fn shiki_command() -> Command {
    let mut command = Command::new(
        std::env::var_os("SHIKI_TEST_CLI").unwrap_or_else(|| env!("CARGO_BIN_EXE_shiki").into()),
    );
    command
        .env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo");
    command
}

#[test]
fn prebuilt_provider_calls_match_the_interpreter() {
    check_provider_fixture(include_str!("fixtures/providers.shiki"));
}

#[test]
fn regex_provider_matches_the_interpreter() {
    check_provider_fixture(include_str!("fixtures/regex_provider.shiki"));
}

#[test]
fn jwt_providers_match_the_interpreter() {
    check_provider_fixture(include_str!("fixtures/jwt.shiki"));
}

#[test]
fn interval_elementary_matches_the_interpreter() {
    check_provider_fixture(include_str!(
        "fixtures/wasm_compute/interval_elementary.shiki"
    ));
}

fn check_provider_fixture(source: &str) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("providers.shiki");
    fs::write(&path, source).unwrap();
    let run = |target: &str| {
        shiki_command()
            .arg("run")
            .arg(&path)
            .args(["--target", target])
            .output()
            .unwrap()
    };
    let expected = run("interpreter");
    assert!(expected.status.success(), "{expected:?}");
    for target in ["native", "wasm"] {
        let result = run(target);
        assert!(result.status.success(), "{target}: {result:?}");
        assert_eq!(result.stdout, expected.stdout, "{target}");
        assert!(result.stderr.is_empty(), "{target}: {result:?}");
    }
}
