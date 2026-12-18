use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .output()
        .unwrap()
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
    for target in ["native", "wasm"] {
        let out = cli(&["build", root, "--target", target, "--format", "json"]);
        assert!(!out.status.success());
        let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B001", "{d}");
        assert_eq!(
            d["message"],
            "Tcp.connect requires the native interpreter (used by std.net.tcp_connect)",
            "{d}"
        );
        assert_eq!(d["span"]["file"], main.to_str().unwrap(), "{d}");
        assert_eq!(d["line"], 4, "{d}");
    }
}

#[test]
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
fn differential_execution_0() {
    differential_execution_shard(0, 4);
}

#[test]
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
fn differential_execution_1() {
    differential_execution_shard(1, 4);
}

#[test]
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
fn differential_execution_2() {
    differential_execution_shard(2, 4);
}

#[test]
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
fn differential_execution_3() {
    differential_execution_shard(3, 4);
}

fn differential_execution_shard(shard: usize, shards: usize) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempdir().unwrap();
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
    // Mutex, Semaphore and Atomic on the same scheduler (ADR 0186).
    cases.push(root.join("crates/shiki-cli/tests/fixtures/locks.shiki"));
    cases.sort();
    // Put a known Cargo-free full-runtime program first so warm-up populates
    // `runtime-v1` for both targets before parallel workers fan out, and so
    // the MIR dispatch check below is deterministic.
    let warmup = root.join("examples/generator.shiki");
    if let Some(pos) = cases.iter().position(|p| p == &warmup) {
        cases.swap(0, pos);
    }
    cases.push(fixture.clone());
    let check_case = |path: &Path| {
        let file = path.to_str().unwrap();
        let run = |target| cli(&["run", file, "--target", target, "--format", "json"]);
        let reference = run("interpreter");
        assert_eq!(reference.status.success(), *path != fixture);
        for target in ["native", "wasm"] {
            let out = run(target);
            assert_eq!(
                out.status.code(),
                reference.status.code(),
                "{target} {file}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(out.stdout, reference.stdout, "{target} {file}");
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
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
        for target in ["wasm", "native", "mir"] {
            let output = dir.path().join(target);
            let r = cli(&[
                "build",
                cases[0].to_str().unwrap(),
                "--target",
                target,
                "-o",
                output.to_str().unwrap(),
            ]);
            assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
            let data = fs::read(&output).unwrap();
            match target {
                "wasm" => assert!(data.starts_with(b"\0asm")),
                "native" => assert!(Command::new(output).output().unwrap().status.success()),
                _ => assert!(String::from_utf8(data).unwrap().contains("fn dispatch(")),
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "uses /dev/full, rustc and Node.js in CI"]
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
        let result = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .arg("run")
            .arg(&main)
            .args(["--target", target, "--format", "json"])
            .stdout(
                fs::OpenOptions::new()
                    .write(true)
                    .open("/dev/full")
                    .unwrap(),
            )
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
fn built_artifacts_report_runtime_errors_with_source_positions() {
    let dir = tempdir().unwrap();
    let run_in = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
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
        let built = run_in(&["build", file, "--target", "native", "-o", &binary]);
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
        let built = run_in(&["build", file, "--target", "wasm", "-o", &module]);
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        // A host gives the module the stack its call depth limit needs
        // (ADR 0153): here a worker with 8 MiB, enough for 10,000 calls.
        let wasi = "const {Worker}=require('node:worker_threads');\
            new Worker(`const {WASI}=require('node:wasi');const fs=require('node:fs');\
            const {workerData}=require('node:worker_threads');\
            const w=new WASI({version:'preview1',args:['x'],env:{},returnOnExit:true});\
            const i=new WebAssembly.Instance(new WebAssembly.Module(fs.readFileSync(workerData)),\
            {wasi_snapshot_preview1:w.wasiImport});process.exitCode=w.start(i);`,\
            {eval:true,workerData:process.argv[1],resourceLimits:{stackSizeMb:8}})\
            .on('exit',c=>{process.exitCode=c;});";
        check(
            "wasm",
            Command::new("node")
                .current_dir(dir.path())
                .args(["--no-warnings", "-e", wasi, &module])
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
#[ignore = "requires cached runtime dependencies, rustc, wasm32-wasip1 and Node.js"]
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

#[test]
#[ignore = "requires Cargo"]
fn missing_dependencies_give_an_offline_diagnostic() {
    let empty = tempdir().unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("CARGO_HOME", empty.path())
        .args([
            "run",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/formats.shiki"),
            "--target",
            "native",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(!result.status.success());
    let d: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
    assert_eq!(d["code"], "SHK-B002");
    assert!(
        d["message"]
            .as_str()
            .unwrap()
            .contains("shiki runtime fetch")
    );
}

#[cfg(unix)]
#[test]
#[ignore = "requires rustc and a POSIX shell (run in CI)"]
fn native_rebuild_checks_the_import_compiler_flags_and_actual_binary() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempdir().unwrap();
    let root = dir.path();
    let exe = root.join("out");
    let cache = root.join("cache");
    let lib = root.join("data.shiki");
    let wrapper = root.join("rustc");
    let log = root.join("calls");
    fs::write(
        root.join("main.shiki"),
        "import data\nfn main() effects { Console } { println(data.answer()) }",
    )
    .unwrap();
    fs::write(&lib, "pub fn answer() -> Int { 41 }").unwrap();
    // Count real compilations, not version probes or filesystem timestamps.
    fs::write(
        &wrapper,
        r#"#!/bin/sh
export PATH="$ORIGINAL_PATH"
if test "$1" = "-vV"; then
    echo "$COMPILER_TAG"
else
    echo compile >> calls
fi
exec rustc "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let build = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(root)
            .env("ORIGINAL_PATH", std::env::var_os("PATH").unwrap())
            .env("PATH", root)
            .env("SHIKI_BUILD_CACHE", &cache)
            .args([
                "build",
                "main.shiki",
                "--target",
                "native",
                "-o",
                "out",
                "--format",
                "json",
            ]);
        cmd
    };
    let success = |mut cmd: Command| {
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let count = || fs::read_to_string(&log).unwrap().lines().count();
    let first = success(build());
    assert_eq!(success(build()), first);
    assert_eq!(count(), 1);
    fs::write(&lib, "pub fn answer() -> Int { 42 }").unwrap();
    let next = success(build());
    assert_ne!(first["sha256"], next["sha256"]);
    assert_eq!(count(), 2);
    assert_eq!(Command::new(&exe).output().unwrap().stdout, b"42\n");

    fs::write(&exe, "changed").unwrap();
    success(build());
    assert_eq!(count(), 3);
    let mut changed = build();
    changed.env("COMPILER_TAG", "next");
    success(changed);
    let mut changed = build();
    changed.env("RUSTFLAGS", "-Copt-level=1");
    success(changed);
    assert_eq!(count(), 5);
    let mut bypass = build();
    bypass.env("SHIKI_BUILD_CACHE", "off");
    success(bypass);
    assert_eq!(count(), 6);
    fs::write(&lib, "pub fn answer() -> Int { true }").unwrap();
    assert!(!build().output().unwrap().status.success());
    assert_eq!(count(), 6);
    fs::write(&lib, "pub fn answer() -> Int { 42 }").unwrap();
    fs::rename(&exe, root.join("saved")).unwrap();
    symlink("saved", &exe).unwrap();
    assert!(!build().output().unwrap().status.success());
}

#[test]
#[ignore = "requires rustc (run in CI)"]
fn concurrent_native_builds_publish_complete_records_and_executables() {
    let dir = tempdir().unwrap();
    let cache = dir.path().join("index");
    let source = dir.path().join("input.shiki");
    fs::write(&source, "fn main() effects { Console } { println(17) }").unwrap();
    let build = |i: usize| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.env("SHIKI_BUILD_CACHE", &cache)
            .arg("build")
            .arg(&source)
            .args(["--target", "native", "-o"])
            .arg(dir.path().join(format!("out{i}.exe")));
        cmd
    };
    std::thread::scope(|s| {
        for i in 0..3 {
            let mut cmd = build(i);
            s.spawn(move || assert!(cmd.output().unwrap().status.success()));
        }
    });
    let mut files = fs::read_dir(cache.join("native-v1")).unwrap();
    let record = files.next().unwrap().unwrap().path();
    assert!(files.next().is_none());
    assert_eq!(fs::read(&record).unwrap().len(), 96);
    fs::write(&record, b"truncated").unwrap();
    assert!(build(0).output().unwrap().status.success());
    assert_eq!(fs::read(&record).unwrap().len(), 96);
    for i in 0..3 {
        let out = Command::new(dir.path().join(format!("out{i}.exe")))
            .output()
            .unwrap();
        assert_eq!(out.stdout, b"17\n");
    }
}

#[test]
fn native_lowering_requires_a_closed_checked_program() {
    let source = |input: &str| {
        let program = shiki_syntax::parse(input).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        checked.lower_native().unwrap()
    };
    let (small, optimize) = source(include_str!("../../../examples/hello.shiki"));
    assert!(!optimize);
    assert!(small.contains("shiki_abi_version"));
    assert!(!small.contains("mod autodiff"));
    assert!(!small.contains("mod science"));
    let (arrays, optimize) = source(
        "fn main() { let mut a = [1,2]; for i in 0..<a.len() { a[i] += 1 }; assert a[0] == 2 }",
    );
    assert!(optimize && arrays.contains("Rc::make_mut"));
    for workload in [
        include_str!("../../../benchmarks/arrays/poisson.shiki"),
        include_str!("../../../benchmarks/arrays/diffusion.shiki"),
        include_str!("../../../benchmarks/arrays/matmul.shiki"),
        include_str!("../../../benchmarks/arrays/dijkstra.shiki"),
        include_str!("../../../benchmarks/arrays/md.shiki"),
    ] {
        let (lowered, optimize) = source(workload);
        assert!(optimize && !lowered.contains("mod science"));
    }
    // Tuples, their destructuring, rounding and precision formats stay direct.
    let (tuples, optimize) = source(
        r#"fn pair(n: Int) -> (Array[F64], F64) { ((0..<n).map(fn(i: Int) { i.to_f64() }).collect(), 0.5) }
        fn main() effects { Console } {
          let (xs, h) = pair(3)
          println(format("{:.2f} {}", xs[2].round() + h, xs.len()))
        }"#,
    );
    assert!(optimize && !tuples.contains("mod science"));
    // `shiki build --explain` names the first construct that leaves the subset.
    let explain = |input: &str| {
        let program = shiki_syntax::parse(input).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        checked
            .explain_native()
            .unwrap()
            .map(|(span, why)| (input[span.start..span.end].to_owned(), why))
    };
    assert_eq!(
        explain(include_str!("../../../benchmarks/arrays/md.shiki")),
        None
    );
    assert_eq!(
        explain("fn main() effects { Console } {\n  for x in [1, 2] { println(x) }\n}"),
        None
    );
    assert_eq!(
        explain("fn main() effects { Console } {\n  for x in \"ab\".chars() { println(x) }\n}"),
        Some((
            "for x in \"ab\".chars() { println(x) }".into(),
            "a for loop that is not over a range".into()
        ))
    );
    // Array.take/skip are part of the direct subset (issue #121).
    assert_eq!(explain(TAKE_SKIP_DIRECT), None);
    // Immutable-capture closures, function-typed parameters, named functions
    // passed as values and bulk array operations stay direct (issue #137).
    assert_eq!(
        explain(include_str!(
            "../../../tests/conformance/closure-kernels.shiki"
        )),
        None
    );
    assert_eq!(
        explain(include_str!("../../../benchmarks/stencil/cavity.shiki")),
        None
    );
    // Elementwise operators on F64 arrays use the bulk kernels (ADR 0107).
    assert_eq!(
        explain(include_str!(
            "../../../benchmarks/stencil/cavity_elementwise.shiki"
        )),
        None
    );
    assert_eq!(explain(ELEMENTWISE_DIRECT), None);
    // A Soa of a flat scalar struct lowers to one Vec per field, and both
    // halves of the particle benchmark stay direct (ADR 0109).
    for program in [
        include_str!("../../../tests/conformance/soa-direct.shiki"),
        include_str!("../../../benchmarks/soa/particles_aos.shiki"),
        include_str!("../../../benchmarks/soa/particles_soa.shiki"),
        include_str!("../../../benchmarks/soa/particles_soa_loop.shiki"),
        SOA_TRAPS,
    ] {
        assert_eq!(explain(program), None, "{program}");
    }
    // Structs with array fields and `Quantity[F64, U]` values stay direct
    // (ADR 0156); the differential test compares what they print.
    assert_eq!(
        explain(include_str!(
            "../../../tests/conformance/direct-structs-quantities.shiki"
        )),
        None
    );
    // `Array.filled` and shifts stay direct (ADR 0231).
    assert_eq!(
        explain(include_str!(
            "../../../tests/conformance/direct-filled-shifts.shiki"
        )),
        None
    );
    // In-place updates of struct fields stay direct (ADR 0228).
    assert_eq!(
        explain(include_str!(
            "../../../tests/conformance/direct-field-updates.shiki"
        )),
        None
    );
    // Impl methods, iterator chains, options, results, matches, maps and
    // sets stay direct (ADR 0217), as do three of the lead benchmarks.
    for program in [
        include_str!("../../../tests/conformance/direct-methods-collections.shiki"),
        DIRECT_STRUCT_METHODS,
        DIRECT_ITERATORS,
        DIRECT_MAPS,
    ] {
        assert_eq!(explain(program), None, "{program}");
    }
    assert_eq!(
        explain(
            "fn adder(k: F64) -> fn(F64) -> F64 { fn(x: F64) { x + k } }\nfn main() effects { Console } { let f = adder(1.0); println(f(2.0)) }"
        ),
        Some(("adder".into(), "the return type fn(F64) -> F64".into()))
    );
    // Arrays, tuples, structs, options and maps print on the direct path
    // (ADR 0217); a Soa does not.
    assert_eq!(
        explain("fn main() effects { Console } { println([1, 2]) }"),
        None
    );
    assert_eq!(
        explain(
            "struct P { x: Int }\nfn main() effects { Console } { let s: Soa[P] = Soa.new()\nprintln(s) }"
        ),
        Some(("println(s)".into(), "the call to 'println'".into()))
    );
    // Closures named like builtins stay direct and call the closure; the
    // differential test below checks what they print.
    for program in [SHADOWED_PRINT, SHADOWED_PRINT_PARAM] {
        assert_eq!(explain(program), None, "{program}");
    }
    // A function type with function-typed parameters needs a higher-ranked
    // Rust closure type: it uses the full runtime instead (issue #137).
    assert_eq!(
        explain(HIGHER_ORDER),
        Some((
            "f".into(),
            "a parameter of type fn(fn(Int) -> Int) -> Int".into()
        ))
    );
    assert_eq!(
        explain(
            "fn main() effects { Console } {\n  let h = fn(g: fn(Int) -> Int) { g(5) }\n  println(h(fn(x: Int) { x * 2 }))\n}"
        )
        .map(|(_, why)| why),
        Some("a value of type fn(fn(Int) -> Int) -> Int".into())
    );
    // Generators, async functions and defer leave the subset only where
    // they are reachable from main (ADR 0090).
    assert_eq!(explain(UNREACHABLE_RUNTIME_ONLY), None);
    assert_eq!(
        explain(&UNREACHABLE_RUNTIME_ONLY.replace("println(1)", "println(1)\n  let _ = tidy()")),
        Some(("defer { println(\"x\") }".into(), "defer".into()))
    );
    assert_eq!(
        explain(&UNREACHABLE_RUNTIME_ONLY.replace("println(1)", "for x in pair(1) { println(x) }")),
        Some(("pair".into(), "generators and async functions".into()))
    );
    // Nested arrays and enums are direct values (ADR 0217, ADR 0250); an
    // enum whose values could nest without bound is not.
    assert_eq!(
        explain(
            "fn first(xs: Array[Array[Int]]) -> Int { xs[0][0] } fn main() { let _ = first([[1]]) }"
        ),
        None
    );
    assert_eq!(
        explain("enum E { A, B }\nfn first(e: E) -> Int { 0 } fn main() { let _ = first(E.A) }"),
        None
    );
    assert_eq!(
        explain(
            "enum L { Nil, Cons(Int, Array[L]) }\nfn first(l: L) -> Int { 0 } fn main() { let _ = first(L.Nil) }"
        ),
        Some(("l".into(), "a parameter of type L".into()))
    );
    let (direct, _) =
        source("enum E { A, B(String) }\nfn main() effects { Console } { println(E.B(\"x\")) }");
    assert!(!direct.contains("mod science") && direct.contains("enum Enum0"));
    for program in [
        "fn positive(n:Int) -> Int requires n>0\n { n } fn main() { let _ = positive(0) }",
        "fn main() { let mut a = [[1], [2]]; a[1][0] = 3; assert a[1][0] == 3 }",
        "fn main() { let mut x = 3; while x > 0 invariant x >= 0\n { x -= 1 } }",
        "enum T[A] { L, N(A) }\nfn main() effects { Console } { let t: T[Int] = T.N(1)\nprintln(t) }",
    ] {
        let (fallback, optimize) = source(program);
        assert!(fallback.contains("mod science") && !optimize, "{program}");
    }
}

const DIRECT_STRUCT_METHODS: &str = r#"struct P { x: F64, y: F64, vx: F64, vy: F64 }
impl P {
  fn step(self: Self, dt: F64) -> P { P { x: self.x + self.vx * dt, y: self.y + self.vy * dt, ..self } }
  fn energy(self: Self) -> F64 { 0.5 * (self.vx * self.vx + self.vy * self.vy) }
}
fn main() effects { Console } {
  let mut ps: Array[P] = []
  for i in 0..<100 { ps = ps.push(P { x: i.to_f64(), y: 0.0, vx: 1.0, vy: (i % 7).to_f64() }) }
  for t in 0..<30 {
    for i in 0..<ps.len() { ps[i] = ps[i].step(0.01) }
  }
  let mut e = 0.0
  for p in ps { e += p.energy() }
  println((ps[10].x, e))
}"#;

const DIRECT_ITERATORS: &str = r#"fn main() effects { Console } {
  let xs = (0..<1000).collect()
  let a = xs.iter().map(fn(x) { x * 3 }).filter(fn(x) { x % 2 == 0 }).fold(0, fn(acc, x) { (acc + x) % 1000003 })
  let b = xs.iter().map(fn(x) { x + 1 }).filter(fn(x) { x % 5 == 0 }).count()
  let sorted = xs.iter().map(fn(x) { (x * 7919) % 100003 }).collect().sorted()
  println((a, b, sorted[500]))
}"#;

const DIRECT_MAPS: &str = r#"fn main() effects { Console } {
  let mut m: Map[Int, Int] = Map.new()
  for i in 0..<2000 {
    m = m.insert(i * 31 % 1009, i)
  }
  let mut hits = 0
  for i in 0..<2000 {
    match m.get(i) {
      Some(v) => { hits += v % 3 },
      None => {}
    }
  }
  let mut s: Set[String] = Set.new()
  for i in 0..<500 { s = s.insert(format("k{}", i % 200)) }
  println((m.len(), hits, s.len()))
}"#;

/// Traps inside impl methods, iterator callbacks, options, results and
/// map lookups on the direct path have the interpreter's codes, messages
/// and positions on native and WASM (ADR 0217).
#[test]
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
        let program = shiki_syntax::parse(&source).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        assert_eq!(checked.explain_native().unwrap(), None, "{source}");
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
            assert_eq!(out.stderr, reference.stderr, "{target} {source}");
        }
    }
}

/// Programs over `Result[Struct, String]`, `Option[Struct]` and enums stay
/// on the direct path (#257, ADR 0250), and their failed unwraps, `expect`,
/// compound assertions, depth limits inside callbacks and impl methods of
/// enums, overflows in callbacks and `Err` from `main` have the
/// interpreter's codes, messages and positions on native and WASM.
#[test]
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
        let program = shiki_syntax::parse(&source).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        assert_eq!(checked.explain_native().unwrap(), None, "{source}");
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
            assert_eq!(out.stderr, reference.stderr, "{target} {source}");
        }
    }
}

