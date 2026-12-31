use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

fn cli(args: &[&str]) -> Output {
    shiki_command().args(args).output().unwrap()
}

fn sibling_package(extra_import: &str) -> tempfile::TempDir {
    let dir = tempdir().unwrap();
    let write = |name: &str, source: &str| {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    };
    write(
        "app/shiki.toml",
        "[package]\nname = \"manual\"\nversion = \"0.1.0\"\n[dependencies]\nsensors = { path = \"../dep\" }\n",
    );
    write(
        "dep/shiki.toml",
        "[package]\nname = \"sensors\"\nversion = \"0.1.0\"\n",
    );
    write(
        "app/src/main.shiki",
        r#"import battery
import data
import sensors
import sensors.nested.reading as reading
fn main() effects { Console } {
  println(battery.value() + data.value() + sensors.value() + reading.value())
}
"#,
    );
    write("app/src/battery.shiki", "pub fn value() -> Int { 40 }");
    write("app/src/data.shiki", "pub fn value() -> Int { 2 }");
    write(
        "dep/src/lib.shiki",
        "import nested.reading\npub fn value() -> Int { reading.value() }",
    );
    write("dep/src/data.shiki", "pub fn value() -> Int { 4 }");
    write(
        "dep/src/nested/reading.shiki",
        &format!("{extra_import}import data\npub fn value() -> Int {{ data.value() }}"),
    );
    dir
}

#[test]
fn native_package_resolves_siblings_in_each_dependency() {
    let dir = sibling_package("");
    let run = |args: &[&str]| {
        let out = shiki_command()
            .current_dir(dir.path())
            .arg("run")
            .args(args)
            .arg("app")
            .env_remove("SHIKI_PIPELINE")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        out.stdout
    };
    let expected = run(&[]);
    assert_eq!(expected, b"50\n");
    assert_eq!(run(&["--target", "native"]), expected);
}

#[test]
fn wasm_package_resolves_siblings_in_each_dependency() {
    assert_package_snapshot("wasm", "");
}

#[test]
fn native_package_snapshot_resolves_siblings_in_each_dependency() {
    // This import selects the native package emitter even for a scalar main.
    assert_package_snapshot("native", "import std.plot.export as out\n");
}

fn assert_package_snapshot(target: &str, extra_import: &str) {
    let stage =
        std::env::var_os("SHIKI_TEST_STAGE2").or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"));
    if !cfg!(shiki_embedded_stage2) && stage.is_none() {
        eprintln!("skipping (no compiled package emitter)");
        return;
    }
    let dir = sibling_package(extra_import);
    // --offline keeps package loading in the host, even with Stage 2
    // installed. Strict Core forces the direct Wasm package snapshot.
    let lock = shiki_command()
        .current_dir(dir.path().join("app"))
        .arg("lock")
        .output()
        .unwrap();
    assert!(lock.status.success(), "{lock:?}");
    let mut cmd = shiki_command();
    if let Some(bin) = stage {
        cmd.env("SHIKI_STAGE2_BIN", fs::canonicalize(bin).unwrap());
    }
    let trace = dir.path().join("trace.jsonl");
    let out = cmd
        .current_dir(dir.path())
        .env_remove("SHIKI_FRONTEND")
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .args([
            "run",
            "--offline",
            "--pipeline",
            "core",
            "--target",
            target,
            "app",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"50\n");
    let route: serde_json::Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
    if target == "wasm" {
        assert_eq!(route["frontend"], "stage0", "{route}");
    }
    assert_eq!(route["actualRoute"], "core", "{route}");
}

#[test]
fn rejects_unavailable_target_before_invoking_a_toolchain() {
    let out = cli(&[
        "build",
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/hello.shiki"),
        "--target",
        "bogus",
        "--format",
        "json",
    ]);
    assert!(!out.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stderr).unwrap()["code"],
        "SHK-B001"
    );
}

/// A backend limit met inside a bundled standard module is reported at the
/// program's call into that module, not at `src/std/fs.shiki`, a path that
/// does not exist (#250).
#[test]
fn standard_library_limits_point_at_the_callers_code() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(
        dir.path().join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let main = dir.path().join("src/main.shiki");
    fs::write(
        &main,
        "import std.net\n\nasync fn main() -> Result[Unit, String] effects { Async, Network, Console } {\n  let s = (await net.tcp_connect(\"127.0.0.1:1\"))?\n  Ok(())\n}\n",
    )
    .unwrap();
    let root = dir.path().to_str().unwrap();
    // Native compiles Tcp.connect via shiki-host-providers since #590;
    // WASM still rejects it and must report the caller's line.
    let out = cli(&["build", root, "--target", "wasm", "--format", "json"]);
    assert!(!out.status.success());
    let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(d["code"], "SHK-B001", "{d}");
    assert_eq!(
        d["message"],
        "unsupported WASI network operation Tcp.connect (requires --target wasip2) (used by std.net.tcp_connect)",
        "{d}"
    );
    assert_eq!(
        d["span"]["file"],
        main.canonicalize().unwrap().to_str().unwrap(),
        "{d}"
    );
    assert_eq!(d["line"], 4, "{d}");
}

#[test]
fn differential_execution_0() {
    differential_execution_shard(0, 4);
}

#[test]
fn differential_execution_1() {
    differential_execution_shard(1, 4);
}

#[test]
fn differential_execution_2() {
    differential_execution_shard(2, 4);
}

#[test]
fn differential_execution_3() {
    differential_execution_shard(3, 4);
}

fn differential_execution_shard(shard: usize, shards: usize) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempdir().unwrap();
    let clock = dir.path().join("clock.json");
    fs::write(&clock, r#"{"clock":true}"#).unwrap();
    let fixture = dir.path().join("trap.shiki");
    fs::write(
        &fixture,
        "fn main() effects { Console } { println(1); println(Int.MAX+1) }",
    )
    .unwrap();
    let mut cases: Vec<_> = fs::read_dir(root.join("tests/conformance"))
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|f| f.extension().is_some_and(|e| e == "shiki"))
        .collect();
    assert!(!cases.is_empty());
    cases.push(root.join("examples/modules/main.shiki"));
    cases.push(root.join("examples/reexports/main.shiki"));
    cases.push(root.join("examples/constants/main.shiki"));
    cases.push(root.join("examples/traits.shiki"));
    cases.push(root.join("examples/type_system.shiki"));
    cases.push(root.join("examples/effects.shiki"));
    cases.push(root.join("examples/host-effects.shiki"));
    cases.push(root.join("examples/generator.shiki"));
    cases.push(root.join("examples/portable_async.shiki"));
    cases.push(root.join("examples/collections.shiki"));
    cases.push(root.join("examples/cycles.shiki"));
    cases.push(root.join("examples/science.shiki"));
    cases.push(root.join("examples/precision.shiki"));
    cases.push(root.join("examples/bitfields.shiki"));
    cases.push(root.join("examples/prove-bitfields.shiki"));
    cases.push(root.join("examples/layouts/main.shiki"));
    cases.push(root.join("examples/neutrality.shiki"));
    cases.push(root.join("examples/bounds.shiki"));
    cases.push(root.join("examples/typestate/main.shiki"));
    cases.push(root.join("examples/iterators.shiki"));
    cases.push(root.join("examples/ordered_data.shiki"));
    cases.push(root.join("examples/fft/main.shiki"));
    cases.push(root.join("examples/calibration/main.shiki"));
    cases.push(root.join("examples/autodiff/main.shiki"));
    cases.push(root.join("examples/tensor_grad.shiki"));
    cases.push(root.join("examples/curvature.shiki"));
    cases.push(root.join("examples/multivariate.shiki"));
    cases.push(root.join("examples/neural/main.shiki"));
    cases.push(root.join("examples/gpu_inference.shiki"));
    cases.push(root.join("examples/numerics.shiki"));
    cases.push(root.join("examples/classification.shiki"));
    cases.push(root.join("examples/plot/main.shiki"));
    cases.push(root.join("examples/kernel.shiki"));
    cases.push(root.join("examples/equality.shiki"));
    cases.push(root.join("examples/ghost-functions.shiki"));
    cases.push(root.join("examples/prove-arrays.shiki"));
    cases.push(root.join("examples/induction.shiki"));
    // Channels on the cooperative scheduler (ADR 0181).
    cases.push(root.join("crates/shiki-cli/tests/fixtures/channels.shiki"));
    cases.push(root.join("crates/shiki-cli/tests/fixtures/rendezvous.shiki"));
    // Mutex, Semaphore and Atomic on the same scheduler (ADR 0186).
    cases.push(root.join("crates/shiki-cli/tests/fixtures/locks.shiki"));
    cases.sort();
    let warmup = root.join("examples/generator.shiki");
    if let Some(pos) = cases.iter().position(|p| p == &warmup) {
        cases.swap(0, pos);
    }
    cases.push(fixture.clone());
    let approx_matches = |expected: &[u8], actual: &[u8]| -> bool {
        let split = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes);
            let mut words = vec![];
            let mut numbers = vec![];
            for word in text.split_inclusive([' ', ',', '(', ')', '[', ']', '{', '}', '\n']) {
                let end = word.trim_end_matches([' ', ',', '(', ')', '[', ']', '{', '}', '\n']);
                match end.parse::<f64>() {
                    Ok(x) if !end.is_empty() => {
                        numbers.push(x);
                        words.push(word[end.len()..].to_owned());
                    }
                    _ => words.push(word.to_owned()),
                }
            }
            (words, numbers)
        };
        let ((a, x), (b, y)) = (split(expected), split(actual));
        a == b
            && x.len() == y.len()
            && x.iter()
                .zip(&y)
                .all(|(x, y)| x == y || (x - y).abs() <= 1e-10 * x.abs().max(1.0))
    };
    let check_case = |path: &Path| {
        let file = path.to_str().unwrap();
        // ADR 0367: Wasm tasks are cooperative and never preempt tight loops
        // (`while true {}` without an `await`). These fixtures explicitly test
        // preempting a spinning task with `Task.timeout`, so on `wasm` they
        // exercise the preemptive bundled runner (`--pipeline legacy`).
        let preemptive = path.ends_with("locks.shiki")
            || path.ends_with("lock-scheduling.shiki")
            || path.ends_with("task-cancellation.shiki");
        let run = |target| {
            let mut args = vec!["run", file, "--target", target, "--format", "json"];
            if target == "wasm" && preemptive {
                args.extend(["--pipeline", "legacy"]);
            }
            // This fixture deliberately mixes a handled and a real clock.
            if target == "wasm" && path.ends_with("task-handlers.shiki") {
                args.extend(["--policy", clock.to_str().unwrap()]);
            }
            cli(&args)
        };
        let reference = run("interpreter");
        assert_eq!(
            reference.status.success(),
            *path != fixture,
            "interpreter {file}: {}",
            String::from_utf8_lossy(&reference.stderr)
        );
        for target in ["native", "wasm"] {
            let out = run(target);
            assert_eq!(
                out.status.code(),
                reference.status.code(),
                "{target} {file}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            if target == "wasm" && path.ends_with("struct-grad.shiki") {
                assert!(
                    approx_matches(&reference.stdout, &out.stdout),
                    "{target} {file}:\nwant: {}\ngot:  {}",
                    String::from_utf8_lossy(&reference.stdout),
                    String::from_utf8_lossy(&out.stdout),
                );
            } else {
                assert_eq!(out.stdout, reference.stdout, "{target} {file}");
            }
            let actual_stderr = String::from_utf8_lossy(&out.stderr);
            let actual_stderr = if target == "wasm" && preemptive {
                actual_stderr
                    .split_inclusive('\n')
                    .filter(|line| !line.starts_with("warning[SHK-B007]:"))
                    .collect::<String>()
            } else {
                actual_stderr.into_owned()
            };
            assert_eq!(
                actual_stderr,
                String::from_utf8_lossy(&reference.stderr),
                "{target} {file}"
            );
        }
    };
    if shard == 0 {
        check_case(&cases[0]);
    }
    let slice: Vec<_> = cases
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(i, _)| i % shards == shard)
        .map(|(_, p)| p.clone())
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .clamp(1, 4);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(path) = slice.get(index) else {
                        break;
                    };
                    check_case(path);
                }
            });
        }
    });
    if shard == 0 {
        // Without Stage 2, native and WASI builds of a generator need the
        // deprecated bundle (ADR 0368, ADR 0373).
        for (target, pipeline) in [("wasm", "legacy"), ("native", "legacy")] {
            let output = dir.path().join(target);
            let r = cli(&[
                "build",
                cases[0].to_str().unwrap(),
                "--target",
                target,
                "--pipeline",
                pipeline,
                "-o",
                output.to_str().unwrap(),
            ]);
            assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
            let data = fs::read(&output).unwrap();
            match target {
                "wasm" => assert!(data.starts_with(b"\0asm")),
                "native" => assert!(Command::new(output).output().unwrap().status.success()),
                _ => unreachable!(),
            }
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn write_failure_keeps_imported_call_span() {
    let dir = tempdir().unwrap();
    let main = dir.path().join("main.shiki");
    let lib = dir.path().join("io.shiki");
    fs::write(
        &main,
        "import io\nfn main() effects { Console } { io.emit() }",
    )
    .unwrap();
    let source = "pub fn emit() effects { Console } { println(42) }";
    fs::write(&lib, source).unwrap();
    for target in ["interpreter", "native", "wasm"] {
        #[cfg(target_os = "linux")]
        let full = fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        // macOS has no /dev/full. Keep the peer open and unread so writes
        // fail with WouldBlock rather than the CLI's normal broken-pipe exit.
        #[cfg(target_os = "macos")]
        let (_peer, full) = {
            use std::{io::Write, os::unix::net::UnixStream};
            let (peer, mut writer) = UnixStream::pair().unwrap();
            writer.set_nonblocking(true).unwrap();
            loop {
                if let Err(e) = writer.write_all(&[0; 8192]) {
                    assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock);
                    break;
                }
            }
            (peer, std::os::fd::OwnedFd::from(writer))
        };
        let result = shiki_command()
            .arg("run")
            .arg(&main)
            .args(["--target", target, "--format", "json"])
            .stdout(full)
            .output()
            .unwrap();
        assert!(!result.status.success(), "{target}");
        let diag: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
        assert_eq!(diag["code"], "SHK-R006", "{target}: {diag}");
        assert_eq!(diag["span"]["file"], lib.to_str().unwrap());
        assert_eq!(diag["span"]["startByte"], source.find("println").unwrap());
    }
}

// Built executables, WASI modules and JavaScript programs report runtime
// errors at the same `path:line:column` as `shiki run` (ADR 0128).
#[test]
fn built_artifacts_report_runtime_errors_with_source_positions() {
    let dir = tempdir().unwrap();
    let run_in = |args: &[&str]| {
        shiki_command()
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap()
    };
    fs::write(
        dir.path().join("checks.shiki"),
        "// 範囲の検査\npub fn check(n: Int) -> Int {\n  if n > 9 { panic(\"too big: {n}\") }\n  n\n}\n",
    )
    .unwrap();
    let programs = [
        // The full runtime, with multi-byte characters before the column.
        (
            "full.shiki",
            "fn main() effects { Console } {\n  let s = \"式式\"; println(s + \"a\"); println(Int.MAX + s.len())\n}\n",
        ),
        // The direct path.
        (
            "direct.shiki",
            "fn f(n: Int) -> Int { n * 3 }\nfn main() effects { Console } {\n  let mut i = 1\r\n  while true { i = f(i) }\n}\n",
        ),
        // A failure inside an imported module.
        (
            "imported.shiki",
            "import checks\nfn main() effects { Console } {\n  println(checks.check(3))\n  println(checks.check(12))\n}\n",
        ),
        // Unbounded recursion: JavaScript reports its exhausted engine stack
        // as the call depth limit at the same function (ADR 0129).
        (
            "recursion.shiki",
            "fn down(n: Int) -> Int { 1 + down(n + 1) }\nfn main() effects { Console } {\n  println(\"start\")\n  println(down(0))\n}\n",
        ),
        (
            "result.shiki",
            "fn main() -> Result[Unit, String] effects { Console } {\n  println(\"ran\")\n  Err(\"bad\")\n}\n",
        ),
        // A default body that a second instance of a generic trait inherits
        // runs as a moved copy, reported at its source text (ADR 0161).
        (
            "instance.shiki",
            "trait L[T] {\n  fn ratio(self: Self, x: T) -> Int {\n    let n = x.len()\n    10 / n\n  }\n}\nstruct P { n: Int }\nimpl L[Array[Int]] for P {}\nimpl L[String] for P {}\nfn main() effects { Console } {\n  println(L[Array[Int]].ratio(P { n: 1 }, [1, 2]))\n  println(L[String].ratio(P { n: 1 }, \"\"))\n}\n",
        ),
    ];
    for (file, source) in programs {
        fs::write(dir.path().join(file), source).unwrap();
        let expected = run_in(&["run", file]);
        assert_eq!(expected.status.code(), Some(1), "{file}");
        let stderr = String::from_utf8_lossy(&expected.stderr).into_owned();
        assert!(
            stderr.contains(".shiki:") && stderr.contains(": error[SHK-R"),
            "{stderr}"
        );
        if file == "instance.shiki" {
            assert!(
                stderr.starts_with("instance.shiki:4:5: error[SHK-R002]"),
                "{stderr}"
            );
        }
        let stem = file.trim_end_matches(".shiki");
        let check = |what: &str, out: Output| {
            assert_eq!(out.status.code(), Some(1), "{what} {file}");
            assert_eq!(out.stdout, expected.stdout, "{what} {file}");
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                stderr,
                "{what} {file}"
            );
        };
        let binary = format!("{stem}.bin");
        // The full runtime needs Stage 2 or the deprecated bundle (ADR 0368, ADR 0373).
        let built = run_in(&[
            "build",
            file,
            "--target",
            "native",
            "--pipeline",
            "legacy",
            "-o",
            &binary,
        ]);
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        check(
            "native",
            Command::new(dir.path().join(&binary)).output().unwrap(),
        );
        let module = format!("{stem}.wasm");
        let built = run_in(&[
            "build",
            file,
            "--target",
            "wasm",
            "--pipeline",
            "legacy",
            "-o",
            &module,
        ]);
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        check(
            "wasm",
            Command::new("wasmtime")
                .current_dir(dir.path())
                .args([
                    "run",
                    "-W",
                    "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608",
                    "--env=SHIKI_WASM_STACK=8388608",
                    &module,
                ])
                .output()
                .unwrap(),
        );
        let script = format!("{stem}.mjs");
        let built = run_in(&["build", file, "--target", "js", "-o", &script]);
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        check(
            "js",
            Command::new("node")
                .current_dir(dir.path())
                .arg(&script)
                .output()
                .unwrap(),
        );
    }
}

