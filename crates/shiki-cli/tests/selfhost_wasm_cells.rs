//! ADR 0148, ADR 0269, ADR 0367, Issue #640. `Cell`, the effect `State` and
//! the cleanups of `defer` and `errdefer` on `wasm-gc`, `wasm` (WASI 0.1) and
//! `wasip2`. Every program also runs on the interpreter and on Native, so the
//! expected text is what all five print.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost_link/capture.rs"]
mod capture;
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Interpreter,
    Native,
    WasmGc,
    Wasi1,
    Wasi2,
}
use Target::*;

const ALL: [Target; 5] = [Interpreter, Native, WasmGc, Wasi1, Wasi2];
const WASM: [Target; 3] = [WasmGc, Wasi1, Wasi2];

/// The self-built compiler. It never hands a program to Stage 0.
fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let stage = dir.path().join("stage/compiler.exe");
            if std::env::var_os("SHIKI_TEST_STAGE2").is_some() {
                capture::stage2_or_capture(Path::new(""), &stage);
            } else {
                fs::create_dir(stage.parent().unwrap()).unwrap();
                stage1::build(&stage);
            }
            (dir, stage)
        })
        .1
}

fn wasmtime() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| {
        let found = Command::new("wasmtime").arg("--version").output().is_ok();
        assert!(
            found || std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "missing Wasmtime"
        );
        if !found {
            eprintln!("Wasmtime unavailable");
        }
        found
    })
}

fn build(target: Target, dir: &Path) -> Output {
    let (name, out) = match target {
        Interpreter => unreachable!(),
        Native => ("native", "app.exe"),
        WasmGc => ("wasm-gc", "gc.wasm"),
        Wasi1 => ("wasm", "wasi1.wasm"),
        Wasi2 => ("wasip2", "wasi2.wasm"),
    };
    Command::new(compiler())
        .current_dir(dir)
        .args(["build", "main.shiki", "--target", name, "-o", out])
        .output()
        .unwrap()
}

/// `limit` bounds the heap of the garbage collector of a Wasm guest in MiB:
/// the old space of V8, or each memory of Wasmtime, which keeps that heap in
/// one.
fn execute(target: Target, dir: &Path, limit: Option<u32>) -> Output {
    command(target, dir, limit, false).output().unwrap()
}

/// `json` asks a Wasm guest for its diagnostic with the span in bytes.
fn command(target: Target, dir: &Path, limit: Option<u32>, json: bool) -> Command {
    let mut command = match target {
        Interpreter => {
            let mut c = Command::new(env!("CARGO_BIN_EXE_shiki"));
            c.env("SHIKI_FRONTEND", "stage0")
                .env_remove("SHIKI_STAGE2_BIN")
                .env_remove("SHIKI_TEST_EMITTER")
                .args(["run", "main.shiki"]);
            c
        }
        Native => Command::new(dir.join("app.exe")),
        WasmGc => {
            let host = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src/backend/wasmgc/host.mjs")
                .canonicalize()
                .unwrap();
            let script = r#"
                import { readFileSync } from "node:fs"
                import { pathToFileURL } from "node:url"
                const { run } = await import(pathToFileURL(process.argv[1]).href)
                const result = await run(readFileSync("gc.wasm"), {
                    jsStringBuiltins: "off",
                    stdout: s => process.stdout.write(s),
                    stderr: s => process.stderr.write(s),
                })
                if (!result.ok) {
                    const [, , startByte, endByte, code, message] = result.trap[0]
                    process.stderr.write(process.argv[2] === "json"
                        ? JSON.stringify({ code, message, span: { startByte, endByte } })
                        : "error[" + code + "]: " + message)
                    process.exitCode = 1
                }
            "#;
            let mut c = Command::new("node");
            if let Some(mb) = limit {
                c.arg(format!("--max-old-space-size={mb}"));
            }
            c.args(["--input-type=module", "-e", script]).arg(host);
            if json {
                c.arg("json");
            }
            c
        }
        Wasi1 | Wasi2 => {
            let mut c = Command::new("wasmtime");
            c.args(["run", "-W", "gc=y,function-references=y,exceptions=y"]);
            if let Some(mb) = limit {
                c.args(["-W", &format!("max-memory-size={}", mb << 20)]);
            }
            if json {
                c.args(["--env", "SHIKI_DIAGNOSTIC_FORMAT=json"]);
            }
            c.arg(if target == Wasi1 {
                "wasi1.wasm"
            } else {
                "wasi2.wasm"
            });
            c
        }
    };
    command.current_dir(dir);
    command
}

