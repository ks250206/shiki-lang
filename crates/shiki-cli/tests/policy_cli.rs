//! Integration tests for `shiki policy explain` and `shiki policy check`
//! (Issue #749):
//! - Fail-closed capability explanation (pure, Console/Fs/Network/Env/Clock/Random/Db,
//!   dependency packages, dynamic `unknown` targets, host handlers, non-executing).
//! - Pre-execution policy checking reusing `compiler_host.rs` target validators
//!   across `--target interpreter`, `--target native`, `--target wasm`, and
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
        .env_remove("SHIKI_TEST_EMITTER")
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
    assert!(text(&out.stderr).contains("expected 'explain', 'check' or 'bundle'"));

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

    // Exact minimal valid policy -> passes on interpreter, native, wasm, and wasip2!
    let valid_policy = d.join("valid.json");
    fs::write(
        &valid_policy,
        r#"{"files":{"root":"data","allow":["read"]},"environment":["HOME"],"random":true}"#,
    )
    .unwrap();

    for target in ["interpreter", "native", "wasm", "wasip2"] {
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

    // Fails on `--target wasm` via wasi_policy::snapshot(..., false)
    let out_wasi = run(
        d,
        &[
            "policy",
            "check",
            "net.shiki",
            "--policy",
            net_policy.to_str().unwrap(),
            "--target",
            "wasm",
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
        "async fn main() effects { Async, Process } {\n  let _ = await Process.run(\"/bin/echo\", [\"hi\"])\n}\n",
    )
    .unwrap();
    let proc_policy = d.join("proc.json");
    fs::write(&proc_policy, r#"{"processes":[["/bin/echo","hi"]]}"#).unwrap();

    let out_wasi_proc = run(
        d,
        &[
            "policy",
            "check",
            "proc.shiki",
            "--policy",
            proc_policy.to_str().unwrap(),
            "--target",
            "wasm",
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
    //    but denied on native/wasm; explicit `clock: false` is denied everywhere.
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
    for target in ["native", "wasm"] {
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

#[test]
fn check_enforces_spawns_schema_disjoint_from_processes_and_absolute_paths() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();

    // 1. Process.spawn with exact argv, stdin, env, cwd matches real `spawns` schema
    fs::write(
        d.join("spawn.shiki"),
        r#"async fn main() effects { Async, Process } {
  let _ = await Process.spawn("/bin/cat", ["-n"], "hello", [("MODE", "fast")], "/tmp")
}
"#,
    )
    .unwrap();

    // `processes` alone MUST NOT satisfy `Process.spawn` (disjoint!)
    let procs_only = d.join("procs_only.json");
    fs::write(&procs_only, r#"{"processes":[["/bin/cat","-n"]]}"#).unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "spawn.shiki",
            "--policy",
            procs_only.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    let v = parse_json(&out.stdout);
    assert_eq!(v["ok"], false, "{v}");

    // `spawns` missing stdin:true MUST be denied because input "hello" is nonempty
    let no_stdin = d.join("no_stdin.json");
    fs::write(
        &no_stdin,
        r#"{"spawns":[{"argv":["/bin/cat","-n"],"stdin":false,"env":{"MODE":"fast"},"cwd":"/tmp"}]}"#,
    )
    .unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "spawn.shiki",
            "--policy",
            no_stdin.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));

    // Exact matching `spawns` grant PASSES with 0 unused grants!
    let good_spawn = d.join("good_spawn.json");
    fs::write(
        &good_spawn,
        r#"{"spawns":[{"argv":["/bin/cat","-n"],"stdin":true,"env":{"MODE":"fast"},"cwd":"/tmp"}]}"#,
    )
    .unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "spawn.shiki",
            "--policy",
            good_spawn.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stdout));
    let v = parse_json(&out.stdout);
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["unusedGrants"].as_array().unwrap().len(), 0, "{v}");

    // 2. Relative program path in `Process.run` is rejected even if listed in `processes`
    fs::write(
        d.join("rel_proc.shiki"),
        "async fn main() effects { Async, Process } {\n  let _ = await Process.run(\"echo\", [\"hi\"])\n}\n",
    )
    .unwrap();
    let rel_policy = d.join("rel_policy.json");
    fs::write(&rel_policy, r#"{"processes":[["echo","hi"]]}"#).unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "rel_proc.shiki",
            "--policy",
            rel_policy.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    let v = parse_json(&out.stdout);
    assert!(
        v["errors"].as_array().unwrap().iter().any(|e| e["message"]
            .as_str()
            .unwrap()
            .contains("absolute program path")),
        "{v}"
    );
}

#[test]
fn check_std_fs_wrapper_not_hidden_by_direct_fs_call() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::create_dir_all(d.join("data")).unwrap();

    fs::write(
        d.join("mixed_fs.shiki"),
        r#"import std.fs as fs

async fn main() effects { Async, FileSystem } {
  let _ = await Fs.read_text("a.txt")
  let _ = await fs.remove("b.txt")
}
"#,
    )
    .unwrap();

    let read_only = d.join("read_only.json");
    fs::write(&read_only, r#"{"files":{"root":"data","allow":["read"]}}"#).unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "mixed_fs.shiki",
            "--policy",
            read_only.to_str().unwrap(),
            "--target",
            "native",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    let v = parse_json(&out.stdout);
    assert!(
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["capability"] == "fs.modify" && e["operation"] == "std.fs.remove"),
        "{v}"
    );
}

