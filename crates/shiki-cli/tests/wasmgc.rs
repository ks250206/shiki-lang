use sha2::{Digest, Sha256};
#[path = "wasmgc/deploy.rs"]
mod deploy;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn uses_stage2() -> bool {
    std::env::var("SHIKI_FRONTEND").as_deref() != Ok("stage0")
        && (cfg!(shiki_embedded_stage2) || std::env::var_os("SHIKI_STAGE2_BIN").is_some())
}

fn invoke(path: &Path, cmd: &str, target: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
        .arg(cmd)
        .arg(path)
        .args(["--target", target])
        .args(args)
        .output()
        .unwrap()
}

fn compare(src: &str, expected: &str) {
    compare_on(src, expected, &["--pipeline", "core"]);
}

/// `compare` against the default interpreter pipeline, which runs the
/// builtin collections and iterators the Core pipeline does not lower.
fn compare_default(src: &str, expected: &str) {
    compare_on(src, expected, &[]);
}

fn compare_on(src: &str, expected: &str, pipeline: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("case.shiki");
    fs::write(
        &path,
        format!("\u{feff}// 日本語の位置\r\n{}", src.replace('\n', "\r\n")),
    )
    .unwrap();
    for args in [&[][..], &["--format=json"][..]] {
        let reference = invoke(&path, "run", "interpreter", &[args, pipeline].concat());
        let gc = invoke(&path, "run", "wasm-gc", args);
        assert_eq!(
            reference.status.success(),
            expected.is_empty(),
            "{src}: {reference:?}"
        );
        assert!(
            String::from_utf8_lossy(&reference.stderr).contains(expected),
            "{reference:?}"
        );
        assert_eq!(
            (gc.status.code(), &gc.stdout, &gc.stderr),
            (
                reference.status.code(),
                &reference.stdout,
                &reference.stderr
            ),
            "{src}: {gc:?} vs {reference:?}"
        );
    }
}

#[test]
fn xid_and_byte_indices() {
    compare_default(
        r#"fn main() effects { Console } {
      let s = "aé式🍎"
      assert s.char_byte_indices().collect() == [(0, 'a'), (1, 'é'), (3, '式'), (6, '🍎')]
      assert s.char_indices().collect() == [(0, 'a'), (1, 'é'), (2, '式'), (3, '🍎')]
      assert "".char_byte_indices().count() == 0
      assert '式'.is_xid_start() && !'_'.is_xid_start() && '_'.is_xid_continue()
      assert !'7'.is_xid_start() && '7'.is_xid_continue()
      assert !'́'.is_xid_start() && '́'.is_xid_continue() && !'🍎'.is_xid_continue()
      for (i, c) in s.char_byte_indices() { println(i); println(c) }
    }"#,
        "",
    );
}

#[test]
fn control_and_console() {
    compare(
        "fn fact(n: Int) -> Int { if n <= 1 { return 1 }; n * fact(n - 1) }
fn main() effects { Console } {
 let mut a = 2
 let mut b = 5
 let mut i = 0
 while i < 3 {
   let tmp = a
   a = b
   b = tmp
   i = i + 1
 }
 print(a)
 println(b)
 println(if a > b { if a >= 5 { fact(a) } else { 0 } } else { -1 })
 println(!(a == b))
 eprintln(a != b)
 println(())
 println(-17 / 3)
 println(-17 % 3)
 println(Int.MIN * 0)
 println(Int.MAX + -1)
 println(Int.MIN - -1)
 }",
        "",
    );
}
#[test]
fn arithmetic_traps() {
    for (expr, code) in [
        ("x + -1", "SHK-R001"),
        ("x - 1", "SHK-R001"),
        ("x * -1", "SHK-R001"),
        ("-1 * x", "SHK-R001"),
        ("x / -1", "SHK-R001"),
        ("x % -1", "SHK-R001"),
        ("-x", "SHK-R001"),
        ("x / 0", "SHK-R002"),
        ("x % 0", "SHK-R002"),
    ] {
        compare(
            &format!(
                "fn inner(x: Int) -> Int {{ {expr} }}\nfn outer(x: Int) -> Int {{ inner(x) }}\nfn main() effects {{ Console }} {{ println(42); println(outer(Int.MIN)) }}"
            ),
            code,
        );
    }
}
#[test]
fn contracts_and_depth() {
    for clause in ["requires x > 0", "ensures result > 0"] {
        compare(
            &format!("fn f(x: Int) -> Int {clause} {{ x }}\nfn main() {{ let y = f(0) }}"),
            "SHK-R004",
        );
    }
    compare(
        "fn f(n: Int) -> Int { f(n + 1) }\nfn main() { let y = f(0) }",
        "SHK-R005",
    );
}
#[test]
fn build_and_refuse_before_effects() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("case.shiki");
    let dest = path.with_extension("wasm");
    fs::write(&path, "fn main() effects { Console } { println(9) }").unwrap();
    let built = invoke(&path, "build", "wasm-gc", &["--pipeline", "core"]);
    assert!(built.status.success(), "{built:?}");
    assert_eq!(
        String::from_utf8_lossy(&built.stdout),
        format!("{}\n", dest.display())
    );
    assert!(built.stderr.is_empty(), "{built:?}");
    let bytes = fs::read(&dest).unwrap();
    assert!(bytes.starts_with(b"\0asm"));
    let host_path = dir.path().join("host.mjs");
    let runner_path = dir.path().join("runner.mjs");
    fs::write(&host_path, bundle_portable_host()).unwrap();
    fs::write(&runner_path, include_str!("../src/backend/wasmgc.js")).unwrap();
    let node = Command::new("node")
        .arg(&runner_path)
        .arg(&dest)
        .arg(dir.path().join("trap"))
        .output()
        .unwrap();
    assert!(node.status.success(), "{node:?}");
    assert_eq!(node.stdout, b"9\n");
    for pipeline in ["legacy", "auto", "core"] {
        if pipeline != "legacy" {
            fs::write(
                &path,
                // Stage 2 implements Hash.crc32. File access is unavailable on both emitters.
                r#"async fn main() effects { Async, Console, FileSystem } {
  println(9)
  println(await Fs.read_text("missing"))
}"#,
            )
            .unwrap();
        }
        for cmd in ["run", "build"] {
            fs::write(&dest, &bytes).unwrap();
            let trace = dir.path().join(format!("{pipeline}-{cmd}"));
            let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
                .env_remove("SHIKI_PIPELINE")
                .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
                .env("SHIKI_PIPELINE_TRACE", &trace)
                .arg(cmd)
                .arg(&path)
                .args(["--target", "wasm-gc", "--pipeline", pipeline])
                .output()
                .unwrap();
            assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("SHK-B001"),
                "{out:?}"
            );
            let route: serde_json::Value =
                serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
            assert_eq!(route["actualRoute"], "unsupported");
            assert_eq!(route["reason"], "core_unsupported");
            if cmd == "build" {
                // ADR 0373: a failing Wasm build removes a stale previous `.wasm` artifact.
                assert!(!dest.exists(), "{pipeline}: stale wasm output remained");
            } else {
                assert_eq!(fs::read(&dest).unwrap(), bytes);
            }
        }
    }
}

