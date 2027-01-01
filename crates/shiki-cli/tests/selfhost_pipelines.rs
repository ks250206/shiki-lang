//! Iterator pipelines and sorts on Native Core (ADR 0282, #658): the same
//! values, effects, traps and trap positions as the reference interpreter,
//! and a number of allocations that does not depend on the element count.
//! The default CI seed is Stage 1. SHIKI_TEST_STAGE2 selects the self-build.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/fusion.rs"]
mod fusion;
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

/// Verifies that the recorded pipeline trace executed directly through Stage 2
/// Core with zero handoff, fallback, or stage2_rejected events.
fn assert_direct_stage2_core(trace: &Path, label: &str) {
    let text = fs::read_to_string(trace)
        .unwrap_or_else(|e| panic!("{label}: missing trace {}: {e}", trace.display()));
    let rows: Vec<serde_json::Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{label}: bad trace {l}: {e}")))
        .collect();
    assert_eq!(rows.len(), 1, "{label}: expected 1 trace row, got {rows:?}");
    let route = &rows[0];
    assert_eq!(route["actualRoute"], "core", "{label}: {route}");
    assert_eq!(route["frontend"], "stage2", "{label}: {route}");
    if let Some(events) = route["events"].as_array() {
        for ev in events {
            let name = ev["event"].as_str().unwrap_or("");
            assert!(
                !matches!(name, "handoff" | "fallback" | "stage2_rejected"),
                "{label}: unexpected {name} event in {route}"
            );
        }
    }
}

/// Builds `src` as `p.exe` and checks that Stage 2 and Core did it directly.
fn build(dir: &Path, src: &str) {
    fs::write(dir.join("p.shiki"), src).unwrap();
    // Traces are appended.
    let trace = dir.join("trace.json");
    let _ = fs::remove_file(&trace);
    let out = shiki(dir)
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .args(["build", "p.shiki", "--target", "native"])
        .args(["--pipeline", "core", "-o", "p.exe"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}\n{src}");
    assert_direct_stage2_core(&trace, "native");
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
        .env_remove("SHIKI_TEST_EMITTER")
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
fn default_flat_map_keeps_builtin_iteration_and_user_type_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (src, expected) in [
        (
            r#"struct V { x: Int }
fn main() effects { Console } {
  println([V { x: 1 }, V { x: 2 }].iter().flat_map(fn(v: V) { [v.x, v.x] }).collect())
}
"#,
            "[1, 1, 2, 2]\n",
        ),
        (
            r#"fn main() effects { Console } {
  println((0..<40000).collect().iter().flat_map(fn(x: Int) { [x, x + 1].iter() }).count())
}
"#,
            "80000\n",
        ),
    ] {
        fs::write(dir.join("p.shiki"), src).unwrap();
        let out = shiki(dir).args(["run", "p.shiki"]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, expected.as_bytes());
    }
}

#[test]
fn flat_map_array_and_iterator_callbacks() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = r#"struct Row { curves: Array[Int] }
fn main() effects { Console } {
  let rows = [Row { curves: [1, 2] }, Row { curves: [] }, Row { curves: [3] }]
  println(rows.iter().flat_map(fn(r: Row) { r.curves }).collect())
  println(rows.iter().flat_map(fn(r: Row) { r.curves.iter() }).collect())
}
"#;
    build(dir, src);
    let expected = reference(dir, &[]);
    assert!(expected.status.success(), "{expected:?}");
    assert_eq!(expected.stdout, b"[1, 2, 3]\n[1, 2, 3]\n");
    assert_eq!(native(dir, &[]), expected);
    // Invoke Stage 2 directly: the distribution CLI can run ordinary
    // programs through the seed even when a Stage 2 binary is installed.
    let vm = Command::new(stage())
        .current_dir(dir)
        .args(["run", "p.shiki", "--pipeline", "core"])
        .output()
        .unwrap();
    assert_eq!(vm, expected);
    let seed = |action: &str| {
        let mut cmd = shiki(dir);
        cmd.env("SHIKI_FRONTEND", "stage0")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER")
            .args([action, "p.shiki", "--pipeline", "core"]);
        cmd
    };
    assert_eq!(seed("run").output().unwrap(), expected);
    let out = seed("build")
        .args(["--target", "native", "-o", "p.exe"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(native(dir, &[]), expected);
}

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

/// A closure reads its captured variables as they were when it was made,
/// also when it is lowered into the loop that changes them.
const CAPTURES: &str = r#"
fn main() effects { Console } {
  let mut x = 1
  for y in [1, 2].iter().map(fn(a: Int) { a * 10 + x }) {
    println(y)
    x = 99
  }
  x = 1
  println([1, 2, 3].iter().map(fn(a: Int) { a * 10 + x }).take({ x = 99; 2 }).collect())
  x = 1
  println([1, 2].iter().map(fn(a: Int) { a * 10 + x }).fold({ x = 99; 0 }, fn(s: Int, y: Int) { s + y }))
  // The function of `fold` is made after its initial value.
  println([1, 2].iter().fold({ x = 5; 0 }, fn(s: Int, y: Int) { s * x + y }))
  x = 3
  for y in [1, 2, 3, 4].iter().take_while(fn(a: Int) { a < x }) {
    println(y)
    x = 0
  }
  for y in [1, 2, 3].iter().skip_while(fn(a: Int) { a < 2 + x }).filter(fn(a: Int) { a > x }) {
    println(y)
    x = 9
  }
  x = 2
  for y in [1, 2].iter().flat_map(fn(a: Int) {
    let b = a * x
    (0..<x).map(fn(c: Int) { b * 10 + c + x })
  }) {
    println(y)
    x = 5
  }
  // The body of `for` and later stages see the variables, not the copies.
  x = 1
  for y in [1, 2].iter().flat_map(fn(a: Int) {
    [x, a].iter().flat_map(fn(b: Int) { [x, b].iter().map(fn(c: Int) { a * 100 + b * 10 + c + x }) })
  }).filter(fn(y: Int) { y % 10 != x + 2 }) {
    x += 1
    println(y * 10 + x)
  }
  println(x)
  x = 5
  // Nested closures, arrays and strings, and both sides of a zip.
  let mut xs = [1, 2, 3]
  let mut s = "a"
  let left = 7
  for (p, q) in [1, 2, 3].iter().map(fn(a: Int) {
    [a, 2].iter().map(fn(b: Int) { b + x + xs[a - 1] }).collect()
  }).zip([left, 8, 9].iter().map(fn(b: Int) { s + (b * x).to_string() })) {
    println((p, q))
    x += 100
    xs[1] = 50
    xs = xs.push(x)
    s = s + "b"
  }
  println((x, xs, s))
}
"#;

#[test]
fn closures_keep_the_values_they_captured() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    build(dir, CAPTURES);
    let expected = reference(dir, &[]);
    assert_eq!(
        String::from_utf8_lossy(&expected.stdout),
        "11\n21\n[11, 21]\n32\n7\n1\n2\n2\n3\n22\n23\n42\n43\n\
         1122\n1123\n1124\n1125\n2126\n2127\n2228\n8\n\
         ([7, 8], \"a35\")\n([9, 9], \"a40\")\n([11, 10], \"a45\")\n\
         (305, [1, 50, 3, 105, 205, 305], \"abbb\")\n",
        "{expected:?}"
    );
    assert_eq!(native(dir, &[]), expected);
    allocations(dir, &[]);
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
// The keys share their first eight bytes once padded with zeros, or are NaN
// of either sign. The tags show whether equal keys kept their order.
fn edges(copies: Int) effects { Console } {
  let nul = 0.to_char().unwrap().to_string()
  let nan = 0.0 / 0.0
  let inf = 1.0 / 0.0
  let mut words: Array[(String, Int)] = []
  let mut floats: Array[(F64, Int)] = []
  for i in 0..<copies {
    for w in ["a" + 1.to_char().unwrap().to_string(), "a" + nul, "b", nul + nul, "a", nul, "", "a" + nul + nul, "abcdefgh" + nul, "abcdefgh"] {
      words = words.push((w, words.len()))
    }
    for f in [-nan, inf, nan, -0.0, -inf, 0.0, -nan, 1.5, -1.5, nan] {
      floats = floats.push((f, floats.len()))
    }
  }
  println(words.sort_by_key(fn(p: (String, Int)) { p.0 }).iter().map(fn(p: (String, Int)) { p.1 }).collect())
  println(words.iter().map(fn(p: (String, Int)) { p.0 }).collect().sorted().iter().map(fn(w: String) { (w.byte_len(), w.ends_with(nul)) }).collect())
  println(floats.sort_by_key(fn(p: (F64, Int)) { p.0 }).iter().map(fn(p: (F64, Int)) { p.1 }).collect())
  println(floats.iter().map(fn(p: (F64, Int)) { p.0 }).collect().sorted())
}
fn main() effects { Console } {
  edges(1)
  edges(12)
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
    let text = String::from_utf8_lossy(&expected.stdout);
    assert!(
        text.starts_with("[6, 5, 3, 4, 1, 7, 0, 9, 8, 2]\n"),
        "{text}"
    );
    assert!(
        text.contains("\n[4, 8, 3, 5, 7, 1, 0, 2, 6, 9]\n"),
        "{text}"
    );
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
        ("println((0..<n).sum())", 0),
        ("println(xs.iter().map(fn(x: Int) { 1 }).product())", 0),
        ("println((0..<n).min())", 0),
        ("println((0..<n).max())", 0),
        ("println((0..<n).reduce(fn(a: Int, x: Int) { a + x }))", 0),
        ("println((0..<n).min_by(fn(a: Int, b: Int) { a - b }))", 0),
        ("println((0..<n).max_by(fn(a: Int, b: Int) { a - b }))", 0),
        (
            "println((0..<n).try_fold(0, fn(a: Int, x: Int) -> Result[Int, String] { if x < 0 { Err(\"neg\") } else { Ok(a + x) } }))",
            0,
        ),
        (
            "println((0..<n).try_for_each(fn(x: Int) -> Result[Unit, String] { if x < 0 { Err(\"neg\") } else { Ok(()) } }))",
            0,
        ),
        ("println((0..<n).map(fn(x: Int) { x.to_f64() }).sum())", 0),
        ("println((0..<n).map(fn(x: Int) { x.to_f64() }).min())", 0),
        ("println((0..<n).map(fn(x: Int) { x.to_f64() }).max())", 0),
        (
            "println((0..<n).map(fn(x: Int) { x.to_f64() }).reduce(fn(a: F64, x: F64) { a + x }))",
            0,
        ),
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
  println((-9223372036854775808..=9223372036854775807).skip(9223372036854775807).skip(9223372036854775807).count())
}
",
    );
    let out = native(dir, &[]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "4000000000000000000\n3999999999999999994\n4000000000000000000\n6\n1223372036854775807\n2\n"
    );
    build(
        dir,
        include_str!("../../../tests/conformance/direct-queries-and-counts.shiki"),
    );
    assert_eq!(native(dir, &[]), reference(dir, &[]));
}

