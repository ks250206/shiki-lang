//! ADR 0411. Exercise the same dynamic calls in native executables and
//! standalone WASI components. The HTTP router lives in wasi_http_sockets.
#![cfg(not(target_family = "wasm"))]
use std::{fs, path::Path, process::Command};

fn compiler(dir: &Path) -> Option<Command> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env_remove("SHIKI_FRONTEND");
    if !cfg!(shiki_embedded_stage2) {
        let stage = std::env::var_os("SHIKI_TEST_STAGE2")
            .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))?;
        cmd.env("SHIKI_STAGE2_BIN", fs::canonicalize(stage).unwrap());
    }
    Some(cmd)
}

fn output(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{cmd:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn parity(source: &str, expected: &str, interpret: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let Some(mut cmd) = compiler(dir) else { return };
    fs::write(dir.join("main.shiki"), source).unwrap();
    if interpret {
        assert_eq!(
            output(cmd.args(["run", "main.shiki", "--frontend", "stage0"])),
            expected
        );
    }
    for (target, artifact) in [("native", "guest.exe"), ("wasip2", "guest.wasm")] {
        if target == "wasip2" && Command::new("wasmtime").arg("--version").output().is_err() {
            assert!(
                std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
                "missing Wasmtime"
            );
            continue;
        }
        let mut build = compiler(dir).unwrap();
        build.args(["build", "main.shiki", "--target", target, "-o", artifact]);
        if target == "native" {
            build.args(["--pipeline", "core"]);
        }
        output(&mut build);
        let mut run = if target == "native" {
            Command::new(dir.join(artifact))
        } else {
            let mut cmd = Command::new("wasmtime");
            cmd.args(["run", artifact]);
            cmd
        };
        assert_eq!(output(run.current_dir(dir)), expected, "{target}");
    }
}

#[test]
fn immediate() {
    parity(
        r#"trait Handler {
  async fn handle(self: Self, n: Int) -> Int effects { Async }
}
struct Echo {}
impl Handler for Echo {
  async fn handle(self: Self, n: Int) -> Int effects { Async } { n }
}
async fn dispatch(h: dyn Handler + Send + Sync) -> Int effects { Async } {
  await h.handle(42)
}
async fn main() effects { Async, Console } {
  println(await dispatch(Echo {}))
}
"#,
        "42\n",
        true,
    );
}

#[test]
fn mixed_frames_in_array_and_struct() {
    parity(
        r#"trait Handler {
  async fn handle(self: Self, n: Int) -> Int effects { Async, Clock, Console }
}
struct Echo {}
struct Add { n: Int }
struct Scale { n: Int }
struct Router { handlers: Array[dyn Handler + Send + Sync], last: dyn Handler + Send + Sync }
async fn later(n: Int) -> Int effects { Async, Clock } {
  let _ = await Task.sleep(2)
  n
}
impl Handler for Echo {
  async fn handle(self: Self, n: Int) -> Int effects { Async, Clock, Console } { n }
}
impl Handler for Add {
  async fn handle(self: Self, n: Int) -> Int effects { Async, Clock, Console } {
    defer { println("drop add") }
    let x = await later(n)
    self.n + await later(x)
  }
}
impl Handler for Scale {
  async fn handle(self: Self, n: Int) -> Int effects { Async, Clock, Console } {
    defer { println("drop scale") }
    let x = n * self.n
    await later(x)
  }
}
async fn route(r: Router) -> Int effects { Async, Clock, Console } {
  let first = await r.handlers[0].handle(20)
  let second = await r.handlers[1].handle(first)
  await r.last.handle(second)
}
async fn main() effects { Async, Clock, Console } {
  let handlers: Array[dyn Handler + Send + Sync] = [Echo {}, Add { n: 1 }]
  println(await route(Router { handlers, last: Scale { n: 2 } }))
}
"#,
        "drop add\ndrop scale\n42\n",
        true,
    );
}

