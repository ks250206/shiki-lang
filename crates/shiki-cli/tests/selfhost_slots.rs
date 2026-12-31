//! Issue #609 on the shipped route: a Stage 1 compiler (the same code as
//! Stage 2) builds each program with `--target native --pipeline core`, once
//! with physical Slot sharing and once with the identity layout
//! (`SHIKI_OPT_DISABLE=slot-compression`). Both executables must behave the
//! same, balance their references and stay clean under ASan and UBSan, and
//! only the default build may reserve the smaller frames.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/compact.rs"]
mod compact;
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

macro_rules! coroutines {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_str!(concat!("fixtures/native_async/", $name, ".shiki")))),*]
    };
}

/// Suspension, cancellation and cleanup of async and generator ADTs (#588).
const COROUTINES: [(&str, &str); 11] = coroutines![
    "cancel",
    "failure",
    "combinators",
    "generators",
    "liveness",
    "nested",
    "guards",
    "relay",
    "errors",
    "buffered_failure",
    "select_cleanup",
];

const PROGRAMS: [(&str, &str); 4] = [
    // Scoped effects keep their scratch closure apart from edge staging (#586).
    (
        "effects",
        r#"effect Ask(x: String) -> Int
effect Tell(n: Int) -> Unit
fn body(tag: String) -> Int effects { Console, Ask, Tell } {
  let xs = [tag, "argument"]
  defer { println("defer ${xs[0]}") }
  let a = Ask(xs[1])
  Tell(a)
  let b = Ask("${xs[0]}${a}")
  a + b
}
fn main() effects { Console } {
  let shared = ["handler", "outer"]
  defer { println(shared[1]) }
  let run = fn(tag: String) -> Int effects { Console } {
    Ask.handle(
      fn() effects { Console, Ask } {
        Tell.handle(fn() effects { Console, Ask, Tell } { body(tag) }, fn(n: Int) effects { Console } { println("${shared[0]} ${n}") })
      },
      fn(x: String) effects { Console } { println(x); x.len() },
    )
  }
  println(run("one"))
  println(run("three"))
}
"#,
    ),
    // Tail edges swap owners in place (#587), then a trap below real calls.
    (
        "tails",
        r#"enum L { Nil, Cons(Int, L) }
fn swap(n: Int, a: String, b: Array[Int], c: String) -> String {
  if n == 0 { "${a}|${b}|${c}" } else { swap(n - 1, c, b.push(n), a) }
}
fn build(n: Int, acc: L) -> L { if n == 0 { acc } else { build(n - 1, L.Cons(n, acc)) } }
fn len(l: L, acc: Int) -> Int { match l { L.Nil => acc, L.Cons(_, rest) => len(rest, acc + 1) } }
fn dig(n: Int, s: String, xs: Array[String]) -> Int {
  if n == 0 { return xs[7].len() }
  let t = "${s}${n}"
  let r = dig(n - 1, t, xs.push(t))
  r + t.len()
}
fn main() effects { Console } {
  println(swap(7, "left", [], "right"))
  println(len(build(4000, L.Nil), 0))
  println(dig(8, "", []))
  defer { println("cleanup") }
  println(dig(3, "", []))
}
"#,
    ),
    // Records, unboxed results, maps and copy on write in reused Slots.
    (
        "values",
        r#"struct P { name: String, xs: Array[Int] }
fn half(n: Int) -> Result[Int, String] { if n % 2 == 0 { Ok(n / 2) } else { Err("odd ${n}") } }
fn quarter(n: Int) -> Result[Int, String] { let a = half(n)?; let b = half(a)?; Ok(a + b) }
fn main() effects { Console } {
  let mut p = P { name: "p", xs: [1] }
  let keep = p
  let mut seen: Map[String, Int] = Map.new()
  let mut sums = [0, 0, 0]
  for i in 0..<9 {
    match quarter(i) {
      Ok(v) => { sums[i % 3] = sums[i % 3] + v; seen = seen.insert("ok", v) },
      Err(e) => { seen = seen.insert(e, i) },
    }
    let old = p
    p = P { name: "${old.name}${i}", xs: old.xs.push(i) }
    let r = half(i)
    println(r)
  }
  println(sums)
  println(p.xs)
  println(keep.xs)
  println(seen)
  let last = p.xs[sums[0] + 100]
  println(last)
}
"#,
    ),
    // Two operands of a failed assertion, and values on opposite arms.
    (
        "arms",
        r#"enum S { A(String), B(Array[String]), C(Int, String) }
fn show(s: S) -> String {
  match s {
    S.A(x) => { let t = "${x}!"; t + t },
    S.B(xs) => { let u = xs[0] + xs[1]; u + u },
    S.C(n, y) => { let v = "${n}${y}"; v + v },
  }
}
fn main() effects { Console } {
  for s in [S.A("a"), S.B(["b", "c"]), S.C(3, "d")] { println(show(s)) }
  let text = show(S.A("long"))
  let n = text.len()
  assert n < 4
}
"#,
    ),
];

