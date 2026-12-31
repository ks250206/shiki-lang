//! Issue #657. The basic operations of the guide work with
//! `--target native --pipeline core`. Every program must print what the
//! reference interpreter prints, and an operation that stops the program must
//! report the same message at the same position. The bundled interpreter that
//! `auto` can fall back to never counts: each build asserts its route.
#![cfg(not(target_family = "wasm"))]
#[path = "support/normalization.rs"]
mod normalization;
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::OnceLock,
};

macro_rules! fixtures {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("fixtures/native_basic/", $name, ".shiki")))),*]
    };
}

const PROGRAMS: &[(&str, &str)] = fixtures![
    "ten",
    "ordering",
    "integers",
    "floats",
    "fixed",
    "iterators",
    "options",
    "strings",
    "format",
    "time",
    "hash",
    "image",
    "exact",
    "language",
    "quantity",
    "views",
    "conversions",
    "callbacks",
    "u64",
    "display",
    "access",
    "matching",
    "compress",
    "dispatch",
    "priorities",
    "user_traits",
    "hash_values",
    "halves",
    "normalization",
    "numeric_normalization",
];

/// Programs whose first argument selects a case. Every case stops.
const TRAPS: &[(&str, &str)] = fixtures!["traps", "diverging", "interleaving", "copies"];

/// Named arguments are syntax that only the self-hosted frontend knows.
const NAMED: &str = r#"import std.image as image

fn main() effects { Console } {
  println(image.decode(bytes: [0]).map(fn(im) { im.width }))
  println(image.rgb(width: 4097, height: 1, pixels: Array.filled(12291, 0)).map(fn(im) { im.width }))
  println(image.rgb(width: 300, height: 300, pixels: Array.filled(270000, 0)).map(fn(im) { im.width }))
  println(image.rgb(width: 2, height: 1, pixels: [1, 2, 3, 4, 5, 6]).map(fn(im) { image.gray(im: im).unwrap().pixels }))
}
"#;

fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("stage1.exe");
            stage1::build(&exe);
            (dir, exe)
        })
        .1
}

fn run(cmd: &mut Command) -> Output {
    cmd.stdin(Stdio::null()).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn build(dir: &Path, name: &str) -> PathBuf {
    let trace = dir.join(format!("{name}.trace"));
    let exe = dir.join(format!("{name}.exe"));
    let o = run(Command::new(compiler())
        .current_dir(dir)
        .args(["build", &format!("{name}.shiki"), "--target", "native"])
        .args(["--pipeline", "core", "-o"])
        .arg(&exe)
        .env("SHIKI_PIPELINE_TRACE", &trace));
    assert!(o.status.success(), "{name}: {}", text(&o.stderr));
    let route = fs::read_to_string(trace).unwrap();
    for key in ["\"frontend\":\"stage2\"", "\"actualRoute\":\"core\""] {
        assert!(route.contains(key), "{name}: {route}");
    }
    exe
}

fn interpreter(dir: &Path, name: &str, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .args(["run", &format!("{name}.shiki")])
        .args((!args.is_empty()).then_some("--"))
        .args(args);
    run(&mut cmd)
}

fn same(label: &str, native: &Output, expected: &Output) {
    assert_eq!(text(&native.stdout), text(&expected.stdout), "{label}");
    assert_eq!(text(&native.stderr), text(&expected.stderr), "{label}");
    assert_eq!(native.status.code(), expected.status.code(), "{label}");
}

#[test]
fn guarded_word_rotations_and_inclusive_bool_updates() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = r#"import std.cli
fn twist(x: Int, k: Int) -> Int {
  let u = 4294967295 & x
  4294967295 & ((u >> (32 - k)) | (u << k))
}
fn words(x: Int) effects { Console } {
  println(twist(x, 0))
  println(twist(x, 1))
  println(twist(x, 31))
  println(twist(x, 32))
  println(((x >> 5) | (x << 27)) & 4294967295)
  let u = x & 4294967295
  println(((u >> 5) | (u << 27)) & 4294967295)
  println(((u >> 5) | (u << 26)) & 4294967295)
  println((u >> 5) | (u << 27))
}
fn mark(mut bits: Array[Bool], start: Int, n: Int, p: Int) -> Array[Bool] {
  let mut m = start
  while m <= n {
    bits[m] = true
    m += p
  }
  bits
}
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let args = await Cli.args()?
  let case = args[0].to_int().unwrap()
  let bits = Array.filled(15, false)
  match case {
    0 => {
      for x in [Int.MIN, Int.MAX, -1, -17, 0, 1, 4294967296, 4294967299] { words(x) }
      for p in [2, 3, 7] { println(mark(Array.filled(15, false), 0, 14, p)) }
      let alias = bits
      println(mark(bits, 4, 14, 2))
      println(alias)
      println(mark(bits, 16, 14, 0))
      println(mark(bits, 0, -1, -1))
    },
    1 => println(mark(bits, 0, 15, 3)),
    2 => println(mark(bits, -1, 14, 2)),
    3 => println(mark(bits, 1, 14, -2)),
    4 => println(mark(bits, 15, 15, 0)),
    5 => println(mark(bits, 1, 14, Int.MAX)),
    6 => println(mark(bits, 1, Int.MAX, Int.MAX)),
    7 => println(twist(-1, -1)),
    8 => println(twist(1, 64)),
    9 => println(twist(1, 33)),
    _ => println(twist(1, case)),
  }
  Ok(())
}
"#;
    fs::write(dir.join("guards.shiki"), src).unwrap();
    let exe = build(dir, "guards");
    for case in (0..=9).chain([65]) {
        let arg = case.to_string();
        let expected = interpreter(dir, "guards", &[&arg]);
        assert_eq!(expected.status.success(), case == 0, "{expected:?}");
        if case != 0 {
            let code = if case <= 4 { "SHK-R007" } else { "SHK-R001" };
            assert!(text(&expected.stderr).contains(code), "{expected:?}");
        }
        let native = run(Command::new(&exe).current_dir(dir).arg(&arg));
        same(&arg, &native, &expected);
    }
    let clif = run(Command::new(compiler()).current_dir(dir).args([
        "build",
        "guards.shiki",
        "--emit",
        "clif",
    ]));
    assert!(clif.status.success(), "{clif:?}");
    // Only the two interior counts and the complementary masked right
    // rotation qualify. The other shifts must retain their full Int result.
    assert_eq!(text(&clif.stdout).matches(" = rotl ").count(), 3);
}

