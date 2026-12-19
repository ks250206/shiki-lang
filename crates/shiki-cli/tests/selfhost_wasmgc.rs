//! ADR 0311. Exercise packaged frontend dispatch and the standalone guest.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{fs, path::Path, process::Command};

#[test]
fn direct_preview1() {
    if Command::new("wasmtime").arg("--version").output().is_err() {
        eprintln!("Wasmtime unavailable");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let seed = dir.join("seed.exe");
    stage1::build(&seed);
    let cli = Path::new(env!("CARGO_BIN_EXE_shiki"));
    let lib = cli.parent().unwrap().join(if cfg!(target_os = "macos") {
        "libshiki_compiler.dylib"
    } else if cfg!(windows) {
        "shiki_compiler.dll.lib"
    } else {
        "libshiki_compiler.so"
    });
    let stage = dir.join("stage/app.exe");
    assert!(
        Command::new(if cfg!(windows) { "python" } else { "python3" })
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .args(["scripts/selfhost_determinism.py", "capture"])
            .arg(seed)
            .arg("compiler/main.shiki")
            .arg(stage.parent().unwrap())
            .arg("--compiler-host")
            .arg(lib)
            .status()
            .unwrap()
            .success()
    );
    let run = |action: &str, json: bool| {
        let mut c = Command::new(cli);
        c.current_dir(&dir)
            .env("SHIKI_STAGE2_BIN", &stage)
            .env("RUSTC", "/nonexistent/rustc")
            .env("CARGO", "/nonexistent/cargo")
            .args([action, "main.shiki", "--target", "wasm"]);
        if action == "build" {
            c.args(["-o", "guest.wasm"]);
        }
        if json {
            c.arg("--format=json");
        }
        c.output().unwrap()
    };
    let check = |src: &str, expected: &str, status: i32, json: bool| {
        fs::write(dir.join("main.shiki"), src).unwrap();
        let build = || {
            let out = run("build", false);
            assert!(out.status.success(), "{out:?}");
            let bytes = fs::read(dir.join("guest.wasm")).unwrap();
            assert!(bytes.starts_with(b"\0asm"));
            assert!(bytes.windows(22).any(|s| s == b"wasi_snapshot_preview1"));
            assert!(!bytes.windows(10).any(|s| s == b"shiki:host"));
            bytes
        };
        let first = build();
        assert!(first == build());
        let mut guest = Command::new("wasmtime");
        guest
            .current_dir(&dir)
            .args(["run", "-W", "gc=y,function-references=y,exceptions=y"]);
        if json {
            guest.arg("--env=SHIKI_DIAGNOSTIC_FORMAT=json");
        }
        let direct = guest.arg("guest.wasm").output().unwrap();
        let via = run("run", json);
        for out in [&direct, &via] {
            assert_eq!(
                out.status.code(),
                Some(status),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(out.stdout, expected.as_bytes());
        }
        assert_eq!(direct.stderr, via.stderr);
        if json {
            let d: serde_json::Value = serde_json::from_slice(&via.stderr).unwrap();
            assert_eq!(d["code"], "SHK-R002");
            assert_eq!(d["line"], 2);
        }
        String::from_utf8(via.stderr).unwrap()
    };
    check(
        r#"trait Val { fn val(self: Self) -> Int }
struct V { x: Int }
impl Val for V { fn val(self: Self) -> Int { self.x } }
fn get(v: dyn Val) -> Int { v.val() }
fn id[T](x: T) -> T { x }
fn fact(x: Int) -> Int { if x == 0 { 1 } else { x * fact(x - 1) } }
fn main() effects { Console } {
  let k = 18
  let add = fn(x: Int) { x + k }
  println(get(V { x: add(id(fact(4))) }))
  println("雪🌍")
  println(2.25.sqrt())
  println(0.0.sin())
  println(2.0.pow(3.0))
  println((1.0.exp().ln() - 1.0).abs() < 0.000000001)
  println((1.0.atan2(1.0) - 0.7853981633974483).abs() < 0.000000001)
  println((0.5.sin() / 0.5.cos() - 0.5.tan()).abs() < 0.000000001)
}"#,
        "42\n雪🌍\n1.5\n0\n8\ntrue\ntrue\ntrue\n",
        0,
        false,
    );
    check(
        r#"fn main() effects { Console } {
  let m: Map[String, Int] = Map.new()
  let s: Set[Int] = Set.new()
  println(s.insert(7).contains(m.insert("x", 7).get("x").unwrap()))
}"#,
        "true\n",
        0,
        false,
    );
    check(
        r#"fn main() effects { Console } {
  let mut s = "x"
  for _ in 0..<17 { s = s + s }
  print(s)
}"#,
        &"x".repeat(131072),
        0,
        false,
    );
    for (source, message) in [
        ("fn main() { assert false }", "SHK-R003 assertion failed"),
        (
            "fn main() { let n = 9223372036854775807; let x = n + 1 }",
            "SHK-R001 integer overflow",
        ),
        (
            "fn main() { let a = [1, 2]; let x = a[2] }",
            "SHK-R007 index 2 out of bounds for length 2",
        ),
        (
            r#"fn main() -> Result[Unit, String] { Err("no λ") }"#,
            "SHK-R011 no λ",
        ),
    ] {
        let diagnostic = check(source, "", 1, false);
        assert!(diagnostic.contains(message), "{diagnostic}");
    }
    check("fn main() {\n let x = 1 / 0 }", "", 1, true);
    check(
        "async fn main() effects { Async, Console } { await Cli.exit(7) }",
        "",
        7,
        false,
    );
    check(
        "async fn main() effects { Async, Process } { await Process.exit(9) }",
        "",
        9,
        false,
    );
    check(
        "struct ExitCode { code: Int }\nfn main() -> ExitCode { ExitCode { code: 8 } }",
        "",
        8,
        false,
    );
    check(
        r#"fn main() -> Result[Unit, String] { Ok(()) }"#,
        "",
        0,
        false,
    );
    check(
        r#"fn main() effects { Console } {
  println("42".to_int())
  println("-12.5e1".to_f64())
  println("not a number".to_f64())
}"#,
        "Some(42)\nSome(-125)\nNone\n",
        0,
        false,
    );
    check(
        r#"async fn main() -> Result[Unit, String] effects { Async, Console, Clock, Random, Environment } {
  println(await Random.bytes(8))
  println(await Clock.now_millis())
  println(await Clock.monotonic_nanos())
  println(await Env.get("SHIKI_WASI_UNSET"))
  Ok(())
}"#,
        "Err(\"permission denied: Random.bytes\")\nErr(\"permission denied: Clock.now_millis\")\nErr(\"permission denied: Clock.monotonic_nanos\")\nErr(\"permission denied: Env.get\")\n",
        0,
        false,
    );
    fs::create_dir(dir.join("data")).unwrap();
    fs::write(dir.join("main.shiki"), r#"async fn main() -> Result[Unit, String] effects { Async, Console, Clock, FileSystem, Environment } {
  println(await Clock.now_millis()? > 0)
  println(await Clock.monotonic_nanos()? >= 0)
  println(await Env.get("VISIBLE")?)
  println(await Env.get("HIDDEN"))
  println(await Env.get("UNSET_533")?)
  await Fs.write_text("hello", "雪")?
  println(await Fs.exists("hello")?)
  println(await Fs.read_text("hello")?)
  println((await Fs.metadata("hello")?).size)
  println(await Fs.list(".")?)
  println(await Fs.rename("hello", "other"))
  println(await Fs.read_text("../main.shiki"))
  Ok(())
}"#).unwrap();
    let policy = |action: &str, grants: &str| {
        fs::write(dir.join("grants.json"), grants).unwrap();
        Command::new(cli)
            .current_dir(&dir)
            .env("SHIKI_STAGE2_BIN", &stage)
            .env("RUSTC", "/nonexistent/rustc")
            .env("CARGO", "/nonexistent/cargo")
            .env("VISIBLE", "yes")
            .env("HIDDEN", "secret")
            .env_remove("UNSET_533")
            .args([
                action,
                "main.shiki",
                "--target",
                "wasm",
                "--policy",
                "grants.json",
                "--format=json",
            ])
            .output()
            .unwrap()
    };
    for grants in [
        r#"{"net":true}"#,
        r#"{"read_root":"missing"}"#,
        r#"{"clock":1}"#,
    ] {
        let invalid = policy("build", grants);
        assert!(!invalid.status.success());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&invalid.stderr).unwrap()["code"],
            "SHK-I005"
        );
    }
    let granted = policy(
        "run",
        r#"{"files":{"root":"data","allow":["read","create"]},"environment":["VISIBLE","UNSET_533"],"clock":true}"#,
    );
    assert!(granted.status.success(), "{granted:?}");
    assert_eq!(
        String::from_utf8(granted.stdout).unwrap(),
        "true\ntrue\nSome(\"yes\")\nErr(\"permission denied: Env.get\")\nNone\ntrue\n雪\n3\n[\"hello\"]\nErr(\"permission denied: Fs.rename\")\nErr(\"file operation failed: Fs.read_text\")\n"
    );
    assert_eq!(fs::read_to_string(dir.join("data/hello")).unwrap(), "雪");
    fs::write(
        dir.join("main.shiki"),
        r#"async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console } {
  println(await Fs.write_text("hello", "overwrite"))
  println(await Fs.read_text("hello"))
  await Fs.rename("hello", "renamed")?
  Ok(())
}"#,
    )
    .unwrap();
    let modified = policy("run", r#"{"modify_root":"data"}"#);
    assert!(modified.status.success(), "{modified:?}");
    assert_eq!(
        modified.stdout,
        b"Err(\"permission denied: Fs.write_text\")\nErr(\"permission denied: Fs.read_text\")\n"
    );
    assert_eq!(fs::read_to_string(dir.join("data/renamed")).unwrap(), "雪");
    fs::write(dir.join("grants.json"), r#"{"random":true}"#).unwrap();
    fs::write(
        dir.join("main.shiki"),
        r#"async fn main() -> Result[Unit, String] effects { Async, Console, Random } {
  println((await Random.bytes(8)?).len())
  println(await Random.bytes(65537))
  Ok(())
}"#,
    )
    .unwrap();
    let granted = Command::new(cli)
        .current_dir(&dir)
        .env("SHIKI_STAGE2_BIN", &stage)
        .env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo")
        .args([
            "run",
            "main.shiki",
            "--target",
            "wasm",
            "--policy",
            "grants.json",
        ])
        .output()
        .unwrap();
    assert!(granted.status.success(), "{granted:?}");
    assert_eq!(
        granted.stdout,
        b"8\nErr(\"expected a random byte count of 0..65536\")\n"
    );
    fs::write(
        dir.join("main.shiki"),
        r#"async fn main() -> Result[Unit, String] effects { Async, Console } {
  println(await Cli.args()?)
  print(await Cli.stdin()?)
  await Cli.stderr("done")?
  Ok(())
}"#,
    )
    .unwrap();
    let built = run("build", false);
    assert!(built.status.success(), "{built:?}");
    let input = "雪".repeat(30000);
    fs::write(dir.join("input"), &input).unwrap();
    let mut via = Command::new(cli);
    via.env("SHIKI_STAGE2_BIN", &stage).args([
        "run",
        "main.shiki",
        "--target",
        "wasm",
        "--",
        "α",
        "beta",
    ]);
    let mut direct = Command::new("wasmtime");
    direct.args([
        "run",
        "-W",
        "gc=y,function-references=y,exceptions=y",
        "guest.wasm",
        "α",
        "beta",
    ]);
    for mut command in [via, direct] {
        let out = command
            .current_dir(&dir)
            .env("RUSTC", "/nonexistent/rustc")
            .env("CARGO", "/nonexistent/cargo")
            .stdin(fs::File::open(dir.join("input")).unwrap())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stderr, b"done");
        assert!(out.stdout == format!("[\"α\", \"beta\"]\n{input}").as_bytes());
    }
}
