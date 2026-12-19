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
fn bound_and_argument_errors() {
    for (source, code) in [
        (
            "fn f() { let x = Json.decode[Int, String](\"\") }",
            "SHK-T002",
        ),
        (
            "enum E { A } fn f() { let x = EnumMap.filled[E](0) }",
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