#[test]
fn programs_match_the_interpreter() {
    compare_programs(PROGRAMS);
}

#[test]
fn sequences_and_parsing_match_the_interpreter() {
    compare_programs(fixtures!["arrays", "collections", "flat_maps", "parse"]);
}

#[test]
fn zstd_limits_and_padded_email_match_the_interpreter() {
    compare_programs(fixtures![
        "zstd_limit",
        "zstd_limit_arrays",
        "email_padding"
    ]);
}

#[test]
fn map_probes_preserve_effects_snapshots_and_derivatives() {
    compare_programs(fixtures!["map_probes"]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("bounds.shiki"),
        r#"fn main() effects { Console } {
      let m: Map[String, Int] = Map.new()
      println(m.get("雪🙂".substring(0, 3).unwrap()))
    }"#,
    )
    .unwrap();
    let expected = interpreter(dir, "bounds", &[]);
    assert!(text(&expected.stderr).contains("called unwrap on None"));
    let exe = build(dir, "bounds");
    same(
        "bounds",
        &run(Command::new(exe).current_dir(dir)),
        &expected,
    );
}

fn native_count(stderr: &str, field: &str) -> u64 {
    stderr
        .split_whitespace()
        .find_map(|word| word.strip_prefix(field))
        .unwrap_or_else(|| panic!("missing {field} in {stderr}"))
        .parse()
        .unwrap()
}

#[test]
fn deque_branching_copies_only_the_edit_path() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("branch.shiki"),
        r#"fn main() effects { Console } {
  let mut d: Deque[Int] = Deque.new()
  let mut history: Array[Deque[Int]] = []
  let mut snap: Deque[Int] = Deque.new()
  for i in 0..<1024 {
    history = history.push(d)
    d = d.push_back(i)
    snap = snap.push_front(i)
  }
  let tree = Deque.from(Array.filled(1024, 7))
  for i in 0..<512 {
    assert history[i].len() == i && history[i + 1].back() == Some(i)
    assert snap.push_front(i).get(1) == Some(1023)
    assert snap.push_back(i).get(1024) == Some(i)
    assert tree.push_front(i).get(1) == Some(7)
    let (x, rest) = tree.pop_front().unwrap()
    assert x == 7 && rest.len() == 1023
  }
  println((d.len(), snap.back(), tree.len()))
}"#,
    )
    .unwrap();
    let exe = build(dir, "branch");
    let o = run(Command::new(exe).env("SHIKI_NATIVE_COUNTS", "full"));
    assert!(o.status.success(), "{o:?}");
    assert_eq!(text(&o.stdout).trim(), "(1024, Some(0), 1024)");
    let stderr = text(&o.stderr);
    let count = |field| native_count(&stderr, field);
    // Path copying needs about 7 MiB. Even one full ring per iteration
    // of the second loop alone would exceed this bound.
    assert!(count("payload_bytes=") < 16 * 1024 * 1024, "{stderr}");
    assert_eq!(count("alloc_count="), count("free_count="));
    assert_eq!(
        count("alloc_count=") + count("retain_count="),
        count("release_count=")
    );
}

