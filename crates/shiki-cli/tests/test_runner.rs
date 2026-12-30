//! `shiki test` selection, snapshots, reports, the failed-test record,
//! coverage and watch mode (ADR 0087).
use serde_json::Value;
use serde_json::json;
use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Output, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

/// Run in `dir` with the failed-test record kept in `dir/cache`.
fn shiki(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .current_dir(dir)
        .env("SHIKI_TEST_CACHE", dir.join("cache"))
        .output()
        .unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

fn json_lines(out: &Output) -> Vec<Value> {
    [&out.stderr[..], &out.stdout]
        .concat()
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).unwrap())
        .collect()
}

const SUITE: &str = r#"@before_each
fn fixture() -> Int { 40 }

@test
fn answer(n: Int) { assert n + 2 == 42 }

@describe("math") {
  @test(cases = [(1, 2, 3), (2, 2, 5)])
  fn adds(n: Int, a: Int, b: Int, sum: Int) { assert a + b == sum }

  @describe("strings") {
    @test(snapshot)
    fn shows(n: Int) -> String { "n = " + n.to_string() + "\nend" }
  }
}
"#;

#[test]
fn text_output_names_groups_cases_and_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("t.shiki"), SUITE).unwrap();
    let out = shiki(dir.path(), &["test", "t.shiki"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(
        stderr(&out),
        "test 'math/adds[1]' failed for case (2, 2, 5)\n\
         t.shiki:9:54: error[SHK-R003]: assertion failed: left == right; left: 4, right: 5\n\
         3 test(s) passed, 1 failed: math/adds[1]; 1 snapshot(s) written\n"
    );
    let snapshot = dir.path().join("__snapshots__/t.snap.json");
    assert_eq!(
        fs::read_to_string(&snapshot).unwrap(),
        "{\n  \"schemaVersion\": 1,\n  \"snapshots\": {\n    \"math/strings/shows\": [\n      \"n = 40\",\n      \"end\"\n    ]\n  }\n}\n"
    );
    // The second run compares and writes nothing.
    let out = shiki(dir.path(), &["test", "t.shiki", "--filter", "strings"]);
    assert_eq!(stderr(&out), "1 test(s) passed; 3 skipped\n");
}

#[test]
fn snapshot_mismatches_show_a_diff_until_updated() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("s.shiki");
    let source = |middle: &str| {
        format!(
            "@test(snapshot)\nfn report() -> String {{ \"head\\n{middle}\\ntail\" }}\n@test(snapshot)\nfn gone() -> String {{ \"x\" }}\n"
        )
    };
    fs::write(&file, source("one")).unwrap();
    assert!(shiki(dir.path(), &["test", "s.shiki"]).status.success());
    fs::write(&file, source("two")).unwrap();
    let out = shiki(dir.path(), &["test", "s.shiki"]);
    assert_eq!(out.status.code(), Some(1));
    let snapshot_path = Path::new("__snapshots__").join("s.snap.json");
    assert_eq!(
        stderr(&out),
        format!(
            "test 'report' failed\n\
             s.shiki:2:4: error[SHK-R003]: snapshot 'report' does not match {}; run with --update-snapshots to accept the new text\n    \
             head\n  - one\n  + two\n    tail\n\
             1 test(s) passed, 1 failed: report\n",
            snapshot_path.display()
        )
    );
    let json = json_lines(&shiki(dir.path(), &["test", "s.shiki", "--format", "json"]));
    assert_eq!(
        json[0]["diff"],
        serde_json::json!(["  head", "- one", "+ two", "  tail"])
    );
    // The snapshot file is unchanged until -u accepts the new text.
    let stored = fs::read_to_string(dir.path().join(&snapshot_path)).unwrap();
    assert!(stored.contains("\"one\""));
    // Removing a test and updating a complete run drops its entry.
    fs::write(
        &file,
        &source("two")[..source("two").find("@test(snapshot)\nfn gone").unwrap()],
    )
    .unwrap();
    let out = shiki(dir.path(), &["test", "s.shiki", "-u"]);
    assert_eq!(stderr(&out), "1 test(s) passed; 1 snapshot(s) updated\n");
    let stored: Value =
        serde_json::from_str(&fs::read_to_string(dir.path().join(&snapshot_path)).unwrap())
            .unwrap();
    assert_eq!(
        stored["snapshots"],
        serde_json::json!({"report": ["head", "two", "tail"]})
    );
    // A damaged snapshot file fails its tests and is never overwritten.
    fs::write(dir.path().join(&snapshot_path), "{oops").unwrap();
    let out = shiki(dir.path(), &["test", "s.shiki", "-u"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("cannot use snapshot file"), "{out:?}");
    assert_eq!(
        fs::read_to_string(dir.path().join(&snapshot_path)).unwrap(),
        "{oops"
    );
}

#[test]
fn json_summary_lists_every_test() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("t.shiki"), SUITE).unwrap();
    let out = shiki(
        dir.path(),
        &["test", "t.shiki", "--format", "json", "--filter", "math/"],
    );
    let lines = json_lines(&out);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["test"], "math/adds[1]");
    assert_eq!(lines[0]["case"], 1);
    assert_eq!(lines[0]["arguments"], "(2, 2, 5)");
    let summary = &lines[1];
    assert_eq!(summary["passed"], 2);
    assert_eq!(summary["failed"], 1);
    assert_eq!(summary["skipped"], 1);
    let tests: Vec<_> = summary["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["name"].as_str().unwrap().to_owned(),
                t["status"].as_str().unwrap().to_owned(),
                t["line"].as_u64().unwrap(),
                t.get("snapshot").and_then(Value::as_str).map(str::to_owned),
            )
        })
        .collect();
    assert_eq!(
        tests,
        [
            ("answer".into(), "skipped".into(), 5, None),
            ("math/adds[0]".into(), "passed".into(), 9, None),
            ("math/adds[1]".into(), "failed".into(), 9, None),
            (
                "math/strings/shows".into(),
                "passed".into(),
                13,
                Some("written".into())
            ),
        ]
    );
    assert!(summary["tests"][1]["durationMs"].is_number());
    assert!(summary["tests"][0].get("durationMs").is_none());
}

