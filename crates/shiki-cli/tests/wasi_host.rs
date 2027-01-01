//! ADR 0358. The WASI host runtime gives every file, stream, environment and
//! terminal operation the interpreter's results on wasip1 and wasip2.
#![cfg(not(target_family = "wasm"))]
#[path = "wasip2/support.rs"]
#[allow(dead_code)] // The other suites use the wasip2 command helpers.
mod support;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use support::{Guest, guests, success};

const TARGETS: [&str; 3] = ["interpreter", "wasm", "wasip2"];
const FULL: &str = r#"{"files":{"root":"root","allow":["read","create","modify"],"temp":"tmp"},
  "clock":true,"random":true,"system":["platform"]}"#;

/// A directory per target, with the program, its policy and a granted root.
fn prepare(guest: &Guest, target: &str, source: &str, policy: &str) -> PathBuf {
    let dir = guest.dir.path().join(target);
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(dir.join("root/d")).unwrap();
    for (name, text) in [
        ("main.shiki", source),
        ("policy.json", policy),
        ("root/f.txt", "hi"),
        ("root/d/g.txt", "in"),
        ("root/six", "123456"),
        ("root/lines", "abcdefgh\nij\n"),
    ] {
        fs::write(dir.join(name), text).unwrap();
    }
    dir
}

fn command(guest: &Guest, dir: &Path, action: &str, target: &str) -> Command {
    let mut cmd = guest.command(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env_remove("NO_COLOR")
        .envs([("A", "last"), ("A0", "x=y"), ("A_1", "")])
        .args([action, "main.shiki", "--target", target]);
    if target != "interpreter" {
        cmd.args(["--pipeline", "core"]);
    }
    cmd
}

/// The default pipeline reaches the same runtime: a program with imports or
/// prelude methods must not end in the bundled runner, which has no files.
#[test]
fn modules_and_the_prelude_reach_the_runtime() {
    let prelude = r#"async fn main() effects { Async, Console, FileSystem } {
  println((await Fs.exists("f.txt")).is_ok())
  println((await Fs.read_text("nope")).unwrap_or("none").starts_with("no"))
}"#;
    let glob = "import std.fs as fs\nasync fn main() -> Result[Unit, String] effects { Async, Console, FileSystem } {\n  println(await fs.glob(\"{f,D}*\")?)\n  println(await fs.glob(\"**/*.txt\")?)\n  Ok(())\n}";
    let missing = "import std.net as net\nasync fn main() effects { Async, Console, FileSystem, Network } {\n  println((await net.tcp_connect_tls(\"example.org\", \"127.0.0.1:1\")).is_ok())\n  println(await Fs.exists(\"f.txt\"))\n}";
    for guest in guests() {
        for source in [include_str!("wasi_host/modules.shiki"), prelude, glob] {
            let (expected, _) = parity(&guest, source, FULL, "");
            let expected = success(expected).stdout;
            for target in &TARGETS[1..] {
                let dir = prepare(&guest, target, source, FULL);
                let mut cmd = guest.command(env!("CARGO_BIN_EXE_shiki"));
                cmd.current_dir(&dir).args(["run", "main.shiki"]);
                cmd.args(["--target", target, "--policy", "policy.json"]);
                assert_eq!(success(cmd.output().unwrap()).stdout, expected, "{target}");
            }
        }
        // The message names what is missing, not the runner's lack of files.
        for target in &TARGETS[1..] {
            for core in [true, false] {
                let dir = prepare(&guest, target, missing, FULL);
                let mut cmd = guest.command(env!("CARGO_BIN_EXE_shiki"));
                cmd.current_dir(&dir).args(["run", "main.shiki"]);
                cmd.args(["--target", target, "--policy", "policy.json"]);
                cmd.args(core.then_some(["--pipeline", "core"]).into_iter().flatten());
                let out = cmd.output().unwrap();
                let errors = String::from_utf8_lossy(&out.stderr);
                assert!(
                    !out.status.success() && errors.contains("Tcp.connect_tls"),
                    "{out:?}"
                );
                assert!(
                    errors.starts_with("main.shiki:3:18: error[SHK-B001]"),
                    "{errors}"
                );
            }
        }
    }
}

