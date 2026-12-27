//! `Wit.call` and `Wit.call_unit` from a Shiki program, through the real
//! `shiki` and the real helper. `native_wit_call.rs` runs the same tests with
//! native programs.
#[path = "common/churn.rs"]
mod churn;
pub mod common;
#[path = "common/module_limits.rs"]
mod module_limits;
use churn::{CHURN, RUN};
use common::*;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

/// Whether the programs are native. Each one then also runs in the
/// interpreter, which must print the same.
const NATIVE: bool = matches!(env!("CARGO_CRATE_NAME").as_bytes(), b"native_wit_call");

pub struct Project {
    dir: tempfile::TempDir,
    world: String,
    pub grant: Value,
    /// A second world of the same policy.
    other: Option<(&'static str, Value)>,
    timeout_ms: u64,
    /// Relative to the directory of the program.
    policy: &'static str,
    /// Further entries of the policy.
    pub more: Value,
    /// How long the last program ran, without its native build.
    pub took: Cell<Duration>,
}

fn shapes_wit() -> String {
    String::from_utf8(build(SHAPES, "wit")).unwrap()
}

#[track_caller]
pub fn success(command: &mut Command) -> String {
    let out = command.output().unwrap();
    assert!(out.status.success(), "{command:?}\n{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

impl Project {
    pub fn new(wit: &str, world: &str, component: &[u8], exports: &[&str]) -> Self {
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
            other: None,
            timeout_ms: 20_000,
            policy: "policy.json",
            more: json!({}),
            took: Cell::default(),
        };
        success(
            project
                .shiki()
                .args(["wit-bindings", "api.wit", "-o", "api.shiki"]),
        );
        project
    }

    pub fn shapes(exports: &[&str]) -> Self {
        let world = "shiki:library/library";
        Self::new(&shapes_wit(), world, &shapes(), exports)
    }

    /// One function without parameters or a result.
    fn unit(component: &[u8]) -> Self {
        let wit = "package t:t; world w { export f: func(); }";
        Self::new(wit, "t:t/w", component, &["f"])
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn shiki(&self) -> Command {
        let mut command = Command::new(shiki());
        command.current_dir(self.dir.path());
        command
    }

    pub fn set(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.grant[key] = value.into();
        self
    }

    fn timeout(mut self, ms: u64) -> Self {
        self.timeout_ms = ms;
        self
    }

    fn output(&self, body: &str) -> Output {
        self.output_with("", body)
    }

    fn output_with(&self, imports: &str, body: &str) -> Output {
        self.output_of(&mut self.program(imports, body))
    }

    /// Runs what `program` returned, with the policy of now.
    fn output_of(&self, program: &mut Command) -> Output {
        self.write_policy();
        let start = Instant::now();
        let out = program.output().unwrap();
        self.took.set(start.elapsed());
        // A stand-in for the helper counts its starts. Wasmi has none.
        let same = self.grant["helper"] == HELPER || self.grant["engine"] != "wasmtime";
        if NATIVE && same {
            let expected = self.interpreter().output().unwrap();
            let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
            assert_eq!(text(&out.stdout), text(&expected.stdout));
            assert_eq!(out.status.success(), expected.status.success(), "{out:?}");
        }
        out
    }

    fn write_policy(&self) {
        let mut policy = json!({
            "timeout_ms": self.timeout_ms,
            "read_root": ".",
            "wit_modules": { &self.world: self.grant },
        });
        for (key, value) in self.more.as_object().unwrap() {
            policy[key] = value.clone();
        }
        if let Some((world, grant)) = &self.other {
            policy["wit_modules"][world] = grant.clone();
        }
        fs::write(self.path(self.policy), policy.to_string()).unwrap();
    }

    pub fn program(&self, imports: &str, body: &str) -> Command {
        self.write_policy();
        let main = format!(
            "import api\n{imports}async fn main() effects {{ Async, Clock, FileSystem, Network, Process, Unsafe, Console }} {{\n{body}\n}}\n"
        );
        fs::write(self.path("main.shiki"), main).unwrap();
        if NATIVE {
            success(&mut native_build(self.dir.path(), "main"));
            let mut run = Command::new(self.path(PROGRAM));
            run.current_dir(self.dir.path());
            run.args(["--policy", self.policy]);
            return run;
        }
        self.interpreter()
    }

    fn interpreter(&self) -> Command {
        let mut run = self.shiki();
        run.args(["run", "main.shiki", "--policy", self.policy]);
        run
    }

    #[track_caller]
    pub fn run(&self, body: &str) -> String {
        self.run_with("", body)
    }

    #[track_caller]
    pub fn run_with(&self, imports: &str, body: &str) -> String {
        let out = self.output_with(imports, body);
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
pub fn rogue(mode: &str) -> (tempfile::TempDir, PathBuf) {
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

/// What the helper `trace` saw.
fn traced(dir: &tempfile::TempDir) -> Vec<String> {
    let log = fs::read_to_string(dir.path().join("trace.log")).unwrap();
    log.lines().map(String::from).collect()
}

const TIMEOUT: &str = "WIT call timed out";
const TOO_MUCH: &str = "WIT input exceeds its transfer limit of 65536 bytes";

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

/// The largest values of each integer, and `flags` of every size, alone and in
/// other types. The native `Wit.call` cannot pass such values, so there the program
/// does not build.
#[test]
fn fixed_width_integers_and_flags_round_trip() {
    let mut source = String::from(
        "pub struct Both { pub before: U8, pub small: EnumSet[S], pub after: I16 }\n\
         pub fn both(x: Both) -> Both { x }\n\
         pub fn many(xs: Array[EnumSet[M]]) -> Array[EnumSet[M]] { xs }\n\
         pub fn maybe(x: Option[EnumSet[S]]) -> Option[EnumSet[S]] { x }\n\
         pub fn less(x: I8) -> I8 { x - 1i8 }\n\
         pub struct Id { pub n: U64, pub name: String }\n\
         pub fn ids(xs: Array[Id]) -> Array[Id] { xs }\n\
         pub fn top() -> U64 { 18446744073709551615u64 }\n",
    );
    for (name, labels) in [("S", 8), ("M", 9), ("L", 32)] {
        let cases: Vec<_> = (0..labels).map(|i| format!("{name}{i}")).collect();
        source += &format!("pub enum {name} {{ {} }}\n", cases.join(", "));
        let lower = name.to_lowercase();
        source += &format!("pub fn set_{lower}(x: EnumSet[{name}]) -> EnumSet[{name}] {{ x }}\n");
    }
    let mut names: Vec<String> = [
        "both", "many", "maybe", "less", "ids", "top", "set-s", "set-m", "set-l",
    ]
    .map(String::from)
    .into();
    let mut body = String::new();
    let mut expected = String::new();
    for (ty, min, max) in [
        ("U8", "0", "255"),
        ("U16", "0", "65535"),
        ("U32", "0", "4294967295"),
        ("U64", "0", "18446744073709551615"),
        ("I8", "-128", "127"),
        ("I16", "-32768", "32767"),
        ("I32", "-2147483648", "2147483647"),
    ] {
        let suffix = ty.to_lowercase();
        source += &format!("pub fn id_{suffix}(x: {ty}) -> {ty} {{ x }}\n");
        names.push(format!("id-{suffix}"));
        for value in [min, max] {
            body += &format!("println(await api.id_{suffix}({value}{suffix}))\n");
            expected += &format!("Ok({value})\n");
        }
    }
    for (name, last) in [("S", 7), ("M", 8), ("L", 31)] {
        let lower = name.to_lowercase();
        for set in [
            "EnumSet.empty()".into(),
            format!("EnumSet.from_array([api.{name}.{name}{last}])"),
            format!("EnumSet.from_array([api.{name}.{name}0, api.{name}.{name}{last}])"),
        ] {
            body += &format!("println(await api.set_{lower}({set}) == Ok({set}))\n");
            expected += "true\n";
        }
    }
    body += r#"let small: EnumSet[api.S] = EnumSet.from_array([api.S.S1, api.S.S7])
  let b = api.Both { before: 255u8, small: small, after: -2i16 }
  println(await api.both(b) == Ok(b))
  println(await api.maybe(Some(small)) == Ok(Some(small)))
  println(await api.maybe(None) == Ok(None))
  let sets: Array[EnumSet[api.M]] = [EnumSet.empty(), EnumSet.from_array([api.M.M8])]
  println(await api.many(sets) == Ok(sets))
  println(await api.less(-1i8))
  println(await api.top())
  let ids = [api.Id { n: 9223372036854775808u64, name: "a" }]
  println(await api.ids(ids) == Ok(ids))
  let wrong: Result[U8, String] = await Wit.call("shiki:library/library", "id-u8", 5)
  println(wrong)
  let signed: Result[Int, String] = await Wit.call("shiki:library/library", "id-u64", 5)
  println(signed)"#;
    expected += "true\ntrue\ntrue\ntrue\nOk(-2)\nOk(18446744073709551615)\ntrue\n\
                 Err(\"WIT type mismatch\")\nErr(\"WIT type mismatch\")\n";
    let wit = String::from_utf8(build(&source, "wit")).unwrap();
    let component = build(&source, "component");
    let exports: Vec<&str> = names.iter().map(String::as_str).collect();
    let project = Project::new(&wit, "shiki:library/library", &component, &exports);
    if !NATIVE {
        assert_eq!(project.run(&body), expected);
        return;
    }
    for call in [
        "api.id_u8(1u8)",
        "api.id_i32(1i32)",
        "api.id_u64(1.0.to_bits())",
        "api.top()",
        "api.ids([])",
        "api.set_s(EnumSet.empty())",
        "api.maybe(None)",
        "api.many([])",
    ] {
        fs::write(
            project.path("main.shiki"),
            format!(
                "import api\nasync fn main() effects {{ Async, Unsafe, Console }} {{ println((await {call}).is_ok()) }}\n"
            ),
        )
        .unwrap();
        let out = native_build(project.dir.path(), "main").output().unwrap();
        let e = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && e.contains("SHK-B001"),
            "{call}: {e}"
        );
    }
}

/// Serialization has nothing to do with a call: every field has its declared
/// type, also one that JSON leaves out or takes apart.
#[test]
fn serde_attributes_do_not_change_a_call() {
    let source = "pub struct Place { pub x: Int }\n\
                  pub struct Note { pub id: Int, pub internal: Int, pub place: Place }\n\
                  pub fn same(n: Note) -> Note { Note { id: n.id + 1, ..n } }\n";
    let wit = String::from_utf8(build(source, "wit")).unwrap();
    let component = build(source, "component");
    let project = Project::new(&wit, "shiki:library/library", &component, &["same"]);
    let call = |internal: &str, value: &str| {
        project.run_with(
            &format!(
                "struct Place {{ x: Int }}\nstruct Note {{ id: Int, @serde(skip) internal: {internal}, \
                 @serde(flatten) place: Place }}\n"
            ),
            &format!(
                r#"let n = Note {{ id: 1, internal: {value}, place: Place {{ x: 3 }} }}
  let r: Result[Note, String] = await Wit.call("shiki:library/library", "same", n)
  match r {{ Ok(m) => println(f"{{m.id}} {{m.internal}} {{m.place.x}}"), Err(e) => println(e) }}"#
            ),
        )
    };
    assert_eq!(call("Int", "42"), "2 42 3\n");
    // JSON has no place for this field, but the WIT record has another type.
    assert_eq!(call("Bool", "true"), "WIT type mismatch\n");
}

/// The path of the policy leads to every file that it names.
#[test]
fn a_policy_path_can_have_any_characters() {
    let mut project = Project::shapes(&["sum"]);
    project.policy = "方針 é 🌙/規則.json";
    let place = project.path("方針 é 🌙");
    fs::create_dir(&place).unwrap();
    for name in ["api.wit", "guest.wasm"] {
        fs::rename(project.path(name), place.join(name)).unwrap();
    }
    fs::write(place.join("note.txt"), "found").unwrap();
    let out =
        project.run("println(await api.sum([1, 2]))\nprintln(await Fs.read_text(\"note.txt\"))");
    assert_eq!(out, "Ok(3)\nOk(\"found\")\n");
}

/// The kill of the helper breaks the pipe while the program writes to it. On
/// Unix that raises a signal, whose default action would end the program.
#[test]
fn a_broken_pipe_does_not_end_the_program() {
    let (_dir, helper) = rogue("deaf");
    let component = bulky(40, 800);
    assert!(component.len() > 1 << 18, "{}", component.len());
    let wit = "package t:t; world w { export f: func(x: s64, y: s64) -> s64; }";
    let project = Project::new(wit, "t:t/w", &component, &["f"])
        .set("helper", helper.to_str().unwrap())
        .timeout(500);
    let out = project.run("println(await api.f(1, 2))\nprintln(await api.f(1, 2))");
    assert_eq!(out, format!("Err(\"{TIMEOUT}\")\n").repeat(2));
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
    assert_eq!(e, "WIT module exceeds its module limit of 1048576 bytes");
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
        TOO_MUCH.replace("input", "output")
    );
    let list = format!("api.sum([{}])", vec!["1"; 8192].join(", "));
    assert_eq!(project.error(&list), TOO_MUCH);
}

#[test]
fn fuel_and_memory_limits() {
    let project = Project::shapes(&["spin", "hoard", "depth", "overflow", "sum"]);
    let e = project.error("api.spin(9000000000000)");
    assert_eq!(e, "WIT guest used up its fuel of 10000000");
    // Generated code counts its own stack (#641), so it ends in its own trap.
    let e = project.error("api.depth(1000000)");
    assert!(e.starts_with("WIT guest trapped: "), "{e}");
    let endless = core(r#"(func $f (export "f") (call $f))"#, RUN);
    assert_eq!(
        Project::unit(&endless).error("api.f()"),
        "WIT guest used up its call stack"
    );
    let project = project.set("fuel", 100_000_000_000u64);
    assert_eq!(
        project.run("println(await api.spin(1000000))"),
        "Ok(1000000)\n"
    );
    let e = project.error("api.hoard(1000000)");
    assert!(
        e.starts_with("WIT guest exceeded its memory limit of 33554432 bytes ("),
        "{e}"
    );
    // The session continues after a trap.
    let out = project.run("println(await api.overflow(1))\n  println(await api.sum([1, 2]))");
    assert!(out.starts_with("Err(\"WIT guest trapped: "), "{out}");
    assert!(out.ends_with("Ok(3)\n"), "{out}");
    let memory = core(r#"(memory 513) (func (export "f"))"#, RUN);
    let e = Project::unit(&memory).error("api.f()");
    assert!(
        e.starts_with("WIT guest exceeded its memory limit of 33554432 bytes ("),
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
    let wit = "package t:t; world w { export f: func(x: s64, y: s64) -> s64; }";
    let (dir, helper) = rogue("trace");
    let mut project = Project::new(wit, "t:t/w", &slow(20), &["f"])
        .set("helper", helper.to_str().unwrap())
        .timeout(1500);
    // An inexpensive component for the same helper.
    let wit = "package t:u; world w { export g: func(); }";
    fs::write(project.path("cheap.wit"), wit).unwrap();
    let lift = r#"(func (export "g") (canon lift (core func $i "f")))"#;
    let cheap = core(r#"(func (export "f"))"#, lift);
    fs::write(project.path("cheap.wasm"), cheap).unwrap();
    let mut grant = project.grant.clone();
    grant["interface"] = "cheap.wit".into();
    grant["module"] = "cheap.wasm".into();
    grant["exports"] = json!(["g"]);
    project.other = Some(("t:u/w", grant));
    let mut bindings = project.shiki();
    success(bindings.args(["wit-bindings", "cheap.wit", "-o", "cheap.shiki"]));
    let out = project.run_with(
        "import cheap\n",
        "println(await api.f(1, 2))\nprintln(await cheap.g())\nprintln(await cheap.g())",
    );
    assert_eq!(out, format!("Err(\"{TIMEOUT}\")\nOk(())\nOk(())\n"));
    // The first helper got the component and never answered. The second one
    // served both other calls.
    let first = ["start", "hello", "ok", "load"];
    let second = [
        "start", "hello", "ok", "load", "ok", "call", "ok", "call", "ok",
    ];
    assert_eq!(traced(&dir), [&first[..], &second[..]].concat());
}

#[test]
fn calls_from_several_tasks_share_the_helper() {
    let (dir, helper) = rogue("trace");
    let project = Project::shapes(&["sum", "divide"]).set("helper", helper.to_str().unwrap());
    let out = project.run("println(await Task.zip(api.sum([1, 2]), api.divide(9, 3)))");
    assert!(out.contains("Ok(3)") && out.contains("Ok(Ok(3))"), "{out}");
    // One process, one compilation, and no request before the last answer.
    let want = [
        "start", "hello", "ok", "load", "ok", "call", "ok", "call", "ok",
    ];
    assert_eq!(traced(&dir), want);
}

/// An imported instance may contain another one. WIT cannot say that, but the
/// component asks for nothing.
#[test]
fn type_only_instances_in_an_imported_instance() {
    let with = |types: &str, rest: &str| {
        let bytes = wat(&format!(
            r#"(component (type $unused (list u8)) {types}
            (core module $m (func (export "f"))) (core instance $i (instantiate $m)) {rest} {RUN})"#
        ));
        Project::unit(&bytes)
    };
    let nested = |inner: &str| {
        format!(
            r#"(import "i" (instance $x (type $t (record (field "x" s64))) (export "t" (type (eq $t)))
            (export "j" (instance {inner}))))"#
        )
    };
    let inner = r#"(type $u (enum "a")) (export "u" (type (eq $u)))"#;
    for (inner, more) in [
        (inner.to_owned(), ""),
        ("".into(), ""),
        (format!(r#"{inner} (export "k" (instance {inner}))"#), ""),
        // Items after the changed type, and more of them than one byte counts.
        (
            inner.into(),
            r#"(import "a:b/c@1.0.0" (instance (type $t (enum "b")) (export "k" (instance)) (export "t" (type (eq $t)))))
            (import "n" (type (eq $unused)))"#,
        ),
    ] {
        let project = with(&format!("{}{more}", nested(&inner)), "");
        assert_eq!(project.run("println(await api.f())"), "Ok(())\n");
    }
    // The types next to it still count.
    let bytes = wat(&format!(
        r#"(component {} (core module $m (func (export "f") (param i64) (result i64) local.get 0))
        (core instance $i (instantiate $m)) (alias export $x "t" (type $t))
        (func (export "f") (param "t" $t) (result s64) (canon lift (core func $i "f"))))"#,
        nested(inner)
    ));
    let wit = "package t:t; world w { record t { x: s64 } export f: func(t: t) -> s64; }";
    let e = Project::new(wit, "t:t/w", &bytes, &["f"]).error("api.f(api.T { x: 1 })");
    assert!(e.starts_with("WIT component signature mismatch: "), "{e}");
    // Capabilities stay refused at every depth.
    for inner in [
        r#"(export "g" (func))"#,
        r#"(export "r" (type (sub resource)))"#,
        r#"(export "k" (instance (export "g" (func))))"#,
    ] {
        let e = with(&nested(inner), "").error("api.f()");
        assert_eq!(
            e,
            "WIT component imports capabilities that no policy grants: 'i'"
        );
    }
    // A component that uses the inner instance cannot match any WIT.
    let e = with(
        &nested(inner),
        r#"(alias export $x "j" (instance $j)) (alias export $j "u" (type $u))"#,
    )
    .error("api.f()");
    assert!(
        e.starts_with("WIT component uses an instance inside an imported instance"),
        "{e}"
    );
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
        ("unlimited", "It reports 0, where 0 means no limit"),
        ("generous", "It reports 536870913, where 0 means no limit"),
    ] {
        let (_dir, helper) = rogue(mode);
        let project = Project::new(wit, "t:t/w", &bytes, &["f"])
            .set("helper", helper.to_str().unwrap())
            .timeout(1000);
        let e = project.error("api.f()");
        assert!(e.contains(want), "{mode}: {e}");
        let took = project.took.get();
        assert!(took < Duration::from_secs(6), "{mode}: {took:?}");
        // A cancellation does not wait for the helper either.
        if matches!(mode, "mute" | "deaf") {
            let project = project.timeout(60_000);
            let out = project.run("println(await Task.timeout(100, api.f()))");
            assert_eq!(out, "Err(\"timeout\")\n", "{mode}");
            let took = project.took.get();
            assert!(took < Duration::from_secs(6), "{mode}: {took:?}");
        }
    }
}

/// The helper closes its output late in the grace period and stays. That does
/// not start another period.
#[test]
fn the_end_of_the_output_does_not_extend_the_grace_period() {
    let (dir, helper) = rogue("linger");
    let project = Project::unit(&core(r#"(func (export "f"))"#, RUN))
        .set("helper", helper.to_str().unwrap())
        .timeout(1000);
    assert_eq!(project.error("api.f()"), TIMEOUT);
    let beats = fs::read_to_string(dir.path().join("beats")).unwrap();
    let last: u64 = beats.lines().last().unwrap().parse().unwrap();
    println!("killed {last} ms after the deadline");
    // Two periods would end at 450.
    assert!((200..400).contains(&last), "{last}");
}

/// A process that the helper left behind holds the pipes open. The caller
/// waits for neither, and the next call has a new helper.
#[test]
fn open_pipes_do_not_hold_the_caller() {
    let (dir, helper) = rogue("orphan");
    let project = Project::unit(&core(r#"(func (export "f"))"#, RUN))
        .set("helper", helper.to_str().unwrap())
        .timeout(1000);
    // Windows lets every descendant inherit a pipe of `shiki` as well, so the
    // test must not wait for the end of one.
    let printed = project.path("printed");
    let mut run = project.program("", "println(await api.f())\nprintln(await api.f())");
    run.stdout(fs::File::create(&printed).unwrap());
    let start = Instant::now();
    assert!(run.status().unwrap().success());
    let took = start.elapsed();
    fs::write(dir.path().join("release"), "").unwrap();
    let out = fs::read_to_string(printed).unwrap();
    assert_eq!(out, format!("Err(\"{TIMEOUT}\")\n").repeat(2));
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert_eq!(starts(&dir), 2);
    // The directory can only be deleted after both have ended.
    let limit = Instant::now() + Duration::from_secs(10);
    while fs::remove_file(&helper).is_err() && Instant::now() < limit {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Opening a FIFO waits for a writer that never comes.
#[cfg(unix)]
#[test]
fn a_fifo_is_not_a_file() {
    for (key, want) in [
        ("module", "expected a regular WIT file"),
        ("interface", "expected a regular WIT file"),
        ("helper", "WIT component helper not found: "),
    ] {
        let project = Project::unit(&core(r#"(func (export "f"))"#, RUN));
        let (fifo, link) = (project.path("fifo"), project.path("link"));
        success(Command::new("mkfifo").arg(&fifo));
        std::os::unix::fs::symlink(&fifo, &link).unwrap();
        for path in [fifo, link] {
            let project = Project::unit(&core(r#"(func (export "f"))"#, RUN))
                .set(key, path.to_str().unwrap());
            let e = project.error("api.f()");
            assert!(e.contains(want), "{key}: {e}");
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

    // Without a path the helper is beside the program, and nowhere else.
    let program = if NATIVE {
        project.path(PROGRAM)
    } else {
        shiki().to_owned()
    };
    let beside = program.with_file_name(Path::new(HELPER).file_name().unwrap());
    if !beside.exists() {
        project.grant.as_object_mut().unwrap().remove("helper");
        let e = project.error("api.sum([1])");
        assert!(e.starts_with("WIT component helper not found: "), "{e}");
        let copy = tempfile::tempdir().unwrap();
        let name = program.file_name().unwrap();
        fs::copy(&program, copy.path().join(name)).unwrap();
        fs::copy(HELPER, copy.path().join(beside.file_name().unwrap())).unwrap();
        let mut run = Command::new(copy.path().join(name));
        run.current_dir(project.dir.path());
        if !NATIVE {
            run.args(["run", "main.shiki"]);
        }
        run.args(["--policy", "policy.json"]);
        assert_eq!(success(&mut run), "no error\n");
    }

    let refused = |project: Project, want: &str| {
        let out = project.output("println(1)\nprintln(await api.sum([1]))");
        let e = String::from_utf8_lossy(&out.stderr);
        // Native programs report every invalid policy like this.
        let want = if NATIVE { "invalid policy" } else { want };
        assert!(!out.status.success() && e.contains(want), "{e}");
        assert!(out.stdout.is_empty(), "{out:?}");
    };
    let shapes = || Project::shapes(&["sum"]);
    refused(shapes().set("helper", "helper"), "must be an absolute path");
    let up = Path::new(HELPER).parent().unwrap().join("..").join("x");
    refused(
        shapes().set("helper", up.to_str().unwrap()),
        "must not contain '..'",
    );
    // A symbolic link is followed.
    #[cfg(unix)]
    {
        let project = shapes();
        let link = project.path("link");
        std::os::unix::fs::symlink(HELPER, &link).unwrap();
        let project = project.set("helper", link.to_str().unwrap());
        assert_eq!(project.run("println(await api.sum([1]))"), "Ok(1)\n");
    }
    refused(
        shapes().set("engine", "wasmi"),
        "needs \"engine\": \"wasmtime\"",
    );
    refused(shapes().set("engine", "v8"), "unknown variant `v8`");
    refused(shapes().set("fuel", 0), "expected 'fuel'");
}

const DESK: &str = "acme:desk/desk@1.0.0";

/// A component with two resources. The names are those of its interface.
pub fn desk(names: &[&str]) -> Project {
    let wit = include_str!("fixtures/desk.wit");
    let bytes = component(include_str!("fixtures/desk.shiki"), wit);
    let names: Vec<_> = names.iter().map(|n| format!("{DESK}#{n}")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    Project::new(wit, "acme:desk/app@1.0.0", &bytes, &names)
        .set("max_sessions", 2)
        .set("max_resources", 4)
}

const ITEMS: [&str; 4] = [
    "[constructor]log",
    "[method]log.text",
    "[constructor]item",
    "[method]item.name",
];

/// Runs `body` as a function that can use `?`, and prints its result.
#[track_caller]
fn session(project: &Project, body: &str) -> String {
    session_with(project, "", body)
}

#[track_caller]
fn session_with(project: &Project, items: &str, body: &str) -> String {
    let effects = "Async, Clock, Unsafe, Console";
    let items = format!(
        "{items}\nasync fn body() -> Result[Unit, String] effects {{ {effects} }} {{\n{body}\n  Ok(())\n}}\n"
    );
    let main =
        "match await body() { Ok(_) => println(\"done\"), Err(e) => println(\"failed: \" + e) }";
    let out = project.run_with(&items, main);
    println!("{out}");
    out
}

/// State, `own`, `borrow` and drops through the generated bindings.
#[test]
fn a_session_keeps_state_and_resources() {
    let more = [
        "[method]item.count",
        "[static]item.join",
        "find",
        "pair",
        "many",
        "finish",
        "maybe",
        "both",
        "same",
        "twice",
    ];
    let project = desk(&[&ITEMS[..], &more[..]].concat());
    let out = session(
        &project,
        r#"  let s = (await api.session_open())?
  let h = s.handle
  println(await api.desk_twice(h, 21))
  let log = (await api.desk_log_new(h))?
  let l = log.handle
  let a = (await api.desk_item_new(h, l, "a"))?
  println(await api.desk_item_count(h, a.handle, 3))
  println(await api.desk_item_count(h, a.handle, 4))
  println(await api.desk_same(h, a.handle, a.handle))
  let stale = a.handle
  (await api.desk_item_drop(h, a))?
  println(await api.desk_item_name(h, stale))
  println(await api.desk_log_text(h, l))
  let (x, n, y) = (await api.desk_pair(h, l, "x", "y"))?
  println(n)
  println(await api.desk_item_count(h, y.handle, 30))
  let stale = y.handle
  println(await api.desk_both(h, x.handle, y))
  println(await api.desk_item_name(h, stale))
  let y = match (await api.desk_find(h, l, "y2"))? { Ok(y) => y, Err(e) => return Err(e) }
  println(await api.desk_item_name(h, stale))
  let joined = (await api.desk_item_join(h, x, y.handle))?
  println(await api.desk_item_name(h, joined.handle))
  println(await api.desk_finish(h, joined))
  println(match (await api.desk_find(h, l, ""))? { Ok(_) => "found", Err(e) => e })
  println(match (await api.desk_many(h, l, 0))? { Some(_) => "some", None => "none" })
  println(await api.desk_maybe(h, (await api.desk_many(h, l, 1))?))
  println(await api.desk_maybe(h, None))
  println(await api.desk_log_text(h, l))
  println(await api.session_close(s))
  println(await api.desk_twice(h, 21))"#,
    );
    let gone = "Err(\"WIT resource was dropped or transferred\")";
    assert_eq!(
        out,
        format!(
            "Ok(42)\nOk(3)\nOk(7)\nOk(9)\n{gone}\nOk(\"-a\")\n7\nOk(30)\nOk(32)\n{gone}\n{gone}\n\
             Ok(\"x\")\nOk(\"x\")\nno name\nnone\nOk(1)\nOk(-1)\nOk(\"-a-y-x-many\")\nOk(())\n\
             Err(\"WIT session is closed\")\ndone\n"
        )
    );
}

/// The handles of the generated bindings are private, so these types have the
/// same names and forge what no binding would pass.
const FORGE: &str = r#"struct SessionRef { session: Int }
struct ItemRef { session: Int, kind: Int, id: Int }
struct LogRef { session: Int, kind: Int, id: Int }
async fn open() -> Result[SessionRef, String] effects { Async, Unsafe } {
  await Wit.call("acme:desk/app@1.0.0", "[session-open]")
}
async fn close(s: SessionRef) -> Result[Unit, String] effects { Async, Unsafe } {
  await Wit.call_unit("acme:desk/app@1.0.0", "[session-close]", s)
}
async fn log(s: SessionRef) -> Result[LogRef, String] effects { Async, Unsafe } {
  await Wit.call("acme:desk/app@1.0.0", "acme:desk/desk@1.0.0#[constructor]log", s)
}
async fn text(s: SessionRef, l: LogRef) -> Result[String, String] effects { Async, Unsafe } {
  await Wit.call("acme:desk/app@1.0.0", "acme:desk/desk@1.0.0#[method]log.text", s, l)
}
async fn item(s: SessionRef, l: LogRef, name: String) -> Result[ItemRef, String] effects { Async, Unsafe } {
  await Wit.call("acme:desk/app@1.0.0", "acme:desk/desk@1.0.0#[constructor]item", s, l, name)
}
async fn name(s: SessionRef, i: ItemRef) -> Result[String, String] effects { Async, Unsafe } {
  await Wit.call("acme:desk/app@1.0.0", "acme:desk/desk@1.0.0#[method]item.name", s, i)
}
async fn drop(s: SessionRef, i: ItemRef) -> Result[Unit, String] effects { Async, Unsafe } {
  await Wit.call_unit("acme:desk/app@1.0.0", "acme:desk/desk@1.0.0#[resource-drop]item", s, i)
}
async fn both(s: SessionRef, a: ItemRef, b: ItemRef) -> Result[Int, String] effects { Async, Unsafe } {
  await Wit.call("acme:desk/app@1.0.0", "acme:desk/desk@1.0.0#both", s, a, b)
}
"#;

/// Every part of a handle is checked before the guest runs. The session stays
/// as it was.
#[test]
fn stale_and_forged_handles_are_refused() {
    let project = desk(&[&ITEMS[..], &["both", "twice"]].concat());
    let out = session_with(
        &project,
        FORGE,
        r#"  let s = (await open())?
  let t = (await open())?
  let l = (await log(s))?
  let i = (await item(s, l, "i"))?
  let next = 4294967296
  // Another session, also with the right slot, generation and type.
  println(await name(t, i))
  let m = (await log(t))?
  let j = (await item(t, m, "j"))?
  println(j.id == i.id && j.kind == i.kind)
  println(await name(t, i))
  println(await name(s, j))
  println(await name(s, ItemRef { session: t.session, ..i }))
  // Generation, slot and type.
  println(await name(s, ItemRef { id: i.id + next, ..i }))
  println(await name(s, ItemRef { id: i.id - next, ..i }))
  println(await name(s, ItemRef { id: i.id + 1, ..i }))
  println(await name(s, ItemRef { id: -1, ..i }))
  println(await name(s, ItemRef { kind: l.kind, ..i }))
  println(await name(s, ItemRef { kind: -1, ..i }))
  println(await name(s, ItemRef { kind: next, ..i }))
  println(await name(s, ItemRef { session: l.session, kind: l.kind, id: l.id }))
  println(await drop(s, ItemRef { session: l.session, kind: l.kind, id: l.id }))
  // The same resource twice in one call.
  println(await both(s, i, i))
  println(await name(s, i))
  // Dropped twice, and used after that and after the slot is used again.
  println(await drop(s, i))
  println(await drop(s, i))
  println(await name(s, i))
  let k = (await item(s, l, "k"))?
  println(k.id - i.id == next)
  println(await name(s, i))
  println(await name(s, k))
  println(await text(s, l))
  // The session itself.
  println(await name(SessionRef { session: s.session + next }, i))
  println(await name(SessionRef { session: 0 }, i))
  println(await close(SessionRef { session: s.session + next }))
  println(await close(s))
  println(await close(s))
  let u = (await open())?
  println(u.session - s.session == next)
  println(await text(s, l))
  println(await text(u, l))
  println(await close(s))
  println(await name(t, j))"#,
    );
    let e = |text: &str| format!("Err(\"{text}\")");
    let other = e("WIT resource belongs to another session");
    let invalid = e("invalid WIT resource");
    let kind = e("WIT resource has another type");
    let gone = e("WIT resource was dropped or transferred");
    let closed = e("WIT session is closed");
    let no_session = e("invalid WIT session");
    let lent = e("WIT resource is borrowed by the same call");
    let want = [
        &other,
        "true",
        &other,
        &other,
        &other,
        &invalid,
        &invalid,
        &invalid,
        &invalid,
        &kind,
        &invalid,
        &invalid,
        &kind,
        &kind,
        &lent,
        "Ok(\"i\")",
        "Ok(())",
        &gone,
        &gone,
        "true",
        &gone,
        "Ok(\"k\")",
        "Ok(\"-i\")",
        &no_session,
        &no_session,
        &no_session,
        "Ok(())",
        "Ok(())",
        "true",
        &closed,
        &other,
        "Ok(())",
        "Ok(\"j\")",
        "done",
        "",
    ];
    assert_eq!(out.split('\n').collect::<Vec<_>>(), want);
}

/// A trap ends its session and no other, and no destructor runs after it.
#[test]
fn a_trap_closes_the_session() {
    let project = desk(&[&ITEMS[..], &["crash", "twice"]].concat());
    let trap = "Err(\"WIT guest trapped: wasm trap: wasm `unreachable` instruction executed\")";
    let out = session(
        &project,
        r#"  let s = (await api.session_open())?
  let t = (await api.session_open())?
  let log = (await api.desk_log_new(s.handle))?
  println(await api.desk_crash(s.handle))
  println(await api.desk_log_text(s.handle, log.handle))
  println(await api.desk_twice(t.handle, 4))
  println(await api.session_close(s))
  // Its place is free again.
  let s = (await api.session_open())?
  println(await api.desk_twice(s.handle, 5))
  // The destructor of one item traps, so the log does not end.
  let log = (await api.desk_log_new(s.handle))?
  let bad = (await api.desk_item_new(s.handle, log.handle, "bad"))?
  println(await api.session_close(s))
  let log = (await api.desk_log_new(t.handle))?
  let bad = (await api.desk_item_new(t.handle, log.handle, "bad"))?
  println(await api.desk_item_drop(t.handle, bad))
  println(await api.desk_twice(t.handle, 4))"#,
    );
    let closed = "Err(\"WIT session is closed\")";
    let want = format!("{trap}\n{closed}\nOk(8)\nOk(())\nOk(10)\n{trap}\n{trap}\n{closed}\ndone\n");
    assert_eq!(out, want);
}

/// `close` drops what is left, the newest first. The items of the component
/// trap if their log ended before them.
#[test]
fn a_session_drops_its_resources_in_reverse_order() {
    let project = desk(&ITEMS);
    let out = session(
        &project,
        r#"  let s = (await api.session_open())?
  let log = (await api.desk_log_new(s.handle))?
  let a = (await api.desk_item_new(s.handle, log.handle, "a"))?
  let b = (await api.desk_item_new(s.handle, log.handle, "b"))?
  // The next item takes this place in the table, but it is still the newest.
  (await api.desk_item_drop(s.handle, a))?
  let c = (await api.desk_item_new(s.handle, log.handle, "c"))?
  println(await api.session_close(s))
  // In the order of the slots the log would end after its item here.
  let s = (await api.session_open())?
  let first = (await api.desk_log_new(s.handle))?
  let second = (await api.desk_log_new(s.handle))?
  (await api.desk_log_drop(s.handle, first))?
  let item = (await api.desk_item_new(s.handle, second.handle, "d"))?
  println(await api.session_close(s))
  let s = (await api.session_open())?
  let log = (await api.desk_log_new(s.handle))?
  let item = (await api.desk_item_new(s.handle, log.handle, "e"))?
  (await api.desk_log_drop(s.handle, log))?
  println(await api.session_close(s))"#,
    );
    let trap = "Err(\"WIT guest trapped: wasm trap: wasm `unreachable` instruction executed\")";
    assert_eq!(out, format!("Ok(())\nOk(())\n{trap}\ndone\n"));
}

#[test]
fn the_policy_limits_sessions_and_resources() {
    let open = r#"  let s = (await api.session_open())?
  let log = (await api.desk_log_new(s.handle))?
  println("a log")
  let item = (await api.desk_item_new(s.handle, log.handle, "a"))?"#;
    let denied = "failed: permission denied: Wit.call session\n";
    let mut project = desk(&[&ITEMS[..], &["twice"]].concat());
    let full =
        |n: usize| format!("failed: WIT session has no room for another resource (limit {n})\n");
    for (sessions, resources, want) in [
        (Value::Null, 4.into(), denied.to_owned()),
        (0.into(), 4.into(), denied.to_owned()),
        (1.into(), Value::Null, denied.to_owned()),
        (1.into(), 0.into(), denied.to_owned()),
        (1.into(), 1.into(), format!("a log\n{}", full(1))),
        (1.into(), 2.into(), "a log\ndone\n".to_owned()),
    ] {
        project = project
            .set("max_sessions", sessions)
            .set("max_resources", resources);
        assert_eq!(session(&project, open), want);
    }
    // The refused resource has ended, and the session goes on.
    let out = session(
        &project,
        r#"  let s = (await api.session_open())?
  println(match await api.session_open() { Ok(_) => "opened", Err(e) => e })
  let log = (await api.desk_log_new(s.handle))?
  let a = (await api.desk_item_new(s.handle, log.handle, "a"))?
  println(match await api.desk_item_new(s.handle, log.handle, "b") { Ok(_) => "new", Err(e) => e })
  println(await api.desk_log_text(s.handle, log.handle))
  (await api.desk_item_drop(s.handle, a))?
  let c = (await api.desk_item_new(s.handle, log.handle, "c"))?
  println(await api.desk_item_name(s.handle, c.handle))"#,
    );
    assert_eq!(
        out,
        "too many WIT sessions are open (limit 1)\n\
         WIT session has no room for another resource (limit 2)\n\
         Ok(\"-b\")\nOk(\"c\")\ndone\n"
    );
    // Without a session there is no place for a resource.
    let out = session_with(
        &project,
        FORGE,
        r#"  let i = ItemRef { session: 1, kind: 0, id: 1 }
  let r: Result[String, String] = await Wit.call("acme:desk/app@1.0.0", "acme:desk/desk@1.0.0#[method]item.name", i)
  println(r)
  let r: Result[Int, String] = await Wit.call("acme:desk/app@1.0.0", "acme:desk/desk@1.0.0#twice", 4)
  println(r)
  let s = (await open())?
  let r: Result[Int, String] = await Wit.call("acme:desk/app@1.0.0", "acme:desk/desk@1.0.0#spin", s, 4)
  println(r)
  let r: Result[Int, String] = await Wit.call("acme:desk/app@1.0.0", "acme:desk/desk@1.0.0#twice", s, true)
  println(r)
  println(await Wit.call_unit("acme:desk/app@1.0.0", "[session-open]"))
  println(await Wit.call_unit("acme:desk/app@1.0.0", "[session-close]", 4))"#,
    );
    let mismatch = "Err(\"WIT type mismatch\")\n";
    assert_eq!(
        out,
        format!(
            "Err(\"WIT function '{DESK}#[method]item.name' needs a session\")\nOk(8)\n\
             Err(\"permission denied: Wit.call\")\n{mismatch}{mismatch}{mismatch}done\n"
        )
    );
}

#[test]
fn a_session_serves_one_call_at_a_time() {
    let project = desk(&["spin", "twice"]).set("fuel", 100_000_000_000u64);
    let out = session_with(
        &project,
        "async fn later(h: api.SessionRef) -> Result[Int, String] effects { Async, Clock, Unsafe } {
  await Task.sleep(200)
  await api.desk_twice(h, 4)
}",
        r#"  let s = (await api.session_open())?
  let (a, b) = await Task.zip(api.desk_spin(s.handle, 600000000), later(s.handle))
  println(a)
  println(b)
  println(await api.desk_twice(s.handle, 4))
  println(await api.session_close(s))"#,
    );
    assert_eq!(
        out,
        "Ok(600000000)\nErr(\"WIT session is busy with another call\")\nOk(8)\nOk(())\ndone\n"
    );
}

/// Only one session is allowed, so a second one shows that the first ended.
#[test]
fn a_cancellation_closes_the_session() {
    let project = desk(&[&ITEMS[..], &["spin", "twice"]].concat())
        .set("fuel", 100_000_000_000u64)
        .set("max_sessions", 1);
    let items = r#"async fn hold(spin: Bool) -> Result[Int, String] effects { Async, Clock, Unsafe } {
  let s = (await api.session_open())?
  let log = (await api.desk_log_new(s.handle))?
  if spin { return await api.desk_spin(s.handle, 9000000000000) }
  await Task.sleep(10000)
  await api.session_close(s)
  Ok(0)
}
async fn soon() -> Result[Int, String] effects { Async, Clock } {
  await Task.sleep(300)
  Ok(1)
}
async fn next() -> Result[Int, String] effects { Async, Clock, Unsafe } {
  await Task.sleep(600)
  let s = (await api.session_open())?
  let n = (await api.desk_twice(s.handle, 4))?
  (await api.session_close(s))?
  Ok(n)
}
async fn give() -> Result[api.Session, String] effects { Async, Clock, Unsafe } { await api.session_open() }
"#;
    let out = session_with(
        &project,
        items,
        r#"  println(await Task.timeout(300, hold(false)))
  println(await next())
  println(await Task.timeout(300, hold(true)))
  println(await next())
  println(await Task.select(soon(), hold(false)))
  println(await next())
  // The scope that opened this one ended with a value.
  let s = match await Task.timeout(300, give()) { Ok(s) => s?, Err(e) => return Err(e) }
  await Task.sleep(600)
  println(await api.desk_twice(s.handle, 5))"#,
    );
    assert_eq!(
        out,
        "Err(\"timeout\")\nOk(8)\nErr(\"timeout\")\nOk(8)\n(0, Ok(1))\nOk(8)\nOk(10)\ndone\n"
    );
}

/// Only one session is allowed, so each new one shows that the owner of the
/// last one has ended.
#[test]
fn a_session_ends_with_the_scope_of_its_owner() {
    let project = desk(&["twice"]).set("max_sessions", 1);
    let items = r#"async fn plain(n: Int) -> Result[Int, String] effects { Async, Unsafe } {
  let s = (await api.session_open())?
  await api.desk_twice(s.handle, n)
}
async fn leave(how: Int) -> Result[Int, String] effects { Async, Unsafe } {
  let s = (await api.session_open())?
  let n = (await api.desk_twice(s.handle, how))?
  if how == 1 { return Err("early") }
  if how == 2 { return Ok(n) }
  if how == 3 {
    let failed: Result[Int, String] = Err("question")
    let _ = failed?
  }
  Err("end")
}
fn eat(s: api.Session) -> Int { 7 }
async fn eat_later(s: api.Session, n: Int) -> Result[Int, String] effects { Async, Unsafe } {
  await api.desk_twice(s.handle, n)
}
fn some(yes: Bool, s: api.Session) -> Option[api.Session] { if yes { Some(s) } else { None } }
"#;
    let out = session_with(
        &project,
        items,
        r#"  println(await plain(1))
  for how in 1..=4 { println(await leave(how)) }
  let s = (await api.session_open())?
  println(eat(s))
  let s = (await api.session_open())?
  println(await eat_later(s, 5))
  let s = (await api.session_open())?
  println(match some(false, s) { Some(_) => "some", None => "none" })
  let s = (await api.session_open())?
  println(match some(true, s) { Some(t) => eat(t), None => 0 })
  println(match await api.session_open() { Ok(_) => "opened", Err(e) => e })
  let _ = (await api.session_open())?
  println(await api.desk_twice((await api.session_open())?.handle, 6))
  println({
    let s = (await api.session_open())?
    await api.desk_twice(s.handle, 7)
  })
  for i in 0..<4 {
    let s = (await api.session_open())?
    if i == 1 { continue }
    if i == 2 { break }
    println(await api.desk_twice(s.handle, i))
  }
  let end = fn(s: api.Session) -> Int { 8 }
  println(end((await api.session_open())?))
  let mut s = (await api.session_open())?
  for i in 0..<2 {
    println(eat(s))
    s = (await api.session_open())?
  }
  println(await api.desk_twice(s.handle, 9))
  let _ = s
  println(await plain(10))"#,
    );
    assert_eq!(
        out,
        "Ok(2)\nErr(\"early\")\nOk(4)\nErr(\"question\")\nErr(\"end\")\n7\nOk(10)\nnone\n7\n\
         opened\nOk(12)\nOk(14)\nOk(0)\n8\n7\n7\nOk(18)\nOk(20)\ndone\n"
    );
}

/// A session that moved is still open where it is now.
#[test]
fn a_session_outlives_the_scopes_that_it_leaves() {
    let project = desk(&["twice"]);
    let items = r#"affine struct Pair { a: api.Session, b: api.Session, n: Int }
async fn give(n: Int) -> Result[api.Session, String] effects { Async, Unsafe } {
  let s = (await api.session_open())?
  let _ = (await api.desk_twice(s.handle, n))?
  if n == 1 { return Ok(s) }
  Ok(s)
}
fn pass(s: api.Session) -> api.Session { s }
async fn pair() -> Result[Pair, String] effects { Async, Unsafe } {
  let a = (await give(1))?
  let b = (await give(2))?
  Ok(Pair { a: a, b: b, n: 3 })
}
// How many more sessions can be open.
async fn room() -> Int effects { Async, Unsafe } {
  let a = await api.session_open()
  let b = await api.session_open()
  if a.is_err() { return 0 }
  if b.is_err() { 1 } else { 2 }
}
async fn moved() -> Result[Unit, String] effects { Async, Clock, Unsafe, Console } {
  let s = pass((await give(1))?)
  println(await api.desk_twice(s.handle, 1))
  let t = if await room() == 1 { s } else { return Err("room") }
  // A new variable hides `t`, which still owns its session.
  let h = t.handle
  let t = 3
  println(await api.desk_twice(h, t))
  {
    let u = (await give(2))?
    println(await room())
  }
  println(await room())
  Ok(())
}
async fn parts() -> Result[Unit, String] effects { Async, Clock, Unsafe, Console } {
  // Reading one part ends the rest of the pair.
  let p = (await pair())?
  println(p.n)
  println(await room())
  println(await api.desk_twice(p.b.handle, 3))
  println(await room())
  let p = (await pair())?
  let a = p.a
  println(await room())
  println(await api.desk_twice(a.handle, 4))
  Ok(())
}
"#;
    let out = session_with(
        &project,
        items,
        r#"  (await moved())?
  println(await room())
  (await parts())?
  println(await room())
  let x = (await Task.timeout(5000, give(1)))?
  println(await room())
  println(await api.desk_twice(x?.handle, 6))
  println(await room())"#,
    );
    assert_eq!(
        out,
        "Ok(2)\nOk(6)\n0\n1\n2\n3\n0\nOk(6)\n2\n1\nOk(8)\n2\n1\nOk(12)\n2\ndone\n"
    );
}

/// Taking a field that can own a session takes its record apart, even if the
/// field has no session now. The type decides, and not the value.
#[test]
fn an_empty_field_still_moves_its_owner() {
    let project = desk(&["twice"]).set("max_sessions", 1);
    let items = r#"affine struct Pair { primary: Option[api.Session], fallback: api.Session }
affine struct Good { primary: Result[api.Session, String], fallback: api.Session }
affine struct Bad { primary: Result[Int, api.Session], fallback: api.Session }
affine struct Outer { inner: Pair, n: Int }
affine struct Box[T] { value: T, fallback: api.Session }
affine enum Slot { Full(api.Session), Empty }
affine struct Slots { slot: Slot, fallback: api.Session }
affine struct Lock { id: Int }
affine struct Locked { lock: Lock, n: Int, fallback: api.Session }
async fn pair() -> Result[Pair, String] effects { Async, Unsafe } {
  Ok(Pair { primary: None, fallback: (await api.session_open())? })
}
async fn next() -> Result[Int, String] effects { Async, Unsafe } {
  let s = (await api.session_open())?
  await api.desk_twice(s.handle, 1)
}
async fn option() -> Result[Int, String] effects { Async, Unsafe } {
  let p = Pair { primary: None, fallback: (await api.session_open())? }
  let selected = p.primary
  let next = (await api.session_open())?
  await api.desk_twice(next.handle, 2)
}
async fn error() -> Result[Int, String] effects { Async, Unsafe } {
  let p = Good { primary: Err("none"), fallback: (await api.session_open())? }
  let selected = p.primary
  let next = (await api.session_open())?
  await api.desk_twice(next.handle, 3)
}
async fn value() -> Result[Int, String] effects { Async, Unsafe } {
  let p = Bad { primary: Ok(4), fallback: (await api.session_open())? }
  let selected = p.primary
  let next = (await api.session_open())?
  await api.desk_twice(next.handle, match selected { Ok(n) => n, Err(_) => 0 })
}
async fn matched() -> Result[Int, String] effects { Async, Unsafe } {
  let p = (await pair())?
  match p.primary {
    Some(_) => Ok(0),
    None => {
      let next = (await api.session_open())?
      await api.desk_twice(next.handle, 5)
    },
  }
}
async fn tuple() -> Result[Int, String] effects { Async, Unsafe } {
  let none: Option[api.Session] = None
  let p = (none, (await api.session_open())?)
  let selected = p.0
  let next = (await api.session_open())?
  await api.desk_twice(next.handle, 6)
}
async fn nested() -> Result[Int, String] effects { Async, Unsafe } {
  let p = Outer { inner: (await pair())?, n: 1 }
  let selected = p.inner.primary
  let next = (await api.session_open())?
  await api.desk_twice(next.handle, 7)
}
async fn generic() -> Result[Int, String] effects { Async, Unsafe } {
  let none: Option[api.Session] = None
  let p = Box { value: none, fallback: (await api.session_open())? }
  let selected = p.value
  let next = (await api.session_open())?
  await api.desk_twice(next.handle, 8)
}
async fn variant() -> Result[Int, String] effects { Async, Unsafe } {
  let p = Slots { slot: Slot.Empty, fallback: (await api.session_open())? }
  let selected = p.slot
  let next = (await api.session_open())?
  await api.desk_twice(next.handle, 9)
}
fn is_empty(s: Option[api.Session]) -> Bool { match s { Some(_) => false, None => true } }
// The rest of a value without a name ends before the next operand.
async fn unnamed() -> Result[(Bool, Result[Int, String]), String] effects { Async, Unsafe } {
  Ok((is_empty((await pair())?.primary), await next()))
}
// None of these fields can own a session, so the record keeps its own.
async fn kept() -> Result[Int, String] effects { Async, Unsafe, Console } {
  let p = Locked { lock: Lock { id: 1 }, n: 10, fallback: (await api.session_open())? }
  let n = p.n
  println((await api.session_open()).is_err())
  let handle = p.fallback.handle
  await api.desk_twice(handle, n)
}
"#;
    let out = session_with(
        &project,
        items,
        r#"  println(await option())
  println(await error())
  println(await value())
  println(await matched())
  println(await tuple())
  println(await nested())
  println(await generic())
  println(await variant())
  println(await unnamed())
  println(await kept())
  println(await next())"#,
    );
    assert_eq!(
        out,
        "Ok(4)\nOk(6)\nOk(8)\nOk(10)\nOk(12)\nOk(14)\nOk(16)\nOk(18)\n\
         Ok((true, Ok(2)))\ntrue\nOk(20)\nOk(2)\ndone\n"
    );
}

/// An owner without a name lives as long as what borrows from it: a call, or
/// the scope of the variable that has the handle.
#[test]
fn an_unnamed_owner_ends_with_its_borrow() {
    let project = desk(&["twice"]).set("max_sessions", 1);
    let items = r#"affine struct Both { handle: api.SessionRef, session: api.Session }
async fn both() -> Result[Both, String] effects { Async, Unsafe } {
  let s = (await api.session_open())?
  Ok(Both { handle: s.handle, session: s })
}
async fn next(n: Int) -> Result[Int, String] effects { Async, Unsafe } {
  await api.desk_twice((await api.session_open())?.handle, n)
}
async fn calls() -> Result[(Result[Int, String], Result[Int, String]), String] effects { Async, Unsafe } {
  Ok((await api.desk_twice((await api.session_open())?.handle, 1), await next(2)))
}
async fn bound() -> Result[Int, String] effects { Async, Unsafe, Console } {
  {
    let h = (await api.session_open())?.handle
    println((await api.session_open()).is_err())
    println(await api.desk_twice(h, 3))
  }
  {
    let h = (await both())?.handle
    let h2 = h
    println((await api.session_open()).is_err())
    println(await api.desk_twice(h2, 4))
  }
  await next(5)
}
async fn cleanup() -> Result[Int, String] effects { Async, Unsafe, Console } {
  for i in 0..<2 {
    defer { println("end") }
    let h = (await api.session_open())?.handle
    println(await api.desk_twice(h, i))
    if i == 1 { return await api.desk_twice(h, 6) }
  }
  Ok(0)
}
"#;
    let out = session_with(
        &project,
        items,
        r#"  println(await calls())
  println(await bound())
  println(await cleanup())
  println(await next(7))"#,
    );
    assert_eq!(
        out,
        "Ok((Ok(2), Ok(4)))\ntrue\nOk(6)\ntrue\nOk(8)\nOk(10)\n\
         Ok(0)\nend\nOk(2)\nend\nOk(12)\nOk(14)\ndone\n"
    );
}

/// The same field of a generic function is a handle in one call and a number
/// in another. Only the handle keeps the session of its record.
#[test]
fn a_generic_field_read_belongs_to_its_call() {
    let project = desk(&["twice"]).set("max_sessions", 1);
    let items = r#"affine struct Wrap[T] { value: T, session: api.Session }
affine struct Outer[T] { inner: Wrap[T], n: Int }
affine struct Pair[T] { primary: Option[T], fallback: api.Session }
affine struct Nest[T] { inner: Option[Wrap[T]], fallback: api.Session }
async fn through[T](p: Outer[T], body: async fn(T) -> Result[Int, String] effects { Async, Unsafe }) -> Result[Int, String] effects { Async, Unsafe } {
  let result = await body(p.inner.value)
  // The session has ended with the call at the latest.
  let next = (await api.session_open())?
  result
}
async fn again[T](p: Wrap[T]) -> Bool effects { Async, Unsafe } {
  let _ = p.value
  (await api.session_open()).is_err()
}
async fn primary[T](p: Pair[T]) -> Bool effects { Async, Unsafe } {
  let _ = p.primary
  (await api.session_open()).is_err()
}
// This field can own a session for every `T`, so it moves.
async fn nested[T](p: Nest[T]) -> Bool effects { Async, Unsafe } {
  let _ = p.inner
  (await api.session_open()).is_err()
}
async fn number() -> Result[Int, String] effects { Async, Unsafe } {
  let p = Outer { inner: Wrap { value: 1, session: (await api.session_open())? }, n: 0 }
  // A number needs no session, so this one can open its own.
  await through(p, async fn(n: Int) -> Result[Int, String] effects { Async, Unsafe } {
    let s = (await api.session_open())?
    await api.desk_twice(s.handle, n)
  })
}
async fn handle() -> Result[Int, String] effects { Async, Unsafe } {
  let s = (await api.session_open())?
  let p = Outer { inner: Wrap { value: s.handle, session: s }, n: 0 }
  await through(p, async fn(h: api.SessionRef) -> Result[Int, String] effects { Async, Unsafe } {
    await api.desk_twice(h, 2)
  })
}
"#;
    let out = session_with(
        &project,
        items,
        r#"  for _ in 0..<2 {
    println(await number())
    println(await handle())
  }
  println(await again(Wrap { value: 1, session: (await api.session_open())? }))
  let s = (await api.session_open())?
  println(await again(Wrap { value: s.handle, session: s }))
  let none: Option[Int] = None
  println(await primary(Pair { primary: none, fallback: (await api.session_open())? }))
  let none: Option[Wrap[Int]] = None
  println(await nested(Nest { inner: none, fallback: (await api.session_open())? }))"#,
    );
    assert_eq!(
        out,
        "Ok(2)\nOk(4)\nOk(2)\nOk(4)\ntrue\ntrue\ntrue\nfalse\ndone\n"
    );
}

/// No type parameter of a function stands for an owner, so a field with such
/// a type never owns a session. The number is accepted, and then the session
/// is not.
#[test]
fn a_generic_function_takes_no_session() {
    let project = desk(&["twice"]).set("max_sessions", 1);
    let items = "import api
affine struct Wrap[T] { value: T }
affine struct Pair[T] { primary: Option[T], fallback: api.Session }
async fn reopen[T](p: Wrap[T]) -> Result[Unit, String] effects { Async, Unsafe } {
  let _ = p.value
  let next = (await api.session_open())?
  Ok(())
}
async fn empty[T](p: Pair[T]) -> Result[Unit, String] effects { Async, Unsafe } {
  let _ = p.primary
  let next = (await api.session_open())?
  Ok(())
}
async fn body() -> Result[Unit, String] effects { Async, Unsafe } {
  (await reopen(Wrap { value: 1 }))?
  LAST
}
async fn main() effects { Async, Unsafe, Console } { println(await body()) }
";
    let build = |last: &str| {
        fs::write(project.path("main.shiki"), items.replace("LAST", last)).unwrap();
        let mut commands = vec![project.shiki()];
        commands[0].args(["check", "main.shiki"]);
        if NATIVE {
            commands.push(native_build(project.dir.path(), "main"));
        }
        commands.into_iter().map(|mut c| c.output().unwrap())
    };
    for out in build("Ok(())") {
        assert!(out.status.success(), "{out:?}");
    }
    for last in [
        "await reopen(Wrap { value: (await api.session_open())? })",
        "await reopen[api.Session](Wrap { value: (await api.session_open())? })",
        "let none: Option[api.Session] = None\n  \
         await empty(Pair { primary: none, fallback: (await api.session_open())? })",
    ] {
        for out in build(last) {
            let e = String::from_utf8_lossy(&out.stderr);
            let reason = "generic function arguments must be copyable: api.Session is affine";
            assert!(!out.status.success(), "{last}");
            assert!(e.contains("SHK-T013") && e.contains(reason), "{e}");
        }
    }
}

/// A task that ends without its result, or before its first step, keeps no
/// session.
#[test]
fn a_task_without_a_result_ends_its_sessions() {
    let project = desk(&["twice", "spin"])
        .set("fuel", 100_000_000_000u64)
        .set("max_sessions", 1);
    let items = r#"async fn wait(n: Int) -> Result[Int, String] effects { Async, Clock } {
  await Task.sleep(n)
  Ok(n)
}
async fn hold(s: api.Session, n: Int) -> Result[Int, String] effects { Async, Clock, Unsafe } {
  await Task.sleep(n)
  await api.desk_twice(s.handle, n)
}
async fn both(s: api.Session, n: Result[Int, String]) -> Result[Int, String] effects { Async, Unsafe } {
  await api.desk_twice(s.handle, n?)
}
async fn slow() -> Result[Int, String] effects { Async, Clock, Unsafe } {
  await both((await api.session_open())?, await wait(5000))
}
async fn fails() -> Result[Int, String] effects { Async, Unsafe } { Err("failed") }
async fn stop() -> Result[Int, String] effects { Async, Unsafe } {
  await both((await api.session_open())?, Ok((await fails())?))
}
async fn next() -> Result[Int, String] effects { Async, Unsafe } {
  let s = (await api.session_open())?
  await api.desk_twice(s.handle, 1)
}
async fn first() -> Result[Int, String] effects { Async, Clock, Unsafe } { Ok(0) }
"#;
    let out = session_with(
        &project,
        items,
        r#"  println(await Task.timeout(300, slow()))
  println(await next())
  println(await stop())
  println(await next())
  let s = (await api.session_open())?
  println(await Task.timeout(300, hold(s, 5000)))
  println(await next())
  let s = (await api.session_open())?
  println(await Task.select(wait(100), hold(s, 5000)))
  println(await next())
  let s = (await api.session_open())?
  println(await Task.select(first(), hold(s, 5000)))
  println(await next())
  let s = (await api.session_open())?
  println(await Task.timeout(0, hold(s, 5000)))
  println(await next())"#,
    );
    assert_eq!(
        out,
        "Err(\"timeout\")\nOk(2)\nErr(\"failed\")\nOk(2)\nErr(\"timeout\")\nOk(2)\n\
         (0, Ok(100))\nOk(2)\n(0, Ok(0))\nOk(2)\nErr(\"timeout\")\nOk(2)\ndone\n"
    );
}

/// The time ends before, while and after the session opens. Nobody has the
/// session that opens too late.
#[test]
fn a_late_session_is_closed() {
    let project = desk(&["twice"]).set("max_sessions", 1);
    let items = r#"async fn next() -> Result[Int, String] effects { Async, Unsafe } {
  let s = (await api.session_open())?
  await api.desk_twice(s.handle, 1)
}
"#;
    let out = session_with(
        &project,
        items,
        r#"  for i in 0..<16 {
    let _ = await Task.timeout(i * 8, api.session_open())
    println(await next())
  }"#,
    );
    assert_eq!(out, "Ok(2)\n".repeat(16) + "done\n");
}

/// The end of the program closes what is open. The helper sees `close`, so
/// the destructors run.
#[test]
fn the_end_of_the_program_closes_its_sessions() {
    let (dir, helper) = rogue("trace");
    let project = desk(&ITEMS).set("helper", helper.to_str().unwrap());
    let out = session(
        &project,
        r#"  let s = (await api.session_open())?
  let log = (await api.desk_log_new(s.handle))?"#,
    );
    assert_eq!(out, "done\n");
    let want = [
        "start", "hello", "ok", "load", "ok", "open", "ok", "enter", "ok", "close", "ok",
    ];
    assert_eq!(traced(&dir), want);
}

#[test]
fn with_session_closes_on_every_way_out() {
    let project = desk(&[&ITEMS[..], &["crash"]].concat()).set("max_sessions", 1);
    let items = r#"async fn use(how: Int) -> Result[String, String] effects { Async, Unsafe } {
  await api.with_session(async fn(s: api.SessionRef) -> Result[String, String] effects { Async, Unsafe } {
    let log = (await api.desk_log_new(s))?
    let i = (await api.desk_item_new(s, log.handle, if how == 1 { "bad" } else { "i" }))?
    if how == 2 { return Err("early") }
    if how == 3 { (await api.desk_crash(s))? }
    await api.desk_item_name(s, i.handle)
  })
}
"#;
    let items = items.replace("fn use(", "fn work(");
    let out = session_with(
        &project,
        &items,
        "  for how in 0..<4 { println(await work(how)) }\n  println(await work(0))",
    );
    let trap = "Err(\"WIT guest trapped: wasm trap: wasm `unreachable` instruction executed\")";
    let want = format!("Ok(\"i\")\n{trap}\nErr(\"early\")\n{trap}\nOk(\"i\")\ndone\n");
    assert_eq!(out, want);
}