/// Run `source` on every target at once.
fn on(targets: &[Target], source: &str, check: impl Fn(Target, &Path) + Sync) {
    compiler();
    let targets = targets
        .iter()
        .filter(|t| !matches!(t, Wasi1 | Wasi2) || wasmtime());
    std::thread::scope(|scope| {
        for &target in targets {
            let check = &check;
            scope.spawn(move || {
                let dir = tempfile::tempdir().unwrap();
                fs::write(dir.path().join("main.shiki"), source).unwrap();
                if target != Interpreter {
                    let built = build(target, dir.path());
                    assert!(built.status.success(), "{target:?}: {built:?}");
                }
                check(target, dir.path());
            });
        }
    });
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn prints(targets: &[Target], source: &str, expected: &str) {
    // Git may check the fixtures out with CRLF.
    let expected = expected.replace("\r\n", "\n");
    on(targets, source, |target, dir| {
        let out = execute(target, dir, None);
        assert_eq!(text(&out.stdout), expected, "{target:?}: {out:?}");
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "{target:?}: {out:?}"
        );
    });
}

/// The program prints `expected` and then fails with `error`.
fn traps(source: &str, expected: &str, error: &str) {
    on(&ALL, source, |target, dir| {
        let out = execute(target, dir, None);
        assert_eq!(text(&out.stdout), expected, "{target:?}: {out:?}");
        assert!(
            !out.status.success() && text(&out.stderr).contains(error),
            "{target:?}: {out:?}"
        );
    });
}

macro_rules! program {
    ($name:literal) => {
        (
            include_str!(concat!("fixtures/wasm_cells/", $name, ".shiki")),
            include_str!(concat!("fixtures/wasm_cells/", $name, ".stdout")),
        )
    };
}

#[test]
fn every_copy_of_a_cell_is_the_same_cell() {
    let (source, expected) = program!("identity");
    prints(&ALL, source, expected);
}

#[test]
fn a_failed_writer_stores_nothing_or_one_value() {
    let (source, expected) = program!("failure");
    prints(&ALL, source, expected);
}

#[test]
fn cleanups_run_once_in_reverse_order_on_every_exit() {
    let (source, expected) = program!("cleanup");
    prints(&ALL, source, expected);
}

#[test]
fn a_trap_in_update_empties_the_cell_and_runs_each_cleanup_once() {
    // ADR 0148: the callback owns the value, so its trap leaves the cell empty.
    // Reading it is a second trap, which ends that cleanup alone and does not
    // replace the first one. A `set` fills the cell again.
    traps(
        r#"fn main() effects { Console, State } {
  let c = Cell.new([5])
  let same = c
  defer { println("last") }
  defer { println(same.get()) }
  defer {
    c.set([7])
    println("reset")
  }
  defer {
    println("read")
    println(c.get())
    println("unreachable")
  }
  defer {
    println("replace")
    println(c.replace([1]))
    println("unreachable")
  }
  errdefer { println("err") }
  c.update(fn(xs: Array[Int]) { xs.push(1 / (xs[0] - 5)) })
  println("unreachable")
}"#,
        "err\nreplace\nread\nreset\n[7]\nlast\n",
        "error[SHK-R002]",
    );
    // An update that completed stays visible after a later one fails.
    traps(
        r#"fn main() effects { Console, State } {
  let c = Cell.new(0)
  let xs = [1]
  {
    defer { c.update(fn(n: Int) { n + 1 }) }
    c.update(fn(n: Int) { xs[n] })
  }
  println(c.get())
  c.update(fn(n: Int) { xs[n] })
}"#,
        "2\n",
        "error[SHK-R007]",
    );
}

