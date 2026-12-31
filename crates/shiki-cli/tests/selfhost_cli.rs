//! ADR 0309. Build once with the bootstrap profile and exercise the resulting
//! native Stage 2, including its dynamically linked compiler host.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/assertions.rs"]
mod assertions;
#[path = "selfhost_link/capture.rs"]
mod capture;
#[cfg(unix)]
#[path = "selfhost/host_ops.rs"]
mod host_ops;
#[path = "selfhost/native_host.rs"]
mod native_host;
#[path = "selfhost/stage1.rs"]
mod stage1;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const RUST: &str = env!("CARGO_BIN_EXE_shiki");
const UNSUPPORTED_CSV: &str = "Tensor[F64, 1, 1]([1.0]).to_csv()";

fn success(output: Output) -> Output {
    assert!(output.status.success(), "{output:?}");
    output
}
fn session(exe: &Path) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let uri = url::Url::from_file_path(dir.path().join("std-test.shiki"))
        .unwrap()
        .to_string();
    let mut child = Command::new(exe)
        .args(["lsp", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for mut msg in [
        json!({"method":"initialize","id":1,"params":{"capabilities":{}}}),
        json!({"method":"initialized","params":{}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"languageId":"shiki","version":1,
            "text":"import std.math\nfn main() { assert math.pi() > 3.0 }"
        }}}),
        json!({"method":"shutdown","id":2,"params":null}),
        json!({"method":"exit"}),
    ] {
        msg["jsonrpc"] = json!("2.0");
        let body = msg.to_string();
        write!(input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    }
    drop(input);
    let output = success(child.wait_with_output().unwrap());
    let mut data = std::str::from_utf8(&output.stdout).unwrap();
    let mut ids = vec![];
    let mut published = false;
    while !data.is_empty() {
        let (header, rest) = data.split_once("\r\n\r\n").unwrap();
        let (body, next) = rest.split_at(header.split_once(": ").unwrap().1.parse().unwrap());
        let reply: Value = serde_json::from_str(body).unwrap();
        if reply["method"] == "textDocument/publishDiagnostics" {
            assert_eq!(reply["params"]["diagnostics"], json!([]));
            published = true;
        } else {
            assert!(reply.get("result").is_some(), "{reply}");
            ids.push(reply["id"].clone());
        }
        data = next;
    }
    assert!(published);
    ids
}

// CI supplies either a standalone or an embedded compiler. When a local
// run needs to bootstrap one, unified_cli exercises the same cases below.
fn with_native_routes_stage(f: impl FnOnce(&Path, Option<&Path>)) {
    let tmp = tempfile::tempdir().unwrap();
    if cfg!(shiki_embedded_stage2) {
        f(tmp.path(), None);
    } else if let Some(stage) = std::env::var_os("SHIKI_TEST_STAGE2") {
        f(tmp.path(), Some(Path::new(&stage)));
    }
}

#[test]
fn native_routes_macros_and_pipelines() {
    with_native_routes_stage(check_native_routes_macros_and_pipelines);
}

#[test]
fn native_routes_user_effects() {
    with_native_routes_stage(check_native_routes_user_effects);
}

#[test]
fn native_routes_host_and_langarena() {
    with_native_routes_stage(check_native_routes_host_and_langarena);
}

#[test]
fn native_routes_async_and_patterns() {
    with_native_routes_stage(check_native_routes_async_and_patterns);
}

#[test]
fn native_routes_ad_and_exact() {
    with_native_routes_stage(check_native_routes_ad_and_exact);
}

#[test]
fn native_routes_containers_and_kernels() {
    with_native_routes_stage(check_native_routes_containers_and_kernels);
}

fn check_native_routes(dir: &Path, stage: Option<&Path>) {
    check_native_routes_macros_and_pipelines(dir, stage);
    check_native_routes_user_effects(dir, stage);
    check_native_routes_host_and_langarena(dir, stage);
    check_native_routes_async_and_patterns(dir, stage);
    check_native_routes_ad_and_exact(dir, stage);
    check_native_routes_containers_and_kernels(dir, stage);
}

struct RouteLab<'a> {
    dir: PathBuf,
    trace: PathBuf,
    src: PathBuf,
    exe: PathBuf,
    stage: Option<&'a Path>,
}

impl<'a> RouteLab<'a> {
    fn new(parent: &Path, name: &str, stage: Option<&'a Path>) -> Self {
        let dir = parent.join(format!("native-routes-{name}"));
        fs::create_dir(&dir).unwrap();
        let trace = dir.join("trace.jsonl");
        let src = dir.join("plain.shiki");
        let exe = dir.join("plain.exe");
        Self {
            dir,
            trace,
            src,
            exe,
            stage,
        }
    }

    fn build_to(&self, extra: &[&str], pipeline: &str, traced: bool, output: &str) -> Output {
        let _ = fs::remove_file(&self.trace);
        let mut c = Command::new(RUST);
        c.current_dir(&self.dir)
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER")
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .env("SHIKI_CACHE_DIR", self.dir.join("cache"))
            .env_remove("SHIKI_NO_CACHE")
            .env("SHIKI_PIPELINE", pipeline)
            .env_remove("SHIKI_PIPELINE_TRACE")
            .args(["build", "plain.shiki", "--target=native", "-o", output])
            .args(extra);
        if let Some(stage) = self.stage {
            c.env("SHIKI_STAGE2_BIN", stage);
        }
        if traced {
            c.env("SHIKI_PIPELINE_TRACE", &self.trace);
        }
        c.output().unwrap()
    }

    fn build(&self, extra: &[&str], pipeline: &str, traced: bool) -> Output {
        self.build_to(extra, pipeline, traced, "plain.exe")
    }

    fn paths(&self) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        (
            self.dir.clone(),
            self.trace.clone(),
            self.src.clone(),
            self.exe.clone(),
        )
    }

    fn event(&self, requested: &str, actual: &str) -> Value {
        let data = fs::read_to_string(&self.trace).unwrap();
        let row: Value = serde_json::from_str(&data).unwrap();
        assert_eq!(row["frontend"], "stage2", "{row}");
        assert_eq!(row["requestedPipeline"], requested);
        assert_eq!(row["actualRoute"], actual, "{row}");
        assert_eq!(row["command"], "build");
        assert_eq!(row["target"], "native");
        row
    }
}

fn check_effect_counts(stderr: &[u8]) {
    let report = std::str::from_utf8(stderr).unwrap();
    let mut fields = report.split_whitespace();
    let mut count = |prefix| {
        fields
            .next()
            .unwrap()
            .strip_prefix(prefix)
            .unwrap()
            .parse::<usize>()
            .unwrap()
    };
    let alloc = count("alloc_count=");
    let free = count("free_count=");
    let retain = count("retain_count=");
    let release = count("release_count=");
    assert_eq!(alloc, free, "{report}");
    assert_eq!(alloc + retain, release, "{report}");
}

fn check_native_routes_macros_and_pipelines(parent: &Path, stage: Option<&Path>) {
    let lab = RouteLab::new(parent, "macros-pipelines", stage);
    let (dir, trace, src, exe) = lab.paths();
    let build_to = |extra: &[&str], pipeline: &str, traced: bool, output: &str| {
        lab.build_to(extra, pipeline, traced, output)
    };
    let build = |extra: &[&str], pipeline: &str, traced: bool| lab.build(extra, pipeline, traced);
    let event = |requested: &str, actual: &str| lab.event(requested, actual);
    // The checker must reject a macro re-export at the selected name.
    fs::write(
        dir.join("dep.shiki"),
        "pub macro inc(x: Int) -> Int { x + 1 }",
    )
    .unwrap();
    let entry = "pub import dep.{inc}\nfn main() {}";
    fs::write(&src, entry).unwrap();
    let failure = build(&["--pipeline", "core", "--format=json"], "", true);
    assert!(!failure.status.success());
    let d: Value = serde_json::from_slice(&failure.stderr).unwrap();
    let expected =
        shiki_syntax::load(entry, |_, _| fs::read_to_string(dir.join("dep.shiki"))).unwrap_err();
    assert_eq!(d["code"], expected.code);
    assert_eq!(d["message"], expected.message);
    assert_eq!(d["span"]["file"], "plain.shiki");
    assert_eq!(d["span"]["startByte"], expected.span.start);
    assert_eq!(d["span"]["endByte"], expected.span.end);
    assert!(!trace.exists());

    fs::write(
        &src,
        include_str!("../../../tests/conformance/imported-macros.shiki"),
    )
    .unwrap();
    for _ in 0..2 {
        success(build(&["--pipeline", "core"], "", true));
        event("core", "core");
        assert_eq!(
            success(Command::new(&exe).output().unwrap()).stdout,
            include_str!("../../../tests/conformance/imported-macros.stdout")
                .replace("\r\n", "\n")
                .as_bytes()
        );
        fs::remove_file(&exe).unwrap();
    }
    // Local operators keep their definition spans even when the template
    // also contains nodes from an imported macro.
    for body in ["x / d", "num.min_int!(x, 5) / d"] {
        let source = format!(
            "import std.numeric as num\nmacro half(x: Int, d: Int) -> Int {{ {body} }}\n\
             fn main() effects {{ Console }} {{ let z = 0; println(half!(1, z)) }}\n"
        );
        fs::write(&src, source).unwrap();
        let trap = |cmd: &mut Command| -> Value {
            let output = cmd
                .current_dir(&dir)
                .env_remove("SHIKI_BACKTRACE")
                .arg("--format=json")
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1), "{output:?}");
            serde_json::from_slice(&output.stderr).unwrap()
        };
        let expected = trap(Command::new(RUST).args([
            "--frontend",
            "stage0",
            "run",
            "plain.shiki",
            "--target",
            "interpreter",
        ]));
        assert_eq!(expected["code"], "SHK-R002");
        assert_eq!(expected["line"], 2);
        success(build(&["--pipeline", "core"], "", true));
        event("core", "core");
        let actual = trap(&mut Command::new(&exe));
        for key in [
            "code",
            "message",
            "span",
            "line",
            "column",
            "endLine",
            "endColumn",
        ] {
            assert_eq!(actual[key], expected[key], "{body}: {key}");
        }
    }

    fs::write(
        dir.join("packing.shiki"),
        include_str!("../../../examples/imported-macro/packing.shiki"),
    )
    .unwrap();
    fs::write(
        &src,
        include_str!("../../../examples/imported-macro/main.shiki"),
    )
    .unwrap();
    success(build(&["--pipeline", "core"], "", true));
    event("core", "core");
    assert_eq!(
        success(Command::new(&exe).output().unwrap()).stdout,
        b"40\n8\n7\n"
    );

    fs::write(&src, "fn main() effects { Console } { println(42) }").unwrap();
    let baseline = success(build(&[], "", false));
    assert_eq!(baseline.stdout, b"plain.exe\n");
    let traced = success(build(&[], "", true));
    assert_eq!(traced.stdout, baseline.stdout);
    assert_eq!(traced.stderr, baseline.stderr);
    assert!(event("auto", "core")["reason"].is_null());
    let direct = success(build(
        &["--pipeline=core", "--explain", "--release"],
        "legacy",
        true,
    ));
    assert_eq!(direct.stdout, baseline.stdout);
    assert!(event("core", "core")["reason"].is_null());
    let text = String::from_utf8(direct.stderr).unwrap();
    assert!(
        text.contains("note[SHK-B004]") && text.contains("Cranelift"),
        "{text}"
    );
    assert_eq!(
        success(Command::new(&exe).output().unwrap()).stdout,
        b"42\n"
    );

    let explain = ["--explain", "--format", "json"];
    let cold = success(build(&explain, "core", false));
    let bytes = fs::read(&exe).unwrap();
    let warm = success(build(&explain, "core", false));
    assert_eq!(warm.stdout, cold.stdout);
    assert_eq!(warm.stderr, cold.stderr);
    assert_eq!(fs::read(&exe).unwrap(), bytes);
    let object = dir.join("plain-object");
    success(build_to(&["--emit", "obj"], "auto", true, "plain-object"));
    event("auto", "core");
    let bytes = fs::read(&object).unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("shiki_program_frames"));
    let legacy_object = build_to(&explain, "legacy", true, "plain.OBJ");
    assert_eq!(legacy_object.status.code(), Some(1), "{legacy_object:?}");
    let row = event("legacy", "unsupported");
    assert_eq!(row["feature"], "--pipeline legacy cannot emit an object");
    assert!(!dir.join("plain.OBJ").exists());

    let legacy = success(build(&explain, "legacy", true));
    assert!(event("legacy", "legacy")["reason"].is_null());
    assert_eq!(
        serde_json::from_slice::<Value>(&legacy.stdout).unwrap()["backend"],
        "native"
    );
    // One JSON object per line: the deprecation, then the route.
    let lines: Vec<Value> = std::str::from_utf8(&legacy.stderr)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let [warning, note] = &lines[..] else {
        panic!("{lines:?}")
    };
    assert_eq!(warning["code"], "SHK-B007");
    assert_eq!(note["actualRoute"], "legacy");
    assert!(note["message"].as_str().unwrap().contains("bundled runner"));
    assert_eq!(
        success(Command::new(&exe).output().unwrap()).stdout,
        b"42\n"
    );

    fs::write(&src, include_str!("selfhost/native_order.shiki")).unwrap();
    success(build(&[], "core", true));
    event("core", "core");
    assert_eq!(
        success(Command::new(&exe).output().unwrap()).stdout,
        b"1\n1\n0\n0\n"
    );
}

