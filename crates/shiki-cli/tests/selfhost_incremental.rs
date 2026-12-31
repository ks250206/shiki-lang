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
fn imported_unit_signatures_keep_private_body_and_unit_checks() {
    let tmp = fixture();
    let dir = tmp.path();
    let dep = dir.join("dep.shiki");
    let valid = "module dep
@derive(Eq)
pub struct S { a: Int }
pub fn answer() -> Int { 7 }
fn unused(q: Quantity[F64, One]) -> F64 { q.to(One) }
";
    let args = ["check", "main.shiki"];
    fs::write(&dep, valid).unwrap();
    trace(dir, &args);
    trace(dir, &args);
    for (source, code) in [
        (valid.replace("q.to(One)", "true"), "SHK-T001"),
        (valid.replace("One", "NoSuchUnit"), "SHK-T010"),
    ] {
        fs::write(&dep, source).unwrap();
        let cached = cmd(dir, &args).output().unwrap();
        let cold = cmd(dir, &args).arg("--no-cache").output().unwrap();
        for output in [cached, cold] {
            assert!(!output.status.success());
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(
                stderr.contains(code) && stderr.contains("dep.shiki:5:"),
                "{stderr}"
            );
        }
    }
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

const REPORT_MAIN: &str = "import dep\n@test fn selected() { assert dep.answer() > 0 }\n@test fn other() { assert false }\n";
const REPORT_PHASES: [&str; 10] = [
    "load",
    "parse",
    "route",
    "resolve",
    "typecheck",
    "restore",
    "key",
    "host",
    "store",
    "other",
];
const REPORT_COMMANDS: [&[&str]; 2] = [
    &["check", "main.shiki"],
    &["test", "main.shiki", "--filter", "selected"],
];

fn report(log: &str) -> serde_json::Value {
    let mut reports = log.lines().filter_map(|line| {
        let mut json: serde_json::Value = serde_json::from_str(line).ok()?;
        Some(json.get_mut("cacheReport")?.take())
    });
    let row = reports
        .next()
        .unwrap_or_else(|| panic!("missing report: {log}"));
    assert!(reports.next().is_none(), "{log}");
    assert_eq!(row["schemaVersion"], 1);
    // The phases divide the whole time. Each one loses less than a microsecond
    // to rounding, so nothing can go missing from the report.
    let time = |phase: &str| row["timings_us"][phase].as_u64().unwrap();
    let sum: u64 = REPORT_PHASES.iter().map(|p| time(p)).sum();
    let total = time("total");
    assert!(
        sum <= total && total - sum <= REPORT_PHASES.len() as u64,
        "{row}"
    );
    assert_eq!(
        row["timings_us"].as_object().unwrap().len(),
        REPORT_PHASES.len() + 1
    );
    for stage in ["import", "graph", "module", "adapted"] {
        for outcome in [
            "hit",
            "miss",
            "not_queried",
            "store_skipped",
            "restore_failed",
        ] {
            assert!(row[stage][outcome].is_u64(), "{row}");
        }
    }
    row
}

fn reported(dir: &Path, args: &[&str]) -> serde_json::Value {
    let log = ok(cmd(dir, args).arg("--cache-report=json").output().unwrap());
    report(&log)
}

#[test]
fn cache_report_distinguishes_lookups_from_skips_and_recovers() {
    for args in REPORT_COMMANDS {
        let tmp = fixture();
        let dir = tmp.path();
        fs::write(dir.join("main.shiki"), REPORT_MAIN).unwrap();
        let check = args[0] == "check";
        let disabled = report(&ok(cmd(dir, args)
            .args(["--cache-report=json", "--no-cache"])
            .output()
            .unwrap()));
        assert_eq!(disabled["full_check"]["no_cache"], 1);
        assert_eq!(disabled["import"]["reasons"]["not_queried"]["no_cache"], 2);
        assert_eq!(disabled["module"]["not_queried"], 2);
        assert_eq!(disabled["timings_us"]["restore"], 0);
        assert!(!dir.join("cache").exists());

        let cold = reported(dir, args);
        assert_eq!(cold["command"], args[0]);
        assert_eq!(cold["import"]["miss"], 2);
        assert_eq!(cold["module"]["reasons"]["miss"]["unknown"], 2);
        assert_eq!(cold["graph"]["miss"], usize::from(check));
        let plain = trace(dir, args);
        assert!(!plain.contains("cacheReport") && !plain.contains("cache report"));
        let warm_log = ok(cmd(dir, args).arg("--cache-report=json").output().unwrap());
        let traces = |log: &str| {
            log.lines()
                .filter(|s| s.starts_with("shiki cache "))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(traces(&warm_log), traces(&plain));
        let warm = report(&warm_log);
        assert_eq!(warm["import"]["hit"], 2);
        if check {
            assert_eq!(warm["graph"]["hit"], 1);
            assert_eq!(warm["module"]["reasons"]["not_queried"]["graph_hit"], 2);
            assert_eq!(warm["adapted"]["reasons"]["not_queried"]["graph_hit"], 1);
            assert_eq!(warm["timings_us"]["typecheck"], 0);
        } else {
            assert_eq!(warm["graph"]["reasons"]["not_queried"]["test"], 1);
            assert_eq!(warm["adapted"]["not_queried"], 0);
            assert_eq!(warm["module"]["hit"], 2);
            assert!(warm_log.contains("1 test(s) passed"), "{warm_log}");
        }
        let human = ok(cmd(dir, args)
            .env_remove("SHIKI_CACHE_TRACE")
            .arg("--cache-report")
            .output()
            .unwrap());
        assert!(
            human.contains("shiki cache report") && human.contains("wall time"),
            "{human}"
        );

        let body = DEP.replace("{ 7 }", "{ 123 }");
        fs::write(dir.join("dep.shiki"), &body).unwrap();
        let edit = reported(dir, args);
        assert_eq!(edit["import"]["hit"], 1);
        assert_eq!(edit["module"]["hit"], 1);
        assert_eq!(edit["module"]["miss"], 1);
        fs::write(dir.join("dep.shiki"), body + "pub const N: Int = 1\n").unwrap();
        let public = reported(dir, args);
        assert_eq!(public["module"]["miss"], 2);
        assert_eq!(public["module"]["hit"], 0);

        for entry in fs::read_dir(dir.join("cache/stage2-v1")).unwrap() {
            fs::write(entry.unwrap().path(), b"torn").unwrap();
        }
        let corrupt = reported(dir, args);
        assert_eq!(corrupt["import"]["restore_failed"], 2);
        assert_eq!(corrupt["graph"]["restore_failed"], usize::from(check));
        assert_eq!(
            corrupt["module"]["reasons"]["restore_failed"]["truncated"],
            2
        );
        assert_eq!(corrupt["module"]["miss"], 0);
        let recovered = reported(dir, args);
        assert_eq!(recovered["import"]["hit"], 2);
        assert_eq!(recovered["module"]["hit"], if check { 0 } else { 2 });
        assert_eq!(recovered["graph"]["hit"], usize::from(check));
    }
}

#[test]
fn cache_report_preserves_diagnostics_test_json_and_exit_codes() {
    for args in REPORT_COMMANDS {
        let tmp = fixture();
        let dir = tmp.path();
        let file = dir.join(".shiki/cache-report.json");
        let run = |flags: &[&str]| {
            cmd(dir, args)
                .env_remove("SHIKI_CACHE_TRACE")
                .args(["--format", "json"])
                .args(flags)
                .output()
                .unwrap()
        };
        for source in [REPORT_MAIN, "fn broken() -> Int { false }\n"] {
            fs::write(dir.join("main.shiki"), source).unwrap();
            let plain = run(&[]);
            assert!(!file.exists());
            assert_eq!(plain.status.success(), source == REPORT_MAIN, "{plain:?}");
            for flag in ["--cache-report", "--cache-report=json"] {
                let out = run(&[flag]);
                assert_eq!(out.status.code(), plain.status.code());
                if args[0] == "test" && out.status.success() {
                    for stdout in [&out.stdout, &plain.stdout] {
                        let json: serde_json::Value = serde_json::from_slice(stdout).unwrap();
                        assert_eq!(json["passed"], 1);
                        assert_eq!(json["tests"][0]["name"], "selected");
                    }
                } else {
                    assert_eq!(out.stdout, plain.stdout);
                    assert_eq!(out.stderr, plain.stderr);
                    if !out.status.success() {
                        let json: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
                        assert_eq!(json["code"], "SHK-T001");
                    }
                }
                let row = report(&fs::read_to_string(&file).unwrap());
                assert_eq!(row["command"], args[0]);
                fs::remove_file(&file).unwrap();
            }
        }
    }
}

#[test]
fn cache_report_reuses_specialized_tables_and_checks_borrows() {
    let tmp = fixture();
    let dir = tmp.path();
    let args = REPORT_COMMANDS[0];
    for source in [
        "@no_alloc\nfn main() {}\n",
        "fn n(local s: StrView) -> Int { s.len() }\nfn main() {}\n",
    ] {
        fs::write(dir.join("main.shiki"), source).unwrap();
        let row = reported(dir, args);
        assert_eq!(row["full_check"], serde_json::json!({}), "{row}");
        assert_eq!(row["module"]["miss"], 1);
        assert_eq!(row["module"]["store_skipped"], 0);
        fs::write(
            dir.join("main.shiki"),
            format!("{source}@test fn selected() {{}}\n"),
        )
        .unwrap();
        reported(dir, REPORT_COMMANDS[1]);
        assert_eq!(reported(dir, REPORT_COMMANDS[1])["module"]["hit"], 1);
    }
    fs::write(dir.join("main.shiki"), MAIN).unwrap();
    fs::write(
        dir.join("dep.shiki"),
        "module dep\npub fn answer(x: Int = 7) -> Int { x }\n",
    )
    .unwrap();
    let row = reported(dir, args);
    assert_eq!(row["module"]["store_skipped"], 0, "{row}");
    assert_eq!(row["module"]["miss"], 2);
    let replay = reported(dir, args);
    assert_eq!(replay["graph"]["reasons"]["hit"]["host_replay"], 1);
    assert_eq!(replay["module"]["reasons"]["not_queried"]["graph_hit"], 2);
    assert_eq!(replay["timings_us"]["typecheck"], 0);
    // Without the entry for the whole check, both passes use their tables.
    fs::remove_file(hit_entry(dir, &trace(dir, args), "graph check")).unwrap();
    let replay = reported(dir, args);
    assert_eq!(replay["module"]["hit"], 2);
    assert_eq!(replay["adapted"]["hit"], 2);
    assert_eq!(replay["adapted"]["not_queried"], 0);
    assert_eq!(replay["module"]["miss"], 0);

    for (why, source) in [
        (
            "pattern_types",
            "fn f(v: U8) -> Int { match v { 0 => 1, _ => 2 } }",
        ),
        (
            "coercions",
            "trait Base { fn base(self: Self) -> Int }\ntrait Sub: Base { fn sub(self: Self) -> Int }\nfn up(s: dyn Sub) -> dyn Base { s }",
        ),
        (
            "type_arguments",
            "fn id[T](x: T) -> T { x }\nfn f() -> Int { let g = id[Int]; g(1) }",
        ),
        (
            "instances",
            "trait T[A] { fn f(self: Self) -> Int { 0 } }\nstruct M { n: Int }\nimpl T[Int] for M {}",
        ),
        (
            "reread",
            "affine struct Tok { n: Int }\naffine struct Box[T] { x: T }\nimpl[T] Box[T] { fn get(self: Self) -> T { self.x } }\nfn f(b: Box[Tok]) -> Tok { b.get() }",
        ),
    ] {
        fs::write(
            dir.join("main.shiki"),
            format!("{source}\nfn main() {{}}\n"),
        )
        .unwrap();
        let row = reported(dir, args);
        if why == "reread" {
            assert_eq!(row["module"]["reasons"]["store_skipped"][why], 1, "{row}");
        } else {
            assert_eq!(row["module"]["store_skipped"], 0, "{why}: {row}");
            fs::write(
                dir.join("main.shiki"),
                format!("{source}\n@test fn selected() {{}}\n"),
            )
            .unwrap();
            reported(dir, REPORT_COMMANDS[1]);
            let replay = reported(dir, REPORT_COMMANDS[1]);
            assert_eq!(replay["module"]["hit"], 1, "{why}: {replay}");
        }
    }
}

fn cache_entry(dir: &Path, trace: &str, kind: &str) -> PathBuf {
    entry_of(dir, trace, &format!("miss {kind}"))
}

fn hit_entry(dir: &Path, trace: &str, kind: &str) -> PathBuf {
    entry_of(dir, trace, &format!("hit {kind}"))
}

fn entry_of(dir: &Path, trace: &str, event: &str) -> PathBuf {
    let prefix = format!("shiki cache {event} ");
    let key = trace.lines().find_map(|s| s.strip_prefix(&prefix)).unwrap();
    dir.join("cache/stage2-v1").join(key)
}

fn replace_payload(path: &Path, data: &str) {
    use sha2::{Digest, Sha256};
    let key = path.file_name().unwrap().to_str().unwrap();
    let mut checksum = Sha256::new();
    for field in [key, data] {
        checksum.update((field.len() as u64).to_le_bytes());
        checksum.update(field.as_bytes());
    }
    let mut bytes = checksum.finalize().to_vec();
    bytes.extend_from_slice(data.as_bytes());
    fs::write(path, bytes).unwrap();
}

#[test]
fn cache_report_rejects_invalid_payloads_after_a_valid_checksum() {
    let tmp = fixture();
    let dir = tmp.path();
    let args = REPORT_COMMANDS[0];
    let log = trace(dir, args);
    let graph = cache_entry(dir, &log, "graph check");
    replace_payload(&graph, "obsolete");
    // Validation must also run without a report, after the raw read trace.
    let plain = trace(dir, args);
    assert!(
        plain.contains("hit graph check") && plain.contains("hit module @ "),
        "{plain}"
    );
    assert_eq!(&fs::read(&graph).unwrap()[32..], b"ok");
    for (kind, data) in [
        ("graph check", "obsolete"),
        ("imports dep", "v1"),
        ("module dep", "shk-tbl-v6\0"),
        ("module @", "shk-tbl-v7\0bad"),
    ] {
        replace_payload(&cache_entry(dir, &log, kind), data);
    }
    let row = reported(dir, args);
    for stage in ["graph", "import", "module"] {
        assert_eq!(
            row[stage]["reasons"]["restore_failed"]["schema"], 1,
            "{row}"
        );
    }
    assert_eq!(row["module"]["reasons"]["restore_failed"]["decode"], 1);
    assert_eq!(row["module"]["hit"], 0);
    assert_eq!(row["full_check"], serde_json::json!({}));
    fs::remove_file(graph).unwrap();
    assert_eq!(reported(dir, args)["module"]["hit"], 2);
}

#[test]
fn cache_report_follows_the_external_frontend_and_failing_test_exit() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::write(dir.join("main.shiki"), REPORT_MAIN).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir)
            .env("SHIKI_STAGE2_BIN", compiler())
            .env("SHIKI_CACHE_DIR", dir.join("cache"))
            .env("SHIKI_TEST_CACHE", dir.join("tests-cache"))
            .env_remove("SHIKI_NO_CACHE")
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_CACHE_TRACE")
            .args(args)
            .output()
            .unwrap()
    };
    for args in REPORT_COMMANDS {
        let out = run(&[args, &["--cache-report=json"]].concat());
        let row = report(&ok(out));
        assert_eq!(row["command"], args[0]);
        assert_eq!(row["module"]["miss"], 2);
    }
    let args = ["test", "main.shiki", "--filter", "other", "--format=json"];
    let plain = run(&args);
    let out = run(&[args.as_slice(), &["--cache-report=json"]].concat());
    assert!(!plain.status.success());
    assert_eq!(out.status.code(), plain.status.code());
    for result in [plain, out] {
        let rows: Vec<serde_json::Value> =
            String::from_utf8([result.stderr, result.stdout].concat())
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0]["code"], "SHK-R003");
        assert_eq!(rows[1]["failed"], 1);
    }
    let row = report(&fs::read_to_string(dir.join(".shiki/cache-report.json")).unwrap());
    assert_eq!(row["module"]["hit"], 2);
}