#[test]
fn a_trap_runs_the_cleanups_of_every_open_frame_once() {
    // From the callee outwards, through a loop and a closure.
    traps(
        r#"fn risky(n: Int) -> Int effects { Console } {
  defer { println("callee") }
  errdefer { println("callee err") }
  100 / n
}
fn main() effects { Console, State } {
  let count = Cell.new(0)
  defer { println(count.get()) }
  for i in 0..<9 {
    defer { count.update(fn(n: Int) { n + 1 }) }
    errdefer { println("loop err") }
    let f = fn(n: Int) effects { Console } {
      defer { println("closure") }
      println(risky(n))
    }
    f(1 - i)
  }
}"#,
        "callee\n100\nclosure\ncallee err\ncallee\nclosure\nloop err\n2\n",
        "error[SHK-R002]",
    );
    // A cleanup that fails on a normal exit does not stop the ones below it.
    traps(
        r#"fn work(zero: Int) -> Int effects { Console } {
  defer { println("a") }
  errdefer { println("err") }
  defer { println(1 / zero) }
  defer { println("b") }
  7
}
fn main() effects { Console } {
  defer { println("main") }
  println(work(0))
}"#,
        "b\nerr\na\nmain\n",
        "error[SHK-R002]",
    );
    // `main` returns the error after its cleanups.
    traps(
        r#"fn fail() -> Result[Int, String] { Err("no") }
fn main() -> Result[Unit, String] effects { Console, State } {
  let c = Cell.new(1)
  defer { println(c.get()) }
  errdefer { c.set(2) }
  c.set(fail()?)
  Ok(())
}"#,
        "2\n",
        "error[SHK-R011]",
    );
}

#[test]
fn a_nested_cleanup_reads_the_cell_of_its_own_copy() {
    // Each exit lowers the outer cleanup again, so `c` has one definition per
    // exit. The handler of the inner cleanup must not be shared between them.
    prints(
        &ALL,
        r#"fn work(stop: Bool) effects { Console, State } {
  defer {
    let c = Cell.new(1)
    defer { println(c.get()) }
    c.set(2)
  }
  if stop { return }
}
fn main() effects { Console, State } {
  work(true)
  work(false)
}"#,
        "2\n2\n",
    );
    // The same for a plain value, whose handler runs on the last call.
    traps(
        r#"fn work(stop: Bool, zero: Int) effects { Console } {
  defer {
    let xs = [zero, 7]
    defer { println(xs) }
    println(6 / xs[0])
  }
  if stop { return }
}
fn main() effects { Console } {
  work(true, 1)
  work(false, 2)
  work(false, 0)
}"#,
        "6\n[1, 7]\n3\n[2, 7]\n[0, 7]\n",
        "error[SHK-R002]",
    );
    let (source, expected) = program!("nested");
    traps(source, expected, "error[SHK-R002]");
}

#[test]
fn a_failed_cleanup_does_not_replace_the_first_trap() {
    let source = r#"fn main() effects { State } {
  let c = Cell.new(1)
  defer { assert 3 == 4 }
  c.update(fn(n: Int) {
    assert n == 2
    n
  })
}"#;
    let message = "assertion failed: left == right; left: 1, right: 2";
    traps(source, "", &format!("error[SHK-R003]: {message}"));
    let start = source.find("n == 2").unwrap();
    on(&WASM, source, |target, dir| {
        let out = command(target, dir, None, true).output().unwrap();
        let trap: serde_json::Value = serde_json::from_slice(&out.stderr)
            .unwrap_or_else(|e| panic!("{target:?}: {e}: {out:?}"));
        assert_eq!(
            (
                &trap["code"],
                &trap["message"],
                &trap["span"]["startByte"],
                &trap["span"]["endByte"]
            ),
            (
                &"SHK-R003".into(),
                &message.into(),
                &start.into(),
                &(start + "n == 2".len()).into()
            ),
            "{target:?}"
        );
    });
    // A message that is computed later does not replace the operands of an
    // index either.
    traps(
        r#"fn main() effects { Console, State } {
  let xs = [1, 2]
  let c = Cell.new(7)
  defer { println("end") }
  defer { assert c.get() == 9 }
  println(xs[c.get()])
}"#,
        "end\n",
        "error[SHK-R007]: index 7 out of bounds for length 2",
    );
}

#[test]
fn a_cell_holds_a_type_with_variants_that_are_never_built() {
    // `Detail` occurs only in the declaration of `Packet`.
    prints(
        &ALL,
        r#"struct Detail { n: Int }
enum Packet { Empty, Full(Detail) }
fn main() effects { Console, State } {
  let c = Cell.new(Packet.Empty)
  println(c.get())
}"#,
        "Empty\n",
    );
    // Through a generic record, an array, an option and the type itself.
    prints(
        &ALL,
        r#"struct Leaf { n: Int, tags: Array[String] }
struct Mid[T] { value: Option[T], leaf: Leaf }
enum Tree { Nil, One(Mid[Int]), Two(Leaf, Array[(Int, Leaf)]), Rec(Array[Tree]) }
struct Holder { tree: Tree, spare: Option[(Int, Leaf)] }
fn main() effects { Console, State } {
  let c = Cell.new(Tree.Nil)
  c.set(Tree.Rec([Tree.Nil, c.get()]))
  println(c.get())
  println(Cell.new(Holder { tree: c.get(), spare: None }).get())
}"#,
        "Rec([Nil, Nil])\nHolder { spare: None, tree: Rec([Nil, Nil]) }\n",
    );
}