fn check_native_routes_user_effects(parent: &Path, stage: Option<&Path>) {
    let lab = RouteLab::new(parent, "user-effects", stage);
    let (dir, _, src, exe) = lab.paths();
    let build = |extra: &[&str], pipeline: &str, traced: bool| lab.build(extra, pipeline, traced);
    let event = |requested: &str, actual: &str| lab.event(requested, actual);
    let explain = ["--explain", "--format", "json"];

    // Force Stage 2 + Native Core without the bundled runner. Check the
    // process contract against the evaluator and check ownership separately.
    for source in [
        include_str!("../../../tests/conformance/user-effects.shiki"),
        include_str!("../../../tests/conformance/native-effect-rows.shiki"),
        r#"effect Read(key: String) -> Result[String, String]
fn body() -> Result[String, String] effects { Console, Read } {
  let items = ["one", "two"]
  defer { println(items) }
  errdefer { println("early") }
  let x = Read(items[1])?
  Ok(x + "!")
}
fn main() effects { Console } {
  println(Read.handle(body, fn(s: String) { Err("bad " + s) }))
  println(Read.handle(body, fn(s: String) { Ok(s) }))
}
"#,
        r#"effect Read(key: String) -> String
fn body() -> String effects { Console, Read } {
  let items = ["one", "two"]
  defer { println(items) }
  errdefer { println("early") }
  Read(items[1])
}
fn main() effects { Console } {
  defer { println("last") }
  println(Read.handle(body, fn(s: String) effects { Console } {
    defer { println(s) }
    assert false
    s
  }))
}
"#,
        r#"effect Ask() -> Int
fn body() -> Int effects { Ask } {
  let xs = ["live", "after"]
  let local view = xs.as_slice()
  let value = Ask()
  value + view[1].len()
}
fn main() effects { Console } {
  let data = [37]
  let local part = data.as_slice()
  println(Ask.handle(body, fn() { part[0] }))
}
"#,
        r#"effect Tag() -> String
fn body() -> String effects { Tag, Console } {
  defer { println(Tag()) }
  Tag()
}
fn main() effects { Console } {
  println(Tag.handle(body, fn() { "answer" }))
}
"#,
        r#"effect Fetch() -> Array[String]
fn body() -> Int effects { Fetch, Console } {
  let items = Fetch()
  defer { println(items) }
  errdefer { println("aborted") }
  assert items.len() == 0
  items.len()
}
fn main() effects { Console } {
  let prefix = ["owned"]
  println(Fetch.handle(body, fn() { prefix.push("item") }))
}
"#,
        r#"effect Ask() -> Int
fn body() -> Int effects { Ask } { Ask() }
fn again() -> Int { Ask.handle(body, again) }
fn main() effects { Console } { println(again()) }
"#,
        r#"effect Tick(n: Int, label: String) -> Array[String]
fn run() -> Array[String] effects { Tick } {
  let a = Tick(1, "x")
  let b = Tick(2, "y")
  a.push(b[0])
}
fn main() effects { Console } {
  let prefix = "log "
  println(Tick.handle(run, fn(n: Int, label: String) { [prefix + label + n.to_string()] }))
}
"#,
    ] {
        fs::write(&src, source).unwrap();
        let expected = Command::new(RUST)
            .current_dir(&dir)
            .args(["run", "plain.shiki", "--target", "interpreter"])
            .output()
            .unwrap();
        success(build(&[], "core", true));
        event("core", "core");
        let actual = Command::new(&exe).output().unwrap();
        assert_eq!(actual.status.code(), expected.status.code());
        assert_eq!(actual.stdout, expected.stdout);
        assert_eq!(actual.stderr, expected.stderr);
        let counted = Command::new(&exe)
            .env("SHIKI_NATIVE_COUNTS", "1")
            .output()
            .unwrap();
        assert_eq!(counted.status.code(), expected.status.code());
        check_effect_counts(&counted.stderr);
    }
    fs::write(
        &src,
        include_str!("../../shiki-interpreter/tests/native_cancel/handler_cancel.shiki"),
    )
    .unwrap();
    success(build(&[], "core", true));
    event("core", "core");
    let cancelled = Command::new(&exe)
        .env("SHIKI_NATIVE_TIMEOUT_MS", "20")
        .env("SHIKI_NATIVE_COUNTS", "1")
        .output()
        .unwrap();
    assert_eq!(cancelled.status.code(), Some(1));
    assert_eq!(
        cancelled.stdout,
        b"argument\nhandler\nabandon\nbody\nouter\n"
    );
    assert!(String::from_utf8_lossy(&cancelled.stderr).contains("SHK-R009"));
    check_effect_counts(&cancelled.stderr);
    fs::write(
        &src,
        "effect Missing() -> Int\nfn main() effects { Missing } { let n = Missing() }",
    )
    .unwrap();
    let rejected = build(&[], "core", false);
    assert!(!rejected.status.success());
    let expected = Command::new(RUST)
        .current_dir(&dir)
        .args(["run", "plain.shiki", "--target", "interpreter"])
        .output()
        .unwrap();
    assert_eq!(rejected.status.code(), expected.status.code());
    assert_eq!(rejected.stdout, expected.stdout);
    assert_eq!(rejected.stderr, expected.stderr);
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("SHK-E001"),
        "{rejected:?}"
    );

    fs::write(&src, "fn main() effects { Console } {\n  let xs = [1]\n  let ys = xs.push(2)\n  println(xs.len() + ys.len())\n}").unwrap();
    let copied = success(build(&explain, "auto", true));
    event("auto", "core");
    let notes = String::from_utf8(copied.stderr).unwrap();
    let notes: Vec<Value> = notes
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(notes[0]["code"], "SHK-B004");
    assert_eq!(notes[1]["code"], "SHK-B005");
    assert_eq!(notes[1]["copy"]["reason"], "used-later");

    // ADR 0486. Only the native plan sees an element which is used again, and
    // that a scalar field of the record does not keep the array.
    fs::write(&src, "struct Ring { cap: Int, items: Array[Int] }\nfn slow(r: Ring) -> Int { r.cap * 2 }\nfn add(s: Ring, v: Int) -> Ring {\n  let mut q = s.items\n  q = q.push(v)\n  Ring { cap: slow(s), items: q }\n}\nfn main() effects { Console } {\n  let rs = [add(Ring { cap: 1, items: [1] }, 2)]\n  let mut q = rs[0].items\n  q = q.push(3)\n  println(q.len() + rs[0].items.len())\n}").unwrap();
    let copied = success(build(&explain, "auto", true));
    event("auto", "core");
    let notes: Vec<Value> = String::from_utf8(copied.stderr)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .filter(|n: &Value| n["code"] == "SHK-B005")
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0]["copy"]["reason"], "shared");
    assert_eq!(notes[0]["copy"]["variable"], "q");
    assert_eq!(notes[0]["copy"]["related"]["line"], 12);
    let message = notes[0]["message"].as_str().unwrap();
    assert!(message.contains("'rs' (line 10)"), "{message}");
}

fn check_native_routes_host_and_langarena(parent: &Path, stage: Option<&Path>) {
    let lab = RouteLab::new(parent, "host-langarena", stage);
    let (dir, trace, src, exe) = lab.paths();
    let build = |extra: &[&str], pipeline: &str, traced: bool| lab.build(extra, pipeline, traced);
    let event = |requested: &str, actual: &str| lab.event(requested, actual);

    // A checkout with the native provider archive can exercise the full
    // workloads too. The smaller parity suites always run.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let archive = if cfg!(target_env = "msvc") {
        "shiki_providers.lib"
    } else {
        "libshiki_providers.a"
    };
    let providers = root.join("target/release").join(archive).is_file();
    native_host::check(&dir, &src, &exe, || {
        success(build(&[], "core", true));
        event("core", "core");
    });
    #[cfg(unix)]
    host_ops::check(&dir, &src, &exe, providers, || {
        success(build(&[], "core", true));
        event("core", "core");
    });
    // Nested option fields distinguish missing, null, and present values directly in Stage 2 Core (#584).
    for source in [
        r#"struct Patch { f: Option[Option[Int]] }
fn main() effects { Console } {
  for text in ["{}", "{\"f\":null}", "{\"f\":3}"] {
    let p: Patch = Json.decode(text).unwrap()
    println(p)
    println(Json.encode(p).unwrap())
  }
}"#,
        r#"struct Patch { f: Option[Option[Int]] }
fn main() effects { Console } {
  println(Json.encode(Patch { f: None }).unwrap())
}"#,
    ] {
        fs::write(&src, source).unwrap();
        let expected = success(
            Command::new(RUST)
                .current_dir(&dir)
                .args([
                    "run",
                    "plain.shiki",
                    "--frontend",
                    "stage0",
                    "--target",
                    "interpreter",
                ])
                .output()
                .unwrap(),
        );
        success(build(&[], "core", true));
        event("core", "core");
        assert_eq!(
            success(Command::new(&exe).output().unwrap()).stdout,
            expected.stdout
        );
    }

    // Worker arguments may have effects before the task starts (ADR 0170).
    // The parent applies them, so both lines precede the result.
    fs::write(
        &src,
        r#"fn tag(x: Int) -> Int effects { Console } { println(x); x }
async fn work(x: Int) -> Int effects { Async } { x + 1 }
async fn main() effects { Async, Console } {
  println(await Task.all([1, 2], 2, fn(x: Int) { work(tag(x)) }))
}"#,
    )
    .unwrap();
    for pipeline in ["core", "auto"] {
        success(build(&[], pipeline, true));
        event(pipeline, "core");
        assert_eq!(
            success(Command::new(&exe).output().unwrap()).stdout,
            b"1\n2\n[2, 3]\n"
        );
    }

    if providers {
        let bench = root.join("benchmarks/langarena").canonicalize().unwrap();
        let runner = dir.join("langarena.exe");
        let cases: Value =
            serde_json::from_slice(&fs::read(bench.join("test.js")).unwrap()).unwrap();
        assert_eq!(cases.as_array().unwrap().len(), 50);
        for pipeline in ["core", "auto"] {
            let _ = fs::remove_file(&trace);
            let mut cmd = Command::new(RUST);
            cmd.current_dir(&bench)
                .env_remove("SHIKI_FRONTEND")
                .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
                .env_remove("SHIKI_STAGE2_BIN")
                .env_remove("SHIKI_TEST_EMITTER")
                .env("SHIKI_PIPELINE_TRACE", &trace)
                .args([
                    "build",
                    "main.shiki",
                    "--target=native",
                    "--pipeline",
                    pipeline,
                    "-o",
                ])
                .arg(&runner);
            if let Some(stage) = stage {
                cmd.env("SHIKI_STAGE2_BIN", stage);
            }
            success(cmd.output().unwrap());
            event(pipeline, "core");
            let result = success(
                Command::new(&runner)
                    .current_dir(&bench)
                    .args(["--policy", "policy.json", "--", "test.js"])
                    .output()
                    .unwrap(),
            );
            let text = String::from_utf8(result.stdout).unwrap();
            let mut lines = text.lines();
            assert!(lines.next().unwrap().starts_with("start: "));
            for case in cases.as_array().unwrap() {
                let name = case["name"].as_str().unwrap();
                assert!(
                    lines
                        .next()
                        .unwrap()
                        .starts_with(&format!("{name}: OK in ")),
                    "{text}"
                );
            }
            assert!(lines.next().unwrap().ends_with(", 50, 50, 0"), "{text}");
            assert!(lines.next().is_none());
        }
    }
}