fn tree(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let name = path.strip_prefix(root).unwrap().to_owned();
            if entry.file_type().unwrap().is_dir() {
                pending.push(path);
                found.push((name, None));
            } else {
                found.push((name, Some(fs::read(path).unwrap())));
            }
        }
    }
    found.sort();
    found
}

/// Run on every target at once; both WASI targets must reproduce the
/// interpreter's output, exit status and files.
fn parity(guest: &Guest, source: &str, policy: &str, input: &str) -> (Output, PathBuf) {
    let runs: Vec<_> = TARGETS
        .into_iter()
        .map(|target| {
            let dir = prepare(guest, target, source, policy);
            fs::write(dir.join("input"), input).unwrap();
            let mut cmd = command(guest, &dir, "run", target);
            cmd.args(["--policy", "policy.json"]);
            if target == "interpreter" {
                cmd.arg("--stdin");
            }
            let child = cmd
                .stdin(fs::File::open(dir.join("input")).unwrap())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            (dir, child)
        })
        .collect();
    let mut runs = runs
        .into_iter()
        .map(|(dir, child)| (dir, child.wait_with_output().unwrap()));
    let (dir, expected) = runs.next().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    for (target, (other, out)) in TARGETS[1..].iter().zip(runs) {
        let errors = text(&out.stderr);
        assert_eq!(
            text(&out.stdout),
            text(&expected.stdout),
            "{target}: {errors}"
        );
        assert_eq!(errors, text(&expected.stderr), "{target}");
        assert_eq!(out.status.code(), expected.status.code(), "{target}");
        assert!(
            tree(&other.join("root")) == tree(&dir.join("root")),
            "{target}"
        );
    }
    (expected, dir)
}

#[test]
fn files_streams_and_records_match_the_interpreter() {
    for guest in guests() {
        let (out, _) = parity(&guest, include_str!("wasi_host/files.shiki"), FULL, "");
        let out = String::from_utf8(success(out).stdout).unwrap();
        for cause in [
            r#"Err("file already exists: w")"#,
            r#"Err("file not found: nope")"#,
            r#"Err("expected a regular file")"#,
            r#"Err("not a directory: w/a.txt/x")"#,
        ] {
            assert!(out.contains(cause), "{out}");
        }
        success(parity(&guest, include_str!("wasi_host/csv.shiki"), FULL, "").0);
        let values = parity(&guest, include_str!("wasi_host/values.shiki"), FULL, "").0;
        let values = String::from_utf8(success(values).stdout).unwrap();
        assert!(values.contains("out: <FileWriter>"), "{values}");
        success(parity(&guest, include_str!("wasi_host/large.shiki"), FULL, "").0);
        success(
            parity(
                &guest,
                include_str!("wasi_host/streams.shiki"),
                FULL,
                "a\nb",
            )
            .0,
        );
        let input = "first\r\nsecond\n\nlast";
        success(parity(&guest, include_str!("wasi_host/stdin.shiki"), FULL, input).0);
        // Cli.stdin leaves the text to the readers, and returns it again.
        let source = r#"async fn main() -> Result[Unit, String] effects { Async, Console } {
  println(await Cli.stdin())
  println(await Cli.read_line())
  let i = await Io.stdin()?
  println(await Io.read(i, 2))
  println(await Cli.stdin())
  println(await Io.read_line(i))
  println(await Cli.read_line())
  println(await Cli.read_line())
  Ok(())
}"#;
        success(parity(&guest, source, FULL, "one\ntwo\n雪").0);
    }
}

/// The interpreter's driver rejects such input before the program starts.
#[test]
fn invalid_standard_input_stays_an_error() {
    let source = r#"async fn main() effects { Async, Console } {
  println(await Cli.stdin())
  println(await Cli.stdin())
  println(await Cli.read_line())
  println(await Cli.stdin())
}"#;
    for guest in guests() {
        for target in &TARGETS[1..] {
            let dir = prepare(&guest, target, source, FULL);
            fs::write(dir.join("input"), [0xff]).unwrap();
            let mut cmd = command(&guest, &dir, "run", target);
            cmd.stdin(fs::File::open(dir.join("input")).unwrap());
            let out = String::from_utf8(success(cmd.output().unwrap()).stdout).unwrap();
            let line = "Err(\"stream did not contain valid UTF-8\")\n";
            assert_eq!(out, line.repeat(4), "{target}");
        }
    }
}

