//! `Wit.call` and `Wit.call_unit` from a Shiki program, through the real
//! `shiki` and the real helper.
#[path = "common/churn.rs"]
mod churn;
mod common;
use churn::{CHURN, RUN};
use common::*;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

struct Project {
    dir: tempfile::TempDir,
    world: String,
    grant: Value,
    timeout_ms: u64,
}

fn shapes_wit() -> String {
    String::from_utf8(build(SHAPES, "wit")).unwrap()
}

#[track_caller]
fn success(command: &mut Command) -> String {
    let out = command.output().unwrap();
    assert!(out.status.success(), "{command:?}\n{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

impl Project {
    fn new(wit: &str, world: &str, component: &[u8], exports: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("api.wit"), wit).unwrap();
        fs::write(dir.path().join("guest.wasm"), component).unwrap();
        let project = Self {
            dir,
            world: world.into(),
            grant: json!({
                "interface": "api.wit", "module": "guest.wasm", "exports": exports,
                "engine": "wasmtime", "helper": HELPER,
            }),
            timeout_ms: 20_000,
        };
        success(
            project
                .shiki()
                .args(["wit-bindings", "api.wit", "-o", "api.shiki"]),
        );
        project
    }

    fn shapes(exports: &[&str]) -> Self {
        let world = "shiki:library/library";
        Self::new(&shapes_wit(), world, &shapes(), exports)
    }

    /// One function without parameters or a result.
    fn unit(component: &[u8]) -> Self {
        let wit = "package t:t; world w { export f: func(); }";
        Self::new(wit, "t:t/w", component, &["f"])
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn shiki(&self) -> Command {
        let mut command = Command::new(shiki());
        command.current_dir(self.dir.path());
        command
    }

    fn set(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.grant[key] = value.into();
        self
    }

    fn timeout(mut self, ms: u64) -> Self {
        self.timeout_ms = ms;
        self
    }

    fn output(&self, body: &str) -> Output {
        let policy = json!({
            "timeout_ms": self.timeout_ms,
            "wit_modules": { &self.world: self.grant },
        });
        fs::write(self.path("policy.json"), policy.to_string()).unwrap();
        let main = format!(
            "import api\nasync fn main() effects {{ Async, Unsafe, Console }} {{\n{body}\n}}\n"
        );
        fs::write(self.path("main.shiki"), main).unwrap();
        let mut run = self.shiki();
        run.args(["run", "main.shiki", "--policy", "policy.json"]);
        run.output().unwrap()
    }

    #[track_caller]
    fn run(&self, body: &str) -> String {
        let out = self.output(body);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// The `Err` of one expression.
    #[track_caller]
    fn error(&self, call: &str) -> String {
        let out = self.run(&format!(
            "match await {call} {{ Ok(_) => println(\"no error\"), Err(e) => println(e) }}"
        ));
        println!("{call:.60}: {out:.300}");
        out.trim_end().to_owned()
    }
}

/// A stand-in for the helper in a directory of its own.
fn rogue(mode: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let exe = std::env::consts::EXE_SUFFIX;
    let built = Path::new(HELPER).with_file_name("examples");
    let path = dir.path().join(format!("{mode}{exe}"));
    fs::copy(built.join(format!("rogue{exe}")), &path).unwrap();
    fs::write(dir.path().join("real"), HELPER).unwrap();
    (dir, path)
}

fn starts(dir: &tempfile::TempDir) -> usize {
    fs::read(dir.path().join("started")).unwrap().len()
}

const TIMEOUT: &str = "WIT call timed out";
const TOO_MUCH: &str = "WIT data exceeds 64 KiB";

#[test]
fn shiki_gc_values_round_trip() {
    let all = [
        "scale", "sum", "divide", "grow", "first", "count-up", "caption", "depth",
    ];
    let project = Project::shapes(&all);
    let out = project.run(
        r#"let p = api.Point { x: 1.5, y: -2.0 }
  match await api.scale(p, 2.0) { Ok(q) => println(f"{q.x} {q.y}"), Err(e) => println(e) }
  println(await api.sum([1, 2, 39]))
  println(await api.sum([]))
  println(await api.divide(84, 2))
  println(await api.divide(1, 0))
  println(await api.grow(api.Shape.Dot, 2.0))
  println(await api.grow(api.Shape.Circle(1.5), 2.0))
  println(await api.grow(api.Shape.Path([p, p]), 10.0) == Ok(api.Shape.Path([api.Point { x: 15.0, y: -20.0 }, api.Point { x: 15.0, y: -20.0 }])))
  println(await api.first([p]) == Ok(Some(p)))
  println(await api.first([]) == Ok(None))
  println(await api.count_up(4))
  println(await api.caption("north", "🌙"))
  println(await api.depth(100))"#,
    );
    assert_eq!(
        out,
        "3 -4\nOk(42)\nOk(0)\nOk(Ok(42))\nOk(Err(\"division by zero\"))\nOk(Dot)\nOk(Circle(3))\n\
         true\ntrue\ntrue\nOk([0, 1, 2, 3])\nOk(\"north🌙\")\nOk(100)\n"
    );
    // The same policy without the engine still uses Wasmi, which has no GC.
    let mut wasmi = project;
    for key in ["engine", "helper"] {
        wasmi.grant.as_object_mut().unwrap().remove(key);
    }
    let e = wasmi.error("api.sum([1])");
    assert!(e.contains("proposal"), "{e}");
}

/// Every scalar, an enum, a tuple and nested options, from Shiki code.
#[test]
fn every_supported_type_round_trips() {
    let source = r#"pub enum Color { Red, Green, Blue }
pub enum Status { Good, Bad(Int), Pair(Int, F32) }
pub fn next(c: Color) -> Color {
  match c { Color.Red => Color.Green, Color.Green => Color.Blue, Color.Blue => Color.Red }
}
pub fn echo(s: Status) -> Status { s }
pub fn nested(x: Option[Option[Int]]) -> Option[Option[Int]] { x }
pub fn swap(p: (Int, Bool)) -> (Bool, Int) { (p.1, p.0) }
pub fn half(x: F32) -> F32 { x / 2.0f32 }
pub fn same(c: Char) -> Char { c }
pub fn unit(ok: Bool) -> Result[Unit, String] { if ok { Ok(()) } else { Err("no") } }
pub fn words(xs: Array[String]) -> Array[String] { xs.push("end") }
pub fn infinite(x: F64) -> F64 { x / 0.0 }
"#;
    let wit = String::from_utf8(build(source, "wit")).unwrap();
    let names = [
        "next", "echo", "nested", "swap", "half", "same", "unit", "words", "infinite",
    ];
    let component = build(source, "component");
    let project = Project::new(&wit, "shiki:library/library", &component, &names);
    let out = project.run(
        r#"println(await api.next(api.Color.Green))
  println(await api.echo(api.Status.Good))
  println(await api.echo(api.Status.Bad(-7)))
  println(await api.echo(api.Status.Pair((9, 2.5f32))))
  println(await api.nested(None))
  println(await api.nested(Some(None)))
  println(await api.nested(Some(Some(42))))
  println(await api.swap((11, true)))
  println(await api.half(3.0f32))
  println(await api.same('夢'))
  println(await api.unit(true))
  println(await api.unit(false))
  println(await api.words(["北", ""]))
  println(await api.infinite(1.0))"#,
    );
    assert_eq!(
        out,
        "Ok(Blue)\nOk(Good)\nOk(Bad(-7))\nOk(Pair((9, 2.5)))\nOk(None)\nOk(Some(None))\n\
         Ok(Some(Some(42)))\nOk((true, 11))\nOk(1.5)\nOk('夢')\nOk(Ok(()))\nOk(Err(\"no\"))\n\
         Ok([\"北\", \"\", \"end\"])\nErr(\"non-finite WIT float\")\n"
    );
}

#[test]
fn a_function_without_a_result_uses_call_unit() {
    let project = Project::unit(&core(r#"(func (export "f"))"#, RUN));
    let api = fs::read_to_string(project.path("api.shiki")).unwrap();
    assert!(api.contains("Wit.call_unit("), "{api}");
    assert_eq!(project.run("println(await api.f())"), "Ok(())\n");
}

const DIVIDE: &str = "eval:geometry/shapes@1.2.0#divide";

/// Shiki code behind `export eval:geometry/shapes@1.2.0`.
#[test]
fn interface_exports() {
    let exports =
        ["scale", "grow", "divide", "first"].map(|f| format!("eval:geometry/shapes@1.2.0#{f}"));
    let exports = exports.each_ref().map(String::as_str);
    let world = "eval:geometry/geometry@1.2.0";
    let project = Project::new(GEOMETRY, world, &geometry(), &exports);
    let out = project.run(
        r#"let p = api.Point { x: 1.0, y: 2.0 }
  println(await api.shapes_scale(p, 3.0) == Ok(api.Point { x: 3.0, y: 6.0 }))
  println(await api.shapes_grow(api.Shape.Path([p]), 2.0) == Ok(api.Shape.Path([api.Point { x: 2.0, y: 4.0 }])))
  println(await api.shapes_divide(1, 0))
  println(await api.shapes_first([p]) == Ok(Some(p)))"#,
    );
    assert_eq!(out, "true\ntrue\nOk(Err(\"division by zero\"))\ntrue\n");
}

/// Two core modules, one of them written in Shiki.
#[test]
fn composed_components() {
    let report = "eval:consumer/report@2.0.0#scaled";
    let world = "eval:consumer/composed@2.0.0";
    let project = Project::new(COMPOSED, world, &composed(), &["run", report]);
    // 40 + 2 + (1.5 + 2.5) * 10
    let out = project.run(
        r#"println(await api.run(10.0))
  println(await api.report_scaled(api.Point { x: 1.0, y: 2.0 }, 3.0) == Ok(api.Point { x: 3.0, y: 6.0 }))"#,
    );
    assert_eq!(out, "Ok(82)\ntrue\n");
}

#[test]
fn a_grant_names_one_function() {
    let denied = "permission denied: Wit.call";
    let project = Project::shapes(&["sum"]);
    assert_eq!(project.error("api.divide(1, 1)"), denied);
    // A bare name, no version and another version grant nothing.
    let world = "eval:geometry/geometry@1.2.0";
    for grant in [
        "divide",
        "eval:geometry/shapes#divide",
        "eval:geometry/shapes@1.0.0#divide",
    ] {
        let project = Project::new(GEOMETRY, world, &geometry(), &[grant]);
        assert_eq!(project.error("api.shapes_divide(1, 1)"), denied);
    }
}

/// Wasmtime would call `@1.2.0` for `@1.0.0`. The WIT and the policy agree on
/// the older version here, and only the component differs.
#[test]
fn a_compatible_version_is_not_the_granted_one() {
    let wit = GEOMETRY.replace("@1.2.0", "@1.0.0");
    let export = DIVIDE.replace("@1.2.0", "@1.0.0");
    let world = "eval:geometry/geometry@1.0.0";
    let e = Project::new(&wit, world, &geometry(), &[&export]).error("api.shapes_divide(1, 1)");
    assert!(e.starts_with("WIT component signature mismatch: "), "{e}");
    assert!(e.contains(&format!("missing export {export}")), "{e}");
}

#[test]
fn the_component_must_match_the_wit() {
    let wit = shapes_wit();
    let world = "shiki:library/library";
    for (from, to, call, parts) in [
        (
            "b: s64",
            "b: f64",
            "api.divide(1, 1.0)",
            ["parameter 'b'", "expected f64, found s64"],
        ),
        (
            "result<s64, string>",
            "result<s64, char>",
            "api.divide(1, 1)",
            ["error value", "expected char, found string"],
        ),
        (
            "x: f64,",
            "z: f64,",
            "api.first([])",
            ["type 'point' has the fields z, y", "found x, y"],
        ),
    ] {
        let changed = wit.replace(from, to);
        assert_ne!(changed, wit, "{from}");
        let names = ["divide", "first"];
        let e = Project::new(&changed, world, &shapes(), &names).error(call);
        assert!(e.starts_with("WIT component signature mismatch: "), "{e}");
        assert!(parts.iter().all(|p| e.contains(p)), "{e}");
    }
    // Equal fields do not make two types equal: this `point` is the world's.
    let own = GEOMETRY.replace(
        "  use types.{point};\n",
        "  record point { x: f64, y: f64 }\n",
    );
    let world = "eval:geometry/geometry@1.2.0";
    let scale = "eval:geometry/shapes@1.2.0#scale";
    let e = Project::new(&own, world, &geometry(), &[scale])
        .error("api.shapes_scale(api.Point { x: 1.0, y: 2.0 }, 3.0)");
    assert!(e.contains("expected 'point' of export"), "{e}");
}

#[test]
fn components_that_ask_for_capabilities_or_start_code() {
    let import = "WIT component imports capabilities that no policy grants: ";
    let with = |outer: &str, module: &str| {
        Project::unit(&wat(&format!(
            r#"(component {outer} (core module $m {module} (func (export "f")))
            (core instance $i (instantiate $m)) {RUN})"#
        )))
        .error("api.f()")
    };
    assert_eq!(
        with(
            r#"(import "wasi:cli/exit@0.2.0" (instance (export "exit" (func))))"#,
            ""
        ),
        format!("{import}'wasi:cli/exit@0.2.0#exit'")
    );
    // No function here, so only the helper's check finds this one.
    let e = with(r#"(import "r" (type (sub resource)))"#, "");
    assert_eq!(e, format!("{import}'r'"));
    let e = with("", "(func $s) (start $s)");
    assert_eq!(e, "start functions are not allowed in a WIT component");
    let e = Project::unit(&wat(r#"(module (func (export "f")))"#)).error("api.f()");
    assert_eq!(e, "expected a WIT component, not a core module");
    let e = Project::unit(&vec![0; (1 << 20) + 1]).error("api.f()");
    assert_eq!(e, "WIT file too large");
}

#[test]
fn data_limits() {
    let project = Project::shapes(&["caption", "twice", "count-up", "sum"]);
    // 65,520 bytes and two headers of 8 are exactly 64 KiB.
    let text = |n: usize| format!("\"{}\"", "a".repeat(n));
    let ok = format!(
        "println(match await api.caption({}, \"\") {{ Ok(s) => s.len(), Err(_) => 0 }})",
        text(65_520)
    );
    assert_eq!(project.run(&ok), "65520\n");
    let over = format!("api.caption({}, \"\")", text(65_521));
    assert_eq!(project.error(&over), TOO_MUCH);
    assert_eq!(
        project.error(&format!("api.twice({})", text(40_000))),
        TOO_MUCH
    );
    let list = format!("api.sum([{}])", vec!["1"; 8192].join(", "));
    assert_eq!(project.error(&list), TOO_MUCH);
}

#[test]
fn fuel_and_memory_limits() {
    let project = Project::shapes(&["spin", "hoard", "depth", "overflow", "sum"]);
    let e = project.error("api.spin(9000000000000)");
    assert_eq!(e, "WIT guest used up its fuel of 10000000");
    assert_eq!(
        project.error("api.depth(1000000)"),
        "WIT guest used up its call stack"
    );
    let project = project.set("fuel", 100_000_000_000u64);
    assert_eq!(
        project.run("println(await api.spin(1000000))"),
        "Ok(1000000)\n"
    );
    let e = project.error("api.hoard(1000000)");
    assert!(
        e.starts_with("WIT guest exceeded its memory limit: "),
        "{e}"
    );
    // The session continues after a trap.
    let out = project.run("println(await api.overflow(1))\n  println(await api.sum([1, 2]))");
    assert!(out.starts_with("Err(\"WIT guest trapped: "), "{out}");
    assert!(out.ends_with("Ok(3)\n"), "{out}");
    let memory = core(r#"(memory 513) (func (export "f"))"#, RUN);
    let e = Project::unit(&memory).error("api.f()");
    assert!(
        e.starts_with("WIT guest exceeded its memory limit: "),
        "{e}"
    );
}

/// The helper stops the guest at the deadline and stays usable, so one
/// program can see a timeout, a cancellation and then a result.
#[test]
fn deadline_and_cancellation_of_a_running_guest() {
    let project = Project::unit(&core(CHURN, RUN)).timeout(400);
    let start = Instant::now();
    assert_eq!(project.error("api.f()"), TIMEOUT);
    println!("with a program start: {:?}", start.elapsed());
    let out = project.run("println(await Task.timeout(50, api.f()))");
    assert_eq!(out, "Err(\"timeout\")\n");

    let mut project = Project::shapes(&["spin", "sum"]).set("fuel", 100_000_000_000u64);
    project.timeout_ms = 1500;
    let out = project.run(
        r#"println(await api.sum([1]))
  println(await Task.timeout(100, api.spin(9000000000000)))
  println(await api.spin(9000000000000))
  println(await api.sum([1, 2]))"#,
    );
    assert_eq!(
        out,
        format!("Ok(1)\nErr(\"timeout\")\nErr(\"{TIMEOUT}\")\nOk(3)\n")
    );
}

/// No epoch interrupts compilation. The parent kills the helper after the
/// grace period, and the next call starts another one.
#[test]
fn deadline_during_compilation() {
    let slow = bulky(130, 400);
    assert!(slow.len() < 1 << 20);
    let wit = "package t:t; world w { export f: func(x: s64, y: s64) -> s64; }";
    let project = Project::new(wit, "t:t/w", &slow, &["f"]);
    let ok = project.run("println(await api.f(1, 2))");
    assert!(ok.starts_with("Ok("), "{ok}");
    let out = project
        .timeout(20)
        .run("println(await api.f(1, 2))\nprintln(await api.f(1, 2))");
    assert_eq!(out, format!("Err(\"{TIMEOUT}\")\n").repeat(2));
}

#[test]
fn calls_from_several_tasks_share_the_helper() {
    let project = Project::shapes(&["sum", "divide"]);
    let out = project.run("println(await Task.zip(api.sum([1, 2]), api.divide(9, 3)))");
    assert!(out.contains("Ok(3)") && out.contains("Ok(Ok(3))"), "{out}");
}

/// Helpers that hang, lie or answer late. The caller gets an error in time.
#[test]
fn the_parent_does_not_trust_the_helper() {
    let wit = "package t:t; world w { export f: func() -> s64; }";
    // A module that is larger than any pipe buffer.
    let module = format!(
        r#"(memory 16) (data (i32.const 0) "{}") (func (export "f") (result i64) i64.const 7)"#,
        "a".repeat(900_000)
    );
    let lift = r#"(func (export "f") (result s64) (canon lift (core func $i "f")))"#;
    let bytes = core(&module, lift);
    for (mode, want) in [
        ("mute", TIMEOUT),
        ("deaf", TIMEOUT),
        ("late", TIMEOUT),
        (
            "old",
            "is not a WIT component helper for this version of shiki",
        ),
        ("garbage", "malformed value from the WIT component helper"),
    ] {
        let (_dir, helper) = rogue(mode);
        let project = Project::new(wit, "t:t/w", &bytes, &["f"])
            .set("helper", helper.to_str().unwrap())
            .timeout(1000);
        let start = Instant::now();
        let e = project.error("api.f()");
        assert!(e.contains(want), "{mode}: {e}");
        assert!(start.elapsed() < Duration::from_secs(6), "{mode}");
        // A cancellation does not wait for the helper either.
        if matches!(mode, "mute" | "deaf") {
            let project = project.timeout(60_000);
            let start = Instant::now();
            let out = project.run("println(await Task.timeout(100, api.f()))");
            assert_eq!(out, "Err(\"timeout\")\n", "{mode}");
            assert!(start.elapsed() < Duration::from_secs(6), "{mode}");
        }
    }
}

/// The call that loses its helper fails. The next one starts a new helper
/// and loads the component again.
#[test]
fn a_crash_is_reported_and_the_next_call_recovers() {
    let (dir, helper) = rogue("crash-once");
    let project = Project::shapes(&["sum"]).set("helper", helper.to_str().unwrap());
    let out = project.run(
        "println(await api.sum([1]))\nprintln(await api.sum([1, 2]))\nprintln(await api.sum([3]))",
    );
    let mut lines = out.lines();
    let first = lines.next().unwrap();
    assert!(
        first.starts_with("Err(\"WIT component helper ended: exit"),
        "{out}"
    );
    assert!(first.contains("70: out of luck"), "{out}");
    assert_eq!(lines.collect::<Vec<_>>(), ["Ok(3)", "Ok(3)"]);
    assert_eq!(starts(&dir), 2, "one crash, then one session");
}

/// There is no fallback and no search. The error names the missing file.
#[test]
fn selection_and_location() {
    let mut project = Project::shapes(&["sum"]);
    let missing = project.path("missing");
    project = project.set("helper", missing.to_str().unwrap());
    let e = project.error("api.sum([1])");
    assert_eq!(
        e,
        format!("WIT component helper not found: {}", missing.display())
    );

    // Without a path the helper is beside `shiki`, and nowhere else.
    let beside = shiki().with_file_name(Path::new(HELPER).file_name().unwrap());
    if !beside.exists() {
        project.grant.as_object_mut().unwrap().remove("helper");
        let e = project.error("api.sum([1])");
        assert!(e.starts_with("WIT component helper not found: "), "{e}");
        let copy = tempfile::tempdir().unwrap();
        let name = format!("shiki{}", std::env::consts::EXE_SUFFIX);
        fs::copy(shiki(), copy.path().join(&name)).unwrap();
        fs::copy(HELPER, copy.path().join(beside.file_name().unwrap())).unwrap();
        let mut run = Command::new(copy.path().join(name));
        run.current_dir(project.dir.path());
        run.args(["run", "main.shiki", "--policy", "policy.json"]);
        assert_eq!(success(&mut run), "no error\n");
    }

    let refused = |project: Project, want: &str| {
        let out = project.output("println(1)");
        let e = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && e.contains(want), "{e}");
    };
    let shapes = || Project::shapes(&["sum"]);
    refused(shapes().set("helper", "helper"), "must be an absolute path");
    refused(
        shapes().set("engine", "wasmi"),
        "need \"engine\": \"wasmtime\"",
    );
    refused(shapes().set("engine", "v8"), "unknown variant `v8`");
    refused(shapes().set("fuel", 0), "expected 'fuel'");
}