#[test]
fn build_output_formats_and_overwrite_guards() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.shiki");
    let source_text = "fn main() effects { Console } { println(42) }";
    fs::write(&src, source_text).unwrap();

    let other_shiki = dir.path().join("other.shiki");
    fs::write(&other_shiki, "// keep me").unwrap();

    let out_wasm = dir.path().join("out.wasm");
    let plain = invoke(
        &src,
        "build",
        "wasm-gc",
        &["-o", out_wasm.to_str().unwrap()],
    );
    assert!(plain.status.success(), "{plain:?}");
    assert_eq!(
        String::from_utf8_lossy(&plain.stdout),
        format!("{}\n", out_wasm.display())
    );
    assert!(plain.stderr.is_empty(), "{plain:?}");
    let bytes = fs::read(&out_wasm).unwrap();
    assert!(bytes.starts_with(b"\0asm"));

    let json_build = invoke(
        &src,
        "build",
        "wasm-gc",
        &["-o", out_wasm.to_str().unwrap(), "--format=json"],
    );
    assert!(json_build.status.success(), "{json_build:?}");
    assert!(json_build.stderr.is_empty(), "{json_build:?}");
    let meta: serde_json::Value = serde_json::from_slice(&json_build.stdout).unwrap();
    assert_eq!(meta["schemaVersion"], 1);
    assert_eq!(meta["abiVersion"], shiki_interpreter::ABI_VERSION);
    assert_eq!(meta["compilerVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(meta["backend"], "wasm-gc");
    assert_eq!(meta["target"], "wasm-gc");
    assert_eq!(meta["features"], serde_json::json!([]));
    assert_eq!(
        meta["sha256"],
        format!("{:x}", Sha256::digest(fs::read(&out_wasm).unwrap()))
    );

    let sub_dir = dir.path().join("sub");
    fs::create_dir_all(&sub_dir).unwrap();

    for bad_dest in [&src, &other_shiki, &sub_dir] {
        let rejected = invoke(
            &src,
            "build",
            "wasm-gc",
            &["-o", bad_dest.to_str().unwrap(), "--format=json"],
        );
        assert!(!rejected.status.success(), "{bad_dest:?}: {rejected:?}");
        assert!(rejected.stdout.is_empty(), "{rejected:?}");
        let diag: serde_json::Value = serde_json::from_slice(&rejected.stderr).unwrap();
        assert_eq!(diag["code"], "SHK-B001", "{diag}");
        assert!(
            diag["message"]
                .as_str()
                .unwrap()
                .contains("refusing to overwrite source or symlink"),
            "{diag}"
        );
    }
    assert_eq!(fs::read_to_string(&src).unwrap(), source_text);
    assert_eq!(fs::read_to_string(&other_shiki).unwrap(), "// keep me");
    assert!(sub_dir.is_dir());

    let sentinel = dir.path().join("sentinel.wasm");
    fs::write(&sentinel, b"keep-target").unwrap();
    let link = dir.path().join("symlink.wasm");
    #[cfg(unix)]
    let linked = {
        std::os::unix::fs::symlink(&sentinel, &link).unwrap();
        true
    };
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(&sentinel, &link).is_ok();
    #[cfg(not(any(unix, windows)))]
    let linked = false;
    if linked {
        let rejected = invoke(&src, "build", "wasm-gc", &["-o", link.to_str().unwrap()]);
        assert!(!rejected.status.success(), "{rejected:?}");
        assert!(rejected.stdout.is_empty(), "{rejected:?}");
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(stderr.contains("SHK-B001"), "{stderr}");
        assert!(
            stderr.contains("refusing to overwrite source or symlink"),
            "{stderr}"
        );
        assert!(link.is_symlink());
        assert_eq!(fs::read(&sentinel).unwrap(), b"keep-target");
    }
}

#[test]
fn forced_legacy_env_only_affects_core_pipeline() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("case.shiki");
    let dest = dir.path().join("auto.wasm");
    fs::write(&src, "fn main() effects { Console } { println(7) }").unwrap();

    for (label, cmd, extra, expected_stdout) in [
        ("auto-run", "run", &["--pipeline", "auto"][..], "7\n".into()),
        (
            "auto-build",
            "build",
            &["--pipeline", "auto", "-o", dest.to_str().unwrap()][..],
            format!("{}\n", dest.display()),
        ),
    ] {
        let trace = dir.path().join(format!("{label}.jsonl"));
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env_remove("SHIKI_PIPELINE")
            .env("SHIKI_TEST_FORCE_LEGACY_FALLBACK", "1")
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .arg(cmd)
            .arg(&src)
            .args(["--target", "wasm-gc"])
            .args(extra)
            .output()
            .unwrap();
        assert!(out.status.success(), "{label}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected_stdout);
        assert!(out.stderr.is_empty(), "{label}: {out:?}");
        let route: serde_json::Value = serde_json::from_slice(&fs::read(&trace).unwrap()).unwrap();
        assert_eq!(route["requestedPipeline"], "auto");
        assert_eq!(route["actualRoute"], "core");
        assert!(route["reason"].is_null(), "{route}");
    }
    let saved = fs::read(&dest).unwrap();
    assert!(saved.starts_with(b"\0asm"));

    for cmd in ["run", "build"] {
        let trace = dir.path().join(format!("core-{cmd}.jsonl"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
        command
            .env_remove("SHIKI_PIPELINE")
            .env("SHIKI_TEST_FORCE_LEGACY_FALLBACK", "1")
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .arg(cmd)
            .arg(&src)
            .args(["--target", "wasm-gc", "--pipeline", "core"]);
        if cmd == "build" {
            command.args(["-o", dest.to_str().unwrap()]);
        }
        let out = command.output().unwrap();
        assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("SHK-B001"),
            "{out:?}"
        );
        let route: serde_json::Value = serde_json::from_slice(&fs::read(&trace).unwrap()).unwrap();
        assert_eq!(route["requestedPipeline"], "core");
        assert_eq!(route["actualRoute"], "unsupported");
        assert_eq!(route["reason"], "core_unsupported");
        if cmd == "build" {
            // ADR 0373: a failing Wasm build removes a stale previous `.wasm` artifact.
            assert!(
                !dest.exists(),
                "stale wasm output remained after core build"
            );
        } else {
            assert_eq!(fs::read(&dest).unwrap(), saved);
        }
    }
}

#[test]
fn composites() {
    for src in [
        include_str!("wasmgc/scalar.shiki"),
        include_str!("wasmgc/adt.shiki"),
        include_str!("wasmgc/sequence.shiki"),
        include_str!("wasmgc/dispatch.shiki"),
    ] {
        compare(src, "");
    }
}
#[test]
fn composite_traps() {
    compare(
        "fn boom() -> Int { 1 / 0 } fn main() { let f = boom; let x = f() }",
        "SHK-R002",
    );
    compare(
        "fn boom(i: Int) -> Int { [1,2][i] } fn main() effects { Console } { defer { println(42) }; defer { println(boom(3)) }; println(boom(-1)) }",
        "SHK-R007",
    );
    compare(r#"fn main() { let v = "式🌙".view(1,3) }"#, "SHK-R007");
    compare(
        "fn main() effects { Console } { let mut a = [1,2]; defer { println(a) }; a[2] = 0 }",
        "SHK-R007",
    );
}

#[test]
fn indirect_depth_and_cleanup() {
    for src in [
        "fn spin() { let f = spin; f() } fn main() { spin() }",
        "fn spin() { let next = fn() { spin() }; next() } fn main() { spin() }",
        "trait T { fn get(self: Self) -> Int }
impl T for Int { fn get(self: Self) -> Int { self } }
fn spin(x: dyn T) -> Int {
  let f = spin
  f(x)
}
fn main() { let r = spin(1) }",
        "enum List { Nil, Cons(Int, List) } fn main() { let mut l = List.Nil; let mut i = 0; while i < 100001 { l = List.Cons(i, l); i = i + 1 } }",
    ] {
        compare(src, "SHK-R005");
    }
    compare(
        "fn step(n: Int) -> Result[Int, Int] { Err(n) }
 fn run(n: Int) -> Result[Int, Int] effects { Console } {
 defer { println(n) }
 errdefer { println(0) }
 let x = step(n)?
 Ok(x)
 }
 fn main() effects { Console } { println(run(7)) }",
        "",
    );
}

#[test]
fn recursive_tree_and_large_reference_array() {
    compare(
        "enum Tree { Leaf(Int), Node(Tree, Tree) }
 fn main() effects { Console } {
   let t = Tree.Node(Tree.Leaf(3), Tree.Node(Tree.Leaf(4), Tree.Leaf(5)))
   let mut a = [t, t]
   let s = a.view(1, 2)
   a[1] = Tree.Leaf(0)
   println(a)
   println(match s[0] {
     Tree.Node(Tree.Leaf(x), Tree.Node(Tree.Leaf(y), _)) if x > y => x,
     Tree.Node(_, Tree.Node(_, Tree.Leaf(z))) => z,
     _ => 0,
   })
 }",
        "",
    );
    let elems = vec!["\"式\""; 257].join(",");
    compare(
        &format!("fn main() effects {{ Console }} {{ let xs = [{elems}]; println(xs[256]) }}"),
        "",
    );
    compare(
        "fn main() effects { Console } { let xs = [[[7, 8]]]; println(xs[0][0][1]) }",
        "",
    );
}

fn check_pure_standard_library(rel_path: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel_path);
    for args in [&[][..], &["--format=json"][..]] {
        let reference = invoke(&path, "run", "interpreter", args);
        let gc = invoke(&path, "run", "wasm-gc", args);
        assert!(!reference.stdout.is_empty(), "{path:?}: {reference:?}");
        assert_eq!(
            (gc.status.code(), &gc.stdout, &gc.stderr),
            (
                reference.status.code(),
                &reference.stdout,
                &reference.stderr
            ),
            "{path:?}: {gc:?} vs {reference:?}"
        );
    }
}

/// ADR 0288 + ADR 0290: unmodified programs over the standard library
/// (including `std.schema`, which exercises `Json.parse_value` and
/// `Regex.is_match`) print, exit and fail exactly as the default interpreter
/// across native `wasm:js-string` ON, polyfill fallback, and UTF-8 bridge OFF.
#[test]
fn pure_standard_library_geometry() {
    check_pure_standard_library("tests/wasmgc/std/geometry.shiki");
}

#[test]
fn pure_standard_library_graph() {
    check_pure_standard_library("tests/wasmgc/std/graph.shiki");
}

/// Issue #1088. The program checks each element itself.
#[test]
fn pure_standard_library_numpy_broadcast() {
    let fixture = "../shiki-interpreter/tests/fixtures/numpy_broadcast.shiki";
    check_pure_standard_library(fixture);
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(fixture);
    for target in ["interpreter", "wasm-gc", "js"] {
        let run = invoke(&path, "run", target, &[]);
        assert!(run.status.success(), "{target}: {run:?}");
        assert_eq!(run.stdout, b"Ok(2800)\n", "{target}");
    }
}

#[test]
fn pure_standard_library_units() {
    check_pure_standard_library("tests/wasmgc/std/units.shiki");
}

#[test]
fn pure_standard_library_fsm() {
    check_pure_standard_library("tests/wasmgc/std/fsm.shiki");
}

#[test]
fn pure_standard_library_markdown() {
    check_pure_standard_library("tests/wasmgc/std/markdown.shiki");
}

#[test]
fn pure_standard_library_schema() {
    check_pure_standard_library("tests/wasmgc/std/schema.shiki");
}

#[test]
fn pure_standard_library_examples_units() {
    check_pure_standard_library("../../examples/units.shiki");
}

fn invoke_with_env(
    path: &Path,
    cmd: &str,
    target: &str,
    args: &[&str],
    env: &[(&str, &str)],
) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
        .env_remove("SHIKI_WASMGC_JS_STRING");
    for &(k, v) in env {
        command.env(k, v);
    }
    command
        .arg(cmd)
        .arg(path)
        .args(["--target", target])
        .args(args)
        .output()
        .unwrap()
}

/// ADR 0290: `Json`, `Regex`, `Crypto`, `std.schema`, and Unicode boundary
/// workloads match the interpreter byte-for-byte across all three string
/// transport modes: native `wasm:js-string` ON, JS polyfill fallback, and
/// pure UTF-8 byte-bridge fallback OFF.
#[test]
fn host_boundaries_across_js_string_modes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for name in ["json", "regex", "crypto", "unicode", "schema"] {
        let path = root.join(format!("tests/wasmgc/std/{name}.shiki"));
        let reference = invoke(&path, "run", "interpreter", &[]);
        assert!(reference.status.success(), "{name}: {reference:?}");
        assert!(
            !reference.stdout.is_empty(),
            "{name}: empty reference stdout"
        );
        for mode in ["on", "polyfill", "off"] {
            let gc = invoke_with_env(
                &path,
                "run",
                "wasm-gc",
                &[],
                &[("SHIKI_WASMGC_JS_STRING", mode)],
            );
            assert_eq!(
                (gc.status.code(), &gc.stdout, &gc.stderr),
                (
                    reference.status.code(),
                    &reference.stdout,
                    &reference.stderr
                ),
                "{name} ({mode}): {gc:?} vs {reference:?}"
            );
        }
    }
}

