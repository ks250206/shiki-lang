//! ADR 0301. Independent source roots, working directories and signed output names.
#![cfg(not(target_family = "wasm"))]

use object::{Object, ObjectSymbol};
use serde_json::Value;
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    thread,
    time::Duration,
};

#[path = "selfhost_link/library.rs"]
mod library;
use library::library;

fn ok(cmd: &mut Command) -> Vec<u8> {
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{cmd:?}: {output:?}");
    output.stdout
}

fn tool() -> Command {
    let mut cmd = Command::new(if cfg!(windows) { "python" } else { "python3" });
    cmd.arg(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/selfhost_determinism.py"
    ));
    cmd
}

fn compare(root: &Path, success: bool) -> Value {
    let result = tool()
        .current_dir(root)
        .args(["compare", "a", "b"])
        .output()
        .unwrap();
    assert_eq!(result.status.success(), success, "{result:?}");
    serde_json::from_slice(&result.stdout).unwrap()
}

fn stage1(root: &Path) -> PathBuf {
    static STAGE: OnceLock<(Vec<u8>, fs::Permissions)> = OnceLock::new();
    let (bytes, permissions) = STAGE.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let stage = dir.path().join("stage1.exe");
        stage1::build(&stage);
        (
            fs::read(&stage).unwrap(),
            fs::metadata(stage).unwrap().permissions(),
        )
    });
    let path = root.join("stage1.exe");
    fs::write(&path, bytes).unwrap();
    fs::set_permissions(&path, permissions.clone()).unwrap();
    path
}

#[test]
fn independent_builds() {
    double_build(false);
}

#[test]
fn stage2_self_build() {
    double_build(true);
}