#[test]
fn a_bad_table_is_repaired_without_discarding_valid_hits() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        "import a\nimport b\nimport c\nimport d\nfn main() {}\n",
    )
    .unwrap();
    for name in ["a", "b", "c", "d"] {
        fs::write(
            dir.join(format!("{name}.shiki")),
            format!("module {name}\npub fn f() -> Int {{ 1 }}\n"),
        )
        .unwrap();
    }
    let args = REPORT_COMMANDS[0];
    let log = trace(dir, args);
    let entry = |kind| cache_entry(dir, &log, kind);
    for kind in ["graph check", "module a", "module d"] {
        fs::remove_file(entry(kind)).unwrap();
    }
    replace_payload(&entry("module b"), "shk-tbl-v7\0bad");
    let row = reported(dir, args);
    let m = &row["module"];
    assert_eq!(row["full_check"], serde_json::json!({}));
    assert_eq!(m["hit"], 2);
    assert_eq!(m["miss"], 2);
    assert_eq!(m["restore_failed"], 1);
    assert_eq!(m["reasons"]["restore_failed"]["decode"], 1);
    assert_eq!(m["store_skipped"], 0);
    fs::remove_file(entry("graph check")).unwrap();
    assert_eq!(reported(dir, args)["module"]["hit"], 5);
}

