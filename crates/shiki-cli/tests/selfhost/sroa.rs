//! Exercise the same user bridge as the shipped compiler. The default CI
//! seed is Stage 1. SHIKI_TEST_STAGE2 selects the native self-build instead.
use std::{fs, path::Path, process::Command};

const PROJECT: &str = r#"
struct Pair { a: Int, b: Int }
enum Token { Number(Int, Int), End }
fn mark(x: Int) -> Int effects { Console } { println(x); x }
fn read(n: Int) -> Int {
  let p = if n > 0 { (n, 2) } else { (3, n) }
  let x = p.0
  let y = p.1
  let t = if n > 0 { Token.Number(x, y) } else { Token.Number(y, x) }
  match t { Token.Number(a, b) => a - b, Token.End => 0 }
}
fn capture(n: Int) -> fn(Int) -> Int {
  let p = Pair { a: n, b: 7 }
  fn(x: Int) { p.a + x }
}
fn main() effects { Console } {
  let p = Pair { b: mark(1), a: mark(2) }
  println(p.b)
  println(read(5))
  println(read(-1))
  let a = [7, 8, 9]
  let v = a.view(1, 3)
  let both = (v, v)
  println(both.0[0] + both.1[1])
  println(a[1])
  let s = "same" + " child"
  let texts = (s, s)
  println(texts.0 + texts.1)
  let f = capture(4)
  println(f(6))
}
"#;

const TRAP: &str = r#"
fn mark(n: Int) -> Int effects { Console } { println(n); n }
fn main() effects { Console } {
  defer { println(4) }
  defer { println(3) }
  let p = (mark(1), mark(2) / 0)
  println(p.0)
}
"#;

// Phase 14 on one function each: the split record feeds caller-pinned calls
// (#616) into versioned loops (#612), and the same packed buffers are read
// by the dense Tensor kernels (#613).
const COMBINED: &str = r#"
struct Batch { data: Array[F64], ids: Array[Int], scale: Int }
fn total(xs: Array[Int], k: Int) -> Int {
  let mut s = 0
  for i in 0..<xs.len() { s += xs[i] * k }
  s
}
fn sum(xs: Array[F64]) -> F64 {
  let mut s = 0.0
  for i in 0..<xs.len() { s += xs[i] }
  s
}
fn mixed(a: Array[F64], b: Array[F64], ids: Array[Int]) -> F64 {
  let mut d = 0.0
  for i in 0..<a.len() { d = d + a[i] * b[i] }
  let mut n = 0
  for i in 0..<ids.len() { n += ids[i] }
  if n > 9 { d } else { -d }
}
fn main() effects { Console } {
  let mut ids = [1, 2, 3, 4]
  let a = Tensor[F64, 2, 2]([1.0, 2.0, 3.0, 4.0])
  let b = a.matmul(a) + a.transpose()
  let raw = b.data()
  let w = if ids.len() > 3 { Batch { data: raw, ids, scale: 3 } } else { Batch { data: raw, ids, scale: 2 } }
  let data = w.data
  let xs = w.ids
  let k = w.scale
  println(total(xs, k))
  println(sum(data))
  println(total(xs, 1) + xs[3])
  let c = b * b
  println(c.data())
  println(sum(data))
  println(b.data())
  let squares = c.data()
  println(mixed(data, squares, xs))
  println(mixed(squares, data, xs) + squares[0] + data[0])
  let mut repeated = 0
  for _ in 0..<100 { repeated += total(xs, 1) }
  println(repeated)
  ids[0] = 9
  println(total(ids, 1))
  println(total(xs, 1))
}
"#;

const COMBINED_TRAP: &str = r#"
fn total(xs: Array[Int], k: Int) -> Int {
  let mut s = 0
  for i in 0..<xs.len() { s += xs[i] * k }
  s
}
fn main() effects { Console } {
  let t = Tensor[F64, 2, 2]([1.0, 2.0, 3.0, 4.0])
  let w = ([7, Int.MAX, 1], (t * t).data(), 2)
  let xs = w.0
  let data = w.1
  let k = w.2
  defer { println(data) }
  defer { println(xs[0] + xs.len()) }
  println(total(xs, 1 - 1))
  println(total(xs, k))
}
"#;

// Records next to handlers and cells (#586) and in coroutine frames (#588).
// The local ones disappear. Captured, stored and saved ones stay whole, and
// the pure helper takes caller pins on both sides of every effect.
const EFFECTS: &str = r#"
effect Ask(x: Int) -> Int
struct Window { data: Array[Int], scale: Int }
fn total(xs: Array[Int], k: Int) -> Int {
  let mut s = 0
  for i in 0..<xs.len() { s += xs[i] * k }
  s
}
fn handled(xs: Array[Int], wide: Bool) -> Int effects { State } {
  let w = if wide { Window { data: xs, scale: 3 } } else { Window { data: xs, scale: 2 } }
  let data = w.data
  let scale = w.scale
  let seen: Cell[Array[Int]] = Cell.new([])
  let n = Ask.handle(fn() effects { Ask } {
    let before = total(data, scale)
    before + Ask(before) + total(data, 1)
  }, fn(x: Int) effects { State } {
    seen.update(fn(ys: Array[Int]) { ys.push(x) })
    total(seen.get(), 2)
  })
  n + total(seen.get(), 1)
}
async fn slow(xs: Array[Int], ms: Int) -> Int effects { Async, Clock, Console } {
  let w = (xs, ms)
  let data = w.0
  let k = w.1
  defer { println(total(data, 1)) }
  let before = total(data, k)
  await Task.sleep(k)
  let pair = (before, data[0])
  pair.0 + pair.1 + total(data, 1)
}
async fn main() effects { Async, Clock, Console, State } {
  let mut xs = [1, 2, 3, 4]
  println(handled(xs, true))
  println(handled(xs, false))
  let cell = if xs.len() > 3 { Cell.new((xs, 1)) } else { Cell.new((xs, 2)) }
  let held = cell.get()
  let both = await Task.join(slow(xs, 5), slow(held.0, 2))
  xs[0] = 9
  cell.set((xs, 7))
  let now = cell.get()
  println(both[0] - both[1])
  println(total(now.0, now.1) + total(held.0, held.1))
}
"#;