#[test]
fn standalone_modules_match_without_host_access() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/portable.shiki");
    for target in ["interpreter", "native", "wasm"] {
        let result = cli(&["run", file, "--target", target]);
        assert!(
            result.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            result.stdout,
            "Ok(\"2026年01月01日 09:00:00+09:00\")\n".as_bytes()
        );
        assert!(result.stderr.is_empty());
    }
}

/// The diagnostic without the position where `deep` reaches the depth limit on
/// Wasm. `deep` recurses through a library function, which takes a frame of its
/// own there and none in the evaluator, so another call is the last one
/// (ADR 0357).
fn comparable(target: &str, source: &str, stderr: &[u8]) -> serde_json::Value {
    let text = String::from_utf8_lossy(stderr);
    if target != "wasm" || !source.contains("println(deep(") {
        return serde_json::Value::String(text.into_owned());
    }
    let mut diagnostic: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(diagnostic["code"], "SHK-R005", "{text}");
    for key in ["line", "column", "endLine", "endColumn", "span"] {
        assert!(diagnostic.as_object_mut().unwrap().remove(key).is_some());
    }
    diagnostic
}

/// Traps inside impl methods, iterator callbacks, options, results and
/// map lookups on the direct path have the interpreter's codes, messages
/// and positions on native and WASM (ADR 0217).
#[test]
fn direct_path_traps_agree_on_native_and_wasm() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("traps.shiki");
    let file = file.to_str().unwrap();
    let head = "struct C { n: Int }\nimpl C {\n  fn down(self: Self, k: Int) -> Int { if k == 0 { 0 } else { 1 + self.down(k - 1) } }\n  fn add(self: Self, k: Int) -> C { C { n: self.n + k, ..self } }\n}\nfn parse(s: String) -> Result[Int, String] { if s == \"1\" { Ok(1) } else { Err(format(\"bad {}\", s)) } }\nfn deep(k: Int) -> Int { if k == 0 { 0 } else { [k].iter().map(fn(x) { deep(x - 1) + 1 }).sum() } }\n";
    for body in [
        "println(C { n: 1 }.down(9990))",
        "println(C { n: 1 }.down(20000))",
        "println(C { n: Int.MAX }.add(1))",
        "println(deep(20000))",
        "println([1, Int.MAX].iter().map(fn(x) { x + 1 }).collect())",
        "println([Int.MAX, 1].iter().sum())",
        "println((Int.MIN..=Int.MAX).count())",
        "let n = 0 - 2\n  println([1, 2].iter().take(n).count())",
        "let o: Option[Int] = None\n  println(o.unwrap())",
        "println(parse(\"x\").unwrap())",
        "println(parse(\"éééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééééé\").unwrap())",
        "println(parse(\"x\").expect(\"no number\"))",
        "let m: Map[String, Int] = Map.new()\n  println(m.get(\"k\").unwrap())",
    ] {
        let source = format!("{head}fn main() effects {{ Console }} {{\n  {body}\n}}\n");
        fs::write(file, &source).unwrap();
        let run = |target| cli(&["run", file, "--target", target, "--format", "json"]);
        let reference = run("interpreter");
        for target in ["native", "wasm"] {
            let out = run(target);
            assert_eq!(
                out.status.code(),
                reference.status.code(),
                "{target} {source}"
            );
            assert_eq!(out.stdout, reference.stdout, "{target} {source}");
            assert_eq!(
                comparable(target, &source, &out.stderr),
                comparable(target, &source, &reference.stderr),
                "{target} {source}"
            );
        }
    }
}

/// Programs over `Result[Struct, String]`, `Option[Struct]` and enums stay
/// on the direct path (#257, ADR 0250), and their failed unwraps, `expect`,
/// compound assertions, depth limits inside callbacks and impl methods of
/// enums, overflows in callbacks and `Err` from `main` have the
/// interpreter's codes, messages and positions on native and WASM.
#[test]
fn enums_and_results_agree_on_native_and_wasm() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("results.shiki");
    let file = file.to_str().unwrap();
    let head = "struct U { name: String, age: Int }\nenum E { A(Int), B { s: String }, C }\nimpl E {\n  fn depth(self: Self, k: Int) -> Int { if k == 0 { 0 } else { 1 + self.depth(k - 1) } }\n}\nfn parse(s: String) -> Result[U, String] { match s.to_int() { Some(n) => Ok(U { name: s, age: n }), None => Err(format(\"bad {}\", s)) } }\nfn deep(k: Int) -> Option[Int] { if k == 0 { Some(0) } else { Some(k).and_then(fn(x) { deep(x - 1) }) } }\n";
    let long = "a".repeat(100);
    let main = |body: &str| format!("{head}fn main() effects {{ Console }} {{\n  {body}\n}}\n");
    let mut sources: Vec<String> = [
        "println(parse(\"x\").unwrap())",
        "println(parse(\"1\").unwrap_err())",
        "println(parse(\"x\").expect(\"need a number\"))",
        "let o: Option[U] = None\n  println(o.expect(\"no user\"))",
        "println(E.A(1).depth(9990))",
        "println(E.A(1).depth(20000))",
        "println(deep(9000))",
        "println(deep(20000))",
        "assert E.A(1) == E.C",
        &format!("assert parse(\"{long}\") == parse(\"1\")"),
        "assert Some(E.B { s: \"q\" }) != Some(E.B { s: \"q\" })",
        "println(Some(Int.MAX).map(fn(x) { x + 1 }))",
        "let r: Result[Int, E] = Err(E.C)\n  println(r.map_err(fn(e) { e.depth(30000) }))",
        "let e = E.B { s: \"\\u{7}tab\\t\" }\n  println([e, E.C])\n  assert e == E.C",
    ]
    .iter()
    .map(|body| main(body))
    .collect();
    sources.push(format!(
        "{head}fn main() -> Result[Unit, E] effects {{ Console }} {{\n  println(1)\n  Err(E.B {{ s: \"boom\" }})\n}}\n"
    ));
    sources.push(format!(
        "{head}fn main() -> Option[U] effects {{ Console }} {{\n  let u = parse(\"x\").ok()?\n  Some(u)\n}}\n"
    ));
    for source in sources {
        fs::write(file, &source).unwrap();
        let run = |target| cli(&["run", file, "--target", target, "--format", "json"]);
        let reference = run("interpreter");
        for target in ["native", "wasm"] {
            let out = run(target);
            assert_eq!(
                out.status.code(),
                reference.status.code(),
                "{target} {source}"
            );
            assert_eq!(out.stdout, reference.stdout, "{target} {source}");
            assert_eq!(
                comparable(target, &source, &out.stderr),
                comparable(target, &source, &reference.stderr),
                "{target} {source}"
            );
        }
    }
}

#[test]
fn full_runtime_place_traps_agree_with_the_interpreter() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("places.shiki");
    let file = file.to_str().unwrap();
    let head = "struct P { xs: Array[Int], n: Int, f: F64 }\nstruct W { ps: Array[P] }\nfn loud(i: Int) -> Int effects { Console } { println(\"index \" + i.to_string()); i }\n";
    for body in [
        "w.ps[3].xs[loud(0)] = 5",
        "w.ps[0].xs[loud(5)] += loud(1)",
        "w.ps[loud(0)].xs[loud(1)] -= 1\n  println(w.ps[0].xs)\n  w.ps[0].n += Int.MAX",
        "w.ps[0].f /= 0.0\n  println(w.ps[0].f)\n  println(w.ps[0].xs[loud(2)])",
        "let n = w.ps[0].n\n  println(w.ps[n].n)",
    ] {
        let source = format!(
            "{head}async fn main() effects {{ Async, Console }} {{\n  let mut w = W {{ ps: [P {{ xs: [1, 2], n: 1, f: 1.5 }}] }}\n  {body}\n}}\n"
        );
        fs::write(file, &source).unwrap();
        let run = |target| cli(&["run", file, "--target", target, "--format", "json"]);
        let reference = run("interpreter");
        assert!(!reference.status.success(), "{source}");
        for target in ["native", "wasm"] {
            let out = run(target);
            assert_eq!(
                out.status.code(),
                reference.status.code(),
                "{target} {source}"
            );
            assert_eq!(out.stdout, reference.stdout, "{target} {source}");
            assert_eq!(out.stderr, reference.stderr, "{target} {source}");
        }
    }
}

const NON_FINITE_FORMATS: &str = r#"fn show(t: String, x: F64) -> String { format(t, x) }
fn main() effects { Console } {
  for x in [1.0 / 0.0, -1.0 / 0.0, 0.0 / 0.0, 2.5] {
    println(format("[{:.2}] [{:>8.2}] [{:08.2}] [{:+.1}] [{:e}] [{:.2E}] [{:g}] [{:,.2}]", x, x, x, x, x, x, x, x))
    println(show("{:<9.3f}|", x))
  }
}"#;

const SHADOWED_PRINT: &str = r#"fn main() effects { Console } {
  let println = fn(x: Int) { }
  println(42)
  let format = fn(x: Int) { x * 2 }
  print(format(21))
}"#;

const SHADOWED_PRINT_PARAM: &str = r#"fn run(print: fn(Int) -> Int) -> Int { print(1) }
fn main() effects { Console } {
  println(run(fn(x: Int) { x + 1 }))
}"#;

const HIGHER_ORDER: &str = r#"fn apply(f: fn(fn(Int) -> Int) -> Int) -> Int { f(fn(x: Int) { x + 1 }) }
fn twice(g: fn(Int) -> Int) -> Int { g(g(1)) }
fn main() effects { Console } {
  println(apply(twice))
  let h = fn(g: fn(Int) -> Int) { g(5) }
  println(h(fn(x: Int) { x * 2 }))
}"#;

const UNREACHABLE_RUNTIME_ONLY: &str = r#"generator fn pair(n: Int) -> Iterator[Int] {
  yield n
  yield n + 1
}
async fn later() -> Int effects { Async } { 1 }
fn tidy() effects { Console } {
  defer { println("x") }
  println("y")
}
fn main() effects { Console } {
  println(1)
}"#;

const TAKE_SKIP_DIRECT: &str = r#"fn main() effects { Console } {
  let xs = [5, 3, 8, 1, 9]
  let ys = xs.skip(1).take(3)
  for y in ys { println(y) }
  println(xs.take(0).len() + xs.skip(99).len())
  println(xs.take(Int.MAX).len() + xs.skip(0).len())
  let fs = [0.5, 1.5]
  println(fs.skip(1)[0])
  let names = ["a", "b"]
  println(names.take(1)[0] + names.skip(1)[0])
}"#;

const STREAMED_JOIN: &str = r#"async fn slow(name: String, steps: Int) -> Int effects { Async, Clock, Console } {
  for i in 0..<steps {
    println((name, i))
    let _ = await Task.sleep(700)
  }
  steps
}

async fn quick(name: String) -> Int effects { Async, Console } {
  println((name, "done"))
  1
}

async fn main() effects { Async, Clock, Console } {
  println("start")
  println(await Task.join(quick("q"), slow("a", 3), slow("b", 2)))
}"#;

/// A task group writes the output of its first unfinished task while the
/// group runs, and the whole output keeps the argument order (ADR 0166).
#[test]
fn task_groups_stream_output_in_argument_order() {
    use std::io::{BufRead, BufReader, Read};
    let dir = tempdir().unwrap();
    let file = dir.path().join("stream.shiki");
    fs::write(&file, STREAMED_JOIN).unwrap();
    for target in ["interpreter", "js", "native", "wasm"] {
        let mut child = shiki_command()
            .args(["run", file.to_str().unwrap(), "--target", target])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut seen = String::new();
        while !seen.ends_with("(\"a\", 1)\n") {
            assert_ne!(out.read_line(&mut seen).unwrap(), 0, "{target}: {seen}");
        }
        // The second step of the head task arrived before the group ended.
        assert!(child.try_wait().unwrap().is_none(), "{target}: {seen}");
        out.read_to_string(&mut seen).unwrap();
        assert!(child.wait().unwrap().success(), "{target}");
        assert_eq!(
            seen,
            "start\n(\"q\", \"done\")\n(\"a\", 0)\n(\"a\", 1)\n(\"a\", 2)\n(\"b\", 0)\n(\"b\", 1)\n[1, 3, 2]\n",
            "{target}"
        );
    }
}

