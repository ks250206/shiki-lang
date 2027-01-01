//! ADR 0354, issue #660. String positions, aliasing and growth of work, from
//! source through Stage 2 to every backend. The byte counts of the position
//! caches themselves are checked in `shiki-rt/tests/text.c`.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/sanitizer.rs"]
mod sanitizer;
#[cfg(not(shiki_embedded_stage2))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    collections::HashMap,
    fs,
    path::Path,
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
        Cli { dir }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER");
        #[cfg(not(shiki_embedded_stage2))]
        cmd.env("SHIKI_STAGE2_BIN", self.dir.path().join("stage.exe"));
        cmd.current_dir(self.dir.path())
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_PIPELINE_TRACE")
            .env_remove("SHIKI_NATIVE_COUNTS")
            .args(args);
        cmd
    }

    fn write(&self, source: &str) {
        fs::write(self.dir.path().join("main.shiki"), source).unwrap();
    }

    fn native(&self, source: &str) -> std::path::PathBuf {
        self.write(source);
        let exe = self.dir.path().join("app.exe");
        success(
            self.command(&[
                "build",
                "main.shiki",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                "app.exe",
            ])
            .output()
            .unwrap(),
        );
        exe
    }

    fn everywhere(&self, source: &str, expected: &str) {
        let targets = ["interpreter", "native", "jit", "js", "wasm-gc"];
        self.on(&targets, source, expected);
    }

    fn on(&self, targets: &[&str], source: &str, expected: &str) {
        self.write(source);
        for target in targets {
            let out = self
                .command(&["run", "main.shiki", "--target", target])
                .output()
                .unwrap();
            assert_eq!(success(out), expected, "{target}");
        }
    }
}

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

/// Standard output and the runtime counters of one run.
fn counted(exe: &Path) -> (String, HashMap<String, u64>) {
    let out = Command::new(exe)
        .env("SHIKI_NATIVE_COUNTS", "full")
        .output()
        .unwrap();
    let counts = String::from_utf8_lossy(&out.stderr)
        .split_whitespace()
        .filter_map(|field| {
            let (name, value) = field.split_once('=')?;
            Some((name.to_owned(), value.parse().ok()?))
        })
        .collect();
    (success(out), counts)
}

// Every range of every text against chars().collect(), and get/substring,
// which share the same positions. `pad` moves the text beyond the inline
// (24 bytes) and directly scanned (256 bytes) sizes.
const POSITIONS: &str = r#"
fn joined(cs: Array[Char], i: Int, j: Int) -> String {
  let mut s = ""
  for k in i..<j { s += cs[k].to_string() }
  s
}
fn check(s: String) -> Int {
  let cs: Array[Char] = s.chars().collect()
  let n = cs.len()
  assert s.len() == n
  assert s.get(n) == None
  assert s.substring(0, n + 1) == None
  let step = if n > 40 { n / 13 } else { 1 }
  let mut seen = 0
  let mut i = 0
  while i <= n {
    if i < n { assert s.get(i) == Some(cs[i]) }
    let mut j = i
    while j <= n {
      let part = s[i..<j]
      let expected = joined(cs, i, j)
      assert part == expected
      assert part.len() == j - i
      assert s.substring(i, j) == Some(expected)
      if j > i { assert part[1..<j - i] == joined(cs, i + 1, j) }
      seen += 1
      j += step
    }
    i += step
  }
  assert s.len() == n
  seen
}
fn main() effects { Console } {
  let texts = ["", "a", "hello, world", "日本語の文字列", "😀🎉", "e\u{301}a\u{308}", "👨\u{200d}👩\u{200d}👧🇯🇵", "aé日😀z"]
  let mut total = 0
  for t in texts {
    for k in [1, 3, 60] {
      let s = t.repeat(k)
      total += check(s) + check("x" + s) + check("日" + s) + check(s + "é")
    }
  }
  println(total)
}
"#;

