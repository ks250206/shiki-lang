//! ADR 0359: the practical library additions, interpolation widths with
//! precisions and thousands separators, and the `for (k, v) in m` hint give
//! the same result on every target and in both checkers.
#![cfg(not(target_family = "wasm"))]
#[cfg(not(shiki_embedded_stage2))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    process::{Command, Output},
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
            source[at("startByte")..at("endByte")].into(),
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
  let nan = 0.0 / 0.0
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

#[test]
fn diagnostics_agree_in_both_checkers() {
    let cli = Cli::new();
    let hint = "; a for loop over a map yields only its keys; use .iter() for (key, value) pairs";
    let main = |body: &str| format!("fn main() {{\n  {body}\n}}\n");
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
    let (code, message, at) = cli.error(&main("let d = Deque.from(5)"), false);
    assert_eq!(
        (code.as_str(), message.as_str(), at.as_str()),
        ("SHK-T001", "expected Array[_], found Int", "5")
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
}
"#,
    );
    let out = cli.run(&["lint", "main.shiki"]);
    let found = String::from_utf8(out.stderr).unwrap();
    let lines: Vec<&str> = found.lines().filter(|l| l.contains("SHK-W010")).collect();
    assert_eq!(lines.len(), 2, "{found}");
    assert!(lines[0].starts_with("main.shiki:3:14: warning[SHK-W010]: group_by_key groups only"));
    assert!(
        lines[1].starts_with("main.shiki:4:23: warning[SHK-W010]"),
        "{found}"
    );
}