#[test]
fn cache_report_explains_repeated_type_errors_and_partial_misses() {
    for args in [&["check", "."][..], &["test", ".", "--filter", "selected"]] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(
            dir.join("shiki.toml"),
            "[package]\nname = 'broken'\nversion = '0.1.0'\nedition = '2026'\n",
        )
        .unwrap();
        fs::create_dir(dir.join("src")).unwrap();
        fs::write(
            dir.join("src/lib.shiki"),
            format!("module lib\n{REPORT_MAIN}"),
        )
        .unwrap();
        let dep = dir.join("src/dep.shiki");
        // Include the synthetic directory root alongside lib and dep.
        let fail = |misses: usize| {
            let out = cmd(dir, args).arg("--cache-report=json").output().unwrap();
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            let stderr = String::from_utf8(out.stderr).unwrap();
            assert!(stderr.contains("SHK-T001"), "{stderr}");
            let row = report(&stderr);
            assert_eq!(row["module"]["miss"], misses);
            assert_eq!(row["module"]["hit"], 3 - misses);
            assert_eq!(row["module"]["store_skipped"], misses);
            assert_eq!(
                row["module"]["reasons"]["store_skipped"]["check_failed"],
                misses
            );
            if args[0] == "check" {
                assert_eq!(row["graph"]["miss"], 1);
                assert_eq!(row["graph"]["reasons"]["store_skipped"]["check_failed"], 1);
            } else {
                assert_eq!(row["graph"]["store_skipped"], 0);
            }
        };
        fs::write(&dep, DEP.replace("{ 7 }", "{ false }")).unwrap();
        fail(3);
        fail(3);
        fs::write(&dep, DEP).unwrap();
        trace(dir, args);
        fs::write(&dep, DEP.replace("{ 7 }", "{ false }")).unwrap();
        fail(1);
    }
}