/// ADR 0290: `main() -> Result[T, E]` returning `Err(e)` or `main() -> Option[T]`
/// returning `None` exits 1 with `SHK-R011` matching Interpreter byte-for-byte,
/// never silently exiting 0.
/// The Rust emitter converts case and checks the limit of 1 MiB through the
/// same host operations as Stage 2 (#691). `repeat` would take 12 seconds.
#[test]
fn stage0_case_conversions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("case.shiki");
    let run = |body: &str, mode: &str| {
        fs::write(
            &path,
            format!("fn main() effects {{ Console }} {{\n  let mut mb = \"0123456789abcdef\"\n  while mb.byte_len() < 1048576 {{ mb = mb + mb }}\n  {body}\n}}\n"),
        )
        .unwrap();
        invoke_with_env(
            &path,
            "run",
            "wasm-gc",
            &["--frontend", "stage0"],
            &[("SHIKI_WASMGC_JS_STRING", mode)],
        )
    };
    for mode in ["auto", "off", "polyfill"] {
        let out = run(
            r#"println(("abc".to_upper(), "XYZ".to_lower(), 'ß'.to_upper(), mb.to_upper().byte_len()))"#,
            mode,
        );
        assert!(out.status.success(), "{mode}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim_end(),
            r#"("ABC", "xyz", "SS", 1048576)"#,
            "{mode}"
        );
        for (body, column, op, size) in [
            (
                r#"println((mb + "a").to_upper().byte_len())"#,
                11,
                "to_upper",
                1048577,
            ),
            (
                r#"println((mb + "é").to_lower().byte_len())"#,
                11,
                "to_lower",
                1048578,
            ),
            // An unused result fails too.
            (r#"let _ = (mb + "a").to_upper()"#, 11, "to_upper", 1048577),
        ] {
            let out = run(body, mode);
            assert!(!out.status.success(), "{mode}: {body}");
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(
                error.contains(&format!(
                    "case.shiki:4:{column}: error[SHK-R007]: String.{op} output is {size} bytes, over the limit of 1048576 bytes (1 MiB)"
                )),
                "{mode}: {body}: {error}"
            );
        }
    }
}

#[test]
fn main_result_and_option_exit_codes() {
    for (src, expected) in [
        (
            "fn main() -> Result[Unit, String] effects { Console } {\n  println(\"before\")\n  Err(\"boom\")\n}",
            "SHK-R011",
        ),
        ("fn main() -> Result[Unit, Int] { Err(3) }", "SHK-R011"),
        (
            "enum Failure { Bad(Int), Worse }\nfn main() -> Result[Unit, Failure] { Err(Bad(4)) }",
            "SHK-R011",
        ),
        ("fn main() -> Option[Int] { None }", "SHK-R011"),
        ("fn main() -> Result[Unit, String] { Ok(()) }", ""),
        ("fn main() -> Option[Int] { Some(1) }", ""),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.shiki");
        fs::write(&path, src).unwrap();
        for args in [&[][..], &["--format=json"][..]] {
            let reference = invoke(&path, "run", "interpreter", args);
            for mode in ["on", "off"] {
                let gc = invoke_with_env(
                    &path,
                    "run",
                    "wasm-gc",
                    args,
                    &[("SHIKI_WASMGC_JS_STRING", mode)],
                );
                assert_eq!(
                    reference.status.success(),
                    expected.is_empty(),
                    "{src}: {reference:?}"
                );
                assert_eq!(
                    (gc.status.code(), &gc.stdout, &gc.stderr),
                    (
                        reference.status.code(),
                        &reference.stdout,
                        &reference.stderr
                    ),
                    "{src} ({mode}, {args:?}): {gc:?} vs {reference:?}"
                );
            }
        }
    }
}