fn command(program: &Path, dir: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(dir);
    for key in [
        "SHIKI_NATIVE_COUNTS",
        "SHIKI_OPT_DISABLE",
        "SHIKI_NATIVE_SLOTS",
        "SHIKI_NATIVE_INSTRUMENT",
    ] {
        cmd.env_remove(key);
    }
    cmd
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `key=number` fields of the last line starting with `head`.
fn fields(text: &str, head: &str) -> BTreeMap<String, u64> {
    let line = text
        .lines()
        .rfind(|l| l.split(' ').next() == Some(head))
        .unwrap_or_else(|| panic!("{head} in {text}"));
    line.split(' ')
        .filter_map(|f| f.split_once('='))
        .filter_map(|(k, v)| Some((k.to_owned(), v.parse().ok()?)))
        .collect()
}

/// Build and return the module totals of the Slot audit.
fn build(
    stage: &Path,
    dir: &Path,
    name: &str,
    exe: &str,
    disable: &str,
    cc: Option<&Path>,
) -> BTreeMap<String, u64> {
    let audit = build_with(stage, dir, name, exe, disable, cc, false);
    fields(&audit, "native_slots_total")
}

fn build_with(
    stage: &Path,
    dir: &Path,
    name: &str,
    exe: &str,
    disable: &str,
    cc: Option<&Path>,
    instrument: bool,
) -> String {
    let mut cmd = command(stage, dir);
    if instrument {
        cmd.env("SHIKI_NATIVE_INSTRUMENT", "1");
    }
    cmd.args([
        "build",
        &format!("{name}.shiki"),
        "--target",
        "native",
        "--pipeline",
        "core",
        "-o",
        exe,
    ])
    .env("SHIKI_OPT_DISABLE", disable)
    .env("SHIKI_NATIVE_SLOTS", "1");
    if let Some(cc) = cc {
        cmd.arg("--cc").arg(cc);
    }
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{name}: {o:?}");
    text(&o.stderr)
}

fn run(dir: &Path, exe: &str, counts: bool) -> Output {
    let mut cmd = command(&dir.join(exe), dir);
    cmd.arg("--format=json")
        .env("SHIKI_BACKTRACE", "full")
        // Apple's ASan has no leak detection. The counts cover leaks there.
        .env(
            "ASAN_OPTIONS",
            if cfg!(target_os = "linux") {
                "detect_leaks=1:abort_on_error=0"
            } else {
                "abort_on_error=0"
            },
        )
        .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1");
    if counts {
        // With several workers a sibling can start its next wait before or
        // after its cancellation, and that wait allocates. One worker gives
        // both executables the same schedule.
        cmd.env("SHIKI_NATIVE_COUNTS", "full")
            .env("SHIKI_ASYNC_WORKERS", "1");
    }
    cmd.output().unwrap()
}

fn same(name: &str, a: &Output, b: &Output) {
    assert_eq!(text(&a.stdout), text(&b.stdout), "{name} stdout");
    assert_eq!(text(&a.stderr), text(&b.stderr), "{name} stderr");
    assert_eq!(a.status.code(), b.status.code(), "{name} status");
}

/// A compiler driver with ASan and UBSan, when this host can run its output.
fn sanitizer(dir: &Path) -> Option<PathBuf> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::PermissionsExt;
        let wrapper = dir.join("cc-san");
        fs::write(
            &wrapper,
            "#!/bin/sh\nexec cc -fsanitize=address,undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join("probe.c"), "int main(void) { return 0; }\n").unwrap();
        let probe = Command::new(&wrapper)
            .current_dir(dir)
            .args(["probe.c", "-o", "probe.exe"])
            .output()
            .ok()?;
        let runs = probe.status.success()
            && Command::new(dir.join("probe.exe"))
                .status()
                .is_ok_and(|s| s.success());
        runs.then_some(wrapper)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = dir;
        None
    }
}