/// `Int.MIN..=Int.MAX` has more elements than any window of the loop.
#[test]
fn closed_ranges_reach_both_ends_of_int() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut src = String::from(
        "fn show(a: Int, b: Int, m: Int, n: Int) effects { Console } {
  println((a..=b).skip(m).skip(n).count())
  println((a..=b).skip(m).skip(n).collect())
  println((a..=b).skip(m).skip(0).skip(n).map(fn(x: Int) { x ^ 1 }).count())
  for (i, x) in (a..=b).skip(m).skip(n).enumerate() { println(i ^ x) }
}
fn overflows(a: Int, b: Int) -> Int { (a..=b).skip(b).count() }
fn main() effects { Console } {
  let (lo, hi) = (Int.MIN, Int.MAX)
  println((-9223372036854775808..=9223372036854775807).skip(9223372036854775807).skip(9223372036854775807).collect())
",
    );
    for args in [
        "lo, hi, hi, hi",
        "lo, hi - 1, hi, hi",
        "lo + 1, hi, hi, hi",
        "lo + 2, hi, hi, hi",
        "lo, 0, hi, 0",
        "lo, 0, 0, hi",
        "lo, lo + 3, 1, 1",
        "hi - 3, hi, 1, 1",
        "hi, lo, 1, 1",
    ] {
        writeln!(src, "  show({args})").unwrap();
    }
    for stages in [
        "take(3).skip(1)",
        "skip(0).take(3)",
        "skip(hi).take(3)",
        "skip(1).take(2).skip(1)",
        "skip(0).skip(2).zip([1, 2].iter())",
        "skip(hi).skip(hi).skip(1)",
        "skip(hi).skip(hi).skip(2)",
    ] {
        writeln!(src, "  println((lo..=hi).{stages}.collect())").unwrap();
    }
    // One element fits the count, and one more does not.
    src += "  println((lo..=hi).skip(hi).skip(2).count())\n  println(overflows(lo, hi))\n}\n";
    build(dir, &src);
    let expected = reference(dir, &[]);
    let text = String::from_utf8_lossy(&expected.stdout);
    assert!(
        text.starts_with(
            "[9223372036854775806, 9223372036854775807]\n\
             2\n[9223372036854775806, 9223372036854775807]\n2\n"
        ),
        "{expected:?}"
    );
    assert!(text.ends_with("\n9223372036854775807\n"), "{expected:?}");
    assert!(!expected.status.success(), "{expected:?}");
    assert_eq!(native(dir, &[]), expected);
}