fn strip_relative_imports(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut skipping = false;
    for line in src.lines() {
        let trimmed = line.trim_start();
        if !skipping && trimmed.starts_with("import ") {
            skipping = true;
        }
        if skipping {
            if trimmed.ends_with(".mjs\";") || trimmed.ends_with(".mjs';") {
                skipping = false;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn strip_esm_export(src: &str) -> &str {
    match src.find("\nexport {") {
        Some(idx) => &src[..=src[..idx].trim_end_matches('\n').len()],
        None => src,
    }
}

fn inline_esm_helper(src: &str) -> String {
    let stripped = strip_relative_imports(src);
    let stripped = stripped.strip_prefix("export ").unwrap_or(&stripped);
    stripped.replace("\nexport ", "\n")
}

fn formats_module() -> String {
    let modules = [
        include_str!("../src/backend/wasmgc/formatvalues.mjs"),
        include_str!("../src/backend/javascript/documents.mjs"),
        include_str!("../src/backend/javascript/yamlread.mjs"),
    ]
    .map(strip_esm_export)
    .concat();
    inline_esm_helper(include_str!("../src/backend/wasmgc/formats.mjs"))
        .replace("  //@modules\n", &modules)
}

fn bundle_portable_host() -> String {
    let mut out = String::new();
    out.push_str(strip_esm_export(include_str!(
        "../src/backend/javascript/fmath.mjs"
    )));
    out.push('\n');
    out.push_str(&inline_esm_helper(include_str!(
        "../src/backend/wasmgc/json.mjs"
    )));
    out.push('\n');
    out.push_str(strip_esm_export(include_str!(
        "../src/backend/javascript/regex.mjs"
    )));
    out.push('\n');
    out.push_str(&inline_esm_helper(include_str!(
        "../src/backend/wasmgc/regex.mjs"
    )));
    out.push('\n');
    out.push_str(&inline_esm_helper(include_str!(
        "../src/backend/wasmgc/crypto.mjs"
    )));
    out.push('\n');
    out.push_str(&inline_esm_helper(
        &shiki_compiler::compiler_host::compute::module(),
    ));
    out.push('\n');
    out.push_str(strip_esm_export(include_str!(
        "../src/backend/javascript/normalization.mjs"
    )));
    out.push_str(&formats_module());
    out.push('\n');
    out.push_str(&strip_relative_imports(include_str!(
        "../src/backend/wasmgc/host.mjs"
    )));
    out
}

/// ADR 0290: Portable ES module glue contains zero Node-only APIs, enforces
/// per-capability permissions (`shiki:json`, `shiki:regex`, `shiki:crypto`) and
/// `wasm:js-string` link/fallback contracts (including pre-compiled modules and
/// runtimes ignoring `{ builtins: ["js-string"] }`), and sanitizes lone
/// surrogates to valid UTF-8 (U+FFFD).
#[test]
fn portable_host_capability_enforcement_and_missing_imports() {
    let portable_esm = bundle_portable_host();

    // Zero Node-only APIs in core portable browser/edge ES module glue (both
    // bundled and raw source files).
    for (name, src) in [
        ("bundled host.mjs", portable_esm.as_str()),
        (
            "wasmgc/host.mjs",
            include_str!("../src/backend/wasmgc/host.mjs"),
        ),
        (
            "wasmgc/json.mjs",
            include_str!("../src/backend/wasmgc/json.mjs"),
        ),
        (
            "wasmgc/regex.mjs",
            include_str!("../src/backend/wasmgc/regex.mjs"),
        ),
        (
            "wasmgc/crypto.mjs",
            include_str!("../src/backend/wasmgc/crypto.mjs"),
        ),
        (
            "wasmgc/formats.mjs",
            include_str!("../src/backend/wasmgc/formats.mjs"),
        ),
        (
            "wasmgc/formatvalues.mjs",
            include_str!("../src/backend/wasmgc/formatvalues.mjs"),
        ),
        (
            "javascript/normalization.mjs",
            include_str!("../src/backend/javascript/normalization.mjs"),
        ),
        (
            "javascript/documents.mjs",
            include_str!("../src/backend/javascript/documents.mjs"),
        ),
        (
            "javascript/yamlread.mjs",
            include_str!("../src/backend/javascript/yamlread.mjs"),
        ),
        (
            "javascript/fmath.mjs",
            include_str!("../src/backend/javascript/fmath.mjs"),
        ),
        (
            "javascript/regex.mjs",
            include_str!("../src/backend/javascript/regex.mjs"),
        ),
    ] {
        for forbidden in ["require(", "node:", "Buffer.", "new Buffer(", "process."] {
            assert!(
                !src.contains(forbidden),
                "portable WasmGC ES module glue `{name}` must not reference Node-only API `{forbidden}`"
            );
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let host_mjs = dir.path().join("host.mjs");
    fs::write(&host_mjs, &portable_esm).unwrap();

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let build = |name: &str, src: &Path, js_string: &str| {
        let out = dir.path().join(format!("{name}-{js_string}.wasm"));
        let r = invoke_with_env(
            src,
            "build",
            "wasm-gc",
            &["-o", out.to_str().unwrap()],
            // ADR 0290 tests the Rust emitter's two string ABIs. The self-hosted
            // emitter uses a byte bridge and derives imports from reachable code.
            &[
                ("SHIKI_WASMGC_JS_STRING", js_string),
                ("SHIKI_FRONTEND", "stage0"),
            ],
        );
        assert!(r.status.success(), "build {name} ({js_string}): {r:?}");
        out
    };

    let scalar_src = dir.path().join("scalar.shiki");
    fs::write(&scalar_src, "fn main() effects { Console } { println(42) }").unwrap();
    let math_src = dir.path().join("math.shiki");
    fs::write(
        &math_src,
        "fn main() effects { Console } {\n  println((0.5).sin())\n  println((2.0).pow(3.0))\n}",
    )
    .unwrap();
    let lone_src = dir.path().join("lone.shiki");
    fs::write(
        &lone_src,
        "import std.bytes\nimport std.regex\nfn main() effects { Console } {\n  let s = regex.replace(\"X\", \"X\", \"ok\").unwrap()\n  println(bytes.utf8(s).unwrap())\n}",
    )
    .unwrap();

    let scalar_wasm = build("scalar", &scalar_src, "on");
    let math_wasm = build("math", &math_src, "on");
    let schema_on = build("schema", &root.join("tests/wasmgc/std/schema.shiki"), "on");
    let schema_off = build("schema", &root.join("tests/wasmgc/std/schema.shiki"), "off");
    let json_on = build("json", &root.join("tests/wasmgc/std/json.shiki"), "on");
    let regex_on = build("regex", &root.join("tests/wasmgc/std/regex.shiki"), "on");
    let crypto_on = build("crypto", &root.join("tests/wasmgc/std/crypto.shiki"), "on");
    let lone_on = build("lone", &lone_src, "on");

    // Check the actual distributed compiler too, independently of the Rust
    // emitter's js-string fixtures. Stage 2 implements JSON in the guest.
    let direct_schema = dir.path().join("direct-schema.wasm");
    if uses_stage2() {
        let r = invoke(
            &root.join("tests/wasmgc/std/schema.shiki"),
            "build",
            "wasm-gc",
            &["--pipeline", "core", "-o", direct_schema.to_str().unwrap()],
        );
        assert!(r.status.success(), "{r:?}");
        assert!(direct_schema.is_file());
    }
    let raw_host_mjs = root.join("src/backend/wasmgc/host.mjs");
    // A previously published module keeps its host-side site stack.
    let legacy = wat::parse_str(
        r#"(module
          (import "shiki:host" "frame" (func $frame (param i32) (result i32)))
          (import "shiki:host" "trap" (func $trap (param i32 i64 i64 i64)))
          (@custom "shiki.sites" "[[\"main\",0,4,9,\"\",\"\"],[\"f\",0,25,30,\"SHK-R002\",\"division by zero\"]]")
          (func (export "main")
            (drop (call $frame (i32.const -2147483648)))
            (drop (call $frame (i32.const 0)))
            (call $trap (i32.const 1) (i64.const 0) (i64.const 0) (i64.const 0))
            unreachable))"#,
    )
    .unwrap();
    fs::write(dir.path().join("legacy.wasm"), legacy).unwrap();

    let script = dir.path().join("verify.mjs");
    fs::write(
        &script,
        r#"
import assert from "node:assert/strict";
import fs from "node:fs";
import { pathToFileURL } from "node:url";
import { createHost, instantiate, run, requiredCapabilities, supportsJsStringBuiltins, WasmGcHostError } from "./host.mjs";

const [
  rawHostPath,
  scalarPath,
  mathPath,
  schemaOnPath,
  schemaOffPath,
  jsonOnPath,
  regexOnPath,
  cryptoOnPath,
  loneOnPath,
] = process.argv.slice(2);
const read = p => fs.readFileSync(p);

assert.equal(supportsJsStringBuiltins(), true, "Node 24+ must support wasm:js-string builtins");

const legacy = await instantiate(read(new URL("legacy.wasm", import.meta.url)));
for (let i = 0; i < 2; i++) {
  await assert.rejects(legacy.host.main(), WebAssembly.RuntimeError);
  assert.deepEqual(legacy.host.trapReport, [
    ["f", 0, 25, 30, "SHK-R002", "division by zero"], ["main", 0, 4, 9, "", ""],
  ]);
}

// The self-hosted schema needs regex but neither a JSON nor a js-string import.
const direct = new URL("direct-schema.wasm", import.meta.url);
if (fs.existsSync(direct)) {
  const bytes = read(direct);
  const caps = requiredCapabilities(await WebAssembly.compile(bytes)).capabilities;
  assert.equal(caps.regex, true);
  assert.equal(caps.json, false);
  assert.equal(caps.jsStringBuiltins, false);
  let printed = "";
  await assert.rejects(
    () => run(bytes, { permissions: { regex: false }, stdout: s => { printed += s; } }),
    err => err instanceof WasmGcHostError && err.code === "SHK-B002" && err.message.includes("shiki:regex")
  );
  assert.equal(printed, "");
  const result = await run(bytes, { permissions: { regex: true, json: false }, stdout: s => { printed += s; } });
  assert.equal(result.ok, true);
  assert.ok(printed.includes("Ok(true)"));
}

// 0. P1-1: Direct disk import of raw `crates/shiki-cli/src/backend/wasmgc/host.mjs`
// without any string substitution executes math (`sin`/`pow`), json, regex, and crypto.
{
  const rawHost = await import(pathToFileURL(rawHostPath).href);
  assert.equal(typeof rawHost.createHost, "function");
  assert.equal(typeof rawHost.instantiate, "function");
  assert.equal(typeof rawHost.run, "function");

  let mathOut = "";
  const mathRes = await rawHost.run(read(mathPath), { stdout: s => { mathOut += s; } });
  assert.equal(mathRes.ok, true);
  assert.equal(mathRes.capabilities.math, true);
  const mathLines = mathOut.trim().split("\n");
  assert.equal(mathLines.length, 2);
  assert.ok(mathLines[0].startsWith("0.479425538604203"), `unexpected sin(0.5): ${mathLines[0]}`);
  assert.equal(mathLines[1], "8");

  let rawSchemaOut = "";
  const rawSchemaRes = await rawHost.run(read(schemaOnPath), { stdout: s => { rawSchemaOut += s; } });
  assert.equal(rawSchemaRes.ok, true);
  assert.ok(rawSchemaOut.includes("Ok(true)"));

  let rawCryptoOut = "";
  const rawCryptoRes = await rawHost.run(read(cryptoOnPath), { stdout: s => { rawCryptoOut += s; } });
  assert.equal(rawCryptoRes.ok, true);
  assert.ok(rawCryptoOut.length > 0);
}

// 1. Verify exact capability discovery per module
const scalarCaps = requiredCapabilities(await WebAssembly.compile(read(scalarPath))).capabilities;
assert.deepEqual(scalarCaps, { json: false, regex: false, crypto: false, math: false, jsStringBuiltins: false });

const schemaOnCaps = requiredCapabilities(await WebAssembly.compile(read(schemaOnPath), { builtins: ["js-string"] })).capabilities;
assert.deepEqual(schemaOnCaps, { json: true, regex: true, crypto: false, math: false, jsStringBuiltins: true });

const schemaOffCaps = requiredCapabilities(await WebAssembly.compile(read(schemaOffPath))).capabilities;
assert.deepEqual(schemaOffCaps, { json: true, regex: true, crypto: false, math: false, jsStringBuiltins: false });

const cryptoOnCaps = requiredCapabilities(await WebAssembly.compile(read(cryptoOnPath), { builtins: ["js-string"] })).capabilities;
assert.deepEqual(cryptoOnCaps, { json: false, regex: false, crypto: true, math: false, jsStringBuiltins: true });

// 2. Least-privilege: std.schema succeeds with crypto denied
let out = "";
const okSchema = await run(read(schemaOnPath), {
  permissions: { json: true, regex: true, crypto: false },
  stdout: s => { out += s; },
});
assert.equal(okSchema.ok, true);
assert.equal(okSchema.jsStringMode, "native");
assert.ok(out.includes("Ok(true)"));

// 3. Polyfill mode on the exact same .wasm binary
let polyOut = "";
const polySchema = await run(read(schemaOnPath), {
  jsStringBuiltins: "off",
  allowJsStringPolyfill: true,
  permissions: { json: true, regex: true, crypto: false },
  stdout: s => { polyOut += s; },
});
assert.equal(polySchema.ok, true);
assert.equal(polySchema.jsStringMode, "polyfill");
assert.equal(polyOut, out);

// 3b. P1-2 regression: pre-compiled WebAssembly.Module (compiled WITHOUT `{ builtins: ["js-string"] }`)
// automatically receives the `wasm:js-string` polyfill in `auto` mode.
{
  const precompiled = await WebAssembly.compile(read(schemaOnPath));
  assert.ok(
    WebAssembly.Module.imports(precompiled).some(i => i.module === "wasm:js-string"),
    "precompiled module without compile options must retain wasm:js-string imports"
  );
  let preOut = "";
  const preRes = await run(precompiled, {
    permissions: { json: true, regex: true, crypto: false },
    stdout: s => { preOut += s; },
  });
  assert.equal(preRes.ok, true);
  assert.equal(preRes.jsStringMode, "polyfill");
  assert.equal(preOut, out);

  // Explicit `jsStringBuiltins: "on"` on a module with unresolved `wasm:js-string` imports rejects with SHK-B002.
  await assert.rejects(
    () => instantiate(precompiled, { jsStringBuiltins: "on" }),
    err => err instanceof WasmGcHostError && err.code === "SHK-B002" && err.message.includes("wasm:js-string")
  );
}

// 3c. P1-2 regression: simulated runtime whose `WebAssembly.compile` silently ignores `{ builtins: ["js-string"] }`.
{
  const origCompile = WebAssembly.compile;
  WebAssembly.compile = (bytes, _opts) => origCompile.call(WebAssembly, bytes);
  try {
    let simOut = "";
    const simRes = await run(read(schemaOnPath), {
      permissions: { json: true, regex: true, crypto: false },
      stdout: s => { simOut += s; },
    });
    assert.equal(simRes.ok, true);
    assert.equal(simRes.jsStringMode, "polyfill");
    assert.equal(simOut, out);

    await assert.rejects(
      () => instantiate(read(schemaOnPath), { jsStringBuiltins: "on" }),
      err => err instanceof WasmGcHostError && err.code === "SHK-B002" && err.message.includes("wasm:js-string")
    );
  } finally {
    WebAssembly.compile = origCompile;
  }
}

// 4. UTF-8 byte-bridge mode on schemaOffPath
let offOut = "";
const offSchema = await run(read(schemaOffPath), {
  jsStringBuiltins: "off",
  allowJsStringPolyfill: false,
  stdout: s => { offOut += s; },
});
assert.equal(offSchema.ok, true);
assert.equal(offSchema.jsStringMode, "utf8-bridge");
assert.equal(offOut, out);

// 5. Capability policy denials fail deterministically with SHK-B002 before main()
for (const [label, path, permissions, expectedNs] of [
  ["deny json", jsonOnPath, { json: false, regex: true, crypto: true }, "shiki:json"],
  ["deny regex", regexOnPath, { json: true, regex: false, crypto: true }, "shiki:regex"],
  ["deny crypto", cryptoOnPath, { json: true, regex: true, crypto: false }, "shiki:crypto"],
  ["deny schema json", schemaOnPath, { json: false, regex: true, crypto: false }, "shiki:json"],
  ["deny schema regex", schemaOnPath, { json: true, regex: false, crypto: false }, "shiki:regex"],
]) {
  let printed = false;
  await assert.rejects(
    () => run(read(path), { permissions, stdout: () => { printed = true; } }),
    err => err instanceof WasmGcHostError && err.code === "SHK-B002" && err.message.includes(expectedNs),
    label
  );
  assert.equal(printed, false, `${label}: must not produce side effects`);
}

// 6. Disabling wasm:js-string AND polyfill on a js-string binary fails with SHK-B002
await assert.rejects(
  () => instantiate(read(jsonOnPath), { jsStringBuiltins: "off", allowJsStringPolyfill: false }),
  err => err instanceof WasmGcHostError && err.code === "SHK-B002" && err.message.includes("wasm:js-string")
);

// 7a. P2-5: Omitting an entire import namespace throws TypeError referencing that namespace
const fullHost = createHost().imports;
for (const [label, path, ns, opts] of [
  ["omitted shiki:json", jsonOnPath, "shiki:json", { builtins: ["js-string"] }],
  ["omitted shiki:regex", regexOnPath, "shiki:regex", { builtins: ["js-string"] }],
  ["omitted shiki:crypto", cryptoOnPath, "shiki:crypto", { builtins: ["js-string"] }],
  ["omitted wasm:js-string", jsonOnPath, "wasm:js-string", undefined],
]) {
  const imports = { ...fullHost };
  delete imports[ns];
  await assert.rejects(
    () => WebAssembly.instantiate(read(path), imports, opts),
    err => err instanceof TypeError && err.message.includes(ns),
    label
  );
}

// 7b. P2-5: Supplying an empty namespace object `{}` throws WebAssembly.LinkError naming that missing import
for (const [label, path, ns, opts] of [
  ["empty shiki:json", jsonOnPath, "shiki:json", { builtins: ["js-string"] }],
  ["empty shiki:regex", regexOnPath, "shiki:regex", { builtins: ["js-string"] }],
  ["empty shiki:crypto", cryptoOnPath, "shiki:crypto", { builtins: ["js-string"] }],
  ["empty wasm:js-string", jsonOnPath, "wasm:js-string", undefined],
]) {
  const mod = await WebAssembly.compile(read(path), opts);
  const firstImport = WebAssembly.Module.imports(mod).find(i => i.module === ns);
  assert.ok(firstImport, `${label}: module must import from ${ns}`);
  const imports = { ...fullHost, [ns]: {} };
  await assert.rejects(
    () => WebAssembly.instantiate(mod, imports),
    err => err instanceof WebAssembly.LinkError && err.message.includes(ns) && err.message.includes(firstImport.name),
    label
  );
}

// 8. Lone-surrogate sanitization across JS -> Wasm boundary (native & polyfill)
for (const mode of ["native", "polyfill"]) {
  let capturedOut = "";
  const mod = await WebAssembly.compile(read(loneOnPath), mode === "native" ? { builtins: ["js-string"] } : undefined);
  let exp;
  const imports = {
    "shiki:host": {
      enter: () => 0,
      trap() {},
      print(op, type, val) {
        if (type === 0) capturedOut += String(val);
        else if (type === 3) capturedOut += String.fromCharCode(Number(val));
        else if (type === 5) capturedOut += "\n";
      },
      print_str() {},
      take_str() { return ""; },
    },
    "shiki:regex": {
      exec() { return 1; },
      next_int() { return 0n; },
      // Deliberately return a JS string with a lone high surrogate, a lone low surrogate, and a valid surrogate pair!
      next_str() { return "A\uD800B\uDC00\uD83D\uDE00\uD800"; },
    },
  };
  if (mode === "polyfill") {
    imports["wasm:js-string"] = {
      fromCharCodeArray(arr, start, end) {
        let s = "";
        for (let i = start; i < end; i++) s += String.fromCharCode(exp.__shiki_u16_get(arr, i));
        return s;
      },
      intoCharCodeArray(str, arr, start) {
        for (let i = 0; i < str.length; i++) exp.__shiki_u16_set(arr, start + i, str.charCodeAt(i));
        return str.length;
      },
      length(str) { return str.length; },
    };
  }
  const inst = await WebAssembly.instantiate(mod, imports);
  exp = inst.exports;
  exp.main();
  // Expected UTF-8 bytes:
  // 'A'(65), U+FFFD(239,191,189), 'B'(66), U+FFFD(239,191,189), '😀'(240,159,152,128), U+FFFD(239,191,189)
  assert.equal(capturedOut.trim(), "[65, 239, 191, 189, 66, 239, 191, 189, 240, 159, 152, 128, 239, 191, 189]", `lone surrogate (${mode})`);
}
console.log("ALL_PORTABLE_CHECKS_OK");
"#,
    )
    .unwrap();

    let out = Command::new("node")
        .arg(&script)
        .args([
            &raw_host_mjs,
            &scalar_wasm,
            &math_wasm,
            &schema_on,
            &schema_off,
            &json_on,
            &regex_on,
            &crypto_on,
            &lone_on,
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "portable host verification failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("ALL_PORTABLE_CHECKS_OK"),
        "{out:?}"
    );
}

/// ADR 0288: an iterator is lazy, as the evaluator's pipeline. Adapters
/// pull items on demand, so `take`, `any`, `find`, `zip` and `break` never
/// compute an item the interpreter skips, and a bounded prefix of a huge
/// range is never materialized.
#[test]
fn lazy_iterators_short_circuit() {
    let cases = [
        (
            "[1, 0].iter().map(fn(x: Int) { 1 / x }).take(1).collect()",
            "[1]",
        ),
        (
            "[1, 0].iter().map(fn(x: Int) { 1 / x }).any(fn(x: Int) { x == 1 })",
            "true",
        ),
        (
            "[1, 0].iter().map(fn(x: Int) { 1 / x }).find(fn(x: Int) { x == 1 })",
            "Some(1)",
        ),
        (
            "[1, 0].iter().map(fn(x: Int) { 1 / x }).all(fn(x: Int) { x == 2 })",
            "false",
        ),
        (
            "[1, 0].iter().map(fn(x: Int) { 1 / x }).position(fn(x: Int) { x == 1 })",
            "Some(0)",
        ),
        ("[1, 0].iter().map(fn(x: Int) { 1 / x }).nth(0)", "Some(1)"),
        ("[1, 0].iter().map(fn(x: Int) { 1 / x }).first()", "Some(1)"),
        (
            "[1, 0].iter().map(fn(x: Int) { 1 / x }).enumerate().take(1).collect()",
            "[(0, 1)]",
        ),
        (
            "[1, 0].iter().map(fn(x: Int) { 1 / x }).take_while(fn(x: Int) { x > 1 }).collect()",
            "[]",
        ),
        (
            "[2, 1, 0].iter().map(fn(x: Int) { 2 / x }).skip(1).take(1).collect()",
            "[2]",
        ),
        (
            "[2, 0].iter().filter(fn(x: Int) { 2 / x > 0 }).take(1).collect()",
            "[2]",
        ),
        (
            "[1, 0].iter().map(fn(x: Int) { 1 / x }).chain([5].iter()).take(1).fold(0, fn(a: Int, x: Int) { a + x })",
            "1",
        ),
        (
            "[1, 0].iter().flat_map(fn(x: Int) { [x, x].iter() }).map(fn(x: Int) { 1 / x }).take(2).count()",
            "2",
        ),
        // The right side's upper bound stops the left before its third item.
        (
            "[1, 2, 0].iter().map(fn(x: Int) { 1 / x }).zip([7, 8].iter()).collect()",
            "[(1, 7), (0, 8)]",
        ),
        // An array, string or range reverses lazily through map and filter.
        (
            "[0, 1].iter().map(fn(x: Int) { 1 / x }).rev().take(1).collect()",
            "[1]",
        ),
        (
            "(0..<1000000000000).map(fn(x: Int) { x * 2 }).take(3).collect()",
            "[0, 2, 4]",
        ),
        (
            "(9223372036854775806..=9223372036854775807).rev().collect()",
            "[9223372036854775807, 9223372036854775806]",
        ),
    ];
    for (expr, out) in cases {
        let src = format!("fn main() effects {{ Console }} {{\n  println({expr})\n}}");
        compare_default(&src, "");
        let gc = run_source(&src);
        assert_eq!(
            String::from_utf8_lossy(&gc.stdout).trim_end(),
            out,
            "{expr}"
        );
    }
    // A reused iterator starts again; `break` leaves the rest uncomputed.
    compare_default(
        "fn main() effects { Console } {
  let it = [1, 2, 0].iter().map(fn(x: Int) { 2 / x })
  println(it.take(2).collect())
  println(it.take(2).collect())
  for x in it { if x == 1 { break }; println(x) }
  'outer: for i in (1..=2) { for x in it { if x == 1 { continue 'outer }; println(i * x) } }
  let m = Map.new().insert(1, 10).insert(2, 20)
  for k in m { println(k) }
}",
        "",
    );
    compare_default(
        "fn main() effects { Console } { println([1, 0].iter().map(fn(x: Int) { 1 / x }).count()) }",
        "SHK-R002",
    );
    compare_default(
        "fn main() effects { Console } { println([1].iter().nth(-1)) }",
        "SHK-R007",
    );
}

fn run_source(src: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("case.shiki");
    fs::write(&path, src).unwrap();
    invoke(&path, "run", "wasm-gc", &[])
}

/// ADR 0288: the prelude's arrays behind `Map`, `Deque` and the rest add no
/// depth. A `Map` is one level above its values, as on the evaluator, and
/// a value one level too deep traps at the program's insert.
#[test]
fn prelude_collection_depth() {
    let deep = |n: u32, body: &str| {
        format!(
            "enum L {{ Nil, Cons(L) }}
fn main() effects {{ Console }} {{
  let mut l = L.Nil
  let mut i = 0
  while i < {n} {{ l = L.Cons(l); i = i + 1 }}
  {body}
}}"
        )
    };
    // `l` has depth n + 1.
    for body in [
        "let m = Map.new().insert(1, l); println(m.len())",
        "let m = Map.new().insert(1, 0).insert(2, 3).update(2, fn(x: Int) { x + 1 }); let w = Map.new().upsert(1, l, fn(x: L) { x }); println(m.len() + w.len())",
        "let q = Deque.new().push_back(l).push_front(l); println(q.len())",
        "println(Array.filled(2, l).len())",
    ] {
        compare_default(&deep(99_998, body), "");
        compare_default(&deep(99_999, body), "SHK-R005");
        let gc = run_source(&deep(99_999, body));
        let stderr = String::from_utf8_lossy(&gc.stderr);
        assert!(
            stderr.contains("case.shiki:6:") && !stderr.contains("wasmgc_prelude"),
            "{body}: {stderr}"
        );
    }
    // One level deeper than the map is still checked at the program's array.
    compare_default(
        &deep(99_998, "let a = [Map.new().insert(1, l)]; println(a.len())"),
        "SHK-R005",
    );
}

/// ADR 0288: `F64` text is Rust's shortest round trip, which breaks a tie
/// between two shortest decimals toward the larger, not the even digit.
#[test]
fn f64_display_matches_rust() {
    compare_default(
        "fn main() effects { Console } {
  println(1000000000000000.25)
  println(-0.0)
  println(0.0 / 0.0)
  println(1.0 / 0.0)
  println(-1.0 / 0.0)
  println(2.0)
  println(1e21)
  println(1e-7)
  println(123456789012345680000.0)
  println(5e-324)
  println(1.7976931348623157e308)
  println(0.30000000000000004)
  println(9007199254740993.0)
}",
        "",
    );
    let gc = run_source("fn main() effects { Console } { println(1000000000000000.25) }");
    assert_eq!(String::from_utf8_lossy(&gc.stdout), "1000000000000000.3\n");
}

fn async_trace(src: &str, expected: &str) {
    async_trace_by_emitter(src, expected, expected)
}

fn async_trace_by_emitter(src: &str, rust_core: &str, stage2: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tasks.shiki");
    fs::write(&path, src).unwrap();
    for target in ["interpreter", "wasm-gc"] {
        let out = invoke(&path, "run", target, &["--pipeline", "core"]);
        assert!(out.status.success(), "{target}: {out:?}");
        let expected = if target == "wasm-gc" && uses_stage2() {
            stage2
        } else {
            rust_core
        };
        assert_eq!(String::from_utf8(out.stdout).unwrap(), expected, "{target}");
    }
}

#[test]
fn immediate_async_entry_requires_permission_even_without_host_calls() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    let wasm = dir.path().join("main.wasm");
    fs::write(&path, "async fn main() effects { Async } { () }").unwrap();
    let out = invoke(&path, "build", "wasm-gc", &["-o", wasm.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let bytes = fs::read(wasm).unwrap();
    let markers = wasmparser::Parser::new(0)
        .parse_all(&bytes)
        .filter(|part| matches!(part, Ok(wasmparser::Payload::CustomSection(s)) if s.name() == "shiki.async"))
        .count();
    assert_eq!(markers, 1);
    let out = invoke(&path, "run", "wasm-gc", &["--policy", ""]);
    assert!(!out.status.success(), "{out:?}");
}

#[test]
fn async_join_direct_handoff_and_close() {
    async_trace(
        include_str!("../../../examples/concurrency.shiki"),
        "Some(\"A\")\nSome(\"B\")\nNone\n",
    );
}

#[test]
fn revoked_receivers_cannot_take_a_later_message() {
    async_trace(
        r#"
async fn reader(q: Channel) -> Int effects { Async, Console } {
  defer { println(1) }
  errdefer { println(2) }
  defer { println(3) }
  println(await Channel.recv(q))
  42
}
async fn done() -> Int effects { Async } { 7 }
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(1))?
  println(await Task.select(reader(q),done()))
  println(await Task.timeout(10,reader(q)))
  (await Channel.send(q,"A"))?
  println(await Channel.recv(q))
  Ok(())
}"#,
        "3\n2\n1\n(1, 7)\n3\n2\n1\nErr(\"timeout\")\nOk(Some(\"A\"))\n",
    );
}

