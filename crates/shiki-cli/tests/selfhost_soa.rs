//! ADR 0460. Exercise the default route, including on a trapping program.
//! SHIKI_SOA_SANITIZER_CC may name a C compiler wrapper enabling ASan/UBSan.
#![cfg(not(target_family = "wasm"))]

#[cfg(not(shiki_embedded_stage2))]
#[path = "selfhost/stage1.rs"]
mod stage1;

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

#[cfg(not(shiki_embedded_stage2))]
fn compiler() -> &'static Path {
    use std::{path::PathBuf, sync::OnceLock};
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let exe = if let Some(bin) = std::env::var_os("SHIKI_TEST_STAGE2") {
                fs::canonicalize(bin).unwrap()
            } else {
                let exe = dir.path().join("stage1.exe");
                stage1::build(&exe);
                exe
            };
            (dir, exe)
        })
        .1
}

fn cli(dir: &Path, seed: bool) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir).env("SHIKI_NO_CACHE", "1");
    for name in [
        "SHIKI_STAGE2_BIN",
        "SHIKI_TEST_EMITTER",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_FRONTEND",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
        "SHIKI_NATIVE_COUNTS",
    ] {
        cmd.env_remove(name);
    }
    if seed {
        cmd.env("SHIKI_FRONTEND", "stage0");
    } else {
        #[cfg(not(shiki_embedded_stage2))]
        cmd.env("SHIKI_STAGE2_BIN", compiler());
    }
    cmd
}

fn direct(dir: &Path, target: &str) -> Output {
    let native = target == "native";
    let trace = dir.join(format!("{target}.jsonl"));
    let mut cmd = cli(dir, false);
    cmd.env("SHIKI_PIPELINE_TRACE", &trace).args([
        if native { "build" } else { "run" },
        "main.shiki",
        "--target",
        target,
    ]);
    if native {
        cmd.args(["-o", "app.exe"]);
        if let Some(cc) = std::env::var_os("SHIKI_SOA_SANITIZER_CC") {
            cmd.arg("--cc").arg(cc);
        }
    }
    let out = cmd.output().unwrap();
    let row: Value = serde_json::from_slice(
        &fs::read(trace).unwrap_or_else(|e| panic!("{target}: {e}: {out:?}")),
    )
    .unwrap();
    assert_eq!(row["target"], target, "{row}");
    assert_eq!(row["requestedPipeline"], "auto", "{row}");
    assert_eq!(row["frontend"], "stage2", "{row}");
    assert_eq!(row["actualRoute"], "core", "{row}: {out:?}");
    if let Some(events) = row["events"].as_array() {
        for e in events {
            assert_eq!(e["by"], "stage2", "{row}");
            assert!(
                !matches!(
                    e["event"].as_str(),
                    Some("handoff" | "fallback" | "stage2_rejected")
                ),
                "{row}"
            );
        }
    }
    if !native {
        return out;
    }
    assert!(out.status.success(), "{out:?}");
    let out = Command::new(dir.join("app.exe"))
        .current_dir(dir)
        .env("SHIKI_NATIVE_COUNTS", "1")
        .env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1")
        .env("UBSAN_OPTIONS", "halt_on_error=1")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !err.contains("Sanitizer") && !err.contains("runtime error:"),
        "{err}"
    );
    let count = |key: &str| -> u64 {
        err.split_whitespace()
            .find_map(|f| f.strip_prefix(key))
            .unwrap_or_else(|| panic!("{key} missing: {err}"))
            .parse()
            .unwrap()
    };
    assert_eq!(count("alloc_count="), count("free_count="), "{err}");
    assert_eq!(
        count("alloc_count=") + count("retain_count="),
        count("release_count="),
        "{err}"
    );
    out
}

fn compare(source: &str, expected: Option<&str>, error: Option<&str>) {
    compare_routes(source, expected, error.map(|msg| ("SHK-R007", msg)));
}

fn compare_routes(source: &str, expected: Option<&str>, error: Option<(&str, &str)>) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("main.shiki"), source).unwrap();
    let mut reference = expected.map(|s| s.as_bytes().to_vec());
    let mut location = None;
    for target in [
        "interpreter",
        "js",
        "native",
        "wasm",
        "wasip2",
        "wasm-gc",
        "stage2-js",
    ] {
        let out = if matches!(target, "interpreter" | "js") {
            // Compare explicit JS Core with the direct auto route below.
            let mut cmd = cli(dir, target == "interpreter");
            if target == "js" {
                cmd.args(["run", "--pipeline", "core"]);
            } else {
                cmd.arg("run");
            }
            cmd.args(["main.shiki", "--target", target])
                .output()
                .unwrap()
        } else {
            direct(dir, if target == "stage2-js" { "js" } else { target })
        };
        assert_eq!(out.status.success(), error.is_none(), "{target}: {out:?}");
        if let Some((code, message)) = error {
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains(message), "{target}: {err}");
            if code == "SHK-R011" {
                assert!(
                    !err.contains("@len") && !err.contains("Soa:"),
                    "{target}: {err}"
                );
            }
            let site = err
                .lines()
                .find(|line| line.contains(&format!("error[{code}]")))
                .and_then(|line| line.split_once("main.shiki:"))
                .map(|(_, diagnostic)| diagnostic.to_owned())
                .unwrap_or_else(|| panic!("{target}: {err}"));
            assert_eq!(
                location.get_or_insert_with(|| site.clone()),
                &site,
                "{target}"
            );
        }
        assert_eq!(
            reference.get_or_insert_with(|| out.stdout.clone()),
            &out.stdout,
            "{target}: {out:?}"
        );
    }
}