fn check(group: &[(&str, &str)], against_interpreter: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    let san = sanitizer(dir);
    for &(name, source) in group {
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        let shared = build(&stage, dir, name, "new.exe", "", None);
        let identity = build(&stage, dir, name, "old.exe", "slot-compression", None);
        // Sharing is the default here, without a silent verifier fallback.
        assert_eq!(shared["identity"], 0, "{name}: {shared:?}");
        assert_eq!(shared["values"], identity["values"], "{name}");
        assert_eq!(shared["logical"], identity["physical"], "{name}");
        assert!(
            shared["physical"] * 3 < identity["physical"] * 2,
            "{name}: {shared:?}"
        );
        let (new, old) = (run(dir, "new.exe", false), run(dir, "old.exe", false));
        same(name, &new, &old);
        if against_interpreter {
            let reference = command(Path::new(env!("CARGO_BIN_EXE_shiki")), dir)
                .args(["run", &format!("{name}.shiki"), "--format=json"])
                .args(["--target", "interpreter", "--pipeline", "legacy"])
                .output()
                .unwrap();
            assert_eq!(text(&new.stdout), text(&reference.stdout), "{name}");
            assert_eq!(new.status.code(), reference.status.code(), "{name}");
        }
        let count = |exe| fields(&text(&run(dir, exe, true).stderr), "native_counts");
        let (a, b) = (count("new.exe"), count("old.exe"));
        for c in [&a, &b] {
            assert_eq!(c["alloc_count"], c["free_count"], "{name}");
            assert_eq!(
                c["alloc_count"] + c["retain_count"],
                c["release_count"],
                "{name}"
            );
        }
        for key in [
            "alloc_count",
            "retain_count",
            "release_count",
            "frame_count",
        ] {
            assert_eq!(a[key], b[key], "{name} {key}");
        }
        assert!(a["frame_init_bytes"] < b["frame_init_bytes"], "{name}");
        if let Some(cc) = &san {
            build(&stage, dir, name, "san.exe", "", Some(cc));
            same(name, &run(dir, "san.exe", false), &new);
        }
    }
}

#[test]
fn programs_share_slots_on_the_shipped_route() {
    check(&PROGRAMS, true);
}

#[test]
fn coroutines_share_slots_on_the_shipped_route() {
    check(&COROUTINES, false);
}

#[derive(Clone, Copy)]
enum Boundary {
    Composite,
    Scalar,
    Slot,
}