fn check_native_routes_async_and_patterns(parent: &Path, stage: Option<&Path>) {
    let lab = RouteLab::new(parent, "async-patterns", stage);
    let (dir, trace, src, exe) = lab.paths();
    let build_to = |extra: &[&str], pipeline: &str, traced: bool, output: &str| {
        lab.build_to(extra, pipeline, traced, output)
    };
    let build = |extra: &[&str], pipeline: &str, traced: bool| lab.build(extra, pipeline, traced);
    let event = |requested: &str, actual: &str| lab.event(requested, actual);
    let explain = ["--explain", "--format", "json"];
    let object = dir.join("plain-object");
    fs::write(&src, "fn main() effects { Console } { println(42) }").unwrap();
    success(build_to(&["--emit", "obj"], "auto", true, "plain-object"));
    event("auto", "core");
    let bytes = fs::read(&object).unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("shiki_program_frames"));

    fs::write(
        &src,
        "fn main() effects { State } { let c = Cell.new(Cell.new(0)) }",
    )
    .unwrap();
    let nested = build(&[], "core", false);
    assert!(!nested.status.success());
    assert!(
        String::from_utf8_lossy(&nested.stderr).contains("SHK-T007"),
        "{nested:?}"
    );

    // A clock read and a task combinator lower to a Core coroutine
    // (ADR 0351).
    let joined = r#"async fn work(x: Int) -> Int effects { Async } { x + 1 }
async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let start = await Clock.monotonic_nanos()?
  println(await Task.join(work(1), work(2)))
  Ok(())
}"#;
    fs::write(&src, joined).unwrap();
    success(build(&[], "core", true));
    event("core", "core");
    assert_eq!(
        success(Command::new(&exe).output().unwrap()).stdout,
        b"[2, 3]\n"
    );

    // Supported awaits before an unsupported cleanup must not produce a
    // partial Core build or run the prefix before fallback.
    let input = r#"async fn work(x: Int) -> Int effects { Async } { x + 1 }
async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let start = await Clock.monotonic_nanos()?
  println(await Task.timeout(50, Task.join(work(1), work(2))))
  defer { println(await Task.sleep(1)) }
  Ok(())
}"#;
    fs::write(&src, input).unwrap();
    let failed_object = build_to(&["--emit=obj"], "auto", true, "plain-object");
    assert_eq!(failed_object.status.code(), Some(1), "{failed_object:?}");
    assert!(
        event("auto", "unsupported")["feature"]
            .as_str()
            .unwrap()
            .contains("await in a cleanup")
    );
    assert_eq!(fs::read(&object).unwrap(), bytes);
    // Buffers need no effect of their own, so batch workers can use them too.
    let worker = r#"async fn size(x: Int) -> Result[Int, String] effects { Async } {
  let b = await Io.buffer()?
  await Io.write(b, "a".repeat(x))?
  Ok(await Io.contents(b)?.len())
}
async fn main() effects { Async, Console } {
  println(await Task.all([1, 2], 2, fn(x: Int) { size(x) }))
}"#;
    fs::write(&src, worker).unwrap();
    success(build(&[], "core", true));
    event("core", "core");
    assert_eq!(
        success(Command::new(&exe).output().unwrap()).stdout,
        b"[Ok(1), Ok(2)]\n"
    );
    fs::write(&src, input).unwrap();
    let unsupported = build(&explain, "core", true);
    assert_eq!(unsupported.status.code(), Some(1), "{unsupported:?}");
    let row = event("core", "unsupported");
    assert!(
        row["feature"]
            .as_str()
            .unwrap()
            .contains("await in a cleanup"),
        "{row}"
    );
    assert_eq!(row["span"]["startByte"], input.find("defer").unwrap());
    // The default never bundles the interpreter instead (ADR 0368).
    let refused = build(&["--explain"], "auto", true);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let text = String::from_utf8(refused.stderr).unwrap();
    assert!(text.contains("plain.shiki:5:3: error[SHK-B001]"), "{text}");
    assert!(text.contains("await in a cleanup") && text.contains("shiki run"));
    assert_eq!(event("auto", "unsupported")["span"], row["span"]);
    let legacy = success(build(&[], "legacy", true));
    assert!(String::from_utf8_lossy(&legacy.stderr).starts_with("warning[SHK-B007]: "));
    event("legacy", "legacy");
    assert_eq!(
        success(Command::new(&exe).output().unwrap()).stdout,
        b"Ok([2, 3])\nOk(())\n"
    );

    // The full checker must get the last word even when a runner is forbidden.
    for (source, code) in [
        (r#"fn main() { let x: Int = "a" }"#, "SHK-T001"),
        ("fn main() { let x = missing }", "SHK-N001"),
    ] {
        fs::write(&src, source).unwrap();
        for (pipeline, dest, emit) in [
            ("core", "invalid.exe", false),
            ("auto", "invalid.o", false),
            ("auto", "invalid", true),
        ] {
            let mut args = explain.to_vec();
            if emit {
                args.extend(["--emit", "obj"]);
            }
            let failure = build_to(&args, pipeline, true, dest);
            assert_eq!(failure.status.code(), Some(1), "{failure:?}");
            let d: Value = serde_json::from_slice(&failure.stderr).unwrap();
            assert_eq!(d["code"], code, "{d}");
            assert_eq!(d["span"]["file"], "plain.shiki");
            assert!(!trace.exists(), "checker errors have no backend route");
            assert!(!dir.join(dest).exists());
        }
    }

    // Run the same source with the reference interpreter and both native routes.
    let parity = |source: &str, expected: &str| {
        fs::write(&src, source).unwrap();
        let reference = success(
            Command::new(RUST)
                .current_dir(&dir)
                .args(["--frontend", "stage0", "run", "plain.shiki"])
                .output()
                .unwrap(),
        );
        assert_eq!(reference.stdout, expected.as_bytes(), "{source}");
        for pipeline in ["auto", "core"] {
            success(build(&["--pipeline", pipeline], "", true));
            assert!(event(pipeline, "core")["reason"].is_null());
            let actual = success(Command::new(&exe).output().unwrap());
            assert_eq!(actual.stdout, reference.stdout, "{source}");
            assert_eq!(actual.stderr, reference.stderr, "{source}");
        }
    };
    parity(
        "struct Label[const N: Nat] { id: Int }\nfn label[const N: Nat](id: Int) -> Label[N] { Label { id } }\nfn main() effects { Console } { println(label[2](2).id); println(label[3](3).id) }",
        "2\n3\n",
    );
    parity(
        include_str!("selfhost/nat.shiki"),
        "[1, 2]\n[2, 1]\n[1, 2]\n",
    );
    parity(
        "fn foo[const M: Nat, const N: Nat]() {}\nfn main() { foo[1, 2]() }",
        "",
    );
    success(build_to(&["--emit", "obj"], "auto", true, "nat.o"));
    event("auto", "core");

    parity(
        include_str!("selfhost/coalesce.shiki"),
        "left\nSome(3)\nleft\nrhs\nSome(7)\nnested\nNone\nnested\nSome(4)\nnested\nrhs\nSome(7)\nSome(None)\n",
    );

    parity(
        include_str!("selfhost/patterns.shiki"),
        "once\n1\n2\n田中\nonce\n2\n雪\nonce\n短\nonce\nother\n",
    );
    parity(include_str!("selfhost/guards.shiki"), "(3, 3)\n");
    parity(
        include_str!("selfhost/pattern_payload.shiki"),
        "abc\n🌏\nnone\n",
    );
    parity(
        r#"fn pick(e: Option[Int]) -> Int {
  match e { Some(n) if { return n } => 1, _ => 2 }
}
fn size(s: String) -> Int {
  match s { "" => 0, text if { return text.len() } => 1, _ => 2 }
}
fn main() effects { Console } { println((pick(Some(9)), size("abc"))) }"#,
        "(9, 3)\n",
    );
    parity(
        r#"fn pick(s: String) -> String {
  match s { "前置" if false => "wrong", "前" .. rest => rest, _ => "other" }
}
fn main() effects { Console } { println(pick("前置")) }"#,
        "置\n",
    );
    parity(
        include_str!("../../../tests/conformance/scoped-variants.shiki"),
        &include_str!("../../../tests/conformance/scoped-variants.stdout").replace("\r\n", "\n"),
    );

    for (source, code) in [
        (
            "enum E { A(Int), B }\nfn main() effects { Console } { let e = E.B; println(match e { E.A(n) => n }) }",
            "SHK-M001",
        ),
        (
            "fn f(b: Bool) -> Int { match b {} }\nfn main() effects { Console } { println(f(true)) }",
            "SHK-M001",
        ),
        (
            r#"fn main() effects { Console } { println(match "foo" { "f" .. x => x }) }"#,
            "SHK-M001",
        ),
        (
            r#"fn main() effects { Console } { println(match "ab" { "a" => 1, s if s == "b" => 2 }) }"#,
            "SHK-M001",
        ),
        (
            r#"fn main() effects { Console } { println(Some(2) ?? Some("bad")) }"#,
            "SHK-T001",
        ),
        (
            "fn foo[const N: Nat]() {}\nfn main() { foo[4294967296]() }",
            "SHK-T001",
        ),
        (
            "fn foo[const M: Nat, const N: Nat]() {}\nfn main() { foo[1, Int]() }",
            "SHK-T002",
        ),
        (
            r#"struct P { n: Int }
fn main() effects { Console } { let p = P { n: 1 }; println(match p { P { n: "x" } => 0, _ => 1 }) }"#,
            "SHK-T001",
        ),
    ] {
        fs::write(&src, source).unwrap();
        let reference = Command::new(RUST)
            .current_dir(&dir)
            .args([
                "--frontend",
                "stage0",
                "run",
                "plain.shiki",
                "--format=json",
            ])
            .output()
            .unwrap();
        assert_eq!(reference.status.code(), Some(1), "{reference:?}");
        let expected: Value = serde_json::from_slice(&reference.stderr).unwrap();
        assert_eq!(expected["code"], code, "{expected}");
        for pipeline in ["auto", "core"] {
            let out = build_to(&explain, pipeline, true, "invalid.exe");
            assert_eq!(out.status.code(), Some(1), "{source}: {out:?}");
            let actual: Value = serde_json::from_slice(&out.stderr).unwrap();
            for key in ["code", "span", "line", "column", "endLine", "endColumn"] {
                assert_eq!(actual[key], expected[key], "{source}: {actual}");
            }
            assert!(!trace.exists());
            assert!(!dir.join("invalid.exe").exists());
        }
    }

    // Runner validation can fail after the host has accepted a handoff.
    fs::write(&src, r#"async fn main() effects { Async, Network } { let _ = await Http.serve_once("127.0.0.1:1", fn(m: String, p: String, b: String) { p }) }"#).unwrap();
    let denied = build_to(&explain, "legacy", true, "failed.exe");
    assert_eq!(denied.status.code(), Some(1), "{denied:?}");
    assert!(
        String::from_utf8_lossy(&denied.stderr)
            .contains("Http.serve_once requires the native interpreter"),
        "{denied:?}"
    );
    event("legacy", "legacy");
    assert!(!dir.join("failed.exe").exists());
}

