//! Updates of a child in place (#659) and of a Map element (ADR 0354), in
//! programs of the self-hosted compiler. SHIKI_TEST_STAGE2 selects the native
//! self-build instead of Stage 1.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

const CONTAINERS: &str = include_str!("../../../../tests/conformance/container-updates.shiki");
const CONTAINERS_OUT: &str = include_str!("../../../../tests/conformance/container-updates.stdout");
const MAPS: &str = include_str!("map_updates.shiki");
const MAPS_OUT: &str = include_str!("map_updates.stdout");

const TYPES: &str = "struct St { xs: Array[Int], k: Int }
struct Table { m: Map[Int, Array[Int]], k: Int }
struct Grid { rows: Array[Array[Int]], k: Int }
struct Opt { xs: Option[Array[Int]], k: Int }
fn table() -> Map[Int, Array[Int]] { Map.new().insert(1, [1]).insert(2, [2]) }
fn need(x: Option[Int]) -> Result[Int, String] { x.ok_or(\"none\") }
";

/// An update that fails or leaves early while its child is on the way. A
/// deferred block, a caller or a handler must see the old container.
/// (declarations and body of `main`, stdout, trap)
const FAILURES: &[(&str, &str, &str)] = &[
    (
        "fn main() effects { Console } {
  let z = 0
  let mut s = St { xs: [1, 2], k: 3 }
  defer { println(s) }
  s.xs .= push(4)
  s.xs .= push(s.xs.len() / z)
}",
        "St { k: 3, xs: [1, 2, 4] }\n",
        "SHK-R002",
    ),
    (
        "fn main() effects { Console } {
  let mut s = St { xs: [1, 2], k: 3 }
  defer { println(s) }
  s = St { xs: s.xs.push(5), k: s.xs[s.k] }
}",
        "St { k: 3, xs: [1, 2] }\n",
        "SHK-R007",
    ),
    (
        "fn main() effects { Console } {
  let mut s = St { xs: [1, 2], k: 3 }
  defer { println(s) }
  s.xs[0] = 7
  s.xs[1] += { s.xs[0] += 1; s.xs[9] }
}",
        "St { k: 3, xs: [8, 2] }\n",
        "SHK-R007",
    ),
    (
        "fn main() effects { Console } {
  let z = 0
  let mut g = Grid { rows: [[1], [2]], k: 0 }
  defer { println(g) }
  g.rows[1] .= push(3)
  g.rows[1] .= push(1 / z)
}",
        "Grid { k: 0, rows: [[1], [2, 3]] }\n",
        "SHK-R002",
    ),
    (
        "fn main() effects { Console } {
  let z = 0
  let mut o = Opt { xs: Some([1]), k: 0 }
  defer { println(o) }
  o.xs = Some(o.xs.unwrap_or([]).push(2))
  o.xs = Some(o.xs.unwrap_or([]).push(1 % z))
}",
        "Opt { k: 0, xs: Some([1, 2]) }\n",
        "SHK-R002",
    ),
    (
        "fn main() effects { Console } {
  let mut st = ([1, 2], 0)
  defer { println(st) }
  let (a, k) = st
  st = (a.push(3), k + Int.MAX)
  let (b, n) = st
  st = (b.push(4), n + 1)
}",
        "([1, 2, 3], 9223372036854775807)\n",
        "SHK-R001",
    ),
    (
        "fn main() effects { Console } {
  let z = 0
  let mut t = Table { m: table(), k: 0 }
  defer { println(t.m.get(1)) }
  t.m = t.m.update(1, fn(a) { a.push(5) })
  t.m = t.m.update(1, fn(a) { a.push(6 / z) })
}",
        "Some([1, 5])\n",
        "SHK-R002",
    ),
    (
        "fn main() effects { Console } {
  let z = 0
  let mut m = table()
  defer { println(m.get(1)) }
  m = m.insert(1, m.get(1).unwrap_or([]).push(5))
  m = m.insert(1, m.get(1).unwrap_or([]).push(1 / z))
}",
        "Some([1, 5])\n",
        "SHK-R002",
    ),
    (
        "fn main() effects { Console } {
  let z = 0
  let mut m = table()
  defer { println((m.get(1), m.get(3))) }
  m[1] .= push(5)
  m[3] = [m.len()]
  m[1][0] += 1 / z
}",
        "(Some([1, 5]), Some([2]))\n",
        "SHK-R002",
    ),
    // An index is checked before the right side runs, and so is a key.
    (
        "fn main() effects { Console } {
  let mut m = table()
  defer { println(m.len()) }
  m[4] .= push({ println(\"unreached\"); 1 })
}",
        "2\n",
        "SHK-R007",
    ),
    (
        "fn main() effects { Console } {
  let mut a = [1, 2, 3]
  defer { println(a) }
  a = a.swap(0, 2)
  a = a.take(2)
  a = a.swap(0, 2)
}",
        "[3, 2]\n",
        "SHK-R007",
    ),
    (
        "fn step(s: St, x: Option[Int]) -> Result[St, String] effects { Console } {
  let mut s = s
  defer { println(s.xs) }
  s.xs .= push(8)
  s.xs .= push(need(x)?)
  Ok(s)
}
fn turn(m: Map[Int, Array[Int]], x: Option[Int]) -> Result[Map[Int, Array[Int]], String] effects { Console } {
  let mut m = m
  defer { println(m.get(2)) }
  m[2] .= push(8)
  m[2] .= push(need(x)?)
  m = m.insert(2, m.get(2).unwrap_or([]).push(need(x)?))
  Ok(m)
}
fn main() effects { Console } {
  let s = St { xs: [1], k: 0 }
  println((step(s, None), step(s, Some(9)), s))
  println((turn(table(), None), turn(table(), Some(9)).unwrap().get(2)))
}",
        "[1, 8]\n[1, 8, 9]\n(Err(\"none\"), Ok(St { k: 0, xs: [1, 8, 9] }), St { k: 0, xs: [1] })\n\
         Some([2, 8])\nSome([2, 8, 9, 9])\n(Err(\"none\"), Some([2, 8, 9, 9]))\n",
        "",
    ),
];

