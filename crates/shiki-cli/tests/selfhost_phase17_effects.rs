//! Issue #730: generic effects and effect groups (ADR 0398).
//!
//! Named `selfhost_phase17_effects` so that CI runs it in all configurations:
//! Stage 0 only (the `SHK-B002` guidance), a standalone Stage 2
//! (`SHIKI_TEST_STAGE2`) and an embedded Stage 2.
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

/// `None` without a Stage 2, and `Some(None)` for the embedded one.
fn stage2_bin() -> Option<Option<PathBuf>> {
    if cfg!(shiki_embedded_stage2) {
        return Some(None);
    }
    let found = std::env::var_os("SHIKI_TEST_STAGE2")
        .map(|s| Some(fs::canonicalize(s).expect("SHIKI_TEST_STAGE2")));
    if found.is_none() {
        eprintln!("skipping: no Stage 2 binary");
    }
    found
}

fn shiki_cmd(dir: &Path, stage: Option<&Path>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"));
    for key in [
        "SHIKI_NO_CACHE",
        "SHIKI_FRONTEND",
        "SHIKI_PIPELINE",
        "SHIKI_PIPELINE_TRACE",
        "SHIKI_STAGE2_BIN",
        "SHIKI_TEST_EMITTER",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
        "SHIKI_OPT_DISABLE",
    ] {
        cmd.env_remove(key);
    }
    if let Some(bin) = stage {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd
}

fn run(dir: &Path, stage: Option<&Path>, args: &[&str]) -> Output {
    shiki_cmd(dir, stage).args(args).output().unwrap()
}

/// The standard output of a command that must succeed.
fn succeeds(dir: &Path, stage: Option<&Path>, args: &[&str]) -> String {
    let out = run(dir, stage, args);
    assert!(
        out.status.success(),
        "{args:?} failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

type Observed = (Option<i32>, String, Option<(String, String, u64, u64)>);

fn observed(out: &Output, context: &str) -> Observed {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let trap = (!out.status.success()).then(|| {
        let line = stderr.trim().lines().last().unwrap_or("");
        let d: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("{context}: {e}: {stderr}"));
        (
            d["code"].as_str().unwrap().to_owned(),
            d["message"].as_str().unwrap().to_owned(),
            d["span"]["startByte"].as_u64().unwrap(),
            d["span"]["endByte"].as_u64().unwrap(),
        )
    });
    if trap.is_none() {
        assert_eq!(stderr, "", "{context}: unexpected stderr");
    }
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    (out.status.code(), stdout, trap)
}

/// Build JavaScript and check that Stage 2 emitted it from Core, without a
/// handoff to another route.
fn build_js(dir: &Path, stage: Option<&Path>, pipeline: &str) -> PathBuf {
    let module = dir.join(format!("{pipeline}.mjs"));
    let trace = dir.join(format!("{pipeline}.trace"));
    let out = shiki_cmd(dir, stage)
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .args(["build", "main.shiki", "--target", "js"])
        .args(["--pipeline", pipeline, "-o"])
        .arg(&module)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "js ({pipeline}): {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let row: Value = serde_json::from_str(fs::read_to_string(&trace).unwrap().trim()).unwrap();
    assert_eq!(row["actualRoute"], "core", "js ({pipeline}): {row}");
    assert_eq!(row["frontend"], "stage2", "js ({pipeline}): {row}");
    let last = row["events"].as_array().unwrap().last().unwrap();
    assert_eq!(last["by"], "stage2", "js ({pipeline}): {row}");
    module
}

/// The Core VM, Native Core, WasmGC and JS Core agree on the output, the exit
/// status and the trap with its position.
fn assert_parity(name: &str, source: &str, stdout: &str, trap: Option<(&str, &str)>) {
    assert_modules_parity(name, source, &[], stdout, trap);
}

fn assert_modules_parity(
    name: &str,
    source: &str,
    modules: &[(&str, &str)],
    stdout: &str,
    trap: Option<(&str, &str)>,
) {
    let Some(stage) = stage2_bin() else { return };
    let stage = stage.as_deref();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("main.shiki"), source).unwrap();
    for (file, text) in modules {
        fs::write(dir.join(file), text).unwrap();
    }
    let on = |target: &[&str]| {
        let args = [&["run", "main.shiki", "--format=json"], target].concat();
        observed(&run(dir, stage, &args), &format!("{name} on {target:?}"))
    };
    // The default run uses the Core VM: no other route knows the syntax.
    let expected = on(&[]);
    assert_eq!(expected.1, stdout, "{name}: {:?}", expected.2);
    let found = expected.2.as_ref();
    let found = found.map(|t| (t.0.as_str(), &source[t.2 as usize..t.3 as usize]));
    assert_eq!(found, trap, "{name}");
    for target in ["interpreter", "native", "wasm-gc", "js"] {
        let core = ["--target", target, "--pipeline", "core"];
        let args = if target == "interpreter" {
            &core[..2]
        } else {
            &core
        };
        assert_eq!(on(args), expected, "{name}: {target}");
    }
    for pipeline in ["core", "auto"] {
        let module = build_js(dir, stage, pipeline);
        let out = Command::new("node")
            .current_dir(dir)
            .env("SHIKI_DIAGNOSTIC_FORMAT", "json")
            .arg(&module)
            .output()
            .unwrap();
        let context = format!("{name}: node ({pipeline})");
        assert_eq!(observed(&out, &context), expected, "{context}");
    }
}

const STORE: &str = "effect Store[T] {\n  fn get() -> T\n  fn put(v: T)\n}\n";

fn with_store(rest: &str) -> String {
    format!("{STORE}{rest}")
}

#[test]
fn instances_of_a_generic_effect_have_distinct_contiguous_operations() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = with_store(
        r#"effect Ask[T]() -> T
fn swap[T](v: T) -> T effects { Store[T] } {
  let old = Store[T].get()
  Store[T].put(v)
  old
}
fn main() effects { Console } {
  println(Ask[Int].handle(fn() effects { Ask[Int] } { Ask[Int]() }, fn() { 3 }))
  println(Ask[String].handle(fn() effects { Ask[String] } { Ask[String]() }, fn() { "three" }))
  println(Store[Int].handle(fn() effects { Store[Int] } { swap(1) }, { get: fn() { 2 }, put: fn(v: Int) { () } }))
  println(Store[String].handle(fn() effects { Store[String] } { swap("a") }, { put: fn(v: String) { () }, get: fn() { "b" } }))
}
"#,
    );
    fs::write(dir.join("main.shiki"), source).unwrap();
    let module = fs::read_to_string(build_js(dir, stage.as_deref(), "core")).unwrap();
    // `$performGroup(ctx, first, operation, name, ...)`.
    let operation = |helper: &str, name: &str| -> Vec<u64> {
        let line = module
            .lines()
            .find(|l| l.contains(&format!("{helper}(ctx,")) && l.contains(&format!("\"{name}\"")))
            .unwrap_or_else(|| panic!("no {helper} of {name}"));
        let args = line.split_once(&format!("{helper}(ctx,")).unwrap().1;
        args.split(',').map_while(|a| a.parse().ok()).collect()
    };
    let int = operation("$performGroup", "Store[Int].get");
    let text = operation("$performGroup", "Store[String].get");
    for (name, get) in [("Store[Int]", &int), ("Store[String]", &text)] {
        assert_eq!(get[0], get[1], "{name}.get is the first operation");
        let put = operation("$performGroup", &format!("{name}.put"));
        assert_eq!(put, [get[0], get[0] + 1], "{name}");
        // One frame for the whole group.
        let handled = format!("$handleGroup(ctx,{},", get[0]);
        assert_eq!(module.matches(&handled).count(), 1, "{name}");
    }
    let ask = ["Ask[Int]", "Ask[String]"].map(|n| operation("$perform", n)[0]);
    let all: BTreeSet<_> = [ask[0], ask[1], int[0], int[0] + 1, text[0], text[0] + 1].into();
    assert_eq!(all.len(), 6, "{all:?}");
}