fn check_native_routes_ad_and_exact(parent: &Path, stage: Option<&Path>) {
    let lab = RouteLab::new(parent, "ad-exact", stage);
    let (dir, _, src, exe) = lab.paths();
    let build_to = |extra: &[&str], pipeline: &str, traced: bool, output: &str| {
        lab.build_to(extra, pipeline, traced, output)
    };
    let build = |extra: &[&str], pipeline: &str, traced: bool| lab.build(extra, pipeline, traced);
    let event = |requested: &str, actual: &str| lab.event(requested, actual);
    let explain = ["--explain", "--format", "json"];

    // A finite wide derivative can round to infinity in the result tensor.
    // Zero primals isolate that conversion from overflow in the forward pass.
    for (dtype, expected) in [
        ("F16", "[0.0999755859375]\n[65.375]\ntrue\ntrue\n"),
        ("BF16", "[0.10009765625]\n[65]\ntrue\ntrue\n"),
    ] {
        let program = r#"fn main() effects { Console } {
  let t = Tensor[DTYPE, 1]([3.3])
  let z = Tensor[DTYPE, 1]([0.0])
  println(t.grad(fn(x: Tensor[DTYPE, 1]) { (x * 0.1).sum() }).unwrap().data())
  println(t.hvp(fn(x: Tensor[DTYPE, 1]) { (x*x*x).sum() }, t).unwrap().data())
  println(z.grad(fn(x: Tensor[DTYPE, 1]) { (x * 1.0e40).sum() }).is_err())
  println(z.hvp(fn(x: Tensor[DTYPE, 1]) { (x*x * 1.0e40).sum() }, t).is_err())
}
"#;
        fs::write(&src, program.replace("DTYPE", dtype)).unwrap();
        for target in ["interpreter", "js", "native", "jit"] {
            let mut cmd = Command::new(RUST);
            cmd.current_dir(&dir).env_remove("SHIKI_STAGE2_BIN");
            if target == "interpreter" {
                cmd.args(["--frontend", "stage0"]);
            } else if let Some(stage) = stage {
                cmd.env("SHIKI_STAGE2_BIN", stage);
            }
            cmd.args(["run", "plain.shiki", "--target", target]);
            if matches!(target, "native" | "jit") {
                cmd.args(["--pipeline", "core"]);
            }
            let out = success(cmd.output().unwrap());
            assert_eq!(
                String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n"),
                expected,
                "{dtype} {target}"
            );
        }
    }

    // Both calls are unsupported. The first call must determine the diagnostic.
    let source = format!(
        "// 式\r\nfn main() effects {{ Console }} {{\r\n  println({UNSUPPORTED_CSV})\r\n  println(Tensor[F64, 1, 1]([2.0]).to_csv())\r\n}}\r\n"
    );
    let start = source.find(UNSUPPORTED_CSV).unwrap();
    fs::write(&src, source).unwrap();
    // Unlink any just-executed binary before writing so Linux cannot return ETXTBSY.
    let _ = fs::remove_file(&exe);
    fs::write(&exe, "untouched").unwrap();
    for pipeline in ["core", "auto"] {
        let output = build(&explain, pipeline, true);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let row = event(pipeline, "unsupported");
        assert_eq!(row["reason"], "core_unsupported");
        assert_eq!(row["feature"], "unsupported Core method to_csv");
        assert_eq!(
            row["span"],
            json!({"file":"plain.shiki", "startByte":start, "endByte":start+UNSUPPORTED_CSV.len()})
        );
        assert_eq!(row["line"], 3);
        assert_eq!(row["column"], 11);
        let d: Value = serde_json::from_slice(&output.stderr).unwrap();
        for key in [
            "actualRoute",
            "frontend",
            "reason",
            "feature",
            "span",
            "line",
            "column",
        ] {
            assert_eq!(d[key], row[key], "{key}");
        }
        assert!(!d["message"].as_str().unwrap().contains("Cranelift"));
        assert_eq!(d["code"], "SHK-B001");
        assert!(output.stdout.is_empty());
        assert_eq!(fs::read(&exe).unwrap(), b"untouched");
        let object = build_to(
            &["--emit", "obj", "--explain", "--format", "json"],
            pipeline,
            true,
            "plain-object",
        );
        assert_eq!(object.status.code(), Some(1));
        assert_eq!(object.stderr, output.stderr);
        assert_eq!(event(pipeline, "unsupported"), row);
    }
    let text = build(&["--pipeline", "core"], "auto", true);
    assert_eq!(text.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&text.stderr).contains("plain.shiki:3:11: error[SHK-B001]"));
    event("core", "unsupported");

    // The tensor case calls a function item through a captured function value.
    // Repeated builds must use the same route and produce the same output.
    for (source, expected) in [
        (
            "fn main() effects { Console } { println(0.5.second_derivative(fn(x: F64) { x * x })) }",
            "Ok(2)\n",
        ),
        (
            "fn main() effects { Console } {
              println(2.0.grad(fn(x: F64) { x.grad(fn(y: F64) { y*y*y }).unwrap() }))
            }",
            "Ok(12)\n",
        ),
        (
            "trait Eval { fn eval(self: Self, x: F64) -> F64 }
             struct A { a: F64 }
             impl Eval for A {
               fn eval(self: A, x: F64) -> F64 { x.grad(fn(y: F64) { y*y*y }).unwrap() }
             }
             fn via(v: dyn Eval, x: F64) -> F64 { v.eval(x) }
             fn main() effects { Console } {
               println(2.0.grad(fn(x: F64) { via(A { a: 1.0 }, x) }))
             }",
            "Ok(12)\n",
        ),
        (
            "fn loss(x: F64) -> F64 { let t = Tensor[F64, 2]([x, x]); (t * t).sum() }
             fn objective(x: F64, f: fn(F64) -> F64) -> F64 { f(x) }
             fn run(f: fn(F64) -> F64) -> Result[F64, String] {
               2.0.grad(fn(x: F64) { objective(x, f) })
             }
             fn main() effects { Console } { println(run(loss)) }",
            "Ok(8)\n",
        ),
    ] {
        fs::write(&src, source).unwrap();
        for pipeline in ["core", "auto", "legacy"] {
            success(build(&explain, pipeline, true));
            event(
                pipeline,
                if pipeline == "legacy" {
                    "legacy"
                } else {
                    "core"
                },
            );
            assert_eq!(
                success(Command::new(&exe).output().unwrap()).stdout,
                expected.as_bytes()
            );
        }
    }

    // A user string that happens to name a provider must not pull it in.
    // Conversely, a facade call must survive inlining into main.
    let exact = |program: &str| {
        fs::write(&src, program).unwrap();
        success(build(&["--pipeline", "core", "--release"], "", true));
        assert!(event("core", "core")["reason"].is_null());
        let output = success(Command::new(&exe).output().unwrap());
        assert!(output.stderr.is_empty(), "{output:?}");
        output.stdout
    };
    assert_eq!(
        exact(
            r#"import std.exact
fn main() effects { Console } {
  println("pattern")
  println(exact.bigint_from_int(1).mul(exact.bigint_from_int(4)).unwrap())
}"#
        ),
        b"pattern\n4\n"
    );
    #[cfg(target_os = "linux")]
    {
        let bytes = fs::read(&exe).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        use object::{Object, ObjectSymbol};
        let symbols: Vec<_> = file.symbols().filter_map(|s| s.name().ok()).collect();
        assert!(symbols.contains(&"shiki_provider_v1_packet_exact"));
        assert!(!symbols.contains(&"shiki_provider_v1_packet_pattern"));
    }
    assert_eq!(
        exact(include_str!("fixtures/pidigits.shiki")),
        b"314159265358979323846264338327\n"
    );
    let actual = exact(include_str!(
        "../../../tests/conformance/exact-numbers.shiki"
    ));
    let reference = success(
        Command::new(RUST)
            .current_dir(&dir)
            .args([
                "--frontend",
                "stage0",
                "run",
                "plain.shiki",
                "--target",
                "interpreter",
            ])
            .output()
            .unwrap(),
    );
    assert_eq!(
        String::from_utf8(actual).unwrap(),
        String::from_utf8(reference.stdout).unwrap()
    );
}