/// A pipeline cannot show the end of a zip past `Int.MAX` elements, so this
/// runs the helper itself against its definition in wide integers.
#[test]
fn the_window_of_a_zip_is_exact() {
    let prelude = shiki_interpreter::ir::prelude::SOURCE;
    let mut src = String::new();
    for name in ["int_min", "window_step", "window_overflows", "window_zip"] {
        let start = prelude.find(&format!("fn {name}(")).unwrap();
        let text = &prelude[start..];
        let line = text.lines().next().unwrap();
        let end = if line.ends_with('}') {
            line.len()
        } else {
            text.find("\n}").unwrap() + 2
        };
        src += &text[..end];
        src.push('\n');
    }
    let ends = [i64::MIN, i64::MIN + 1, -5, -4, -1, 0, 1, 4];
    let ends: Vec<i64> = ends
        .into_iter()
        .chain([i64::MAX - 4, i64::MAX - 1, i64::MAX])
        .collect();
    let list = |f: &dyn Fn(i64) -> String| ends.iter().map(|&n| f(n)).collect::<Vec<_>>();
    let values = list(&|n| {
        if n == i64::MIN {
            "Int.MIN".into()
        } else {
            n.to_string()
        }
    })
    .join(", ");
    write!(
        src,
        "fn main() effects {{ Console }} {{
  let ends = [{values}]
  for a in ends {{ for b in ends {{ for c in ends {{ for d in ends {{ println(window_zip(a, b, c, d)) }} }} }} }}
}}
"
    )
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("p.shiki"), &src).unwrap();
    let out = reference(dir, &[]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let mut lines = text.lines();
    let len = |lo: i64, hi: i64| (i128::from(hi) - i128::from(lo)).max(0);
    for &a in &ends {
        for &b in &ends {
            for &c in &ends {
                for &d in &ends {
                    let end = i128::from(a) + len(a, b).min(len(c, d));
                    let got = lines.next().unwrap();
                    assert_eq!(got, end.to_string(), "{a}..<{b} and {c}..<{d}");
                }
            }
        }
    }
    assert_eq!(lines.next(), None);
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
        (CAPTURES, &["js", "wasm-gc"]),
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

/// Issue #759: portable subset of fused terminals (`reduce`, `try_fold`,
/// `try_for_each`, `min`, `max`, `min_by`, `max_by`, `sum`, `product`)
/// verified across Interpreter, Native Core, JIT, JS, WasmGC, and WASI.
const FUSED_TERMINALS_PORTABLE: &str = r#"
struct Tag { key: Int, id: String }

fn parse_pos(x: Int) -> Result[Int, String] {
  if x <= 0 { Err("nonpos:" + x.to_string()) } else { Ok(x * 10) }
}

fn is_neg_zero(x: F64) -> Bool {
  x == 0.0 && 1.0 / x < 0.0
}

fn try_fold_with_question(xs: Array[Int]) -> Result[Int, String] {
  xs.iter().try_fold(0, fn(acc: Int, x: Int) -> Result[Int, String] {
    let v = parse_pos(x)?
    Ok(acc + v)
  })
}

fn main() effects { Console } {
  let empty_i: Array[Int] = []
  let empty_f: Array[F64] = []
  let empty_s: Array[String] = []

  // Empty, single, and multiple elements for all 9 terminals.
  println((empty_i.iter().sum(), [7].iter().sum(), [3, -1, 4, 2].iter().sum()))
  println((empty_i.iter().product(), [7].iter().product(), [3, -2, 4].iter().product()))
  println((empty_f.iter().sum(), [2.5].iter().sum(), [1.0e16, 1.0, 1.0].iter().sum(), [1.0, 1.0, 1.0e16].iter().sum()))
  println((empty_f.iter().product(), is_neg_zero([-0.0].iter().sum()), is_neg_zero([-0.0].iter().product()), [2.0, 0.5, -3.0].iter().product()))
  println(([16777216.0f32, 1.0f32, 1.0f32].iter().sum().to_f64(), [1.0f32, 1.0f32, 16777216.0f32].iter().sum().to_f64()))
  println(([].iter().map(fn(x: Int) { x.to_f64().to_f32() }).sum().to_f64(), [].iter().map(fn(x: Int) { x.to_f64().to_f32() }).product().to_f64()))
  println(([2.0f32, 1.5f32, 3.0f32].iter().product().to_f64()))

  // reduce: empty, single (callback never called), multiple, tuple parts.
  println(empty_i.iter().reduce(fn(a: Int, b: Int) effects { Console } { println("never"); a + b }))
  println([42].iter().reduce(fn(a: Int, b: Int) effects { Console } { println("never"); a + b }))
  println([10, 3, 2].iter().reduce(fn(a: Int, b: Int) effects { Console } { println((a, b)); a - b }))
  println([0, 1, 2, 3].iter().enumerate().reduce(fn(a: (Int, Int), b: (Int, Int)) { (a.0 + b.0, a.1 * 10 + b.1) }))
  println(["a", "b", "c"].iter().reduce(fn(a: String, b: String) { a + "-" + b }))

  // try_fold & try_for_each: early exit without consuming remaining elements (including div-by-zero guards & flat_map).
  println(empty_i.iter().try_fold(9, fn(a: Int, x: Int) -> Result[Int, String] { Ok(a + x) }))
  println([1, 2, 3].iter().try_fold(0, fn(a: Int, x: Int) -> Result[Int, String] { Ok(a + x) }))
  println([4, 2, 1, 0].iter().map(fn(x: Int) { 8 / x }).try_fold(0, fn(a: Int, x: Int) -> Result[Int, String] effects { Console } {
    println("fold:" + x.to_string())
    if x == 4 { Err("hit:" + a.to_string()) } else { Ok(a + x) }
  }))
  println([4, 2, 1, 0].iter().map(fn(x: Int) { 8 / x }).try_for_each(fn(x: Int) -> Result[Unit, String] effects { Console } {
    println("each:" + x.to_string())
    if x == 4 { Err("stop") } else { Ok(()) }
  }))
  println(empty_i.iter().try_for_each(fn(x: Int) -> Result[Unit, String] { Err("never") }))
  println([1, 2, 3].iter().try_for_each(fn(x: Int) -> Result[Unit, String] effects { Console } { println("ok:" + x.to_string()); Ok(()) }))
  println([1, 2, 3, 4].iter().flat_map(fn(x: Int) { [x * 10, x * 10 + 1].iter() }).try_fold(0, fn(a: Int, v: Int) -> Result[Int, String] effects { Console } {
    println("fm:" + v.to_string())
    if v == 21 { Err("stop_fm:" + a.to_string()) } else { Ok(a + v) }
  }))
  println((try_fold_with_question([1, 2, 3]), try_fold_with_question([1, 0, 3])))

  // min / max: empty, single, multiple, strings, chars, bools, tuples, options.
  println((empty_i.iter().min(), empty_i.iter().max(), [9].iter().min(), [9].iter().max()))
  println(([3, 1, 4, 1, 5].iter().min(), [3, 1, 4, 1, 5].iter().max()))
  println((empty_s.iter().min(), ["b", "a", "c"].iter().min(), ["b", "a", "c"].iter().max()))
  println((['z', 'a', 'm'].iter().min(), ['z', 'a', 'm'].iter().max()))
  println(([true, false, true].iter().min(), [false, true, false].iter().max()))
  println(([Some(2), None, Some(1)].iter().min(), [Some(2), None, Some(1)].iter().max()))
  println(([(1, "b"), (1, "a"), (2, "a")].iter().min(), [(1, "b"), (1, "a"), (2, "a")].iter().max()))

  // NaN and -0.0 / +0.0 ordering in F64 min / max.
  let nan = 0.0 / 0.0
  let inf = 1.0 / 0.0
  println((is_neg_zero([0.0, -0.0].iter().min().unwrap()), is_neg_zero([-0.0, 0.0].iter().max().unwrap())))
  println(([nan, 1.0, -inf].iter().min(), [1.0, nan, inf].iter().max().unwrap().is_nan()))
  println(([nan, nan].iter().min().unwrap().is_nan(), [nan, nan].iter().max().unwrap().is_nan()))
  println((is_neg_zero([-0.0, 0.0].iter().min().unwrap()), is_neg_zero([0.0, -0.0].iter().max().unwrap())))

  // min_by / max_by: tie-breaking keeps earlier element, argument order is f(x, best), single never calls f.
  let tags = [Tag { key: 2, id: "first2" }, Tag { key: 1, id: "first1" }, Tag { key: 1, id: "second1" }, Tag { key: 2, id: "second2" }]
  println([tags[0]].iter().min_by(fn(a: Tag, b: Tag) effects { Console } { println("never"); a.key - b.key }))
  println(tags.iter().min_by(fn(x: Tag, best: Tag) effects { Console } { println("min:" + x.id + "," + best.id); x.key - best.key }))
  println(tags.iter().max_by(fn(x: Tag, best: Tag) effects { Console } { println("max:" + x.id + "," + best.id); x.key - best.key }))
  println([0, 1, 2, 3, 4].iter().enumerate().min_by(fn(x: (Int, Int), best: (Int, Int)) { (x.1 % 2) - (best.1 % 2) }))
  println([0, 1, 2, 3, 4].iter().enumerate().max_by(fn(x: (Int, Int), best: (Int, Int)) { (x.1 % 2) - (best.1 % 2) }))

  // Adapter chains (map / filter / take / skip / zip / filter_map / take_while / skip_while / flat_map).
  let nums = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]
  println(nums.iter().filter(fn(x: Int) { x % 2 == 1 }).map(fn(x: Int) { x * x }).take(4).sum())
  println([1, 2, 3, 4, 5, 6, 7].iter().skip(1).take_while(fn(x: Int) { x < 6 }).product())
  println(nums.iter().skip_while(fn(x: Int) { x < 3 }).filter_map(fn(x: Int) { if x % 2 == 0 { Some(x * 3) } else { None } }).min())
  println([10, 20, 30].iter().zip([3, 1, 2].iter()).map(fn(p: (Int, Int)) { p.0 + p.1 }).max())
  println([1, 2, 3].iter().flat_map(fn(x: Int) { [x, x * 2].iter() }).reduce(fn(a: Int, b: Int) { a + b }))
}
"#;