#[test]
fn check_eager_handler_arguments_not_discharged_and_db_handle_covers_all_db_ops() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();

    // 1. Eager argument `Fs.read_text("secret.txt")` inside `Fs.handle_read(work(...), fake)`
    //    MUST NOT be discharged!
    fs::write(
        d.join("eager_handler.shiki"),
        r#"fn fake(p: String) -> Result[String, String] { Ok(p) }
async fn work(s: String) -> Result[String, String] effects { Async, FileSystem } { Ok(s) }

async fn main() -> Result[Unit, String] effects { Async, FileSystem } {
  let _ = await Fs.handle_read(work(await Fs.read_text("secret.txt")?), fake)
  Ok(())
}
"#,
    )
    .unwrap();
    let empty = d.join("empty.json");
    fs::write(&empty, "{}").unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "eager_handler.shiki",
            "--policy",
            empty.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    let v = parse_json(&out.stdout);
    assert!(
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["capability"] == "fs.read" && e["operation"] == "Fs.read_text"),
        "{v}"
    );

    // 2. `Db.handle` discharges `Db.begin`, `Db.commit`, and `Db.rollback`
    fs::write(
        d.join("db_handled.shiki"),
        r#"fn mock_db(op: String, db: String, stmt: String, params: Array[Option[String]]) -> Result[(Int, Array[String], Array[Array[Option[String]]]), String] {
  Ok((0, [], []))
}