fn check_native_routes_containers_and_kernels(parent: &Path, stage: Option<&Path>) {
    let lab = RouteLab::new(parent, "containers-kernels", stage);
    let (_, _, src, exe) = lab.paths();
    let build = |extra: &[&str], pipeline: &str, traced: bool| lab.build(extra, pipeline, traced);
    let event = |requested: &str, actual: &str| lab.event(requested, actual);

    // #580: writing through a record path must not copy the array it holds.
    // Only the write after `old = o` shares its array with another owner.
    fs::write(
        &src,
        r#"enum K { A, B }
struct Inner { cells: Array[K], n: Int }
struct Outer { inner: Inner, rows: Array[Int], w: Int }
impl Inner {
  fn put(self: Self, i: Int) -> Self { let mut c = self; c.cells[i] = K.B; c.n += 1; c }
}
fn main() effects { Console } {
  let mut o = Outer { inner: Inner { cells: Array.filled(100, K.A), n: 0 }, rows: Array.filled(100, 1), w: 7 }
  for i in 0..<100 {
    o.inner.cells[i] = K.A
    o.rows[i] += if i == 0 { o.w } else { o.rows[i - 1] }
    o.inner = o.inner.put(i)
  }
  let old = o
  o.rows[0] = 0 - 1
  let mut set = 0
  for k in o.inner.cells { match k { K.B => { set += 1 }, _ => {} } }
  println((old.rows[0], old.rows[99], o.rows[0], o.inner.n, set))
}"#,
    )
    .unwrap();
    success(build(&["--pipeline", "core", "--release"], "", true));
    event("core", "core");
    let output = success(
        Command::new(&exe)
            .env("SHIKI_NATIVE_COUNTS", "full")
            .output()
            .unwrap(),
    );
    assert_eq!(output.stdout, b"(8, 107, -1, 100, 100)\n");
    let counts = String::from_utf8(output.stderr).unwrap();
    // The snapshot borrows the projected buffer, so no second owner is
    // retained. Check the physical copy of exactly one 100-element Int
    // buffer as well as the absence of shared-owner copies in the loop.
    for expected in ["copy_bytes=800", "cow_count=0", "cow_bytes=0"] {
        assert!(counts.split_whitespace().any(|x| x == expected), "{counts}");
    }

    // #580: text decoding stays inside Core and reports the interpreter's
    // errors. Replacing a value must not disturb the order, size or older maps.
    fs::write(
        &src,
        r#"module main

import std.bytes
import std.regex

fn main() effects { Console } {
  let cases = [
    [], [65, 127], [194, 162, 33], [227, 129, 130], [240, 159, 152, 128], [128], [227, 129], [237, 160, 128],
    [224, 128, 128], [244, 144, 128, 128], [255], [255, 256], [65, -1],
  ]
  for c in cases { println(bytes.from_utf8(c)) }
  println(bytes.utf8("aあ"))
  println(bytes.base64([104, 105, 255]))
  println(bytes.base64([256]))
  println(bytes.from_base64("aGn/"))
  // More matches than the 65,536 the provider once allowed.
  let text = "aé".repeat(70000)
  println(regex.find_all("é", text).unwrap().len())
  println(regex.split("a", text).unwrap().len())
  println(regex.captures_all("(a)(x)?", text).unwrap().last())
  println(regex.find_all_spans("é", text).unwrap().last())
  println(regex.replace_all_with("a", text, fn(g: Array[Option[String]]) { "b" }).unwrap().starts_with("bébé"))
  let mut m: Map[Int, Int] = Map.new()
  for i in 0..<100 { m = m.insert(i * 37 % 100, i) }
  let old = m
  for i in 0..<100 { m = m.insert(i, 0 - i) }
  println((m.len(), m.entries().take(3).collect(), m.get(99), m.get(100), old.get(37), old == m))
  m = m.remove(50).insert(50, 1).insert(100, 2)
  println((m.len(), m.get(50), m.keys().last(), m.values().fold(0, fn(a: Int, b: Int) { a + b })))
}"#,
    )
    .unwrap();
    success(build(&["--pipeline", "core", "--release"], "", true));
    event("core", "core");
    let native = success(Command::new(&exe).output().unwrap()).stdout;
    let interpreted = success(
        Command::new(RUST)
            .args(["--frontend", "stage0", "run"])
            .arg(&src)
            .args(["--target", "interpreter"])
            .output()
            .unwrap(),
    );
    let native = String::from_utf8(native).unwrap();
    assert_eq!(native, String::from_utf8(interpreted.stdout).unwrap());
    assert!(native.contains("Err(\"invalid UTF-8\")"), "{native}");
    assert!(
        native.contains("(100, [(0, 0), (1, -1), (2, -2)]"),
        "{native}"
    );

    // #580: pops and ranges reuse a buffer that nothing else holds. Other
    // owners keep their elements, and equal heap keys leave in insertion order.
    fs::write(
        &src,
        r#"module main

struct Job { key: Int, name: String }
fn drain(first: BinaryHeap[Job]) -> String {
  let mut h = first
  let mut out = ""
  while !h.is_empty() {
    let top = h.peek().unwrap()
    let (job, rest) = h.pop().unwrap()
    assert job == top
    h = rest
    out = out + job.name + job.key.to_string() + " "
  }
  out + (if h.pop().is_none() && h.peek().is_none() { "end" } else { "more" })
}
fn fill(first: BinaryHeap[Job], n: Int) -> BinaryHeap[Job] {
  let mut h = first
  let mut x = 7
  for i in 0..<n {
    x = (x * 131 + 17) % 101
    h = h.push(Job { key: x % 9, name: "j" + i.to_string() + ":" })
  }
  h
}
fn tail(xs: Array[String], n: Int) -> Array[String] { xs.view(n, xs.len()).to_array() }
fn heaps() effects { Console } {
  let low = fill(BinaryHeap.min_by_key(fn(j: Job) { j.key }), 60)
  let high = fill(BinaryHeap.max_by_key(fn(j: Job) { j.key }), 60)
  let more = low.push(Job { key: 4, name: "late:" })
  let (_, less) = high.pop().unwrap()
  println(drain(low))
  println(drain(high))
  println(drain(more))
  println(drain(less))
  println(drain(low))
  println(low.len() + more.len() + less.len())
}
fn main() effects { Console } {
  heaps()
  let mut words: Array[String] = []
  for i in 0..<40 { words = words.push("word number " + i.to_string()) }
  let kept = words
  while words.len() > 3 { words = tail(words, 1) }
  words = words.push("x")
  println(words)
  println(kept.len())
  let mut q = kept.iter().map(fn(w: String) { w.len() }).collect()
  let mut s = 0
  while !q.is_empty() { let (x, rest) = q.pop().unwrap()
    q = rest
    s = s + x
    if s % 5 == 0 { q = q.skip(1) } }
  println(s)
  let mut f = [1.5, 2.5, 3.5, 4.5]
  f = f.skip(1).push(9.25)
  println(f)
  let mut b = [true, false, true]
  b = b.skip(1).take(1).push(true)
  println(b)
}"#,
    )
    .unwrap();
    success(build(&["--pipeline", "core", "--release"], "", true));
    event("core", "core");
    let native = success(Command::new(&exe).output().unwrap()).stdout;
    let interpreted = success(
        Command::new(RUST)
            .args(["--frontend", "stage0", "run"])
            .arg(&src)
            .args(["--target", "interpreter"])
            .output()
            .unwrap(),
    );
    assert_eq!(
        String::from_utf8(native).unwrap(),
        String::from_utf8(interpreted.stdout).unwrap()
    );

    // #580: a range is as deep as the elements it keeps. Only a kept chain
    // may reach the depth limit.
    let depth = |body: &str| {
        let program = format!(
            "enum Tree {{ Leaf, Node(Array[Tree]) }}
fn main() {{
  let mut xs: Array[Tree] = []
  for i in 0..<60000 {{ {body} }}
  assert xs.len() == 1
}}"
        );
        fs::write(&src, program).unwrap();
        success(build(&["--pipeline", "core", "--release"], "", true));
        event("core", "core");
        Command::new(&exe).output().unwrap()
    };
    for body in [
        "xs = [Tree.Leaf, Tree.Node(xs)].take(1)",
        "xs = [Tree.Node(xs), Tree.Leaf].skip(1)",
        "let pair = [Tree.Leaf, Tree.Node(xs)]; xs = pair.take(1); assert pair.len() == 2",
        "if xs.is_empty() { xs = [Tree.Leaf] }; xs = xs.push(Tree.Node(xs)).pop().unwrap().1",
    ] {
        success(depth(body));
    }
    for body in [
        "xs = [Tree.Node(xs), Tree.Leaf].take(1)",
        "let pair = [Tree.Node(xs), Tree.Leaf]; xs = pair.take(1); assert pair.len() == 2",
    ] {
        let failure = depth(body);
        assert!(!failure.status.success(), "{body}");
        let stderr = String::from_utf8(failure.stderr).unwrap();
        assert!(stderr.contains("SHK-R005"), "{body}: {stderr}");
    }

    // #580: the unchecked text functions of std.octets are not importable.
    // Public decoding rejects the same bytes.
    for (import, call) in [
        (
            "import std.octets",
            "octets.packet_text(Bytes.from_array([255]).unwrap())",
        ),
        (
            "import std.octets",
            "octets.span_text(Bytes.from_utf8(\"é\"), 0, 1)",
        ),
        (
            "import std.octets as o",
            "o.packet_text(Bytes.from_array([255]).unwrap())",
        ),
        (
            "import std.octets.{span_text}",
            "span_text(Bytes.from_utf8(\"é\"), 0, 1)",
        ),
        // Codecs inject std.octets for their own use (#584) only.
        (
            "import std.octets\nstruct Row { a: Int }",
            "Json.encode(Row { a: 1 }) + octets.packet_text(Bytes.from_array([255]).unwrap())",
        ),
    ] {
        fs::write(
            &src,
            format!("{import}\nfn main() effects {{ Console }} {{ println({call}) }}"),
        )
        .unwrap();
        let _ = fs::remove_file(&exe);
        for pipeline in ["core", "auto"] {
            let failure = build(&["--pipeline", pipeline, "--format=json"], "", false);
            assert!(!failure.status.success(), "{call}: {failure:?}");
            let d: Value = serde_json::from_slice(&failure.stderr).unwrap();
            assert_eq!(d["code"], "SHK-I002", "{d}");
            assert!(!exe.exists(), "{call}");
        }
    }
    fs::write(
        &src,
        r#"fn main() effects { Console } {
  println(Bytes.from_array([255]).unwrap().to_utf8())
  println(Bytes.from_utf8("é").slice(0, 1).unwrap().to_utf8())
  println(Bytes.from_utf8("é").slice(0, 2).unwrap().to_utf8())
}"#,
    )
    .unwrap();
    success(build(&["--pipeline", "core", "--release"], "", true));
    event("core", "core");
    assert_eq!(
        String::from_utf8(success(Command::new(&exe).output().unwrap()).stdout).unwrap(),
        "Err(\"invalid UTF-8\")\nErr(\"invalid UTF-8\")\nOk(\"é\")\n"
    );

    // #571: Wasm Micro 4-kernel suite (Collatz, Tak, 1D heat, Sieve) must stay
    // on Stage 2 Native Core under both `auto` and explicit `core`.
    let wasm_micro = r#"module main

fn collatz_sum(limit: Int) -> Int {
  let mut total = 0
  for start in 1..=limit {
    let mut n = start
    let mut steps = 0
    while n > 1 {
      if (n & 1) == 0 {
        n = n >> 1
      } else {
        n = 3 * n + 1
      }
      steps += 1
    }
    total += steps
  }
  total
}

fn tak(x: Int, y: Int, z: Int) -> Int {
  if y < x {
    tak(tak(x - 1, y, z), tak(y - 1, z, x), tak(z - 1, x, y))
  } else {
    z
  }
}

fn heat_1d(n: Int, steps: Int) -> F64 {
  let mut a = Array.filled(n, 0.0)
  let mut b = Array.filled(n, 0.0)
  a[n / 2] = 1000.0
  for _ in 0..<steps {
    for i in 1..<(n - 1) {
      b[i] = 0.25 * a[i - 1] + 0.5 * a[i] + 0.25 * a[i + 1]
    }
    for i in 1..<(n - 1) {
      a[i] = 0.25 * b[i - 1] + 0.5 * b[i] + 0.25 * b[i + 1]
    }
  }
  a[n / 2]
}

fn sieve_count(limit: Int) -> Int {
  let mut is_prime = Array.filled(limit + 1, true)
  is_prime[0] = false
  is_prime[1] = false
  let mut p = 2
  while p * p <= limit {
    if is_prime[p] {
      let mut m = p * p
      while m <= limit {
        is_prime[m] = false
        m += p
      }
    }
    p += 1
  }
  let mut count = 0
  for i in 2..=limit {
    if is_prime[i] {
      count += 1
    }
  }
  count
}

fn main() effects { Console } {
  let c = collatz_sum(1000)
  let t = tak(12, 6, 0)
  let h = heat_1d(64, 50)
  let s = sieve_count(1000)
  assert t == 1
  assert s == 168
  println("collatz=" + c.to_string())
  println("tak=" + t.to_string())
  println("heat=" + h.to_fixed(6).unwrap())
  println("sieve=" + s.to_string())
}
"#;
    fs::write(&src, wasm_micro).unwrap();
    for (pipeline, extra) in [("auto", &[][..]), ("core", &["--pipeline", "core"][..])] {
        success(build(extra, "", true));
        assert!(event(pipeline, "core")["reason"].is_null());
        assert_eq!(
            success(Command::new(&exe).output().unwrap()).stdout,
            b"collatz=59542\ntak=1\nheat=56.348479\nsieve=168\n"
        );
    }
}