#[test]
fn junit_and_lcov_reports() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("lib.shiki"),
        "module lib\n\npub fn sign(x: Int) -> Int {\n  if x < 0 {\n    -1\n  } else {\n    1\n  }\n}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("r.shiki"),
        "import lib\n\n@test\nfn positive() effects { Console } {\n  println(\"a < b & \\u{1}\")\n  assert lib.sign(3) == 1\n}\n\n@test\nfn broken() {\n  assert lib.sign(-3) == 1\n}\n",
    )
    .unwrap();
    let out = shiki(
        dir.path(),
        &[
            "test",
            "r.shiki",
            "--junit",
            "report.xml",
            "--coverage-lcov",
            "coverage.info",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    // The passing test's output is captured (ADR 0131), but still reported.
    assert_eq!(out.stdout, b"");
    let xml = fs::read_to_string(dir.path().join("report.xml")).unwrap();
    assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"shiki test\" tests=\"2\" failures=\"1\" errors=\"0\" skipped=\"0\" time=\""), "{xml}");
    assert!(
        xml.contains("<testcase name=\"positive\" classname=\"r\" file=\"r.shiki\" line=\"4\"")
    );
    assert!(
        xml.contains("<system-out>a &lt; b &amp; \u{FFFD}\n</system-out>"),
        "{xml}"
    );
    assert!(xml.contains("<failure message=\"assertion failed: left == right; left: -1, right: 1\" type=\"SHK-R003\">r.shiki:11:10: error[SHK-R003]"), "{xml}");
    assert!(xml.ends_with("  </testsuite>\n</testsuites>\n"));
    let lcov = fs::read_to_string(dir.path().join("coverage.info")).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    assert_eq!(
        lcov,
        format!(
            "TN:\nSF:{}\nDA:4,1\nDA:5,1\nDA:6,1\nDA:10,1\nDA:11,1\nLF:5\nLH:5\nend_of_record\n\
             TN:\nSF:{}\nDA:3,2\nDA:4,2\nDA:5,1\nDA:7,1\nLF:4\nLH:4\nend_of_record\n",
            root.join("r.shiki").display(),
            root.join("lib.shiki").display()
        )
    );
}

#[test]
fn failed_reruns_only_recorded_failures() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("f.shiki");
    let source = |b: &str| {
        format!(
            "@test\nfn a() {{ assert true }}\n@test\nfn b() {{ assert {b} }}\n@test\nfn c() {{ assert 1 == 2 }}\n"
        )
    };
    fs::write(&file, source("false")).unwrap();
    let out = shiki(dir.path(), &["test", "f.shiki", "--failed"]);
    assert_eq!(
        stderr(&out),
        "note: no failed tests are recorded; nothing to re-run\n0 test(s) passed; 3 skipped\n"
    );
    assert_eq!(
        shiki(dir.path(), &["test", "f.shiki"]).status.code(),
        Some(1)
    );
    // The record lives in the cache, never beside the sources.
    let entries: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(entries.len(), 2, "{entries:?}");
    let out = shiki(dir.path(), &["test", "f.shiki", "--failed"]);
    assert!(
        stderr(&out).ends_with("0 test(s) passed, 2 failed: b, c; 1 skipped\n"),
        "{out:?}"
    );
    // Fix b: a filtered run updates only the tests it ran.
    fs::write(&file, source("true")).unwrap();
    let out = shiki(
        dir.path(),
        &["test", "f.shiki", "--failed", "--filter", "b"],
    );
    assert_eq!(stderr(&out), "1 test(s) passed; 2 skipped\n");
    let out = shiki(dir.path(), &["test", "f.shiki", "--failed"]);
    assert!(
        stderr(&out).ends_with("0 test(s) passed, 1 failed: c; 2 skipped\n"),
        "{out:?}"
    );
    // A damaged record fails closed.
    let record = fs::read_dir(dir.path().join("cache/test-v1"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(&record, "[]").unwrap();
    let out = shiki(dir.path(), &["test", "f.shiki", "--failed"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("damaged failed-test record"),
        "{out:?}"
    );
    // A relative cache setting turns the record off.
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["test", "f.shiki", "--failed"])
        .current_dir(dir.path())
        .env("SHIKI_TEST_CACHE", "off")
        .output()
        .unwrap();
    assert!(
        stderr(&out).contains("--failed needs a cache directory"),
        "{out:?}"
    );
}

#[test]
fn filter_timeout_and_usage_errors() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("t.shiki"),
        "@test\nfn spins() {\n  let mut i = 0\n  while true { i += 1 }\n}\n@test(timeout_ms = 60000)\nfn quick() {}\n",
    )
    .unwrap();
    let out = shiki(dir.path(), &["test", "t.shiki", "--timeout-ms", "50"]);
    assert_eq!(
        stderr(&out),
        "test 'spins' failed\nt.shiki:2:4: error[SHK-R009]: test timed out after 50 ms\n1 test(s) passed, 1 failed: spins\n"
    );
    // A filter that selects nothing fails rather than passing silently.
    let out = shiki(dir.path(), &["test", "t.shiki", "--filter", "nothing"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).ends_with("error[SHK-I001]: no test name contains 'nothing'\n"));
    for args in [
        &["run", "t.shiki", "--filter", "x"][..],
        // check and run accept --watch too; build does not.
        &["build", "t.shiki", "--watch"],
        &["run", "t.shiki", "--watch", "--target", "wasm"],
        &["run", "t.shiki", "-u"],
        &["build", "t.shiki", "--junit", "r.xml"],
        &["test", "t.shiki", "--junit"],
        &["test", "t.shiki", "--coverage-lcov"],
        &["test", "t.shiki", "--filter", "a", "--filter", "b"],
        &["run", "t.shiki", "--timeout-ms", "5"],
        // Like `@test(timeout_ms = 0)`, a zero test timeout is rejected.
        &["test", "t.shiki", "--timeout-ms", "0"],
    ] {
        assert_eq!(shiki(dir.path(), args).status.code(), Some(2), "{args:?}");
    }
}