/// Functions that only an operator, a `Display` hook, a codec, a method, a
/// closure, a function value or a `for` loop reaches, and two that nothing
/// reaches (ADR 0211).
const REACHED: &str = r#"struct Money { cents: Int }
impl Add for Money {
  type Output = Money
  fn add(self: Money, other: Money) -> Money { Money { cents: sum_cents(self.cents, other.cents) } }
}
impl Display for Money { fn to_string(self: Self) -> String { label(self.cents) } }
struct Retry { @serde(default = fallback_retries) retries: Int }
enum Shape { Dot, Square(Int) }
impl Shape { fn area(self: Self) -> Int { match self { Shape.Dot => 0, Shape.Square(n) => square(n) } } }
fn sum_cents(a: Int, b: Int) -> Int { a + b }
fn label(n: Int) -> String { "$" + n.to_string() }
fn fallback_retries() -> Int { 3 }
fn square(n: Int) -> Int { n * n }
fn double(x: Int) -> Int { x * 2 }
fn closure_only(x: Int) -> Int { x + 100 }
generator fn upto(n: Int) -> Iterator[Int] {
  let mut i = 0
  while i < n {
    yield i
    i += 1
  }
}
fn never_called() -> String { "UNREACHED_MARKER" }
fn never_called_either(n: Int) -> Int { never_called().len() + n }
fn main() effects { Console } {
  println(Money { cents: 5 } + Money { cents: 7 })
  let r: Result[Retry, String] = Json.decode("{}")
  match r {
    Ok(v) => println(v.retries),
    Err(e) => println(e),
  }
  println(Shape.Square(4).area())
  println([1, 2, 3].iter().map(double).collect())
  let f = fn(x: Int) { closure_only(x) }
  println(f(1))
  for i in upto(3) { println(i) }
}
"#;

const REACHED_OUTPUT: &str = "$12\n3\n16\n[2, 4, 6]\n101\n0\n1\n2\n";

#[test]
fn only_reachable_functions_are_lowered() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("reach.shiki");
    fs::write(&file, REACHED).unwrap();
    let js = dir.path().join("reach.mjs");
    let out = cli(&[
        "build",
        file.to_str().unwrap(),
        "--target",
        "js",
        "-o",
        js.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    let js = fs::read_to_string(js).unwrap();
    assert!(!js.contains("UNREACHED_MARKER"));
    assert!(js.contains("\"$\""));
    let out = cli(&["run", file.to_str().unwrap()]);
    assert_eq!(String::from_utf8_lossy(&out.stdout), REACHED_OUTPUT);
    // A function that nothing reaches may use what the target lacks.
    fs::write(
        &file,
        "extern \"C\" fn twice(n: Int) -> Int effects { Unsafe }\nasync fn never() -> Result[Int, String] effects { Async, Unsafe } { await twice(21) }\nfn main() effects { Console } { println(1) }\n",
    )
    .unwrap();
    let out = cli(&["run", file.to_str().unwrap(), "--target", "js"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"1\n");
}

#[test]
fn reachable_functions_run_on_every_target() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("reach.shiki");
    fs::write(&file, REACHED).unwrap();
    for target in ["js", "native", "wasm"] {
        let out = cli(&["run", file.to_str().unwrap(), "--target", target]);
        assert!(out.status.success(), "{target} {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            REACHED_OUTPUT,
            "{target}"
        );
    }
}

/// Array.take/skip agree on the interpreter, both native paths (the direct
/// subset and the full runtime), WASM and JavaScript, including the trap.
#[test]
fn array_take_and_skip_agree_on_every_target() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("take.shiki");
    let file = file.to_str().unwrap();
    let full = "fn main() effects { Console } {\n  println(([[1], [2, 3]].skip(1), [\"a\"].take(5)))\n  println([1].take(1))\n}";
    for (source, ok) in [
        (TAKE_SKIP_DIRECT.to_owned(), true),
        (full.to_owned(), true),
        (TAKE_SKIP_DIRECT.replace("skip(99)", "skip(-1)"), false),
        (TAKE_SKIP_DIRECT.replace("take(0)", "take(Int.MIN)"), false),
        (full.replace("take(5)", "take(-5)"), false),
    ] {
        fs::write(file, &source).unwrap();
        let run = |target| cli(&["run", file, "--target", target, "--format", "json"]);
        let reference = run("interpreter");
        assert_eq!(reference.status.success(), ok, "{source}");
        for target in ["native", "wasm", "js"] {
            let out = run(target);
            assert_eq!(
                out.status.code(),
                reference.status.code(),
                "{target} {source}"
            );
            assert_eq!(out.stdout, reference.stdout, "{target} {source}");
            assert_eq!(out.stderr, reference.stderr, "{target} {source}");
        }
    }
}

/// Arrays and vectors of F64 and Int: the direct native subset.
const ELEMENTWISE_DIRECT: &str = r#"fn show(xs: Array[F64]) effects { Console } {
  for x in xs { print(format("{} ", x)) }
  println("")
}
fn ints(xs: Array[Int]) effects { Console } {
  for x in xs { print(format("{} ", x)) }
  println("")
}
fn scaled(v: Vector[F64, 3], k: F64) -> Vector[F64, 3] { v * k }
fn main() effects { Console } {
  let a = [1.0, 2.0, 3.0]
  let b = [0.5, 0.25, 4.0]
  show(a + b)
  show(a * 2.0 - b / 4.0)
  show(10.0 - -a)
  for x in a < b { print(x) }
  for x in 2.0 >= a { print(x) }
  println(a == b)
  let xs = [1, 2, 3]
  ints(xs * 3 + xs)
  ints(10 / -xs)
  for x in xs > 1 { print(x) }
  let v: Vector[F64, 3] = [1.0, 2.0, 2.0]
  let w: Vector[F64, 3] = [0.0, 1.0, 0.0]
  show(scaled(v + w, 0.5).to_array())
  println(format("{} {} {} {} {}", v.dot(w), v.norm(), v.sum(), v.len(), v[2]))
  let mut acc = [0.0, 0.0, 0.0]
  acc += a
  acc *= 2.0
  acc -= b
  show(acc)
  let mut q = v
  q[0] = 5.0
  q += w
  show(q.to_array())
  let mut n = [1, 2]
  n *= 4
  ints(n)
  ints([1, 2] + [3])
}"#;

/// Matrices, quantities, narrow floats and nested arrays use the full
/// runtime on native.
const ELEMENTWISE_FULL: &str = r#"fn main() effects { Console } {
  let m: Matrix[F64, 2, 3] = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]
  let v: Vector[F64, 3] = [1.0, 2.0, 2.0]
  println(m.matmul(m.transpose()))
  println((m.mul_vec(v), m * 2.0 + m, -m, m < 3.0, m.rows(), m.cols()))
  let ints: Matrix[Int, 2, 2] = [[1, 2], [3, 4]]
  println(ints.matmul(ints) - ints)
  let d = [Quantity[F64, Meter](1.0), Quantity[F64, Meter](3.0)]
  let t = [Quantity[F64, Second](2.0), Quantity[F64, Second](4.0)]
  println((d / t, d + d, 2.0 * d, d / Quantity[F64, Second](2.0)))
  let r: Vector[Quantity[F64, Meter], 2] = [Quantity[F64, Meter](3.0), Quantity[F64, Meter](4.0)]
  println((r.norm(), r.dot(r), r.sum()))
  let f = [1.0f32, 3.0f32]
  println((f / 3.0f32, f * f - f))
  println([[1, 2], [3, 4]] * [[2, 2], [2, 2]])
  println([1, Int.MAX] + 1)
}"#;

/// Elementwise operators and vector and matrix methods (ADR 0107) agree on
/// the interpreter, native, WASM and JavaScript, including their traps.
#[test]
fn elementwise_operators_agree_on_every_target() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("elementwise.shiki");
    let file = file.to_str().unwrap();
    for (source, ok) in [
        (
            ELEMENTWISE_DIRECT.replace("[1, 2] + [3]", "[1, 2] + [3, 4]"),
            true,
        ),
        (ELEMENTWISE_DIRECT.to_owned(), false),
        (
            ELEMENTWISE_DIRECT.replace("10 / -xs", "10 / (xs - 2)"),
            false,
        ),
        (
            ELEMENTWISE_FULL.replace("[1, Int.MAX] + 1", "[1, 2] + 1"),
            true,
        ),
        (ELEMENTWISE_FULL.to_owned(), false),
        (
            include_str!("../../../benchmarks/stencil/cavity_elementwise.shiki").to_owned(),
            true,
        ),
        (
            r#"struct Boxed { d: Array[Quantity[F64, Meter]] }
fn main() effects { Console } {
  let mut d = [Quantity[F64, Meter](2.0)]
  d *= Quantity[F64, One](3.0)
  println(d)
  let mut t = [Quantity[F64, Kelvin](300.0)]
  t += Quantity[F64, DeltaKelvin](10.0)
  println(t)
  let mut b = Boxed { d: [Quantity[F64, Meter](4.0)] }
  b.d *= Quantity[F64, One](5.0)
  println(b.d)
  let mut v: Vector[F64, 2] = [1.0, 2.0]
  v += [3.0, 4.0]
  println(v)
}
"#
            .to_owned(),
            true,
        ),
    ] {
        fs::write(file, &source).unwrap();
        let run = |target| cli(&["run", file, "--target", target, "--format", "json"]);
        let reference = run("interpreter");
        assert_eq!(reference.status.success(), ok, "{source}");
        for target in ["native", "wasm", "js"] {
            let out = run(target);
            assert_eq!(
                out.status.code(),
                reference.status.code(),
                "{target} {source}"
            );
            assert_eq!(out.stdout, reference.stdout, "{target} {source}");
            assert_eq!(out.stderr, reference.stderr, "{target} {source}");
        }
    }
}

const SOA_TRAPS: &str = r#"struct P { x: F64, id: Int }
fn main() effects { Console } {
  let mut xs = Soa.from_array([P { x: 1.0, id: 1 }, P { x: 2.0, id: 2 }])
  println(xs.len())
  xs.id[0] += 1
  println(xs.x[1] + xs[0].id.to_f64())
}"#;

/// Struct-of-arrays bounds, column lengths, capacities and overflow trap
/// with the same message on the interpreter, native (direct path and full
/// runtime), WASM and JavaScript (ADR 0109).
#[test]
fn soa_traps_agree_on_every_target() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("soa.shiki");
    let file = file.to_str().unwrap();
    let full = SOA_TRAPS
        .replace("x: F64, id: Int", "x: F64, id: Int, tag: Option[Int]")
        .replace("id: 1 }", "id: 1, tag: Some(1) }")
        .replace("id: 2 }", "id: 2, tag: None }");
    let mut cases = vec![
        (SOA_TRAPS.to_owned(), true),
        (full.clone(), true),
        (
            r#"struct P { x: Int }
fn main() effects { Console } {
  let xs: Soa[P] = Soa.with_capacity(5000000000)
  println(xs.len())
}"#
            .to_owned(),
            true,
        ),
        (
            r#"struct S { toString: Int }
fn main() effects { Console } {
  let empty: Soa[S] = Soa.new()
  println(empty.toString.len())
  let one = empty.push(S { toString: 42 })
  println(one.toString)
}"#
            .to_owned(),
            true,
        ),
    ];
    for (from, to) in [
        ("xs.id[0] += 1", "println(xs[2].id)"),
        ("xs.id[0] += 1", "xs[-1] = xs[0]"),
        ("xs.id[0] += 1", "xs.x = [1.0, 2.0, 3.0]"),
        ("xs.id[0] += 1", "xs.id[5] = 1"),
        ("xs.id[0] += 1", "xs[3].x = 1.0"),
        ("xs.id[0] += 1", "let e: Soa[P] = Soa.with_capacity(-2)"),
        ("xs.id[0] += 1", "xs.id[0] += Int.MAX"),
        // The same writes inside numeric loops (the interpreter's fast path).
        ("xs.id[0] += 1", "for i in 0..<3 { xs.id[i] = i }"),
        (
            "xs.id[0] += 1",
            "for i in 0..<2 { xs.id[1 - i] += Int.MAX }",
        ),
        (
            "xs.id[0] += 1",
            "for i in 0..<3 { xs.x[0] = xs.x[0] + xs.x[i] }",
        ),
        (
            "xs.id[0] += 1",
            "let c = Soa.from_columns(P { x: [1.0], id: [1, 2] })",
        ),
    ] {
        cases.push((SOA_TRAPS.replace(from, to), false));
        if !to.contains("from_columns") {
            cases.push((full.replace(from, to), false));
        }
    }
    for (source, ok) in cases {
        fs::write(file, &source).unwrap();
        let run = |target| cli(&["run", file, "--target", target, "--format", "json"]);
        let reference = run("interpreter");
        assert_eq!(reference.status.success(), ok, "{source}");
        for target in ["native", "wasm", "js"] {
            let out = run(target);
            assert_eq!(
                out.status.code(),
                reference.status.code(),
                "{target} {source}"
            );
            assert_eq!(out.stdout, reference.stdout, "{target} {source}");
            assert_eq!(out.stderr, reference.stderr, "{target} {source}");
        }
    }
}

const SORTING: &str = r#"import std.order
fn main() effects { Console } {
  let xs = [5, 1, 4, 1, 5, 9, 2, 6]
  let s = xs.sorted()
  println((s.binary_search(5), s.binary_search(3), xs.top_k(3), xs.bottom_k(2)))
  println((xs.partition(fn(x: Int) { x > 3 }), xs.iter().group_by_key(fn(x: Int) { x % 2 })))
  let pairs = [(1, "b"), (0, "c"), (1, "a")]
  println(pairs.sort_by_key(fn(p: (Int, String)) { (order.Reverse(p.0), p.1) }))
  println(pairs.iter().top_k_by_key(2, fn(p: (Int, String)) { (p.0, order.Reverse(p.1)) }))
  println(s.binary_search_by_key(4, fn(x: Int) { 12 / (x - 5) }))
}"#;

/// The sorting helpers (ADR 0091) agree on the interpreter, native, WASM
/// and JavaScript, including a negative k and a trap inside a key callback.
#[test]
fn sorting_helpers_agree_on_every_target() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("sorting.shiki");
    let file = file.to_str().unwrap();
    for (source, ok) in [
        (SORTING.replace("12 / (x - 5)", "x"), true),
        (SORTING.to_owned(), false),
        (SORTING.replace("top_k(3)", "top_k(-3)"), false),
        (
            SORTING.replace("top_k_by_key(2", "top_k_by_key(Int.MIN"),
            false,
        ),
    ] {
        fs::write(file, &source).unwrap();
        let run = |target| cli(&["run", file, "--target", target, "--format", "json"]);
        let reference = run("interpreter");
        assert_eq!(reference.status.success(), ok, "{source}");
        for target in ["native", "wasm", "js"] {
            let out = run(target);
            assert_eq!(
                out.status.code(),
                reference.status.code(),
                "{target} {source}"
            );
            assert_eq!(out.stdout, reference.stdout, "{target} {source}");
            assert_eq!(out.stderr, reference.stderr, "{target} {source}");
        }
    }
}

/// Exercise the same collection updates across a generic call.
fn with_generic_call(source: &str) -> String {
    let end = source.trim_end().rfind('}').unwrap();
    format!(
        "{}  println(full_runtime_id(0))\n}}\nfn full_runtime_id[T](x: T) -> T {{ x }}\n",
        &source[..end]
    )
}

const COLLECTIONS: [&str; 4] = [
    include_str!("../../../benchmarks/collections/map_accumulate.shiki"),
    include_str!("../../../benchmarks/collections/map_remove.shiki"),
    include_str!("../../../benchmarks/collections/set_update.shiki"),
    include_str!("../../../benchmarks/collections/map_nested.shiki"),
];

/// The program of ADR 0247: a type parameter that only plain data can
/// stand for moves at its last use, and the native code builds variants in
/// one allocation, borrows a matched local whose arm reassigns it, and
/// computes Char tests and `is_empty` in place.
const PLAIN_PARAMETERS: &str = r#"trait Step {
  fn step(self: Self, i: Int) -> Self
}

struct Acc { xs: Array[Int], n: Int }

impl Step for Acc {
  fn step(self: Self, i: Int) -> Self {
    let mut a = self
    a.xs[0] = a.xs[0] + i
    a.n += i
    a
  }
}

trait Hook {
  fn hook(self: Self, i: Int) -> Self
}

struct Fun { f: fn(Int) -> Int, n: Int }