#[test]
fn cache_report_help_and_unsupported_routes() {
    let tmp = fixture();
    let dir = tmp.path();
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir)
            .env("SHIKI_STAGE2_BIN", compiler())
            .env_remove("SHIKI_FRONTEND")
            .args(args)
            .output()
            .unwrap()
    };
    for action in ["check", "test", "run"] {
        let args = [action, "--help"];
        for out in [cli(&args), cmd(dir, &args).output().unwrap()] {
            assert!(out.status.success(), "{out:?}");
            assert!(String::from_utf8_lossy(&out.stdout).contains("--cache-report"));
        }
    }
    for args in [
        ["check", "main.shiki", "--cache-report=foo"],
        ["build", "main.shiki", "--cache-report"],
    ] {
        for out in [cli(&args), cmd(dir, &args).output().unwrap()] {
            assert_eq!(out.status.code(), Some(2), "{out:?}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("--cache-report"),
                "{out:?}"
            );
        }
    }
    for flags in [
        &["--watch"][..],
        &["--all"],
        &["--workspace"],
        &["-p", "app"],
        &["--package=app"],
        &["--frontend", "stage0"],
    ] {
        let args = [
            &[
                "check",
                "main.shiki",
                "--cache-report=json",
                "--format=json",
            ][..],
            flags,
        ]
        .concat();
        let out = cli(&args);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let err: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert!(
            err["message"].as_str().unwrap().contains("--cache-report"),
            "{err}"
        );
        assert!(!dir.join(".shiki/cache-report.json").exists());
    }
}

// Drop only the opt-in instrumentation. The diagnostic includes the file,
// byte spans and related locations, all of which must survive partial reuse.
fn parity(dir: &Path, args: &[&str], success: bool) -> (serde_json::Value, Output) {
    let invoke = |flag: &str| {
        cmd(dir, args)
            .env_remove("SHIKI_CACHE_TRACE")
            .env("SHIKI_TEST_CACHE", dir.join("tests-cache"))
            .arg(flag)
            .output()
            .unwrap()
    };
    let cold = invoke("--no-cache");
    let warm = invoke("--cache-report=json");
    assert_eq!(cold.status.success(), success, "{cold:?}");
    assert_eq!(warm.status.code(), cold.status.code(), "{warm:?}");
    assert_eq!(warm.stdout, cold.stdout);
    let log = String::from_utf8(warm.stderr.clone()).unwrap();
    let diagnostics: String = log
        .split_inclusive('\n')
        .filter(|line| !line.starts_with("{\"cacheReport\":"))
        .collect();
    assert_eq!(diagnostics.as_bytes(), cold.stderr, "{log}");
    (report(&log), warm)
}

const PARITY_COMMANDS: [&[&str]; 3] = [
    REPORT_COMMANDS[0],
    REPORT_COMMANDS[1],
    &["run", "main.shiki", "--target", "native"],
];

fn strict_edit(before: &str) {
    for args in PARITY_COMMANDS {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("main.shiki"), "import a\nimport b\n@test fn selected() { assert true }\nfn main() effects { Console } { println(a.f()) }\n").unwrap();
        fs::write(
            dir.join("a.shiki"),
            "module a\npub fn f() -> Int { defer { return 2 }; 1 }\n",
        )
        .unwrap();
        // Keep std.oneshot in the graph throughout. Only b mentions MustConsume.
        let b = dir.join("b.shiki");
        fs::write(&b, before).unwrap();
        let cold = reported(dir, args);
        assert_eq!(cold["module"]["store_skipped"], 0, "{cold}");
        fs::write(&b, before.replace("Oneshot", "MustConsume")).unwrap();
        let (row, out) = parity(dir, args, false);
        assert!(String::from_utf8_lossy(&out.stderr).contains("a.shiki:2:29: error[SHK-T013]"));
        assert_eq!(row["module"]["hit"], 0, "{row}");
    }
}

#[test]
fn package_key_tracks_must_consume_in_signatures() {
    strict_edit("module b\npub fn g(x: Oneshot[Int]) -> Int { x.take() }\n");
}

#[test]
fn package_key_tracks_must_consume_in_bodies() {
    strict_edit("module b\npub fn g() -> Int { Oneshot(1).take() }\n");
}

fn entry_edit(body: &str, before: &str, after: &str, error: &str) {
    for args in PARITY_COMMANDS {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(
            dir.join("a.shiki"),
            format!("module a\npub fn f() -> Int {{ {body} }}\n"),
        )
        .unwrap();
        let main = dir.join("main.shiki");
        let source = |decls: &str| {
            format!(
                "import a\n{decls}@test fn selected() {{ assert a.f() == 1 }}\nfn main() effects {{ Console }} {{ println(a.f()) }}\n"
            )
        };
        fs::write(&main, source(before)).unwrap();
        let cold = reported(dir, args);
        assert_eq!(cold["module"]["store_skipped"], 0, "{cold}");
        fs::write(&main, source(after)).unwrap();
        let (row, out) = parity(dir, args, false);
        let log = String::from_utf8_lossy(&out.stderr);
        assert!(log.contains("a.shiki:2:") && log.contains(error), "{log}");
        assert_eq!(row["module"]["hit"], 0, "{row}");
    }
}

#[test]
fn package_key_tracks_entry_shadowing_a_builtin() {
    entry_edit(
        "if false { panic(\"bad\") }; 1",
        "",
        "fn panic(code: Int) -> Int { code }\n",
        "SHK-T001",
    );
}

#[test]
fn package_key_tracks_entry_shadowing_format() {
    entry_edit(
        r#"format("{}", 1).len()"#,
        "",
        "fn format(code: Int) -> Int { code }\n",
        "SHK-T002",
    );
}

#[test]
fn move_declaration_errors_skip_module_lookup() {
    for args in PARITY_COMMANDS {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(
            dir.join("main.shiki"),
            "affine struct Handle { id: Int }\nstruct Box { inner: Handle }\n@test fn selected() {}\nfn main() {}\n",
        )
        .unwrap();
        let (row, out) = parity(dir, args, false);
        assert!(String::from_utf8_lossy(&out.stderr).contains("SHK-T013"));
        assert_eq!(row["module"]["reasons"]["not_queried"]["check_failed"], 1);
        assert_eq!(row["module"]["miss"], 0);
        assert_eq!(row["module"]["store_skipped"], 0);
    }
}

#[test]
fn package_key_tracks_entry_bare_name_and_ordinal() {
    // Removing foo puts bar at the ordinal previously cached by a.f.
    entry_edit(
        "foo()",
        "fn foo() -> Int { 1 }\nfn bar() -> Int { 2 }\n",
        "fn bar() -> Int { 2 }\n",
        "SHK-N001",
    );
}