/// A handler that reads the container while an update waits for it.
const HANDLER: &str = "effect Ask(n: Int) -> Int
fn grow(s: St) -> St effects { Ask } {
  let mut s = s
  s.xs .= push(Ask(1))
  s.xs .= push(Ask(s.xs.len()))
  s
}
fn main() effects { Console } {
  let s = St { xs: [1], k: 0 }
  let m = table()
  let t = Ask.handle(fn() effects { Ask } { grow(s) }, fn(n: Int) effects { Console } {
    println((s, m.get(1)))
    n * 10
  })
  let u = Ask.handle(fn() effects { Ask } { m.insert(1, m.get(1).unwrap_or([]).push(Ask(7))) }, fn(n: Int) effects { Console } {
    println(m.get(1))
    n
  })
  println((s, t, m.get(1), u.get(1)))
}";
const HANDLER_OUT: &str = "(St { k: 0, xs: [1] }, Some([1]))
(St { k: 0, xs: [1] }, Some([1]))
Some([1])
(St { k: 0, xs: [1] }, St { k: 0, xs: [1, 10, 20] }, Some([1]), Some([1, 7]))
";

const ASYNC: &str = "async fn twice(n: Int) -> Int effects { Async } { n * 2 }
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let mut m: Map[Int, Array[Int]] = Map.new()
  m[await twice(1)] = [await twice(2)]
  let kept = m
  m[2] .= push(await twice(3))
  m[2][await twice(0)] += await twice(5)
  let mut s = St { xs: [], k: 1 }
  s.xs .= push(await twice(4))
  let before = s
  s = St { xs: s.xs.push(await twice(s.k)), ..s }
  println((kept, m, before, s))
  Ok(())
}";
const ASYNC_OUT: &str =
    "(Map{2: [4]}, Map{2: [14, 6]}, St { k: 1, xs: [8] }, St { k: 1, xs: [8, 2] })\n";

