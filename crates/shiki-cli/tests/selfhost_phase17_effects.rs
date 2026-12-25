//! Issue #730: generic effects and effect groups (ADR 0398).
//!
//! Named `selfhost_phase17_effects` so that CI runs it in all configurations:
//! Stage 0 only (the `SHK-B002` guidance), a standalone Stage 2
//! (`SHIKI_TEST_STAGE2`) and an embedded Stage 2.
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

/// `None` without a Stage 2, and `Some(None)` for the embedded one.
fn stage2_bin() -> Option<Option<PathBuf>> {
    if cfg!(shiki_embedded_stage2) {
        return Some(None);
    }
    let found = std::env::var_os("SHIKI_TEST_STAGE2")
        .map(|s| Some(fs::canonicalize(s).expect("SHIKI_TEST_STAGE2")));
    if found.is_none() {
        eprintln!("skipping: no Stage 2 binary");
    }
    found
}

fn shiki_cmd(dir: &Path, stage: Option<&Path>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"));
    for key in [
        "SHIKI_NO_CACHE",
        "SHIKI_FRONTEND",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_STAGE2_BIN",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
        "SHIKI_OPT_DISABLE",
    ] {
        cmd.env_remove(key);
    }
    if let Some(bin) = stage {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd
}

fn run(dir: &Path, stage: Option<&Path>, args: &[&str]) -> Output {
    shiki_cmd(dir, stage).args(args).output().unwrap()
}

/// The standard output of a command that must succeed.
fn succeeds(dir: &Path, stage: Option<&Path>, args: &[&str]) -> String {
    let out = run(dir, stage, args);
    assert!(
        out.status.success(),
        "{args:?} failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

type Observed = (Option<i32>, String, Option<(String, String, u64, u64)>);

fn observed(out: &Output, context: &str) -> Observed {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let trap = (!out.status.success()).then(|| {
        let line = stderr.trim().lines().last().unwrap_or("");
        let d: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("{context}: {e}: {stderr}"));
        (
            d["code"].as_str().unwrap().to_owned(),
            d["message"].as_str().unwrap().to_owned(),
            d["span"]["startByte"].as_u64().unwrap(),
            d["span"]["endByte"].as_u64().unwrap(),
        )
    });
    if trap.is_none() {
        assert_eq!(stderr, "", "{context}: unexpected stderr");
    }
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    (out.status.code(), stdout, trap)
}

/// Build JavaScript and check that Stage 2 emitted it from Core, without a
/// handoff to another route.
fn build_js(dir: &Path, stage: Option<&Path>, pipeline: &str) -> PathBuf {
    let module = dir.join(format!("{pipeline}.mjs"));
    let trace = dir.join(format!("{pipeline}.trace"));
    let out = shiki_cmd(dir, stage)
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .args(["build", "main.shiki", "--target", "js"])
        .args(["--pipeline", pipeline, "-o"])
        .arg(&module)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "js ({pipeline}): {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let row: Value = serde_json::from_str(fs::read_to_string(&trace).unwrap().trim()).unwrap();
    assert_eq!(row["actualRoute"], "core", "js ({pipeline}): {row}");
    assert_eq!(row["frontend"], "stage2", "js ({pipeline}): {row}");
    let last = row["events"].as_array().unwrap().last().unwrap();
    assert_eq!(last["by"], "stage2", "js ({pipeline}): {row}");
    module
}

/// The Core VM, Native Core, WasmGC and JS Core agree on the output, the exit
/// status and the trap with its position.
fn assert_parity(name: &str, source: &str, stdout: &str, trap: Option<(&str, &str)>) {
    let Some(stage) = stage2_bin() else { return };
    let stage = stage.as_deref();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("main.shiki"), source).unwrap();
    let on = |target: &[&str]| {
        let args = [&["run", "main.shiki", "--format=json"], target].concat();
        observed(&run(dir, stage, &args), &format!("{name} on {target:?}"))
    };
    // The default run uses the Core VM: no other route knows the syntax.
    let expected = on(&[]);
    assert_eq!(expected.1, stdout, "{name}");
    let found = expected.2.as_ref();
    let found = found.map(|t| (t.0.as_str(), &source[t.2 as usize..t.3 as usize]));
    assert_eq!(found, trap, "{name}");
    for target in ["interpreter", "native", "wasm-gc", "js"] {
        let core = ["--target", target, "--pipeline", "core"];
        let args = if target == "interpreter" {
            &core[..2]
        } else {
            &core
        };
        assert_eq!(on(args), expected, "{name}: {target}");
    }
    for pipeline in ["core", "auto"] {
        let module = build_js(dir, stage, pipeline);
        let out = Command::new("node")
            .current_dir(dir)
            .env("SHIKI_DIAGNOSTIC_FORMAT", "json")
            .arg(&module)
            .output()
            .unwrap();
        let context = format!("{name}: node ({pipeline})");
        assert_eq!(observed(&out, &context), expected, "{context}");
    }
}

const STORE: &str = "effect Store[T] {\n  fn get() -> T\n  fn put(v: T)\n}\n";

fn with_store(rest: &str) -> String {
    format!("{STORE}{rest}")
}

#[test]
fn instances_of_a_generic_effect_have_distinct_contiguous_operations() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = with_store(
        r#"effect Ask[T]() -> T
fn swap[T](v: T) -> T effects { Store[T] } {
  let old = Store[T].get()
  Store[T].put(v)
  old
}
fn main() effects { Console } {
  println(Ask[Int].handle(fn() effects { Ask[Int] } { Ask[Int]() }, fn() { 3 }))
  println(Ask[String].handle(fn() effects { Ask[String] } { Ask[String]() }, fn() { "three" }))
  println(Store[Int].handle(fn() effects { Store[Int] } { swap(1) }, { get: fn() { 2 }, put: fn(v: Int) { () } }))
  println(Store[String].handle(fn() effects { Store[String] } { swap("a") }, { put: fn(v: String) { () }, get: fn() { "b" } }))
}
"#,
    );
    fs::write(dir.join("main.shiki"), source).unwrap();
    let module = fs::read_to_string(build_js(dir, stage.as_deref(), "core")).unwrap();
    // `$performGroup(ctx, first, operation, name, ...)`.
    let operation = |helper: &str, name: &str| -> Vec<u64> {
        let line = module
            .lines()
            .find(|l| l.contains(&format!("{helper}(ctx,")) && l.contains(&format!("\"{name}\"")))
            .unwrap_or_else(|| panic!("no {helper} of {name}"));
        let args = line.split_once(&format!("{helper}(ctx,")).unwrap().1;
        args.split(',').map_while(|a| a.parse().ok()).collect()
    };
    let int = operation("$performGroup", "Store[Int].get");
    let text = operation("$performGroup", "Store[String].get");
    for (name, get) in [("Store[Int]", &int), ("Store[String]", &text)] {
        assert_eq!(get[0], get[1], "{name}.get is the first operation");
        let put = operation("$performGroup", &format!("{name}.put"));
        assert_eq!(put, [get[0], get[0] + 1], "{name}");
        // One frame for the whole group.
        let handled = format!("$handleGroup(ctx,{},", get[0]);
        assert_eq!(module.matches(&handled).count(), 1, "{name}");
    }
    let ask = ["Ask[Int]", "Ask[String]"].map(|n| operation("$perform", n)[0]);
    let all: BTreeSet<_> = [ask[0], ask[1], int[0], int[0] + 1, text[0], text[0] + 1].into();
    assert_eq!(all.len(), 6, "{all:?}");
}