#[test]
fn declaration_edits_only_invalidate_reverse_imports_and_relocate_references() {
    for args in PARITY_COMMANDS {
        let tmp = fixture();
        let dir = tmp.path();
        fs::write(dir.join("main.shiki"), "import middle\nimport side\nfn value() -> Int { middle.f() + side.f() }\n@test fn selected() { assert value() == 10 }\nfn main() effects { Console } { println(value()) }\n").unwrap();
        fs::write(
            dir.join("middle.shiki"),
            "module middle\nimport dep\npub fn f() -> Int { dep.answer() }\n",
        )
        .unwrap();
        fs::write(
            dir.join("side.shiki"),
            "module side\nimport leaf\npub fn f() -> Int { leaf.f() }\n",
        )
        .unwrap();
        fs::write(
            dir.join("leaf.shiki"),
            "module leaf\npub fn f() -> Int { 3 }\n",
        )
        .unwrap();
        assert_eq!(reported(dir, args)["module"]["miss"], 5);
        // This also shifts the old graph-wide ordinal of leaf.f.
        fs::write(dir.join("dep.shiki"), format!("{DEP}pub fn extra() {{}}\n")).unwrap();
        let (row, _) = parity(dir, args, true);
        assert_eq!(row["module"]["hit"], 2, "{row}");
        assert_eq!(row["module"]["miss"], 3);
        fs::write(
            dir.join("dep.shiki"),
            "module dep\npub fn answer() -> String { \"bad\" }\n",
        )
        .unwrap();
        let (row, _) = parity(dir, args, false);
        assert_eq!(row["module"]["hit"], 2, "{row}");
    }
}

#[test]
fn transitive_allocations_and_borrow_escapes_are_revalidated_on_hits() {
    for args in REPORT_COMMANDS {
        let tmp = fixture();
        let dir = tmp.path();
        fs::write(dir.join("main.shiki"), "import mid\n@no_alloc\nfn top() -> Int { mid.answer() }\n@test fn selected() { assert top() == 7 }\n").unwrap();
        fs::write(
            dir.join("mid.shiki"),
            "module mid\nimport dep\npub fn answer() -> Int { dep.answer() }\n",
        )
        .unwrap();
        let source = format!(
            "{DEP}fn keep(v: StrView) -> Int {{ v.len() }}\nfn width(local v: StrView) -> Int {{ v.len() }}\n"
        );
        fs::write(dir.join("dep.shiki"), &source).unwrap();
        reported(dir, args);
        for (body, code) in [
            (
                source.replace("{ 7 }", "{ let _ = 7.to_string(); 7 }"),
                "SHK-T014",
            ),
            (
                source.replace(
                    "local v: StrView) -> Int { v.len()",
                    "local v: StrView) -> Int { keep(v)",
                ),
                "SHK-T016",
            ),
        ] {
            fs::write(dir.join("dep.shiki"), body).unwrap();
            let (row, result) = parity(dir, args, false);
            assert!(
                String::from_utf8_lossy(&result.stderr).contains(code),
                "{result:?}"
            );
            assert_eq!(row["module"]["hit"], 2, "{row}");
            assert_eq!(row["module"]["miss"], 1);
        }
    }
}

#[test]
fn global_impl_changes_recheck_a_caller_that_does_not_import_the_provider() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        "import side\nimport provider\n@test fn selected() { assert side.answer() == 7 }\n",
    )
    .unwrap();
    fs::write(
        dir.join("model.shiki"),
        "module model\npub struct N { pub n: Int }\n",
    )
    .unwrap();
    fs::write(
        dir.join("side.shiki"),
        "module side\nimport model\npub fn answer() -> Int { let n = model.N { n: 7 }; n.tag() }\n",
    )
    .unwrap();
    let args = REPORT_COMMANDS[1];
    let provider = dir.join("provider.shiki");
    let defs = "module provider\nimport model\npub trait Tag { fn tag(self: Self) -> Int }\n";
    let implementation = "impl Tag for model.N { fn tag(self: Self) -> Int { self.n } }\n";
    fs::write(&provider, format!("{defs}{implementation}")).unwrap();
    assert_eq!(reported(dir, args)["module"]["miss"], 4);
    assert_eq!(reported(dir, args)["module"]["hit"], 4);
    fs::write(
        &provider,
        format!("{defs}{}", implementation.replace("self.n", "self.n + 1")),
    )
    .unwrap();
    let (row, _) = parity(dir, args, false);
    assert_eq!(row["module"]["miss"], 4, "{row}");
    fs::write(&provider, defs).unwrap();
    let (row, _) = parity(dir, args, false);
    assert_eq!(row["module"]["miss"], 4, "{row}");
    fs::write(&provider, format!("{defs}{implementation}{implementation}")).unwrap();
    parity(dir, args, false);
}

#[test]
fn template_and_private_helper_changes_invalidate_non_importers() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::write(
        dir.join("side.shiki"),
        DEP.replace("module dep", "module side"),
    )
    .unwrap();
    fs::write(dir.join("main.shiki"), "import dep.{Tag, inc}\nimport side\n@derive(Tag) struct N {}\nfn main() effects { Console } { let n = N {}; println(inc!(n.tag())) }\n").unwrap();
    let source = r#"module dep
pub trait Tag { fn tag(self: Self) -> Int }
fn seed() -> Int { 2 }
pub derive Tag for T { fn tag(self: T) -> Int { seed() } }
macro helper(x: Int) -> Int { x + 1 }
pub macro inc(x: Int) -> Int { helper!(x) }
"#;
    for (text, expected) in [
        (source.to_owned(), "3\n"),
        (source.replace("{ 2 }", "{ 4 }"), "5\n"),
        (source.replace("{ seed() }", "{ seed() + 2 }"), "5\n"),
        (source.replace("x + 1", "x + 6"), "8\n"),
        (source.replace("helper!(x)", "helper!(x) + 4"), "7\n"),
    ] {
        fs::write(dir.join("dep.shiki"), text).unwrap();
        let (row, out) = parity(dir, &["run", "main.shiki", "--target", "native"], true);
        assert_eq!(out.stdout, expected.as_bytes());
        assert_eq!(row["module"]["miss"], 3, "{row}");
    }
}

