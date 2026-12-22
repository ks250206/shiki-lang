//! Iterator pipelines and sorts on Native Core (ADR 0282, #658): the same
//! values, effects, traps and trap positions as the reference interpreter,
//! and a number of allocations that does not depend on the element count.
//! The default CI seed is Stage 1. SHIKI_TEST_STAGE2 selects the self-build.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;

use std::{
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};

fn stage() -> &'static Path {
    static STAGE: OnceLock<(PathBuf, Option<tempfile::TempDir>)> = OnceLock::new();
    &STAGE
        .get_or_init(|| match std::env::var_os("SHIKI_TEST_STAGE2") {
            Some(stage) => (stage.into(), None),
            None => {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("stage1.exe");
                stage1::build(&path);
                (path, Some(dir))
            }
        })
        .0
}

fn shiki(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_OPT_DISABLE")
        .env("SHIKI_STAGE2_BIN", stage());
    cmd
}

/// Builds `src` as `p.exe` and checks that Stage 2 and Core did it.
fn build(dir: &Path, src: &str) {
    fs::write(dir.join("p.shiki"), src).unwrap();
    // Traces are appended.
    let _ = fs::remove_file(dir.join("trace.json"));
    let out = shiki(dir)
        .env("SHIKI_PIPELINE_TRACE", dir.join("trace.json"))
        .args(["build", "p.shiki", "--target", "native"])
        .args(["--pipeline", "core", "-o", "p.exe"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}\n{src}");
    let route: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("trace.json")).unwrap()).unwrap();
    assert_eq!(route["actualRoute"], "core", "{route}");
    assert_eq!(route["frontend"], "stage2", "{route}");
}

fn native(dir: &Path, args: &[&str]) -> Output {
    Command::new(dir.join("p.exe"))
        .current_dir(dir)
        .arg("--format=json")
        .args(args)
        .env_remove("SHIKI_NATIVE_COUNTS")
        .output()
        .unwrap()
}

fn reference(dir: &Path, args: &[&str]) -> Output {
    shiki(dir)
        .env("SHIKI_FRONTEND", "stage0")
        .env_remove("SHIKI_STAGE2_BIN")
        .args(["run", "p.shiki", "--target", "interpreter"])
        .args(["--pipeline", "legacy", "--format=json", "--"])
        .args(args)
        .output()
        .unwrap()
}

/// Allocations of one run, after checking that every one was freed.
fn allocations(dir: &Path, args: &[&str]) -> u64 {
    let out = Command::new(dir.join("p.exe"))
        .current_dir(dir)
        .args(args)
        .env("SHIKI_NATIVE_COUNTS", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stderr);
    let count = |key: &str| -> u64 {
        let rest = text.split_once(key).unwrap_or_else(|| panic!("{out:?}")).1;
        rest.split_whitespace().next().unwrap().parse().unwrap()
    };
    assert_eq!(count("alloc_count="), count("free_count="), "{args:?}");
    count("alloc_count=")
}

/// `main` runs the function whose name is the first argument.
fn dispatch(names: &[String]) -> String {
    let arms = names.iter().fold(String::new(), |mut s, n| {
        writeln!(s, "    \"{n}\" => {n}(n),").unwrap();
        s
    });
    format!(
        "async fn main() -> Result[Unit, String] effects {{ Async, Console, Environment, State }} {{
  let args = await Cli.args()?
  let n = args[1].to_int().unwrap()
  match args[0] {{
{arms}    _ => println(\"unknown\"),
  }}
  Ok(())
}}
"
    )
}