#[test]
fn groups_dispatch_and_forward_alike_on_every_target() {
    let source = with_store(
        r#"effect Ask[T]() -> T
effect Log {
  fn say(s: String)
  fn count() -> Int
}
effect group Web = { Console, Store[Int] }
effect group Both[T] = { Store[T], Ask[T], Web }

fn swap[T](v: T) -> T effects { Store[T] } {
  let old = Store[T].get()
  Store[T].put(v)
  old
}

fn both() -> String effects { Both[String] } {
  println("int " + Store[Int].get().to_string())
  Store[String].get() + Ask[String]()
}

// Each clause uses its own group: the operation and its sibling reach the
// handler outside.
fn nested() -> Int effects { Web } {
  Store[Int].handle(fn() effects { Web } { Store[Int].put(3); Store[Int].get() }, {
    get: fn() effects { Web } {
      println("inner get")
      Store[Int].put(10)
      Store[Int].get() + 1
    },
    put: fn(v: Int) effects { Web } {
      println("inner put " + v.to_string() + " sees " + Store[Int].get().to_string())
    },
  })
}

fn constant[T, R](value: T, body: fn() -> R effects { Store[T] | e }) -> R effects { | e } {
  Store[T].handle(body, { get: fn() { value }, put: fn(v: T) { () } })
}

fn outer[R](body: fn() -> R effects { Store[Int] | e }) -> R effects { Console | e } {
  Store[Int].handle(body, {
    get: fn() { 20 },
    put: fn(v: Int) effects { Console } { println("outer put " + v.to_string()) },
  })
}

fn main() effects { Console } {
  println(outer(fn() effects { Web } { nested() + Store[Int].get() }))
  println(constant(7, fn() effects { Store[Int], Console } {
    constant("s", fn() effects { Store[String], Web } {
      Ask[String].handle(fn() effects { Both[String] } { both() }, fn() { "!" })
    })
  }))
  println(constant("a", fn() effects { Store[String] } { swap("b") }))
  let get = fn() { 5 }
  let put = fn(v: Int) { () }
  println(Store[Int].handle(fn() effects { Store[Int] } { swap(2) }, { get, put }))
  // A function value performs in the scope of its call.
  let read = fn() effects { Store[Int] } { Store[Int].get() }
  println(constant(1, fn() effects { Store[Int] } { constant(2, read) * 10 + read() }))
  println(Log.handle(fn() effects { Log } { Log.say("hi"); Log.count() }, {
    say: fn(s: String) effects { Console } { println(s) },
    count: fn() { 2 },
  }))
}
"#,
    );
    let stdout = "inner put 3 sees 20\ninner get\nouter put 10\n41\nint 7\ns!\na\n5\n21\nhi\n2\n";
    assert_parity("dispatch", &source, stdout, None);
}