impl Hook for Fun {
  fn hook(self: Self, i: Int) -> Self { Fun { n: (self.f)(self.n + i), ..self } }
}

fn steps[B: Step](start: B, n: Int) -> B {
  let mut b = start
  for i in 0..<n { b = b.step(i) }
  b
}

fn hooks[H: Hook](start: H, n: Int) -> H {
  let mut h = start
  for i in 0..<n { h = h.hook(i) }
  h
}

enum Tree { Leaf(Int), Node(Tree, Tree) }

fn walk(t: Tree, bits: Array[Bool]) -> Int {
  let mut cur = t
  let mut out = 0
  for b in bits {
    cur = match cur {
      Node(l, r) => if b { r } else { l },
      Leaf(_) => cur,
    }
    match cur {
      Leaf(v) => {
        out = out * 10 + v
        cur = t
      },
      Node(_, _) => {},
    }
  }
  out
}

struct Tape { cells: Array[Int], pos: Int }

fn run(t: Tape, n: Int) -> Tape {
  if n == 0 { return t }
  let Tape { cells: mut cells, pos: mut pos } = t
  cells[pos] = cells[pos] + n
  pos = (pos + 1) % cells.len()
  let next = run(Tape { cells: cells, pos: pos }, n - 1)
  Tape { cells: next.cells, pos: next.pos }
}

fn main() effects { Console, State } {
  let a = Acc { xs: [0], n: 0 }
  let b = steps(a, 4)
  let c = steps(b, 2)
  println((a.xs[0], b.xs[0], b.n, c.xs[0], c.n))
  let f = hooks(Fun { f: fn(x: Int) { x * 2 }, n: 1 }, 3)
  println(f.n)
  let t = Node(Node(Leaf(1), Leaf(2)), Leaf(3))
  println(walk(t, [false, false, true, false, true, true, false]))
  let cell = Cell.new('7')
  let mut digits = 0
  for ch in "a1b22".chars() {
    cell.set(ch)
    if cell.get().is_ascii_digit() { digits += 1 }
  }
  println(digits)
  let mut stack = [(1, 'a'), (2, 'b')]
  let mut seen = 0
  while !stack.is_empty() {
    let (top, rest) = stack.pop().unwrap()
    stack = rest
    seen = seen * 10 + top.0
  }
  println((seen, stack.is_empty()))
  let tape = run(Tape { cells: [0, 0, 0], pos: 0 }, 5)
  println((tape.cells, tape.pos))
}
"#;

#[test]
fn native_plain_type_parameters_and_borrowed_matches_match_interpreter() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("plain_parameters.shiki");
    fs::write(&path, PLAIN_PARAMETERS).unwrap();
    let interp = cli(&["run", path.to_str().unwrap()]);
    assert!(
        interp.status.success(),
        "{}",
        String::from_utf8_lossy(&interp.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&interp.stdout),
        "(0, 6, 6, 7, 7)\n16\n1323\n3\n(21, true)\n([7, 5, 3], 2)\n"
    );
    let native = cli(&["run", path.to_str().unwrap(), "--target", "native"]);
    assert!(
        native.status.success(),
        "{}",
        String::from_utf8_lossy(&native.stderr)
    );
    assert_eq!(native.stdout, interp.stdout);
}

#[test]
fn native_map_and_set_self_updates_match_the_interpreter() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("collections.shiki");
    let snapshots = r#"fn main() effects { Console } {
      let mut m: Map[Int, Array[Int]] = Map.new()
      for i in 0..<50 { m = m.insert(i, [i]) }
      let before = m
      m = m.remove(3)
      m = m.remove(-1)
      m = m.insert(4, [40, 41])
      let mut s: Set[Int] = Set.new()
      for i in 0..<50 { s = s.insert(i) }
      let all = s
      s = s.remove(7)
      s = s.insert(7)
      s = s.remove(8)
      println(before.get(3))
      println(m.get(3))
      println(before.get(4))
      println(m.get(4))
      println(m.len() * 100 + before.len())
      println(all.contains(8) && !s.contains(8) && s.contains(7))
      println(s.len() * 100 + all.len())
    }"#;
    let full: Vec<String> = COLLECTIONS
        .iter()
        .chain([&snapshots])
        .map(|s| with_generic_call(s))
        .collect();
    for source in COLLECTIONS
        .iter()
        .chain([&snapshots])
        .copied()
        .chain(full.iter().map(String::as_str))
    {
        fs::write(&file, source).unwrap();
        let run = |target| cli(&["run", file.to_str().unwrap(), "--target", target]);
        let reference = run("interpreter");
        assert!(reference.status.success(), "{source}: {reference:?}");
        let actual = run("native");
        assert!(actual.status.success(), "{source}: {actual:?}");
        assert_eq!(actual.stdout, reference.stdout, "{source}");
    }
}

#[test]
fn native_scalars_preserve_checks_spans_order_and_array_copies() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("direct.shiki");
    for (source, code) in [
        (
            r#"
        fn sum(x: Int) -> Int { if x <= 0 { 0 } else { x + sum(x - 1) } }
        fn main() effects { Console } {
          let mut a = [1,2,3]
          let b = a
          for i in 0..=2 { a[i] += sum(i) }
          assert b[2] == 3 && a[2] == 6
          let mut n = 0
          while n < 3 { println(a[n]); n += 1 }
          a[0] += { a = [20,30]; 2 }
          println(a[0])
          println(a[{ a = [77]; 1 }])
          assert (0.0/0.0) != (0.0/0.0)
          print("式{}"); println(-0.0)
          assert true || (1 / 0 == 0)
        }"#,
            "",
        ),
        (
            r#"fn main() effects { Console } {
                let mut a = (0..<3).map(fn(i: Int) { i.to_f64() }).collect()
                let before = a
                for i in 0..<a.len() {
                    let _ = a
                    a[i] = (before[i] - 1.0).abs()
                }
                println("value " + a[0].to_string() + " original " + before[0].to_string())
            }"#,
            "",
        ),
        (
            r#"fn split(x: Array[F64]) -> (Array[F64], F64, Int) { (x, x[0] + x[1], x.len()) }
            fn main() effects { Console } {
                let pair = split([1.25, -2.5])
                let (first, total, n) = pair
                let (b, _, _) = pair
                let mut a = first
                a[0] = 9.0
                println(format("{} {} {} {}", a[0], b[0], total, n))
                let xs = [2.5, -2.5, 0.5, -0.4, 1.0e20]
                for i in 0..<xs.len() {
                    let x = xs[i]
                    println(format("{:.3f} {:.2e} {:.0E} r{} f{} c{} t{}", x, x, x, x.round(), x.floor(), x.ceil(), x.trunc()))
                }
                println(format("{{{}}} {} {} {}", "s", true, 'c', 7))
            }"#,
            "",
        ),
        ("fn main() effects { Console } { println((1, 2)) }", ""),
        // Closures named like builtins, higher-order function types and
        // unreachable generators, async functions and defer (issue #137).
        (SHADOWED_PRINT, ""),
        (SHADOWED_PRINT_PARAM, ""),
        (HIGHER_ORDER, ""),
        (UNREACHABLE_RUNTIME_ONLY, ""),
        (
            r#"fn main() effects { Console } { println(format("{:.2f} {}", 0.0 / 0.0, { println("later"); 1 })) }"#,
            "",
        ),
        (
            r#"fn main() { let mut s = "é"; for i in 0..<19 { s = s + s }
                let _ = format("{}", s)
                let _ = format("{}!", s) }"#,
            "SHK-R007",
        ),
        (
            r#"fn main() { let mut s = "x"; for i in 0..<21 { s = s + s }
                let _ = format("{}", s) }"#,
            "SHK-R007",
        ),
        (NON_FINITE_FORMATS, ""),
        (
            "fn main() { let _ = (0..<3).map(fn(i: Int) { 2 / (i - 1) }).collect() }",
            "SHK-R002",
        ),
        ("fn main() { let mut a = [1]; a[1] = 1 / 0 }", "SHK-R007"),
        ("fn main() { assert false }", "SHK-R003"),
        // Failed comparisons print both operands identically on every target.
        ("fn main() { assert 1 + 1 == 3 }", "SHK-R003"),
        (
            "fn main() { let a = [1.5, 2.0]; assert a[0] >= 2.0 }",
            "SHK-R003",
        ),
        ("fn main() { assert [1, 2] == [1, 3] }", "SHK-R003"),
        (
            "fn main() { let a: Array[Unit] = [()]; assert a == [] }",
            "SHK-R003",
        ),
        ("fn main() { assert () != () }", "SHK-R003"),
        ("fn main() { assert \"abc\" < \"abb\" }", "SHK-R003"),
        (
            "fn main() { assert Some(\"日本\".repeat(50)) == None }",
            "SHK-R003",
        ),
        ("fn main() { let _ = Int.MAX + 1 }", "SHK-R001"),
        ("fn main() { let _ = -Int.MIN }", "SHK-R001"),
        ("fn main() { let _ = Int.MIN % -1 }", "SHK-R001"),
        ("fn main() { let _ = 1 / 0 }", "SHK-R002"),
        ("fn main() { let _ = [1][-1] }", "SHK-R007"),
        (
            "fn main() effects { Console } { let mut a = [1]; a[2] = { println(3); 1 } }",
            "SHK-R007",
        ),
        (
            "fn main() { let mut a = [1,2]; a[1] = { a = [3]; 10 } }",
            "SHK-R007",
        ),
        (
            "fn f() -> Int { f() } fn main() { let _ = f() }",
            "SHK-R005",
        ),
        (
            "fn f(n: Int) -> Int requires n > 0\n { n } fn main() { let _ = f(0) }",
            "SHK-R004",
        ),
        // A literal or an update of a record with an invariant checks it
        // when it builds the value (ADR 0166).
        (
            "struct R { lo: Int, hi: Int, invariant lo <= hi } fn mk(lo: Int) -> R { R { lo, hi: 1 } } fn main() effects { Console } { println(mk(1).lo); let _ = mk(2) }",
            "SHK-R004",
        ),
        (
            "struct R { lo: Int, hi: Int, invariant lo <= hi } fn up(r: R, d: Int) -> R { R { hi: r.hi - d, ..r } } fn main() effects { Console } { let r = up(R { lo: 0, hi: 5 }, 5); println(r.hi); let _ = up(r, 1) }",
            "SHK-R004",
        ),
    ] {
        fs::write(&file, source).unwrap();
        let run = |target| {
            cli(&[
                "run",
                file.to_str().unwrap(),
                "--target",
                target,
                "--format",
                "json",
            ])
        };
        let reference = run("interpreter");
        let actual = run("native");
        assert_eq!(
            reference.status.success(),
            code.is_empty(),
            "{source}: {reference:?}"
        );
        if !code.is_empty() {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&reference.stderr).unwrap()["code"],
                code,
                "{source}"
            );
        }
        assert_eq!(
            actual.status.code(),
            reference.status.code(),
            "{source}: {actual:?}"
        );
        assert_eq!(actual.stdout, reference.stdout, "{source}");
        assert_eq!(
            String::from_utf8_lossy(&actual.stderr),
            String::from_utf8_lossy(&reference.stderr),
            "{source}"
        );
    }
}

#[test]
fn unsupported_host_task_preserves_the_operation_span() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    // The seed has no native stdin task. Stage 2 and WASI read stdin
    // (ADR 0358), while WASI still delivers no signals.
    for (target, effect, op) in [
        ("native", "Console", "Cli.read_line"),
        ("wasm", "Process", "Signal.next"),
    ] {
        let src = format!(
            "async fn main() effects {{ Async, {effect} }} {{\n  let value = await {op}()\n}}"
        );
        fs::write(&path, &src).unwrap();
        let args = [
            "run",
            path.to_str().unwrap(),
            "--target",
            target,
            "--format",
            "json",
        ];
        let mut command = shiki_command();
        if target == "native" {
            if cfg!(shiki_embedded_stage2)
                || std::env::var_os("SHIKI_TEST_CLI").is_some()
                || std::env::var_os("SHIKI_STAGE2_BIN").is_some()
            {
                let supported = cli(&args);
                assert!(supported.status.success(), "{supported:?}");
            }
            command.env("SHIKI_FRONTEND", "stage0");
        }
        let out = command.args(args).output().unwrap();
        assert!(!out.status.success(), "{target}: {out:?}");
        let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B001");
        assert_eq!(d["span"]["startByte"], src.find(op).unwrap());
        assert!(d["message"].as_str().unwrap().contains(op));
    }
}

/// ADR 0081: compiled targets have no policy, process or signals, so the
/// system operations fail closed before any toolchain runs. ADR 0358 lists
/// what WASI lacks.
#[test]
fn system_operations_fail_closed_on_compiled_targets() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    for (effects, call) in [
        ("Environment", "Sys.cwd()"),
        ("Environment", "Sys.pid()"),
        ("Process", "Signal.next()"),
        ("Network", "Http.shutdown(server)"),
        ("Network", "Http.drain(server, 0)"),
    ] {
        let src = if call.contains("server") {
            format!(
                "async fn main() -> Result[Unit, String] effects {{ Async, {effects} }} {{\n  let server = (await Http.listen(\"127.0.0.1:9\"))?\n  let value = (await {call})?\n  Ok(())\n}}"
            )
        } else {
            format!(
                "async fn main() effects {{ Async, {effects} }} {{\n  let value = await {call}\n}}"
            )
        };
        fs::write(&path, &src).unwrap();
        let op = call.split('(').next().unwrap();
        // Native programs take file, system, signal and network grants from
        // `--policy` (ADR 0183, ADR 0349, #590); WASM still rejects them.
        let targets: &[&str] = &["wasm"];
        for &target in targets {
            let out = cli(&[
                "build",
                path.to_str().unwrap(),
                "--target",
                target,
                "--format",
                "json",
            ]);
            assert!(!out.status.success());
            let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(d["code"], "SHK-B001", "{d}");
            if !op.starts_with("Http.") {
                assert_eq!(d["span"]["startByte"], src.find(op).unwrap(), "{d}");
                assert!(d["message"].as_str().unwrap().contains(op), "{target}: {d}");
            }
        }
    }
}

