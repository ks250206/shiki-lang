//! In-place ADT reuse (#617) in executables of the self-hosted compiler.
//! SHIKI_TEST_STAGE2 selects the native self-build instead of Stage 1.
use std::{fs, path::Path, process::Command};

const TREE: &str = r#"
enum Tree { Leaf, Node(Tree, Int, Tree) }
fn build(lo: Int, hi: Int) -> Tree {
  if lo >= hi { Tree.Leaf } else {
    let mid = (lo + hi) / 2
    Tree.Node(build(lo, mid), mid, build(mid + 1, hi))
  }
}
fn bump(t: Tree, by: Int) -> Tree {
  match t { Tree.Leaf => Tree.Leaf, Tree.Node(l, k, r) => Tree.Node(bump(l, by), k + by, bump(r, by)) }
}
fn sum(t: Tree) -> Int {
  match t { Tree.Leaf => 0, Tree.Node(l, k, r) => sum(l) + k + sum(r) }
}
"#;

const UNIQUE: &str = r#"
fn main() effects { Console } {
  let mut t = build(0, 100)
  for _ in 0..<5 { t = bump(t, 1) }
  println(sum(t))
}
"#;

const SHARED: &str = r#"
fn main() effects { Console } {
  let t = build(0, 100)
  let u = bump(t, 1)
  println(sum(t))
  println(sum(u))
  println(sum(bump(t, 2)))
  println(sum(t))
}
"#;

// Another shape in one arm, a child used twice, and an early return.
const PATHS: &str = r#"
fn twin(t: Tree) -> Tree {
  match t { Tree.Leaf => Tree.Leaf, Tree.Node(l, k, _) => Tree.Node(l, k, l) }
}
fn prune(t: Tree, limit: Int) -> Tree {
  match t {
    Tree.Leaf => Tree.Leaf,
    Tree.Node(l, k, r) => {
      if k == 0 { return r }
      if k > limit { Tree.Leaf } else { Tree.Node(prune(l, limit), k, r) }
    }
  }
}
fn main() effects { Console } {
  let t = twin(twin(build(0, 7)))
  println(sum(t))
  println(sum(bump(t, 1)))
  println(sum(t))
  println(sum(prune(build(0, 7), 9)))
  println(sum(prune(build(0, 7), 2)))
}
"#;

const TRAP: &str = r#"
fn step(t: Tree, by: Int) -> Tree effects { Console } {
  match t {
    Tree.Leaf => Tree.Leaf,
    Tree.Node(l, k, r) => {
      defer { println(sum(l) + sum(r)) }
      Tree.Node(l, k / by, r)
    }
  }
}
fn main() effects { Console } {
  println(sum(step(build(0, 7), 1)))
  println(sum(step(build(0, 7), 0)))
}
"#;

// A cell has identity, a view pins its base and a map has its own nodes, so
// none of them is a donor.
const EXCLUDED: &str = r#"
enum Slot { Held(Cell[Int], Int) }
struct Window { view: Slice[Int], n: Int }
fn next(s: Slot) -> Slot { match s { Slot.Held(c, n) => Slot.Held(c, n + 1) } }
fn slide(w: Window) -> Window {
  let v = w.view
  let n = w.n
  Window { view: v, n: n + v[0] }
}
fn main() effects { Console, State } {
  let c = Cell.new(1)
  let s = next(next(Slot.Held(c, 5)))
  c.set(3)
  match s { Slot.Held(d, n) => println(d.get() * 10 + n) }
  let xs = [4, 5, 6]
  println(slide(slide(Window { view: xs.view(1, 3), n: 0 })).n)
  let mut m: Map[Int, Int] = Map.new()
  for i in 0..<40 { m = m.insert(i, i) }
  println(m.len())
}
"#;

// A token waits in its Slot while frameless options, reused Slots, carried
// stores and an early released array surround it (#580, #609, #610, #611).
const COMBINED: &str = r#"
struct Mark { file: Int, at: Int, name: String, on: Bool, far: Bool }
struct Pack { names: Array[String], count: Int, tail: Option[String], last: Int }
fn half(n: Int) -> Option[Int] { if n % 2 == 0 { Some(n / 2) } else { None } }
fn pick(o: Option[Int], d: Int) -> Int { match o { Some(v) => v, None => d } }
fn grow(t: Tree, by: Int, name: String) -> Tree {
  match t {
    Tree.Leaf => Tree.Leaf,
    Tree.Node(l, k, r) => {
      let a = Mark { file: k, at: by, name, on: true, far: false }
      let n = pick(half(k + by), a.file) + a.at
      if n % 11 == 10 { return r }
      let left = grow(l, by, name)
      let b = Mark { file: n, at: k, name: name + "x", on: true, far: true }
      Tree.Node(left, b.file + pick(half(b.at), n), grow(r, by, b.name))
    }
  }
}
fn push(p: Pack, k: Int) -> Pack {
  let names = p.names
  let tail = p.tail
  let count = p.count
  let last = p.last
  let a = Mark { file: count, at: last, name: "a", on: true, far: false }
  let grown = names.push(k.to_string())
  let text = match tail { Some(t) => t + a.name, None => "-" }
  Pack { names: grown, count: a.file + 1, tail: Some(text), last: 100 / (7 - k) }
}
fn main() effects { Console } {
  let mut t = build(0, 40)
  for i in 0..<4 { t = grow(t, i, "s")
    println(sum(t)) }
  let mut p = Pack { names: [], count: 0, tail: None, last: 1 }
  for i in 0..<9 { p = push(p, i)
    println(p.count * 1000 + p.names.len() * 100 + p.last) }
}
"#;