fn double_build(compiler: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let stage = stage1(root);
    // IR capture must work before a new Core feature has native ABI support.
    let patterns = root.join("patterns.shiki");
    fs::write(
        &patterns,
        r#"fn classify(x: String) -> Int {
  match x { "linux" => 1, "macos" => 2, _ => 0 }
}
enum Token { Empty, Code(Int) }
fn digit(c: Char) -> Token { match c { '0' => Token.Empty, _ => Token.Code(c.to_int()) } }
fn main() {}"#,
    )
    .unwrap();
    let bytes = ok(Command::new(&stage)
        .args(["build", "--target", "native"])
        .arg(patterns)
        .args(["--emit", "core-json"]));
    let request: Value = serde_json::from_slice(&bytes).unwrap();
    let program: shiki_interpreter::ir::Program<shiki_interpreter::ir::core::Function> =
        serde_json::from_value(request["core"].clone()).unwrap();
    shiki_interpreter::ir::verify(&program).unwrap();
    for name in ["a", "b"] {
        if name == "b" {
            thread::sleep(Duration::from_millis(1100));
        }
        let src = root.join(if name == "a" {
            "a-src/x"
        } else {
            "very-long-nested-dir/sub/another-level"
        });
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        fs::create_dir_all(&src).unwrap();
        if compiler {
            for entry in fs::read_dir(repo.join("compiler")).unwrap() {
                let entry = entry.unwrap();
                if entry.path().extension().is_some_and(|ext| ext == "shiki") {
                    fs::copy(entry.path(), src.join(entry.file_name())).unwrap();
                }
            }
        } else {
            fs::create_dir(src.join("math")).unwrap();
            for file in ["main.shiki", "math/geometry.shiki"] {
                fs::copy(repo.join("examples/modules").join(file), src.join(file)).unwrap();
            }
        }
        let app = if name == "a" {
            "short.exe"
        } else {
            "much_longer_output_binary_name.exe"
        };
        let mut capture = tool();
        capture
            .current_dir(&src)
            .env("SHIKI_NOISE", name)
            .env("SHIKI_CRANELIFT_OPT_LEVEL", format!("unknown-{name}"))
            .env("TMPDIR", &src)
            .env("SHIKI_OPT_DISABLE", format!("unknown-{name}"))
            .env("SHIKI_NATIVE_OPT_ENABLE", format!("unknown-{name}"))
            .env("SHIKI_NATIVE_OPT_DISABLE", format!("unknown-{name}"))
            .env("CCC_OVERRIDE_OPTIONS", "+-this-should-never-reach-clang")
            .env("SOURCE_DATE_EPOCH", if name == "a" { "17" } else { "42" })
            .arg("capture")
            .arg(&stage)
            .arg("main.shiki")
            .arg(root.join(name))
            .arg("--name")
            .arg(app);
        if compiler {
            let mut host = library().to_owned();
            if cfg!(target_env = "msvc") {
                host.set_extension("dll.lib");
            }
            capture.arg("--compiler-host").arg(host);
        }
        ok(&mut capture);
        let output = root.join(name);
        let user = if compiler {
            let stage2 = output.join(app);
            let user = output.join("user");
            ok(tool()
                .arg("capture")
                .arg(&stage2)
                .arg(repo.join("examples/modules/main.shiki"))
                .arg(&user)
                .args(["--name", "modules.exe"]));
            let manifest: Value =
                serde_json::from_slice(&fs::read(user.join("manifest.json")).unwrap()).unwrap();
            let bridge = fs::read_to_string(user.join("artifacts/bridge.sha256")).unwrap();
            assert_eq!(manifest["toolchain"]["bridge_sha256"], bridge);
            use sha2::{Digest, Sha256};
            let hash = |path: &Path| format!("{:x}", Sha256::digest(fs::read(path).unwrap()));
            assert_eq!(bridge, hash(library()));
            let bootstrap: Value =
                serde_json::from_slice(&fs::read(output.join("manifest.json")).unwrap()).unwrap();
            assert_eq!(bootstrap["toolchain"]["bridge_sha256"], bridge);
            assert_eq!(
                bootstrap["toolchain"]["compiler_host_sha256"],
                hash(&output.join("artifacts/compiler_host.c"))
            );
            if name == "a" {
                let reference = output.join("reference");
                ok(tool()
                    .arg("capture")
                    .arg(&stage)
                    .arg(repo.join("examples/modules/main.shiki"))
                    .arg(&reference)
                    .args(["--name", "modules.exe"]));
                ok(tool()
                    .arg("compare")
                    .arg(reference)
                    .arg(&user)
                    .arg("--ignore-producer"));
                fs::write(output.join("fail.shiki"), "fn main() { let r = 1 / 0 }").unwrap();
                let failed = Command::new(&stage2)
                    .current_dir(&output)
                    .args(["run", "fail.shiki"])
                    .output()
                    .unwrap();
                assert!(!failed.status.success());
                assert!(
                    String::from_utf8_lossy(&failed.stderr).contains("SHK-R002"),
                    "{failed:?}"
                );
            }
            user
        } else {
            output.clone()
        };
        let executable = user.join(if compiler { "modules.exe" } else { app });
        for file in [&executable, &user.join("artifacts/program.o")] {
            let bytes = fs::read(file).unwrap();
            let object = object::File::parse(bytes.as_slice()).unwrap();
            for symbol in object.symbols().chain(object.dynamic_symbols()) {
                let name = symbol.name().unwrap_or("");
                assert!(
                    !name.contains("shiki_host_") && !name.contains("shiki_emit_"),
                    "{name}"
                );
            }
        }
        if compiler {
            for entry in fs::read_dir(&output).unwrap() {
                let path = entry.unwrap().path();
                assert!(
                    !path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(".shiki"),
                    "leaked staging directory {path:?}"
                );
            }
        }
        assert_eq!(ok(&mut Command::new(executable)), b"25\n");
    }
    let report = compare(root, true);
    assert_eq!(report["ok"], true);
    println!("{report}");
    let manifest = root.join("b/manifest.json");
    let original = fs::read(&manifest).unwrap();
    let mut altered: Value = serde_json::from_slice(&original).unwrap();
    altered["producer"]["compiler_sha256"] = "other".into();
    fs::write(&manifest, serde_json::to_vec(&altered).unwrap()).unwrap();
    assert_eq!(compare(root, false)["stage"], "producer");
    ok(tool()
        .current_dir(root)
        .args(["compare", "a", "b", "--ignore-producer"]));
    altered["toolchain"]["abi"] = 0.into();
    fs::write(&manifest, serde_json::to_vec(&altered).unwrap()).unwrap();
    assert_eq!(compare(root, false)["stage"], "toolchain");
    fs::write(manifest, original).unwrap();
    let exe = root.join("b/much_longer_output_binary_name.exe");
    let bytes = fs::read(&exe).unwrap();
    fs::write(&exe, &bytes[..bytes.len() - 1]).unwrap();
    let eof = compare(root, false);
    assert_eq!(eof["right"]["byte"], "EOF");
    assert_eq!(eof["offset"], bytes.len() - 1);
    fs::write(exe, bytes).unwrap();
    // Leave later faults in place to verify precedence.
    for (file, stage) in [
        ("much_longer_output_binary_name.exe", "link"),
        ("artifacts/runtime.o", "runtime-object"),
        ("artifacts/program.o", "object"),
        ("artifacts/core.json", "ir"),
        ("artifacts/core.txt", "ir"),
    ] {
        let path = root.join("b").join(file);
        let mut bytes = fs::read(&path).unwrap();
        bytes[17] ^= 1;
        fs::write(path, bytes).unwrap();
        let diff = compare(root, false);
        assert_eq!(diff["stage"], stage);
        assert_eq!(diff["offset"], 17);
        assert_ne!(diff["left"]["byte"], diff["right"]["byte"]);
    }
}