#[test]
fn an_async_wasi_program_uses_cells() {
    // `await` completes in order on WASI, so a cleanup sees its own frame.
    prints(
        &[Interpreter, Wasi1, Wasi2],
        r#"struct Counter { next: fn() -> Int effects { State } }
async fn step(c: Cell[Int], fail: Bool) -> Result[Int, String] effects { Async, State } {
  defer { c.update(fn(n: Int) { n * 2 }) }
  errdefer { c.set(c.get() + 1) }
  if fail { return Err("no") }
  Ok(c.get())
}
async fn main() -> Result[Unit, String] effects { Async, State, Console } {
  let cell = Cell.new(20)
  let next = fn() effects { State } {
    cell.set(cell.get() + 1)
    cell.get()
  }
  let counter = Counter { next }
  println((counter.next)())
  println((await step(cell, false), cell.get()))
  println((await step(cell, true), cell.get()))
  Ok(())
}"#,
        "21\n(Ok(21), 42)\n(Err(\"no\"), 86)\n",
    );
}

#[test]
fn cells_keep_their_static_restrictions() {
    // The callback of `update` is pure, so it cannot reach any cell, and a
    // cell holds data only, so no cycle can form.
    for (body, code) in [
        ("c.update(fn(n: Int) { n + c.get() })", "SHK-E001"),
        ("c.update(fn(n: Int) { c.set(1)\n n })", "SHK-E001"),
        ("let d = Cell.new(c)", "SHK-T007"),
        ("let d = Cell.new(fn(n: Int) { n })", "SHK-T007"),
        ("println(c == c)", "SHK-T001"),
    ] {
        let source = format!(
            "fn main() effects {{ Console, State }} {{\n  let c = Cell.new(1)\n  {body}\n}}"
        );
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.shiki"), &source).unwrap();
        for target in WASM {
            let out = build(target, dir.path());
            assert!(
                !out.status.success() && text(&out.stderr).contains(code),
                "{target:?} {body}: {out:?}"
            );
        }
    }
}

/// 10,000 rounds with an array of 8 KB each, which is 80 MB in total.
fn rounds(keep: &str) -> String {
    format!(
        r#"struct Block {{ id: Int, data: Array[F64] }}
fn main() effects {{ Console, State }} {{
  let total = Cell.new(0)
  let last: Cell[Array[F64]] = Cell.new([])
  let mut kept: Array[Array[F64]] = []
  for i in 0..<10000 {{
    let c = Cell.new(Block {{ id: i, data: Array.filled(1000, 0.5) }})
    let same = c
    defer {{ total.set(total.get() + same.get().id) }}
    c.update(fn(b: Block) {{ Block {{ id: b.id + 1, ..b }} }})
    let old = last.replace(same.get().data)
    {keep}
  }}
  println((total.get(), last.get().len(), kept.len()))
}}"#
    )
}

#[test]
fn a_loop_of_cells_runs_in_bounded_memory() {
    on(&WASM, &rounds(""), |target, dir| {
        let out = execute(target, dir, Some(32));
        assert_eq!(
            text(&out.stdout),
            "(50005000, 1000, 0)\n",
            "{target:?}: {out:?}"
        );
        assert!(out.status.success(), "{target:?}: {out:?}");
    });
    // The limit is what stops a program that keeps the arrays: it completes
    // under 1 GiB, and under 32 MiB the engine reports that its heap is full.
    // That heap is the old space of V8, and in Wasmtime the linear memory
    // that holds the objects of the garbage collector.
    on(&WASM, &rounds("kept = kept.push(old)"), |target, dir| {
        let out = execute(target, dir, Some(1024));
        assert_eq!(
            text(&out.stdout),
            "(50005000, 1000, 10000)\n",
            "{target:?}: {out:?}"
        );
        let out = execute(target, dir, Some(32));
        let full = if target == WasmGc {
            "JavaScript heap out of memory"
        } else {
            "GC heap out of memory"
        };
        assert!(
            !out.status.success() && out.stdout.is_empty() && text(&out.stderr).contains(full),
            "{target:?}: {out:?}"
        );
    });
}