#[test]
fn cleanup_runs_in_the_restored_scope_on_every_target() {
    // An early return: `errdefer` and `defer` of the body use the group.
    let early = with_store(
        r#"fn early(n: Int) -> Result[Int, String] effects { Store[Int], Console } {
  defer { println("defer " + Store[Int].get().to_string()) }
  errdefer { println("errdefer " + Store[Int].get().to_string()) }
  Store[Int].put(n)
  if n > 0 {
    return Err("early")
  }
  Ok(Store[Int].get())
}

fn main() effects { Console } {
  for n in [1, 0] {
    let r = Store[Int].handle(fn() effects { Store[Int], Console } { early(n) }, {
      get: fn() { 9 },
      put: fn(v: Int) effects { Console } {
        defer { println("put done") }
        println("put " + v.to_string())
      },
    })
    println(match r { Ok(v) => v.to_string(), Err(e) => e })
  }
}
"#,
    );
    let stdout = "put 1\nput done\nerrdefer 9\ndefer 9\nearly\nput 0\nput done\ndefer 9\n9\n";
    assert_parity("early return", &early, stdout, None);

    // A trap inside a clause of the inner handler. The cleanup of the clause
    // reaches the outer handler, that of the body the inner one again.
    let trap = with_store(
        r#"fn body() -> Int effects { Store[Int], Console } {
  defer { println("body sees " + Store[Int].get().to_string()) }
  errdefer { println("errdefer") }
  Store[Int].put(0)
  Store[Int].get()
}

