//! ADR 0309. Build once with the bootstrap profile and exercise the resulting
//! native Stage 2, including its dynamically linked compiler host.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

const RUST: &str = env!("CARGO_BIN_EXE_shiki");

fn success(output: Output) -> Output {
    assert!(output.status.success(), "{output:?}");
    output
}
fn session(exe: &Path) -> Vec<Value> {
    let mut child = Command::new(exe)
        .args(["lsp", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for mut msg in [
        json!({"method":"initialize","id":1,"params":{"capabilities":{}}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":"file:///std-test.shiki","languageId":"shiki","version":1,
            "text":"import std.math\nfn main() { assert math.pi() > 3.0 }"
        }}}),
        json!({"method":"shutdown","id":2,"params":null}),
        json!({"method":"exit"}),
    ] {
        msg["jsonrpc"] = json!("2.0");
        let body = msg.to_string();
        write!(input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    }
    drop(input);
    let output = success(child.wait_with_output().unwrap());
    let mut data = std::str::from_utf8(&output.stdout).unwrap();
    let mut ids = vec![];
    let mut published = false;
    while !data.is_empty() {
        let (header, rest) = data.split_once("\r\n\r\n").unwrap();
        let (body, next) = rest.split_at(header.split_once(": ").unwrap().1.parse().unwrap());
        let reply: Value = serde_json::from_str(body).unwrap();
        if reply["method"] == "textDocument/publishDiagnostics" {
            assert_eq!(reply["params"]["diagnostics"], json!([]));
            published = true;
        } else {
            assert!(reply.get("result").is_some(), "{reply}");
            ids.push(reply["id"].clone());
        }
        data = next;
    }
    assert!(published);
    ids
}

fn dispatch_regressions(dir: &Path, stage: &Path) {
    let cli = |args: &[&str]| {
        let mut c = Command::new(RUST);
        c.current_dir(dir)
            .env_remove("SHIKI_PIPELINE_TRACE")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .env_remove("SHIKI_FRONTEND")
            .env("SHIKI_STAGE2_BIN", stage)
            .env("SHIKI_TEST_CACHE", dir.join("cache"))
            .args(args);
        c
    };
    for args in [&["run", "--bogus"][..], &["run", "--policy"]] {
        assert_eq!(cli(args).output().unwrap().status.code(), Some(2));
    }
    let missing = cli(&["check", "missing.shiki", "--format=json"])
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(serde_json::from_slice::<Value>(&missing.stderr).unwrap()["code"].is_string());
    let source = dir.join("probe.shiki");
    let build = || {
        let out = success(
            cli(&[
                "build",
                "probe.shiki",
                "--target",
                "native",
                "-o",
                "probe.exe",
            ])
            .output()
            .unwrap(),
        );
        assert!(
            !String::from_utf8_lossy(&out.stdout)
                .lines()
                .any(|line| line == "once"),
            "{out:?}"
        );
        Command::new(dir.join("probe.exe"))
    };
    let run = || cli(&["run", "probe.shiki", "--target", "native"]);
    for (ty, value) in [
        ("Result[Unit, String]", "Err(\"boom\")"),
        ("Option[Unit]", "None"),
    ] {
        fs::write(
            &source,
            format!("fn main() -> {ty} effects {{ Console }} {{ println(\"once\"); {value} }}"),
        )
        .unwrap();
        let standalone = Command::new(stage)
            .current_dir(dir)
            .args(["run", "probe.shiki", "--target", "native"])
            .output()
            .unwrap();
        assert!(
            !standalone.status.success()
                && standalone.stdout.is_empty()
                && String::from_utf8_lossy(&standalone.stderr)
                    .contains("SHK-B001 unsupported Core main result"),
            "{standalone:?}"
        );
        for mut command in [run(), build()] {
            command.env_remove("SHIKI_DIAGNOSTIC_FORMAT");
            for json in [false, true] {
                if json {
                    command.arg("--format=json");
                }
                let out = command.output().unwrap();
                assert_eq!(out.status.code(), Some(1), "{out:?}");
                assert_eq!(out.stdout, b"once\n", "{out:?}");
                if json {
                    assert_eq!(
                        serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
                        "SHK-R011"
                    );
                } else {
                    assert!(
                        String::from_utf8_lossy(&out.stderr).contains("SHK-R011"),
                        "{out:?}"
                    );
                }
            }
        }
    }
    fs::write(
        &source,
        "fn main() effects { Console } { println(1.5 + 2.5) }",
    )
    .unwrap();
    for mut command in [run(), build()] {
        assert_eq!(success(command.output().unwrap()).stdout, b"4\n");
    }
    fs::write(&source, "@test fn floats() { assert 1.5 + 2.5 == 4.0 }").unwrap();
    let floats = success(cli(&["test", "probe.shiki"]).output().unwrap());
    assert!(
        String::from_utf8_lossy(&floats.stderr).contains("1 test(s) passed"),
        "{floats:?}"
    );
    fs::write(
        &source,
        "fn f() { let a: Int = false }\nfn g() { assert 7 }",
    )
    .unwrap();
    let all = cli(&["check", "probe.shiki", "--all"]).output().unwrap();
    assert_eq!(all.status.code(), Some(1), "{all:?}");
    assert_eq!(
        String::from_utf8_lossy(&all.stderr)
            .matches("SHK-T001")
            .count(),
        2,
        "{all:?}"
    );
    for (body, code) in [
        (
            "async fn main() effects { Async, Console } { println(\"once\")\n await Cli.exit(7) }",
            7,
        ),
        (
            "fn main() effects { Console } { println(\"once\")\n assert false }",
            1,
        ),
    ] {
        fs::write(&source, body).unwrap();
        let out = cli(&["run", "probe.shiki", "--target=native"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        assert_eq!(out.stdout, b"once\n", "{out:?}");
    }
    fs::write(
        &source,
        "@test(snapshot)\nfn report() -> String { \"sample\" }",
    )
    .unwrap();
    let standalone = Command::new(stage)
        .current_dir(dir)
        .args(["test", "probe.shiki"])
        .output()
        .unwrap();
    assert!(
        !standalone.status.success()
            && String::from_utf8_lossy(&standalone.stderr).contains("SHK-B001 unsupported test"),
        "{standalone:?}"
    );
    let test = || cli(&["test", "probe.shiki"]).output().unwrap();
    success(cli(&["test", "probe.shiki", "-u"]).output().unwrap());
    success(test());
    fs::write(
        &source,
        "@test(snapshot)\nfn report() -> String { \"changed\" }",
    )
    .unwrap();
    let out = test();
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("snapshot"),
        "{out:?}"
    );
    success(cli(&["test", "probe.shiki", "-u"]).output().unwrap());
    success(test());
    fs::write(
        &source,
        "@before_each\nfn setup() -> Int { 42 }\n@test\nfn answer(n: Int) { assert n == 42 }",
    )
    .unwrap();
    success(test());
    fs::write(&source, "@test\nfn slow() { while true {} }").unwrap();
    for args in [
        &["test", "probe.shiki", "--timeout-ms=50"][..],
        &["test", "probe.shiki"],
    ] {
        let out = cli(args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && (err.contains("timed out") || err.contains("timeout")),
            "{out:?}"
        );
    }
    fs::write(&source, "fn main() {}").unwrap();
    let failed = cli(&[
        "run",
        "probe.shiki",
        "--target=native",
        "--cc",
        "./missing-compiler",
    ])
    .output()
    .unwrap();
    assert!(!failed.status.success());
    assert!(
        !fs::read_dir(dir).unwrap().flatten().any(|e| e
            .file_name()
            .to_string_lossy()
            .starts_with(".shiki")
            && e.path().is_dir())
    );
    if Command::new("rustc")
        .args(["--print", "target-libdir", "--target", "wasm32-wasip1"])
        .output()
        .is_ok_and(|o| Path::new(String::from_utf8_lossy(&o.stdout).trim()).is_dir())
    {
        success(cli(&["build", "probe.shiki"]).output().unwrap());
        assert!(
            fs::read(dir.join("probe.wasm"))
                .unwrap()
                .starts_with(b"\0asm")
        );
    }
    #[cfg(unix)]
    streaming_native_child(dir, stage);
}

#[cfg(unix)]
fn streaming_native_child(dir: &Path, stage: &Path) {
    use std::os::unix::fs::PermissionsExt;
    // A deterministic linker fixture lets a synchronous Stage 2 program wait
    // for stdin without requesting the host's async backend.
    let cc = dir.join("fixture-cc");
    fs::write(
        &cc,
        r#"#!/bin/sh
if [ "$1" = program.o ]; then
  cat >program.exe <<'APP'
#!/bin/sh
echo ready
read line
exit 7
APP
  chmod +x program.exe
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).unwrap();
    // A buffered runner cannot return the marker before the child consumes EOF.
    let mut child = Command::new(RUST)
        .current_dir(dir)
        .env("SHIKI_STAGE2_BIN", stage)
        .args(["run", "probe.shiki", "--target", "native", "--cc"])
        .arg(cc)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = [0; 6];
        if stdout.read_exact(&mut buf).is_ok() {
            let _ = tx.send(buf);
        }
    });
    let marker = rx.recv_timeout(std::time::Duration::from_secs(30));
    drop(child.stdin.take());
    let status = child.wait().unwrap();
    assert_eq!(marker.unwrap(), *b"ready\n");
    assert_eq!(status.code(), Some(7));
}