#[test]
fn groups_dispatch_and_forward_alike_on_every_target() {
    let source = with_store(
        r#"effect Ask[T]() -> T
effect Log {
  fn say(s: String)
  fn count() -> Int
}
effect group Web = { Console, Store[Int] }
effect group Both[T] = { Store[T], Ask[T], Web }

fn swap[T](v: T) -> T effects { Store[T] } {
  let old = Store[T].get()
  Store[T].put(v)
  old
}

fn both() -> String effects { Both[String] } {
  println("int " + Store[Int].get().to_string())
  Store[String].get() + Ask[String]()
}

// Each clause uses its own group: the operation and its sibling reach the
// handler outside.
fn nested() -> Int effects { Web } {
  Store[Int].handle(fn() effects { Web } { Store[Int].put(3); Store[Int].get() }, {
    get: fn() effects { Web } {
      println("inner get")
      Store[Int].put(10)
      Store[Int].get() + 1
    },
    put: fn(v: Int) effects { Web } {
      println("inner put " + v.to_string() + " sees " + Store[Int].get().to_string())
    },
  })
}

fn constant[T, R](value: T, body: fn() -> R effects { Store[T] | e }) -> R effects { | e } {
  Store[T].handle(body, { get: fn() { value }, put: fn(v: T) { () } })
}

fn outer[R](body: fn() -> R effects { Store[Int] | e }) -> R effects { Console | e } {
  Store[Int].handle(body, {
    get: fn() { 20 },
    put: fn(v: Int) effects { Console } { println("outer put " + v.to_string()) },
  })
}

fn main() effects { Console } {
  println(outer(fn() effects { Web } { nested() + Store[Int].get() }))
  println(constant(7, fn() effects { Store[Int], Console } {
    constant("s", fn() effects { Store[String], Web } {
      Ask[String].handle(fn() effects { Both[String] } { both() }, fn() { "!" })
    })
  }))
  println(constant("a", fn() effects { Store[String] } { swap("b") }))
  let get = fn() { 5 }
  let put = fn(v: Int) { () }
  println(Store[Int].handle(fn() effects { Store[Int] } { swap(2) }, { get, put }))
  // A function value performs in the scope of its call.
  let read = fn() effects { Store[Int] } { Store[Int].get() }
  println(constant(1, fn() effects { Store[Int] } { constant(2, read) * 10 + read() }))
  println(Log.handle(fn() effects { Log } { Log.say("hi"); Log.count() }, {
    say: fn(s: String) effects { Console } { println(s) },
    count: fn() { 2 },
  }))
}
"#,
    );
    let stdout = "inner put 3 sees 20\ninner get\nouter put 10\n41\nint 7\ns!\na\n5\n21\nhi\n2\n";
    assert_parity("dispatch", &source, stdout, None);
}

#[test]
fn cleanup_runs_in_the_restored_scope_on_every_target() {
    // An early return: `errdefer` and `defer` of the body use the group.
    let early = with_store(
        r#"fn early(n: Int) -> Result[Int, String] effects { Store[Int], Console } {
  defer { println("defer " + Store[Int].get().to_string()) }
  errdefer { println("errdefer " + Store[Int].get().to_string()) }
  Store[Int].put(n)
  if n > 0 {
    return Err("early")
  }
  Ok(Store[Int].get())
}

fn main() effects { Console } {
  for n in [1, 0] {
    let r = Store[Int].handle(fn() effects { Store[Int], Console } { early(n) }, {
      get: fn() { 9 },
      put: fn(v: Int) effects { Console } {
        defer { println("put done") }
        println("put " + v.to_string())
      },
    })
    println(match r { Ok(v) => v.to_string(), Err(e) => e })
  }
}
"#,
    );
    let stdout = "put 1\nput done\nerrdefer 9\ndefer 9\nearly\nput 0\nput done\ndefer 9\n9\n";
    assert_parity("early return", &early, stdout, None);

    // A trap inside a clause of the inner handler. The cleanup of the clause
    // reaches the outer handler, that of the body the inner one again.
    let trap = with_store(
        r#"fn body() -> Int effects { Store[Int], Console } {
  defer { println("body sees " + Store[Int].get().to_string()) }
  errdefer { println("errdefer") }
  Store[Int].put(0)
  Store[Int].get()
}

fn main() effects { Console } {
  defer { println("main") }
  println(Store[Int].handle(fn() effects { Store[Int], Console } {
    defer { println("outside sees " + Store[Int].get().to_string()) }
    Store[Int].handle(body, {
      get: fn() effects { Store[Int] } { Store[Int].get() + 1 },
      put: fn(v: Int) effects { Store[Int], Console } {
        defer { println("put sees " + Store[Int].get().to_string()) }
        println(1 / v)
      },
    })
  }, { get: fn() { 20 }, put: fn(v: Int) { () } }))
}
"#,
    );
    let stdout = "put sees 20\nerrdefer\nbody sees 21\noutside sees 20\nmain\n";
    assert_parity(
        "trap in a clause",
        &trap,
        stdout,
        Some(("SHK-R002", "1 / v")),
    );
}

/// The default run lowers with Stage 2 and executes Core, also when another
/// module declares the generic effects.
#[test]
fn generic_effects_of_another_module_run_as_core() {
    let library = r#"module m
pub struct Wrap[T] { pub v: T }
pub fn wrap[T](v: T) -> Wrap[T] { Wrap { v } }
pub effect Store[T] {
  fn get() -> T
  fn put(v: T)
}
pub effect group Kept[T] = { Store[Wrap[T]] }
pub fn swap[T](v: T) -> T effects { Kept[T] } {
  let old = Store[Wrap[T]].get().v
  Store[Wrap[T]].put(wrap(v))
  old
}
"#;
    // The case of an alias does not matter, and neither instance is the other.
    let source = r#"import m
import m as M
fn number() -> Int effects { M.Store[M.Wrap[Int]] } { M.Store[M.Wrap[Int]].get().v + M.swap(1) }
fn text() -> String effects { m.Kept[String] } { M.Store[m.Wrap[String]].get().v + m.swap("a") }
fn main() effects { Console } {
  println(M.Store[M.Wrap[Int]].handle(fn() effects { m.Store[m.Wrap[Int]] } { number() }, {
    get: fn() { M.wrap(20) },
    put: fn(w: M.Wrap[Int]) effects { Console } { println(w.v) },
  }))
  println(m.Store[M.Wrap[String]].handle(fn() effects { M.Kept[String] } { text() }, {
    get: fn() { m.wrap("t") },
    put: fn(w: m.Wrap[String]) effects { Console } { println(w.v) },
  }))
}
"#;
    let modules = [("m.shiki", library)];
    assert_modules_parity("modules", source, &modules, "1\n40\na\ntt\n", None);

    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("m.shiki"), library).unwrap();
    fs::write(dir.join("main.shiki"), source).unwrap();
    let trace = dir.join("run.trace");
    let out = shiki_cmd(dir, stage.as_deref())
        .env("SHIKI_PIPELINE_TRACE", &trace)
        .args(["run", "main.shiki"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let row: Value = serde_json::from_str(fs::read_to_string(&trace).unwrap().trim()).unwrap();
    assert_eq!(row["frontend"], "stage2", "{row}");
    assert_eq!(row["actualRoute"], "core", "{row}");

    // One instance does not handle the other.
    let wrong = source.replace(
        "fn main()",
        "fn wrong() -> Int effects { M.Store[M.Wrap[String]] } { number() }\nfn main()",
    );
    for (source, message) in [
        (wrong, "Store[m.Wrap[Int]]"),
        (source.replace("M.Wrap[Int]] }", "M.Wrop[Int]] }"), "Wrop"),
        (source.replace("M.Wrap[Int]] }", "M.Item] }"), "Item"),
    ] {
        fs::write(dir.join("main.shiki"), source).unwrap();
        let out = run(dir, stage.as_deref(), &["check", "main.shiki"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains(message),
            "{stderr}"
        );
    }
}

/// Type arguments that only the effects of a function name.
#[test]
fn effect_only_type_arguments_survive_lowering() {
    let source = r#"effect Ping[T]() -> Int
fn fire[T]() -> Int effects { Ping[T] } { Ping[T]() }
fn both[A, B]() -> Int effects { Ping[A], Ping[B] } { Ping[A]() * 10 + Ping[B]() }
struct Box { n: Int }
impl Box {
  fn poke[T](self: Self) -> Int effects { Ping[T] } { self.n + Ping[T]() }
}
trait Tag {
  fn tag[T](self: Self) -> Int effects { Ping[T] }
}
impl Tag for Box {
  fn tag[T](self: Self) -> Int effects { Ping[T] } { self.n * Ping[T]() }
}
fn call(f: fn() -> Int effects { Ping[String] }) -> Int effects { Ping[String] } { f() }
fn pair(f: fn() -> Int effects { Ping[Int], Ping[String] }) -> Int effects { Ping[Int], Ping[String] } { f() }
fn through[X, T: Tag](t: T) -> Int effects { Ping[X] } {
  let f = fire[X]
  f() + t.tag[X]()
}
fn all() -> Array[Int] effects { Ping[Int], Ping[String] } {
  let f = fire[Int]
  let g = both[String, Int]
  let b = Box { n: 100 }
  [f(), g(), fire[String](), call(fire), pair(both[Int, String]), b.poke[Int](), b.poke[String](), through[String, Box](b), through[Int, Box](b)]
}
fn main() effects { Console } {
  println(Ping[Int].handle(fn() effects { Ping[Int] } {
    Ping[String].handle(fn() effects { Ping[Int], Ping[String] } { all() }, fn() { 2 })
  }, fn() { 1 }))
}
"#;
    let stdout = "[1, 21, 2, 2, 12, 101, 102, 202, 101]\n";
    assert_parity("effect-only type arguments", source, stdout, None);
}

/// `Store[S.Item]` is the instance that the associated type of `S` tells.
#[test]
fn associated_types_tell_instances() {
    let source = with_store(
        r#"trait Source {
  type Item
  fn item(self: Self) -> Self.Item
  fn fill(self: Self) effects { Store[Self.Item] }
  fn both(self: Self) -> Self.Item effects { Store[Self.Item] } {
    self.fill()
    Store[Self.Item].get()
  }
}
struct S { n: Int }
struct Box[T] { v: T }
impl Source for S {
  type Item = Int
  fn item(self: Self) -> Int { self.n }
  fn fill(self: Self) effects { Store[Self.Item] } { Store[Int].put(self.n) }
}
impl[E] Source for Box[E] {
  type Item = Array[E]
  fn item(self: Self) -> Array[E] { [self.v] }
  fn fill(self: Self) effects { Store[Array[E]] } { Store[Array[E]].put(self.item()) }
}
fn read[A: Source](a: A) -> A.Item effects { Store[A.Item] } {
  Store[A.Item].put(a.item())
  a.fill()
  Store[A.Item].get()
}
fn feed[A: Source](a: A, f: fn(A.Item) -> Int effects { Store[A.Item] }) -> Int effects { Store[A.Item] } { f(read(a)) }
fn main() effects { Console } {
  println(Store[Int].handle(fn() effects { Store[Int] } {
    feed(S { n: 4 }, fn(v: Int) effects { Store[Int] } { v + Store[Int].get() + S { n: 5 }.both() })
  }, { get: fn() { 30 }, put: fn(v: Int) effects { Console } { println(v) } }))
  println(Store[Array[String]].handle(fn() effects { Store[Array[String]] } { read(Box { v: "x" }) }, {
    get: fn() { ["y"] },
    put: fn(v: Array[String]) effects { Console } { println(v) },
  }))
}
"#,
    );
    let stdout = "4\n4\n5\n90\n[\"x\"]\n[\"x\"]\n[\"y\"]\n";
    assert_parity("associated types", &source, stdout, None);
}

/// A bound that names an instance of a generic trait (ADR 0161) selects it
/// also where the signature has a generic effect.
#[test]
fn bounds_hold_beside_generic_effects() {
    let source = with_store(
        r#"trait Mark[T] { fn mark(self: Self) -> T }
struct P { x: Int }
impl Mark[Int] for P { fn mark(self: Self) -> Int { self.x } }
impl Mark[String] for P { fn mark(self: Self) -> String { "p" } }
fn need[X: Mark[Int]](x: X) -> Int effects { Store[Int] } {
  Store[Int].put(x.mark())
  Store[Int].get()
}
fn go[Y: Mark[String] + Mark[Int]](y: Y) -> Int effects { Store[Int] } { need(y) }
fn main() effects { Console } {
  println(Store[Int].handle(fn() effects { Store[Int] } { need(P { x: 7 }) + go(P { x: 8 }) }, {
    get: fn() { 3 },
    put: fn(v: Int) effects { Console } { println(v) },
  }))
}
"#,
    );
    assert_parity("bounds", &source, "7\n8\n6\n", None);
}

/// Issue #1110: a method with an open row takes the effects of its callbacks,
/// as a function does. Core checks exact closure types, so two calls that
/// shared an instance would not build.
fn assert_methods_parity(name: &str, source: &str, stdout: &str) {
    assert_parity(name, source, stdout, None);
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("main.shiki"), source).unwrap();
    let args = [
        "run",
        "main.shiki",
        "--target",
        "wasm",
        "--pipeline",
        "core",
    ];
    assert_eq!(
        succeeds(tmp.path(), stage.as_deref(), &args),
        stdout,
        "{name}: wasm"
    );
}

