//! ADR 0359: the practical library additions, interpolation widths with
//! precisions and thousands separators, and the `for (k, v) in m` hint give
//! the same result on every target and in both checkers.
#![cfg(not(target_family = "wasm"))]
#[cfg(not(shiki_embedded_stage2))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

struct Cli {
    dir: tempfile::TempDir,
}

impl Cli {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(not(shiki_embedded_stage2))]
        stage1::build(&dir.path().join("stage.exe"));
        Self { dir }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(self.dir.path())
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_PIPELINE_TRACE")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .args(args);
        #[cfg(not(shiki_embedded_stage2))]
        cmd.env("SHIKI_STAGE2_BIN", self.dir.path().join("stage.exe"));
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Like `run`, but fail a command that does not end in time.
    fn finish(&self, args: &[&str]) -> Output {
        let mut child = self
            .command(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(60) {
                let _ = child.kill();
                panic!("{args:?} does not end");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        child.wait_with_output().unwrap()
    }

    fn source(&self, text: &str) {
        fs::write(self.dir.path().join("main.shiki"), text).unwrap();
    }

    /// Run `body` in `main` on every target. `items` holds declarations.
    fn agree(&self, items: &str, body: &str, expected: &str) {
        self.source(&format!(
            "{items}\nfn main() effects {{ Console }} {{\n{body}\n}}\n"
        ));
        assert_eq!(text(self.run(&["run", "main.shiki"])), expected);
        for target in ["native", "js", "wasm-gc"] {
            let out = self.run(&["run", "main.shiki", "--target", target]);
            assert_eq!(text(out), expected, "{target}");
        }
        // The Stage 2 compiler itself accepts the program for Core, without
        // the driver's fallback to the older native backend. A program with
        // a queue always takes that fallback, whose queue does not copy the
        // rest when it removes the first item.
        #[cfg(not(shiki_embedded_stage2))]
        if !body.contains("Deque") {
            let exe = self.dir.path().join("core.exe");
            let out = Command::new(self.dir.path().join("stage.exe"))
                .current_dir(self.dir.path())
                .args(["build", "main.shiki", "--target", "native", "-o"])
                .arg(&exe)
                .output()
                .unwrap();
            text(out);
            assert_eq!(text(Command::new(&exe).output().unwrap()), expected, "core");
        }
        let wasmtime = Command::new("wasmtime").arg("--version").output().is_ok();
        assert!(
            wasmtime || std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "missing Wasmtime"
        );
        if wasmtime {
            let out = self
                .command(&["run", "main.shiki", "--target", "wasip2"])
                .env("RUSTC", "/nonexistent/rustc")
                .env("CARGO", "/nonexistent/cargo")
                .output()
                .unwrap();
            assert_eq!(text(out), expected, "wasip2");
        }
    }

    /// The code, message and covered source of the first error, from the
    /// Stage 2 preflight and from the host checker.
    fn error(&self, source: &str, host: bool) -> (String, String, String) {
        self.source(source);
        let mut cmd = self.command(&["check", "main.shiki", "--format=json"]);
        if host {
            cmd.env_remove("SHIKI_STAGE2_BIN")
                .env("SHIKI_FRONTEND", "stage0");
        }
        let out = cmd.output().unwrap();
        assert!(!out.status.success(), "{source}");
        let error: serde_json::Value = serde_json::from_slice(&out.stderr)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
        let at = |key: &str| error["span"][key].as_u64().unwrap() as usize;
        (
            error["code"].as_str().unwrap().into(),
            error["message"].as_str().unwrap().into(),
            // The host's end of an expression it has rewritten can lie past
            // the source.
            source[at("startByte")..at("endByte").min(source.len())].into(),
        )
    }
}

fn text(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

#[test]
fn maps_and_groups() {
    let cli = Cli::new();
    cli.agree(
        "@derive(Eq, Hash)\nstruct Id { a: Int, b: String }\n",
        r#"  let pairs = [("b", 1), ("a", 2), ("b", 3)]
  println(pairs.iter().to_map())
  println(pairs.iter().to_map() == Map.from(pairs))
  println(pairs.iter().to_map() == pairs.iter().to_sorted_map())
  let none: Array[(Int, String)] = []
  println(none.iter().to_map())
  println([1, 2, 3].iter().map(fn(x) { (x % 2, x) }).to_map())
  let words = ["a", "bb", "c", "dd", "eee"]
  println(words.group_by(fn(s) { s.len() }))
  println(words.iter().filter(fn(s) { s != "c" }).group_by(fn(s) { s.len() }))
  println([].group_by(fn(x: Int) { x }))
  println([5, 3, 4, 1, 2].group_by(fn(x) { x % 2 == 0 }))
  println([(1, "x"), (2, "y"), (1, "z")].group_by(fn(p) { p.0 }).get(1))
  let groups = [1, 2, 3].group_by(fn(x) { Id { a: x % 2, b: "k" } })
  println(groups.get(Id { a: 1, b: "k" }))
  println(groups.len())
  let up = [(1, 1), (2, 2), (3, 3), (4, 4), (5, 5)]
  println(up.iter().to_map() == up.reverse().iter().to_map())
  for (k, vs) in words.group_by(fn(s) { s.len() }).iter() { println(f"{k}:{vs.len()}") }"#,
        r#"Map{"a": 2, "b": 3}
true
true
Map{}
Map{0: 2, 1: 3}
Map{1: ["a", "c"], 2: ["bb", "dd"], 3: ["eee"]}
Map{1: ["a"], 2: ["bb", "dd"], 3: ["eee"]}
Map{}
Map{false: [5, 3, 1], true: [4, 2]}
Some([(1, "x"), (1, "z")])
Some([1, 3])
2
true
1:2
2:2
3:1
"#,
    );
    // The callback runs once for each element, in order. The Wasm targets
    // accept no callback with effects for any prelude method.
    cli.source(
        r#"fn main() effects { Console } {
  let out = [3, 1, 2].group_by(fn(x) effects { Console } {
    println(x)
    x % 2
  })
  println(out)
}
"#,
    );
    for target in ["interpreter", "native", "js"] {
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert_eq!(text(out), "3\n1\n2\nMap{0: [2], 1: [3, 1]}\n", "{target}");
    }
}

#[test]
fn descending_order_and_chains() {
    let cli = Cli::new();
    cli.agree(
        r#"struct Row { name: String, team: String, score: Int }
@derive(Eq)
struct Low { n: Int }
impl Ord for Low { fn cmp(self: Low, other: Low) -> Int { other.n.cmp(self.n) } }
"#,
        r#"  println([3, 1, 4, 1, 5].sorted_desc())
  println(["b", "a", "é", "🌸", "ab", ""].sorted_desc())
  let empty: Array[Int] = []
  println(empty.sorted_desc())
  // The sign of an arithmetic NaN depends on the CPU.
  let nan = (0.0 / 0.0).abs()
  println([0.0, nan, -0.0, 1.5, -1.0 / 0.0, nan].sorted_desc())
  println([0.0, nan, -0.0, 1.5].sorted())
  println([(1, "a"), (2, "b"), (1, "c")].sorted_desc())
  println([true, false].sorted_desc())
  println([[1], [1, 2], []].sorted_desc())
  println([Low { n: 2 }, Low { n: 3 }, Low { n: 1 }].sorted_desc().iter().map(fn(x) { x.n }).collect())
  println([Low { n: 2 }, Low { n: 3 }, Low { n: 1 }].sorted().iter().map(fn(x) { x.n }).collect())
  println(((-nan).total_cmp(nan), nan.total_cmp(-nan), nan.total_cmp(1.0 / 0.0), nan.total_cmp(nan)))
  println(((-3).then(5), 0.then(5), 0.then(0), 7.then(-1)))
  println((1.cmp(2).then(9), 2.cmp(2).then(1.cmp(0)), 3.cmp(2).then(-1)))
  println(("a".cmp("b"), 'b'.cmp('a'), true.cmp(true), (1, "x").cmp((1, "w"))))
  println((1.5.total_cmp(1.5).then("a".cmp("b")), (-1.0).total_cmp(-2.0), (-0.0).total_cmp(0.0), 2.0.total_cmp(1.0 / 0.0)))
  let rows = [
    Row { name: "ana", team: "red", score: 7 },
    Row { name: "bo", team: "blue", score: 5 },
    Row { name: "cy", team: "red", score: 9 },
    Row { name: "di", team: "red", score: 9 },
  ]
  let ranked = rows.sort_by(fn(a, b) { a.team.cmp(b.team).then(b.score.cmp(a.score)) })
  println(ranked.iter().map(fn(r) { r.name }).collect())"#,
        r#"[5, 4, 3, 1, 1]
["🌸", "é", "b", "ab", "a", ""]
[]
[NaN, NaN, 1.5, 0, -0, -inf]
[-0, 0, 1.5, NaN]
[(2, "b"), (1, "c"), (1, "a")]
[true, false]
[[1, 2], [1], []]
[1, 2, 3]
[3, 2, 1]
(-1, 1, 1, 0)
(-3, 5, 0, 7)
(-1, 1, 1)
(-1, 1, 0, 1)
(-1, 1, -1, -1)
["bo", "cy", "di", "ana"]
"#,
    );
    // The sort is stable: equal keys keep their input order, unlike
    // `sorted().reverse()`.
    cli.agree(
        r#"@derive(Eq)
struct Tag { key: Int, id: Int }
impl Ord for Tag { fn cmp(self: Tag, other: Tag) -> Int { self.key.cmp(other.key) } }
"#,
        r#"  let xs = [Tag { key: 1, id: 1 }, Tag { key: 2, id: 2 }, Tag { key: 1, id: 3 }, Tag { key: 2, id: 4 }]
  println(xs.sorted_desc().iter().map(fn(t) { t.id }).collect())
  println(xs.sorted().reverse().iter().map(fn(t) { t.id }).collect())"#,
        "[2, 4, 1, 3]\n[4, 2, 3, 1]\n",
    );
}

#[test]
fn deques_from_arrays() {
    let cli = Cli::new();
    cli.agree(
        "",
        r#"  println([(1, 2)].iter().to_map().len())
  let xs = [1, 2, 3]
  let d = Deque.from(xs)
  println(d.push_front(0).push_back(4))
  println((xs, d.len(), d.front(), d.back()))
  let e: Deque[String] = Deque.from([])
  println((e.is_empty(), e.push_back("x").len()))
  println(Deque.from([[1], []]).pop_front().unwrap().0)
  println(Deque.from(Deque.from([1, 2]).iter().collect()).len())
  println(Deque.from[Int]([7],).back())
  println((d == Deque.from([1, 2, 3]), d == Deque.from([1])))
  for x in d { println(x) }"#,
        "1\nDeque[0, 1, 2, 3, 4]\n([1, 2, 3], 3, Some(1), Some(3))\n(true, 1)\n[1]\n2\nSome(7)\n(true, false)\n1\n2\n3\n",
    );
}

#[test]
fn widths_precisions_and_separators() {
    let cli = Cli::new();
    cli.agree(
        "",
        r#"  let x = 3.14159
  let n = 1234567
  println(f"[{x:8.2}] [{x:<8.2}] [{x:>8.2}] [{x:08.2}] [{-x:08.2f}] [{-x:<08.2}] [{x:2.3}]")
  println(f"[{n:,}] [{n:>10,}] [{n:<10,}] [{n:12,}] [{-1000:,}] [{-1000:>8,}]")
  println(f"[{0:,}] [{999:,}] [{-999:,}] [{1000:,}] [{Int.MIN:,}] [{Int.MAX:,}]")
  println(f"[{1234567.891:,.2}] [{1234567.891:,}] [{-1234567.5:>16,.2}] [{999.999:,.2}] [{0.5:,}]")
  println(f"[{1e21:,.0}] [{-0.0:,.1}] [{-0.001:8.2}] [{2.5:.0}] [{x:0.1}] [{x:12.10}]")
  let nan = 0.0 / 0.0
  let inf = 1.0 / 0.0
  println(f"[{nan:.2}] [{nan:8.2}] [{nan:,}] [{nan:<8,.1}] [{nan:08.2}]")
  println(f"[{inf:.2}] [{-inf:,.2}] [{-inf:08}] [{-inf:010.3}] [{inf:<6,}]")
  println(f"[{"é🌸":6}] [{"é🌸":<6}] [{"日本":>4}] [{'雪':3}] [{Int.MIN:025}]")
  println(f"四季 [{f"{n:,}":>12}] {{:,}}")
  println(f"[{255:x}] [{42:>6}] [{x:.2}] [{7:04}]")"#,
        "[    3.14] [3.14    ] [    3.14] [00003.14] [-0003.14] [-3.14   ] [3.142]
[1,234,567] [ 1,234,567] [1,234,567 ] [   1,234,567] [-1,000] [  -1,000]
[0] [999] [-999] [1,000] [-9,223,372,036,854,775,808] [9,223,372,036,854,775,807]
[1,234,567.89] [1,234,567.891] [   -1,234,567.50] [1,000.00] [0.5]
[1,000,000,000,000,000,000,000] [-0.0] [   -0.00] [2] [3.1] [3.1415900000]
[NaN] [     NaN] [NaN] [NaN     ] [00000NaN]
[inf] [-inf] [-0000inf] [-000000inf] [inf   ]
[    é🌸] [é🌸    ] [  日本] [  雪] [-000009223372036854775808]
四季 [   1,234,567] {:,}
[ff] [    42] [3.14] [0007]
",
    );
    // Grouping without a precision keeps every digit of the shortest text
    // that reads back as the same number.
    cli.agree(
        "",
        r#"  for x in [1000.0000000000001, 0.30000000000000004, 1234567.1234567892, 9007199254740992.0, 4503599627370495.5, 1e23, -0.1] {
    println(f"{x:,}|{x:24}|{x:<3}")
  }
  let tiny = f"{5e-324:,}"
  let normal = f"{2.2250738585072014e-308:,}"
  let huge = f"{1.7976931348623157e308:,}"
  println((tiny.len(), tiny.ends_with("0005"), normal.len(), normal.ends_with("00022250738585072014")))
  println((huge.len(), huge.starts_with("179,769,313,486,231,570,000,000,")))"#,
        "1,000.0000000000001|      1000.0000000000001|1000.0000000000001\n\
         0.30000000000000004|     0.30000000000000004|0.30000000000000004\n\
         1,234,567.1234567892|      1234567.1234567892|1234567.1234567892\n\
         9,007,199,254,740,992|        9007199254740992|9007199254740992\n\
         4,503,599,627,370,495.5|      4503599627370495.5|4503599627370495.5\n\
         100,000,000,000,000,000,000,000|100000000000000000000000|100000000000000000000000\n\
         -0.1|                    -0.1|-0.1\n\
         (326, true, 326, true)\n\
         (411, true)\n",
    );
    // The exact binary value is rounded to even, also where the target has
    // no formatter of its own (WASI).
    cli.agree(
        "",
        r#"  for x in [0.125, 0.375, 2.5, 3.5, -1.005, 999.995, 9.9999, 0.1, 5e-324, 9007199254740993.0, -0.0] {
    println(f"{x:.0}|{x:.2}|{x:12.3}|{x:,.1}")
  }
  println(f"{0.0:.18}|{0.1:.18}|{5e-324:.18}")
  println((2.0.to_fixed(3), (1.0 / 0.0).to_fixed(1), 1.0.to_fixed(19)))
  let big = f"{1.7976931348623157e308:,.1}"
  println((big.len(), big.starts_with("179,769,313,486,231,570,814,"), big.ends_with(",124,858,368.0")))"#,
        "0|0.12|       0.125|0.1
0|0.38|       0.375|0.4
2|2.50|       2.500|2.5
4|3.50|       3.500|3.5
-1|-1.00|      -1.005|-1.0
1000|1000.00|     999.995|1,000.0
10|10.00|      10.000|10.0
0|0.10|       0.100|0.1
0|0.00|       0.000|0.0
9007199254740992|9007199254740992.00|9007199254740992.000|9,007,199,254,740,992.0
-0|-0.00|      -0.000|-0.0
0.000000000000000000|0.100000000000000006|0.000000000000000000
(Some(\"2.000\"), None, None)
(413, true, true)
",
    );
    for (spec, value) in [
        ("08,", "1"),
        ("0,.2", "1.0"),
        ("x,", "1"),
        (",x", "1"),
        ("8x", "1"),
        ("<", "1"),
        (">.2", "1.0"),
        ("8.", "1.0"),
        ("8.2,", "1.0"),
        ("8f", "1.0"),
        (".19", "1.0"),
        ("1048577", "1"),
        ("^8", "1"),
        ("+8", "1"),
        (",,", "1"),
    ] {
        let source = format!("fn main() {{ let s = f\"{{{value}:{spec}}}\" }}\n");
        assert_eq!(cli.error(&source, false).0, "SHK-P001", "{spec}");
    }
    for (spec, value, message) in [
        ("8.2", "1", "expected F64 for :8.2, found Int"),
        ("8.2", "\"a\"", "expected F64 for :8.2, found String"),
        (",", "\"a\"", "expected Int or F64 for :,, found String"),
        (">8,", "true", "expected Int or F64 for :>8,, found Bool"),
        ("08.2", "1", "expected F64 for :08.2, found Int"),
    ] {
        let source = format!("fn main() {{ let s = f\"{{{value}:{spec}}}\" }}\n");
        let (code, found, at) = cli.error(&source, false);
        assert_eq!((code.as_str(), found.as_str()), ("SHK-T001", message));
        assert_eq!(at, value);
    }
    // The fields survive the formatter as written.
    cli.source("fn main() effects { Console } { println(f\"{ 1.5 :>8,.2} {1+2:,}\") }\n");
    text(cli.run(&["fmt", "main.shiki"]));
    let formatted = fs::read_to_string(cli.dir.path().join("main.shiki")).unwrap();
    assert!(
        formatted.contains(":>8,.2}") && formatted.contains("{1 + 2:,}"),
        "{formatted}"
    );
    text(cli.run(&["fmt", "--check", "main.shiki"]));
    assert_eq!(text(cli.run(&["run", "main.shiki"])), "    1.50 3\n");
}

/// A handwritten `Ord` decides the order at any depth: inside tuples, derived
/// structs and enums, generic types, arrays, options and `Reverse`. A derived
/// `Ord` follows the declaration, not the names.
#[test]
fn handwritten_order_inside_other_types() {
    let cli = Cli::new();
    cli.agree(
        r#"import std.order
@derive(Eq)
struct Low { n: Int }
impl Ord for Low { fn cmp(self: Low, other: Low) -> Int { other.n.cmp(self.n) } }
@derive(Eq, Ord)
struct Wrap { a: Int, low: Low }
@derive(Eq, Ord)
enum Tree { Leaf(Low), Node(Int, Tree) }
@derive(Eq, Ord)
struct Gen[T] { v: T }
@derive(Eq, Ord)
struct Tup { t: (Low, Int), u: Unit }
@derive(Eq, Ord)
enum Rank { Zeta, Mid(Int), Alpha }
@derive(Eq, Ord)
struct Point { z: Int, a: Int }
fn low(n: Int) -> Low { Low { n } }
fn less[T: Ord](a: T, b: T) -> Bool { a < b }
"#,
        r#"  println([((low(1), 0), 0), ((low(2), 0), 0)].sorted_desc())
  println([((low(1), 0), 0), ((low(2), 0), 0), ((low(2), 1), 0)].sorted())
  println([Wrap { a: 1, low: low(1) }, Wrap { a: 1, low: low(2) }, Wrap { a: 0, low: low(5) }].sorted_desc())
  println([(Wrap { a: 1, low: low(1) }, 1), (Wrap { a: 1, low: low(2) }, 2)].sorted())
  println([Leaf(low(1)), Node(1, Leaf(low(1))), Node(1, Leaf(low(2))), Leaf(low(2)), Node(0, Leaf(low(0)))].sorted())
  println([Gen { v: low(1) }, Gen { v: low(2) }].sorted())
  println([Gen { v: (low(1), 1) }, Gen { v: (low(2), 1) }].sorted_desc())
  println([Tup { t: (low(1), 1), u: () }, Tup { t: (low(2), 1), u: () }].sorted())
  println([Alpha, Mid(2), Zeta, Mid(1), Alpha].sorted())
  println([Alpha, Mid(2), Zeta, Mid(1), Alpha].sorted_desc())
  println([Point { z: 2, a: 1 }, Point { z: 1, a: 2 }].sorted())
  println([order.Reverse(1), order.Reverse(2)].sorted())
  println([(1, order.Reverse(1)), (1, order.Reverse(2)), (0, order.Reverse(0))].sorted_desc())
  println([[order.Reverse(1)], [order.Reverse(2)], []].sorted())
  println([Some(order.Reverse(1)), None, Some(order.Reverse(2))].sorted())
  println([1, 2, 3].sort_by_key(fn(x) { order.Reverse(x) }))
  println([1, 2, 3].sort_by_key(fn(x) { low(x) }))
  println([1, 2, 3, 4].sort_by_key(fn(x) { (x % 2, order.Reverse(x)) }))
  println([Zeta, Alpha, Mid(1)].sort_by_key(fn(x) { x }))
  println(([1, 2, 3].iter().min_by_key(fn(x) { low(x) }), [1, 2, 3].iter().max_by_key(fn(x) { order.Reverse(x) })))
  println((less(low(1), low(2)), low(1) < low(2), Zeta < Alpha, Wrap { a: 1, low: low(1) } < Wrap { a: 1, low: low(2) }))
  println((low(1).cmp(low(2)), Zeta.cmp(Alpha), (1, "b").cmp((1, "a"))))"#,
        r#"[((Low { n: 1 }, 0), 0), ((Low { n: 2 }, 0), 0)]
[((Low { n: 2 }, 0), 0), ((Low { n: 2 }, 1), 0), ((Low { n: 1 }, 0), 0)]
[Wrap { a: 1, low: Low { n: 1 } }, Wrap { a: 1, low: Low { n: 2 } }, Wrap { a: 0, low: Low { n: 5 } }]
[(Wrap { a: 1, low: Low { n: 2 } }, 2), (Wrap { a: 1, low: Low { n: 1 } }, 1)]
[Leaf(Low { n: 2 }), Leaf(Low { n: 1 }), Node(0, Leaf(Low { n: 0 })), Node(1, Leaf(Low { n: 2 })), Node(1, Leaf(Low { n: 1 }))]
[Gen { v: Low { n: 2 } }, Gen { v: Low { n: 1 } }]
[Gen { v: (Low { n: 1 }, 1) }, Gen { v: (Low { n: 2 }, 1) }]
[Tup { t: (Low { n: 2 }, 1), u: () }, Tup { t: (Low { n: 1 }, 1), u: () }]
[Zeta, Mid(1), Mid(2), Alpha, Alpha]
[Alpha, Alpha, Mid(2), Mid(1), Zeta]
[Point { a: 2, z: 1 }, Point { a: 1, z: 2 }]
[Reverse(2), Reverse(1)]
[(1, Reverse(1)), (1, Reverse(2)), (0, Reverse(0))]
[[], [Reverse(2)], [Reverse(1)]]
[None, Some(Reverse(2)), Some(Reverse(1))]
[3, 2, 1]
[3, 2, 1]
[4, 2, 3, 1]
[Zeta, Mid(1), Alpha]
(Some(3), Some(1))
(false, false, true, false)
(1, -1, 1)
"#,
    );
}

/// Maps and sets iterate in the structural order of ADR 0104 on every target:
/// names of variants and fields, not their declaration or an `Ord`.
#[test]
fn nominal_keys_iterate_in_one_order() {
    let cli = Cli::new();
    cli.agree(
        "@derive(Eq, Hash)\nenum Key { Z, A }\n",
        "  println([(Key.Z, 1), (Key.A, 2)].iter().to_map().iter().map(fn(p) { p.1 }).collect())",
        "[2, 1]\n",
    );
    // Keys ignore a handwritten `Ord`, also where their names ascend.
    cli.agree(
        r#"@derive(Eq, Hash)
struct Low { n: Int }
impl Ord for Low { fn cmp(self: Low, other: Low) -> Int { other.n.cmp(self.n) } }
@derive(Eq, Hash, Ord)
struct Pair { b: Low, a: Int }
"#,
        r#"  let xs = [Low { n: 2 }, Low { n: 1 }, Low { n: 3 }]
  println((xs.sorted().first(), Set.from(xs)))
  let ps = [Pair { b: Low { n: 1 }, a: 2 }, Pair { b: Low { n: 2 }, a: 1 }]
  println((ps.sorted().first(), ps.group_by(fn(p) { p }).keys().first()))
  println(xs.group_by(fn(x) { (x, x.n) }).keys().map(fn(k) { k.0.n }).collect())"#,
        r#"(Some(Low { n: 3 }), Set{Low { n: 1 }, Low { n: 2 }, Low { n: 3 }})
(Some(Pair { a: 1, b: Low { n: 2 } }), Some(Pair { a: 1, b: Low { n: 2 } }))
[1, 2, 3]
"#,
    );
    cli.agree(
        r#"@derive(Eq, Hash)
enum Key { Z, A }
@derive(Eq, Hash)
enum Other { A, Q }
@derive(Eq, Hash)
enum Mixed { M, A, B }
@derive(Eq, Hash)
struct Rec { z: Int, a: Int }
@derive(Eq, Hash)
enum Pay { Zed(Int), Alpha(Rec), Mid, Pair(Int, Key) }
@derive(Eq, Hash)
struct Deep { r: Result[Int, Key], o: Option[Key], xs: Array[Key], t: (Key, Int), b: Bool, c: Char }
@derive(Eq, Hash)
enum List { Nil, Cons(Key, List) }
@derive(Eq, Hash)
struct Gen[T] { v: T, a: Int }
@derive(Eq, Hash, Ord)
enum Both { Y, X }
fn deep(r: Result[Int, Key], o: Option[Key], xs: Array[Key], k: Key) -> Deep { Deep { r, o, xs, t: (k, 1), b: true, c: 'c' } }
"#,
        r#"  println([(Key.Z, 1), (Key.A, 2)].iter().to_map().iter().map(fn(p) { p.1 }).collect())
  println([(Mixed.M, 1), (Mixed.A, 2), (Mixed.B, 3)].iter().to_map())
  println([(Other.Q, 1), (Other.A, 2)].iter().to_map())
  println([(Rec { z: 1, a: 2 }, 1), (Rec { z: 2, a: 1 }, 2)].iter().to_map())
  println([(Zed(1), 1), (Mid, 2), (Alpha(Rec { z: 1, a: 2 }), 3), (Alpha(Rec { z: 2, a: 1 }), 4), (Pair(1, Key.Z), 5), (Pair(1, Key.A), 6)].iter().to_map())
  println([Key.Z, Key.A, Key.Z].group_by(fn(k) { k }))
  println([((Key.Z, 1), 1), ((Key.A, 2), 2), ((Key.A, 1), 3)].iter().to_map())
  let ds = [deep(Ok(1), None, [], Key.A), deep(Err(Key.Z), None, [], Key.A), deep(Err(Key.A), None, [], Key.A), deep(Ok(1), Some(Key.Z), [], Key.A), deep(Ok(1), Some(Key.A), [], Key.A), deep(Ok(1), None, [Key.Z], Key.A), deep(Ok(1), None, [Key.A, Key.Z], Key.A), deep(Ok(1), None, [], Key.Z)]
  let m = ds.iter().enumerate().map(fn(p) { (p.1, p.0) }).to_map()
  println(m.values().collect())
  println(ds.iter().map(fn(d) { m.get(d).unwrap() }).collect())
  println([Cons(Key.Z, Nil), Nil, Cons(Key.A, Nil), Cons(Key.A, Cons(Key.A, Nil))].group_by(fn(k) { k }).keys().collect())
  println([(Gen { v: Key.Z, a: 1 }, 1), (Gen { v: Key.A, a: 1 }, 2), (Gen { v: Key.A, a: 0 }, 3)].iter().to_map())
  println([Y, X].sorted())
  println([(Y, 1), (X, 2)].iter().to_map().remove(X).insert(X, 3))
  let mut s: Set[Key] = Set.new()
  s = s.insert(Key.Z).insert(Key.A)
  println((s, s.contains(Key.Z), s.remove(Key.Z)))
  for k in Map.new().insert(Key.Z, 1).insert(Key.A, 2) { println(k) }"#,
        r#"[2, 1]
Map{A: 2, B: 3, M: 1}
Map{A: 2, Q: 1}
Map{Rec { a: 1, z: 2 }: 2, Rec { a: 2, z: 1 }: 1}
Map{Alpha(Rec { a: 1, z: 2 }): 4, Alpha(Rec { a: 2, z: 1 }): 3, Mid: 2, Pair(1, A): 6, Pair(1, Z): 5, Zed(1): 1}
Map{A: [A], Z: [Z, Z]}
Map{(A, 1): 3, (A, 2): 2, (Z, 1): 1}
[2, 1, 0, 6, 5, 7, 4, 3]
[0, 1, 2, 3, 4, 5, 6, 7]
[Cons(A, Cons(A, Nil)), Cons(A, Nil), Cons(Z, Nil), Nil]
Map{Gen { a: 0, v: A }: 3, Gen { a: 1, v: A }: 2, Gen { a: 1, v: Z }: 1}
[Y, X]
Map{X: 3, Y: 1}
(Set{A, Z}, true, Set{A})
A
Z
"#,
    );
}

/// Every operation that orders values uses `Ord`, and every operation of a
/// map or set the structural order of its keys.
#[test]
fn ordering_and_key_operations() {
    let cli = Cli::new();
    // The comparison alone asks for the prelude of Core.
    cli.agree(
        "@derive(Eq, Ord)\nenum K { Z, A }\nimpl K { fn low(self: K) -> Bool { self.cmp(A) < 0 } }\n",
        "  println((Z.low(), A.low()))",
        "(true, false)\n",
    );
    cli.agree(
        r#"import std.order
@derive(Eq)
struct Low { n: Int }
impl Ord for Low { fn cmp(self: Low, other: Low) -> Int { other.n.cmp(self.n) } }
@derive(Eq, Ord)
struct Wrap { a: Int, low: Low }
@derive(Eq, Ord, Hash)
enum K { Z, M(Int), A }
fn cmp[T: Ord](a: T, b: T) -> Int { a.cmp(b) }
fn w(a: Int, n: Int) -> Wrap { Wrap { a, low: Low { n } } }
"#,
        r#"  println((cmp(w(1, 1), w(1, 2)), cmp(Z, A), cmp(M(2), M(1)), cmp(Low { n: 1 }, Low { n: 2 }), cmp(1, 2), w(1, 1).cmp(w(1, 2)), Z.cmp(A)))
  println((w(1, 1) < w(1, 2), w(1, 1) >= w(1, 2), Z < M(1), M(1) < A))
  println([3, 1, 2].sort_by_key(fn(x) { w(1, x) }))
  println([3, 1, 2].iter().min_by_key(fn(x) { order.Reverse(x) }))
  let a = Set.from([Z, A, M(2)])
  let b = Set.from([A, M(1), M(2)])
  println((a, b, a.union(b), a.intersection(b), a.difference(b)))
  println((a == Set.from([M(2), Z, A]), a.contains(M(2)), a.contains(M(3)), a.len()))
  let m = Map.from([(Z, 1), (M(3), 2), (A, 3), (M(1), 4)])
  println((m, m.keys().collect(), m.values().collect(), m.get(A), m.remove(M(3)), m.get(M(9))))
  println((m == Map.from([(M(1), 4), (A, 3), (M(3), 2), (Z, 1)]), m.contains_key(Z), m.map_values(fn(v) { v * 2 })))
  println(m.iter().map(fn(p) { p.1 }).collect())
  println((Some(Z) , [(Z, 1), (A, 2)].sorted(), [[A], [Z], []].len()))"#,
        r#"(1, -1, 1, 1, -1, 1, -1)
(false, true, true, true)
[3, 2, 1]
Some(3)
(Set{A, M(2), Z}, Set{A, M(1), M(2)}, Set{A, M(1), M(2), Z}, Set{A, M(2)}, Set{Z})
(true, true, false, 3)
(Map{A: 3, M(1): 4, M(3): 2, Z: 1}, [A, M(1), M(3), Z], [3, 4, 2, 1], Some(3), Map{A: 3, M(1): 4, Z: 1}, None)
(true, true, Map{A: 6, M(1): 8, M(3): 4, Z: 2})
[3, 4, 2, 1]
(Some(Z), [(Z, 1), (A, 2)], 3)
"#,
    );
    // Core has none of these methods, so the Wasm targets reject them.
    cli.source(
        r#"@derive(Eq)
struct Low { n: Int }
impl Ord for Low { fn cmp(self: Low, other: Low) -> Int { other.n.cmp(self.n) } }
@derive(Eq, Ord)
struct Wrap { a: Int, low: Low }
@derive(Eq, Ord, Hash)
enum K { Z, M(Int), A }
fn top[T: Ord](xs: Array[T]) -> Option[T] { xs.iter().max() }
fn w(a: Int, n: Int) -> Wrap { Wrap { a, low: Low { n } } }
fn main() effects { Console } {
  println((top([w(1, 1), w(1, 2)]), top([Z, A, M(1)]), [Z, A].iter().min()))
  println([w(1, 1), w(1, 2), w(0, 3)].top_k(2))
  println([w(1, 2), w(1, 1)].is_sorted())
  let nested = [((Low { n: 2 }, 1), 0), ((Low { n: 1 }, 1), 0)]
  println((nested.is_sorted(), nested.iter().min().unwrap().0.0, nested.iter().max().unwrap().0.0, nested[0].cmp(nested[1]), nested[0] < nested[1]))
}
"#,
    );
    for target in ["interpreter", "native", "js"] {
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert_eq!(
            text(out),
            r#"(Some(Wrap { a: 1, low: Low { n: 1 } }), Some(A), Some(Z))
[Wrap { a: 1, low: Low { n: 1 } }, Wrap { a: 1, low: Low { n: 2 } }]
true
(true, Low { n: 2 }, Low { n: 1 }, -1, true)
"#,
            "{target}"
        );
    }
}

/// Core has no variants with named fields, so `wasip2` rejects them; the
/// other targets take their older path.
#[test]
fn keys_with_named_fields_iterate_in_one_order() {
    let cli = Cli::new();
    cli.source(
        r#"@derive(Eq, Hash)
enum Key { Z, A }
@derive(Eq, Hash)
enum Pay { Mid, Named { y: Int, b: Key }, Early }
fn main() effects { Console } {
  println([(Mid, 1), (Named { y: 1, b: Key.Z }, 2), (Named { y: 2, b: Key.A }, 3), (Early, 4)].iter().to_map())
}
"#,
    );
    for target in ["interpreter", "native", "js", "wasm-gc"] {
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert_eq!(
            text(out),
            "Map{Early: 4, Mid: 1, Named { b: A, y: 2 }: 3, Named { b: Z, y: 1 }: 2}\n",
            "{target}"
        );
    }
}

/// Padding doubles its filling, so a wide field costs O(width).
#[test]
fn wide_padding() {
    let cli = Cli::new();
    cli.agree(
        "",
        r#"  let a = f"{1.5:1048576.2}"
  println((a.len(), a.ends_with(" 1.50")))
  let b = f"{"é🌸":<65536}|"
  println((b.len(), b.starts_with("é🌸 "), b.ends_with(" |")))
  println("x".pad_start(65536, 'é').len())
  println("x".pad_end(3, 'é') + "|" + "xyz".pad_end(3, '-') + "|" + "xyz".pad_start(1, '-') + "|" + "x".pad_start(8, '🌸'))
  println(f"[{7:1}] [{7:2}] [{7:5}] [{-7:<4}]")"#,
        r#"(1048576, true)
(65537, true, true)
65536
xéé|xyz|xyz|🌸🌸🌸🌸🌸🌸🌸x
[7] [ 7] [    7] [-7  ]
"#,
    );
}

/// A width out of range stops the program at the call on every target,
/// before any arithmetic on it.
#[test]
fn padding_limits() {
    let cli = Cli::new();
    let targets = targets();
    for call in [
        "pad_start(Int.MIN, ' ')",
        "pad_end(Int.MIN, ' ')",
        "pad_start(-1, ' ')",
        "pad_end(Int.MAX, ' ')",
        "pad_end(1048577, ' ')",
        "pad_start(1048576, 'é')",
    ] {
        cli.source(&format!(
            "fn main() effects {{ Console }} {{\n  println(\"before\")\n  println(\"x\".{call}.len())\n}}\n"
        ));
        for target in &targets {
            let out = cli.run(&["run", "main.shiki", "--target", target]);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{target}: {call}");
            assert_eq!(out.stdout, b"before\n", "{target}: {call}");
            assert!(
                error.contains("SHK-R007")
                    && error.contains("invalid string count or output exceeds 1 MiB"),
                "{target}: {call}: {error}"
            );
        }
    }
}

fn targets() -> Vec<&'static str> {
    let mut targets = vec!["interpreter", "native", "js", "wasm-gc"];
    if Command::new("wasmtime").arg("--version").output().is_ok() {
        targets.push("wasip2");
    }
    targets
}