async fn main() effects { Async } {
  let _ = await Db.handle(Db.begin("app"), mock_db)
  let _ = await Db.handle(Db.commit(tx), mock_db)
  let _ = await Db.handle(Db.rollback(tx), mock_db)
}
"#,
    )
    .unwrap();
    let out = run(d, &["policy", "explain", "db_handled.shiki", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let v = parse_json(&out.stdout);
    assert_eq!(v["requirements"].as_array().unwrap().len(), 0, "{v}");
}

#[test]
fn check_companion_network_grants_for_smtp_http3_dns_and_ai() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();

    // 1. SMTP requires matching (name, address) in `smtp` AND `address` in `network`
    fs::write(
        d.join("smtp.shiki"),
        r#"async fn main() effects { Async, Network } {
  let _ = await Smtp.send("mail.test", "127.0.0.1:2525", "a@test", ["b@test"], "hi")
}
"#,
    )
    .unwrap();
    let smtp_no_net = d.join("smtp_no_net.json");
    fs::write(
        &smtp_no_net,
        r#"{"smtp":[{"name":"mail.test","address":"127.0.0.1:2525","security":"none"}]}"#,
    )
    .unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "smtp.shiki",
            "--policy",
            smtp_no_net.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    let v = parse_json(&out.stdout);
    assert!(
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["message"].as_str().unwrap().contains("policy.network")),
        "{v}"
    );

    let smtp_good = d.join("smtp_good.json");
    fs::write(
        &smtp_good,
        r#"{"network":["127.0.0.1:2525"],"smtp":[{"name":"mail.test","address":"127.0.0.1:2525","security":"none"}]}"#,
    )
    .unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "smtp.shiki",
            "--policy",
            smtp_good.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stdout));

    // 2. Http3.request requires `network` + `http3` + `tls`
    fs::write(
        d.join("h3.shiki"),
        r#"async fn main() effects { Async, Network } {
  let _ = await Http3.request("api.test", "127.0.0.1:4433", "GET", "/", [], [])
}
"#,
    )
    .unwrap();
    let h3_missing = d.join("h3_missing.json");
    fs::write(&h3_missing, r#"{"http3":["127.0.0.1:4433"]}"#).unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "h3.shiki",
            "--policy",
            h3_missing.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    let v = parse_json(&out.stdout);
    assert!(
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["message"].as_str().unwrap().contains("policy.network")),
        "{v}"
    );

    // 3. Dns.resolve requires companion `network` port on interpreter/native, not on wasip2
    fs::write(
        d.join("dns.shiki"),
        "async fn main() effects { Async, Network } {\n  let _ = await Dns.resolve(\"example.com\", 443)\n}\n",
    )
    .unwrap();
    let dns_only = d.join("dns_only.json");
    fs::write(&dns_only, r#"{"dns":["example.com"]}"#).unwrap();
    let out_interp = run(
        d,
        &[
            "policy",
            "check",
            "dns.shiki",
            "--policy",
            dns_only.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(
        out_interp.status.code(),
        Some(1),
        "{}",
        text(&out_interp.stdout)
    );
    let out_wasip2 = run(
        d,
        &[
            "policy",
            "check",
            "dns.shiki",
            "--policy",
            dns_only.to_str().unwrap(),
            "--target",
            "wasip2",
            "--json",
        ],
    );
    assert_eq!(
        out_wasip2.status.code(),
        Some(0),
        "{}",
        text(&out_wasip2.stdout)
    );

    let dns_with_net = d.join("dns_with_net.json");
    fs::write(
        &dns_with_net,
        r#"{"dns":["example.com"],"network":["93.184.216.34:443"]}"#,
    )
    .unwrap();
    let out_interp_ok = run(
        d,
        &[
            "policy",
            "check",
            "dns.shiki",
            "--policy",
            dns_with_net.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(
        out_interp_ok.status.code(),
        Some(0),
        "{}",
        text(&out_interp_ok.stdout)
    );

    // 4. AI service requires its address in `policy.network`
    fs::write(
        d.join("ai.shiki"),
        "async fn main() effects { Async, LLM, Network } {\n  let _ = await Ai.embed(\"hello\")\n}\n",
    )
    .unwrap();
    let ai_no_net = d.join("ai_no_net.json");
    fs::write(
        &ai_no_net,
        r#"{"ai_embed":{"address":"127.0.0.1:11434","model":"embed-v1"}}"#,
    )
    .unwrap();
    let out_ai_bad = run(
        d,
        &[
            "policy",
            "check",
            "ai.shiki",
            "--policy",
            ai_no_net.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(
        out_ai_bad.status.code(),
        Some(1),
        "{}",
        text(&out_ai_bad.stdout)
    );
    let ai_with_net = d.join("ai_with_net.json");
    fs::write(
        &ai_with_net,
        r#"{"network":["127.0.0.1:11434"],"ai_embed":{"address":"127.0.0.1:11434","model":"embed-v1"}}"#,
    )
    .unwrap();
    let out_ai_ok = run(
        d,
        &[
            "policy",
            "check",
            "ai.shiki",
            "--policy",
            ai_with_net.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(
        out_ai_ok.status.code(),
        Some(0),
        "{}",
        text(&out_ai_ok.stdout)
    );
}

#[test]
fn check_std_process_start_passes_with_starts_only_policy() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::create_dir_all(d.join("runs")).unwrap();

    fs::write(
        d.join("simulate.shiki"),
        r#"import std.process as process

async fn simulate(dir: String) -> Result[Int, String] effects { Async, Clock, Console, FileSystem, Process } {
  let command = process.command("/bin/sh").with_args(["simulate.sh", dir + "/input.txt"])
  let child = await process.start(command, process.to_files(dir + "/out.log", dir + "/err.log"))?
  while await child.try_wait()? == None {
    println("running")
    await Task.sleep(200)?
  }
  await child.wait()
}
"#,
    )
    .unwrap();

    let host_json = d.join("host.json");
    fs::write(
        &host_json,
        r#"{"starts":[{"argv":["/bin/sh","simulate.sh",{"within":"runs"}],"output":{"within":"runs"},"timeout_ms":86400000}]}"#,
    )
    .unwrap();

    let out = run(
        d,
        &[
            "policy",
            "check",
            "simulate.shiki",
            "--policy",
            host_json.to_str().unwrap(),
            "--target",
            "native",
            "--json",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "std.process.start must not falsely require files grant: stdout={} stderr={}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let v = parse_json(&out.stdout);
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["errors"].as_array().unwrap().len(), 0, "{v}");
    assert_eq!(v["unusedGrants"].as_array().unwrap().len(), 0, "{v}");
}

#[test]
fn check_rejects_target_unsupported_operations_even_when_grant_exists() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::create_dir_all(d.join("data")).unwrap();

    fs::write(
        d.join("rand_access.shiki"),
        r#"async fn main() effects { Async, FileSystem } {
  let w = await Fs.open_reader("a.txt")
  let _ = await Fs.write_at(w, 0, [1, 2])
}
"#,
    )
    .unwrap();
    let files_policy = d.join("files.json");
    fs::write(
        &files_policy,
        r#"{"files":{"root":"data","allow":["read","modify"]}}"#,
    )
    .unwrap();

    // Must FAIL on --target wasm even though `files` grants read + modify!
    let out_wasi = run(
        d,
        &[
            "policy",
            "check",
            "rand_access.shiki",
            "--policy",
            files_policy.to_str().unwrap(),
            "--target",
            "wasm",
            "--json",
        ],
    );
    assert_eq!(
        out_wasi.status.code(),
        Some(1),
        "{}",
        text(&out_wasi.stdout)
    );
    let v = parse_json(&out_wasi.stdout);
    assert!(
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "target_unsupported_operation"
                && e["operation"] == "Fs.write_at"),
        "{v}"
    );

    // Same program & policy PASSES on --target native
    let out_native = run(
        d,
        &[
            "policy",
            "check",
            "rand_access.shiki",
            "--policy",
            files_policy.to_str().unwrap(),
            "--target",
            "native",
            "--json",
        ],
    );
    assert_eq!(
        out_native.status.code(),
        Some(0),
        "{}",
        text(&out_native.stdout)
    );
}

#[test]
fn check_fails_closed_on_unresolved_import_and_preserves_unknowns_for_db_in_and_pipes() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::create_dir_all(d.join("data")).unwrap();

    // 1. Missing import in loose file fails closed with exit code 1 (not silent exit 0!)
    fs::write(
        d.join("missing_imp.shiki"),
        "import does_not_exist\nfn main() {}\n",
    )
    .unwrap();
    let out = run(d, &["policy", "explain", "missing_imp.shiki"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr).contains("cannot read imported module"),
        "{}",
        text(&out.stderr)
    );

    // 2. `Db.query_in` with literal statement emits `unknown` in `check` (dynamic tx db handle)
    fs::write(
        d.join("db_in.shiki"),
        r#"async fn run_in(tx: DbTransaction) effects { Async, Database } {
  let _ = await Db.query_in(tx, "get_one", ())
}
"#,
    )
    .unwrap();
    let db_policy = d.join("db.json");
    fs::write(
        &db_policy,
        r#"{"databases":{"app":{"driver":"sqlite","path":"app.db","statements":{"get_one":"SELECT 1"}}}}"#,
    )
    .unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "db_in.shiki",
            "--policy",
            db_policy.to_str().unwrap(),
            "--target",
            "interpreter",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stdout));
    let v = parse_json(&out.stdout);
    assert_eq!(v["unknowns"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["unknowns"][0]["operation"], "Db.query_in");

    // 3. Piped calls (with & without args) preserve exact path vs content argument order
    fs::write(
        d.join("piped.shiki"),
        r#"async fn pipe_ops(dyn_path: String) effects { Async, FileSystem } {
  let _ = await (dyn_path |> Fs.read_text)
  let _ = await ("out.txt" |> Fs.write_text("data"))
  let _ = await (dyn_path |> Fs.write_text("data"))
}
"#,
    )
    .unwrap();
    let out = run(d, &["policy", "explain", "piped.shiki", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let v = parse_json(&out.stdout);
    let reqs = v["requirements"].as_array().unwrap();
    assert!(
        reqs.iter()
            .any(|r| r["operation"] == "Fs.read_text" && r["target"]["kind"] == "unknown"),
        "{v}"
    );
    assert!(
        reqs.iter().any(|r| r["operation"] == "Fs.write_text"
            && r["target"]["kind"] == "literal"
            && r["target"]["value"] == "out.txt"),
        "{v}"
    );
    assert!(
        reqs.iter()
            .any(|r| r["operation"] == "Fs.write_text" && r["target"]["kind"] == "unknown"),
        "{v}"
    );
}

#[test]
fn wasmgc_checks_clock_and_entropy_grants_with_the_runtime_validator() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("clock.shiki"),
        "async fn main() effects { Async, Clock, Random } { let _ = await Clock.now_millis(); let _ = await Uuid.v4(); let _ = await Random.bytes(1) }",
    )
    .unwrap();
    for (policy, status) in [
        (r#"{"clock":true}"#, 1),
        (r#"{"clock":true,"random":false}"#, 1),
        (r#"{"random":true}"#, 1),
        (r#"{"random":true,"clock":false}"#, 1),
        (r#"{"clock":true,"entropy":true}"#, 1),
        ("{}", 1),
        (r#"{"clock":false}"#, 1),
        (r#"{"clock":true,"random":true}"#, 0),
        (r#"{"clock":true,"random":"yes"}"#, 1),
    ] {
        fs::write(d.join("policy.json"), policy).unwrap();
        let out = run_with_stage2_if_configured(
            d,
            &[
                "policy",
                "check",
                "clock.shiki",
                "--policy",
                "policy.json",
                "--target",
                "wasm-gc",
            ],
        );
        assert_eq!(out.status.code(), Some(status), "{policy}: {out:?}");
    }
}

#[test]
fn wasip2_hostname_https_is_disjoint_from_sockets_and_ip_pinning() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let check = |body: &str, policy: &str, success: bool| {
        fs::write(
            d.join("main.shiki"),
            format!(
                r#"import std.web
import std.http
async fn main() -> Result[Unit, String] effects {{ Async, Network }} {{
  let c = web.client(web.client_options())?
  let a = "https://api.test"
  let _ = await {body}?
  Ok(())
}}"#
            ),
        )
        .unwrap();
        fs::write(d.join("policy.json"), policy).unwrap();
        let out = run(
            d,
            &[
                "policy",
                "check",
                "main.shiki",
                "--target",
                "wasip2",
                "--policy",
                "policy.json",
                "--json",
            ],
        );
        assert_eq!(out.status.success(), success, "{body}: {out:?}");
        parse_json(&out.stdout)
    };
    let grants = r#"{"https_hosts":["Api.Test","api.test:8443"],"http":["Plain.Example.org:80"]}"#;
    for call in [
        r#"Http.post("https://API.test:443","/",[],[])"#,
        r#"Http.connect("https://api.test")"#,
        r#"web.request("https://api.test", http.get("/"))"#,
        r#"web.request_stream("https://api.test", http.get("/"), web.stream_options())"#,
        r#"web.fetch_at(c,"HTTPS://api.test/path",http.get("/"),0)"#,
    ] {
        let r = check(call, grants, true);
        assert_eq!(
            r["requirements"][0]["policyFields"],
            serde_json::json!(["https_hosts"]),
            "{r}"
        );
        assert!(r["unusedGrants"].to_string().contains("api.test:8443"));
        assert!(!r["unusedGrants"].to_string().contains("api.test:443"));
    }
    let r = check(
        r#"web.fetch_at(c,"http://plain.example.org/",http.get("/"),0)"#,
        grants,
        true,
    );
    assert!(!r["unusedGrants"].to_string().contains("Plain.Example.org"));
    for call in [
        r#"Http.get("https://api.test:444","/")"#,
        r#"Tcp.connect("api.test:443")"#,
        r#"web.request("plain.example.org:80",http.get("/"))"#,
    ] {
        let r = check(call, grants, false);
        assert_eq!(r["errors"][0]["kind"], "denied_target", "{r}");
    }
    let dynamic = r#"web.fetch_at(c,a,http.get("/"),0)"#;
    let r = check(dynamic, r#"{"https_hosts":["api.test"]}"#, true);
    assert_eq!(r["unusedGrants"], serde_json::json!([]));
    assert_eq!(
        r["requirements"][0]["policyFields"],
        serde_json::json!(["network", "http", "https_hosts"])
    );
    assert_eq!(
        check(dynamic, "{}", false)["errors"][0]["kind"],
        "missing_capability"
    );
    for call in [
        r#"Https.request("api.test","127.0.0.1:443","GET","/",[],[])"#,
        r#"Https.get("api.test",a,"/")"#,
        r#"Https.connect("api.test",a)"#,
        r#"web.https("api.test",a,http.get("/"))"#,
        r#"web.https_stream("api.test",a,http.get("/"),web.stream_options())"#,
        r#"web.client_https(c,"api.test",a,http.get("/"))"#,
        r#"web.client_https_at(c,"api.test",a,http.get("/"),0)"#,
    ] {
        let r = check(call, grants, false);
        assert_eq!(
            r["errors"][0]["kind"], "target_unsupported_operation",
            "{r}"
        );
        assert!(r["unusedGrants"].to_string().contains("api.test:443"));
    }
}

/// ADR 0472. `shiki run` and native programs grant HTTPS by hostname too, but
/// plain HTTP and every other socket still by address.
#[test]
fn hostname_https_grants_apply_to_the_interpreter_and_native() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    for target in ["interpreter", "native"] {
        let check = |call: &str, policy: &str, success: bool| {
            fs::write(
                d.join("main.shiki"),
                format!(
                    r#"import std.web
import std.http
async fn main() -> Result[Unit, String] effects {{ Async, Network }} {{
  let c = web.client(web.client_options())?
  let a = "https://api.test"
  let _ = await {call}?
  Ok(())
}}"#
                ),
            )
            .unwrap();
            fs::write(d.join("policy.json"), policy).unwrap();
            let mut args = vec!["policy", "check", "main.shiki", "--target", target];
            args.extend(["--policy", "policy.json", "--json"]);
            let out = run(d, &args);
            assert_eq!(
                out.status.success(),
                success,
                "{target} {call} {policy}: {out:?}"
            );
            parse_json(&out.stdout)
        };
        // `network` and `tls` let the second host be internal.
        let grants = r#"{"https_hosts":["Api.Test","api.test:8443"],
            "network":["10.0.0.5:8443","10.0.0.5:80"],
            "tls":[{"address":"10.0.0.5:8443","name":"api.test","ca_der":null}]}"#;
        for (call, unused) in [
            (r#"Http.get("https://API.test:443","/")"#, 4),
            (r#"Http.connect("https://api.test:8443")"#, 2),
            (r#"web.request("https://api.test", http.get("/"))"#, 4),
            (
                r#"web.request_stream("https://api.test:8443", http.get("/"), web.stream_options())"#,
                2,
            ),
        ] {
            let r = check(call, grants, true);
            assert_eq!(
                r["requirements"][0]["policyFields"],
                serde_json::json!(["https_hosts"]),
                "{r}"
            );
            assert_eq!(r["unusedGrants"].as_array().unwrap().len(), unused, "{r}");
        }
        for call in [
            r#"Http.get("https://api.test:444","/")"#,
            r#"Http.get("https://other.test","/")"#,
            r#"Http.get("https://10.0.0.5:8443","/")"#,
            r#"Http.get("api.test:443","/")"#,
            r#"Tcp.connect("https://api.test")"#,
            r#"Tcp.connect_tls("api.test","10.0.0.5:443")"#,
        ] {
            let r = check(call, grants, false);
            assert_eq!(r["errors"][0]["kind"], "denied_target", "{r}");
        }
        let hosts = r#"{"https_hosts":["api.test"]}"#;
        for call in [r#"Http.get(a,"/")"#, r#"web.fetch_at(c,a,http.get("/"),0)"#] {
            let r = check(call, hosts, true);
            assert_eq!(r["unusedGrants"], serde_json::json!([]), "{r}");
            let fields = r["requirements"][0]["policyFields"].to_string();
            assert!(fields.contains("https_hosts") && !fields.contains("\"http\""));
            let r = check(call, "{}", false);
            assert_eq!(r["errors"][0]["kind"], "missing_capability", "{r}");
        }
        // Plain HTTP by hostname stays a grant of wasip2.
        check(
            r#"Http.get("api.test:80","/")"#,
            r#"{"http":["api.test:80"]}"#,
            false,
        );
        for hosts in [
            r#"["*.test"]"#,
            r#"["10.0.0.5"]"#,
            r#"["a.test","A.test:443"]"#,
        ] {
            let r = check(
                r#"Http.get(a,"/")"#,
                &format!(r#"{{"https_hosts":{hosts}}}"#),
                false,
            );
            assert_eq!(r["errors"][0]["kind"], "target_policy_invalid", "{r}");
        }
    }
}

#[test]
fn wasip2_rejects_web_server_wrappers_even_with_outbound_grants() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("grants.json"), r#"{"https_hosts":["api.test"]}"#).unwrap();
    let mut source = String::from(
        r#"import std.web
import std.http
fn reply(req: http.Request) -> http.Response { http.empty(200) }
async fn app(req: http.Request) -> Result[http.Response,String] effects { Async } { Ok(reply(req)) }
async fn streamed(item: web.StreamIncoming) -> Result[Unit,String] effects { Async } { Ok(()) }
async fn main() -> Result[Unit,String] effects { Async, Network, Clock, Process } {
  let a = "127.0.0.1:8000"
  let opts = web.serve_options()
  let stream = web.stream_options()
  let s = await web.listen_with(a,opts)?
  if let Some(item) = await web.accept(s)? { await web.respond(item,http.empty(200))? }
  if let Some(item) = await web.accept_stream(s)? { await web.respond_whole(item,http.empty(200))? }
"#,
    );
    let calls = [
        "listen_tls_with(a,opts)",
        "listen_stream(a,stream)",
        "listen_stream_tls(a,stream)",
        "configure_server(s,opts)",
        "serve(s,reply,1)",
        "serve_async(s,app,1)",
        "serve_concurrent(s,app,opts)",
        "serve_until_signal(s,app,opts,1)",
        "serve_stream(s,streamed,opts)",
        "serve_stream_until_signal(s,streamed,opts,1)",
    ];
    for call in calls {
        source.push_str(&format!("  let _ = await web.{call}?\n"));
    }
    source.push_str("  Ok(())\n}\n");
    fs::write(d.join("main.shiki"), source).unwrap();
    let out = run(
        d,
        &[
            "policy",
            "check",
            "main.shiki",
            "--target",
            "wasip2",
            "--policy",
            "grants.json",
            "--json",
        ],
    );
    assert!(!out.status.success(), "{out:?}");
    let result = parse_json(&out.stdout);
    for member in ["listen_with", "accept", "accept_stream", "respond"]
        .into_iter()
        .chain(calls.iter().map(|c| c.split_once('(').unwrap().0))
    {
        assert!(
            result["errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|err| err["kind"] == "target_unsupported_operation"
                    && err["operation"] == format!("std.web.{member}")),
            "{member}: {result}"
        );
    }
}

#[test]
fn js_run_policy_error_points_to_the_program_in_text_and_json() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("app.shiki"), "fn main() {}\n").unwrap();
    fs::write(dir.join("invalid.json"), "{").unwrap();
    let args = [
        "run",
        "app.shiki",
        "--target",
        "js",
        "--policy",
        "invalid.json",
    ];
    let core = run_stage0(dir, &[&args[..], &["--pipeline", "core"]].concat());
    assert!(!core.status.success());
    assert!(
        text(&core.stderr).starts_with("app.shiki:1:1: error[SHK-I005]: "),
        "{core:?}"
    );
    assert_eq!(run_with_stage2_if_configured(dir, &args), core);

    for path in ["invalid.json", "missing.json"] {
        let json = [&args[..5], &[path, "--format=json"]].concat();
        let reference = run_stage0(dir, &json);
        let actual = run_with_stage2_if_configured(dir, &json);
        assert_eq!(actual.status.code(), Some(1));
        assert!(actual.stdout.is_empty());
        let d = parse_json(&actual.stderr);
        assert_eq!(d, parse_json(&reference.stderr));
        assert_eq!(d["code"], "SHK-I005");
        assert_eq!(d["span"]["file"], "app.shiki");
        assert_eq!(d["line"], 1);
        assert_eq!(d["column"], 1);
    }
}