/// `shiki build --target native --explain` no longer notes the full runtime
/// for a function that returns `Result[CustomStruct, String]` (#257), as
/// text and as JSON, and the executable prints what the interpreter does.
#[test]
#[ignore = "requires rustc (run in CI)"]
fn explain_keeps_struct_results_on_the_direct_path() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("entries.shiki");
    let exe = dir.path().join("entries");
    let (path, exe) = (file.to_str().unwrap(), exe.to_str().unwrap());
    fs::write(
        &file,
        "struct Entry { key: String, amount: Int }\nenum Kind { Credit, Debit(Int) }\n\nfn parse(line: String) -> Result[Entry, String] {\n  let parts = line.split(\"=\")\n  if parts.len() != 2 {\n    return Err(format(\"expected key=amount, found {}\", line))\n  }\n  let amount = parts[1].trim().to_int().ok_or(\"amount is not a number\")?\n  Ok(Entry { key: parts[0].trim(), amount: amount })\n}\n\nfn kind(e: Entry) -> Kind {\n  if e.amount >= 0 { Kind.Credit } else { Kind.Debit(0 - e.amount) }\n}\n\nfn main() effects { Console } {\n  for line in [\"a = 1\", \"b = -2\", \"c\", \"d = x\"] {\n    match parse(line) {\n      Ok(e) => println((e, kind(e))),\n      Err(message) => println(message),\n    }\n  }\n}\n",
    )
    .unwrap();
    let out = cli(&["build", path, "--target", "native", "--explain", "-o", exe]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "note[SHK-B004]: native code uses the direct path\n"
    );
    let reference = cli(&["run", path]);
    let native = Command::new(exe).output().unwrap();
    assert_eq!(native.stdout, reference.stdout);
    assert_eq!(
        String::from_utf8(native.stdout).unwrap(),
        "(Entry { amount: 1, key: \"a\" }, Credit)\n(Entry { amount: -2, key: \"b\" }, Debit(2))\nexpected key=amount, found c\namount is not a number\n"
    );
    let out = cli(&[
        "build",
        path,
        "--target",
        "native",
        "--explain",
        "--format",
        "json",
        "-o",
        exe,
    ]);
    assert!(out.status.success(), "{out:?}");
    let note: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(note["code"], "SHK-B004");
    assert_eq!(note["message"], "native code uses the direct path");
    assert!(note.get("span").is_none(), "{note}");
}