/// Issue #610: options of scalars in frameless calls, then traps, the call
/// depth limit and owners that stay live in the caller. ADR 0425 also
/// changes how private scalar calls return results. The effectful control
/// keeps the Slot ABI in both builds and must stay byte-identical.
const DIRECT: [(&str, &str, Boundary); 6] = [
    (
        "options",
        r#"fn half(n: Int) -> Option[Int] { if n % 2 == 0 { Some(n / 2) } else { None } }
fn steps(n: Int, o: Option[Int]) -> Option[Int] {
  if n == 0 { return o }
  let r = steps(n - 1, match o { Some(x) => half(x), None => Some(n * 8) })
  match r { Some(x) if x % 7 == 3 => None, _ => r }
}
fn flag(o: Option[Int]) -> Option[Bool] { match o { Some(x) => Some(x > 4), None => None } }
fn unit(o: Option[Bool]) -> Option[Unit] { match o { Some(true) => Some(()), _ => None } }
fn text(o: Option[String]) -> Option[String] { o }
fn list(o: Option[Array[Int]]) -> Option[Array[Int]] { o }
fn some[T](o: Option[T], n: Int) -> Int { match o { Some(_) => 60 / n, None => 0 } }
fn main() effects { Console } {
  let xs = [10, 20, 30, 40]
  for n in 0..<12 {
    let r = steps(n, Some(n))
    println(r)
    println(flag(r))
    println(unit(flag(r)))
    println(r == Some(0))
    let view = list(Some(xs[1..<3]))
    let word = text(Some(f"word{n}"[2..<5]))
    println(some(view, n + 1) + some(word, n + 1))
    println(some(Some(xs[2..<4].push(n)), 2) + some(Some(f"{n}"), 3))
    println(some(list(None), 0))
    println(view)
    println(word)
    println(n.checked_add(9223372036854775800))
  }
  println(xs)
}
"#,
        Boundary::Composite,
    ),
    // Keep both trapping divisions behind a real Option call. A recursive
    // relay cannot be inlined, even at the depth-zero call from seen.
    (
        "option_trap",
        r#"fn relay(n: Int, d: Option[Int], depth: Int) -> Option[Int] {
  if depth == 0 { return match d { Some(x) => Some(n / x), None => None } }
  let r = relay(n, d, depth - 1)
  match r { Some(x) => Some(x + 1), None => r }
}
fn seen(o: Option[Array[String]], n: Int) -> Int {
  match o { Some(_) => relay(6, Some(n), 0).unwrap_or(0), None => 0 }
}
fn work(tag: String, d: Int) -> Option[Int] effects { Console } {
  let kept = [f"{tag}!", "kept"]
  let mut last: Option[Int] = Some(5)
  defer { println(kept) }
  defer { println(last) }
  last = relay(9, Some(3), 1)
  println(seen(Some(kept[0..<1]), d + 1))
  println(seen(Some([f"moved {d}"]), d))
  last = relay(9, Some(d), 1)
  last
}
fn main() effects { Console } { println(work("a", 2)); println(work("b", 0)) }
"#,
        Boundary::Composite,
    ),
    (
        "option_relay_trap",
        r#"fn relay(n: Int, d: Option[Int], depth: Int) -> Option[Int] {
  if depth == 0 { return match d { Some(x) => Some(n / x), None => None } }
  let r = relay(n, d, depth - 1)
  match r { Some(x) => Some(x + 1), None => r }
}
fn main() effects { Console } {
  let kept = [f"owner{1}"]
  let mut last: Option[Int] = Some(5)
  defer { println(kept) }
  defer { println(last) }
  last = relay(9, Some(3), 1)
  last = relay(9, Some(0), 1)
}
"#,
        Boundary::Composite,
    ),
    (
        "option_depth",
        r#"fn down(n: Int, o: Option[Int]) -> Option[Int] {
  let r = down(n + 1, match o { Some(x) => Some(x + 1), None => Some(0) })
  match r { Some(x) => Some(x - 1), None => r }
}
fn main() effects { Console } {
  let kept = [f"owner{1}"]
  defer { println(kept) }
  println(down(0, None))
}
"#,
        Boundary::Composite,
    ),
    (
        "scalars",
        r#"fn even(n: Int) -> Bool { if n == 0 { true } else { odd(n - 1) } }
fn odd(n: Int) -> Bool { if n == 0 { false } else { even(n - 1) } }
fn main() effects { Console } { println([1]); println(even(31)) }
"#,
        Boundary::Scalar,
    ),
    (
        "slot_only",
        r#"fn emit(n: Int) effects { Console } {
  if n == 0 { println(n) } else { emit(n - 1) }
}
fn main() effects { Console } { emit(31) }
"#,
        Boundary::Slot,
    ),
];

/// CALLS becomes 128 calls. A result area for each would end the native stack
/// before the logical depth limit. `flip` recurses, so it is not inlined.
const WIDE: &str = r#"fn flip(o: Option[Int]) -> Option[Int] {
  match o { Some(x) => Some(0 - x), None => match flip(Some(1)) { Some(x) => Some(0 - x), None => None } }
}
fn down(n: Int, o: Option[Int]) -> Option[Int] {
  if n == 0 {
    let mut x = o
CALLS    return x
  }
  match down(n - 1, o) { Some(x) => Some(x + 1), None => None }
}
fn main() effects { Console } {
  let kept = [f"owner{1}"]
  defer { println(kept) }
  println(down(9000, None))
}
"#;