#[test]
fn conformance_and_direct() {
    for (source, output) in [
        (
            include_str!("../../../tests/conformance/soa.shiki"),
            include_str!("../../../tests/conformance/soa.stdout"),
        ),
        (
            include_str!("../../../tests/conformance/soa-direct.shiki"),
            include_str!("../../../tests/conformance/soa-direct.stdout"),
        ),
    ] {
        compare(source, Some(output), None);
    }
}

#[test]
fn nested_buffers_detach_and_iterators_keep_the_snapshot() {
    compare(
        r#"
struct Inner { label: String }
struct R { p: Inner, a: Array[String] }
struct Box { items: Soa[R] }
fn main() effects { Console } {
  let e = Soa.new[R]()
  println((e, e.pop(), e.get(-1), e.is_empty()))
  let row = R { p: Inner { label: "a" }, a: ["first","second"] }
  let mut v = Soa.from_array[R]([row, row])
  let orig = v
  let old = v.a
  let iter = v.iter()
  v[0].a[0] += "!"
  v.p[1].label += "b"
  v[1] = v[0]
  v.a = [["x"], ["y"]]
  let mut w = Box { items: v.push(v[1]) }
  let snapshot = w
  w.items[1].p.label = "world"
  w.items.a[2][0] += "!"
  println((w, snapshot, old, orig, iter.collect()))
  println((v, v.to_array(), v == orig, v == Soa.from_array(v.to_array())))
  println((v.pop(), v.get(0), v.get(2), v.a.slice(0, 1)))
  println(format("{0} {0:?}", v))
  for r in v { println(r) }
}
"#,
        None,
        None,
    );
}

#[test]
fn generic_columns_empty_records_and_display_bounds() {
    compare(
        r#"
struct Empty {}
struct Pair[T] { x: T, i: Int }
fn column[T](xs: Soa[Pair[T]]) -> Array[T] { xs.x }
@derive(Eq, Display)
struct P { x: Int, label: String }
fn show[T: Display](x: T) -> String { x.to_string() }
fn same[T: Eq](a: T, b: T) -> Bool { a == b }
fn main() effects { Console } {
  let rows = Soa.from_array([Empty {}, Empty {}])
  println((rows.len(), rows[1], rows.pop(), rows.to_array()))
  let g = Soa.from_columns[Pair[String]](Pair { i: [1], x: ["yes"] })
  println((g, column(g)))
  let empty = Soa.with_capacity[P](5000000000)
  let mut xs = [empty.push(P { x: 1, label: "x" })]
  let snap = xs
  xs[0][0] = P { x: 2, label: "y" }
  xs[0][0].label += "+"
  println(format("{0} {0:?}", (xs, snap)))
  println((show(xs[0]), same(xs[0], snap[0]), xs[0].to_string()))
}
"#,
        None,
        None,
    );
}

#[test]
fn traps_keep_the_original_value_visible_to_defer() {
    for (statement, message) in [
        ("println(xs[1])", "index 1 out of bounds for length 1"),
        ("xs[-1] = xs[0]", "index -1 out of bounds for length 1"),
        ("xs.name[1] = \"bad\"", "index 1 out of bounds for length 1"),
        (
            "xs.name = []",
            "column 'name' has length 0, but the struct of arrays has 1 rows",
        ),
        ("println(Soa.with_capacity[R](-1))", "invalid capacity -1"),
        (
            "println(Soa.from_columns(R { name: [\"a\", \"b\"], id: [0] }))",
            "column 'name' has length 2, but column 'id' has length 1",
        ),
    ] {
        let source = format!(
            r#"struct R {{ name: String, id: Int }}
fn main() effects {{ Console }} {{
  let mut xs = Soa.from_array([R {{ name: "abc", id: 1 }}])
  defer {{ println(xs) }}
  {statement}
}}
"#
        );
        compare(
            &source,
            Some("Soa[R { id: 1, name: \"abc\" }]\n"),
            Some(message),
        );
    }
}