#[test]
fn revoked_senders_cannot_refill_a_freed_slot() {
    // The Rust state machine starts both branches. Under ADR 0462 the
    // embedded emitter must never start writer after done wins immediately.
    async_trace_by_emitter(
        r#"
async fn writer(q: Channel) -> Int effects { Async, Console } {
  defer { println(1) }
  errdefer { println(2) }
  println(await Channel.send(q,"lost"))
  42
}
async fn done() -> Int effects { Async } { 7 }
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(1))?
  (await Channel.send(q,"first"))?
  println(await Task.timeout(5,writer(q)))
  println(await Task.select(done(),writer(q)))
  println(await Channel.recv(q))
  (await Channel.close(q))?
  println(await Channel.recv(q))
  println(await Channel.send(q,"late"))
  Ok(())
}"#,
        "2\n1\nErr(\"timeout\")\n2\n1\n(0, 7)\nOk(Some(\"first\"))\nOk(None)\nErr(\"channel closed\")\n",
        "2\n1\nErr(\"timeout\")\n(0, 7)\nOk(Some(\"first\"))\nOk(None)\nErr(\"channel closed\")\n",
    );
}

#[test]
fn select_claims_only_one_ready_receive_and_preserves_fifo() {
    async_trace(
        r#"
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new[Int](2))?
  (await Channel.send(q,11))?
  (await Channel.send(q,22))?
  println(await Task.select(Channel.recv(q),Channel.recv(q)))
  println(await Task.timeout(1,Channel.recv(q)))
  println(await Task.timeout(1,Channel.recv(q)))
  Ok(())
}"#,
        "(0, Ok(Some(11)))\nOk(Ok(Some(22)))\nErr(\"timeout\")\n",
    );
}