#[test]
fn direct_options_match_the_slot_boundary_on_the_shipped_route() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    let san = sanitizer(dir);
    let wide = WIDE.replace("CALLS", &"    x = flip(x)\n".repeat(128));
    let wide = ("option_wide", wide.as_str(), Boundary::Composite);
    for (name, source, boundary) in DIRECT.into_iter().chain([wide]) {
        let composite = matches!(boundary, Boundary::Composite);
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        // The same output name: an object may record its own path.
        let make = |disable: &str, keep: &str, instrument| {
            let audit = build_with(&stage, dir, name, "app.exe", disable, None, instrument);
            fs::rename(dir.join("app.exe"), dir.join(keep)).unwrap();
            fields(&audit, "native_calls_total")
        };
        let (on, off) = (
            make("", "new.exe", false),
            make("composite-calls", "old.exe", false),
        );
        assert_eq!(on["composite"] > 0, composite, "{name}: {on:?}");
        for x in [&on, &off] {
            let parts = x["scalar"] + x["composite"] + x["root"] + x["propagated"];
            assert_eq!(x["functions"], parts, "{name}: {x:?}");
        }
        assert_eq!(
            (off["composite"], off["scalar"]),
            (0, on["scalar"]),
            "{name}"
        );
        let bytes = |exe: &str| fs::read(dir.join(exe)).unwrap();
        if !composite {
            assert_eq!(
                on["scalar"] > 0,
                matches!(boundary, Boundary::Scalar),
                "{name}"
            );
        }
        assert_eq!(
            bytes("new.exe") == bytes("old.exe"),
            matches!(boundary, Boundary::Slot),
            "{name}"
        );
        let (new, old) = (run(dir, "new.exe", false), run(dir, "old.exe", false));
        same(name, &new, &old);
        let reference = command(Path::new(env!("CARGO_BIN_EXE_shiki")), dir)
            .args(["run", &format!("{name}.shiki"), "--format=json"])
            .args(["--target", "interpreter", "--pipeline", "legacy"])
            .output()
            .unwrap();
        assert_eq!(text(&new.stdout), text(&reference.stdout), "{name}");
        assert_eq!(new.status.code(), reference.status.code(), "{name}");
        // Every frame that disappears is one more frameless call.
        make("", "new.exe", true);
        make("composite-calls", "old.exe", true);
        let count = |exe| fields(&text(&run(dir, exe, true).stderr), "native_counts");
        let (a, b) = (count("new.exe"), count("old.exe"));
        for c in [&a, &b] {
            assert_eq!(c["alloc_count"], c["free_count"], "{name}");
            assert_eq!(
                c["alloc_count"] + c["retain_count"],
                c["release_count"],
                "{name}"
            );
        }
        assert_eq!(a["alloc_count"], b["alloc_count"], "{name}");
        // An inspected option is not retained again for its payload.
        assert!(a["retain_count"] <= b["retain_count"], "{name}");
        let moved = b["frame_count"] - a["frame_count"];
        assert_eq!(moved, a["frameless_count"] - b["frameless_count"], "{name}");
        assert_eq!(moved > 0, composite, "{name}");
        if let Some(cc) = &san {
            build(&stage, dir, name, "san.exe", "", Some(cc));
            same(name, &run(dir, "san.exe", false), &new);
        }
    }
}