#[test]
fn a_method_takes_the_effects_of_its_callback() {
    let source = r#"struct W { n: Int }
impl W {
  fn run(self: Self, f: fn(Int) -> Unit effects { | e }) -> Unit effects { | e } { f(self.n) }
}
fn report(n: Int) -> Unit effects { Console } { println(n) }
fn main() -> Unit effects { Console } { W { n: 1 }.run(report) }
"#;
    assert_methods_parity("issue 1110", source, "1\n");
}

#[test]
fn each_effect_set_of_a_method_has_its_own_instance() {
    let source = r#"struct W { n: Int }
impl W {
  fn run(self: Self, f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { f(self.n) }
  fn loud(self: Self, f: fn(Int) -> Int effects { Console | e }) -> Int effects { Console | e } {
    println("loud")
    f(self.n)
  }
  fn two(self: Self, f: fn(Int) -> Int effects { | e }, k: Int, g: fn(Int) -> Int effects { | e }) -> Int effects { | e } {
    f(self.n) * k + g(self.n)
  }
  fn named[E](self: Self, f: fn(Int) -> Int effects { | E }) -> Int effects { | E } { f(self.n) }
  fn inner(self: Self, f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { self.run(f) }
  fn outer(self: Self, f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { self.inner(f) + apply(self.n, f) }
}
fn apply(n: Int, f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { f(n) }
fn through(w: W, f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { w.outer(f) }
fn report(n: Int) -> Int effects { Console } { println("report"); n }
// No effect may leak from another call of the same method.
fn pure(w: W) -> Int { w.run(fn(n: Int) { n * 2 }) + w.outer(fn(n: Int) { n }) + w.two(fn(n: Int) { n }, 1, fn(n: Int) { n }) }
fn main() -> Unit effects { Console, State } {
  let w = W { n: 3 }
  let cell = Cell.new(10)
  let tag = 100
  let count = fn(n: Int) effects { State } { cell.set(cell.get() + n); cell.get() }
  println((w.run(report), pure(w), w.run(count)))
  println((w.loud(fn(n: Int) { n * 3 }), w.loud(report), w.loud(count)))
  println((w.two(report, 2, fn(n: Int) { n }), w.two(fn(n: Int) { n }, 3, count), w.two(count, 4, report)))
  println((w.named(report), w.named(fn(n: Int) { n + 1 })))
  println(w.outer(report))
  println(through(w, fn(n: Int) effects { Console } { println("tag " + tag.to_string()); n + tag }))
}
"#;
    let stdout = "report\n(3, 18, 13)\nloud\nloud\nreport\nloud\n(9, 3, 16)\n\
        report\nreport\n(9, 28, 91)\nreport\n(3, 4)\nreport\nreport\n6\n\
        tag 100\ntag 100\n206\n";
    assert_methods_parity("effect sets", source, stdout);
}

#[test]
fn methods_of_generic_types_take_the_effects_of_a_callback() {
    let source = r#"struct Box[T] { v: T }
impl[T] Box[T] {
  fn make(v: T, f: fn(T) -> Unit effects { | e }) -> Box[T] effects { | e } { f(v); Box { v } }
  fn run(self: Self, f: fn(T) -> Unit effects { | e }) -> Unit effects { | e } { f(self.v) }
  fn map_run[U](self: Self, f: fn(T) -> U effects { | e }) -> U effects { | e } { f(self.v) }
  fn named[U, E](self: Self, f: fn(T) -> U effects { | E }) -> U effects { | E } { f(self.v) }
  fn via[U](self: Self, f: fn(T) -> U effects { | e }) -> Box[U] effects { | e } { Box { v: self.map_run(f) } }
}
enum Maybe[T] { No, Yes(T) }
impl[T] Maybe[T] {
  fn each(self: Self, f: fn(T) -> Unit effects { Console | e }) -> Unit effects { Console | e } {
    match self { Maybe.No => println("none"), Maybe.Yes(v) => f(v) }
  }
}
fn main() -> Unit effects { Console, State } {
  let b = Box.make(4, fn(n: Int) effects { Console } { println("made " + n.to_string()) })
  Box.make("x", fn(s: String) { () }).run(fn(s: String) effects { Console } { println(s) })
  b.run(fn(n: Int) effects { Console } { println(n) })
  b.run(fn(n: Int) { () })
  println(b.map_run(fn(n: Int) { n.to_string() + "s" }))
  println(b.map_run(fn(n: Int) effects { Console } { println("m"); n + 1 }))
  println(b.map_run[String](fn(n: Int) effects { Console } { println("w"); n.to_string() }))
  println(b.named(fn(n: Int) effects { Console } { println("n"); n > 3 }))
  println(b.via(fn(n: Int) effects { Console } { println("v"); n.to_string() }).v)
  let cell = Cell.new(0)
  Maybe.Yes(3).each(fn(n: Int) effects { State } { cell.set(n) })
  Maybe.Yes("t").each(fn(s: String) effects { Console } { println(s) })
  let no: Maybe[Int] = Maybe.No
  no.each(fn(n: Int) { () })
  println(cell.get())
}
"#;
    let stdout = "made 4\nx\n4\n4s\nm\n5\nw\n4\nn\ntrue\nv\n4\nt\nnone\n3\n";
    assert_methods_parity("generic types", source, stdout);
}

#[test]
fn trait_methods_take_the_effects_of_a_callback() {
    let source = r#"trait Runner {
  fn go(self: Self, f: fn(Int) -> Int effects { | e }) -> Int effects { | e }
  fn twice(self: Self, f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { self.go(f) + self.go(f) }
}
trait Conv[T] { fn conv(self: Self, f: fn(T) -> Int effects { | e }) -> Int effects { | e } }
trait Build { fn build(f: fn(Int) -> Int effects { | e }) -> Self effects { | e } }
struct A { n: Int }
struct B { n: Int }
impl Runner for A { fn go(self: Self, f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { f(self.n) } }
impl Runner for B { fn go(self: Self, f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { f(self.n * 10) } }
impl Conv[Int] for A { fn conv(self: Self, f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { f(self.n) } }
impl Conv[String] for A { fn conv(self: Self, f: fn(String) -> Int effects { | e }) -> Int effects { | e } { f("s") } }
impl Build for A { fn build(f: fn(Int) -> Int effects { | e }) -> Self effects { | e } { A { n: f(2) } } }
fn drive[T: Runner](x: T, f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { x.go(f) + x.twice(f) }
fn made[T: Build](f: fn(Int) -> Int effects { | e }) -> T effects { | e } { T.build(f) }
fn main() -> Unit effects { Console } {
  let say = fn(n: Int) effects { Console } { println(n); n }
  println(drive(A { n: 1 }, say))
  println(drive(A { n: 1 }, fn(n: Int) { n }))
  println(drive(B { n: 2 }, fn(n: Int) { n }))
  println(A { n: 7 }.twice(say))
  println(Runner.go(B { n: 1 }, say))
  println(Conv[Int].conv(A { n: 5 }, say))
  println(Conv[String].conv(A { n: 5 }, fn(s: String) effects { Console } { println(s); 6 }))
  println(Conv[String].conv(A { n: 5 }, fn(s: String) { 7 }))
  println(A.build(fn(n: Int) { n + 1 }).n)
  let a: A = made(say)
  println(a.n)
}
"#;
    let stdout = "1\n1\n1\n3\n3\n60\n7\n7\n14\n10\n10\n5\n5\ns\n6\n7\n3\n2\n2\n";
    assert_methods_parity("traits", source, stdout);
}

/// Every target agrees on a program that suspends in `Task.sleep`.
fn assert_suspending_parity(name: &str, source: &str, stdout: &str) {
    let Some(stage) = stage2_bin() else { return };
    let stage = stage.as_deref();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("main.shiki"), source).unwrap();
    let run = |target: &[&str]| succeeds(dir, stage, &[&["run", "main.shiki"], target].concat());
    assert_eq!(run(&[]), stdout, "{name}");
    assert_eq!(
        run(&["--target", "interpreter"]),
        stdout,
        "{name}: interpreter"
    );
    for target in ["native", "wasm", "wasm-gc"] {
        assert_eq!(
            run(&["--target", target, "--pipeline", "core"]),
            stdout,
            "{name}: {target}"
        );
    }
    // Core JavaScript has no `Task.sleep` yet, so this uses the other backend.
    assert_eq!(run(&["--target", "js"]), stdout, "{name}: js");
}

#[test]
fn async_methods_take_the_effects_of_a_callback() {
    let source = r#"struct W { n: Int }
impl W {
  async fn run(self: Self, f: async fn(Int) -> Int effects { Async | e }) -> Int effects { Async | e } { await f(self.n) }
  async fn sync(self: Self, f: fn(Int) -> Int effects { | e }) -> Int effects { Async, Clock | e } {
    await Task.sleep(1)
    f(self.n)
  }
  async fn named[E](self: Self, f: async fn(Int) -> Int effects { Async | E }) -> Int effects { Async | E } { await f(self.n) }
  async fn both(self: Self, f: async fn(Int) -> Int effects { Async | e }) -> Int effects { Async | e } {
    await self.run(f) + await self.run(f)
  }
}
struct Box[T] { v: T }
impl[T] Box[T] {
  async fn go(self: Self, f: async fn(T) -> T effects { Async | e }) -> T effects { Async | e } { await f(self.v) }
  async fn map[U](self: Self, f: async fn(T) -> U effects { Async | e }) -> U effects { Async | e } { await f(self.v) }
  async fn closed[U](self: Self, f: fn(T) -> U) -> U effects { Async, Clock } { await Task.sleep(1); f(self.v) }
}
trait Job { async fn go(self: Self, f: async fn(Int) -> Int effects { Async | e }) -> Int effects { Async | e } }
impl Job for W {
  async fn go(self: Self, f: async fn(Int) -> Int effects { Async | e }) -> Int effects { Async | e } { await f(self.n + 1) }
}
async fn work[T: Job](job: T, f: async fn(Int) -> Int effects { Async | e }) -> Int effects { Async | e } { await job.go(f) }
async fn slow(n: Int) -> Int effects { Async, Clock } { await Task.sleep(1); n * 2 }
async fn talk(n: Int) -> Int effects { Async, Clock, Console } { println("talk"); await Task.sleep(1); n * 3 }
async fn main() -> Unit effects { Async, Clock, Console } {
  let w = W { n: 5 }
  let tag = 100
  println((await w.run(slow), await w.run(talk), await w.run(async fn(n: Int) effects { Async } { n + tag })))
  println((await w.sync(fn(n: Int) { n + 1 }), await w.sync(fn(n: Int) effects { Console } { println("sync"); n + tag })))
  println((await w.both(talk), await w.named(talk), await w.named(slow)))
  println((await Box { v: 8 }.go(talk), await Box { v: 8 }.go(slow)))
  println(await Box { v: "s" }.go(async fn(s: String) effects { Async, Console } { println(s); s + "!" }))
  println(await Box { v: 8 }.map(async fn(n: Int) effects { Async, Console } { println("map"); n.to_string() + "u" }))
  println(await Box { v: 8 }.map(async fn(n: Int) effects { Async } { n > tag }))
  println(await Box { v: 8 }.closed(fn(n: Int) { n + tag }))
  println((await work(w, talk), await work(w, slow)))
}
"#;
    let stdout = "talk\n(10, 15, 105)\nsync\n(6, 105)\ntalk\ntalk\ntalk\n(30, 15, 10)\n\
        talk\n(24, 16)\ns\ns!\nmap\n8u\nfalse\n108\ntalk\n(18, 12)\n";
    assert_suspending_parity("async callbacks", source, stdout);
}

/// Issue #1126: an `async` method with its own type parameters had no Core
/// instance, so only `shiki run` and JavaScript accepted it.
#[test]
fn async_methods_take_their_own_type_arguments() {
    let types = r#"trait Named { fn name(self: Self) -> String }
struct Cat { id: Int }
impl Named for Cat { fn name(self: Self) -> String { "cat" + self.id.to_string() } }
impl Named for String { fn name(self: Self) -> String { "<" + self + ">" } }
struct B { n: String }
struct Box[A] { item: A }
"#;
    let calls = r#"  let b = B { n: "x" }
  println((await b.twice(1), await b.twice("s"), await b.twice([true])))
  println((await b.greet(Cat { id: 7 }), await b.greet("dog")))
  println((await Box { item: 1 }.pair("one"), await Box { item: "two" }.pair(2)))
  println((await Box { item: [1, 2] }.pair(b.n), await Box { item: 1 }.pair(3)))
  println(await Box { item: Cat { id: 8 } }.both("both"))
}
"#;
    let stdout = r#"([1, 1], ["s", "s"], [[true], [true]])
("x cat7", "x <dog>")
((1, "one"), ("two", 2))
(([1, 2], "x"), (1, 3))
("cat8", "both", "cat8")
"#;
    let ready = format!(
        r#"{types}impl B {{
  async fn twice[T](self: Self, value: T) -> Array[T] effects {{ Async }} {{ [value, value] }}
  async fn greet[T: Named](self: Self, value: T) -> String effects {{ Async }} {{ self.n + " " + value.name() }}
}}
impl[A] Box[A] {{
  async fn pair[B](self: Self, other: B) -> (A, B) effects {{ Async }} {{ (self.item, other) }}
}}
impl[A: Named] Box[A] {{
  async fn both[B](self: Self, other: B) -> (String, B, String) effects {{ Async }} {{
    let (first, second) = await self.pair(other)
    (first.name(), second, self.item.name())
  }}
}}
async fn main() -> Unit effects {{ Async, Console }} {{
{calls}"#
    );
    assert_methods_parity("ready", &ready, stdout);
    // The receiver and the argument live in the frame across the suspension.
    let suspending = format!(
        r#"{types}impl B {{
  async fn twice[T](self: Self, value: T) -> Array[T] effects {{ Async, Clock }} {{
    let first = [value]
    await Task.sleep(1)
    first.push(value)
  }}
  async fn greet[T: Named](self: Self, value: T) -> String effects {{ Async, Clock }} {{
    await Task.sleep(1)
    self.n + " " + value.name()
  }}
}}
impl[A] Box[A] {{
  async fn pair[B](self: Self, other: B) -> (A, B) effects {{ Async, Clock }} {{
    await Task.sleep(1)
    (self.item, other)
  }}
}}
impl[A: Named] Box[A] {{
  async fn both[B](self: Self, other: B) -> (String, B, String) effects {{ Async, Clock }} {{
    let (first, second) = await self.pair(other)
    (first.name(), second, self.item.name())
  }}
}}
async fn main() -> Unit effects {{ Async, Clock, Console }} {{
{calls}"#
    );
    assert_suspending_parity("suspending", &suspending, stdout);
}

/// #1105 and #1110 together: effect parameters of traits, and methods that
/// take the effects of their callbacks, in the same calls.
#[test]
fn methods_with_callbacks_serve_handlers_with_effect_parameters() {
    let source = r#"trait Handler[effect e] {
  fn handle(self: Self, n: Int) -> Int effects { e }
}
// It also takes a callback with `e`, so an object needs exactly its effects.
trait Chain[effect e]: Handler[e] {
  fn after(self: Self, n: Int, f: fn(Int) -> Int effects { e }) -> Int effects { e } { f(self.handle(n)) }
}
struct Plain {}
impl Handler for Plain { fn handle(self: Self, n: Int) -> Int { n + 1 } }
struct Timed { base: Int }
impl Handler[Clock] for Timed { fn handle(self: Self, n: Int) -> Int effects { Clock } { tick(n) + self.base } }
impl Chain for Plain {}
impl Chain[Clock] for Timed {}
fn tick(n: Int) -> Int effects { Clock } { n * 10 }
fn say(n: Int) -> Int effects { Console } { println("say " + n.to_string());
  n
}

struct Server { n: Int }
impl Server {
  fn run(self: Self, f: fn(Int) -> Int effects { | e }) -> Int effects { | e } { f(self.n) }
  fn both(self: Self, f: fn(Int) -> Int effects { | e }, g: fn(Int) -> Int effects { | e }) -> Int effects { | e } { self.run(f) * 1000 + self.run(g) }
  fn serve[effect e, H: Handler[e]](self: Self, h: H) -> Int effects { e } { self.run(fn(n: Int) effects { e } { h.handle(n) }) }
  fn then[effect e, H: Chain[e]](self: Self, h: H, f: fn(Int) -> Int effects { e }) -> Int effects { e } { self.run(f) + h.after(self.n, f) }
  fn dynamic(self: Self, h: dyn Handler[Clock], f: fn(Int) -> Int effects { | e }) -> Int effects { Clock | e } {
    self.run(fn(n: Int) effects { Clock } { h.handle(n) }) + self.run(f)
  }
}
fn all(s: Server, hs: Array[dyn Handler[Clock]]) -> Int effects { Clock } {
  let mut sum = 0
  for h in hs { sum += s.serve(h) }
  sum
}
// A pure callback where the object expects one with `Clock`.
fn chained(s: Server, h: dyn Chain[Clock]) -> Int effects { Clock } { h.after(s.n, fn(n: Int) { n }) + s.then(h, tick) }
// Neither feature may leak an effect into a call that has none.
fn pure(s: Server) -> Int { s.serve(Plain {}) + s.then(Plain {}, fn(n: Int) { n * 2 }) + s.run(fn(n: Int) { n }) }
fn main() -> Unit effects { Console, Clock } {
  let s = Server { n: 3 }
  println(pure(s))
  println((s.serve(Timed { base: 5 }), s.serve(Plain {})))
  println((s.then(Timed { base: 5 }, fn(n: Int) { n + 2 }), s.then(Timed { base: 5 }, tick)))
  println((s.dynamic(Plain {}, say), s.dynamic(Timed { base: 1 }, fn(n: Int) { n }), s.dynamic(Timed { base: 1 }, tick)))
  println(s.both(say, tick))
  println((all(s, [Plain {}, Timed { base: 7 }]), chained(s, Timed { base: 7 })))
}
"#;
    let stdout = "21\n(35, 4)\n(42, 380)\nsay 3\n(7, 34, 61)\nsay 3\n3030\n(41, 437)\n";
    assert_methods_parity("effect parameters", source, stdout);
}

/// Effects can have lower case names, like the row variables of ADR 0470.
#[test]
fn effects_with_lower_case_names_are_no_row_variables() {
    let other = "pub effect tell(n: Int) -> Int\npub fn both() -> Int effects { tell, Console } { println(\"both\"); tell(5) }\n";
    let source = r#"import other.{tell, both}
effect tick(n: Int) -> Int
trait Handler[effect e] { fn handle(self: Self) -> Int effects { e } }
struct Ticks {}
impl Handler[{ tick }] for Ticks { fn handle(self: Self) -> Int effects { tick } { tick(3) } }
fn one() -> Int effects { tick } { tick(1) }
fn first() -> Int effects { tick, Console } { println("first"); one() }
fn last() -> Int effects { Console, tick } { println("last"); one() }
fn imported() -> Int effects { tell } { tell(2) }
fn use_it[effect e, H: Handler[e]](h: H) -> Int effects { e } { h.handle() }
fn with_callback(f: fn() -> Int effects { tick | e }) -> Int effects { tick | e } { f() + tick(4) }
fn main() -> Unit effects { Console } {
  let up = fn(n: Int) { n + 1 }
  println(tick.handle(fn() effects { Console, tick } { first() + last() + use_it(Ticks {}) + with_callback(one) }, up))
  println(tell.handle(fn() effects { Console, tell } { imported() * both() }, fn(n: Int) { n * 10 }))
}
"#;
    let stdout = "first\nlast\n15\nboth\n1000\n";
    assert_modules_parity(
        "lower case effects",
        source,
        &[("other.shiki", other)],
        stdout,
        None,
    );
}

/// Function types in the signature of an operation, also where they are the
/// only use of an instance of another effect.
#[test]
fn operations_take_and_return_functions() {
    let source = with_store(
        r#"effect Make {
  fn make() -> fn(Int) -> Int
  fn other(n: Int) -> (fn() -> Int effects { Console })
  fn last() -> Int
}
effect Pick[T]() -> fn(T) -> Int
effect Run(f: fn() -> Int effects { Store[Int] }) -> Int
fn use() -> Int effects { Make, Pick[String], Console } {
  Make.make()(4) + Make.other(3)() + Make.last() + Pick[String]()("abc")
}
fn main() effects { Console } {
  println(Pick[String].handle(fn() effects { Pick[String], Console } {
    Make.handle(use, {
      make: fn() { fn(x: Int) { x + 1 } },
      other: fn(n: Int) { fn() effects { Console } { println("other"); n * 10 } },
      last: fn() { 100 },
    })
  }, fn() { fn(s: String) { s.len() * 1000 } }))
  println(Run.handle(fn() effects { Run } { Run(fn() effects { Store[Int] } { Store[Int].get() }) }, fn(f: fn() -> Int effects { Store[Int] }) {
    Store[Int].handle(f, { get: fn() { 9 }, put: fn(v: Int) { () } })
  }))
}
"#,
    );
    assert_parity("functions of operations", &source, "other\n3135\n9\n", None);
}

/// `(name, source after STORE, code, a part of the message)`.
const REJECTED: &[(&str, &str, &str, &str)] = &[
    (
        "partial handler",
        "fn main() effects { Console } { println(Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() { 1 } })) }\n",
        "SHK-E001",
        "put",
    ),
    (
        "empty handler",
        "fn main() effects { Console } { println(Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, {})) }\n",
        "SHK-E001",
        "get",
    ),
    (
        "duplicate clause",
        "fn main() effects { Console } { println(Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() { 1 }, get: fn() { 2 }, put: fn(v: Int) { () } })) }\n",
        "SHK-E001",
        "get",
    ),
    (
        "unknown clause",
        "fn main() effects { Console } { println(Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() { 1 }, put: fn(v: Int) { () }, take: fn() { 1 } })) }\n",
        "SHK-E001",
        "take",
    ),
    (
        "clause of another instance",
        "fn main() effects { Console } { println(Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() { \"1\" }, put: fn(v: Int) { () } })) }\n",
        "SHK-T001",
        "",
    ),
    (
        "sibling without an outer handler",
        "fn main() effects { Console } {\n  println(Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() { 1 }, put: fn(v: Int) effects { Store[Int] } { let _ = Store[Int].get() } }))\n}\n",
        "SHK-E001",
        "Store[Int]",
    ),
    (
        "undeclared outer handler",
        "fn f() -> Int { Store[Int].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() effects { Store[Int] } { Store[Int].get() }, put: fn(v: Int) { () } }) }\nfn main() {}\n",
        "SHK-E001",
        "Store[Int]",
    ),
    (
        "residual row of the body",
        "effect Other() -> Int\nfn f() -> Int { Store[Int].handle(fn() effects { Store[Int], Other } { Other() }, { get: fn() { 1 }, put: fn(v: Int) { () } }) }\nfn main() {}\n",
        "SHK-E001",
        "Other",
    ),
    (
        "residual row of a clause",
        "fn f() -> Int { Store[Int].handle(fn() effects { Store[Int] } { 1 }, { get: fn() { 1 }, put: fn(v: Int) effects { Console } { println(v) } }) }\nfn main() {}\n",
        "SHK-E001",
        "Console",
    ),
    (
        "handler of another instance",
        "fn f() -> Int { Store[String].handle(fn() effects { Store[Int] } { Store[Int].get() }, { get: fn() { \"\" }, put: fn(v: String) { () } }) }\nfn main() {}\n",
        "SHK-E001",
        "Store[Int]",
    ),
    (
        "undeclared effect at the entry",
        "fn main() effects { Store[Int] } { Store[Int].put(1) }\n",
        "SHK-E001",
        "Store[Int]",
    ),
    (
        "missing type arguments",
        "fn f() effects { Store } {}\nfn main() {}\n",
        "SHK-T002",
        "Store",
    ),
    (
        "unknown operation",
        "fn f() -> Int effects { Store[Int] } { Store[Int].gett() }\nfn main() {}\n",
        "SHK-E001",
        "did you mean 'get'",
    ),
    (
        "handler of a static alias",
        "effect group Io = { Console, Store[Int] }\nfn f() effects { Console } { Io.handle(fn() {}, {}) }\nfn main() {}\n",
        "SHK-E001",
        "only names other effects",
    ),
    (
        "cyclic alias",
        "effect group A = { B }\neffect group B = { A }\nfn main() {}\n",
        "SHK-E001",
        "names itself",
    ),
    (
        "asynchronous handler",
        "async fn f() -> Int effects { Async } { await Store[Int].handle(fn() effects { Store[Int] } { 1 }, { get: fn() { 1 }, put: fn(v: Int) { () } }) }\nfn main() {}\n",
        "SHK-E002",
        "",
    ),
    (
        "cycle through the row of a function type",
        "effect group Loop = { Store[fn() -> Int effects { Loop }] }\nfn f() effects { Loop } {}\nfn main() {}\n",
        "SHK-E001",
        "names itself",
    ),
    (
        "cycle of a type alias through a type argument",
        "type F = fn() -> Int effects { Store[F] }\nfn f(g: F) {}\nfn main() {}\n",
        "SHK-T002",
        "cyclic",
    ),
    (
        "cycle of a type alias and a group",
        "type F = fn() -> Int effects { L }\neffect group L = { Store[F] }\nfn main() {}\n",
        "SHK-T002",
        "cyclic",
    ),
    (
        "body of an operation of a group",
        "effect Make {\n  fn a() -> fn() -> Int { 1 }\n}\nfn main() {}\n",
        "SHK-E001",
        "an effect operation has no body",
    ),
    (
        "body of a generic operation",
        "effect Make[T]() -> Int { 1 }\nfn main() {}\n",
        "SHK-E001",
        "an effect operation has no body",
    ),
    (
        "effects of an operation of a group",
        "effect Make {\n  fn a() -> fn(Int) -> Int effects { Console }\n}\nfn main() {}\n",
        "SHK-E001",
        "an effect operation has no 'effects' clause",
    ),
    (
        "effects of a generic operation",
        "effect Make[T]() -> Int effects { Console }\nfn main() {}\n",
        "SHK-E001",
        "an effect operation has no 'effects' clause",
    ),
    (
        "contract of a generic operation",
        "effect Make[T]() -> Int requires true\nfn main() {}\n",
        "SHK-E001",
        "an effect operation has no 'requires' clause",
    ),
    (
        "contract of an operation of a group",
        "effect Make {\n  fn a(n: Int) -> Int ensures result > n\n}\nfn main() {}\n",
        "SHK-E001",
        "an effect operation has no 'ensures' clause",
    ),
    (
        "associated type of a type without one",
        "trait Source {\n  type Item\n}\nfn f[S](s: S) effects { Store[S.Item] } {}\nfn g() effects { Store[Int] } { f(1) }\nfn main() {}\n",
        "SHK-T007",
        "has no associated type 'Item'",
    ),
    (
        "another instance of a trait than the bound",
        "trait Mark[T] { fn mark(self: Self) -> T }\nstruct P { x: Int }\nimpl Mark[String] for P { fn mark(self: Self) -> String { \"s\" } }\nfn need[X: Mark[Int]](x: X) effects { Store[Int] } {}\nfn g() effects { Store[Int] } { need(P { x: 1 }) }\nfn main() {}\n",
        "SHK-T007",
        "P does not implement Mark[Int]",
    ),
    (
        "another instance of a trait than the bound of a generic caller",
        "trait Mark[T] { fn mark(self: Self) -> T }\nfn need[X: Mark[Int]](x: X) effects { Store[Int] } {}\nfn g[Y: Mark[String]](y: Y) effects { Store[Int] } { need(y) }\nfn main() {}\n",
        "SHK-T007",
        "Y does not implement Mark[Int]",
    ),
    (
        "another associated type than the bound",
        "trait Source {\n  type Item\n}\nstruct S { n: Int }\nimpl Source for S {\n  type Item = Int\n}\nfn f[A: Source[Item = String]](a: A) effects { Store[Int] } {}\nfn g() effects { Store[Int] } { f(S { n: 1 }) }\nfn main() {}\n",
        "SHK-T007",
        "Source.Item of S is Int, but a bound requires Source[Item = String]",
    ),
    (
        "another associated type than the effect",
        "trait Source {\n  type Item\n}\nstruct S { n: Int }\nimpl Source for S {\n  type Item = Int\n}\nfn f[A: Source](a: A) effects { Store[A.Item] } {}\nfn g() effects { Store[String] } { f(S { n: 1 }) }\nfn main() {}\n",
        "SHK-E001",
        "Store[Int]",
    ),
    (
        "type argument that nothing tells",
        "fn f[T]() effects { Store[T] } {}\nfn main() {\n  let g = f\n}\n",
        "SHK-T003",
        "cannot infer the type argument T",
    ),
    (
        "asynchronous clause",
        "fn f() -> Int effects { Async } { Store[Int].handle(fn() effects { Store[Int] } { 1 }, { get: async fn() effects { Async } { 1 }, put: fn(v: Int) { () } }) }\nfn main() {}\n",
        "SHK-",
        "",
    ),
];

#[test]
fn invalid_groups_and_handlers_are_rejected() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (name, source, code, part) in REJECTED {
        fs::write(dir.join("main.shiki"), with_store(source)).unwrap();
        for command in [
            &["check", "main.shiki", "--format=json"][..],
            &[
                "build",
                "main.shiki",
                "--target",
                "native",
                "--format=json",
                "-o",
                "out",
            ],
        ] {
            let out = run(dir, stage.as_deref(), command);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{name}: {command:?} accepted it");
            let d = stderr
                .lines()
                .find_map(|l| serde_json::from_str::<Value>(l).ok())
                .unwrap_or_else(|| panic!("{name}: no diagnostic: {stderr}"));
            let message = d["message"].as_str().unwrap();
            assert!(
                d["code"].as_str().unwrap().starts_with(code) && message.contains(part),
                "{name}: {command:?}: {d}"
            );
            assert!(!dir.join("out").exists(), "{name}");
        }
    }
}

fn module_info(dir: &Path, stage: Option<&Path>, modules: &[(&str, &str)]) -> Value {
    let modules: Vec<_> = modules
        .iter()
        .map(|(path, source)| json!({"path": path, "source": source}))
        .collect();
    let mut child = shiki_cmd(dir, stage)
        .arg("module-info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let request = json!({"schemaVersion": 1, "modules": modules}).to_string();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(request.as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let answer: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(answer["ok"], true, "{answer}");
    answer
}

/// Built-in effects behind a group stay visible, also through imports.
#[test]
fn module_info_expands_groups_into_their_effects() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let answer = module_info(
        tmp.path(),
        stage.as_deref(),
        &[
            (
                "lib.shiki",
                "import net\nimport net.{Disk}\nimport far.{Remote}\npub import net.{Net}\npub effect group All[T] = { net.Net, Disk, Cell[T] }\npub effect Cell[T] {\n  fn get() -> T\n}\npub fn all() effects { All[Int] } {}\npub struct S {}\nimpl S {\n  pub fn far(self: Self) effects { Remote } {}\n}\n",
            ),
            (
                "net.shiki",
                "pub effect group Net = { Network, Clock }\npub effect group Disk = { FileSystem }\npub effect Audit() -> Int\npub fn plain() effects { Audit } {}\n",
            ),
        ],
    );
    let lib = &answer["modules"][0];
    let effects = json!(["Cell", "Clock", "FileSystem", "Network", "Remote"]);
    assert_eq!(lib["declaredEffects"], effects, "{answer}");
    // Its package may declare a group: the reader has to find out.
    assert_eq!(lib["foreignEffects"], json!(["far::Remote"]));
    assert_eq!(
        lib["effectGroups"],
        json!([
            {"name": "All", "effects": ["Cell", "Clock", "FileSystem", "Network"], "foreignEffects": []},
            {"name": "Net", "effects": ["Clock", "Network"], "foreignEffects": []},
        ])
    );
    let kinds: Vec<_> = lib["publicValues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| (v["name"].as_str().unwrap(), v["kind"].as_str().unwrap()))
        .collect();
    assert!(kinds.contains(&("All", "effect-group")), "{kinds:?}");
    assert!(kinds.contains(&("Cell", "effect")), "{kinds:?}");
    let net = &answer["modules"][1];
    assert_eq!(net["declaredEffects"], json!(["Audit"]));
    // Only these need no permission of whoever performs them.
    assert_eq!(net["ordinaryEffects"], json!(["Audit"]));
    assert_eq!(lib["ordinaryEffects"], json!(["Cell"]));
    assert!(net.get("foreignEffects").is_none());
}

fn package(root: &Path, name: &str, deps: &str, files: &[(&str, &str)]) {
    fs::create_dir_all(root.join("src")).unwrap();
    let manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\n{deps}"
    );
    fs::write(root.join("shiki.toml"), manifest).unwrap();
    for (file, text) in files {
        fs::write(root.join("src").join(file), text).unwrap();
    }
}

/// The security invariant of ADR 0398: `Bundle::effects` drops every name that
/// is not built in, so a group must never reach it unexpanded.
#[test]
fn lock_sbom_and_add_never_report_a_group_as_pure() {
    let Some(stage) = stage2_bin() else { return };
    let stage = stage.as_deref();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    package(
        &dir.join("groups"),
        "groups",
        "",
        &[
            (
                "lib.shiki",
                "pub import inner.{Disk}\npub effect group Net = { Network }\npub effect Audit() -> Int\n",
            ),
            (
                "inner.shiki",
                "module inner\npub effect group Disk = { FileSystem, Clock }\n",
            ),
        ],
    );
    // Only the names of the other package appear here.
    package(
        &dir.join("user"),
        "user",
        "groups = { path = \"../groups\" }\n",
        &[(
            "lib.shiki",
            "import groups\nimport groups.{Disk}\npub fn fetch() effects { groups.Net } {}\npub fn read() effects { Disk } {}\n",
        )],
    );
    package(
        &dir.join("local"),
        "local",
        "",
        &[(
            "lib.shiki",
            "effect group Web = { Network, FileSystem }\npub fn fetch() effects { Web } {}\n",
        )],
    );
    package(
        &dir.join("audited"),
        "audited",
        "groups = { path = \"../groups\" }\n",
        &[(
            "lib.shiki",
            "import groups\npub fn f() -> Int effects { groups.Audit } { groups.Audit() }\n",
        )],
    );
    let app = dir.join("app");
    package(
        &app,
        "app",
        "user = { path = \"../user\" }\nlocal = { path = \"../local\" }\naudited = { path = \"../audited\" }\n",
        &[(
            "main.shiki",
            "import user\nimport local\nfn main() effects { Network, FileSystem, Clock } {\n  user.fetch()\n  user.read()\n  local.fetch()\n}\n",
        )],
    );
    succeeds(&app, stage, &["check"]);
    succeeds(&app, stage, &["lock"]);
    let lock: Value =
        serde_json::from_str(&fs::read_to_string(app.join("shiki.lock")).unwrap()).unwrap();
    let effects = |name: &str| {
        let packages = lock["packages"].as_array().unwrap();
        packages.iter().find(|p| p["name"] == name).unwrap()["effects"].clone()
    };
    assert_eq!(effects("user"), json!(["Clock", "FileSystem", "Network"]));
    assert_eq!(effects("local"), json!(["FileSystem", "Network"]));
    // An effect of its own is handled by its user and needs no permission.
    assert_eq!(effects("audited"), json!([]));
    let sbom: Value =
        serde_json::from_str(&succeeds(&app, stage, &["sbom", "--locked", "--offline"])).unwrap();
    let declared: BTreeSet<_> = sbom["components"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| c["properties"].as_array().unwrap())
        .filter(|p| p["name"] == "shiki:declaredEffects")
        .map(|p| p["value"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        declared.contains("Clock,FileSystem,Network"),
        "{declared:?}"
    );
    assert!(declared.contains("FileSystem,Network"), "{declared:?}");

    let fresh = dir.join("fresh");
    package(&fresh, "fresh", "", &[("main.shiki", "fn main() {}\n")]);
    let text = succeeds(&fresh, stage, &["add", "local", "--path", "../local"]);
    assert!(text.contains("effects: FileSystem, Network"), "{text}");
    // `add` does not read the dependencies of the new package.
    let text = succeeds(&fresh, stage, &["add", "user", "--path", "../user"]);
    assert!(text.contains("unexpanded groups::Net"), "{text}");
    assert!(!text.contains("none (pure)"), "{text}");
}

fn locked_effects(app: &Path, stage: Option<&Path>, name: &str) -> Value {
    succeeds(app, stage, &["lock"]);
    let lock: Value =
        serde_json::from_str(&fs::read_to_string(app.join("shiki.lock")).unwrap()).unwrap();
    let packages = lock["packages"].as_array().unwrap();
    packages.iter().find(|p| p["name"] == name).unwrap()["effects"].clone()
}

fn declared_in_sbom(app: &Path, stage: Option<&Path>) -> BTreeSet<String> {
    let sbom: Value =
        serde_json::from_str(&succeeds(app, stage, &["sbom", "--locked", "--offline"])).unwrap();
    sbom["components"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| c["properties"].as_array().unwrap())
        .filter(|p| p["name"] == "shiki:declaredEffects")
        .map(|p| p["value"].as_str().unwrap().to_owned())
        .collect()
}

/// An import of a dependency means that package, so a local module of the same
/// name must not answer for it.
#[test]
fn a_local_module_cannot_hide_the_effects_of_a_dependency() {
    let Some(stage) = stage2_bin() else { return };
    let stage = stage.as_deref();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    package(
        &dir.join("dep"),
        "groups",
        "",
        &[
            ("lib.shiki", "pub effect group Net = { Network }\n"),
            (
                "disk.shiki",
                "module disk\npub effect group Disk = { FileSystem }\n",
            ),
        ],
    );
    let user = dir.join("user");
    package(
        &user,
        "user",
        "groups = { path = \"../dep\" }\n",
        &[
            (
                "lib.shiki",
                "import groups\nimport groups.disk.{Disk}\npub fn fetch() effects { groups.Net } {}\npub fn read() effects { Disk } {}\n",
            ),
            ("groups.shiki", "module groups\npub effect Net()\n"),
        ],
    );
    fs::create_dir(user.join("src/groups")).unwrap();
    fs::write(user.join("src/groups/disk.shiki"), "pub effect Disk()\n").unwrap();
    let app = dir.join("app");
    let main = "import user\nfn main() effects { Network, FileSystem } {\n  user.fetch()\n  user.read()\n}\n";
    let deps = "user = { path = \"../user\" }\n";
    package(&app, "app", deps, &[("main.shiki", main)]);
    // The compiler agrees: without both permissions the program is an error.
    succeeds(&app, stage, &["check"]);
    assert_eq!(
        locked_effects(&app, stage, "user"),
        json!(["FileSystem", "Network"])
    );
    let declared = declared_in_sbom(&app, stage);
    assert!(declared.contains("FileSystem,Network"), "{declared:?}");
    fs::write(
        app.join("src/main.shiki"),
        main.replace("Network, FileSystem", "FileSystem"),
    )
    .unwrap();
    let out = run(&app, stage, &["check"]);
    assert!(!out.status.success());

    let fresh = dir.join("fresh");
    package(&fresh, "fresh", "", &[("main.shiki", "fn main() {}\n")]);
    let text = succeeds(&fresh, stage, &["add", "user", "--path", "../user"]);
    for name in ["unexpanded groups::Net", "unexpanded groups.disk::Disk"] {
        assert!(text.contains(name), "{text}");
    }
}

/// Only a confirmed effect of its own adds nothing to the declared effects.
#[test]
fn an_unknown_effect_stays_in_the_lock() {
    let Some(stage) = stage2_bin() else { return };
    let stage = stage.as_deref();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    package(
        &dir.join("dep"),
        "dep",
        "",
        &[
            (
                "lib.shiki",
                "pub import inner.{Say}\neffect Hidden()\npub effect Ask() -> Int\npub fn helper() {}\npub effect group Self1 = { Self1 }\n",
            ),
            ("inner.shiki", "module inner\npub effect Say()\n"),
        ],
    );
    let declare = |row: &str| {
        package(
            &dir.join("user"),
            "user",
            "dep = { path = \"../dep\" }\n",
            &[(
                "lib.shiki",
                &format!(
                    "import dep\nimport std.scpi\npub trait Job {{\n  fn idle(self: Self) effects {{ Database }}\n  fn run(self: Self) effects {{ Clock }} {{}}\n}}\npub fn f() effects {{ {row} }} {{}}\n"
                ),
            )],
        );
        let app = dir.join("app");
        package(
            &app,
            "app",
            "user = { path = \"../user\" }\n",
            &[("main.shiki", "fn main() {}\n")],
        );
        locked_effects(&app, stage, "user")
    };
    // The default method of the trait runs here. `idle` has no body, so the
    // package that implements it declares its effects.
    assert_eq!(
        declare("dep.Ask, dep.Say, scpi.ScpiWrite"),
        json!(["Clock"])
    );
    assert_eq!(
        declare("dep.Gone, dep.Hidden, dep.helper, dep.Self1, scpi.Gone"),
        json!([
            "Clock",
            "unexpanded dep::Gone",
            "unexpanded dep::Hidden",
            "unexpanded dep::helper",
            "unexpanded lib::Self1",
            "unexpanded std.scpi::Gone"
        ])
    );
}

/// A row inside a type argument of an effect counts too, so neither a cycle
/// nor `Network` can hide there.
#[test]
fn effects_inside_type_arguments_are_never_pure() {
    let Some(stage) = stage2_bin() else { return };
    let stage = stage.as_deref();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let library = "pub effect Store[T] {\n  fn get() -> T\n}\npub effect group Loop = { Store[fn() -> Int effects { Loop }] }\npub type Task = fn() -> Int effects { FileSystem }\npub effect group Hidden = { Store[fn() -> Int effects { Network }], Store[Task] }\n";
    package(&dir.join("dep"), "dep", "", &[("lib.shiki", library)]);
    let deps = "dep = { path = \"../dep\" }\n";
    let own = format!("{library}pub fn f() effects {{ Loop }} {{}}\n");
    let uses = |row: &str| format!("import dep\npub fn f() effects {{ {row} }} {{}}\n");
    for (name, source, expected) in [
        ("own", own, json!(["unexpanded lib::Loop"])),
        ("cyclic", uses("dep.Loop"), json!(["unexpanded lib::Loop"])),
        (
            "hidden",
            uses("dep.Hidden"),
            json!(["FileSystem", "Network"]),
        ),
        (
            "direct",
            uses("dep.Store[fn() -> Int effects { Clock, dep.Hidden }]"),
            json!(["Clock", "FileSystem", "Network"]),
        ),
    ] {
        package(&dir.join(name), name, deps, &[("lib.shiki", &source)]);
        let app = dir.join(format!("{name}-app"));
        let needs = format!("{name} = {{ path = \"../{name}\" }}\n");
        package(&app, "app", &needs, &[("main.shiki", "fn main() {}\n")]);
        assert_eq!(locked_effects(&app, stage, name), expected, "{name}");
        let labels: Vec<_> = expected.as_array().unwrap().iter().collect();
        let labels: Vec<_> = labels.iter().map(|l| l.as_str().unwrap()).collect();
        let declared = declared_in_sbom(&app, stage);
        assert!(
            declared.iter().any(|d| d.contains(&labels.join(","))),
            "{name}: {declared:?}"
        );
    }
    let fresh = dir.join("fresh");
    package(&fresh, "fresh", "", &[("main.shiki", "fn main() {}\n")]);
    let text = succeeds(&fresh, stage, &["add", "own", "--path", "../own"]);
    assert!(text.contains("unexpanded lib::Loop"), "{text}");
    assert!(!text.contains("none (pure)"), "{text}");
}

/// The limit holds in either order of declaration, so also where the aliases
/// below are settled already.
#[test]
fn type_aliases_nest_at_most_64_levels() {
    let Some(stage) = stage2_bin() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (levels, reversed) in [(64, false), (64, true), (65, false), (65, true)] {
        let mut lines = vec!["type A0 = fn() -> Int effects { Store[Int] }".to_owned()];
        lines.extend((1..levels).map(|i| format!("type A{i} = A{}", i - 1)));
        if reversed {
            lines.reverse();
        }
        let source = with_store(&format!(
            "{}\nfn f(g: A{}) -> Int effects {{ Store[Int] }} {{ g() }}\nfn main() {{}}\n",
            lines.join("\n"),
            levels - 1
        ));
        fs::write(dir.join("main.shiki"), source).unwrap();
        let out = run(dir, stage.as_deref(), &["check", "main.shiki"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.success(), levels == 64, "{reversed}: {stderr}");
        if levels > 64 {
            let message = "SHK-T002]: cyclic or deeply nested type alias";
            assert!(stderr.contains(message), "{reversed}: {stderr}");
        }
    }
}

/// Without Stage 2 the effect of a dependency may still be a group.
#[test]
fn stage0_metadata_keeps_what_it_cannot_explain() {
    if cfg!(shiki_embedded_stage2) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    package(
        &dir.join("dep"),
        "dep",
        "",
        &[
            (
                "lib.shiki",
                "pub import inner.{Say}\npub effect Ask() -> Int\n",
            ),
            ("inner.shiki", "module inner\npub effect Say()\n"),
        ],
    );
    let user = dir.join("user");
    package(
        &user,
        "user",
        "dep = { path = \"../dep\" }\n",
        &[
            (
                "lib.shiki",
                "import dep\nimport near\npub trait Job {\n  fn run(self: Self) effects { Clock } {}\n}\npub fn f() effects { dep.Ask, dep.Say, near.Own, Console } {}\npub fn g() effects { dep.Net, dep.Gone, near.Lost } {}\n",
            ),
            ("near.shiki", "module near\npub effect Own()\n"),
            // The dependency wins over this module, as in the compiler.
            (
                "dep.shiki",
                "module dep\npub effect Net()\npub effect Gone()\n",
            ),
        ],
    );
    let app = dir.join("app");
    package(
        &app,
        "app",
        "user = { path = \"../user\" }\n",
        &[("main.shiki", "fn main() {}\n")],
    );
    let expected = json!([
        "Clock",
        "Console",
        "unexpanded dep::Gone",
        "unexpanded dep::Net",
        "unexpanded near::Lost"
    ]);
    assert_eq!(locked_effects(&app, None, "user"), expected);
    let declared = declared_in_sbom(&app, None);
    assert!(
        declared.iter().any(|d| d.contains("unexpanded dep::Net")),
        "{declared:?}"
    );
    let fresh = dir.join("fresh");
    package(&fresh, "fresh", "", &[("main.shiki", "fn main() {}\n")]);
    let text = succeeds(&fresh, None, &["add", "user", "--path", "../user"]);
    assert!(text.contains("unexpanded dep::Net"), "{text}");
}

/// The members of an exported group are a part of the module's interface.
#[test]
fn a_changed_group_invalidates_the_modules_that_name_it() {
    let Some(stage) = stage2_bin() else { return };
    let stage = stage.as_deref();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = "import io\nfn say() effects { io.Out } { println(\"said\") }\nfn main() effects { Console } { say() }\n";
    fs::write(dir.join("main.shiki"), source).unwrap();
    let build = |members: &str| {
        let text = format!("module io\npub effect group Out = {{ {members} }}\n");
        fs::write(dir.join("io.shiki"), text).unwrap();
        let args = ["build", "main.shiki", "--target", "native", "-o", "app"];
        run(dir, stage, &args)
    };
    for _ in 0..2 {
        assert!(build("Console").status.success());
    }
    for (members, message) in [("Clock", "Console effect"), ("Console, Clock", "Clock")] {
        let out = build(members);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains(message),
            "{members}: {stderr}"
        );
    }
    assert!(build("Console").status.success());
}

#[test]
fn stage0_only_builds_name_the_missing_stage2() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (source, reason) in [
        (
            "effect group Io = { Console }\nfn main() {}\n",
            "effect group declaration",
        ),
        (
            "effect Ask[T]() -> T\nfn main() {}\n",
            "generic effect declaration",
        ),
        (
            "effect Log { fn say(s: String) }\nfn main() {}\n",
            "effect block with one operation",
        ),
        (
            "effect Log { fn say(s: String)\nfn flush() }\nfn main() {}\n",
            "effect with several operations",
        ),
        (
            "import lib.{Store}\nfn f() effects { Store[Int] } {}\nfn main() {}\n",
            "generic effect",
        ),
        (
            "import lib.{Log}\nfn f(b: fn() -> Int) -> Int { Log.handle(b, { say: fn(s: String) { () } }) }\nfn main() {}\n",
            "effect group handler",
        ),
    ] {
        fs::write(dir.join("main.shiki"), source).unwrap();
        fs::write(
            dir.join("lib.shiki"),
            format!("module lib\npub {STORE}pub effect Log {{ fn say(s: String) }}\n"),
        )
        .unwrap();
        for command in ["check", "run", "build"] {
            let mut cmd = shiki_cmd(dir, None);
            cmd.env("SHIKI_FRONTEND", "stage0")
                .args([command, "main.shiki"]);
            let out = cmd.output().unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{command}: {source}");
            assert!(
                stderr.contains("SHK-B002")
                    && stderr.contains(reason)
                    && stderr.contains("distributed Shiki CLI"),
                "{command}: {source}: {stderr}"
            );
        }
    }
    // Stage 0 still runs an effect with one operation.
    fs::write(
        dir.join("main.shiki"),
        "effect Ask(n: Int) -> Int\nfn main() effects { Console } {\n  println(Ask.handle(fn() effects { Ask } { Ask(1) }, fn(n: Int) { n + 1 }))\n}\n",
    )
    .unwrap();
    let mut cmd = shiki_cmd(dir, None);
    cmd.env("SHIKI_FRONTEND", "stage0")
        .args(["run", "main.shiki"]);
    let out = cmd.output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "2\n",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The programs in the guides need Stage 2, so `guide_examples` leaves them.
#[test]
fn guide_programs_run() {
    let Some(stage) = stage2_bin() else { return };
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for guide in ["guide/effects.md", "en/guide/effects.md"] {
        let text = fs::read_to_string(docs.join(guide)).unwrap();
        let block = |after: &str, open: &str| {
            let at = text.find(after).unwrap() + after.len();
            let rest = &text[at..];
            let start = rest.find(open).unwrap() + open.len();
            let start = start + rest[start..].find('\n').unwrap() + 1;
            let end = start + rest[start..].find("```").unwrap();
            (at + end + 3, rest[start..end].to_owned())
        };
        let (after, program) = block("", "```text title=\"store.shiki\"");
        let rest = &text[after..];
        let output = rest.split("```").nth(1).unwrap();
        let output = output.split_once('\n').unwrap().1;
        fs::write(dir.join("main.shiki"), &program).unwrap();
        assert_eq!(
            succeeds(dir, stage.as_deref(), &["run", "main.shiki"]),
            output,
            "{guide}"
        );
        let alias = &text[text.find("effect group").unwrap()..];
        let alias = &alias[alias.find("```text\n").unwrap() + 8..];
        let alias = &alias[..alias.find("```").unwrap()];
        fs::write(dir.join("main.shiki"), program + alias).unwrap();
        succeeds(dir, stage.as_deref(), &["check", "main.shiki"]);
    }
}