// A copy made before an append keeps its value, whoever appends.
const ALIASES: &str = r#"
struct Held { s: String }
fn grow(s: String) -> String {
  let mut t = s
  t = f"{t}!"
  t += "?"
  t
}
fn main() effects { Console } {
  for start in ["", "ab", "あい", "0123456789012345678901234567890123456789"] {
    let mut s = start
    let a = s
    s = f"{s}x{1}"
    let b = s
    s += "y"
    let held = Held { s }
    let list = [s, a]
    s = f"{s}{s}{2}"
    let c = s
    s = f"{s}"
    s = f"{s}{b}{s.len()}"
    println(f"{a}|{b}|{held.s}|{list[0]}|{c}|{s}")
    println(grow(s) == s + "!?")
    println(f"{a}" == a)
    let show = fn(k: Int) { f"{b}{k}" }
    println(show(1) + show(2) + b)
  }
  let mut words: Array[String] = []
  let mut line = ""
  for i in 0..<5 {
    line = f"{line}{i}あ"
    words = words.push(line)
  }
  println(words)
  println(f"{'c'}{"s"}{true}{1.5}{Some("q")}" + f"" + f"{""}{""}")
}
"#;

fn aliases_expected() -> String {
    let mut out = String::new();
    for a in ["", "ab", "あい", "0123456789012345678901234567890123456789"] {
        let b = format!("{a}x1");
        let held = format!("{b}y");
        let c = format!("{held}{held}2");
        let s = format!("{c}{b}{}", c.chars().count());
        out += &format!("{a}|{b}|{held}|{held}|{c}|{s}\ntrue\ntrue\n{b}1{b}2{b}\n");
    }
    out += "[\"0あ\", \"0あ1あ\", \"0あ1あ2あ\", \"0あ1あ2あ3あ\", \"0あ1あ2あ3あ4あ\"]\n";
    out += "cstrue1.5Some(\"q\")\n";
    out
}

#[test]
fn positions_and_aliases_agree_on_every_backend() {
    let cli = Cli::new();
    cli.write(POSITIONS);
    let total = success(
        cli.command(&["run", "main.shiki", "--target", "interpreter"])
            .output()
            .unwrap(),
    );
    assert!(total.trim().parse::<u64>().unwrap() > 5_000, "{total}");
    cli.everywhere(POSITIONS, &total);
    cli.everywhere(ALIASES, &aliases_expected());
    json_output_is_unchanged(&cli);
    invalid_ranges_report_the_interpreter_position(&cli);
    workers_share_one_text(&cli);
    work_grows_with_the_input(&cli);
}

fn json_output_is_unchanged(cli: &Cli) {
    let mut expected = String::new();
    let mut body = String::new();
    let samples = [
        "",
        "plain",
        "a\"b",
        "\\",
        "\"\"\"",
        "tab\tnl\ncr\r",
        "\u{1}\u{8}\u{c}\u{1f}\u{7f}",
        "日本\"語\\😀",
        "/</script>",
    ];
    for s in samples {
        for k in [1, 100] {
            // Rust debug escapes for these samples are Shiki literals too.
            body += &format!("  show({s:?}, {k})\n");
            expected += &serde_json::to_string(&s.repeat(k))
                .unwrap()
                .replace("\\b", "\\u0008")
                .replace("\\f", "\\u000c");
            expected.push('\n');
        }
    }
    let source = format!(
        "fn show(s: String, k: Int) effects {{ Console }} {{\n  let text = Json.encode(s.repeat(k)).unwrap()\n  println(text)\n@@}}\nfn main() effects {{ Console }} {{\n{body}}}\n"
    );
    // The JIT has no typed codecs, and WasmGC only encodes.
    cli.on(
        &["interpreter", "native", "js", "wasm-gc"],
        &source.replace("@@", ""),
        &expected,
    );
    let decode = "  let back: Result[String, String] = Json.decode(text)\n  assert back == Ok(s.repeat(k))\n";
    cli.on(
        &["interpreter", "native", "js"],
        &source.replace("@@", decode),
        &expected,
    );
}

fn invalid_ranges_report_the_interpreter_position(cli: &Cli) {
    for text in [
        "abc".to_owned(),
        "日本語".to_owned(),
        "あb".repeat(400),
        "ab".repeat(400),
    ] {
        let n = text.chars().count();
        for (i, j) in [
            (0, n as i64 + 1),
            (n as i64 + 1, n as i64 + 1),
            (-1, 1),
            (2, 1),
            (0, i64::MAX),
        ] {
            let source = format!(
                "fn cut(s: String, i: Int, j: Int) -> String {{ s[i..<j] }}\nfn main() effects {{ Console }} {{\n  let s = \"{text}\"\n  println(cut(s, 0, 1))\n  println(cut(s, {i}, {j}))\n}}\n"
            );
            let run = |out: Output| {
                assert!(!out.status.success());
                let line = String::from_utf8(out.stderr).unwrap();
                let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
                (out.stdout, v["code"].clone(), v["span"].clone())
            };
            let exe = cli.native(&source);
            let native = run(Command::new(exe).arg("--format=json").output().unwrap());
            let host = run(cli
                .command(&[
                    "run",
                    "main.shiki",
                    "--target",
                    "interpreter",
                    "--format=json",
                ])
                .output()
                .unwrap());
            assert_eq!(native, host, "{i}..<{j} of {n}");
            assert_eq!(native.1, "SHK-R003");
        }
    }
}

