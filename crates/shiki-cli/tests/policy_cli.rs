//! Integration tests for `shiki policy explain` and `shiki policy check`
//! (Issue #749):
//! - Fail-closed capability explanation (pure, Console/Fs/Network/Env/Clock/Random/Db,
//!   dependency packages, dynamic `unknown` targets, host handlers, non-executing).
//! - Pre-execution policy checking reusing `compiler_host.rs` target validators
//!   across `--target interpreter`, `--target native`, `--target wasi`, and
//!   `--target wasip2`.
//! - Unused/overly-broad grant diagnostics, malformed/missing policy rejection,
//!   and Phase 17 syntax compatibility (strictly non-executing `module-info`
//!   query path, fail-closed under Stage 0 with no silent fallback).
#![cfg(not(target_family = "wasm"))]

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

fn shiki_cmd(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .env("SHIKI_CACHE_DIR", dir.join(".test-cache"));
    for key in [
        "SHIKI_FRONTEND",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_NO_CACHE",
    ] {
        cmd.env_remove(key);
    }
    cmd
}

fn run(dir: &Path, args: &[&str]) -> Output {
    shiki_cmd(dir).args(args).output().unwrap()
}

fn run_stage0(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = shiki_cmd(dir);
    cmd.env("SHIKI_FRONTEND", "stage0")
        .env_remove("SHIKI_STAGE2_BIN")
        .args(args);
    cmd.output().unwrap()
}

fn stage2_available() -> bool {
    cfg!(shiki_embedded_stage2)
        || std::env::var_os("SHIKI_STAGE2_BIN").is_some()
        || std::env::var_os("SHIKI_TEST_STAGE2").is_some()
}

fn run_with_stage2_if_configured(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = shiki_cmd(dir);
    if !cfg!(shiki_embedded_stage2)
        && std::env::var_os("SHIKI_STAGE2_BIN").is_none()
        && let Some(bin) = std::env::var_os("SHIKI_TEST_STAGE2")
    {
        let bin_path = fs::canonicalize(PathBuf::from(bin)).unwrap();
        cmd.env("SHIKI_STAGE2_BIN", bin_path);
    }
    cmd.args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn parse_json(bytes: &[u8]) -> Value {
    let s = text(bytes);
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("expected valid JSON: {e}\n{s}"))
}

