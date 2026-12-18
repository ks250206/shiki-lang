//! `--pipeline auto|core|legacy` and the `SHIKI_PIPELINE_TRACE` route record
//! (ADR 0262, #459): `core` never falls back silently, and a run forced onto a
//! legacy backend is visible in the trace even when its output is correct.

use serde_json::Value;
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

const PROGRAM: &str = "fn add_one(x: Int) -> Int {\n  x + 1\n}\nfn main() effects { Console } {\n  println(if add_one(1) == 2 { \"式\" } else { \"no\" })\n}\n";

struct Run {
    status: i32,
    stdout: String,
    stderr: String,
    trace: Vec<Value>,
}

fn shiki(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
    let source = dir.join("main.shiki");
    if !source.exists() {
        fs::write(&source, PROGRAM).unwrap();
    }
    let trace = dir.join("trace.jsonl");
    let _ = fs::remove_file(&trace);
    let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
    command
        .args(args.iter().map(|a| {
            if *a == "@" {
                source.to_str().unwrap()
            } else {
                a
            }
        }))
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK");
    for (key, value) in env {
        command.env(key, value);
    }
    let out = command.output().unwrap();
    let trace = fs::read_to_string(&trace)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    Run {
        status: out.status.code().unwrap(),
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8(out.stderr).unwrap(),
        trace,
    }
}

fn route(run: &Run) -> (&str, &str, Option<&str>) {
    assert_eq!(run.trace.len(), 1, "one route record: {:?}", run.trace);
    let r = &run.trace[0];
    assert_eq!(r["schemaVersion"], 1);
    (
        r["requestedPipeline"].as_str().unwrap(),
        r["actualRoute"].as_str().unwrap(),
        r["reason"].as_str(),
    )
}

#[test]
fn auto_and_legacy_record_the_legacy_routes_without_touching_output() {
    let dir = tempdir().unwrap();
    let auto = shiki(dir.path(), &["run", "@"], &[]);
    assert_eq!(
        (auto.status, auto.stdout.as_str(), auto.stderr.as_str()),
        (0, "式\n", "")
    );
    assert_eq!(
        route(&auto),
        ("auto", "legacy_fallback", Some("core_pipeline_not_wired"))
    );
    assert_eq!(auto.trace[0]["target"], "interpreter");
    assert_eq!(auto.trace[0]["command"], "run");

    let legacy = shiki(dir.path(), &["run", "@", "--pipeline", "legacy"], &[]);
    assert_eq!(
        (
            legacy.status,
            legacy.stdout.as_str(),
            legacy.stderr.as_str()
        ),
        (0, "式\n", "")
    );
    assert_eq!(route(&legacy), ("legacy", "legacy", None));
}

#[test]
fn core_refuses_every_target_before_any_side_effect() {
    let dir = tempdir().unwrap();
    for target in ["interpreter", "native", "wasm", "js"] {
        let run = shiki(
            dir.path(),
            &[
                "run",
                "@",
                "--target",
                target,
                "--pipeline",
                "core",
                "--format=json",
            ],
            &[],
        );
        assert_eq!(run.status, 1, "{target}: {}", run.stderr);
        assert_eq!(run.stdout, "", "{target} ran the program");
        let d: Value = serde_json::from_str(&run.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B001", "{target}: {d}");
        assert!(d["message"].as_str().unwrap().contains("--pipeline core"));
        assert_eq!(
            route(&run),
            ("core", "unsupported", Some("core_pipeline_not_wired"))
        );
        assert_eq!(run.trace[0]["target"], target);
    }
    // The build command is gated the same way, and writes nothing.
    let out = dir.path().join("out.mjs");
    let build = shiki(
        dir.path(),
        &[
            "build",
            "@",
            "--target",
            "js",
            "--pipeline",
            "core",
            "-o",
            out.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(build.status, 1);
    assert!(!out.exists());
    assert_eq!(route(&build).1, "unsupported");
}

/// The completion criterion's hook: a `core` run deliberately pushed onto the
/// legacy evaluator produces correct output, so only the trace reveals it.
#[test]
fn forced_legacy_fallback_is_recorded_from_the_legacy_branch() {
    let dir = tempdir().unwrap();
    let run = shiki(
        dir.path(),
        &["run", "@", "--pipeline", "core"],
        &[("SHIKI_TEST_FORCE_LEGACY_FALLBACK", "1")],
    );
    assert_eq!(
        (run.status, run.stdout.as_str(), run.stderr.as_str()),
        (0, "式\n", "")
    );
    assert_eq!(
        route(&run),
        ("core", "legacy_fallback", Some("forced_legacy_fallback"))
    );
}

#[test]
fn flag_wins_over_environment_and_bad_values_are_usage_errors() {
    let dir = tempdir().unwrap();
    let run = shiki(
        dir.path(),
        &["run", "@", "--pipeline", "legacy"],
        &[("SHIKI_PIPELINE", "core")],
    );
    assert_eq!(run.status, 0);
    assert_eq!(route(&run).1, "legacy");

    let env = shiki(dir.path(), &["run", "@"], &[("SHIKI_PIPELINE", "core")]);
    assert_eq!(env.status, 1);
    assert_eq!(
        route(&env),
        ("core", "unsupported", Some("core_pipeline_not_wired"))
    );

    for (args, env) in [
        (&["run", "@", "--pipeline", "fast"][..], &[][..]),
        (&["run", "@"][..], &[("SHIKI_PIPELINE", "fast")][..]),
        (&["check", "@", "--pipeline", "core"][..], &[][..]),
    ] {
        let run = shiki(dir.path(), args, env);
        assert_eq!(run.status, 2, "{args:?}: {}", run.stderr);
        assert!(run.trace.is_empty());
    }
    // Commands without a pipeline ignore the variable.
    let check = shiki(dir.path(), &["check", "@"], &[("SHIKI_PIPELINE", "fast")]);
    assert_eq!(check.status, 0, "{}", check.stderr);
}

#[test]
fn no_trace_file_means_no_side_channel_output() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("main.shiki");
    fs::write(&source, PROGRAM).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["run", source.to_str().unwrap(), "--pipeline", "auto"])
        .env_remove("SHIKI_PIPELINE_TRACE")
        .output()
        .unwrap();
    assert_eq!(
        (out.stdout.as_slice(), out.stderr.as_slice()),
        ("式\n".as_bytes(), &b""[..])
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
