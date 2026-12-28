//! ADR 0357: compute provider connection contract for `wasm` (WASI Preview 1),
//! `wasip2`, and `wasm-gc`.
//!
//! Covers empty/max/invalid inputs, provider-side errors, release, and that
//! programs which do not reach a provider emit no provider import or data.
use std::{
    env, fs,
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

fn stage0(command: &mut Command) {
    cleanup(command);
    command
        .env("SHIKI_FRONTEND", "stage0")
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo");
}

fn run_on(source: &Path, target: &str, force_stage0: bool) -> Output {
    let mut command = shiki();
    if force_stage0 {
        stage0(&mut command);
    } else {
        cleanup(&mut command);
    }
    command
        .arg("run")
        .arg(source)
        .args(["--target", target])
        .output()
        .unwrap()
}

fn run(source: &Path, target: &str) -> Output {
    run_on(source, target, false)
}

fn run_stage0(source: &Path, target: &str) -> Output {
    run_on(source, target, true)
}

fn build_on(source: &Path, target: &str, out: &Path, force_stage0: bool) -> Vec<u8> {
    let mut command = shiki();
    if force_stage0 {
        stage0(&mut command);
    } else {
        cleanup(&mut command);
    }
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

fn build(source: &Path, target: &str, out: &Path) -> Vec<u8> {
    build_on(source, target, out, false)
}

fn run_artifact(wasm: &Path, target: &str) -> Output {
    let mut command = Command::new("wasmtime");
    command.args([
        "run",
        "-C",
        "cache=n",
        "-W",
        "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608",
    ]);
    if target == "wasip2" {
        command.args(["-S", "cli-exit-with-code=y"]);
    }
    command.arg(wasm).output().unwrap()
}

#[derive(Default)]
struct Artifact {
    imports: Vec<(String, String)>,
    component_imports: Vec<String>,
    memories: usize,
    data_segments: usize,
    data_bytes: usize,
    nested_modules: usize,
}

/// Inspect a core module or component in one pass. `parse_all` already
/// descends into nested module/component sections, so recursing here would
/// double-count every nested import, memory and data segment.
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
            Payload::ComponentImportSection(section) => {
                for import in section {
                    artifact
                        .component_imports
                        .push(import.unwrap().name.0.to_owned());
                }
            }
            Payload::MemorySection(section) => {
                artifact.memories += section.count() as usize;
            }
            Payload::DataSection(section) => {
                for data in section {
                    let data = data.unwrap();
                    artifact.data_segments += 1;
                    artifact.data_bytes += data.data.len();
                }
            }
            Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => {
                artifact.nested_modules += 1;
            }
            _ => {}
        }
    }
}

fn inspect_bytes(bytes: &[u8]) -> Artifact {
    let mut artifact = Artifact::default();
    inspect(bytes, &mut artifact);
    artifact
}

fn assert_no_provider_imports(target: &str, artifact: &Artifact) {
    assert!(
        artifact
            .imports
            .iter()
            .all(|(module, _)| module != "shiki:providers"),
        "{target}: unexpected provider import: {:?}",
        artifact.imports
    );
    assert!(
        artifact
            .component_imports
            .iter()
            .all(|name| !name.contains("shiki:") && !name.contains("provider")),
        "{target}: unexpected component provider import: {:?}",
        artifact.component_imports
    );
}

fn wasmtime_available() -> bool {
    Command::new("wasmtime").arg("--version").output().is_ok()
}

fn require_wasi() -> bool {
    env::var_os("SHIKI_REQUIRE_WASI").is_some()
}

fn stage2_available() -> bool {
    cfg!(shiki_embedded_stage2) || env::var_os("SHIKI_STAGE2_BIN").is_some()
}

fn stage0_wasip2_available() -> bool {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../compiler/main.shiki")
        .is_file()
}

fn wasi_modes(stage2: bool, stage0: bool) -> Vec<(&'static str, bool)> {
    let mut modes = Vec::new();
    if stage2 {
        modes.push(("wasm", false));
        modes.push(("wasip2", false));
    }
    if stage0 {
        modes.push(("wasip2", true));
    }
    modes
}