#[test]
fn environment_terminal_and_exit_match_the_interpreter() {
    for guest in guests() {
        let (out, dir) = parity(&guest, include_str!("wasi_host/terminal.shiki"), FULL, "");
        assert_eq!(out.status.code(), Some(7), "{out:?}");
        assert!(out.stdout.ends_with(b"deferred\n"));
        // The entries still owned at exit are gone; the writer was flushed.
        assert!(fs::read_dir(dir.join("root/tmp")).unwrap().next().is_none());
        assert_eq!(fs::read(dir.join("root/left.txt")).unwrap(), b"unflushed");
        let (out, _) = parity(
            &guest,
            r#"async fn main() -> Result[Unit, String] effects { Async, Console, Environment } {
  for name in ["VISIBLE", "HIDDEN", "UNSET_547", "", "A=B", "SHIKI_WASI_READ"] {
    println(await Env.get(name))
  }
  println(await Env.list()?)
  await Cli.stderr("one")?
  await Cli.stderr("two")?
  Err("failed")
}"#,
            r#"{"environment":["VISIBLE","UNSET_547"]}"#,
            "",
        );
        assert_eq!(out.status.code(), Some(1));
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            err.starts_with("one\ntwo\n") && err.contains("failed"),
            "{err}"
        );
        // `0` sorts before `=`, so a name must not sort with its separator.
        let source = "async fn main() effects { Async, Console, Environment } {\n  println(await Env.list())\n}";
        let policy = r#"{"environment":["A_1","A0","A"]}"#;
        let out = success(parity(&guest, source, policy, "").0);
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim_end(),
            r#"Ok([("A", "last"), ("A0", "x=y"), ("A_1", "")])"#
        );
    }
}