#[test]
fn suspended_control_flow_matches_the_interpreter() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    let fixtures = [
        (
            r#"
generator fn repeat[T](n: T) -> Iterator[T] {
  while true { yield n }
}
generator fn rows() -> Iterator[Int] {
  let mut total = 0
  for (i, n) in repeat(5).enumerate().skip(1).take(6) {
    defer { total += i }
    if i == 2 { continue }
    if i == 4 { break }
    match Some(n + i) {
      Some(v) if v > 6 => { yield v; yield total },
      Some(v) => { yield -v },
      None => { return }
    }
  }
  yield total
}
generator fn once() -> Iterator[Int] { yield 9; assert false }
fn main() effects { Console } {
  let it = rows()
  println(it.collect())
  println(it.first())
  println(once().take(0).collect())
  println(once().first())
}
"#,
            "[-6, 8, 3, 10]\nSome(-6)\n[]\nSome(9)\n",
            "",
        ),
        (
            r#"
generator fn partial() -> Iterator[Int] {
  let mut done = false
  defer { assert done }
  yield 42
  done = true
}
fn main() effects { Console } {
  defer { println("closed") }
  println(partial().first())
}
"#,
            "closed\n",
            "SHK-R003",
        ),
        (
            r#"
fn fail() { let _ = 1 / 0 }
fn test(x: Option[Int]) -> Option[Int] effects { Console } {
  let mut n = 1
  defer { println(n) }
  n += 1
  defer { n += 1; println("inner") }
  let n = 42
  defer { println(n) }
  Some(x?)
}
fn main() effects { Console } {
  println(test(None))
  defer { println("outer") }
  defer { assert false }
  fail()
}
"#,
            "42\ninner\n3\nNone\nouter\n",
            "SHK-R002",
        ),
        (
            r#"
async fn fact(n: Int) -> Int effects { Async } {
  if n == 0 { return 1 }
  n * await fact(n - 1)
}
async fn skip_range() -> Int effects { Async } {
  // step_by and nth jump over a plain range, so a filter keeps it long.
  (0..=Int.MAX).filter(fn(x: Int) { x < 0 }).count()
}
async fn worker() effects { Async, Clock, Console } {
  defer { let _ = await Task.sleep(1); println("cancelled") }
  while true {}
}
async fn main() effects { Async, Clock, Console } {
  println(await Task.select(Task.sleep(200), Task.sleep(1)))
  println(await Task.timeout(20, worker()))
  println(await Task.timeout(10, skip_range()))
  for n in [1, 2, 3] {
    defer { println(await fact(n)) }
    if n == 2 { continue }
    println(await fact(n + 2))
  }
}
"#,
            "(1, Ok(()))\ncancelled\nErr(\"timeout\")\nErr(\"timeout\")\n6\n1\n2\n120\n6\n",
            "",
        ),
        (
            r#"
async fn main() -> Result[Unit, String] effects { Async, Console } {
  defer { println("closed") }
  Err("portable failure")
}
"#,
            "closed\n",
            "SHK-R011",
        ),
    ];
    for (source, expected, error) in fixtures {
        fs::write(&path, source).unwrap();
        let run = |target| {
            cli(&[
                "run",
                path.to_str().unwrap(),
                "--target",
                target,
                "--format",
                "json",
            ])
        };
        let reference = run("interpreter");
        assert_eq!(reference.stdout, expected.as_bytes(), "{reference:?}");
        assert_eq!(
            reference.status.success(),
            error.is_empty(),
            "{reference:?}"
        );
        assert!(String::from_utf8_lossy(&reference.stderr).contains(error));
        for target in ["native", "wasm"] {
            let out = run(target);
            assert_eq!(
                out.status.code(),
                reference.status.code(),
                "{target}: {out:?}"
            );
            assert_eq!(out.stdout, reference.stdout, "{target}");
            assert_eq!(out.stderr, reference.stderr, "{target}");
        }
    }
}

#[test]
fn async_callbacks_resolve_the_parameter_before_a_shadowed_global() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("callback.shiki");
    fs::write(
        &path,
        r#"
async fn handler(x: Int) -> Int effects { Async } { 0 }
async fn increment(x: Int) -> Int effects { Async } { x + 1 }
async fn run(handler: async fn(Int) -> Int effects { Async | e }) -> Int effects { Async | e } {
  await handler(41)
}
async fn main() effects { Async, Console } {
  println(await run(increment))
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "js", "native", "wasm"] {
        let result = cli(&["run", path.to_str().unwrap(), "--target", target]);
        assert!(result.status.success(), "{target}: {result:?}");
        assert_eq!(result.stdout, b"42\n", "{target}");
    }
}

#[test]
fn portable_codegen_rejects_called_host_functions_and_foreign_stubs() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("local.shiki");
    for (src, marker, targets) in [
        // Stage 2 Native compiles policy-checked `extern "C"` calls since ADR 0350;
        // WASM still rejects foreign stubs.
        (
            r#"extern "C" fn twice(n: Int) -> Int effects { Unsafe }
async fn main() effects { Async, Unsafe } { let result = await twice(21) }"#,
            "twice",
            &["wasm"][..],
        ),
        // Uuid.v4 and Random.bytes run on native and WASM since ADR 0188;
        // Native compiles Http.get via shiki-host-providers since #590, while
        // WASM has no host there.
        (
            r#"async fn main() effects { Async, Network } { let result = await Http.get("127.0.0.1:80", "/") }"#,
            "Http.get",
            &["wasm"][..],
        ),
    ] {
        fs::write(&path, src).unwrap();
        for &target in targets {
            let result = cli(&[
                "build",
                path.to_str().unwrap(),
                "--target",
                target,
                "--format=json",
            ]);
            let diagnostic: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
            assert_eq!(diagnostic["code"], "SHK-B001", "{diagnostic}");
            if marker == "twice" {
                assert_eq!(diagnostic["span"]["startByte"], src.find(marker).unwrap());
            } else if target == "native" {
                // Stage 0 stops at the async function itself (ADR 0368).
                assert_eq!(diagnostic["actualRoute"], "unsupported", "{diagnostic}");
                assert_eq!(diagnostic["span"]["startByte"], src.find("main").unwrap());
            } else {
                assert!(
                    diagnostic["message"].as_str().unwrap().contains(marker),
                    "{diagnostic}"
                );
            }
        }
    }
}

#[test]
fn option_result_and_power_preserve_traps_and_cleanup_across_targets() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("fallible.shiki");
    for (expr, code) in [
        ("empty.unwrap()", "SHK-R003"),
        ("bad.expect(\"値が必要\")", "SHK-R003"),
        ("2 ** Int.MAX", "SHK-R001"),
        ("1 ** -2", "SHK-R007"),
    ] {
        let src = format!(
            r#"fn main() effects {{ Console }} {{
            let empty:Option[Int]=None
            let bad:Result[Int,String]=Err("bad")
            let value=loop {{
                defer {{ println("cleanup") }}
                break {expr}
            }}
            println(value)
        }}"#
        );
        fs::write(&path, &src).unwrap();
        let run = |target| {
            cli(&[
                "run",
                path.to_str().unwrap(),
                "--target",
                target,
                "--format=json",
            ])
        };
        let baseline = run("interpreter");
        assert_eq!(baseline.status.code(), Some(1));
        let error: serde_json::Value = serde_json::from_slice(&baseline.stderr).unwrap();
        assert_eq!(error["code"], code, "{error}");
        assert_eq!(error["span"]["startByte"], src.find(expr).unwrap());
        assert_eq!(
            error["span"]["endByte"],
            src.find(expr).unwrap() + expr.len()
        );
        assert_eq!(baseline.stdout, b"cleanup\n");
        for target in ["native", "wasm", "js"] {
            let out = run(target);
            assert_eq!(out.status.code(), Some(1), "{target} {expr}");
            assert_eq!(out.stdout, baseline.stdout, "{target} {expr}");
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&baseline.stderr),
                "{target} {expr}"
            );
        }
    }
}

#[test]
fn synchronous_main_result_sets_the_exit_status_on_every_target() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    let fixtures = [
        (
            "fn main() -> Result[Unit, String] effects { Console } {\n  defer { println(\"closed\") }\n  Err(\"boom\")\n}\n",
            "closed\n",
            Some(1),
        ),
        (
            "fn main() -> Result[Unit, String] effects { Console } {\n  println(\"fine\")\n  Ok(())\n}\n",
            "fine\n",
            Some(0),
        ),
        // Any error type and `None` fail as well (ADR 0114).
        (
            "enum E { Boom }\nfn main() -> Result[Int, E] effects { Console } {\n  println(\"closed\")\n  Err(Boom)\n}\n",
            "closed\n",
            Some(1),
        ),
        (
            "fn main() -> Option[Int] effects { Console } {\n  println(\"closed\")\n  None\n}\n",
            "closed\n",
            Some(1),
        ),
    ];
    for (source, expected, code) in fixtures {
        fs::write(&path, source).unwrap();
        let reference = cli(&["run", path.to_str().unwrap(), "--target", "interpreter"]);
        assert_eq!(reference.status.code(), code, "{reference:?}");
        assert_eq!(reference.stdout, expected.as_bytes(), "{reference:?}");
        let stderr = String::from_utf8_lossy(&reference.stderr);
        if code == Some(1) {
            assert!(
                stderr.contains("error[SHK-R011]: Boom")
                    || stderr.contains("error[SHK-R011]: boom")
                    || stderr.contains("error[SHK-R011]: main returned None"),
                "{reference:?}"
            );
        } else {
            assert!(stderr.is_empty(), "{reference:?}");
        }
        for target in ["native", "wasm", "js"] {
            let out = cli(&["run", path.to_str().unwrap(), "--target", target]);
            assert_eq!(out.status.code(), code, "{target}: {out:?}");
            assert_eq!(out.stdout, reference.stdout, "{target}");
            assert_eq!(out.stderr, reference.stderr, "{target}");
        }
    }
}

#[test]
fn enum_collections_agree_on_every_target() {
    let dir = tempdir().unwrap();
    let big_variants: Vec<String> = (0..70).map(|i| format!("B{i:02}")).collect();
    let core = format!(
        r#"enum Stage {{ Init, Parse, TypeCheck, Emit, Done }}
enum Big {{ {} }}
fn main() effects {{ Console }} {{
  let a = EnumSet.from_array([Stage.Done, Stage.Init, Stage.TypeCheck])
  let b = EnumSet.single(Stage.Parse).insert(Stage.TypeCheck)
  println(a.union(b).to_array())
  println(a.intersection(b).to_array())
  let big_all: EnumSet[Big] = EnumSet.all()
  let big_sub = EnumSet.from_array([Big.B69, Big.B64, Big.B63, Big.B00])
  println((big_all.len(), big_sub.to_array(), big_all.difference(big_sub).union(big_sub) == big_all))
  let mut m: EnumMap[Stage, Int] = EnumMap {{ Done: 5, Init: 1, Emit: 4, Parse: 2, TypeCheck: 3 }}
  let snap = m
  m[Stage.Parse] = 20
  m[Stage.Emit] += 10
  println((snap[Stage.Parse], m[Stage.Parse], m[Stage.Emit], m.entries().collect()))
}}"#,
        big_variants.join(", ")
    );
    let path = dir.path().join("enum_collections.shiki");
    fs::write(&path, &core).unwrap();
    let reference = cli(&["run", path.to_str().unwrap(), "--target", "interpreter"]);
    assert!(reference.status.success(), "{reference:?}");
    for target in ["native", "wasm", "js"] {
        let out = cli(&["run", path.to_str().unwrap(), "--target", target]);
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(out.stdout, reference.stdout, "{target}");
    }

    let codecs = r#"enum Perm { Read, Write, Exec }
struct Config { flags: EnumSet[Perm], quotas: EnumMap[Perm, Int] }
fn main() effects { Console } {
  let cfg = Config {
    flags: EnumSet.from_array([Perm.Exec, Perm.Read]),
    quotas: EnumMap { Read: 100, Write: 50, Exec: 10 },
  }
  let j = Json.encode(cfg).unwrap()
  let cfg_j: Config = Json.decode(j).unwrap()
  assert cfg_j == cfg
  println(j)
  let t = Toml.encode(cfg).unwrap()
  let cfg_t: Config = Toml.decode(t).unwrap()
  assert cfg_t == cfg
  println(cfg_t == cfg)
}"#;
    let codec_path = dir.path().join("enum_codecs.shiki");
    fs::write(&codec_path, codecs).unwrap();
    let reference = cli(&[
        "run",
        codec_path.to_str().unwrap(),
        "--target",
        "interpreter",
    ]);
    assert!(reference.status.success(), "{reference:?}");
    for target in ["native", "wasm"] {
        let out = cli(&["run", codec_path.to_str().unwrap(), "--target", target]);
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(out.stdout, reference.stdout, "{target}");
    }
}

#[test]
fn struct_defaults_and_spread_match_across_all_four_targets() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance/struct-defaults.shiki");
    let reference = cli(&["run", fixture.to_str().unwrap(), "--target", "interpreter"]);
    assert!(reference.status.success(), "{reference:?}");
    let expected = String::from_utf8_lossy(&reference.stdout);
    assert!(
        expected.contains("(true, true, true, true)"),
        "unexpected conformance output: {expected}"
    );
    for target in ["native", "wasm", "js"] {
        let out = cli(&["run", fixture.to_str().unwrap(), "--target", target]);
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expected,
            "{target} stdout mismatch"
        );
        assert_eq!(out.stderr, reference.stderr, "{target} stderr mismatch");
    }
}

