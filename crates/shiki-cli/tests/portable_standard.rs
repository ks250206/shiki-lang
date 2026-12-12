#![cfg(not(target_family = "wasm"))]

use std::{fs, process::Command};
use tempfile::tempdir;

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
    let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir.path())
        .env("SHIKI_MODE", "日本語")
        .env("SHIKI_MODE_EXTRA", "ungranted")
        .env_remove("SHIKI_MISSING")
        .args(["run", "main.shiki", "--policy", "policy.json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        "Ok(Some(日本語))\nOk(None)\nErr(permission denied: Env.get)\n".as_bytes()
    );
    assert!(output.stderr.is_empty());
}

#[test]
#[ignore = "requires cached runtime dependencies, rustc, wasm32-wasip1 and Node.js"]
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
        let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"Ok(00000000-0000-7000-8000-000000000000 0.12 ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad)\n");
    }
}

#[test]
#[ignore = "requires cached runtime dependencies, rustc, wasm32-wasip1 and Node.js"]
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
        let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"Ok(2024-02-29 {\"k\":42})\n");
    }
}

#[test]
#[ignore = "requires cached runtime dependencies, rustc, wasm32-wasip1 and Node.js"]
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
        let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir.path())
            .args(["run", "main.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"Ok(2024-06-03T09:00:00Z 2)\n");
    }
}