// A write or read of a place of a local on the full runtime checks each
// index as it is evaluated, before the right-hand side, and reports the
// same error as the interpreter (ADR 0233).
#[test]
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
fn task_groups_stream_output_in_argument_order() {
    use std::io::{BufRead, BufReader, Read};
    let dir = tempdir().unwrap();
    let file = dir.path().join("stream.shiki");
    fs::write(&file, STREAMED_JOIN).unwrap();
    for target in ["interpreter", "js", "native", "wasm"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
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
    let program = shiki_syntax::parse(REACHED).unwrap();
    let checked = shiki_interpreter::check(&program).unwrap();
    let (native, _) = checked.lower_native().unwrap();
    let (wasm, _) = checked.lower_wasm_located("").unwrap();
    for code in [&native, &wasm] {
        assert!(!code.contains("UNREACHED_MARKER"));
        assert!(!code.contains("\"never_called"));
        for name in [
            "sum_cents",
            "label",
            "fallback_retries",
            "square",
            "double",
            "closure_only",
            "upto",
        ] {
            assert!(code.contains(&format!("\"{name}\"")), "{name}");
        }
    }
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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

/// `source` with a call of a generic function at the end of `main`, which
/// keeps the program on the full runtime (the direct path has no generic
/// functions).
fn on_full_runtime(source: &str) -> String {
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

/// Issue #115: native code updates `m = m.insert/remove(..)` and
/// `s = s.insert/remove(..)` in the variable's own storage instead of
/// calling the copying method on a clone.
#[test]
fn native_map_and_set_self_updates_lower_in_place() {
    let lower = |input: &str| {
        let program = shiki_syntax::parse(input).unwrap();
        shiki_interpreter::check(&program)
            .unwrap()
            .lower_native()
            .unwrap()
            .0
    };
    for (source, calls) in COLLECTIONS.iter().zip([
        &[".map_insert_in_place(k,v,"][..],
        &[".map_insert_in_place(k,v,", ".map_remove_in_place(arg,"],
        &[
            ".set_mutate_in_place(\"insert\",arg)",
            ".set_mutate_in_place(\"remove\",arg)",
        ],
        &[".map_insert_in_place(k,v,", ".map_remove_in_place(arg,"],
    ]) {
        let code = lower(&on_full_runtime(source));
        for call in calls {
            assert!(code.contains(call), "{call} in {source}");
        }
    }
    // The direct path updates the map or set (`m` is `v6d`, `s` is `v73`)
    // through its own reference (ADR 0217).
    for (source, calls) in COLLECTIONS.iter().zip([
        &["Rc::make_mut(&mut v6d).insert(x0,x1)"][..],
        &[
            "Rc::make_mut(&mut v6d).insert(x0,x1)",
            "Rc::make_mut(&mut v6d).remove(&x0)",
        ],
        &[
            "Rc::make_mut(&mut v73).insert(x0)",
            "Rc::make_mut(&mut v73).remove(&x0)",
        ],
        &[
            "Rc::make_mut(&mut v6d).insert(x0,x1)",
            "Rc::make_mut(&mut v6d).remove(&x0)",
        ],
    ]) {
        let code = lower(source);
        assert!(!code.contains("mod science"), "{source}");
        for call in calls {
            assert!(code.contains(call), "{call} in {source}");
        }
    }
}

/// ADR 0127: native code inserts into a local array and appends to a local
/// string in place instead of rebuilding the whole value.
#[test]
fn native_insert_and_string_append_lower_in_place() {
    let program = shiki_syntax::parse(
        r#"fn main() effects { Console } {
          let mut xs: Array[Int] = []
          let mut s = ""
          for i in 0..<3 {
            xs = xs.insert(xs.len(), i)
            s += "x"
          }
          println(xs)
          println(s)
        }"#,
    )
    .unwrap();
    let (code, _) = shiki_interpreter::check(&program)
        .unwrap()
        .lower_native()
        .unwrap();
    assert!(code.contains(".insert_in_place(&k,v,"), "{code}");
    assert!(code.contains(".string_append_in_place(arg)"), "{code}");
}

/// `Int.rem_euclid` and `div_euclid` keep a program on the direct path
/// (#195), with the interpreter's zero-divisor and overflow traps.
#[test]
fn native_euclidean_division_uses_the_direct_path() {
    let program = shiki_syntax::parse(
        "fn main() effects { Console } {\n  let mut n = 0\n  for r in 0..<9 { n += (r - 7).rem_euclid(4) + r.div_euclid(-2) }\n  println(n)\n}",
    )
    .unwrap();
    let (code, _) = shiki_interpreter::check(&program)
        .unwrap()
        .lower_native()
        .unwrap();
    assert!(!code.contains("mod science"));
    assert!(code.contains(".checked_rem_euclid(y)"));
    assert!(code.contains(".checked_div_euclid(y)"));
    assert!(code.contains("\"SHK-R002\",\"division by zero\""));
}

/// ADR 0228: on the direct path, `p.f = p.f.push(x)` evaluates the
/// argument, then updates the field where it is stored instead of reading
/// it into a temporary, which would share it and copy it on every update.
#[test]
fn native_direct_path_updates_struct_fields_in_place() {
    let program = shiki_syntax::parse(
        "struct Bag { items: Array[Int], seen: Set[Int], n: Int }\n\
         fn main() effects { Console } {\n  let mut b = Bag { items: [], seen: Set.new(), n: 0 }\n  \
         for i in 0..<9 { b.items = b.items.push(i)\n b.seen = b.seen.insert(i)\n b.n += 1 }\n  \
         println((b.items.len(), b.seen.len(), b.n))\n}",
    )
    .unwrap();
    let (code, _) = shiki_interpreter::check(&program)
        .unwrap()
        .lower_native()
        .unwrap();
    // The fields are in name order: `items`, `n`, `seen`.
    assert!(code.contains(".0).push(x0);"), "{code}");
    assert!(code.contains(".2).insert(x0);"), "{code}");
    assert!(!code.contains(".0.clone());"), "{code}");
}

/// ADR 0228: the full runtime reads a field of a local that lives on
/// without cloning the record, and moves the field at its last use.
/// (`p` is `v70`.)
#[test]
fn native_lowering_moves_fields_that_are_not_read_again() {
    let program = shiki_syntax::parse(&on_full_runtime(
        r#"struct Holder { xs: Array[Int], n: Int }
        fn bump(mut xs: Array[Int], i: Int) -> Array[Int] { xs[i] = xs[i] + 1
          xs }
        fn main() effects { Console } {
          let mut p = Holder { xs: [0, 0], n: 1 }
          p.xs = bump(p.xs, 1)
          let n = p.n
          println((p.n, n))
          println(p)
        }"#,
    ))
    .unwrap();
    let (full, _) = shiki_interpreter::check(&program)
        .unwrap()
        .lower_native()
        .unwrap();
    assert!(
        full.contains("take_field_in(&mut v70,&REC0.names,1,\"xs\")"),
        "{full}"
    );
    // The field is borrowed at its slot in the literal's names (ADR 0233).
    assert!(
        full.contains("{let r=&v70;int_of(field_in(r,&REC0.names,0,\"n\"))}"),
        "{full}"
    );
    assert!(!full.contains("field(v70.clone()"), "{full}");
}

/// ADR 0233: struct literals and variants share their names, places of a
/// local are read through borrows and scalar places written in place, and
/// a `mut` pattern binding of an `Int` is a Rust integer.
#[test]
fn native_lowering_shares_record_layouts_and_writes_scalar_places() {
    let program = shiki_syntax::parse(&on_full_runtime(
        r#"struct P { x: F64, n: Int }
        struct W { ps: Array[P] }
        enum Shape { Dot, Circle(F64) }
        fn area(s: Shape) -> F64 { match s { Dot => 0.0, Circle(r) => r * r } }
        fn main() effects { Console } {
          let mut w = W { ps: [P { n: 1, x: 2.0 }] }
          w.ps[0].x += 1.5
          w.ps[0].n = 3
          println(w.ps[0].x.sqrt())
          let P { x: _, n: mut n } = w.ps[0]
          n += 1
          println(n)
          println(area(Circle(w.ps[0].x)))
        }"#,
    ))
    .unwrap();
    let (full, _) = shiki_interpreter::check(&program)
        .unwrap()
        .lower_native()
        .unwrap();
    // One layout per struct and one static per tag, shared by every use.
    assert!(full.contains("static REC1:"), "{full}");
    assert!(!full.contains("static REC2:"), "{full}");
    assert!(full.contains("static TAG1:"), "{full}");
    assert!(!full.contains("static TAG2:"), "{full}");
    assert!(full.contains("V::record_from(&REC"), "{full}");
    assert!(full.contains("variant_is(&"), "{full}");
    assert!(full.contains("V::tagged_array(TAG"), "{full}");
    // Scalar places: indices checked in order, then a write in place.
    assert!(full.contains("r.array_bounds(i0,"), "{full}");
    assert!(full.contains("field_in_mut(r,&REC"), "{full}");
    assert!(full.contains("item_ref_mut(r,i0,"), "{full}");
    assert!(!full.contains("v77.assign_place"), "{full}");
    // A borrowed read and a native method of the `F64` it reads.
    assert!(full.contains("f64::sqrt({let r=&"), "{full}");
    assert!(full.contains("Rebind::<i64>::rebind(&"), "{full}");
}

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
fn native_lowering_moves_plain_type_parameters_and_builds_variants_once() {
    let program = shiki_syntax::parse(PLAIN_PARAMETERS).unwrap();
    let (full, _) = shiki_interpreter::check(&program)
        .unwrap()
        .lower_native()
        .unwrap();
    // `b` of `steps` moves into the call through its bound; `h` of
    // `hooks` does not, as a `Fun` holds a function.
    assert!(
        full.contains("method(std::mem::replace(&mut v62,UNIT),\"step\""),
        "{full}"
    );
    assert!(full.contains("method(v68.clone(),\"hook\""), "{full}");
    // A variant with a payload and a tuple take one allocation.
    assert!(full.contains("V::tagged_array(TAG"), "{full}");
    assert!(!full.contains("V::tagged(TAG0.clone(),vec![V"), "{full}");
    // The arms of `walk` reassign `cur`, which the match borrows.
    assert!(full.contains("let item:&V=&v637572;"), "{full}");
    // Char tests and `is_empty` run in place, scalar fields are written
    // without a drop and a moved field is given up at its slot.
    assert!(full.contains(".is_ascii_digit()"), "{full}");
    assert!(full.contains("array_len(&v737461636b)==0"), "{full}");
    assert!(full.contains("int_set(field_in_mut(r,&REC"), "{full}");
    assert!(full.contains("take_field_in(&mut v6e657874,&REC"), "{full}");
}

#[test]
#[ignore = "requires rustc (run in CI)"]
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

/// ADR 0105: native code moves a local at its last use, so a uniquely
/// owned value is updated in place; shared and resource-holding values are
/// still cloned. (`xs` is `v7873`, `ys` is `v7973` and `fs` is `v6673`.)
#[test]
fn native_lowering_moves_last_uses_of_plain_data() {
    let lower = |input: &str| {
        let program = shiki_syntax::parse(input).unwrap();
        shiki_interpreter::check(&program)
            .unwrap()
            .lower_native()
            .unwrap()
    };
    let (full, _) = lower(&on_full_runtime(
        r#"struct Bag { items: Array[Int] }
        fn grown(xs: Array[Int]) -> Array[Int] { xs.push(1) }
        fn main() effects { Console } {
          let xs = [1]
          let ys = xs.push(2)
          println(xs)
          let mut b = Bag { items: grown(ys) }
          b.items = b.items.push(3)
          println(b)
        }"#,
    ));
    assert!(full.contains("std::mem::replace(&mut v7873,UNIT)"));
    // A built-in method of an array is called directly (ADR 0231).
    assert!(full.contains("builtin1(v7873.clone(),\"push\""));
    assert!(full.contains("std::mem::replace(&mut v7973,UNIT)"));
    assert!(full.contains(".modify_place(&steps,"));
    let (direct, _) = lower(
        r#"fn grown(xs: Array[Int]) -> Array[Int] { xs.push(xs.len()) }
        fn main() effects { Console } {
          let xs = [1]
          let ys = grown(xs)
          println(ys.len())
        }"#,
    );
    assert!(!direct.contains("mod science"));
    assert!(direct.contains("mut v7873:"));
    assert!(
        direct.contains("let mut out=std::mem::take(&mut v7873);Rc::make_mut(&mut out).push(x)")
    );
    let (closures, _) = lower(
        r#"fn main() effects { Console } {
          let f = fn() { 1 }
          let fs = [f]
          let gs = fs.push(f)
          println(gs.len())
        }"#,
    );
    assert!(!closures.contains("&mut v6673"));
}

/// `shiki build --target wasm --explain` names the WASM path the same way as
/// the native one (ADR 0155).
#[test]
#[ignore = "requires rustc and wasm32-wasip1 (run in CI)"]
fn explain_describes_the_wasm_path() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("w.shiki");
    let out_file = dir.path().join("w.wasm");
    let (path, out_path) = (file.to_str().unwrap(), out_file.to_str().unwrap());
    let build = |source: &str| {
        fs::write(&file, source).unwrap();
        let out = cli(&[
            "build",
            path,
            "--target",
            "wasm",
            "--explain",
            "-o",
            out_path,
        ]);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stderr).unwrap()
    };
    assert_eq!(
        build("fn main() effects { Console } { println(1) }\n"),
        "note[SHK-B004]: WASM uses the direct path\n"
    );
    let full = build(
        "fn f(x: Int) -> Int requires x > 0 { x }\nfn main() effects { Console } { println(f(1)) }\n",
    );
    assert!(
        full.starts_with(&format!(
            "{path}:1:4: note[SHK-B004]: WASM uses the full runtime because of contracts"
        )),
        "{full}"
    );
}