#[test]
fn deque_short_reads_do_not_materialize_the_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("short_reads.shiki"),
        r#"fn main() effects { Console } {
  let q = Deque.from(Array.filled(8192, 7))
  let mut total = 0
  for _ in 0..<128 {
    total += q.iter().take(1).collect()[0]
    total += q.iter().find(fn(x: Int) { x == 7 }).unwrap()
    assert q.iter().any(fn(x: Int) { x == 7 })
  }
  println(total)
}"#,
    )
    .unwrap();
    let exe = build(dir, "short_reads");
    let o = run(Command::new(exe).env("SHIKI_NATIVE_COUNTS", "full"));
    assert!(o.status.success(), "{o:?}");
    assert_eq!(text(&o.stdout).trim(), "1792");
    let stderr = text(&o.stderr);
    let count = |field| native_count(&stderr, field);
    // Even including construction, stay below the payload needed for
    // one full Int array per pass. Exercise the direct pipeline syntax.
    assert!(count("payload_bytes=") < 128 * 8192 * 8, "{stderr}");
    assert_eq!(count("alloc_count="), count("free_count="));
    assert_eq!(
        count("alloc_count=") + count("retain_count="),
        count("release_count=")
    );
}

#[test]
fn compact_map_and_set_keys_do_not_pin_the_source_array() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = include_str!("fixtures/native_basic/row_keys.shiki");
    fs::write(dir.join("row_keys.shiki"), source).unwrap();
    let exe = build(dir, "row_keys");
    let o = run(Command::new(exe).env("SHIKI_NATIVE_COUNTS", "full"));
    assert!(o.status.success(), "{o:?}");
    assert_eq!(text(&o.stdout).trim(), "(128, 128, 128)");
    let stderr = text(&o.stderr);
    let count = |field| native_count(&stderr, field);
    assert_eq!(count("cow_count="), 0, "{stderr}");
    assert_eq!(count("alloc_count="), count("free_count="));
    assert_eq!(
        count("alloc_count=") + count("retain_count="),
        count("release_count=")
    );
}

fn measured_run(dir: &Path, name: &str, source: &str) -> (String, String) {
    fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
    let exe = build(dir, name);
    let out = run(Command::new(exe).env("SHIKI_NATIVE_COUNTS", "full"));
    assert!(out.status.success(), "{out:?}");
    let counts = text(&out.stderr);
    let count = |key| native_count(&counts, key);
    assert_eq!(count("alloc_count="), count("free_count="), "{counts}");
    assert_eq!(
        count("alloc_count=") + count("retain_count="),
        count("release_count="),
        "{counts}"
    );
    (text(&out.stdout), counts)
}

fn measure_loop(dir: &Path, name: &str, source: &str) -> (String, (u64, u64, u64)) {
    let (answer, counts) = measured_run(dir, name, source);
    let count = |key| native_count(&counts, key);
    (
        answer,
        (
            count("alloc_count="),
            count("retain_count="),
            count("frame_count="),
        ),
    )
}

#[test]
fn native_word_and_pair_loops_have_constant_cost() {
    let tmp = tempfile::tempdir().unwrap();
    let sources = [
        r#"fn main() effects { Console } {
  let mut a = 123456789u64
  for i in 0..<LIMIT {
    let x = U64.try_from(i + 1).unwrap()
    let y = (x * 2654435761u64) ^ (a >> 3u64)
    a = (a + y / 7u64 + y % 7u64) & 1073741823u64
  }
  println(a)
}"#,
        r#"fn main() effects { Console } {
  let c = Complex(-0.1, 0.3)
  let mut z = Complex(0.0, 0.0)
  for i in 0..<LIMIT {
    z = z * z + c
    if z.norm_sq() > 4.0 { break }
  }
  println((z.real(), z.imag()))
}"#,
        r#"enum Kind { A, B, C, D }
fn main() effects { Console } {
  let keys = [Kind.A, Kind.B, Kind.C, Kind.D]
  let mut m: EnumMap[Kind, Int] = EnumMap.filled(0)
  let mut s: EnumSet[Kind] = EnumSet.empty()
  for i in 0..<LIMIT {
    let k = keys[i & 3]
    m = m.set(k, m.get(k) + 1)
    m[Kind.A] = m[Kind.A] + 1
    s = s.insert(k)
  }
  println((m[Kind.A], m[Kind.D], s.len()))
}"#,
    ];
    for src in sources {
        let measure = |n| {
            let dir = tmp.path();
            let (answer, counts) = measure_loop(dir, "loop", &src.replace("LIMIT", n));
            let expected = interpreter(dir, "loop", &[]);
            assert!(expected.status.success(), "{expected:?}");
            assert_eq!(answer, text(&expected.stdout));
            counts
        };
        assert_eq!(measure("16"), measure("1024"), "{src}");
    }
}