const ORDER: &str = r#"
fn dbl(x: Int) -> Int { x * 2 }
fn cells() effects { Console, State } {
  let seen: Cell[Array[Int]] = Cell.new([])
  for x in (0..<6).map(dbl).filter(fn(x: Int) { x != 4 }) {
    seen.update(fn(xs: Array[Int]) { xs.push(x) })
    if x == 8 { break }
  }
  println(seen.get())
}
fn stops() effects { Console } {
  // Everything after the stopping element would divide by zero.
  let xs = [4, 2, 1, 0]
  println(xs.iter().map(fn(x: Int) { 8 / x }).take(3).collect())
  println(xs.iter().map(fn(x: Int) { 8 / x }).any(fn(x: Int) { x == 8 }))
  println(xs.iter().map(fn(x: Int) { 8 / x }).all(fn(x: Int) { x < 8 }))
  println(xs.iter().map(fn(x: Int) { 8 / x }).find(fn(x: Int) { x > 3 }))
  println(xs.iter().map(fn(x: Int) { 8 / x }).take_while(fn(x: Int) { x < 8 }).count())
  println(xs.iter().zip((0..<2).map(fn(i: Int) { 1 / (2 - i) })).collect())
}
fn early(xs: Array[Int]) -> Option[Int] {
  for (i, x) in xs.iter().enumerate().skip(1) { if x > 3 { return Some(i) } }
  None
}
fn nested() effects { Console } {
  for (x, y) in (1..<4).flat_map(fn(x: Int) { (0..<x).map(fn(y: Int) { (x, y) }) }) {
    if y == 1 { continue }
    defer { println(-x) }
    if x == 3 { break }
    println(x * 10 + y)
  }
}
fn stored() effects { Console } {
  let it = [5, 3].iter().map(fn(x: Int) { x * x }).enumerate()
  println(it.collect())
  println(it.collect())
  println(it.count() + it.skip(1).count())
}
async fn waits(xs: Array[Int]) -> Int effects { Async, Clock, Console } {
  let mut s = 0
  for (i, x) in xs.iter().enumerate() {
    await Task.sleep(1)
    s += i * x
    println(s)
  }
  s + xs.iter().filter(fn(x: Int) { x > 1 }).count()
}
async fn main() effects { Async, Clock, Console, State } {
  [1, 2].iter().map(dbl).for_each(fn(x: Int) effects { Console } { println(x) })
  println((0..<9).map(dbl).any(fn(x: Int) effects { Console } { println(x); x == 2 }))
  cells()
  stops()
  println(early([9, 1, 5]))
  println(early([]))
  nested()
  stored()
  println(await waits([4, 0, 7]))
}
"#;

#[test]
fn effects_and_early_exits_follow_the_elements() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    build(dir, ORDER);
    let expected = reference(dir, &[]);
    assert_eq!(
        String::from_utf8_lossy(&expected.stdout),
        "2\n4\n0\n2\ntrue\n[0, 2, 6, 8]\n\
         [2, 4, 8]\ntrue\nfalse\nSome(4)\n2\n[(4, 0), (2, 1)]\n\
         Some(2)\nNone\n10\n-1\n20\n-2\n-3\n\
         [(0, 25), (1, 9)]\n[(0, 25), (1, 9)]\n3\n0\n0\n14\n16\n",
        "{expected:?}"
    );
    assert_eq!(native(dir, &[]), expected);
}

/// Sources of `Int` whose length follows `n`.
const SOURCES: [&str; 7] = [
    "(0..<n)",
    "(2..=n + 1)",
    "xs.iter()",
    "text.chars().map(fn(c: Char) { c.to_int() - 96 })",
    "map.values()",
    "map.iter().map(fn(p: (Int, Int)) { p.0 - p.1 })",
    "set.iter()",
];

const STAGES: [&str; 10] = [
    ".map(fn(x: Int) { x * 3 - 4 })",
    ".filter(fn(x: Int) { x % 2 == 0 })",
    ".enumerate().map(fn(p: (Int, Int)) { p.0 * 10 + p.1 })",
    ".zip(xs.iter().skip(1)).map(fn(p: (Int, Int)) { p.0 - p.1 })",
    ".take(4)",
    ".skip(2)",
    ".take_while(fn(x: Int) { x < 6 })",
    ".skip_while(fn(x: Int) { x < 2 })",
    ".flat_map(fn(x: Int) { (0..<(x % 3)).map(fn(y: Int) { x + y }) })",
    ".filter_map(fn(x: Int) { if x > 1 { Some(x - 1) } else { None } })",
];