/// Issue #759: range-sourced fused terminal chains verified directly through
/// Stage 2 Core on Native Core, JIT, WasmGC, and WASI.
const FUSED_TERMINALS_RANGES: &str = r#"
fn main() effects { Console } {
  println((0..<4).enumerate().reduce(fn(a: (Int, Int), b: (Int, Int)) { (a.0 + b.0, a.1 * 10 + b.1) }))
  println((1..<5).flat_map(fn(x: Int) { (0..<x).map(fn(y: Int) { x * 10 + y }) }).try_fold(0, fn(a: Int, v: Int) -> Result[Int, String] effects { Console } {
    println("fm:" + v.to_string())
    if v == 21 { Err("stop_fm:" + a.to_string()) } else { Ok(a + v) }
  }))
  println((0..<5).enumerate().min_by(fn(x: (Int, Int), best: (Int, Int)) { (x.1 % 2) - (best.1 % 2) }))
  println((0..<5).enumerate().max_by(fn(x: (Int, Int), best: (Int, Int)) { (x.1 % 2) - (best.1 % 2) }))
  println((0..<20).filter(fn(x: Int) { x % 2 == 1 }).map(fn(x: Int) { x * x }).take(4).sum())
  println((1..<10).skip(1).take_while(fn(x: Int) { x < 6 }).product())
  println((0..<10).skip_while(fn(x: Int) { x < 3 }).filter_map(fn(x: Int) { if x % 2 == 0 { Some(x * 3) } else { None } }).min())
  println((1..<4).flat_map(fn(x: Int) { (1..=x).map(fn(y: Int) { x * y }) }).reduce(fn(a: Int, b: Int) { a + b }))
}
"#;

/// Issue #759: Native-Core-specific numeric widths (U8/I8/U16/I16/U32/I32/U64,
/// F16/BF16), custom `Ord`, `std.order.Reverse`, and `Cell` side-effect checks.
const FUSED_TERMINALS_NATIVE_EXTENDED: &str = r#"
import std.order

@derive(Eq)
struct Job { name: String, prio: Int }

impl Ord for Job {
  fn cmp(self: Self, other: Self) -> Int { other.prio.cmp(self.prio) }
}

fn main() effects { Console, State } {
  // Fixed-width integer sum & product (empty, single, multiple) + min / max.
  let u8s: Array[U8] = [10, 20, 30]
  let u8e: Array[U8] = []
  let i8s: Array[I8] = [-10, 5, 2]
  let i8e: Array[I8] = []
  let u16s: Array[U16] = [100, 200, 3]
  let i16s: Array[I16] = [-20, 10, -2]
  let u32s: Array[U32] = [1000, 2000, 3]
  let i32s: Array[I32] = [-100, 50, -2]
  let u64s: Array[U64] = [9223372036854775808u64, 5u64, 10u64]
  let u64e: Array[U64] = []
  println((u8e.iter().sum(), u8e.iter().product(), u8s.iter().sum(), [2u8, 3u8, 4u8].iter().product()))
  println((i8e.iter().sum(), i8e.iter().product(), i8s.iter().sum(), i8s.iter().product()))
  println((u16s.iter().sum(), [10u16, 20u16, 3u16].iter().product(), i16s.iter().sum(), i16s.iter().product()))
  println((u32s.iter().sum(), [100u32, 200u32, 3u32].iter().product(), i32s.iter().sum(), i32s.iter().product()))
  println((u64e.iter().sum(), u64e.iter().product(), u64s.iter().sum(), [2u64, 3u64, 7u64].iter().product()))
  println((u8s.iter().min(), u8s.iter().max(), i8s.iter().min(), i8s.iter().max()))
  println((u64s.iter().min(), u64s.iter().max()))

  // Narrow floats F16 & BF16 sum, product, min, max.
  let f16s = [0.1.to_f16(), 0.2.to_f16(), 0.3.to_f16()]
  let bf16s = [0.1.to_bf16(), 0.2.to_bf16(), 0.3.to_bf16()]
  let f16e: Array[F16] = []
  let bf16e: Array[BF16] = []
  println((f16e.iter().sum(), f16e.iter().product(), f16s.iter().sum(), [2.0.to_f16(), 1.5.to_f16()].iter().product()))
  println((bf16e.iter().sum(), bf16e.iter().product(), bf16s.iter().sum(), [2.0.to_bf16(), 1.5.to_bf16()].iter().product()))
  println((f16s.iter().min(), f16s.iter().max(), bf16s.iter().min(), bf16s.iter().max()))

  // Bit-exact signed-zero checks for F64 sum, product, min, max.
  println(([-0.0].iter().sum().to_bits(), [-0.0].iter().product().to_bits()))
  println(([0.0, -0.0].iter().min().unwrap().to_bits(), [-0.0, 0.0].iter().max().unwrap().to_bits()))

  // Custom Ord (tie-breaking keeps earlier) and std.order.Reverse.
  let jobs = [Job { name: "a", prio: 1 }, Job { name: "b", prio: 3 }, Job { name: "c", prio: 3 }, Job { name: "d", prio: 1 }]
  println((jobs.iter().min().unwrap().name, jobs.iter().max().unwrap().name))
  println(([3, 1, 2].iter().map(fn(x: Int) { order.Reverse(x) }).min().unwrap().value(), [3, 1, 2].iter().map(fn(x: Int) { order.Reverse(x) }).max().unwrap().value()))

  // Side-effect counter + div-by-zero guard proving unconsumed elements after Err are never touched.
  let seen = Cell.new(0)
  let r1 = [10, 20, 0, 40].iter().map(fn(x: Int) { 100 / x }).try_fold(0, fn(acc: Int, x: Int) -> Result[Int, String] effects { State } {
    seen.set(seen.get() + 1)
    if x == 5 { Err("early") } else { Ok(acc + x) }
  })
  println((r1, seen.get()))
  seen.set(0)
  let r2 = [10, 20, 25, 0].iter().map(fn(x: Int) { 100 / x }).try_for_each(fn(x: Int) -> Result[Unit, String] effects { State } {
    seen.set(seen.get() + 1)
    if x == 4 { Err("stop4") } else { Ok(()) }
  })
  println((r2, seen.get()))
}
"#;