/// `shiki build --explain` reports each update that copies, with the reason,
/// as text and as JSON Lines, after the unchanged SHK-B004 note.
#[test]
#[ignore = "requires rustc (run in CI)"]
fn explain_reports_copies_with_reasons() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("copies.shiki");
    let exe = dir.path().join("copies.exe");
    fs::write(
        &file,
        "fn main() effects { Console } {\n  let xs = [1]\n  let ys = xs.push(2)\n  println((xs, ys))\n}\n",
    )
    .unwrap();
    let (file, exe) = (file.to_str().unwrap(), exe.to_str().unwrap());
    let out = cli(&["build", file, "--target", "native", "--explain", "-o", exe]);
    assert!(out.status.success(), "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    let lines: Vec<&str> = stderr.lines().collect();
    assert!(lines[0].contains("note[SHK-B004]"), "{stderr}");
    assert_eq!(
        lines[1],
        format!(
            "{file}:3:12: note[SHK-B005]: xs.push(..) copies 'xs' instead of updating it in place: 'xs' is used again at line 4"
        )
    );
    let out = cli(&[
        "build",
        file,
        "--target",
        "native",
        "--explain",
        "--format",
        "json",
        "-o",
        exe,
    ]);
    assert!(out.status.success(), "{out:?}");
    let notes: Vec<serde_json::Value> = String::from_utf8(out.stderr)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(notes[0]["code"], "SHK-B004");
    let copy = &notes[1];
    assert_eq!(copy["code"], "SHK-B005");
    assert_eq!(copy["severity"], "note");
    assert_eq!(copy["span"]["startByte"], 58);
    assert_eq!(copy["copy"]["variable"], "xs");
    assert_eq!(copy["copy"]["update"], "xs.push(..)");
    assert_eq!(copy["copy"]["reason"], "used-later");
    assert_eq!(copy["copy"]["related"]["line"], 4);
    assert_eq!(notes.len(), 2);
}