const TERMINALS: [&str; 9] = [
    "for x in PIPE { println(x) }",
    "println(PIPE.collect())",
    "println(PIPE.fold(7, fn(a: Int, x: Int) { a * 3 % 1009 + x }))",
    "println(PIPE.count())",
    "println(PIPE.any(fn(x: Int) { x > 6 }))",
    "println(PIPE.all(fn(x: Int) { x < 6 }))",
    "println(PIPE.find(fn(x: Int) { x > 4 }))",
    "println(PIPE.position(fn(x: Int) { x == 5 }))",
    "for (i, x) in PIPE.enumerate() {
    if i == 1 { continue }
    if x > 20 { break }
    println(i * 100 + x)
  }",
];

fn case(name: &str, terminal: &str, pipe: &str) -> String {
    format!(
        "fn {name}(n: Int) effects {{ Console }} {{
  let mut xs: Array[Int] = []
  let mut text = \"\"
  let mut map: Map[Int, Int] = Map.new()
  let mut set: Set[Int] = Set.new()
  for i in 0..<n {{
    xs = xs.push((i * 5 + 2) % 7)
    text = text + [\"a\", \"c\", \"e\", \"b\"][i % 4]
    map = map.insert(i * 3 % 7, i)
    set = set.insert(i * 5 % 11)
  }}
  {}
}}
",
        terminal.replace("PIPE", pipe)
    )
}

/// Two pipelines for every `step`th pair of stages, at lengths 0, 1 and 7.
/// 7 and 9 have no common factor, so with a step of 1 every source meets
/// every terminal and each stage comes in both places.
fn pairs(step: usize) -> String {
    let mut src = String::new();
    let mut calls = String::new();
    let stages = std::iter::once("")
        .chain(STAGES)
        .flat_map(|first| STAGES.map(|second| (first, second)));
    for (k, (first, second)) in stages.enumerate().step_by(step) {
        for extra in [0, 3] {
            let source = SOURCES[(k + extra) % SOURCES.len()];
            let terminal = TERMINALS[(k + extra) % TERMINALS.len()];
            let name = format!("c{k}_{extra}");
            src += &case(&name, terminal, &format!("{source}{first}{second}"));
            writeln!(calls, "    println(\"{name}\")\n    {name}(n)").unwrap();
        }
    }
    write!(
        src,
        "fn main() effects {{ Console }} {{\n  for n in [0, 1, 7] {{\n{calls}  }}\n}}\n"
    )
    .unwrap();
    src
}

#[test]
fn every_pair_of_stages_matches_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    build(dir, &pairs(1));
    let expected = reference(dir, &[]);
    assert!(expected.status.success(), "{expected:?}");
    let out = native(dir, &[]);
    assert_eq!(out.status, expected.status, "{out:?}");
    let (a, b) = (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(expected.stdout).unwrap(),
    );
    let mut name = "";
    for (a, b) in a.lines().zip(b.lines()) {
        assert_eq!(a, b, "after {name}");
        if b.starts_with('c') {
            name = b;
        }
    }
    assert_eq!(a.len(), b.len());
}

#[test]
fn the_first_trap_and_its_position_match() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut src = String::new();
    let mut names = Vec::new();
    let mut add = |terminal: &str, pipe: &str| {
        let name = format!("t{}", names.len());
        src += &case(&name, terminal, pipe);
        names.push(name);
    };
    // ADR 0282: `[1, 0]` traps in the second stage on the first element,
    // before the first stage sees the zero.
    let two = ".map(fn(x: Int) { 1 / x }).map(fn(x: Int) { Int.MAX + x })";
    for terminal in TERMINALS {
        add(terminal, &format!("[1, 0].iter(){two}"));
        add(terminal, &format!("[0, 1].iter(){two}"));
    }
    let div = ".map(fn(x: Int) { 60 / (x - 2) })";
    for (i, stage) in STAGES.iter().enumerate() {
        let source = SOURCES[i % SOURCES.len()];
        let terminal = TERMINALS[i % TERMINALS.len()];
        add(terminal, &format!("{source}{div}{stage}"));
        add(terminal, &format!("{source}{stage}{div}"));
    }
    // The left side of a zip is read again before a text is known to end,
    // but not past a `take`, both in one loop and through `WgIter`.
    for text in ["chars()", "char_indices()", "char_byte_indices()"] {
        for stages in ["", ".take(2)", ".take(1)", ".skip(1)"] {
            add(
                TERMINALS[3],
                &format!("[1, 0].iter().map(fn(x: Int) {{ 1 / x }}).zip(\"a\".{text}{stages})"),
            );
        }
    }
    add(TERMINALS[3], "xs.iter().take(n - 20)");
    add(TERMINALS[1], "(0..<n).skip(n - 20)");
    add(TERMINALS[0], "(0..<n).enumerate().take(0 - n)");
    add(
        "println(PIPE)",
        "xs.sort_by(fn(a: Int, b: Int) { 10 / (a - 4) })",
    );
    add(
        "println(PIPE)",
        "xs.sort_by_key(fn(x: Int) { 10 / (x - 3) })",
    );
    src += &dispatch(&names);
    build(dir, &src);
    let mut traps = 0;
    for name in &names {
        let expected = reference(dir, &[name, "7"]);
        let out = native(dir, &[name, "7"]);
        assert_eq!(out, expected, "{name}");
        traps += usize::from(!expected.status.success());
    }
    assert!(traps >= 25, "{traps} of {}", names.len());
}