#[test]
fn native_word_traps_keep_the_expression_byte_range() {
    let tmp = tempfile::tempdir().unwrap();
    let cases = [
        ("U64.MAX + 1u64", "SHK-R001"),
        ("0u64 - 1u64", "SHK-R001"),
        ("U64.MAX * 2u64", "SHK-R001"),
        ("(1u64 << 32) * (1u64 << 32)", "SHK-R001"),
        ("1u64 << 64", "SHK-R001"),
        ("1u64 >> 64u64", "SHK-R001"),
        ("1u64 >> U64.MAX", "SHK-R001"),
        ("1u64 << 9223372036854775808u64", "SHK-R001"),
        ("U64.MAX / 0u64", "SHK-R002"),
        ("U64.MAX % 0u64", "SHK-R002"),
        ("U64.try_from(-1).unwrap()", "SHK-R003"),
    ];
    let mut src = String::from(
        "import std.cli\n// 符号なし\nasync fn main() -> Result[Unit, String] effects { Async, Console } {\n  let args = await Cli.args()?\n  let x = match args[0] {\n",
    );
    let mut spans = vec![];
    for (i, (expr, _)) in cases.iter().enumerate() {
        src.push_str(&format!("    \"{i}\" => "));
        spans.push((src.len(), src.len() + expr.len()));
        src.push_str(expr);
        src.push_str(",\n");
    }
    src.push_str("    _ => 0u64,\n  }\n  println(x)\n  Ok(())\n}\n");
    let dir = tmp.path();
    fs::write(dir.join("word.shiki"), &src).unwrap();
    let exe = build(dir, "word");
    for (i, (expr, code)) in cases.iter().enumerate() {
        let out = run(Command::new(&exe)
            .current_dir(dir)
            .arg(i.to_string())
            .env("SHIKI_DIAGNOSTIC_FORMAT", "json"));
        assert!(!out.status.success(), "{expr}");
        let err: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["code"], *code, "{expr}: {err}");
        assert_eq!(err["span"]["startByte"], spans[i].0, "{expr}: {err}");
        assert_eq!(err["span"]["endByte"], spans[i].1, "{expr}: {err}");
    }
}

#[test]
fn native_word_order_bits_complex_and_enum_snapshots() {
    compare_programs(&[(
        "specialized",
        r#"enum K { A, B }
struct Row { word: U64 }
fn main() effects { Console } {
  let hi = 1u64 << 63
  let lo = hi - 1u64
  let top = U64.MAX
  println((top > 0u64, hi >= lo, lo < hi, hi <= lo, hi == lo, hi != lo))
  println((top / hi, top % hi, hi >> 63u64, hi << 1, (hi | lo).count_ones()))
  println((U64.try_from(-5), U64.try_from(Int.MAX), top.to_string()))
  println((Row { word: hi }, [lo, hi, top], Map.from([(hi, 1), (lo, 2)]).get(hi)))
  println((top.wrapping_add(2u64), top.saturating_mul(2u64), hi.rotate_left(1)))
  let a = Complex(1.0, -0.0)
  let b = Complex(2.0, 3.0)
  let big = Complex(1.0e300, -1.0e300)
  let tiny = Complex(1.0e-300, 1.0e-300)
  println((a + b, a - b, a * b, -a, b.norm_sq(), big / big, tiny / tiny))
  let nan = F64.from_bits(9221120237041090561u64)
  let z = Complex(nan, 2.0)
  assert z.real().to_bits() == 9221120237041090561u64
  assert (-z).real().to_bits() == (-nan).to_bits()
  assert (z + b).real().to_bits() == 9221120237041090560u64
  assert (z - b).real().to_bits() == 9221120237041090560u64
  assert (z * b).real().to_bits() == 9221120237041090560u64
  assert (z / b).real().to_bits() == 9221120237041090560u64
  assert z.norm_sq().to_bits() == 9221120237041090560u64
  println((nan.to_bits(), (z * b).real().to_bits(), z.norm_sq().to_bits(), (-a).imag().to_bits()))
  let mut m: EnumMap[K, Int] = EnumMap { A: 1, B: 2 }
  let alias = m
  m = m.set(K.A, 7)
  let middle = m
  m[K.B] = 9
  println((alias[K.A], alias[K.B], middle[K.A], middle[K.B], m[K.A], m[K.B]))
}"#,
    )]);
}

#[test]
fn scalar_wrappers_and_unwraps_have_constant_native_cost() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let sources = [
        r#"newtype Pos = Int where self >= 0
fn step(s: Pos) -> Pos {
  let n = s.value() + 1
  if n >= 0 { Pos.try_from(n).unwrap() } else { s }
}
fn main() effects { Console } {
  let mut x = Pos.try_from(0).unwrap()
  let mut sum = 0
  for _ in 0..<1000 {
    x = step(x)
    sum += x.value()
  }
  println(sum)
}"#,
        r#"fn main() effects { Console } {
  let mut m: Map[Int, Int] = Map.new().insert(0, 0)
  let mut sum = 0
  for _ in 0..<1000 {
    m = m.insert(0, m.get(0).unwrap() + 1)
    sum += m.get(0).unwrap_or(-1)
  }
  println(sum)
}"#,
    ];
    for source in sources {
        let measure = |n: u64| {
            let (answer, counts) =
                measure_loop(dir, "loop", &source.replace("1000", &n.to_string()));
            assert_eq!(answer.trim(), (n * (n + 1) / 2).to_string());
            counts
        };
        assert_eq!(measure(1000), measure(10), "{source}");
    }
}