#[test]
fn unused_provider_imports_and_data_are_absent() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("hello.shiki");
    fs::write(&source, "fn main() {}\n").unwrap();
    for target in ["wasm", "wasip2", "wasm-gc"] {
        let out = dir.path().join(format!("hello-{target}.wasm"));
        let bytes = build(&source, target, &out);
        let artifact = inspect_bytes(&bytes);
        assert_no_provider_imports(target, &artifact);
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
                    ("shiki:host".into(), "enter".into()),
                    ("shiki:host".into(), "trap".into()),
                    ("shiki:host".into(), "print".into()),
                ]
                .to_vec(),
                "{target}: baseline core host imports changed"
            );
            assert_eq!(artifact.memories, 0, "{target}: unexpected linear memory");
            assert_eq!(artifact.data_segments, 0, "{target}: provider data added");
            assert!(
                bytes.len() < 1024,
                "{target}: bloated artifact {}",
                bytes.len()
            );
        } else {
            assert_eq!(artifact.memories, 1, "{target}: extra provider memory");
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
fn wasm_gc_max_sizes_match_the_interpreter() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("max-sizes.shiki");
    fs::write(
        &source,
        r#"import std.crypto
fn main() effects { Console } {
  let zeros = Array.filled(65536, 0)
  let over = Array.filled(65537, 0)
  let key = Array.filled(32, 0)
  let nonce = Array.filled(12, 0)
  println(crypto.hmac_sha256([1], zeros).unwrap().len())
  println(crypto.hmac_sha256([1], over).is_err())
  println(crypto.hmac_sha256(zeros, []).unwrap().len())
  println(crypto.hmac_sha256(over, []).is_err())
  let max_plain = Array.filled(65520, 0)
  let over_plain = Array.filled(65521, 0)
  let sealed = crypto.aes256gcm_seal(key, nonce, [], max_plain).unwrap()
  println(sealed.len())
  println(crypto.aes256gcm_seal(key, nonce, [], over_plain).is_err())
  println(crypto.aes256gcm_open(key, nonce, [], sealed).unwrap().len())
  println(crypto.hkdf_sha256(zeros, [], [], 8160).unwrap().len())
  println(crypto.hkdf_sha256(over, [], [], 8160).is_err())
  let seed = Array.filled(32, 7)
  println(crypto.ed25519_sign(seed, zeros).unwrap().len())
  println(crypto.ed25519_sign(seed, over).is_err())
}
"#,
    )
    .unwrap();
    let expected = "\
32
true
32
true
65536
true
65520
8160
true
64
true
";
    let reference = run(&source, "interpreter");
    assert!(
        reference.status.success(),
        "interpreter max sizes: {}",
        String::from_utf8_lossy(&reference.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&reference.stdout), expected);
    let gc = run(&source, "wasm-gc");
    assert!(
        gc.status.success(),
        "wasm-gc max sizes: {}",
        String::from_utf8_lossy(&gc.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&gc.stdout), expected);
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
    let artifact = inspect_bytes(&bytes);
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
    let pure = run(&source, "wasm-gc");
    assert!(pure.status.success(), "{pure:?}");
    assert_eq!(pure.stdout, b"5\nhello\n");
}

#[test]
fn wasi_dense_exchange_high_byte_tails() {
    if !stage2_available() || !wasmtime_available() {
        assert!(!require_wasi(), "missing Stage 2 or Wasmtime");
        return;
    }
    // The final request field and the reply independently cover lengths
    // 0..=9. The v1 envelope adds 34 fixed request bytes. Check both
    // directions against known encodings so two lane swaps cannot cancel.
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("tails.shiki");
    fs::write(
        &source,
        r#"import std.wire
fn main() effects { Console } {
  let data = Bytes.from_array([128, 255, 163, 254, 145, 224, 129, 195, 169]).unwrap()
  let label = Bytes.from_utf8("base64")
  let expected = ["", "gA==", "gP8=", "gP+j", "gP+j/g==", "gP+j/pE=", "gP+j/pHg", "gP+j/pHggQ==", "gP+j/pHggcM=", "gP+j/pHggcOp"]
  for n in 0..=9 {
    let part = data.slice(0, n).unwrap()
    let encoded = Bytes.from_utf8(expected[n])
    let a = wire.call_bytes("binary", "decode", [label, part]).unwrap()
    let b = wire.call_bytes("binary", "encode", [label, encoded]).unwrap()
    assert a.to_utf8().unwrap() == expected[n]
    assert b.to_array() == part.to_array()
  }
  println("ok")
}
"#,
    )
    .unwrap();
    for target in ["wasm", "wasip2"] {
        let artifact = dir.path().join(format!("{target}.wasm"));
        let module = inspect_bytes(&build(&source, target, &artifact));
        assert!(module.memories >= 2, "{target} needs the linked provider");
        let output = run_artifact(&artifact, target);
        assert!(output.status.success(), "{target}: {output:?}");
        assert_eq!(output.stdout, b"ok\n", "{target}");
    }
}