fn main() effects { Console } {
  defer { println("main") }
  println(Store[Int].handle(fn() effects { Store[Int], Console } {
    defer { println("outside sees " + Store[Int].get().to_string()) }
    Store[Int].handle(body, {
      get: fn() effects { Store[Int] } { Store[Int].get() + 1 },
      put: fn(v: Int) effects { Store[Int], Console } {
        defer { println("put sees " + Store[Int].get().to_string()) }
        println(1 / v)
      },
    })
  }, { get: fn() { 20 }, put: fn(v: Int) { () } }))
}
"#,
    );
    let stdout = "put sees 20\nerrdefer\nbody sees 21\noutside sees 20\nmain\n";
    assert_parity(
        "trap in a clause",
        &trap,
        stdout,
        Some(("SHK-R002", "1 / v")),
    );
}

/// `(name, source after STORE, code, a part of the message)`.
const REJECTED: &[(&str, &str, &str, &str)] = &[
    (
        "partial handler",
        "fn main() effects { Console } { println(Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() { 1 } })) }\n",
        "SHK-E001",
        "put",
    ),
    (
        "empty handler",
        "fn main() effects { Console } { println(Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, {})) }\n",
        "SHK-E001",
        "get",
    ),
    (
        "duplicate clause",
        "fn main() effects { Console } { println(Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() { 1 }, get: fn() { 2 }, put: fn(v: Int) { () } })) }\n",
        "SHK-E001",
        "get",
    ),
    (
        "unknown clause",
        "fn main() effects { Console } { println(Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() { 1 }, put: fn(v: Int) { () }, take: fn() { 1 } })) }\n",
        "SHK-E001",
        "take",
    ),
    (
        "clause of another instance",
        "fn main() effects { Console } { println(Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() { \"1\" }, put: fn(v: Int) { () } })) }\n",
        "SHK-T001",
        "",
    ),
    (
        "sibling without an outer handler",
        "fn main() effects { Console } {\n  println(Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() { 1 }, put: fn(v: Int) effects { Store[Int] } { let _ = Store[Int].get() } }))\n}\n",
        "SHK-E001",
        "Store[Int]",
    ),
    (
        "undeclared outer handler",
        "fn f() -> Int { Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() effects { Store[Int] } { Store[Int].get() }, put: fn(v: Int) { () } }) }\nfn main() {}\n",
        "SHK-E001",
        "Store[Int]",
    ),
    (
        "residual row of the body",
        "effect Other() -> Int\nfn f() -> Int { Store[Int].handle(fn() effects { Store[Int], Other } { Other() }, { get: fn() { 1 }, put: fn(v: Int) { () } }) }\nfn main() {}\n",
        "SHK-E001",
        "Other",
    ),
    (
        "residual row of a clause",
        "fn f() -> Int { Store[Int].handle(fn() effects { Store[Int] } { 1 }, { get: fn() { 1 }, put: fn(v: Int) effects { Console } { println(v) } }) }\nfn main() {}\n",
        "SHK-E001",
        "Console",
    ),
    (
        "handler of another instance",
        "fn f() -> Int { Store[String].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() { \"\" }, put: fn(v: String) { () } }) }\nfn main() {}\n",
        "SHK-E001",
        "Store[Int]",
    ),
    (
        "undeclared effect at the entry",
        "fn main() effects { Store[Int] } { Store[Int].put(1) }\n",
        "SHK-E001",
        "Store[Int]",
    ),
    (
        "missing type arguments",
        "fn f() effects { Store } {}\nfn main() {}\n",
        "SHK-T002",
        "Store",
    ),
    (
        "unknown operation",
        "fn f() -> Int effects { Store[Int] } { Store[Int].gett() }\nfn main() {}\n",
        "SHK-E001",
        "did you mean 'get'",
    ),
    (
        "handler of a static alias",
        "effect group Io = { Console, Store[Int] }\nfn f() effects { Console } { Io.handle(fn() {}, {}) }\nfn main() {}\n",
        "SHK-E001",
        "only names other effects",
    ),
    (
        "cyclic alias",
        "effect group A = { B }\neffect group B = { A }\nfn main() {}\n",
        "SHK-E001",
        "names itself",
    ),
    (
        "asynchronous handler",
        "async fn f() -> Int effects { Async } { await Store[Int].handle(fn() effects { Store[Int] } { 1 }, { get: fn() { 1 }, put: fn(v: Int) { () } }) }\nfn main() {}\n",
        "SHK-E002",
        "",
    ),
    (
        "asynchronous clause",
        "fn f() -> Int effects { Async } { Store[Int].handle(fn() effects { Store[Int] } { 1 }, { get: async fn() effects { Async } { 1 }, put: fn(v: Int) { () } }) }\nfn main() {}\n",
        "SHK-",
        "",
    ),
];