#[test]
fn runtime_has_no_ambient_macros() {
    for entry in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../shiki-rt/c")).unwrap()
    {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "c" || ext == "h") {
            let source = fs::read_to_string(&path).unwrap();
            for token in ["__DATE__", "__TIME__", "__FILE__", "__TIMESTAMP__"] {
                assert!(
                    !source.contains(token),
                    "{} contains {token}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn ordered_collections_and_profile_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("main.shiki");
    let exe = dir.path().join("main.exe");
    let stage = stage1(dir.path());
    fs::write(
        &source,
        r#"fn main() effects { Console } {
      let mut map: Map[String, Int] = Map.new()
      map = map.insert("z", 1).insert("a", 2)
      let mut keys: Set[String] = Set.new()
      keys = keys.insert("z").insert("a")
      for key in keys { println(map.get(key).unwrap()) }
      for (i, x) in [1, 2].iter().enumerate() { println(x + i) }
      println('式'.to_int())
    }"#,
    )
    .unwrap();
    ok(Command::new(&stage)
        .args(["build", "--target", "native"])
        .arg(&source)
        .arg("-o")
        .arg(&exe));
    assert_eq!(ok(&mut Command::new(&exe)), b"2\n1\n1\n3\n24335\n");
    fs::write(
        &source,
        r#"async fn get() -> Int effects { Async } { 25 }
async fn main() effects { Async, Console } { let pending = get()
println(await pending) }"#,
    )
    .unwrap();
    for flags in [
        vec![],
        vec!["--profile", "compiler-bootstrap"],
        vec!["--compiler-host", "main.shiki"],
        vec![
            "--profile",
            "compiler-bootstrap",
            "--compiler-host",
            "main.shiki",
        ],
    ] {
        let output = Command::new(&stage)
            .current_dir(dir.path())
            .args(["build", "main.shiki", "--emit", "core"])
            .args(&flags)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(if flags.is_empty() {
                "SHK-E002"
            } else {
                "SHK-B001"
            }),
            "{output:?}"
        );
    }
}

#[test]
fn persistent_ordered_collections() {
    let dir = tempfile::tempdir().unwrap();
    let stage = stage1(dir.path());
    let exe = dir.path().join("tree.exe");
    for name in ["ordered", "persistent"] {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/wasmgc/{name}.shiki"));
        let reference = ok(Command::new(env!("CARGO_BIN_EXE_shiki"))
            .arg("run")
            .arg(&source));
        ok(Command::new(&stage)
            .args(["build", "--target", "native"])
            .arg(&source)
            .arg("-o")
            .arg(&exe));
        assert_eq!(ok(&mut Command::new(&exe)), reference);
    }
}

#[test]
fn persistent_tree_depth() {
    let dir = tempfile::tempdir().unwrap();
    let stage = stage1(dir.path());
    let exe = dir.path().join("tree.exe");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/wasmgc/tree_depth.shiki");
    ok(Command::new(stage)
        .args(["build", "--target", "native"])
        .arg(source)
        .arg("-o")
        .arg(&exe));
    let out = Command::new(exe).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(out.stdout, b"1000\n");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("tree_depth.shiki:8:13: error[SHK-R005]"),
        "{out:?}"
    );
}

// The compiler host must serialize *compiles*, not just publication. A hit
// must still materialize both artifacts, including in a new capture directory.
#[cfg(unix)]
#[test]
fn concurrent_runtime_cache() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let stage = stage1(root);
    let driver = root.join("driver");
    let cache = root.join("cache");
    let wrapper = r#"#!/bin/sh