fn workers_share_one_text(cli: &Cli) {
    let source = r#"
fn main() effects { Console } {
  let s = "あb😀".repeat(3000)
  let mut at: Array[Int] = []
  for i in 0..<4096 { at = at.push(i * 2) }
  let found = at.par_map(fn(i: Int) { if s[i..<i + 1] == "b" { s.len() } else { 0 } })
  let mut total = 0
  for x in found { total += x }
  println(total)
}
"#;
    // 0, 2, 4, ... modulo 3 is 1 for every third even position from 4.
    let hits = (0..4096).filter(|i| i * 2 % 3 == 1).count();
    cli.everywhere(source, &format!("{}\n", hits * 9000));
}

// Copies are counted, not timed. Four times the input may copy a little
// over four times the bytes. The quadratic forms copied sixteen times.
fn work_grows_with_the_input(cli: &Cli) {
    let accumulate = r#"
fn main() effects { Console } {
  let n = SIZE
  let mut s = ""
  for i in 0..<n { s = f"{s}{i % 10}" }
  let mut t = ""
  for i in 0..<n { t = f"{t}, {i % 10}あ" }
  println(s.len() + t.len())
}
"#;
    let encode = r#"
fn main() effects { Console } {
  let n = SIZE
  println(Json.encode("a\"b".repeat(n)).unwrap().len())
}
"#;
    for (source, per_step, result) in [(accumulate, 5, 0), (encode, 4, 2)] {
        let mut copied = Vec::new();
        for n in [10_000u64, 40_000] {
            let exe = cli.native(&source.replace("SIZE", &n.to_string()));
            let (out, counts) = counted(&exe);
            assert_eq!(out.trim(), (per_step * n + result).to_string());
            copied.push(counts["copy_bytes"]);
        }
        assert!(copied[1] <= copied[0] * 5, "{copied:?}");
    }
    // A borrowed view of a large text stays free of allocations (@no_alloc).
    let views = r#"
@no_alloc
fn width(s: String, i: Int) -> Int { let v = s.view(i, i + 3); v.len() }
fn main() effects { Console } {
  let s = "abcdefgh".repeat(2000)
  let mut t = 0
  for i in 0..<1000 { t += width(s, i) }
  println(t)
}
"#;
    let (out, counts) = counted(&cli.native(views));
    assert_eq!(out, "3000\n");
    assert!(counts["alloc_count"] < 10, "{counts:?}");
    // At least half a million positions. A scan from the start for each of them would
    // read about 10^12 bytes in every loop below and exceed any CI timeout.
    let positions = r#"
fn walk(s: String) -> Int {
  let mut i = 0
  let mut found = 0
  while i < s.len() {
    if s[i..<(i + 1)] == "b" { found += 1 }
    if s.get(i) == Some('b') { found += 1 }
    i += 1
  }
  found
}
fn main() effects { Console } {
  println(walk("ab".repeat(500000)))
  println(walk("あb".repeat(250000)))
}
"#;
    let started = std::time::Instant::now();
    let exe = cli.native(positions);
    assert_eq!(
        success(Command::new(exe).output().unwrap()),
        "1000000\n500000\n"
    );
    assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
}

#[test]
fn native_long_substrings_use_indexed_endpoints() {
    // Walking every suffix one scalar at a time would take over six
    // billion steps. Both strings cross the native text index blocks.
    let cli = Cli::new();
    let exe = cli.native(
        r#"
fn strip(s: String) -> Int {
  let mut rest = s
  let mut count = 0
  while !rest.is_empty() {
    rest = rest.substring(1, rest.len()).unwrap()
    count += 1
  }
  count
}
fn main() effects { Console } {
  println(strip("abcdef".repeat(14000)))
  println(strip("aé雪🦀".repeat(21000)))
}
"#,
    );
    let started = std::time::Instant::now();
    assert_eq!(
        success(Command::new(exe).output().unwrap()),
        "84000\n84000\n"
    );
    assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
}

