//! Issue #607: proven Index bounds and loop increment checks in Native AOT
//! and the JIT. Each program runs on the legacy evaluator, `run --target jit`
//! and a built executable, with and without `SHIKI_OPT_DISABLE=bce`: exit
//! status, stdout and the diagnostic on stderr (code, span, backtrace) agree.
#![cfg(not(target_family = "wasm"))]
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const CLI: &str = env!("CARGO_BIN_EXE_shiki");

const SUM: &str = "fn sum(a: Array[Int]) -> Int {\n  let mut s = 0\n  for i in 0..<a.len() { s = s + a[i] }\n  s\n}\n\
fn ssum(a: Slice[Int]) -> Int {\n  let mut s = 0\n  for i in 0..<a.len() { s = s + a[i] }\n  s\n}\n";

fn cli(dir: &Path, disable: &str) -> Command {
    let mut c = Command::new(CLI);
    c.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env("SHIKI_BACKTRACE", "full")
        .env("SHIKI_EXCERPT", "0")
        .env("SHIKI_OPT_DISABLE", disable)
        .env_remove("SHIKI_NATIVE_OPT_DISABLE")
        .env_remove("SHIKI_NATIVE_OPT_ENABLE")
        .env_remove("SHIKI_NATIVE_COUNTS")
        .env_remove("SHIKI_NATIVE_INSTRUMENT")
        .env_remove("CC");
    c
}

fn observed(o: &Output) -> (Option<i32>, String, String) {
    (
        o.status.code(),
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

/// Returns the legacy evaluator's observation after checking every route.
fn agree(dir: &Path, src: &str) -> (Option<i32>, String, String) {
    fs::write(dir.join("p.shiki"), src).unwrap();
    let legacy = cli(dir, "none")
        .args([
            "run",
            "p.shiki",
            "--target",
            "interpreter",
            "--pipeline",
            "legacy",
        ])
        .output()
        .unwrap();
    let legacy = observed(&legacy);
    for disable in ["none", "bce"] {
        let jit = cli(dir, disable)
            .args(["run", "p.shiki", "--target", "jit", "--pipeline", "core"])
            .output()
            .unwrap();
        assert_eq!(observed(&jit), legacy, "jit {disable}: {src}");
        let built = cli(dir, disable)
            .args([
                "build",
                "p.shiki",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                "p.bin",
            ])
            .output()
            .unwrap();
        assert!(built.status.success(), "{built:?}");
        let native = Command::new(dir.join("p.bin"))
            .current_dir(dir)
            .env("SHIKI_BACKTRACE", "full")
            .env("SHIKI_EXCERPT", "0")
            .env_remove("SHIKI_NATIVE_COUNTS")
            .env_remove("SHIKI_NATIVE_INSTRUMENT")
            .output()
            .unwrap();
        assert_eq!(observed(&native), legacy, "native {disable}: {src}");
    }
    legacy
}

#[test]
fn proven_loops_match_the_evaluator_in_both_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // Same array and nonzero-base slices with lengths 0, 1 and several, and
    // a body with a cleanup handler.
    let ok = format!(
        "{SUM}fn noisy(a: Array[Int]) -> Int effects {{ Console }} {{\n  let mut s = 0\n  for i in 0..<a.len() {{ defer {{ print(i) }}\n s = s + a[i] }}\n  s\n}}\n\
fn main() effects {{ Console }} {{\n  let e: Array[Int] = []\n  let raw = [9, 1, 2, 3]\n  println(sum(e))\n  println(sum([7]))\n  println(sum([1, 2, 3, 4]))\n  println(ssum(raw.view(1, 1)))\n  println(ssum(raw.view(1, 2)))\n  println(ssum(raw.view(1, 4)))\n  println(noisy([5, 6]))\n}}\n"
    );
    let (code, stdout, _) = agree(dir, &ok);
    assert_eq!(code, Some(0));
    assert_eq!(stdout, "0\n7\n10\n0\n1\n6\n0111\n");
}

#[test]
fn counterexamples_keep_codes_spans_and_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (src, code) in [
        (format!("{SUM}fn main() {{ let r = sum([Int.MAX, 1]) }}\n"), "SHK-R001"),
        (
            "fn main() { let a = [1, 2]\n let mut s = 0\n for i in -1..<a.len() { s = s + a[i] } }\n".into(),
            "SHK-R007",
        ),
        (
            "fn run(a: Array[Int], b: Array[Int]) -> Int { let mut s = 0\n for i in 0..<a.len() { s = s + b[i] }\n s }\nfn main() { let r = run([1, 2, 3], [4]) }\n".into(),
            "SHK-R007",
        ),
        (
            "fn run(a: Array[Int]) -> Int { let mut s = 0\n for i in 0..=a.len() { s = s + a[i] }\n s }\nfn main() { let r = run([1, 2]) }\n".into(),
            "SHK-R007",
        ),
        (
            "fn run(a: Array[Int]) -> Array[Int] { let mut b = [0]\n for i in 0..<a.len() { b[i] = a[i] }\n b }\nfn main() { let r = run([1, 2]) }\n".into(),
            "SHK-R007",
        ),
        (
            "fn run(a: Array[Int]) -> Int { let mut s = 0\n for i in 0..<a.len() { s = s + a.view(i, i + 2).len() }\n s }\nfn main() { let r = run([1, 2]) }\n".into(),
            "SHK-R007",
        ),
        (
            "fn run(a: Array[Int], b: Array[Int]) -> Int effects { Console } { let mut s = 0\n for i in 0..<a.len() { defer { println(i) }\n s = s + b[i] }\n s }\nfn main() effects { Console } { let r = run([1, 2, 3], [4]) }\n".into(),
            "SHK-R007",
        ),
    ] {
        let (status, _, stderr) = agree(dir, &src);
        assert_ne!(status, Some(0), "{src}");
        assert!(stderr.contains(code), "{src}: {stderr}");
    }
}