/// A `shiki test --watch` process and the lines of its stderr.
struct Watch {
    child: Child,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
}

impl Watch {
    fn start(dir: &Path, args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(args)
            .current_dir(dir)
            .env("SHIKI_TEST_CACHE", dir.join("cache"))
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (send, lines) = mpsc::channel();
        let stderr = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                if send.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            lines,
            seen: vec![],
        }
    }

    fn wait_for(&mut self, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            if let Ok(line) = self.lines.recv_timeout(Duration::from_millis(100)) {
                let found = line.contains(text);
                self.seen.push(line);
                if found {
                    return;
                }
            }
        }
        panic!("missing {text:?} in {:?}", self.seen);
    }

    /// The lines printed during `time`.
    fn quiet(&mut self, time: Duration) -> Vec<String> {
        let deadline = Instant::now() + time;
        let mut lines = vec![];
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            if let Ok(line) = self.lines.recv_timeout(left) {
                lines.push(line);
            }
        }
        lines
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn watch_reruns_after_a_source_change() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("w.shiki");
    fs::write(&file, "@test\nfn a() { assert true }\n").unwrap();
    let mut watch = Watch::start(dir.path(), &["test", "w.shiki", "--watch"]);
    watch.wait_for("watching 1 file(s) for changes");
    fs::write(&file, "@test\nfn a() { assert 1 == 2 }\n").unwrap();
    watch.wait_for("changed:");
    watch.wait_for("0 test(s) passed, 1 failed: a");
    fs::write(&file, "@test\nfn a( {\n").unwrap();
    watch.wait_for("error[SHK-P001]");
    watch.wait_for("watching 1 file(s) for changes");
    // A file that cannot be read as text is compared with the disk, so a
    // failed load does not run again by itself.
    fs::write(&file, b"@test\nfn a() { \xff }\n").unwrap();
    watch.wait_for("changed:");
    watch.wait_for("watching 1 file(s) for changes");
    assert_eq!(
        watch.quiet(Duration::from_millis(1000)),
        Vec::<String>::new()
    );
}

/// check and an interpreted run also re-run after a change (ADR 0131).
#[test]
fn check_and_run_watch_for_changes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("w.shiki");
    fs::write(
        &file,
        "fn main() effects { Console } { eprintln(\"one\") }\n",
    )
    .unwrap();
    let mut run = Watch::start(dir.path(), &["run", "w.shiki", "--watch"]);
    run.wait_for("one");
    run.wait_for("watching 1 file(s) for changes");
    fs::write(
        &file,
        "fn main() effects { Console } { eprintln(\"two\") }\n",
    )
    .unwrap();
    run.wait_for("two");
    drop(run);
    let mut check = Watch::start(dir.path(), &["check", "w.shiki", "--watch"]);
    check.wait_for("checked w.shiki");
    fs::write(&file, "fn main() { let x: Int = \"no\" }\n").unwrap();
    check.wait_for("error[SHK-T001]");
    check.wait_for("watching 1 file(s) for changes");
}

#[test]
fn watch_covers_the_entry_and_manifest_of_a_package_with_integration_tests() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(shiki(root, &["new", "geo", "--lib"]).status.success());
    let pkg = root.join("geo");
    fs::write(
        pkg.join("src/lib.shiki"),
        "pub fn double(x: Int) -> Int { x * 2 }\n",
    )
    .unwrap();
    fs::create_dir(pkg.join("tests")).unwrap();
    fs::write(
        pkg.join("tests/uses.shiki"),
        "import geo\n\n@test\nfn doubles() { assert geo.double(2) == 4 }\n",
    )
    .unwrap();
    let mut watch = Watch::start(&pkg, &["test", "--watch"]);
    // The entry, the test file and shiki.toml: the generated root that
    // runs tests/ is not a file, but the package's own entry is.
    watch.wait_for("1 test(s) passed");
    watch.wait_for("watching 3 file(s) for changes");
    fs::write(
        pkg.join("src/lib.shiki"),
        "pub fn double(x: Int) -> Int { x * 3 }\n",
    )
    .unwrap();
    watch.wait_for("changed:");
    watch.wait_for("0 test(s) passed, 1 failed");
}

#[test]
fn watch_recovers_when_missing_source_file_is_created() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("later.shiki");
    let mut watch = Watch::start(dir.path(), &["test", "later.shiki", "--watch"]);
    watch.wait_for("error[SHK-I001]");
    watch.wait_for("watching 1 file(s) for changes");
    fs::write(&file, "@test\nfn created() { assert 2 + 2 == 4 }\n").unwrap();
    watch.wait_for("changed:");
    watch.wait_for("1 test(s) passed");
}