#[test]
fn invalid_groups_and_handlers_are_rejected() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (name, source, code, part) in REJECTED {
        fs::write(dir.join("main.shiki"), with_store(source)).unwrap();
        for command in [
            &["check", "main.shiki", "--format=json"][..],
            &[
                "build",
                "main.shiki",
                "--target",
                "native",
                "--format=json",
                "-o",
                "out",
            ],
        ] {
            let out = run(dir, stage.as_deref(), command);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{name}: {command:?} accepted it");
            let d = stderr
                .lines()
                .find_map(|l| serde_json::from_str::<Value>(l).ok())
                .unwrap_or_else(|| panic!("{name}: no diagnostic: {stderr}"));
            let message = d["message"].as_str().unwrap();
            assert!(
                d["code"].as_str().unwrap().starts_with(code) && message.contains(part),
                "{name}: {command:?}: {d}"
            );
            assert!(!dir.join("out").exists(), "{name}");
        }
    }
}

fn module_info(dir: &Path, stage: Option<&Path>, modules: &[(&str, &str)]) -> Value {
    let modules: Vec<_> = modules
        .iter()
        .map(|(path, source)| json!({"path": path, "source": source}))
        .collect();
    let mut child = shiki_cmd(dir, stage)
        .arg("module-info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let request = json!({"schemaVersion": 1, "modules": modules}).to_string();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(request.as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let answer: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(answer["ok"], true, "{answer}");
    answer
}

/// Built-in effects behind a group stay visible, also through imports.
#[test]
fn module_info_expands_groups_into_their_effects() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let answer = module_info(
        tmp.path(),
        stage.as_deref(),
        &[
            (
                "lib.shiki",
                "import net\nimport net.{Disk}\nimport far.{Remote}\npub import net.{Net}\npub effect group All[T] = { net.Net, Disk, Cell[T] }\npub effect Cell[T] {\n  fn get() -> T\n}\npub fn all() effects { All[Int] } {}\npub struct S {}\nimpl S {\n  pub fn far(self: Self) effects { Remote } {}\n}\n",
            ),
            (
                "net.shiki",
                "pub effect group Net = { Network, Clock }\npub effect group Disk = { FileSystem }\npub effect Audit() -> Int\npub fn plain() effects { Audit } {}\n",
            ),
        ],
    );
    let lib = &answer["modules"][0];
    let effects = json!(["Cell", "Clock", "FileSystem", "Network", "Remote"]);
    assert_eq!(lib["declaredEffects"], effects, "{answer}");
    // Its package may declare a group: the reader has to find out.
    assert_eq!(lib["foreignEffects"], json!(["far::Remote"]));
    assert_eq!(
        lib["effectGroups"],
        json!([
            {"name": "All", "effects": ["Cell", "Clock", "FileSystem", "Network"], "foreignEffects": []},
            {"name": "Net", "effects": ["Clock", "Network"], "foreignEffects": []},
        ])
    );
    let kinds: Vec<_> = lib["publicValues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| (v["name"].as_str().unwrap(), v["kind"].as_str().unwrap()))
        .collect();
    assert!(kinds.contains(&("All", "effect-group")), "{kinds:?}");
    assert!(kinds.contains(&("Cell", "effect")), "{kinds:?}");
    // A module without groups answers as before.
    let net = &answer["modules"][1];
    assert_eq!(net["declaredEffects"], json!(["Audit"]));
    assert!(net.get("foreignEffects").is_none());
}

fn package(root: &Path, name: &str, deps: &str, files: &[(&str, &str)]) {
    fs::create_dir_all(root.join("src")).unwrap();
    let manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\n{deps}"
    );
    fs::write(root.join("shiki.toml"), manifest).unwrap();
    for (file, text) in files {
        fs::write(root.join("src").join(file), text).unwrap();
    }
}