/// A reason in another file than the update's names that file (ADR 0232).
#[test]
#[ignore = "requires rustc (run in CI)"]
fn explain_names_the_file_of_a_reason_in_another_file() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("lib")).unwrap();
    fs::write(
        dir.path().join("lib/fill.shiki"),
        "module lib.fill\n\npub fn fill(xs: Array[Int]) -> Array[Int] {\n  let mut ys = xs\n  ys[0] = 1\n  ys\n}\n",
    )
    .unwrap();
    let main = dir.path().join("main.shiki");
    fs::write(
        &main,
        "module main\nimport lib.fill as f\n\nfn main() effects { Console } {\n  let xs = [0, 0]\n  let ys = f.fill(xs)\n  println((xs, ys))\n}\n",
    )
    .unwrap();
    let exe = dir.path().join("main.exe");
    let (main, exe) = (main.to_str().unwrap(), exe.to_str().unwrap());
    let out = cli(&["build", main, "--target", "native", "--explain", "-o", exe]);
    assert!(out.status.success(), "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    let note = stderr.lines().find(|l| l.contains("SHK-B005")).unwrap();
    assert!(note.contains("fill.shiki:5:3: note[SHK-B005]"), "{stderr}");
    assert!(
        note.ends_with(&format!(
            "the call at {main}:6 passes 'xs', and 'xs' is used again at {main}:7"
        )),
        "{stderr}"
    );
}

#[test]
#[ignore = "requires rustc (run in CI)"]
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
        .map(|s| on_full_runtime(s))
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
#[ignore = "requires rustc (run in CI)"]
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
            "SHK-R007",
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
        (
            "fn main() effects { Console } { println(format(\"{:.2f}\", 0.0 / 0.0)) }",
            "SHK-R007",
        ),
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
    let src = r#"async fn main() effects { Async, Console } {
  let value = await Cli.read_line()
}"#;
    fs::write(&path, src).unwrap();
    for target in ["native", "wasm"] {
        let out = cli(&[
            "run",
            path.to_str().unwrap(),
            "--target",
            target,
            "--format",
            "json",
        ]);
        assert!(!out.status.success());
        let d: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B001");
        assert_eq!(d["span"]["startByte"], src.find("Cli.read_line").unwrap());
        assert!(d["message"].as_str().unwrap().contains("Cli.read_line"));
    }
}