#[test]
fn existing_map_updates_allocate_no_frames_or_objects() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let program = include_str!("../../../benchmarks/collections/map_accumulate.shiki");
    let (_, initial) = measure_loop(dir, "initial", &program.replace("400000", "997"));
    let (answer, updates) = measure_loop(dir, "updates", program);
    assert_eq!(answer.trim(), "575828121");
    assert_eq!(updates, initial);
    // The first pass creates eight detached keys. Every later substring
    // and every hit must cost zero additional allocated objects or frames.
    let keys = r#"fn main() effects { Console } {
      let s = "ACGTGATT".repeat(2048)
      let mut m: Map[String, Int] = Map.new()
      for i in 0..<8000 {
        let k = s.substring(i, i+6).unwrap()
        m = m.insert(k, m.get(k).unwrap_or(0) + 1)
      }
      println(m.get("ACGTGA"))
    }"#;
    let (_, initial) = measure_loop(dir, "keys", &keys.replace("8000", "8"));
    let (answer, updates) = measure_loop(dir, "views", keys);
    assert_eq!(answer.trim(), "Some(1000)");
    assert_eq!(updates, initial);
}

#[test]
fn existing_map_updates_move_owned_values_and_preserve_snapshots() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // Each key's payload grows. Count CoW separately from normal capacity
    // growth, which can allocate even when the update is in place.
    let owned = r#"struct Row { xs: Array[Int] }
fn main() effects { Console } {
  let mut g: Map[Int, Array[Int]] = Map.new()
  let mut text: Map[Int, String] = Map.new()
  let mut rows: Map[String, Row] = Map.new()
  let mut sets: Map[Int, Set[Int]] = Map.new()
  for i in 0..<LIMIT {
    let k = i % 4
    g = g.insert(k, g.get(k).unwrap_or([]).push(i))
    g = g.update(k, fn(xs) { xs.push(i) })
    g = g.upsert(k, [i], fn(xs) { xs.push(i) })
    text = text.insert(k, text.get(k).unwrap_or("") + "x")
    let key = k.to_string()
    let row = rows.get(key).unwrap_or(Row { xs: [] })
    rows = rows.insert(key, Row { xs: row.xs.push(i) })
    sets = sets.insert(k, sets.get(k).unwrap_or(Set.new()).insert(i))
  }
  println((g.get(1).unwrap().len(), text.get(1).unwrap().len(), rows.get("1").unwrap().xs.len(), sets.get(1).unwrap().len()))
}"#;
    for n in [16, 2048] {
        let (out, counts) = measured_run(dir, "owned", &owned.replace("LIMIT", &n.to_string()));
        let len = n / 4;
        assert_eq!(out.trim(), format!("({}, {len}, {len}, {len})", 3 * len));
        for field in ["cow_count=", "cow_bytes="] {
            assert_eq!(native_count(&counts, field), 0, "{counts}");
        }
    }

    // The callee may consume its argument even when the caller still
    // holds another reference. The runtime must then keep the old entry.
    let shared = r#"struct Row { xs: Array[Int] }
fn grow(mut g: Map[String, Array[Int]]) -> Map[String, Array[Int]] {
  g = g.insert("k", g.get("k").unwrap_or([]).push(2))
  g
}
fn main() effects { Console } {
  let mut g = Map.new().insert("k", [1])
  let snap = g
  g = grow(g)
  let next = g
  g = g.update("k", fn(xs) { xs.push(3) })
  let last = g
  g = g.upsert("k", [], fn(xs) { xs.push(4) })
  println((snap.get("k"), next.get("k"), last.get("k"), g.get("k")))
  g = g.insert("other", g.get("k").unwrap().push(5))
  assert g.get("k").unwrap() == [1, 2, 3, 4]
  assert g.get("other").unwrap() == [1, 2, 3, 4, 5]
  let mut nested = Map.new().insert(0, Map.new().insert(1, Row { xs: [5] }))
  let saved = nested
  nested[0][1].xs .= push(6)
  println((saved.get(0).unwrap().get(1).unwrap().xs, nested.get(0).unwrap().get(1).unwrap().xs))
}"#;
    let (out, _) = measured_run(dir, "shared", shared);
    assert_eq!(
        out,
        "(Some([1]), Some([1, 2]), Some([1, 2, 3]), Some([1, 2, 3, 4]))\n([5], [5, 6])\n"
    );
}

fn compare_programs(programs: &[(&str, &str)]) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (name, source) in programs {
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        let expected = interpreter(dir, name, &[]);
        assert!(expected.status.success(), "{name}: {expected:?}");
        let exe = build(dir, name);
        same(name, &run(Command::new(exe).current_dir(dir)), &expected);
    }
}