#[test]
fn fused_terminals_match_the_interpreter_across_backends() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    // 1. Portable suite across Interpreter, Native Core, JIT, JS, WasmGC, and WASI.
    build(dir, FUSED_TERMINALS_PORTABLE);
    let expected = reference(dir, &[]);
    assert!(expected.status.success(), "{expected:?}");
    let out = native(dir, &[]);
    assert_eq!(out, expected, "native core mismatch");
    allocations(dir, &[]);

    for target in ["jit", "js", "wasm-gc"] {
        let trace = dir.join(format!("trace-{target}.json"));
        let _ = fs::remove_file(&trace);
        let out = shiki(dir)
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args(["run", "p.shiki", "--target", target, "--pipeline", "core"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{target}: {out:?}");
        assert_direct_stage2_core(&trace, target);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&expected.stdout),
            "{target}"
        );
    }

    // WASI build validation (+ direct Stage 2 Core trace, and execution if wasmtime CLI is available).
    let wasi_trace = dir.join("trace-wasm.json");
    let _ = fs::remove_file(&wasi_trace);
    let wasi_build = shiki(dir)
        .env("SHIKI_PIPELINE_TRACE", &wasi_trace)
        .args([
            "build",
            "p.shiki",
            "--target",
            "wasm",
            "--pipeline",
            "core",
            "-o",
            "p.wasm",
        ])
        .output()
        .unwrap();
    assert!(wasi_build.status.success(), "wasi build: {wasi_build:?}");
    assert_direct_stage2_core(&wasi_trace, "wasm");
    assert!(fs::read(dir.join("p.wasm")).unwrap().starts_with(b"\0asm"));
    if Command::new("wasmtime").arg("--version").output().is_ok() {
        let wasi_run = Command::new("wasmtime")
            .current_dir(dir)
            .args([
                "run",
                "-W",
                "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608",
                "p.wasm",
            ])
            .output()
            .unwrap();
        assert!(wasi_run.status.success(), "wasi run: {wasi_run:?}");
        assert_eq!(
            String::from_utf8_lossy(&wasi_run.stdout),
            String::from_utf8_lossy(&expected.stdout),
            "wasi"
        );
    }

    // 2. Range-sourced pipelines across Native Core, JIT, WasmGC, and WASI (direct Stage 2 Core).
    build(dir, FUSED_TERMINALS_RANGES);
    let expected_ranges = reference(dir, &[]);
    assert!(expected_ranges.status.success(), "{expected_ranges:?}");
    assert_eq!(native(dir, &[]), expected_ranges, "native ranges mismatch");
    allocations(dir, &[]);
    for target in ["jit", "wasm-gc"] {
        let trace = dir.join(format!("trace-ranges-{target}.json"));
        let _ = fs::remove_file(&trace);
        let out = shiki(dir)
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args(["run", "p.shiki", "--target", target, "--pipeline", "core"])
            .output()
            .unwrap();
        assert!(out.status.success(), "ranges {target}: {out:?}");
        assert_direct_stage2_core(&trace, &format!("ranges {target}"));
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&expected_ranges.stdout),
            "ranges {target}"
        );
    }
    let wasi_ranges_trace = dir.join("trace-ranges-wasm.json");
    let _ = fs::remove_file(&wasi_ranges_trace);
    let wasi_ranges = shiki(dir)
        .env("SHIKI_PIPELINE_TRACE", &wasi_ranges_trace)
        .args([
            "build",
            "p.shiki",
            "--target",
            "wasm",
            "--pipeline",
            "core",
            "-o",
            "ranges.wasm",
        ])
        .output()
        .unwrap();
    assert!(wasi_ranges.status.success(), "wasi ranges: {wasi_ranges:?}");
    assert_direct_stage2_core(&wasi_ranges_trace, "ranges wasm");

    // 3. Native-extended suite (fixed widths, U64, F16/BF16, custom Ord, Reverse, State cells).
    build(dir, FUSED_TERMINALS_NATIVE_EXTENDED);
    let expected_ext = reference(dir, &[]);
    assert!(expected_ext.status.success(), "{expected_ext:?}");
    assert_eq!(native(dir, &[]), expected_ext, "native extended mismatch");
    allocations(dir, &[]);
}

#[test]
fn fused_terminal_traps_and_overflows_match_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = r#"
fn run_case(which: Int) effects { Console } {
  defer { println("cleanup:" + which.to_string()) }
  let u8_max: U8 = 255
  let i8_min: I8 = -128
  let u16_max: U16 = 65535
  let i16_max: I16 = 32767
  let u32_max: U32 = 4294967295
  let i32_min: I32 = -2147483648
  let u64_max: U64 = 18446744073709551615u64
  match which {
    0 => println([Int.MAX, 1].iter().sum()),
    1 => println([Int.MIN, -1].iter().sum()),
    2 => println([Int.MAX, 2, 0].iter().product()),
    3 => println([Int.MIN, -1].iter().product()),
    4 => println([u8_max, 1u8].iter().sum()),
    5 => println([20u8, 20u8].iter().product()),
    6 => println([i8_min, -1i8].iter().sum()),
    7 => println([i8_min, -1i8].iter().product()),
    8 => println([u16_max, 1u16].iter().sum()),
    9 => println([i16_max, 2i16].iter().product()),
    10 => println([u32_max, 1u32].iter().sum()),
    11 => println([u32_max, u32_max].iter().product()),
    12 => println([i32_min, -1i32].iter().sum()),
    13 => println([i32_min, -1i32].iter().product()),
    14 => println([u64_max, 1u64].iter().sum()),
    15 => println([u64_max, 2u64].iter().product()),
    16 => println([Int.MAX, 1, 2].iter().reduce(fn(a: Int, x: Int) effects { Console } { println("red:" + x.to_string()); a + x })),
    17 => println([1, 0, 2].iter().map(fn(x: Int) { 10 / x }).min()),
    18 => println([1, 2, 0].iter().try_fold(0, fn(a: Int, x: Int) -> Result[Int, String] effects { Console } { println("tf:" + x.to_string()); Ok(a + 10 / x) })),
    19 => println([1, 2, 0].iter().try_for_each(fn(x: Int) -> Result[Unit, String] effects { Console } { println("tfe:" + x.to_string()); let _ = 10 / x; Ok(()) })),
    _ => println("unknown"),
  }
}

async fn main() -> Result[Unit, String] effects { Async, Console, Environment } {
  let args = await Cli.args()?
  run_case(args[0].to_int().unwrap())
  Ok(())
}
"#;
    build(dir, src);
    for case in 0..20 {
        let arg = case.to_string();
        let expected = reference(dir, &[&arg]);
        let got = native(dir, &[&arg]);
        assert!(!expected.status.success(), "case {case} should trap");
        assert_eq!(got, expected, "trap mismatch on case {case}");
        if case <= 16 {
            let err = String::from_utf8_lossy(&got.stderr);
            assert!(
                err.contains("\"code\":\"SHK-R001\""),
                "case {case} expected SHK-R001: {err}"
            );
        }
    }
}

#[test]
fn fused_terminals_lower_without_wgiter_and_non_fusable_cases_fall_back() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    // 1. Direct Core IR check: all 9 fused terminals lower with zero WgIter/iter_* calls.
    let fused_src = r#"
