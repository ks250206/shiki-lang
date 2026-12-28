//! Phase 17.3d integration and parity tests (ADR 0405, #728):
//! - `linear struct` / `linear enum`: every rule in
//!   `fixtures/phase17-linear.txt`, accepted and rejected (defer, errdefer,
//!   `?`, return, break, continue, loop re-entry, branches, discards,
//!   overwriting, temporaries, double consumption, transitive linearity)
//! - `use <-` and closures that borrow or consume outer handles through
//!   `local` and `local once` callbacks, and what those callbacks may not do
//! - The order in which `defer` and `errdefer` consume linear values
//! - Cross-module linear types and incremental cache invalidation
//! - Stage 0-only `SHK-B002` (one file, cross-module, f-strings)
//! - Execution parity (Core VM, Native Core, WasmGC, JS Core) with strict
//!   direct Stage 2 traces.
#![cfg(not(target_family = "wasm"))]

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const CASES: &str = include_str!("fixtures/phase17-linear.txt");
const PARITY: &str = include_str!("fixtures/phase17-linear.shiki");
const PARITY_OUT: &str = include_str!("fixtures/phase17-linear.out");
const CALLBACKS: &str = include_str!("fixtures/phase17-callbacks.shiki");
const CALLBACKS_OUT: &str = include_str!("fixtures/phase17-callbacks.out");

fn stage2_bin() -> Option<Option<PathBuf>> {
    let found = if cfg!(shiki_embedded_stage2) {
        Some(None)
    } else {
        std::env::var_os("SHIKI_TEST_STAGE2")
            .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
            .map(|s| Some(fs::canonicalize(s).expect("Stage 2 binary path")))
    };
    if found.is_none() && std::env::var("SHIKI_REQUIRE_STAGE2_TESTS").as_deref() == Ok("1") {
        panic!("SHIKI_REQUIRE_STAGE2_TESTS=1 is set but no Stage 2 binary was provided");
    }
    if found.is_none() {
        eprintln!("skipping Stage 2 test (no Stage 2 binary)");
    }
    found
}