#[test]
fn help_and_usage_errors_follow_fail_closed_cli_contract() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();

    for args in [
        &["policy", "--help"][..],
        &["policy", "-h"],
        &["help", "policy"],
        &["policy", "explain", "--help"],
        &["policy", "check", "--help"],
    ] {
        let out = run(d, args);
        assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
        let stdout = text(&out.stdout);
        assert!(
            stdout.contains("shiki policy explain"),
            "{args:?}: {stdout}"
        );
        assert!(stdout.contains("shiki policy check"), "{args:?}: {stdout}");
    }

    // Missing subcommand -> exit 2
    let out = run(d, &["policy"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("expected 'explain' or 'check'"));

    // `policy init` is intentionally rejected (fail-closed)
    let out = run(d, &["policy", "init"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("does not provide 'init'"),
        "{}",
        text(&out.stderr)
    );

    // Missing --policy on check -> exit 2 (text and JSON)
    fs::write(d.join("pure.shiki"), "fn main() {}\n").unwrap();
    let out = run(d, &["policy", "check", "pure.shiki"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("requires --policy FILE"));

    let out_json = run(d, &["policy", "check", "pure.shiki", "--json"]);
    assert_eq!(out_json.status.code(), Some(2));
    let v = parse_json(&out_json.stderr);
    assert_eq!(v["error"], "usage");

    // Invalid target -> exit 2
    let out = run(
        d,
        &[
            "policy",
            "check",
            "pure.shiki",
            "--policy",
            "p.json",
            "--target",
            "bogus",
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("invalid value 'bogus' for '--target'"));

    // Workspace flags rejected uniformly with exit 2
    let out = run(d, &["policy", "explain", "--workspace"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn explain_pure_program_text_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("pure.shiki"),
        "pub fn add(a: Int, b: Int) -> Int { a + b }\n",
    )
    .unwrap();

    let out = run(d, &["policy", "explain", "pure.shiki"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(stdout.contains("Declared effects: (none)"), "{stdout}");
    assert!(stdout.contains("Required capabilities: (none)"), "{stdout}");

    let out_json = run(d, &["policy", "explain", "pure.shiki", "--json"]);
    assert_eq!(
        out_json.status.code(),
        Some(0),
        "{}",
        text(&out_json.stderr)
    );
    assert!(out_json.stderr.is_empty());
    let v = parse_json(&out_json.stdout);
    assert_eq!(v["schemaVersion"], 1);
    assert_eq!(v["command"], "policy explain");
    assert_eq!(v["failClosed"], true);
    assert_eq!(v["declaredEffects"].as_array().unwrap().len(), 0);
    assert_eq!(v["requirements"].as_array().unwrap().len(), 0);
    assert_eq!(v["unknowns"].as_array().unwrap().len(), 0);
    assert_eq!(v["summary"]["unknownTargets"], 0);
}

#[test]
fn explain_console_fs_network_env_clock_random_db_calls() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("app.shiki"),
        r#"async fn main() effects { Async, Console, FileSystem, Network, Environment, Clock, Random, Database } {
  println("starting")
  let _ = await Fs.read_text("config.txt")
  let _ = await Fs.write_text("out.txt", "ok")
  let _ = await Http.get("127.0.0.1:8080", "/health")
  let _ = await Env.get("APP_ENV")
  let _ = await Clock.now_millis()
  let _ = await Uuid.v4()
  let _ = await Db.query("app", "get_users", ())
}
"#,
    )
    .unwrap();

    let out_text = run(d, &["policy", "explain", "app.shiki"]);
    assert_eq!(
        out_text.status.code(),
        Some(0),
        "{}",
        text(&out_text.stderr)
    );
    let stdout = text(&out_text.stdout);
    for needle in [
        "Console",
        "FileSystem",
        "Network",
        "Environment",
        "fs.read (Fs.read_text) at app.shiki:3:",
        "fs.create (Fs.write_text) at app.shiki:4:",
        "network.connect (Http.get) at app.shiki:5:",
        "env.get (Env.get) at app.shiki:6:",
        "clock (Clock.now_millis) at app.shiki:7:",
        "random (Uuid.v4) at app.shiki:8:",
        "db.statement (Db.query) at app.shiki:9:",
    ] {
        assert!(stdout.contains(needle), "missing {needle:?} in:\n{stdout}");
    }

    // Verify both `--json` and `--format json` emit identical valid JSON structure
    for flag in [&["--json"][..], &["--format", "json"][..]] {
        let mut args = vec!["policy", "explain", "app.shiki"];
        args.extend_from_slice(flag);
        let out = run(d, &args);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        let v = parse_json(&out.stdout);
        let reqs = v["requirements"].as_array().unwrap();
        assert!(
            reqs.iter()
                .any(|r| r["capability"] == "console" && r["operation"] == "println")
        );
        assert!(reqs.iter().any(|r| {
            r["capability"] == "fs.read"
                && r["target"]["kind"] == "literal"
                && r["target"]["value"] == "config.txt"
                && r["location"]["line"] == 3
        }));
        assert!(reqs.iter().any(|r| {
            r["capability"] == "fs.create"
                && r["target"]["kind"] == "literal"
                && r["target"]["value"] == "out.txt"
                && r["location"]["line"] == 4
        }));
        assert!(reqs.iter().any(|r| {
            r["capability"] == "network.connect"
                && r["target"]["kind"] == "literal"
                && r["target"]["value"] == "127.0.0.1:8080"
                && r["location"]["line"] == 5
        }));
        assert!(reqs.iter().any(|r| {
            r["capability"] == "env.get"
                && r["target"]["kind"] == "literal"
                && r["target"]["value"] == "APP_ENV"
                && r["location"]["line"] == 6
        }));
        assert!(
            reqs.iter()
                .any(|r| r["capability"] == "clock" && r["location"]["line"] == 7)
        );
        assert!(
            reqs.iter()
                .any(|r| r["capability"] == "random" && r["location"]["line"] == 8)
        );
        assert!(reqs.iter().any(|r| {
            r["capability"] == "db.statement"
                && r["target"]["kind"] == "literal"
                && r["target"]["primary"] == "app"
                && r["target"]["secondary"] == "get_users"
                && r["location"]["line"] == 9
        }));
        assert_eq!(v["summary"]["unknownTargets"], 0);
    }
}

#[test]
fn explain_reports_dynamic_targets_as_unknown_never_guessing() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("dynamic.shiki"),
        r#"async fn fetch(path: String, addr: String, key: String, stmt: String, bin: String) effects { Async, FileSystem, Network, Environment, Database, Process } {
  let _ = await Fs.read_text(path)
  let _ = await Http.get(addr, "/api")
  let _ = await Env.get(key)
  let _ = await Db.query("app", stmt, ())
  let _ = await Process.run(bin, [])
}
"#,
    )
    .unwrap();

    let out_text = run(d, &["policy", "explain", "dynamic.shiki"]);
    assert_eq!(
        out_text.status.code(),
        Some(0),
        "{}",
        text(&out_text.stderr)
    );
    let stdout = text(&out_text.stdout);
    assert!(stdout.contains("target: unknown"), "{stdout}");
    assert!(
        stdout.contains("never auto-guesses allow rules"),
        "{stdout}"
    );

    let out_json = run(d, &["policy", "explain", "dynamic.shiki", "--json"]);
    assert_eq!(
        out_json.status.code(),
        Some(0),
        "{}",
        text(&out_json.stderr)
    );
    let v = parse_json(&out_json.stdout);
    let unknowns = v["unknowns"].as_array().unwrap();
    assert_eq!(unknowns.len(), 5, "{v}");
    assert_eq!(v["summary"]["unknownTargets"], 5);
    for req in v["requirements"].as_array().unwrap() {
        assert_eq!(req["target"]["kind"], "unknown", "{req}");
    }
}