#[test]
fn closed_generic_slot() {
    parity(
        r#"trait Handler[T] { async fn apply(self: Self, n: T) -> T effects { Async, Clock } }
trait Sub[T]: Handler[T] {}
struct Echo {}
impl Handler[Int] for Echo {
  async fn apply(self: Self, n: Int) -> Int effects { Async, Clock } {
    let _ = await Task.sleep(1)
    n
  }
}
impl Sub[Int] for Echo {}
fn up[H: Handler[Int]](h: H) -> dyn Handler[Int] { h }
async fn main() effects { Async, Clock, Console } {
  let h: dyn Sub[Int] + Send + Sync = Echo {}
  println(await up(h).apply(42))
}
"#,
        "42\n",
        false,
    );
}

const HANDLER: &str = r#"trait Handler {
  async fn handle(self: Self, n: Int) -> Int effects { Async, Clock }
}
struct Echo {}
impl Handler for Echo {
  async fn handle(self: Self, n: Int) -> Int effects { Async, Clock } {
    let _ = await Task.sleep(3)
    n
  }
}
"#;

#[test]
fn cancel_nested_child_before_parent() {
    parity(
        r#"trait Handler {
  async fn wait(self: Self) -> Int effects { Async, Clock, Console }
}
struct Slow {}
struct Outer { child: dyn Handler + Send + Sync }
impl Handler for Slow {
  async fn wait(self: Self) -> Int effects { Async, Clock, Console } {
    defer { println("inner") }
    let _ = await Task.sleep(5000)
    println("unexpected")
    1
  }
}
impl Handler for Outer {
  async fn wait(self: Self) -> Int effects { Async, Clock, Console } {
    defer { println("outer") }
    await self.child.wait()
  }
}
async fn main() effects { Async, Clock, Console } {
  let h: dyn Handler + Send + Sync = Outer { child: Slow {} }
  let _ = await Task.timeout(100, h.wait())
  println("finished")
}
"#,
        "inner\nouter\nfinished\n",
        false,
    );
}

#[test]
fn captured_handler_in_async_closure() {
    parity(
        &[
            HANDLER,
            r#"async fn main() effects { Async, Clock, Console } {
  let h: dyn Handler + Send + Sync = Echo {}
  let callback = async fn(n: Int) -> Int effects { Async, Clock } { await h.handle(n) }
  println(await callback(42))
}
"#,
        ]
        .concat(),
        "42\n",
        false,
    );
}

#[test]
fn recursive_middleware() {
    parity(
        &[
            HANDLER,
            r#"struct Prefix { next: dyn Handler + Send + Sync }
impl Handler for Prefix {
  async fn handle(self: Self, n: Int) -> Int effects { Async, Clock } {
    1 + await self.next.handle(n)
  }
}
async fn main() effects { Async, Clock, Console } {
  let h: dyn Handler + Send + Sync = Prefix { next: Prefix { next: Echo {} } }
  println(await h.handle(40))
}
"#,
        ]
        .concat(),
        "42\n",
        false,
    );
}

#[test]
fn select_and_all_with_dynamic_calls() {
    parity(
        &[
            HANDLER,
            r#"async fn main() effects { Async, Clock, Console } {
  let h: dyn Handler + Send + Sync = Echo {}
  let selected = await Task.select(h.handle(42), h.handle(42))
  println(selected.1)
  println(await Task.all([3, 4, 5], 2, fn(n) { h.handle(n) }))
}
"#,
        ]
        .concat(),
        "42\n[3, 4, 5]\n",
        false,
    );
}

#[test]
fn only_immediate_implementation_is_boxed() {
    parity(
        &[
            HANDLER,
            r#"struct Immediate {}
impl Handler for Immediate {
  async fn handle(self: Self, n: Int) -> Int effects { Async } { n }
}
async fn main() effects { Async, Clock, Console } {
  let h: dyn Handler + Send + Sync = Immediate {}
  println(await h.handle(42))
}
"#,
        ]
        .concat(),
        "42\n",
        false,
    );
}

