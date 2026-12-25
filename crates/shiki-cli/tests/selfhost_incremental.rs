//! Exercise the real compiler host, including the absence of an in-process
//! cache between invocations. CI may reuse the verified seed or run Stage 2.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::OnceLock,
};

fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let tmp = tempfile::tempdir().unwrap();
            let stage = if let Some(exe) = std::env::var_os("SHIKI_TEST_STAGE2") {
                fs::canonicalize(exe).unwrap()
            } else {
                let path = tmp.path().join("stage1.exe");
                stage1::build(&path);
                path
            };
            (tmp, stage)
        })
        .1
}

const MAIN: &str =
    "import dep\nfn main() effects { Console } { let n: Int = dep.answer(); println(n) }\n";
const DEP: &str =
    "module dep\nfn private_value() -> Int { 7 }\npub fn answer() -> Int { private_value() }\n";

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), MAIN).unwrap();
    fs::write(dir.path().join("dep.shiki"), DEP).unwrap();
    dir
}

fn cmd(dir: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(compiler());
    c.current_dir(dir)
        .args(args)
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env_remove("SHIKI_NO_CACHE")
        .env_remove("SHIKI_STAGE2_HANDOFF")
        .env_remove("SHIKI_PIPELINE")
        .env("SHIKI_CACHE_TRACE", "1");
    c
}

fn ok(output: Output) -> String {
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    stderr
}

fn trace(dir: &Path, args: &[&str]) -> String {
    ok(cmd(dir, args).output().unwrap())
}

#[test]
fn cold_warm_body_edit_and_revert() {
    for (target, file) in [
        ("native", "app.exe"),
        ("wasm", "app.wasm"),
        ("js", "app.mjs"),
    ] {
        let tmp = fixture();
        let dir = tmp.path();
        let args = ["build", "main.shiki", "--target", target, "-o", file];
        let bytes = || fs::read(dir.join(file)).unwrap();
        let run = || Command::new(dir.join(file)).output().unwrap().stdout;
        ok(cmd(dir, &args).arg("--no-cache").output().unwrap());
        assert!(!dir.join("cache").exists());
        let reference = bytes();
        assert!(trace(dir, &args).contains("miss graph build"));
        assert_eq!(bytes(), reference);
        fs::remove_file(dir.join(file)).unwrap();
        assert!(trace(dir, &args).contains("hit graph build"));
        assert_eq!(bytes(), reference);
        if target == "native" {
            assert_eq!(run(), b"7\n");
        }
        // Move the public declaration as well as changing the runtime result.
        fs::write(dir.join("dep.shiki"), DEP.replace("{ 7 }", "{ 12345 }")).unwrap();
        let changes = trace(dir, &args);
        assert!(
            changes.contains("hit module @ ") && changes.contains("miss module dep "),
            "{changes}"
        );
        if target == "native" {
            assert_eq!(run(), b"12345\n");
        }
        let incremental = bytes();
        ok(cmd(dir, &args).env("SHIKI_NO_CACHE", "1").output().unwrap());
        assert_eq!(bytes(), incremental);
        fs::write(dir.join("dep.shiki"), DEP).unwrap();
        assert!(trace(dir, &args).contains("hit graph build"));
        assert_eq!(bytes(), reference);
    }
}

#[test]
fn invalidates_on_public_changes() {
    let tmp = fixture();
    let dir = tmp.path();
    let args = ["check", "main.shiki"];
    for (entry, good, bad) in [
        (
            MAIN,
            DEP,
            "module dep\nfn private_value() -> Int { 7 }\npub fn answer() -> String { \"wrong\" }\n",
        ),
        (
            "import dep\nfn x(p: dep.Point) -> Int { p.x }\nfn main() {}\n",
            "module dep\npub struct Point { pub x: Int }\n",
            "module dep\npub struct Point { pub x: String }\n",
        ),
        (
            "import dep\nfn main() { let n: Int = dep.N }\n",
            "module dep\npub const N: Int = 7\n",
            "module dep\npub const N: String = \"bad\"\n",
        ),
    ] {
        fs::write(dir.join("main.shiki"), entry).unwrap();
        fs::write(dir.join("dep.shiki"), good).unwrap();
        trace(dir, &args);
        assert!(trace(dir, &args).contains("hit graph check"));
        if good.contains("const") {
            fs::write(dir.join("dep.shiki"), good.replace('7', "8")).unwrap();
            assert!(trace(dir, &args).contains("miss module @ "));
        }
        fs::write(dir.join("dep.shiki"), bad).unwrap();
        let output = cmd(dir, &args).output().unwrap();
        let errors = String::from_utf8(output.stderr).unwrap();
        assert!(
            !output.status.success()
                && errors.contains("SHK-T001")
                && errors.contains("miss module @ "),
            "{errors}"
        );
    }
}