/// `xs = xs.push(a).push(b)` equals one push at a time, with the items
/// evaluated first and in order (#689).
#[test]
fn chained_pushes() {
    let cli = Cli::new();
    cli.agree(
        r#"fn seen(xs: Array[Int], name: String) -> Int effects { Console } {
  println(f"{name} {xs.len()}")
  xs.len()
}
fn until(limit: Int) -> Array[Int] {
  let mut xs: Array[Int] = []
  for i in 0..<9 { xs = xs.push(i).push(if i == limit { return xs } else { i * 10 }) }
  xs
}"#,
        r#"  let a = [1, 2]
  let mut two = a
  for i in 0..<3 { two = two.push(i).push(i * 10) }
  println((a, two))
  let mut three: Array[String] = []
  let word = "w"
  for i in 0..<2 { three = three.push(word).push(f"{word}{i}").push(word) }
  println((three, word))
  let mut own: Array[Int] = []
  for _ in 0..<3 { own = own.push(own.len()).push(own.len()) }
  println(own)
  let kept = own
  own = own.push(own[0] - 1).push(own[own.len() - 1]).push(kept.len())
  println((kept.len(), own))
  own = own.push(seen(own, "first")).push(seen(own, "second"))
  println(own)
  println(until(2))
  let mut mixed = [1]
  let mut nest = [[1]]
  for i in 0..<3 {
    nest = nest.push([i]).push([nest.len()])
    println(mixed)
    mixed = mixed.push({ mixed = [7]; i }).push(if i == 2 { break } else { mixed.len() }).push(3)
  }
  println((mixed, nest))"#,
        "([1, 2], [1, 2, 0, 0, 1, 10, 2, 20])\n\
         ([\"w\", \"w0\", \"w\", \"w\", \"w1\", \"w\"], \"w\")\n\
         [0, 0, 2, 2, 4, 4]\n\
         (6, [0, 0, 2, 2, 4, 4, -1, 4, 6])\n\
         first 9\nsecond 9\n\
         [0, 0, 2, 2, 4, 4, -1, 4, 6, 9, 9]\n\
         [0, 0, 1, 10]\n\
         [1]\n[1, 0, 1, 3]\n[1, 0, 1, 3, 1, 1, 3]\n\
         ([7], [[1], [0], [1], [1], [3], [2], [5]])\n",
    );
    // Copying the array in every round would take minutes. An async `main`
    // runs in the evaluator: the Core VM of ADR 0263, which runs the simplest
    // programs, copies an array carried around a loop for any push.
    cli.source(
        "async fn main() -> Unit effects { Console, Async } {\n  let mut xs: Array[Int] = []\n  for _ in 0..<500000 { xs = xs.push(xs.len()).push(xs.len()) }\n  println(xs.len())\n}\n",
    );
    for target in ["interpreter", "native"] {
        let out = cli.finish(&["run", "main.shiki", "--target", target]);
        assert_eq!(text(out), "1000000\n", "{target}");
    }
    // A trap in any item stops at that item, before a later one.
    // Both of the last two items trap in the third round.
    for (items, code) in [
        (".push(6 / (i - 2)).push([1][i / 2])", "SHK-R002"),
        (".push(i).push(6 / (i - 2)).push([1][i / 2])", "SHK-R002"),
        (".push(i).push(xs[xs.len() - 3 + i * 2])", "SHK-R007"),
    ] {
        cli.source(&format!(
            "fn main() effects {{ Console }} {{\n  let mut xs = [1, 2, 3]\n  println(xs)\n  for i in 0..<4 {{ xs = xs{items} }}\n  println(xs)\n}}\n"
        ));
        let mut site = None;
        for target in targets() {
            let out = cli.run(&["run", "main.shiki", "--target", target]);
            let error = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(!out.status.success(), "{target}: {items}");
            assert_eq!(text_of(&out.stdout), "[1, 2, 3]\n", "{target}: {items}");
            assert!(error.contains(code), "{target}: {items}: {error}");
            let at = error
                .split_once("main.shiki:")
                .map(|(_, rest)| rest.split(": ").next().unwrap().to_owned());
            assert_eq!(*site.get_or_insert(at.clone()), at, "{target}: {error}");
        }
    }
}