fn dispatch_regressions(dir: &Path, stage: &Path) {
    let cli = |args: &[&str]| {
        let mut c = Command::new(RUST);
        c.current_dir(dir)
            .env_remove("SHIKI_PIPELINE_TRACE")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .env_remove("SHIKI_FRONTEND")
            .env("SHIKI_STAGE2_BIN", stage)
            .env("SHIKI_TEST_CACHE", dir.join("cache"))
            .args(args);
        c
    };
    for args in [&["run", "--bogus"][..], &["run", "--policy"]] {
        assert_eq!(cli(args).output().unwrap().status.code(), Some(2));
    }
    let missing = cli(&["check", "missing.shiki", "--format=json"])
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(serde_json::from_slice::<Value>(&missing.stderr).unwrap()["code"].is_string());
    let source = dir.join("probe.shiki");
    let build = || {
        let out = success(
            cli(&[
                "build",
                "probe.shiki",
                "--target",
                "native",
                "-o",
                "probe.exe",
            ])
            .output()
            .unwrap(),
        );
        assert!(
            !String::from_utf8_lossy(&out.stdout)
                .lines()
                .any(|line| line == "once"),
            "{out:?}"
        );
        Command::new(dir.join("probe.exe"))
    };
    let run = || cli(&["run", "probe.shiki", "--target", "native"]);
    for (ty, value) in [
        ("Result[Unit, String]", "Err(\"boom\")"),
        ("Option[Unit]", "None"),
    ] {
        fs::write(
            &source,
            format!("fn main() -> {ty} effects {{ Console }} {{ println(\"once\"); {value} }}"),
        )
        .unwrap();
        let standalone = Command::new(stage)
            .current_dir(dir)
            .args(["run", "probe.shiki", "--target", "native"])
            .output()
            .unwrap();
        assert!(
            !standalone.status.success()
                && standalone.stdout == b"once\n"
                && String::from_utf8_lossy(&standalone.stderr).contains("SHK-R011"),
            "{standalone:?}"
        );
        for mut command in [run(), build()] {
            command.env_remove("SHIKI_DIAGNOSTIC_FORMAT");
            for json in [false, true] {
                if json {
                    command.arg("--format=json");
                }
                let out = command.output().unwrap();
                assert_eq!(out.status.code(), Some(1), "{out:?}");
                assert_eq!(out.stdout, b"once\n", "{out:?}");
                if json {
                    assert_eq!(
                        serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
                        "SHK-R011"
                    );
                } else {
                    assert!(
                        String::from_utf8_lossy(&out.stderr).contains("SHK-R011"),
                        "{out:?}"
                    );
                }
            }
        }
    }
    fs::write(
        &source,
        "fn main() effects { Console } { println(1.5 + 2.5) }",
    )
    .unwrap();
    for mut command in [run(), build()] {
        assert_eq!(success(command.output().unwrap()).stdout, b"4\n");
    }
    fs::write(&source, "@test fn floats() { assert 1.5 + 2.5 == 4.0 }").unwrap();
    let floats = success(cli(&["test", "probe.shiki"]).output().unwrap());
    assert!(
        String::from_utf8_lossy(&floats.stderr).contains("1 test(s) passed"),
        "{floats:?}"
    );
    fs::write(
        &source,
        "fn f() { let a: Int = false }\nfn g() { assert 7 }",
    )
    .unwrap();
    let all = cli(&["check", "probe.shiki", "--all"]).output().unwrap();
    assert_eq!(all.status.code(), Some(1), "{all:?}");
    assert_eq!(
        String::from_utf8_lossy(&all.stderr)
            .matches("SHK-T001")
            .count(),
        2,
        "{all:?}"
    );
    for (body, code) in [
        (
            "async fn main() effects { Async, Console } { println(\"once\")\n await Cli.exit(7) }",
            7,
        ),
        (
            "fn main() effects { Console } { println(\"once\")\n assert false }",
            1,
        ),
    ] {
        fs::write(&source, body).unwrap();
        let out = cli(&["run", "probe.shiki", "--target=native"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        assert_eq!(out.stdout, b"once\n", "{out:?}");
    }
    fs::write(
        &source,
        "@test(snapshot)\nfn report() -> String { \"sample\" }",
    )
    .unwrap();
    let standalone = Command::new(stage)
        .current_dir(dir)
        .args(["test", "probe.shiki"])
        .output()
        .unwrap();
    let standalone = success(standalone);
    assert!(String::from_utf8_lossy(&standalone.stderr).contains("1 snapshot(s) written"));
    let snapshot: Value =
        serde_json::from_slice(&fs::read(dir.join("__snapshots__/probe.snap.json")).unwrap())
            .unwrap();
    assert_eq!(snapshot["snapshots"]["report"], json!(["sample"]));
    let test = || cli(&["test", "probe.shiki"]).output().unwrap();
    success(cli(&["test", "probe.shiki", "-u"]).output().unwrap());
    success(test());
    fs::write(
        &source,
        "@test(snapshot)\nfn report() -> String { \"changed\" }",
    )
    .unwrap();
    let out = test();
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("snapshot"),
        "{out:?}"
    );
    success(cli(&["test", "probe.shiki", "-u"]).output().unwrap());
    success(test());
    fs::write(
        &source,
        "@before_each\nfn setup() -> Int { 42 }\n@test\nfn answer(n: Int) { assert n == 42 }",
    )
    .unwrap();
    success(test());
    fs::write(&source, "@test\nfn slow() { while true {} }").unwrap();
    for args in [
        &["test", "probe.shiki", "--timeout-ms=50"][..],
        &["test", "probe.shiki"],
    ] {
        let out = cli(args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && (err.contains("timed out") || err.contains("timeout")),
            "{out:?}"
        );
    }
    fs::write(&source, "fn main() {}").unwrap();
    let failed = cli(&[
        "run",
        "probe.shiki",
        "--target=native",
        "--cc",
        "./missing-compiler",
    ])
    .output()
    .unwrap();
    assert!(!failed.status.success());
    assert!(
        !fs::read_dir(dir).unwrap().flatten().any(|e| e
            .file_name()
            .to_string_lossy()
            .starts_with(".shiki")
            && e.path().is_dir())
    );
    success(cli(&["build", "probe.shiki"]).output().unwrap());
    assert!(
        fs::read(dir.join("probe.wasm"))
            .unwrap()
            .starts_with(b"\0asm")
    );
    #[cfg(unix)]
    streaming_native_child(dir, stage);
}

#[cfg(unix)]
fn streaming_native_child(dir: &Path, stage: &Path) {
    use std::os::unix::fs::PermissionsExt;
    // A deterministic linker fixture lets a synchronous Stage 2 program wait
    // for stdin without requesting the host's async backend.
    let cc = dir.join("fixture-cc");
    fs::write(
        &cc,
        r#"#!/bin/sh
if [ "$1" = program.o ]; then
  cat >program.exe <<'APP'
#!/bin/sh
echo ready
read line
exit 7
APP
  chmod +x program.exe
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).unwrap();
    // A buffered runner cannot return the marker before the child consumes EOF.
    let mut child = Command::new(RUST)
        .current_dir(dir)
        .env("SHIKI_STAGE2_BIN", stage)
        .args(["run", "probe.shiki", "--target", "native", "--cc"])
        .arg(cc)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = [0; 6];
        if stdout.read_exact(&mut buf).is_ok() {
            let _ = tx.send(buf);
        }
    });
    let marker = rx.recv_timeout(std::time::Duration::from_secs(30));
    drop(child.stdin.take());
    let status = child.wait().unwrap();
    assert_eq!(marker.unwrap(), *b"ready\n");
    assert_eq!(status.code(), Some(7));
}

// The standalone driver reports the original byte span for listings.
// Bootstrap skips the symbolic checks for objects, but still checks listings.
fn native_listing_profiles(dir: &Path, stage: &Path) {
    let src = dir.join("plan.shiki");
    let host = capture::compiler_host();
    let build = |bootstrap: bool, emit: &str| {
        let mut cmd = Command::new(stage);
        cmd.current_dir(dir)
            .env_remove("SHIKI_STAGE2_HANDOFF")
            .env_remove("SHIKI_PIPELINE")
            .args([
                "build",
                "plan.shiki",
                "--no-cache",
                "--emit",
                emit,
                "-o",
                "plan.out",
            ]);
        if bootstrap {
            cmd.args(["--profile", "compiler-bootstrap", "--compiler-host"])
                .arg(&host);
        }
        cmd.output().unwrap()
    };
    let source = format!("fn main() effects {{ Console }} {{ println({UNSUPPORTED_CSV}) }}");
    let start = source.find(UNSUPPORTED_CSV).unwrap();
    fs::write(&src, source).unwrap();
    let failed = build(false, "clif");
    assert_eq!(failed.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(failed.stderr).unwrap().trim_end(),
        format!(
            "plan.shiki:1:{}: error[SHK-B001]: unsupported Core method to_csv",
            start + 1
        )
    );
    fs::write(&src, "fn main() effects { Console } { println(0.5.tan()) }").unwrap();
    success(build(true, "obj"));
    success(build(true, "clif"));
    let listing = fs::read_to_string(dir.join("plan.out")).unwrap();
    assert!(listing.contains("; f0 @::main -> Immediate\n"));
    fs::write(&src, "fn main(x: Int) {}").unwrap();
    for bootstrap in [false, true] {
        let failed = build(bootstrap, "clif");
        assert_eq!(failed.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(failed.stderr).unwrap().trim_end(),
            "plan.shiki:1:4: error[SHK-B001]: main parameters"
        );
    }
    let failed = build(true, "obj");
    assert_eq!(failed.status.code(), Some(1));
    let error: Value = serde_json::from_slice(&failed.stderr).unwrap();
    assert_eq!(error["code"], "SHK-B001");
    assert_eq!(
        error["message"],
        "SHK-B001 native object emission failed: unsupported feature: main parameters"
    );
}

/// ADR 0464 §4, #829. Each generated schema replaces the call that asked for it.
/// The parser keeps impl methods apart from functions, so the calls of this file
/// are not in its order. The text before them is not ASCII either.
#[test]
fn cli_parse_in_a_method_before_main() {
    const SOURCE: &str = r#"import std.cli as cli
struct Args {
  verbose: Bool,
  @arg(positional) name: String,
}
struct Other {
  @arg(positional) name: String,
  verbose: Bool,
}
trait Loader {
  async fn load(self: Self) -> Result[Args, String] effects { Async, Console }
}
struct App { tag: String }
impl Loader for App {
  async fn load(self: Self) -> Result[Args, String] effects { Async, Console } {
    println("雪 " + self.tag)
    let args: Args = (await cli.parse())?
    Ok(args)
  }
}
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let other: Other = (await cli.parse())?
  println(other)
  let loader: dyn Loader = App { tag: "é" }
  println((await loader.load())?)
  let last: Args = (await cli.parse())?
  println(last.name)
  Ok(())
}
"#;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // CI supplies the compiler. A local run builds one, so nothing skips here.
    let stage = dir.join("stage.exe");
    if !cfg!(shiki_embedded_stage2) {
        stage1::build(&stage);
    }
    fs::write(dir.join("main.shiki"), SOURCE).unwrap();
    let mut targets = vec!["native", "js"];
    if Command::new("wasmtime").arg("--version").output().is_ok() {
        targets.extend(["wasm", "wasip2"]);
    } else {
        assert!(
            std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "missing Wasmtime"
        );
    }
    for target in targets {
        let file = match target {
            "native" => "tool.exe",
            "js" => "tool.mjs",
            _ => "tool.wasm",
        };
        let path = dir.join(file);
        let mut build = Command::new(RUST);
        build
            .current_dir(dir)
            .env_remove("SHIKI_FRONTEND")
            .args(["build", "main.shiki", "--target", target, "-o"])
            .arg(&path);
        if !cfg!(shiki_embedded_stage2) {
            build.env("SHIKI_STAGE2_BIN", &stage);
        }
        if target == "native" {
            build.args(["--pipeline", "core"]);
        }
        let built = build.output().unwrap();
        assert!(built.status.success(), "{target}: {built:?}");
        let mut run = match target {
            "native" => Command::new(&path),
            "js" => Command::new("node"),
            _ => Command::new("wasmtime"),
        };
        match target {
            "native" => run.arg("--"),
            "js" => run.arg(&path).arg("--"),
            _ => run.arg("run").arg(&path),
        };
        let out = run.args(["--verbose", "x"]).output().unwrap();
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "Other { name: \"x\", verbose: true }\n雪 é\nArgs { name: \"x\", verbose: true }\nx\n",
            "{target}"
        );
    }
}