#[test]
fn handoff_commits_before_loser_cancellation() {
    async_trace(
        r#"async fn read(q: Channel) -> Int effects { Async, Console } {
  defer { println(10) }
  errdefer { println(11) }
  println(await Channel.recv(q))
  1
}
async fn write(q: Channel) -> Int effects { Async, Console } {
  defer { println(20) }
  errdefer { println(21) }
  println(await Channel.send(q,"one"))
  println(await Channel.send(q,"two"))
  2
}
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(1))?
  println(await Task.select(read(q),write(q)))
  (await Channel.close(q))?
  println(await Channel.recv(q))
  Ok(())
}
"#,
        "Ok(Some(\"one\"))\n10\nOk(())\n21\n20\n(0, 1)\nOk(None)\n",
    );
}

#[test]
fn timeout_revokes_every_join_child() {
    async_trace(
        r#"async fn reader(q: Channel) -> Int effects { Async, Console } {
  defer { println(1) }
  errdefer { println(2) }
  println(await Channel.recv(q))
  42
}
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(1))?
  println(await Task.timeout(1,Task.join(reader(q),reader(q))))
  Ok(())
}
"#,
        "2\n1\n2\n1\nErr(\"timeout\")\n",
    );
}

#[test]
fn timeout_and_handoff_at_adjacent_deadlines() {
    let src = r#"async fn timed(q: Channel) -> Int effects { Async, Console } {
  println(await Task.timeout(5,Channel.recv(q)))
  1
}
async fn writer(q: Channel) -> Int effects { Async, Console, Clock } {
  println(await Task.sleep(4))
  println(await Channel.send(q,"late"))
  2
}
async fn main() -> Result[Unit,String] effects { Async, Console, Clock } {
  let q = (await Channel.new(1))?
  println(await Task.join(timed(q),writer(q)))
  (await Channel.close(q))?
  println(await Channel.recv(q))
  Ok(())
}
"#;
    // The Rust state machine prints in wake order. Stage 2 flushes joined
    // branches in argument order (ADR 0166), even when the writer wakes first.
    async_trace_by_emitter(
        src,
        "Ok(())\nOk(())\nOk(Ok(Some(\"late\")))\n[1, 2]\nOk(None)\n",
        "Ok(Ok(Some(\"late\")))\nOk(())\nOk(())\n[1, 2]\nOk(None)\n",
    );
    async_trace(
        &src.replace("sleep(4)", "sleep(5)"),
        "Err(\"timeout\")\nOk(())\nOk(())\n[1, 2]\nOk(Some(\"late\"))\n",
    );
}