#[test]
fn bigint_and_compressed_utf8_share_the_jit_provider_dispatcher() {
    if !stage2_available() {
        assert!(!require_wasi(), "missing Stage 2");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("mixed.shiki");
    fs::write(
        &source,
        r#"import std.compress
import std.exact
fn main() effects { Console } {
  let n = exact.bigint("18446744073709551616").unwrap()
  let text = "日" + (n + n).format()
  println(compress.gunzip_text(compress.gzip_text(text).unwrap()).unwrap())
  println(n * n)
}
"#,
    )
    .unwrap();
    let reference = run_stage0(&source, "interpreter");
    assert!(reference.status.success(), "{reference:?}");
    for target in ["native", "jit"] {
        let output = run(&source, target);
        assert!(output.status.success(), "{target}: {output:?}");
        assert_eq!(output.stdout, reference.stdout, "{target}");
    }
}

#[test]
fn packed_bigint_matches_the_interpreter() {
    if !stage2_available() {
        assert!(!require_wasi(), "missing Stage 2");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    for (name, program) in [
        ("binary", include_str!("fixtures/bigint_binary.shiki")),
        ("pidigits", include_str!("fixtures/pidigits.shiki")),
    ] {
        let source = directory.path().join(format!("{name}.shiki"));
        fs::write(&source, program).unwrap();
        let reference = run_stage0(&source, "interpreter");
        assert!(reference.status.success(), "{reference:?}");
        for target in ["native", "jit", "wasm", "wasip2"] {
            let output = if target == "jit" {
                run(&source, target)
            } else {
                let exe = directory.path().join(format!("{name}-{target}.exe"));
                if target != "native" && !wasmtime_available() {
                    assert!(!require_wasi(), "missing Wasmtime");
                    continue;
                }
                let mut command = shiki();
                cleanup(&mut command);
                let build = command
                    .arg("build")
                    .arg(&source)
                    .args(["--target", target, "--pipeline", "core", "--no-cache", "-o"])
                    .arg(&exe)
                    .output()
                    .unwrap();
                assert!(build.status.success(), "{name} {target}: {build:?}");
                if target == "native" {
                    Command::new(exe).output().unwrap()
                } else {
                    run_artifact(&exe, target)
                }
            };
            assert!(output.status.success(), "{name} {target}: {output:?}");
            assert_eq!(output.stdout, reference.stdout, "{name} {target}");
        }
    }
}

#[test]
fn wasi_provider_boundary_roundtrips_and_unused_code_is_stripped() {
    if !wasmtime_available() {
        assert!(!require_wasi(), "missing Wasmtime");
        eprintln!("skipping WASI provider tests: Wasmtime unavailable");
        return;
    }
    let stage2 = stage2_available();
    if require_wasi() && !stage2 {
        panic!("SHIKI_REQUIRE_WASI requires embedded or external Stage 2 for WASI provider tests");
    }
    let modes = wasi_modes(stage2, stage0_wasip2_available());
    if modes.is_empty() {
        eprintln!("skipping WASI provider tests: no Stage 2 or Stage 0 source compiler");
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
    for &(target, force_stage0) in &modes {
        let output = if force_stage0 {
            run_stage0(&source, target)
        } else {
            run(&source, target)
        };
        assert!(
            output.status.success(),
            "{target} (stage0={force_stage0}): {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{target} (stage0={force_stage0}): provider contract output"
        );
    }

    // A program importing provider-facade standard modules but using only
    // their pure operations must stay at the provider-free baseline ceiling.
    // A provider-using positive control proves the ceilings distinguish a
    // linked reactor (two memories, substantial reactor data and code — even
    // with the compact single-domain crypto reactor of ADR 0414).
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
    let control = dir.path().join("control-wasi.shiki");
    fs::write(
        &control,
        r#"import std.hash
fn main() effects { Console } {
  println(hash.sha256_text("abc").unwrap())
}
"#,
    )
    .unwrap();
    let control_expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n";
    for &(target, force_stage0) in &modes {
        if force_stage0 {
            continue;
        }
        let out = dir.path().join(format!("pure-{target}.wasm"));
        let bytes = build(&pure, target, &out);
        let artifact = inspect_bytes(&bytes);
        assert_no_provider_imports(target, &artifact);
        assert_eq!(
            artifact.memories, 1,
            "{target} pure: unexpected provider memory"
        );
        assert!(
            artifact.data_bytes < 64 * 1024,
            "{target} pure: data bloat {}",
            artifact.data_bytes
        );
        let ceiling = if target == "wasm" {
            64 * 1024
        } else {
            128 * 1024
        };
        assert!(
            bytes.len() < ceiling,
            "{target} pure: artifact size {} exceeds {ceiling}",
            bytes.len()
        );
        let output = run_artifact(&out, target);
        assert!(
            output.status.success(),
            "{target} pure: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "0102ff\n1438416925\n",
            "{target} pure provider-facade output"
        );

        let control_out = dir.path().join(format!("control-{target}.wasm"));
        let control_bytes = build(&control, target, &control_out);
        let control_artifact = inspect_bytes(&control_bytes);
        assert_no_provider_imports(target, &control_artifact);
        assert!(
            control_artifact.memories >= 2,
            "{target} control: expected guest+provider memories, got {}",
            control_artifact.memories
        );
        assert!(
            control_artifact.data_bytes > artifact.data_bytes + 32 * 1024,
            "{target} control: expected reactor data, got {} (pure {})",
            control_artifact.data_bytes,
            artifact.data_bytes
        );
        assert!(
            control_bytes.len() > ceiling * 2 && control_bytes.len() > bytes.len() * 4,
            "{target} control: linked reactor not reflected in size (control {}, pure {})",
            control_bytes.len(),
            bytes.len()
        );
        let output = run_artifact(&control_out, target);
        assert!(
            output.status.success(),
            "{target} control: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            control_expected,
            "{target} control provider output"
        );
    }
}

#[test]
fn wasi_provider_max_sizes() {
    if !wasmtime_available() {
        assert!(!require_wasi(), "missing Wasmtime");
        eprintln!("skipping WASI max/provider memory tests: Wasmtime unavailable");
        return;
    }
    if !stage2_available() {
        assert!(
            !require_wasi(),
            "SHIKI_REQUIRE_WASI requires embedded or external Stage 2 for \
             the wasm provider max-size and memory-release tests"
        );
        eprintln!("skipping WASI max/provider memory tests: no embedded or external Stage 2");
        return;
    }
    let dir = tempfile::tempdir().unwrap();

    // Maximum allowed inputs succeed; N+1 is rejected, including JOSE.
    let limits = dir.path().join("limits.shiki");
    fs::write(
        &limits,
        r#"import std.crypto
fn main() effects { Console } {
  let zeros = Array.filled(65536, 0)
  let over = Array.filled(65537, 0)
  let key = Array.filled(32, 0)
  let nonce = Array.filled(12, 0)
  println(crypto.hmac_sha256([1], zeros).unwrap().len())
  println(crypto.hmac_sha256([1], over).is_err())
  println(crypto.hmac_sha256(zeros, []).unwrap().len())
  println(crypto.hmac_sha256(over, []).is_err())
  let max_plain = Array.filled(65520, 0)
  let over_plain = Array.filled(65521, 0)
  let sealed = crypto.aes256gcm_seal(key, nonce, [], max_plain).unwrap()
  println(sealed.len())
  println(crypto.aes256gcm_seal(key, nonce, [], over_plain).is_err())
  println(crypto.aes256gcm_open(key, nonce, [], sealed).unwrap().len())
  println(crypto.hkdf_sha256(zeros, [], [], 8160).unwrap().len())
  println(crypto.hkdf_sha256(over, [], [], 8160).is_err())
  let scalar = Array.filled(32, 0).set(31, 1)
  println(crypto.es256_sign(scalar, zeros).unwrap().len())
  println(crypto.es256_sign(scalar, over).is_err())
  let seed = Array.filled(32, 7)
  println(crypto.ed25519_sign(seed, zeros).unwrap().len())
  println(crypto.ed25519_sign(seed, over).is_err())
}
"#,
    )
    .unwrap();
    let limits_expected = "\
32
true
32
true
65536
true
65520
8160
true
64
true
64
true
";
    let reference = run(&limits, "interpreter");
    assert!(
        reference.status.success(),
        "interpreter limits: {}",
        String::from_utf8_lossy(&reference.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&reference.stdout), limits_expected);
    for target in ["wasm", "wasip2"] {
        let output = run(&limits, target);
        assert!(
            output.status.success(),
            "{target} limits: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            limits_expected,
            "{target} max-size provider contract"
        );
    }
}

#[test]
fn wasi_provider_memory_release() {
    if !wasmtime_available() {
        assert!(!require_wasi(), "missing Wasmtime");
        eprintln!("skipping WASI provider memory-release test: Wasmtime unavailable");
        return;
    }
    if !stage2_available() {
        assert!(
            !require_wasi(),
            "SHIKI_REQUIRE_WASI requires embedded or external Stage 2 for \
             the wasm provider memory-release test"
        );
        eprintln!("skipping WASI provider memory-release test: no embedded or external Stage 2");
        return;
    }
    let dir = tempfile::tempdir().unwrap();

    // Leaking the 4100 dense.exchange format outputs (4100 * 8192 bytes), the 33
    // dense.exchange 1 MiB inputs (33 MiB), or the 33 dense.exchange 1 MiB
    // outputs (33 MiB) exceeds the 32 MiB provider memory cap, while a
    // released run returns to the baseline between calls.
    let release = dir.path().join("release.shiki");
    fs::write(
        &release,
        r#"import std.bytes
import std.compress
import std.exact
fn main() effects { Console } {
  let ten = exact.bigint("10").unwrap()
  let zeros = Bytes.filled(1048576, 0).unwrap()
  let mut packed = compress.gzip_bytes(zeros).unwrap()
  for _ in 0..<32 {
    packed = compress.gzip_bytes(zeros).unwrap()
  }
  let mut total = 0
  for _ in 0..<4100 {
    total += ten.pow(8191).unwrap().format().len()
  }
  for _ in 0..<33 {
    total += compress.gunzip_bytes_limit(packed, 1048576).unwrap().len()
  }
  println(total)
}
"#,
    )
    .unwrap();
    let release_out = dir.path().join("release.wasm");
    build(&release, "wasm", &release_out);
    let output = Command::new("wasmtime")
        .args([
            "run",
            "-C",
            "cache=n",
            "-W",
            "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608,max-memory-size=33554432",
        ])
        .arg(&release_out)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "wasm memory-release loop trapped: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "68190208\n");
}

/// ADRs 0385 and 0453. WASI uses the reactor. WasmGC and JS share the
/// engine's Unicode tables. A plain import reaches neither provider.
#[test]
fn unicode_normalization_is_linked_only_when_used() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("normalization.shiki");
    let fixture = include_str!("fixtures/native_basic/normalization.shiki");
    // All four forms and predicates, including the 1 MiB input/output
    // boundaries. Include a recently assigned scalar for the host comparison.
    let recent = fixture.replace(
        "  show(\"empty",
        "  show(\"recent\", \"\\u{16D63}\\u{16D67}\")\n  show(\"empty",
    );
    fs::write(&source, recent).unwrap();
    let js = run(&source, "js");
    assert!(js.status.success(), "{js:?}");
    let gc = run(&source, "wasm-gc");
    assert!(gc.status.success(), "{gc:?}");
    assert_eq!(gc.stdout, js.stdout);
    let guest = build(&source, "wasm-gc", &dir.path().join("gc.wasm"));
    let artifact = inspect_bytes(&guest);
    assert_eq!(artifact.memories, 0);
    assert!(
        artifact
            .imports
            .contains(&("shiki:unicode".into(), "call".into()))
    );
    fs::write(&source, fixture).unwrap();

    let pure = dir.path().join("pure.shiki");
    fs::write(
        &pure,
        "import std.text\nfn main() effects { Console } { println(text.natural_compare(\"温度2\", \"温度10\")) }\n",
    )
    .unwrap();
    let guest = build(&pure, "wasm-gc", &dir.path().join("pure-gc.wasm"));
    assert!(
        !inspect_bytes(&guest)
            .imports
            .iter()
            .any(|(module, _)| module == "shiki:unicode")
    );
    if !wasmtime_available() {
        assert!(!require_wasi(), "missing Wasmtime");
        eprintln!("skipping WASI provider tests: Wasmtime unavailable");
        return;
    }
    let expected = run_stage0(&source, "interpreter");
    assert!(expected.status.success(), "{expected:?}");
    for (target, force_stage0) in wasi_modes(stage2_available(), stage0_wasip2_available()) {
        let output = run_on(&source, target, force_stage0);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&expected.stdout),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        if force_stage0 {
            continue;
        }
        let out = dir.path().join(format!("pure-{target}.wasm"));
        let bytes = build(&pure, target, &out);
        let artifact = inspect_bytes(&bytes);
        assert_no_provider_imports(target, &artifact);
        assert_eq!(artifact.memories, 1, "{target}");
        assert!(bytes.len() < 128 * 1024, "{target}: {}", bytes.len());
    }
}

/// ADR 0414. Single-domain `std.exact` and `std.regex` programs select compact
/// domain reactors when built and stay far below the full reactor size while
/// producing exact interpreter output on WASI Preview 1 and WASI 0.2.
#[test]
fn domain_split_reactors_shrink_exact_and_regex_wasi_outputs() {
    if !wasmtime_available() {
        assert!(!require_wasi(), "missing Wasmtime");
        eprintln!("skipping domain-split WASI test: Wasmtime unavailable");
        return;
    }
    let stage2 = stage2_available();
    if require_wasi() && !stage2 {
        panic!("SHIKI_REQUIRE_WASI requires embedded or external Stage 2");
    }
    let modes = wasi_modes(stage2, stage0_wasip2_available());
    if modes.is_empty() {
        eprintln!("skipping domain-split WASI test: no Stage 2 or Stage 0 source compiler");
        return;
    }
    let has_domain_reactors = cfg!(all(
        shiki_provider_domain_exact,
        shiki_provider_domain_pattern
    )) || (Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/wasm32-wasip1/release/shiki_providers_exact.wasm")
        .is_file()
        && Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/wasm32-wasip1/release/shiki_providers_pattern.wasm")
            .is_file());
    let dir = tempfile::tempdir().unwrap();
    let cases = [
        (
            "exact",
            r#"import std.exact
fn main() effects { Console } {
  let a = exact.bigint("123456789012345678901234567890").unwrap()
  let b = exact.bigint("987654321098765432109876543210").unwrap()
  println(a.mul(b).unwrap().format())
}
"#,
            "121932631137021795226185032733622923332237463801111263526900\n",
            1_000_000usize,
        ),
        (
            "regex",
            r##"import std.regex
fn main() effects { Console } {
  println(regex.find_all("a[bc]+", "ab acc a abb").unwrap().len())
  println(regex.replace_all("[0-9]+", "v12-34", "#").unwrap())
}
"##,
            "3\nv#-#\n",
            1_800_000usize,
        ),
    ];
    for (name, src, expected, compact_ceiling) in cases {
        let source = dir.path().join(format!("{name}.shiki"));
        fs::write(&source, src).unwrap();
        for &(target, force_stage0) in &modes {
            let out = dir
                .path()
                .join(format!("{name}-{target}-{force_stage0}.wasm"));
            let bytes = build_on(&source, target, &out, force_stage0);
            let artifact = inspect_bytes(&bytes);
            assert_no_provider_imports(target, &artifact);
            assert!(
                artifact.memories >= 2,
                "{name}/{target}: expected guest+provider memories, got {}",
                artifact.memories
            );
            if has_domain_reactors {
                assert!(
                    bytes.len() < compact_ceiling,
                    "{name}/{target}: expected compact domain reactor (< {compact_ceiling}), got {}",
                    bytes.len()
                );
            }
            let output = run_artifact(&out, target);
            assert!(
                output.status.success(),
                "{name}/{target}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
        }
    }
}