#[test]
fn watch_resolves_locked_local_dependencies_for_every_run() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(shiki(root, &["new", "app"]).status.success());
    assert!(shiki(root, &["new", "dep", "--lib"]).status.success());
    let app = root.join("app");
    assert!(
        shiki(&app, &["add", "dep", "--path", "../dep"])
            .status
            .success()
    );
    fs::remove_file(app.join("src/main.shiki")).unwrap();
    fs::write(
        app.join("src/lib.shiki"),
        "import dep\n\n@test\nfn uses_dep() { assert dep.double(2) == 4 }\n",
    )
    .unwrap();
    assert!(shiki(&app, &["lock"]).status.success());
    let mut watch = Watch::start(&app, &["test", "--watch"]);
    // Both sources, both manifests and the lock file.
    watch.wait_for("watching 5 file(s) for changes");
    fs::write(
        root.join("dep/src/lib.shiki"),
        "pub fn double(n: Int) -> Int { n * 3 }\n",
    )
    .unwrap();
    watch.wait_for("changed:");
    // The project is resolved again instead of reusing the locked snapshot:
    // a plain run refreshes the lock for an edited path dependency and tests
    // the new source.
    watch.wait_for("refreshed");
    watch.wait_for("0 test(s) passed, 1 failed: uses_dep");
    // The refreshed lock is itself a change, which runs once more and settles.
    watch.wait_for("changed:");
    watch.wait_for("0 test(s) passed, 1 failed: uses_dep");
    watch.wait_for("watching 5 file(s) for changes");
    assert_eq!(
        watch.quiet(Duration::from_millis(1000)),
        Vec::<String>::new()
    );
    let locked = shiki(&app, &["test", "--locked"]);
    assert!(!locked.status.success());
    assert!(!stderr(&locked).contains("SHA-256 changed"));
}

#[test]
fn snapshot_updates_keep_declared_snapshots_and_prune_only_complete_runs() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.shiki");
    let snapshot = dir.path().join("__snapshots__/p.snap.json");
    let stored = || -> Value {
        serde_json::from_str::<Value>(&fs::read_to_string(&snapshot).unwrap()).unwrap()["snapshots"]
            .clone()
    };
    let run = |args: &[&str]| shiki(dir.path(), &[&["test", "p.shiki"][..], args].concat());
    let snap_a = "@test(snapshot)\nfn snap_a() -> String { \"a\" }\n";
    fs::write(
        &file,
        format!("{snap_a}@test(snapshot)\nfn snap_b() -> String {{ \"b\" }}\n"),
    )
    .unwrap();
    assert!(run(&[]).status.success());
    let both = json!({"snap_a": ["a"], "snap_b": ["b"]});
    assert_eq!(stored(), both);
    // A snapshot test that fails or times out before returning its text
    // still declares its snapshot, so an update keeps it.
    for body in ["assert 1 == 2", "while true {}"] {
        fs::write(
            &file,
            format!(
                "{snap_a}@test(snapshot, timeout_ms = 50)\nfn snap_b() -> String {{\n  {body}\n  \"b\"\n}}\n"
            ),
        )
        .unwrap();
        let out = run(&["-u"]);
        assert_eq!(out.status.code(), Some(1), "{body}: {out:?}");
        assert_eq!(stored(), both, "{body}");
    }
    // Selecting every test with --filter or --failed is still a selection,
    // so the entry of the removed `snap_b` stays.
    fs::write(
        &file,
        format!("{snap_a}@test\nfn snap_fails() {{ assert false }}\n"),
    )
    .unwrap();
    for args in [&["-u", "--filter", "snap"][..], &["-u", "--failed"]] {
        run(args);
        assert_eq!(stored(), both, "{args:?}");
    }
    // A complete update drops it, even though another test fails.
    assert_eq!(run(&["-u"]).status.code(), Some(1));
    assert_eq!(stored(), json!({"snap_a": ["a"]}));
    // Removing the last snapshot test of a file removes its snapshot file
    // and the then empty directory.
    fs::write(&file, "@test\nfn plain() {}\n").unwrap();
    assert!(run(&["-u"]).status.success());
    assert!(!dir.path().join("__snapshots__").exists());
}