#[test]
fn trap_cleans_suspended_sibling_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trap.shiki");
    fs::write(
        &path,
        r#"async fn read(q: Channel) -> Int effects { Async, Console } {
  defer { println(5) }
  errdefer { println(6) }
  println(await Channel.recv(q))
  42
}
async fn fail() -> Int effects { Async, Console } {
  defer { println(7) }
  9223372036854775807 + 1
}
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(1))?
  println(await Task.join(read(q),fail()))
  Ok(())
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "wasm-gc"] {
        let out = invoke(&path, "run", target, &["--pipeline", "core"]);
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("SHK-R001"),
            "{out:?}"
        );
        // The evaluator relays group output in argument order (ADR 0166).
        assert_eq!(out.stdout, b"6\n5\n7\n");
    }
}

/// The legacy evaluator, Core VM and WasmGC on one program: the status and
/// stdout, and the diagnostic code (whole stderr when `exact`).
fn legacy_parity(src: &str, expected: &str, code: Option<&str>, exact: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tasks.shiki");
    fs::write(&path, src).unwrap();
    let legacy = invoke(&path, "run", "interpreter", &["--pipeline", "legacy"]);
    assert_eq!(String::from_utf8_lossy(&legacy.stdout), expected, "legacy");
    for target in ["interpreter", "wasm-gc"] {
        let out = invoke(&path, "run", target, &["--pipeline", "core"]);
        assert_eq!(out.status.code(), legacy.status.code(), "{target}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{target}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        match code {
            None => assert!(out.status.success(), "{target}: {out:?}"),
            Some(_) if exact => assert_eq!(out.stderr, legacy.stderr, "{target}"),
            Some(code) => {
                assert!(stderr.contains(code), "{target}: {out:?}");
                assert!(String::from_utf8_lossy(&legacy.stderr).contains(code));
            }
        }
    }
}

// A nested winner is still returning up its callers when its select would
// otherwise commit the loser's transfer. Completions and revocations settle
// first, so the loser neither drops a buffered value nor sends a ghost.
#[test]
fn select_settles_a_nested_winner_before_any_transfer() {
    // The threaded evaluator races here and can even lose "second".
    async_trace(
        r#"async fn inner(q: Channel) -> Result[Option[String],String] effects { Async } {
  await Channel.recv(q)
}
async fn wrapped_recv(q: Channel) -> Result[Option[String],String] effects { Async } {
  await inner(q)
}
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(2))?
  (await Channel.send(q,"first"))?
  (await Channel.send(q,"second"))?
  println(await Task.select(wrapped_recv(q),Channel.recv(q)))
  println(await Channel.recv(q))
  Ok(())
}
"#,
        "(0, Ok(Some(\"first\")))\nOk(Some(\"second\"))\n",
    );
    async_trace(
        r#"async fn now() -> Result[Option[String],String] effects { Async } { Ok(Some("now")) }
async fn wrapped_now() -> Result[Option[String],String] effects { Async } { await now() }
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(1))?
  (await Channel.send(q,"A"))?
  println(await Task.select(wrapped_now(),Channel.recv(q)))
  println(await Channel.recv(q))
  Ok(())
}
"#,
        "(0, Ok(Some(\"now\")))\nOk(Some(\"A\"))\n",
    );
    async_trace(
        r#"async fn now() -> Result[Unit,String] effects { Async } { Ok(()) }
async fn wrapped_now() -> Result[Unit,String] effects { Async } { await now() }
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(1))?
  println(await Task.select(wrapped_now(),Channel.send(q,"ghost")))
  (await Channel.close(q))?
  println(await Channel.recv(q))
  Ok(())
}
"#,
        "(0, Ok(()))\nOk(None)\n",
    );
}

#[test]
fn failed_async_main_reports_shk_r011() {
    let boom = r#"async fn main() -> Result[Unit,String] effects { Async, Console } {
  println("x")
  Err("boom")
}
"#;
    legacy_parity(boom, "x\n", Some("SHK-R011"), true);
    let deadlock = r#"async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(1))?
  println("before")
  println((await Channel.recv(q))?)
  Ok(())
}
"#;
    legacy_parity(deadlock, "before\n", Some("SHK-R011"), true);
    // Through a callee and its `?`, with JSON diagnostics.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tasks.shiki");
    fs::write(
        &path,
        r#"async fn step() -> Result[Int,String] effects { Async } { Err("timeout?") }
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let n = (await step())?
  println(n)
  Ok(())
}
"#,
    )
    .unwrap();
    let legacy = invoke(
        &path,
        "run",
        "interpreter",
        &["--pipeline", "legacy", "--format=json"],
    );
    assert!(
        String::from_utf8_lossy(&legacy.stderr).contains("\"SHK-R011\""),
        "{legacy:?}"
    );
    for target in ["interpreter", "wasm-gc"] {
        let out = invoke(
            &path,
            "run",
            target,
            &["--pipeline", "core", "--format=json"],
        );
        assert_eq!(
            (out.status.code(), &out.stdout, &out.stderr),
            (legacy.status.code(), &legacy.stdout, &legacy.stderr),
            "{target}"
        );
    }
}

#[test]
fn trap_and_revocation_clean_up_in_argument_order() {
    let src = r#"async fn read(q: Channel) -> Int effects { Async, Console } {
  defer { println(20) }
  errdefer { println(21) }
  println(await Channel.recv(q))
  42
}
async fn fail() -> Int effects { Async, Console } {
  defer { println(10) }
  errdefer { println(11) }
  9223372036854775807 + 1
}
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(1))?
  println(await Task.join(read(q),fail()))
  Ok(())
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tasks.shiki");
    fs::write(&path, src).unwrap();
    let legacy = invoke(&path, "run", "interpreter", &["--pipeline", "legacy"]);
    // The reader thread may not have registered its cleanups yet.
    assert!(!legacy.status.success());
    assert!(String::from_utf8_lossy(&legacy.stderr).contains("SHK-R001"));
    assert!(legacy.stdout.ends_with(b"11\n10\n"), "{legacy:?}");
    for target in ["interpreter", "wasm-gc"] {
        let out = invoke(&path, "run", target, &["--pipeline", "core"]);
        assert_eq!(out.status.code(), legacy.status.code(), "{target}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("SHK-R001"));
        assert_eq!(out.stdout, b"21\n20\n11\n10\n", "{target}");
    }
    // A faulting first argument unwinds first. Its sibling has not reached
    // a wait, so it holds no registration; the evaluator's worker thread
    // may or may not have started it before the trap.
    let src = src.replace("Task.join(read(q),fail())", "Task.join(fail(),read(q))");
    fs::write(&path, &src).unwrap();
    let legacy = invoke(&path, "run", "interpreter", &["--pipeline", "legacy"]);
    assert!(legacy.stdout.starts_with(b"11\n10\n"), "{legacy:?}");
    for target in ["interpreter", "wasm-gc"] {
        let out = invoke(&path, "run", target, &["--pipeline", "core"]);
        assert_eq!(out.status.code(), legacy.status.code(), "{target}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("SHK-R001"));
        assert_eq!(out.stdout, b"11\n10\n", "{target}");
    }
    async_trace(
        r#"async fn reader(q: Channel, n: Int) -> Int effects { Async, Console } {
  defer { println(n) }
  println(await Channel.recv(q))
  42
}
async fn main() -> Result[Unit,String] effects { Async, Console } {
  let q = (await Channel.new(1))?
  println(await Task.timeout(1,Task.join(reader(q,1),reader(q,2))))
  Ok(())
}
"#,
        "1\n2\nErr(\"timeout\")\n",
    );
}

#[test]
fn discarded_awaits_are_statements() {
    legacy_parity(
        r#"async fn noop() -> Unit effects { Async } { () }
async fn main() -> Result[Unit,String] effects { Async, Console, Clock } {
  await Task.sleep(1)
  await noop()
  println("ok")
  Ok(())
}
"#,
        "ok\n",
        None,
        false,
    );
}

