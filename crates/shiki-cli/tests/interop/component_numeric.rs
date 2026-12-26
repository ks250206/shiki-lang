use super::*;

// Keep a compile + validation gate even on builders without a Wasm runtime.
#[test]
fn component_checks_fixed_carriers() {
    let dir = tempdir().unwrap();
    let dir = dir.path();
    fs::write(
        dir.join("numbers.shiki"),
        r#"
pub fn product(a: I128, b: I128) -> I128 { a * b }
pub fn quotient(a: U128, b: U128) -> U128 { a / b }
pub fn label(a: U64) -> String { (a + 1u64).to_string() }
pub fn bits(a: U8) -> U8 { ~a << 1u8 }
pub fn half(a: F64) -> F16 { a.to_f16() }
"#,
    )
    .unwrap();
    // The derived order links the whole prelude, which has functions for the
    // U64 record of a native program. A library must not call them.
    fs::write(
        dir.join("ordered.shiki"),
        r#"
@derive(Eq, Ord)
pub struct Wrap { pub k: U64 }
pub fn before(a: Wrap, b: Wrap) -> Bool { a < b }
pub fn label(a: U64) -> String { a.to_string() }
"#,
    )
    .unwrap();
    for target in ["component", "browser"] {
        success(cli(dir, &["ordered.shiki", "--target", target]));
    }
    success(cli(dir, &["numbers.shiki", "--target", "component"]));
    let bytes = fs::read(dir.join("numbers.component.wasm")).unwrap();
    assert!(matches!(
        wit_component::decode(&bytes).unwrap(),
        wit_component::DecodedWasm::Component(..)
    ));
}

#[test]
#[ignore = "requires Wasmtime Python component bindings"]
fn component_numeric_abi_both_frontends() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("numbers.py"), include_str!("component_numeric.py")).unwrap();
    run(
        dir,
        "python3",
        &["-B", "numbers.py", env!("CARGO_BIN_EXE_shiki")],
    );
}

#[test]
#[ignore = "requires Node.js 24"]
fn raw_library_ranges_both_frontends() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("text.shiki"),
        "pub fn echo(s: String) -> String { s }",
    )
    .unwrap();
    fs::write(dir.join("gc.shiki"), r#"
pub fn echo(s: String) -> String { s }
pub fn words(s: Array[U64]) -> Array[U64] { s }
pub fn many(a: String, b: String, c: String, d: String, e: String, f: String, g: String, h: String, i: String) -> String { a }
"#).unwrap();
    fs::write(
        dir.join("raw.mjs"),
        r#"
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
for (const name of ["text", "gc"]) {
  const { instantiate, url } = await import("./" + name + ".mjs");
  const bytes = readFileSync(url);
  assert.equal(instantiate(bytes).echo(""), "");
  const mod = new WebAssembly.Module(bytes);
  const fresh = () => new WebAssembly.Instance(mod).exports;
  const trap = f => assert.throws(() => f(fresh()), WebAssembly.RuntimeError);
  const w = fresh();
  assert.equal(w.cabi_realloc(0, 0, 1, 0), 32);
  for (const p of [0, 32, w.memory.buffer.byteLength]) {
    const result = w.echo(p, 0);
    assert.equal(new DataView(w.memory.buffer).getUint32(result + 4, true), 0);
    w.cabi_post_echo(result);
  }
  for (const [p, n] of [[1000000, 0], [0, 4], [31, 1], [65535, 2], [-1, 2]]) {
    trap(w => w.echo(p, n));
  }
  if (name === "gc") {
    trap(w => w.words(0, 1));
    trap(w => w.words(24, 1));
    trap(w => w.words(65544, 0));
    trap(w => w.many(0));
    trap(w => w.many(28));
    trap(w => w.many(65532));
    // The record is valid but its first nested string points into the header.
    trap(w => {
      const p = w.cabi_realloc(0, 0, 4, 72);
      new DataView(w.memory.buffer).setUint32(p + 4, 1, true);
      w.many(p);
    });
  }
}
"#,
    )
    .unwrap();
    for frontend in [&[][..], &["--frontend", "stage0"][..]] {
        for input in ["text.shiki", "gc.shiki"] {
            success(cli(
                dir,
                &[&[input, "--target", "browser"][..], frontend].concat(),
            ));
        }
        run(dir, "node", &["raw.mjs"]);
    }
}

#[test]
#[ignore = "requires Wasmtime and Node.js with WasmGC"]
fn guest_nan_in_wit_component_and_browser_library() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("app.shiki"),
        r#"
pub fn probe(x: F64) -> U64 {
  let n = -(0.0 / 0.0)
  (n + x).sqrt().to_bits()
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("app.wit"),
        "package shiki:sample;\nworld sample { export probe: func(x: f64) -> u64; }",
    )
    .unwrap();
    success(cli(
        dir,
        &[
            "app.shiki",
            "--frontend",
            "stage0",
            "--target",
            "component",
            "--wit",
            "app.wit",
            "-o",
            "app.wasm",
        ],
    ));
    let out = success(
        Command::new("wasmtime")
            .current_dir(dir)
            .args(["run", "--invoke", "probe(1.0)", "app.wasm"])
            .output()
            .unwrap(),
    );
    assert_eq!(
        String::from_utf8(out).unwrap().trim(),
        "9221120237041090560"
    );
    success(cli(
        dir,
        &[
            "app.shiki",
            "--frontend",
            "stage0",
            "--target",
            "browser",
            "-o",
            "app.mjs",
        ],
    ));
    run(
        dir,
        "node",
        &[
            "--input-type=module",
            "-e",
            r#"
import { instantiate, url } from "./app.mjs";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
assert.equal(instantiate(readFileSync(url)).probe(1.0), 0x7ff8000000000000n);
"#,
        ],
    );
}
