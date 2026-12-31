//! ADR 0359: the practical library additions, interpolation widths with
//! precisions and thousands separators, and the `for (k, v) in m` hint give
//! the same result on every target and in both checkers. Part 2 adds
//! simultaneous assignment, half-open ranges and array spreads.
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
            .env_remove("SHIKI_TEST_EMITTER")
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
            if start.elapsed() > Duration::from_secs(180) {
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
        // the driver's fallback to the older native backend.
        #[cfg(not(shiki_embedded_stage2))]
        {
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
                .env_remove("SHIKI_TEST_EMITTER")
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
fn named_key_edits_and_lookups_use_the_same_order() {
    // The order of names differs from the declaration order. Build through
    // map_put, then exercise the checked insert and both remove wrappers.
    Cli::new().agree(
        "@derive(Eq, Hash)\nenum Key { Z, A }\n",
        r#"  let old = Map.from([(Z, 1), (A, 2)])
  let edited = old.insert(A, 3).remove(Z).insert(Z, 4)
  println((old, edited, edited.get(A)))
  let keys = Set.from([Z, A]).remove(Z).insert(Z)
  println((keys, keys.contains(A), keys.intersection(Set.from([A]))))"#,
        "(Map{A: 2, Z: 1}, Map{A: 3, Z: 4}, Some(3))\n(Set{A, Z}, true, Set{A})\n",
    );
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
fn strview_scanners_keep_byte_offsets_across_many_pieces() {
    Cli::new().agree(
        "",
        r#"  let local v = "xx日🍎　é\r\n雪🍎z".view(1, 10).view(1, 9)
  let parts = v.split("🍎")
  assert parts.len() == 3 && parts[0].to_string() == "日" && parts[2].is_empty()
  assert parts[1].lines()[0].to_string() == "　é"
  assert parts[1].split_whitespace()[1].to_string() == "雪"
  assert v.split("")[2].to_string() == "🍎"
  for k in 1..=2 {
    let n = 20000 * k
    let chunks = "a,".repeat(n).as_view().split(",")
    assert chunks.len() == n + 1 && chunks[n - 1].to_string() == "a" && chunks[n].is_empty()
    let m = 8000 * k
    let words = "é　".repeat(m).as_view().split_whitespace()
    let rows = "雪\r\n".repeat(m).as_view().lines()
    assert words.len() == m && words[m - 1].to_string() == "é"
    assert rows.len() == m && rows[m - 1].to_string() == "雪"
    println((chunks.len(), words.len(), rows.len()))
  }"#,
        "(20001, 8000, 8000)\n(40001, 16000, 16000)\n",
    );
}

#[test]
fn collection_snapshots_and_utf8_windows() {
    let cli = Cli::new();
    cli.agree(
        "",
        r#"  let q = Deque.from(["a", "b", "c", "d", "e", "f", "g", "h", "i"])
  let (last, tail) = q.pop_back().unwrap()
  assert last == "i" && tail.back() == Some("h") && q.back() == Some("i")
  let mut d: Deque[Array[String]] = Deque.new()
  assert d.pop_front().is_none() && d.pop_back().is_none()
  for i in 0..<80 { d = d.push_back([i.to_string()]) }
  let snap = d
  let front = d.push_front(["new"])
  for i in 0..<120 {
    let (x, rest) = d.pop_front().unwrap()
    assert x == [i.to_string()]
    d = rest.push_back([(i + 80).to_string()])
  }
  assert snap.front() == Some(["0"]) && snap.back() == Some(["79"])
  assert front.front() == Some(["new"]) && front.len() == 81
  assert d.get(-1).is_none() && d.get(80).is_none()
  assert d.iter().collect()[43] == ["163"]
  for i in 0..<80 {
    let (x, rest) = d.pop_back().unwrap()
    assert x == [(199 - i).to_string()]
    d = rest
  }
  assert d.is_empty() && snap.get(42) == Some(["42"])
  let m: SortedMap[Int, String] = SortedMap.new()
  let old = m.insert(4, "d").insert(2, "b").insert(3, "c").insert(1, "a")
  let changed = old.remove(4).insert(2, "B")
  assert old.get(2) == Some("b") && old.get(4) == Some("d")
  assert changed.range(1, 3).collect() == [(1, "a"), (2, "B")]
  let ss = SortedSet.from([3, 2, 1, 4])
  assert ss.remove(1).insert(5).range_inclusive(1, 4).collect() == [2, 3, 4]
  assert ss.min() == Some(1)
  let words = ["red", "aa", "one", "xx", "two"]
  let groups = words.group_by(fn(w: String) { w.len() })
  assert groups.get(3) == Some(["red", "one", "two"])
  let all = words.group_by(fn(w: String) { "x" })
  assert all.get("x") == Some(words)
  let none: Array[Int] = []
  assert none.group_by(fn(x: Int) { x }).len() == 0
  let a = Set.from([2, 0, 3])
  let b = Set.from([0, 2, -1])
  assert a.union(b) == Set.from([-1, 0, 2, 3])
  assert a.intersection(b) == Set.from([0, 2])
  assert a.difference(b) == Set.from([3])
  assert a.len() == 3 && b.len() == 3
  println((snap.len(), changed.len(), groups.len()))"#,
        "(80, 3, 2)\n",
    );
    cli.agree(
        "fn scan(local v: StrView) -> Int { v.trim().len() }",
        r#"  let local v = "x　🪐é世é　y".view(1, 7)
  assert scan(v) == 4
  let t = v.trim()
  assert t.starts_with("🪐") && t.ends_with("é") && t.contains("é世")
  assert t.find("é") == Some(1) && t.rfind("é") == Some(3)
  assert t.strip_prefix("🪐").unwrap().to_string() == "é世é"
  assert t.strip_suffix("é").unwrap().to_string() == "🪐é世"
  assert t.view(1, 3).split("é")[1].to_string() == "世"
  assert t.split("").len() == 6 && t.rfind("") == Some(4)
  let e = t.view(1, 1)
  assert e.trim().is_empty() && e.contains("") && e.split("").len() == 2
  println(t)"#,
        "🪐é世é\n",
    );
}

#[test]
fn bulk_push_aliases_and_hex_boundaries() {
    let cli = Cli::new();
    cli.agree(
        "",
        r#"  // Keeping an alias across a push loop must disable buffer reuse.
  let mut signal: Array[F64] = []
  for i in 0..<8 { signal = signal.push(i.to_f64()) }
  let before = signal
  for i in 8..<16 { signal = signal.push(i.to_f64()) }
  assert before.len() == 8 && signal.len() == 16
  assert before.add_scaled(-1.0, before)[7] == 0.0 && before[7] == 7.0
  assert signal.fft().unwrap().len() == 16
  println(before.len())"#,
        "8\n",
    );
    cli.agree(
        "import std.bytes",
        r#"  assert bytes.hex([0, 10, 171, 255]).unwrap() == "000aabff"
  assert bytes.from_hex("000aABfF").unwrap() == [0, 10, 171, 255]
  assert bytes.from_hex("").unwrap().is_empty() && bytes.hex([]).unwrap() == ""
  assert bytes.from_hex("a").is_err() && bytes.from_hex("0z").is_err()
  assert bytes.from_hex("🪐").is_err() && bytes.hex([-1]).is_err() && bytes.hex([256]).is_err()
  println("ok")"#,
        "ok\n",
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

/// #1114 and #1130: the count and the output of `repeat` have the limit
/// 1,048,576 on every target, also for an empty text, and the check itself
/// does not overflow.
#[test]
fn repeat_limits() {
    let cli = Cli::new();
    let targets = targets();
    cli.agree(
        "",
        r#"  println(("".repeat(1048576).len(), "a".repeat(1048576).len(), "é".repeat(524288).len(), "ab".repeat(0)))"#,
        "(0, 1048576, 524288, \"\")\n",
    );
    for call in [
        "\"ab\".repeat(Int.MAX)",
        "\"ab\".repeat(4611686018427387905)",
        "\"ab\".repeat(524289)",
        "\"\".repeat(10_000_000)",
        "\"\".repeat(1048577)",
        "\"\".repeat(-1)",
        "\"a\".repeat(Int.MIN)",
    ] {
        cli.source(&format!(
            "fn main() effects {{ Console }} {{\n  println(\"before\")\n  println({call}.len())\n}}\n"
        ));
        for target in &targets {
            let out = cli.run(&["run", "main.shiki", "--target", target]);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{target}: {call}");
            assert_eq!(out.stdout, b"before\n", "{target}: {call}");
            assert!(
                error.contains("main.shiki:3:")
                    && error.contains("SHK-R007")
                    && error.contains("invalid string count or output exceeds 1 MiB"),
                "{target}: {call}: {error}"
            );
        }
    }
}

/// #1130: both checkers have the built-in `cmp` of the floating-point types.
/// Every NaN is equal and comes last, and -0 comes before +0.
#[test]
fn float_cmp() {
    let cli = Cli::new();
    let body = r#"  let nan = 0.0 / 0.0
  println((1.0.cmp(2.0), 2.0.cmp(1.0), 1.0.cmp(1.0), (-0.0).cmp(0.0)))
  println((nan.cmp(1.0), 1.0.cmp(nan), nan.cmp(-nan), (1.0 / 0.0).cmp(nan)))
  println((1.0f32.cmp(2.0f32), nan.to_f32().cmp(1.0f32), (-0.0f32).cmp(0.0f32)))
  println([2.0, nan, -1.0, 0.0].sort_by(fn(a, b) { a.cmp(b) }))"#;
    let expected = "(-1, 1, 0, -1)\n(1, -1, 0, -1)\n(-1, 1, -1)\n[-1, 0, 2, NaN]\n";
    cli.agree("", body, expected);
    // F16 and BF16 take the older JavaScript backend.
    let half = "  println((1.0.to_f16().cmp(2.0.to_f16()), 2.0.to_bf16().cmp(1.0.to_bf16()), 1.0.cmp(0.0 / 0.0)))";
    cli.agree("", half, "(-1, 1, -1)\n");
    for body in [body, half] {
        cli.source(&format!("fn main() effects {{ Console }} {{\n{body}\n}}\n"));
        let mut stage0 = cli.command(&["run", "main.shiki"]);
        let out = stage0
            .env_remove("SHIKI_STAGE2_BIN")
            .env("SHIKI_FRONTEND", "stage0")
            .output()
            .unwrap();
        assert_eq!(
            text(out),
            if body == half {
                "(-1, 1, -1)\n"
            } else {
                expected
            }
        );
    }
}

/// #1133: character references follow the HTML Standard, except that an
/// unknown or unterminated reference stays as it is written.
#[test]
fn html_unescape_references() {
    Cli::new().agree(
        "import std.html",
        r##"  println(html.unescape("&#65;&#x1F600;&#X27;&#39;&amp;&lt;&gt;&quot;"))
  println(html.unescape("&amp;#65; &#38;lt;"))
  println(html.unescape("&#0;&#xD800;&#xDFFF;&#1114112;&#99999999999999999999999;&#xFFFFFFFFFFFFFFFFFFFF;") == "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}")
  println(html.unescape("&#128;&#x92;&#0000000000000000000000065;"))
  println(html.unescape("&#;&#x;&#12a;&#xg;&#-5;&#+5;&# 65;&#65 &nope; & &"))
  println(html.unescape(html.escape("<a href='x'>&amp;</a>")))"##,
        "A😀''&<>\"\n&#65; &lt;\ntrue\n€’A\n&#;&#x;&#12a;&#xg;&#-5;&#+5;&# 65;&#65 &nope; & &\n<a href='x'>&amp;</a>\n",
    );
}

/// #1133: the `Bytes` forms give the octets of the `Array[Int]` forms.
#[test]
fn bytes_forms_of_binary_modules() {
    Cli::new().agree(
        "import std.binary\nimport std.bytes\nimport std.compress\nimport std.msgpack\nimport std.protobuf\nimport std.serde\nimport std.session",
        r#"  let value = serde.List([serde.Int(1), serde.Text("é")])
  println(binary.to_cbor_bytes(value).unwrap().to_array() == binary.to_cbor(value).unwrap())
  println(binary.from_cbor_bytes(binary.to_cbor_bytes(value).unwrap()) == Ok(value))
  println(binary.reader_bytes(bytes.from_array([1, 2]).unwrap()).unwrap().read_u16_be().unwrap().0)
  let raw = bytes.from_array([9, 8]).unwrap()
  let fields = [protobuf.varint(1, 150), protobuf.bytes_field(2, raw)]
  let encoded = protobuf.encode_fields_bytes(fields).unwrap()
  println(encoded.to_array())
  println(protobuf.decode_fields_bytes(encoded) == Ok(fields))
  println(protobuf.varint_to_bytes(300).to_array())
  let key = bytes.Bytes.filled(32, 7).unwrap()
  let token = session.sign_bytes(key, "abc", 120).unwrap()
  println((session.verify_bytes(key, token, 119), session.verify_bytes(key, token, 121).is_err()))
  println(token == session.sign(key.to_array(), "abc", 120).unwrap())
  println(compress.gunzip_bytes(compress.gzip_bytes(raw).unwrap()).unwrap() == raw)
  println(msgpack.object([("k", msgpack.Int(1))]) == msgpack.Dict([(msgpack.Str("k"), msgpack.Int(1))]))"#,
        "true\ntrue\n258\n[8, 150, 1, 18, 2, 9, 8]\ntrue\n[172, 2]\n(Ok(\"abc\"), true)\ntrue\ntrue\ntrue\n",
    );
}

/// #1133: `BigFloat` has forms that take the operand alone, and `Expr` reads
/// its variables from a map.
#[test]
fn bigfloat_defaults_and_expression_maps() {
    Cli::new().agree(
        "import std.exact\nimport std.expr",
        r#"  let a = exact.bigfloat("1", 53, exact.HalfEven).unwrap()
  let b = exact.bigfloat("3", 100, exact.HalfEven).unwrap()
  println((a.add_default(b), a.sub_default(b), a.mul_default(b)))
  println(a.div_default(b) == a.div(b, 100, exact.HalfEven) && b.div_default(a) == Ok(b))
  println(a.div_default(b) == a.div(b, 53, exact.HalfEven))
  println(a.div_default(a.sub_default(a).unwrap()))
  let e = expr.parse("a * x + 1").unwrap()
  let vars = Map.new().insert("a", 2.0).insert("x", 3.0)
  println((e.eval_map(vars), e.eval([("a", 2.0), ("x", 3.0)])))
  println(e.eval_map(vars.remove("x")))"#,
        "(Ok(4), Ok(-2), Ok(3))\ntrue\nfalse\nErr(\"division by zero\")\n(Ok(7), Ok(7))\nErr(\"unbound variable: x\")\n",
    );
}

/// #1162: NumPy operations propagate NaN and infinities.
#[test]
fn numpy_propagates_non_finite_values() {
    Cli::new().agree(
        "import std.numpy as np\nfn show(r: Result[np.NDArray, String]) -> String { match r { Ok(a) => np.values(a).to_string(), Err(e) => e } }",
        r#"  let nan = 0.0 / 0.0
  let inf = 1.0 / 0.0
  let a = np.array([1.0, nan, -inf, 4.0], [2, 2]).unwrap()
  let b = np.array([1.0, 2.0, 3.0, 4.0], [2, 2]).unwrap()
  println((np.all_finite(a), np.all_finite(b), b.all_finite(), np.all_finite(np.array([], [0]).unwrap())))
  println(np.all_finite(np.slice(a, 1, 0, 1, 1).unwrap()))
  println((show(np.exp(np.array([1000.0, -inf, nan], [3]).unwrap())), show(np.sqrt(np.array([-1.0, 4.0, inf], [3]).unwrap()))))
  println((show(np.abs(a)), show(np.map(a, fn(v: F64) { v + 1.0 }))))
  println((show(np.sum(a, None)), show(np.sum(a, Some(0))), show(np.mean(a, Some(1)))))
  println((show(np.max(a, Some(0))), show(np.min(a, Some(0))), show(np.max(a, None)), show(np.argmax(a, None)), show(np.argmax(a, Some(1)))))
  println((show(np.divide(b, np.array([0.0, 2.0], [2]).unwrap())), show(np.divide(np.array([0.0], [1]).unwrap(), np.array([0.0], [1]).unwrap()))))
  println(show(np.sum(np.array([1.0e308, 1.0e308], [2]).unwrap(), None)))
  println(show(np.matmul(a, b)))
  println(show(np.mean(np.array([inf, 1.0, 1.0, -inf, inf, 2.0], [2, 3]).unwrap(), Some(1))))
  println((show(np.max(np.array([], [0]).unwrap(), None)).len() > 0, show(np.solve(a, b))))"#,
        "(false, true, true, true)\nfalse\n(\"[inf, 0, NaN]\", \"[NaN, 2, inf]\")\n(\"[1, NaN, inf, 4]\", \"[2, NaN, -inf, 5]\")\n(\"[NaN]\", \"[-inf, NaN]\", \"[NaN, -inf]\")\n(\"[1, NaN]\", \"[-inf, NaN]\", \"[NaN]\", \"[1]\", \"[1, 1]\")\n(\"[inf, 1, inf, 2]\", \"[NaN]\")\n[inf]\n[NaN, NaN, -inf, -inf]\n[inf, NaN]\n(true, \"non-finite linear algebra result\")\n",
    );
}

/// #1162: `to_exponential` rounds like `to_fixed`, with the same digits.
#[test]
fn exponential_notation() {
    Cli::new().agree(
        "import std.math",
        r#"  for v in [1e308, 1e-14, 0.0, -0.0, 1234.5678, -9.995, 5e-324] { println((v.to_exponential(3), v.to_exponential(0))) }
  println(1e-14.to_exponential(18))
  println((1.0.to_exponential(-1), 1.0.to_exponential(19), 1.0.to_exponential(Int.MIN), 1.0.to_exponential(Int.MAX)))
  println(((0.0 / 0.0).to_exponential(2), (1.0 / 0.0).to_exponential(2), (-1.0 / 0.0).to_exponential(2)))
  println(2.5.to_exponential(1) == 2.5.format(".1e"))"#,
        "(Some(\"1.000e308\"), Some(\"1e308\"))\n(Some(\"1.000e-14\"), Some(\"1e-14\"))\n(Some(\"0.000e0\"), Some(\"0e0\"))\n(Some(\"-0.000e0\"), Some(\"-0e0\"))\n(Some(\"1.235e3\"), Some(\"1e3\"))\n(Some(\"-9.995e0\"), Some(\"-1e1\"))\n(Some(\"4.941e-324\"), Some(\"5e-324\"))\nSome(\"9.999999999999999988e-15\")\n(None, None, None, None)\n(None, None, None)\ntrue\n",
    );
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

/// `String.replacen` enforces the 16 MiB native/interpreter limit and 1 MiB
/// Wasm limit before allocating, respecting the requested match count.
#[test]
fn replacen_respects_count_and_target_limits() {
    const MIB: usize = 1 << 20;
    let cli = Cli::new();
    let over = |size: u64, limit: usize| {
        format!(
            "String.replacen output is {size} bytes, over the limit of {limit} bytes ({} MiB)",
            limit >> 20
        )
    };
    let program = |mib: usize, call: &str| {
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
    for target in ["interpreter", "native"] {
        for (mib, call, expected) in [
            (2, r#"text.replacen("0", "1", 5)"#, 2 * MIB),
            (16, r#"text.replacen("0", "1", 5)"#, 16 * MIB),
            (16, r#"text.replacen("0", "00", 0)"#, 16 * MIB),
        ] {
            program(mib, call);
            let out = cli.run(&["run", "main.shiki", "--target", target]);
            assert_eq!(
                text(out),
                format!("before\n{expected}\n"),
                "{target}: {call}"
            );
        }
        program(16, r#"text.replacen("0", "00", 1)"#);
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{target}: replacen +1");
        assert_eq!(text_of(&out.stdout), "before\n", "{target}: replacen +1");
        assert!(
            error.contains("SHK-R007") && error.contains(&over((16 * MIB + 1) as u64, 16 * MIB)),
            "{target}: {error}"
        );
        // Pre-allocation check rejects huge expansions (> 32-bit) without OOM.
        cli.source(
            r#"fn main() effects { Console } {
  let s = "a".repeat(65536)
  println("before")
  println(s.replacen("a", s, 65536).byte_len())
}
"#,
        );
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{target}: huge replacen");
        assert_eq!(text_of(&out.stdout), "before\n", "{target}: huge replacen");
        assert!(
            error.contains("SHK-R007") && error.contains(&over(1u64 << 32, 16 * MIB)),
            "{target}: {error}"
        );
    }
    for target in targets() {
        if !target.starts_with("wasm") && target != "wasip2" {
            continue;
        }
        program(1, r#"text.replacen("0", "1", 5)"#);
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert_eq!(text(out), format!("before\n{MIB}\n"), "{target}");
        program(1, r#"text.replacen("0", "00", 1)"#);
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{target}: wasm replacen +1");
        assert_eq!(text_of(&out.stdout), "before\n", "{target}");
        assert!(
            error.contains("SHK-R007") && error.contains(&over((MIB + 1) as u64, MIB)),
            "{target}: {error}"
        );
    }
}

/// `String.eq_ignore_case` matches interpreter semantics on strings larger
/// than 1 MiB without returning a false positive or leaving a stale diagnostic.
#[test]
fn eq_ignore_case_handles_oversized_strings_without_stale_diagnostics() {
    let cli = Cli::new();
    cli.source(
        r#"fn main() effects { Console } {
  let half_a = "a".repeat(600000)
  let half_b = "b".repeat(600000)
  let half_u = "A".repeat(600000)
  let a = half_a + half_a
  let b = half_b + half_b
  let u = half_u + half_u
  println(a.eq_ignore_case(b))
  println(a.eq_ignore_case(u))
  println(("é" + a).eq_ignore_case("é" + b))
  println(("É" + a).eq_ignore_case("é" + u))
  println((a + "İ").eq_ignore_case(u + "i\u{0307}"))
  println((a + "İ").eq_ignore_case(u + "i"))
  println((a + " ΟΔΥΣΣΕΥΣ").eq_ignore_case(u + " οδυσσευς"))
  println((a + "\u{212A}").eq_ignore_case(u + "k"))
}
"#,
    );
    let expected = "false\ntrue\nfalse\ntrue\ntrue\nfalse\ntrue\ntrue\n";
    for target in targets() {
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert_eq!(text(out), expected, "{target}");
    }
    // Verify no stale diagnostic is recorded when comparing oversized strings.
    cli.source(
        r#"fn main() effects { Console } {
  let half_a = "a".repeat(600000)
  let half_b = "b".repeat(600000)
  let a = half_a + half_a
  let b = half_b + half_b
  println(a.eq_ignore_case(b))
  panic("clean")
}
"#,
    );
    for target in targets() {
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{target}");
        assert_eq!(text_of(&out.stdout), "false\n", "{target}");
        assert!(
            error.contains("clean") && !error.contains("SHK-R007") && !error.contains("to_lower"),
            "{target}: {error}"
        );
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

/// `format` writes a non-finite value as `println` does and only pads it
/// (#1130). backends.rs covers a template held in a variable.
#[test]
fn format_writes_non_finite_values() {
    let cli = Cli::new();
    cli.agree(
        "",
        r#"  let nan = 0.0 / 0.0
  let inf = 1.0 / 0.0
  println(format("[{:.2}] [{:.2}] [{:.2}] [{:.2}]", inf, -inf, nan, 1.5))
  println(format("[{:>8.2}] [{:<8.2}] [{:^8.2}] [{:*>8.2}] [{:8.2}]", inf, -inf, nan, inf, nan))
  println(format("[{:08.2}] [{:08.2}] [{:+.2}] [{:+.2}]", inf, -inf, inf, -inf))
  println(format("[{:e}] [{:.2e}] [{:E}] [{:g}] [{:.3G}] [{:.2f}]", inf, -inf, nan, inf, -inf, nan))
  println(format("[{:,.2}] [{:>6.0}]", -inf, nan))
  println((inf.format(".2"), nan.format("8.2"), inf.to_fixed(2)))"#,
        "[inf] [-inf] [NaN] [1.50]
[     inf] [-inf    ] [  NaN   ] [*****inf] [     NaN]
[00000inf] [-0000inf] [+inf] [-inf]
[inf] [-inf] [NaN] [inf] [-inf] [NaN]
[-inf] [   NaN]
(None, None, None)
",
    );
}

/// The rendering of interpolated fields never changes the public `.format()`.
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
    for target in ["interpreter", "native", "js", "wasm-gc", "wasip2"] {
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert_eq!(
            text(out),
            "(Some(\"~~42\"), Some(\"42~~\"), None, None)\n(None, None, None, None)\n(Some(\"    1.50\"), Some(\"1,234,567\"))\n[inf] [     inf]\n",
            "{target}"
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

// The fixed field and the parameter coincide only at the outermost level.
// The bundled Wasm runner supports these types even though WasmGC cannot
// materialize the unbounded sequence of tuple instantiations.
fn check_nested_order(source: &str, expected: &str) {
    let cli = Cli::new();
    cli.source(source);
    let mut targets = vec!["interpreter", "native", "js"];
    let runner = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/wasm32-wasip1/release/shiki.wasm");
    if (cfg!(shiki_providers) || runner.is_file())
        && Command::new("wasmtime").arg("--version").output().is_ok()
    {
        targets.push("wasm");
    } else {
        assert!(
            std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "missing Wasm runner or Wasmtime"
        );
    }
    for target in targets {
        let out = cli.finish(&["run", "main.shiki", "--target", target]);
        assert_eq!(text(out), expected, "{target}: {source}");
    }
}

#[test]
fn nested_order_preserves_fixed_key() {
    check_nested_order(
        r#"@derive(Eq)
struct Key { n: Int }
impl Ord for Key { fn cmp(self: Key, other: Key) -> Int { other.n.cmp(self.n) } }
@derive(Eq, Ord)
enum Nest[T] { End, More(Key, T, Nest[(T, T)]) }
fn main() effects { Console } {
  let a = Key { n: 1 }
  let b = Key { n: 2 }
  let x: Nest[Key] = More(a, a, More(a, (a, b), End))
  let y: Nest[Key] = More(a, a, More(b, (a, b), End))
  println(x.cmp(y))
  println(y.cmp(x))
}
"#,
        "1\n-1\n",
    );
}

#[test]
fn nested_order_preserves_fixed_int() {
    check_nested_order(
        r#"@derive(Eq, Ord)
enum Perfect[T] { Zero(T), Succ(Int, Perfect[(T, T)]) }
fn main() effects { Console } {
  let x: Perfect[Int] = Succ(0, Succ(1, Zero(((1, 2), (3, 4)))))
  let y: Perfect[Int] = Succ(0, Succ(2, Zero(((1, 2), (3, 4)))))
  println(x.cmp(y))
  println(y.cmp(x))
}
"#,
        "-1\n1\n",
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

/// ADR 0359, Part 2. `trap` runs `body` on every target: each writes
/// `stdout`, then stops with `error`.
fn trap(cli: &Cli, body: &str, stdout: &str, error: &str) {
    cli.source(&format!("fn main() effects {{ Console }} {{\n{body}\n}}\n"));
    stops(cli, body, stdout, error);
}

fn stops(cli: &Cli, body: &str, stdout: &str, error: &str) {
    for target in ["interpreter", "native", "js", "wasm-gc", "wasip2"] {
        if target == "wasip2" && Command::new("wasmtime").arg("--version").output().is_err() {
            continue;
        }
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert!(!out.status.success(), "{target}: {body}");
        let written = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(written, stdout, "{target}: {body}");
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(message.contains(error), "{target}: {body}\n{message}");
    }
}

#[test]
fn simultaneous_assignment() {
    let cli = Cli::new();
    cli.agree(
        r#"struct P { x: Int, y: Int, items: Array[Int] }
fn pair() -> (Int, String) { (7, "seven") }
fn show(s: String) -> Int effects { Console } { println(s)
  s.len() }"#,
        r#"  let mut a = 1
  let mut b = 2
  (a, b) = (b, a)
  println(f"{a} {b}")
  let mut xs = [10, 20, 30]
  let i = 0
  let j = 2
  (xs[i], xs[j]) = (xs[j], xs[i])
  println(xs)
  let mut s = ""
  (a, s) = pair()
  println(f"{a} {s}")
  let mut p = P { x: 1, y: 2, items: [1, 2, 3] }
  (p.x, p.y, p.items[1]) = (p.y, p.x, p.items[0] + 40)
  println(p)
  let mut g = [[1, 2], [3, 4]]
  (g[0][1], g[1][0]) = (g[1][0], g[0][1])
  println(g)
  (g[0], g[1]) = (g[1], g[0],)
  println(g)
  (xs[1], xs[1]) = (5, 6)
  println(xs)
  let mut o: Option[Int] = Some(1)
  let mut f = 1.5
  (o, f) = (None, 2.5)
  println(o)
  println(f)
  let mut fib = (0, 1)
  let mut u = 0
  let mut v = 1
  for _ in 0..<10 { (u, v) = (v, u + v) }
  println(u)
  (xs[show("l")], xs[show("lr")]) = (show("r1"), show("r22"))
  println(xs)
  let mut k = 0
  (k, xs[k]) = (2, 99)
  println(f"{k} {xs}")
  (xs, xs[0]) = ([7, 8], 9)
  println(xs)
}
fn i2(a: Int) -> Int { a "#,
        r#"2 1
[30, 20, 10]
7 seven
P { items: [1, 41, 3], x: 2, y: 1 }
[[1, 3], [2, 4]]
[[2, 4], [1, 3]]
[30, 6, 10]
None
2.5
55
l
lr
r1
r22
[30, 2, 3]
2 [99, 2, 3]
[9, 8]
"#,
    );
    cli.agree(
        r#""#,
        r#"  let mut xs = [1, 2, 3]
  let mut g = [[1, 2, 3], [4]]
  (xs[0], xs[2]) = { xs = [7, 8, 9, 10]
    (xs[3], 9) }
  println(xs)
  (g[0], g[0][2]) = ([7, 7, 7], 5)
  println(g)
  (xs[1], xs) = (5, [1])
  println(xs)
  (
    xs[0], // first
    g[1][0],
  ) = (2, xs[0])
  println(f"{xs} {g}")
  let mut k = 0
  (xs[k], k) = (k + 4, k + 1)
  println(f"{xs} {k}")
  (xs[{ k = 0
    k }], g[k]) = (8, xs)
  println(f"{xs} {g}")
  let mut t = (1, "a")
  let mut u = (t, 5)
  (t, u) = (u.0, (t, 6))
  println(f"{t} {u}")
  let mut ys = [1, 2]
  (ys[0], ys[1], k) = if k == 0 { ys = [3, 4]
    (ys[1], ys[0], 9) } else { (0, 0, 0) }
  println(f"{ys} {k}")"#,
        r#"[10, 8, 9, 10]
[[7, 7, 5], [4]]
[1]
[2] [[7, 7, 5], [1]]
[4] 1
[8] [[4], [1]]
(1, "a") ((1, "a"), 6)
[4, 3] 9
"#,
    );
    // An index is checked as it is evaluated, before the right side runs.
    trap(
        &cli,
        r#"  let at = fn(n: Int) effects { Console } {
    println(f"index {n}")
    n
  }
  let mut xs = [1, 2, 3]
  defer { println(xs) }
  (xs[at(0)], xs[at(3)], xs[at(1)]) = (at(7), at(8), at(9))"#,
        "index 0\nindex 3\n[1, 2, 3]\n",
        "error[SHK-R007]: index 3 out of bounds for length 3",
    );
    // The right side, or an earlier target, can shorten the array. The
    // failed statement still writes nothing.
    trap(
        &cli,
        "  let mut xs = [1, 2, 3]\n  defer { println(xs) }\n  (xs[0], xs[2]) = { xs = [7]\n    (8, 9) }",
        "[7]\n",
        "error[SHK-R007]: index 2 out of bounds for length 1",
    );
    trap(
        &cli,
        "  let mut xs = [1, 2, 3]\n  defer { println(xs) }\n  (xs, xs[2]) = ([1], 5)",
        "[1, 2, 3]\n",
        "error[SHK-R007]: index 2 out of bounds for length 1",
    );
    trap(
        &cli,
        "  let mut g = [[1, 2], [3]]\n  defer { println(g) }\n  (g[0], g[0][1]) = ([4], 5)",
        "[[1, 2], [3]]\n",
        "error[SHK-R007]: index 1 out of bounds for length 1",
    );
}

/// A statement that stops assigns none of its places, whichever variables
/// they belong to and whatever order they are written in.
#[test]
fn failed_simultaneous_assignment_writes_nothing() {
    let cli = Cli::new();
    let short = "error[SHK-R007]: index 1 out of bounds for length 1";
    for (state, step, stdout) in [
        (
            "let mut a = 0\n  let mut xs = [1, 2]\n  defer { println(a) }",
            "(a, xs[1]) = { xs = [7]; (42, 9) }",
            "0\n",
        ),
        (
            "let mut a = 0\n  let mut xs = [1, 2]\n  let mut ys = [3]\n  let mut p = P { x: 4 }\n  defer { println(f\"{a} {xs} {ys} {p.x}\") }",
            "(ys[0], p.x, xs[0], xs[1], a) = { (xs) = [7]; (8, 8, 8, 9, 42) }",
            "0 [7] [3] 4\n",
        ),
        (
            "let mut g = [[1, 2]]\n  let mut xs = [1, 2]\n  defer { println(f\"{g} {xs}\") }",
            "(xs[0], g[0], g[0][1]) = (5, [6], 7)",
            "[[1, 2]] [1, 2]\n",
        ),
        // Both containers can fail: the first keeps its value as well.
        (
            "let mut xs = [1, 2]\n  let mut ys = [1, 2]\n  defer { println(f\"{xs} {ys}\") }",
            "(xs[0], ys[1]) = { xs = [3]; ys = [4]; (8, 9) }",
            "[3] [4]\n",
        ),
    ] {
        cli.source(&format!(
            "struct P {{ x: Int }}\nfn main() effects {{ Console }} {{\n  {state}\n  {}\n}}\n",
            step.replace("; ", "\n    ")
        ));
        stops(&cli, step, stdout, short);
    }
    // The order of the writes to one variable still decides its value.
    cli.agree(
        "struct P { x: Int }",
        r#"  let mut a = 0
  let mut xs = [1, 2]
  let mut p = P { x: 1 }
  (a, xs[1], p.x, xs[0], xs[1]) = { xs = [7, 7]
    (42, 9, xs[0], 8, 6) }
  println(f"{a} {xs} {p.x}")
  let mut i0 = [1, 2]
  (i0, i0[0]) = ([7, 8], 9)
  println(i0)
  let mut idx0 = [1, 2]
  let mut stage_idx0 = [3, 4]
  (idx0, stage_idx0, idx0[1], stage_idx0[0]) = ([5, 5], [6, 6], stage_idx0[0], idx0[1])
  println(f"{idx0} {stage_idx0}")"#,
        "42 [8, 6] 7\n[9, 8]\n[5, 3] [2, 6]\n",
    );
}

/// `(xs[i], xs[j]) = (xs[j], xs[i])` reads both elements before it writes,
/// so an array with one owner is updated in place.
#[cfg(not(shiki_embedded_stage2))]
#[test]
fn swaps_copy_no_array() {
    let cli = Cli::new();
    let counts = |shared: bool, step: &str, n: usize| {
        let keep = if shared { "let keep = xs" } else { "" };
        let last = if shared { "keep.len()" } else { "xs.len()" };
        cli.source(&format!(
            r#"fn main() effects {{ Console }} {{
  let mut xs = (0..<{n}).map(fn(i) {{ i.to_string() }}).collect()
  {keep}
  for i in 0..<{n} - 1 {{ {step} }}
  println(xs[{n} - 1])
  println({last})
}}
"#
        ));
        let exe = cli.dir.path().join("swap.exe");
        let out = Command::new(cli.dir.path().join("stage.exe"))
            .current_dir(cli.dir.path())
            .env("SHIKI_NATIVE_INSTRUMENT", "1")
            .args(["build", "main.shiki", "--target", "native", "-o"])
            .arg(&exe)
            .output()
            .unwrap();
        text(out);
        let out = Command::new(&exe)
            .env("SHIKI_NATIVE_COUNTS", "full")
            .output()
            .unwrap();
        let report = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(text(out).starts_with("0\n"));
        ["cow_count=", "cow_bytes=", "copy_bytes="].map(|key| {
            let at = report.find(&format!(" {key}")).unwrap() + key.len() + 1;
            let digits: String = report[at..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse::<usize>().unwrap()
        })
    };
    let swap = "(xs[i], xs[i + 1]) = (xs[i + 1], xs[i])";
    let by_hand = "let t = xs[i]\n    xs[i] = xs[i + 1]\n    xs[i + 1] = t";
    for n in [10, 1000] {
        let unique = counts(false, swap, n);
        assert_eq!(unique[..2], [0, 0], "{n}");
        assert_eq!(unique, counts(false, by_hand, n), "{n}");
        // Another owner costs one copy, not one for each swap.
        assert_eq!(counts(true, swap, n)[0], 1, "{n}");
    }
}

#[test]
fn half_open_ranges() {
    let cli = Cli::new();
    cli.agree(
        r#"fn mk() -> Array[Int] effects { Console } { println("mk")
  [1, 2, 3, 4] }
fn bound(n: Int) -> Int effects { Console } { println("bound")
  n }
struct H { xs: Array[Int] }"#,
        r#"  let a = [10, 20, 30, 40, 50]
  println(a[2..])
  println(a[..<2])
  println(a[..=2])
  println(a[5..])
  println(a[..<0])
  println(mk()[bound(1)..])
  println(mk()[..<bound(2)])
  let h = H { xs: a }
  println(h.xs[1 + 1..].len())
  println(a[1..][..<2][0])
  let s = "hello"
  println([a[..<1], a[4..]])
  println(a[a[..<1].len()..])
  let mut b = a
  println(b[{ b = [1]
    0 }..])
  println(a[
    3..
  ])
  let t = f"{a[3..]} {a[..=0]}"
  println(t)"#,
        r#"[30, 40, 50]
[10, 20]
[10, 20, 30]
[]
[]
mk
bound
[2, 3, 4]
mk
bound
[1, 2]
3
20
[[10], [50]]
[20, 30, 40, 50]
[10, 20, 30, 40, 50]
[40, 50]
[40, 50] [10]
"#,
    );
    cli.agree(
        r#""#,
        r#"  let a = [1, 2, 3]
  let s = "あいう"
  println(a[3..])
 println(a[..<0])
 println(a[..=2])
 println(a[..=0 - 1])
 println(s[1..])
 println(s[..<2])
 println(s[..=2])
 println(s[1..][..=0])
 println([[1,2],[3,4]][1][1..])
 println([1,2,3,4].iter().collect()[2..])"#,
        r#"[]
[]
[1, 2, 3]
[]
いう
あい
あいう
い
[4]
[3, 4]
"#,
    );
    // The same error as the range with both ends.
    for (value, index) in [
        ("[1, 2, 3]", "[4..]"),
        ("\"あいう\"", "[4..]"),
        ("[1, 2, 3]", "[..<4]"),
        ("[1, 2, 3]", "[0..<4]"),
        ("\"あいう\"", "[..=3]"),
        ("[1, 2, 3]", "[..=Int.MAX]"),
        ("[1, 2, 3]", "[0 - 1..]"),
    ] {
        trap(
            &cli,
            &format!("  let a = {value}\n  println(a.len())\n  println(a{index})"),
            "3\n",
            "error[SHK-R003]: slice range out of bounds",
        );
    }
}

#[test]
fn array_spreads() {
    let cli = Cli::new();
    cli.agree(
        r#"struct P { x: Int }
fn say(s: String, xs: Array[Int]) -> Array[Int] effects { Console } { println(s)
  xs }
fn one(s: String) -> Int effects { Console } { println(s)
  7 }
const BASE: Array[Int] = [1, 2]"#,
        r#"  let a = [1, 2]
  println([0, ..a, 3])
  println([..a])
  println([..a, ..a])
  println([..a, 9, 8, ..a, 7])
  println([one("first"), ..say("mid", a), one("last"), ..say("end", [])])
  let e: Array[Int] = []
  println([..e])
  println([..e, ..e].len())
  println([1.5, ..[0.1, 0.2], 2.0])
  println(["x", ..["y", "z"]])
  println([true, ..[false]])
  println([Some(1), ..[None, Some(3)]])
  println([None, ..[Some("q")]])
  println([P { x: 1 }, ..[P { x: 2 }]])
  println([[1], ..[[2, 3], []]])
  println([(1, "a"), ..[(2, "b")]])
  println(['a', ..['b']])
  println([..[1, 2, 3].iter().map(fn(x) { x * x }).collect(), 0])
  println([
    0, // zero
    ..a,
    3,
  ])
  let mut u = [..a]
  u[0] = 100
  println(f"{a} {u}")
  let mut p = [1, 2, 3, 4]
  (p[0], p[3]) = ([..p, 5][4], p[1..][0])
  println(p)
  println([..p[..<1], 77, ..p[1..]])"#,
        r#"[0, 1, 2, 3]
[1, 2]
[1, 2, 1, 2]
[1, 2, 9, 8, 1, 2, 7]
first
mid
last
end
[7, 1, 2, 7]
[]
0
[1.5, 0.1, 0.2, 2]
["x", "y", "z"]
[true, false]
[Some(1), None, Some(3)]
[None, Some("q")]
[P { x: 1 }, P { x: 2 }]
[[1], [2, 3], []]
[(1, "a"), (2, "b")]
['a', 'b']
[1, 4, 9, 0]
[0, 1, 2, 3]
[1, 2] [100, 2]
[5, 2, 3, 2]
[5, 77, 2, 3, 2]
"#,
    );
    cli.agree(
        r#"fn rotate[T](xs: Array[T]) -> Array[T] { if xs.is_empty() { [] } else { [..xs[1..], xs[0]] } }
fn gcd(x: Int, y: Int) -> Int { let mut a = x
  let mut b = y
  while b != 0 { (a, b) = (b, a % b) }
  a }
fn perms(xs: Array[Int]) -> Array[Array[Int]] {
  if xs.len() <= 1 { return [xs] }
  let mut out: Array[Array[Int]] = []
  for i in 0..<xs.len() {
    for p in perms([..xs[..<i], ..xs[i + 1..]]) { out = [..out, [xs[i], ..p]] }
  }
  out
}
fn quick(xs: Array[Int]) -> Array[Int] {
  if xs.len() < 2 { return xs }
  let p = xs[0]
  let rest = xs[1..]
  [..quick(rest.iter().filter(fn(x) { x < p }).collect()), p, ..quick(rest.iter().filter(fn(x) { x >= p }).collect())]
}"#,
        r#"  println(rotate([1, 2, 3]))
  println(rotate(["a", "b"]))
  println(gcd(48, 18))
  println(perms([1, 2, 3]))
  println(quick([3, 1, 2, 5, 4, 3]))
  let f = fn(n: Int) {
    let mut a = 0
    let mut b = 1
    for _ in 0..<n { (a, b) = (b, a + b) }
    a
  }
  println(f(20))
  let mut a = 1
  let mut b = 2
  match a { 1 => { (a, b) = (b, a) }, _ => {} }
  println(f"{a}{b}{[a, ..[b]]}")
  let g = fn(xs: Array[Int]) { [0, ..xs] }
  println(g([1])[..=1])
  let mut s = "abc"
  let mut t = "xyz"
  (s, t) = (f"{t[..<1]}{s[1..]}", s)
  println(s + t)
  let mut m = [[0, 0, 0], [0, 0, 0]]
  (m[0][1], m[1][2]) = (5, 6)
  println(m)
  let mut e: Array[Int] = []
  let mut z: Option[Array[Int]] = None
  (e, z) = ([], Some([]))
  println(z)
  println("あいう"[1..] + "é😀x"[..<2])
  'outer: for i in 0..<3 { for j in 0..<3 { if i * j == 2 { (a, b) = (i, j)
    break 'outer } } }
  println(f"{a} {b}")
  let x = if a > 0 { [..[1], 2] } else { [] }
  println(x == [1, 2])
  let (h, k) = ([..x, 3], x[1..])
  println(h)
  println(k)"#,
        r#"[2, 3, 1]
["b", "a"]
6
[[1, 2, 3], [1, 3, 2], [2, 1, 3], [2, 3, 1], [3, 1, 2], [3, 2, 1]]
[1, 2, 3, 3, 4, 5]
6765
21[2, 1]
[0, 1]
xbcabc
[[0, 5, 0], [0, 0, 6]]
Some([])
いうé😀
1 2
true
[1, 2, 3]
[2]
"#,
    );
    cli.agree(
        r#"fn f() -> Array[Int] { comptime { let a = [1, 2]
  [0, ..a, 3] } }
fn g() -> Int { comptime { let mut a = 1
  let mut b = 5
  (a, b) = (b, a)
  a * 10 + b } }
fn h() -> Array[Int] { comptime { let a = [1, 2, 3]
  a[1..] } }"#,
        r#" println(f())
 println(g())
 println(h()) "#,
        r#"[0, 1, 2, 3]
51
[2, 3]
"#,
    );
    // Integers of another width have no Wasm representation.
    cli.source(
        "fn main() effects { Console } {\n  let xs: Array[U8] = [1, 2]\n  let ys: Array[U8] = [0, ..xs, 255]\n  println(ys)\n}\n",
    );
    for target in ["interpreter", "native", "js"] {
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert_eq!(text(out), "[0, 1, 2, 255]\n", "{target}");
    }
}

#[test]
fn practical_syntax_diagnostics() {
    let cli = Cli::new();
    let place = "expected a variable, field or element to assign";
    let twice =
        "is assigned twice in one simultaneous assignment; write each variable or field once";
    for (body, code, message, at) in [
        ("(a, b) = (1, 2, 3)", "SHK-T001", "", ""),
        (
            "(a, b) = (1, \"x\")",
            "SHK-T001",
            "expected Int, found String",
            "\"x\"",
        ),
        ("(a, b) = xs.len()", "SHK-T001", "", ""),
        (
            "(xs[\"x\"], b) = (2, 3)",
            "SHK-T001",
            "expected Int, found String",
            "\"x\"",
        ),
        ("(a, fixed) = (2, 3)", "SHK-T004", "", "fixed"),
        ("(ys[0], a) = (2, 3)", "SHK-T004", "", "ys"),
        ("(a, a) = (2, 3)", "SHK-N002", &format!("'a' {twice}"), "a"),
        (
            "(p.x, b, p.x) = (1, 2, 3)",
            "SHK-N002",
            &format!("'p.x' {twice}"),
            "p.x",
        ),
        ("(a, c) = (2, 3)", "SHK-N001", "", "c"),
        ("((a, b), b) = ((2, 3), 3)", "SHK-P001", "", ""),
        ("(a, 1) = (2, 3)", "SHK-P001", "", ""),
        ("(a, b) += (1, 2)", "SHK-P001", "", ""),
        ("((a, b)) += (10, 20)", "SHK-P001", place, "+="),
        ("(((a, b))) -= (10, 20)", "SHK-P001", place, "-="),
        ("((a, b)) = (1, 2)", "SHK-P001", place, "="),
        ("((a), b) = (1, 2)", "SHK-P001", place, "="),
        ("((xs)[0], b) = (1, 2)", "SHK-P001", place, "="),
        (
            "let z = xs[2..5]",
            "SHK-P001",
            "a range with an end uses `..<` (exclusive) or `..=` (inclusive)",
            "..",
        ),
        (
            "let z = xs[..5]",
            "SHK-P001",
            "a range with an end uses `..<` (exclusive) or `..=` (inclusive)",
            "..",
        ),
        (
            "let z = xs[..]",
            "SHK-P001",
            "a range needs an end: write `a[i..]`, `a[..<j]` or `a[..=j]`",
            "..",
        ),
        (
            "let r = 2..",
            "SHK-P001",
            "a range without an end is only an index: `a[i..]`",
            "..",
        ),
        ("let z = a[1..]", "SHK-T001", "", ""),
        (
            "let z = xs[\"a\"..]",
            "SHK-T001",
            "expected Int, found String",
            "\"a\"",
        ),
        ("let z = [..]", "SHK-P001", "", ""),
        (
            "let z = [0, ..a]",
            "SHK-T001",
            "expected Array[Int], found Int",
            "",
        ),
        (
            "let z = [\"s\", ..xs]",
            "SHK-T001",
            "expected String, found Int",
            "",
        ),
        (
            "let z = [..xs.iter()]",
            "SHK-T001",
            "expected Array[_], found Iterator[Int]; use .collect() to spread an iterator",
            "",
        ),
    ] {
        let source = format!(
            "struct P {{ x: Int }}\nfn main() {{\n  let mut a = 1\n  let mut b = 2\n  let mut xs = [1, 2]\n  let mut p = P {{ x: 1 }}\n  let fixed = 1\n  let ys = [1]\n  {body}\n}}\n"
        );
        let found = cli.error(&source, false);
        assert_eq!(found.0, code, "{body}: {}", found.1);
        if !message.is_empty() {
            assert_eq!(found.1, message, "{body}");
        }
        if !at.is_empty() {
            assert_eq!(found.2, at, "{body}");
        }
    }
    let spread = "const A: Array[Int] = [1]\nconst B: Array[Int] = [0, ..A]\nfn main() {}\n";
    let found = cli.error(spread, false);
    assert_eq!((found.0.as_str(), found.2.as_str()), ("SHK-C001", "..A"));
    assert!(
        found
            .1
            .starts_with("an array spread is not a constant expression")
    );

    // The frozen Stage 0 parser accepts none of the forms.
    for body in ["(a, b) = (b, a)", "a = xs[1..].len()", "xs = [0, ..xs]"] {
        let source = format!(
            "fn main() {{\n  let mut a = 1\n  let mut b = 2\n  let mut xs = [1]\n  {body}\n}}\n"
        );
        assert_eq!(cli.error(&source, true).0, "SHK-P001", "{body}");
    }
}

/// Parsing resumes after each rejected form, so an editor shows them all.
#[cfg(not(shiki_embedded_stage2))]
#[test]
fn practical_syntax_recovers() {
    use std::io::Write;
    let cli = Cli::new();
    let source =
        "fn main() {\n  let a = xs[2..5]\n  let b = xs[..]\n  let c = 2..\n  (a, b) += c\n}\n";
    let mut server = Command::new(cli.dir.path().join("stage.exe"))
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    for body in [
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
        serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":
            {"uri":"file:///none/main.shiki","version":1,"text":source}}}),
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"shutdown"}),
        serde_json::json!({"jsonrpc":"2.0","method":"exit"}),
    ] {
        let body = body.to_string();
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }
    drop(input);
    let report = text(server.wait_with_output().unwrap());
    let mut from = 0;
    for (line, message) in [
        (1, "a range with an end uses"),
        (2, "a range needs an end"),
        (3, "a range without an end is only an index"),
        (4, "expected a variable, field or element to assign"),
    ] {
        let at = from
            + report[from..]
                .find(message)
                .unwrap_or_else(|| panic!("{report}"));
        let start = format!("\"start\":{{\"line\":{line},");
        assert!(
            report[at..].find(&start).is_some_and(|n| n < 200),
            "{report}"
        );
        from = at + message.len();
    }
}

#[test]
fn practical_syntax_formats() {
    let cli = Cli::new();
    cli.source(
        "fn main() effects{Console}{\nlet mut xs=[1,2,3]\nlet mut i=0\n(xs[i],xs[i+1])=(xs[i+1],xs[i])\n(\nxs[0], // first\ni,\n)=(3,1)\nprintln([ .. xs[ i+1 .. ],0, .. xs[..< 2],xs[ ..=1].len()])\n}\n",
    );
    let path = cli.dir.path().join("main.shiki");
    let before = text(cli.run(&["run", "main.shiki"]));
    text(cli.run(&["fmt", "main.shiki"]));
    let formatted = "fn main() effects { Console } {\n  let mut xs = [1, 2, 3]\n  let mut i = 0\n  (xs[i], xs[i + 1]) = (xs[i + 1], xs[i])\n  (\n    xs[0], // first\n    i,\n  ) = (3, 1)\n  println([..xs[i + 1..], 0, ..xs[..<2], xs[..=1].len()])\n}\n";
    assert_eq!(fs::read_to_string(&path).unwrap(), formatted);
    text(cli.run(&["fmt", "--check", "main.shiki"]));
    assert_eq!(text(cli.run(&["run", "main.shiki"])), before);
}

/// The host's editor server reads rewritten text. Its answers point at the
/// text that the editor holds.
#[test]
fn practical_syntax_in_editors() {
    use std::io::{BufRead, BufReader, Read, Write};
    let cli = Cli::new();
    let source = "fn main() effects { Console } {\n  let mut xs = [1, 2, 3]\n  let mut i = 0\n  (xs[i], xs[i+1]) = (xs[i+1], xs[i])\n  let tail = xs[1..]\n  (i, xs) = (1, [0, ..tail])\n  println(tail)\n}\n";
    let mut server = cli
        .command(&["lsp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap());
    let mut send = |message: serde_json::Value| {
        let body = message.to_string();
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        input.flush().unwrap();
    };
    let mut receive = |key: &str| loop {
        let mut size = 0;
        loop {
            let mut line = String::new();
            assert_ne!(output.read_line(&mut line).unwrap(), 0);
            if line.trim().is_empty() {
                break;
            }
            if let Some(n) = line.strip_prefix("Content-Length: ") {
                size = n.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; size];
        output.read_exact(&mut body).unwrap();
        let message: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if let Some(value) = message.get(key) {
            return value.clone();
        }
    };
    use serde_json::json;
    let doc = json!({"uri": "untitled:practical.shiki"});
    send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}));
    receive("result");
    send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
    send(
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":
        {"uri":doc["uri"],"languageId":"shiki","version":1,"text":source}}}),
    );
    assert_eq!(receive("params")["diagnostics"], json!([]));
    let mut ask = |method: &str, mut params: serde_json::Value| {
        params["textDocument"] = doc.clone();
        send(json!({"jsonrpc":"2.0","id":2,"method":method,"params":params}));
        receive("result")
    };
    let at = json!({"position":{"line":6,"character":11}});
    let hover = ask("textDocument/hover", at.clone());
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("tail: Array[Int]")
    );
    let range = |line: u32, a: u32, b: u32| json!({"start":{"line":line,"character":a},"end":{"line":line,"character":b}});
    assert_eq!(hover["range"], range(6, 10, 14));
    assert_eq!(
        ask("textDocument/definition", at.clone())["range"],
        range(4, 6, 10)
    );
    let found = ask("textDocument/references", at);
    let mut found: Vec<_> = found
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["range"].clone())
        .collect();
    found.sort_by_key(|v| v["start"]["line"].as_u64());
    assert_eq!(found, [range(5, 22, 26), range(6, 10, 14)]);
    let edits = ask(
        "textDocument/formatting",
        json!({"options":{"tabSize":2,"insertSpaces":true}}),
    );
    assert_eq!(edits[0]["newText"], source.replace("i+1", "i + 1"));
    assert_eq!(
        ask("textDocument/documentSymbol", json!({}))[0]["name"],
        "main"
    );
    drop(input);
    server.wait().unwrap();
}

/// The frozen guide runner cannot parse these examples.
#[test]
fn practical_syntax_guides() {
    let cli = Cli::new();
    let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    for (page, file, output) in [
        ("next/arrays.md", "half-open.shiki", "実行結果"),
        ("next/arrays.md", "spread.shiki", "実行結果"),
        ("next/arrays.md", "swap.shiki", "実行結果"),
        ("en/guide/values.md", "slices.shiki", "Output"),
    ] {
        let markdown = fs::read_to_string(docs.join(page))
            .unwrap()
            .replace("\r\n", "\n");
        let fence = |from: &str, title: &str| {
            let (_, body) = from
                .split_once(&format!("```text title=\"{title}\"\n"))
                .unwrap();
            let (body, rest) = body.split_once("```").unwrap();
            (body.to_owned(), rest.to_owned())
        };
        let (source, rest) = fence(&markdown, file);
        cli.source(&source);
        text(cli.run(&["fmt", "--check", "main.shiki"]));
        assert_eq!(
            text(cli.run(&["run", "main.shiki"])),
            fence(&rest, output).0,
            "{file}"
        );
    }
}

/// The parts of a spread are not an array, so a value at the depth limit
/// can be spread.
#[test]
fn array_spreads_add_no_depth() {
    let cli = Cli::new();
    let source = |n: usize| {
        format!(
            r#"enum L {{ Nil, Cons(Int, L) }}
fn main() effects {{ Console }} {{
  let mut m = L.Nil
  for i in 0..<{n} {{ m = L.Cons(i, m) }}
  let xs = [m]
  println([..xs, ..xs].len())
  println([m, ..xs, m].len())
}}
"#
        )
    };
    // `xs` is exactly at the limit of 100,000 levels.
    cli.source(&source(99_998));
    for target in ["interpreter", "native", "js", "wasm-gc"] {
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        assert_eq!(text(out), "2\n3\n", "{target}");
    }
    // One more level fails where `xs` is made, as it does without a spread.
    cli.source(&source(99_999));
    for target in ["interpreter", "native", "js", "wasm-gc"] {
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{target}");
        assert!(error.contains("main.shiki:5:12"), "{target}: {error}");
        assert!(error.contains("SHK-R005"), "{target}: {error}");
    }
}

/// 1,024 parts of 4,194,304 items have 2^32 items, which is 0 in 32 bits.
#[test]
fn array_spreads_check_their_length() {
    let cli = Cli::new();
    let parts = ["..xs"; 1024].join(", ");
    cli.source(&format!(
        "fn main() effects {{ Console }} {{\n  let mut xs = [1]\n  for _ in 0..<22 {{ xs = [..xs, ..xs] }}\n  println(xs.len())\n  println([{parts}].len())\n}}\n"
    ));
    for target in ["js", "wasm-gc", "wasip2"] {
        if target == "wasip2" && Command::new("wasmtime").arg("--version").output().is_err() {
            continue;
        }
        let out = cli.run(&["run", "main.shiki", "--target", target]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{target}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "4194304\n",
            "{target}"
        );
        assert!(
            error.contains("main.shiki:5:11: error[SHK-R005]: array length limit exceeded"),
            "{target}: {error}"
        );
    }
}

/// A spread evaluates its elements from left to right, then makes one array.
#[test]
fn array_spreads_allocate_once() {
    let cli = Cli::new();
    // Each round doubles the array, so the results hold 2^18 - 2 words. A
    // second copy of any of them would show.
    cli.source(
        "fn main() effects { Console } {\n  let mut xs = [0]\n  for _ in 0..<17 { xs = [..xs, ..xs] }\n  println(xs.len())\n}\n",
    );
    let out = text(cli.run(&["profile", "main.shiki"]));
    let report: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    let bytes = report["allocations"]["run"]["bytes"].as_u64().unwrap();
    let results = ((1 << 18) - 2) * 8;
    assert!((results..results + 40_000).contains(&bytes), "{bytes}");

    // On JS, count the arrays made with the length of the result, and the
    // copies made through the usual methods.
    cli.source(
        r#"fn say[T](s: String, xs: Array[T]) -> Array[T] effects { Console } { println(s)
  xs }
fn main() effects { Console } {
  let mut a = [1]
  let mut f = [0.1]
  for _ in 0..<10 { a = [..a, ..a] }
  for _ in 0..<10 { f = [..f, ..f] }
  let xs = [7, ..say("a", a), 8, ..say("b", a), ..say("c", [4, 5])]
  println(f"{xs.len()} {xs[0]} {xs[1025]} {xs[2051]}")
  let ys = [..say("d", f), 0.5, ..say("e", f)]
  println(f"{ys.len()} {ys[1023]} {ys[1024]} {ys[2048]}")
}
"#,
    );
    let counter = r#"import { writeSync } from "node:fs";
const made = {};
const note = (kind, n) => { if (n === 2052 || n === 2049) made[kind + n] = (made[kind + n] ?? 0) + 1; };
for (const name of ["Array", "Float64Array", "Float32Array"]) {
  globalThis[name] = new Proxy(globalThis[name], {
    construct(target, args, self) {
      if (typeof args[0] === "number") note(name, args[0]);
      return Reflect.construct(target, args, self === globalThis[name] ? target : self);
    },
  });
}
for (const name of ["concat", "flatMap", "flat"]) {
  const method = Array.prototype[name];
  Array.prototype[name] = function (...args) {
    const out = method.apply(this, args);
    note(name, out.length);
    return out;
  };
}
// The program runs in a worker, which loads this file again.
process.on("exit", () => { if (Object.keys(made).length) writeSync(2, JSON.stringify(made)); });
"#;
    let module = cli.dir.path().join("out.mjs");
    // Both routes must fuse the spread into a single allocation.
    for pipeline in ["auto", "core"] {
        text(cli.run(&[
            "build",
            "main.shiki",
            "--target",
            "js",
            "--pipeline",
            pipeline,
            "-o",
            "out.mjs",
        ]));
        let program = fs::read_to_string(&module).unwrap();
        fs::write(&module, format!("{counter}{program}")).unwrap();
        let out = Command::new("node")
            .current_dir(cli.dir.path())
            .arg("out.mjs")
            .output()
            .unwrap();
        let made = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(
            text(out),
            "a\nb\nc\n2052 7 8 5\nd\ne\n2049 0.1 0.5 0.1\n",
            "{pipeline}"
        );
        // `Array(2049)` is the empty target of the typed lanes.
        assert_eq!(
            made, r#"{"Array2052":1,"Float64Array2049":1,"Array2049":1}"#,
            "{pipeline}"
        );
        // No chain of calls to the runtime concat method.
        assert!(!program.contains(r#""concat", ["#), "{pipeline}");
    }
}
