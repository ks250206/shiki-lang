//! ADR 0320. Run these with the packaged Stage 2 CLI as well as the host loader.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(dir: &Path, command: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args([command, "main.shiki"])
        .args(args)
        .output()
        .unwrap()
}

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn program(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    dir
}

const PROGRAM: &str = r#"struct Config { x: Int }
enum Color { Red, Blue }
fn read(s: String) -> Result[Int, String] {
  let c = Json.decode[Config](s)?
  let a = Json.decode[Array[Config]](Json.encode[Array[Config]]([c])?)?
  let b = match Json.decode[Config](s) { Ok(x) => x.x, Err(_) => 0 }
  let m = EnumMap.filled[Color, Int](b)
  let n = EnumMap[Color, Int].filled(0)
  let t = Toml.decode[Config]("x = 3")?
  let y = Yaml.decode[Config]("x: 4")?
  let rows = Csv.decode[Config]("x\n5\n")?
  Ok(a[0].x + m.get(Color.Red) + n.get(Color.Blue) + t.x + y.x + rows[0].x)
}
fn main() effects { Console } { print(read("{\"x\":42}").unwrap().to_string()) }
"#;

const CONSTRUCTORS: &str = r#"enum Color { Red, Blue }
struct Row { x: Int }
fn f() effects { State } {
  let a = Map.new[String, Int]()
  let b = Map.from[String, Int]([("a", 1)])
  let c = Set.new[Int]()
  let d = Set.from[Int]([1])
  let e = Deque.new[Int]()
  let f = BinaryHeap.new[Int]()
  let g = Soa.new[Row]()
  let h = Soa.from_array[Row]([Row { x: 1 }])
  let i = Cell.new[Int](1)
  let j = EnumSet.empty[Color]()
  let k = EnumSet.all[Color]()
  let l = EnumSet.from_array[Color]([Color.Blue])
  let m = EnumMap.from_fn[Color, Int](fn(c: Color) { 1 })
  let n = Array.filled[Int](2, 0)
  let o = Array.from_fn[Int](2, fn(i: Int) { i })
  let p = SortedMap.new[String, Int]()
  let q = SortedSet.from[Int]([1])
}
"#;

const WIRE: &str = r#"struct Row { x: Int }
fn run() -> Result[Int, String] {
  let row = Row { x: 8 }
  let rows = [row]
  let a = Csv.decode_with[Row](Csv.encode_with[Row](rows, ';', '.')?, ';', '.')?
  let b = Json.decode_lenient[Row](Json.encode_pretty[Row](row)?)?
  let c = Toml.decode[Row](Toml.encode[Row](row)?)?
  let d = Yaml.decode[Row](Yaml.encode[Row](row)?)?
  let e = Csv.decode[Row](Csv.encode[Row](rows)?)?
  Ok(a[0].x + b.x + c.x + d.x + e[0].x)
}
fn main() effects { Console } { print(run().unwrap().to_string()) }
"#;

const NESTED: &str = r#"struct Inner { x: Int }
fn make(i: Inner) -> String { Json.encode[Inner](i).unwrap() }
fn parse_map(raw: String) -> Result[Int, String] {
  let m = Json.decode[Map[String, Int]](make(Yaml.decode[Inner](raw)?))?
  Ok(m.get("x").unwrap())
}
fn main() effects { Console } {
  let read = fn(s: String) { Json.decode[Int](s).unwrap() }
  if read("2") == 2 { print(parse_map("x: 9").unwrap().to_string()) }
}
"#;

#[test]
fn composable_codecs_and_constructors() {
    for (src, expected) in [(PROGRAM, "96"), (WIRE, "40"), (NESTED, "9")] {
        let dir = program(src);
        success(cli(dir.path(), "check", &[]));
        assert_eq!(success(cli(dir.path(), "run", &[])), expected);
        assert_eq!(
            fs::read_to_string(dir.path().join("main.shiki")).unwrap(),
            src
        );
    }
    let dir = program(CONSTRUCTORS);
    success(cli(dir.path(), "check", &[]));
}

