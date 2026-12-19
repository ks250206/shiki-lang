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
        guest.current_dir(&dir).args([
            "run",
            "-W",
            "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608",
        ]);
        guest.arg("--env=FOO=bar=baz");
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
            assert_eq!(d["severity"], "error");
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
        (
            "fn main() { assert false }",
            "error[SHK-R003]: assertion failed",
        ),
        (
            "fn main() { let n = 9223372036854775807; let x = n + 1 }",
            "error[SHK-R001]: integer overflow",
        ),
        (
            "fn main() { let a = [1, 2]; let x = a[2] }",
            "error[SHK-R007]: index 2 out of bounds for length 2",
        ),
        (
            r#"fn main() -> Result[Unit, String] { Err("no λ") }"#,
            "error[SHK-R011]: no λ",
        ),
    ] {
        let diagnostic = check(source, "", 1, false);
        assert!(diagnostic.contains(message), "{diagnostic}");
    }
    let division = check("fn main() {\n let x = 1 / 0 }", "", 1, true);
    let d: serde_json::Value = serde_json::from_str(&division).unwrap();
    assert_eq!(d["code"], "SHK-R002");
    assert_eq!(d["line"], 2);
    let diagnostic = |src: &str, stdout: &str, code: &str| {
        let text = check(src, stdout, 1, false);
        let json = check(src, stdout, 1, true);
        let d: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(d["code"], code);
        assert!(text.contains(code), "{text}");
        (text, d)
    };
    for (src, stdout) in [
        (
            r#"fn main() effects { Console } { defer { println("cleanup") }; assert 1 == 2 }"#,
            "cleanup\n",
        ),
        ("async fn main() effects { Async } { assert 1 == 2 }", ""),
    ] {
        let (text, d) = diagnostic(src, stdout, "SHK-R003");
        let message = "assertion failed: left == right; left: 1, right: 2";
        assert_eq!(d["message"], message);
        assert!(text.contains(message), "{text}");
    }
    let controls = check(
        r#"fn main() -> Result[Unit, String] { Err("bad\u{1}\u{8}\u{c}\u{1f}") }"#,
        "",
        1,
        true,
    );
    assert!(controls.contains(r#"bad\u0001\b\f\u001f"#), "{controls}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&controls).unwrap()["message"],
        "bad\x01\x08\x0c\x1f"
    );
    let unicode = r#"fn main() { let s = "四季🦀𝛼"; let x = 1 / 0 }"#;
    let (text, d) = diagnostic(unicode, "", "SHK-R002");
    for (field, offset) in [("column", "startByte"), ("endColumn", "endByte")] {
        let at = d["span"][offset].as_u64().unwrap() as usize;
        assert_eq!(d[field], unicode[..at].chars().count() + 1);
    }
    assert!(text.contains(&format!(":1:{}:", d["column"])));
    let (_, depth) = diagnostic(
        "fn recurse(n: Int) -> Int { let f = fn(x: Int) { recurse(x + 1) }; f(n) }\nfn main() { let x = recurse(0) }",
        "",
        "SHK-R005",
    );
    assert_eq!(depth["message"], "call depth limit exceeded");
    check(
        r#"fn main() effects { Console } {
  let inf = 1.0 / 0.0
  let nan = 0.0 / 0.0
  println(2.5.round())
  println((-2.5).round())
  println(0.49999999999999994.round())
  println((-0.0).round())
  println(inf.round())
  println(nan.round())
  println(0.0.atan2(0.0))
  println(0.0.atan2(-0.0) == 3.141592653589793)
  println(inf.atan2(inf) == 0.7853981633974483)
  println((-inf).atan2(-inf) == -2.356194490192345)
  println((-1.0).atan2(inf))
  println(inf.atan2(1.0) == 1.5707963267948966)
  println(nan.atan2(0.0))
  println(1.0.pow(nan))
  println(nan.pow(0.0))
  println((-1.0).pow(inf))
  println((-2.0).pow(3.0))
  println((-2.0).pow(2.0))
  println((-0.0).pow(-3.0))
  println((-inf).pow(0.5))
  println(0.0.pow(0.5))
}"#,
        "3\n-3\n0\n-0\ninf\nNaN\n0\ntrue\ntrue\ntrue\n-0\ntrue\nNaN\n1\n1\n1\n-8\n4\n-inf\ninf\n0\n",
        0,
        false,
    );
    // Only frame needs the (i32) -> i32 signature in a WASI module.
    check("fn main() { let s = 42.to_string() }", "", 0, false);
    let module = fs::read(dir.join("guest.wasm")).unwrap();
    assert_eq!(
        module
            .windows(5)
            .filter(|w| *w == [0x60, 1, 0x7f, 1, 0x7f])
            .count(),
        1
    );
    let scratch = r#"async fn main() -> Result[Unit, String] effects { Async, Console, Environment } {
  let a = 42.to_string()
  let b = await Env.get("FOO=bar")?
  println("hello")
  println(b)
  println(await Env.get("FOO\0")?)
  let c = 2.5.to_string()
  await Cli.stderr("err")?
  println(a + c)
  Ok(())
}"#;
    assert_eq!(
        check(scratch, "hello\nNone\nNone\n422.5\n", 0, false),
        "err"
    );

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
    // The decimal parser has eight i32 locals and one f64 local. All
    // parse and validity checks above should share that one body.
    let module = fs::read(dir.join("guest.wasm")).unwrap();
    assert_eq!(
        module
            .windows(5)
            .filter(|w| *w == [2, 8, 0x7f, 1, 0x7c])
            .count(),
        1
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
    #[cfg(unix)]
    {
        fs::create_dir(dir.join("root:")).unwrap();
        let rejected = policy("build", r#"{"read_root":"root:"}"#);
        assert!(!rejected.status.success());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&rejected.stderr).unwrap()["code"],
            "SHK-I005"
        );
    }
    fs::write(
        dir.join("main.shiki"),
        r#"async fn main() -> Result[Unit, String] effects { Async, Clock } {
  assert await Clock.now_millis()? > 0
  Ok(())
}"#,
    )
    .unwrap();
    let clock = policy("run", r#"{"clock":true}"#);
    assert!(clock.status.success(), "{clock:?}");
    for args in [
        vec!["check", "main.shiki"],
        vec!["run", "main.shiki", "--target", "interpreter"],
    ] {
        let output = Command::new(cli)
            .current_dir(&dir)
            .env("SHIKI_STAGE2_BIN", &stage)
            .args(args)
            .args(["--policy", "grants.json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let read = r#"{"read_root":"data"}"#;
    let names = dir.join("data/names");
    fs::create_dir(&names).unwrap();
    for name in [".hidden", "alpha.txt", ".a", "zeta.txt", "mid.txt", "b"] {
        fs::write(names.join(name), "").unwrap();
    }
    let mut link = "";
    if cfg!(unix) {
        #[cfg(unix)]
        std::os::unix::fs::symlink("renamed", dir.join("data/link")).unwrap();
        link = r#"println((await Fs.metadata("link")?).kind)"#;
    }
    fs::write(
        dir.join("main.shiki"),
        r#"async fn main() -> Result[Unit, String] effects { Async, Console, FileSystem } {
  println(await Fs.list("names")?)
  println((await Fs.metadata("renamed")?).kind)
  println((await Fs.metadata("names")?).kind)
  LINK
  Ok(())
}"#
        .replace("LINK", link),
    )
    .unwrap();
    let listing = policy("run", read);
    assert!(listing.status.success(), "{listing:?}");
    let expected =
        "[\".a\", \".hidden\", \"alpha.txt\", \"b\", \"mid.txt\", \"zeta.txt\"]\nfile\ndirectory\n";
    assert_eq!(
        String::from_utf8(listing.stdout).unwrap(),
        expected.to_owned() + if cfg!(unix) { "symlink\n" } else { "" }
    );
    fs::write(
        dir.join("main.shiki"),
        r#"async fn main() -> Result[Unit, String] effects { Async, Console, FileSystem } {
  println(await Fs.read_text("bytes")?)
  Ok(())
}"#,
    )
    .unwrap();
    for bytes in [
        b"A\xff\xfeB".as_slice(),
        b"\xc0\x80",
        b"\xe0\x9f\xbf",
        b"\xed\xa0\x80",
        b"\xf0\x8f\xbf\xbf",
        b"\xf4\x90\x80\x80",
        b"\xf0\x9f\x92",
        b"\xc2A",
    ] {
        fs::write(dir.join("data/bytes"), bytes).unwrap();
        let invalid = policy("run", read);
        assert!(!invalid.status.success(), "{invalid:?}");
        let d: serde_json::Value = serde_json::from_slice(&invalid.stderr).unwrap();
        assert_eq!(d["code"], "SHK-R011");
        assert_eq!(d["message"], "bytes: stream did not contain valid UTF-8");
    }
    let valid = "a".repeat(32767) + "🦀雪λ";
    fs::write(dir.join("data/bytes"), &valid).unwrap();
    let text = policy("run", read);
    assert!(text.status.success(), "{text:?}");
    assert_eq!(text.stdout, (valid + "\n").as_bytes());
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
    let policy_run = || {
        Command::new(cli)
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
            .unwrap()
    };
    let granted = policy_run();
    assert!(granted.status.success(), "{granted:?}");
    assert_eq!(
        granted.stdout,
        b"8\nErr(\"expected a random byte count of 0..65536\")\n"
    );
    fs::write(dir.join("grants.json"), r#"{"random":"yes"}"#).unwrap();
    let invalid = policy_run();
    assert!(!invalid.status.success());
    assert!(
        String::from_utf8_lossy(&invalid.stderr).contains("SHK-I005"),
        "{invalid:?}"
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
    // The next 32 KiB stdin reservation ends exactly at the page boundary.
    let boundary = "x".repeat(65536 - 128 - 32768);
    fs::write(dir.join("boundary"), &boundary).unwrap();
    let one_page = Command::new("wasmtime")
        .current_dir(&dir)
        .env("RUSTC", "/nonexistent/rustc")
        .args([
            "run",
            "-W",
            "gc=y,function-references=y,exceptions=y,max-memory-size=65536",
            "guest.wasm",
        ])
        .stdin(fs::File::open(dir.join("boundary")).unwrap())
        .output()
        .unwrap();
    assert!(one_page.status.success(), "{one_page:?}");
    assert_eq!(one_page.stdout, format!("[]\n{boundary}").as_bytes());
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
        "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608",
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
