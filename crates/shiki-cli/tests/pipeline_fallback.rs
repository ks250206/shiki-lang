//! `--pipeline auto|core|legacy` and the `SHIKI_PIPELINE_TRACE` route record
//! (ADR 0262, #459): `core` never falls back silently, and a run forced onto a
//! legacy backend is visible in the trace even when its output is correct.

use serde_json::Value;
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

#[path = "selfhost/emitter.rs"]
mod emitter;

// F16 still requires legacy lowering for the interpreter.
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
    // Interpreting the emitter takes 30 to 60 s for each module in CI, and the
    // WASI tests build about 30. `interpreted_emitter` covers that one.
    let target = args.windows(2).find(|w| w[0] == "--target").map(|w| w[1]);
    if args[0] == "build" && target.is_none_or(|t| t == "wasm") {
        emitter::compiled(&mut command);
    } else {
        command.env_remove("SHIKI_TEST_EMITTER");
    }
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
        if target == "js" {
            fs::write(dir.path().join("main.shiki"), "async fn main() effects { Async, Network, Console } { println(1)\n let _ = await Tcp.exchange(\"127.0.0.1:9\", \"\") }\n").unwrap();
        }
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
        assert!(d["message"].as_str().unwrap().contains(if target == "js" {
            "Tcp.exchange"
        } else {
            "--pipeline core"
        }));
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
fn javascript_rejects_legacy_before_output() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("main.shiki"),
        "fn main() effects { Console } { println(42) }",
    )
    .unwrap();
    for command in ["run", "build", "bench"] {
        for (args, env) in [
            (&["--pipeline", "legacy"][..], &[][..]),
            (&[][..], &[("SHIKI_PIPELINE", "legacy")][..]),
        ] {
            let mut flags = vec![command, "@", "--target", "js", "--format=json"];
            flags.extend(args);
            let run = shiki(dir, &flags, env);
            assert_eq!(run.status, 1, "{}", run.stderr);
            assert!(run.stdout.is_empty());
            let d: Value = serde_json::from_str(&run.stderr).unwrap();
            assert_eq!(d["code"], "SHK-B001");
            assert!(
                d["message"]
                    .as_str()
                    .unwrap()
                    .contains("--pipeline legacy is not supported")
            );
            assert_eq!(
                route(&run),
                ("legacy", "unsupported", Some("legacy_pipeline_unsupported"))
            );
            assert!(!dir.join("main.js").exists());
        }
    }
    let run = shiki(
        dir,
        &["run", "@", "--target", "js", "--pipeline", "core"],
        &[("SHIKI_PIPELINE", "legacy")],
    );
    assert_eq!(run.stdout, "42\n");
    assert_eq!(route(&run).1, "core");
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
    // `F64` lowers since ADR 0288; range patterns still do not.
    let refused = tempdir().unwrap();
    fs::write(
        refused.path().join("main.shiki"),
        "fn main() effects { Console } {\n  println(match 1 { 1..=2 => 0, _ => 1 })\n}\n",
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
fn javascript_refuses_an_older_compilers_handoff() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let root = dir.path();
    let compiler = root.join("compiler");
    fs::write(&compiler, "#!/bin/sh\n: >\"$SHIKI_STAGE2_HANDOFF\"\n").unwrap();
    fs::set_permissions(&compiler, fs::Permissions::from_mode(0o700)).unwrap();
    let dest = root.join("out.mjs");
    let env = [
        ("SHIKI_STAGE2_BIN", compiler.to_str().unwrap()),
        ("SHIKI_FRONTEND", ""),
    ];
    for command in ["run", "build"] {
        for pipeline in ["auto", "core"] {
            let mut args = vec![
                command,
                "@",
                "--target",
                "js",
                "--pipeline",
                pipeline,
                "--format=json",
            ];
            if command == "build" {
                args.extend(["-o", dest.to_str().unwrap()]);
            }
            let run = shiki(root, &args, &env);
            assert_eq!(run.status, 1, "{args:?}: {}", run.stderr);
            assert!(run.stdout.is_empty() && !dest.exists());
            let diagnostic: Value = serde_json::from_str(&run.stderr).unwrap();
            assert_eq!(diagnostic["code"], "SHK-B001", "{diagnostic}");
            assert_eq!(
                route(&run),
                (pipeline, "unsupported", Some("core_unsupported"))
            );
            assert_eq!(run.trace[0]["frontend"], "stage2");
            assert_eq!(run.trace[0]["events"].as_array().unwrap().len(), 1);
            assert_eq!(run.trace[0]["events"][0]["event"], "stage2_rejected");
        }
    }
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

#[cfg(not(target_family = "wasm"))]
struct WasmStructure {
    exports: Vec<String>,
    imports: Vec<(String, String)>,
    custom_sections: Vec<String>,
    memory_count: u32,
    data_blobs: Vec<Vec<u8>>,
}

#[cfg(not(target_family = "wasm"))]
fn inspect_wasm_structure(bytes: &[u8]) -> WasmStructure {
    use wasmparser::{Parser, Payload, Validator};
    assert!(
        bytes.starts_with(b"\0asm\x01\0\0\0"),
        "expected core Wasm module header"
    );
    Validator::new()
        .validate_all(bytes)
        .expect("direct Wasm module must validate");
    let mut exports = Vec::new();
    let mut imports = Vec::new();
    let mut custom_sections = Vec::new();
    let mut memory_count = 0;
    let mut data_blobs = Vec::new();
    for part in Parser::new(0).parse_all(bytes) {
        match part.expect("valid wasm payload") {
            Payload::ExportSection(section) => {
                for export in section {
                    exports.push(export.expect("valid export").name.to_owned());
                }
            }
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    let import = import.expect("valid import");
                    imports.push((import.module.to_owned(), import.name.to_owned()));
                }
            }
            Payload::CustomSection(section) => {
                custom_sections.push(section.name().to_owned());
            }
            Payload::MemorySection(section) => {
                memory_count += section.count();
            }
            Payload::DataSection(section) => {
                for segment in section {
                    data_blobs.push(segment.expect("valid data segment").data.to_vec());
                }
            }
            _ => {}
        }
    }
    WasmStructure {
        exports,
        imports,
        custom_sections,
        memory_count,
        data_blobs,
    }
}