/// Bodies of `fn work(n: Int) -> Int` which build `n` elements.
const LINEAR: &[&str] = &[
    "let mut s = St { xs: [], k: 0 }\n  for i in 0..<n { s.xs .= push(i) }\n  s.xs.len()",
    "let mut s = St { xs: [], k: 0 }\n  for i in 0..<n { s = St { xs: s.xs.push(i), ..s } }\n  s.xs.len()",
    "let mut s = St { xs: [], k: 0 }\n  for i in 0..<n { s = s.add(i) }\n  s.xs.len()",
    "let mut s = St { xs: [], k: 0 }\n  for i in 0..<n {\n    let St { xs, k } = s\n    s = St { xs: xs.push(i), k: k + 1 }\n  }\n  s.xs.len()",
    "let mut s = St { xs: [], k: 0 }\n  for i in 0..<n {\n    let xs = s.xs\n    s.xs = []\n    s.xs = xs.push(i)\n  }\n  s.xs.len()",
    "let mut s = St { xs: Array.filled(n, 0), k: 0 }\n  for i in 0..<n { s.xs[i] = i }\n  s.xs.len()",
    "let mut s = St { xs: Array.filled(n, 0), k: 0 }\n  for i in 0..<n { s.xs[i] += s.k + i }\n  s.xs.len()",
    "let mut st = ([0], 0)\n  for i in 1..<n {\n    let (a, k) = st\n    st = (a.push(i), k + 1)\n  }\n  st.0.len()",
    "let mut o = Opt { xs: None, k: 0 }\n  for i in 0..<n { o.xs = Some(o.xs.unwrap_or([]).push(i)) }\n  o.xs.unwrap_or([]).len()",
    "let mut g = [[0], [0]]\n  for i in 2..<n { g[i % 2] .= push(i) }\n  g[0].len() + g[1].len()",
    "let mut g = Grid { rows: [Array.filled(n, 0), []], k: 0 }\n  for i in 0..<n { g.rows[0][i] = g.k + i }\n  g.rows[0].len()",
    "let mut m = Map.new().insert(0, [0])\n  for i in 1..<n { m = m.insert(0, m.get(0).unwrap_or([]).push(i)) }\n  m.get(0).unwrap().len()",
    "let mut m = Map.new().insert(0, [0])\n  for i in 1..<n { m = m.update(0, fn(a: Array[Int]) { a.push(i) }) }\n  m.get(0).unwrap().len()",
    "let mut m: Map[Int, Array[Int]] = Map.new()\n  for i in 0..<n + 1 { m = m.upsert(0, [], fn(a: Array[Int]) { a.push(i) }) }\n  m.get(0).unwrap().len()",
    "let mut m: Map[Int, Array[Int]] = Map.new()\n  for i in 0..<n { m = m.update_or(0, [], fn(a) { a.push(i) }) }\n  m.get(0).unwrap().len()",
    "let mut t = Table { m: Map.new(), k: 0 }\n  t.m[0] = []\n  for i in 0..<n { t.m[0] .= push(i) }\n  t.m.get(0).unwrap().len()",
    "let mut m = Map.new().insert(0, Array.filled(n, 0))\n  for i in 0..<n { m[0][i] += i }\n  m.get(0).unwrap().len()",
    "let mut m = Map.new().insert(0, [0])\n  for i in 1..<n { if let Some(a) = m.get(0) { m = m.insert(0, a.push(i)) } }\n  m.get(0).unwrap().len()",
    "let mut a = Array.filled(n, 0)\n  for i in 0..<n - 1 { a = a.swap(i, i + 1) }\n  a.len()",
    "let mut a = Array.filled(2 * n, 0)\n  for _ in 0..<n { a = a.take(a.len() - 1) }\n  a.len()",
    "let c = Cell.new([0])\n  for i in 1..<n { c.update(fn(a: Array[Int]) { a.push(i) }) }\n  c.get().len()",
];

fn shiki(dir: &Path, stage: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_NATIVE_COUNTS")
        .env_remove("CC")
        .env("SHIKI_NO_CACHE", "1")
        .env("SHIKI_STAGE2_BIN", stage);
    cmd
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec())
        .unwrap()
        .replace("\r\n", "\n")
}