fn main() effects { Console } {
  let xs = [3, 1, 4, 1, 5]
  println(xs.iter().map(fn(x: Int) { x + 1 }).filter(fn(x: Int) { x > 2 }).sum())
  println(xs.iter().take(3).product())
  println(xs.iter().min())
  println(xs.iter().max())
  println(xs.iter().reduce(fn(a: Int, b: Int) { a + b }))
  println(xs.iter().min_by(fn(a: Int, b: Int) { a - b }))
  println(xs.iter().max_by(fn(a: Int, b: Int) { a - b }))
  println(xs.iter().flat_map(fn(x: Int) { 0..<x }).try_fold(0, fn(a: Int, x: Int) -> Result[Int, String] { if x == 3 { Err("e") } else { Ok(a + x) } }))
  println(xs.iter().try_for_each(fn(x: Int) -> Result[Unit, String] { if x == 4 { Err("e") } else { Ok(()) } }))
}
"#;
    let mut cmd = Command::new(stage());
    cmd.args(["lower", "--features", "native"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    use std::io::Write as _;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(fused_src.as_bytes())
        .unwrap();
    let lowered = child.wait_with_output().unwrap();
    assert!(
        lowered.status.success(),
        "lower failed: {}",
        String::from_utf8_lossy(&lowered.stderr)
    );
    let ir = String::from_utf8(lowered.stdout).unwrap();
    for forbidden in [
        "array_iter",
        "iter_pull",
        "iter_sum",
        "iter_product",
        "iter_min",
        "iter_max",
        "iter_reduce",
        "iter_try_fold",
        "iter_try_for_each",
        "iter_min_by",
        "iter_max_by",
    ] {
        assert!(
            !ir.contains(forbidden),
            "fused IR unexpectedly referenced {forbidden}:\n{ir}"
        );
    }
    // Check that no function body constructs a WgIter ADT value.
    let wg_iter_adt = ir
        .lines()
        .find(|line| line.contains("\"<prelude>::WgIter\""))
        .and_then(|line| line.split_whitespace().nth(1));
    if let (Some(adt), Some(bodies)) = (wg_iter_adt, ir.find("\nfn ")) {
        let needle = format!(": {adt}[");
        assert!(
            !ir[bodies..].contains(&needle),
            "fused IR unexpectedly constructed {needle}:\n{ir}"
        );
    }

    // 2. Non-fusable cases: WgIter across function boundary, stored WgIter, scan/rev/chain, and await.
    let fallback_src = r#"
fn consume_iter(it: Iterator[Int]) -> (Int, Int, Option[Int], Option[Int], Option[Int]) {
  (
    it.sum(),
    it.product(),
    it.min(),
    it.max(),
    it.reduce(fn(a: Int, b: Int) { a + b }),
  )
}

fn consume_try(it: Iterator[Int]) -> (Result[Int, String], Result[Unit, String]) {
  (
    it.try_fold(0, fn(a: Int, x: Int) -> Result[Int, String] { if x == 3 { Err("three") } else { Ok(a + x) } }),
    it.try_for_each(fn(x: Int) -> Result[Unit, String] { if x == 3 { Err("three") } else { Ok(()) } }),
  )
}

async fn async_seed() -> Int effects { Async, Clock } {
  await Task.sleep(1)
  10
}

async fn with_await(xs: Array[Int]) -> Int effects { Async, Clock } {
  let a = xs.iter().try_fold(await async_seed(), fn(acc: Int, x: Int) -> Result[Int, String] {
    Ok(acc + x)
  }).unwrap()
  let b = (0..<(await async_seed())).sum()
  a + b
}

async fn main() effects { Async, Clock, Console } {
  let it = [1, 2, 3, 4].iter().map(fn(x: Int) { x })
  println(consume_iter(it))
  println(consume_try(it))
  println([1, 2, 3].iter().scan(0, fn(a: Int, x: Int) { a + x }).sum())
  println([1, 2, 3].iter().rev().reduce(fn(a: Int, x: Int) { a * 10 + x }))
  println([1, 2].iter().chain([3, 4].iter()).max())
  println(await with_await([2, 3, 5]))
}
"#;
    build(dir, fallback_src);
    let expected = reference(dir, &[]);
    assert!(expected.status.success(), "{expected:?}");
    assert_eq!(native(dir, &[]), expected, "fallback execution mismatch");

    // Verify Core IR for `consume_iter` actually uses WgIter prelude fallback.
    let fallback_ir_src = r#"
fn consume_iter(it: Iterator[Int]) -> Int { it.sum() }
fn main() effects { Console } { println(consume_iter([1, 2, 3].iter())) }
"#;
    let mut child = Command::new(stage())
        .args(["lower", "--features", "native"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(fallback_ir_src.as_bytes())
        .unwrap();
    let fallback_ir = child.wait_with_output().unwrap();
    assert!(
        fallback_ir.status.success(),
        "{}",
        String::from_utf8_lossy(&fallback_ir.stderr)
    );
    let fallback_ir_text = String::from_utf8(fallback_ir.stdout).unwrap();
    assert!(
        fallback_ir_text.contains("iter_sum_int") || fallback_ir_text.contains("iter_pull"),
        "expected WgIter prelude fallback for cross-boundary iterator:\n{fallback_ir_text}"
    );
}

/// Issue #759 (Round 1 P1): intermediate composite accumulators in `reduce` /
/// `min_by` / `max_by` must not add +1 value depth by wrapping intermediates in
/// `Some(...)`. A 3-element reduction where callback #1 returns a depth-100,000
/// value and callback #2 returns a shallow value must succeed, while a final
/// result of depth 100,000 must still trap with `SHK-R005` on final `Some(...)`.
#[test]
fn unbounded_depth_reduction_does_not_trap_prematurely() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = r#"
struct Node { next: Option[Node] }

fn build_chain(nodes: Int) -> Node {
  let mut node = Node { next: None }
  let mut i = 1
  while i < nodes {
    node = Node { next: Some(node) }
    i += 1
  }
  node
}

fn is_leaf(n: Node) -> Bool {
  match n.next {
    None => true,
    Some(_) => false,
  }
}

async fn main() -> Result[Unit, String] effects { Async, Console, Environment } {
  let args = await Cli.args()?
  let mode = args[0].to_int().unwrap()
  let leaf = Node { next: None }
  if mode == 0 {
    // 3-element reduction: callback #1 produces depth 100,000 (50,000 nodes),
    // callback #2 inspects it and produces a shallow leaf. Must succeed.
    let out = [leaf, leaf, leaf].iter().reduce(fn(acc: Node, x: Node) -> Node {
      if is_leaf(acc) { build_chain(50000) } else { x }
    })
    println(match out { Some(n) => is_leaf(n), None => false })
  } else {
    // 2-element reduction: final result is depth 100,000, so final `Some(...)`
    // reaches depth 100,001 and must trap with SHK-R005.
    let out = [leaf, leaf].iter().reduce(fn(acc: Node, x: Node) -> Node {
      if is_leaf(acc) { build_chain(50000) } else { x }
    })
    println(out.is_some())
  }
  Ok(())
}
"#;
    build(dir, src);

    // Mode 0: depth-100,000 intermediate -> shallow final must succeed identically.
    let expected_ok = reference(dir, &["0"]);
    assert!(expected_ok.status.success(), "{expected_ok:?}");
    assert_eq!(String::from_utf8_lossy(&expected_ok.stdout), "true\n");
    assert_eq!(native(dir, &["0"]), expected_ok);
    allocations(dir, &["0"]);

    // Mode 1: depth-100,000 final wrapped in `Some` must trap with SHK-R005.
    let expected_trap = reference(dir, &["1"]);
    assert!(!expected_trap.status.success(), "{expected_trap:?}");
    let got_trap = native(dir, &["1"]);
    assert!(!got_trap.status.success(), "{got_trap:?}");
    let err = String::from_utf8_lossy(&got_trap.stderr);
    assert!(err.contains("\"code\":\"SHK-R005\""), "{err}");
    assert!(String::from_utf8_lossy(&expected_trap.stderr).contains("\"code\":\"SHK-R005\""));
}

/// Issue #759 (Round 1 P2): exercise the `table.fixed` WasmGC/WASI fixed-width
/// `sum` / `product` lowering path on both normal values and `SHK-R001`
/// overflows across `U8`, `I8`, `U16`, `I16`, `U32`, `I32`, and `U64`.
#[test]
fn wasm_fixed_width_sum_and_product_overflows_match_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    // 1. Non-overflowing fixed-width sum & product parity on WasmGC & WASI build.
    let ok_src = r#"
fn main() effects { Console } {
  let u8e: Array[U8] = []
  let i8e: Array[I8] = []
  let u64e: Array[U64] = []
  println((u8e.iter().sum(), u8e.iter().product(), [10u8, 20u8, 30u8].iter().sum(), [2u8, 3u8, 4u8].iter().product()))
  println((i8e.iter().sum(), i8e.iter().product(), [-10i8, 5i8, 2i8].iter().sum(), [-10i8, 5i8, 2i8].iter().product()))
  println(([100u16, 200u16, 3u16].iter().sum(), [10u16, 20u16, 3u16].iter().product()))
  println(([-20i16, 10i16, -2i16].iter().sum(), [-20i16, 10i16, -2i16].iter().product()))
  println(([1000u32, 2000u32, 3u32].iter().sum(), [100u32, 200u32, 3u32].iter().product()))
  println(([-100i32, 50i32, -2i32].iter().sum(), [-100i32, 50i32, -2i32].iter().product()))
  println((u64e.iter().sum(), u64e.iter().product(), [9223372036854775808u64, 5u64, 10u64].iter().sum(), [2u64, 3u64, 7u64].iter().product()))
}
"#;
    fs::write(dir.join("p.shiki"), ok_src).unwrap();
    let expected = reference(dir, &[]);
    assert!(expected.status.success(), "{expected:?}");

    let gc_trace = dir.join("trace-gc-ok.json");
    let _ = fs::remove_file(&gc_trace);
    let gc_out = shiki(dir)
        .env("SHIKI_PIPELINE_TRACE", &gc_trace)
        .args([
            "run",
            "p.shiki",
            "--target",
            "wasm-gc",
            "--pipeline",
            "core",
        ])
        .output()
        .unwrap();
    assert!(gc_out.status.success(), "wasm-gc fixed ok: {gc_out:?}");
    assert_direct_stage2_core(&gc_trace, "wasm-gc fixed ok");
    assert_eq!(
        String::from_utf8_lossy(&gc_out.stdout),
        String::from_utf8_lossy(&expected.stdout)
    );

    let wasi_trace = dir.join("trace-wasi-ok.json");
    let _ = fs::remove_file(&wasi_trace);
    let wasi_build = shiki(dir)
        .env("SHIKI_PIPELINE_TRACE", &wasi_trace)
        .args([
            "build",
            "p.shiki",
            "--target",
            "wasm",
            "--pipeline",
            "core",
            "-o",
            "fixed.wasm",
        ])
        .output()
        .unwrap();
    assert!(wasi_build.status.success(), "wasi fixed ok: {wasi_build:?}");
    assert_direct_stage2_core(&wasi_trace, "wasi fixed ok");

    // 2. Fixed-width overflow traps (SHK-R001) on WasmGC across U8/I8/U16/I16/U32/I32/U64.
    let overflow_cases = [
        "[255u8, 1u8].iter().sum()",
        "[20u8, 20u8].iter().product()",
        "[-128i8, -1i8].iter().sum()",
        "[-128i8, -1i8].iter().product()",
        "[65535u16, 1u16].iter().sum()",
        "[32767i16, 2i16].iter().product()",
        "[4294967295u32, 1u32].iter().sum()",
        "[4294967295u32, 4294967295u32].iter().product()",
        "[-2147483648i32, -1i32].iter().sum()",
        "[-2147483648i32, -1i32].iter().product()",
        "[18446744073709551615u64, 1u64].iter().sum()",
        "[18446744073709551615u64, 2u64].iter().product()",
    ];
    for (idx, expr) in overflow_cases.iter().enumerate() {
        let src = format!("fn main() effects {{ Console }} {{ println({expr}) }}\n");
        fs::write(dir.join("p.shiki"), &src).unwrap();
        let ref_out = reference(dir, &[]);
        assert!(!ref_out.status.success(), "case {idx} should trap: {expr}");
        let trace = dir.join(format!("trace-gc-ovf-{idx}.json"));
        let _ = fs::remove_file(&trace);
        let gc_out = shiki(dir)
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .args([
                "run",
                "p.shiki",
                "--target",
                "wasm-gc",
                "--pipeline",
                "core",
                "--format=json",
            ])
            .output()
            .unwrap();
        assert_direct_stage2_core(&trace, &format!("wasm-gc overflow {idx}"));
        assert!(
            !gc_out.status.success(),
            "wasm-gc case {idx} did not trap: {expr}"
        );
        let err = String::from_utf8_lossy(&gc_out.stderr);
        assert!(
            err.contains("SHK-R001") && err.contains("integer overflow"),
            "wasm-gc case {idx} ({expr}) unexpected stderr: {err}"
        );
    }
}

/// Issue #759 (Round 1 P2): composite heap-allocated `try_fold` accumulator
/// across nested `flat_map` with callback-local `defer`/`errdefer`, verifying
/// exact output parity and zero leaked allocations on both `Ok` and `Err`.
#[test]
fn composite_try_fold_cleanups_and_allocations_balance_on_ok_and_err() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = r#"
struct Acc { items: Array[String], label: String }

fn step(acc: Acc, tag: String, fail_on: String) -> Result[Acc, String] effects { Console } {
  defer { println("defer:" + tag) }
  errdefer { println("errdefer:" + tag) }
  if tag == fail_on {
    return Err("failed_at:" + tag + ":" + acc.label)
  }
  Ok(Acc { items: acc.items.push(tag), label: acc.label + "/" + tag })
}

fn run_nested(fail_on: String) -> Result[Acc, String] effects { Console } {
  let init = Acc { items: ["start"], label: "root" }
  (1..=3).flat_map(fn(x: Int) {
    (0..<x).map(fn(y: Int) { x.to_string() + "-" + y.to_string() })
  }).try_fold(init, fn(acc: Acc, tag: String) -> Result[Acc, String] effects { Console } {
    step(acc, tag, fail_on)
  })
}

fn run_inlined(fail_on: String) -> Result[Acc, String] effects { Console } {
  let init = Acc { items: ["init"], label: "inline" }
  (1..=3).flat_map(fn(x: Int) {
    (0..<x).map(fn(y: Int) { x.to_string() + ":" + y.to_string() })
  }).try_fold(init, fn(acc: Acc, tag: String) -> Result[Acc, String] effects { Console } {
    defer { println("inlined-defer:" + tag) }
    if tag == fail_on {
      Err("inline_fail:" + tag + ":" + acc.label)
    } else {
      Ok(Acc { items: acc.items.push(tag), label: acc.label + "/" + tag })
    }
  })
}

fn main() effects { Console } {
  // Normal Ok completion across all nested flat_map elements.
  println(run_nested("never"))
  // Early Err exit in the middle of nested flat_map (remaining inner & outer elements untouched).
  println(run_nested("2-1"))
  // Immediate Err exit on the very first element.
  println(run_nested("1-0"))
  // Inlined try_fold closure with callback-local defer on Ok and early Err.
  println(run_inlined("never"))
  println(run_inlined("2:1"))
}
"#;
    build(dir, src);
    let expected = reference(dir, &[]);
    assert!(expected.status.success(), "{expected:?}");
    assert_eq!(native(dir, &[]), expected);
    // Proves alloc_count == free_count (zero leaks on both Ok and Err exits).
    allocations(dir, &[]);
}