#[cfg(unix)]
#[test]
fn snapshot_files_are_replaced_atomically_and_never_through_links() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("l.shiki");
    let snapshots = dir.path().join("__snapshots__");
    let snapshot = snapshots.join("l.snap.json");
    let test = |text: &str| format!("@test(snapshot)\nfn a() -> String {{ \"{text}\" }}\n");
    fs::write(&file, test("one")).unwrap();
    assert!(shiki(dir.path(), &["test", "l.shiki"]).status.success());
    // An update replaces the file instead of rewriting it in place: a hard
    // link to the old file keeps the old text, and no temporary file stays.
    let old = dir.path().join("old.json");
    fs::hard_link(&snapshot, &old).unwrap();
    let before = fs::read_to_string(&old).unwrap();
    fs::write(&file, test("two")).unwrap();
    assert!(
        shiki(dir.path(), &["test", "l.shiki", "-u"])
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(&old).unwrap(), before);
    assert!(fs::read_to_string(&snapshot).unwrap().contains("\"two\""));
    let names: Vec<_> = fs::read_dir(&snapshots)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["l.snap.json"]);
    // A link to a file elsewhere is neither followed nor replaced.
    let outside = dir.path().join("outside.json");
    fs::write(
        &outside,
        "{\"schemaVersion\":1,\"snapshots\":{\"a\":[\"two\"]}}",
    )
    .unwrap();
    fs::remove_file(&snapshot).unwrap();
    symlink(&outside, &snapshot).unwrap();
    for args in [&["test", "l.shiki"][..], &["test", "l.shiki", "-u"]] {
        let out = shiki(dir.path(), args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            stderr(&out).contains("is a symbolic link, which snapshots do not follow"),
            "{out:?}"
        );
    }
    assert!(fs::symlink_metadata(&snapshot).unwrap().is_symlink());
    assert!(fs::read_to_string(&outside).unwrap().contains("\"two\""));
    // Nor is a linked snapshot directory, or a directory in place of the file.
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::remove_dir_all(&snapshots).unwrap();
    symlink(&elsewhere, &snapshots).unwrap();
    let out = shiki(dir.path(), &["test", "l.shiki", "-u"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("is a symbolic link"), "{out:?}");
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    fs::remove_file(&snapshots).unwrap();
    fs::create_dir_all(&snapshot).unwrap();
    let out = shiki(dir.path(), &["test", "l.shiki", "-u"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("is not a regular file"), "{out:?}");
}

#[test]
fn snapshot_keys_do_not_depend_on_the_entry_file() {
    let dir = tempfile::tempdir().unwrap();
    let lib = |text: &str| {
        format!("module lib\n\n@test(snapshot)\nfn report() -> String {{ \"{text}\" }}\n")
    };
    fs::write(dir.path().join("lib.shiki"), lib("r")).unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        "import lib\n\n@test\nfn local() {}\n",
    )
    .unwrap();
    let out = shiki(dir.path(), &["test", "lib.shiki"]);
    assert_eq!(stderr(&out), "1 test(s) passed; 1 snapshot(s) written\n");
    let snapshot = dir.path().join("__snapshots__/lib.snap.json");
    let stored = fs::read_to_string(&snapshot).unwrap();
    // Through an import the test is reported as `lib.report` but compares
    // with the same stored entry.
    let out = shiki(dir.path(), &["test", "main.shiki"]);
    assert_eq!(stderr(&out), "2 test(s) passed\n", "{out:?}");
    assert_eq!(fs::read_to_string(&snapshot).unwrap(), stored);
    fs::write(dir.path().join("lib.shiki"), lib("changed")).unwrap();
    let out = shiki(dir.path(), &["test", "main.shiki"]);
    assert!(
        stderr(&out).contains("test 'lib.report' failed\nlib.shiki:4:4: error[SHK-R003]: snapshot 'report' does not match"),
        "{out:?}"
    );
}

#[test]
fn lcov_counts_in_place_updates_and_defer() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("c.shiki"),
        "fn grow(\n  n: Int,\n) -> String {\n  let mut s = \"\"\n  for i in 0..<n {\n    s = s + \"z\"\n  }\n  s\n}\n\n@test\nfn grows() {\n  defer { let _ = 1 }\n  assert grow(3) == \"zzz\"\n}\n",
    )
    .unwrap();
    let out = shiki(
        dir.path(),
        &["test", "c.shiki", "--coverage-lcov", "c.info"],
    );
    assert!(out.status.success(), "{out:?}");
    let root = fs::canonicalize(dir.path()).unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("c.info")).unwrap(),
        format!(
            "TN:\nSF:{}\nDA:1,1\nDA:4,1\nDA:5,1\nDA:6,3\nDA:8,1\nDA:12,1\nDA:13,1\nDA:14,1\nLF:8\nLH:8\nend_of_record\n",
            root.join("c.shiki").display()
        )
    );
}

#[test]
fn reports_are_written_before_the_summary() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("t.shiki"), "@test\nfn a() {}\n").unwrap();
    let out = shiki(
        dir.path(),
        &[
            "test",
            "t.shiki",
            "--format",
            "json",
            "--junit",
            "missing/report.xml",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let lines = json_lines(&out);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["code"], "SHK-I001");
    assert!(lines[0].get("passed").is_none());
}

#[test]
fn empty_suites_say_so_and_endless_tests_hit_the_default_timeout() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("none.shiki"), "fn main() {}\n").unwrap();
    let out = shiki(dir.path(), &["test", "none.shiki"]);
    assert!(out.status.success());
    assert_eq!(stderr(&out), "no tests found; mark a function with @test\n");
    fs::write(
        dir.path().join("spin.shiki"),
        "@test\nfn spins() {\n  while true {\n  }\n}\n",
    )
    .unwrap();
    let started = Instant::now();
    let out = shiki(dir.path(), &["test", "spin.shiki"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("error[SHK-R009]: test timed out after 10000 ms"),
        "{}",
        stderr(&out)
    );
    assert!(started.elapsed() < Duration::from_secs(60));
}