#[test]
fn unsupported_async_programs_are_rejected_before_running() {
    let wide = format!(
        "async fn one() -> Int effects {{ Async }} {{ 1 }}
async fn main() -> Result[Unit,String] effects {{ Async, Console }} {{
  println(\"started\")
{}  Ok(())
}}
",
        "  println(await one())\n".repeat(33)
    );
    let cases = [
        r#"async fn main() -> Result[Unit,String] effects { Async, Console } {
  println("started")
  let q = (await Channel.new(0))?
  Ok(())
}
"#
        .to_string(),
        r#"async fn r(n: Int) -> Int effects { Async } { await r(n) }
async fn main() -> Result[Unit,String] effects { Async, Console } {
  println("started")
  println(await r(1))
  Ok(())
}
"#
        .to_string(),
        r#"async fn one() -> Int effects { Async } { 1 }
async fn main() -> Result[Unit,String] effects { Async, Console } {
  println("started")
  let mut i = 0
  while i < 2 { println(await one()); i = i + 1 }
  Ok(())
}
"#
        .to_string(),
        wide,
        // Two error texts Core cannot tell apart by their lengths.
        r#"async fn pick() -> Result[Unit,String] effects { Async } { Err("left") }
async fn main() -> Result[Unit,String] effects { Async, Console } {
  println("started")
  (await pick())?
  Err("righ")
}
"#
        .to_string(),
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tasks.shiki");
    let trace = dir.path().join("trace.jsonl");
    for (index, src) in cases.iter().enumerate() {
        fs::write(&path, src).unwrap();
        // These are restrictions of the original Rust state machine. The
        // embedded compiler lowers these programs directly. Only build the
        // unbounded recursion case, which has no terminating execution.
        if uses_stage2() {
            let cmd = if index == 1 { "build" } else { "run" };
            let out = invoke(&path, cmd, "wasm-gc", &["--pipeline", "core"]);
            assert_eq!(out.status.success(), index != 4, "{src}: {out:?}");
            match index {
                0 => assert_eq!(out.stdout, b"started\n"),
                1 => assert!(
                    fs::read(path.with_extension("wasm"))
                        .unwrap()
                        .starts_with(b"\0asm")
                ),
                2 => assert_eq!(out.stdout, b"started\n1\n1\n"),
                3 => assert_eq!(
                    out.stdout,
                    format!("started\n{}", "1\n".repeat(33)).as_bytes()
                ),
                4 => {
                    assert_eq!(out.stdout, b"started\n");
                    assert!(
                        String::from_utf8_lossy(&out.stderr).contains("SHK-R011]: left"),
                        "{out:?}"
                    );
                }
                _ => unreachable!(),
            }
        }
        for target in ["interpreter", "wasm-gc"] {
            let out = invoke_with_env(
                &path,
                "run",
                target,
                &["--pipeline", "core"],
                &[("SHIKI_FRONTEND", "stage0")],
            );
            assert_eq!(out.status.code(), Some(1), "{target}: {src}");
            assert!(out.stdout.is_empty(), "{target}: {out:?}");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("SHK-B001") && stderr.contains("async state machine subset"),
                "{target}: {stderr}"
            );
        }
        let _ = fs::remove_file(&trace);
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("SHIKI_FRONTEND", "stage0")
            .env_remove("SHIKI_PIPELINE")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args(["run", path.to_str().unwrap(), "--pipeline", "auto"])
            .output()
            .unwrap();
        assert!(out.stdout.starts_with(b"started\n"), "{out:?}");
        let record: serde_json::Value =
            serde_json::from_str(fs::read_to_string(&trace).unwrap().trim()).unwrap();
        assert_eq!(record["actualRoute"], "legacy_fallback", "{src}");
        assert_eq!(record["reason"], "core_unsupported", "{src}");
    }
}

#[test]
fn invariant_literals_preserve_field_order_and_cleanup() {
    for (src, expected) in [
        (
            r#"struct R { lo: Int, hi: Int, invariant lo <= hi }
fn main() effects { Console } {
 defer { println(3) }
 errdefer { println(4) }
 let _ = R { hi: { println(1); 1 }, lo: { println(2); 2 } }
}
"#,
            "1\n2\n4\n3\n",
        ),
        (
            r#"struct Pair[T] { lo: Int, hi: Int, tag: T, invariant lo <= hi }
fn main() effects { Console } {
 defer { println(3) }
 errdefer { println(4) }
 let p = Pair[Int] { tag: 7, lo: 1, hi: 2 }
 println(p.tag)
 let _ = Pair[Int] { hi: { println(1); 1 }, lo: { println(2); 2 }, tag: 0 }
}
"#,
            "7\n1\n2\n4\n3\n",
        ),
    ] {
        compare_on(src, "SHK-R004", &["--pipeline", "legacy"]);
        legacy_parity(src, expected, Some("SHK-R004"), true);
    }
}

#[test]
fn implicit_standard_modules_with_url() {
    compare_default(
        r#"import std.url as url
fn main() effects { Console } {
  println(WebFormat.encode("a b").unwrap())
  println(url.decode("a%20b").unwrap())
  println(Ident.ulid_encode(Array.filled(16, 0)).unwrap())
  println(Bytes.from_latin1([127, 128, 191, 192, 255]).unwrap())
  println(Bytes.from_latin1([256]).unwrap_err())
}"#,
        "",
    );
}

#[test]
fn deque_traversal_across_tree_levels() {
    compare_default(
        r#"fn main() effects { Console } {
  let mut q: Deque[Int] = Deque.new()
  for i in 0..<100000 { q = q.push_front(i) }
  let mut count = 0
  for x in q {
    assert x == 99999 - count
    count += 1
  }
  println(count)
  println(q.front())
  let it = q.iter()
  println(it.take(5).collect())
  println(it.rev().take(5).collect())
  println(it.find(fn(x: Int) { x < 99998 }))
  println(it.take(0).collect())
  println(it.take(17).rev().collect())
  println(Deque.new().push_front("a").push_back("b").iter().collect())
}"#,
        "",
    );
}

#[test]
fn persistent_ordered_collections() {
    for name in ["ordered", "persistent"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/wasmgc/{name}.shiki"));
        let reference = invoke(&path, "run", "interpreter", &[]);
        assert!(reference.status.success(), "{reference:?}");
        if name == "persistent" {
            assert_eq!(String::from_utf8_lossy(&reference.stdout), "(true, 5000, 5000, 10000, 10000)\n(Some(1), Some(9999), Some((1, 12)), Some((9999, 10010)), Some(1), Some(9999))\n".repeat(3));
        }
        let gc = invoke(&path, "run", "wasm-gc", &[]);
        assert!(gc.status.success(), "{gc:?}");
        assert_eq!(gc.stdout, reference.stdout);
    }
}

#[test]
fn persistent_tree_depth() {
    compare_default(include_str!("wasmgc/tree_depth.shiki"), "SHK-R005");
}

#[test]
fn persistent_tree_keys_and_mapped_depth() {
    compare_default(include_str!("wasmgc/tree_keys.shiki"), "");
    compare_default(include_str!("wasmgc/tree_map_values.shiki"), "SHK-R005");
}

#[test]
fn guest_nan_in_numeric_wasmgc() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("numeric.shiki");
    // An F32 forces numeric_wasmgc through the Shiki source emitter.
    fs::write(
        &path,
        r#"
fn main() effects { Console } {
  let x = 1.0f32
  let n = -(0.0 / 0.0)
  println((n + x.to_f64()).to_bits())
  println(n.sqrt().to_bits())
}
"#,
    )
    .unwrap();
    let out = invoke(
        &path,
        "run",
        "wasm-gc",
        &["--frontend", "stage0", "--pipeline", "core"],
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"9221120237041090560\n9221120237041090560\n");
}

#[test]
fn entropy_policy_and_identifiers() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = tempfile::tempdir().unwrap();
    let policy = dir.path().join("policy.json");
    let args = ["--policy", policy.to_str().unwrap()];
    let example = root.join("../../examples/crypto.shiki");
    let fixture = root.join("tests/wasmgc/entropy.shiki");
    let denied = invoke(&example, "run", "wasm-gc", &[]);
    assert!(denied.status.success(), "{denied:?}");
    assert_eq!(denied.stdout, b"Err(\"permission denied: Random.bytes\")\n");
    fs::write(&policy, r#"{"random":true}"#).unwrap();
    let crypto = invoke(&example, "run", "wasm-gc", &args);
    assert!(crypto.status.success(), "{crypto:?}");
    assert_eq!(crypto.stdout, b"Ok(true)\n");
    fs::write(&policy, r#"{"random":true,"clock":true}"#).unwrap();
    let output = invoke(&fixture, "run", "wasm-gc", &args);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let ids: Vec<_> = text.lines().collect();
    assert_eq!(ids.len(), 4, "{text}");
    for id in &ids[..2] {
        assert_eq!(id.len(), 36);
        assert_eq!(id.as_bytes()[14], b'4');
        assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
    }
    assert_eq!(ids[2].len(), 21);
    assert_eq!(ids[3].len(), 26);
}

#[test]
fn denied_entropy_is_a_guest_result_before_length_validation() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = root.join("tests/wasmgc/entropy_denied.shiki");
    let dir = tempfile::tempdir().unwrap();
    let policy = dir.path().join("policy.json");
    let args = ["--policy", policy.to_str().unwrap()];
    for grant in [None, Some(r#"{"random":false}"#), Some("{}")] {
        if let Some(grant) = grant {
            fs::write(&policy, grant).unwrap();
        }
        let denied = invoke(
            &fixture,
            "run",
            "wasm-gc",
            if grant.is_some() { &args } else { &[] },
        );
        assert!(denied.status.success(), "{denied:?}");
        assert_eq!(
            denied.stdout,
            concat!(
                "fallback: permission denied: Random.bytes\n",
                "Err(\"permission denied: Random.bytes\")\n",
                "Err(\"permission denied: Random.bytes\")\n",
                "Err(\"permission denied: Uuid.v4\")\n",
            )
            .as_bytes()
        );
    }
}

#[test]
fn unhandled_entropy_denial_preserves_prior_output() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = root.join("../../tests/wasm-matrix/capability/random.shiki");
    let dir = tempfile::tempdir().unwrap();
    let policy = dir.path().join("policy.json");
    fs::write(&policy, "{}").unwrap();
    let denied = invoke(
        &fixture,
        "run",
        "wasm-gc",
        &["--policy", policy.to_str().unwrap()],
    );
    assert!(!denied.status.success(), "{denied:?}");
    assert_eq!(denied.stdout, b"before\n");
    let message = String::from_utf8_lossy(&denied.stderr);
    assert!(
        message.contains("SHK-R011") && message.contains("permission denied: Random.bytes"),
        "{message}"
    );
}

#[test]
fn entropy_host_is_opt_in_and_bounded() {
    let output = Command::new("node")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/wasmgc/entropy.mjs"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}