#[test]
fn fused_interpolation_has_one_owner_and_no_temporary_copies() {
    let cli = Cli::new();
    let source = r#"fn show(i: Int, x: F64, tail: String) -> String {
  "雪" + i.to_string() + (f"|{x}|" + tail)
}
fn main() effects { Console } {
  println(show(Int.MIN, 0.25, "🐇"))
}
"#;
    let expected = "雪-9223372036854775808|0.25|🐇\n";
    cli.everywhere(source, expected);
    let (out, counts) = counted(&cli.native(source));
    assert_eq!(out, expected);
    assert_eq!(counts["alloc_count"], 1);
    assert_eq!(counts["free_count"], 1);
    assert_eq!(counts["copy_bytes"], (expected.len() - 1) as u64);
}

/// Issue #1247. Trims, words, scalars and their positions, keys that are views
/// of a larger text, and arrays of characters.
#[test]
fn text_kernels_agree_and_balance_their_references() {
    let cli = Cli::new();
    let source = include_str!("selfhost/text_kernels.shiki");
    cli.write(source);
    let expected = success(
        cli.command(&["run", "main.shiki", "--target", "interpreter"])
            .output()
            .unwrap(),
    );
    assert!(expected.lines().count() > 900, "{expected}");
    cli.everywhere(source, &expected);
    let parallel = r#"
fn main() effects { Console } {
  let cs: Array[Char] = "aé雪🦀 \n".repeat(20000).chars().collect()
  let up = cs.par_map(fn(c: Char) { if c == 'a' { 'Z' } else { c } })
  let wide = cs.par_filter(fn(c: Char) { c.to_int() > 127 })
  let back = cs.par_map(fn(c: Char) { c.to_int() }).par_map(fn(n: Int) { Char.from_int(n).unwrap() })
  println((cs.len(), up[6], wide.len(), wide[2], back == cs, up.iter().collect_string().byte_len()))
}
"#;
    let cc = sanitizer::wrapper(cli.dir.path());
    for (source, expected) in [
        (source, expected.as_str()),
        (parallel, "(120000, 'Z', 60000, '🦀', true, 240000)\n"),
    ] {
        let (out, counts) = counted(&cli.native(source));
        assert_eq!(out, expected);
        assert_eq!(counts["alloc_count"], counts["free_count"]);
        if let Some(cc) = &cc {
            let args = [
                "build",
                "main.shiki",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                "san.exe",
                "--cc",
            ];
            success(cli.command(&args).arg(cc).output().unwrap());
            let out = Command::new(cli.dir.path().join("san.exe")).output();
            assert_eq!(success(out.unwrap()), expected);
        }
    }
}

/// A key that only probes a map is a view of its text, trimmed or not. Only a
/// new key is copied out of a large text, and only once.
#[test]
fn trimmed_keys_and_characters_need_no_temporary_text() {
    let cli = Cli::new();
    let exe = |rounds: usize, body: &str| {
        cli.native(&format!(
            r#"
fn main() effects {{ Console }} {{
  let mut text = ""
  for i in 0..<100 {{ text += "  key" + (i % 10).to_string() + "  |" + " ".repeat(100) }}
  let mut m: Map[String, Int] = Map.new()
  let mut s: Set[String] = Set.new()
  let mut total = 0
  for r in 0..<{rounds} {{
    for i in 0..<100 {{
      let from = i * 109
{body}
    }}
  }}
  println((total, m.len(), s.len()))
}}
"#
        ))
    };
    for (body, one, two) in [
        (
            "      total += m.get(text.substring(from, from + 8).unwrap().trim()).unwrap_or(1)",
            "(100, 0, 0)\n",
            "(200, 0, 0)\n",
        ),
        (
            "      m = m.insert(text.substring(from, from + 8).unwrap().trim(), i)",
            "(0, 10, 0)\n",
            "(0, 10, 0)\n",
        ),
        (
            "      if s.contains(text.substring(from, from + 8).unwrap().trim_start().trim_end()) { total += 1 }\n      s = s.insert(text.substring(from, from + 8).unwrap().trim())",
            "(90, 0, 10)\n",
            "(190, 0, 10)\n",
        ),
        (
            "      if text.get(from + 2) == Some('k') { total += 1 }",
            "(100, 0, 0)\n",
            "(200, 0, 0)\n",
        ),
    ] {
        let (out, first) = counted(&exe(1, body));
        assert_eq!(out, one, "{body}");
        let (out, second) = counted(&exe(2, body));
        assert_eq!(out, two, "{body}");
        assert_eq!(second["alloc_count"], first["alloc_count"], "{body}");
        assert_eq!(second["alloc_count"], second["free_count"], "{body}");
    }
    // One buffer of 1,000 characters, and no reference count for each of them.
    let (_, counts) = counted(&cli.native(
        r#"
fn main() effects { Console } {
  let text = "aé雪🦀".repeat(250)
  let words = ("  é " + "ab ".repeat(99)).split_whitespace()
  let cs: Array[Char] = text.chars().collect()
  let mut n = words.len()
  for c in cs { n += c.to_int() }
  println((n, cs.len(), cs.iter().collect_string() == text))
}
"#,
    ));
    assert_eq!(counts["alloc_count"], counts["free_count"]);
    assert!(counts["alloc_count"] < 20, "{counts:?}");
    assert!(counts["retain_count"] < 200, "{counts:?}");
    // `repeat` grows its two buffers 9 times. Nothing else may grow one.
    assert_eq!(counts["realloc_count"], 9, "{counts:?}");
}