/// A test is named the same whether its file or its directory is tested,
/// apart from the declaring module in front, and a directory without
/// shiki.toml keeps a failed-test record too (ADR 0131).
#[test]
fn directory_runs_name_tests_like_file_runs_and_record_failures() {
    let dir = tempfile::tempdir().unwrap();
    let tests = dir.path().join("tests/account");
    fs::create_dir_all(&tests).unwrap();
    fs::write(
        tests.join("deposit.shiki"),
        "@describe(\"account\") {\n  @test(cases = [1, 2])\n  fn keeps(n: Int) { assert n == 1 }\n}\n",
    )
    .unwrap();
    let file = shiki(dir.path(), &["test", "tests/account/deposit.shiki"]);
    assert!(
        stderr(&file).ends_with("1 test(s) passed, 1 failed: account/keeps[1]\n"),
        "{file:?}"
    );
    let all = shiki(dir.path(), &["test", "tests", "--junit", "j.xml"]);
    assert!(
        stderr(&all).ends_with("1 test(s) passed, 1 failed: account.deposit.account/keeps[1]\n"),
        "{all:?}"
    );
    let xml = fs::read_to_string(dir.path().join("j.xml")).unwrap();
    assert!(
        xml.contains("<testcase name=\"keeps[1]\" classname=\"account.deposit.account\""),
        "{xml}"
    );
    // A filter that selects in a file run selects in a directory run.
    let filtered = shiki(dir.path(), &["test", "tests", "--filter", "account/keeps"]);
    assert!(
        stderr(&filtered)
            .ends_with("1 test(s) passed, 1 failed: account.deposit.account/keeps[1]\n"),
        "{filtered:?}"
    );
    let failed = shiki(dir.path(), &["test", "tests", "--failed"]);
    assert_eq!(
        stderr(&failed).lines().last(),
        Some("0 test(s) passed, 1 failed: account.deposit.account/keeps[1]; 1 skipped"),
        "{failed:?}"
    );
}

/// Like cargo test, the output of a passing test is captured and the
/// output of a failing test is shown before its diagnostic; --no-capture
/// streams everything (ADR 0131).
#[test]
fn output_of_passing_tests_is_captured() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("t.shiki"),
        "@test\nfn quiet() effects { Console } {\n  println(\"pass\")\n}\n\n@test\nfn loud() effects { Console } {\n  println(\"fail\")\n  assert 1 == 2\n}\n",
    )
    .unwrap();
    let out = shiki(dir.path(), &["test", "t.shiki"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stdout, b"fail\n");
    let out = shiki(dir.path(), &["test", "t.shiki", "--no-capture"]);
    assert_eq!(out.stdout, b"pass\nfail\n");
    let out = shiki(dir.path(), &["run", "t.shiki", "--no-capture"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}

#[test]
fn explicit_package_tests_resolve_imports_and_only_run_selected_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for sub in ["src", "tests/nested", "dep/src"] {
        fs::create_dir_all(root.join(sub)).unwrap();
    }
    fs::write(
        root.join("shiki.toml"),
        r#"[package]
name = "req"
version = "0.1.0"
[dependencies]
dep = { path = "dep" }
"#,
    )
    .unwrap();
    fs::write(
        root.join("dep/shiki.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        root.join("dep/src/lib.shiki"),
        "pub fn two() -> Int { 2 }\n",
    )
    .unwrap();
    fs::write(root.join("src/main.shiki"), "fn main() {}\n").unwrap();
    fs::write(
        root.join("src/m.shiki"),
        "import dep\npub fn outer() -> Int { dep.two() }\n@test fn unrelated() { assert false }\n",
    )
    .unwrap();
    let file = root.join("tests/a.shiki");
    fs::write(
        &file,
        "import req.m\nimport dep\n@test fn outer() { assert m.outer() == dep.two() }\n@test fn second() { assert true }\n",
    ).unwrap();
    fs::write(
        root.join("tests/nested/b.shiki"),
        "import req.m\n@test fn nested() { assert m.outer() == 2 }\n",
    )
    .unwrap();

    let tests = root.join("tests");
    fs::write(
        tests.join("req.shiki"),
        "import req.m\n@test fn same_name() { assert m.outer() == 2 }\n",
    )
    .unwrap();
    for (cwd, arg, count) in [
        (root, "tests/a.shiki", 2),
        (root, "tests", 4),
        (root, file.to_str().unwrap(), 2),
        (&tests, "a.shiki", 2),
        (&tests, "nested", 1),
        (&tests, "../tests/a.shiki", 2),
    ] {
        let out = shiki(cwd, &["test", arg]);
        assert!(out.status.success(), "{arg}: {out:?}");
        assert_eq!(stderr(&out), format!("{count} test(s) passed\n"), "{arg}");
    }
    let filtered = shiki(root, &["test", "tests/a.shiki", "--filter", "outer"]);
    assert_eq!(stderr(&filtered), "1 test(s) passed; 1 skipped\n");
    let excluded = shiki(root, &["test", "tests", "--filter", "unrelated"]);
    assert!(
        stderr(&excluded).contains("no test name contains"),
        "{excluded:?}"
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&file, root.join("linked.shiki")).unwrap();
        let out = shiki(root, &["test", "linked.shiki"]);
        assert_eq!(stderr(&out), "2 test(s) passed\n");
        // A module imported via a link can supply helpers, but its tests
        // live outside the requested subtree.
        std::os::unix::fs::symlink(root.join("src/m.shiki"), tests.join("helper.shiki")).unwrap();
        fs::write(
            tests.join("linked_helper.shiki"),
            "import helper\n@test fn uses_helper() { assert helper.outer() == 2 }\n",
        )
        .unwrap();
        let out = shiki(root, &["test", "tests"]);
        assert_eq!(stderr(&out), "5 test(s) passed\n");
    }
}

#[test]
fn standalone_test_file_still_resolves_sibling_modules() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("m.shiki"), "pub fn two() -> Int { 2 }\n").unwrap();
    fs::write(
        dir.path().join("a.shiki"),
        "import m\n@test fn outer() { assert m.two() == 2 }\n",
    )
    .unwrap();
    let out = shiki(dir.path(), &["test", "a.shiki"]);
    assert_eq!(stderr(&out), "1 test(s) passed\n");
}