if [ "$1" = "-std=c99" ]; then echo "$@" >> "$0.log"; fi
exec cc "$@"
"#;
    fs::write(&driver, wrapper).unwrap();
    fs::set_permissions(&driver, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        root.join("app.shiki"),
        "fn main() effects { Console } { println(42) }",
    )
    .unwrap();
    let build = |index: usize| {
        let dir = root.join(format!("capture{index}"));
        let exe = root.join(format!("app{index}"));
        ok(Command::new(&stage)
            .current_dir(root)
            .env("SHIKI_CACHE_DIR", &cache)
            .args(["build", "app.shiki", "--target", "native", "--cc"])
            .arg(&driver)
            .arg("--save-temps")
            .arg(&dir)
            .arg("-o")
            .arg(&exe));
        assert_eq!(ok(&mut Command::new(exe)), b"42\n");
        [dir.join("runtime.c"), dir.join("runtime.o")].map(|path| fs::read(path).unwrap())
    };
    let captures = thread::scope(|scope| {
        let threads: Vec<_> = (0..3)
            .map(|index| scope.spawn(move || build(index)))
            .collect();
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Vec<_>>()
    });
    let calls = || fs::read_to_string(driver.with_extension("log")).unwrap();
    assert!(calls().contains("-O3"));
    assert_eq!(calls().lines().count(), 1);
    assert!(captures[0].iter().all(|b| !b.is_empty()));
    assert!(captures.iter().all(|c| c == &captures[0]));
    // Reject damaged objects, and invalidate a changed wrapper at the same path.
    let entry = fs::read_dir(cache.join("dev-rt-v1"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(entry.join("runtime.o"), b"incomplete").unwrap();
    assert_eq!(build(3), captures[0]);
    assert_eq!(calls().lines().count(), 2);
    fs::write(&driver, format!("{wrapper}# new driver\n")).unwrap();
    assert_eq!(build(4), captures[0]);
    assert_eq!(calls().lines().count(), 3);
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(build(5), captures[0]);
    assert_eq!(calls().lines().count(), 4);
}

#[test]
fn stage1_web_optimizations() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let stage = stage1(root);
    fs::write(
        root.join("app.shiki"),
        r#"import std.bench
fn id(x: Int) -> Int { x }
fn down(n: Int) -> Int { if n <= 0 { 42 } else { down(n - 1) } }
fn main() effects { Console } {
  let a = [7, 4]
  let b = 6
  let add = fn(n: Int) { n + b }
  println(bench.black_box(id(a[0]) * 6))
  println(bench.black_box("ok"))
  println(bench.black_box(true))
  println(down(4))
  println(add(36))
}"#,
    )
    .unwrap();
    for (target, file) in [
        ("js", "out.js"),
        ("wasm", "out.wasm"),
        ("wasm-gc", "out.wasm"),
    ] {
        let build = |skip: &str| {
            ok(Command::new(&stage)
                .current_dir(root)
                .env("SHIKI_OPT_DISABLE", skip)
                .args(["build", "app.shiki", "--target", target, "-o", file]));
            fs::read(root.join(file)).unwrap()
        };
        let optimized = build("");
        assert!(optimized != build("all"), "{target}");
        if target == "js" {
            assert!(
                String::from_utf8(optimized)
                    .unwrap()
                    .contains("benchSink.set(")
            );
        }
        if target == "wasm" && Command::new("wasmtime").arg("--version").output().is_err() {
            continue;
        }
        for skip in ["", "all"] {
            let out = ok(Command::new(&stage)
                .current_dir(root)
                .env("SHIKI_OPT_DISABLE", skip)
                .args(["run", "app.shiki", "--target", target]));
            assert_eq!(out, b"42\nok\ntrue\n42\n42\n", "{target} {skip}");
        }
    }
}

#[test]
fn cranelift_user_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let stage = stage1(root);
    fs::write(
        root.join("user.shiki"),
        "fn main() effects { Console } { println(42) }",
    )
    .unwrap();
    let build = |level: Option<&str>| {
        let mut cmd = Command::new(&stage);
        cmd.current_dir(root)
            .args(["build", "user.shiki", "--emit", "obj", "-o", "user.o"])
            .env_remove("SHIKI_CRANELIFT_OPT_LEVEL");
        if let Some(value) = level {
            cmd.env("SHIKI_CRANELIFT_OPT_LEVEL", value);
        }
        ok(&mut cmd);
        fs::read(root.join("user.o")).unwrap()
    };
    assert!(build(None) == build(Some("speed")));
    for level in ["none", "speed_and_size"] {
        assert!(!build(Some(level)).is_empty());
    }
    let failed = Command::new(&stage)
        .current_dir(root)
        .args(["build", "user.shiki", "--emit", "obj", "-o", "user.o"])
        .env("SHIKI_CRANELIFT_OPT_LEVEL", "invalid")
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("SHIKI_CRANELIFT_OPT_LEVEL"));
}