#[test]
fn failures_flush_writers_and_remove_temporary_entries() {
    for guest in guests() {
        for (last, status) in [
            ("println([1][await four()])", 1),
            (r#"return Err("stop")"#, 1),
            ("await Cli.exit(3)", 3),
            ("await Io.write(w, [256])?", 1),
        ] {
            let source = include_str!("wasi_host/cleanup.shiki").replace("LAST", last);
            let (out, dir) = parity(&guest, &source, FULL, "");
            assert_eq!(out.status.code(), Some(status), "{last}: {out:?}");
            assert_eq!(fs::read(dir.join("root/kept.txt")).unwrap(), b"data");
            assert!(fs::read_dir(dir.join("root/tmp")).unwrap().next().is_none());
        }
    }
}

/// Every handle of a failed or finished operation is closed: the program
/// opens far more files than a Unix process may hold.
#[test]
fn handles_never_leak() {
    for guest in guests() {
        let source = include_str!("wasi_host/handles.shiki");
        for target in &TARGETS[1..] {
            let dir = prepare(
                &guest,
                target,
                source,
                r#"{"files":{"root":"root","allow":["read","create","modify"],"temp":"tmp"},"file_limit":5}"#,
            );
            fs::create_dir(dir.join("root/dir")).unwrap();
            fs::write(dir.join("root/bad"), b"a\xff\nb\n").unwrap();
            let mut cmd = command(&guest, &dir, "run", target);
            let out = success(cmd.args(["--policy", "policy.json"]).output().unwrap());
            assert_eq!(out.stdout, b"done\n", "{target}");
            assert!(fs::read_dir(dir.join("root/tmp")).unwrap().next().is_none());
        }
    }
}

#[test]
fn grants_and_limits_match_the_interpreter() {
    for guest in guests() {
        let operations = include_str!("wasi_host/operations.shiki");
        for (policy, denied) in [
            (r#"{"clock":false}"#, 34),
            (
                r#"{"clock":false,"files":{"root":"root","allow":["read"]}}"#,
                23,
            ),
            (
                r#"{"clock":false,"files":{"root":"root","allow":["create"]}}"#,
                0,
            ),
            (
                r#"{"clock":false,"files":{"root":"root","allow":["modify"]}}"#,
                0,
            ),
        ] {
            let out = success(parity(&guest, operations, policy, "").0);
            let out = String::from_utf8(out.stdout).unwrap();
            if denied > 0 {
                assert_eq!(out.matches("permission denied: ").count(), denied, "{out}");
            }
        }
        let limits = include_str!("wasi_host/limits.shiki");
        let policy =
            r#"{"files":{"root":"root","allow":["read","create","modify"]},"file_limit":5}"#;
        success(parity(&guest, limits, policy, "").0);
        let source = include_str!("wasi_host/roots.shiki");
        let policy = r#"{"read_root":"root","create_root":"root/d","modify_root":"root/d"}"#;
        success(parity(&guest, source, policy, "").0);
        for policy in [
            r#"{"files":{"root":"root","allow":["read"],"temp":"../x"}}"#,
            r#"{"files":{"root":"root","allow":["read"],"temp":"/x"}}"#,
            r#"{"file_limit":0}"#,
            r#"{"timeout_ms":0}"#,
            r#"{"system":["hostname"]}"#,
            r#"{"system":["platform","platform"]}"#,
        ] {
            for target in &TARGETS[1..] {
                let dir = prepare(&guest, target, "fn main() {}", policy);
                let mut cmd = command(&guest, &dir, "run", target);
                let out = cmd
                    .args(["--policy", "policy.json", "--format=json"])
                    .output()
                    .unwrap();
                let d: Value = serde_json::from_slice(&out.stderr).unwrap();
                assert_eq!(d["code"], "SHK-I005", "{policy}: {d}");
            }
        }
    }
}

#[test]
fn paths_cannot_leave_the_root() {
    for guest in guests() {
        let source = include_str!("wasi_host/escapes.shiki");
        let policy = r#"{"files":{"root":"root","allow":["read","create","modify"]}}"#;
        let (out, dir) = parity(&guest, source, policy, "");
        success(out);
        assert!(!dir.join("out").exists());
    }
}

/// A trailing `/` or `/.` asks for a directory, for every operation.
#[test]
fn trailing_slashes_ask_for_a_directory() {
    let policy = r#"{"files":{"root":"root","allow":["read","create","modify"]}}"#;
    for guest in guests() {
        let source = include_str!("wasi_host/slashes.shiki");
        let (out, dir) = parity(&guest, source, policy, "");
        let text = String::from_utf8(success(out).stdout).unwrap();
        assert!(
            text.replace("\r\n", "\n").starts_with(
                "== f.txt/\nErr(\"not a directory: f.txt/\")\nnot a directory: f.txt/\n"
            ),
            "{text}"
        );
        assert_eq!(fs::read(dir.join("root/six")).unwrap(), b"123456");
        assert!(!dir.join("root/new").exists());
    }
}

/// It also follows a link to that directory, but not out of the root.
#[cfg(unix)]
#[test]
fn trailing_slashes_follow_links_inside_the_root() {
    let policy = r#"{"files":{"root":"root","allow":["read","create","modify"]}}"#;
    for guest in guests() {
        let outputs = TARGETS.map(|target| {
            let source = include_str!("wasi_host/link_slashes.shiki");
            let dir = prepare(&guest, target, source, policy);
            link(&dir);
            for (from, to) in [("real/kept", "root/kept"), ("nowhere", "root/gone")] {
                std::os::unix::fs::symlink(from, dir.join(to)).unwrap();
            }
            let mut cmd = command(&guest, &dir, "run", target);
            let out = success(cmd.args(["--policy", "policy.json"]).output().unwrap());
            assert_eq!(fs::read(dir.join("root/real/kept")).unwrap(), b"kept");
            for name in ["in", "kept", "gone"] {
                assert!(dir.join("root").join(name).is_symlink(), "{name}");
            }
            assert!(!dir.join("root/moved").exists() && !dir.join("root/nowhere").exists());
            String::from_utf8(out.stdout).unwrap()
        });
        assert!(!outputs[0].contains("TOP"), "{}", outputs[0]);
        assert!(
            outputs[0].contains("== in/\nOk(true)\ndirectory\n"),
            "{}",
            outputs[0]
        );
        assert_eq!(outputs[0], outputs[1]);
        assert_eq!(outputs[0], outputs[2]);
    }
}

/// `shiki bench` checks the policy for the target it runs, before it compiles.
#[test]
fn benchmark_policies_are_checked_for_their_target() {
    // The seed compiler has no `bench --target wasm`.
    for guest in guests().skip(1) {
        for target in &TARGETS[1..] {
            let dir = prepare(
                &guest,
                target,
                "@bench fn nothing() {}\nfn main() {}",
                r#"{"network":["127.0.0.1:9"]}"#,
            );
            let mut cmd = guest.command(env!("CARGO_BIN_EXE_shiki"));
            cmd.current_dir(&dir).args(["bench", "main.shiki"]);
            cmd.args(["--warmup", "0", "--iterations", "1"]);
            cmd.args(["--target", target, "--policy", "policy.json"]);
            let out = cmd.output().unwrap();
            if *target == "wasip2" {
                success(out);
            } else {
                assert!(!out.status.success(), "{out:?}");
                assert_eq!(
                    String::from_utf8_lossy(&out.stderr).trim_end(),
                    "SHK-I005 invalid policy: network requires --target wasip2"
                );
            }
        }
    }
}

/// `root/out` leads to a directory outside the root, `root/in` inside it.
/// Windows needs no privilege for a junction, but one for a symbolic link.
fn link(dir: &Path) {
    let outside = dir.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret"), "TOP").unwrap();
    fs::create_dir(dir.join("root/real")).unwrap();
    fs::write(dir.join("root/real/kept"), "kept").unwrap();
    #[cfg(unix)]
    for (from, to) in [
        ("../outside", "root/out"),
        ("../outside", "root/tmp"),
        ("../outside/secret", "root/file"),
        ("real", "root/in"),
    ] {
        std::os::unix::fs::symlink(from, dir.join(to)).unwrap();
    }
    #[cfg(windows)]
    for (from, to) in [
        ("outside", "root\\out"),
        ("outside", "root\\tmp"),
        ("root\\real", "root\\in"),
    ] {
        let mut cmd = Command::new("cmd");
        cmd.current_dir(dir).args(["/c", "mklink", "/J", to, from]);
        success(cmd.output().unwrap());
    }
}

#[test]
fn links_cannot_leave_the_root() {
    for guest in guests() {
        let outputs = TARGETS[1..].iter().map(|target| {
            let dir = prepare(
                &guest,
                target,
                include_str!("wasi_host/links.shiki"),
                r#"{"files":{"root":"root","allow":["read","create","modify"],"temp":"tmp"},"random":true}"#,
            );
            link(&dir);
            let mut cmd = command(&guest, &dir, "run", target);
            let out = success(cmd.args(["--policy", "policy.json"]).output().unwrap());
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(!text.contains("TOP") && !text.contains("84, 79, 80"), "{text}");
            assert_eq!(
                tree(&dir.join("outside")),
                [("secret".into(), Some(b"TOP".to_vec()))]
            );
            assert!(!dir.join("root/stolen").exists());
            text
        });
        let outputs: Vec<_> = outputs.collect();
        assert_eq!(outputs[0], outputs[1]);
    }
}

/// The compiler trusts the calls in its own runtime module. A program that
/// takes the name must not reach the primitives behind them.
#[test]
fn a_program_cannot_replace_the_runtime_module() {
    let library = "module std.wasi_host\npub fn new_fake(x: Int) -> String { \"\" }\n";
    for guest in guests() {
        for main in [
            "fn main() effects { Console }",
            "async fn main() effects { Async, Console }",
        ] {
            let source =
                format!("import std.wasi_host as host\n{main} {{ println(host.new_fake(42)) }}\n");
            let place = |target: &str| {
                let dir = prepare(&guest, target, &source, "{}");
                fs::create_dir(dir.join("std")).unwrap();
                fs::write(dir.join("std/wasi_host.shiki"), library).unwrap();
                dir
            };
            for target in &TARGETS[1..] {
                let dir = place(target);
                let mut cmd = command(&guest, &dir, "build", target);
                let out = cmd.args(["-o", "guest.wasm", "--format=json"]).output();
                let out = out.unwrap();
                assert!(!out.status.success(), "{target}: {out:?}");
                let d: Value = serde_json::from_slice(&out.stderr).unwrap();
                let message = d["message"].as_str().unwrap();
                assert!(
                    message.contains("std.wasi_host: it belongs to the compiler"),
                    "{target}: {d}"
                );
                assert!(!dir.join("guest.wasm").exists());
            }
            // A dependency cannot bring the module either.
            for target in &TARGETS[1..] {
                let dir = prepare(&guest, target, "", "{}");
                fs::create_dir_all(dir.join("src")).unwrap();
                fs::create_dir_all(dir.join("dep/src/std")).unwrap();
                let package = "version = \"0.1.0\"\nedition = \"2026\"\n";
                for (name, text) in [
                    (
                        "shiki.toml",
                        format!(
                            "[package]\nname = \"app\"\n{package}[dependencies]\ndep = {{ path = \"dep\" }}\n"
                        ),
                    ),
                    ("dep/shiki.toml", format!("[package]\nname = \"dep\"\n{package}")),
                    ("dep/src/std/wasi_host.shiki", library.into()),
                    (
                        "dep/src/lib.shiki",
                        "import std.wasi_host as host\npub fn read() -> String { host.new_fake(42) }\n".into(),
                    ),
                    ("src/main.shiki", format!("import dep\n{main} {{ println(dep.read()) }}\n")),
                ] {
                    fs::write(dir.join(name), text).unwrap();
                }
                let mut cmd = guest.command(env!("CARGO_BIN_EXE_shiki"));
                cmd.current_dir(&dir).args(["build", "--target", target]);
                let out = cmd.args(["-o", "guest.wasm", "--format=json"]).output();
                let out = out.unwrap();
                assert!(!out.status.success(), "{target}: {out:?}");
                let d: Value = serde_json::from_slice(&out.stderr).unwrap();
                let message = d["message"].as_str().unwrap();
                assert!(
                    message.contains("std.wasi_host: it belongs to the compiler"),
                    "{target}: {d}"
                );
                assert!(!dir.join("guest.wasm").exists());
            }
            // Without WASI the module has no primitives: the call is refused
            // or runs the body above. It never makes a record a string.
            for target in ["interpreter", "native", "wasm-gc"] {
                let dir = place(target);
                let mut cmd = guest.command(env!("CARGO_BIN_EXE_shiki"));
                cmd.current_dir(&dir);
                let out = cmd.args(["run", "main.shiki", "--target", target]).output();
                let out = out.unwrap();
                let errors = String::from_utf8_lossy(&out.stderr);
                if !out.status.success() {
                    assert!(
                        target == "wasm-gc" && errors.contains("SHK-B001")
                            || errors.contains("SHK-I002") && !guest.seed,
                        "{target}: {errors}"
                    );
                } else {
                    assert_eq!(out.stdout, b"\n", "{target}");
                }
            }
            // The seed has its own WasmGC emitter, so ask the one in Shiki.
            if guest.seed {
                let dir = place("emitter");
                let policy = r#"{"files":{"root":".","allow":["read"]}}"#;
                fs::write(dir.join("policy.json"), policy).unwrap();
                let mut cmd = guest.command(env!("CARGO_BIN_EXE_shiki"));
                cmd.current_dir(&dir).arg("run");
                cmd.arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../compiler/main.shiki"
                ));
                cmd.args(["--policy", "policy.json", "--stdin", "--", "emit-wasmgc"]);
                cmd.arg("std.wasi_host=std/wasi_host.shiki");
                cmd.stdin(fs::File::open(dir.join("main.shiki")).unwrap());
                let out = String::from_utf8(success(cmd.output().unwrap()).stdout).unwrap();
                assert!(
                    out.starts_with("! SHK-B001 ") && out.contains("it belongs to the compiler"),
                    "{out}"
                );
            }
        }
    }
}