#[cfg(not(target_family = "wasm"))]
fn assert_direct_wasi_module(bytes: &[u8], forbidden_source_snippets: &[&str]) -> WasmStructure {
    let info = inspect_wasm_structure(bytes);
    assert!(
        !info.exports.iter().any(|e| e == "SHIKI_BUNDLE"),
        "direct Wasm artifact must not export SHIKI_BUNDLE: {:?}",
        info.exports
    );
    assert!(
        !info.exports.iter().any(|e| e == "shiki_abi_version"),
        "direct Wasm artifact must not export shiki_abi_version: {:?}",
        info.exports
    );
    assert!(
        info.exports.iter().any(|e| e == "_start"),
        "direct WASI command must export _start: {:?}",
        info.exports
    );
    assert!(
        info.imports
            .iter()
            .any(|(module, _)| module == "wasi_snapshot_preview1"),
        "direct WASI command must import wasi_snapshot_preview1: {:?}",
        info.imports
    );
    assert!(
        !info
            .imports
            .iter()
            .any(|(module, _)| module == "shiki:providers"),
        "provider imports must be statically linked before publishing: {:?}",
        info.imports
    );
    assert!(
        info.custom_sections.iter().any(|s| s == "shiki.sites"),
        "direct Wasm module must carry shiki.sites custom section: {:?}",
        info.custom_sections
    );
    for snippet in forbidden_source_snippets {
        let needle = snippet.as_bytes();
        assert!(
            !info
                .data_blobs
                .iter()
                .any(|blob| blob.windows(needle.len()).any(|w| w == needle)),
            "direct Wasm data sections must not embed source snippet {snippet:?}"
        );
    }
    info
}

#[cfg(not(target_family = "wasm"))]
fn has_wasi_artifact(name: &str) -> bool {
    cfg!(shiki_providers)
        || Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/wasm32-wasip1/release")
            .join(name)
            .is_file()
}

#[cfg(not(target_family = "wasm"))]
fn wasmtime_available() -> bool {
    Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(not(target_family = "wasm"))]
const WASI_PROGRAM: &str = "// UNIQUE_DIRECT_SENTINEL_0373\nfn helper_0373(n: Int) -> Int { n * 6 }\nfn main() effects { Console } {\n  println(helper_0373(7))\n}\n";

#[cfg(not(target_family = "wasm"))]
const WASI_PROVIDER_PROGRAM: &str = "// UNIQUE_PROVIDER_SENTINEL_0373\nimport std.crypto\nfn main() -> Result[Unit, String] effects { Console } {\n  println(crypto.hmac_sha256([1], [2])?.len())\n  Ok(())\n}\n";

#[cfg(not(target_family = "wasm"))]
fn http_client() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/wasm-matrix/capability/http-client.shiki")
}

// Direct WASI rejects the Database effect. No query or runtime grant is needed.
#[cfg(not(target_family = "wasm"))]
const WASI_UNSUPPORTED: &str = r#"const VALUE: Int = 4
fn main() effects { Console, Database } { println(VALUE) }
"#;