/// The security invariant of ADR 0398: `Bundle::effects` drops every name that
/// is not built in, so a group must never reach it unexpanded.
#[test]
fn lock_sbom_and_add_never_report_a_group_as_pure() {
    let Some(stage) = stage2_bin() else { return };
    let stage = stage.as_deref();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    package(
        &dir.join("groups"),
        "groups",
        "",
        &[
            (
                "lib.shiki",
                "pub import inner.{Disk}\npub effect group Net = { Network }\npub effect Audit() -> Int\n",
            ),
            (
                "inner.shiki",
                "module inner\npub effect group Disk = { FileSystem, Clock }\n",
            ),
        ],
    );
    // Only the names of the other package appear here.
    package(
        &dir.join("user"),
        "user",
        "groups = { path = \"../groups\" }\n",
        &[(
            "lib.shiki",
            "import groups\nimport groups.{Disk}\npub fn fetch() effects { groups.Net } {}\npub fn read() effects { Disk } {}\n",
        )],
    );
    package(
        &dir.join("local"),
        "local",
        "",
        &[(
            "lib.shiki",
            "effect group Web = { Network, FileSystem }\npub fn fetch() effects { Web } {}\n",
        )],
    );
    package(
        &dir.join("audited"),
        "audited",
        "groups = { path = \"../groups\" }\n",
        &[(
            "lib.shiki",
            "import groups\npub fn f() -> Int effects { groups.Audit } { groups.Audit() }\n",
        )],
    );
    let app = dir.join("app");
    package(
        &app,
        "app",
        "user = { path = \"../user\" }\nlocal = { path = \"../local\" }\naudited = { path = \"../audited\" }\n",
        &[(
            "main.shiki",
            "import user\nimport local\nfn main() effects { Network, FileSystem, Clock } {\n  user.fetch()\n  user.read()\n  local.fetch()\n}\n",
        )],
    );
    succeeds(&app, stage, &["check"]);
    succeeds(&app, stage, &["lock"]);
    let lock: Value =
        serde_json::from_str(&fs::read_to_string(app.join("shiki.lock")).unwrap()).unwrap();
    let effects = |name: &str| {
        let packages = lock["packages"].as_array().unwrap();
        packages.iter().find(|p| p["name"] == name).unwrap()["effects"].clone()
    };
    assert_eq!(effects("user"), json!(["Clock", "FileSystem", "Network"]));
    assert_eq!(effects("local"), json!(["FileSystem", "Network"]));
    // An effect of its own is handled by its user and needs no permission.
    assert_eq!(effects("audited"), json!([]));
    let sbom: Value =
        serde_json::from_str(&succeeds(&app, stage, &["sbom", "--locked", "--offline"])).unwrap();
    let declared: BTreeSet<_> = sbom["components"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| c["properties"].as_array().unwrap())
        .filter(|p| p["name"] == "shiki:declaredEffects")
        .map(|p| p["value"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        declared.contains("Clock,FileSystem,Network"),
        "{declared:?}"
    );
    assert!(declared.contains("FileSystem,Network"), "{declared:?}");

    let fresh = dir.join("fresh");
    package(&fresh, "fresh", "", &[("main.shiki", "fn main() {}\n")]);
    let text = succeeds(&fresh, stage, &["add", "local", "--path", "../local"]);
    assert!(text.contains("effects: FileSystem, Network"), "{text}");
    // `add` does not read the dependencies of the new package.
    let text = succeeds(&fresh, stage, &["add", "user", "--path", "../user"]);
    assert!(text.contains("unexpanded groups::Net"), "{text}");
    assert!(!text.contains("none (pure)"), "{text}");
}

#[test]
fn stage0_only_builds_name_the_missing_stage2() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (source, reason) in [
        (
            "effect group Io = { Console }\nfn main() {}\n",
            "effect group declaration",
        ),
        (
            "effect Ask[T]() -> T\nfn main() {}\n",
            "generic effect declaration",
        ),
        (
            "effect Log { fn say(s: String) }\nfn main() {}\n",
            "effect with several operations",
        ),
        (
            "import lib.{Store}\nfn f() effects { Store[Int] } {}\nfn main() {}\n",
            "generic effect",
        ),
        (
            "import lib.{Log}\nfn f(b: fn() -> Int) -> Int { Log.handle(b, { say: fn(s: String) { () } }) }\nfn main() {}\n",
            "effect group handler",
        ),
    ] {
        fs::write(dir.join("main.shiki"), source).unwrap();
        fs::write(
            dir.join("lib.shiki"),
            format!("module lib\npub {STORE}pub effect Log {{ fn say(s: String) }}\n"),
        )
        .unwrap();
        for command in ["check", "run", "build"] {
            let mut cmd = shiki_cmd(dir, None);
            cmd.env("SHIKI_FRONTEND", "stage0")
                .args([command, "main.shiki"]);
            let out = cmd.output().unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{command}: {source}");
            assert!(
                stderr.contains("SHK-B002")
                    && stderr.contains(reason)
                    && stderr.contains("distributed Shiki CLI"),
                "{command}: {source}: {stderr}"
            );
        }
    }
    // Stage 0 still runs an effect with one operation.
    fs::write(
        dir.join("main.shiki"),
        "effect Ask(n: Int) -> Int\nfn main() effects { Console } {\n  println(Ask.handle(fn() effects { Ask } { Ask(1) }, fn(n: Int) { n + 1 }))\n}\n",
    )
    .unwrap();
    let mut cmd = shiki_cmd(dir, None);
    cmd.env("SHIKI_FRONTEND", "stage0")
        .args(["run", "main.shiki"]);
    let out = cmd.output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "2\n",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The programs in the guides need Stage 2, so `guide_examples` leaves them.
#[test]
fn guide_programs_run() {
    let Some(stage) = stage2_bin() else { return };
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for guide in ["guide/effects.md", "en/guide/effects.md"] {
        let text = fs::read_to_string(docs.join(guide)).unwrap();
        let block = |after: &str, open: &str| {
            let at = text.find(after).unwrap() + after.len();
            let rest = &text[at..];
            let start = rest.find(open).unwrap() + open.len();
            let start = start + rest[start..].find('\n').unwrap() + 1;
            let end = start + rest[start..].find("```").unwrap();
            (at + end + 3, rest[start..end].to_owned())
        };
        let (after, program) = block("", "```text title=\"store.shiki\"");
        let rest = &text[after..];
        let output = rest.split("```").nth(1).unwrap();
        let output = output.split_once('\n').unwrap().1;
        fs::write(dir.join("main.shiki"), &program).unwrap();
        assert_eq!(
            succeeds(dir, stage.as_deref(), &["run", "main.shiki"]),
            output,
            "{guide}"
        );
        let alias = &text[text.find("effect group").unwrap()..];
        let alias = &alias[alias.find("```text\n").unwrap() + 8..];
        let alias = &alias[..alias.find("```").unwrap()];
        fs::write(dir.join("main.shiki"), program + alias).unwrap();
        succeeds(dir, stage.as_deref(), &["check", "main.shiki"]);
    }
}