#[test]
fn concurrent_writers_and_corruption() {
    let tmp = fixture();
    let dir = tmp.path();
    let check = ["check", "main.shiki"];
    let build = |file| {
        cmd(
            dir,
            &["build", "main.shiki", "--target", "native", "-o", file],
        )
    };
    let children = [
        cmd(dir, &check),
        build("one.exe"),
        cmd(dir, &check),
        build("two.exe"),
    ]
    .map(|mut c| c.stderr(Stdio::piped()).spawn().unwrap());
    for child in children {
        ok(child.wait_with_output().unwrap());
    }
    assert_eq!(
        fs::read(dir.join("one.exe")).unwrap(),
        fs::read(dir.join("two.exe")).unwrap()
    );
    assert!(trace(dir, &check).contains("hit graph check"));
    for entry in fs::read_dir(dir.join("cache/stage2-v1")).unwrap() {
        fs::write(entry.unwrap().path(), b"torn").unwrap();
    }
    assert!(trace(dir, &check).contains("miss graph check"));
    assert!(trace(dir, &check).contains("hit graph check"));
    let blocked = dir.join("file");
    fs::write(&blocked, b"keep").unwrap();
    ok(cmd(dir, &check)
        .env("SHIKI_CACHE_DIR", &blocked)
        .output()
        .unwrap());
    assert_eq!(fs::read(blocked).unwrap(), b"keep");
}

#[test]
fn capture_matches_public_dumps() {
    let tmp = fixture();
    let dir = tmp.path();
    // Exercise both the effect and the compiler-owned parallel call through
    // the binary bridge, including a capture of a scalar computed by the caller.
    fs::write(
        dir.join("main.shiki"),
        "import dep\nfn main() effects { Console } { let n = dep.answer(); let ys = [1, 2].par_map(fn(x) { x + n }); let _ = dbg!(ys); println(n) }\n",
    )
    .unwrap();
    fs::write(dir.join("dep.shiki"),"module dep\npub fn answer() -> Int { let s = \"式🙂\\0\"; let a = -9223372036854775808; let b = 1.25; let c = '🙂'; 7 }\n").unwrap();
    trace(
        dir,
        &[
            "build",
            "main.shiki",
            "--save-temps",
            "saved",
            "-o",
            "app.exe",
        ],
    );
    assert!(!dir.join("cache/stage2-v1").exists());
    let dump = |mode| {
        let out = cmd(dir, &["build", "main.shiki", "--emit", mode])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        out.stdout
    };
    let json = |data: &[u8]| serde_json::from_slice::<serde_json::Value>(data).unwrap();
    assert_eq!(
        json(&dump("core-json")),
        json(&fs::read(dir.join("saved/core.json")).unwrap())
    );
    let core = dump("core");
    assert_eq!(core, fs::read(dir.join("saved/core.txt")).unwrap());
    let text = String::from_utf8(core).unwrap();
    assert!(text.contains("$dbg") && text.contains("<prelude>::array_par_map"));
    let source = fs::read_to_string(dir.join("saved/runtime.c")).unwrap();
    assert!(source.starts_with("#define SHIKI_PARALLEL 1\n"));
}

#[test]
fn runs_and_tests_always_execute_current_bodies() {
    let tmp = fixture();
    let dir = tmp.path();
    let run = || {
        let output = cmd(dir, &["run", "main.shiki", "--target", "native"])
            .output()
            .unwrap();
        let stdout = output.stdout.clone();
        (ok(output), stdout)
    };
    assert_eq!(run().1, b"7\n");
    let (log, stdout) = run();
    assert!(log.contains("hit graph run"));
    assert_eq!(stdout, b"7\n");
    fs::write(dir.join("dep.shiki"), DEP.replace("{ 7 }", "{ 8 }")).unwrap();
    let (log, stdout) = run();
    assert!(log.contains("hit module @ "));
    assert_eq!(stdout, b"8\n");
    fs::write(
        dir.join("main.shiki"),
        "import dep\n@test fn answer() { assert dep.answer() == 8 }\n",
    )
    .unwrap();
    let test = ["test", "main.shiki"];
    trace(dir, &test);
    assert!(trace(dir, &test).contains("hit module @ "));
    fs::write(dir.join("dep.shiki"), DEP).unwrap();
    let result = cmd(dir, &test).output().unwrap();
    assert!(!result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("hit module @ "));
}

#[test]
fn transitive_generic_body_and_pipeline_invalidate_the_context() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::write(
        dir.join("dep.shiki"),
        "module dep\nimport leaf\npub fn answer() -> Int { leaf.identity(7) }\n",
    )
    .unwrap();
    let leaf = dir.join("leaf.shiki");
    let generic = "module leaf\npub fn identity[T](x: T) -> T { x }\n";
    fs::write(&leaf, generic).unwrap();
    let args = ["check", "main.shiki"];
    trace(dir, &args);
    assert!(trace(dir, &args).contains("hit graph check"));
    fs::write(
        &leaf,
        generic.replace("{ x }", "{ let result = x; result }"),
    )
    .unwrap();
    let log = trace(dir, &args);
    for name in ["@", "dep", "leaf"] {
        assert!(log.contains(&format!("miss module {name} ")), "{log}");
    }
    let log = ok(cmd(dir, &args)
        .env("SHIKI_PIPELINE", "core")
        .output()
        .unwrap());
    assert!(log.contains("miss graph check"), "{log}");
}