#[cfg(not(target_family = "wasm"))]
#[test]
fn wasip1_default_build_never_bundles_and_structurally_verifies_direct_output() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let cache = root.join("cache");
    let src = root.join("main.shiki");
    fs::write(&src, WASI_PROGRAM).unwrap();

    // Supported program: omitted --target and explicit --target wasm, with and without cache.
    for (extra, label) in [
        (&[][..], "default-cached-cold"),
        (&[][..], "default-cached-warm"),
        (&["--no-cache"][..], "default-no-cache"),
        (&["--target", "wasm"][..], "explicit-cached"),
        (&["--target", "wasm", "--no-cache"][..], "explicit-no-cache"),
    ] {
        let out = root.join(format!("{label}.wasm"));
        let mut args = vec!["build", "@", "-o", out.to_str().unwrap()];
        args.extend(extra);
        let run = shiki(root, &args, &[("SHIKI_CACHE_DIR", cache.to_str().unwrap())]);
        assert_eq!((run.status, run.stderr.as_str()), (0, ""), "{label}");
        assert_eq!(route(&run), ("auto", "core", None), "{label}");
        let bytes = fs::read(&out).unwrap();
        let info =
            assert_direct_wasi_module(&bytes, &["UNIQUE_DIRECT_SENTINEL_0373", "helper_0373"]);
        assert_eq!(info.memory_count, 1, "{label}");
        if wasmtime_available() && label == "default-cached-cold" {
            let ran = Command::new("wasmtime")
                .args([
                    "run",
                    "-C",
                    "cache=n",
                    "-W",
                    "gc=y,function-references=y,exceptions=y",
                ])
                .arg(&out)
                .output()
                .unwrap();
            assert!(ran.status.success(), "{ran:?}");
            assert_eq!(ran.stdout, b"42\n");
        }
    }

    // Omitted --target and explicit --target wasm never bundle.
    fs::write(&src, WASI_UNSUPPORTED).unwrap();
    for (extra, env) in [
        (&[][..], &[][..]),
        (&["--no-cache"][..], &[][..]),
        (&["--target", "wasm"][..], &[][..]),
        (&["--target", "wasm", "--pipeline", "auto"][..], &[][..]),
        (&["--target", "wasm", "--pipeline", "core"][..], &[][..]),
        (&[][..], &[("SHIKI_PIPELINE", "auto")][..]),
    ] {
        let out = root.join("refused.wasm");
        let _ = fs::remove_file(&out);
        let mut args = vec!["build", "@", "-o", out.to_str().unwrap()];
        args.extend(extra);
        let mut full_env = vec![("SHIKI_CACHE_DIR", cache.to_str().unwrap())];
        full_env.extend(env);
        let run = shiki(root, &args, &full_env);
        assert_eq!((run.status, run.stdout.as_str()), (1, ""), "{extra:?}");
        assert_eq!(route(&run).1, "unsupported", "{extra:?}: {:?}", run.trace);
        assert!(
            !run.trace[0]["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["event"] == "fallback"),
            "{:?}",
            run.trace
        );
        assert!(run.stderr.contains("error[SHK-B001]:"), "{}", run.stderr);
        assert!(
            run.stderr.contains(&format!("{}:2:", src.display())),
            "missing original source location: {}",
            run.stderr
        );
        assert!(!run.stderr.contains("SHK-B007"), "{}", run.stderr);
        assert!(!out.exists(), "{extra:?} must not publish a file");
    }

    // `shiki run` (default interpreter) can still run the same source.
    let interp = shiki(root, &["run", "@"], &[]);
    assert_eq!(
        (
            interp.status,
            interp.stdout.as_str(),
            interp.stderr.as_str()
        ),
        (0, "4\n", "")
    );
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn wasip1_large_function_refuses_without_bundling() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let cache = root.join("cache");
    let list = vec!["1"; 60_000].join(", ");
    let src_text = format!(
        "fn small() {{}}\nfn table() -> Int {{ [{list}].len() }}\nfn main() effects {{ Console }} {{ println(table()) }}\n"
    );
    let src = root.join("main.shiki");
    fs::write(&src, &src_text).unwrap();
    let out = root.join("large.wasm");

    for extra in [
        &[][..],
        &["--no-cache"][..],
        &["--target", "wasm"][..],
        &["--target", "wasm", "--pipeline", "auto"][..],
        &["--target", "wasm", "--pipeline", "core"][..],
    ] {
        let _ = fs::remove_file(&out);
        let mut args = vec!["build", "@", "--format=json", "-o", out.to_str().unwrap()];
        args.extend(extra);
        let run = shiki(root, &args, &[("SHIKI_CACHE_DIR", cache.to_str().unwrap())]);
        assert_eq!((run.status, run.stdout.as_str()), (1, ""), "{extra:?}");
        assert_eq!(route(&run).1, "unsupported", "{extra:?}: {:?}", run.trace);
        assert_eq!(
            run.trace[0]["feature"],
            "function exceeds direct WASI expression budget"
        );
        assert!(
            !run.trace[0]["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["event"] == "fallback"),
            "{:?}",
            run.trace
        );
        let d: Value = serde_json::from_str(&run.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B001", "{d}");
        assert_eq!(d["span"]["file"], src.to_str().unwrap());
        let at = src_text.find("table").unwrap();
        assert_eq!(d["span"]["startByte"], at);
        assert_eq!(d["span"]["endByte"], at + "table".len());
        assert!(!out.exists(), "{extra:?} must not publish a bundled runner");
    }
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn wasip1_provider_program_builds_directly_without_bundling() {
    if !has_wasi_artifact("shiki_providers.wasm") {
        eprintln!("skipping: shiki_providers.wasm not built");
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path();
    let cache = root.join("cache");
    fs::write(root.join("main.shiki"), WASI_PROVIDER_PROGRAM).unwrap();

    for (extra, label) in [
        (&[][..], "default-cached"),
        (&["--no-cache"][..], "default-no-cache"),
        (&["--target", "wasm"][..], "explicit-cached"),
    ] {
        let out = root.join(format!("{label}.wasm"));
        let mut args = vec!["build", "@", "-o", out.to_str().unwrap()];
        args.extend(extra);
        let run = shiki(root, &args, &[("SHIKI_CACHE_DIR", cache.to_str().unwrap())]);
        assert_eq!((run.status, run.stderr.as_str()), (0, ""), "{label}");
        assert_eq!(route(&run), ("auto", "core", None), "{label}");
        assert!(
            run.trace[0]["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["event"] == "provider_linked"),
            "{:?}",
            run.trace
        );
        let bytes = fs::read(&out).unwrap();
        let info = assert_direct_wasi_module(&bytes, &["UNIQUE_PROVIDER_SENTINEL_0373"]);
        assert_eq!(
            info.memory_count, 2,
            "provider-linked WASI module must keep guest memory 0 and reactor memory 1"
        );
        if wasmtime_available() && label == "default-cached" {
            let ran = Command::new("wasmtime")
                .args([
                    "run",
                    "-C",
                    "cache=n",
                    "-W",
                    "gc=y,function-references=y,exceptions=y",
                ])
                .arg(&out)
                .output()
                .unwrap();
            assert!(ran.status.success(), "{ran:?}");
            assert_eq!(ran.stdout, b"32\n");
        }
    }
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn wasip1_failed_build_removes_stale_previous_artifact_and_protects_sources() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let src = root.join("main.shiki");
    let out = root.join("app.wasm");
    let default_out = root.join("main.wasm");

    let good = "fn main() effects { Console } { println(\"ok\") }\n";
    let unsupported = WASI_UNSUPPORTED;
    let type_error = "fn main() { let x: Int = \"oops\" }\n";

    // Explicit -o: build succeeds, then unsupported feature removes stale output.
    fs::write(&src, good).unwrap();
    let ok = shiki(root, &["build", "@", "-o", out.to_str().unwrap()], &[]);
    assert_eq!((ok.status, ok.stderr.as_str()), (0, ""));
    assert!(out.is_file());

    fs::write(&src, unsupported).unwrap();
    let failed = shiki(root, &["build", "@", "-o", out.to_str().unwrap()], &[]);
    assert_eq!(failed.status, 1);
    assert!(failed.stderr.contains("SHK-B001"), "{}", failed.stderr);
    assert!(
        !out.exists(),
        "failed build must not leave stale previous artifact behind"
    );

    // Default output path (omitted -o and omitted --target): type error removes stale main.wasm.
    fs::write(&src, good).unwrap();
    let ok_default = shiki(root, &["build", "@"], &[]);
    assert_eq!((ok_default.status, ok_default.stderr.as_str()), (0, ""));
    assert!(default_out.is_file());

    fs::write(&src, type_error).unwrap();
    let failed_default = shiki(root, &["build", "@"], &[]);
    assert_eq!(failed_default.status, 1);
    assert!(!default_out.exists(), "stale default main.wasm remained");

    // Source file protection: refusing to overwrite .shiki must never delete the source.
    fs::write(&src, unsupported).unwrap();
    let protect = shiki(root, &["build", "@", "-o", src.to_str().unwrap()], &[]);
    assert_eq!(protect.status, 1);
    assert_eq!(fs::read_to_string(&src).unwrap(), unsupported);

    // Non-Wasm user files (README.md, policy.json) must NEVER be deleted on failed build (B1).
    let readme = root.join("README.md");
    let policy = root.join("policy.json");
    fs::write(&readme, "# Keep me\n").unwrap();
    fs::write(&policy, "{\"clock\": true}\n").unwrap();
    let keep_readme = shiki(root, &["build", "@", "-o", readme.to_str().unwrap()], &[]);
    assert_eq!(keep_readme.status, 1);
    assert_eq!(fs::read_to_string(&readme).unwrap(), "# Keep me\n");
    let keep_policy = shiki(root, &["build", "@", "-o", policy.to_str().unwrap()], &[]);
    assert_eq!(keep_policy.status, 1);
    assert_eq!(fs::read_to_string(&policy).unwrap(), "{\"clock\": true}\n");
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn wasip1_forced_legacy_env_cannot_bypass_explicit_legacy_on_build() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let src = root.join("main.shiki");
    let out = root.join("forced.wasm");

    // Unsupported program: SHIKI_TEST_FORCE_LEGACY_FALLBACK=1 with --pipeline core must NOT publish a bundle (B3).
    fs::write(&src, WASI_UNSUPPORTED).unwrap();
    let run = shiki(
        root,
        &[
            "build",
            "@",
            "--target",
            "wasm",
            "--pipeline",
            "core",
            "-o",
            out.to_str().unwrap(),
        ],
        &[("SHIKI_TEST_FORCE_LEGACY_FALLBACK", "1")],
    );
    assert_eq!((run.status, run.stdout.as_str()), (1, ""), "{}", run.stderr);
    assert!(run.stderr.contains("SHK-B001"), "{}", run.stderr);
    assert!(!run.stderr.contains("SHK-B007"), "{}", run.stderr);
    assert!(
        !out.exists(),
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK=1 must never publish a bundled runner"
    );

    // Direct-compilable program: builds directly without bundling even if env hook is set.
    fs::write(&src, "fn main() effects { Console } { println(42) }\n").unwrap();
    let direct = shiki(
        root,
        &[
            "build",
            "@",
            "--target",
            "wasm",
            "--pipeline",
            "core",
            "-o",
            out.to_str().unwrap(),
        ],
        &[("SHIKI_TEST_FORCE_LEGACY_FALLBACK", "1")],
    );
    assert_eq!(
        (direct.status, direct.stderr.as_str()),
        (0, ""),
        "{}",
        direct.stderr
    );
    assert_direct_wasi_module(&fs::read(&out).unwrap(), &[]);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn wasip1_network_refusal_preserves_source_span_and_operation() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let src = http_client();
    let source_text = fs::read_to_string(&src).unwrap();
    let out = root.join("http-client.wasm");

    for pipeline in ["auto", "core"] {
        let _ = fs::remove_file(&out);
        let run = shiki(
            root,
            &[
                "build",
                src.to_str().unwrap(),
                "--target",
                "wasm",
                "--pipeline",
                pipeline,
                "--no-cache",
                "--format=json",
                "-o",
                out.to_str().unwrap(),
            ],
            &[],
        );
        assert_eq!(
            (run.status, run.stdout.as_str()),
            (1, ""),
            "{pipeline}: {}",
            run.stderr
        );
        assert!(!out.exists(), "{pipeline} must not publish an artifact");
        let d: Value = serde_json::from_str(run.stderr.trim()).unwrap();
        assert_eq!(d["code"], "SHK-B001", "{pipeline}: {d}");
        let msg = d["message"].as_str().unwrap_or("");
        assert!(
            msg.contains("Http.get"),
            "{pipeline}: expected operation-specific message naming Http.get, got {msg:?}"
        );
        let file = d["span"]["file"].as_str().unwrap_or("");
        assert!(
            file.ends_with("http-client.shiki"),
            "{pipeline}: unexpected span file {file:?}"
        );
        let start = d["span"]["startByte"].as_u64().unwrap_or(0) as usize;
        let end = d["span"]["endByte"].as_u64().unwrap_or(0) as usize;
        assert!(
            start > 0 && end > start && end <= source_text.len(),
            "{pipeline}: invalid span {start}..{end} (must not be Span::default())"
        );
        let line = source_text[..start].bytes().filter(|&b| b == b'\n').count() + 1;
        assert_eq!(line, 3, "{pipeline}: expected line 3, got {d}");
        assert!(
            source_text[start..end].contains("Http.get"),
            "{pipeline}: span {:?} does not cover Http.get",
            &source_text[start..end]
        );
    }
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn wasip1_package_manifest_and_resolution_failure_clean_target_main_wasm() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    let manifest = root.join("shiki.toml");
    let main_src = root.join("src/main.shiki");
    let target_wasm = root.join("target/main.wasm");

    fs::write(
        &manifest,
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        &main_src,
        "fn main() effects { Console } { println(\"ok\") }\n",
    )
    .unwrap();

    // Building the package directory produces target/main.wasm.
    let ok = shiki(root, &["build", root.to_str().unwrap()], &[]);
    assert_eq!((ok.status, ok.stderr.as_str()), (0, ""), "{}", ok.stderr);
    assert!(target_wasm.is_file(), "expected {}", target_wasm.display());

    // Failing build invoked via `shiki build <dir>/shiki.toml` removes stale target/main.wasm
    // and leaves shiki.toml untouched (B6).
    fs::write(&main_src, WASI_UNSUPPORTED).unwrap();
    let fail_manifest = shiki(root, &["build", manifest.to_str().unwrap()], &[]);
    assert_eq!(fail_manifest.status, 1, "{}", fail_manifest.stderr);
    assert!(
        !target_wasm.exists(),
        "stale target/main.wasm must be removed when `shiki build shiki.toml` fails"
    );
    assert!(manifest.is_file(), "shiki.toml must remain untouched");

    // Host package-resolution failure (invalid shiki.toml) also cleans stale target/main.wasm (B6).
    fs::create_dir_all(target_wasm.parent().unwrap()).unwrap();
    fs::write(&target_wasm, b"\0asm\x01\x00\x00\x00").unwrap();
    fs::write(&manifest, "[package\nbroken = true\n").unwrap();
    let fail_resolve = shiki(root, &["build", root.to_str().unwrap()], &[]);
    assert_eq!(fail_resolve.status, 1, "{}", fail_resolve.stderr);
    assert!(
        !target_wasm.exists(),
        "stale target/main.wasm must be removed on host package-resolution failure"
    );
    assert!(
        manifest.is_file(),
        "broken shiki.toml must remain untouched"
    );

    // Host Stage 0 package-resolution failure via `shiki build <dir>/src/main.shiki` with an import
    // also cleans target/main.wasm (exercises main.rs host error cleanup directly).
    fs::write(&target_wasm, b"\0asm\x01\x00\x00\x00").unwrap();
    fs::write(
        &main_src,
        "import helper\nfn main() effects { Console } { println(1) }\n",
    )
    .unwrap();
    let fail_file_resolve = shiki(
        root,
        &["build", main_src.to_str().unwrap()],
        &[("SHIKI_FRONTEND", "stage0")],
    );
    assert_eq!(fail_file_resolve.status, 1, "{}", fail_file_resolve.stderr);
    assert!(
        !target_wasm.exists(),
        "stale target/main.wasm must be removed on host Stage 0 file package-resolution failure"
    );
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn wasip1_explicit_shiki_file_vs_package_dir_cleanup_preserves_other_artifact() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("target")).unwrap();
    let manifest = root.join("shiki.toml");
    let main_src = root.join("src/main.shiki");
    let sibling_wasm = root.join("src/main.wasm");
    let target_wasm = root.join("target/main.wasm");

    fs::write(
        &manifest,
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let type_error = "fn main() { let x: Int = \"oops\" }\n";
    fs::write(&main_src, type_error).unwrap();

    // Seed both valid `\0asm` artifacts.
    let wasm_magic = b"\0asm\x01\x00\x00\x00";

    // Under embedded Stage 2, `shiki build src/main.shiki` writes sibling `src/main.wasm`
    // (compiler/cli.shiki:1051,1230), so both a direct Stage 2 failure (parse error) and a
    // Stage 2 -> Stage 0 handoff failure (type error) MUST remove ONLY `src/main.wasm` and
    // preserve `target/main.wasm` untouched (B6).
    if cfg!(shiki_embedded_stage2) {
        for (label, source) in [("type-error", type_error), ("parse-error", "fn main( {\n")] {
            fs::write(&main_src, source).unwrap();
            fs::write(&sibling_wasm, wasm_magic).unwrap();
            fs::write(&target_wasm, wasm_magic).unwrap();
            let fail_file = shiki(root, &["build", main_src.to_str().unwrap()], &[]);
            assert_eq!(fail_file.status, 1, "{label}: {}", fail_file.stderr);
            assert!(
                !sibling_wasm.exists(),
                "{label}: failed `shiki build src/main.shiki` must remove stale sibling src/main.wasm"
            );
            assert_eq!(
                fs::read(&target_wasm).unwrap(),
                wasm_magic,
                "{label}: failed `shiki build src/main.shiki` must preserve package target/main.wasm untouched"
            );
        }
        fs::write(&main_src, type_error).unwrap();
    }

    // `shiki build <pkg-dir>` targets `target/main.wasm`, so a failure MUST remove ONLY
    // `target/main.wasm` and preserve sibling `src/main.wasm` untouched (B6).
    fs::write(&sibling_wasm, wasm_magic).unwrap();
    fs::write(&target_wasm, wasm_magic).unwrap();
    let fail_dir = shiki(root, &["build", root.to_str().unwrap()], &[]);
    assert_eq!(fail_dir.status, 1, "{}", fail_dir.stderr);
    assert!(
        !target_wasm.exists(),
        "failed `shiki build <pkg-dir>` must remove stale target/main.wasm"
    );
    assert_eq!(
        fs::read(&sibling_wasm).unwrap(),
        wasm_magic,
        "failed `shiki build <pkg-dir>` must preserve sibling src/main.wasm untouched"
    );

    // Host-routed `--pipeline legacy` publishes to `target/main.wasm` (main.rs:2972),
    // NOT sibling `src/main.wasm`. A failing `shiki build src/main.shiki --pipeline legacy`
    // (both type error and host check_bundle refusal) MUST remove ONLY `target/main.wasm`
    // and preserve sibling `src/main.wasm` untouched.
    let bundle_refused = "async fn main() -> Result[Unit, String] effects { Async, Database, Console } {\n  println(await Sql.query_int(\"SELECT 1\", [])?)\n  Ok(())\n}\n";
    for (label, source) in [
        ("legacy-type-error", type_error),
        ("legacy-bundle-refused", bundle_refused),
    ] {
        fs::write(&main_src, source).unwrap();
        fs::write(&sibling_wasm, wasm_magic).unwrap();
        fs::write(&target_wasm, wasm_magic).unwrap();
        let fail_legacy = shiki(
            root,
            &["build", main_src.to_str().unwrap(), "--pipeline", "legacy"],
            &[],
        );
        assert_eq!(fail_legacy.status, 1, "{label}: {}", fail_legacy.stderr);
        assert!(
            !target_wasm.exists(),
            "{label}: failed `shiki build src/main.shiki --pipeline legacy` must remove stale target/main.wasm"
        );
        assert_eq!(
            fs::read(&sibling_wasm).unwrap(),
            wasm_magic,
            "{label}: failed `shiki build src/main.shiki --pipeline legacy` must preserve sibling src/main.wasm untouched"
        );
    }

    // Trace-disabled Stage 2 handoff regression: `SHIKI_PIPELINE_TRACE` is unset,
    // so handoff tracking must NOT depend on route tracing. Failing `shiki build src/main.shiki`
    // after Stage 2 handoff MUST still remove ONLY `src/main.wasm` and preserve `target/main.wasm`.
    if cfg!(shiki_embedded_stage2) {
        fs::write(&main_src, type_error).unwrap();
        fs::write(&sibling_wasm, wasm_magic).unwrap();
        fs::write(&target_wasm, wasm_magic).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(["build", main_src.to_str().unwrap()])
            .env_remove("SHIKI_PIPELINE_TRACE")
            .env_remove("SHIKI_PIPELINE")
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !sibling_wasm.exists(),
            "trace-disabled Stage 2 handoff failure must remove stale sibling src/main.wasm"
        );
        assert_eq!(
            fs::read(&target_wasm).unwrap(),
            wasm_magic,
            "trace-disabled Stage 2 handoff failure must preserve target/main.wasm untouched"
        );
    }

    // Host-routed `--pipeline legacy` on a `.shiki` file outside `src/` (e.g. `examples/main.shiki`)
    // publishes sibling `examples/main.wasm` (not `target/main.wasm`), so a preflight parse error
    // MUST remove ONLY `examples/main.wasm` and preserve `target/main.wasm` untouched.
    fs::create_dir_all(root.join("examples")).unwrap();
    let example_src = root.join("examples/main.shiki");
    let example_wasm = root.join("examples/main.wasm");
    fs::write(&example_src, "fn main( {\n").unwrap();
    fs::write(&example_wasm, wasm_magic).unwrap();
    fs::write(&target_wasm, wasm_magic).unwrap();
    let fail_example_legacy = shiki(
        root,
        &[
            "build",
            example_src.to_str().unwrap(),
            "--pipeline",
            "legacy",
        ],
        &[],
    );
    assert_eq!(
        fail_example_legacy.status, 1,
        "{}",
        fail_example_legacy.stderr
    );
    assert!(
        !example_wasm.exists(),
        "failed `shiki build examples/main.shiki --pipeline legacy` must remove stale sibling examples/main.wasm"
    );
    assert_eq!(
        fs::read(&target_wasm).unwrap(),
        wasm_magic,
        "failed `shiki build examples/main.shiki --pipeline legacy` must preserve package target/main.wasm untouched"
    );
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn wasip1_explicit_legacy_bundles_with_shk_b007_deprecation_warning() {
    if !has_wasi_artifact("shiki.wasm") {
        eprintln!("skipping: shiki.wasm not built");
        return;
    }
    let dir = tempdir().unwrap();
    let root = dir.path();
    let src = "fn main() effects { Console } {\n  println(Simd.splat[Int, 4](1).reduce_add())\n}\n";
    fs::write(root.join("main.shiki"), src).unwrap();
    let out = root.join("legacy.wasm");

    for (extra, env) in [
        (&["--pipeline", "legacy"][..], &[][..]),
        (&["--target", "wasm", "--pipeline", "legacy"][..], &[][..]),
        (&[][..], &[("SHIKI_PIPELINE", "legacy")][..]),
        (
            &["--target", "wasm"][..],
            &[("SHIKI_PIPELINE", "legacy")][..],
        ),
    ] {
        let _ = fs::remove_file(&out);
        let mut args = vec!["build", "@", "-o", out.to_str().unwrap()];
        args.extend(extra);
        let run = shiki(root, &args, env);
        assert_eq!(run.status, 0, "{extra:?}: {}", run.stderr);
        assert_eq!(route(&run), ("legacy", "legacy", None), "{extra:?}");
        assert_eq!(run.stderr.lines().count(), 1, "{}", run.stderr);
        assert!(
            run.stderr.starts_with("warning[SHK-B007]: "),
            "{}",
            run.stderr
        );
        for part in ["deprecated", "--target wasm", "shiki run"] {
            assert!(run.stderr.contains(part), "{part}: {}", run.stderr);
        }
        let info = inspect_wasm_structure(&fs::read(&out).unwrap());
        assert!(
            info.exports.iter().any(|e| e == "SHIKI_BUNDLE"),
            "explicit legacy build must bundle SHIKI_BUNDLE runner"
        );
        if wasmtime_available() && extra == ["--pipeline", "legacy"] {
            let ran = Command::new("wasmtime")
                .args(["run", "-C", "cache=n"])
                .arg(&out)
                .output()
                .unwrap();
            assert!(ran.status.success(), "{ran:?}");
            assert_eq!(ran.stdout, b"4\n");
        }
    }

    // JSON format emits one SHK-B007 warning object on stderr and one build record on stdout.
    let _ = fs::remove_file(&out);
    let json_run = shiki(
        root,
        &[
            "build",
            "@",
            "--target",
            "wasm",
            "--pipeline",
            "legacy",
            "--format=json",
            "-o",
            out.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(json_run.status, 0, "{}", json_run.stderr);
    let warning: Value = serde_json::from_str(&json_run.stderr).unwrap();
    assert_eq!(warning["severity"], "warning");
    assert_eq!(warning["code"], "SHK-B007");
    let record: Value = serde_json::from_str(&json_run.stdout).unwrap();
    assert_eq!(record["backend"], "wasm");
}

/// The other WASI tests of this file emit with a compiled compiler/main.shiki
/// when one is available (ADR 0461). A source build interprets it. Both must
/// give the same module or refusal, so that those tests hold for it too.
#[cfg(not(any(shiki_embedded_stage2, target_family = "wasm")))]
fn interpreted_emitter(source: &Path, built: bool) {
    let Some(compiled) = emitter::stage2() else {
        // Every other test interprets the emitter.
        return;
    };
    let build = |compiled: Option<&std::ffi::OsStr>| {
        let dir = tempdir().unwrap();
        let out = dir.path().join("out.wasm");
        let trace = dir.path().join("trace.jsonl");
        let mut command = Command::new(env!("CARGO_BIN_EXE_shiki"));
        command
            .arg("build")
            .arg(source)
            .args(["--no-cache", "--format=json", "-o"])
            .arg(&out)
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .env_remove("SHIKI_PIPELINE")
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .env_remove("SHIKI_TEST_EMITTER");
        if let Some(compiled) = compiled {
            command.env("SHIKI_TEST_EMITTER", compiled);
        }
        let run = command.output().unwrap();
        let trace: Value = serde_json::from_str(&fs::read_to_string(trace).unwrap()).unwrap();
        (
            run.status.code(),
            String::from_utf8(run.stderr).unwrap(),
            trace["actualRoute"].clone(),
            fs::read(out).ok(),
        )
    };
    let interpreted = build(None);
    let expected = if built {
        (Some(0), "core", true)
    } else {
        (Some(1), "unsupported", false)
    };
    let (status, stderr, route, module) = &interpreted;
    assert_eq!(
        (*status, route.as_str().unwrap(), module.is_some()),
        expected,
        "{stderr}"
    );
    assert_eq!(stderr.is_empty(), built, "{stderr}");
    assert!(interpreted == build(Some(&compiled)), "the emitters differ");
}

#[cfg(not(any(shiki_embedded_stage2, target_family = "wasm")))]
#[test]
fn the_interpreted_emitter_writes_the_same_wasi_module() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("main.shiki");
    fs::write(&source, WASI_PROGRAM).unwrap();
    interpreted_emitter(&source, true);
}

#[cfg(not(any(shiki_embedded_stage2, target_family = "wasm")))]
#[test]
fn the_interpreted_emitter_links_the_same_provider_module() {
    if !has_wasi_artifact("shiki_providers.wasm") {
        eprintln!("skipping: shiki_providers.wasm not built");
        return;
    }
    let dir = tempdir().unwrap();
    let source = dir.path().join("main.shiki");
    fs::write(&source, WASI_PROVIDER_PROGRAM).unwrap();
    interpreted_emitter(&source, true);
}

#[cfg(not(any(shiki_embedded_stage2, target_family = "wasm")))]
#[test]
fn the_interpreted_emitter_refuses_an_effect_at_the_same_place() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("main.shiki");
    fs::write(&source, WASI_UNSUPPORTED).unwrap();
    interpreted_emitter(&source, false);
}

#[cfg(not(any(shiki_embedded_stage2, target_family = "wasm")))]
#[test]
fn the_interpreted_emitter_refuses_an_operation_at_the_same_place() {
    interpreted_emitter(&http_client(), false);
}

/// No module declares the standard trait `Error`, so its objects, its default
/// `source` and its subtraits need a declaration of their own (#876).
#[test]
#[cfg(shiki_embedded_stage2)]
fn error_objects_stay_in_core_on_every_target() {
    const ERRORS: &str = r#"
trait Coded: Error { fn code(self: Self) -> Int }
struct Plain { m: String }
struct Tagged[T] { tag: T }
impl Error for Plain { fn message(self: Self) -> String { self.m } }
impl[T: Display] Error for Tagged[T] {
  fn message(self: Self) -> String { "tag " + self.tag.to_string() }
  fn source(self: Self) -> Option[String] { Some("root") }
}
impl Coded for Plain { fn code(self: Self) -> Int { 7 } }
fn show[E: Error](e: E) -> String { e.message() + "/" + e.source().unwrap_or("-") }
fn up(e: dyn Coded) -> dyn Error { e }
fn main() effects { Console } {
  let coded: dyn Coded = Plain { m: "a" }
  println((coded.message(), coded.source(), coded.code()))
  let all: Array[dyn Error] = [Plain { m: "b" }, Tagged { tag: 3 }, up(coded)]
  for e in all { println((e.message(), e.source())) }
  println(show(Plain { m: "c" }))
  println(show(Tagged { tag: "s" }))
}
"#;
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), ERRORS).unwrap();
    for target in ["native", "js", "wasm", "wasip2", "wasm-gc"] {
        let run = shiki(
            dir.path(),
            &["run", "@", "--target", target, "--pipeline", "core"],
            &[],
        );
        assert_eq!(run.status, 0, "{target}: {}", run.stderr);
        assert_eq!(
            run.stdout,
            "(\"a\", None, 7)\n(\"b\", None)\n(\"tag 3\", Some(\"root\"))\n(\"a\", None)\nc/-\ntag s/root\n",
            "{target}"
        );
    }
}

#[cfg(shiki_embedded_stage2)]
const TARGETS: [&str; 5] = ["native", "js", "wasm", "wasip2", "wasm-gc"];

/// An impl of `Error` that disagrees with the trait is a type error before any
/// backend sees it, also in a package that only Stage 2 accepts.
#[cfg(shiki_embedded_stage2)]
#[test]
fn an_invalid_impl_of_error_is_a_type_error_on_every_target() {
    let named = "trait Named[T] { fn name(self: Self, x: T) -> String }\nimpl Named[Int] for A { fn name(self: Self, x: Int) -> String { \"n\" } }\nfn call(e: dyn Named[Int]) -> String { e.name(1) }\n";
    let object = "fn show(e: dyn Error) -> String { e.message() }\n";
    let dir = tempdir().unwrap();
    // The host words its own check of an ordinary file differently.
    for (methods, message) in [
        (
            "fn message(self: Self) -> String { \"m\" }\n  fn source(self: Self) -> Int { 1 }",
            "method 'source' must",
        ),
        (
            "fn message(self: Self) -> Int { 1 }",
            "method 'message' must",
        ),
        (
            "fn source(self: Self) -> Option[String] { None }",
            "missing method 'message'",
        ),
    ] {
        for (more, main) in [
            ("", "1"),
            (object, "show(A { x: 1 })"),
            (named, "call(A { x: 1 })"),
        ] {
            let source = format!(
                "struct A {{ x: Int }}\n{more}impl Error for A {{\n  {methods}\n}}\nfn main() effects {{ Console }} {{ println({main}) }}\n"
            );
            fs::write(dir.path().join("main.shiki"), source).unwrap();
            let mut runs = vec![shiki(dir.path(), &["check", "@", "--format=json"], &[])];
            for target in TARGETS {
                runs.push(shiki(
                    dir.path(),
                    &["run", "@", "--target", target, "--format=json"],
                    &[],
                ));
            }
            for run in runs {
                assert_eq!((run.status, run.stdout.as_str()), (1, ""), "{more}");
                let d: Value = serde_json::from_str(&run.stderr).unwrap();
                assert_eq!(d["code"], "SHK-T007", "{d}");
                assert!(d["message"].as_str().unwrap().contains(message), "{d}");
            }
        }
    }
}

/// The default `source` of `Error` shares its name with a common field.
#[cfg(shiki_embedded_stage2)]
#[test]
fn a_field_named_source_keeps_the_default_of_error() {
    let source = r#"struct Fault { source: String }
impl Error for Fault { fn message(self: Self) -> String { "fault " + self.source } }
fn bound[E: Error](e: E) -> Option[String] { e.source() }
fn main() effects { Console } {
  let fault = Fault { source: "disk" }
  println((fault.message(), fault.source, fault.source(), bound(fault)))
  let e: dyn Error = fault
  println((e.message(), e.source()))
}
"#;
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    for target in TARGETS {
        for pipeline in ["auto", "core"] {
            let run = shiki(
                dir.path(),
                &["run", "@", "--target", target, "--pipeline", pipeline],
                &[],
            );
            assert_eq!(run.status, 0, "{target}: {}", run.stderr);
            assert_eq!(
                run.stdout, "(\"fault disk\", \"disk\", None, None)\n(\"fault disk\", None)\n",
                "{target}"
            );
        }
    }
}

/// A declaration of `Error` hides the standard trait in its own module only.
/// The entry also needs the standard one when it converts an object to it.
#[cfg(shiki_embedded_stage2)]
#[test]
fn an_error_of_one_module_leaves_the_standard_trait_to_the_others() {
    const FAULT: &str = r#"pub trait Coded: Error { fn code(self: Self) -> Int }
pub struct Fault { pub x: Int }
impl Error for Fault { fn message(self: Self) -> String { "fault" } }
impl Coded for Fault { fn code(self: Self) -> Int { self.x } }
pub fn show(e: dyn Error) -> String { e.message() + "/" + e.source().unwrap_or("-") }
pub fn coded(x: Int) -> dyn Coded { Fault { x } }
pub fn text() -> String { show(coded(1)) }
"#;
    let uses = "trait Error { fn code(self: Self) -> Int }\nstruct Own { x: Int }\nimpl Error for Own { fn code(self: Self) -> Int { 7 } }\nfn own(e: dyn Error) -> Int { e.code() }\n";
    let main = |body: &str| format!("fn main() effects {{ Console }} {{ println({body}) }}\n");
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("fault.shiki"), FAULT).unwrap();
    fs::write(
        dir.path().join("local.shiki"),
        format!("import fault\n{uses}pub fn text() -> String {{ fault.show(fault.coded(own(Own {{ x: 1 }}))) }}\n"),
    )
    .unwrap();
    for (entry, expected) in [
        (
            format!(
                "import fault\nstruct Error {{ x: Int }}\n{}",
                main("(fault.text(), Error { x: 1 }.x)")
            ),
            "(\"fault/-\", 1)\n",
        ),
        (
            format!(
                "import fault\nenum Error {{ Bad }}\n{}",
                main("fault.show(fault.coded(2))")
            ),
            "fault/-\n",
        ),
        (
            format!(
                "import fault\n{uses}{}",
                main(
                    "(own(Own { x: 1 }), fault.show(fault.coded(2)), fault.Fault { x: 3 }.message())"
                )
            ),
            "(7, \"fault/-\", \"fault\")\n",
        ),
        // A module between the two, whose entry uses the standard trait.
        (
            format!(
                "import local\nstruct A {{ x: Int }}\nimpl Error for A {{ fn message(self: Self) -> String {{ \"a\" }} }}\nfn show(e: dyn Error) -> String {{ e.message() }}\n{}",
                main("(local.text(), show(A { x: 1 }))")
            ),
            "(\"fault/-\", \"a\")\n",
        ),
    ] {
        fs::write(dir.path().join("main.shiki"), &entry).unwrap();
        for target in TARGETS {
            let run = shiki(
                dir.path(),
                &["run", "@", "--target", target, "--pipeline", "core"],
                &[],
            );
            assert_eq!(run.status, 0, "{target}: {}\n{entry}", run.stderr);
            assert_eq!(run.stdout, expected, "{target}\n{entry}");
        }
    }
}

/// Core must check the measure even when the package also uses dynamic dispatch.
#[cfg(shiki_embedded_stage2)]
#[test]
fn javascript_never_drops_the_measure_of_a_function() {
    let named = "trait Named[T] { fn name(self: Self, x: T) -> String }\nstruct A { x: Int }\nimpl Named[Int] for A { fn name(self: Self, x: Int) -> String { \"n\" } }\nfn call(e: dyn Named[Int]) -> String { e.name(1) }\n";
    let down = "fn down(n: Int) -> Int decreases 1 { if n == 0 { 0 } else { down(n - 1) } }\n";
    let dir = tempdir().unwrap();
    let source = dir.path().join("main.shiki");
    let out = dir.path().join("out.mjs");
    for (prefix, call, stdout) in [
        (named, "println(call(A { x: 1 })); ", "n\n"),
        ("", "", ""),
        (
            "fn shown(x: dyn Display) -> String { x.to_string() }\n",
            "",
            "",
        ),
    ] {
        fs::write(
            &source,
            format!("{prefix}{down}fn main() effects {{ Console }} {{ {call}println(down(3)) }}\n"),
        )
        .unwrap();
        let start = prefix.len() + down.find("1 {").unwrap();
        for pipeline in ["auto", "core"] {
            let mut args = vec![
                "build",
                "@",
                "--target",
                "js",
                "--pipeline",
                pipeline,
                "--format=json",
            ];
            let build = shiki(
                dir.path(),
                &[&args[..], &["-o", out.to_str().unwrap()]].concat(),
                &[],
            );
            assert_eq!(build.status, 0, "{}", build.stderr);
            assert_eq!(route(&build), (pipeline, "core", None));
            assert!(out.is_file());
            fs::remove_file(&out).unwrap();
            args[0] = "run";
            let run = shiki(dir.path(), &args, &[]);
            assert_eq!((run.status, run.stdout.as_str()), (1, stdout), "{args:?}");
            assert_eq!(route(&run), (pipeline, "core", None));
            let d: Value = serde_json::from_str(&run.stderr).unwrap();
            assert_eq!(d["code"], "SHK-R004", "{d}");
            assert_eq!(d["message"], "decreases failed", "{d}");
            assert_eq!(d["span"]["startByte"], start, "{d}");
            assert_eq!(d["span"]["endByte"], start + 1, "{d}");
        }
    }
}

#[test]
fn native_and_jit_do_not_widen_half_literals() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        r#"fn main() effects { Console } {
  println((0.1f16 + 0.2f16).to_f64())
  println((65504.0f16 + 65504.0f16).to_f64())
  println((0.1bf16 + 0.2bf16).to_f64())
}
"#,
    )
    .unwrap();
    let run = |target, pipeline| {
        shiki(
            dir.path(),
            &[
                "run",
                "@",
                "--target",
                target,
                "--pipeline",
                pipeline,
                "--format=json",
            ],
            &[],
        )
    };
    for target in ["interpreter", "native"] {
        let result = run(target, "auto");
        assert_eq!(result.status, 0, "{target}: {}", result.stderr);
        assert_eq!(result.stdout, "0.2998046875\ninf\n0.30078125\n");
    }
    // JIT has no legacy fallback, even in auto (ADR 0274).
    for (target, pipeline) in [("native", "core"), ("jit", "auto"), ("jit", "core")] {
        let result = run(target, pipeline);
        assert_eq!(result.status, 1, "{target} {pipeline}: {}", result.stdout);
        assert!(result.stdout.is_empty());
        let diagnostic: Value = serde_json::from_str(&result.stderr).unwrap();
        assert_eq!(diagnostic["code"], "SHK-B001", "{diagnostic}");
    }
}
