//! ADR 0342. Exercise the public syntax, including the frozen frontend,
//! and execute provider binaries after removing the Rust toolchain.
use std::{fs, path::Path, process::Command};

const DATA: &str = include_str!("dense/all.shiki");
const EXPECTED: &str = "4096\n255\n東京\ndifferent\ntrue\ntrue\ntrue\ntrue\ntrue\nBytes[1, 255, 2]\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\nSome(Bytes { raw: [0, 255] })\n1150\n";
const CODECS: &str = include_str!("dense/codecs.shiki");
const CODEC_OUTPUT: &str =
    "00ff8003\ntrue\ntrue\ntrue\n65535\n-42\n-12345\n1\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\n";

const SHADOW: &str = include_str!("dense/shadow.shiki");
const CUSTOM: &str = r#"module custom
pub struct Bytes { pub n: Int }
impl Bytes { pub fn empty() -> Bytes { Bytes { n: 89 } } }"#;
const IMPORTED: &str = r#"import custom.{Bytes}
fn main() effects { Console } {
  let x: Bytes = Bytes.empty()
  println(x.n)
}"#;

fn cli(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_FRONTEND", "stage0")
        .env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo");
    cmd
}

fn run(dir: &Path, source: &str, target: &str, pipeline: &str, expected: &str) {
    fs::write(dir.join("main.shiki"), source).unwrap();
    let out = cli(dir)
        .args([
            "run",
            "main.shiki",
            "--target",
            target,
            "--pipeline",
            pipeline,
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{target} {pipeline}: {out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        expected,
        "{target} {pipeline}"
    );
}

#[test]
fn dense_bytes_core_parity() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    run(dir, DATA, "interpreter", "legacy", EXPECTED);
    for target in ["interpreter", "native", "js", "wasm-gc"] {
        if matches!(target, "js" | "wasm-gc")
            && Command::new("node").arg("--version").output().is_err()
        {
            continue;
        }
        run(dir, DATA, target, "core", EXPECTED);
        run(dir, SHADOW, target, "core", "52\n");
    }
    fs::write(dir.join("custom.shiki"), CUSTOM).unwrap();
    run(dir, IMPORTED, "interpreter", "core", "89\n");
    run(
        dir,
        "fn main() effects { Console } { let a = [65,66]\nprintln(Bytes.from_utf8(a).unwrap()) }",
        "interpreter",
        "legacy",
        "AB\n",
    );
}

const FIGURE: &str = include_str!("dense/figure.shiki");
const FIGURE_OUTPUT: &str = "27000000\nBytes[255, 255, 255, 255]\n";

/// Check the actual allocation instruction, since the module can also
/// contain byte arrays used exclusively for string constants.
fn check_packed_fill(wasm: &[u8]) {
    use wasmparser::{CompositeInnerType, Operator, Parser, Payload, StorageType};
    let mut packed = Vec::new();
    for section in Parser::new(0).parse_all(wasm) {
        match section.unwrap() {
            Payload::TypeSection(groups) => {
                for group in groups {
                    for ty in group.unwrap().types() {
                        packed.push(matches!(&ty.composite_type.inner,
                            CompositeInnerType::Array(a) if a.0.mutable && a.0.element_type == StorageType::I8));
                    }
                }
            }
            Payload::CodeSectionEntry(body) => {
                for op in body.get_operators_reader().unwrap() {
                    if let Operator::ArrayNew { array_type_index } = op.unwrap()
                        && packed[array_type_index as usize]
                    {
                        return;
                    }
                }
            }
            _ => {}
        }
    }
    panic!("no packed i8 fill instruction");
}

#[test]
fn figure_storage_is_dense() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    run(dir, FIGURE, "interpreter", "core", FIGURE_OUTPUT);
    let build = |target, path| {
        let output = cli(dir)
            .args([
                "build",
                "main.shiki",
                "--target",
                target,
                "--pipeline",
                "core",
                "-o",
                path,
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{target}: {output:?}");
    };
    build("wasm-gc", "figure.wasm");
    check_packed_fill(&fs::read(dir.join("figure.wasm")).unwrap());
    if Command::new("node").arg("--version").output().is_ok() {
        build("js", "figure.mjs");
        let result = Command::new("node")
            .current_dir(dir)
            .args([
                "--input-type=module",
                "-e",
                r#"
let packed = false;
const fill = Uint8Array.prototype.fill;
Uint8Array.prototype.fill = function(...args) {
    if (this.length === 27000000 && this.byteLength === this.length) packed = true;
    return fill.apply(this, args);
};
const program = await import("./figure.mjs");
await program.main();
if (!packed) throw new Error("missing dense allocation");
"#,
            ])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(String::from_utf8(result.stdout).unwrap(), FIGURE_OUTPUT);
    }
    #[cfg(target_os = "linux")]
    {
        build("native", "figure");
        // A 27 MB payload fits. A 216 MB array of integer samples cannot.
        let result = Command::new("sh")
            .current_dir(dir)
            .args(["-c", "ulimit -v 65536 && exec ./figure"])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(String::from_utf8(result.stdout).unwrap(), FIGURE_OUTPUT);
    }
}

#[test]
fn native_trap_releases_builder_and_slices() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        include_str!("dense/trap.shiki"),
    )
    .unwrap();
    let out = cli(dir.path())
        .args([
            "run",
            "main.shiki",
            "--target",
            "native",
            "--pipeline",
            "core",
        ])
        .env("SHIKI_NATIVE_COUNTS", "1")
        .output()
        .unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(!out.status.success() && err.contains("SHK-R007"), "{err}");
    let count = |key: &str| {
        err.split_once(key)
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap()
    };
    assert!(count("alloc_count=") > 0);
    assert_eq!(count("alloc_count="), count("free_count="));
}