pub fn compare(dir: &Path, seed: &Path) {
    let stage = std::env::var_os("SHIKI_TEST_STAGE2").unwrap_or_else(|| seed.into());
    let depth = |n| {
        format!(
            "enum L {{ Nil, Cons(L) }}
fn main() effects {{ Console }} {{
  defer {{ println(9) }}
  let mut l = L.Nil
  for i in 0..<{n} {{ l = L.Cons(l) }}
  let p = (42, l)
  println(p.0)
}}"
        )
    };
    for (src, stdout, error) in [
        (
            PROJECT,
            "1\n2\n1\n3\n-4\n17\n8\nsame childsame child\n10\n",
            "",
        ),
        (TRAP, "1\n2\n3\n4\n", "SHK-R002"),
        (
            COMBINED,
            "30\n64\n14\n[64, 169, 289, 676]\n64\n[8, 13, 17, 26]\n25198\n25270\n1000\n18\n10\n",
            "",
        ),
        (COMBINED_TRAP, "0\n10\n[1, 4, 9, 16]\n", "SHK-R001"),
        (EFFECTS, "130\n90\n10\n10\n30\n136\n", ""),
        (&depth(99_998), "42\n9\n", ""),
        (&depth(99_999), "9\n", "SHK-R005"),
    ] {
        fs::write(dir.join("sroa.shiki"), src).unwrap();
        let run = |cmd: &mut Command| {
            cmd.current_dir(dir)
                .arg("--format=json")
                .env("SHIKI_BACKTRACE", "full")
                .env_remove("SHIKI_NATIVE_COUNTS")
                .output()
                .unwrap()
        };
        let reference = run(Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("SHIKI_FRONTEND", "stage0")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER")
            .args([
                "run",
                "sroa.shiki",
                "--target",
                "interpreter",
                "--pipeline",
                "legacy",
            ]));
        assert_eq!(reference.stdout, stdout.as_bytes(), "{reference:?}");
        assert_eq!(
            reference.status.success(),
            error.is_empty(),
            "{reference:?}"
        );
        assert!(String::from_utf8_lossy(&reference.stderr).contains(error));
        let combined = src == COMBINED || src == COMBINED_TRAP;
        let mut allocations = Vec::new();
        let mut retains = Vec::new();
        for disable in ["none", "escape-analysis"] {
            let trace = dir.join(format!("sroa-{disable}.json"));
            let _ = fs::remove_file(&trace);
            super::ok(
                Command::new(env!("CARGO_BIN_EXE_shiki"))
                    .current_dir(dir)
                    .env_remove("SHIKI_FRONTEND")
                    .env("SHIKI_STAGE2_BIN", &stage)
                    .env("SHIKI_PIPELINE_TRACE", &trace)
                    .env("SHIKI_OPT_DISABLE", disable)
                    .args([
                        "build",
                        "sroa.shiki",
                        "--target",
                        "native",
                        "--pipeline",
                        "core",
                        "-o",
                        "sroa.exe",
                    ]),
            );
            let route: serde_json::Value =
                serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
            assert_eq!(route["actualRoute"], "core", "{route}");
            assert_eq!(route["frontend"], "stage2", "{route}");
            let exe = dir.join("sroa.exe");
            let out = run(&mut Command::new(&exe));
            assert_eq!(out, reference, "{disable}: {src}");
            let counted = Command::new(&exe)
                .current_dir(dir)
                .env("SHIKI_NATIVE_COUNTS", "1")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&counted.stderr);
            let count = |key: &str| {
                text.split_once(key)
                    .unwrap()
                    .1
                    .split_whitespace()
                    .next()
                    .unwrap()
                    .parse::<u64>()
                    .unwrap()
            };
            let alloc = count("alloc_count=");
            assert_eq!(alloc, count("free_count="), "{text}");
            let retain = count("retain_count=");
            assert_eq!(alloc + retain, count("release_count="), "{text}");
            allocations.push(alloc);
            retains.push(retain);
        }
        if combined {
            if src == COMBINED {
                assert!(retains[0] < retains[1], "{retains:?}");
            } else {
                // The boxed record is unique and dies at its projections, so
                // it moves both arrays out without a retain (#1245). Here
                // replacement saves only the box, which `allocations` checks.
                assert!(retains.iter().all(|&n| n <= 2), "{retains:?}");
            }
            // Both variants elide. A hundred pinned calls retain nothing.
            assert!(retains.iter().all(|&n| n < 100), "{retains:?}");
        }
        if combined || src == PROJECT || src == EFFECTS {
            assert!(allocations[0] < allocations[1], "{allocations:?}");
        }
    }
}