/// One replacement or case conversion makes up to 16 MiB, and one
/// replacement up to 1 MiB on Wasm. The error names the operation and both
/// sizes on every target (#691).
#[test]
fn text_mapping_limits() {
    let cli = Cli::new();
    let mapped = |call: &str, mib: usize| {
        cli.source(&format!(
            r#"fn main() effects {{ Console }} {{
  let mb = "0123456789abcdef".repeat(65536)
  let mut text = ""
  for _ in 0..<{mib} {{ text = text + mb }}
  println("before")
  println({call}.byte_len())
}}
"#
        ));
    };
    let over = |op: &str, size: usize, limit: usize| {
        format!(
            "String.{op} output is {size} bytes, over the limit of {limit} bytes ({} MiB)",
            limit >> 20
        )
    };
    let fails = |target: &str, call: &str, message: &str| {
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{target}: {call}");
        assert_eq!(text_of(&out.stdout), "before\n", "{target}: {call}");
        assert!(
            error.contains("SHK-R007") && error.contains(message),
            "{target}: {call}: {error}"
        );
    };

    // The program of #691: a 1.1 MB text without a match.
    cli.source(
        r#"fn main() effects { Console } {
  let line = "0123456789abcdef".repeat(64) + "\n"
  let mut parts: Array[String] = []
  for i in 0..<1100 { parts = parts.push(line) }
  let text = parts.join("")
  println("before")
  println(text.replace("\r", "").len())
}
"#,
    );
    let size = 1100 * 1025;
    for target in targets() {
        if target.starts_with("wasm") || target == "wasip2" {
            fails(target, "repro", &over("replace", size, 1 << 20));
        } else {
            let out = cli.run(&["run", "main.shiki", "--target", target]);
            assert_eq!(text(out), format!("before\n{size}\n"), "{target}");
        }
    }

    const MIB: usize = 1 << 20;
    // The Core prelude is slow on JavaScript when a text has many matches, so
    // that target replaces few.
    for (call, op, size) in [
        (r#""a".replace("a", text)"#, "replace", 16 * MIB),
        (r#""ab".replace("a", text)"#, "replace", 16 * MIB + 1),
        ("text.to_upper()", "to_upper", 16 * MIB),
        (r#"(text + "é").to_lower()"#, "to_lower", 16 * MIB + 2),
    ] {
        mapped(call, 16);
        if size > 16 * MIB {
            fails("js", call, &over(op, size, 16 * MIB));
        } else {
            let out = cli.run(&["run", "main.shiki", "--target", "js"]);
            assert_eq!(text(out), format!("before\n{size}\n"), "{call}");
        }
    }
    for target in ["interpreter", "native"] {
        for (call, size) in [
            (r#"text.replace("0", "1")"#, 16 * MIB),
            (r#"text.replace("01", "")"#, 14 * MIB),
            ("text.to_upper()", 16 * MIB),
            ("text.to_lower()", 16 * MIB),
        ] {
            mapped(call, 16);
            let out = cli.run(&["run", "main.shiki", "--target", target]);
            assert_eq!(text(out), format!("before\n{size}\n"), "{target}: {call}");
        }
        for (call, op, size) in [
            (r#"text.replace("0", "00")"#, "replace", 17 * MIB),
            (r#"(text + "a").replace("0", "1")"#, "replace", 16 * MIB + 1),
            (r#"text.replace("", "a")"#, "replace", 32 * MIB + 1),
            (r#"(text + "a").to_upper()"#, "to_upper", 16 * MIB + 1),
            (r#"(text + "é").to_lower()"#, "to_lower", 16 * MIB + 2),
        ] {
            mapped(call, 16);
            fails(target, call, &over(op, size, 16 * MIB));
        }
    }
    for target in targets() {
        if !target.starts_with("wasm") && target != "wasip2" {
            continue;
        }
        let call = r#"text.replace("0", "1")"#;
        mapped(call, 1);
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert_eq!(text(out), format!("before\n{MIB}\n"), "{target}");
        let call = r#"(text + "a").replace("0", "1")"#;
        mapped(call, 1);
        fails(target, call, &over("replace", MIB + 1, MIB));
        // A program with float arrays takes another prelude, also over WASI.
        cli.source(
            r#"fn main() effects { Console } {
  let samples: Array[F32] = [1.0f32]
  let mb = "0123456789abcdef".repeat(65536)
  println("before")
  println("ab".replace("a", mb).byte_len() + samples.len())
}
"#,
        );
        fails(target, "Array[F32]", &over("replace", MIB + 1, MIB));
        // Core has no case conversion for WASI.
        if target != "wasm-gc" {
            mapped("text.to_upper()", 1);
            let out = cli.run(&["run", "main.shiki", "--target", target]);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{target}");
            assert!(error.contains("SHK-B001"), "{target}: {error}");
            continue;
        }
        mapped("text.to_upper()", 1);
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert_eq!(text(out), format!("before\n{MIB}\n"), "{target}");
        for (call, op, size) in [
            (r#"(text + "a").to_upper()"#, "to_upper", MIB + 1),
            (r#"(text + "é").to_lower()"#, "to_lower", MIB + 2),
            // Each "ŉ" has two bytes and becomes "ʼN", which has three.
            (r#""ŉ".repeat(400000).to_upper()"#, "to_upper", 1200000),
        ] {
            mapped(call, 1);
            fails(target, call, &over(op, size, MIB));
        }
    }
}

/// An unused conversion over the limit fails too, and a failed replacement
/// reports a size of more than 32 bits, at the same position on every target.
#[test]
fn text_limits_hold_for_unused_and_huge_results() {
    let cli = Cli::new();
    for (doublings, body, op, size) in [
        (
            24,
            r#"let _ = (s + "a").to_upper()"#,
            "to_upper",
            16777217usize,
        ),
        (24, r#"let _ = (s + "a").to_lower()"#, "to_lower", 16777217),
        (
            16,
            r#"println(s.replace("a", s).len())"#,
            "replace",
            1 << 32,
        ),
    ] {
        cli.source(&format!(
            "fn double(s: String, n: Int) -> String {{ if n == 0 {{ s }} else {{ double(s + s, n - 1) }} }}\nfn main() effects {{ Console }} {{\n  let s = double(\"a\", {doublings})\n  {body}\n  println(\"after\")\n}}\n"
        ));
        for target in targets() {
            if target == "wasip2" && op != "replace" {
                continue;
            }
            let out = cli.finish(&["run", "main.shiki", "--target", target]);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{target}: {body}");
            assert_eq!(text_of(&out.stdout), "", "{target}: {body}");
            assert!(
                error.contains("main.shiki:4:")
                    && error.contains(&format!(
                        "String.{op} output is {size} bytes, over the limit of"
                    )),
                "{target}: {body}: {error}"
            );
        }
    }
}

/// Both hosts of `--webgpu` check a case conversion and a replacement, each
/// with the limit of its target.
#[test]
fn webgpu_hosts_check_text_limits() {
    const MIB: usize = 1 << 20;
    let cli = Cli::new();
    let adapter = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/webgpu/adapter.mjs");
    let adapter = url::Url::from_file_path(adapter).unwrap();
    for (target, limit) in [("js", 16 * MIB), ("wasm-gc", MIB)] {
        for (call, op, size) in [
            ("s.to_upper()", "to_upper", limit),
            (r#"(s + "a").to_upper()"#, "to_upper", limit + 1),
            (r#"(s + "é").to_lower()"#, "to_lower", limit + 2),
            (r#""ab".replace("a", s)"#, "replace", limit + 1),
        ] {
            cli.source(&format!(
                r#"fn main() effects {{ Console }} {{
  let mut s = "a"
  while s.byte_len() < {limit} {{ s = s + s }}
  println("before")
  println({call}.byte_len())
}}
"#
            ));
            let out = cli
                .command(&["run", "main.shiki", "--target", target, "--webgpu"])
                .env("NODE_OPTIONS", format!("--import={adapter}"))
                .env("SHIKI_TEST_WEBGPU", "text")
                .output()
                .unwrap();
            if size == limit {
                assert_eq!(text(out), format!("before\n{size}\n"), "{target}");
                continue;
            }
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{target}: {call}");
            assert_eq!(text_of(&out.stdout), "before\n", "{target}: {call}");
            let message = format!(
                "SHK-R007]: String.{op} output is {size} bytes, over the limit of {limit} bytes ({} MiB)",
                limit / MIB
            );
            assert!(error.contains(&message), "{target}: {call}: {error}");
        }
    }
}

fn text_of(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

/// The rendering of interpolated fields never changes the public `.format()`.
/// The Wasm targets reject that method, as before.
#[test]
fn public_format_keeps_its_grammar() {
    let cli = Cli::new();
    cli.source(
        r#"fn main() effects { Console } {
  let inf = 1.0 / 0.0
  println((42.format("~>4"), 42.format("~<4"), 7.format("~"), 1.5.format("~8.2")))
  println((inf.format("~.2"), inf.format(".2"), (-inf).format("8"), (0.0 / 0.0).format("~")))
  println((1.5.format("8.2"), 1234567.format(",")))
  println(f"[{inf:.2}] [{inf:8.2}]")
}
"#,
    );
    for target in ["interpreter", "native", "js"] {
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert_eq!(
            text(out),
            "(Some(\"~~42\"), Some(\"42~~\"), None, None)\n(None, None, None, None)\n(Some(\"    1.50\"), Some(\"1,234,567\"))\n[inf] [     inf]\n",
            "{target}"
        );
    }
    for target in ["wasm-gc", "wasip2"] {
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert!(!out.status.success(), "{target}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("SHK-B001"),
            "{target}: {out:?}"
        );
    }
}

#[test]
fn diagnostics_agree_in_both_checkers() {
    let cli = Cli::new();
    let hint = "; a for loop over a map yields only its keys; use .iter() for (key, value) pairs";
    let main = |body: &str| format!("fn main() {{\n  {body}\n}}\n");
    let boxed = "@derive(Eq, Ord)\nstruct Boxed[T] { value: T }\n";
    // A user method with the name the hint uses internally.
    let entries = "trait Pairs { fn entries(self: Self) -> Array[(Int, Int)] }\nimpl[T] Pairs for Array[T] { fn entries(self: Self) -> Array[(Int, Int)] { [(1, 2)] } }\n";
    let cases = [
        (
            main("let m = Map.new().insert(\"a\", 1)\n  for (k, v) in m { let x = k }"),
            "SHK-T001",
            format!("expected String, found (_, _){hint}"),
            "(k, v)",
        ),
        (
            format!(
                "enum E {{ A, B }}\n{}",
                main("let m: EnumMap[E, Int] = EnumMap.filled(0)\n  for (k, _) in m { let x = k }")
            ),
            "SHK-T001",
            format!("expected E, found (_, _){hint}"),
            "(k, _)",
        ),
        // Neither a map nor a pair: no hint.
        (
            main("for (k, v) in [1] { let x = k }"),
            "SHK-T001",
            "expected Int, found (_, _)".into(),
            "(k, v)",
        ),
        (
            format!("{entries}{}", main("let m = [1, 2]\n  for (k, v) in m { let x = k }")),
            "SHK-T001",
            "expected Int, found (_, _)".into(),
            "(k, v)",
        ),
        (
            format!("{entries}{}", main("let m = Map.new().insert(1, 2)\n  for (k, v) in m { let x = k }")),
            "SHK-T001",
            format!("expected Int, found (_, _){hint}"),
            "(k, v)",
        ),
        (
            main("let m = Map.new().insert(1, 1)\n  for (a, b, c) in m { let x = a }"),
            "SHK-T001",
            "expected Int, found (_, _, _)".into(),
            "(a, b, c)",
        ),
        (
            format!("struct P {{ x: Int }}\n{}", main("let xs = [P { x: 1 }].sorted_desc()")),
            "SHK-T001",
            "P does not implement Ord, which 'sorted_desc' needs to compare its elements".into(),
            "sorted_desc",
        ),
        // A derived `Ord` of a generic type needs `Ord` of its argument.
        (
            format!("{boxed}{}", main("let xs = [Boxed { value: 1.5 }].sorted_desc()")),
            "SHK-T001",
            "Boxed[F64] does not implement Ord, which 'sorted_desc' needs to compare its elements".into(),
            "sorted_desc",
        ),
        (
            format!("{boxed}{}", main("let xs = [(1, Boxed { value: 1.5 })].sorted_desc()")),
            "SHK-T001",
            "(Int, Boxed[F64]) does not implement Ord, which 'sorted_desc' needs to compare its elements".into(),
            "sorted_desc",
        ),
        (
            format!("{boxed}{}", main("let xs = [Boxed { value: Boxed { value: 1.5 } }].sorted_desc()")),
            "SHK-T001",
            "Boxed[Boxed[F64]] does not implement Ord, which 'sorted_desc' needs to compare its elements".into(),
            "sorted_desc",
        ),
        (
            format!("{boxed}{}", main("let xs = [Boxed { value: 1.5 }].sorted()")),
            "SHK-T007",
            "Boxed[F64] does not implement Ord".into(),
            "sorted",
        ),
        (
            format!("{boxed}{}", main("let xs = [Boxed { value: 1.5 }].is_sorted()")),
            "SHK-T007",
            "Boxed[F64] does not implement Ord".into(),
            "is_sorted",
        ),
        (
            format!("{boxed}{}", main("let x = [Boxed { value: 1.5 }].iter().min()")),
            "SHK-T007",
            "Boxed[F64] does not implement Ord".into(),
            "min",
        ),
        (
            format!("{boxed}{}", main("let b = Boxed { value: 2.5 }\n  let x = Boxed { value: 1.5 }.min(b)")),
            "SHK-T007",
            "Boxed[F64] does not implement Ord".into(),
            "min",
        ),
        (
            format!("{boxed}{}", main("let b = Boxed { value: 2.5 }\n  let x = Boxed { value: 1.5 }.max(b)")),
            "SHK-T007",
            "Boxed[F64] does not implement Ord".into(),
            "max",
        ),
        (
            format!("{boxed}{}", main("let b = Boxed { value: 2.5 }\n  let x = Boxed { value: 1.5 }.cmp(b)")),
            "SHK-T007",
            "Boxed[F64] does not implement Ord".into(),
            "cmp",
        ),
        (
            main("let g = [1.5].group_by(fn(x) { x })"),
            "SHK-T008",
            "expected an integer, Bool, Char, String, a struct or enum with @derive(Eq, Hash), or a tuple of these as collection key, found F64".into(),
            "group_by",
        ),
        (
            main("let m = [(1.5, 1)].iter().to_map()"),
            "SHK-T008",
            "expected an integer, Bool, Char, String, a struct or enum with @derive(Eq, Hash), or a tuple of these as collection key, found F64".into(),
            "to_map",
        ),
        (
            main("let m = [(1, 1)].to_map()"),
            "SHK-T001",
            "no method 'to_map' on Array[(Int, Int)]; to_map is an Iterator method; call .iter() first".into(),
            "to_map",
        ),
        (
            main("let c = 1.then(\"a\")"),
            "SHK-T001",
            "expected Int, found String".into(),
            "\"a\"",
        ),
    ];
    for (source, code, message, at) in &cases {
        for host in [false, true] {
            assert_eq!(
                cli.error(source, host),
                (code.to_string(), message.clone(), at.to_string()),
                "host={host}: {source}"
            );
        }
    }
    // Only an array has the elements of the deque; an option or an iterator
    // has `iter` or `to_deque` too, but is no array.
    for (value, found) in [
        ("5", "Int"),
        ("Some(1)", "Option[Int]"),
        ("\"ab\"", "String"),
        ("Deque.from([1])", "Deque[Int]"),
    ] {
        let source = main(&format!("let d = Deque.from({value})"));
        for host in [false, true] {
            let (code, message, at) = cli.error(&source, host);
            assert_eq!(
                (code.as_str(), message),
                ("SHK-T001", format!("expected Array[_], found {found}")),
                "host={host}: {source}"
            );
            assert!(at == value || host && at.starts_with(value), "{at}");
        }
    }
    // An element type that satisfies the bound of the generic `Ord`.
    cli.agree(
        boxed,
        "  println([Boxed { value: 1 }, Boxed { value: 2 }].sorted_desc())",
        "[Boxed { value: 2 }, Boxed { value: 1 }]\n",
    );
    // A map with pairs as keys destructures its keys.
    cli.agree(
        "",
        "  for (a, b) in Map.new().insert((1, 2), 3) { println(a + b) }",
        "3\n",
    );
}

#[test]
fn lint_reports_lost_groups() {
    let cli = Cli::new();
    cli.source(
        r#"fn main() effects { Console } {
  let xs = [1, 2, 3]
  println(xs.group_by_key(fn(x) { x % 2 }).iter().to_map())
  println(Map.from(xs.group_by_key(fn(x) { x % 2 })))
  println(xs.sort_by_key(fn(x) { x % 2 }).group_by_key(fn(x) { x % 2 }).iter().to_map())
  println(xs.group_by_key(fn(x) { x % 2 }).len())
  // shiki-allow SHK-W010 the last run of each key is wanted
  println(xs.group_by_key(fn(x) { x % 2 }).iter().to_map())
  // A user type groups the way it likes.
  let bag = Bag { items: xs }
  println(bag.group_by_key(fn(x) { x % 2 }).iter().to_map())
  println(Map.from(bag.group_by_key(fn(x) { x % 2 })))
  println(bag.items.iter().group_by_key(fn(x) { x % 2 }).iter().to_map())
}
struct Bag { items: Array[Int] }
impl Bag {
  fn group_by_key(self: Bag, f: fn(Int) -> Int) -> Array[(Int, Int)] {
    self.items.iter().map(fn(x) { (f(x), x) }).collect()
  }
}
"#,
    );
    let out = cli.run(&["lint", "main.shiki"]);
    let found = String::from_utf8(out.stderr).unwrap();
    let lines: Vec<&str> = found.lines().filter(|l| l.contains("SHK-W010")).collect();
    assert_eq!(lines.len(), 3, "{found}");
    assert!(lines[0].starts_with("main.shiki:3:14: warning[SHK-W010]: group_by_key groups only"));
    assert!(
        lines[1].starts_with("main.shiki:4:23: warning[SHK-W010]"),
        "{found}"
    );
    assert!(
        lines[2].starts_with("main.shiki:13:28: warning[SHK-W010]"),
        "{found}"
    );
    // The built-in `to_map` belongs to iterators. A trait of the program can
    // give arrays their own.
    cli.source(
        r#"trait Sink { fn to_map(self: Self) -> Int }
impl[T] Sink for Array[T] { fn to_map(self: Array[T]) -> Int { self.len() } }
fn main() effects { Console } { println([1, 2, 1].group_by_key(fn(x) { x }).to_map()) }
"#,
    );
    let out = cli.run(&["lint", "main.shiki"]);
    let found = String::from_utf8_lossy(&out.stderr);
    assert!(!found.contains("SHK-W010"), "{found}");
    assert_eq!(text(cli.run(&["run", "main.shiki"])), "3\n");
}

/// An interpolated field uses no hidden method that a program could call, and
/// a program can use the name that was one for its own methods.
#[test]
fn interpolation_adds_no_method() {
    let cli = Cli::new();
    for value in ["(1.0 / 0.0)", "1"] {
        let source = format!(
            "fn main() effects {{ Console }} {{ println({value}.__shiki_field(\".2\")) }}\n"
        );
        let ty = if value == "1" { "Int" } else { "F64" };
        for host in [false, true] {
            let (code, message, at) = cli.error(&source, host);
            assert_eq!(code, "SHK-T001", "host: {host}");
            assert_eq!(message, format!("no method '__shiki_field' on {ty}"));
            assert_eq!(at, "__shiki_field");
        }
        for args in [
            &["run", "main.shiki"][..],
            &["run", "main.shiki", "--frontend", "stage0"],
            &["run", "main.shiki", "--target", "js"],
            &["run", "main.shiki", "--target", "native"],
            &["run", "main.shiki", "--target", "wasm-gc"],
            &["run", "main.shiki", "--target", "wasip2"],
        ] {
            let out = cli.run(args);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success() && out.stdout.is_empty(), "{args:?}");
            assert!(
                error.contains("no method '__shiki_field'"),
                "{args:?}: {error}"
            );
        }
    }
    cli.agree(
        r#"trait Field { fn __shiki_field(self: Self, spec: String) -> String }
struct Own { n: Int }
impl Own { fn __shiki_field(self: Own, spec: String) -> String { spec + "!" } }
impl Field for Int { fn __shiki_field(self: Int, spec: String) -> String { "int " + spec } }
impl Field for F64 { fn __shiki_field(self: F64, spec: String) -> String { "f64 " + spec } }
fn seen(x: F64) -> F64 effects { Console } {
  println("once")
  x
}
"#,
        r#"  println((Own { n: 1 }.__shiki_field(".2"), 5.__shiki_field("04"), 1.5.__shiki_field(".2")))
  let __shiki_v = 7
  let __shiki_s = "s"
  println(f"[{__shiki_v:04}] [{__shiki_s:4}] [{seen(2.5):.2}] [{f"{__shiki_v + 1:,}{0.5:.1}":>8}]")
  for x in [1234.5, 0.0 / 0.0, 1.0 / 0.0, -1.0 / 0.0] { println(f"[{x:0}] [{x:01}] [{x:09}] [{x:<9.1}] [{x:,}]") }"#,
        "(\".2!\", \"int 04\", \"f64 .2\")
once
[0007] [   s] [2.50] [    80.5]
[1234.5] [1234.5] [0001234.5] [1234.5   ] [1,234.5]
[NaN] [NaN] [000000NaN] [NaN      ] [NaN]
[inf] [inf] [000000inf] [inf      ] [inf]
[-inf] [-inf] [-00000inf] [-inf     ] [-inf]
",
    );
}

/// The instances of a polymorphically recursive type have no end, so nothing
/// may visit them all to choose an order. The Wasm targets have a type for
/// each instance and reject these programs at once.
#[test]
fn polymorphic_recursion_has_an_order() {
    let cli = Cli::new();
    let keys = |more: &str, one: &str, two: &str, names: [&str; 2], order: &str| {
        let [end, next] = names;
        let source = format!(
            r#"@derive(Eq, Hash)
enum Nest[T] {{ {end}(T), {next}(Nest[{more}]) }}
fn main() effects {{ Console }} {{
  let m = Map.new().insert({next}({end}({one})), 1).insert({end}(3), 2).insert({next}({end}({two})), 3).insert({end}(1), 4)
  println((m.values().collect(), m.get({next}({end}({two}))), m.remove({end}(1)).len()))
  println(({end}(1) == {end}(2), Set.from([{end}(2), {next}({end}({one})), {end}(1)]).len()))
}}
"#
        );
        (source, format!("({order}, Some(3), 3)\n(false, 3)\n"))
    };
    let (up, down) = (["End", "More"], ["Z", "A"]);
    for (source, expected) in [
        keys("Array[T]", "[2, 1]", "[1]", up, "[4, 2, 3, 1]"),
        keys("(T, T)", "(2, 1)", "(1, 9)", up, "[4, 2, 3, 1]"),
        keys("Array[T]", "[2, 1]", "[1]", down, "[3, 1, 4, 2]"),
        keys("(T, T)", "(2, 1)", "(1, 9)", down, "[3, 1, 4, 2]"),
        // A derived `Ord`, one around a handwritten one, and a handwritten
        // one that calls itself at the next instance.
        (
            r#"@derive(Eq, Ord)
enum Nest[T] { More(Nest[(T, T)]), End(T) }
@derive(Eq)
struct Low { n: Int }
impl Ord for Low { fn cmp(self: Low, other: Low) -> Int { other.n.cmp(self.n) } }
fn main() effects { Console } {
  let xs = [End(3), More(End((2, 1))), End(1), More(End((1, 9))), More(More(End(((1, 2), (3, 4)))))]
  println(xs.sorted())
  println(xs.sorted_desc().first())
  println((xs[0] < xs[1], xs[0].cmp(xs[2]), xs[1].max(xs[3])))
  println([End(Low { n: 1 }), More(End((Low { n: 2 }, Low { n: 1 }))), End(Low { n: 3 })].sorted())
}
"#
            .into(),
            "[More(More(End(((1, 2), (3, 4))))), More(End((1, 9))), More(End((2, 1))), End(1), End(3)]
Some(End(3))
(false, 1, More(End((2, 1))))
[More(End((Low { n: 2 }, Low { n: 1 }))), End(Low { n: 3 }), End(Low { n: 1 })]
"
            .into(),
        ),
        (
            r#"@derive(Eq)
enum Nest[T] { End(T), More(Nest[(T, T)]) }
impl[T: Ord] Ord for Nest[T] {
  fn cmp(self: Nest[T], other: Nest[T]) -> Int {
    match (self, other) {
      (End(a), End(b)) => b.cmp(a),
      (More(a), More(b)) => a.cmp(b),
      (End(_), More(_)) => 1,
      (More(_), End(_)) => -1,
    }
  }
}
fn main() effects { Console } {
  println([End('a'), More(End(('a', 'b'))), End('c'), More(End(('b', 'b')))].sorted())
}
"#
            .into(),
            "[More(End(('b', 'b'))), More(End(('a', 'b'))), End('c'), End('a')]\n".into(),
        ),
    ] {
        cli.source(&source);
        for target in ["interpreter", "native", "js"] {
            let out = cli.finish(&["run", "main.shiki", "--target", target]);
            assert_eq!(text(out), expected, "{target}: {source}");
        }
        for target in ["wasm-gc", "wasip2"] {
            let out = cli.finish(&["build", "main.shiki", "--target", target, "-o", "out.wasm"]);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{target}: {source}");
            assert!(error.contains("SHK-B001"), "{target}: {error}\n{source}");
        }
    }
    // An array has no `Ord`, so neither has a type that holds one. Only the
    // host checks the fields of a derived type.
    let source = "@derive(Eq, Ord)\nenum Nest[T] { End(T), More(Nest[Array[T]]) }\nfn main() {}\n";
    assert_eq!(cli.error(source, true).0, "SHK-T007");
}