/// `SHIKI_OPT_DISABLE` reaches the object emitter of `shiki build`.
#[test]
fn disabling_bce_restores_the_checks_in_the_object() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("p.shiki"),
        format!("{SUM}fn main() effects {{ Console }} {{ println(sum([1, 2, 3])) }}\n"),
    )
    .unwrap();
    let size = |disable: &str| {
        let out = format!("p-{disable}.o");
        let o = cli(dir, disable)
            .args([
                "build",
                "p.shiki",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                &out,
            ])
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        fs::metadata(dir.join(out)).unwrap().len()
    };
    let (on, off) = (size("none"), size("bce"));
    assert!(on < off, "{on} {off}");
}

#[test]
fn loop_guards_preserve_snapshot_nan_and_first_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let src = r#"
struct Row { x: F64, hits: Int }
fn update(mut a: Array[Row], start: Int, stop: Int) -> Array[Row] {
    for j in start..<stop {
        let r = a[j]
        a[j] = Row { x: r.x.sqrt(), hits: r.hits + 1 }
    }
    a
}
fn main() effects { Console } {
    let a = [Row { x: 4.0, hits: 0 }, Row { x: -1.0, hits: 1 }, Row { x: 9.0, hits: 2 }]
    let b = update(a, 0, 3)
    println(a[1].hits)
    println(b[1].hits)
    println(b[1].x.is_nan())
    println(b[2].hits)
}
"#;
    let (code, out, _) = agree(tmp.path(), src);
    assert_eq!(code, Some(0));
    assert_eq!(out, "1\n2\ntrue\n3\n");
    for (call, expected) in [
        ("update(a, -1, 2)", "SHK-R007"),
        ("update(a, 0, 4)", "SHK-R007"),
        ("update([Row { x: 4.0, hits: Int.MAX }], 0, 2)", "SHK-R001"),
    ] {
        let (_, _, err) = agree(tmp.path(), &src.replace("update(a, 0, 3)", call));
        assert!(err.contains(expected), "{err}");
    }
}

#[test]
fn checked_integer_edges_and_non_monotone_update() {
    let tmp = tempfile::tempdir().unwrap();
    for (expr, expected) in [
        ("Int.MAX + 1", "SHK-R001"),
        ("Int.MIN - 1", "SHK-R001"),
        ("Int.MIN / -1", "SHK-R001"),
        ("Int.MIN % -1", "SHK-R001"),
        ("1 / 0", "SHK-R002"),
        ("1 % 0", "SHK-R002"),
    ] {
        let src = format!("fn main() effects {{ Console }} {{ println({expr}) }}");
        let (code, _, err) = agree(tmp.path(), &src);
        assert_ne!(code, Some(0));
        assert!(err.contains(expected), "{src} {err}");
    }
    let (_, out, err) = agree(
        tmp.path(),
        r#"
fn main() effects { Console } {
    let mut a = [3,4,5]
    let old = a
    let order = [2,0,3]
    for i in 0..<order.len() { a[order[i]] = i; println(old[2]) }
}
"#,
    );
    assert_eq!(out, "5\n5\n");
    assert!(err.contains("SHK-R007"), "{err}");
}