#[test]
fn generator_and_array_flat_map_fusion() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for name in [
        "control", "demand", "reuse", "defers", "cleanup", "inner", "fault", "trap", "stress",
    ] {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/iterator_fusion")
            .join(format!("{name}.shiki"));
        let src = fs::read_to_string(fixture).unwrap();
        build(dir, &src);
        let expected = reference(dir, &[]);
        assert_eq!(
            expected.status.success(),
            !matches!(name, "trap" | "cleanup" | "inner" | "fault"),
            "{name}: {expected:?}"
        );
        assert_eq!(native(dir, &[]), expected, "{name}");
        let count = allocations(dir, &[]);
        if name == "stress" {
            // Only the data array, no per-yield frames or per-input pairs.
            assert!(count <= 2, "{count} allocations");
        }
        let js = shiki(dir)
            .args(["run", "p.shiki", "--target", "js", "--format=json"])
            .output()
            .unwrap();
        assert_eq!(
            js.status.success(),
            expected.status.success(),
            "{name}: {js:?}"
        );
        assert_eq!(js.stdout, expected.stdout, "{name}");
        if !js.status.success() {
            let code = if matches!(name, "cleanup" | "inner") {
                "SHK-R003"
            } else {
                "SHK-R002"
            };
            assert!(
                String::from_utf8_lossy(&js.stderr).contains(code),
                "{name}: {js:?}"
            );
        }
    }
}