/// Exercise byte-backed station keys, branch joins and both forms of AXPY
/// through the user bridge. Compare floating point bits, including signed
/// zeros, canonical NaNs and a multiply/add that would round differently fused.
#[test]
fn chunked_map_and_axpy_match_the_interpreter() {
    let source = r#"import std.bytes

struct Stats { lo: Int, hi: Int }

fn row(mut m: Map[String, Stats], b: Array[Int], t: Int) -> Result[Map[String, Stats], String] {
  let key = bytes.from_utf8(b)?
  match m.get(key) {
    Some(v) => {
      let lo = if t < v.lo { t } else { v.lo }
      let hi = if t > v.hi { t } else { v.hi }
      m = m.insert(key, Stats { lo: lo, hi: hi })
    },
    None => { m = m.insert(key, Stats { lo: t, hi: t }) },
  }
  Ok(m)
}

fn stream() effects { Console } {
  let raw = bytes.utf8("!雪\r\n雪").unwrap()
  let joined = raw[1..<2].extend(raw[2..<raw.len()])
  let mut m: Map[String, Stats] = Map.new()
  m = row(m, joined[0..<3], 4).unwrap()
  let old = m
  m = row(m, joined[5..<joined.len()], 7).unwrap()
  m = row(m, joined[0..<3], -2).unwrap()
  println((old, m, joined, raw))
  println(row(m, raw[1..<2].extend(raw[3..<5]), 1))
  for changed in [false, true] {
    let mut a: Map[Int, Int] = Map.new()
    a = a.insert(1, 9).insert(2, 3)
    let b = a.insert(1, 20)
    let x = a.get(1).unwrap_or(0)
    if changed { a = a.remove(1) }
    a = a.insert(1, x + 1)
    let y = a.get(2).unwrap_or(0)
    let z = b.get(1).unwrap_or(0)
    a = a.insert(2, y + z)
    let prior = a
    let w = a.get(1).unwrap_or(0)
    a = a.insert(3, w)
    let v = a.get(1).unwrap_or(0)
    let different = b.insert(1, v)
    let key = if changed { 3 } else { 4 }
    let prev = a.get(key).unwrap_or(0)
    if changed { a = a.insert(4, prev) }
    a = a.insert(key, prev + 1)
    println((prior, a, different))
  }
}

fn ax(mut a: Array[F64], d: Int, s: Int, n: Int, k: F64) -> Array[F64] {
  for j in 0..<n { a[d + j] = a[d + j] + k * a[s + j] }
  a
}

fn sub(mut a: Array[F64], b: Array[F64], d: Int, s: Int, n: Int, k: F64) -> Array[F64] {
  for j in 0..<n { a[d + j] = a[d + j] - b[s + j] * k }
  a
}

fn bits(a: Array[F64]) effects { Console } {
  println(a.iter().map(fn(x: F64) { x.to_bits() }).collect())
}

fn main() effects { Console } {
  stream()
  let input = [-1.0, -0.0, 0.0, F64.INFINITY, -F64.INFINITY, F64.NAN, 1.0, 0.1,
               0.9999999999999998, -0.0, 0.0, -F64.INFINITY, F64.INFINITY, 4.0, F64.NAN, -0.1]
  bits(ax(input, 0, 8, 8, 1.0000000000000002))
  bits(input)
  bits(sub(input, input, 0, 8, 8, 0.0))
  for n in [0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 63, 64, 65] {
    let a = (0..<(2*n + 2)).map(fn(i: Int) { i.to_f64() + 0.1 }).collect()
    bits(ax(a, 1, n+1, n, 0.7))
    bits(ax(a, 1, 0, n, 0.7))
    bits(ax(a, 0, 1, n, 0.7))
    bits(ax(a, 1, 1, n, 0.7))
    bits(sub(Array.filled(n, 0.5), a, 0, 1, n, 0.7))
    bits(a)
  }
}
"#;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    fs::write(dir.join("kernels.shiki"), source).unwrap();
    let reference = command(Path::new(env!("CARGO_BIN_EXE_shiki")), dir)
        .args([
            "run",
            "kernels.shiki",
            "--target",
            "interpreter",
            "--pipeline",
            "legacy",
            "--format=json",
        ])
        .output()
        .unwrap();
    assert!(reference.status.success(), "{}", text(&reference.stderr));
    assert!(text(&reference.stdout).contains("invalid UTF-8"));
    let cc = sanitizer(dir);
    build_with(
        &stage,
        dir,
        "kernels",
        "kernels.exe",
        "",
        cc.as_deref(),
        true,
    );
    let native = run(dir, "kernels.exe", true);
    assert!(native.status.success(), "{}", text(&native.stderr));
    assert_eq!(text(&native.stdout), text(&reference.stdout));
    let c = fields(&text(&native.stderr), "native_counts");
    assert!(c["vector_checks_elided"] > 0);
    assert_eq!(c["alloc_count"], c["free_count"]);
    assert_eq!(c["alloc_count"] + c["retain_count"], c["release_count"]);
}