#[test]
fn default_arguments_and_unused_traces_survive_partial_rechecks() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        "import dep\nfn main() effects { Console } { let x = dep.answer(); let _ = dbg!(x); println(x) }\n",
    )
    .unwrap();
    let run = |disabled: bool, value: i32| {
        let mut c = cmd(dir, &["run", "main.shiki", "--target", "native"]);
        if disabled {
            c.arg("--no-dbg");
        }
        let out = c.output().unwrap();
        assert_eq!(out.stdout, format!("{value}\n").as_bytes(), "{out:?}");
        let log = ok(out);
        assert_eq!(log.contains(&format!("x = {value}\n")), !disabled, "{log}");
        log
    };
    for (default, body, value) in [(7, "x", 7), (7, "x + 1", 8), (9, "x + 1", 10)] {
        fs::write(
            dir.join("dep.shiki"),
            format!("module dep\npub fn answer(x: Int = {default}) -> Int {{ {body} }}\n"),
        )
        .unwrap();
        assert!(run(false, value).contains("miss graph run"));
        assert!(run(false, value).contains("hit graph run"));
        assert!(run(true, value).contains("miss graph run"));
        assert!(run(true, value).contains("hit graph run"));
    }
}

#[test]
fn cached_imports_preserve_generator_handoff() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::write(
        dir.join("dep.shiki"),
        "module dep\npub fn answer() -> Int { 7 }\npub generator fn values() -> Iterator[Int] { yield 7 }\n",
    )
    .unwrap();
    for pass in ["miss", "hit"] {
        let marker = dir.join(pass);
        let log = ok(cmd(dir, &["check", "main.shiki"])
            .env("SHIKI_STAGE2_HANDOFF", &marker)
            .output()
            .unwrap());
        assert!(marker.is_file(), "{log}");
        assert!(log.contains(&format!("{pass} imports dep ")), "{log}");
    }
}

#[test]
fn transitive_macro_body_edit_rebuilds_native_core() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let lib = "module leaf\nmacro helper(x: Int) -> Int { x + 1 }\n\
               pub macro inc(x: Int) -> Int { let y = helper!(x); y }\n\
               pub fn local() -> Int { inc!(1) }\n";
    fs::write(dir.join("leaf.shiki"), lib).unwrap();
    fs::write(
        dir.join("middle.shiki"),
        "module middle\nimport leaf as a\n\
        pub macro inc(x: Int) -> Int { a.inc!(x) + 10 }\n\
        pub fn local() -> Int { a.local() }\n",
    )
    .unwrap();
    fs::write(
        dir.join("other.shiki"),
        "module other\npub macro inc(x: Int) -> Int { x * 2 }\n",
    )
    .unwrap();
    fs::write(
        dir.join("main.shiki"),
        r#"import middle as m
import middle.{inc}
import other as a
macro helper(x: Int) -> Int { 0 }
fn trace(x: Int) -> Int effects { Console } { println(x); x }
fn main() effects { Console } {
  let y = 3
  println(m.local())
  println(m.inc!(trace(y)))
  println(inc!(a.inc!(y)))
  println(comptime { m.inc!(2) })
  println(y)
}
"#,
    )
    .unwrap();
    let args = [
        "build",
        "main.shiki",
        "--target",
        "native",
        "--pipeline",
        "core",
        "-o",
        "app.exe",
    ];
    let exe = dir.join("app.exe");
    let build = |expected: &[u8], hit: bool| {
        let route = dir.join("route.jsonl");
        let _ = fs::remove_file(&route);
        let log = ok(cmd(dir, &args)
            .env("SHIKI_PIPELINE_TRACE", &route)
            .output()
            .unwrap());
        let row: serde_json::Value = serde_json::from_slice(&fs::read(route).unwrap()).unwrap();
        assert_eq!(row["frontend"], "stage2");
        assert_eq!(row["actualRoute"], "core");
        assert!(
            log.contains(if hit {
                "hit graph build"
            } else {
                "miss graph build"
            }),
            "{log}"
        );
        if !hit {
            for name in ["@", "middle", "leaf"] {
                assert!(log.contains(&format!("miss module {name} ")), "{log}");
            }
        }
        let output = Command::new(&exe).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, expected);
        fs::remove_file(&exe).unwrap();
    };
    for warm in [false, true] {
        build(b"2\n3\n14\n17\n13\n3\n", warm);
    }
    fs::write(dir.join("leaf.shiki"), lib.replace("x + 1", "x + 2")).unwrap();
    for warm in [false, true] {
        build(b"3\n3\n15\n18\n14\n3\n", warm);
    }
}