/// All 20,171 rows of the official conformance test, Hangul included, in a
/// program that prints the number of wrong results (ADR 0385). The interpreter
/// and native code share the tables, so there is no version to allow for.
#[test]
fn normalization_passes_the_official_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("rows.shiki"),
        normalization::program(&normalization::rows()),
    )
    .unwrap();
    let expected = interpreter(dir, "rows", &[]);
    assert_eq!(text(&expected.stderr), "");
    assert_eq!(text(&expected.stdout), "0\n");
    let exe = build(dir, "rows");
    same("rows", &run(Command::new(exe).current_dir(dir)), &expected);
}

/// Stage 2 writes the JavaScript of a package itself, and the provider call
/// reaches the engine's `normalize` (ADR 0385).
#[test]
fn normalization_in_direct_javascript_matches_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let fixture = include_str!("fixtures/native_basic/normalization.shiki");
    fs::write(dir.join("forms.shiki"), fixture).unwrap();
    let expected = interpreter(dir, "forms", &[]);
    let o = run(Command::new(compiler()).current_dir(dir).args([
        "build",
        "forms.shiki",
        "--target",
        "js",
        "-o",
        "forms.mjs",
    ]));
    assert!(o.status.success(), "{}", text(&o.stderr));
    let node = run(Command::new("node").current_dir(dir).arg("forms.mjs"));
    same("forms", &node, &expected);
}

/// The JIT has no providers. Stage 2 itself refuses the program with the code
/// that the host driver uses, before the first line is printed.
#[test]
fn the_jit_refuses_a_program_that_normalizes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let fixture = include_str!("fixtures/native_basic/numeric_normalization.shiki");
    fs::write(dir.join("mixed.shiki"), fixture).unwrap();
    let trace = dir.join("trace");
    let refused = |format: &[&str]| {
        let _ = fs::remove_file(&trace);
        let o = run(Command::new(compiler())
            .current_dir(dir)
            .args(["run", "mixed.shiki", "--target", "jit"])
            .args(format)
            .env("SHIKI_PIPELINE_TRACE", &trace));
        assert_eq!((o.status.code(), &*text(&o.stdout)), (Some(1), ""));
        let route = fs::read_to_string(&trace).unwrap();
        for key in [
            "\"actualRoute\":\"unsupported\"",
            "\"reason\":\"core_unsupported\"",
            "\"feature\":\"provider call\"",
        ] {
            assert!(route.contains(key), "{route}");
        }
        text(&o.stderr)
    };
    let plain = refused(&[]);
    assert!(plain.contains(": error[SHK-B001]: "), "{plain}");
    assert!(plain.contains("provider call"), "{plain}");
    let json = refused(&["--format=json"]);
    assert!(json.contains("\"code\":\"SHK-B001\""), "{json}");
}

/// The tables belong to a domain of their own in the archive.
#[test]
fn only_a_program_that_normalizes_links_the_tables() {
    use object::{Object, ObjectSymbol, SymbolKind};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let linked = |name: &str, body: &str| {
        let source = format!(
            "import std.text\nimport std.bytes\nfn main() effects {{ Console }} {{ println({body}) }}\n"
        );
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        let binary = fs::read(build(dir, name)).unwrap();
        // GNU ld --gc-sections removes every unreferenced section but can leave
        // a zero-byte STT_FILE entry in .symtab/.strtab when another symbol in
        // the same archive CGU is pulled in. Check live defined symbols when a
        // symbol table is present, and fall back to scanning raw bytes on PE.
        if let Ok(parsed) = object::File::parse(&*binary)
            && parsed.symbols().next().is_some()
        {
            return parsed.symbols().any(|s| {
                s.section_index().is_some()
                    && s.kind() != SymbolKind::File
                    && s.name().is_ok_and(|n| {
                        n.contains("unicode_normalization")
                            || n.contains("shiki_provider_v1_packet_unicode")
                    })
            });
        }
        let symbol = b"unicode_normalization";
        binary.windows(symbol.len()).any(|w| w == symbol)
    };
    assert!(linked("used", r#"text.nfc("a").unwrap()"#));
    assert!(!linked(
        "other",
        r#"bytes.base64([1]).unwrap() + text.to_snake_case("aB")"#
    ));
}

#[test]
fn traps_report_the_same_message_and_position() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut counts = vec![];
    for (name, source) in TRAPS {
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        let exe = build(dir, name);
        let cases = source
            .lines()
            .filter_map(|line| line.split_once(" => "))
            .filter(|(case, _)| case.trim().parse::<usize>().is_ok())
            .count();
        counts.push(cases);
        for case in 0..cases {
            let case = case.to_string();
            let expected = interpreter(dir, name, &[&case]);
            assert!(!expected.status.success(), "{name} {case} did not stop");
            let native = run(Command::new(&exe).current_dir(dir).arg(&case));
            same(&format!("{name} {case}"), &native, &expected);
        }
    }
    assert_eq!(counts, [52, 78, 17, 12]);
}

#[test]
fn image_functions_take_named_arguments() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("named.shiki"), NAMED).unwrap();
    let exe = build(dir, "named");
    let output = run(Command::new(exe).current_dir(dir));
    assert_eq!(text(&output.stderr), "");
    let limit = "Err(\"expected positive dimensions up to 4096, at most 65536 pixels\")\n";
    assert_eq!(
        text(&output.stdout),
        format!("Err(\"invalid image format\")\n{limit}{limit}Ok([2, 2, 2, 5, 5, 5])\n")
    );
}

