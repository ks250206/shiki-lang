//! ADR 0357: compute provider connection contract for `wasm` (WASI Preview 1),
//! `wasip2`, and `wasm-gc`.
//!
//! Covers empty/large/invalid inputs, provider-side errors, release, and that
//! programs which do not reach a provider emit no provider import or data.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use wasmparser::{Parser, Payload};

fn shiki() -> Command {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
}

fn cleanup(command: &mut Command) {
    command
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK");
}

fn run(source: &Path, target: &str) -> Output {
    let mut command = shiki();
    cleanup(&mut command);
    command
        .arg("run")
        .arg(source)
        .args(["--target", target])
        .output()
        .unwrap()
}

fn build(source: &Path, target: &str, out: &Path) -> Vec<u8> {
    let mut command = shiki();
    cleanup(&mut command);
    let output = command
        .arg("build")
        .arg(source)
        .args(["--target", target, "-o"])
        .arg(out)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "build {target}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::read(out).unwrap()
}

#[derive(Default)]
struct Artifact {
    imports: Vec<(String, String)>,
    data_segments: usize,
    data_bytes: usize,
    nested_modules: usize,
}

fn inspect(bytes: &[u8], artifact: &mut Artifact) {
    for part in Parser::new(0).parse_all(bytes) {
        match part.unwrap() {
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    let import = import.unwrap();
                    artifact
                        .imports
                        .push((import.module.to_owned(), import.name.to_owned()));
                }
            }
            Payload::DataSection(section) => {
                for data in section {
                    let data = data.unwrap();
                    artifact.data_segments += 1;
                    artifact.data_bytes += data.data.len();
                }
            }
            Payload::ModuleSection {
                unchecked_range, ..
            }
            | Payload::ComponentSection {
                unchecked_range, ..
            } => {
                artifact.nested_modules += 1;
                inspect(&bytes[unchecked_range], artifact);
            }
            _ => {}
        }
    }
}

fn has_provider_marker(bytes: &[u8]) -> bool {
    [
        b"shiki:providers".as_slice(),
        b"shiki_provider_v1_",
        b"SciFormat.",
        b"TOML: non-finite",
        b"shiki:json",
        b"shiki:regex",
        b"shiki:crypto",
    ]
    .iter()
    .any(|marker| bytes.windows(marker.len()).any(|window| window == *marker))
}

#[test]
fn unused_provider_imports_and_data_are_absent() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("hello.shiki");
    fs::write(&source, "fn main() {}\n").unwrap();
    for target in ["wasm", "wasip2", "wasm-gc"] {
        let out = dir.path().join(format!("hello-{target}.wasm"));
        let bytes = build(&source, target, &out);
        let mut artifact = Artifact::default();
        inspect(&bytes, &mut artifact);
        assert!(
            artifact
                .imports
                .iter()
                .all(|(module, _)| module != "shiki:providers"),
            "{target}: unexpected provider import: {:?}",
            artifact.imports
        );
        if target == "wasm-gc" {
            assert!(
                artifact
                    .imports
                    .iter()
                    .all(|(module, _)| module != "shiki:json"
                        && module != "shiki:regex"
                        && module != "shiki:crypto"
                        && module != "wasm:js-string"),
                "{target}: unexpected host boundary import: {:?}",
                artifact.imports
            );
            assert_eq!(
                artifact.imports,
                [
                    ("shiki:host".into(), "frame".into()),
                    ("shiki:host".into(), "trap".into()),
                    ("shiki:host".into(), "print".into()),
                ]
                .to_vec(),
                "{target}: baseline core host imports changed"
            );
            assert_eq!(artifact.data_segments, 0, "{target}: provider data added");
            assert!(
                bytes.len() < 1024,
                "{target}: bloated artifact {}",
                bytes.len()
            );
        } else {
            assert!(
                !has_provider_marker(&bytes),
                "{target}: provider bytes leaked into provider-free artifact"
            );
            if target == "wasm" {
                assert!(
                    artifact
                        .imports
                        .iter()
                        .all(|(module, _)| module == "wasi_snapshot_preview1"),
                    "wasm: unexpected imports: {:?}",
                    artifact.imports
                );
                assert!(
                    artifact.data_bytes < 2048,
                    "wasm: provider data bloated baseline ({})",
                    artifact.data_bytes
                );
                assert!(
                    bytes.len() < 16 * 1024,
                    "wasm: bloated artifact {}",
                    bytes.len()
                );
            } else {
                assert!(artifact.nested_modules > 0, "wasip2: missing core module");
                assert!(
                    artifact.data_bytes < 4096,
                    "wasip2: provider data bloated baseline ({})",
                    artifact.data_bytes
                );
                assert!(
                    bytes.len() < 64 * 1024,
                    "wasip2: bloated artifact {}",
                    bytes.len()
                );
            }
        }
    }
}