#[test]
fn unified_cli() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let s1 = dir.join("stage1.exe");
    stage1::build(&s1);
    let rust = Path::new(RUST);
    let host = rust.parent().unwrap().join(if cfg!(target_os = "macos") {
        "libshiki_compiler.dylib"
    } else if cfg!(windows) {
        "shiki_compiler.dll.lib"
    } else {
        "libshiki_compiler.so"
    });
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let stage = dir.join("stage2/app.exe");
    success(
        Command::new(if cfg!(windows) { "python" } else { "python3" })
            .current_dir(root)
            .args(["scripts/selfhost_determinism.py", "capture"])
            .arg(s1)
            .arg("compiler/main.shiki")
            .arg(stage.parent().unwrap())
            .arg("--compiler-host")
            .arg(host)
            .output()
            .unwrap(),
    );
    dispatch_regressions(&dir, &stage);
    let run = |exe: &Path, args: &[&str]| {
        Command::new(exe)
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap()
    };
    let pair = |args: &[&str], code: i32| {
        let a = run(rust, args);
        let b = run(&stage, args);
        assert_eq!(a.status.code(), Some(code), "Rust {args:?}: {a:?}");
        assert_eq!(b.status.code(), Some(code), "Stage 2 {args:?}: {b:?}");
        (a, b)
    };
    let same = |args: &[&str], code| {
        let (a, b) = pair(args, code);
        assert_eq!(a.stdout, b.stdout, "{args:?}: {a:?} {b:?}");
        assert_eq!(a.stderr, b.stderr, "{args:?}: {a:?} {b:?}");
    };
    let expected = format!("shiki {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-V"] {
        let (default_cli, standalone) = pair(&[flag], 0);
        let primary = success(
            Command::new(rust)
                .env_remove("SHIKI_FRONTEND")
                .env("SHIKI_STAGE2_BIN", &stage)
                .arg(flag)
                .output()
                .unwrap(),
        );
        let seed = success(run(rust, &["--frontend", "stage0", flag]));
        for output in [default_cli, primary, standalone, seed] {
            assert_eq!(output.stdout, expected.as_bytes());
            assert!(output.stderr.is_empty(), "{output:?}");
        }
    }
    pair(&["--help"], 0);
    same(&["build", "main.shiki", "--target", "jit"], 2);
    let main = dir.join("main.shiki");
    fs::write(&main, "fn main() effects { Console } { println(42) }\n").unwrap();
    fs::write(dir.join("net.json"), r#"{"network":["127.0.0.1:80"]}"#).unwrap();
    fs::write(dir.join("env.json"), r#"{"environment":["HOME"]}"#).unwrap();
    for (target, path) in [("native", "net.json"), ("wasm", "net.json")] {
        let (a, b) = pair(
            &[
                "run",
                "main.shiki",
                "--target",
                target,
                "--policy",
                path,
                "--format=json",
            ],
            1,
        );
        for output in [a, b] {
            assert_eq!(
                serde_json::from_slice::<Value>(&output.stderr).unwrap()["code"],
                "SHK-I005"
            );
        }
    }
    for args in [
        &["test", "main.shiki", "--format"][..],
        &["bench", "main.shiki", "--format", "xml"],
        &["build", "main.shiki", "--emit", "bogus"],
        &["run", "main.shiki", "-o", "x"],
        &["check", "main.shiki", "--target", "js"],
        &["run", "main.shiki", "--target", "jit", "--", "a"],
        &[
            "run",
            "main.shiki",
            "--target",
            "jit",
            "--policy",
            "net.json",
        ],
        &[
            "run",
            "main.shiki",
            "--target",
            "wasm-gc",
            "--policy",
            "net.json",
        ],
        &["test", "main.shiki", "--policy", "net.json"],
    ] {
        pair(args, 2);
    }
    success(run(
        &stage,
        &[
            "build",
            "main.shiki",
            "--target",
            "wasm",
            "--policy",
            "env.json",
            "-o",
            "env.wasm",
        ],
    ));
    assert!(dir.join("env.wasm").is_file());
    for action in ["check", "build", "test", "run", "bench", "prove"] {
        for help in ["-h", "--help"] {
            assert!(!pair(&[action, help], 0).1.stdout.is_empty());
        }
    }
    same(&["check", "main.shiki"], 0);
    for target in ["native", "jit", "js", "wasm-gc", "wasm"] {
        if target == "wasm"
            && (!Command::new("wasmtime")
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
                || !Command::new("rustc")
                    .args(["--print", "target-libdir", "--target", "wasm32-wasip1"])
                    .output()
                    .is_ok_and(|o| Path::new(String::from_utf8_lossy(&o.stdout).trim()).is_dir()))
        {
            continue;
        }
        same(&["run", "main.shiki", "--target", target], 0);
        fs::write(&main, "fn main() effects { Console } { println(1 / 0) }").unwrap();
        same(
            &["run", "main.shiki", "--target", target, "--format=json"],
            1,
        );
        fs::write(&main, "fn main() effects { Console } { println(42) }\n").unwrap();
        if target == "jit" {
            continue;
        }
        let name = match target {
            "native" => "out.exe",
            "js" => "out.js",
            _ => "out.wasm",
        };
        let mut reference = None;
        for exe in [rust, &stage] {
            success(run(
                exe,
                &["build", "main.shiki", "--target", target, "-o", name],
            ));
            let bytes = fs::read(dir.join(name)).unwrap();
            if target == "js" {
                assert!(bytes.ends_with(b"//# sourceMappingURL=out.js.map\n"));
                let map: Value =
                    serde_json::from_slice(&fs::read(dir.join("out.js.map")).unwrap()).unwrap();
                assert_eq!(map["version"], 3);
                assert_eq!(map["file"], name);
                if let Some((expected, mapping)) = reference.take() {
                    assert!(bytes == expected, "ESM differs");
                    assert_eq!(map, mapping);
                } else {
                    reference = Some((bytes, map));
                }
                fs::remove_file(dir.join("out.js.map")).unwrap();
            } else if target == "native" {
                assert_eq!(success(run(&dir.join(name), &[])).stdout, b"42\n");
            } else {
                assert!(bytes.starts_with(b"\0asm"));
            }
            fs::remove_file(dir.join(name)).unwrap();
        }
    }
    fs::write(&main, "fn main() { let s = \"日本😀\"; let a: Int = true }").unwrap();
    for action in ["check", "build", "run", "prove"] {
        same(&[action, "main.shiki", "--format=json"], 1);
    }
    fs::write(&main, "fn main() {}").unwrap();
    fs::write(dir.join("invalid.json"), "{").unwrap();
    for action in ["check", "run"] {
        let (_, out) = pair(
            &[
                action,
                "main.shiki",
                "--policy",
                "invalid.json",
                "--format=json",
            ],
            1,
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
            "SHK-I005"
        );
    }
    for text in [
        "fn main( {",
        "fn main() {\rlet a: Int = true\r}",
        "fn main() { missing() }",
    ] {
        fs::write(&main, text).unwrap();
        for action in ["test", "bench"] {
            let (a, b) = if action == "test" {
                pair(&[action, "main.shiki", "--format", "json"], 1)
            } else {
                pair(&[action, "main.shiki", "--format=json"], 1)
            };
            let reference: Value = serde_json::from_slice(&a.stderr).unwrap();
            let got: Value = serde_json::from_slice(&b.stderr).unwrap();
            assert_eq!(got["schemaVersion"], 1);
            assert_eq!(got["code"], reference["code"]);
            assert_eq!(got["line"], reference["line"]);
        }
    }
    fs::write(&main,"import std.math\nimport std.proof.int\nimport std.proof.array\nfn main() { assert math.pi() > 3.0 }").unwrap();
    same(&["check", "main.shiki"], 0);
    fs::write(
        &main,
        "import std.math\nimport std.bench\nfn main() effects { Console } { println(bench.black_box(42)) }",
    )
    .unwrap();
    pair(
        &["build", "main.shiki", "--target", "js", "-o", "math.js"],
        0,
    );
    same(&["run", "main.shiki", "--target", "native"], 0);
    fs::write(&main,"import std.math\nimport std.bench\nfn main() {}\n@test fn works() { assert bench.black_box(42) == 42 }\n@bench fn speed() { let n = bench.black_box(2) }").unwrap();
    pair(&["test", "main.shiki"], 0);
    pair(&["bench", "main.shiki", "--iterations", "1"], 0);
    fs::write(&main,"import helper\nfn main() { assert helper.x() == 1 }\n@test fn works() {}\n@bench fn speed() {}\n").unwrap();
    fs::write(
        dir.join("helper.shiki"),
        "module helper\npub fn x() -> Int { 1 }\n",
    )
    .unwrap();
    same(&["check", "main.shiki"], 0);
    pair(&["test", "main.shiki"], 0);
    pair(
        &["bench", "main.shiki", "--iterations", "1", "--warmup", "0"],
        0,
    );
    success(run(rust, &["fmt", "main.shiki"]));
    pair(&["fmt", "--check", "main.shiki"], 0);
    for exe in [rust, &stage] {
        assert_eq!(session(exe), vec![json!(1), json!(2)]);
    }
    for name in ["app", "dep", "leaf"] {
        fs::create_dir_all(dir.join(name).join("src")).unwrap();
        let deps = match name {
            "app" => "dep = { path = \"../dep\" }",
            "dep" => "leaf = { path = \"../leaf\" }",
            _ => "",
        };
        fs::write(dir.join(name).join("shiki.toml"),format!("[package]\nname=\"{name}\"\nversion=\"0.1.0\"\nedition=\"2026\"\n[dependencies]\n{deps}\n")).unwrap();
    }
    fs::write(
        dir.join("app/src/main.shiki"),
        "import dep\nfn main() effects { Console } { println(dep.x()) }",
    )
    .unwrap();
    fs::write(
        dir.join("app/src/cases.shiki"),
        "module cases\nimport dep\n@test fn linked() { assert dep.x() == 7 }",
    )
    .unwrap();
    fs::write(
        dir.join("dep/src/lib.shiki"),
        "import leaf\npub fn x() -> Int { leaf.y() }",
    )
    .unwrap();
    fs::write(dir.join("leaf/src/lib.shiki"), "pub fn y() -> Int { 7 }").unwrap();
    fs::create_dir_all(dir.join("leaf/src/a/b")).unwrap();
    fs::write(
        dir.join("leaf/src/a/b.shiki"),
        "module a.b\npub fn y()->Int { 7 }",
    )
    .unwrap();
    fs::write(
        dir.join("leaf/src/util.shiki"),
        "module util\npub fn y()->Int { 0 }",
    )
    .unwrap();
    fs::write(dir.join("dep/src/lib.shiki"),"import leaf.a.b\nimport leaf.util\nimport leaf\npub fn x()->Int { b.y()+util.y()+leaf.y()-7 }").unwrap();
    same(&["check", "app/src/main.shiki"], 0);
    fs::write(
        dir.join("leaf/src/util.shiki"),
        "module wrong\npub fn y()->Int { 0 }",
    )
    .unwrap();
    pair(&["check", "app"], 1);
    fs::write(
        dir.join("leaf/src/util.shiki"),
        "module util\npub fn y()->Int { 0 }",
    )
    .unwrap();
    fs::write(
        dir.join("app/src/unused.shiki"),
        "fn broken() { missing() }",
    )
    .unwrap();
    pair(&["check", "app"], 1);
    fs::remove_file(dir.join("app/src/unused.shiki")).unwrap();
    for exe in [rust, &stage] {
        success(
            Command::new(exe)
                .current_dir(dir.join("app"))
                .arg("test")
                .output()
                .unwrap(),
        );
        for (path, target, ext) in [
            ("app", "js", ".js"),
            (
                if exe == rust { "app" } else { "app/shiki.toml" },
                "wasm-gc",
                ".wasm",
            ),
            ("app", "native", std::env::consts::EXE_SUFFIX),
        ] {
            success(run(exe, &["build", path, "--target", target]));
            assert!(
                dir.join(format!("app/target/main{ext}")).is_file(),
                "{exe:?} {target}"
            );
            if target == "js" {
                assert!(dir.join("app/target/main.js.map").is_file());
            }
            assert!(!dir.join(format!("app/src/main{ext}")).exists());
            fs::remove_dir_all(dir.join("app/target")).unwrap();
        }
    }
    success(
        Command::new(rust)
            .current_dir(dir.join("app"))
            .arg("lock")
            .output()
            .unwrap(),
    );
    same(&["check", "app", "--locked"], 0);
    pair(&["test", "app", "--locked"], 0);
    assert_eq!(
        success(run(&stage, &["run", "app/shiki.toml", "--locked"])).stdout,
        b"7\n"
    );
    // Stage 2 also supports mod.shiki in the locked source snapshot.
    fs::rename(
        dir.join("leaf/src/a/b.shiki"),
        dir.join("leaf/src/a/b/mod.shiki"),
    )
    .unwrap();
    success(
        Command::new(rust)
            .current_dir(dir.join("app"))
            .arg("lock")
            .output()
            .unwrap(),
    );
    success(run(&stage, &["check", "app", "--locked"]));
    fs::write(dir.join("leaf/src/lib.shiki"), "pub fn y() -> Int { 9 }").unwrap();
    pair(&["check", "app", "--locked"], 1);
    for exe in [rust, &stage] {
        let out = Command::new(exe)
            .env("SHIKI_BENCH_DRIVER", rust)
            .current_dir(&dir)
            .args(["bench", "app", "--target", "js", "--locked"])
            .output()
            .unwrap();
        // The companion currently rejects --locked. Dropping it would
        // silently refresh the lock and run a different benchmark.
        assert_eq!(out.status.code(), Some(2), "{out:?}");
    }
    fs::remove_file(dir.join("app/shiki.lock")).unwrap();
    pair(&["check", "app", "--locked"], 1);
    let leaf = dir.join("leaf/shiki.toml");
    let manifest = fs::read_to_string(&leaf).unwrap();
    fs::write(&leaf, format!("{manifest}app = {{ path = \"../app\" }}\n")).unwrap();
    pair(&["check", "app"], 1);
    fs::write(&leaf, "[package").unwrap();
    pair(&["check", "app"], 1);
    if Command::new("z3").arg("-version").output().is_ok() {
        fs::write(&main,"import std.math\nfn helper(x:Int)->Int\nrequires x<Int.MAX\nensures result>x\n{x+1}\nfn caller(x:Int)->Int\nrequires x<Int.MAX\nensures result>x\n{helper(x)}").unwrap();
        let report = |exe: &Path, args: &[&str]| {
            serde_json::from_slice::<Value>(&success(run(exe, args)).stdout).unwrap()
        };
        let all = report(rust, &["prove", "main.shiki", "--format=json"]);
        let one = report(
            &stage,
            &["prove", "main.shiki", "--format=json", "--filter", "caller"],
        );
        let caller = all["functions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["function"] == "@::caller")
            .unwrap();
        assert_eq!(one["functions"], json!([caller]));
        assert_eq!(one["status"], "verified");
        for (body, code) in [("x+1", 0), ("x", 1)] {
            fs::write(
                &main,
                format!("fn inc(x:Int)->Int\nrequires x<Int.MAX\nensures result>x\n{{{body}}}"),
            )
            .unwrap();
            same(&["prove", "main.shiki"], code);
            same(&["prove", "main.shiki", "--format", "json"], code);
        }
    }
}
