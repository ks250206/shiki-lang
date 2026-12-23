//! `--pipeline auto|core|legacy` and the `SHIKI_PIPELINE_TRACE` route record
//! (ADR 0262, #459): `core` never falls back silently, and a run forced onto a
//! legacy backend is visible in the trace even when its output is correct.

use serde_json::Value;
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

// F16 still requires legacy lowering on both targets. Complex is now Core.
const PROGRAM: &str = "fn add_one(x: Int) -> Int {\n  x + 1\n}\nfn main() effects { Console } {\n  println(if add_one(1) == 2 && 0.5.to_f16().to_f64() == 0.5 { \"式\" } else { \"no\" })\n}\n";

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
        .env_remove("SHIKI_OPT_DISABLE")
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
fn core_refuses_unsupported_targets_before_any_side_effect() {
    let dir = tempdir().unwrap();
    for target in ["interpreter", "js"] {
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
            ("core", "unsupported", Some("core_unsupported"))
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
    assert_eq!(
        route(&build),
        ("core", "unsupported", Some("core_unsupported"))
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
        ("core", "unsupported", Some("core_unsupported"))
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

/// ADR 0263: a program inside the Core subset. Its overflow is guarded by a
/// branch: `run` never takes it, `trap` does, and the diagnostic must point
/// at `a + b` in the BOM + CRLF source exactly as the evaluator's does.
const CORE: &str = "\u{feff}// 選ばれた分岐の加算だけが溢れる\r\nfn choose(flag: Bool, a: Int, b: Int) -> Int {\r\n  if flag { a + b } else { a }\r\n}\r\nfn main() {\r\n  let r = choose(FLAG, Int.MAX, 1)\r\n}\r\n";

fn core_dir(flag: bool) -> tempfile::TempDir {
    let dir = tempdir().unwrap();
    let text = CORE.replace("FLAG", if flag { "true" } else { "false" });
    fs::write(dir.path().join("main.shiki"), text).unwrap();
    dir
}

#[test]
fn interpreter_core_path_runs_core_programs_once_on_core() {
    let dir = core_dir(false);
    for (pipeline, requested, route_name) in [
        (Some("core"), "core", "core"),
        (None, "auto", "core"),
        (Some("legacy"), "legacy", "legacy"),
    ] {
        let mut args = vec!["run", "@"];
        if let Some(p) = pipeline {
            args.extend(["--pipeline", p]);
        }
        let run = shiki(dir.path(), &args, &[]);
        assert_eq!(
            (run.status, run.stdout.as_str(), run.stderr.as_str()),
            (0, "", ""),
            "{pipeline:?}"
        );
        assert_eq!(route(&run), (requested, route_name, None));
    }
}

#[test]
fn branch_selected_overflow_traps_on_core_at_the_original_expression() {
    let dir = core_dir(true);
    let text = fs::read_to_string(dir.path().join("main.shiki")).unwrap();
    let start = text.find("a + b").unwrap();
    let mut seen = vec![];
    for pipeline in ["core", "auto", "legacy"] {
        let run = shiki(
            dir.path(),
            &["run", "@", "--pipeline", pipeline, "--format=json"],
            &[],
        );
        assert_eq!((run.status, run.stdout.as_str()), (1, ""), "{pipeline}");
        let d: Value = serde_json::from_str(&run.stderr).unwrap();
        assert_eq!(d["code"], "SHK-R001");
        assert_eq!(d["span"]["startByte"], start);
        assert_eq!(d["span"]["endByte"], start + "a + b".len());
        let expected = if pipeline == "legacy" {
            "legacy"
        } else {
            "core"
        };
        assert_eq!(route(&run).1, expected, "{pipeline}");
        seen.push(run.stderr);
    }
    assert!(seen.windows(2).all(|w| w[0] == w[1]), "{seen:?}");
}

#[test]
fn core_ir_dump_is_deterministic_and_refuses_what_core_cannot_lower() {
    let dir = core_dir(true);
    let out = dir.path().join("main.core");
    let first = shiki(
        dir.path(),
        &[
            "build",
            "@",
            "--target",
            "core-ir",
            "-o",
            out.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!((first.status, first.stderr.as_str()), (0, ""));
    let stdout = shiki(dir.path(), &["build", "@", "--target", "core-ir"], &[]);
    assert_eq!(stdout.status, 0);
    let dump = fs::read_to_string(&out).unwrap();
    assert_eq!(dump, stdout.stdout);
    assert!(dump.starts_with("shiki-core v1 sources 1\n"), "{dump}");
    assert!(dump.contains("checked_add v1, v2 [trap]"), "{dump}");
    // `F64` lowers since ADR 0288; or-patterns still do not.
    let refused = tempdir().unwrap();
    fs::write(
        refused.path().join("main.shiki"),
        "fn main() effects { Console } {\n  println(match 1 { 1 | 2 => 0, _ => 1 })\n}\n",
    )
    .unwrap();
    let unsupported = shiki(
        refused.path(),
        &["build", "@", "--target", "core-ir", "--format=json"],
        &[],
    );
    assert_eq!(unsupported.status, 1);
    let d: Value = serde_json::from_str(&unsupported.stderr).unwrap();
    assert_eq!(d["code"], "SHK-B001");
    assert!(d["message"].as_str().unwrap().contains("core-ir"), "{d}");
}

/// `shiki build --bindings` without `--target` routes to the native library
/// build, so `core` refuses it as native (not wasm) and writes nothing.
#[test]
fn core_refuses_bindings_builds_as_the_native_target() {
    let dir = tempdir().unwrap();
    let out = dir.path().join("lib.py");
    let build = shiki(
        dir.path(),
        &[
            "build",
            "@",
            "--bindings",
            "python",
            "--pipeline",
            "core",
            "--format=json",
            "-o",
            out.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(build.status, 1, "{}", build.stderr);
    assert_eq!(build.stdout, "");
    assert!(!out.exists());
    let d: Value = serde_json::from_str(&build.stderr).unwrap();
    assert_eq!(d["code"], "SHK-B001", "{d}");
    assert!(d["message"].as_str().unwrap().contains("native"), "{d}");
    assert_eq!(
        route(&build),
        ("core", "unsupported", Some("core_pipeline_not_wired"))
    );
    assert_eq!(build.trace[0]["target"], "native");
    assert_eq!(build.trace[0]["command"], "build");
}

/// The Core IR dump has no bindings: the pair is refused before anything
/// is written to `-o`.
#[test]
fn core_ir_target_refuses_bindings_without_writing_output() {
    let dir = core_dir(true);
    for bindings in ["python", "typescript"] {
        let out = dir.path().join("main.core");
        let build = shiki(
            dir.path(),
            &[
                "build",
                "@",
                "--target",
                "core-ir",
                "--bindings",
                bindings,
                "--format=json",
                "-o",
                out.to_str().unwrap(),
            ],
            &[],
        );
        assert_eq!(build.status, 1, "{bindings}: {}", build.stderr);
        assert_eq!(build.stdout, "");
        assert!(!out.exists(), "{bindings} wrote {}", out.display());
        let d: Value = serde_json::from_str(&build.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B001", "{d}");
        let message = d["message"].as_str().unwrap();
        assert!(
            message.contains("core-ir") && message.contains("--bindings"),
            "{d}"
        );
        assert!(build.trace.is_empty(), "{:?}", build.trace);
    }
}

/// Monomorphized generics and trait objects (ADR 0265): the overflow inside
/// `Int.score`, reached through `dyn Score`, is the same on every pipeline,
/// and the dump keeps the dynamic call and the instance provenance.
const DYN: &str = "trait Score {\n  fn score(self: Self) -> Int\n  fn twice(self: Self) -> Int { self.score() + self.score() }\n}\nimpl Score for Int {\n  fn score(self: Self) -> Int { self + 1 }\n}\nimpl Score for Bool {\n  fn score(self: Self) -> Int { if self { 10 } else { 20 } }\n}\nfn id[T](x: T) -> T { x }\nfn first(s: dyn Score) -> Int { s.score() }\nfn main() {\n  let b: dyn Score = id(true)\n  let ok = first(b) + id(1)\n  let s: dyn Score = Int.MAX\n  let r = first(s)\n}\n";

#[test]
fn trait_object_overflow_traps_identically_on_core() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), DYN).unwrap();
    let start = DYN.find("self + 1").unwrap();
    let mut seen = vec![];
    for (pipeline, expected) in [("core", "core"), ("auto", "core"), ("legacy", "legacy")] {
        for format in ["--format=json", ""] {
            let mut args = vec!["run", "@", "--pipeline", pipeline];
            if !format.is_empty() {
                args.push(format);
            }
            let run = shiki(dir.path(), &args, &[]);
            assert_eq!((run.status, run.stdout.as_str()), (1, ""), "{pipeline}");
            assert_eq!(route(&run).1, expected, "{pipeline}");
            if format == "--format=json" {
                let d: Value = serde_json::from_str(&run.stderr).unwrap();
                assert_eq!(d["code"], "SHK-R001");
                assert_eq!(d["span"]["startByte"], start);
            }
            seen.push((format, run.stderr));
        }
    }
    for format in ["--format=json", ""] {
        let runs: Vec<_> = seen.iter().filter(|(f, _)| *f == format).collect();
        assert!(runs.windows(2).all(|w| w[0].1 == w[1].1), "{runs:?}");
    }
    let dump = shiki(dir.path(), &["build", "@", "--target", "core-ir"], &[]);
    assert_eq!(dump.status, 0, "{}", dump.stderr);
    for needle in [
        "call dyn v0.f",
        "make_dyn v",
        "  instance h0 [dyn tr0]\n",
        "  instance h0 [Int]\n",
    ] {
        assert!(dump.stdout.contains(needle), "{needle}: {}", dump.stdout);
    }
}

#[test]
fn shiki_opt_disable_controls_core_run_and_core_ir_dump() {
    let dir = tempdir().unwrap();
    let src = "fn main() effects { Console } {\n  let dead = [1, 2].push(3)\n  let ans = if false { Int.MAX + 1 } else { 20 + 22 }\n  println(ans)\n}\n";
    fs::write(dir.path().join("main.shiki"), src).unwrap();

    let opt_dump = shiki(dir.path(), &["build", "@", "--target", "core-ir"], &[]);
    assert_eq!(opt_dump.status, 0, "{}", opt_dump.stderr);
    assert!(
        opt_dump.stdout.contains("const 42 [total]"),
        "{}",
        opt_dump.stdout
    );
    assert!(!opt_dump.stdout.contains("push "), "{}", opt_dump.stdout);

    let unopt_dump = shiki(
        dir.path(),
        &["build", "@", "--target", "core-ir"],
        &[("SHIKI_OPT_DISABLE", "all")],
    );
    assert_eq!(unopt_dump.status, 0, "{}", unopt_dump.stderr);
    assert!(unopt_dump.stdout.contains("push "), "{}", unopt_dump.stdout);
    assert!(opt_dump.stdout.len() < unopt_dump.stdout.len());

    for env in [&[][..], &[("SHIKI_OPT_DISABLE", "all")][..]] {
        let run = shiki(dir.path(), &["run", "@", "--pipeline", "core"], env);
        assert_eq!(
            (run.status, run.stdout.as_str(), run.stderr.as_str()),
            (0, "42\n", "")
        );
        assert_eq!(route(&run), ("core", "core", None));
    }

    for args in [
        &["run", "@", "--pipeline", "core", "--format=json"][..],
        &["build", "@", "--target", "core-ir", "--format=json"][..],
    ] {
        let bad = shiki(dir.path(), args, &[("SHIKI_OPT_DISABLE", "unknown-pass")]);
        assert_eq!(bad.status, 1, "{args:?}: {}", bad.stderr);
        let d: Value = serde_json::from_str(&bad.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B001", "{d}");
        assert!(
            d["message"].as_str().unwrap().contains("unknown-pass"),
            "{d}"
        );
    }
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn native_stage0_explains_only_the_published_route() {
    let dir = tempdir().unwrap();
    let path = dir.path();
    let src = path.join("main.shiki");
    let out = path.join("app.exe");
    let build = |pipeline| {
        shiki(
            path,
            &[
                "build",
                "@",
                "--frontend",
                "stage0",
                "--target",
                "native",
                "--pipeline",
                pipeline,
                "--explain",
                "--format=json",
                "-o",
                out.to_str().unwrap(),
            ],
            &[],
        )
    };
    fs::write(&src, "fn main() {}").unwrap();
    let direct = build("core");
    assert_eq!(direct.status, 0, "{}", direct.stderr);
    assert_eq!(route(&direct), ("core", "core", None));
    assert_eq!(direct.trace[0]["frontend"], "stage0");
    assert!(direct.stderr.contains("Cranelift"));
    fs::write(
        &src,
        "async fn main() effects { Async, Console } { let args = await Cli.args() }",
    )
    .unwrap();
    // The default refuses the program where it stands, and leaves the last
    // good build alone (ADR 0368).
    let before = fs::read(&out).unwrap();
    let refused = build("auto");
    assert_eq!(refused.status, 1, "{}", refused.stderr);
    assert_eq!(refused.stdout, "");
    assert_eq!(
        route(&refused),
        ("auto", "unsupported", Some("core_unsupported"))
    );
    let d: Value = serde_json::from_str(&refused.stderr).unwrap();
    assert_eq!(
        (&d["severity"], &d["code"]),
        (&"error".into(), &"SHK-B001".into())
    );
    assert_eq!(d["feature"], refused.trace[0]["feature"]);
    assert_eq!(d["span"], refused.trace[0]["span"]);
    assert_eq!(d["span"]["file"], src.to_str().unwrap());
    assert!(d["span"]["endByte"].as_u64() > d["span"]["startByte"].as_u64());
    assert!(!refused.stderr.contains("bundled runner"));
    assert_eq!(fs::read(&out).unwrap(), before);
}

/// The magic at the start of the program that a bundled runner carries.
fn bundled(path: &Path) -> bool {
    let marker = b"SHIKI_BUNDLE_V1\0";
    let bytes = fs::read(path).unwrap();
    bytes.windows(marker.len()).any(|w| w == marker)
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn only_an_explicit_legacy_build_bundles_the_runner() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let source = "async fn main() effects { Async, Console } { let args = await Cli.args(); println(args.unwrap().len()) }";
    fs::write(root.join("main.shiki"), source).unwrap();
    let out = root.join("app.exe");
    let build = |extra: &[&str], env: &[(&str, &str)]| {
        let _ = fs::remove_file(&out);
        let mut args = vec![
            "build",
            "@",
            "--frontend",
            "stage0",
            "--target",
            "native",
            "-o",
        ];
        args.push(out.to_str().unwrap());
        args.extend(extra);
        shiki(root, &args, env)
    };
    // Neither the default nor any other spelling of it publishes a file.
    for (extra, env) in [
        (&[][..], &[][..]),
        (&["--pipeline", "auto"][..], &[][..]),
        (&["--explain"][..], &[][..]),
        (&[][..], &[("SHIKI_PIPELINE", "auto")][..]),
        (&["--pipeline", "core"][..], &[][..]),
    ] {
        let run = build(extra, env);
        assert_eq!((run.status, run.stdout.as_str()), (1, ""), "{extra:?}");
        assert_eq!(route(&run).1, "unsupported", "{extra:?}");
        let at = format!("{}:1:", root.join("main.shiki").display());
        assert!(run.stderr.starts_with(&at), "{}", run.stderr);
        assert!(run.stderr.contains("error[SHK-B001]: "), "{}", run.stderr);
        assert!(!run.stderr.contains("SHK-B007"), "{}", run.stderr);
        assert!(!out.exists(), "{extra:?} wrote a file");
    }
    for (extra, env) in [
        (&["--pipeline", "legacy"][..], &[][..]),
        (&[][..], &[("SHIKI_PIPELINE", "legacy")][..]),
    ] {
        let run = build(extra, env);
        assert_eq!(run.status, 0, "{}", run.stderr);
        assert_eq!(route(&run), ("legacy", "legacy", None));
        assert_eq!(run.stderr.lines().count(), 1, "{}", run.stderr);
        assert!(run.stderr.starts_with("warning[SHK-B007]: "));
        for part in ["deprecated", "drop the option", "shiki run"] {
            assert!(run.stderr.contains(part), "{part}: {}", run.stderr);
        }
        assert!(bundled(&out));
        let app = Command::new(&out).output().unwrap();
        assert_eq!(app.stdout, b"0\n", "{app:?}");
        // One JSON object, and the build record stays alone on stdout.
        let run = build(&[extra, &["--format=json"]].concat(), env);
        let d: Value = serde_json::from_str(&run.stderr).unwrap();
        assert_eq!(d["severity"], "warning");
        assert_eq!(d["code"], "SHK-B007");
        let record: Value = serde_json::from_str(&run.stdout).unwrap();
        assert_eq!(record["backend"], "native");
    }
    // Direct output has neither the warning nor the runner.
    fs::write(
        root.join("main.shiki"),
        "fn main() effects { Console } { println(1) }",
    )
    .unwrap();
    let run = build(&[], &[]);
    assert_eq!((run.status, run.stderr.as_str()), (0, ""));
    assert_eq!(route(&run), ("auto", "core", None));
    assert!(!bundled(&out));
}

#[cfg(unix)]
#[test]
fn native_core_refuses_an_unqualified_stage2_handoff() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("main.shiki"), "fn main() {}").unwrap();
    let compiler = root.join("compiler");
    fs::write(
        &compiler,
        "#!/bin/sh\ntest \"$1\" = build || exit 42\n: >\"$SHIKI_STAGE2_HANDOFF\"\n",
    )
    .unwrap();
    fs::set_permissions(&compiler, fs::Permissions::from_mode(0o700)).unwrap();
    let dest = root.join("app.o");
    let args = [
        "build",
        "@",
        "--target",
        "native",
        "--pipeline",
        "core",
        "-o",
        dest.to_str().unwrap(),
    ];
    let stage = ("SHIKI_STAGE2_BIN", compiler.to_str().unwrap());
    let refused = shiki(root, &args, &[stage, ("SHIKI_FRONTEND", "")]);
    assert_eq!(refused.status, 1, "{}", refused.stderr);
    assert_eq!(
        route(&refused),
        ("core", "unsupported", Some("core_unsupported"))
    );
    assert_eq!(refused.trace[0]["frontend"], "stage2");
    assert!(!dest.exists());
    let explicit = shiki(root, &args, &[stage, ("SHIKI_FRONTEND", "stage0")]);
    assert_eq!(explicit.status, 0, "{}", explicit.stderr);
    assert_eq!(route(&explicit), ("core", "core", None));
    assert_eq!(explicit.trace[0]["frontend"], "stage0");
    assert!(dest.is_file());
}

#[cfg(unix)]
#[test]
fn native_preflight_does_not_select_stage2_for_the_host_build() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("main.shiki"), "fn main() {}").unwrap();
    let compiler = root.join("compiler");
    fs::write(&compiler, "#!/bin/sh\ntest \"$1\" = check\n").unwrap();
    fs::set_permissions(&compiler, fs::Permissions::from_mode(0o700)).unwrap();
    let out = root.join("app.exe");
    let host = shiki(
        root,
        &[
            "build",
            "@",
            "--target",
            "native",
            "--pipeline",
            "core",
            "--explain",
            "--format=json",
            "-o",
            out.to_str().unwrap(),
        ],
        &[
            ("SHIKI_STAGE2_BIN", compiler.to_str().unwrap()),
            ("SHIKI_FRONTEND", ""),
            ("SHIKI_TEST_FORCE_LEGACY_FALLBACK", "1"),
        ],
    );
    assert_eq!(host.status, 0, "{}", host.stderr);
    assert_eq!(
        route(&host),
        ("core", "legacy_fallback", Some("forced_legacy_fallback"))
    );
    assert_eq!(host.trace[0]["frontend"], "stage0");
    let note: Value = serde_json::from_str(&host.stderr).unwrap();
    assert_eq!(note["frontend"], "stage0");
    assert!(out.is_file());
}