const SORTS: &str = r#"
struct Row { key: Int, tag: String }
fn text(n: Int, i: Int) -> String {
  let v = (i * 7919 + 13) % (n + 1)
  if v % 5 == 0 { "" } else if v % 5 == 1 { "longprefix" + v.to_string() } else { "é" + (v % 9).to_string() }
}
fn main() effects { Console } {
  for n in [0, 1, 2, 3, 40, 63, 64, 65, 300] {
    let mut ints: Array[Int] = []
    let mut floats: Array[F64] = []
    let mut words: Array[String] = []
    let mut rows: Array[Row] = []
    let mut pairs: Array[(Int, String)] = []
    for i in 0..<n {
      let v = (i * 7919 + 13) % (n + 3) - n / 2
      ints = ints.push(if i % 17 == 3 { Int.MIN } else if i % 17 == 5 { Int.MAX } else { v })
      let f = v.to_f64() / 4.0
      floats = floats.push(if i % 7 == 2 { 0.0 / 0.0 } else if i % 7 == 3 { -0.0 } else if i % 7 == 4 { 0.0 } else { f })
      words = words.push(text(n, i))
      rows = rows.push(Row { key: v % 4, tag: i.to_string() })
      pairs = pairs.push((v % 3, text(n, i)))
    }
    println(ints.sorted())
    println(ints.sorted().reverse())
    println(floats.sorted())
    println(words.sorted())
    println(pairs.sorted())
    println(ints.reverse())
    println(words.reverse())
    println(rows.sort_by_key(fn(r: Row) { r.key }).iter().map(fn(r: Row) { r.tag }).collect())
    println(rows.sort_by_key(fn(r: Row) { r.key.to_f64() * -0.0 }).iter().map(fn(r: Row) { r.tag }).collect())
    println(rows.sort_by(fn(a: Row, b: Row) { b.key - a.key }).iter().map(fn(r: Row) { r.tag }).collect())
    // No order at all: the result shows which pairs were compared.
    println(ints.sort_by(fn(a: Int, b: Int) { (a ^ b) % 3 - 1 }))
    println(ints)
  }
}
"#;

#[test]
fn sorts_are_stable_and_order_nan_and_zero_as_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    build(dir, SORTS);
    let expected = reference(dir, &[]);
    assert!(expected.status.success(), "{expected:?}");
    let out = native(dir, &[]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&expected.stdout)
    );
    assert_eq!(out, expected);
    allocations(dir, &[]);
}