fn direct_wasi_available() -> bool {
    cfg!(shiki_embedded_stage2) || std::env::var_os("SHIKI_STAGE2_BIN").is_some()
}

#[test]
fn wasm_gc_supported_boundary_roundtrips_match_the_interpreter() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("boundary.shiki");
    fs::write(
        &source,
        r#"import std.crypto
import std.regex
import std.bytes
import std.serde
fn main() effects { Console } {
  println(crypto.hmac_sha256([1], []).unwrap().len())
  println(crypto.hmac_sha256([], []).is_err())
  println(crypto.aes256gcm_seal([0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0], [0,0,0,0,0,0,0,0,0,0,0,0], [], []).unwrap().len())
  println(crypto.ed25519_verify([0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0], [], [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]))
  println(bytes.from_utf8([]).unwrap() == "")
  println(bytes.from_utf8([255]).is_err())
  println(bytes.from_latin1([65, 255]).unwrap().len())
  println(regex.is_match("", "").unwrap())
  println(regex.escape("").unwrap() == "")
  println(regex.is_match("[", "x").is_err())
  println(regex.find_all("a", "banana").unwrap().len())
  println(Json.parse_value("").is_err())
  println(serde.parse_json("[1,2,3]").is_err())
  let mut total = 0
  for _ in 0..<200 {
    total += crypto.hmac_sha256([1,2,3], [4,5,6]).unwrap().len()
    total += regex.find_all("a", "banana").unwrap().len()
    total += bytes.from_utf8([104, 105]).unwrap().len()
  }
  println(total)
}
"#,
    )
    .unwrap();
    let reference = run(&source, "interpreter");
    assert!(
        reference.status.success(),
        "interpreter: {}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let gc = run(&source, "wasm-gc");
    assert_eq!(
        (gc.status.code(), &gc.stdout, &gc.stderr),
        (
            reference.status.code(),
            &reference.stdout,
            &reference.stderr
        )
    );
    assert!(String::from_utf8_lossy(&gc.stdout).contains("7400"));
}

#[test]
fn pure_wasm_gc_program_emits_no_provider_imports() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("pure.shiki");
    fs::write(
        &source,
        r#"import std.bytes
fn main() effects { Console } {
  let b = bytes.utf8("hello").unwrap()
  println(b.len())
  println(bytes.from_utf8(b).unwrap())
}
"#,
    )
    .unwrap();
    let out = dir.path().join("pure.wasm");
    let bytes = build(&source, "wasm-gc", &out);
    let mut artifact = Artifact::default();
    inspect(&bytes, &mut artifact);
    assert!(
        artifact.imports.iter().all(|(module, _)| {
            !matches!(
                module.as_str(),
                "shiki:json" | "shiki:regex" | "shiki:crypto" | "shiki:providers"
            )
        }),
        "pure program imported a compute provider: {:?}",
        artifact.imports
    );
    // Printing the decoded string exercises only the core string bridge, not
    // a compute provider capability.
    assert!(
        artifact
            .imports
            .iter()
            .all(|(module, _)| module == "shiki:host" || module == "wasm:js-string"),
        "pure program imported an unexpected namespace: {:?}",
        artifact.imports
    );
    assert!(
        artifact.data_bytes < 2048,
        "pure program carried unexpected data: {} bytes in {} segments",
        artifact.data_bytes,
        artifact.data_segments
    );
    assert!(
        !has_provider_marker(&bytes),
        "pure program carried provider data"
    );
    let pure = run(&source, "wasm-gc");
    assert!(pure.status.success(), "{pure:?}");
    assert_eq!(pure.stdout, b"5\nhello\n");
}