#[test]
fn unified_serde_attributes_match_across_interpreter_native_and_wasm() {
    let dir = tempdir().unwrap();
    let helper = dir.path().join("codecs_mod.shiki");
    fs::write(
        &helper,
        r#"
pub fn encode(n: Int) -> String { n.to_string() }
pub fn decode(s: String) -> Result[Int, String] { s.parse[Int]() }
pub fn fallback_retries() -> Int { 3 }
"#,
    )
    .unwrap();
    let main = dir.path().join("main.shiki");
    fs::write(
        &main,
        r#"
import codecs_mod

@derive(Eq, Default)
struct Meta {
  @serde(rename = "site-id") site_id: String,
  batch: Int,
}

@serde(rename_all = "snake_case", unit = "string")
enum Kind {
  Voltage,
  @serde(rename = "temp_c")
  Temperature,
}

@serde(tag = "type", rename_all = "snake_case")
enum Ev {
  Ping,
  Recorded(Meta),
}

@serde(tag = "k", content = "v")
enum Adj {
  Empty,
  One(Int),
  Two(Int, String),
}

@serde(untagged, unit = "string")
enum AnyV {
  NoneTag,
  I(Int),
  S(String),
}

@serde(rename_all = "camelCase", allow_unknown_fields)
struct Reading {
  @serde(flatten) meta: Meta,
  kind: Kind,
  @serde(unit = "ms") latency: Quantity[F64, Second],
  @serde(unit = "°C") temp: Quantity[F64, Kelvin],
  @serde(default = codecs_mod.fallback_retries) retries: Int,
  @serde(with = codecs_mod) level: Int,
  @serde(skip_if_none) note: Option[String],
  @serde(skip) local_id: Int,
}

fn main() effects { Console } {
  let r = Reading {
    meta: Meta { site_id: "lab-1", batch: 7 },
    kind: Temperature,
    latency: Quantity[F64, Second](0.025),
    temp: Quantity[F64, Kelvin](298.15),
    retries: 3,
    level: 9,
    note: None,
    local_id: 0,
  }
  let j = Json.encode(r).unwrap()
  let t = Toml.encode(r).unwrap()
  let y = Yaml.encode(r).unwrap()
  let c = Csv.encode([r]).unwrap()
  let rj: Reading = Json.decode(j).unwrap()
  let rt: Reading = Toml.decode(t).unwrap()
  let ry: Reading = Yaml.decode(y).unwrap()
  let rc: Array[Reading] = Csv.decode(c).unwrap()
  println(j)
  println(rj == r)
  println(rt == r)
  println(ry == r)
  println(rc == [r])
  let ev = Recorded(Meta { site_id: "s", batch: 2 })
  let ev_j = Json.encode(ev).unwrap()
  let ev2: Ev = Json.decode(ev_j).unwrap()
  println(ev_j)
  println(ev2 == ev)
  let a = Two(4, "ok")
  let a_j = Json.encode(a).unwrap()
  let a2: Adj = Json.decode(a_j).unwrap()
  println(a_j)
  println(a2 == a)
  let u: AnyV = Json.decode("\"hello\"").unwrap()
  println(Json.encode(u).unwrap())
  let bad_dim: Result[Quantity[F64, Meter], String] = Json.decode("{\"value\":1.0,\"unit\":\"s\"}")
  println(bad_dim.is_err())
}
"#,
    )
    .unwrap();
    let run = |target| cli(&["run", main.to_str().unwrap(), "--target", target]);
    let reference = run("interpreter");
    assert!(
        reference.status.success(),
        "interpreter failed: {}",
        String::from_utf8_lossy(&reference.stderr)
    );
    for target in ["native", "wasm"] {
        let out = run(target);
        assert!(
            out.status.success(),
            "{target} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, reference.stdout, "{target} stdout mismatch");
        assert_eq!(out.stderr, reference.stderr, "{target} stderr mismatch");
    }
}

/// `shiki run --target wasm` writes a large output through a pipe in full.
/// Large frames reach the depth limit of the interpreter, which is a located
/// SHK-R005 without a backend error (ADR 0153, ADR 0269).
#[test]
fn wasm_runner_writes_large_output_and_reaches_the_depth_limit() {
    let dir = tempdir().unwrap();
    let big = dir.path().join("big.shiki");
    fs::write(
        &big,
        "fn main() effects { Console } {\n  let mut xs: Array[Int] = []\n  for i in 0..<300000 { xs = xs.push(i) }\n  println(xs)\n  println(\"END\")\n}\n",
    )
    .unwrap();
    let run =
        |path: &std::path::Path, target| cli(&["run", path.to_str().unwrap(), "--target", target]);
    let wasm = run(&big, "wasm");
    let reference = run(&big, "interpreter");
    assert!(wasm.status.success(), "{wasm:?}");
    assert!(wasm.stdout.len() > 1 << 20);
    assert_eq!(wasm.stdout, reference.stdout);
    // 9,000 calls with 300 locals fit the 256 MiB that the CLI gives the
    // engine. One call above the limit stops at the function.
    let mut heavy = String::from("fn heavy(n: Int, k: Int) -> Int {\n  if n == 0 { return k }\n");
    for i in 0..300 {
        heavy.push_str(&match i % 3 {
            0 => format!("  let v{i} = [k, {i}].len() + k * {i}\n"),
            1 => format!(
                "  let v{i} = if k > {i} {{ k - {i} }} else {{ match k % 3 {{ 0 => k, _ => {i} }} }}\n"
            ),
            _ => format!("  let v{i} = format(\"{{}}\", k + {i}).len()\n"),
        });
    }
    heavy.push_str("  heavy(n - 1, (v0 + v1 + v2 + v299) % 7) + 3\n}\n");
    heavy.push_str(
        "fn main() effects { Console } {\n  println(heavy(9000, 1))\n  println(heavy(9999, 1))\n}\n",
    );
    let deep = dir.path().join("heavy.shiki");
    fs::write(&deep, heavy).unwrap();
    let reference = run(&deep, "interpreter");
    assert!(!reference.stdout.is_empty(), "{reference:?}");
    for cache in [None, Some("off")] {
        let mut command = shiki_command();
        if let Some(cache) = cache {
            command.env("SHIKI_BUILD_CACHE", cache);
        }
        let wasm = command
            .args(["run", deep.to_str().unwrap(), "--target", "wasm"])
            .output()
            .unwrap();
        assert_eq!(wasm.status.code(), Some(1), "{wasm:?}");
        assert_eq!(wasm.stdout, reference.stdout);
        let stderr = String::from_utf8_lossy(&wasm.stderr);
        assert!(
            stderr.contains("heavy.shiki:1:4: error[SHK-R005]: call depth limit exceeded"),
            "{stderr}"
        );
        assert!(!stderr.contains("SHK-B002"), "{stderr}");
    }
}

/// A WASI module has the interpreter's call depth limit (10,000) on both the
/// direct path and the full runtime, and a value depth limit of 10,000
/// (ADR 0153). `shiki run --target wasm` gives the module a large stack.
#[test]
fn wasm_call_and_value_depth_match_the_interpreter() {
    let dir = tempdir().unwrap();
    let programs = [
        // The direct path: 9,990 nested calls, then unbounded recursion.
        (
            "direct.shiki",
            "fn sum(n: Int) -> Int { if n == 0 { 0 } else { n + sum(n - 1) } }\nfn down(n: Int) -> Int { 1 + down(n + 1) }\nfn main() effects { Console } {\n  println(sum(9990))\n  println(down(0))\n}\n",
            true,
        ),
        // The full runtime: a 9,990-element list built by recursion and in a
        // loop, compared, printed and walked, then unbounded recursion.
        (
            "full.shiki",
            "enum L { Nil, Cons(Int, L) }\nfn build(n: Int) -> L { if n == 0 { L.Nil } else { L.Cons(n, build(n - 1)) } }\nfn len(l: L) -> Int { match l { L.Nil => 0, L.Cons(_, rest) => 1 + len(rest) } }\nfn down(m: Map[Int, Int], n: Int) -> Int { 1 + down(m, n + 1) }\nfn main() effects { Console } {\n  let l = build(9990)\n  let mut m = L.Nil\n  for i in 0..<9990 { m = L.Cons(i, m) }\n  println(len(l))\n  println(l == l && m != l)\n  println(format(\"{}\", m).len())\n  println(down(Map.new(), 0))\n}\n",
            true,
        ),
        // Past the value depth limit of a WASI module.
        (
            "value.shiki",
            "enum L { Nil, Cons(Int, L) }\nfn main() effects { Console } {\n  let mut m = L.Nil\n  for i in 0..<10001 { m = L.Cons(i, m) }\n  println(\"built\")\n}\n",
            false,
        ),
    ];
    for (file, source, same) in programs {
        let path = dir.path().join(file);
        fs::write(&path, source).unwrap();
        let run = |target| cli(&["run", path.to_str().unwrap(), "--target", target]);
        let wasm = run("wasm");
        assert_eq!(wasm.status.code(), Some(1), "{file}: {wasm:?}");
        let stderr = String::from_utf8_lossy(&wasm.stderr);
        if same {
            let reference = run("interpreter");
            assert_eq!(wasm.stdout, reference.stdout, "{file}");
            assert_eq!(stderr, String::from_utf8_lossy(&reference.stderr), "{file}");
            assert!(stderr.contains("error[SHK-R005]: call depth limit exceeded"));
        } else {
            assert!(wasm.stdout.is_empty(), "{file}");
            assert!(
                stderr.contains("value.shiki:4:28: error[SHK-R005]: value depth limit exceeded"),
                "{stderr}"
            );
        }
    }
}

/// Both cache settings now use the same native object emitter.
#[test]
fn native_stack_exhaustion_stops_with_a_located_diagnostic() {
    let dir = tempdir().unwrap();
    let mut heavy = String::from("fn heavy(n: Int, k: Int) -> Int {\n  if n == 0 { return k }\n");
    for i in 0..150 {
        heavy.push_str(&match i % 3 {
            0 => format!("  let v{i} = [k, {i}].len() + k * {i}\n"),
            1 => format!(
                "  let v{i} = if k > {i} {{ k - {i} }} else {{ match k % 3 {{ 0 => k, _ => {i} }} }}\n"
            ),
            _ => format!("  let v{i} = format(\"{{}}\", k + {i}).len()\n"),
        });
    }
    heavy.push_str("  heavy(n - 1, (v0 + v1 + v2 + v149) % 7) + 3\n}\n");
    heavy.push_str("fn main() effects { Console } {\n  println(heavy(9000, 1))\n}\n");
    let path = dir.path().join("heavy.shiki");
    fs::write(&path, &heavy).unwrap();
    let native = |cache: &Path| {
        shiki_command()
            .env("SHIKI_BUILD_CACHE", cache)
            .args(["run", path.to_str().unwrap(), "--target", "native"])
            .output()
            .unwrap()
    };
    let out = native(Path::new("off"));
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"27002\n");
    let reference = cli(&["run", path.to_str().unwrap(), "--target", "interpreter"]);
    assert_eq!(String::from_utf8_lossy(&reference.stdout), "27002\n");
    let linked = native(&dir.path().join("cache"));
    assert_eq!(
        linked.stdout,
        reference.stdout,
        "{}",
        String::from_utf8_lossy(&linked.stderr)
    );
    let deep = "@derive(Eq, Hash)
enum List { Nil, Cons(Int, List) }
fn build(n: Int) -> List {
  let mut l = List.Nil
  for i in 0..<n { l = List.Cons(i, l) }
  l
}
fn bottom(n: Int, l: List) -> Int {
  if n > 0 { return bottom(n - 1, l) }
  let a = build(99000)
  let b = build(99000)
  let mut score = 0
  if l == l && a == b { score += 1 }
  if a.hash() == b.hash() { score += 2 }
  if a.to_string().len() > 99000 { score += 4 }
  if Set.new().insert(a).insert(b).len() == 1 { score += 8 }
  score
}
fn main() effects { Console } {
  println(bottom(9000, build(9990)))
}
";
    let path = dir.path().join("deep.shiki");
    fs::write(&path, deep).unwrap();
    let run = |target| cli(&["run", path.to_str().unwrap(), "--target", target]);
    let reference = run("interpreter");
    assert_eq!(String::from_utf8_lossy(&reference.stdout), "15\n");
    let native = run("native");
    assert_eq!(
        native.stdout,
        reference.stdout,
        "{}",
        String::from_utf8_lossy(&native.stderr)
    );
}