/// Issue #1258. A reserved buffer is a speed hint: every value agrees with the
/// one built from `""` and `[]`, and each owner keeps its own.
#[test]
fn reserved_buffers_are_never_visible() {
    let cli = Cli::new();
    let hashes = r#"fn text(cap: Int, n: Int) -> String {
  let mut s = String.with_capacity(cap)
  for _ in 0..<n { s = s.push_char('式') }
  s
}
fn main() effects { Console } {
  for cap in [0, 9, 300] {
    let mut xs: Array[Int] = Array.with_capacity(cap)
    println((text(cap, 0).hash() == "".hash(), text(cap, 100).hash() == "式".repeat(100).hash(), xs.hash() == [0][0..<0].hash()))
    xs = xs.push(4)
    println(xs.hash() == [4].hash())
  }
}
"#;
    // `hash` has no WasmGC lowering.
    let all = ["interpreter", "native", "jit", "js", "wasm", "wasm-gc"];
    let source = include_str!("selfhost/capacity.shiki");
    let expected = include_str!("selfhost/capacity.out");
    cli.on(&all, source, expected);
    cli.on(&all[..5], hashes, &"(true, true, true)\ntrue\n".repeat(3));
    let (out, counts) = counted(&cli.native(source));
    assert_eq!(out, expected);
    assert_eq!(counts["alloc_count"], counts["free_count"]);
    assert_eq!(
        counts["alloc_count"] + counts["retain_count"],
        counts["release_count"]
    );
    if let Some(cc) = sanitizer::wrapper(cli.dir.path()) {
        let args = ["build", "main.shiki", "--target", "native", "-o", "san.exe"];
        success(cli.command(&args).arg("--cc").arg(cc).output().unwrap());
        let out = Command::new(cli.dir.path().join("san.exe")).output();
        assert_eq!(success(out.unwrap()), expected);
    }
}

#[test]
fn invalid_capacities_trap_on_every_target() {
    let cli = Cli::new();
    for (call, kind) in [
        ("String.with_capacity(n).len()", "string capacity"),
        ("Array.with_capacity[String](n).len()", "array length"),
    ] {
        for n in ["-1", "Int.MIN", "16777217", "Int.MAX"] {
            cli.write(&format!(
                "fn size(n: Int) -> Int {{ {call} }}\nfn main() effects {{ Console }} {{\n  println(size(0))\n  println(size({n}))\n}}\n"
            ));
            std::thread::scope(|s| {
                for target in ["interpreter", "native", "jit", "js", "wasm", "wasm-gc"] {
                    let mut run = cli.command(&["run", "main.shiki", "--target", target]);
                    s.spawn(move || {
                        let out = run.output().unwrap();
                        let err = String::from_utf8_lossy(&out.stderr);
                        assert!(!out.status.success(), "{target} {n}");
                        assert_eq!(out.stdout.trim_ascii_end(), b"0", "{target} {n}: {err}");
                        let message = format!("[SHK-R007]: invalid {kind}: expected 0..=16777216");
                        assert!(err.contains(&message), "{target} {n}: {err}");
                    });
                }
            });
        }
    }
}