#[test]
fn fused_cleanup_ownership_and_nested_size() {
    for &(name, source) in fusion::FAILURES
        .iter()
        .chain(fusion::NESTED)
        .chain(&[("collision", fusion::MAIN)])
    {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        if name == "collision" {
            fs::write(dir.join("gen.shiki"), fusion::GEN).unwrap();
        }
        build(dir, source);
        let expected = reference(dir, &[]);
        assert_eq!(
            expected.status.success(),
            matches!(name, "abandon" | "nested" | "literals"),
            "{name}: {expected:?}"
        );
        assert_eq!(native(dir, &[]), expected, "{name}");
        let count = allocations(dir, &[]);
        if name == "nested" {
            assert_eq!(count, 0, "shared yields must not allocate frames");
        }
    }
}

#[test]
fn nested_fusion_has_bounded_core() {
    use std::io::Write as _;
    use std::process::Stdio;
    for &(name, src) in fusion::NESTED {
        let mut child = Command::new(stage())
            .args(["lower", "--features", "native"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(src.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success() && out.stdout.starts_with(b"shiki-core "),
            "{name}: {out:?}"
        );
        assert!(
            out.stdout.len() < 100_000,
            "{name}: {} bytes of Core",
            out.stdout.len()
        );
    }
}

/// Issues #1117, #1118 and #1119: `unique`, `BinaryHeap` and iterators that
/// do not fuse run as C kernels or without a closure per element. The values,
/// their order, the calls of the callbacks and the trap at the end stay those
/// of the interpreter.
fn sequence_fixture(name: &str, args: &[&str], success: bool) {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sequences");
    let src = fs::read_to_string(fixtures.join(name)).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    build(dir, &src);
    let expected = reference(dir, args);
    assert_eq!(expected.status.success(), success, "{expected:?}");
    assert_eq!(native(dir, args), expected, "{name}");
    if success {
        allocations(dir, args);
    }
}

#[test]
fn unique_and_permutations_match_the_interpreter() {
    sequence_fixture("unique.shiki", &[], true);
}

#[test]
fn heaps_match_the_interpreter() {
    sequence_fixture("heap.shiki", &[], true);
}

#[test]
fn keyed_heaps_captured_by_grad_match_the_interpreter() {
    sequence_fixture("keyed_heap_ad.shiki", &[], true);
}

#[test]
fn keyed_heaps_match_the_interpreter_on_native_js_and_wasm_gc() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    build(dir, include_str!("fixtures/sequences/keyed_heap.shiki"));
    let expected = reference(dir, &[]);
    assert!(expected.status.success(), "{expected:?}");
    assert_eq!(native(dir, &[]), expected);
    allocations(dir, &[]);
    for target in ["js", "wasm-gc"] {
        let out = shiki(dir)
            .args(["run", "p.shiki", "--target", target])
            .output()
            .unwrap();
        assert!(out.status.success(), "{target}: {out:?}");
        assert_eq!(out.stdout, expected.stdout, "{target}");
    }
}

#[test]
fn keyed_heap_edits_match_the_interpreter() {
    sequence_fixture("keyed_heap_edits.shiki", &[], true);
    sequence_fixture("keyed_heap_generic.shiki", &[], true);
}

#[test]
fn traps_around_keyed_heaps_match_the_interpreter() {
    for place in ["push", "unwrap", "item", "cell"] {
        sequence_fixture("keyed_heap_traps.shiki", &[place], false);
    }
}

#[test]
fn iterators_across_functions_match_the_interpreter() {
    sequence_fixture("iterator.shiki", &[], false);
}

#[test]
fn iterator_bounds_and_directions_match_the_interpreter() {
    sequence_fixture("bounds.shiki", &[], false);
}

/// The largest depth that still fits, and one more.
#[test]
fn a_heap_forgets_the_depth_of_a_popped_item() {
    sequence_fixture("heap_depth.shiki", &["99993", "0"], true);
    for shape in ["0", "1", "2", "3"] {
        sequence_fixture("heap_depth.shiki", &["99994", shape], false);
    }
}

/// Issues #1117, #1118 and #1119: the work for one more element is small and
/// does not grow with the number of elements.
#[test]
fn sequences_do_constant_work_per_element() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let names = [
        "distinct",
        "keyed",
        "shuffled",
        "pairs",
        "ints",
        "stages",
        "priorities",
    ];
    let src = r#"
fn total(it: Iterator[Int]) -> Int { it.fold(0, fn(a: Int, b: Int) { a + b }) }
fn numbers(n: Int) -> Array[Int] { (0..<n).map(fn(i: Int) { (i * 7919) % 100003 }).collect() }
fn distinct(n: Int) effects { Console } { println(numbers(n).unique().len()) }
fn keyed(n: Int) effects { Console } {
  println(numbers(n).unique_by_key(fn(x: Int) { x + 1 }).len())
}
fn shuffled(n: Int) effects { Console } {
  let xs = numbers(n)
  println(xs.is_permutation_of(xs.reverse()))
}
fn priorities(n: Int) effects { Console } {
  let mut h = BinaryHeap.min_by_key(fn(p: (Int, Int)) { p.1 })
  for x in numbers(n) { h = h.push((x, x % 97)) }
  let mut acc = 0
  while let Some((x, rest)) = h.pop() {
    acc = (acc * 31 + x.0) % 1000003
    h = rest
  }
  println(acc)
}
fn pairs(n: Int) effects { Console } {
  let mut h: BinaryHeap[(Int, Int)] = BinaryHeap.min()
  for x in numbers(n) { h = h.push((x % 97, x)) }
  let mut acc = 0
  while let Some((x, rest)) = h.pop() {
    acc = (acc * 31 + x.1) % 1000003
    h = rest
  }
  println(acc)
}
fn ints(n: Int) effects { Console } {
  let mut h: BinaryHeap[Int] = BinaryHeap.max()
  for x in numbers(n) { h = h.push(x) }
  let mut acc = 0
  while let Some((x, rest)) = h.pop() {
    acc = (acc * 31 + x) % 1000003
    h = rest
  }
  println(acc)
}
fn stages(n: Int) effects { Console } {
  let xs = numbers(n)
  println(total(xs.iter().filter(fn(x: Int) { x % 2 == 0 }).map(fn(x: Int) { x * 3 + 1 })))
}
"#;
    build(dir, &format!("{src}{}", dispatch(&names.map(String::from))));
    // Function frames and allocations of `n` elements.
    let work = |name: &str, n: usize| -> [u64; 2] {
        let out = Command::new(dir.join("p.exe"))
            .current_dir(dir)
            .args([name, &n.to_string()])
            .env("SHIKI_NATIVE_COUNTS", "full")
            .output()
            .unwrap();
        assert!(out.status.success(), "{name}: {out:?}");
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        ["frame_count=", "alloc_count="].map(|key| {
            let rest = text.split_once(key).unwrap_or_else(|| panic!("{text}")).1;
            rest.split_whitespace().next().unwrap().parse().unwrap()
        })
    };
    for (name, frames, allocs) in [
        ("distinct", 2, 1),
        ("keyed", 3, 1),
        ("shuffled", 2, 1),
        ("pairs", 8, 8),
        ("priorities", 8, 8),
        ("ints", 8, 6),
        ("stages", 5, 4),
    ] {
        let (small, large) = (work(name, 1000), work(name, 9000));
        println!("{name} {small:?} {large:?}");
        assert!(
            large[0] <= small[0] + frames * 8000,
            "{name}: {small:?} {large:?} frames"
        );
        assert!(
            large[1] <= small[1] + allocs * 8000,
            "{name}: {small:?} {large:?} allocations"
        );
    }
}