/// A host may return an empty list before the end of a stream or a file.
/// Wasmtime does not, so run the adapter on imports that do.
#[test]
fn an_empty_read_is_not_the_end_of_input() {
    let source = include_str!("../src/backend/wasip2/adapter.wat");
    let mut adapter = String::new();
    for line in source.lines() {
        let line = line.trim();
        let Some(import) = line.strip_prefix("(import ") else {
            for name in ["fd_read", "fd_pread"] {
                assert_eq!(
                    source
                        .matches(&format!("(func (export \"{name}\")"))
                        .count(),
                    1
                );
            }
            adapter += &line
                .replace(
                    "(func (export \"fd_read\")",
                    "(func $fd_read (export \"fd_read\")",
                )
                .replace(
                    "(func (export \"fd_pread\")",
                    "(func $fd_pread (export \"fd_pread\")",
                );
            adapter.push('\n');
            continue;
        };
        // `"module" "name" (func $id type))` becomes a definition.
        let item = import.splitn(5, '"').last().unwrap().trim();
        let item = item.strip_suffix("))").unwrap();
        let id = item.split_whitespace().nth(1).unwrap();
        let body = match id {
            "$stdin" => "i32.const 7",
            "$drop-in" | "$drop-error" => "",
            // Two empty lists, "ab", then a closed stream.
            "$read" => {
                r#"local.get 2 i32.const 0 i32.store
                global.get $calls i32.const 1 i32.add global.set $calls
                global.get $calls i32.const 4 i32.ge_u if
                  local.get 2 i32.const 1 i32.store local.get 2 i32.const 1 i32.store offset=4 return
                end
                local.get 2 i32.const 0 i32.store offset=8
                global.get $calls i32.const 3 i32.eq if
                  local.get 2 i32.const 512 i32.store offset=4 local.get 2 i32.const 2 i32.store offset=8
                end"#
            }
            // The same for a file. The last result is empty with the end flag.
            "$file-read" => {
                r#"local.get 3 i32.const 0 i32.store local.get 3 i32.const 0 i32.store offset=8
                global.get $calls i32.const 1 i32.add global.set $calls
                local.get 3 global.get $calls i32.const 4 i32.ge_u i32.store8 offset=12
                global.get $calls i32.const 3 i32.eq if
                  local.get 3 i32.const 512 i32.store offset=4 local.get 3 i32.const 2 i32.store offset=8
                end"#
            }
            _ => "unreachable",
        };
        adapter += &match item {
            "(memory 1" => "(memory (export \"memory\") 1)\n".to_owned(),
            _ => format!("{item}\n{body})\n"),
        };
    }
    let adapter = adapter.trim_end().strip_suffix(')').unwrap();
    // One iovec at 0: address 256 and a length. The count goes to 16.
    let step = |call: &str, length: u32, count: u32, calls: u32| {
        format!(
            "i32.const 0 i32.const 256 i32.store i32.const 4 i32.const {length} i32.store
             i32.const 16 i32.const 99 i32.store
             {call} if unreachable end
             i32.const 16 i32.load i32.const {count} i32.ne if unreachable end
             global.get $calls i32.const {calls} i32.ne if unreachable end\n"
        )
    };
    let mut body = String::new();
    for call in [
        "i32.const 0 i32.const 0 i32.const 1 i32.const 16 call $fd_read",
        "i32.const 16 i32.const 0 i32.const 1 i64.const 0 i32.const 16 call $fd_pread",
    ] {
        body += "i32.const 0 global.set $calls i32.const 256 i32.const 0 i32.store\n";
        // A request for nothing gets nothing, once.
        body += &step(call, 0, 0, 1);
        body += &step(call, 8, 2, 3);
        body += "i32.const 256 i32.load i32.const 0x6261 i32.ne if unreachable end\n";
        body += &step(call, 8, 0, 4);
    }
    let module = format!(
        "{adapter}(global $calls (mut i32) (i32.const 0)) (data (i32.const 512) \"ab\")
         (func (export \"_start\") {body}))"
    );
    if let Some(guest) = guests().next() {
        guest.file("adapter.wat", &module);
        let mut cmd = guest.command("wasmtime");
        success(cmd.args(["run", "adapter.wat"]).output().unwrap());
    }
}

/// The default pipeline reports WASI host limits directly, instead of handing
/// the program to the bundled runner, while `#638` Task.timeout runs on Core.
#[test]
fn the_scheduler_limit_is_reported_by_default() {
    for guest in guests() {
        // `#638` supports Task.timeout directly on the Wasm Core state machine.
        let timed = "async fn main() effects { Async, Console, FileSystem } {\n  let r = await Task.timeout(1, Fs.read_text(\"f.txt\"))\n  println(r.is_ok())\n}";
        for target in &TARGETS[1..] {
            let dir = prepare(&guest, target, timed, FULL);
            let mut cmd = guest.command(env!("CARGO_BIN_EXE_shiki"));
            cmd.current_dir(&dir).args([
                "run",
                "main.shiki",
                "--target",
                target,
                "--policy",
                "policy.json",
            ]);
            assert_eq!(success(cmd.output().unwrap()).stdout, b"true\n", "{target}");
        }
        for rest in [
            "",
            "\n  println(Some(1).unwrap_or(2))\n  println(\"ab\".starts_with(\"a\"))",
        ] {
            let source = format!(
                "// 雪\nasync fn main() effects {{ Async, Console, FileSystem }} {{\n  let r = await Fs.lines(\"f\", \"utf-16le\"){rest}\n}}"
            );
            for target in &TARGETS[1..] {
                for action in ["run", "build"] {
                    let dir = prepare(&guest, target, &source, FULL);
                    let mut cmd = guest.command(env!("CARGO_BIN_EXE_shiki"));
                    cmd.current_dir(&dir).args([action, "main.shiki"]);
                    let out = cmd
                        .args(["--target", target, "--format=json"])
                        .output()
                        .unwrap();
                    assert!(!out.status.success(), "{target} {action}: {out:?}");
                    let d: Value = serde_json::from_slice(&out.stderr).unwrap();
                    assert_eq!(d["code"], "SHK-B001", "{d}");
                    let message = d["message"].as_str().unwrap();
                    assert!(
                        message.contains("Fs.lines") && message.contains("UTF-8 only"),
                        "{target} {action}: {d}"
                    );
                    assert_eq!(
                        d["span"]["startByte"],
                        source.find("Fs.lines").unwrap(),
                        "{d}"
                    );
                }
            }
        }
    }
}

/// What WASI lacks is reported at the operation, before anything is written.
#[test]
fn unavailable_operations_are_positioned() {
    for guest in guests() {
        for (effect, call, reason) in [
            (
                "Process",
                r#"Process.run("ls", [])"#,
                "cannot start a process",
            ),
            ("Process", "Signal.listen()", "delivers no signals"),
            ("Process", "Signal.next()", "delivers no signals"),
            ("Environment", "Sys.hostname()", "no host name"),
            ("Environment", "Sys.pid()", "no process identifier"),
            ("Environment", "Sys.cwd()", "no working directory"),
            ("Environment", "Sys.home_dir()", "no home directory"),
            (
                "Environment",
                "Sys.temp_dir()",
                "no system temporary directory",
            ),
            ("FileSystem", r#"Fs.lines("f", "utf-16le")"#, "UTF-8 only"),
            (
                "FileSystem",
                r#"Fs.write_at("f", 0, [1])"#,
                "random file access is not implemented on WASI",
            ),
            (
                "Console",
                r#"Compress.open_reader(await Io.stdin()?, "gzip", [1])"#,
                "streaming compression and archives are not implemented on WASI",
            ),
        ] {
            let source = format!(
                "// 雪\nasync fn main() -> Result[Unit, String] effects {{ Async, {effect} }} {{\n  let value = await {call}\n  Ok(())\n}}"
            );
            let op = call.split('(').next().unwrap();
            for target in &TARGETS[1..] {
                let dir = prepare(&guest, target, &source, "{}");
                let mut cmd = command(&guest, &dir, "build", target);
                let out = cmd
                    .args(["-o", "guest.wasm", "--format=json"])
                    .output()
                    .unwrap();
                assert!(!out.status.success(), "{target} {op}: {out:?}");
                let d: Value = serde_json::from_slice(&out.stderr).unwrap();
                let message = d["message"].as_str().unwrap();
                assert_eq!(d["code"], "SHK-B001", "{d}");
                assert!(message.contains(op) && message.contains(reason), "{d}");
                assert_eq!(
                    d["span"]["startByte"],
                    source.find(op).unwrap(),
                    "{target}: {d}"
                );
                assert!(!dir.join("guest.wasm").exists());
            }
        }
    }
}