/// A failed build leaves the file of an earlier one as it was.
fn refused(dir: &Path, name: &str, pipeline: &str, fault: &str) -> (Output, String) {
    let trace = dir.join("refused.trace");
    let _ = fs::remove_file(&trace);
    let old = dir.join("refused.exe");
    fs::write(&old, "old").unwrap();
    let o = run(Command::new(compiler())
        .current_dir(dir)
        .args(["build", name, "--target", "native", "-o", "refused.exe"])
        .args(["--pipeline", pipeline])
        .env("SHIKI_NO_CACHE", "1")
        .env("SHIKI_TEST_CORE_FAULT", fault)
        .env("SHIKI_PIPELINE_TRACE", &trace));
    assert_eq!(o.status.code(), Some(1), "{name} {pipeline}: {o:?}");
    assert_eq!(fs::read(old).unwrap(), b"old", "{name} {pipeline}");
    (o, fs::read_to_string(trace).unwrap_or_default())
}

/// The interpreter could be wrong too, so state the place itself.
#[test]
fn traps_in_copied_bodies_name_the_place_in_the_source() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let (name, source) = TRAPS[3];
    fs::write(dir.join("copies.shiki"), source).unwrap();
    let exe = build(dir, name);
    for case in 0..12 {
        let marker = format!("({} + 100 / ", case % 6);
        let marker = if source.contains(&marker) {
            marker
        } else {
            format!("[{} + 100 / ", case % 6)
        };
        assert_eq!(source.matches(&marker).count(), 1, "{marker}");
        let at = source.find(&marker).unwrap() + marker.find("100").unwrap();
        let start = source[..at].rfind('\n').map_or(0, |i| i + 1);
        let line = source[..at].matches('\n').count() + 1;
        let column = source[start..at].chars().count() + 1;
        let native = run(Command::new(&exe).current_dir(dir).arg(case.to_string()));
        let place = format!("copies.shiki:{line}:{column}: ");
        assert!(
            text(&native.stderr).starts_with(&place),
            "{case}: expected {place}, found {}",
            text(&native.stderr)
        );
    }
}

/// A native build copies blanket impls before the parser reports an error.
#[test]
fn a_blanket_impl_without_a_bound_is_a_syntax_error() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for bound in ["", " ", " +", " A +", " + A"] {
        let head = format!("impl[T:{bound}] B for T");
        let source = format!(
            "trait A {{ fn a(self: Self) -> Int }}\ntrait B {{ fn b(self: Self) -> Int }}\n{head} {{ fn b(self: Self) -> Int {{ 1 }} }}\nimpl A for Int {{ fn a(self: Self) -> Int {{ self }} }}\nfn main() effects {{ Console }} {{ println(1.b()) }}\n"
        );
        fs::write(dir.join("bound.shiki"), source).unwrap();
        for pipeline in ["core", "auto"] {
            let (o, _) = refused(dir, "bound.shiki", pipeline, "");
            let found = text(&o.stderr);
            assert!(
                found.starts_with("bound.shiki:3:") && found.contains("error[SHK-P"),
                "{head} {pipeline}: {found}"
            );
        }
    }
}

#[test]
fn native_and_jit_wide_integers() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = include_str!("fixtures/native_basic/wide.shiki");
    fs::write(dir.join("wide.shiki"), source).unwrap();
    let expected = interpreter(dir, "wide", &[]);
    assert!(expected.status.success(), "{expected:?}");
    let exe = build(dir, "wide");
    same(
        "native",
        &run(Command::new(exe).current_dir(dir)),
        &expected,
    );
    let jit = run(Command::new(compiler()).current_dir(dir).args([
        "run",
        "wide.shiki",
        "--target",
        "jit",
    ]));
    same("jit", &jit, &expected);
}