/// ADR 0081: compiled targets have no policy, process or signals, so the
/// system operations fail closed before any toolchain runs. WASI modules
/// also have no file host (ADR 0183).
#[test]
fn system_operations_fail_closed_on_compiled_targets() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    for (effects, call) in [
        ("Environment", "Sys.platform()"),
        ("Environment", "Sys.cwd()"),
        ("FileSystem", "Fs.create_temp_dir(\"x\")"),
        ("FileSystem", "Fs.remove_temp(\"x\")"),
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
        // Native programs take file grants from `--policy` (ADR 0183).
        let targets: &[&str] = if op.starts_with("Fs.") {
            &["wasm"]
        } else {
            &["native", "wasm"]
        };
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
    for (src, marker) in [
        (
            r#"extern "C" fn twice(n: Int) -> Int effects { Unsafe }
async fn main() effects { Async, Unsafe } { let result = await twice(21) }"#,
            "twice",
        ),
        // Uuid.v4 and Random.bytes run on native and WASM since ADR 0188;
        // Http has no host there.
        (
            r#"async fn main() effects { Async, Network } { let result = await Http.get("127.0.0.1:80", "/") }"#,
            "Http.get",
        ),
    ] {
        fs::write(&path, src).unwrap();
        for target in ["native", "wasm"] {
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
#[ignore = "requires rustc and wasm32-wasip1 (run in CI)"]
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

/// `shiki run --target wasm` writes a large output through a pipe in full,
/// and reports an exhausted linear-memory stack as a located SHK-R005
/// without a backend error (ADR 0153).
#[test]
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
fn wasm_runner_writes_large_output_and_locates_stack_exhaustion() {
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
    // A function with many locals takes more linear-memory stack per call
    // than 9,000 calls leave, with or without the runtime library (ADR 0220,
    // ADR 0231). 150 locals no longer exhausted the stack once the runtime
    // changes of ADR 0224 to 0229 made the frames smaller.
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
    heavy.push_str("fn main() effects { Console } {\n  println(heavy(9000, 1))\n}\n");
    let deep = dir.path().join("heavy.shiki");
    fs::write(&deep, heavy).unwrap();
    for cache in [None, Some("off")] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
        if let Some(cache) = cache {
            command.env("SHIKI_BUILD_CACHE", cache);
        }
        let wasm = command
            .args(["run", deep.to_str().unwrap(), "--target", "wasm"])
            .output()
            .unwrap();
        assert_eq!(wasm.status.code(), Some(1), "{wasm:?}");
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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

/// A function with many locals takes hundreds of KiB of stack per call in
/// the native full runtime at opt-level 0, which the single-crate build
/// still uses, so 9,000 calls overflowed its 1 GiB stack before the call
/// depth limit. It stops with a located SHK-R005 instead, and deep values
/// compared, hashed, shown and dropped at the bottom of a deep recursion
/// still match the interpreter (#234, ADR 0159). The optimized program
/// part linked with the runtime library takes a few KiB per call and
/// finishes (ADR 0231).
#[test]
#[ignore = "requires rustc (run in CI)"]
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
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("SHIKI_BUILD_CACHE", cache)
            .args(["run", path.to_str().unwrap(), "--target", "native"])
            .output()
            .unwrap()
    };
    // The unoptimized single-crate build runs out of stack below the depth
    // limit and stops at the last call.
    let out = native(Path::new("off"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(out.stdout.is_empty());
    assert!(
        stderr.contains("heavy.shiki:1:4: error[SHK-R005]: call depth limit exceeded"),
        "{stderr}"
    );
    // A program part linked with the runtime library is optimized and
    // uses far less stack per call, so it finishes like the interpreter
    // (ADR 0231).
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
#[ignore = "requires cached runtime dependencies, rustc, wasm32-wasip1 and Node.js"]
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
    // A WASI program takes no file grants, and a grant must be a boolean.
    let wasm = run("wasm", Some(r#"{"random": true, "read_root": "."}"#));
    let stderr = String::from_utf8_lossy(&wasm.stderr);
    assert!(stderr.contains("SHK-I005"), "{stderr}");
    assert!(
        stderr.contains("WASM programs take only random, not read_root"),
        "{stderr}"
    );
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
#[ignore = "requires cached runtime dependencies and rustc"]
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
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
#[ignore = "requires cached runtime dependencies, rustc, wasm32-wasip1 and Node.js"]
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
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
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

    // WASI programs have no file access.
    let wasm = cli(&["run", program, "--target", "wasm"]);
    assert!(!wasm.status.success());
    let stderr = String::from_utf8_lossy(&wasm.stderr);
    assert!(
        stderr.contains(
            "error[SHK-B001]: Fs.write_text requires the native interpreter or --target native"
        ),
        "{stderr}"
    );
}

/// Full-runtime programs for the runtime library tests (ADR 0220): an enum
/// built and walked by recursion (`format` keeps it on the full-runtime path
/// now that Verified Core IR compiles recursive ADTs standalone, ADR 0270),
/// and string methods.
const LINKED_ADT: &str = "enum Expr { Num(Int), Add(Expr, Expr), Neg(Expr) }
fn build(d: Int) -> Expr {
  if d == 0 { Expr.Num(1) } else if d % 3 == 0 { Expr.Neg(build(d - 1)) } else { Expr.Add(build(d - 1), Expr.Num(d)) }
}
fn eval(e: Expr) -> Int {
  match e { Expr.Num(n) => n, Expr.Add(a, b) => eval(a) + eval(b), Expr.Neg(a) => 0 - eval(a) }
}
fn main() effects { Console } {
  println(format(\"{}\", eval(build(40))))
}
";
const LINKED_STRINGS: &str = "fn main() effects { Console } {
  let words = \"alpha,beta,gamma\".split(\",\")
  println((words.len(), words.join(\"-\").to_upper(), \"x\".repeat(3)))
}
";
/// Unbounded recursion, and a deep value walked at the bottom of a deep
/// recursion (ADR 0117, 0159).
const LINKED_DEPTH: &str = "enum L { Nil, Cons(Int, L) }
fn build(n: Int) -> L { if n == 0 { L.Nil } else { L.Cons(n, build(n - 1)) } }
fn len(l: L) -> Int { match l { L.Nil => 0, L.Cons(_, rest) => 1 + len(rest) } }
fn down(m: Map[Int, Int], n: Int) -> Int { 1 + down(m, n + 1) }
fn main() effects { Console } {
  let l = build(9990)
  println(len(l))
  println(l == l)
  println(format(\"{}\", l).len())
  println(down(Map.new(), 0))
}
";

/// The library entry of a cache directory, `runtime-v1/<key>`.
/// The failure records of the runtime libraries in `cache`: a library that
/// did not build (`.failed`) and a program that did not link (`.unlinked`).
fn library_failures(cache: &Path) -> String {
    let Ok(entries) = fs::read_dir(cache.join("runtime-v1")) else {
        return "no runtime-v1 directory".into();
    };
    let mut out = String::new();
    for path in entries.map(|e| e.unwrap().path()) {
        if path
            .extension()
            .is_some_and(|e| e == "failed" || e == "unlinked")
        {
            let text = fs::read_to_string(&path).unwrap_or_default();
            out.push_str(&format!("== {}\n{text}\n", path.display()));
        }
    }
    out
}

fn library_entries(cache: &Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = fs::read_dir(cache.join("runtime-v1")) else {
        return Vec::new();
    };
    entries
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect()
}

fn with_cache(cache: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("SHIKI_BUILD_CACHE", cache)
        .args(args)
        .output()
        .unwrap()
}

/// A full-runtime program links the optimized runtime library: it is built
/// once into the build cache and reused, used only while its hash matches
/// and its directories are private, and never needed. Every build prints
/// the same output as the single-crate build (ADR 0220). Builds are
/// reproducible, so equal bytes tell which way a program was built.
#[cfg(unix)]
#[test]
#[ignore = "requires rustc and builds the runtime library (run in CI)"]
fn native_programs_link_the_cached_runtime_library() {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let cache = dir.path().join("cache");
    let write = |name: &str, source: &str| {
        let path = dir.path().join(name);
        fs::write(&path, source).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let adt = write("adt.shiki", LINKED_ADT);
    let strings = write("strings.shiki", LINKED_STRINGS);
    let build = |cache: &Path, source: &str, out: &str| {
        let out = dir.path().join(out);
        let result = with_cache(
            cache,
            &[
                "build",
                source,
                "--target",
                "native",
                "-o",
                out.to_str().unwrap(),
            ],
        );
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let run = Command::new(&out).output().unwrap();
        assert!(run.status.success(), "{run:?}");
        (fs::read(&out).unwrap(), run.stdout)
    };
    let (single, expected) = build(Path::new("off"), &adt, "single");
    let reference = cli(&["run", &adt, "--target", "interpreter"]);
    assert_eq!(expected, reference.stdout);

    // The first build builds the library, the next ones reuse it.
    let (linked, output) = build(&cache, &adt, "linked");
    assert_eq!(output, expected);
    assert!(
        linked != single,
        "the program did not link the library:\n{}",
        library_failures(&cache)
    );
    let [entry] = library_entries(&cache).try_into().unwrap();
    let root = cache.join("runtime-v1");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&root), mode(&entry)), (0o700, 0o700));
    let library = entry.join("libshiki_runtime.rlib");
    let original = fs::read(&library).unwrap();
    let digest = format!("{:x}\n", Sha256::digest(&original));
    assert_eq!(fs::read_to_string(entry.join("sha256")).unwrap(), digest);
    let built = fs::metadata(&library).unwrap().modified().unwrap();
    let (_, output) = build(&cache, &strings, "strings");
    let reference = cli(&["run", &strings, "--target", "interpreter"]);
    assert_eq!(output, reference.stdout);
    assert_eq!(build(&cache, &adt, "again").0, linked);
    assert_eq!(fs::metadata(&library).unwrap().modified().unwrap(), built);
    assert_eq!(library_entries(&cache).len(), 1);

    // A library whose bytes do not match the recorded hash is never linked.
    // A recent failed build stops the rebuild, which leaves the single-crate
    // build; without it the library is rebuilt.
    let mut bytes = original.clone();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0x55;
    fs::write(&library, &bytes).unwrap();
    let key = entry.file_name().unwrap().to_str().unwrap().to_owned();
    let failed = root.join(format!("{key}.failed"));
    fs::write(&failed, "").unwrap();
    assert_eq!(
        build(&cache, &adt, "tampered"),
        (single.clone(), expected.clone())
    );
    fs::remove_file(&failed).unwrap();
    assert_eq!(
        build(&cache, &adt, "rebuilt"),
        (linked.clone(), expected.clone())
    );
    assert_eq!(fs::read(&library).unwrap(), original);
    assert_eq!(fs::read_to_string(entry.join("sha256")).unwrap(), digest);

    // A cache directory that others can write is never used. A library
    // directory that others can write is replaced.
    fs::set_permissions(&root, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(
        build(&cache, &adt, "shared"),
        (single.clone(), expected.clone())
    );
    assert_eq!(mode(&root), 0o777);
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(
        build(&cache, &adt, "replaced"),
        (linked.clone(), expected.clone())
    );
    assert_eq!(mode(&entry), 0o700);

    // Depth limits and stack guards trap the same way with the library.
    let depth = write("depth.shiki", LINKED_DEPTH);
    let run = |cache: &Path| with_cache(cache, &["run", &depth, "--target", "native"]);
    let linked = run(&cache);
    let single = run(Path::new("off"));
    assert_eq!(linked.status.code(), Some(1));
    assert_eq!(linked.stdout, single.stdout);
    assert_eq!(linked.stderr, single.stderr);
    let stderr = String::from_utf8_lossy(&linked.stderr);
    assert!(
        stderr.contains("depth.shiki:4:4: error[SHK-R005]: call depth limit exceeded"),
        "{stderr}"
    );
    let reference = cli(&["run", &depth, "--target", "interpreter"]);
    assert_eq!(linked.stdout, reference.stdout);
    assert_eq!(linked.stderr, reference.stderr);
}

/// A full-runtime program with Cargo features links the runtime library of
/// those features, which Cargo builds once with their dependencies. The
/// cache keeps the dependencies with their hashes, and an unchanged program
/// skips its build like one without features. A dependency whose bytes
/// changed is never linked (ADR 0230).
#[cfg(unix)]
#[test]
#[ignore = "requires cached runtime dependencies and rustc"]
fn native_programs_with_cargo_features_link_their_runtime_library() {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let root = dir.path();
    let cache = root.join("cache");
    let tools = root.join("tools");
    let calls = root.join("calls");
    fs::create_dir(&tools).unwrap();
    // Count the compilations, not the version probes.
    for tool in ["rustc", "cargo"] {
        let wrapper = tools.join(tool);
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nexport PATH=\"$ORIGINAL_PATH\"\ncase \"$1\" in\n  -vV|-V) ;;\n  *) echo {tool} >> \"$CALLS\" ;;\nesac\nexec {tool} \"$@\"\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let source = root.join("env.shiki");
    let program = |n: i64| {
        fs::write(
            &source,
            format!(
                "async fn main() effects {{ Async, Console, Environment }} {{\n  println(await Env.get(\"SHIKI_LIBRARY_TEST\"))\n  let mut total = 0\n  for i in 0..<{n} {{ total += i }}\n  println(total)\n}}\n"
            ),
        )
        .unwrap();
    };
    let build = |cache: &Path, out: &str| {
        let out = root.join(out);
        let result = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("ORIGINAL_PATH", std::env::var_os("PATH").unwrap())
            .env("PATH", &tools)
            .env("CALLS", &calls)
            .env("SHIKI_BUILD_CACHE", cache)
            .arg("build")
            .arg(&source)
            .args(["--target", "native", "-o"])
            .arg(&out)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let run = Command::new(&out).output().unwrap();
        assert!(run.status.success(), "{run:?}");
        (fs::read(&out).unwrap(), run.stdout)
    };
    let count = || {
        fs::read_to_string(&calls)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    program(10);
    let (single, expected) = build(Path::new("off"), "single");
    let reference = cli(&["run", source.to_str().unwrap(), "--target", "interpreter"]);
    assert_eq!(expected, reference.stdout);
    assert_eq!(count(), ["cargo"]);

    // Cargo builds the library, and the program's own part links it.
    let (linked, output) = build(&cache, "linked");
    assert_eq!(output, expected);
    assert!(
        linked != single,
        "the program did not link the library (compilations {:?}):\n{}",
        count(),
        library_failures(&cache)
    );
    assert_eq!(count(), ["cargo", "cargo", "rustc"]);
    let [entry] = library_entries(&cache).try_into().unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let deps = entry.join("deps");
    assert_eq!((mode(&entry), mode(&deps)), (0o700, 0o700));
    let list = fs::read_to_string(entry.join("deps.sha256")).unwrap();
    for line in list.lines() {
        let (hash, name) = line.split_once(' ').unwrap();
        let bytes = fs::read(deps.join(name)).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(&bytes)), hash);
    }
    let dependency = list
        .lines()
        .find_map(|l| {
            l.split_once(' ')
                .filter(|(_, n)| n.starts_with("libserde_json"))
        })
        .map(|(_, name)| deps.join(name))
        .unwrap();

    // An unchanged program skips its build; a changed one links again.
    assert_eq!(build(&cache, "linked").0, linked);
    assert_eq!(count().len(), 3);
    program(20);
    let (changed, output) = build(&cache, "changed");
    let reference = cli(&["run", source.to_str().unwrap(), "--target", "interpreter"]);
    assert_eq!(output, reference.stdout);
    assert_ne!(changed, linked);
    assert_eq!(count().len(), 4);

    // A dependency that does not match its hash is never linked: after a
    // recent failed build the program builds as one crate, and otherwise
    // the library is rebuilt.
    let mut bytes = fs::read(&dependency).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0x55;
    fs::write(&dependency, &bytes).unwrap();
    let key = entry.file_name().unwrap().to_str().unwrap().to_owned();
    let failed = cache.join("runtime-v1").join(format!("{key}.failed"));
    fs::write(&failed, "").unwrap();
    program(30);
    let reference = cli(&["run", source.to_str().unwrap(), "--target", "interpreter"]);
    let (tampered, output) = build(&cache, "tampered");
    assert_eq!(output, reference.stdout);
    assert_eq!(count()[4..], ["cargo"]);
    fs::remove_file(&failed).unwrap();
    let (rebuilt, output) = build(&cache, "rebuilt");
    assert_eq!(output, reference.stdout);
    assert_ne!(rebuilt, tampered);
    assert_eq!(count()[5..], ["cargo", "rustc"]);
    let list = fs::read_to_string(entry.join("deps.sha256")).unwrap();
    for line in list.lines() {
        let (hash, name) = line.split_once(' ').unwrap();
        let bytes = fs::read(deps.join(name)).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(&bytes)), hash);
    }
}

/// Parallel WASM builds on an empty cache all succeed with the same output:
/// one builds the library while the others build a single crate. The
/// library then keeps the depth limits of the module (ADR 0153, 0220).
#[test]
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
fn parallel_wasm_builds_share_one_runtime_library() {
    let dir = tempdir().unwrap();
    let cache = dir.path().join("cache");
    let adt = dir.path().join("adt.shiki");
    fs::write(&adt, LINKED_ADT).unwrap();
    let adt = adt.to_str().unwrap();
    let reference = cli(&["run", adt, "--target", "interpreter"]);
    let outputs: Vec<Output> = std::thread::scope(|s| {
        let runs: Vec<_> = (0..4)
            .map(|_| s.spawn(|| with_cache(&cache, &["run", adt, "--target", "wasm"])))
            .collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect()
    });
    for out in &outputs {
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, reference.stdout);
    }
    let [entry] = library_entries(&cache).try_into().unwrap();
    let library = entry.join("libshiki_runtime.rlib");
    let built = fs::metadata(&library).unwrap().modified().unwrap();
    let build = |cache: &Path, out: &str| {
        let out = dir.path().join(out);
        let result = with_cache(
            cache,
            &[
                "build",
                adt,
                "--target",
                "wasm",
                "-o",
                out.to_str().unwrap(),
            ],
        );
        assert!(result.status.success(), "{result:?}");
        fs::read(out).unwrap()
    };
    assert_ne!(
        build(&cache, "linked.wasm"),
        build(Path::new("off"), "single.wasm")
    );
    assert_eq!(fs::metadata(&library).unwrap().modified().unwrap(), built);

    let depth = dir.path().join("depth.shiki");
    fs::write(&depth, LINKED_DEPTH).unwrap();
    let run =
        |cache: &Path| with_cache(cache, &["run", depth.to_str().unwrap(), "--target", "wasm"]);
    let linked = run(&cache);
    let single = run(Path::new("off"));
    assert_eq!(linked.status.code(), Some(1));
    assert_eq!(linked.stdout, single.stdout);
    assert_eq!(linked.stderr, single.stderr);
    assert!(
        String::from_utf8_lossy(&linked.stderr)
            .contains("error[SHK-R005]: call depth limit exceeded"),
        "{linked:?}"
    );

    // Showing a deep value at the bottom of a deep recursion runs out of
    // the module's linear-memory stack in a single crate. The optimized
    // library takes less stack, so the module prints what the interpreter
    // prints.
    let shown = dir.path().join("shown.shiki");
    fs::write(
        &shown,
        "enum L { Nil, Cons(Int, L) }\nfn build(n: Int) -> L {\n  let mut l = L.Nil\n  for i in 0..<n { l = L.Cons(i, l) }\n  l\n}\nfn rec(n: Int, l: L) -> Int { if n == 0 { l.to_string().len() } else { rec(n - 1, l) } }\nfn main() effects { Console } {\n  println(rec(9990, build(9990)))\n}\n",
    )
    .unwrap();
    let run =
        |cache: &Path| with_cache(cache, &["run", shown.to_str().unwrap(), "--target", "wasm"]);
    let linked = run(&cache);
    assert!(linked.status.success(), "{linked:?}");
    assert_eq!(
        linked.stdout,
        cli(&["run", shown.to_str().unwrap(), "--target", "interpreter"]).stdout
    );
    let single = run(Path::new("off"));
    assert_eq!(single.status.code(), Some(1), "{single:?}");
    assert!(
        String::from_utf8_lossy(&single.stderr)
            .contains("shown.shiki:7:4: error[SHK-R005]: call depth limit exceeded"),
        "{single:?}"
    );
}

/// Builds that link no runtime library compile the runtime's Cargo
/// dependencies into the shared `cargo-v1` target directory. The programs
/// here would link the library of their Cargo features (ADR 0230), so a
/// `runtime-v1` that other users can write keeps them from using one.
#[cfg(unix)]
#[test]
#[ignore = "requires rustc and fetched runtime dependencies (run in CI)"]
fn cargo_cache_reuses_dependencies_and_respects_privacy_and_off() {
    use std::os::unix::fs::PermissionsExt;
    let without_library = |cache: &Path| {
        let library = cache.join("runtime-v1");
        fs::create_dir_all(&library).unwrap();
        fs::set_permissions(&library, fs::Permissions::from_mode(0o777)).unwrap();
    };
    let dir = tempdir().unwrap();
    let cache = dir.path().join("cache");
    without_library(&cache);
    let prog_a = dir.path().join("a.shiki");
    let prog_b = dir.path().join("b.shiki");
    fs::write(
        &prog_a,
        "import std.bytes\nfn main() effects { Console } { println(bytes.hex([1, 2, 255])) }\n",
    )
    .unwrap();
    fs::write(
        &prog_b,
        "import std.bytes\nfn main() effects { Console } { println(bytes.hex([16, 32])) }\n",
    )
    .unwrap();
    let run_cached =
        |c: &Path, p: &Path| with_cache(c, &["run", p.to_str().unwrap(), "--target", "native"]);
    let a_ref = cli(&["run", prog_a.to_str().unwrap(), "--target", "interpreter"]);
    let b_ref = cli(&["run", prog_b.to_str().unwrap(), "--target", "interpreter"]);
    let (a_out, b_out) = std::thread::scope(|s| {
        let h = s.spawn(|| run_cached(&cache, &prog_a));
        let b = run_cached(&cache, &prog_b);
        (h.join().unwrap(), b)
    });
    assert!(a_out.status.success(), "{a_out:?}");
    assert!(b_out.status.success(), "{b_out:?}");
    assert_eq!(a_out.stdout, a_ref.stdout);
    assert_eq!(b_out.stdout, b_ref.stdout);

    let cargo_root = cache.join("cargo-v1");
    let entries: Vec<_> = fs::read_dir(&cargo_root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    assert_eq!(
        entries.len(),
        1,
        "expected one shared cargo-v1 entry: {entries:?}"
    );
    #[cfg(unix)]
    {
        assert_eq!(
            fs::metadata(&cargo_root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&entries[0]).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    // Sequential reuse on the same cache never serves a stale previous binary.
    let a_again = run_cached(&cache, &prog_a);
    assert!(a_again.status.success(), "{a_again:?}");
    assert_eq!(a_again.stdout, a_ref.stdout);
    let b_again = run_cached(&cache, &prog_b);
    assert!(b_again.status.success(), "{b_again:?}");
    assert_eq!(b_again.stdout, b_ref.stdout);

    // SHIKI_BUILD_CACHE=off bypasses cargo-v1 cleanly.
    let off = run_cached(Path::new("off"), &prog_a);
    assert!(off.status.success(), "{off:?}");
    assert_eq!(off.stdout, a_ref.stdout);

    // An untrusted (0777) cargo-v1 root is never written to, while a relaxed
    // entry under a private cargo-v1 root is repaired to 0700.
    #[cfg(unix)]
    {
        let bad = dir.path().join("untrusted");
        without_library(&bad);
        let bad_root = bad.join("cargo-v1");
        fs::create_dir_all(&bad_root).unwrap();
        fs::set_permissions(&bad_root, fs::Permissions::from_mode(0o777)).unwrap();
        let fallback = run_cached(&bad, &prog_a);
        assert!(fallback.status.success(), "{fallback:?}");
        assert_eq!(fallback.stdout, a_ref.stdout);
        assert_eq!(fs::read_dir(&bad_root).unwrap().count(), 0);

        fs::set_permissions(&entries[0], fs::Permissions::from_mode(0o777)).unwrap();
        let repaired = run_cached(&cache, &prog_a);
        assert!(repaired.status.success(), "{repaired:?}");
        assert_eq!(repaired.stdout, a_ref.stdout);
        assert_eq!(
            fs::metadata(&entries[0]).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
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
#[ignore = "requires rustc (run in CI)"]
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
fn wasm_outlining_splits_large_blocks_into_bounded_chunks_258() {
    let mut code = String::from(
        "fn helper(a: Array[Int], b: Array[Int]) -> Int { a.len() + b.len() }\nasync fn main() effects { Async, Console } {\n  let mut ok = 0\n",
    );
    let zeros = format!("[{}]", vec!["0"; 16].join(", "));
    for i in 0..150 {
        code.push_str(&format!(
            "  let v{i} = helper({zeros}, {zeros}.concat({zeros}))\n"
        ));
        code.push_str(&format!("  ok += v{i}\n"));
    }
    code.push_str("  println(ok)\n}\n");
    let prog = shiki_syntax::parse(&code).unwrap();
    let checked = shiki_interpreter::check(&prog).unwrap();
    let lowered = checked.lower_linked("&[]", true).unwrap();
    let linked = lowered.linked.as_deref().expect("full runtime wasm path");
    assert!(linked.contains("fn __outline<"), "missing __outline helper");
    assert!(
        linked.matches("__outline(||").count() >= 150,
        "expected outlined chunks/lets in wasm lowering"
    );
}

#[test]
#[ignore = "requires wasm32-wasip1 and Node.js 24 (run in CI)"]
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

/// The `(owner, method)` arms of the generated method dispatch.
fn dispatched_methods(code: &str) -> Vec<String> {
    let start = code.find("\nfn method(").expect("method dispatch");
    let end = start + code[start..].find("\n}\n").unwrap();
    code[start..end]
        .split("=>")
        .filter_map(|arm| {
            let arm = arm.trim_start_matches([' ', '\n', ',']);
            let arm = &arm[arm.rfind("(\"")?..];
            let arm = &arm[..=arm.find(')')?];
            arm.contains("\",\"").then(|| arm.to_owned())
        })
        .collect()
}

#[test]
fn methods_nothing_calls_are_not_lowered() {
    let program =
        shiki_syntax::load(METHODS, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let checked = shiki_interpreter::check(&program).unwrap();
    for wasm in [false, true] {
        let lowered = checked.lower_linked("&[]", wasm).unwrap();
        let linked = lowered.linked.as_deref().expect("a full-runtime program");
        for code in [linked, &lowered.code] {
            assert!(!code.contains("UNUSED_METHOD_MARKER"), "wasm={wasm}");
            let methods = dispatched_methods(code);
            for kept in [
                "(\"@::Version\",\"bump\")",
                "(\"@::Version\",\"@cmp\")",
                "(\"@::Version\",\"@to_string\")",
                "(\"@::Countdown\",\"@next\")",
                "(\"@::Sq\",\"describe\")",
                "(\"@::Rect\",\"describe\")",
                "(\"std::time::Date\",\"add_days\")",
                "(\"std::time::Date\",\"to_string\")",
            ] {
                assert!(
                    methods.iter().any(|m| m == kept),
                    "wasm={wasm} {kept} {methods:?}"
                );
            }
            for pruned in [
                "(\"@::Version\",\"unused\")",
                "(\"std::time::Date\",\"add_months\")",
                "(\"std::time::Timestamp\",\"format_with\")",
            ] {
                assert!(!methods.iter().any(|m| m == pruned), "wasm={wasm} {pruned}");
            }
        }
    }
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
#[ignore = "requires rustc, wasm32-wasip1 and Node.js 24 (run in CI)"]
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