#[test]
fn image_tiff_color_and_byte_codecs() {
    let dir = tempfile::tempdir().unwrap();
    run(dir.path(), CODECS, "interpreter", "legacy", CODEC_OUTPUT);
    run(
        dir.path(),
        include_str!("dense/raster.shiki"),
        "interpreter",
        "legacy",
        "ok\n",
    );
}

#[test]
fn offline_standalone_native_and_wasi() {
    let Some(compiler) = std::env::var_os("SHIKI_STAGE2_BIN") else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let guest = dir.path().join("guest.wasm");
    fs::write(dir.path().join("run.cjs"),r#"
const { WASI } = require("node:wasi");
const wasi = new WASI({version:"preview1", args:[], env:{}, preopens:{}});
const moduleBytes = require("node:fs").readFileSync("guest.wasm");
const guest = new WebAssembly.Module(moduleBytes);
if (WebAssembly.Module.imports(guest).some(i => i.module !== "wasi_snapshot_preview1")) process.exit(2);
wasi.start(new WebAssembly.Instance(guest, wasi.getImportObject()));
"#).unwrap();
    fs::write(dir.path().join("custom.shiki"), CUSTOM).unwrap();
    let standalone = || {
        let mut cmd = Command::new(&compiler);
        cmd.current_dir(dir.path())
            .env_remove("SHIKI_FRONTEND")
            .env("RUSTC", "/nonexistent/rustc")
            .env("CARGO", "/nonexistent/cargo");
        cmd
    };
    for (source, expected) in [
        (DATA, EXPECTED),
        (FIGURE, FIGURE_OUTPUT),
        (SHADOW, "52\n"),
        (IMPORTED, "89\n"),
        (CODECS, CODEC_OUTPUT),
    ] {
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        let check = standalone().args(["check", "main.shiki"]).output().unwrap();
        assert!(check.status.success(), "check: {check:?}");
        if source != CODECS {
            for target in ["js", "wasm-gc"] {
                let out = standalone()
                    .args(["run", "main.shiki", "--target", target])
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{target}: {out:?}");
                assert_eq!(String::from_utf8(out.stdout).unwrap(), expected);
            }
        }
        for (target, path) in [("native", "app.exe"), ("wasm", "guest.wasm")] {
            let output = standalone()
                .args(["build", "main.shiki", "--target", target, "-o", path])
                .output()
                .unwrap();
            assert!(output.status.success(), "{target}: {output:?}");
            let result = if target == "native" {
                Command::new(dir.path().join(path)).output().unwrap()
            } else {
                if source == FIGURE {
                    check_packed_fill(&fs::read(&guest).unwrap());
                }
                assert!(
                    fs::read(&guest)
                        .unwrap()
                        .windows(22)
                        .any(|s| s == b"wasi_snapshot_preview1")
                );
                Command::new("node")
                    .current_dir(dir.path())
                    .args(["--no-warnings", "run.cjs"])
                    .output()
                    .unwrap()
            };
            assert!(result.status.success(), "{target}: {result:?}");
            assert_eq!(String::from_utf8(result.stdout).unwrap(), expected);
        }
    }
}