#[test]
fn restored_call_plans_and_type_arguments_execute_current_bodies() {
    let run = &["run", "main.shiki", "--target", "native"][..];
    for args in [REPORT_COMMANDS[0], REPORT_COMMANDS[1], run] {
        let tmp = fixture();
        let dir = tmp.path();
        let dep = r#"module dep
pub fn identity[T](v: T) -> T { v }
pub fn answer(x: Int, y: Int = 2) -> Int { x + y }
"#;
        let source = r#"import dep
trait Base { fn base(self: Self) -> Int }
trait Sub: Base { fn sub(self: Self) -> Int }
fn up(s: dyn Sub) -> dyn Base { s }
fn value() -> Int {
  let f = dep.identity[Int]
  dep.answer(x: f(3)) + dep.answer(y: 5, x: 1)
}
@test fn selected() { assert value() == 11 }
@test fn other() { assert false }
fn main() effects { Console } { println(value()) }
"#;
        fs::write(dir.join("main.shiki"), source).unwrap();
        fs::write(dir.join("dep.shiki"), dep).unwrap();
        let cold = reported(dir, args);
        assert_eq!(cold["module"]["store_skipped"], 0, "{cold}");
        let (row, _) = parity(dir, args, true);
        if args == REPORT_COMMANDS[1] {
            assert_eq!(row["module"]["hit"], 2, "{row}");
            assert_eq!(row["adapted"]["miss"], 0, "{row}");
        } else {
            assert_eq!(row["adapted"]["reasons"]["not_queried"]["graph_hit"], 1);
        }
        fs::write(dir.join("dep.shiki"), dep.replace("x + y", "x + y + 1")).unwrap();
        let (row, out) = parity(dir, args, args[0] != "test");
        assert_eq!(row["module"]["hit"], 1, "{row}");
        assert_eq!(row["module"]["miss"], 1, "{row}");
        assert!(row["adapted"]["hit"].as_u64().unwrap() >= 1, "{row}");
        if args == run {
            assert_eq!(out.stdout, b"13\n");
        }
        // A moving parameter changes the generated helper's name.
        fs::write(dir.join("dep.shiki"), format!("// shift\n{dep}")).unwrap();
        parity(dir, args, true);
        fs::write(dir.join("dep.shiki"), dep.replace("{ v }", "{ false }")).unwrap();
        let (row, _) = parity(dir, args, false);
        assert_eq!(row["module"]["miss"], 2, "{row}");
    }
}

#[test]
fn filtered_tests_still_typecheck_unselected_modules() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        format!("import outside\n{REPORT_MAIN}"),
    )
    .unwrap();
    let file = dir.join("outside.shiki");
    fs::write(
        &file,
        "module outside\n@test fn skipped() { let n: Int = 1 }\n",
    )
    .unwrap();
    let args = REPORT_COMMANDS[1];
    reported(dir, args);
    fs::write(
        &file,
        "module outside\n@test fn skipped() { let n: Int = false }\n",
    )
    .unwrap();
    let (row, out) = parity(dir, args, false);
    assert_eq!(row["module"]["hit"], 2, "{row}");
    let log = String::from_utf8(out.stderr).unwrap();
    assert!(
        log.contains("SHK-T001") && log.contains("outside.shiki"),
        "{log}"
    );
}

#[test]
fn run_report_survives_external_dispatch_and_argument_separator() {
    let tmp = fixture();
    let dir = tmp.path();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .env("SHIKI_STAGE2_BIN", compiler())
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env_remove("SHIKI_NO_CACHE")
        .env_remove("SHIKI_FRONTEND")
        .args([
            "run",
            "main.shiki",
            "--target",
            "native",
            "--cache-report=json",
            "--",
            "--format=json",
        ])
        .output()
        .unwrap();
    assert_eq!(out.stdout, b"7\n", "{out:?}");
    let row = report(&ok(out));
    assert_eq!(row["command"], "run");
    assert_eq!(row["module"]["miss"], 2, "{row}");
}

#[test]
fn default_run_rechecks_modules_before_interpreter_handoff() {
    let tmp = fixture();
    let dir = tmp.path();
    let run = |expected: &[u8]| {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir)
            .env("SHIKI_STAGE2_BIN", compiler())
            .env("SHIKI_CACHE_DIR", dir.join("cache"))
            .env_remove("SHIKI_NO_CACHE")
            .env_remove("SHIKI_FRONTEND")
            .args(["run", "main.shiki", "--cache-report=json"])
            .output()
            .unwrap();
        assert_eq!(out.stdout, expected, "{out:?}");
        let row = report(&ok(out));
        assert_eq!(
            row["graph"]["reasons"]["not_queried"]["in_process"], 1,
            "{row}"
        );
        row
    };
    assert_eq!(run(b"7\n")["module"]["miss"], 2);
    assert_eq!(run(b"7\n")["module"]["hit"], 2);
    fs::write(dir.join("dep.shiki"), DEP.replace("{ 7 }", "{ 86 }")).unwrap();
    assert_eq!(run(b"86\n")["module"]["hit"], 1);
}

#[test]
fn wasm_build_cache_reuses_the_prelude_and_rebuilds_invalid_graphs() {
    let tmp = fixture();
    let dir = tmp.path();
    let strings = include_str!("../../../benchmarks/wasm/strings.shiki");
    let file = dir.join("main.shiki");
    let output = dir.join("out.wasm");
    fs::write(&file, strings).unwrap();
    for target in ["wasm", "wasip2", "wasm-gc"] {
        let args = ["build", "main.shiki", "--target", target, "-o", "out.wasm"];
        let build = || cmd(dir, &args);
        let bytes = || fs::read(&output).unwrap();
        let cold = trace(dir, &args);
        let graph = cache_entry(dir, &cold, "graph build");
        assert!(cold.contains("miss module <prelude> "), "{cold}");
        let original = bytes();
        fs::remove_file(&output).unwrap();
        // Assert which work was avoided instead of racing a wall-clock threshold.
        let warm = trace(dir, &args);
        assert!(
            warm.contains("hit graph build") && !warm.contains("module "),
            "{warm}"
        );
        assert_eq!(bytes(), original);
        let bypass = ok(build().arg("--no-cache").output().unwrap());
        assert!(!bypass.contains("shiki cache "), "{bypass}");
        assert_eq!(bytes(), original);
        fs::write(&graph, b"torn").unwrap();
        let recovered = trace(dir, &args);
        assert!(
            recovered.contains("miss graph build") && recovered.contains("hit module <prelude> "),
            "{recovered}"
        );
        assert_eq!(bytes(), original);
        replace_payload(&graph, "obsolete");
        assert!(trace(dir, &args).contains("hit module <prelude> "));
        assert_eq!(bytes(), original);
        assert!(trace(dir, &args).contains("hit graph build"));
        fs::write(&file, strings.replace("row-", "key-")).unwrap();
        assert!(trace(dir, &args).contains("miss graph build"));
        assert_ne!(bytes(), original);
        fs::write(&file, strings).unwrap();
        let disabled = ok(build().env("SHIKI_OPT_DISABLE", "all").output().unwrap());
        assert!(disabled.contains("miss graph build"), "{disabled}");
        let unoptimized = bytes();
        ok(build()
            .env("SHIKI_OPT_DISABLE", "all")
            .arg("--no-cache")
            .output()
            .unwrap());
        assert_eq!(bytes(), unoptimized);
        assert_ne!(unoptimized, original);
        assert!(trace(dir, &args).contains("hit graph build"));
        assert_eq!(bytes(), original);
    }
}