/// ADR 0464 §4. The overlap test of AXPY runs once, on entry to the loop. A
/// store may reach a later load only if the destination starts after the
/// source. Count the pairs, so that no case passes by falling back. The bits
/// of a NaN are those of the interpreter, although a loop stores the sum first.
#[test]
fn axpy_takes_pairs_unless_a_store_reaches_a_later_load() {
    let kernel = r#"
fn ax(mut a: Array[F64], d: Int, s: Int, from: Int, n: Int, k: F64) -> Array[F64] {
  for j in from..<n { a[d + j] = a[d + j] + k * a[s + j] }
  a
}
fn other(mut a: Array[F64], b: Array[F64], d: Int, s: Int, n: Int, k: F64) -> Array[F64] {
  for j in 0..<n { a[d + j] = a[d + j] - b[s + j] * k }
  a
}
fn plus(mut a: Array[F64], b: Array[F64], d: Int, s: Int, n: Int, k: F64) -> Array[F64] {
  for j in 0..<n { a[d + j] += k * b[s + j] }
  a
}
fn main() effects { Console } {
  let a = (0..<2100).map(fn(i: Int) { (i * 7 % 31).to_f64() / 8.0 - 1.5 }).collect()
  // Infinities whose sums and differences are not a number.
  let z = (0..<2100).map(fn(i: Int) {
    let r = i % 97
    if r == 5 || r == 10 { F64.INFINITY } else if r == 6 { -F64.INFINITY } else { a[i] }
  }).collect()
  for n in [0, 1, 2, 3, 8, 31, 64, 129, 1022, 1025, 2050] {
    println(CALL.iter().map(fn(x: F64) { x.to_bits() }).collect())
  }
}
"#;
    let cases = [
        ("equal starts", "ax(a, 3, 3, 0, n, 0.3)", true),
        ("destination one before", "ax(a, 0, 1, 0, n, 0.3)", true),
        ("destination far before", "ax(a, 2, 40, 0, n, 0.3)", true),
        ("destination one after", "ax(a, 1, 0, 0, n, 0.3)", false),
        ("destination far after", "ax(a, 40, 2, 0, n, 0.3)", true),
        ("last element shared", "ax(a, 30, 0, 0, n, 0.3)", true),
        ("disjoint", "ax(a, 0, 1050, 0, n / 2, 0.3)", true),
        ("two arrays", "other(a, a, 5, 0, n, 0.3)", true),
        ("assignment operator", "plus(a, a, 5, 0, n, 0.3)", true),
        ("late start", "ax(a, 0, 1, 2, n, 0.3)", true),
        ("negative base", "ax(a, 0 - 2, 1, 2, n, 0.3)", false),
        ("not a number", "ax(z, 0, 1, 0, n, 0.3)", true),
        ("not a number twice", "other(z, z, 5, 0, n, 0.3)", true),
    ];
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = std::env::var_os("SHIKI_TEST_STAGE2")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let exe = dir.join("stage1.exe");
            stage1::build(&exe);
            exe
        });
    std::thread::scope(|scope| {
        for (i, (name, call, pairs)) in cases.into_iter().enumerate() {
            let stage = &stage;
            scope.spawn(move || {
                let base = format!("axpy{i}");
                let file = format!("{base}.shiki");
                fs::write(dir.join(&file), kernel.replace("CALL", call)).unwrap();
                let reference = command(Path::new(env!("CARGO_BIN_EXE_shiki")), dir)
                    .args(["run", &file, "--target", "interpreter"])
                    .output()
                    .unwrap();
                assert!(reference.status.success(), "{}", text(&reference.stderr));
                let exe = format!("{base}.exe");
                build_with(stage, dir, &base, &exe, "", None, true);
                let native = run(dir, &exe, true);
                assert!(native.status.success(), "{name}: {}", text(&native.stderr));
                assert_eq!(text(&native.stdout), text(&reference.stdout), "{name}");
                let c = fields(&text(&native.stderr), "native_counts");
                assert_eq!(c["vector_checks_elided"] > 0, pairs, "{name}: {c:?}");
            });
        }
    });
}

