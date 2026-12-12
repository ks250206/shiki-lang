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