#[test]
fn explicit_arguments_preserve_inference_and_evaluation_order() {
    let dir = program(
        r#"enum Color { Red, Blue }
fn produce(n: Int) -> String effects { Console } { print(n.to_string()); n.to_string() }
fn main() effects { Console } {
  let m: EnumMap[Color, Int] = EnumMap.filled(1)
  let __shiki_builtin_0: Result[Int, String] = Json.decode("2")
  let x = [Json.decode[Int](produce(m.get(Color.Red))).unwrap(), Json.decode[Int](produce(__shiki_builtin_0.unwrap())).unwrap()]
  assert x == [1, 2]
  assert "Json.decode[Bad](" != ""
  // Json.decode[Bad](ignored)
}"#,
    );
    assert_eq!(success(cli(dir.path(), "run", &[])), "12");
}

#[test]
fn constructor_inputs_use_explicit_types_in_source_order() {
    let dir = program(
        r#"struct Row { x: Int }
enum Color { Red, Blue }
fn mark(i: Int) -> Int effects { Console } { print(i.to_string()); i }
fn main() effects { Console, State } {
  let h = BinaryHeap.min_by_key[Row](fn(r) { r.x }).push(Row { x: 11 })
  let g = BinaryHeap[Row].max_by_key(fn(r) { r.x }).push(Row { x: 12 })
  let a = Array.filled[U8](2, 1)
  let b = Array.from_fn[U8](2, fn(i: Int) { 1 })
  let m = Map.from[String, U8]([("k", 1)])
  let sm = SortedMap.from[String, U8]([("k", 1)])
  let s = Set.from[U8]([1])
  let ss = SortedSet.from[U8]([1])
  let c = Cell.new[U8](1)
  let e = EnumMap.filled[Color, U8](1)
  let f = EnumMap[Color, U8].from_fn(fn(color) { 1 })
  let d = Deque.from[U8]([1, 2],)
  let ds = Deque[U8].from(Array.filled[U8](1, 3))
  let colors = EnumSet.from_array[Color]([Color.Red])
  let rows = Soa.from_array[Row]([Row { x: 1 }])
  let nested = Array.filled[Array[Int]](mark(1), Array.filled[Int](mark(2), mark(3)),)
  print((h.len() + g.len() + d.len() + ds.len()).to_string())
}
"#,
    );
    success(cli(dir.path(), "check", &[]));
    assert_eq!(success(cli(dir.path(), "run", &[])), "1235");
}

#[test]
fn declared_constructor_takes_precedence_over_builtin() {
    let dir = program(
        r#"struct Soa[A, B] { a: A, b: B }
impl[A, B] Soa[A, B] { fn new(a: A, b: B) -> Self { Soa { a, b } } }
fn main() effects { Console } {
  let s = Soa.new[Int, String](1, "hi")
  print(s.a.to_string())
}
"#,
    );
    success(cli(dir.path(), "check", &[]));
    assert_eq!(success(cli(dir.path(), "run", &[])), "1");
}

#[test]
fn declared_and_async_constructors_keep_their_explicit_inputs() {
    let dir = program(
        r#"struct Box[T] { v: T }
impl[T: Send + Sync] Box[T] { fn of(v: T) -> Self { Box { v } } }
async fn setup() -> Result[Int, String] effects { Async } {
  let c = (await Channel.new[Int](1))?
  let l = (await Mutex.new[U8](1))?
  let a = (await Atomic.new[Int](2))?
  Ok(Box.of[U8](1).v.to_int().unwrap())
}
async fn main() -> Result[Unit, String] effects { Async, Console } {
  print((await setup())?.to_string())
  Ok(())
}
"#,
    );
    success(cli(dir.path(), "check", &[]));
    assert_eq!(success(cli(dir.path(), "run", &[])), "1");
}

#[test]
fn placeholders_are_rejected_by_the_host_test_runner() {
    for call in [
        r#"Json.decode[_]("1")"#,
        "Map.new[_, Int]()",
        "EnumMap[_, Int].filled(0)",
        "EnumMap[].filled(0)",
    ] {
        let dir = program(&format!("@test fn t() {{ let x = {call} }}"));
        for (command, args) in [
            ("test", ["--timeout-ms", "5000"]),
            ("check", ["--frontend", "stage0"]),
        ] {
            let out = cli(dir.path(), command, &args);
            assert!(
                !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("SHK-T002"),
                "{call} {command}: {out:?}"
            );
        }
    }
}

