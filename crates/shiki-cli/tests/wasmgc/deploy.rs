use std::{fs, path::Path, process::Command};

const CLI: &str = env!("CARGO_BIN_EXE_shiki");

fn bundle(dir: &Path, file: &str, destination: &str) {
    let output = Command::new(CLI)
        .current_dir(dir)
        .args(["wasm-gc-bundle", file, "-o", destination])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read(dir.join(file)).unwrap(),
        fs::read(dir.join(destination).join("main.wasm")).unwrap()
    );
}

#[test]
fn permissions_and_safe_output() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let guest = dir.join("app.wasm");
    fs::write(&guest, b"bad input").unwrap();
    let refused = || {
        let output = Command::new(CLI)
            .current_dir(dir)
            .args(["wasm-gc-bundle", "app.wasm", "-o", "bundle"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("SHK-B002"));
    };
    refused();
    assert!(!dir.join("bundle").exists());
    fs::write(
        &guest,
        wat::parse_str(
            r#"(module (import "shiki:whatever" "call" (func)) (func (export "main")))"#,
        )
        .unwrap(),
    )
    .unwrap();
    refused();
    assert!(!dir.join("bundle").exists());
    for (name, source, expected) in [
        ("bundle", "", "[]"),
        ("marker", r#"(@custom "shiki.async" "")"#, r#"["async"]"#),
        (
            "read",
            r#"(import "shiki:clock" "now_millis" (func (result i64)))"#,
            r#"["async","clock"]"#,
        ),
        (
            "random",
            r#"(import "shiki:entropy" "v4" (func (result i32)))"#,
            r#"["async","entropy"]"#,
        ),
        (
            "normalization",
            r#"(import "shiki:unicode" "call" (func (param i32 i32) (result i32)))"#,
            r#"["unicode"]"#,
        ),
        (
            "pure",
            r#"(import "shiki:json" "parse" (func))"#,
            r#"["json"]"#,
        ),
    ] {
        fs::write(
            &guest,
            wat::parse_str(format!(r#"(module {source} (func (export "main")))"#)).unwrap(),
        )
        .unwrap();
        bundle(dir, "app.wasm", name);
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(name).join("manifest.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["requiredPermissions"].to_string(), expected);
    }
    let original = fs::read(dir.join("bundle/main.wasm")).unwrap();
    refused();
    assert_eq!(fs::read(dir.join("bundle/main.wasm")).unwrap(), original);
}

#[test]
fn portable_fetch_and_browser() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let build = |source: &Path, dest: &str| {
        let output = Command::new(CLI)
            .current_dir(dir)
            .env_remove("SHIKI_PIPELINE")
            .arg("build")
            .arg(source)
            .args(["--target", "wasm-gc", "-o", dest])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    fs::write(dir.join("fail.shiki"),
        r#"fn main() effects { Console } { println("partial"); eprintln("private"); assert false }"#,
    ).unwrap();
    build(Path::new("fail.shiki"), "fail.wasm");
    build(&root.join("../../templates/wasm-gc/main.shiki"), "app.wasm");
    bundle(dir, "app.wasm", "bundle");
    build(&root.join("tests/wasmgc/entropy.shiki"), "entropy.wasm");
    bundle(dir, "entropy.wasm", "entropy");

    // Stage 0 rejects indirect async calls before lowering. Interpret the direct
    // emitter for this fixture, without bootstrapping a compiler (ADR 0298).
    let nested = Command::new(CLI)
        .current_dir(dir)
        .env_remove("SHIKI_STAGE2_BIN")
        .env_remove("SHIKI_TEST_EMITTER")
        .env_remove("SHIKI_PIPELINE")
        .arg("run")
        .arg(root.join("../../compiler/main.shiki"))
        .args(["--target", "interpreter", "--stdin", "--", "emit-wasmgc"])
        .stdin(fs::File::open(root.join("tests/wasmgc/nested_sleep.shiki")).unwrap())
        .output()
        .unwrap();
    assert!(nested.status.success(), "{nested:?}");
    let hex = std::str::from_utf8(&nested.stdout).unwrap().trim();
    assert!(hex.starts_with("0061736d"), "{hex}");
    fs::write(
        dir.join("nested.wasm"),
        shiki_compiler::compiler_host::decode_guest(hex).unwrap(),
    )
    .unwrap();
    bundle(dir, "nested.wasm", "nested");

    let status = Command::new("node")
        .arg(root.join("tests/wasmgc/deploy.mjs"))
        .arg(dir)
        .status()
        .unwrap();
    assert!(status.success());
}

/// A browser that never opens the page is started once more. A failure after
/// its first request is a result and is never retried.
#[test]
fn browser_startup_is_retried_once() {
    let tmp = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new("node")
        .arg(root.join("tests/wasmgc/launch_test.mjs"))
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn portable_host_tracks_guest_imports() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (name, field, marker) in [
        ("empty", "", ""),
        ("calendar", "call", "TZ_DATA_BLOB"),
        ("regex", "call", "function createRegexHost("),
        ("crypto", "call", "function createCryptoHost("),
        ("json", "parse", "function createJsonHost("),
        ("formats", "call", "function createFormatsHost("),
        ("exact", "call", "function exactInteger("),
        ("science", "call", "function scienceOp("),
        ("unicode", "call", "function exchangePacket("),
        ("host", "math", "function fmSin("),
    ] {
        let import = if field.is_empty() {
            String::new()
        } else {
            format!(r#"(import "shiki:{name}" "{field}" (func))"#)
        };
        let guest = wat::parse_str(format!(r#"(module {import} (func (export "main")))"#)).unwrap();
        fs::write(dir.join("app.wasm"), guest).unwrap();
        bundle(dir, "app.wasm", name);
        let host = fs::read_to_string(dir.join(name).join("host.mjs")).unwrap();
        assert!(host.contains(marker), "{name} missing {marker}");
        assert_eq!(host.contains("TZ_DATA_BLOB"), name == "calendar");
        assert_eq!(host.contains("function exactInteger("), name == "exact");
        if name == "empty" {
            assert!(host.len() < 40_000);
            assert!(!host.contains("function fmSin("));
        }
        // Exercise initialization of the actual import factories, including
        // their transitive dependencies, even for this no-op guest.
        let output = Command::new("node")
            .current_dir(dir.join(name))
            .args([
                "--input-type=module",
                "-e",
                r#"
                import {run} from "./host.mjs";
                import {readFileSync} from "node:fs";
                if (!(await run(readFileSync("main.wasm"))).ok) throw Error("run failed");
            "#,
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{name}: {output:?}");
    }
}