#[test]
fn source_tests_import_a_sibling_named_after_the_package() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("shiki.toml"),
        "[package]\nname = \"geo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(root.join("src/geo.shiki"), "pub fn value() -> Int { 42 }\n").unwrap();
    fs::write(
        root.join("src/u.shiki"),
        "import geo\n@test fn sibling() { assert geo.value() == 42 }\n",
    )
    .unwrap();
    for with_lib in [false, true] {
        if with_lib {
            fs::write(root.join("src/lib.shiki"), "pub fn value() -> Int { 21 }\n").unwrap();
        }
        let out = shiki(root, &["test", "src/u.shiki"]);
        assert!(out.status.success(), "{with_lib}: {out:?}");
        assert_eq!(stderr(&out), "1 test(s) passed\n");
    }
}

#[test]
fn explicit_manifest_runs_the_whole_package() {
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path().join("geo");
    fs::create_dir_all(pkg.join("src")).unwrap();
    fs::create_dir(pkg.join("tests")).unwrap();
    fs::write(
        pkg.join("shiki.toml"),
        "[package]\nname = \"geo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        pkg.join("src/lib.shiki"),
        "pub fn value() -> Int { 42 }\n@test fn unit() { assert value() == 42 }\n",
    )
    .unwrap();
    fs::write(
        pkg.join("tests/a.shiki"),
        "import geo\n@test fn integration() { assert geo.value() == 42 }\n",
    )
    .unwrap();
    for (cwd, arg) in [(dir.path(), "geo/shiki.toml"), (&pkg, "shiki.toml")] {
        let out = shiki(cwd, &["test", arg]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(stderr(&out), "2 test(s) passed\n");
    }
}

#[test]
fn broken_ancestor_only_allows_import_free_standalone_tests() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("examples")).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.shiki"), "pub fn value() -> Int { 42 }\n").unwrap();
    fs::write(
        root.join("examples/solo.shiki"),
        "// import in a comment\n@test fn solo() { assert true }\n",
    )
    .unwrap();
    fs::write(
        root.join("examples/uses.shiki"),
        "import geo\n@test fn uses() { assert geo.value() == 42 }\n",
    )
    .unwrap();
    for broken in [
        "[broken",
        "[dependencies]\nmissing = { path = \"absent\" }",
        "[dependencies]\nmissing = { git = \"https://example.invalid/dep.git\", tag = \"v1.0.0\" }",
    ] {
        fs::write(
            root.join("shiki.toml"),
            format!("[package]\nname = \"geo\"\nversion = \"0.1.0\"\n{broken}\n"),
        )
        .unwrap();
        let out = shiki(root, &["test", "examples/solo.shiki"]);
        assert!(out.status.success(), "{broken}: {out:?}");
        assert_eq!(stderr(&out), "1 test(s) passed\n");
        for arg in [".", "examples/uses.shiki"] {
            let out = shiki(root, &["test", arg]);
            assert!(
                !out.status.success() && stderr(&out).contains("SHK-I004"),
                "{broken} {arg}: {out:?}"
            );
        }
    }
}

const DATABASE: &str = r#"struct One { n: Int }

@before_each
async fn empty() effects { Async, Database } {
  assert (await Db.execute("app", "clear", ())).is_ok()
}

@test async fn reads() effects { Async, Database } {
  let r: Result[Array[One], String] = await Db.query("app", "one", 0)
  assert r == Ok([One { n: 1 }])
}

@test async fn first() effects { Async, Database } {
  assert await Db.execute("app", "add", 1) == Ok(1)
  assert (await Db.execute("app", "add", 1)).is_err()
}

@test async fn second() effects { Async, Database } {
  let r: Result[Array[One], String] = await Db.query("app", "all", ())
  assert r == Ok([])
}
"#;

/// A policy names a database that exists.
fn database(path: &Path) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch("CREATE TABLE job (n INTEGER PRIMARY KEY)")
        .unwrap();
}

const DATABASE_POLICY: &str = r#"{"databases": {"app": {
  "driver": "sqlite", "path": "app.db", "statements": {
    "clear": "DELETE FROM job",
    "one": "SELECT 1 AS n WHERE 0 = ?",
    "add": "INSERT INTO job VALUES (?)",
    "all": "SELECT n FROM job"
  }}}}"#;