#[test]
fn bound_and_argument_errors() {
    // The frozen frontend requires both arguments. Stage 2 can infer the
    // value from the initializer (see selfhost_wasm_enum_map::generic_key_and_value).
    let partial = program("enum E { A } fn f() { let x = EnumMap.filled[E](0) }");
    let out = cli(partial.path(), "check", &["--frontend", "stage0"]);
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("SHK-T002"),
        "{out:?}"
    );
    if cfg!(shiki_embedded_stage2) || std::env::var_os("SHIKI_STAGE2_BIN").is_some() {
        success(cli(partial.path(), "check", &[]));
    }

    for (source, code) in [
        (
            r#"fn f() { let x = Json.decode[Array[_]]("[]") }"#,
            "SHK-T002",
        ),
        (
            "enum E { A } fn f() { let x: EnumMap[E, Int] = EnumMap[].filled(0) }",
            "SHK-T002",
        ),
        (
            "enum E { A } fn f() { let x: EnumMap[E, Int] = EnumMap.filled[](0) }",
            "SHK-T002",
        ),
        (
            "fn f() { let x = Json.decode[Int, String](\"\") }",
            "SHK-T002",
        ),
        (
            "enum E { A } fn f() { let x = EnumMap.filled[E, Int, Int](0) }",
            "SHK-T002",
        ),
        (
            "enum E { A } fn f() { let x = EnumMap[E, Int].filled[E, Int](0) }",
            "SHK-T002",
        ),
        (
            "enum E { A(Int) } fn f() { let x = EnumMap.filled[E, Int](0) }",
            "SHK-T002",
        ),
        ("fn f() { let x = Json.decode[Missing](\"\") }", "SHK-N001"),
        ("fn f() { let x = Csv.decode[Int](\"\") }", "SHK-T011"),
        (
            "fn f() { let x = Json.decode[Cell[Int]](\"\") }",
            "SHK-T011",
        ),
        ("fn f() { let x = Json.encode[Int](\"oops\") }", "SHK-T001"),
        ("fn f() { let x = Map.new[F64, Int]() }", "SHK-T008"),
        (
            "struct Box[T] { v: T } impl[T: Send + Sync] Box[T] { fn of(v: T) -> Self { Box { v } } } fn f(c: Cell[Int]) -> Box[Cell[Int]] { Box.of[Cell[Int]](c) }",
            "SHK-T007",
        ),
    ] {
        let dir = program(source);
        let out = cli(dir.path(), "check", &[]);
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(code),
            "{source}: {out:?}"
        );
    }
}

#[test]
fn handoff_includes_imports_tests_and_proofs() {
    let dir = program(
        r#"import std.math
import helper
fn main() effects { Console } { assert math.pi() > 3.0; print(helper.read("7").to_string()) }"#,
    );
    fs::write(
        dir.path().join("helper.shiki"),
        "module helper\npub fn read(s: String) -> Int { Json.decode[Int](s).unwrap() }",
    )
    .unwrap();
    assert_eq!(success(cli(dir.path(), "run", &[])), "7");
    let suite = program(
        r#"@before_each
fn setup() -> Int { Json.decode[Int]("42").unwrap() }
@test
fn answer(n: Int) { assert n == 42 }"#,
    );
    success(cli(suite.path(), "test", &[]));
    let proof = program(PROGRAM);
    // An unannotated program is typed, with no proof obligations to verify.
    let out = cli(proof.path(), "prove", &["--format=json"]);
    let report: serde_json::Value =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    assert_eq!(report["status"], "typed", "{out:?}");
}

#[test]
fn formatting_is_idempotent() {
    let dir = program(&PROGRAM.replace("Config](s)?", "Config]( s )?"));
    success(cli(dir.path(), "fmt", &[]));
    success(cli(dir.path(), "fmt", &["--check"]));
    let formatted = fs::read_to_string(dir.path().join("main.shiki")).unwrap();
    assert!(formatted.contains("Json.decode[Config](s)?"));
    assert!(formatted.contains("EnumMap.filled[Color, Int](b)"));
}