#[test]
fn indices_are_evaluated_once_before_the_rhs() {
    compare(
        r#"struct R { x: Int, y: Int }
fn mark(n: Int) -> Int effects { Console } { print(n); n }
fn main() effects { Console } {
  let mut xs = Soa.from_columns(R { y: [mark(2)], x: [mark(1)] })
  let before = xs
  xs[mark(0)].x += mark(4)
  println((before, xs))
  xs[mark(1)] = R { x: mark(8), y: mark(9) }
}
"#,
        Some("2104(Soa[R { x: 1, y: 2 }], Soa[R { x: 5, y: 2 }])\n1"),
        Some("index 1 out of bounds for length 1"),
    );
    compare(
        r#"struct Empty {}
fn main() effects { Console } {
  let xs = Soa.new[Empty]()
  println(xs[0])
}
"#,
        Some(""),
        Some("index 0 out of bounds for length 0"),
    );
}

#[test]
fn row_set_and_slice_are_not_methods() {
    let tmp = tempfile::tempdir().unwrap();
    for method in ["set(0, P { x: 1 })", "slice(0, 1)"] {
        let source = format!(
            "struct P {{ x: Int }} fn main() {{ let xs: Soa[P] = Soa.new(); let y = xs.{method} }}"
        );
        fs::write(tmp.path().join("main.shiki"), source).unwrap();
        for seed in [true, false] {
            let out = cli(tmp.path(), seed)
                .args(["check", "main.shiki"])
                .output()
                .unwrap();
            assert!(
                !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("SHK-T001"),
                "{out:?}"
            );
        }
    }
}

#[test]
fn main_errors_show_logical_rows_and_preserve_the_variant() {
    for (ty, body, expected) in [
        ("Soa[P]", "return Err(xs)", r#"Soa[P { s: "a", x: 1 }]"#),
        ("Problem", "Err(Bad(xs))", r#"Bad(Soa[P { s: "a", x: 1 }])"#),
    ] {
        let src = format!(
            r#"struct P {{ x: Int, s: String }}
enum Problem {{ Bad(Soa[P]), Other }}
fn main() -> Result[Unit, {ty}] effects {{ Console }} {{
  let xs = Soa.from_array([P {{ x: 1, s: "a" }}])
  defer {{ println("cleanup") }}
  {body}
}}
"#
        );
        compare_routes(&src, Some("cleanup\n"), Some(("SHK-R011", expected)));
    }
    compare_routes(
        "struct P { x: Int } fn main() -> Result[Unit, Soa[P]] { Ok(()) }",
        Some(""),
        None,
    );
}

#[test]
fn recursive_rows_and_deques() {
    compare_routes(
        r#"struct Tree { v: Int, kids: Soa[Tree] }
enum J { Num(Int), Rows(Soa[Row]) }
struct Row { val: J }
fn main() effects { Console } {
  let leaf = Tree { v: 0, kids: Soa.new() }
  let parent = Tree { v: 1, kids: Soa.from_array([leaf]) }
  println(parent)
  println(Soa.from_array([parent]))
  let x = Rows(Soa.from_array([Row { val: Num(1) }]))
  println(Rows(Soa.from_array([Row { val: x }])))
}
"#,
        None,
        None,
    );
    compare_routes(
        r#"struct P { x: Int }
fn main() effects { Console } {
  println(Deque.new().push_back(Soa.from_array([P { x: 3 }])))
}
"#,
        Some("Deque[Soa[P { x: 3 }]]\n"),
        None,
    );
}

#[test]
fn nominal_soa_shadows_the_layout() {
    for src in [
        "enum Soa[T] { One(T), Two } struct P { x: Int } fn main() effects { Console } { println(One(P { x: 3 })) }",
        "struct Soa[T] { x: T } fn main() effects { Console } { let mut a = Soa { x: 3 }; a.x += 1; println(a.x) }",
        "struct Soa { x: Int } fn main() effects { Console } { let mut a = Soa { x: 3 }; a.x += 1; println(a) }",
    ] {
        compare_routes(src, None, None);
    }
}

#[test]
fn opaque_handles_do_not_format_their_contents_on_unwrap() {
    compare_routes(
        r#"struct P { x: Int }
async fn main() effects { Async, Console } {
  let xs = Soa.from_array([P { x: 1 }])
  let c = (await Channel.new[Soa[P]](2)).unwrap()
  let m = (await Mutex.new(xs)).unwrap()
  let prev = (await Mutex.with(m, fn(p: Soa[P]) { (p.push(P { x: 2 }), p) })).unwrap()
  (await Channel.send(c, prev)).unwrap()
  println((await Channel.recv(c)).unwrap())
  println((await Mutex.with(m, fn(p: Soa[P]) { (p, p) })).unwrap())
}
"#,
        None,
        None,
    );
}

#[test]
fn a_columnar_field_does_not_derive_hash() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("main.shiki"),
        "@derive(Eq) struct P { x: Int }\n@derive(Eq, Hash) struct B { a: Soa[P] }\nfn main() {}",
    )
    .unwrap();
    for seed in [true, false] {
        let out = cli(tmp.path(), seed)
            .args(["check", "main.shiki"])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && err.contains("SHK-T007")
                && err.contains("cannot derive Hash for B")
                && err.contains("Soa[P]"),
            "{err}"
        );
    }
}