fn shiki_cmd(dir: &Path, stage2: Option<&Path>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"));
    for name in [
        "SHIKI_NO_CACHE",
        "SHIKI_FRONTEND",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_STAGE2_BIN",
        "SHIKI_TEST_EMITTER",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_STAGE2_OFFLINE",
        "SHIKI_STAGE2_REGISTRY",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
    ] {
        cmd.env_remove(name);
    }
    if let Some(bin) = stage2 {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd
}

fn run_stage2(dir: &Path, stage: &Option<PathBuf>, args: &[&str]) -> Output {
    shiki_cmd(dir, stage.as_deref())
        .args(args)
        .output()
        .unwrap()
}

fn run_stage0(dir: &Path, args: &[&str]) -> Output {
    shiki_cmd(dir, None)
        .env("SHIKI_FRONTEND", "stage0")
        .args(args)
        .output()
        .unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// `(name, expected, source)`: `expected` is `OK`, or a code and a part of the
/// message. `=== PRELUDE` starts a group that shares the declarations after it.
fn cases() -> Vec<(String, String, String)> {
    let mut out = vec![];
    let mut prelude = String::new();
    for block in CASES.split("\n=== ").skip(1) {
        let (head, body) = block.split_once('\n').unwrap();
        if head == "PRELUDE" {
            prelude = format!("{body}\n");
            continue;
        }
        let (name, expected) = head.split_once(" | ").unwrap();
        out.push((name.into(), expected.into(), format!("{prelude}{body}\n")));
    }
    out
}

/// Run `check` on every case, a few at a time, and report all failures.
fn each_case(check: impl Fn(&Path, &str, &str) -> Result<(), String> + Sync) {
    let dir = tempfile::tempdir().unwrap();
    let cases = cases();
    assert!(cases.len() > 180, "only {} cases were read", cases.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failures = std::sync::Mutex::new(vec![]);
    std::thread::scope(|s| {
        for worker in 0..3 {
            let home = dir.path().join(format!("w{worker}"));
            fs::create_dir_all(&home).unwrap();
            let (cases, next, failures, check) = (&cases, &next, &failures, &check);
            s.spawn(move || {
                while let Some((name, expected, source)) =
                    cases.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    let file = home.join(format!("{name}.shiki"));
                    fs::write(&file, source).unwrap();
                    if let Err(e) = check(&home, file.to_str().unwrap(), expected) {
                        failures.lock().unwrap().push(format!("{name}: {e}"));
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

fn trace_rows(path: &Path, label: &str) -> Vec<Value> {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{label}: no trace: {e}"));
    let rows: Vec<Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{label}: {e}: {l}")))
        .collect();
    assert!(!rows.is_empty(), "{label}: the trace is empty");
    rows
}

/// The command ran on Core from the Stage 2 front end, with no handoff.
fn assert_direct_stage2_core_trace(path: &Path, label: &str, command: &str, target: &str) {
    for row in trace_rows(path, label) {
        assert_eq!(row["frontend"], "stage2", "{label}: {row}");
        assert_eq!(row["actualRoute"], "core", "{label}: {row}");
        assert_eq!(row["command"], command, "{label}: {row}");
        assert_eq!(row["target"], target, "{label}: {row}");
        let events = row.get("events").and_then(|e| e.as_array());
        if command == "run" {
            assert!(events.is_some(), "{label}: no events in {row}");
        } else {
            assert!(row["reason"].is_null(), "{label}: {row}");
        }
        for e in events.into_iter().flatten() {
            let kind = e["event"]
                .as_str()
                .unwrap_or_else(|| panic!("{label}: event without a name: {e}"));
            assert!(
                !matches!(kind, "" | "handoff" | "fallback" | "unsupported"),
                "{label}: unexpected event {kind:?} in {row}"
            );
        }
    }
}

/// Run `source` on the four Core targets and compare the output.
fn assert_parity(stage: &Option<PathBuf>, name: &str, source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    let file = format!("{name}.shiki");
    fs::write(dir.path().join(&file), source).unwrap();
    let runs: [(&str, &[&str]); 3] = [
        ("interpreter", &["run"]),
        ("wasm-gc", &["run", "--target", "wasm-gc"]),
        ("js", &["run", "--target", "js"]),
    ];
    for (target, args) in runs {
        let label = format!("{name} on {target}");
        let trace = dir.path().join(format!("{target}.jsonl"));
        let out = shiki_cmd(dir.path(), stage.as_deref())
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args(args)
            .arg(&file)
            .output()
            .unwrap();
        assert!(out.status.success(), "{label}:\n{}", stderr(&out));
        assert_eq!(stdout(&out), expected, "{label}");
        assert_direct_stage2_core_trace(&trace, &label, "run", target);
    }
    let label = format!("{name} on native");
    let exe = dir.path().join(format!("{name}-native"));
    let trace = dir.path().join("native.jsonl");
    let build = shiki_cmd(dir.path(), stage.as_deref())
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .args(["build", "--target", "native", &file, "-o"])
        .arg(&exe)
        .output()
        .unwrap();
    assert!(build.status.success(), "{label}:\n{}", stderr(&build));
    assert_direct_stage2_core_trace(&trace, &label, "build", "native");
    let out = Command::new(&exe).output().unwrap();
    assert!(out.status.success(), "{label}:\n{}", stderr(&out));
    assert_eq!(stdout(&out), expected, "{label}");
}

#[test]
fn every_rule_accepts_and_rejects_what_it_says() {
    let Some(stage) = stage2_bin() else { return };
    each_case(|dir, file, expected| {
        let out = run_stage2(dir, &stage, &["check", file]);
        let text = stderr(&out);
        let Some((code, message)) = expected.split_once(' ') else {
            return if out.status.success() {
                Ok(())
            } else {
                Err(format!("expected no error, got:\n{text}"))
            };
        };
        if !out.status.success() && text.contains(code) && text.contains(message) {
            Ok(())
        } else {
            Err(format!("expected {expected:?}, got:\n{text}"))
        }
    });
}

/// Stage 0 knows none of these programs, so it must name the missing stage
/// for each one instead of accepting it or reporting another error.
#[test]
fn stage0_only_refuses_every_accepted_case() {
    each_case(|dir, file, expected| {
        if expected != "OK" {
            return Ok(());
        }
        let out = run_stage0(dir, &["check", file]);
        let text = stderr(&out);
        if !out.status.success() && text.contains("SHK-B002") {
            Ok(())
        } else {
            Err(format!("expected SHK-B002, got:\n{text}"))
        }
    });
}

#[test]
fn stage0_only_refuses_across_modules_and_with_f_strings() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main.shiki");
    let refuse = |label: &str, reason: &str| {
        let out = run_stage0(dir.path(), &["check", main.to_str().unwrap()]);
        let text = stderr(&out);
        assert!(!out.status.success(), "{label}: Stage 0 accepted it");
        assert!(
            text.contains("SHK-B002") && text.contains(reason),
            "{label}: expected SHK-B002 for {reason:?}, got:\n{text}"
        );
    };

    // A linear type in an imported module, with f-strings on both sides.
    fs::write(
        dir.path().join("tokens.shiki"),
        "module tokens\npub linear struct Tok { id: Int }\npub fn make(n: Int) -> Tok { let _ = f\"{n}\"; Tok { id: n } }\npub fn close(t: Tok) -> Int { let Tok { id } = t; id }\n",
    )
    .unwrap();
    fs::write(
        &main,
        "import tokens\nfn main() effects { Console } { println(f\"{tokens.close(tokens.make(1))}\") }\n",
    )
    .unwrap();
    refuse("linear import", "linear type declaration");

    // The handle, the callback and the borrow are in three modules, and only
    // an f-string mentions the handle.
    fs::write(
        dir.path().join("handles.shiki"),
        "module handles\npub affine struct Fd { pub id: Int }\npub fn open(id: Int) -> Fd { Fd { id } }\npub fn shut(f: Fd) -> Int { f.id }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("calls.shiki"),
        "module calls\npub fn with(n: Int, local f: fn(Int) -> String) -> String { f(n) }\n",
    )
    .unwrap();
    for (label, body) in [
        (
            "use across modules",
            "let s = {\n    use x <- calls.with(3)\n    f\"{fd.id} {x}\"\n  }",
        ),
        (
            "closure across modules",
            "let s = calls.with(3, fn(x) { f\"{fd.id} {x}\" })",
        ),
    ] {
        fs::write(
            &main,
            format!(
                "import handles\nimport calls\nfn main() effects {{ Console }} {{\n  let fd = handles.open(1)\n  {body}\n  println(s)\n  println(handles.shut(fd))\n}}\n"
            ),
        )
        .unwrap();
        refuse(label, "non-escaping callback borrow");
        if let Some(stage) = stage2_bin() {
            let out = run_stage2(dir.path(), &stage, &["run", "main.shiki"]);
            assert!(out.status.success(), "{label}:\n{}", stderr(&out));
            assert_eq!(stdout(&out), "1 3\n1\n", "{label}");
        }
    }

    // Edition 2026 programs with the same parts and no borrow still run.
    fs::write(
        &main,
        "import handles\nfn with(n: Int, local f: fn(Int) -> Int) -> Unit { let _ = n; () }\nfn main() effects { Console } {\n  let fd = handles.open(1)\n  with(3, fn(x) { x + 1 })\n  let linear = 2\n  let once = 3\n  println(handles.shut(fd) + linear + once)\n}\n",
    )
    .unwrap();
    let out = run_stage0(dir.path(), &["run", main.to_str().unwrap()]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out), "6\n");
}

#[test]
fn cleanups_consume_linear_values_alike_on_every_core_target() {
    let Some(stage) = stage2_bin() else { return };
    assert_parity(&stage, "linear", PARITY, PARITY_OUT);
}

#[test]
fn callbacks_borrow_outer_handles_alike_on_every_core_target() {
    let Some(stage) = stage2_bin() else { return };
    assert_parity(&stage, "callbacks", CALLBACKS, CALLBACKS_OUT);
}

/// The guide examples marked `stage2`, which the Stage 0 `guide` test skips,
/// run and print what the page shows.
#[test]
fn stage2_guide_examples_run_as_shown() {
    let Some(stage) = stage2_bin() else { return };
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    let mut count = 0;
    for page in [
        "guide/typestate.md",
        "en/guide/local-views.md",
        "en/guide/errors.md",
    ] {
        let text = fs::read_to_string(docs.join(page)).unwrap();
        for example in text.split("\n```shiki stage2\n").skip(1) {
            let (source, rest) = example.split_once("\n```\n").unwrap();
            let label = format!("{page}:\n{source}");
            let expected = ["```text title=\"Output\"\n", "```text title=\"実行結果\"\n"]
                .iter()
                .find_map(|fence| rest.trim_start().strip_prefix(fence))
                .and_then(|output| output.split_once("```"))
                .unwrap_or_else(|| panic!("no output after {label}"))
                .0;
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("page.shiki"), format!("{source}\n")).unwrap();
            let out = run_stage2(dir.path(), &stage, &["run", "page.shiki"]);
            assert!(out.status.success(), "{label}\n{}", stderr(&out));
            assert_eq!(stdout(&out), expected, "{label}");
            let out = run_stage0(dir.path(), &["check", "page.shiki"]);
            assert!(stderr(&out).contains("SHK-B002"), "{label}");
            count += 1;
        }
    }
    assert_eq!(count, 11);
}

/// A linear type is `affine` in Core, so the verifiers track what a `local`
/// callback borrows. Only a separate Stage 2 binary can print its Core.
#[test]
fn core_marks_linear_types_and_local_callbacks() {
    let Some(Some(stage)) = stage2_bin() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("linear.shiki"), PARITY).unwrap();
    let out = Command::new(stage)
        .current_dir(dir.path())
        .args([
            "build",
            "--emit",
            "core",
            "linear.shiki",
            "-o",
            "linear.core",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let core = fs::read_to_string(dir.path().join("linear.core")).unwrap();
    for (name, affine) in [
        ("\"@::Tx\"", true),
        ("\"@::Slot\"", true),
        ("\"@::Fd\"", true),
        ("\"Result\"", false),
    ] {
        let line = core
            .lines()
            .find(|l| (l.starts_with("record ") || l.starts_with("enum ")) && l.contains(name))
            .unwrap_or_else(|| panic!("no {name} in:\n{core}"));
        assert_eq!(line.ends_with(" affine"), affine, "{line}");
    }
    assert!(
        core.lines()
            .any(|l| l.starts_with("  param ") && l.contains(": fn(") && l.ends_with(" local")),
        "no local callback in:\n{core}"
    );
}

/// Writes `tokens.shiki` and checks `main.shiki`, which imports it. `expected`
/// is a part of the error, if there is one. The result has the cache trace.
fn cached_check(
    dir: &Path,
    stage: &Option<PathBuf>,
    tokens: &str,
    label: &str,
    expected: Option<&str>,
) -> String {
    fs::write(dir.join("tokens.shiki"), tokens).unwrap();
    let out = shiki_cmd(dir, stage.as_deref())
        .env("SHIKI_CACHE_TRACE", "1")
        .args(["check", "main.shiki"])
        .output()
        .unwrap();
    let text = stderr(&out);
    match expected {
        None => assert!(out.status.success(), "{label}:\n{text}"),
        Some(message) => assert!(
            !out.status.success() && text.contains(message),
            "{label}: expected {message:?}, got:\n{text}"
        ),
    }
    text
}

/// Changing `affine` to `linear` in a module discards the cached result of a
/// module that imports it. No `local` parameter is involved, so the trace can
/// show the hit before the change as well as the miss after it.
#[test]
fn a_type_that_becomes_linear_misses_the_downstream_cache() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    let tokens = |keyword: &str, id: &str| {
        format!(
            "module tokens\npub {keyword} struct Tok {{ pub id: Int }}\npub fn make(n: Int) -> Tok {{ Tok {{ id: {id} }} }}\n"
        )
    };
    fs::write(
        dir.path().join("main.shiki"),
        "import tokens\nfn main() effects { Console } {\n  let t = tokens.make(1)\n  println(t.id)\n}\n",
    )
    .unwrap();
    let check = |label: &str, tokens: String, expected: Option<&str>| {
        cached_check(dir.path(), &stage, &tokens, label, expected)
    };

    let cold = check("cold", tokens("affine", "n"), None);
    assert!(cold.contains("miss module @"), "{cold}");
    let warm = check("warm", tokens("affine", "n"), None);
    assert!(warm.contains("hit graph check"), "{warm}");
    // Another body keeps the interface, so `main` comes from the cache.
    let body = check("body", tokens("affine", "n + 1"), None);
    assert!(
        body.contains("miss module tokens") && body.contains("hit module @"),
        "{body}"
    );
    // The new keyword changes the interface: `main` is checked again and fails.
    let linear = check(
        "linear",
        tokens("linear", "n + 1"),
        Some("'t' is not consumed"),
    );
    assert!(
        linear.contains("miss module @") && !linear.contains("hit module @"),
        "{linear}"
    );
    let again = check("affine again", tokens("affine", "n + 1"), None);
    assert!(again.contains("hit graph check"), "{again}");
}

/// A program with a `local` parameter is checked whole every time (ADR 0252),
/// so a changed contract is seen without any module cache.
#[test]
fn a_changed_callback_contract_is_checked_again_in_full() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        "import tokens\nfn main() effects { Console } {\n  let t = tokens.make(1)\n  println(tokens.with(fn(x) { tokens.close(t) + x }))\n}\n",
    )
    .unwrap();
    for (callback, expected) in [
        ("local once", None),
        ("local", Some("can run more than once or never")),
        ("", Some("closures cannot capture handles")),
        ("local once", None),
    ] {
        let tokens = format!(
            "module tokens\npub linear struct Tok {{ pub id: Int }}\npub fn make(n: Int) -> Tok {{ Tok {{ id: n }} }}\npub fn close(t: Tok) -> Int {{ let Tok {{ id }} = t; id }}\npub fn with({callback} f: fn(Int) -> Int) -> Int {{ f(2) }}\n"
        );
        for run in ["first", "second"] {
            let label = format!("{callback:?} {run}");
            let trace = cached_check(dir.path(), &stage, &tokens, &label, expected);
            if callback.starts_with("local") {
                assert!(!trace.contains("hit module"), "{label}:\n{trace}");
            }
        }
    }
}

/// `shiki lint` and `shiki test` read linear packages through Stage 2.
#[test]
fn lint_and_test_accept_linear_packages() {
    let Some(stage) = stage2_bin() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("t.shiki"),
        "linear struct Tok { id: Int }\nfn close(t: Tok) -> Int { let Tok { id } = t; id }\nfn save(n: Int) -> Result[Int, String] { Ok(n) }\nfn with(local once f: fn() -> Int) -> Int { f() }\n@test\nfn closes() {\n  let t = Tok { id: 3 }\n  let n = {\n    use <- with()\n    close(t)\n  }\n  assert n == 3\n}\nfn main() {\n  save(1)\n  ()\n}\n",
    )
    .unwrap();
    let out = run_stage2(dir.path(), &stage, &["test", "t.shiki"]);
    assert!(out.status.success(), "{}{}", stdout(&out), stderr(&out));
    let out = run_stage2(dir.path(), &stage, &["lint", "t.shiki"]);
    let text = format!("{}{}", stdout(&out), stderr(&out));
    assert!(text.contains("SHK-W011"), "{text}");
    assert!(!text.contains("SHK-B"), "{text}");
}