#[test]
fn scalar_calls_and_cross_block_owners() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = std::env::var_os("SHIKI_TEST_STAGE2")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let exe = dir.join("stage1.exe");
            stage1::build(&exe);
            exe
        });
    let san = sanitizer(dir);
    for (name, src, disable, stdout) in [
        (
            "word",
            include_str!("fixtures/core_verify/bitfield_scalar.shiki"),
            "",
            "86500\n",
        ),
        (
            "direct",
            r#"struct Wrap { v: Int }
fn step(w: Wrap) -> Wrap { Wrap { v: w.v + 1 } }
fn main() effects { Console } {
  let mut w = Wrap { v: 0 }
  for _ in 0..<100 { w = step(w) }
  println(w.v)
}
"#,
            "inline",
            "100\n",
        ),
        (
            "heap",
            r#"struct Batch { name: String, data: Array[Int] }
fn fail(n: Int) -> Int effects { Console } {
  let mut a = Batch { name: "left" + n.to_string(), data: [1, 2, 3] }
  let mut b = Batch { name: "right" + n.to_string(), data: [4, 5, 6] }
  for i in 0..<n {
    let tmp = a
    a = b
    b = tmp
    if i == 0 { println(a.name) }
  }
  defer { println(a.name); println(b.data) }
  a.data[0] / (n - 5)
}
fn main() effects { Console } { println(fail(5)) }
"#,
            "",
            "right5\nright5\n[1, 2, 3]\n",
        ),
    ] {
        fs::write(dir.join(format!("{name}.shiki")), src).unwrap();
        let audit = build_with(&stage, dir, name, "app.exe", disable, None, true);
        let out = run(dir, "app.exe", true);
        assert_eq!(text(&out.stdout), stdout, "{name}: {out:?}");
        let c = fields(&text(&out.stderr), "native_counts");
        assert_eq!(c["alloc_count"], c["free_count"], "{name}");
        assert_eq!(
            c["alloc_count"] + c["retain_count"],
            c["release_count"],
            "{name}"
        );
        if name == "heap" {
            assert_eq!(out.status.code(), Some(1));
            assert!(text(&out.stderr).contains("SHK-R002"));
        } else {
            assert!(out.status.success());
            assert_eq!(
                (c["alloc_count"], c["retain_count"], c["frame_count"]),
                (0, 0, 1),
                "{name}"
            );
            if name == "direct" {
                assert_eq!(fields(&audit, "native_calls_total")["scalar"], 1);
                assert_eq!(c["frameless_count"], 100);
            }
        }
        if let Some(cc) = &san {
            let plain = run(dir, "app.exe", false);
            build_with(&stage, dir, name, "app.exe", disable, Some(cc), true);
            same(name, &plain, &run(dir, "app.exe", false));
        }
    }
}

#[test]
fn scalar_cell_handlers_borrow_their_capture() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    fs::write(
        dir.join("cell.shiki"),
        r#"effect Get() -> Int
effect Put(v: Int)
fn run() effects { Get, Put } {
  for _ in 0..<1000 { Put(Get() + 1) }
}
fn main() effects { Console, State } {
  let st = Cell.new(0)
  Get.handle(fn() effects { Get, State } {
    Put.handle(run, fn(v: Int) effects { State } { st.set(v) })
  }, fn() effects { State } { st.get() })
  println(st.get())
}
"#,
    )
    .unwrap();
    build_with(&stage, dir, "cell", "cell.exe", "", None, true);
    let out = run(dir, "cell.exe", true);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(text(&out.stdout), "1000\n");
    let c = fields(&text(&out.stderr), "native_counts");
    assert!(c["frameless_count"] >= 2000, "{c:?}");
    assert!(c["frame_count"] < 10 && c["retain_count"] < 20, "{c:?}");
    assert_eq!(c["alloc_count"], c["free_count"]);
    assert_eq!(c["alloc_count"] + c["retain_count"], c["release_count"]);
}