/// The generated JavaScript prints the tree of a Map. Rewrite it as the Map.
fn maps(s: &str) -> String {
    // The matching delimiter of the group that starts at `open`.
    fn close(s: &[u8], open: usize) -> usize {
        let (mut depth, mut quoted, mut i) = (0, false, open);
        loop {
            match s[i] {
                b'\\' if quoted => i += 1,
                b'"' => quoted = !quoted,
                b'(' | b'[' | b'{' if !quoted => depth += 1,
                b')' | b']' | b'}' if !quoted => {
                    depth -= 1;
                    if depth == 0 {
                        return i;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
    fn entries(tree: &str, out: &mut Vec<String>) {
        let Some(rest) = tree.strip_prefix("WgNode(") else {
            return;
        };
        let rest = &rest[..rest.len() - 1];
        let (mut parts, mut start, mut i) = (vec![], 0, 0);
        let bytes = rest.as_bytes();
        while i < bytes.len() {
            match bytes[i] {
                b'(' | b'[' | b'{' => i = close(bytes, i),
                b'"' => {
                    i += 1;
                    while bytes[i] != b'"' {
                        i += 1 + usize::from(bytes[i] == b'\\');
                    }
                }
                b',' => {
                    parts.push(&rest[start..i]);
                    start = i + 2;
                }
                _ => {}
            }
            i += 1;
        }
        parts.push(&rest[start..]);
        entries(parts[4], out);
        out.push(format!("{}: {}", maps(parts[2]), maps(parts[3])));
        entries(parts[5], out);
    }
    let Some(at) = s.find("WgMap { root: ") else {
        return s.into();
    };
    let end = close(s.as_bytes(), at + 6);
    let mut out = vec![];
    entries(&s[at + 14..end - 1], &mut out);
    format!(
        "{}Map{{{}}}{}",
        &s[..at],
        out.join(", "),
        maps(&s[end + 1..])
    )
}

fn write(dir: &Path, source: &str) -> PathBuf {
    let path = dir.join("moves.shiki");
    fs::write(&path, source).unwrap();
    path
}

fn check(out: &Output, stdout: &str, trap: &str, what: &str) {
    assert_eq!(maps(&text(&out.stdout)), stdout, "{what}: {out:?}");
    assert_eq!(out.status.success(), trap.is_empty(), "{what}: {out:?}");
    assert!(text(&out.stderr).contains(trap), "{what}: {out:?}");
}

/// Every backend that supports the program prints the same.
fn agree(dir: &Path, stage: &Path, source: &str, stdout: &str, trap: &str, targets: &[&str]) {
    write(dir, source);
    for target in targets {
        let out = shiki(dir, stage)
            .args(["run", "moves.shiki", "--target", target])
            .output()
            .unwrap();
        check(&out, stdout, trap, &format!("{target}\n{source}"));
    }
    for disable in ["none", "reuse", "rc-elision"] {
        let exe = native(dir, stage, disable, None);
        let out = Command::new(exe).output().unwrap();
        check(&out, stdout, trap, &format!("native {disable}\n{source}"));
    }
    if let Some(cc) = super::sanitizer::wrapper(dir) {
        let out = Command::new(native(dir, stage, "none", Some(&cc)))
            .env("ASAN_OPTIONS", "detect_leaks=1:abort_on_error=0")
            .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
            .output()
            .unwrap();
        check(&out, stdout, trap, &format!("sanitized\n{source}"));
    }
}

fn native(dir: &Path, stage: &Path, disable: &str, cc: Option<&Path>) -> PathBuf {
    let exe = dir.join("moves.exe");
    let mut cmd = shiki(dir, stage);
    cmd.env("SHIKI_OPT_DISABLE", disable)
        .env("SHIKI_NATIVE_INSTRUMENT", "1")
        .args(["build", "moves.shiki", "--target", "native"])
        .args(["--pipeline", "core", "-o"])
        .arg(&exe);
    if let Some(cc) = cc {
        cmd.arg("--cc").arg(cc);
    }
    super::ok(&mut cmd);
    exe
}

fn copies(exe: &Path) -> (u64, u64) {
    let out = super::ok(Command::new(exe).env("SHIKI_NATIVE_COUNTS", "full"));
    let text = text(&out.stderr);
    let line = text
        .lines()
        .find(|l| l.starts_with("native_counts "))
        .unwrap();
    let get = |key: &str| {
        line.split(' ')
            .find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    assert_eq!(get("alloc_count"), get("free_count"), "{text}");
    (get("cow_count"), get("copy_bytes"))
}

/// The bytes copied by `n` updates must not grow faster than `n`.
fn linear(dir: &Path, stage: &Path, body: &str) {
    let methods =
        "impl St { fn add(self: St, i: Int) -> St { St { xs: self.xs.push(i), ..self } } }\n";
    let mut seen = vec![];
    for n in [500, 2000] {
        write(
            dir,
            &format!(
                "{TYPES}{methods}fn work(n: Int) -> Int effects {{ State }} {{\n  {body}\n}}\n\
                 fn main() effects {{ Console, State }} {{ println(work({n})) }}\n"
            ),
        );
        let exe = native(dir, stage, "none", None);
        let out = super::ok(&mut Command::new(&exe));
        assert_eq!(text(&out.stdout), format!("{n}\n"), "{body}");
        seen.push(copies(&exe));
    }
    // A few copies of an empty or a constant array may remain, never one
    // per step.
    assert!(seen.iter().all(|s| s.0 <= 4), "{seen:?}\n{body}");
    assert!(seen[1].1 <= 8 * 8 * 2000, "{seen:?}\n{body}");
}

fn diagnostics(dir: &Path, stage: &Path) {
    let head = "fn main() effects { Console } {\n  let mut m: Map[Int, Int] = Map.new()\n";
    for (line, code, message) in [
        (
            "println(m[3])",
            "SHK-T001",
            "Map[Int, Int] does not support indexing; use .get(key), which returns an Option (an index can only be assigned: `m[key] = value`, `m[key] += value` or `m[key] .= method()`)",
        ),
        (
            "m[1] = m[2]",
            "SHK-T001",
            "does not support indexing; use .get(key)",
        ),
        ("m[\"a\"] = 1", "SHK-T001", "expected Int, found String"),
        ("m[1] = \"a\"", "SHK-T001", "expected Int, found String"),
        ("m[1] .= push(2)", "SHK-T001", "no method 'push' on Int"),
        ("let k = m\n  k[1] = 1", "SHK-T004", "'k' is immutable"),
        (
            "let mut s: Set[Int] = Set.new()\n  s[1] = 1",
            "SHK-T001",
            "write `s = s.insert(item)`",
        ),
    ] {
        write(dir, &format!("{head}  {line}\n  println(m)\n}}\n"));
        let out = Command::new(stage)
            .current_dir(dir)
            .args(["check", "moves.shiki"])
            .output()
            .unwrap();
        let err = text(&out.stderr);
        assert!(!out.status.success(), "{line}");
        assert!(err.contains(code) && err.contains(message), "{line}: {err}");
    }
}

type Job<'a> = Box<dyn Fn(&Path) + Send + Sync + 'a>;

pub fn compare(dir: &Path, seed: &Path) {
    let stage = std::env::var_os("SHIKI_TEST_STAGE2").map_or_else(|| seed.into(), PathBuf::from);
    let stage = stage.as_path();
    let mut jobs: Vec<Job> = vec![Box::new(|dir| diagnostics(dir, stage))];
    let mut agrees = |source: String, stdout, trap, targets: &'static [&str]| {
        jobs.push(Box::new(move |dir| {
            agree(dir, stage, &source, stdout, trap, targets);
        }));
    };
    let every = &["interpreter", "js", "wasm-gc"];
    agrees(CONTAINERS.into(), CONTAINERS_OUT, "", every);
    agrees(MAPS.into(), MAPS_OUT, "", every);
    // `defer` in wasm-gc needs exception references from the engine, and
    // handlers and `await` need the host.
    let host = &["interpreter", "js"];
    for (source, stdout, trap) in FAILURES {
        agrees(format!("{TYPES}{source}"), stdout, trap, host);
    }
    for (source, stdout) in [(HANDLER, HANDLER_OUT), (ASYNC, ASYNC_OUT)] {
        agrees(format!("{TYPES}{source}"), stdout, "", host);
    }
    for body in LINEAR {
        jobs.push(Box::new(|dir| linear(dir, stage, body)));
    }
    // The programs are independent, and most of the time is in the C compiler.
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some((i, job)) = {
                    let i = next.fetch_add(1, Relaxed);
                    jobs.get(i).map(|job| (i, job))
                } {
                    let dir = dir.join(format!("moves{i}"));
                    fs::create_dir(&dir).unwrap();
                    job(&dir);
                }
            });
        }
    });
}