#[test]
fn a_policy_grants_the_tests_what_it_grants_a_program() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("db.shiki"), DATABASE).unwrap();
    fs::write(root.join("policy.json"), DATABASE_POLICY).unwrap();
    database(&root.join("app.db"));
    let test = ["test", "db.shiki", "--policy", "policy.json"];
    // The tests share one database, which `@before_each` empties.
    for _ in 0..2 {
        let out = shiki(root, &test);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(stderr(&out), "3 test(s) passed\n");
    }
    // The other options work as without a policy.
    let mut args = test.to_vec();
    args.extend(["--filter", "reads", "--format", "json", "--junit", "r.xml"]);
    let out = shiki(root, &args);
    assert!(out.status.success(), "{out:?}");
    let summary = json_lines(&out).pop().unwrap();
    assert_eq!(
        (&summary["passed"], &summary["skipped"]),
        (&json!(1), &json!(2))
    );
    assert!(root.join("r.xml").is_file());

    // Without a policy nothing is granted, and the advice is an option that
    // `shiki test` takes.
    fs::write(
        root.join("a.shiki"),
        r#"struct One { n: Int }

@test async fn reads() effects { Async, Database } {
  let r: Result[Array[One], String] = await Db.query("app", "one", 0)
  assert r == Ok([One { n: 1 }])
}
"#,
    )
    .unwrap();
    let out = shiki(root, &["test", "a.shiki", "--policy", "policy.json"]);
    assert!(out.status.success(), "{out:?}");
    let out = shiki(root, &["test", "a.shiki"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let text = stderr(&out);
    assert!(
        text.contains("permission denied: Db.query") && text.contains("--policy FILE"),
        "{text}"
    );

    // What the policy leaves out stays denied.
    fs::write(
        root.join("other.shiki"),
        r#"@test async fn network() effects { Async, Network } {
  assert await Http.get("127.0.0.1:9", "/") == Ok("")
}
@test async fn unlisted() effects { Async, Database } {
  assert await Db.execute("app", "drop", ()) == Ok(0)
}
@test async fn input() effects { Async, Console } {
  assert await Cli.stdin() == Ok("")
}
"#,
    )
    .unwrap();
    let out = shiki(root, &["test", "other.shiki", "--policy", "policy.json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let text = stderr(&out);
    for expected in [
        "permission denied: Http.get",
        "permission denied: Db.execute",
        "a test has no program arguments or standard input",
        "0 test(s) passed, 3 failed: network, unlisted, input",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
}

#[test]
fn a_policy_of_the_tests_is_read_like_one_of_a_program() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("t.shiki"), "@test fn passes() { assert true }\n").unwrap();
    fs::write(root.join("bad.json"), r#"{"databasez": {}}"#).unwrap();
    fs::write(root.join("main.shiki"), "fn main() {}\n").unwrap();
    for policy in ["bad.json", "missing.json"] {
        let tested = shiki(root, &["test", "t.shiki", "--policy", policy]);
        let run = shiki(root, &["run", "main.shiki", "--policy", policy]);
        assert_eq!(tested.status.code(), Some(1), "{tested:?}");
        assert_eq!(stderr(&tested), stderr(&run));
    }
    // Compiled tests get no grants, so the option is not silently dropped.
    fs::write(root.join("ok.json"), "{}").unwrap();
    let out = shiki(
        root,
        &["test", "t.shiki", "--target", "jit", "--policy", "ok.json"],
    );
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        stderr(&out).contains("by shiki test on the interpreter"),
        "{out:?}"
    );
}

#[test]
fn temporary_entries_of_a_fixture_live_as_long_as_its_test() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("work")).unwrap();
    fs::write(
        root.join("policy.json"),
        r#"{"files": {"root": "work", "allow": ["read", "create", "modify"], "temp": "tmp"}}"#,
    )
    .unwrap();
    fs::write(
        root.join("t.shiki"),
        r#"@before_each
async fn open() -> String effects { Async, FileSystem } {
  let dir = (await Fs.create_temp_dir("t-")).unwrap_or("")
  assert await Fs.write_text(dir + "/a.txt", "a") == Ok(())
  dir
}

@after_each
async fn close(dir: String) effects { Async, FileSystem } {
  assert await Fs.read_text(dir + "/b.txt") == Ok("b")
}

@test(cases = ["a", "b"])
async fn uses(dir: String, name: String) effects { Async, FileSystem } {
  assert await Fs.read_text(dir + "/a.txt") == Ok("a")
  assert await Fs.write_text(dir + "/b.txt", "b") == Ok(())
}

@test
async fn fails(dir: String) effects { Async, FileSystem } {
  assert await Fs.write_text(dir + "/b.txt", "b") == Ok(())
  assert false
}
"#,
    )
    .unwrap();
    let out = shiki(root, &["test", "t.shiki", "--policy", "policy.json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        stderr(&out).ends_with("2 test(s) passed, 1 failed: fails\n"),
        "{out:?}"
    );
    let left = fs::read_dir(root.join("work/tmp")).unwrap().count();
    assert_eq!(left, 0, "{out:?}");
}

#[test]
fn a_workspace_tests_every_member_with_the_policy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("shiki.toml"),
        "[workspace]\nmembers = [\"alpha\", \"beta\"]\n",
    )
    .unwrap();
    for (name, statement) in [("alpha", "one"), ("beta", "two")] {
        fs::create_dir_all(root.join(name).join("src")).unwrap();
        fs::write(
            root.join(name).join("shiki.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
        )
        .unwrap();
        fs::write(
            root.join(name).join("src/lib.shiki"),
            format!(
                "@test async fn {name}_reads() effects {{ Async, Database }} {{\n  assert (await Db.execute(\"app\", \"{statement}\", ())).is_ok()\n}}\n"
            ),
        )
        .unwrap();
    }
    database(&root.join("app.db"));
    let policy = |statements: &str| {
        fs::write(
            root.join("policy.json"),
            format!(
                r#"{{"databases": {{"app": {{"driver": "sqlite", "path": "app.db", "statements": {{{statements}}}}}}}}}"#
            ),
        )
        .unwrap();
    };
    let one = r#""one": "DELETE FROM job""#;
    policy(one);
    let member = shiki(root, &["test", "-p", "alpha", "--policy", "policy.json"]);
    assert!(member.status.success(), "{member:?}");
    let all = ["test", "--workspace", "--policy", "policy.json"];
    let out = shiki(root, &all);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        stderr(&out).ends_with("workspace test failed for member(s): beta\n"),
        "{out:?}"
    );
    policy(&format!("{one}, {}", one.replace("one", "two")));
    let out = shiki(root, &all);
    assert!(out.status.success(), "{out:?}");
}