/// (`SHIKI_OPT_DISABLE`, `SHIKI_NATIVE_OPT_DISABLE`). The first row only
/// turns reuse off.
const SWITCHES: [(&str, &str); 8] = [
    ("reuse", "none"),
    ("none", "none"),
    ("none", "slot-sync,value-ops"),
    ("slot-compression", "none"),
    ("composite-calls", "slot-sync"),
    ("slot-compression,composite-calls", "slot-sync,value-ops"),
    ("reuse,slot-compression", "value-ops"),
    (
        "reuse,slot-compression,composite-calls",
        "slot-sync,value-ops",
    ),
];

pub fn compare(dir: &Path, seed: &Path) {
    let stage = std::env::var_os("SHIKI_TEST_STAGE2").unwrap_or_else(|| seed.into());
    let san = super::sanitizer::wrapper(dir);
    // (main, stdout, diagnostic, reuse expected, shared owners expected)
    for (main, stdout, error, hits, shared) in [
        (EXCLUDED, "37\n10\n40\n", "", false, false),
        (UNIQUE, "5450\n", "", true, false),
        (SHARED, "4950\n5050\n5150\n4950\n", "", false, true),
        (PATHS, "9\n16\n9\n21\n0\n", "", true, true),
        (TRAP, "18\n21\n18\n", "SHK-R002", true, false),
        (
            COMBINED,
            "570\n702\n545\n651\n1114\n2216\n3320\n4425\n5533\n6650\n7800\n",
            "SHK-R002",
            true,
            false,
        ),
    ] {
        fs::write(dir.join("reuse.shiki"), format!("{TREE}{main}")).unwrap();
        let run = |cmd: &mut Command| {
            cmd.current_dir(dir)
                .arg("--format=json")
                .env("SHIKI_BACKTRACE", "full")
                .env("ASAN_OPTIONS", "detect_leaks=1:abort_on_error=0")
                .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
                .env_remove("SHIKI_NATIVE_COUNTS")
                .output()
                .unwrap()
        };
        let reference = run(Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("SHIKI_FRONTEND", "stage0")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER")
            .args(["run", "reuse.shiki", "--target", "interpreter"])
            .args(["--pipeline", "legacy"]));
        assert_eq!(
            String::from_utf8_lossy(&reference.stdout),
            stdout,
            "{reference:?}"
        );
        assert_eq!(reference.status.success(), error.is_empty());
        assert!(String::from_utf8_lossy(&reference.stderr).contains(error));
        let build = |(disable, native): (&str, &str), exe: &str, cc: Option<&Path>| {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
            cmd.current_dir(dir)
                .env_remove("SHIKI_FRONTEND")
                .env_remove("CC")
                .env("SHIKI_STAGE2_BIN", &stage)
                .env("SHIKI_OPT_DISABLE", disable)
                .env("SHIKI_NATIVE_OPT_DISABLE", native)
                .args(["build", "reuse.shiki", "--target", "native"])
                .args(["--pipeline", "core", "-o", exe]);
            if let Some(cc) = cc {
                // The self-hosted driver does not read CC.
                cmd.arg("--cc").arg(cc);
            }
            super::ok(&mut cmd);
        };
        let mut allocations = Vec::new();
        for switches in SWITCHES {
            build(switches, "reuse.exe", None);
            let exe = dir.join("reuse.exe");
            assert_eq!(
                run(&mut Command::new(&exe)),
                reference,
                "{switches:?}: {main}"
            );
            let counted = Command::new(&exe)
                .current_dir(dir)
                .env("SHIKI_NATIVE_COUNTS", "full")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&counted.stderr);
            let count = |key: &str| {
                let line = text.lines().find(|l| l.starts_with("native_counts "));
                line.unwrap()
                    .split(' ')
                    .find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
                    .unwrap()
                    .parse::<u64>()
                    .unwrap()
            };
            let alloc = count("alloc_count");
            assert_eq!(alloc, count("free_count"), "{text}");
            assert_eq!(
                alloc + count("retain_count"),
                count("release_count"),
                "{text}"
            );
            let on = !switches.0.contains("reuse");
            assert_eq!(
                count("reuse_hit_count") > 0,
                on && hits,
                "{switches:?} {main}: {text}"
            );
            assert_eq!(count("reuse_shared_count") > 0, on && shared, "{text}");
            assert_eq!(
                count("reuse_candidate_count") > 0,
                on && (hits || shared),
                "{text}"
            );
            allocations.push(alloc + count("reuse_hit_count"));
        }
        assert!(
            allocations.iter().all(|n| *n == allocations[0]),
            "{allocations:?}: {main}"
        );
        if let Some(cc) = &san {
            build(("none", "none"), "reuse-san.exe", Some(cc));
            let bytes = fs::read(dir.join("reuse-san.exe")).unwrap();
            assert!(bytes.windows(11).any(|w| w == b"__asan_init"));
            let out = run(&mut Command::new(dir.join("reuse-san.exe")));
            assert_eq!(out, reference, "sanitized: {main}");
        }
    }
}