#[test]
fn static_traits_do_not_require_dynamic_signatures() {
    let traits = r#"struct S {}
trait Source {
  type Item
  async fn next(self: Self) -> Self.Item effects { Async, Clock }
}
impl Source for S {
  type Item = Int
  async fn next(self: Self) -> Int effects { Async, Clock } {
    let _ = await Task.sleep(1)
    42
  }
}
trait Generic { async fn get[T](self: Self, x: T) -> T effects { Async, Clock } }
impl Generic for S {
  async fn get[T](self: Self, x: T) -> T effects { Async, Clock } {
    let _ = await Task.sleep(1)
    x
  }
}
trait Open {
  async fn call(self: Self, f: fn() -> Int effects { | e }) -> Int effects { Async, Clock | e }
}
impl Open for S {
  async fn call(self: Self, f: fn() -> Int effects { | e }) -> Int effects { Async, Clock | e } {
    let _ = await Task.sleep(1)
    f()
  }
}
trait Unused { async fn ask(self: Self) -> Int effects { Async, Clock, LLM } }
impl Unused for S {
  async fn ask(self: Self) -> Int effects { Async, Clock, LLM } {
    let _ = await Task.sleep(1)
    1
  }
}
"#;
    let direct = "async fn main() effects { Console, Async, Clock } { println(await S {}.next()) }";
    parity(&[traits, direct].concat(), "42\n", false);

    // Slots reserved by unused declarations must not shift a later live frame.
    let dynamic = r#"async fn main() effects { Console, Async, Clock } {
  let h: dyn Handler + Send + Sync = Echo {}
  let value = await S {}.next()
  println(await h.handle(value))
}
"#;
    parity(&[traits, HANDLER, dynamic].concat(), "42\n", false);
}

#[test]
fn suspending_dynamic_cleanup_is_rejected_before_verification() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let Some(_) = compiler(dir) else { return };
    let body = r#"async fn main() -> Result[Unit, String] effects { Async, Clock, Console } {
  let h: dyn Handler + Send + Sync = Echo {}
  defer { println(await h.handle(1)) }
  Ok(())
}
"#;
    for cleanup in ["defer", "errdefer"] {
        let source = [HANDLER, &body.replace("defer", cleanup)].concat();
        fs::write(dir.join("main.shiki"), source).unwrap();
        for target in ["native", "wasip2"] {
            let out = compiler(dir)
                .unwrap()
                .args(["build", "main.shiki", "--target", target])
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success()
                    && err.contains("SHK-B001")
                    && err.contains("await in a cleanup")
                    && !err.contains("SHK-B006"),
                "{target} {cleanup}: {err}"
            );
        }
    }
}

#[test]
fn dynamic_calls_preserve_effects_and_marker_requirements() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let Some(_) = compiler(dir) else { return };
    let local = r#"trait Handler { async fn handle(self: Self) -> Int effects { Async } }
struct Local { c: Cell[Int] }
impl Handler for Local { async fn handle(self: Self) -> Int effects { Async } { 1 } }
fn main() effects { State } { let h: dyn Handler + Sync = Local { c: Cell.new(0) } }
"#;
    let missing = r#"trait Handler { async fn handle(self: Self) -> Int effects { Async, Console } }
async fn dispatch(h: dyn Handler + Send + Sync) -> Int effects { Async } { await h.handle() }
fn main() {}
"#;
    for (source, code, detail) in [
        (local.to_owned(), "SHK-T007", "does not implement Sync"),
        (
            local.replace("+ Sync", "+ Send"),
            "SHK-T007",
            "does not implement Send",
        ),
        (missing.to_owned(), "SHK-E001", "Console"),
        (
            local
                .replace(
                    "effects { Async } { 1 }",
                    "effects { Async, Console } { 1 }",
                )
                .replace(" + Sync", ""),
            "SHK-T007",
            "trait does not declare",
        ),
    ] {
        fs::write(dir.join("main.shiki"), source).unwrap();
        for target in ["native", "wasip2"] {
            let out = compiler(dir)
                .unwrap()
                .args(["build", "main.shiki", "--target", target])
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && err.contains(code) && err.contains(detail),
                "{target}: {err}"
            );
        }
    }
}