/// `n` appends to a buffer reserved for `n` allocate it once, and never grow
/// or copy it. A record or enum element may own blocks of its own.
#[test]
fn a_reserved_buffer_is_allocated_once() {
    let cli = Cli::new();
    let run = |body: &str| {
        let (_, counts) = counted(&cli.native(&format!(
            "struct Row {{ id: Int, x: F64, name: String }}\nstruct Wide4 {{ a: String, b: String, c: String, d: String }}\nstruct Outer {{ id: Int, row: Wide4, name: String }}\nfn main() effects {{ Console }} {{\n{body}\n}}\n"
        )));
        assert_eq!(counts["alloc_count"], counts["free_count"], "{body}");
        counts
    };
    for c in ["'a'", "'é'", "'式'", "'😀'"] {
        let counts = run(&format!(
            "  let mut s = String.with_capacity(4000)\n  for _ in 0..<1000 {{ s = s.push_char({c}) }}\n  println(s.byte_len())"
        ));
        assert_eq!(counts["alloc_count"], 1, "{c}: {counts:?}");
        assert_eq!(counts["realloc_count"], 0, "{c}: {counts:?}");
        assert_eq!(counts["retain_count"], 0, "{c}: {counts:?}");
    }
    for (ty, item) in [
        ("Int", "i"),
        ("F64", "i.to_f64()"),
        ("Char", "'z'"),
        ("Bool", "i > 5"),
        ("String", "\"ab\""),
        ("(Int, Int)", "(i, i)"),
        ("Option[Int]", "Some(i)"),
        ("Row", "Row { id: i, x: 0.5, name: \"n\" }"),
        // An element wider than a Slot.
        ("Wide4", "Wide4 { a: \"a\", b: \"b\", c: \"c\", d: \"d\" }"),
        ("Outer", "Outer { id: i, row, name: \"n\" }"),
    ] {
        let fill = |new: &str| {
            run(&format!(
                "  let row = Wide4 {{ a: \"a\", b: \"b\", c: \"c\", d: \"d\" }}\n  let mut xs: Array[{ty}] = {new}\n  for i in 0..<1000 {{ xs = xs.push({item}) }}\n  println(xs.len())"
            ))
        };
        let counts = fill("Array.with_capacity(1000)");
        // All elements of type `Outer` share the block of `row`.
        let blocks = 1 + u64::from(ty == "Outer");
        assert_eq!(counts["alloc_count"], blocks, "{ty}: {counts:?}");
        assert_eq!(counts["realloc_count"], 0, "{ty}: {counts:?}");
        // The same loop grows an array without a capacity.
        let plain = fill("[]");
        let grown = |c: &HashMap<String, u64>| c["realloc_count"] + c["alloc_count"];
        assert!(grown(&plain) > grown(&counts), "{ty}: {plain:?}");
    }
}

/// An empty array is as deep as `[]` whatever its buffer is for, and the first
/// complex number makes it as deep as a literal. The depth shows at the limit.
#[test]
fn a_reserved_complex_array_is_as_deep_as_its_elements() {
    let cli = Cli::new();
    for (xs, fits) in [
        ("[]", true),
        ("held", true),
        ("held.reverse()", true),
        ("held.sort_by_key(fn(z) { 0 })", true),
        ("held.push(z)[0..<0]", true),
        ("[z][0..<0]", true),
        ("[z]", false),
        ("held.push(z)", false),
        ("held.push(z)[0..<0].push(z)", false),
        ("held.concat([z])", false),
        ("held.push(z).concat([z])", false),
    ] {
        cli.write(&format!(
            r#"enum Nest {{ Base(Array[Complex[F64]]), Wrap(Nest) }}
fn main() effects {{ Console }} {{
  let z = Complex(1.0, 2.0)
  let held = Array.with_capacity[Complex[F64]](10)
  let mut v = Nest.Base({xs})
  for _ in 0..<99998 {{ v = Nest.Wrap(v) }}
  println("built")
}}
"#
        ));
        std::thread::scope(|s| {
            for target in ["native", "jit"] {
                let mut run = cli.command(&["run", "main.shiki", "--target", target]);
                s.spawn(move || {
                    let out = run.output().unwrap();
                    let err = String::from_utf8_lossy(&out.stderr);
                    assert_eq!(out.status.success(), fits, "{target} {xs}: {err}");
                    let built: &[u8] = if fits { b"built" } else { b"" };
                    assert_eq!(out.stdout.trim_ascii_end(), built, "{target} {xs}");
                    let deep = "[SHK-R005]: value depth limit exceeded";
                    assert_eq!(err.contains(deep), !fits, "{target} {xs}: {err}");
                });
            }
        });
    }
}