#[test]
fn unified_cli() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let s1 = dir.join("stage1.exe");
    stage1::build(&s1);
    let rust = Path::new(RUST);
    let stage = dir.join("stage2/app.exe");
    capture::stage2_or_capture(&s1, &stage);
    if !cfg!(shiki_embedded_stage2) && std::env::var_os("SHIKI_TEST_STAGE2").is_none() {
        check_native_routes(&dir, Some(&stage));
    }
    native_listing_profiles(&dir, &stage);
    assertions::compare(&dir, &stage, false);
    dispatch_regressions(&dir, &stage);
    let run = |exe: &Path, args: &[&str]| {
        Command::new(exe)
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap()
    };
    let pair = |args: &[&str], code: i32| {
        let a = run(rust, args);
        let b = run(&stage, args);
        assert_eq!(a.status.code(), Some(code), "Rust {args:?}: {a:?}");
        assert_eq!(b.status.code(), Some(code), "Stage 2 {args:?}: {b:?}");
        (a, b)
    };
    let same = |args: &[&str], code| {
        let (a, b) = pair(args, code);
        assert_eq!(a.stdout, b.stdout, "{args:?}: {a:?} {b:?}");
        assert_eq!(a.stderr, b.stderr, "{args:?}: {a:?} {b:?}");
    };
    let expected = format!("shiki {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-V"] {
        let (default_cli, standalone) = pair(&[flag], 0);
        let primary = success(
            Command::new(rust)
                .env_remove("SHIKI_FRONTEND")
                .env("SHIKI_STAGE2_BIN", &stage)
                .arg(flag)
                .output()
                .unwrap(),
        );
        let seed = success(run(rust, &["--frontend", "stage0", flag]));
        for output in [default_cli, primary, standalone, seed] {
            assert_eq!(output.stdout, expected.as_bytes());
            assert!(output.stderr.is_empty(), "{output:?}");
        }
    }
    pair(&["--help"], 0);
    same(&["build", "main.shiki", "--target", "jit"], 2);
    let main = dir.join("main.shiki");
    fs::write(&main, "fn main() effects { Console } { println(42) }\n").unwrap();
    fs::write(dir.join("net.json"), r#"{"network":["127.0.0.1:80"]}"#).unwrap();
    fs::write(dir.join("env.json"), r#"{"environment":["HOME"]}"#).unwrap();
    // No native program loads WIT components.
    fs::write(dir.join("wit.json"), r#"{"wit_modules":{}}"#).unwrap();
    // WasmGC accepts a clock policy, so network is a policy error (ADR 0432).
    for (target, path) in [
        ("native", "wit.json"),
        ("wasm", "net.json"),
        ("wasm-gc", "net.json"),
    ] {
        let (a, b) = pair(
            &[
                "run",
                "main.shiki",
                "--target",
                target,
                "--policy",
                path,
                "--format=json",
            ],
            1,
        );
        for output in [a, b] {
            assert_eq!(
                serde_json::from_slice::<Value>(&output.stderr).unwrap()["code"],
                "SHK-I005"
            );
        }
    }
    for args in [
        &["test", "main.shiki", "--format"][..],
        &["bench", "main.shiki", "--format", "xml"],
        &["build", "main.shiki", "--emit", "bogus"],
        &["run", "main.shiki", "-o", "x"],
        &["check", "main.shiki", "--target", "js"],
        &["run", "main.shiki", "--target", "jit", "--", "a"],
        &[
            "run",
            "main.shiki",
            "--target",
            "jit",
            "--policy",
            "net.json",
        ],
        // Only the interpreter runs tests with a policy (#1164).
        &[
            "test",
            "main.shiki",
            "--target",
            "jit",
            "--policy",
            "net.json",
        ],
    ] {
        pair(args, 2);
    }
    let policy = run(rust, &["test", "main.shiki", "--policy", "net.json"]);
    assert_eq!(policy.status.code(), Some(0), "{policy:?}");
    success(run(
        &stage,
        &[
            "build",
            "main.shiki",
            "--target",
            "wasm",
            "--policy",
            "env.json",
            "-o",
            "env.wasm",
        ],
    ));
    assert!(dir.join("env.wasm").is_file());
    for action in ["check", "build", "test", "run", "bench", "prove"] {
        for help in ["-h", "--help"] {
            assert!(!pair(&[action, help], 0).1.stdout.is_empty());
        }
    }
    same(&["check", "main.shiki"], 0);
    for target in ["native", "jit", "js", "wasm-gc", "wasm"] {
        if target == "wasm"
            && !Command::new("wasmtime")
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
        {
            continue;
        }
        same(&["run", "main.shiki", "--target", target], 0);
        fs::write(&main, "fn main() effects { Console } { println(1 / 0) }").unwrap();
        same(
            &["run", "main.shiki", "--target", target, "--format=json"],
            1,
        );
        fs::write(&main, "fn main() effects { Console } { println(42) }\n").unwrap();
        if target == "jit" {
            continue;
        }
        let name = match target {
            "native" => "out.exe",
            "js" => "out.js",
            _ => "out.wasm",
        };
        for exe in [rust, &stage] {
            success(run(
                exe,
                &["build", "main.shiki", "--target", target, "-o", name],
            ));
            let bytes = fs::read(dir.join(name)).unwrap();
            if target == "js" {
                assert!(bytes.ends_with(b"//# sourceMappingURL=out.js.map\n"));
                let map: Value =
                    serde_json::from_slice(&fs::read(dir.join("out.js.map")).unwrap()).unwrap();
                assert_eq!(map["version"], 3);
                assert_eq!(map["file"], name);
                // Both emitters must produce an executable module. Their loop
                // lowering and generated line numbers can legitimately differ.
                assert_eq!(success(run(Path::new("node"), &[name])).stdout, b"42\n");
                fs::remove_file(dir.join("out.js.map")).unwrap();
            } else if target == "native" {
                assert_eq!(success(run(&dir.join(name), &[])).stdout, b"42\n");
            } else {
                assert!(bytes.starts_with(b"\0asm"));
            }
            fs::remove_file(dir.join(name)).unwrap();
        }
    }
    fs::write(&main, "fn main() { let s = \"日本😀\"; let a: Int = true }").unwrap();
    for action in ["check", "build", "run", "prove"] {
        same(&[action, "main.shiki", "--format=json"], 1);
    }
    fs::write(&main, "fn main() {}").unwrap();
    fs::write(dir.join("invalid.json"), "{").unwrap();
    for action in ["check", "run"] {
        let (_, out) = pair(
            &[
                action,
                "main.shiki",
                "--policy",
                "invalid.json",
                "--format=json",
            ],
            1,
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
            "SHK-I005"
        );
    }
    for text in [
        "fn main( {",
        "fn main() {\rlet a: Int = true\r}",
        "fn main() { missing() }",
    ] {
        fs::write(&main, text).unwrap();
        for action in ["test", "bench"] {
            let (a, b) = if action == "test" {
                pair(&[action, "main.shiki", "--format", "json"], 1)
            } else {
                pair(&[action, "main.shiki", "--format=json"], 1)
            };
            let reference: Value = serde_json::from_slice(&a.stderr).unwrap();
            let got: Value = serde_json::from_slice(&b.stderr).unwrap();
            assert_eq!(got["schemaVersion"], 1);
            assert_eq!(got["code"], reference["code"]);
            assert_eq!(got["line"], reference["line"]);
        }
    }
    fs::write(&main,"import std.math\nimport std.proof.int\nimport std.proof.array\nfn main() { assert math.pi() > 3.0 }").unwrap();
    same(&["check", "main.shiki"], 0);
    fs::write(
        &main,
        "import std.math\nimport std.bench\nfn main() effects { Console } { println(bench.black_box(42)) }",
    )
    .unwrap();
    pair(
        &["build", "main.shiki", "--target", "js", "-o", "math.js"],
        0,
    );
    same(&["run", "main.shiki", "--target", "native"], 0);
    fs::write(&main,"import std.math\nimport std.bench\nfn main() {}\n@test fn works() { assert bench.black_box(42) == 42 }\n@bench fn speed() { let n = bench.black_box(2) }").unwrap();
    pair(&["test", "main.shiki"], 0);
    pair(&["bench", "main.shiki", "--iterations", "1"], 0);
    fs::write(&main,"import helper\nfn main() { assert helper.x() == 1 }\n@test fn works() {}\n@bench fn speed() {}\n").unwrap();
    fs::write(
        dir.join("helper.shiki"),
        "module helper\npub fn x() -> Int { 1 }\n",
    )
    .unwrap();
    same(&["check", "main.shiki"], 0);
    pair(&["test", "main.shiki"], 0);
    pair(
        &["bench", "main.shiki", "--iterations", "1", "--warmup", "0"],
        0,
    );
    success(run(rust, &["fmt", "main.shiki"]));
    pair(&["fmt", "--check", "main.shiki"], 0);
    for exe in [rust, &stage] {
        assert_eq!(session(exe), vec![json!(1), json!(2)]);
    }
    for name in ["app", "dep", "leaf"] {
        fs::create_dir_all(dir.join(name).join("src")).unwrap();
        let deps = match name {
            "app" => "dep = { path = \"../dep\" }",
            "dep" => "leaf = { path = \"../leaf\" }",
            _ => "",
        };
        fs::write(dir.join(name).join("shiki.toml"),format!("[package]\nname=\"{name}\"\nversion=\"0.1.0\"\nedition=\"2026\"\n[dependencies]\n{deps}\n")).unwrap();
    }
    fs::write(
        dir.join("app/src/main.shiki"),
        "import dep\nfn main() effects { Console } { println(dep.x()) }",
    )
    .unwrap();
    fs::write(
        dir.join("app/src/cases.shiki"),
        "module cases\nimport dep\n@test fn linked() { assert dep.x() == 7 }",
    )
    .unwrap();
    fs::write(
        dir.join("dep/src/lib.shiki"),
        "import leaf\npub fn x() -> Int { leaf.y() }",
    )
    .unwrap();
    fs::write(dir.join("leaf/src/lib.shiki"), "pub fn y() -> Int { 7 }").unwrap();
    fs::create_dir_all(dir.join("leaf/src/a/b")).unwrap();
    fs::write(
        dir.join("leaf/src/a/b.shiki"),
        "module a.b\npub fn y()->Int { 7 }",
    )
    .unwrap();
    fs::write(
        dir.join("leaf/src/util.shiki"),
        "module util\npub fn y()->Int { 0 }",
    )
    .unwrap();
    fs::write(dir.join("dep/src/lib.shiki"),"import leaf.a.b\nimport leaf.util\nimport leaf\npub fn x()->Int { b.y()+util.y()+leaf.y()-7 }").unwrap();
    same(&["check", "app/src/main.shiki"], 0);
    fs::write(
        dir.join("leaf/src/util.shiki"),
        "module wrong\npub fn y()->Int { 0 }",
    )
    .unwrap();
    pair(&["check", "app"], 1);
    fs::write(
        dir.join("leaf/src/util.shiki"),
        "module util\npub fn y()->Int { 0 }",
    )
    .unwrap();
    fs::write(
        dir.join("app/src/unused.shiki"),
        "fn broken() { missing() }",
    )
    .unwrap();
    pair(&["check", "app"], 1);
    fs::remove_file(dir.join("app/src/unused.shiki")).unwrap();
    for exe in [rust, &stage] {
        success(
            Command::new(exe)
                .current_dir(dir.join("app"))
                .arg("test")
                .output()
                .unwrap(),
        );
        for (path, target, ext) in [
            ("app", "js", ".js"),
            (
                if exe == rust { "app" } else { "app/shiki.toml" },
                "wasm-gc",
                ".wasm",
            ),
            ("app", "native", std::env::consts::EXE_SUFFIX),
        ] {
            success(run(exe, &["build", path, "--target", target]));
            assert!(
                dir.join(format!("app/target/main{ext}")).is_file(),
                "{exe:?} {target}"
            );
            if target == "js" {
                assert!(dir.join("app/target/main.js.map").is_file());
            }
            assert!(!dir.join(format!("app/src/main{ext}")).exists());
            fs::remove_dir_all(dir.join("app/target")).unwrap();
        }
    }
    success(
        Command::new(rust)
            .current_dir(dir.join("app"))
            .arg("lock")
            .output()
            .unwrap(),
    );
    same(&["check", "app", "--locked"], 0);
    pair(&["test", "app", "--locked"], 0);
    assert_eq!(
        success(run(&stage, &["run", "app/shiki.toml", "--locked"])).stdout,
        b"7\n"
    );
    // Stage 2 also supports mod.shiki in the locked source snapshot.
    fs::rename(
        dir.join("leaf/src/a/b.shiki"),
        dir.join("leaf/src/a/b/mod.shiki"),
    )
    .unwrap();
    success(
        Command::new(rust)
            .current_dir(dir.join("app"))
            .arg("lock")
            .output()
            .unwrap(),
    );
    success(run(&stage, &["check", "app", "--locked"]));
    fs::write(dir.join("leaf/src/lib.shiki"), "pub fn y() -> Int { 9 }").unwrap();
    pair(&["check", "app", "--locked"], 1);
    for exe in [rust, &stage] {
        let out = Command::new(exe)
            .env("SHIKI_BENCH_DRIVER", rust)
            .current_dir(&dir)
            .args(["bench", "app", "--target", "js", "--locked"])
            .output()
            .unwrap();
        // The companion currently rejects --locked. Dropping it would
        // silently refresh the lock and run a different benchmark.
        assert_eq!(out.status.code(), Some(2), "{out:?}");
    }
    fs::remove_file(dir.join("app/shiki.lock")).unwrap();
    pair(&["check", "app", "--locked"], 1);
    let leaf = dir.join("leaf/shiki.toml");
    let manifest = fs::read_to_string(&leaf).unwrap();
    fs::write(&leaf, format!("{manifest}app = {{ path = \"../app\" }}\n")).unwrap();
    pair(&["check", "app"], 1);
    fs::write(&leaf, "[package").unwrap();
    pair(&["check", "app"], 1);
    if Command::new("z3").arg("-version").output().is_ok() {
        fs::write(&main,"import std.math\nfn helper(x:Int)->Int\nrequires x<Int.MAX\nensures result>x\n{x+1}\nfn caller(x:Int)->Int\nrequires x<Int.MAX\nensures result>x\n{helper(x)}").unwrap();
        let report = |exe: &Path, args: &[&str]| {
            serde_json::from_slice::<Value>(&success(run(exe, args)).stdout).unwrap()
        };
        let all = report(rust, &["prove", "main.shiki", "--format=json"]);
        let one = report(
            &stage,
            &["prove", "main.shiki", "--format=json", "--filter", "caller"],
        );
        let caller = all["functions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["function"] == "caller")
            .unwrap();
        assert_eq!(one["functions"], json!([caller]));
        assert_eq!(one["status"], "verified");
        for (body, code) in [("x+1", 0), ("x", 1)] {
            fs::write(
                &main,
                format!("fn inc(x:Int)->Int\nrequires x<Int.MAX\nensures result>x\n{{{body}}}"),
            )
            .unwrap();
            same(&["prove", "main.shiki"], code);
            same(&["prove", "main.shiki", "--format", "json"], code);
        }
    }
}

/// ADR 0486. The native plan names files as the object does, without their
/// directory, so its notes must not depend on where the build starts. The
/// updates in the three files of `main` start at the same byte.
#[test]
fn copy_notes_do_not_depend_on_the_directory() {
    // `add` runs in place: the plan takes `items` out of `s`. `twice` copies.
    let ring = "struct Ring { cap: Int, items: Array[Int] }\nfn slow(r: Ring) -> Int { r.cap * 2 }\npub fn add(s: Ring, v: Int) -> Int {\n  let mut q = s.items\n  q = q.push(v)\n  let r = Ring { cap: slow(s), items: q }\n  r.items.len()\n}\npub fn twice(rs: Array[Ring], v: Int) -> Int {\n  let mut q = rs[0].items\n  q = q.push(v)\n  q.len() + rs[0].items.len()\n}\npub fn all() -> Int { add(Ring { cap: 1, items: [1] }, 2) + twice([Ring { cap: 1, items: [1] }], 3) }\n";
    let snap = "struct Node { tag: Int, items: Array[Int] }\nfn main() effects { Console } {\n  let mut rs = [Node { tag: 1, items: [1] }]\n  let snap = rs\n  rs[0].items .= push(42)\n  println(rs[0].items.len())\n  println(snap[0].items.len())\n  println(grow(rs, 0))\n}\nfn grow(xs: Array[Node], i: Int) -> Int { let mut rs = xs; let snap = rs\n  rs[i].items .= push(42)\n  rs[i].items.len() + snap[i].items.len()\n}\n";
    with_native_routes_stage(|parent, stage| {
        let dir = parent.join("explain");
        let src = dir.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(
            src.join("pin3.shiki"),
            format!("{ring}fn main() effects {{ Console }} {{ println(all()) }}\n"),
        )
        .unwrap();
        fs::write(src.join("snap.shiki"), snap).unwrap();
        fs::write(
            src.join("z.shiki"),
            format!("import a\n// 45678\n{ring}pub fn both() -> Int {{ all() + a.all() }}\n"),
        )
        .unwrap();
        fs::write(src.join("a.shiki"), format!("// 45678\n// 45678\n{ring}")).unwrap();
        fs::write(src.join("main.shiki"), format!("import z\nimport a\n{ring}fn main() effects {{ Console }} {{ println(all() + z.both() + a.all()) }}\n")).unwrap();
        for (name, wanted) in [
            ("pin3", vec![("pin3.shiki", 11, "rs", 12)]),
            (
                "main",
                vec![
                    ("a.shiki", 13, "rs", 14),
                    ("main.shiki", 13, "rs", 14),
                    ("z.shiki", 13, "rs", 14),
                ],
            ),
            // The build of the new element on line 5 is not the reason.
            (
                "snap",
                vec![
                    ("snap.shiki", 5, "rs[0]", 7),
                    ("snap.shiki", 11, "rs[i]", 12),
                ],
            ),
        ] {
            let absolute = src.join(format!("{name}.shiki"));
            for (from, input) in [
                (&src, format!("{name}.shiki")),
                (&dir, format!("src/{name}.shiki")),
                (&parent.to_path_buf(), format!("explain/src/{name}.shiki")),
                (&dir, absolute.to_str().unwrap().to_owned()),
            ] {
                let mut c = Command::new(RUST);
                c.current_dir(from)
                    .env_remove("SHIKI_STAGE2_BIN")
                    .env_remove("SHIKI_FRONTEND")
                    .env_remove("SHIKI_PIPELINE")
                    .env("SHIKI_CACHE_DIR", dir.join("cache"))
                    .args([
                        "build",
                        &input,
                        "--target=native",
                        "--explain",
                        "--format=json",
                        "-o",
                    ])
                    .arg(dir.join("app.exe"));
                if let Some(stage) = stage {
                    c.env("SHIKI_STAGE2_BIN", stage);
                }
                let out = success(c.output().unwrap());
                let prefix = input.strip_suffix(&format!("{name}.shiki")).unwrap();
                let mut found: Vec<_> = String::from_utf8(out.stderr)
                    .unwrap()
                    .lines()
                    .map(|s| serde_json::from_str::<Value>(s).unwrap())
                    .filter(|n| n["code"] == "SHK-B005")
                    .map(|n| {
                        let file = n["span"]["file"].as_str().unwrap();
                        assert_eq!(n["copy"]["related"]["file"], file, "{n}");
                        let base = file
                            .strip_prefix(prefix)
                            .unwrap_or_else(|| panic!("{input}: {n}"));
                        let text = fs::read_to_string(src.join(base)).unwrap();
                        let start = n["span"]["startByte"].as_u64().unwrap() as usize;
                        let line = text[..start].matches('\n').count() + 1;
                        let next = n["copy"]["related"]["line"].as_u64().unwrap();
                        (
                            base.to_owned(),
                            line,
                            n["message"].as_str().unwrap().to_owned(),
                            next,
                        )
                    })
                    .collect();
                found.sort();
                assert_eq!(found.len(), wanted.len(), "{input}: {found:?}");
                for ((file, line, message, next), want) in found.iter().zip(&wanted) {
                    assert_eq!(
                        (file.as_str(), *line, *next),
                        (want.0, want.1, want.3),
                        "{input}: {message}"
                    );
                    assert!(
                        message.contains(&format!("'{}'", want.2)),
                        "{input}: {message}"
                    );
                }
            }
        }
    });
}

#[cfg(unix)]
#[test]
fn native_driver_precedence() {
    use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};

    with_native_routes_stage(|dir, stage| {
        fs::write(dir.join("main.shiki"), "fn main() {}").unwrap();
        let driver = dir.join("driver");
        let marker = dir.join("driver.called");
        fs::write(&driver, "#!/bin/sh\ntouch \"$0.called\"\nexec cc \"$@\"\n").unwrap();
        fs::set_permissions(&driver, fs::Permissions::from_mode(0o755)).unwrap();
        let build = |cc: &std::path::Path, extra: &[&str]| {
            let mut cmd = Command::new(RUST);
            cmd.env_remove("SHIKI_STAGE2_BIN");
            if let Some(stage) = stage {
                cmd.env("SHIKI_STAGE2_BIN", stage);
            }
            cmd.current_dir(dir)
                .env("SHIKI_CACHE_DIR", dir.join("cache"))
                .env("CC", cc)
                .args([
                    "build",
                    "main.shiki",
                    "--target",
                    "native",
                    "--pipeline",
                    "core",
                    "-o",
                    "out",
                ])
                .args(extra)
                .output()
                .unwrap()
        };
        let out = build(Path::new("   "), &[]);
        assert!(out.status.success(), "{out:?}");
        let invalid = Path::new(std::ffi::OsStr::from_bytes(b"cc\xff"));
        let out = build(invalid, &[]);
        assert!(
            !out.status.success()
                && String::from_utf8_lossy(&out.stderr).contains("CC must be valid UTF-8"),
            "{out:?}"
        );
        let missing = dir.join("missing-driver");
        assert!(!build(&missing, &[]).status.success());
        let out = build(&driver, &[]);
        assert!(out.status.success(), "{out:?}");
        assert!(marker.exists());
        fs::remove_file(&marker).unwrap();
        let out = build(&driver, &["--cc", "cc"]);
        assert!(out.status.success(), "{out:?}");
        assert!(!marker.exists());
    });
}