#[test]
fn wasm_build_cache_concurrent_http_and_bypass() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        include_str!("../../../benchmarks/wasm/http.shiki"),
    )
    .unwrap();
    let build = |out| {
        cmd(
            dir,
            &["build", "main.shiki", "--target", "wasip2", "-o", out],
        )
    };
    ok(build("ref.wasm").arg("--no-cache").output().unwrap());
    assert!(!dir.join("cache").exists());
    let reference = fs::read(dir.join("ref.wasm")).unwrap();
    let children = ["one.wasm", "two.wasm"]
        .map(|out| (out, build(out).stderr(Stdio::piped()).spawn().unwrap()));
    for (out, child) in children {
        ok(child.wait_with_output().unwrap());
        assert_eq!(fs::read(dir.join(out)).unwrap(), reference);
    }
    let warm = ok(build("warm.wasm").output().unwrap());
    assert!(
        warm.contains("hit wasm requirement") && warm.contains("hit graph build"),
        "{warm}"
    );
    assert_eq!(fs::read(dir.join("warm.wasm")).unwrap(), reference);
}

#[cfg(unix)]
#[test]
fn wasm_build_cache_honors_xdg_and_build_options() {
    let tmp = fixture();
    let dir = tmp.path();
    let build = |options: &[&str]| {
        ok(cmd(
            dir,
            &[
                "build",
                "main.shiki",
                "--target",
                "wasm-gc",
                "-o",
                "out.wasm",
            ],
        )
        .env_remove("SHIKI_CACHE_DIR")
        .env_remove("SHIKI_BUILD_CACHE")
        .env("XDG_CACHE_HOME", dir.join("xdg"))
        .args(options)
        .output()
        .unwrap())
    };
    let cold = build(&[]);
    assert!(
        cold.contains("miss graph build") && !cold.contains("module <prelude> "),
        "{cold}"
    );
    assert!(dir.join("xdg/shiki/stage2-v1").is_dir());
    assert!(build(&[]).contains("hit graph build"));
    assert!(build(&["--pipeline", "core"]).contains("miss graph build"));
    assert!(build(&["--no-dbg"]).contains("miss graph build"));
    fs::write(dir.join("dep.shiki"), DEP.replace('7', "8")).unwrap();
    assert!(build(&[]).contains("miss graph build"));
}

#[test]
fn wasm_build_cache_implicit_helpers_match_the_full_prelude() {
    let tmp = fixture();
    let dir = tmp.path();
    // No calls named map_entry, map_insert, int_pow or assertion_message.
    // The string method makes the emitter request a prelude.
    fs::write(
        dir.join("main.shiki"),
        r#"fn main() effects { Console } {
  let mut counts: Map[Int, Int] = Map.new()
  counts[1] = 2 ** 3
  counts[1] += 1
  assert counts.get(1).unwrap() == 9
  println("row-1;雪".split(";"))
}
"#,
    )
    .unwrap();
    let args = [
        "build",
        "main.shiki",
        "--target",
        "wasm-gc",
        "-o",
        "out.wasm",
    ];
    let path = dir.join("out.wasm");
    let cold = trace(dir, &args);
    assert!(cold.contains("miss module <prelude> "), "{cold}");
    let selected = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert!(trace(dir, &args).contains("hit graph build"));
    assert_eq!(fs::read(&path).unwrap(), selected);
    for full in ["0", "1"] {
        fs::remove_file(&path).unwrap();
        ok(cmd(dir, &args)
            .arg("--no-cache")
            .env("SHIKI_TEST_WASM_FULL_PRELUDE", full)
            .output()
            .unwrap());
        assert_eq!(fs::read(&path).unwrap(), selected);
    }
}

#[test]
fn wasm_build_cache_replays_preview1_link_diagnostics() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        r#"async fn main() -> Result[Unit, String] effects { Async, Network } {
  let stream = (await Tcp.connect("127.0.0.1:1"))?
  Ok(())
}
"#,
    )
    .unwrap();
    let build = |target: &str, output: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
        command
            .current_dir(dir)
            .env("SHIKI_STAGE2_BIN", compiler())
            .env("SHIKI_CACHE_DIR", dir.join("cache"))
            .env_remove("SHIKI_NO_CACHE")
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_CACHE_TRACE")
            .args([
                "build",
                "main.shiki",
                "--target",
                target,
                "--pipeline",
                "core",
                "-o",
                output,
            ]);
        command
    };
    let preview1 = || build("wasm", "out.wasm");
    let cold = preview1().env("SHIKI_CACHE_TRACE", "1").output().unwrap();
    assert!(!cold.status.success());
    let log = String::from_utf8(cold.stderr).unwrap();
    let graph = cache_entry(dir, &log, "graph build");
    assert!(!graph.exists() && !dir.join("out.wasm").exists(), "{log}");

    // Preview 1 now rejects network operations before writing a graph.
    // Model an older cache entry with the same source's unlinked Preview 2
    // module. The Preview 1 linker must still reject it on a cache hit.
    let p2 = ok(build("wasip2", "component.wasm")
        .env("SHIKI_CACHE_TRACE", "1")
        .output()
        .unwrap());
    let entry = fs::read(cache_entry(dir, &p2, "graph build")).unwrap();
    replace_payload(&graph, std::str::from_utf8(&entry[32..]).unwrap());
    let trace = dir.join("warm.jsonl");
    let warm = preview1()
        .env("SHIKI_CACHE_TRACE", "1")
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .output()
        .unwrap();
    let route: serde_json::Value = serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
    assert!(
        route["events"].as_array().unwrap().iter().any(|e| {
            e["event"] == "stage2_rejected" && e["phase"] == "link" && e["code"] == "SHK-B001"
        }),
        "{route}"
    );
    assert!(!dir.join("out.wasm").exists());
    let bypass = preview1().arg("--no-cache").output().unwrap();
    assert!(!warm.status.success());
    assert_eq!(cold.status, bypass.status);
    assert_eq!(cold.stdout, bypass.stdout);
    assert_eq!(warm.status, bypass.status);
    assert_eq!(warm.stdout, bypass.stdout);
    let hit = String::from_utf8(warm.stderr).unwrap();
    assert!(hit.contains("hit graph build "), "{hit}");
    // Remove only the leading cache trace, preserving every diagnostic
    // byte including line endings and the final newline.
    for trace in [&log, &hit] {
        let diagnostic: String = trace
            .split_inclusive('\n')
            .skip_while(|line| line.starts_with("shiki cache "))
            .collect();
        assert_eq!(diagnostic.as_bytes(), bypass.stderr);
    }
    let error = String::from_utf8(bypass.stderr).unwrap();
    assert!(
        error.contains("SHK-B001")
            && error.contains(
                "unsupported WASI network operation Tcp.connect (requires --target wasip2)"
            ),
        "{error}"
    );
    assert!(!dir.join("out.wasm").exists());
}