#[test]
fn allocations_do_not_depend_on_the_element_count() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // The number of extra allocations allowed from 1,000 to 20,000 elements.
    // A growing array takes one per doubling.
    let grows = 6;
    let cases = [
        (
            "let mut s = 0\n  for x in xs.iter().map(fn(x: Int) { x + 1 }) { s += x }\n  println(s)",
            0,
        ),
        (
            "let mut s = 0\n  for (i, x) in xs.iter().enumerate() { s += i ^ x }\n  println(s)",
            0,
        ),
        (
            "let mut s = 0\n  for (a, b) in xs.iter().zip(xs.iter()) { s += a - b }\n  println(s)",
            0,
        ),
        ("println((0..<n).fold(0, fn(a: Int, x: Int) { a + x }))", 0),
        (
            "println((0..<n).filter(fn(x: Int) { x % 3 == 0 }).count())",
            0,
        ),
        ("println((0..<n).take(n - 1).count())", 0),
        ("println(xs.iter().any(fn(x: Int) { x < 0 }))", 0),
        ("println(xs.iter().all(fn(x: Int) { x >= 0 }))", 0),
        ("println(xs.iter().find(fn(x: Int) { x < 0 }))", 0),
        (
            "println((0..<n).flat_map(fn(x: Int) { (0..<3).map(fn(y: Int) { x + y }) }).take_while(fn(x: Int) { x >= 0 }).count())",
            0,
        ),
        ("println((0..<n).collect().len())", grows),
        (
            "println(xs.iter().map(fn(x: Int) { x * 2 }).collect().len())",
            grows,
        ),
        ("println(xs.sorted()[0])", 0),
        ("println(xs.sort_by_key(fn(x: Int) { 0 - x })[0])", grows),
        ("println(xs.sort_by(fn(a: Int, b: Int) { b - a })[0])", 0),
        ("println(xs.reverse()[0])", 0),
    ];
    let mut src = String::new();
    let mut names = Vec::new();
    for (i, (body, _)) in cases.iter().enumerate() {
        let name = format!("a{i}");
        write!(
            src,
            "fn {name}(n: Int) effects {{ Console }} {{
  let xs = Array.filled(n, 5)
  {body}
}}
"
        )
        .unwrap();
        names.push(name);
    }
    src += &dispatch(&names);
    build(dir, &src);
    for ((body, extra), name) in cases.iter().zip(&names) {
        let few = allocations(dir, &[name, "1000"]);
        let many = allocations(dir, &[name, "20000"]);
        assert!(many <= few + extra, "{few} -> {many}: {body}");
        assert!(few < 40, "{few}: {body}");
    }
}

/// A count of a known length does no work per element, so these end at all.
#[test]
fn counts_of_known_lengths_are_constant_time() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    build(
        dir,
        "fn main() effects { Console } {
  let n = 4000000000000000000
  println((0..<n).count())
  println((0..<n).take(n - 1).skip(5).count())
  println((0..<n).map(fn(x: Int) { x ^ 1 }).count())
  println((5..=n).skip(n - 10).count())
  println((1..=9223372036854775807).skip(n).skip(n).take(n).count())
}
",
    );
    let out = native(dir, &[]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "4000000000000000000\n3999999999999999994\n4000000000000000000\n6\n1223372036854775807\n"
    );
    build(
        dir,
        include_str!("../../../tests/conformance/direct-queries-and-counts.shiki"),
    );
    assert_eq!(native(dir, &[]), reference(dir, &[]));
}

/// The self-hosted web backends lower the same loops and portable sorts.
#[test]
fn javascript_and_wasm_gc_match() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let pairs = pairs(3);
    for (src, targets) in [
        (pairs.as_str(), &["js", "wasm-gc"][..]),
        (ORDER, &["js"]),
        (SORTS, &["js"]),
        (
            "fn main() effects { Console } {
  let xs = [5, -3, 9, 0, 5, 2]
  for (i, x) in xs.iter().enumerate() { println(i * 10 + x) }
  println(xs.sorted().len())
  for x in xs.sorted() { println(x) }
  for x in xs.reverse() { println(x) }
}
",
            &["js", "wasm-gc"],
        ),
    ] {
        fs::write(dir.join("p.shiki"), src).unwrap();
        let expected = reference(dir, &[]);
        assert!(expected.status.success(), "{expected:?}");
        for target in targets {
            let out = shiki(dir)
                .args(["run", "p.shiki", "--target", target])
                .output()
                .unwrap();
            assert!(out.status.success(), "{target}: {out:?}");
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&expected.stdout),
                "{target}"
            );
        }
    }
}