/// Random.bytes and Uuid.v4 draw OS entropy on native and WASI programs
/// under the interpreter's random grant, with its limits and messages
/// (ADR 0188). The values differ between runs; the fixture prints their
/// shape.
#[test]
fn native_and_wasm_random_grants_match_the_interpreter() {
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/random.shiki");
    let dir = tempdir().unwrap();
    let run = |target: &str, policy: Option<&str>| {
        let mut args = vec!["run", program, "--target", target];
        let file = dir.path().join("policy.json");
        if let Some(policy) = policy {
            fs::write(&file, policy).unwrap();
            args.extend(["--policy", file.to_str().unwrap()]);
        }
        cli(&args)
    };
    for policy in [Some(r#"{"random": true}"#), Some("{}"), None] {
        let reference = run("interpreter", policy);
        for target in ["native", "wasm"] {
            let out = run(target, policy);
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&reference.stdout),
                "{target} {policy:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(out.stderr, reference.stderr, "{target} {policy:?}");
            assert_eq!(
                out.status.code(),
                reference.status.code(),
                "{target} {policy:?}"
            );
        }
    }
    let granted = run("native", Some(r#"{"random": true}"#));
    assert!(granted.status.success());
    assert!(
        String::from_utf8_lossy(&granted.stdout)
            .ends_with("36\nSome('4')\nSome(true)\n4\ntrue\ntrue\n")
    );
    // A malformed file grant must be refused before execution.
    let wasm = run("wasm", Some(r#"{"random": true, "read_root": false}"#));
    let stderr = String::from_utf8_lossy(&wasm.stderr);
    assert!(stderr.contains("SHK-I005"), "{stderr}");
    assert!(!wasm.status.success() && wasm.stdout.is_empty(), "{wasm:?}");
    let native = run("native", Some(r#"{"random": 1}"#));
    let stderr = String::from_utf8_lossy(&native.stderr);
    assert!(
        !native.status.success() && stderr.contains("SHK-I005"),
        "{stderr}"
    );
}

/// Native programs read their arguments and the policy's environment
/// variables, write standard error and exit with a status like the
/// interpreter (ADR 0209).
#[test]
fn native_cli_and_environment_match_the_interpreter() {
    let dir = tempdir().unwrap();
    let program = dir.path().join("cli.shiki");
    fs::write(
        &program,
        r#"async fn work(code: Int) -> Int effects { Async, Console } {
  defer { println("deferred") }
  if code >= 0 { await Cli.exit(code) }
  0
}

async fn main() -> Result[Unit, String] effects { Async, Console, Environment } {
  let args = (await Cli.args())?
  println(args)
  println(await Env.get("SHIKI_CLI_TEST"))
  println(await Env.get("SHIKI_CLI_ABSENT"))
  println(await Env.list())
  println(await Env.get("HOME"))
  (await Cli.stderr("warning"))?
  let code = args.get(0).and_then(fn(a: String) { a.parse[Int]().ok() }).unwrap_or(-1)
  println(await work(code))
  Ok(())
}
"#,
    )
    .unwrap();
    let policy = dir.path().join("policy.json");
    fs::write(
        &policy,
        r#"{"environment": ["SHIKI_CLI_TEST", "SHIKI_CLI_ABSENT"]}"#,
    )
    .unwrap();
    let run = |target: &str, policy: Option<&Path>, args: &[&str]| {
        let mut command = shiki_command();
        command
            .args(["run", program.to_str().unwrap(), "--target", target])
            .env("SHIKI_CLI_TEST", "value");
        if let Some(policy) = policy {
            command.args(["--policy", policy.to_str().unwrap()]);
        }
        command.arg("--").args(args).output().unwrap()
    };
    for (policy, args) in [
        (Some(policy.as_path()), &["x", "y z"][..]),
        (Some(policy.as_path()), &["3", "--policy"][..]),
        (None, &[][..]),
        (Some(policy.as_path()), &["300"][..]),
    ] {
        let reference = run("interpreter", policy, args);
        let native = run("native", policy, args);
        assert_eq!(
            String::from_utf8_lossy(&native.stdout),
            String::from_utf8_lossy(&reference.stdout),
            "{args:?}: {}",
            String::from_utf8_lossy(&native.stderr)
        );
        assert_eq!(native.stderr, reference.stderr, "{args:?}");
        assert_eq!(native.status.code(), reference.status.code(), "{args:?}");
    }
    let out = run("native", Some(&policy), &["3"]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "warning\n");
    assert!(String::from_utf8_lossy(&out.stdout).ends_with("deferred\n"));
}

/// Native programs reach files through the interpreter's file host:
/// the same policy keys, sandbox checks and error texts (ADR 0183).
#[test]
fn native_file_access_matches_the_interpreter() {
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/files.shiki");
    // File streams with the Io operations.
    let streams = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/file-streams.shiki"
    );
    let listing = |dir: &Path| {
        let mut names = Vec::new();
        for entry in walk(dir) {
            names.push(entry.strip_prefix(dir).unwrap().display().to_string());
        }
        names.sort();
        names
    };
    let run_program = |program: &str, target: &str, policy: &str| {
        let dir = tempdir().unwrap();
        fs::create_dir(dir.path().join("root")).unwrap();
        let file = dir.path().join("policy.json");
        fs::write(&file, policy).unwrap();
        let out = shiki_command()
            .current_dir(dir.path())
            .args(["run", program, "--target", target, "--policy"])
            .arg(&file)
            .output()
            .unwrap();
        (out, listing(dir.path()))
    };
    let run = |target: &str, policy: &str| run_program(program, target, policy);
    let unified =
        r#"{"files": {"root": "root", "allow": ["read", "create", "modify"], "temp": "tmp"}}"#;
    let limited =
        r#"{"files": {"root": "root", "allow": ["read", "create", "modify"]}, "file_limit": 4096}"#;
    for (program, policy) in [
        (program, unified),
        (program, r#"{"read_root": "root"}"#),
        (program, "{}"),
        (streams, limited),
        (streams, r#"{"read_root": "root"}"#),
        (streams, "{}"),
    ] {
        let (reference, before) = run_program(program, "interpreter", policy);
        let (native, after) = run_program(program, "native", policy);
        assert_eq!(
            String::from_utf8_lossy(&native.stdout),
            String::from_utf8_lossy(&reference.stdout),
            "{program} {policy}: {}",
            String::from_utf8_lossy(&native.stderr)
        );
        assert_eq!(native.stderr, reference.stderr, "{program} {policy}");
        assert_eq!(
            native.status.code(),
            reference.status.code(),
            "{program} {policy}"
        );
        // Temporary entries are removed when the program ends.
        assert_eq!(after, before, "{program} {policy}");
    }
    let (reference, _) = run_program(streams, "interpreter", limited);
    let text = String::from_utf8_lossy(&reference.stdout);
    assert!(
        text.contains("Err(\"file would exceed 4096 bytes\")"),
        "{text}"
    );
    assert!(text.ends_with("Err(\"stop\")\nOk(\"kept\\n\")\n"), "{text}");
    let (reference, _) = run("interpreter", unified);
    let text = String::from_utf8_lossy(&reference.stdout);
    assert!(
        text.contains("Err(\"cannot modify the granted root\")"),
        "{text}"
    );

    // Interpreter-only keys are refused instead of silently ignored.
    let (out, _) = run("native", r#"{"network": ["127.0.0.1:80"]}"#);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("SHK-I005"), "{stderr}");
    assert!(stderr.contains("not network"), "{stderr}");

    // WASI runs the file operations (ADR 0358), but decodes UTF-8 only.
    let wasm = cli(&["run", program, "--target", "wasm"]);
    assert!(!wasm.status.success());
    let stderr = String::from_utf8_lossy(&wasm.stderr);
    assert!(
        stderr.contains("error[SHK-B001]: unsupported WASI Fs.lines with an encoding"),
        "{stderr}"
    );
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(walk(&path));
        }
        found.push(path);
    }
    found
}

#[test]
fn native_prefix_set_narrow_queries_do_not_copy_the_range() {
    let dir = tempdir().unwrap();
    let retains = |size: &str| {
        let source = dir.path().join("prefix.shiki");
        let app = dir.path().join("prefix.exe");
        // Both runs build the same snapshots. Only the queried set changes.
        let program = r#"import std.collections as col

fn main() effects { Console } {
  let mut small = col.prefix_set()
  let mut large = col.prefix_set()
  for i in 0..<8000 {
    large = large.insert("word" + i.to_string().pad_start(4, "0"))
    if i == 999 { small = large }
  }
  let words = SELECTED
  let mut total = 0
  for i in 0..<512 {
    assert words.has_prefix("word0001") && !words.has_prefix("word0001x")
    total += words.with_prefix("word0001").len()
  }
  for i in 0..<4 { total += words.with_prefix("").len() }
  println(total)
}
"#;
        fs::write(&source, program.replace("SELECTED", size)).unwrap();
        let build = shiki_command()
            .arg("build")
            .arg(&source)
            .args(["--target", "native", "--release", "-o"])
            .arg(&app)
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        let out = Command::new(app)
            .env("SHIKI_NATIVE_COUNTS", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let n = if size == "small" { 1000 } else { 8000 };
        assert_eq!(out.stdout, format!("{}\n", 512 + 4 * n).as_bytes());
        String::from_utf8(out.stderr)
            .unwrap()
            .split_whitespace()
            .find_map(|s| s.strip_prefix("retain_count="))
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    // Allow for full enumeration and an extra level of branching. Eager
    // materialization of the suffix for every lookup grows about eightfold.
    let small = retains("small");
    let large = retains("large");
    assert!(large < 4 * small, "retains at 1k and 8k: {small}, {large}");
}

#[test]
fn native_parallel_workers_preserve_the_shared_update_input() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("shared.shiki");
    let app = dir.path().join("shared.exe");
    fs::write(
        &source,
        r#"fn main() effects { Console } {
  let seed = [1,2,3,4]
  let mut xs: Array[Int] = []
  for i in 0..<4096 { xs = xs.push(i) }
  let ys = xs.par_map(fn(i) {
    let mut out = seed
    for j in 0..<seed.len() { out[j] = seed[j] + i }
    out[0] + out[3]
  })
  let mut total = 0
  for k in 0..<ys.len() { total += ys[k] }
  println(total)
  println(seed[3])
}
"#,
    )
    .unwrap();
    let build = shiki_command()
        .arg("build")
        .arg(&source)
        .args(["--target", "native", "--pipeline", "core", "-o"])
        .arg(&app)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let out = Command::new(app)
        .env("SHIKI_NATIVE_COUNTS", "1")
        .env("SHIKI_DATA_THREADS", "2")
        .env("SHIKI_DATA_GRAIN_NS", "0")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    // Sum (2*i + 5) over 4096 elements. The captured seed must survive.
    assert_eq!(out.stdout, b"16793600\n4\n");
    let stats = String::from_utf8(out.stderr).unwrap();
    if std::thread::available_parallelism().is_ok_and(|n| n.get() >= 2) {
        assert!(stats.contains("parallel_workers=2 "), "{stats}");
    }
    let (alloc, free) = stats
        .lines()
        .find_map(|l| l.strip_prefix("alloc_count="))
        .and_then(|l| l.split_once(" free_count="))
        .unwrap();
    assert_eq!(alloc, free, "{stats}");
}

#[test]
fn native_copy_structs_parallel_tasks_and_sort_by_match_interpreter() {
    let dir = tempdir().unwrap();

    // 1. Unboxed Copy structs, Option<Copy>, Array[CopyStruct] in-place writes,
    //    borrowing match, and native sort_by (#269, #270).
    let structs_and_sort = dir.path().join("structs_sort.shiki");
    fs::write(
        &structs_and_sort,
        r#"struct Vec3 { x: F64, y: F64, z: F64 }
struct Body { pos: Vec3, mass: F64 }
enum Tag { A(Int), B(Vec3) }

fn add_v(a: Vec3, b: Vec3) -> Vec3 {
  Vec3 { x: a.x + b.x, y: a.y + b.y, z: a.z + b.z }
}

fn find_positive(v: Vec3) -> Option[Vec3] {
  if v.x > 0.0 { Some(v) } else { None }
}

fn main() effects { Console } {
  let mut bodies = [
    Body { pos: Vec3 { x: 1.0, y: 2.0, z: 3.0 }, mass: 4.0 },
    Body { pos: Vec3 { x: -1.0, y: 0.5, z: 2.0 }, mass: 2.0 },
  ]
  let snap = bodies
  for i in 0..<bodies.len() {
    let mut b = bodies[i]
    b.pos = add_v(b.pos, Vec3 { x: 2.0, y: -1.0, z: 0.5 })
    b.mass += 1.0
    bodies[i] = b
  }
  for i in 0..<bodies.len() {
    let opt = find_positive(bodies[i].pos)
    match opt {
      Some(v) => println("pos:" + v.x.to_string() + "," + v.y.to_string() + "," + bodies[i].mass.to_string()),
      None => println("none"),
    }
  }
  println("snap:" + snap[0].pos.x.to_string() + "," + snap[0].mass.to_string())

  let tags = [Tag.A(10), Tag.B(Vec3 { x: 3.0, y: 4.0, z: 5.0 })]
  for i in 0..<tags.len() {
    match tags[i] {
      Tag.A(n) => println("A:" + n.to_string()),
      Tag.B(v) => println("B:" + v.x.to_string() + "," + v.z.to_string()),
    }
  }

  let bias = 3
  let xs = [5, 1, 4, 2, 3, 2]
  println(xs.sort_by(fn(a: Int, b: Int) { (a + bias) % 4 - (b + bias) % 4 }))
  let bs = bodies.sort_by(fn(a: Body, b: Body) { (a.mass - b.mass).to_int().unwrap() })
  println(bs[0].mass.to_string() + "," + bs[1].mass.to_string())
}
"#,
    )
    .unwrap();

    // 2. Multi-threaded Task.all / Task.join / Task.zip: deterministic result
    //    and stdout ordering, error propagation, and SHK-R005 worker limit (#269).
    let parallel = dir.path().join("parallel.shiki");
    fs::write(
        &parallel,
        r#"async fn work(id: Int) -> Int effects { Async, Console } {
  let mut acc = 0
  for i in 0..<2000 {
    acc += (i + id) % 17
  }
  println("worker:" + id.to_string())
  acc + id
}

async fn main() effects { Async, Console } {
  let xs = await Task.all([0, 1, 2, 3], 4, work)
  println(xs)
  let pair = await Task.join(work(10), work(20))
  println(pair)
  let (c, d) = await Task.zip(work(30), work(40))
  println(c.to_string() + "," + d.to_string())
}
"#,
    )
    .unwrap();

    // 3. Trap parity for sort_by comparator and parallel task failure.
    let sort_trap = dir.path().join("sort_trap.shiki");
    fs::write(
        &sort_trap,
        "fn main() effects { Console } {\n  let xs = [2, 0, 1]\n  println(xs.sort_by(fn(a: Int, b: Int) { 10 / a - 10 / b }))\n}\n",
    )
    .unwrap();

    let par_trap = dir.path().join("par_trap.shiki");
    fs::write(
        &par_trap,
        r#"async fn fail_at(id: Int) -> Int effects { Async, Console } {
  println("before:" + id.to_string())
  if id == 1 {
    return 10 / 0
  }
  id
}
async fn main() effects { Async, Console } {
  let _ = await Task.all([0, 1, 2], 3, fail_at)
}
"#,
    )
    .unwrap();

    for path in [&structs_and_sort, &parallel] {
        let interp = cli(&["run", path.to_str().unwrap()]);
        assert!(
            interp.status.success(),
            "{}",
            String::from_utf8_lossy(&interp.stderr)
        );
        let native = cli(&["run", path.to_str().unwrap(), "--target", "native"]);
        assert!(
            native.status.success(),
            "{}",
            String::from_utf8_lossy(&native.stderr)
        );
        assert_eq!(native.stdout, interp.stdout, "{}", path.display());
    }

    for path in [&sort_trap, &par_trap] {
        let interp = cli(&["run", path.to_str().unwrap(), "--format", "json"]);
        let native = cli(&[
            "run",
            path.to_str().unwrap(),
            "--target",
            "native",
            "--format",
            "json",
        ]);
        assert!(!interp.status.success());
        assert!(!native.status.success());
        let id: serde_json::Value = serde_json::from_slice(&interp.stderr).unwrap();
        let nd: serde_json::Value = serde_json::from_slice(&native.stderr).unwrap();
        assert_eq!(nd["code"], id["code"], "{}", path.display());
        assert_eq!(nd["line"], id["line"], "{}", path.display());
        assert_eq!(nd["column"], id["column"], "{}", path.display());
        if *path == sort_trap {
            assert_eq!(native.stdout, interp.stdout, "{}", path.display());
        } else {
            // Task 1 traps immediately and cancels sibling tasks; depending on
            // OS thread scheduling under concurrency=3, task 0 may be cancelled
            // before printing `before:0`, so buffered output in index order
            // starts with either `before:0\nbefore:1\n` or `before:1\n`.
            assert!(
                native.stdout.starts_with(b"before:0\nbefore:1\n")
                    || native.stdout.starts_with(b"before:1\n"),
                "{}",
                String::from_utf8_lossy(&native.stdout)
            );
        }
    }

    // 4. Parallel cancellation, deep worker recursion, Task.select cooperative
    //    yield, and nested Task.all cancellation propagation (#269).
    let par_cancel = dir.path().join("par_cancel.shiki");
    fs::write(
        &par_cancel,
        r#"async fn spin(x: Int) -> Int effects { Async } {
  let mut n = x
  while n > 0 { n = n + 1 - 1 }
  n
}
async fn boom(x: Int) -> Int effects { Async } { 1 / x }
async fn main() effects { Async } {
  let _ = await Task.join(spin(1), boom(0))
}
"#,
    )
    .unwrap();

    let par_deep = dir.path().join("par_deep.shiki");
    fs::write(
        &par_deep,
        r#"fn dive(n: Int) -> Int {
  if n == 0 { 0 } else { 1 + dive(n - 1) }
}
async fn go(n: Int) -> Int effects { Async } { dive(n) }
async fn main() effects { Async, Console } {
  println(await Task.join(go(10), go(4000)))
}
"#,
    )
    .unwrap();

    let par_select = dir.path().join("par_select.shiki");
    fs::write(
        &par_select,
        r#"async fn spin(x: Int) -> Int effects { Async } {
  let mut n = x
  while n > 0 { n = n + 1 - 1 }
  n
}
async fn quick(x: Int) -> Int effects { Async } { x + 1 }
async fn main() effects { Async, Console } {
  println(await Task.select(spin(1), quick(41)))
}
"#,
    )
    .unwrap();

    let par_nested_cancel = dir.path().join("par_nested_cancel.shiki");
    fs::write(
        &par_nested_cancel,
        r#"async fn spin_one(x: Int) -> Int effects { Async } {
  let mut n = x
  while n > 0 { n = n + 1 - 1 }
  n
}
async fn outer_spin(x: Int) -> Int effects { Async } {
  let xs = await Task.all([x, x], 2, spin_one)
  xs[0]
}
async fn boom(x: Int) -> Int effects { Async } { 1 / x }
async fn main() effects { Async } {
  let _ = await Task.join(outer_spin(1), boom(0))
}
"#,
    )
    .unwrap();

    for path in [&par_deep, &par_select] {
        let interp = cli(&["run", path.to_str().unwrap()]);
        assert!(
            interp.status.success(),
            "{}",
            String::from_utf8_lossy(&interp.stderr)
        );
        let native = cli(&["run", path.to_str().unwrap(), "--target", "native"]);
        assert!(
            native.status.success(),
            "{}",
            String::from_utf8_lossy(&native.stderr)
        );
        assert_eq!(native.stdout, interp.stdout, "{}", path.display());
    }

    for path in [&par_cancel, &par_nested_cancel] {
        let interp = cli(&["run", path.to_str().unwrap(), "--format", "json"]);
        let native = cli(&[
            "run",
            path.to_str().unwrap(),
            "--target",
            "native",
            "--format",
            "json",
        ]);
        assert!(!interp.status.success());
        assert!(!native.status.success());
        let id: serde_json::Value = serde_json::from_slice(&interp.stderr).unwrap();
        let nd: serde_json::Value = serde_json::from_slice(&native.stderr).unwrap();
        assert_eq!(nd["code"], id["code"], "{}", path.display());
        assert_eq!(nd["line"], id["line"], "{}", path.display());
        assert_eq!(nd["column"], id["column"], "{}", path.display());
    }
}

#[test]
fn native_substring_unwrap_late_receiver_and_trap_match_interpreter() {
    let dir = tempfile::tempdir().unwrap();
    let ok_path = dir.path().join("late_sub.shiki");
    fs::write(
        &ok_path,
        r#"
fn slen(s: String) -> Int { s.len() }
fn make() -> String { "abcdef" }
fn main() effects { Console } {
  let s = "hello world"
  println(s.substring(0, slen(s)).unwrap())
  println(make().substring(1, 5).unwrap())
}
"#,
    )
    .unwrap();
    let trap_path = dir.path().join("bad_sub.shiki");
    fs::write(
        &trap_path,
        r#"
fn main() effects { Console } {
  let s = "hi"
  println(s.substring(0, 99).unwrap())
}
"#,
    )
    .unwrap();

    let interp = cli(&["run", ok_path.to_str().unwrap()]);
    assert!(interp.status.success());
    let native = cli(&["run", ok_path.to_str().unwrap(), "--target", "native"]);
    assert!(
        native.status.success(),
        "{}",
        String::from_utf8_lossy(&native.stderr)
    );
    assert_eq!(native.stdout, b"hello world\nbcde\n");
    assert_eq!(native.stdout, interp.stdout);

    let itrap = cli(&["run", trap_path.to_str().unwrap(), "--format", "json"]);
    let ntrap = cli(&[
        "run",
        trap_path.to_str().unwrap(),
        "--target",
        "native",
        "--format",
        "json",
    ]);
    assert!(!itrap.status.success());
    assert!(!ntrap.status.success());
    let id: serde_json::Value = serde_json::from_slice(&itrap.stderr).unwrap();
    let nd: serde_json::Value = serde_json::from_slice(&ntrap.stderr).unwrap();
    assert_eq!(nd["code"], "SHK-R003");
    assert_eq!(nd["code"], id["code"]);
    assert_eq!(nd["line"], id["line"]);
    assert_eq!(nd["column"], id["column"]);
}

#[test]
fn js_task_select_does_not_start_losing_branch_275() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("select_275.shiki");
    fs::write(
        &src,
        r#"async fn fast_branch() -> String effects { Async, Console } {
  defer { println("defer_fast") }
  "fast"
}

async fn slow_branch() -> String effects { Async, Console, Clock } {
  defer { println("defer_slow") }
  println("slow_started")
  await Task.sleep(500)
  "slow"
}

async fn main() effects { Async, Console, Clock } {
  let (i, w) = await Task.select(fast_branch(), slow_branch())
  println(i.to_string() + ":" + w)
}
"#,
    )
    .unwrap();
    let interp = cli(&["run", src.to_str().unwrap()]);
    assert!(
        interp.status.success(),
        "{}",
        String::from_utf8_lossy(&interp.stderr)
    );
    let interp_out = String::from_utf8_lossy(&interp.stdout);
    assert!(interp_out.ends_with("0:fast\n"), "{interp_out}");

    let expected = "defer_fast\n0:fast\n";
    let native = cli(&["run", src.to_str().unwrap(), "--target", "native"]);
    assert!(
        native.status.success(),
        "{}",
        String::from_utf8_lossy(&native.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&native.stdout), expected);

    let js = cli(&["run", src.to_str().unwrap(), "--target", "js"]);
    assert!(
        js.status.success(),
        "{}",
        String::from_utf8_lossy(&js.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&js.stdout), expected);
}