/// The phases of a `check` that a hit in the graph makes redundant (#1103).
const REDUNDANT: [&str; 6] = ["parse", "route", "resolve", "typecheck", "host", "store"];

fn assert_restored(row: &serde_json::Value, modules: usize) {
    assert_eq!(row["graph"]["hit"], 1, "{row}");
    assert_eq!(row["module"]["not_queried"], modules, "{row}");
    assert_eq!(row["module"]["hit"], 0, "{row}");
    assert_eq!(row["full_check"], serde_json::json!({}));
    for phase in REDUNDANT {
        assert_eq!(row["timings_us"][phase], 0, "{phase}: {row}");
    }
}

/// `parse` made the driver look for typed CLI calls, and `std.bytes` has
/// dynamic declarations. Each repeated a pass over the whole package after a
/// hit, outside every phase of the report.
#[test]
fn a_graph_hit_repeats_no_pass_over_the_package() {
    let tmp = fixture();
    let dir = tmp.path();
    fs::write(
        dir.join("main.shiki"),
        "import dep\nimport std.cli\nimport std.bytes\nimport std.url\n\
         fn host(raw: String) -> Result[String, String] { let u = url.parse(raw)?; Ok(u.host) }\n\
         fn main() effects { Console } { println(dep.answer()) }\n",
    )
    .unwrap();
    let args = REPORT_COMMANDS[0];
    let cold = reported(dir, args);
    assert_eq!(cold["graph"]["miss"], 1);
    assert!(cold["timings_us"]["typecheck"].as_u64() > Some(0), "{cold}");
    let modules = cold["module"]["miss"].as_u64().unwrap() as usize;
    assert!(modules > 4, "{cold}");
    assert_restored(&reported(dir, args), modules);

    // An error in a dependency has the text and the status of a fresh check.
    let good = fs::read_to_string(dir.join("dep.shiki")).unwrap();
    fs::write(dir.join("dep.shiki"), good.replace("{ 7 }", "{ true }")).unwrap();
    let run = |extra: &[&str]| {
        let out = cmd(dir, args)
            .env_remove("SHIKI_CACHE_TRACE")
            .args(extra)
            .output()
            .unwrap();
        (out.status.code(), out.stdout, out.stderr)
    };
    let fresh = run(&["--no-cache"]);
    assert_eq!(fresh.0, Some(1));
    assert!(String::from_utf8_lossy(&fresh.2).contains("SHK-T001"));
    // A failed check has no entry, so the second one reports it again.
    assert_eq!(run(&[]), fresh);
    assert_eq!(run(&[]), fresh);
    fs::write(dir.join("dep.shiki"), good).unwrap();
    assert_restored(&reported(dir, args), modules);
    // Options that a pass reads have entries of their own.
    let row = reported(dir, &["check", "main.shiki", "--no-dbg"]);
    assert_eq!(row["graph"]["miss"], 1, "{row}");
    let row = reported(dir, &["check", "main.shiki", "--for-host-meta", "run:js"]);
    assert_eq!(row["graph"]["miss"], 1, "{row}");
}

/// A preflight for the host gets the same translations and the same refusal
/// from the entry as from the passes.
#[test]
fn a_graph_hit_restores_what_the_host_needs() {
    let tmp = fixture();
    let dir = tmp.path();
    let args = REPORT_COMMANDS[0];
    fs::write(
        dir.join("dep.shiki"),
        "module dep\npub fn answer(x: Int = 7) -> Int { x }\npub fn name(n: Int) -> String { f\"n{n}\" }\n",
    )
    .unwrap();
    let sources = |name: &str| {
        let marker = dir.join(name);
        ok(cmd(dir, args)
            .env("SHIKI_STAGE2_HANDOFF", &marker)
            .output()
            .unwrap());
        fs::read_to_string(marker.with_extension("sources")).unwrap()
    };
    let first = sources("first");
    assert!(
        first.contains("answer") && first.lines().count() == 2,
        "{first}"
    );
    let row = reported(dir, args);
    assert_eq!(row["graph"]["reasons"]["hit"]["host_replay"], 1);
    assert_restored(&row, 2);
    assert_eq!(sources("second"), first);

    // The host cannot run a package that needs Stage 2.
    fs::write(
        dir.join("main.shiki"),
        "trait Src[T] { fn get(self: Self) -> T }\nstruct One { n: Int }\n\
         impl Src[Int] for One { fn get(self: Self) -> Int { self.n } }\n\
         fn read(s: dyn Src[Int]) -> Int { s.get() }\nfn main() { let _n = read(One { n: 1 }) }\n",
    )
    .unwrap();
    let preflight = |cache: bool| {
        let mut c = cmd(
            dir,
            &["check", "--for-host", "--target wasm32", "main.shiki"],
        );
        c.env_remove("SHIKI_CACHE_TRACE");
        if !cache {
            c.env("SHIKI_NO_CACHE", "1");
        }
        let out = c.output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        String::from_utf8(out.stderr).unwrap()
    };
    let refused = preflight(false);
    assert!(refused.contains("requiring Stage 2"), "{refused}");
    trace(dir, args);
    assert_restored(&reported(dir, args), 1);
    assert_eq!(preflight(true), refused);
}

/// A policy turns the cache off, also after a check without one has passed.
#[test]
fn a_policy_never_uses_the_entry_of_a_check() {
    let tmp = fixture();
    let dir = tmp.path();
    trace(dir, REPORT_COMMANDS[0]);
    fs::write(dir.join("policy.json"), "{}").unwrap();
    let row = reported(dir, &["check", "main.shiki", "--policy", "policy.json"]);
    assert_eq!(row["graph"]["hit"], 0, "{row}");
    assert_eq!(row["full_check"]["policy"], 1, "{row}");
}