#[test]
fn wasi_provider_boundary_roundtrips_and_unused_code_is_stripped() {
    if !direct_wasi_available() {
        eprintln!("skipping direct WASI provider contract: no embedded or external Stage 2");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("providers.shiki");
    fs::write(
        &source,
        r#"import std.crypto
import std.bytes
import std.compress
import std.exact
import std.time
import std.regex
import std.image
fn main() effects { Console } {
  println(crypto.hmac_sha256([1], []).unwrap().len())
  println(crypto.aes256gcm_seal([0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0], [0,0,0,0,0,0,0,0,0,0,0,0], [], []).unwrap().len())
  println(bytes.from_utf8([]).unwrap() == "")
  println(bytes.from_latin1([]).is_ok())
  println(bytes.base64([]).unwrap() == "")
  println(bytes.from_base64("").unwrap().len())
  println(compress.gzip_compress([]).is_ok())
  println(compress.gzip_decompress([]).is_err())
  println(regex.is_match("", "").unwrap())
  println(regex.escape("").unwrap() == "")
  println(exact.bigint("0").unwrap().format())
  println(exact.bigint("1").unwrap().div(exact.bigint("0").unwrap()).is_err())
  println(time.parse("1970-01-01T00:00:00Z").unwrap().millis)
  println(time.parse("").is_err())
  let png = image.png(image.rgb(1, 1, [1, 2, 3]).unwrap()).unwrap()
  println(image.decode(png).unwrap().pixels[0])
  println(bytes.from_utf8([255]).is_err())
  println(bytes.from_base64("????").is_err())
  println(regex.is_match("[", "x").is_err())
  println(compress.gzip_decompress([1, 2, 3]).is_err())
  println(exact.bigint("").is_err())
  println(crypto.hmac_sha256([], []).is_err())
  let mut total = 0
  for _ in 0..<200 {
    total += crypto.hmac_sha256([1,2,3], [4,5,6]).unwrap().len()
    total += regex.find_all("a", "banana").unwrap().len()
    total += if compress.gzip_compress([1,2,3]).is_ok() { 1 } else { 0 }
    total += bytes.from_base64("aGVsbG8=").unwrap().len()
  }
  println(total)
}
"#,
    )
    .unwrap();
    let expected = "\
32
16
true
true
true
0
true
true
true
true
0
true
0
true
1
true
true
true
true
true
true
8200
";
    for target in ["wasm", "wasip2"] {
        let output = run(&source, target);
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{target}: provider contract output"
        );
    }

    // A program importing a provider-facade standard module but using only
    // its pure operations must not link the provider archive.
    let pure = dir.path().join("pure-wasi.shiki");
    fs::write(
        &pure,
        r#"import std.bytes
import std.hash
fn main() effects { Console } {
  println(bytes.hex([1, 2, 255]).unwrap())
  println(hash.crc32([1, 2, 3]).unwrap())
}
"#,
    )
    .unwrap();
    for target in ["wasm", "wasip2"] {
        let out = dir.path().join(format!("pure-{target}.wasm"));
        let bytes = build(&pure, target, &out);
        let mut artifact = Artifact::default();
        inspect(&bytes, &mut artifact);
        assert!(
            artifact
                .imports
                .iter()
                .all(|(module, _)| module != "shiki:providers"),
            "{target}: unused provider import kept: {:?}",
            artifact.imports
        );
        assert!(
            !has_provider_marker(&bytes),
            "{target}: unused provider data in pure artifact"
        );
        let output = run(&pure, target);
        assert!(
            output.status.success(),
            "{target} pure: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "0102ff\n1438416925\n",
            "{target}: pure provider-facade output"
        );
    }
}