#[test]
fn native_and_js_sync_helper_loop_does_not_starve_tasks_311() {
    let dir = tempdir().unwrap();
    let select_src = dir.path().join("select_311.shiki");
    fs::write(
        &select_src,
        r#"struct Spinner { id: Int }
fn forever() -> Int {
  let mut i = 0
  while true { i += 1 }
  i
}
fn relay() -> Int { forever() }
impl Spinner {
  async fn spin(self: Self) -> Int effects { Async } { forever() }
}
async fn spin() -> Int effects { Async } { relay() }
async fn fast() -> Int effects { Async } { 42 }
async fn main() effects { Async, Console } {
  println(await Task.select(spin(), fast()))
  let s = Spinner { id: 1 }
  println(await Task.select(s.spin(), fast()))
}
"#,
    )
    .unwrap();
    for target in [None, Some("native"), Some("js")] {
        let out = match target {
            None => cli(&["run", select_src.to_str().unwrap()]),
            Some(t) => cli(&["run", select_src.to_str().unwrap(), "--target", t]),
        };
        assert!(
            out.status.success(),
            "target={target:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "(1, 42)\n(1, 42)\n");
    }

    let join_fail_src = dir.path().join("join_fail_311.shiki");
    fs::write(
        &join_fail_src,
        r#"fn forever() -> Int {
  let mut i = 0
  while true { i += 1 }
  i
}
async fn spin() -> Int effects { Async } { forever() }
async fn boom() -> Int effects { Async } { 1 / 0 }
async fn main() effects { Async, Console } {
  println(await Task.join(spin(), boom()))
}
"#,
    )
    .unwrap();
    for target in [None, Some("native"), Some("js")] {
        let out = match target {
            None => cli(&["run", join_fail_src.to_str().unwrap(), "--format", "json"]),
            Some(t) => cli(&[
                "run",
                join_fail_src.to_str().unwrap(),
                "--target",
                t,
                "--format",
                "json",
            ]),
        };
        assert!(!out.status.success(), "target={target:?} should fail");
        let diag: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diag["code"], "SHK-R002", "target={target:?}: {diag}");
    }
}

#[test]
fn wasm_large_crypto_function_outlining_258() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("crypto_640.shiki");
    let mut code =
        String::from("import std.crypto\nfn main() effects { Console } {\n  let mut ok = 0\n");
    let zeros32 = format!("[{}]", vec!["0"; 32].join(", "));
    for _ in 0..640 {
        code.push_str(&format!(
            "  if crypto.ed25519_verify({zeros32}, [], {zeros32}.concat({zeros32})) == Ok(true) {{ ok += 1 }}\n"
        ));
    }
    code.push_str("  println(ok)\n}\n");
    fs::write(&src, &code).unwrap();

    let out = cli(&["run", src.to_str().unwrap(), "--target", "wasm"]);
    assert!(
        out.status.success(),
        "wasm 640-call crypto failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "0\n");
}

/// Methods reached only through dynamic dispatch, trait defaults, the
/// `Ord`, `Display` and `Iterator` hooks, static calls and the standard
/// library, next to methods nothing calls (#225).
const METHODS: &str = r#"import std.time

trait Shape {
  fn area(self: Self) -> Int
  fn describe(self: Self) -> String { "shape of " + self.area().to_string() }
}
struct Sq { n: Int }
struct Rect { w: Int, h: Int }
impl Shape for Sq { fn area(self: Self) -> Int { self.n * self.n } }
impl Shape for Rect {
  fn area(self: Self) -> Int { self.w * self.h }
  fn describe(self: Self) -> String { "rect " + self.w.to_string() + "x" + self.h.to_string() }
}

@derive(Eq)
struct Version { major: Int, minor: Int }
impl Ord for Version {
  fn cmp(self: Self, other: Version) -> Int {
    if self.major != other.major { self.major.cmp(other.major) } else { self.minor.cmp(other.minor) }
  }
}
impl Display for Version { fn to_string(self: Self) -> String { "v" + self.major.to_string() + "." + self.minor.to_string() } }
impl Version {
  fn zero() -> Version { Version { major: 0, minor: 0 } }
  fn bump(self: Self) -> Version { Version { major: self.major, minor: self.minor + 1 } }
  fn unused(self: Self) -> String { "UNUSED_METHOD_MARKER" }
}

struct Countdown { n: Int }
impl Iterator for Countdown {
  type Item = Int
  fn next(self: Countdown) -> Option[(Int, Countdown)] {
    if self.n <= 0 { None } else { Some((self.n, Countdown { n: self.n - 1 })) }
  }
}

fn main() effects { Console } {
  let shapes: Array[dyn Shape] = [Sq { n: 3 }, Rect { w: 2, h: 5 }]
  for s in shapes { println(s.describe()) }
  let vs = [Version { major: 1, minor: 2 }, Version { major: 0, minor: 9 }, Version.zero().bump()]
  println(vs.sort_by(fn(a: Version, b: Version) { a.cmp(b) }))
  println(vs[0].max(vs[1]))
  println(vs[0] == Version { major: 1, minor: 2 })
  println(Version.zero().to_string())
  println(Version.zero())
  let mut total = 0
  for i in (Countdown { n: 4 }) { total += i }
  println(total)
  match time.date("2024-02-28") {
    Ok(d) => match d.add_days(1) {
      Ok(next) => println(next.to_string()),
      Err(e) => println(e),
    },
    Err(e) => println(e),
  }
}
"#;

const METHODS_OUTPUT: &str = "shape of 9\nrect 2x5\n[Version { major: 0, minor: 1 }, Version { major: 0, minor: 9 }, Version { major: 1, minor: 2 }]\nv1.2\ntrue\nv0.0\nv0.0\n10\n2024-02-29\n";

#[test]
fn interop_libraries_keep_exported_methods() {
    // A library keeps every method: its caller is not in the program.
    let library = "struct P { x: Int }\nimpl P { fn unused(self: Self) -> String { \"UNUSED_METHOD_MARKER\" } }\npub fn make(x: Int) -> Int { P { x: x }.x }\n";
    let program = shiki_syntax::parse(library).unwrap();
    let checked = shiki_interpreter::check(&program).unwrap();
    assert!(
        checked
            .lower_library()
            .unwrap()
            .contains("UNUSED_METHOD_MARKER")
    );
}

#[test]
fn lowered_methods_run_on_every_target() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("methods.shiki");
    fs::write(&file, METHODS).unwrap();
    for target in ["interpreter", "js", "native", "wasm"] {
        let mut args = vec!["run", file.to_str().unwrap()];
        if target != "interpreter" {
            args.extend(["--target", target]);
        }
        let out = cli(&args);
        assert!(out.status.success(), "{target} {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            METHODS_OUTPUT,
            "{target}"
        );
    }
}

fn shiki_command() -> Command {
    let mut command = Command::new(
        std::env::var_os("SHIKI_TEST_CLI").unwrap_or_else(|| env!("CARGO_BIN_EXE_shiki").into()),
    );
    command
        .env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo");
    command
}

#[test]
fn decimal_core_parity_without_a_rust_toolchain() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("decimal.shiki");
    fs::write(
        &path,
        r#"fn main() effects { Console } {
  println((-0.0).to_string())
  println((1.5 + 2.0).to_string())
  println((9.0).sqrt().to_string())
  println((-1.0).sqrt().to_string())
  println((1.0 / 0.0).to_string())
}"#,
    )
    .unwrap();
    for target in ["interpreter", "native", "jit", "wasm", "wasm-gc", "js"] {
        let out = shiki_command()
            .arg("run")
            .arg(&path)
            .args(["--target", target])
            .output()
            .unwrap();
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(out.stdout, b"-0\n3.5\n3\nNaN\ninf\n", "{target}");
        assert!(out.stderr.is_empty(), "{target}: {out:?}");
    }
}

/// Direct WASI modules format floats and exact numbers themselves (ADR 0086,
/// ADR 0135). Cover both ends of the F64 range and nested BigInts on both
/// sides of the Int range.
const NUMBER_DISPLAY: &str = r#"import std.exact
struct Reading { n: exact.BigInt, r: exact.Rational }
fn main() effects { Console } {
  println([0.3 - 0.1, 0.1 + 0.2, 1.0e22, 1.0e23, 9007199254740993.0])
  let extremes = [1.7976931348623157e308, -1.0e308, 5.0e-324, 2.2250738585072014e-308]
  println(extremes.iter().map(fn(x: F64) { x.to_string().replace("0", "").replace(".", "") }).collect())
  println(format("{:?}", 0.1 + 0.2))
  let big = exact.bigint("123456789012345678901234567890").unwrap()
  println(big)
  println([exact.bigint_from_int(Int.MIN), -big, exact.bigint("9223372036854775808").unwrap()])
  println(Some(Reading { n: big, r: exact.ratio(1, -3).unwrap() }))
  println(format("{:?} {:?}", exact.decimal("1.50"), exact.bigfloat("0.5", 53, exact.Floor)))
  println(exact.interval(0.1, 0.3).unwrap().width())
  let wide = exact.interval(-5.0e-324, 1.7976931348623157e308).unwrap()
  println([wide.lower() == -5.0e-324, wide.upper() == 1.7976931348623157e308])
  println(exact.interval(-0.0, -0.0))
  println((exact.interval(0.0 / 0.0, 1.0), exact.interval(0.0, -1.0 / 0.0), exact.interval(2.0, 1.0)))
}
"#;

const NUMBER_DISPLAY_OUTPUT: &str = r#"[0.19999999999999998, 0.30000000000000004, 10000000000000000000000, 100000000000000000000000, 9007199254740992]
["17976931348623157", "-1", "5", "22257385857214"]
0.30000000000000004
123456789012345678901234567890
[-9223372036854775808, -123456789012345678901234567890, 9223372036854775808]
Some(Reading { n: 123456789012345678901234567890, r: -1/3 })
Ok(1.50) Ok(0.5)
Ok(0.19999999999999998)
[true, true]
Ok(Interval { high: 0, low: 0 })
(Err("non-finite interval endpoint"), Err("non-finite interval endpoint"), Err("reversed interval"))
"#;

#[test]
fn floats_and_exact_numbers_display_alike_on_every_target() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("numbers.shiki");
    fs::write(&path, NUMBER_DISPLAY).unwrap();
    let mut targets = vec!["interpreter", "native", "js", "wasm"];
    // WASI 0.2 has no bundled fallback, so it needs the packaged compiler.
    if std::env::var_os("SHIKI_TEST_CLI").is_some() {
        targets.push("wasip2");
    }
    for target in targets {
        let out = shiki_command()
            .arg("run")
            .arg(&path)
            .args(["--target", target])
            .output()
            .unwrap();
        assert!(out.status.success(), "{target}: {out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(stdout, NUMBER_DISPLAY_OUTPUT, "{target}");
    }
}

/// std.exact alone needs no provider in the module. Beside std.random it shares
/// the float words of std.science. Preview 1 could hide a rejected module behind
/// the bundled runner, whose size gives it away.
#[test]
fn exact_numbers_compile_directly_alone_and_beside_random() {
    if std::env::var_os("SHIKI_TEST_CLI").is_none() {
        eprintln!("skipping direct WASI modules: SHIKI_TEST_CLI is not set");
        return;
    }
    let dir = tempdir().unwrap();
    let run = |path: &Path, target: &str| {
        let out = shiki_command()
            .arg("run")
            .arg(path)
            .args(["--target", target])
            .output()
            .unwrap();
        assert!(out.status.success(), "{target} {path:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let direct = [
        (
            "int",
            "import std.exact\nfn main() effects { Console } {\n  println(exact.bigint_from_int(42))\n  println([exact.bigint_from_int(Int.MIN)])\n}\n",
            1 << 20,
        ),
        (
            "mixed",
            "import std.exact\nimport std.random\nfn main() effects { Console } {\n  println(random.rng(42).next_u64())\n  println(random.rng(42).next_f64())\n  println(exact.interval(0.1, 0.3))\n}\n",
            12 << 20,
        ),
    ];
    for (name, source, limit) in direct {
        let path = dir.path().join(format!("{name}.shiki"));
        fs::write(&path, source).unwrap();
        let expected = run(&path, "interpreter");
        for target in ["wasm", "wasip2"] {
            assert_eq!(run(&path, target), expected, "{name} {target}");
            let module = dir.path().join(format!("{name}.{target}.wasm"));
            let built = shiki_command()
                .arg("build")
                .arg(&path)
                .args(["--target", target, "-o"])
                .arg(&module)
                .output()
                .unwrap();
            assert!(built.status.success(), "{name} {target}: {built:?}");
            let size = fs::metadata(&module).unwrap().len();
            assert!(size < limit, "{name} {target}: {size} bytes");
        }
    }
    // Whole arrays of floats, and many picks. Preview 1 keeps these on the
    // bundled runner for speed.
    let path = dir.path().join("bulk.shiki");
    fs::write(
        &path,
        r#"import std.exact
import std.random
fn main() effects { Console } {
  println(random.uniform(7, 3))
  let picked = random.weighted_choice(7, [1, 2, 3], [0.5, 0.0, 2.0], 35000).unwrap()
  let sampled = random.sample(7, picked, 35000).unwrap()
  println((picked[34999], sampled.len(), sampled[34999]))
  println(exact.interval(0.1, 0.3))
}
"#,
    )
    .unwrap();
    let expected = run(&path, "interpreter");
    for target in ["wasm", "wasip2"] {
        assert_eq!(run(&path, target), expected, "bulk {target}");
    }
}

#[test]
fn wasi_runner_clock_is_opt_in() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("clock.shiki");
    fs::write(
        &src,
        r#"async fn main() effects { Async, Console, Clock } {
  println((await Clock.now_millis()).is_ok())
  println((await Clock.monotonic_nanos()).is_ok())
}"#,
    )
    .unwrap();
    let policy = dir.path().join("clock.json");
    fs::write(&policy, r#"{"clock":true}"#).unwrap();
    for grant in [false, true] {
        let mut cmd = shiki_command();
        cmd.arg("run")
            .arg(&src)
            .args(["--target", "wasm", "--pipeline", "legacy"]);
        if grant {
            cmd.arg("--policy").arg(&policy);
        }
        let output = cmd.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            if grant {
                "true\ntrue\n"
            } else {
                "false\nfalse\n"
            }
        );
    }
}

// Single-file JS uses the packaged CLI's checked Rust driver, while direct
// WASI and WasmGC go through the embedded Shiki compiler. Exercise both.
#[test]
fn packaged_core_optimization_switch() {
    if std::env::var_os("SHIKI_TEST_CLI").is_none() {
        return;
    }
    let tmp = tempdir().unwrap();
    fs::write(
        tmp.path().join("app.shiki"),
        "fn main() effects { Console } { println(7 * 6) }",
    )
    .unwrap();
    for (target, file) in [
        ("js", "out.mjs"),
        ("wasm", "out.wasm"),
        ("wasm-gc", "out.wasm"),
    ] {
        let build = |disabled: &str| {
            let out = shiki_command()
                .current_dir(tmp.path())
                .env("SHIKI_OPT_DISABLE", disabled)
                .args(["build", "app.shiki", "--target", target, "-o", file])
                .output()
                .unwrap();
            assert!(out.status.success(), "{target}: {out:?}");
            fs::read(tmp.path().join(file)).unwrap()
        };
        assert!(
            build("") != build("all"),
            "{target} skipped Core optimization"
        );
    }
}