#[test]
fn explain_inspects_dependency_packages_and_is_strictly_non_executing() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();

    // Dependency package with declared effects, host calls, and a failing comptime
    // block to verify strictly non-executing inspection.
    let dep = d.join("helper");
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::write(
        dep.join("shiki.toml"),
        "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(
        dep.join("src/lib.shiki"),
        r#"pub fn boom() -> Int {
  comptime { 1 / 0 }
}

pub async fn load_remote(addr: String) -> Result[String, String] effects { Async, FileSystem, Network } {
  let _ = await Fs.read_text("dep.cfg")?
  await Http.get(addr, "/status")
}
"#,
    )
    .unwrap();

    // Root package depending on `helper`
    let app = d.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("shiki.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nhelper = { path = \"../helper\" }\n",
    )
    .unwrap();
    fs::write(
        app.join("src/main.shiki"),
        r#"import helper

async fn main() effects { Async, Console, FileSystem, Network } {
  println("calling dep")
  let _ = await helper.load_remote("127.0.0.1:8080")
}
"#,
    )
    .unwrap();

    let out = run(&app, &["policy", "explain", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "explain must not execute comptime 1/0: stderr={}",
        text(&out.stderr)
    );
    let v = parse_json(&out.stdout);
    let modules = v["modules"].as_array().unwrap();
    assert!(
        modules
            .iter()
            .any(|m| m["package"] == "helper" && m["isDependency"] == true),
        "{v}"
    );
    let reqs = v["requirements"].as_array().unwrap();
    assert!(
        reqs.iter().any(|r| {
            r["package"] == "helper"
                && r["isDependency"] == true
                && r["capability"] == "fs.read"
                && r["target"]["value"] == "dep.cfg"
        }),
        "{v}"
    );
    assert!(
        reqs.iter().any(|r| {
            r["package"] == "helper"
                && r["isDependency"] == true
                && r["capability"] == "network.connect"
                && r["target"]["kind"] == "unknown"
        }),
        "{v}"
    );
    assert_eq!(v["summary"]["dependencies"], 1);
}