/// A multibyte prefix distinguishes byte offsets from character offsets.
/// Compare the whole diagnostic, including the end of the operator expression.
#[test]
fn native_and_jit_wide_trap_spans() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (expr, code) in [
        ("U128.MAX + 1u128", "SHK-R001"),
        ("0u128 - 1u128", "SHK-R001"),
        ("I128.MAX + 1i128", "SHK-R001"),
        ("I128.MIN - 1i128", "SHK-R001"),
        ("-I128.MIN", "SHK-R001"),
        ("I128.MIN / -1i128", "SHK-R001"),
        ("I128.MIN % -1i128", "SHK-R001"),
        ("U128.MAX * 2u128", "SHK-R001"),
        ("I128.MIN * -1i128", "SHK-R001"),
        ("1u128 / 0u128", "SHK-R002"),
        ("1i128 % 0i128", "SHK-R002"),
        ("1u128 << 128u128", "SHK-R001"),
        ("1i128 >> -1i128", "SHK-R001"),
        ("1u128 >> 18446744073709551616u128", "SHK-R001"),
    ] {
        let source =
            format!("fn main() effects {{ Console }} {{\n  // 数\n  println({expr})\n}}\n");
        fs::write(dir.join("trap.shiki"), &source).unwrap();
        let args = ["run", "trap.shiki", "--format", "json"];
        let expected = run(Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir)
            .args(args));
        let diagnostic: serde_json::Value = serde_json::from_slice(&expected.stderr).unwrap();
        let start = source.find(expr).unwrap();
        assert_eq!(diagnostic["span"]["startByte"], start, "{expr}");
        assert_eq!(diagnostic["span"]["endByte"], start + expr.len(), "{expr}");
        assert_eq!(diagnostic["code"], code, "{expr}");
        for target in ["native", "jit"] {
            let output = run(Command::new(compiler())
                .current_dir(dir)
                .args(args)
                .args(["--target", target]));
            same(&format!("{target}: {expr}"), &output, &expected);
        }
    }
}

#[test]
fn a_refusal_keeps_the_earlier_executable() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("csv.shiki"),
        "fn main() effects { Console } {\n  println(Tensor[F64, 1, 1]([1.0]).to_csv())\n}\n",
    )
    .unwrap();
    for pipeline in ["core", "auto"] {
        let (o, trace) = refused(dir, "csv.shiki", pipeline, "");
        let found = text(&o.stderr);
        assert!(
            found.starts_with("csv.shiki:2:11: error[SHK-B001]"),
            "{pipeline}: {found}"
        );
        assert!(
            trace.contains("\"actualRoute\":\"unsupported\""),
            "{pipeline}: {trace}"
        );
    }
}

/// `parse` needs the prelude, but the first refusal does not say so. Invalid
/// Core from the second attempt is a bug of the compiler, not a refusal.
#[test]
fn a_compiler_bug_in_the_prelude_retry_is_loud() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("retry.shiki"),
        "fn main() effects { Console } {\n  println(\"42\".parse[Int]())\n}\n",
    )
    .unwrap();
    build(dir, "retry");
    for pipeline in ["core", "auto"] {
        let (o, trace) = refused(dir, "retry.shiki", pipeline, "prelude-main-result");
        let found = text(&o.stderr);
        assert!(found.contains("error[SHK-B006]"), "{pipeline}: {found}");
        assert!(!found.contains("SHK-B001"), "{pipeline}: {found}");
        assert!(!trace.contains("unsupported"), "{pipeline}: {trace}");
    }
}

/// Exercise the embedded compiler's number hooks without bootstrapping Stage 2.
#[cfg(unix)]
#[test]
fn compiler_host_builds_with_bootstrap_numbers() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("runtime.c"), shiki_rt::c_runtime_source()).unwrap();
    fs::write(
        dir.path().join("compiler_host.c"),
        include_bytes!("../src/compiler_host.c"),
    )
    .unwrap();
    let output = Command::new("cc")
        .current_dir(dir.path())
        .args([
            "-std=c11",
            "-DNDEBUG",
            "-DSHIKI_EXPECTED_ABI=4",
            "-DSHIKI_EMBEDDED_STAGE2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-c",
            "compiler_host.c",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", text(&output.stderr));
}

#[test]
fn dense_science_fields_and_crc_match_the_interpreter() {
    compare_programs(&[
        (
            "packets",
            r#"import std.tiff
import std.netcdf as nc
fn main() -> Result[Unit, String] effects { Console } {
  let samples = [-4.25, 0.0, 8.5, 1.75]
  let page = tiff.image(2, 2, 1, 64, tiff.Float, samples)?
  let pages = tiff.decode(tiff.encode([page], tiff.Uncompressed, tiff.BigEndian)?)?
  println(pages[0].data)
  let ds = nc.dataset().with_dimension("x", 2).with_dimension("y", 2)
    .with_variable(nc.variable("one", nc.NcDouble, ["x", "y"], samples))
    .with_variable(nc.variable("two", nc.NcDouble, ["y"], [0.125, -7.5]))
  let result = nc.decode(nc.encode(ds)?)?
  for v in result.variables { println((v.name, v.shape, v.values, v.dimensions)) }
  Ok(())
}
"#,
        ),
        (
            "crc",
            r#"import std.hash
fn main() effects { Console } {
  println(hash.crc32([]))
  println(hash.crc32([255]))
  println(hash.crc32([49,50,51,52,53,54,55,56,57]))
  println(hash.crc32([0,128,255,13,10,1,0]))
  println(hash.crc32(Array.filled(655360, 165)))
  println(hash.crc32([-1]))
  println(hash.crc32([0,256]))
}
"#,
        ),
    ]);
}