#[test]
fn explain_excludes_mocked_operations_inside_host_handlers() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("mocked.shiki"),
        r#"fn fake_read(p: String) -> Result[String, String] { Ok(p) }
fn fake_get(a: String, p: String) -> Result[String, String] { Ok(a + p) }

async fn main() effects { Async, Console } {
  let _ = await Fs.handle_read(Fs.read_text("mock.txt"), fake_read)
  let _ = await Http.handle(Http.get("127.0.0.1:80", "/"), fake_get)
  println("done")
}
"#,
    )
    .unwrap();

    let out = run(d, &["policy", "explain", "mocked.shiki", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let v = parse_json(&out.stdout);
    let reqs = v["requirements"].as_array().unwrap();
    assert!(!reqs.iter().any(|r| r["capability"] == "fs.read"), "{v}");
    assert!(
        !reqs.iter().any(|r| r["capability"] == "network.connect"),
        "{v}"
    );
    assert!(reqs.iter().any(|r| r["capability"] == "console"), "{v}");
}

#[test]
fn check_valid_missing_denied_and_malformed_policies() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::create_dir_all(d.join("data")).unwrap();

    fs::write(
        d.join("app.shiki"),
        r#"async fn main() effects { Async, Console, FileSystem, Environment, Random } {
  println("ok")
  let _ = await Fs.read_text("hello.txt")
  let _ = await Env.get("HOME")
  let _ = await Uuid.v4()
}
"#,
    )
    .unwrap();

    // Exact minimal valid policy -> passes on interpreter, native, wasi, and wasip2!
    let valid_policy = d.join("valid.json");
    fs::write(
        &valid_policy,
        r#"{"files":{"root":"data","allow":["read"]},"environment":["HOME"],"random":true}"#,
    )
    .unwrap();

    for target in ["interpreter", "native", "wasi", "wasip2"] {
        let out = run(
            d,
            &[
                "policy",
                "check",
                "app.shiki",
                "--policy",
                valid_policy.to_str().unwrap(),
                "--target",
                target,
                "--json",
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "target {target} failed: stdout={} stderr={}",
            text(&out.stdout),
            text(&out.stderr)
        );
        let v = parse_json(&out.stdout);
        assert_eq!(v["ok"], true, "{target}: {v}");
        assert_eq!(v["target"], target);
        assert_eq!(v["targetValidation"]["ok"], true);
        assert_eq!(v["errors"].as_array().unwrap().len(), 0);
        assert_eq!(v["unusedGrants"].as_array().unwrap().len(), 0);
    }

    // Missing capability (`random` omitted, wrong env var) -> fails with exit 1
    let missing_policy = d.join("missing.json");
    fs::write(
        &missing_policy,
        r#"{"files":{"root":"data","allow":["read"]},"environment":["OTHER_VAR"]}"#,
    )
    .unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "app.shiki",
            "--policy",
            missing_policy.to_str().unwrap(),
            "--target",
            "native",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let v = parse_json(&out.stdout);
    assert_eq!(v["ok"], false);
    let errors = v["errors"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|e| e["capability"] == "env.get" && e["kind"] == "denied_target"),
        "{v}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e["capability"] == "random" && e["kind"] == "missing_capability"),
        "{v}"
    );
    // Also reports OTHER_VAR as unused!
    let unused = v["unusedGrants"].as_array().unwrap();
    assert!(
        unused
            .iter()
            .any(|u| u["grant"] == "environment[OTHER_VAR]"),
        "{v}"
    );

    // Sandbox traversal literal path rejected even when read is granted
    fs::write(
        d.join("escape.shiki"),
        "async fn main() effects { Async, FileSystem } {\n  let _ = await Fs.read_text(\"../secret.txt\")\n}\n",
    )
    .unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "escape.shiki",
            "--policy",
            valid_policy.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let v = parse_json(&out.stdout);
    assert!(
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "denied_target" && e["message"].as_str().unwrap().contains("..")),
        "{v}"
    );

    // Malformed policy JSON -> exit 1 + targetValidation.ok == false
    let bad_policy = d.join("bad.json");
    fs::write(&bad_policy, "{ not valid json").unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "app.shiki",
            "--policy",
            bad_policy.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let v = parse_json(&out.stdout);
    assert_eq!(v["ok"], false);
    assert_eq!(v["targetValidation"]["ok"], false);

    // Missing policy file -> exit 1 + targetValidation.ok == false
    let out = run(
        d,
        &[
            "policy",
            "check",
            "app.shiki",
            "--policy",
            "does_not_exist.json",
            "--target",
            "native",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("cannot read policy"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn check_reuses_compiler_host_target_validators() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();

    // 1. WASI Preview 1 rejects `network` (requires --target wasip2) and `processes`
    fs::write(
        d.join("net.shiki"),
        "async fn main() effects { Async, Network } {\n  let _ = await Http.get(\"127.0.0.1:8080\", \"/\")\n}\n",
    )
    .unwrap();
    let net_policy = d.join("net.json");
    fs::write(&net_policy, r#"{"network":["127.0.0.1:8080"]}"#).unwrap();

    // Fails on `--target wasi` via wasi_policy::snapshot(..., false)
    let out_wasi = run(
        d,
        &[
            "policy",
            "check",
            "net.shiki",
            "--policy",
            net_policy.to_str().unwrap(),
            "--target",
            "wasi",
            "--json",
        ],
    );
    assert_eq!(out_wasi.status.code(), Some(1));
    let v = parse_json(&out_wasi.stdout);
    assert_eq!(v["targetValidation"]["ok"], false);
    assert!(
        v["targetValidation"]["error"]
            .as_str()
            .unwrap()
            .contains("network requires --target wasip2"),
        "{v}"
    );

    // Passes on `--target wasip2`, `--target native`, and `--target interpreter`!
    for target in ["wasip2", "native", "interpreter"] {
        let out = run(
            d,
            &[
                "policy",
                "check",
                "net.shiki",
                "--policy",
                net_policy.to_str().unwrap(),
                "--target",
                target,
                "--json",
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "{target}: {}",
            text(&out.stdout)
        );
        let v = parse_json(&out.stdout);
        assert_eq!(v["ok"], true, "{target}: {v}");
        assert_eq!(v["targetValidation"]["ok"], true);
    }

    // 2. WASI rejects `processes` (unknown field in WASI Grants)
    fs::write(
        d.join("proc.shiki"),
        "async fn main() effects { Async, Process } {\n  let _ = await Process.run(\"echo\", [\"hi\"])\n}\n",
    )
    .unwrap();
    let proc_policy = d.join("proc.json");
    fs::write(&proc_policy, r#"{"processes":[["echo","hi"]]}"#).unwrap();

    let out_wasi_proc = run(
        d,
        &[
            "policy",
            "check",
            "proc.shiki",
            "--policy",
            proc_policy.to_str().unwrap(),
            "--target",
            "wasi",
            "--json",
        ],
    );
    assert_eq!(out_wasi_proc.status.code(), Some(1));
    let v = parse_json(&out_wasi_proc.stdout);
    assert_eq!(v["targetValidation"]["ok"], false, "{v}");

    // Same process policy passes on native and interpreter
    for target in ["native", "interpreter"] {
        let out = run(
            d,
            &[
                "policy",
                "check",
                "proc.shiki",
                "--policy",
                proc_policy.to_str().unwrap(),
                "--target",
                target,
                "--json",
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "{target}: {}",
            text(&out.stdout)
        );
    }

    // 3. Native rejects interpreter-only `c_abs` (via native_policy("native-core"))
    fs::write(
        d.join("cabs.shiki"),
        "async fn main() effects { Async, Unsafe } {\n  let _ = await C.abs(-5)\n}\n",
    )
    .unwrap();
    let cabs_policy = d.join("cabs.json");
    fs::write(&cabs_policy, r#"{"c_abs":true}"#).unwrap();

    let out_native = run(
        d,
        &[
            "policy",
            "check",
            "cabs.shiki",
            "--policy",
            cabs_policy.to_str().unwrap(),
            "--target",
            "native",
            "--json",
        ],
    );
    assert_eq!(out_native.status.code(), Some(1));
    let v = parse_json(&out_native.stdout);
    assert_eq!(v["targetValidation"]["ok"], false);
    assert!(
        v["targetValidation"]["error"]
            .as_str()
            .unwrap()
            .contains("c_abs"),
        "{v}"
    );

    let out_interp = run(
        d,
        &[
            "policy",
            "check",
            "cabs.shiki",
            "--policy",
            cabs_policy.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(
        out_interp.status.code(),
        Some(0),
        "{}",
        text(&out_interp.stdout)
    );

    // 4. Clock semantics differ by target: omitted clock is allowed on interpreter,
    //    but denied on native/wasi; explicit `clock: false` is denied everywhere.
    fs::write(
        d.join("clock.shiki"),
        "async fn main() effects { Async, Clock } {\n  let _ = await Clock.now_millis()\n}\n",
    )
    .unwrap();
    let empty_policy = d.join("empty.json");
    fs::write(&empty_policy, "{}").unwrap();
    let no_clock_policy = d.join("no_clock.json");
    fs::write(&no_clock_policy, r#"{"clock":false}"#).unwrap();

    assert_eq!(
        run(
            d,
            &[
                "policy",
                "check",
                "clock.shiki",
                "--policy",
                empty_policy.to_str().unwrap(),
                "--target",
                "interpreter"
            ]
        )
        .status
        .code(),
        Some(0)
    );
    assert_eq!(
        run(
            d,
            &[
                "policy",
                "check",
                "clock.shiki",
                "--policy",
                no_clock_policy.to_str().unwrap(),
                "--target",
                "interpreter"
            ]
        )
        .status
        .code(),
        Some(1)
    );
    for target in ["native", "wasi"] {
        assert_eq!(
            run(
                d,
                &[
                    "policy",
                    "check",
                    "clock.shiki",
                    "--policy",
                    empty_policy.to_str().unwrap(),
                    "--target",
                    target
                ]
            )
            .status
            .code(),
            Some(1),
            "{target} must require clock: true"
        );
    }
}

#[test]
fn check_reports_unused_grants_and_unknown_dynamic_targets() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::create_dir_all(d.join("data")).unwrap();

    fs::write(
        d.join("dyn_fs.shiki"),
        r#"async fn read_one(name: String) -> Result[String, String] effects { Async, FileSystem, Environment } {
  let _ = await Env.get("HOME")
  await Fs.read_text(name)
}
"#,
    )
    .unwrap();

    let broad_policy = d.join("broad.json");
    fs::write(
        &broad_policy,
        r#"{"files":{"root":"data","allow":["read","create","modify"]},"environment":["HOME","EXTRA_UNUSED"],"random":true,"clock":true}"#,
    )
    .unwrap();

    let out_text = run(
        d,
        &[
            "policy",
            "check",
            "dyn_fs.shiki",
            "--policy",
            broad_policy.to_str().unwrap(),
            "--target",
            "native",
        ],
    );
    assert_eq!(
        out_text.status.code(),
        Some(0),
        "{}",
        text(&out_text.stderr)
    );
    let stdout = text(&out_text.stdout);
    assert!(stdout.contains("warning[unknown]:"), "{stdout}");
    assert!(stdout.contains("warning[unused-grant]:"), "{stdout}");
    assert!(stdout.contains("files.allow[create]"), "{stdout}");
    assert!(stdout.contains("files.allow[modify]"), "{stdout}");
    assert!(stdout.contains("environment[EXTRA_UNUSED]"), "{stdout}");
    assert!(stdout.contains("'random'"), "{stdout}");
    assert!(stdout.contains("'clock'"), "{stdout}");

    let out_json = run(
        d,
        &[
            "policy",
            "check",
            "dyn_fs.shiki",
            "--policy",
            broad_policy.to_str().unwrap(),
            "--target",
            "native",
            "--json",
        ],
    );
    assert_eq!(out_json.status.code(), Some(0));
    let v = parse_json(&out_json.stdout);
    assert_eq!(v["ok"], true);
    assert_eq!(v["unknowns"].as_array().unwrap().len(), 1);
    assert_eq!(v["unknowns"][0]["operation"], "Fs.read_text");
    let unused: Vec<&str> = v["unusedGrants"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|u| u["grant"].as_str())
        .collect();
    for expected in [
        "files.allow[create]",
        "files.allow[modify]",
        "environment[EXTRA_UNUSED]",
        "random",
        "clock",
    ] {
        assert!(
            unused.contains(&expected),
            "expected unused grant {expected:?} in {unused:?}"
        );
    }
}

#[test]
fn phase17_syntax_uses_stage2_module_info_and_fails_closed_on_stage0() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::create_dir_all(d.join("data")).unwrap();

    // Uses Phase 17 syntax (`linear struct` + `f"..."` string interpolation).
    fs::write(
        d.join("p17.shiki"),
        r#"linear struct Token { id: Int }

async fn fetch_item(name: String) -> Result[String, String] effects { Async, FileSystem } {
  await Fs.read_text(f"items/{name}.txt")
}
"#,
    )
    .unwrap();
    let policy = d.join("p17.json");
    fs::write(&policy, r#"{"files":{"root":"data","allow":["read"]}}"#).unwrap();

    // Under forced Stage 0: must fail closed with clear Stage 2 diagnostic (no silent fallback).
    let out_s0 = run_stage0(d, &["policy", "explain", "p17.shiki"]);
    assert_eq!(
        out_s0.status.code(),
        Some(1),
        "Stage 0 must fail closed on Phase 17 syntax: stdout={} stderr={}",
        text(&out_s0.stdout),
        text(&out_s0.stderr)
    );
    let err_s0 = text(&out_s0.stderr);
    assert!(
        err_s0.contains("Stage 2"),
        "expected clear Stage 2 requirement message, got: {err_s0}"
    );

    // Under Stage 2 (embedded or SHIKI_STAGE2_BIN): must succeed via non-executing
    // `module-info` query and classify `f"items/{name}.txt"` as `unknown`.
    if stage2_available() {
        let out_explain =
            run_with_stage2_if_configured(d, &["policy", "explain", "p17.shiki", "--json"]);
        assert_eq!(
            out_explain.status.code(),
            Some(0),
            "Stage 2 explain failed: stdout={} stderr={}",
            text(&out_explain.stdout),
            text(&out_explain.stderr)
        );
        let v = parse_json(&out_explain.stdout);
        assert!(
            v["declaredEffects"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e == "FileSystem"),
            "{v}"
        );
        let reqs = v["requirements"].as_array().unwrap();
        assert!(
            reqs.iter().any(|r| {
                r["capability"] == "fs.read"
                    && r["operation"] == "Fs.read_text"
                    && r["target"]["kind"] == "unknown"
                    && r["target"]["reason"]
                        .as_str()
                        .unwrap()
                        .contains("interpolated string")
            }),
            "{v}"
        );

        let out_check = run_with_stage2_if_configured(
            d,
            &[
                "policy",
                "check",
                "p17.shiki",
                "--policy",
                policy.to_str().unwrap(),
                "--target",
                "native",
                "--json",
            ],
        );
        assert_eq!(
            out_check.status.code(),
            Some(0),
            "Stage 2 check failed: stdout={} stderr={}",
            text(&out_check.stdout),
            text(&out_check.stderr)
        );
        let vc = parse_json(&out_check.stdout);
        assert_eq!(vc["ok"], true, "{vc}");
        assert_eq!(vc["unknowns"].as_array().unwrap().len(), 1, "{vc}");
    }
}
