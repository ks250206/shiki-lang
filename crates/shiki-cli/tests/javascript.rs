use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

#[path = "support/normalization.rs"]
mod normalization;

fn cli(dir: &Path, args: &[&str]) -> Output {
    // The reference interpreter must understand the same source (for
    // example a Codec-bound method) as the JS build under comparison.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    if std::env::var_os("SHIKI_STAGE2_BIN").is_none()
        && let Some(bin) = std::env::var_os("SHIKI_TEST_JS_STAGE2")
    {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd.current_dir(dir).args(args).output().unwrap()
}

fn success(out: Output) -> String {
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn node(dir: &Path, source: &str) -> String {
    success(
        Command::new("node")
            .current_dir(dir)
            .args(["--enable-source-maps", "--input-type=module", "-e", source])
            .output()
            .unwrap(),
    )
}

fn package(dir: &Path) -> Value {
    let fixture = include_str!("../../../examples/javascript/readings.shiki");
    fs::write(dir.join("readings.shiki"), fixture).unwrap();
    let json = success(cli(
        dir,
        &[
            "build",
            "readings.shiki",
            "--target",
            "js",
            "--bindings",
            "typescript",
            "-o",
            "readings",
            "--format=json",
        ],
    ));
    serde_json::from_str(&json).unwrap()
}

#[test]
fn core_tuple_and_quantity_order_signed_zeros() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("zeros.shiki"),
        r#"fn main() effects { Console } {
  let a = Quantity[F64, Meter](-0.0)
  let b = Quantity[F64, Meter](0.0)
  println(((a, 1) < (b, 1), (a, 2) < (b, 1), a < b))
  println(((-0.0, 1) < (0.0, 1), a < b, a >= b))
  let n = Quantity[F64, Meter](0.0 / 0.0)
  println((n <= n, n > a, (n, 1) < (b, 1)))
}
"#,
    )
    .unwrap();
    let expected = success(cli(dir, &["run", "--target", "interpreter", "zeros.shiki"]));
    assert_eq!(
        expected,
        "(false, false, false)\n(false, false, true)\n(false, false, false)\n"
    );
    for pipeline in ["auto", "core"] {
        let js = cli(
            dir,
            &[
                "run",
                "--target",
                "js",
                "--pipeline",
                pipeline,
                "zeros.shiki",
            ],
        );
        assert_eq!(success(js), expected, "{pipeline}");
    }
}

#[test]
fn stage0_collection_half_float_display() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("main.shiki"),
        r#"fn main() effects { Console } {
  let h = 0.1.to_f16()
  let b = 0.2.to_bf16()
  let m: Map[String, F16] = Map.new().insert("h", h)
  let d: Deque[BF16] = Deque.new().push_back(b)
  let q: BinaryHeap[F16] = BinaryHeap.min().push(h)
  println(m)
  println(d)
  println(q)
  println(format("{}|{}|{}", m, d, q))
}
"#,
    )
    .unwrap();
    let out = cli(
        dir,
        &[
            "--frontend",
            "stage0",
            "run",
            "main.shiki",
            "--target",
            "js",
        ],
    );
    assert_eq!(
        success(out),
        "Map{\"h\": 0.1}\nDeque[0.2]\nBinaryHeap[0.1]\nMap{\"h\": 0.1}|Deque[0.2]|BinaryHeap[0.1]\n"
    );
}

#[test]
fn shadowed_bigint_keys_use_lexicographic_field_order() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::create_dir(dir.join("std")).unwrap();
    fs::write(
        dir.join("main.shiki"),
        r#"import std.exact
@derive(Eq, Hash)
struct K { n: exact.BigInt }
fn main() effects { Console } {
  let mut map: Map[K, String] = Map.new()
  for s in ["2", "10"] { map = map.insert(K { n: exact.make(s) }, s) }
  for (k, value) in map.entries() { println(value) }
  println(exact.dec())
}
"#,
    )
    .unwrap();
    let mut targets = vec!["interpreter", "js"];
    if cfg!(shiki_embedded_stage2)
        || std::env::var_os("SHIKI_STAGE2_BIN").is_some()
        || std::env::var_os("SHIKI_TEST_JS_STAGE2").is_some()
    {
        targets.extend(["native", "wasm-gc"]);
        if Command::new("wasmtime").arg("--version").output().is_ok() {
            targets.push("wasm");
        }
    }
    let expected = "10\n2\nDecimal { v: 7 }\n";
    for (fields, init) in [
        ("value: String", "value: s"),
        // Even a local record with the exact same layout and valid digits is structural.
        ("canonical: String", "canonical: s"),
        ("canonical: String, extra: Int", "canonical: s, extra: 0"),
        ("canonical: String", r#"canonical: "0" + s"#),
    ] {
        fs::write(
            dir.join("std/exact.shiki"),
            format!(
                "module std.exact\n@derive(Eq, Hash)\npub struct BigInt {{ {fields} }}\n\
                 pub fn make(s: String) -> BigInt {{ BigInt {{ {init} }} }}\n\
                 pub struct Decimal {{ v: Int }}\npub fn dec() -> Decimal {{ Decimal {{ v: 7 }} }}\n"
            ),
        )
        .unwrap();
        for &target in &targets {
            let args = ["run", "--target", target, "main.shiki"];
            if matches!(target, "interpreter" | "js") {
                let seed = [&["--frontend", "stage0"][..], &args].concat();
                assert_eq!(success(cli(dir, &seed)), expected, "{target}: {init}");
            }
            assert_eq!(success(cli(dir, &args)), expected, "{target}: {init}");
        }
    }
}

// BigInt record keys must agree with the interpreter, including their sort order.
#[test]
fn bigint_key_display_and_hash_use_written_fields() {
    let source = r#"import std.exact
@derive(Eq, Hash)
struct Order { a: Int, id: exact.BigInt }
fn main() effects { Console } {
  let o = Order { a: 1, id: exact.bigint("10").unwrap() }
  println(o.id * exact.bigint_from_int(3))
  println(o)
  println((o.hash(), Map.new().insert(o, "v").get(o)))
  let p = Order { id: exact.bigint_from_int(10), ..o }
  let Order { a, id } = p
  println((o == p, a, id, Map.new().insert(o, "v").get(p)))
  println("@bigint:id")
}
"#;
    for stage0 in [true, false] {
        let temp = tempdir().unwrap();
        let dir = temp.path();
        fs::write(dir.join("order.shiki"), source).unwrap();
        let run = |args: &[&str]| {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
            cmd.current_dir(dir).env_remove("SHIKI_FRONTEND");
            if stage0 {
                cmd.args(["--frontend", "stage0"])
                    .env_remove("SHIKI_STAGE2_BIN");
            } else if let Some(bin) = std::env::var_os("SHIKI_TEST_STAGE2") {
                cmd.env("SHIKI_STAGE2_BIN", fs::canonicalize(bin).unwrap());
            }
            success(cmd.args(args).output().unwrap())
        };
        let expected = run(&["run", "order.shiki"]);
        assert_eq!(
            expected,
            r#"30
Order { a: 1, id: 10 }
(-7400530698487643998, Some("v"))
(true, 1, 10, Some("v"))
@bigint:id
"#
        );
        assert_eq!(run(&["run", "--target", "js", "order.shiki"]), expected);
        run(&["build", "--target", "js", "order.shiki", "-o", "order.mjs"]);
        let script = dir.join("order.mjs");
        assert_eq!(
            success(Command::new("node").arg(script).output().unwrap()),
            expected
        );
    }
}

/// The Core JavaScript backend has one shape
/// function for each declaration. The instances of a polymorphically recursive
/// type have no end, and a Char keeps its quotes at every depth (ADR 0359).
#[test]
fn display_shapes_of_nested_instances() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let boxed = |value: &str| {
        (0..40).fold(value.to_owned(), |inner, _| {
            format!("Boxed {{ payload: {inner} }}")
        })
    };
    let (chars, strings) = (boxed("'x'"), boxed("\"x\""));
    let nest = "enum Nest[T] { End(T), Left(Nest[Array[T]]), Right(Nest[Option[T]]) }\n";
    let even = "enum Even[T] { Stop(T), ToOdd(Odd[Array[T]]) }
enum Odd[T] { Halt(T), ToEven(Even[(T, Char)]) }\n";
    let record = "struct Boxed[T] { payload: T }\n";
    let list = "enum List[T] { Nil, Cons(T, List[T]) }
fn show[T](x: T) -> Unit effects { Console } { println((x, Cons(x, Cons(x, Nil)))) }\n";
    for (items, markers, values) in [
        (nest, &["End"][..], vec!["End('x')"]),
        (
            nest,
            &["End"],
            vec![
                "Left(End(['x', 'y']))",
                "Right(Left(End([Some('x'), None])))",
                "Left(Right(End(Some([\"s\"]))))",
            ],
        ),
        (
            even,
            &["Stop", "Halt"],
            vec![
                "ToOdd(ToEven(ToOdd(Halt([(['q'], 'z')]))))",
                "ToOdd(ToEven(Stop(([\"q\"], 'z'))))",
            ],
        ),
        (record, &["payload"], vec![&chars, &strings]),
        (list, &["Cons"], vec!["Cons('a', Cons('b', Nil))"]),
    ] {
        let mut body: String = values.iter().map(|v| format!("  println({v})\n")).collect();
        let mut expected: String = values.iter().map(|v| format!("{v}\n")).collect();
        if items == list {
            for x in ["'g'", "\"g\"", "['g']"] {
                body += &format!("  show({x})\n");
                expected += &format!("({x}, Cons({x}, Cons({x}, Nil)))\n");
            }
        }
        let source = format!(
            "{items}fn main() effects {{ Console, State }} {{\n  let cell = Cell.new(0)\n{body}}}\n"
        );
        fs::write(dir.join("shapes.shiki"), &source).unwrap();
        let reference = success(cli(dir, &["run", "shapes.shiki"]));
        assert_eq!(reference, expected, "{source}");
        success(cli(
            dir,
            &[
                "build",
                "shapes.shiki",
                "--target",
                "js",
                "--pipeline",
                "core",
                "-o",
                "shapes.mjs",
            ],
        ));
        let js = fs::read_to_string(dir.join("shapes.mjs")).unwrap();
        // One lazy shape definition per declaration, independent of depth.
        // Other definitions belong to Cell, Option and tuples.
        for name in markers {
            let marker = format!("[\"{name}\"]:");
            let count = js
                .lines()
                .filter(|line| line.starts_with("function $debug") && line.contains(&marker))
                .count();
            assert_eq!(count, 1, "{name}: {source}");
        }
        let out = success(cli(dir, &["run", "shapes.shiki", "--target", "js"]));
        assert_eq!(out, expected, "{source}");
    }
}

/// Each value below shows another instance of `Nest`. A program keeps none of
/// their shapes: these filled a heap of 400 MB (ADR 0359).
#[test]
fn display_shapes_of_many_instances_are_not_kept() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let source = r#"enum Nest[T] { End(T), Left(Nest[Array[T]]), Right(Nest[Option[T]]) }
fn make[T](x: T, depth: Int, path: Int) -> Nest[T] {
  if depth == 0 { End(x) }
  else if path % 2 == 0 { Left(make([x], depth - 1, path / 2)) }
  else { Right(make(Some(x), depth - 1, path / 2)) }
}
fn main() effects { Console, State } {
  let size = Cell.new(0)
  let mut path = 0
  while path < 131072 {
    let text = make('x', 17, path).to_string()
    size.set(size.get() + text.len())
    if path % 10000 == 0 { println(text) }
    path += 1
  }
  println(size.get())
}
"#;
    fs::write(dir.join("paths.shiki"), source).unwrap();
    let expected = success(cli(dir, &["run", "paths.shiki"]));
    assert!(expected.contains("'x'"), "{expected}");
    success(cli(
        dir,
        &["build", "paths.shiki", "--target", "js", "-o", "paths.mjs"],
    ));
    let js = fs::read_to_string(dir.join("paths.mjs")).unwrap();
    assert!(
        js.contains("function $debug") && js.contains("get v()"),
        "{source}"
    );
    let out = Command::new("node")
        .current_dir(dir)
        .args(["--max-old-space-size=64", "paths.mjs"])
        .output()
        .unwrap();
    assert_eq!(success(out), expected);
}

/// ADR 0462: a branch that ends without a wait wins over all later ones.
#[test]
fn select_starts_its_branches_in_argument_order() {
    let dir = tempdir().unwrap();
    let source = include_str!("fixtures/native_async/select_order.shiki");
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    assert_eq!(
        success(cli(dir.path(), &["run", "main.shiki", "--target", "js"])),
        "[0, 0, 0, 0, 0, 40]\nbranch 0\n(0, 0)\n(0, 0)\n"
    );
}

#[test]
fn select_turn_counts_async_iterations_independently_of_function_entries() {
    let dir = tempdir().unwrap();
    let source = r#"
async fn done(n: Int) -> Int effects { Async } { n }
async fn churn() -> Int effects { Async } {
  let _ = await done(0)
  while true { let _ = await done(0) }
  0
}
async fn main() effects { Async, Clock, Console } {
  println(await Task.timeout(300, Task.select(churn(), done(1))))
}"#;
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    assert_eq!(
        success(cli(dir.path(), &["run", "main.shiki", "--target", "js"])),
        "Ok((1, 1))\n"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn select_passes_on_filesystem_io_but_keeps_immediate_rejections() {
    let dir = tempdir().unwrap();
    let source = r#"
async fn done(n: Int) -> Int effects { Async } { n }
async fn read(path: String, times: Int) -> Int effects { Async, FileSystem } {
  for _ in 0..<times {
    match await Fs.read_text(path) { Ok(_) => (), Err(_) => return -1 }
  }
  0
}
async fn main() effects { Async, Clock, Console, FileSystem } {
  println(await Task.select(read("../denied", 1), done(1)))
  println(await Task.timeout(50, Task.select(read("input", 1000), done(1))))
}"#;
    fs::write(dir.path().join("main.shiki"), source).unwrap();
    fs::write(dir.path().join("input"), "ok").unwrap();
    fs::write(dir.path().join("p.json"), r#"{"read_root":"."}"#).unwrap();
    assert_eq!(
        success(cli(
            dir.path(),
            &["run", "main.shiki", "--target", "js", "--policy", "p.json"],
        )),
        "(0, -1)\nOk((1, 1))\n"
    );
}

/// Channels of capacity 0 in `sync.mjs` when the events of one turn meet: a
/// cancelled task is not chosen any more, a receiver that is cancelled after a
/// sender chose it passes the message on, and nothing stays registered
/// (ADR 0181).
#[test]
fn a_cancelled_rendezvous_loses_no_message() {
    let temp = tempdir().unwrap();
    let source = [
        // The parts of runtime.mjs that sync.mjs uses.
        r#"
import assert from "node:assert/strict";
const threads = { workers: 0, joining: 0, progress() {}, reconsider() {} };
const clock = () => performance.now();
const limitOf = scope => scope.end ?? Infinity;
const check = () => {}, share = value => value;
const cancelled = ctx => ctx.scope !== undefined && clock() >= limitOf(ctx.scope);
const utf8Length = text => text.length;
const variant = (tag, fields) => ({ tag, fields });
const passTurn = () => {};
"#,
        include_str!("../src/backend/javascript/sync.mjs"),
        r#"
const op = (name, ctx, ...args) => channelOp(ctx, name, undefined, args);
const free = {}, open = { tag: "None", fields: [] };
const some = value => ({ tag: "Some", fields: [value] });
const turn = () => new Promise(resolve => setTimeout(resolve, 0));
const idle = c => assert.deepEqual(
  [c.size, c.bytes, c.offers.length, c.receivers.length, c.handoffs, sync.parked.size], [0, 0, 0, 0, 0, 0]);
// A task that can be cancelled before its next turn.
function task(name, ...args) {
  const scope = { waiters: new Set(), end: undefined };
  const result = op(name, { scope }, ...args).then(value => ({ value }), error => ({ error: error.message }));
  return {
    result,
    cancel() { scope.end = 0; for (const wake of [...scope.waiters]) wake(); },
    // Its deadline has passed, but no timer ran yet.
    expire() { scope.end = 0; },
  };
}
const stopped = { error: "timeout or cancellation" };
threads.workers = 100; // No wait below is a deadlock.
const c = await op("Channel.new", free, 0n), d = await op("Channel.new", free, 0n);

// Cancelled after the transfer, before it resumed: the message stays.
let r = task("Channel.select", [d, c]);
await turn();
let sent = op("Channel.try_send", free, c, 1n);
r.cancel();
assert.equal(await sent, true);
assert.deepEqual(await r.result, stopped);
assert.equal(c.size, 1);
assert.equal(await op("Channel.try_send", free, c, 2n), false);
assert.deepEqual(await op("Channel.try_recv", free, c), some(1n));
idle(c); idle(d);

// Cancelled after it resumed.
r = task("Channel.select", [d, c]);
await turn();
sent = op("Channel.try_send", free, c, 1n);
assert.deepEqual(await r.result, { value: { tag: "@tuple", fields: [1n, some(1n)] } });
r.cancel();
assert.equal(await sent, true);
idle(c); idle(d);

// Cancelled before the transfer: there is no receiver, also on the other
// channel of the select.
for (const end of ["cancel", "expire"]) {
  r = task("Channel.select", [d, c]);
  await turn();
  r[end]();
  assert.equal(await op("Channel.try_send", free, c, 2n), false);
  assert.equal(await op("Channel.try_send", free, d, 2n), false);
  r.cancel();
  assert.deepEqual(await r.result, stopped);
  idle(c); idle(d);
}

// The same for a sender. The one behind it is next.
for (const end of ["cancel", "expire"]) {
  const s = task("Channel.send", d, 5n);
  await turn();
  assert.equal(d.offers.length, 1);
  s[end]();
  assert.deepEqual(await op("Channel.try_recv", free, d), open);
  const later = task("Channel.send", d, 6n);
  await turn();
  assert.deepEqual(await op("Channel.try_recv", free, d), some(6n));
  s.cancel();
  assert.deepEqual(await s.result, stopped);
  assert.deepEqual(await later.result, { value: undefined });
  idle(d);
}

// Taken first, cancelled afterwards: the sender has sent.
let s = task("Channel.send", d, 7n);
await turn();
const took = op("Channel.try_recv", free, d);
s.cancel();
assert.deepEqual(await took, some(7n));
assert.deepEqual(await s.result, { value: undefined });
idle(d);

// The next receiver gets a message that was on its way. The channel is not
// drained before that.
r = task("Channel.recv", c);
const next = task("Channel.recv", c);
await turn();
sent = op("Channel.try_send", free, c, 4n);
r.cancel();
const closed = op("Channel.close", free, c), late = op("Channel.try_recv", free, c);
assert.deepEqual(await late, open);
assert.equal(await sent, true);
await closed;
assert.deepEqual(await r.result, stopped);
assert.deepEqual(await next.result, { value: some(4n) });
await assert.rejects(op("Channel.try_recv", free, c), { message: "channel closed" });
idle(c);

// The second message does not fit beside the first, which is on its way, so
// its sender waits although a receiver does too. Later messages that fit stay
// behind it.
const [first, second] = [task("Channel.recv", d), task("Channel.recv", d)];
await turn();
const large = letter => letter.repeat(40000);
const sends = [
  op("Channel.send", free, d, large("a")),
  op("Channel.send", free, d, large("b")),
  op("Channel.try_send", free, d, "x"),
  op("Channel.send", free, d, "c"),
];
assert.equal(await sends[2], false);
assert.deepEqual(await first.result, { value: some(large("a")) });
assert.deepEqual(await second.result, { value: some(large("b")) });
assert.deepEqual(await op("Channel.recv", free, d), some("c"));
await Promise.all(sends);
idle(d);
console.log("ok");
"#,
    ]
    .concat();
    // The combined runtime and fixture exceed Windows' command-line limit.
    let script = temp.path().join("rendezvous.mjs");
    fs::write(&script, source).unwrap();
    assert_eq!(
        success(Command::new("node").arg(script).output().unwrap()),
        "ok\n"
    );
}

/// A module built with `shiki build` and run by plain `node` forgets the
/// channels a program dropped, as `shiki run` does (issue #244, ADR 0175).
#[test]
fn built_module_forgets_dropped_channels() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let source = root.join("crates/shiki-cli/tests/fixtures/channel-chain.shiki");
    let source = source.to_str().unwrap();
    let expected = success(cli(dir, &["run", source]));
    success(cli(
        dir,
        &["build", source, "--target", "js", "-o", "chain.mjs"],
    ));
    let js = fs::read_to_string(dir.join("chain.mjs")).unwrap();
    // Both Core emitters clear dead registers on the loop edge. Rust
    // awaits a bound job and Stage 2 awaits the channel adapter directly.
    let (_, body) = js
        .split_once("function $f0(")
        .expect("the default route left Core");
    assert!(
        body.contains("await channelTask(")
            || body.contains("channelTask.bind(") && body.contains("await runJob(")
    );
    assert!(
        body.lines()
            .any(|line| line.ends_with("=undefined;") && line.matches('=').count() > 1)
    );
    let out = Command::new("node")
        .current_dir(dir)
        .arg("chain.mjs")
        .output()
        .unwrap();
    assert_eq!(success(out), expected);
}

/// A built module run as a program by plain `node` runs `main` on a stack
/// that holds the interpreter's depth limits, and reports the limit as
/// `shiki run` does (#221, ADR 0177).
#[test]
fn built_module_runs_with_the_interpreter_depth_limits() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::copy(
        root.join("crates/shiki-cli/tests/fixtures/depth-limits.shiki"),
        dir.join("depth.shiki"),
    )
    .unwrap();
    let expected = cli(dir, &["run", "depth.shiki"]);
    assert_eq!(expected.status.code(), Some(1));
    success(cli(
        dir,
        &["build", "depth.shiki", "--target", "js", "-o", "depth.mjs"],
    ));
    let out = Command::new("node")
        .current_dir(dir)
        .arg("depth.mjs")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stdout, expected.stdout);
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&expected.stderr)
    );
    // The worker writes to the descriptors itself: a failed write is the
    // SHK-R006 of `shiki run`, not an exception of Node's stream.
    #[cfg(target_os = "linux")]
    let unwritable = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    // macOS has no /dev/full. A read-only handle also fails the worker's write.
    #[cfg(not(target_os = "linux"))]
    let unwritable = fs::File::open(dir.join("depth.shiki")).unwrap();
    let full = Command::new("node")
        .current_dir(dir)
        .arg("depth.mjs")
        .stdout(unwritable)
        .output()
        .unwrap();
    assert_eq!(full.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&full.stderr);
    assert!(
        stderr.starts_with("depth.shiki:") && stderr.contains("error[SHK-R006]"),
        "{stderr}"
    );
}

/// Updates of a `let mut` collection are in place once the local owns it,
/// so loops that grow or overwrite it take linear time on Node.js too.
const OWNED_UPDATES: &str = "fn main() effects { Console } {
  let mut xs: Array[Int] = []
  for i in 0..<4 { xs = xs.push(i) }
  for i in 0..<xs.len() { xs[i] = xs[i] * 3 }
  let mut grid = [[0]]
  grid[0][0] = 1
  let mut m: Map[Int, Int] = Map.new()
  m = m.insert(1, 2)
  let frozen = [1]
  println(frozen.push(2))
  println(xs)
  println(grid)
  println(m)
}
";

/// The generated module of `source` through one of the pipelines.
fn emitted(dir: &Path, source: &str, pipeline: &str) -> String {
    fs::write(dir.join("program.shiki"), source).unwrap();
    success(cli(
        dir,
        &[
            "build",
            "program.shiki",
            "--target",
            "js",
            "--pipeline",
            pipeline,
            "-o",
            "program.mjs",
        ],
    ));
    fs::read_to_string(dir.join("program.mjs")).unwrap()
}

#[test]
#[ignore = "requires Node.js 24"]
fn core_concat_preserves_snapshots_and_self_aliases() {
    if !has_stage2() {
        return;
    }
    let dir = tempdir().unwrap();
    let source = r#"import std.math
fn main() effects { Console } {
  let mut xs = [1, 2]
  let mut nested = [[0]]
  for i in 0..<3 {
    let snap = xs
    let held = [xs]
    xs = xs.concat([])
    xs = xs.concat([i])
    assert snap == held[0]
    assert snap.len() + 1 == xs.len()
    let old = xs
    xs = xs.concat(xs)
    assert xs.len() == old.len() * 2
    let saved = nested
    nested = nested.concat([old])
    assert saved.len() + 1 == nested.len()
    println((snap, old, xs, saved))
  }
  println("a" + "b")
}"#;
    let js = emitted(dir.path(), source, "core");
    assert!(js.contains("<prelude>.array_concat"));
    let run = |target| cli(dir.path(), &["run", "program.shiki", "--target", target]);
    let expected = success(run("interpreter"));
    assert_eq!(success(run("js")), expected);
    // Simulate the array length limit without allocating four billion entries.
    let limited = js.replace("const MAX_ARRAY = 4294967295;", "const MAX_ARRAY = 5;");
    fs::write(dir.path().join("limited.mjs"), limited).unwrap();
    let out = Command::new("node").current_dir(dir.path())
        .args(["--input-type=module", "-e", "import { main } from './limited.mjs'; try { await main() } catch(e) { console.error(e.code,e.message) }"])
        .output().unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        error.contains("SHK-R005") && error.contains("array length limit"),
        "{out:?}"
    );
}

#[test]
#[ignore = "requires Node.js 24"]
fn core_concat_copies_shared_prefixes_before_writes() {
    if !has_stage2() {
        return;
    }
    let dir = tempdir().unwrap();
    let js = emitted(
        dir.path(),
        r#"import std.math
fn main() effects { Console } {
  let mut a = [1, 2]
  for i in 0..<3 {
    let o = a
    a = a.concat([i, i])
    assert a.len() == o.len() + 2
    let snap = a
    a = a.concat([])
    a[0] = 99
    assert snap[0] != 99
    a[0] = i
    a = a.concat(a)
    let shared = a
    a = a.concat(a)
    assert a.len() == shared.len() * 2
    println((o, snap, shared, a))
  }
}"#,
        "core",
    );
    let run = |target| cli(dir.path(), &["run", "program.shiki", "--target", target]);
    assert_eq!(success(run("js")), success(run("interpreter")));

    // Probe both ownership flags directly, even when the caller detects a
    // self-alias. The length check must precede the first write.
    let limited = js.replace("const MAX_ARRAY = 4294967295;", "const MAX_ARRAY = 4;");
    fs::write(
        dir.path().join("limited.mjs"),
        limited + "\nexport { array, flattenArrays };\n",
    )
    .unwrap();
    node(
        dir.path(),
        r#"import assert from 'node:assert/strict';
import {array, flattenArrays} from './limited.mjs';
for (const owned of [false, true]) {
  const a = array([1n, 2n], 'test');
  const b = flattenArrays([a, a], 'test', owned);
  assert.deepEqual([...b], [1n, 2n, 1n, 2n]);
  assert.throws(() => flattenArrays([a, [3n, 4n, 5n]], 'test', owned),
                {code: 'SHK-R005', span: 'test'});
  assert.deepEqual([...a], [1n, 2n]);
}"#,
    );
}

#[test]
#[ignore = "requires Node.js 24"]
fn core_concat_transfers_loop_carried_byte_buffers() {
    if !has_stage2() {
        return;
    }
    let dir = tempdir().unwrap();
    let js = emitted(
        dir.path(),
        r#"import std.bytes
fn main() effects { Console } {
  let chunks = Array.filled(400, Array.filled(256, 65))
  let data = bytes.concat(chunks).unwrap()
  println((data.len(), data[0], data[102399]))
}"#,
        "core",
    );
    // Count the work directly. A wall-time threshold can hide quadratic
    // growth on fast machines or fail a linear implementation under load.
    let instrumented = js.replace("function flattenArrays(", "function originalFlatten(");
    fs::write(
        dir.path().join("program.mjs"),
        instrumented
            + r#"
export let transferred = 0, copied = 0;
function flattenArrays(parts, span, owned) {
  if (owned) transferred++;
  else copied += parts[0].length;
  return originalFlatten(parts, span, owned);
}
"#,
    )
    .unwrap();
    let result = node(
        dir.path(),
        "import {main, transferred, copied} from './program.mjs'; await main(); console.log(transferred, copied)",
    );
    assert_eq!(result.lines().next(), Some("(102400, 65, 65)"));
    let counts: Vec<usize> = result
        .lines()
        .last()
        .unwrap()
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect();
    assert!(counts[0] >= 399 && counts[1] <= 256, "{result}");
}

// A direct call after a long straight-line prefix used to disable scalar
// registers throughout main. The accumulator crosses both precision limits.
#[test]
#[ignore = "requires Node.js 24"]
fn promoted_non_leaf_keeps_checked_integer_semantics() {
    if !has_stage2() {
        return;
    }
    let dir = tempdir().unwrap();
    let padding = "  n += 1\n".repeat(80);
    // An import keeps the embedded CLI on the Stage 2 package route.
    let source = format!(
        r#"import std.math
fn show(x: Int) effects {{ Console }} {{ println(x) }}
fn main() effects {{ Console }} {{
  let mut n = 9007199254740911
{padding}
  let beyond = n + 2
  println((n, beyond, -beyond, beyond - n, beyond ^ n, beyond >> 1))
  show(beyond)
  show(Int.MAX + (beyond - n))
}}
"#
    );
    let js = emitted(dir.path(), &source, "core");
    let main = js
        .split("function $f0(")
        .nth(1)
        .unwrap()
        .split("} catch")
        .next()
        .unwrap();
    assert!(
        main.contains("coreAdd(") && !main.contains("const r=[]"),
        "{main}"
    );
    let run = |target| {
        cli(
            dir.path(),
            &["run", "program.shiki", "--target", target, "--format=json"],
        )
    };
    let expected = run("interpreter");
    let actual = run("js");
    assert_eq!(actual.stdout, expected.stdout);
    assert!(String::from_utf8_lossy(&actual.stdout).contains("9007199254740993"));
    for output in [expected, actual] {
        let d: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(d["code"], "SHK-R001");
    }
}

#[test]
#[ignore = "requires Node.js 24"]
fn wide_recursive_frames_keep_the_call_depth_trap() {
    if !has_stage2() {
        return;
    }
    let dir = tempdir().unwrap();
    // These values are all live until the array is constructed.
    let items = (0..90)
        .map(|i| format!("n + {i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "import std.math
fn recurse(n: Int) -> Int {{
  if n == 0 {{ return 0 }}
  let xs = [{items}]
  recurse(n - 1) + xs[0]
}}
fn main() effects {{ Console }} {{ println(recurse(100000)) }}"
    );
    let js = emitted(dir.path(), &source, "core");
    assert!(js.contains("const r=[]"));
    let actual = cli(
        dir.path(),
        &["run", "program.shiki", "--target", "js", "--format=json"],
    );
    let d: Value = serde_json::from_slice(&actual.stderr).unwrap();
    assert_eq!(d["code"], "SHK-R005");
}

#[test]
fn owned_local_updates_lower_to_in_place_helpers() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let js = emitted(dir, OWNED_UPDATES, "auto");
    let start = js
        .find("function $f0(")
        .expect("the default route left Core");
    let main = &js[start..];
    let main = &main[..main.find("\n} catch (e)").unwrap()];
    let updates = |helper: &str| {
        main.lines()
            .filter(|l| l.contains(helper) && l.contains(",$owned["))
            .count()
    };
    assert_eq!(updates("=corePush("), 1, "{main}");
    assert_eq!(updates("=coreUpdate("), 3, "{main}");
    // A read that lets the container escape drops ownership first.
    assert!(main.contains("]=false,$r"), "{main}");
}

#[test]
#[ignore = "requires Node.js 24"]
fn owned_local_updates_match_the_interpreter() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let expected = "[1, 2]\n[0, 3, 6, 9]\n[[1]]\nMap{1: 2}\n";
    for pipeline in ["core", "auto"] {
        emitted(dir, OWNED_UPDATES, pipeline);
        assert_eq!(node(dir, "await import('./program.mjs')"), "", "{pipeline}");
        let run = Command::new("node")
            .current_dir(dir)
            .arg("program.mjs")
            .output()
            .unwrap();
        assert_eq!(success(run), expected, "{pipeline}");
    }
    let interpreted = cli(dir, &["run", "program.shiki", "--target", "interpreter"]);
    assert_eq!(success(interpreted), expected);
}

#[test]
#[ignore = "requires Node.js 24"]
fn cached_utf8_bytes_and_exact_float_conversions() {
    let dir = tempdir().unwrap();
    // A program has only the parts of it that it reaches.
    let code = shiki_compiler::compiler_host::js_runtime();
    let tests = r#"
import assert from 'node:assert/strict';
for (const s of ["", "abc", "a".repeat(256), "\ufeff日本😀", "\ud800", "\udc00", "x😀".repeat(100)]) {
  const bytes = new TextEncoder().encode(s);
  for (const i of [-1, 0.5, bytes.length, 9007199254740993n])
    assert.throws(() => strByte(s, i), TypeError);
  for (let i = 0; i < bytes.length; ++i) {
    assert.equal(strByte(s, BigInt(i)), bytes[i]);
    assert.equal(strByte("!", 0), 33);
  }
  if (bytes.length === s.length) assert.equal(utf8Info(s).bytes, null);
  assert.deepEqual(utf8Bytes(s), bytes);
  assert.equal(utf8Bytes(s), utf8Bytes(s));
}
assert.equal(denseBytes("str.bytes", ["\ufeff日", 0n, 3n]), "\ufeff");
assert.throws(() => numericOp(null, "str.bytes", ["日", 0n, 1n]), TypeError);
assert.equal(numericOp(null, "str.bytes", ["日", 0n, 3n]), "日");
for (const x of [0, -0, Number.MIN_VALUE, -Number.MIN_VALUE, 2**-1022,
                 Number.MAX_VALUE, -Number.MAX_VALUE, Infinity, -Infinity, NaN]) {
  assert.equal(floatFromBits(floatBits(x)), x);
}
assert.equal(floatBits(canonF64(0/0)), 0x7ff8000000000000n);
for (const op of [floatMin, floatMax]) {
  assert.equal(op(-0, 0), -0);
  assert.equal(op(0, -0), 0);
  assert.equal(op(NaN, -0), -0);
  assert.equal(op(-0, NaN), -0);
  assert.equal(op(NaN, NaN), NaN);
}
assert.equal(roundAway(-0.49999999999999994), -0);
assert.equal(roundAway(-0.5), -1);
assert.equal(roundAway(-1.5), -2);
assert.equal(roundAway(1.5), 2);
for (const x of [0, -0, 1, NaN]) {
  for (const y of [0, -0, 1, NaN]) {
    for (const [op, expected] of [["<", x < y], ["<=", x <= y], [">", x > y],
                                  [">=", x >= y], ["==", x === y], ["!=", x !== y]])
      assert.equal(binary(x, op, y, 0), expected);
  }
}
assert.equal(compare(-0, 0), -1);
"#;
    fs::write(dir.path().join("program.mjs"), code + tests).unwrap();
    node(dir.path(), "import './program.mjs'");
}

#[test]
#[ignore = "requires Node.js 24"]
fn soa_consuming_edits_are_linear_and_snapshots_are_persistent() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let source = include_str!("fixtures/soa-consuming.shiki");
    let code = emitted(dir, source, "core");
    let expected = success(cli(
        dir,
        &["run", "program.shiki", "--target", "interpreter"],
    ));
    // Count actual column copies and depth scans instead of timing the host.
    let checks = r#"
let work = 0, nodes = 0;
const buffer = coreBuffer, make = array, agg = aggregate, count = countDepths;
coreBuffer = a => { work += a.length; return buffer(a); };
array = (a,s) => { work += a.length; return make(a,s); };
aggregate = (v,a,...xs) => {
  // Core columns path-copy at most four 16-way nodes per edit at n=25000.
  // Count every node separately from full array copies and depth scans.
  if (v === a && xs.length === 2 && a.length <= 16) nodes++;
  else work += a.length;
  return agg(v,a,...xs);
};
countDepths = a => { work += a.length; return count(a); };
export const cost = () => work;
export const copies = () => nodes;
{
/* helpers */
// Removing the last deepest child must also lower the enclosing Soa's depth.
const shallow = variant("None", []);
const deep = variant("Some", [shallow]);
const row = value => record("Nested", { value });
let rows = soaPush(soaConstruct("Soa.new"), row(shallow), null, true);
const initialDepth = rows[depth];
rows = soaPush(rows, row(deep), null, true);
if (rows[depth] !== initialDepth + 1) throw Error("push depth");
const [, shorter] = soaPop(rows, null, true);
if (shorter[depth] !== initialDepth) throw Error("pop depth");
}
"#;
    // The independent Soa helper checks exercise the Rust adapter, which
    // the self-hosted emitter can omit when it lowers all edits to columns.
    let helpers = if code.contains("function soaPush(") {
        ""
    } else {
        include_str!("../src/backend/javascript/soa.mjs")
    };
    fs::write(
        dir.join("program.mjs"),
        code + &checks.replace("/* helpers */", helpers),
    )
    .unwrap();
    assert_eq!(
        node(
            dir,
            r#"
import assert from 'node:assert/strict';
import { main, edit, cost, copies } from './program.mjs';
assert.equal(edit(25000n), 312512500n);
assert.ok(cost() < 30 * 25000, String(cost()));
assert.ok(copies() <= 3 * 2 * 4 * 25000, String(copies()));
main();
"#
        ),
        expected
    );
}

#[test]
#[ignore = "requires Node.js 24"]
fn tensor_buffers_preserve_display_gradients_and_array_snapshots() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let source = r#"fn loss(t: Tensor[F64, 2, 2]) -> F64 { t.matmul(t).data()[1] }
fn main() effects { Console } {
  let t = Tensor[F64, 2, 2]([1.0, -2.0, 3.0, 4.0])
  let z = t.matmul(t.transpose())
  println((z, z.sum(), z.mean(), z.relu(), (t + t).data(), z == z, z == t, z.determinant()))
  let mut snapshot = z.data()
  snapshot[0] = 91.0
  println((z.data(), snapshot, z.as_slice()[0], z.to_csv()))
  println(t.grad(loss))
  println(Tensor[F16, 2]([1.0022, -0.0]).data())
  println(Tensor[BF16, 2]([1.0022, -0.0]).data())
  println(Tensor[F32, 2]([1.0022, -0.0]).data())
}
"#;
    fs::write(dir.join("tensor.shiki"), source).unwrap();
    compare(dir, "tensor.shiki", true);
}

/// Issue #1073: the compression functions reuse one message schedule. Cover
/// every padding boundary, interleaved hashers and the byte checks.
#[test]
#[ignore = "requires Node.js 24"]
fn block_digests_match_the_interpreter_at_every_boundary() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("digests.shiki"),
        r#"import std.hash

fn main() -> Result[Unit, String] effects { Console } {
  for n in [0, 1, 55, 56, 63, 64, 65, 119, 120, 128, 5000] {
    let mut data: Array[Int] = []
    for i in 0..<n { data = data.push((i * 167 + n) % 256) }
    let mut md5 = hash.hasher(hash.Md5)
    let mut sha1 = hash.hasher(hash.Sha1)
    let mut sha256 = hash.hasher(hash.Sha256)
    for piece in data.chunks(37) {
      md5 = md5.update(piece)?
      sha1 = sha1.update(piece)?
      sha256 = sha256.update(piece)?
    }
    assert md5.finish_hex()? == hash.md5(data)?
    assert sha1.finish_hex()? == hash.sha1(data)?
    assert sha256.finish_hex()? == hash.sha256(data)?
    println(hash.md5(data)? + " " + hash.sha1(data)? + " " + hash.sha256(data)?)
    println(hash.hmac(hash.Sha256, [n % 256, 255], data)?.to_string())
  }
  println(hash.sha256([0, 256]).to_string() + hash.md5([-1]).to_string())
  Ok(())
}
"#,
    )
    .unwrap();
    let [expected, actual] = ["interpreter", "js"]
        .map(|target| success(cli(dir, &["run", "digests.shiki", "--target", target])));
    assert!(expected.starts_with("d41d8cd98f00b204e9800998ecf8427e "));
    assert_eq!(actual, expected);
}

/// Issue #1073: a getter of the input may digest something else while a block
/// is read. The nested call must not touch the schedule of the outer one, and
/// a getter that throws must not break the calls after it.
#[test]
#[ignore = "requires Node.js 24"]
fn block_digests_survive_a_reentrant_input() {
    let module = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/backend/javascript/digest.mjs");
    let output = Command::new("node")
        .args(["--input-type=module", "-e"])
        .arg(
            r#"
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { pathToFileURL } from "node:url";
const { dgDigest } = await import(pathToFileURL(process.argv[1]));
const names = ["md5", "sha1", "sha256"];
const digest = (alg, data) => Buffer.from(dgDigest(alg, 0n, data)).toString("hex");
const expected = (alg, data) => createHash(names[alg - 1]).update(data).digest("hex");
const data = Uint8Array.from({ length: 300 }, (_, i) => (i * 7) & 255);
const other = data.slice(50, 250).reverse();
const input = getter => ({
  length: data.length,
  subarray(start, end = data.length) {
    const view = { length: end - start };
    for (let i = start; i < end; i++) Object.defineProperty(view, i - start, { get: () => getter(i) });
    return view;
  },
});
for (const alg of [1, 2, 3]) {
  let calls = 0;
  const nested = input(i => {
    for (const inner of [1, 2, 3]) assert.equal(digest(inner, other), expected(inner, other));
    calls++;
    return data[i];
  });
  assert.equal(digest(alg, nested), expected(alg, data), names[alg - 1]);
  assert.ok(calls >= data.length);
  const throwing = input(i => {
    if (i === 70) throw new Error("getter failed");
    return data[i];
  });
  assert.throws(() => dgDigest(alg, 0n, throwing), /getter failed/);
  assert.equal(digest(alg, data), expected(alg, data));
}
"#,
        )
        .arg(module)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// Native and WasmGC run the same program (`selfhost_basic.rs`,
/// `wasm_compute.rs`).
#[test]
#[ignore = "requires Node.js 24"]
fn padded_base64_email_matches_the_interpreter() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("email.shiki"),
        include_str!("fixtures/native_basic/email_padding.shiki"),
    )
    .unwrap();
    let [expected, actual] = ["interpreter", "js"]
        .map(|target| success(cli(dir, &["run", "email.shiki", "--target", target])));
    assert!(expected.starts_with("(1, true, true)\n"));
    assert_eq!(actual, expected);
}

/// Exercise the linked standard-library providers through Core JS (#876).
#[test]
#[ignore = "requires Node.js 24"]
fn providers_match_the_interpreter_on_the_default_route() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    for (module, body, expected) in [
        (
            "regex",
            r#"println(regex.is_match("a+", "caat"))"#,
            "Ok(true)\n",
        ),
        (
            "hash",
            r#"println(hash.sha256_text("abc")); println(hash.crc32([97, 98, 99]))"#,
            "Ok(\"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\")\nOk(891568578)\n",
        ),
        (
            "bytes",
            r#"println(bytes.base64([1, 2, 3, 255])); println(bytes.f64_to_be(1.5))"#,
            "Ok(\"AQID/w==\")\nOk([63, 248, 0, 0, 0, 0, 0, 0])\n",
        ),
        (
            "compress",
            r#"println(compress.gzip_decompress(compress.gzip_compress([1, 2, 3, 4]).unwrap()))"#,
            "Ok([1, 2, 3, 4])\n",
        ),
        ("text", r#"println(text.nfc("e\u{301}"))"#, "Ok(\"é\")\n"),
    ] {
        fs::write(
            dir.join("provider.shiki"),
            format!("import std.{module}\nfn main() effects {{ Console }} {{ {body} }}\n"),
        )
        .unwrap();
        for target in ["interpreter", "js"] {
            let out = cli(dir, &["run", "provider.shiki", "--target", target]);
            assert_eq!(success(out), expected, "{module} on {target}");
        }
        let core = cli(
            dir,
            &[
                "build",
                "provider.shiki",
                "--target",
                "js",
                "--pipeline",
                "core",
                "-o",
                "core.mjs",
                "--format=json",
            ],
        );
        success(core);
        assert_eq!(
            success(
                Command::new("node")
                    .current_dir(dir)
                    .arg("core.mjs")
                    .output()
                    .unwrap()
            ),
            expected,
            "{module}"
        );
    }
}

/// `Error` is a standard trait that no module declares. Its objects and
/// bounds have `message`, and `source` with a default (#876).
#[test]
#[ignore = "requires Node.js 24"]
fn error_objects_match_the_interpreter() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("errors.shiki"),
        r#"struct Plain { m: String }
struct Caused { m: String, cause: String }
impl Error for Plain { fn message(self: Plain) -> String { self.m } }
impl Error for Caused {
  fn message(self: Caused) -> String { self.m }
  fn source(self: Caused) -> Option[String] { Some(self.cause) }
}
fn show(e: dyn Error) -> String { e.message() + "/" + e.source().unwrap_or("-") }
fn bound[E: Error](e: E) -> String { e.message() }
fn main() effects { Console } {
  let all: Array[dyn Error] = [Plain { m: "a" }, Caused { m: "b", cause: "c" }]
  for e in all { println((e.message(), e.source())) }
  println(show(Plain { m: "d" }))
  println(bound(Caused { m: "e", cause: "f" }))
}
"#,
    )
    .unwrap();
    for target in ["interpreter", "js"] {
        let out = cli(dir, &["run", "errors.shiki", "--target", target]);
        assert_eq!(
            success(out),
            "(\"a\", None)\n(\"b\", Some(\"c\"))\nd/-\ne\n",
            "{target}"
        );
    }
}

/// A search measures its text and pattern at every match, and reads them in
/// turn byte by byte. Measuring or encoding a text each time took minutes for
/// 1 MB (#876). Counts what the program encodes, which no machine changes.
#[test]
#[ignore = "requires Node.js 24"]
fn searches_in_a_long_text_take_linear_time() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let counter = dir.join("count.mjs");
    fs::write(
        &counter,
        r#"import { appendFileSync } from "node:fs";
const encode = TextEncoder.prototype.encode;
let units = 0;
TextEncoder.prototype.encode = function (text) {
  units += text?.length ?? 0;
  return encode.call(this, text);
};
process.on("exit", () => appendFileSync("encoded", units + "\n"));
"#,
    )
    .unwrap();
    // The shipped CLI gives an ordinary file to the host without Stage 2. A
    // trait object needs Stage 2, so `core` below is its Core JavaScript.
    let source = r#"fn shown(x: dyn Display) -> String { x.to_string() }
fn main() effects { Console } {
  println(shown(7))
  println("a".repeat(1048575).replacen("a", "bb", 1).byte_len())
  println("a".repeat(1048575).replace("a", "").len())
  println("a".repeat(65536).contains("a".repeat(255) + "b"))
  println(("a".repeat(1048000) + "c".repeat(300)).find("c".repeat(300)))
  println("\u{FEFF}a-\u{FEFF}b".split("-").iter().map(fn(x: String) { x.byte_len() }).collect())
}
"#;
    fs::write(dir.join("program.shiki"), source).unwrap();
    for pipeline in ["auto", "core"] {
        let trace = dir.join("trace.jsonl");
        let _ = fs::remove_file(&trace);
        let build = "build program.shiki --target js -o program.mjs --pipeline";
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir)
            .args(build.split(' ').chain([pipeline]))
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .output()
            .unwrap();
        success(out);
        if cfg!(shiki_embedded_stage2) {
            let route: Value =
                serde_json::from_str(fs::read_to_string(&trace).unwrap().trim()).unwrap();
            assert_eq!(route["frontend"], "stage2", "{route}");
            assert_eq!(route["actualRoute"], "core", "{route}");
        }
        let _ = fs::remove_file(dir.join("encoded"));
        let start = std::time::Instant::now();
        let out = Command::new("node")
            .current_dir(dir)
            .arg("program.mjs")
            .env(
                "NODE_OPTIONS",
                format!("--import=file://{}", counter.display()),
            )
            .output()
            .unwrap();
        assert_eq!(
            success(out),
            "7\n1048576\n0\nfalse\nSome(1048000)\n[4, 4]\n",
            "{pipeline}"
        );
        assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
        let encoded = fs::read_to_string(dir.join("encoded")).unwrap();
        let units: usize = encoded.lines().map(|n| n.parse::<usize>().unwrap()).sum();
        assert!(units < 16 << 20, "{pipeline} encoded {units} units");
    }
}

/// A closure literal passed to a builtin `fold` or to `Cell.update` that
/// only updates its first parameter in tail position consumes it: the
/// runtime keeps the container owned between calls (ADR 0158).
#[test]
fn consuming_callbacks_lower_to_in_place_updates() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let source = "fn main() effects { Console, State } {
  let xs = (0..<4).fold([], fn(acc: Array[Int], i: Int) { if i > 1 { acc.push(i) } else { acc } })
  let c = Cell.new([0])
  c.update(fn(ys: Array[Int]) { ys.push(1) })
  let twice = (0..<2).fold([1], fn(acc: Array[Int], i: Int) { acc.concat(acc) })
  println(format(\"{} {} {}\", xs, c.get(), twice))
}
";
    // Stage 2 inlines the fold and transfers the Cell payload through
    // takeOwned/setOwned. The self-concat still has two live arguments.
    let js = emitted(dir, source, "auto");
    let (_, body) = js
        .split_once("function $f0(")
        .expect("the default route left Core");
    assert!(
        body.lines()
            .any(|l| l.contains("=corePush(") && l.contains(",$owned["))
    );
    assert!(body.contains("\"takeOwned\"") && body.contains("\"setOwned\""));
    assert!(
        body.lines()
            .any(|l| l.contains("=corePush(") && l.contains("[OWNED]"))
    );
    assert!(body.lines().any(|line| {
        let Some((_, args)) = line.split_once("(ctx,") else {
            return false;
        };
        let Some(args) = args.strip_suffix(",false);") else {
            return false;
        };
        args.split_once(',').is_some_and(|(a, b)| a == b)
    }));
    assert_eq!(
        success(
            Command::new("node")
                .current_dir(dir)
                .arg("program.mjs")
                .output()
                .unwrap()
        ),
        "[2, 3] [0, 1] [1, 1, 1, 1]\n"
    );
}

/// 200k pushes through `fold` and `Cell.update` took minutes on Node.js
/// when every push copied the accumulator (#233).
#[test]
#[ignore = "requires Node.js 24"]
fn consuming_callbacks_grow_in_linear_time() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("grow.shiki"),
        "fn main() effects { Console, State } {
  let n = 200000
  let xs = (0..<n).fold([], fn(acc: Array[Int], i: Int) { acc.push(i) })
  let evens = (0..<n).fold([], fn(acc: Array[Int], i: Int) { if i % 2 == 0 { acc.push(i) } else { acc } })
  let seen = (0..<n).fold(Set.new(), fn(s: Set[Int], i: Int) { s.insert(i) })
  let log = Cell.new([])
  for i in 0..<n {
    log.update(fn(ys: Array[Int]) { ys.push(i) })
  }
  println(xs.len() + evens.len() + seen.len() + log.get().len())
}
",
    )
    .unwrap();
    let start = std::time::Instant::now();
    let out = success(cli(dir, &["run", "grow.shiki", "--target", "js"]));
    assert_eq!(out, "700000\n");
    // About 0.5 s in a release build; the copying runtime took minutes.
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
}

/// Times `grow(n)` and `grow(4 * n)` in one Node process, whose start and
/// compiler do not count, and returns the median of five ratios. It is about 4
/// for linear work and 16 for quadratic work. Both sizes repeat equally often,
/// so often that the small one takes 10 ms and the clock and short pauses do
/// not matter. They take turns, so a load on the machine slows both, and no
/// single round decides. `source` defines `grow`.
fn growth(dir: &Path, source: &str, n: usize) -> f64 {
    let script = format!(
        r#"
{source}
const time = (n, repeat) => {{
  const start = performance.now();
  for (let i = 0; i < repeat; i++) grow(n);
  const ms = performance.now() - start;
  // A backstop. Quadratic work is found by the ratio on any machine.
  if (ms > 30000) throw new Error(`${{repeat}} times grow(${{n}}) took ${{ms}} ms`);
  return ms;
}};
const [small, large] = [{n}, {n} * 4];
// The engine compiles `grow` before the calibration.
for (let i = 0; i < 3; i++) {{ time(small, 1); time(large, 1); }}
let repeat = 1;
// The shorter of two times: one pause must not end the calibration.
while (Math.min(time(small, repeat), time(small, repeat)) < 10 && repeat < 1024) repeat *= 2;
const rounds = [];
for (let i = 0; i < 5; i++) {{
  const ms = time(small, repeat);
  rounds.push(time(large, repeat) / ms);
}}
console.log(JSON.stringify(rounds));
"#
    );
    let mut rounds: Vec<f64> = serde_json::from_str(&node(dir, &script)).unwrap();
    eprintln!("4 times the input took {rounds:.2?} times as long");
    rounds.sort_by(f64::total_cmp);
    rounds[rounds.len() / 2]
}

/// `pub fn grow(n)` of `module` must take linear time.
fn grows_linearly(dir: &Path, module: &str, n: usize) {
    let growth = growth(dir, &format!("import {{ grow }} from \"./{module}\";"), n);
    assert!(
        growth < 8.0,
        "{module}: 4 times the input took {growth:.2} times as long"
    );
}

/// Quadratic work is found even if it takes less than a millisecond. A
/// constant added to the smaller time once hid it: 0.4 and 6.6 ms passed.
#[test]
#[ignore = "requires Node.js 24"]
fn growth_tells_fast_quadratic_work_from_linear_work() {
    let temp = tempdir().unwrap();
    let busy = |work: &str| {
        format!(
            "let sink = 0;
const grow = n => {{ for (let i = {work}; i > 0; i--) sink = (sink * 31 + i) | 0; }};"
        )
    };
    let quadratic = growth(temp.path(), &busy("n * n"), 600);
    assert!(quadratic >= 8.0, "{quadratic}");
    let linear = growth(temp.path(), &busy("n * 600"), 600);
    assert!(linear < 8.0, "{linear}");
}

// `format` bounds its output by three bytes a UTF-16 unit. Past that bound,
// after 35,000 rounds here, it adds the size of the new part to the one of the
// text before. Measuring the whole text in each round took a minute (ADR 0214).
// The ratio stays within the bound, as a round costs more past it. The 90,000
// rounds cross it, and only they find a text that is measured again there.
#[test]
#[ignore = "requires Node.js 24"]
fn format_grows_a_text_in_linear_time() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("grow.shiki"),
        "pub fn grow(n: Int) -> (Int, Int) {
  let mut s = \"\"
  for i in 0..<n {
    s = format(\"{}{}\", s, \"abcdefghi\u{E9}\")
  }
  (s.len(), s.byte_len())
}
fn main() effects { Console } { println(grow(90000)) }
",
    )
    .unwrap();
    success(cli(
        dir,
        &["build", "grow.shiki", "--target", "js", "-o", "grow.mjs"],
    ));
    let start = std::time::Instant::now();
    let out = Command::new("node")
        .arg(dir.join("grow.mjs"))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "(900000, 990000)\n");
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
    grows_linearly(dir, "grow.mjs", 3000);
}

/// A text of exactly 1 MiB passes and one more byte traps, whatever a
/// character takes in UTF-8 and UTF-16 and whether the text before was joined.
#[test]
#[ignore = "requires Node.js 24"]
fn format_keeps_the_exact_limit() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    for c in ["a", "\u{E9}", "\u{3042}", "\u{1F600}"] {
        let count = (1 << 20) / c.len() - 2;
        let rest = "x".repeat((1 << 20) - count * c.len() - c.len());
        fs::write(
            dir.join("limit.shiki"),
            format!(
                "fn main() effects {{ Console }} {{
  let s = format(\"{{}}{{}}\", \"{c}\".repeat({count}), \"{c}\")
  let t = format(\"{{}}{{}}\", s, \"{rest}\")
  println((t.len(), t.byte_len()))
  println(format(\"{{}}-{{}}\", s, \"{rest}\").len())
}}
"
            ),
        )
        .unwrap();
        success(cli(
            dir,
            &["build", "limit.shiki", "--target", "js", "-o", "limit.mjs"],
        ));
        let out = Command::new("node")
            .arg(dir.join("limit.mjs"))
            .output()
            .unwrap();
        assert!(!out.status.success(), "{c}");
        let length = count + 1 + rest.len();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("({length}, 1048576)\n")
        );
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            error.contains("SHK-R007") && error.contains("output length"),
            "{error}"
        );
    }

    // The width counts characters, so a fill can take more bytes than it says.
    // The bound of a field that skips the check has to allow for that. Stage 0
    // has neither `format` on its default Native route nor U64 on JavaScript.
    let mut fields = vec![
        ("{:\u{1F600}>262144}", "1", 4 * 262_143 + 1),
        ("{:\u{1F600}<262144.2}", "1.5", 4 * 262_140 + 4),
        ("{:\u{1F600}^#262144x}", "255", 4 * 262_140 + 4),
        ("{:\u{1F600}>262144}", "\"a\"", 4 * 262_143 + 1),
        ("{:\u{3042}>349525}", "1", 3 * 349_524 + 1),
        ("{:\u{E9}>524288}", "1", 2 * 524_287 + 1),
    ];
    let mut targets = vec![("js", "field.mjs")];
    if has_stage2() {
        fields.push(("{:\u{1F600}>262144}", "1u64", 4 * 262_143 + 1));
        targets.push(("native", "field.exe"));
    }
    let targets = &targets;
    std::thread::scope(|scope| {
        for (i, (field, value, size)) in fields.into_iter().enumerate() {
            let dir = dir.join(format!("field{i}"));
            scope.spawn(move || {
                fs::create_dir(&dir).unwrap();
                let rest = "x".repeat((1 << 20) - size);
                let source = format!(
                    "fn main() effects {{ Console }} {{
  println(format(\"{field}{rest}\", {value}).byte_len())
  println(format(\"{field}{rest}x\", {value}).byte_len())
}}
"
                );
                fs::write(dir.join("field.shiki"), source).unwrap();
                for &(target, output) in targets {
                    success(cli(
                        &dir,
                        &["build", "field.shiki", "--target", target, "-o", output],
                    ));
                    let mut run = Command::new(if target == "js" {
                        "node".into()
                    } else {
                        dir.join(output)
                    });
                    if target == "js" {
                        run.arg(dir.join(output));
                    }
                    let out = run.output().unwrap();
                    assert!(!out.status.success(), "{target} {field} {value}");
                    assert_eq!(
                        String::from_utf8_lossy(&out.stdout),
                        "1048576\n",
                        "{target} {field} {value}"
                    );
                    let error = String::from_utf8_lossy(&out.stderr);
                    assert!(
                        error.contains("SHK-R007") && error.contains("output length"),
                        "{target} {field} {value}: {error}"
                    );
                }
            });
        }
    });
}

#[test]
#[ignore = "requires Node.js 24"]
fn handed_records_update_in_place() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("lru.shiki"),
        "import std.collections as c
struct Log { lines: Array[Int], total: Int }
fn add(log: Log, n: Int) -> Log {
  let Log { lines, total } = log
  let mut lines = lines
  lines = lines.push(n)
  Log { lines, total: total + n }
}
fn size(log: Log) -> Int { log.lines.len() }
fn main() -> Result[Unit, String] effects { Console } {
  let mut m = c.lru_cache[Int, Int](20000)?
  for i in 0..<20000 { m = m.put(i, i) }
  let mut hits = 0
  for i in 0..<20000 {
    let (hit, touched) = m.get(i)
    m = touched.put(i + 20000, i)
    if hit.is_some() && m.len() > 0 { hits += 1 }
  }
  let mut log = Log { lines: [], total: 0 }
  for i in 0..<100000 {
    log = add(log, i)
    if size(log) < 0 { return Err(\"never\") }
  }
  println((m.len(), hits, size(log), log.total))
  Ok(())
}
",
    )
    .unwrap();
    let start = std::time::Instant::now();
    let out = success(cli(dir, &["run", "lru.shiki", "--target", "js"]));
    assert_eq!(out, "(20000, 1, 100000, 4999950000)\n");
    // Well under a second in a release build (#240); copying the maps of
    // the cache on every `put` took minutes.
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
}

#[test]
fn deterministic_standalone_build_and_package() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let result = package(dir);
    assert_eq!(result["backend"], "js");
    assert_eq!(
        result["exports"],
        serde_json::json!(["adjust", "calibrate", "energy", "main"])
    );
    assert_eq!(result, package(dir));
    let read = |p: &str| fs::read_to_string(dir.join(p)).unwrap();
    let manifest: Value = serde_json::from_str(&read("readings/package.json")).unwrap();
    assert_eq!(manifest["type"], "module");
    assert_eq!(manifest["exports"]["."]["types"], "./index.d.ts");
    assert_eq!(manifest["exports"]["."]["import"], "./index.js");
    let declarations = read("readings/index.d.ts");
    assert!(declarations.contains("Promise<bigint>"));
    assert!(declarations.contains("Result<bigint, string>"));
    success(cli(
        dir,
        &[
            "build",
            "readings.shiki",
            "--target",
            "js",
            "-o",
            "my sample.js",
        ],
    ));
    let code = read("my sample.js");
    assert!(code.contains("export {"));
    assert!(code.ends_with("//# sourceMappingURL=my%20sample.js.map\n"));
    let map: Value = serde_json::from_str(&read("my sample.js.map")).unwrap();
    assert_eq!(map["version"], 3);
    assert_eq!(map["file"], "my sample.js");
    assert_eq!(map["sourcesContent"][0], read("readings.shiki"));
    assert!(map["mappings"].as_str().unwrap().contains("AAAA"));
    assert!(!dir.join("my sample.d.ts").exists());
}

#[test]
fn unsupported_features_and_unsafe_output_fail_before_emission() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let check = |source: &str, args: &[&str], code: &str| {
        fs::write(dir.join("input.shiki"), source).unwrap();
        let mut command = vec!["build", "input.shiki", "--target", "js", "--format=json"];
        command.extend(args);
        let out = cli(dir, &command);
        assert!(!out.status.success());
        let diagnostic: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diagnostic["code"], code, "{diagnostic}");
        assert!(!dir.join("input.js").exists());
        assert!(!dir.join("input.js.map").exists());
    };
    for source in [
        "pub fn id[T](x: T) -> T { x }",
        "pub struct Token { secret: Int } pub fn echo(x: Token) -> Token { x }",
        "async fn main() effects { Async, Network } { let x = await Tcp.exchange(\"127.0.0.1:9\", \"\"); }",
        "async fn main() effects { Async, Environment } { let p = await Sys.platform(); }",
        "async fn main() effects { Async, Process } { let s = await Signal.next(); }",
        "async fn main() effects { Async, FileSystem } { let d = await Fs.create_temp_dir(\"x\"); }",
        "pub fn then() { }",
    ] {
        check(source, &[], "SHK-B001");
    }
    check("fn main() { let x: Int = true }", &[], "SHK-T001");
    check("fn main() {}", &["--bindings", "python"], "SHK-B001");
    check("fn main() {}", &["-o", "input.shiki"], "SHK-B002");
    check(
        "fn main() {}",
        &["--bindings", "typescript", "-o", "."],
        "SHK-B002",
    );
    assert!(!dir.join("package.json").exists());
    assert!(
        !cli(
            dir,
            &[
                "run",
                "input.shiki",
                "--target",
                "js",
                "--bindings",
                "typescript"
            ]
        )
        .status
        .success()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("input.shiki", dir.join("out.js.map")).unwrap();
        check("fn main() {}", &["-o", "out.js"], "SHK-B002");
        assert_eq!(
            fs::read_to_string(dir.join("input.shiki")).unwrap(),
            "fn main() {}"
        );
        assert!(!dir.join("out.js").exists());
    }
}

/// Output, status and diagnostics of the default route are the interpreter's.
fn compare(dir: &Path, source: &str, ok: bool) {
    let run = |target| cli(dir, &["run", source, "--target", target, "--format=json"]);
    let expected = run("interpreter");
    assert_eq!(
        expected.status.success(),
        ok,
        "{source}: {}",
        String::from_utf8_lossy(&expected.stderr)
    );
    let tmp = tempdir().unwrap();
    for pipeline in ["auto", "core"] {
        let trace = tmp.path().join(pipeline);
        let actual = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(dir)
            .args([
                "run",
                source,
                "--target",
                "js",
                "--pipeline",
                pipeline,
                "--format=json",
            ])
            .env("SHIKI_PIPELINE_TRACE", &trace)
            .output()
            .unwrap();
        assert_eq!(
            actual.status.code(),
            expected.status.code(),
            "{source} ({pipeline}): {}",
            String::from_utf8_lossy(&actual.stderr)
        );
        assert_eq!(actual.stdout, expected.stdout, "{source} ({pipeline})");
        assert_eq!(actual.stderr, expected.stderr, "{source} ({pipeline})");
        let row: Value = serde_json::from_slice(&fs::read(&trace).unwrap()).unwrap();
        assert_eq!(row["requestedPipeline"], pipeline, "{source}: {row}");
        assert_eq!(row["actualRoute"], "core", "{source}: {row}");
        assert!(
            row["events"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["event"] != "handoff"),
            "{source}: {row}"
        );
    }
}

// Check each import and container independently for representation leaks.
#[test]
#[ignore = "requires Node.js 24"]
fn u64_values_bits_and_diagnostics_match_the_interpreter() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let check = |file: &str, source: &str, ok| {
        fs::write(dir.join(file), source).unwrap();
        compare(dir, file, ok);
    };
    check(
        "max.shiki",
        "fn main() effects { Console } { println(U64.MAX) }",
        true,
    );
    check(
        "nested.shiki",
        r#"struct Wrap { n: U64 }
enum Value { Wide(U64), Other }
fn identity[T](x: T) -> T { x }
fn main() effects { Console } {
  let x = U64.MAX
  let read = fn() { identity(x) }
  let m: Map[String, U64] = Map.new().insert("hi", x)
  println(Wrap { n: x })
  println([0u64, x])
  println((Some(x), 5u64))
  println(m)
  println(Value.Wide(x))
  println(read())
}"#,
        true,
    );
    check(
        "bits.shiki",
        "fn main() effects { Console } { println((0.5).to_bits() == 4602678819172646912u64) }",
        true,
    );
    check(
        "interval.shiki",
        "import std.exact
fn main() effects { Console } { println(exact.interval(-0.5, 1.0).unwrap().lower().to_bits()) }",
        true,
    );
    check(
        "assertion.shiki",
        "fn main() { let x = 5u64; assert (x == 6u64) }",
        false,
    );
    check(
        "unwrap.shiki",
        "fn main() effects { Console } { let x: Result[Int, U64] = Err(5u64); println(x.unwrap()) }",
        false,
    );
}

/// One test for each part of a long list, so that nextest can spread the parts
/// over its workers and shards (ADR 0461). A test finds its part in the list of
/// all their names, so every part has exactly one.
macro_rules! parts {
    ($check:ident: $($name:ident)+) => { parts!(@tests $check [$($name)+] $($name)+); };
    (@tests $check:ident $all:tt $($name:ident)+) => { $(
        #[test]
        #[ignore = "requires Node.js 24"]
        fn $name() {
            let names = parts!(@names $all);
            let part = names.iter().position(|n| *n == stringify!($name)).unwrap();
            $check(part, names.len());
        }
    )+ };
    (@names [$($name:ident)+]) => { [$(stringify!($name)),+] };
}

const CONFORMANCE: &[&str] = &[
    "contracts",
    "branching",
    "classify",
    "option",
    "order",
    "prelude",
    "iteration",
    "iterator-collections",
    "array-iterator-parity",
    "sorting-helpers",
    "refinements",
    "values",
    "tuples",
    "formatting",
    "generic-contracts",
    "text",
    "bits",
    "permutations",
    "records",
    "dyn-trait",
    "syntax-completion",
    "lemmas",
    "bulk-arrays",
    "closure-kernels",
    "uniqueness",
    "uniqueness-direct",
    "bitfields",
    "soa",
    "soa-direct",
    "standard-traits",
    "struct-defaults",
    "nested-display",
    "string-index",
    "in-place-updates",
    "collection-numeric-additions",
    "patterns",
    "associated-functions",
    "record-variants",
    "nested-functions",
    "supertraits",
    "std-text-unicode",
    "transcendental-bits",
    "api-additions",
    "std-api-additions",
    "std-url-forms",
    "tensor-scalar-ops",
    "tensor-map",
    "tensor-scalar-grad",
    "struct-grad",
    "autodiff-parity",
    "lru-generic",
    "invariant-literals",
    "task-zip",
    "task-all-closures",
    // Async closures, async methods and async routes (ADR 0199–0201).
    "async-closures",
    "async-methods",
    "http-async-routes",
    "numeric-review",
    "text-review",
    "sleep-limit",
    "language-fixes",
    "format-extensions",
    "fixed-literal-patterns",
    "scoped-variants",
    "closure-mutable-captures",
    "syntax-additions",
    "trait-collect-compound",
    "specialized-impls",
    "int-arithmetic",
    "collection-loops",
    "int-euclid",
    "aliasing-updates",
    "review-regressions",
    "user-effects",
    "direct-structs-quantities",
    "direct-methods-collections",
    "direct-filled-shifts",
    "direct-field-updates",
    "full-runtime-scalars",
    "js-std-additions",
    "shared-cells",
    "trait-associated-functions",
    "bound-equalities",
    "fixed-width-operator-bounds",
    "explicit-type-arguments",
    "explicit-type-arguments-imported",
    "explicit-type-argument-lists",
    "array-constants",
    "trait-method-names",
    "generic-traits",
    "builtin-trait-impls",
    "consuming-callbacks",
    // std.crypto on node:crypto (ADR 0187).
    "crypto",
    "handed-values",
    "task-cancellation",
    "exact-numbers",
    "json-codec",
    "json-serde",
    "codecs",
    "generic-codecs",
    "generic-codecs-only",
    "lossless-conversions",
    "map-set-from",
    "csv",
    "csv-serde",
    "std-toml-codecs",
    "std-yaml-codecs",
    "std-yaml-text",
    "std-time-patterns",
    "std-time-zones",
    "std-regex-engine",
    "std-regex-json",
    // Literal braces and error reasons (ADR 0222), parse_json in the
    // host (ADR 0221) and Task.all worker patterns (ADR 0223).
    "std-regex-braces",
    "serde-parse-json",
    "task-all-patterns",
    "std-hash-digests",
    "tensor-factorizations",
    "std-linalg-dense",
    "newtype-derives",
    "syntax-ergonomics",
    "error-conversion",
    "affine-loops",
    // Sorting, UTF-8 sizes, ranges and indexes on fast paths (ADR 0214).
    "runtime-fast-paths",
    // Early exits leave the callback, not the enclosing function.
    "direct-callback-exits",
    "direct-queries-and-counts",
    // Enums, Option and Result methods on the native direct path
    // (ADR 0250).
    "direct-enums",
    "direct-results",
    // Plain variable arguments read after the others (ADR 0240).
    "late-arguments",
    "late-arguments-full",
    // A string read one CSV record at a time (ADR 0241).
    "csv-text-stream",
    // Zero-copy views and local bindings (ADR 0252).
    "local-views",
];

fn conformance_programs_match(part: usize, parts: usize) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for fixture in CONFORMANCE.iter().skip(part).step_by(parts) {
        compare(&root, &format!("tests/conformance/{fixture}.shiki"), true);
    }
}

parts! { conformance_programs_match:
    conformance_programs_match_the_interpreter_0
    conformance_programs_match_the_interpreter_1
    conformance_programs_match_the_interpreter_2
    conformance_programs_match_the_interpreter_3
    conformance_programs_match_the_interpreter_4
    conformance_programs_match_the_interpreter_5
    conformance_programs_match_the_interpreter_6
    conformance_programs_match_the_interpreter_7
}

const EXAMPLES: &[&str] = &[
    "hello",
    "factorial",
    "map",
    "collections",
    "modules/main",
    "constants/main",
    "verified",
    "tree",
    "neutrality",
    "javascript/readings",
    "effects",
    "gpu_inference",
    "iterators",
    "ordered_data",
    "queues",
    "dijkstra",
    "generator",
    "science",
    "units",
    "numerics",
    "traits",
    "prove-arrays",
    "induction",
    "bitfields",
    "prove-bitfields",
    "layouts/main",
    "reexports/main",
    "price",
    "portable_async",
    "exact",
    "bigfloat",
    "exchange",
    "dataframe",
    "instrument-csv",
    "current-ramp",
    "concurrency",
    "typed-channels",
    "autodiff/main",
    "tensor_grad",
    "curvature",
    "neural/main",
    "classification",
];

fn examples_match(part: usize, parts: usize) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for fixture in EXAMPLES.iter().skip(part).step_by(parts) {
        compare(&root, &format!("examples/{fixture}.shiki"), true);
    }
}

parts! { examples_match:
    examples_match_the_interpreter_0
    examples_match_the_interpreter_1
    examples_match_the_interpreter_2
    examples_match_the_interpreter_3
}

#[test]
#[ignore = "requires Node.js 24"]
fn task_and_channel_fixtures_match_the_interpreter() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // Also compared on native and WASI by `backends.rs` (ADR 0181).
    compare(
        &root,
        "crates/shiki-cli/tests/fixtures/channels.shiki",
        true,
    );
    compare(
        &root,
        "crates/shiki-cli/tests/fixtures/rendezvous.shiki",
        true,
    );
    // Dropped channels leave the ownership graph (issue #244).
    compare(
        &root,
        "crates/shiki-cli/tests/fixtures/channel-chain.shiki",
        true,
    );
    // Mutex, Semaphore and Atomic (ADR 0176).
    compare(&root, "crates/shiki-cli/tests/fixtures/locks.shiki", true);
    // A first monotonic reading of zero or more, as in the interpreter.
    compare(
        &root,
        "crates/shiki-cli/tests/fixtures/monotonic.shiki",
        true,
    );
    // The interpreter's call and value depth limits (#221, ADR 0177).
    compare(
        &root,
        "crates/shiki-cli/tests/fixtures/depth-limits.shiki",
        false,
    );
}

#[test]
#[ignore = "requires Node.js 24"]
fn scalars_and_failed_assertions_match_the_interpreter() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("scalars.shiki"),
        r#"
enum U16 { MAX, MIN }
trait Reading { fn amount(self: Self) -> Int }
enum Flag { Sample }
struct Sample { n: Int }
impl Reading for Flag { fn amount(self: Self) -> Int { 4 } }
impl Reading for Sample { fn amount(self: Self) -> Int { self.n } }
fn amount[T: Reading](item: T) -> Int { item.amount() }
fn main() effects { Console } {
  println(amount(Sample))
  println(amount(Sample { n: 7 }))
  let x: U16 = U16.MAX
  println(match x { U16.MAX => 2, U16.MIN => 3 })
  let it = [0, 1, 2, 0].iter().skip_while(fn(n: Int) { n == 0 })
  println(it.position(fn(n: Int) { n == 2 }))
  println(it.find_map(fn(n: Int) { Some(6 / n) }))
  println(it.all(fn(n: Int) { n > 0 }))
  println(it.any(fn(n: Int) { n == 0 }))
  println(it.count())
  let mut f = fn(x: Int) { 1 }
  println(f({ f = fn(x: Int) { 2 }; 0 }))
  println(f(0))
  let m: Map[Int, String] = Map.new()
  let data = m.insert(7, "last").insert(-2, "first")
  println(data.keys().collect())
  println(data.values().collect())
  println("340282366920938463463374607431768211455".to_u128())
  println("-0".to_u8())
  println(256.to_u8())
  println((-128).to_i8())
  println(0.125.to_fixed(2))
  println((-0.0).to_fixed(3))
  println(1 << 63)
  println(U8.MAX.wrapping_add(1u8))
  println(format("[{:05}] [{:+}] [{:x}] [{:#X}] [{:b}] [{:#o}] [{:#010b}]", -42, 3, -255, 255u8, 5, 8, 5))
  println(format("[{:<5}] [{:>8}] [{:^7}] [{:*^6}] [{:式<3}] {1}", "ab", "cd", "ef", 1, 'x'))
  println(format("[{:>08.2f}] [{:<+9.1e}] [{:+}] [{:.1}]", -3.14159, 1234.5, 0.0 / 0.0, 2.5f32))
  println((0.1f32, 1.0f32 / 3.0f32, 0.1f16, 0.1bf16, [Some(0.2f32)], 0.3f32.to_string()))
  println(format("{} {:.10} {:+08}", 0.1f32, 0.1f32, 1.5f16))
  let r: Result[F32, String] = Ok(0.3f32)
  println((r, Tensor[F16, 2]([0.1, 0.2])))
  let spec = "+08.3"
  println((1.5.format(spec), 255.format("+x"), 1.5.format("x"), 1.format(".2")))
  println(((-0.0).total_cmp(0.0), 2.5.total_cmp(2.5), (1.0 / 0.0).total_cmp(1.0e308), 1.0f32.total_cmp(0.5f32)))
  let ratio = Quantity[F64, Meter](3.0) / Quantity[F64, Meter](2.0)
  println((ratio, [ratio, Quantity[F64, One](2.0e10)]))
}
"#,
    )
    .unwrap();
    compare(dir, "scalars.shiki", true);
    let ieee = include_str!("../../../examples/ieee-rounding.shiki");
    fs::write(
        dir.join("rounded.shiki"),
        format!(
            "{ieee}\nfn main() {{ assert rounded(); assert remainder(); assert root() == 3.0 }}"
        ),
    )
    .unwrap();
    compare(dir, "rounded.shiki", true);
    // Failed comparisons show both operands exactly as the interpreter does.
    for test in [
        "1 + 1 == 3",
        "[1.5, 2.0] != [1.5, 2.0]",
        "\"abc\" < \"abb\"",
        "Some(\"日本\".repeat(50)) == None",
        "['a', '\\''] == ['a', 'b']",
        "(\"x\", 'y', [Some('z')]) == (\"x\", 'y', [None])",
        // The program needs the Core prelude for more than the assertion.
        "\"ab\".repeat(3) == \"x\"",
        "\"ab\".repeat(3).is_empty()",
    ] {
        fs::write(
            dir.join("assertion.shiki"),
            format!("fn main() {{ assert {test} }}"),
        )
        .unwrap();
        compare(dir, "assertion.shiki", false);
    }
    for expr in [
        "1.to_f64_round(\"bad\")",
        "Int.MAX.to_f64().to_int_round(\"RTZ\")",
    ] {
        fs::write(
            dir.join("invalid.shiki"),
            format!("fn main() {{ let n = {expr} }}"),
        )
        .unwrap();
        compare(dir, "invalid.shiki", false);
    }
    fs::write(
        dir.join("packed.shiki"),
        r#"
fn main() effects { Console } {
  println(Ai.quantize_i8([127.0, -127.0, 0.5, -0.5, 1.0]))
  println(Ai.logits_i8([0x81], [0x7f], 1, 1, [0], 1.0, 0.5))
  println(Ai.logits_i8([0x80], [1], 1, 1, [0], 1.0, 1.0))
  println(Ai.logits_i8([1], [0x100], 1, 1, [0], 1.0, 1.0))
}
"#,
    )
    .unwrap();
    compare(dir, "packed.shiki", true);
}

#[test]
#[ignore = "requires Node.js 24"]
fn failed_results_and_task_traps_match_the_interpreter() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("exit.shiki"),
        r#"async fn main() -> Result[Unit, String] effects { Async } { Err("oops \nnext \n") }"#,
    )
    .unwrap();
    compare(dir, "exit.shiki", false);
    // A trap in a task group stops its siblings, whose cleanups still run,
    // and a trapping winner of Task.select reports its own trap (ADR 0172).
    let tasks = r#"
async fn slow(n: Int) -> Int effects { Async, Clock, Console } {
  defer { println(format("cleanup {}", n)) }
  let _ = await Task.sleep(n * 50)
  println(format("finished {}", n))
  n
}
async fn failing(ms: Int) -> Int effects { Async, Clock, Console } {
  let _ = await Task.sleep(ms)
  println("failing")
  let empty: Array[Int] = []
  empty[ms]
}
"#;
    for main in [
        "println(await Task.timeout(1000, Task.select(slow(4), failing(10))))",
        "println(await Task.select(slow(1), slow(2)))\n  println(await Task.join(slow(3), failing(10), slow(2)))",
    ] {
        fs::write(
            dir.join("tasks.shiki"),
            format!(
                "{tasks}async fn main() effects {{ Async, Clock, Console }} {{\n  {main}\n}}\n"
            ),
        )
        .unwrap();
        compare(dir, "tasks.shiki", false);
    }
    fs::write(
        dir.join("stderr.shiki"),
        r#"async fn main() -> Result[Unit, String] effects { Async, Console } {
          eprintln("0:1:2: error[SHK-R001]: ordinary text")
          eprintln("before")
          Err("first line\nsecond line\n")
        }"#,
    )
    .unwrap();
    compare(dir, "stderr.shiki", false);
    fs::write(
        dir.join("sync-exit.shiki"),
        r#"fn main() -> Result[Unit, String] effects { Console } { println("ran"); Err("sync failure") }"#,
    )
    .unwrap();
    compare(dir, "sync-exit.shiki", false);
    fs::write(
        dir.join("sync-ok.shiki"),
        r#"fn main() -> Result[Unit, String] effects { Console } { println("ran"); Ok(()) }"#,
    )
    .unwrap();
    compare(dir, "sync-ok.shiki", true);
    success(cli(dir, &["build", "exit.shiki", "--target", "js"]));
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import {main} from "./exit.js";
assert.deepEqual(await main(), {tag:"Err",error:"oops \nnext \n"});
"#,
    );
    success(cli(dir, &["build", "sync-exit.shiki", "--target", "js"]));
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import {main} from "./sync-exit.js";
assert.deepEqual(main(), {tag:"Err",error:"sync failure"});
"#,
    );
}

#[test]
#[ignore = "requires Node.js 24"]
fn exact_operators_and_long_replacements_match_the_interpreter() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    // Exact operators trap as the interpreter does (ADR 0173).
    for expr in [
        "exact.bigint(\"1\").unwrap() / exact.bigint(\"0\").unwrap()",
        "exact.bigint(\"5\").unwrap() % exact.bigint(\"0\").unwrap()",
        "exact.ratio(1, 2).unwrap() / exact.ratio(0, 1).unwrap()",
        "exact.bigint_from_int(9).pow(600000).unwrap() * exact.bigint_from_int(9).pow(600000).unwrap()",
        "-exact.bigint_from_int(10).pow(1048575).unwrap()",
    ] {
        fs::write(
            dir.join("exact.shiki"),
            format!(
                "import std.exact\nfn main() effects {{ Console }} {{\n  println({expr})\n}}\n"
            ),
        )
        .unwrap();
        compare(dir, "exact.shiki", false);
    }
    // Up to the 1 MiB cap the same values print (ADR 0245).
    fs::write(
        dir.join("exact.shiki"),
        r#"import std.exact
fn main() effects { Console } {
  let x = exact.bigint("9".repeat(3000)).unwrap()
  println((x * x).to_string().len())
  println((-(exact.bigint_from_int(10).pow(1048574).unwrap() * exact.bigint_from_int(-9))).to_string().len())
  println((exact.bigint_from_int(-97) * exact.bigint_from_int(10).pow(30).unwrap()).abs())
  println(exact.bigint_from_int(10).pow(40).unwrap() / exact.bigint_from_int(-7))
  println((exact.ratio(1, 3).unwrap() - exact.ratio(1, 2).unwrap()).abs())
}
"#,
    )
    .unwrap();
    compare(dir, "exact.shiki", true);
    // A replacement makes up to 16 MiB. Both were over the earlier 1 MiB.
    fs::write(
        dir.join("replaced.shiki"),
        r#"fn main() effects { Console } {
  println("a".repeat(900000).replacen("", "b", 200000).byte_len())
  println("a".repeat(1048575).replacen("a", "式", 1).byte_len())
  let mut s = "a"
  while s.byte_len() < 16777216 { s = s + s }
  println(s.replacen("a", "b", 1).byte_len())
  println(s.to_upper().byte_len())
}
"#,
    )
    .unwrap();
    compare(dir, "replaced.shiki", true);
}

const TRAPS: &[&str] = &[
    "Int.MAX + 1",
    "Int.MIN % -1",
    "Int.MIN / -1",
    "-Int.MIN",
    "1 / 0",
    "1 << 64",
    "U8.MAX + 1u8",
    "U128.MAX + 1u128",
    "[42][-1]",
    "'a'.to_digit(37)",
    "'a'.is_digit(1)",
    "\"a,b\".splitn(-1, \",\")",
    "\"aa\".replacen(\"a\", \"b\", -1)",
    // One byte over 16 MiB, and sizes that need more than 32 bits and more
    // than the 53 bits of a double (#691).
    "{ let s = text(16777216); (s + \"a\").replacen(\"b\", \"\", 1).len() }",
    "{ let s = text(16777214); s.replacen(\"a\", \"式a\", 1).len() }",
    "{ let s = text(16777216); (s + \"a\").to_upper().len() }",
    "\"a\".repeat(65536).replacen(\"a\", \"b\".repeat(65536), 65536).len()",
    "{ let s = text(100000001); s.replacen(\"a\", s, 100000001).len() }",
    "{ assert false; 1 }",
    "[1, 2].take(-1)",
    "[\"a\"].skip(Int.MIN)",
    "[3, 1].top_k(-1)",
    "(0..<3).bottom_k_by_key(Int.MIN, fn(x: Int) { -x })",
    "[1, 2, 3].binary_search_by_key(2, fn(x: Int) { 6 / (x - 2) })",
    // Hybrid Int locals (ADR 0126) trap where BigInt values would.
    "{ let mut k = Int.MAX - 1; k += 2; k }",
    "{ let a = 9007199254740991; let b = a * 1024; b * a }",
    "{ let z = 0; 7 % z }",
    "{ let z = 0; let mut q = 9; q /= z; q }",
    "{ let n = Int.MIN; n.abs() }",
    "{ let n = 5; n.rem_euclid(0) }",
    "{ let n = Int.MIN; n.div_euclid(-1) }",
    "{ let mut s = 0; for j in 0..<10 { s += j * 1000000000000000000 }; s }",
    "bad_pre(0)",
    "bad_post(1)",
    "bad_decrease(1)",
    // Literals and updates check the invariant of the value (ADR 0166).
    "mk(2).lo",
    "R { hi: 0, ..mk(1) }.hi",
    // Operators through a bound keep the width's rule (ADR 0163).
    "total([200u8, 100u8], 0u8)",
    "total([1u64], U64.MAX)",
    "flip(I8.MIN)",
    "{ let f = total; f([I16.MAX], 1i16) }",
];

fn trap_spans_match(part: usize, parts: usize) {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    for expression in TRAPS.iter().skip(part).step_by(parts) {
        fs::write(
            dir.join("traps.shiki"),
            format!(
                r#"
fn total[T: Add[T, Output = T]](xs: Array[T], start: T) -> T {{
  let mut acc = start
  for x in xs {{ acc += x }}
  acc
}}
fn flip[T: Neg[Output = T]](x: T) -> T {{ -x }}
fn bad_pre(n: Int) -> Int requires n > 0 {{ n }}
fn bad_post(n: Int) -> Int ensures result == 0 {{ return n; }}
fn bad_decrease(n: Int) -> Int decreases n {{ bad_decrease(n) }}
struct R {{ lo: Int, hi: Int, invariant lo <= hi }}
fn mk(lo: Int) -> R {{ R {{ lo, hi: 1 }} }}
fn text(n: Int) -> String {{
  let mut s = "a"
  while s.byte_len() * 2 <= n {{ s = s + s }}
  if s.byte_len() == n {{ s }} else {{ s + text(n - s.byte_len()) }}
}}
fn main() effects {{ Console }} {{ println("before"); println({expression}) }}
"#
            ),
        )
        .unwrap();
        compare(dir, "traps.shiki", false);
    }
}

parts! { trap_spans_match:
    trap_spans_match_the_interpreter_0
    trap_spans_match_the_interpreter_1
    trap_spans_match_the_interpreter_2
    trap_spans_match_the_interpreter_3
}

// A call through `dyn Sized` dispatches only among implementations of
// Sized. std.hash also has a `len` method that the JS target cannot lower;
// it must stay out of the table (ADR 0080).
const DYN_LEN: &str = r#"import std.hash

trait Sized { fn len(self: Self) -> Int }
struct Bag { items: Array[Int] }
enum Blob { Dot, Line(Int) }
impl Sized for Bag { fn len(self: Self) -> Int { self.items.len() } }
impl Sized for Blob {
  fn len(self: Self) -> Int {
    match self {
      Dot => 0,
      Line(n) => n,
    }
  }
}
impl Bag { fn width(self: Self) -> Int { 1 } }

fn main() effects { Console } {
  let xs: Array[dyn Sized] = [Bag { items: [1, 2, 3] }, Line(5), Dot]
  for x in xs {
    println(x.len())
  }
}
"#;

#[test]
fn trait_object_dispatch_lists_only_implementations() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    // A Core object carries the methods of its own type: one table entry for
    // each of the three objects, and only for the two impls of `Sized`.
    let code = emitted(dir, DYN_LEN, "auto");
    assert!(
        code.contains("function $f0("),
        "the default route left Core"
    );
    let tables: Vec<&str> = code
        .split("[dynValue]:true,")
        .skip(1)
        .map(|x| x.split_once("methods:[").unwrap().1)
        .map(|x| x.split_once(']').unwrap().0)
        .collect();
    assert_eq!(tables.len(), 3, "{tables:?}");
    assert!(tables.iter().all(|t| t.starts_with("$f")), "{tables:?}");
    assert!(tables.iter().all(|t| !t.contains(',')), "{tables:?}");
    assert_ne!(tables[0], tables[1]);
    assert_eq!(tables[1], tables[2]);
}

#[test]
#[ignore = "requires Node.js 24"]
fn trait_object_dispatch_matches_the_interpreter() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("sized.shiki"), DYN_LEN).unwrap();
    let run = |target| cli(dir, &["run", "sized.shiki", "--target", target]);
    let expected = run("interpreter");
    assert_eq!(success(expected), "3\n5\n0\n");
    assert_eq!(success(run("js")), "3\n5\n0\n");
}

/// The public JS backend uses queue.mjs. Exercise the Core representation
/// separately with both spellings of the prelude module (ADR 0452).
#[test]
#[ignore = "requires Node.js 24"]
fn core_deque_logical_order_and_depth() {
    let temp = tempdir().unwrap();
    let source = concat!(
        include_str!("../src/backend/javascript/runtime.mjs"),
        include_str!("../src/backend/javascript/basics.mjs"),
        include_str!("../src/backend/javascript/queue.mjs"),
        include_str!("../src/backend/javascript/views.mjs"),
        r#"
for (const m of ["<prelude>", "std::wasmgc_prelude"]) {
  const tip = variant(m + "::WgTip", [], "");
  const branch = (x, n, l = tip, r = tip) => variant(m + "::WgBranch", [x, n, l, r], "");
  const deque = root => record(m + "::WgDeque", { root }, "");
  const make = x => deque(branch("a", 4n, branch("b", 2n, branch(x, 1n)), branch("c", 1n)));
  const a = make("d"), nested = deque(branch(a, 1n));
  if (a[depth] !== 1 || nested[depth] !== 2 || !equal(a, make("d")) || equal(a, make("x")))
    throw Error(m);
  console.log(display(a, {f:{root:{v:{WgBranch:["c"]}}}}), display(nested), display(deque(tip)));
}
"#
    );
    fs::write(temp.path().join("deque.mjs"), source).unwrap();
    assert_eq!(
        node(temp.path(), "import './deque.mjs'"),
        "Deque['a', 'b', 'c', 'd'] Deque[Deque[\"a\", \"b\", \"c\", \"d\"]] Deque[]\n".repeat(2)
    );
}

#[test]
#[ignore = "requires Node.js 24"]
fn nested_collection_branches_share_the_interpreter_cursor_limit() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    // Each callback creates a fresh recipe, so construction depth stays low.
    // The chain and flat_map add two active inputs per pull. Stage adapters
    // share the cursor, and take(0) must not open any children.
    let source = r#"
fn nested(n: Int) -> Iterator[Int] {
  if n == 0 { [0].iter() } else {
    [n - 1].iter().flat_map(nested).chain(0..<0)
  }
}
fn main() effects { Console } {
  assert nested(300).take(0).first().is_none()
  println(nested(255).step_by(1).map(fn(x: Int) { x + 1 }).first())
  println(nested(256).first())
}"#;
    fs::write(dir.join("branches.shiki"), source).unwrap();
    let run = |target| {
        cli(
            dir,
            &["run", "branches.shiki", "--target", target, "--format=json"],
        )
    };
    let expected = run("interpreter");
    let actual = run("js");
    assert_eq!(expected.stdout, b"Some(1)\n");
    let diagnostic: Value = serde_json::from_slice(&expected.stderr).unwrap();
    assert_eq!(diagnostic["code"], "SHK-R005");
    assert_eq!(actual.status.code(), expected.status.code());
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);
}

#[test]
#[ignore = "requires Node.js 24"]
fn closure_capture_depth_matches_the_interpreter_at_construction() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    // A capture-free closure plus 99,999 snapshots reaches the inclusive
    // limit of 100,000 (ADR 0117, ADR 0177). A parameter that shadows the
    // deep value must not capture it.
    for expression in ["fn() { old() }", "fn() { fn() { old() } }", "[old]"] {
        let source = r#"fn main() effects { Console } {
  let mut f = fn() { 0 }
  for _ in 0..<99999 {
    let old = f
    f = fn() { old() }
  }
  let old = f
  let unrelated = fn(old: Int) { old }
  println(unrelated(42))
  let too_deep = EXPR
  println("after")
}"#
        .replace("EXPR", expression);
        fs::write(dir.join("capture.shiki"), &source).unwrap();
        let run = |target, pipeline| {
            cli(
                dir,
                &[
                    "run",
                    "capture.shiki",
                    "--target",
                    target,
                    "--pipeline",
                    pipeline,
                    "--format=json",
                ],
            )
        };
        // The Core VM's separate 65,536-environment budget (ADR 0267)
        // would stop the loop before the value-depth boundary.
        let interpreter = run("interpreter", "legacy");
        let actual = run("js", "core");
        let auto = run("js", "auto");
        assert_eq!(auto.stdout, actual.stdout, "{expression}");
        assert_eq!(auto.stderr, actual.stderr, "{expression}");
        assert_eq!(actual.stdout, interpreter.stdout, "{expression}");
        assert_eq!(actual.stderr, interpreter.stderr, "{expression}");
        assert_eq!(actual.stdout, b"42\n", "{expression}");
        let diagnostic: Value = serde_json::from_slice(&actual.stderr).unwrap();
        assert_eq!(diagnostic["code"], "SHK-R005");
        assert_eq!(
            diagnostic["span"]["startByte"],
            source.rfind(expression).unwrap()
        );
    }
}

#[test]
#[ignore = "requires Node.js 24"]
fn linked_modules_and_unicode_source_maps() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("entry.shiki"),"import math\npub fn plus(n: Int) -> Int { math.inc(n) }\nfn main() effects { Console } { println(plus(1)) }").unwrap();
    let source = "pub fn inc(n: Int) -> Int {\r  let s = \"🍎\"; n + 1\r\n}\r\n";
    fs::write(dir.join("math.shiki"), source).unwrap();
    success(cli(dir, &["build", "entry.shiki", "--target", "js"]));
    let map: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("entry.js.map")).unwrap()).unwrap();
    assert_eq!(map["sourcesContent"][1], source);
    let output = node(
        dir,
        r#"
import assert from "node:assert/strict";
import * as lib from "./entry.js";
assert.deepEqual(Object.keys(lib), ["main","plus"]);
assert.equal(lib.plus(9007199254740993n), 9007199254740994n);
assert.throws(() => lib.plus((1n << 63n)-1n), e => e.code === "SHK-R001" && e.stack.includes("math.shiki:2:17"));
"#,
    );
    assert!(output.is_empty(), "import must not run main");
    assert_eq!(
        success(
            Command::new("node")
                .current_dir(dir)
                .arg("entry.js")
                .output()
                .unwrap()
        ),
        "2\n"
    );
    let out = cli(dir, &["run", "entry.shiki", "--target", "js"]);
    assert_eq!(success(out), "2\n");
}

#[test]
#[ignore = "requires Node.js 24"]
fn bidirectional_interop_and_precise_integer_checks() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    package(dir);
    fs::write(
        dir.join("values.shiki"),
        r#"
pub fn channel(x: U8, y: U8) -> U8 { x + y }
pub fn huge(x: U128) -> Option[U128] { x.checked_add(1u128) }
pub fn rem(x: Int, y: Int) -> Int { x % y }
pub fn nested(x: Option[Option[Int]]) -> Option[Option[Int]] { x }
pub fn converter(x: Int) -> fn(Int) -> Int { fn(y: Int) { x + y } }
pub fn translate(x: Result[Int, String]) -> Result[Int, String] { Ok(x? + 2) }
pub fn pair(x: (String, Char)) -> (String, Char) { x }
pub fn zipped(xs: Iterator[Int]) -> Iterator[(Int,Int)] { xs.zip(4..=6) }
pub fn snapshot(xs: Array[Int], hook: fn(Array[Int]) -> Int) -> Int {
  let n = hook(xs)
  n + xs[0]
}
"#,
    )
    .unwrap();
    success(cli(dir, &["build", "values.shiki", "--target", "js"]));
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import {adjust, calibrate, energy} from "./readings/index.js";
import * as lib from "./values.js";
const none = {tag:"None"};
const some = value => ({tag:"Some",value});
const ok = value => ({tag:"Ok",value});
const err = error => ({tag:"Err",error});
assert.equal(adjust(9007199254740993n, 2), 9007199254740995n);
for (const n of [1.25, Infinity, NaN, 2**53, 1n<<63n, -(1n<<63n)-1n])
  assert.throws(() => adjust(n,1n), RangeError);
for (const n of [false, "42", undefined, null]) assert.throws(() => adjust(n,1n), TypeError);
assert.throws(() => adjust(1n), TypeError);
assert.throws(() => lib.channel(-1,1), RangeError);
assert.throws(() => lib.channel(255n,1), {code:"SHK-R001"});
assert.equal(lib.channel(250,5),255n);
assert.deepEqual(lib.huge(2n**128n - 1n),none);
assert.deepEqual(lib.huge(2n**127n),some(2n**127n+1n));
assert.equal(lib.rem(-5n,2n),-1n);
assert.throws(() => lib.rem(-(1n<<63n),-1n), {code:"SHK-R001"});
assert.throws(() => lib.rem(1n,0n), {code:"SHK-R002"});
assert.deepEqual(lib.nested(null), none);
assert.deepEqual(lib.nested(some(undefined)), some(none));
assert.deepEqual(lib.nested(some(some(3))), some(some(3n)));
assert.deepEqual(lib.translate(err("x")), err("x"));
assert.deepEqual(lib.translate(ok(40)), ok(42n));
assert.throws(() => lib.translate({tag:"Err",value:"x"}), TypeError);
assert.deepEqual(lib.pair(["読み","🍎"]),["読み","🍎"]);
assert.deepEqual([...lib.zipped([1,2])], [[1n,4n],[2n,5n]]);
assert.throws(() => lib.pair(["a","ab"]), TypeError);
assert.throws(() => lib.pair(["\uD800","a"]), TypeError);
assert.equal(lib.converter(40)(2),42n);
const arr = [40n];
assert.equal(lib.snapshot(arr, xs => {xs[0] = 99n; return 2;}),42n);
assert.deepEqual(arr,[40n]);
assert.deepEqual(calibrate(some(40), x => x + 2n),ok(42n));
assert.deepEqual(calibrate(undefined, () => {throw Error()}),err("missing reading"));
assert.throws(() => calibrate(some(1), () => 2**53),RangeError);
assert.throws(() => calibrate(some(1), async x => x),TypeError);
assert.equal(await energy(Promise.resolve(3), 4n),25n);
await assert.rejects(energy(-1n, 4n), {code:"SHK-R004"});
await assert.rejects(energy(Promise.resolve(2 ** 53), 0),RangeError);
await assert.rejects(energy(Promise.reject(Error("missing")), 0),/missing/);
await assert.rejects(energy(1n<<32n, 1n),{code:"SHK-R001"});
"#,
    );
}

#[test]
#[ignore = "requires Node.js 24, npm, TypeScript 5.6+"]
fn pack_and_type_check_consumer() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    package(dir);
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    let tsc = if cfg!(windows) { "tsc.cmd" } else { "tsc" };
    let run = |tool: &str, args: &[&str]| {
        success(
            Command::new(tool)
                .current_dir(dir)
                .args(args)
                .output()
                .unwrap(),
        )
    };
    let output = run(
        npm,
        &[
            "pack",
            "./readings",
            "--ignore-scripts",
            "--json",
            "--offline",
        ],
    );
    let packed: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(packed[0]["entryCount"], 4);
    run(
        npm,
        &[
            "install",
            "--offline",
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "./shiki-readings-0.0.0.tgz",
        ],
    );
    fs::write(
        dir.join("check.mts"),
        r#"
import { adjust, calibrate, energy, type Option, type Result } from "shiki-readings";
const sample: Option<bigint> = {tag:"Some", value: 40n};
const result: Result<bigint, string> = calibrate(sample, n => adjust(n, 2));
const missing: Result<bigint, string> = calibrate(null, n => n);
const task: Promise<bigint> = energy(Promise.resolve(3n), 4n);
const value: bigint = await task;
if (value !== 25n || result.tag !== "Ok" || result.value !== 42n) throw Error("bad output");
// @ts-expect-error invalid wire type
if (false) adjust(1n, "2");
// @ts-expect-error synchronous callbacks only
if (false) calibrate(null, async n => n);
"#,
    )
    .unwrap();
    run(
        tsc,
        &[
            "--strict",
            "--module",
            "nodenext",
            "--target",
            "es2022",
            "check.mts",
        ],
    );
    run("node", &["check.mjs"]);
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires Node.js 24 and /dev/full"]
fn stdout_failure_reports_the_imported_call() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("entry.shiki"),
        "import out\nfn main() effects { Console } { out.emit() }",
    )
    .unwrap();
    let source = "pub fn emit() effects { Console } { println(42) }";
    fs::write(dir.join("out.shiki"), source).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(["run", "entry.shiki", "--target", "js", "--format=json"])
        .stdout(
            fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap(),
        )
        .output()
        .unwrap();
    assert!(!run.status.success());
    let diag: Value = serde_json::from_slice(&run.stderr).unwrap();
    assert_eq!(diag["code"], "SHK-R006", "{diag}");
    assert_eq!(diag["span"]["file"], "out.shiki");
    assert_eq!(diag["span"]["startByte"], source.find("println").unwrap());
}

#[test]
#[ignore = "requires Node.js 24"]
fn lazy_iterators_retain_the_depth_of_their_source() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    for (seed, iter) in [
        ("let mut f = fn() { 0 }", "[f].iter()"),
        ("let mut f = fn() { 0 }", "m.insert(1, f).keys()"),
        ("let mut f = fn() { 0 }", "m.insert(1, f).values()"),
        ("let mut f = fn() { m.len() }", "f"),
        ("let mut f = fn() { s.len() }", "f"),
        ("let mut f = fn() { range.count() }", "f"),
    ] {
        let source = format!(
            r#"fn main() effects {{ Console }} {{
  let m: Map[Int, fn() -> Int] = Map.new()
  let s: Set[Int] = Set.new()
  let range = 0..<2
  {seed}
  for _ in 0..<99998 {{
    let old = f
    f = fn() {{ old() }}
  }}
  let it = {iter}
  println("before")
  let too_deep = [it]
  println("after")
}}"#
        );
        fs::write(dir.join("iter.shiki"), &source).unwrap();
        let run = |target| {
            cli(
                dir,
                &["run", "iter.shiki", "--target", target, "--format=json"],
            )
        };
        // Both stop at the value depth limit of 100,000 (ADR 0177).
        let interpreter = run("interpreter");
        let actual = run("js");
        assert_eq!(actual.stdout, interpreter.stdout, "{source}");
        assert_eq!(actual.stderr, interpreter.stderr, "{source}");
        assert_eq!(actual.stdout, b"before\n", "{source} {actual:?}");
        let diagnostic: Value = serde_json::from_slice(&actual.stderr).unwrap();
        assert_eq!(diagnostic["code"], "SHK-R005");
        assert_eq!(
            diagnostic["span"]["startByte"],
            source.find("[it]").unwrap()
        );
    }
}

#[test]
#[ignore = "requires Node.js 24"]
fn depth_checks_follow_evaluation_order_and_report_closure_call_sites() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    // `outcome` is JavaScript's trap and `reached` the interpreter's.
    let compare = |src: &str, outcome: Option<&str>, reached: Option<&str>| {
        fs::write(dir.join("limits.shiki"), src).unwrap();
        let run = |target| {
            cli(
                dir,
                &["run", "limits.shiki", "--target", target, "--format=json"],
            )
        };
        let expected = run("interpreter");
        let actual = run("js");
        match reached {
            Some(code) => assert_eq!(
                serde_json::from_slice::<Value>(&expected.stderr).unwrap()["code"],
                code,
                "{src}"
            ),
            None => assert!(expected.status.success(), "{expected:?}"),
        }
        match outcome {
            Some(code) => assert_eq!(
                serde_json::from_slice::<Value>(&actual.stderr).unwrap()["code"],
                code,
                "{src}"
            ),
            None => {
                assert_eq!(actual.status.code(), expected.status.code(), "{src}");
                assert_eq!(actual.stdout, expected.stdout, "{src}");
                assert_eq!(actual.stderr, expected.stderr, "{src}");
            }
        }
    };
    // Recursion 3,000 deep and a 900-element linked list (#221).
    compare(
        "enum L { Nil, Cons(Int, L) }\nfn build(n: Int) -> L { if n == 0 { Nil } else { Cons(n, build(n - 1)) } }\nfn len(l: L) -> Int { match l { Nil => 0, Cons(_, t) => 1 + len(t) } }\nfn count(n: Int) -> Int { if n == 0 { 0 } else { 1 + count(n - 1) } }\nfn main() effects { Console } {let l=build(900)\nprintln(len(l)); println(l == build(900)); println(l); println(count(3000))}",
        None,
        None,
    );
    // 512 nested closure calls now run as in the interpreter. Unbounded
    // recursion through a closure stops with SHK-R005 on both, at the
    // limit or where the engine's stack runs out first.
    compare(
        "fn main() {let mut f=fn(){0}\nfor _ in 0..<511 {let old=f; f=fn(){old()}}\nlet v=f()}",
        None,
        None,
    );
    compare(
        "fn r(f: fn(Int) -> Int, n: Int) -> Int { f(n) + r(f, n + 1) }\nfn main() {let v=r(fn(x: Int) { x }, 0)}",
        Some("SHK-R005"),
        Some("SHK-R005"),
    );
    compare(
        "fn main(){let mut xs=0..<2\nfor _ in 0..<511 {xs=xs.take(1)}\nlet v=xs.take(-1)}",
        None,
        Some("SHK-R007"),
    );
    // The value depth limit is the interpreter's (ADR 0177): 999 nested
    // iterators fail as in the interpreter, not by depth.
    compare(
        "fn main(){let mut xs=0..<2\nfor _ in 0..<999 {xs=xs.take(1)}\nlet v=xs.take(-1)}",
        None,
        Some("SHK-R007"),
    );
    for terminal in ["last()", "reduce(fn(a: fn()->Int,b: fn()->Int){b})"] {
        let src = r#"fn main(){
  let xs=(0..<2).map(fn(x:Int){
    let mut f=fn(){0}
    if x==0 {for _ in 0..<511 {let old=f; f=fn(){old()}}}
    f
  })
  let v=xs.TERMINAL
}"#
        .replace("TERMINAL", terminal);
        compare(&src, None, None);
    }
}

// A lazy stage applies its callback where the pipeline is consumed, as
// the interpreter's cursor does: a call depth trap inside `.map(...)`
// reports the consuming call or `for` loop, not the stage (ADR 0214).
#[test]
#[ignore = "requires Node.js 24"]
fn lazy_stage_callbacks_report_the_consuming_site() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    for (consumer, site) in [
        ("it.sum() + 1", "site.shiki:4:5:"),
        (
            "it.fold(0, fn(a: Int, b: Int) -> Int { a + b }) + 1",
            "site.shiki:4:5:",
        ),
        (
            "it.filter(fn(x: Int) -> Bool { x >= 0 }).count() + 1",
            "site.shiki:4:5:",
        ),
        (
            "it.scan(0, fn(a: Int, b: Int) -> Int { a + b }).count() + 1",
            "site.shiki:4:5:",
        ),
        (
            "let mut s = 1\n    for x in it {\n      s += x\n    }\n    s",
            "site.shiki:5:5:",
        ),
    ] {
        for stage in [
            "map(fn(x: Int) -> Int { f(x) })",
            "flat_map(fn(x: Int) -> Array[Int] { [f(x)] })",
        ] {
            let source = format!(
                "fn f(k: Int) -> Int {{\n  if k == 0 {{ 0 }} else {{\n    let it = [k - 1].iter().{stage}\n    {consumer}\n  }}\n}}\nfn main() effects {{ Console }} {{\n  println(f(100000))\n}}\n"
            );
            fs::write(dir.join("site.shiki"), &source).unwrap();
            let run = |target| cli(dir, &["run", "site.shiki", "--target", target]);
            let expected = run("interpreter");
            let stderr = String::from_utf8_lossy(&expected.stderr);
            assert!(
                stderr.contains(&format!("{site} error[SHK-R005]")),
                "{source}\n{stderr}"
            );
            let actual = run("js");
            assert_eq!(actual.status.code(), expected.status.code(), "{source}");
            assert_eq!(String::from_utf8_lossy(&actual.stderr), stderr, "{source}");
        }
    }
}

// When node's stack runs out inside display or `==` (ADR 0129), SHK-R005
// names that expression, not a function that already returned. The
// interpreter runs both programs; JavaScript may finish too, and must then
// match it.
#[test]
#[ignore = "requires Node.js 24"]
fn exhausted_engine_stack_reports_the_active_expression() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    for (body, site) in [
        ("println(l); z", "println(l)"),
        ("let _ = l == m; z", "l == m"),
    ] {
        let source = format!(
            "enum L {{ Nil, Cons(Int, L) }}
fn noop() -> Int {{ 0 }}
fn show(n: Int, l: L, m: L) -> Int effects {{ Console }} {{
  if n == 0 {{ let z = noop(); {body} }} else {{ show(n - 1, l, m) + 0 }}
}}
fn main() effects {{ Console }} {{
  let mut l = L.Nil
  let mut m = L.Nil
  let mut i = 0
  while i < 990 {{ l = L.Cons(i, l); m = L.Cons(i, m); i += 1 }}
  println(\"start\")
  println(show(2500, l, m) + 1)
}}"
        );
        fs::write(dir.join("stack.shiki"), &source).unwrap();
        let run = |target| {
            cli(
                dir,
                &["run", "stack.shiki", "--target", target, "--format=json"],
            )
        };
        let expected = run("interpreter");
        assert!(expected.status.success(), "{expected:?}");
        let actual = run("js");
        if actual.status.success() {
            assert_eq!(actual.stdout, expected.stdout, "{site}");
            continue;
        }
        assert_eq!(actual.stdout, b"start\n", "{site}");
        let diagnostic: Value = serde_json::from_slice(&actual.stderr).unwrap();
        assert_eq!(diagnostic["code"], "SHK-R005", "{site}");
        assert_eq!(
            diagnostic["span"]["startByte"],
            source.find(site).unwrap(),
            "{site}"
        );
    }
}

#[test]
#[ignore = "requires Node.js 24"]
fn reusable_generator_science_and_standard_modules() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("math.shiki"), r#"import std.bytes
import std.http

pub generator fn sequence(limit: Int) -> Iterator[Int] requires limit > 0
{
  for i in 0..<limit {
    if i % 2 == 0 { yield i }
  }
  assert false
}
pub fn distance(v: Quantity[F64, MeterPerSecond], t: Quantity[F64, Second]) -> Quantity[F64, Meter] { v * t }
pub fn product(a: Tensor[F32, 2, 3]) -> Tensor[F32, 2, 2] { a.matmul(a.transpose()) }
pub fn first(xs: Iterator[Int]) -> Option[Int] { xs.first() }

fn main() effects {Console} {
  let s = sequence(9)
  println(s.take(2).collect())
  println(first(s))
  let v = Quantity[F64, MeterPerSecond].from_kilo(1.0)
  println(distance(v, Quantity[F64,Second](0.5)))
  println([v,v].coordinates())
  println((-v).abs().in_milli())
  let a = Tensor[F32,2,3]([1.0,2.0,3.0,4.0,5.0,6.0])
  println(product(a))
  println(a.add_bias(Tensor[F32,3]([-1.0,0.0,1.0])).relu().sum())
  println(product(a).solve(Tensor[F32,2]([4.0,6.0])))
  println(a.transpose().least_squares(Tensor[F32,3]([4.0,6.0,1.0])))
  println(Tensor[F16,2]([1.0022, 0.000001]))
  println(Tensor[BF16,2]([1.0022, 0.000001]))
  println(1.1.to_f16() + 1.0.to_f16())
  println((1.0.to_bf16() - 1.0.to_bf16()).to_f64())
  println(bytes.from_base64("QUJE"))
  println(bytes.from_utf8([255]))
  println(bytes.from_latin1([128,181]))
  println(bytes.from_windows1252([128,181]))
  println(bytes.from_shift_jis([147,250,150,123]))
  println(bytes.from_shift_jis([26,28,127,128,129,128]))
  println(bytes.from_shift_jis([130]))
  println(bytes.from_latin1([-1]))
  println(http.text(200, "hello").is_ok())
}
"#).unwrap();
    let expected = success(cli(dir, &["run", "math.shiki"]));
    assert_eq!(
        success(cli(dir, &["run", "math.shiki", "--target", "js"])),
        expected
    );
    success(cli(
        dir,
        &[
            "build",
            "math.shiki",
            "--target",
            "js",
            "--bindings",
            "typescript",
            "-o",
            "math",
        ],
    ));
    let types = fs::read_to_string(dir.join("math/index.d.ts")).unwrap();
    assert!(types.contains("Iterable<bigint>"));
    assert!(types.contains("readonly shape: readonly [2,3]"));
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import {sequence, first, distance, product} from "./math/index.js";
assert.throws(() => sequence(0), {code: "SHK-R004"});
const xs = sequence(3);
for (let i = 0; i < 2; i++) {
  const cursor = xs[Symbol.iterator]();
  assert.equal(cursor.next().value, 0n);
  assert.equal(cursor.next().value, 2n);
  assert.throws(() => cursor.next(), {code: "SHK-R003"});
}
assert.deepEqual(first([4,5]), {tag:"Some", value:4n});
const speed = {unit:"MeterPerSecond", value:4};
assert.deepEqual(distance(speed, {unit:"Second", value:3}), {unit:"Meter",value:12});
assert.throws(() => distance(speed, {unit:"Volt",value:3}), TypeError);
const a = {dtype:"F32",shape:[2,3],data:[1,2,3,4,5,6]};
assert.deepEqual(product(a), {dtype:"F32",shape:[2,2],data:[14,32,32,77]});
assert.throws(() => product({...a, dtype:"F64"}), TypeError);
assert.throws(() => product({...a, shape:[3,2]}), TypeError);
assert.throws(() => product({...a, data:[1.2]}), TypeError);
"#,
    );
    for source in [
        "fn main() { let a = Tensor[F64,2]([1.0]) }",
        "generator fn bad() -> Iterator[Int] { defer { assert false }; yield 1 }\nfn main() { let x = bad().first() }",
        "fn main() { defer { assert false }; let n = 1 / 0 }",
    ] {
        fs::write(dir.join("bad.shiki"), source).unwrap();
        let run = |target| {
            cli(
                dir,
                &["run", "bad.shiki", "--target", target, "--format=json"],
            )
        };
        let expected = run("interpreter");
        assert!(!expected.status.success());
        let actual = run("js");
        assert_eq!(
            actual.stderr,
            expected.stderr,
            "{}",
            String::from_utf8_lossy(&actual.stderr)
        );
    }
}

#[test]
#[ignore = "requires Node.js 24"]
fn the_policy_timeout_raises_the_javascript_sleep_limit() {
    // ADR 0136: timeout_ms is a host option, so a policy with it must not
    // reject the program, and it raises the Task.sleep limit.
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("t20.json"), r#"{"timeout_ms":20000}"#).unwrap();
    fs::write(dir.join("t5.json"), r#"{"timeout_ms":5000}"#).unwrap();
    fs::write(dir.join("bad.json"), r#"{"timeout_ms":600001}"#).unwrap();
    fs::write(
        dir.join("sleep.shiki"),
        r#"
async fn main() effects { Async, Clock, Console } {
  println(await Task.sleep(20001))
  println(await Task.sleep(-1))
}
"#,
    )
    .unwrap();
    for policy in [None, Some("t20.json"), Some("t5.json")] {
        let run = |target| {
            let mut args = vec!["run", "sleep.shiki", "--target", target];
            if let Some(policy) = policy {
                args.extend(["--policy", policy]);
            }
            success(cli(dir, &args))
        };
        let expected = run("interpreter");
        assert_eq!(run("js"), expected, "{policy:?}");
    }
    let rejected = cli(
        dir,
        &[
            "run",
            "sleep.shiki",
            "--target",
            "js",
            "--policy",
            "bad.json",
        ],
    );
    assert!(!rejected.status.success());
    success(cli(
        dir,
        &["build", "sleep.shiki", "--target", "js", "-o", "sleep.mjs"],
    ));
    let standalone = |args: &[&str]| {
        success(
            Command::new("node")
                .current_dir(dir)
                .arg("sleep.mjs")
                .args(args)
                .output()
                .unwrap(),
        )
    };
    assert!(
        standalone(&["--policy", "t20.json"])
            .starts_with("Err(\"duration exceeds 20 seconds; raise timeout_ms in the policy\")")
    );
    assert!(
        standalone(&[])
            .starts_with("Err(\"duration exceeds 10 seconds; raise timeout_ms in the policy\")")
    );
}

fn build_filesystem_fixture(dir: &Path) {
    fs::write(
        dir.join("files.shiki"),
        include_str!("fixtures/javascript/files.shiki"),
    )
    .unwrap();
    fs::create_dir(dir.join("data")).unwrap();
    fs::write(dir.join("data/item"), "original").unwrap();
    fs::write(
        dir.join("policy.json"),
        r#"{"files":{"root":"data","allow":["read","create","modify"]}}"#,
    )
    .unwrap();
    success(cli(
        dir,
        &["build", "files.shiki", "--target", "js", "-o", "files.mjs"],
    ));
}

#[test]
#[cfg(not(target_os = "linux"))]
#[ignore = "requires Node.js 24"]
fn filesystem_rejects_unsupported_platform() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    build_filesystem_fixture(dir);
    for out in [
        cli(
            dir,
            &[
                "run",
                "files.shiki",
                "--target",
                "js",
                "--policy",
                "policy.json",
            ],
        ),
        Command::new("node")
            .current_dir(dir)
            .args(["files.mjs", "--policy", "policy.json"])
            .output()
            .unwrap(),
    ] {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
        assert!(
            stderr.contains(
                "error[SHK-B002]: FileSystem requires Node.js on Linux with /proc/self/fd"
            ),
            "{stderr}"
        );
        assert!(
            !stderr.contains("    at ")
                && !stderr.contains("file://")
                && !stderr.contains("data/item"),
            "{stderr}"
        );
    }
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import {exists, read, save, mock} from "./files.mjs";
const message = "FileSystem requires Node.js on Linux with /proc/self/fd";
for (const opts of [{files:{root:"data",allow:["read","create","modify"]}},
                    {read_root:"data"}, {create_root:"data"}, {modify_root:"data"}]) {
  for (const call of [read, save, exists])
    await assert.rejects(call("item", opts), {code:"SHK-B002", message});
}
assert.deepEqual(await exists("item"), {tag:"Err", error:"permission denied: Fs.exists"});
assert.deepEqual(await read("item", {}), {tag:"Err", error:"permission denied: Fs.read_text"});
assert.deepEqual(await mock(), {tag:"Ok", value:"mock"});
"#,
    );
    assert_eq!(
        fs::read_to_string(dir.join("data/item")).unwrap(),
        "original"
    );
    assert_eq!(fs::read_dir(dir.join("data")).unwrap().count(), 1);
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires Node.js 24"]
fn filesystem_exists_and_pinned_directories() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    build_filesystem_fixture(dir);
    let run = |target| {
        success(cli(
            dir,
            &[
                "run",
                "files.shiki",
                "--target",
                target,
                "--policy",
                "policy.json",
            ],
        ))
    };
    let expected = run("interpreter");
    fs::remove_file(dir.join("data/new")).unwrap();
    assert_eq!(run("js"), expected);
    node(dir, include_str!("fixtures/javascript/files-linux.mjs"));
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires Node.js 24"]
fn filesystem_grants_are_local_to_the_call_and_cannot_follow_symlinks() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::create_dir_all(dir.join("policy/input/sub")).unwrap();
    fs::write(dir.join("policy/input/sub/a"), "あ").unwrap();
    fs::write(dir.join("secret"), "secret").unwrap();
    std::os::unix::fs::symlink("../..", dir.join("policy/input/out")).unwrap();
    std::os::unix::fs::symlink("../../secret", dir.join("policy/input/link")).unwrap();
    fs::write(dir.join("policy/host.json"), r#"{"read_root":"input"}"#).unwrap();
    fs::write(
        dir.join("files.shiki"),
        r#"
pub async fn read(path: String) -> Result[String, String] effects { Async, FileSystem } {
  await Fs.read_text(path)
}
pub async fn save(path: String) -> Result[Unit, String] effects { Async, FileSystem } {
  await Fs.write_text(path, "new")
}
async fn main() effects { Async, FileSystem, Console } {
  println(await Task.join(read("sub/a"), read("../secret")))
  println(await Fs.read_bytes("sub/a"))
  println(await Fs.list("sub"))
  println(await Fs.write_bytes("b", [0,255]))
  println(await Fs.create_dir("dir"))
  println(await Cli.args())
}
"#,
    )
    .unwrap();
    for policy in [false, true] {
        let run = |target| {
            let mut args = vec!["run", "files.shiki", "--target", target];
            if policy {
                args.extend(["--policy", "policy/host.json"]);
            }
            args.extend(["--", "--policy", "host.json"]);
            success(cli(dir, &args))
        };
        let expected = run("interpreter");
        assert_eq!(run("js"), expected);
    }
    success(cli(
        dir,
        &["build", "files.shiki", "--target", "js", "-o", "files.mjs"],
    ));
    let out = success(
        Command::new("node")
            .current_dir(dir)
            .args(["files.mjs", "--policy", "policy/host.json", "--", "abc"])
            .output()
            .unwrap(),
    );
    assert!(out.contains("Ok(\"あ\")"));
    assert!(out.contains("Ok([\"abc\"])"));
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import {read, save} from "./files.mjs";
const readOnly = { read_root: "policy/input" }, write = { create_root: "policy/input" };
const [a,b] = await Promise.all([read("sub/a",readOnly),read("sub/a")]);
assert.deepEqual(a, {tag:"Ok",value:"あ"});
assert.equal(b.tag,"Err");
assert.equal((await read("sub/a",{...readOnly,file_limit:2})).tag,"Err");
assert.deepEqual(await read("sub/a",{...readOnly,file_limit:3}),a);
assert.equal((await save("too-large",{...write,file_limit:2})).tag,"Err");
await assert.rejects(read("sub/a",{...readOnly,file_limit:0}),TypeError);
for (const p of ["../secret", "/etc/passwd", "link", "out/secret"]) {
  assert.equal((await read(p,readOnly)).tag,"Err");
}
assert.equal((await read("sub/a",write)).tag,"Err");
assert.equal((await save("new",readOnly)).tag,"Err");
assert.equal((await save("out/escaped",write)).tag,"Err");
assert.equal((await save("sub/new",write)).tag,"Ok");
assert.equal((await save("sub/new",write)).tag,"Err");
assert.equal((await read("sub/new",readOnly)).value,"new");
"#,
    );
    assert!(!dir.join("escaped").exists());
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires Node.js 24"]
fn unified_file_root_matches_the_interpreter_and_rejects_mixed_grants() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::create_dir_all(dir.join("policy/work")).unwrap();
    fs::write(dir.join("policy/work/a"), "あ").unwrap();
    fs::write(
        dir.join("policy/host.json"),
        r#"{"files":{"root":"work","allow":["read","create"]}}"#,
    )
    .unwrap();
    fs::write(
        dir.join("files.shiki"),
        r#"
pub async fn read(path: String) -> Result[String, String] effects { Async, FileSystem } {
  await Fs.read_text(path)
}
pub async fn save(path: String) -> Result[Unit, String] effects { Async, FileSystem } {
  await Fs.write_text(path, "new")
}
async fn main() effects { Async, FileSystem, Console } {
  println(await read("a"))
  println(await save("b"))
  println(await read("b"))
  println((await save("b")).is_err())
  println(await read("../a"))
}
"#,
    )
    .unwrap();
    let run = |target| {
        success(cli(
            dir,
            &[
                "run",
                "files.shiki",
                "--target",
                target,
                "--policy",
                "policy/host.json",
            ],
        ))
    };
    let expected = run("interpreter");
    assert!(
        expected.starts_with("Ok(\"あ\")\nOk(())\nOk(\"new\")\ntrue\nErr("),
        "{expected}"
    );
    fs::remove_file(dir.join("policy/work/b")).unwrap();
    assert_eq!(run("js"), expected);
    success(cli(
        dir,
        &["build", "files.shiki", "--target", "js", "-o", "files.mjs"],
    ));
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import {read, save} from "./files.mjs";
const both = { files: { root: "policy/work", allow: ["read", "create"] } };
const readOnly = { files: { root: "policy/work", allow: ["read"] } };
assert.deepEqual(await read("a", both), {tag:"Ok",value:"あ"});
assert.equal((await save("c", readOnly)).tag, "Err");
assert.equal((await save("c", both)).tag, "Ok");
assert.equal((await read("c", readOnly)).value, "new");
await assert.rejects(read("a", { ...both, read_root: "policy/work" }), TypeError);
await assert.rejects(read("a", { files: { root: "policy/work", allow: [] } }), TypeError);
await assert.rejects(read("a", { files: { root: "policy/work", allow: ["write"] } }), TypeError);
await assert.rejects(read("a", { files: { root: "policy/work", allow: ["read"], extra: 1 } }), TypeError);
"#,
    );
}

#[test]
#[ignore = "requires Node.js 24"]
fn fetch_checks_the_socket_before_io_and_does_not_follow_redirects() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("get.shiki"), r#"
pub async fn get(address: String, path: String) -> Result[String,String] effects { Async, Network } {
  await Http.get(address, path)
}
"#).unwrap();
    success(cli(
        dir,
        &["build", "get.shiki", "--target", "js", "-o", "get.mjs"],
    ));
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import {createServer} from "node:http";
import {get} from "./get.mjs";
const seen = [];
const server = createServer((req,res) => {
  seen.push(req.url);
  if (req.url === "/redirect") res.writeHead(302,{Location:"/escaped"});
  res.end(req.url === "/large" ? "a".repeat(65537) : "今");
});
await new Promise(resolve => server.listen(0,"127.0.0.1",resolve));
try {
  const addr = "127.0.0.1:" + server.address().port;
  const options = {network:[addr]};
  assert.deepEqual(await get(addr, "/"), {tag:"Err",error:"permission denied: Http.get"});
  assert.equal((await get(addr, "/", {network:["127.0.0.1:1"]})).tag,"Err");
  assert.equal((await get(addr, "//other", options)).tag,"Err");
  assert.equal((await get("localhost:80", "/", options)).tag,"Err");
  await assert.rejects(get(addr,"/",{network:["localhost:80"]}), TypeError);
  assert.deepEqual(await get(addr, "/ok", options), {tag:"Ok",value:"今"});
  assert.deepEqual(await get(addr, "/redirect", options), {tag:"Err",error:"HTTP 302"});
  assert.deepEqual(await get(addr, "/large", options), {tag:"Err",error:"invalid or oversized HTTP body"});
  assert.deepEqual(seen,["/ok","/redirect","/large"]);
} finally { server.close(); }
"#,
    );
}

#[test]
#[ignore = "requires Node.js 24"]
fn task_deadlines_abort_pending_requests() {
    // A deadline or a winning sibling ends a pending `Http.get` at once, as
    // in the interpreter, instead of after the policy's 10 s timeout.
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("get.shiki"),
        r#"
async fn fetch(address: String) -> Result[String, String] effects { Async, Network } {
  await Http.get(address, "/slow")
}
async fn quick() -> Result[String, String] effects { Async } {
  Ok("quick")
}
pub async fn timed(address: String) -> String effects { Async, Network } {
  match await Task.timeout(50, fetch(address)) {
    Ok(_) => "finished",
    Err(e) => e,
  }
}
pub async fn raced(address: String) -> Int effects { Async, Network } {
  let (index, _) = await Task.select(fetch(address), quick())
  index
}
"#,
    )
    .unwrap();
    success(cli(
        dir,
        &["build", "get.shiki", "--target", "js", "-o", "get.mjs"],
    ));
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import {createServer} from "node:http";
import {timed, raced} from "./get.mjs";
let aborted = 0, seen = 0;
const server = createServer((req, res) => {
  seen++;
  req.on("close", () => { if (!res.writableEnded) aborted++; });
  setTimeout(() => res.end("late"), 3000).unref();
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
try {
  const addr = "127.0.0.1:" + server.address().port;
  const options = {network: [addr]};
  let start = performance.now();
  assert.equal(await timed(addr, options), "timeout");
  assert.ok(performance.now() - start < 1500, `timeout took ${performance.now() - start} ms`);
  start = performance.now();
  assert.equal(await raced(addr, options), 1n);
  assert.ok(performance.now() - start < 1500, `select took ${performance.now() - start} ms`);
  await new Promise(resolve => setTimeout(resolve, 100));
  // Every request that reached the server was abandoned by the client
  // (the select may stop the request before it is sent).
  assert.ok(seen >= 1);
  assert.equal(aborted, seen);
} finally { server.closeAllConnections(); server.close(); }
"#,
    );
}

#[test]
fn unsupported_std_features_point_at_the_programs_call() {
    // Issue #192: the diagnostic names the user's call, not a std file the
    // user cannot open.
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("main.shiki"),
        "import std.net as net\n\nasync fn main() effects { Async, Network, Console } {\n  let _ = await net.tcp_exchange(\"127.0.0.1:9\", \"\")\n}\n",
    )
    .unwrap();
    let out = cli(
        dir,
        &["build", "main.shiki", "--target", "js", "--format=json"],
    );
    let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["code"], "SHK-B001", "{diag}");
    assert!(
        diag["span"]["file"]
            .as_str()
            .unwrap()
            .ends_with("main.shiki"),
        "{diag}"
    );
    assert_eq!(
        diag["message"],
        "unsupported on the js target: Tcp.exchange (used by std.net.tcp_exchange)"
    );
    // The same through another standard-library call.
    fs::write(
        dir.join("main.shiki"),
        "import std.sys as sys\n\nasync fn main() effects { Async, FileSystem, Console } {\n  let _ = await sys.create_temp_dir(\"x\")\n}\n",
    )
    .unwrap();
    let out = cli(
        dir,
        &["build", "main.shiki", "--target", "js", "--format=json"],
    );
    let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert!(
        diag["span"]["file"]
            .as_str()
            .unwrap()
            .ends_with("main.shiki"),
        "{diag}"
    );
    assert_eq!(diag["line"], 4, "{diag}");
    assert_eq!(
        diag["message"],
        "unsupported on the js target: Fs.create_temp_dir (used by std.sys.create_temp_dir)"
    );
}

#[test]
fn imported_helpers_only_require_the_host_operations_they_use() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("helpers.shiki"),
        r#"
pub fn increment(n: Int) -> Int { plus(n) }
fn plus(n: Int) -> Int { n + 1 }
pub async fn other() -> Result[String,String] effects { Async, Network } {
  await Tcp.exchange("127.0.0.1:1", "")
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("main.shiki"),
        "import helpers\nfn main() effects { Console } {println(helpers.increment(1))}",
    )
    .unwrap();
    success(cli(dir, &["build", "main.shiki", "--target", "js"]));
    fs::write(dir.join("main.shiki"),"import helpers\nasync fn main() effects { Async, Network } {let result = await helpers.other()}").unwrap();
    let out = cli(
        dir,
        &["build", "main.shiki", "--target", "js", "--format=json"],
    );
    let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["code"], "SHK-B001", "{diag}");
    assert!(
        diag["span"]["file"]
            .as_str()
            .unwrap()
            .ends_with("helpers.shiki")
    );
}

#[test]
#[ignore = "requires Node.js 24"]
fn adr0100_pure_formats_and_projections_match_the_interpreter() {
    // std.msgpack and std.protobuf rely on the IEEE 754 helpers of
    // std.bytes; std.geo must terminate for huge eastings.
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let source = r#"import std.msgpack as mp
import std.protobuf as pb
import std.geo
import std.bytes

fn run() -> Result[Unit, String] effects { Console } {
  let v = mp.Dict([(mp.Str("x"), mp.Float(1.5)), (mp.Str("y"), mp.Float32(-0.25)), (mp.Str("n"), mp.Int(-33)), (mp.Str("b"), mp.Bin([1, 2]))])
  let packed = mp.encode(v)?
  println(packed)
  println(mp.decode(packed)? == v)
  let s = pb.parse_proto("syntax = \"proto3\"; message R { int64 id = 1; double v = 2; float f = 3; repeated sint32 d = 4; }")?
  let m = pb.VMessage("R", [("id", pb.VInt(150)), ("v", pb.VFloat(3.7)), ("f", pb.VFloat(0.5)), ("d", pb.VList([pb.VInt(-1), pb.VInt(2)]))])
  let wire = pb.encode_message(s, m)?
  println(wire)
  println(pb.decode_message(s, "R", wire)? == m)
  let xy = geo.project(geo.epsg(32654)?, geo.lat_lon(35.6812, 139.7671)?)?
  println((xy.easting * 1000.0).round())
  println(geo.unproject(geo.epsg(3857)?, geo.Projected { easting: 1e25, northing: 0.0 })?.lat)
  println(bytes.f32_from_le([0, 0, 128, 127]))
  println(bytes.f64_to_be(1.0))
  Ok(())
}

fn main() effects { Console } { println(run()) }
"#;
    fs::write(dir.join("formats.shiki"), source).unwrap();
    let run = |target| success(cli(dir, &["run", "formats.shiki", "--target", target]));
    let expected = run("interpreter");
    assert!(expected.ends_with("Ok(())\n"), "{expected}");
    assert!(expected.contains("388433375\n"), "{expected}");
    assert_eq!(run("js"), expected);
}

#[test]
fn float_byte_helpers_lower_to_javascript() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("f.shiki"),
        "import std.bytes\nfn main() effects { Console } { println(bytes.f64_to_le(1.5)) }\n",
    )
    .unwrap();
    success(cli(
        dir,
        &["build", "f.shiki", "--target", "js", "-o", "out.mjs"],
    ));
    let code = fs::read_to_string(dir.join("out.mjs")).unwrap();
    assert!(code.contains("floatBytes(\"Bytes.f64_to_le\""));
    assert!(code.contains("function floatBytes("));
}

#[test]
#[ignore = "requires Node.js 24"]
fn standard_traits_js_review_regressions() {
    let temp = tempdir().unwrap();
    let dir = temp.path();

    // P0-4: cross-module nominal keys with identical short names must not
    // collide in JS key interning.
    fs::write(
        dir.join("a.shiki"),
        "@derive(Eq, Hash)\npub enum Tag { A }\n",
    )
    .unwrap();
    fs::write(
        dir.join("b.shiki"),
        "@derive(Eq, Hash)\npub enum Tag { A }\n",
    )
    .unwrap();
    fs::write(
        dir.join("intern.shiki"),
        r#"
import a
import b
fn main() effects { Console } {
  let sa = Set.new().insert(a.Tag.A)
  let sb = Set.new().insert(b.Tag.A)
  for x in sa { match x { a.Tag.A => println("a") } }
  for x in sb { match x { b.Tag.A => println("b") } }
}
"#,
    )
    .unwrap();
    let interp = success(cli(
        dir,
        &["run", "intern.shiki", "--target", "interpreter"],
    ));
    let js = success(cli(dir, &["run", "intern.shiki", "--target", "js"]));
    assert_eq!(interp, "a\nb\n");
    assert_eq!(js, interp);

    // P0-5: recursive Ord.cmp must trigger SHK-R005 call depth limit on JS
    // instead of a V8 stack overflow.
    fs::write(
        dir.join("rec_ord.shiki"),
        r#"
@derive(Eq)
struct Bad { x: Int }
impl Ord for Bad {
  fn cmp(self: Bad, other: Bad) -> Int {
    if self < other { -1 } else { 0 }
  }
}
fn main() effects { Console } {
  println(Bad { x: 1 } < Bad { x: 2 })
}
"#,
    )
    .unwrap();
    let out = cli(
        dir,
        &["run", "rec_ord.shiki", "--target", "js", "--format=json"],
    );
    assert!(!out.status.success());
    let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["code"], "SHK-R005", "{diag}");

    // P0-5 (BinaryHeap.iter): recursive Ord.cmp through heap.iter() must also
    // trigger SHK-R005 on JS instead of a V8 stack overflow.
    // Push(1), Push(2), Push(3) only compare with 1 (no recursion); `h.iter()`
    // pops 1 and sifts 2 against 3, triggering recursive `h.iter().count()`.
    fs::write(
        dir.join("rec_heap_iter.shiki"),
        r#"
@derive(Eq)
struct Bad { x: Int }
impl Ord for Bad {
  fn cmp(self: Bad, other: Bad) -> Int {
    if self.x == 1 || other.x == 1 {
      self.x.cmp(other.x)
    } else {
      let h = BinaryHeap.min().push(Bad { x: 1 }).push(Bad { x: 2 }).push(Bad { x: 3 })
      h.iter().count()
    }
  }
}
fn wrap(n: Int) -> Int {
  if n > 0 { wrap(n - 1) } else {
    let h = BinaryHeap.min().push(Bad { x: 1 }).push(Bad { x: 2 }).push(Bad { x: 3 })
    h.iter().count()
  }
}
fn main() effects { Console } {
  println(wrap(8))
}
"#,
    )
    .unwrap();
    let out = cli(
        dir,
        &[
            "run",
            "rec_heap_iter.shiki",
            "--target",
            "js",
            "--format=json",
        ],
    );
    assert!(!out.status.success());
    let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["code"], "SHK-R005", "{diag}");

    // P0-6: Map.range_inclusive on nominal keys with non-alphabetical Ord
    // fields must match Interpreter (structural key order).
    fs::write(
        dir.join("range_ord.shiki"),
        r#"
@derive(Eq, Hash, Ord)
struct K { z: Int, a: Int }
fn main() effects { Console } {
  let m = Map.new().insert(K { z: 2, a: 1 }, "first").insert(K { z: 1, a: 2 }, "second")
  println(m.range_inclusive(K { z: 2, a: 1 }, K { z: 1, a: 2 }).collect())
}
"#,
    )
    .unwrap();
    let interp = success(cli(
        dir,
        &["run", "range_ord.shiki", "--target", "interpreter"],
    ));
    let js = success(cli(dir, &["run", "range_ord.shiki", "--target", "js"]));
    assert_eq!(js, interp);

    // P1-4: dyn Error and dyn Display match Interpreter on JS.
    fs::write(
        dir.join("dyn_std.shiki"),
        r#"
struct E1 { m: String }
impl Error for E1 { fn message(self: E1) -> String { self.m } }
struct E2 { m: String, c: String }
impl Error for E2 {
  fn message(self: E2) -> String { self.m }
  fn source(self: E2) -> Option[String] { Some(self.c) }
}
fn main() effects { Console } {
  let xs: Array[dyn Error] = [E1 { m: "a" }, E2 { m: "b", c: "c" }]
  for e in xs { println((e.message(), e.source())) }
}
"#,
    )
    .unwrap();
    let interp = success(cli(
        dir,
        &["run", "dyn_std.shiki", "--target", "interpreter"],
    ));
    let js = success(cli(dir, &["run", "dyn_std.shiki", "--target", "js"]));
    assert_eq!(interp, "(\"a\", None)\n(\"b\", Some(\"c\"))\n");
    assert_eq!(js, interp);

    // P1-7: deferred generic static hook rolled back on JS fails cleanly with
    // SHK-R003 instead of an uncaught TypeError; std.uuid now works on JS (#432).
    fs::write(
        dir.join("uuid_parse.shiki"),
        r#"
import std.uuid
fn read[T: Parse](s: String) -> Result[T, T.Error] { T.parse(s) }
fn main() effects { Console } {
  let r: Result[uuid.UUID, String] = read("00000000-0000-0000-0000-000000000000")
  println(r.is_ok())
}
"#,
    )
    .unwrap();
    assert_eq!(
        success(cli(dir, &["run", "uuid_parse.shiki", "--target", "js"])),
        "true\n"
    );
    fs::write(
        dir.join("svgdoc.shiki"),
        r#"
pub struct SvgDoc { text: String }
impl Parse for SvgDoc {
  type Error = String
  fn parse(s: String) -> Result[SvgDoc, String] {
    Ok(SvgDoc { text: Plot.to_svg(s)? })
  }
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("deferred_parse.shiki"),
        r#"
import svgdoc
fn read[T: Parse](s: String) -> Result[T, T.Error] { T.parse(s) }
fn main() effects { Console } {
  let r: Result[svgdoc.SvgDoc, String] = read("")
  println(r.is_ok())
}
"#,
    )
    .unwrap();
    let out = cli(
        dir,
        &[
            "run",
            "deferred_parse.shiki",
            "--target",
            "js",
            "--format=json",
        ],
    );
    assert!(!out.status.success());
    let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["code"], "SHK-R003", "{diag}");
    assert!(
        diag["message"]
            .as_str()
            .unwrap()
            .contains("not supported on the JavaScript target"),
        "{diag}"
    );
}

/// `Fs.replace_text` and `Fs.replace_bytes` (ADR 0178) check the grants,
/// limits and paths as the interpreter does, keep the permissions of the
/// file they replace and leave no temporary file behind.
#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires Node.js 24"]
fn replace_matches_the_interpreter() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("replace.shiki"),
        r#"
async fn main() effects { Async, FileSystem, Console } {
  println(await Fs.replace_text("a.txt", "new あ"))
  println(await Fs.read_text("a.txt"))
  println(await Fs.replace_text("a.txt", ""))
  println(await Fs.replace_text("missing.txt", "x"))
  println(await Fs.replace_text("sub/b.txt", "deep"))
  println(await Fs.replace_text("nodir/c.txt", "x"))
  println(await Fs.replace_text("sub", "x"))
  println(await Fs.replace_text(".", "x"))
  println(await Fs.replace_text("../a.txt", "x"))
  println(await Fs.replace_text("big.txt", "x".repeat(65)))
  println(await Fs.replace_bytes("bin", [1, 2, 255]))
  println(await Fs.read_bytes("bin"))
  println(await Fs.replace_bytes("bad", [256]))
  println(await Fs.list("."))
}
"#,
    )
    .unwrap();
    for (name, policy) in [
        (
            "unified",
            r#"{"files":{"root":"w","allow":["read","create","modify"]},"file_limit":64}"#,
        ),
        (
            "modify",
            r#"{"files":{"root":"w","allow":["read","modify"]},"file_limit":64}"#,
        ),
        ("read", r#"{"files":{"root":"w","allow":["read"]}}"#),
    ] {
        fs::write(dir.join(format!("{name}.json")), policy).unwrap();
        let run = |target: &str| {
            let w = dir.join("w");
            let _ = fs::remove_dir_all(&w);
            fs::create_dir_all(w.join("sub")).unwrap();
            fs::write(w.join("a.txt"), "old").unwrap();
            fs::set_permissions(w.join("a.txt"), fs::Permissions::from_mode(0o640)).unwrap();
            fs::write(w.join("sub/b.txt"), "b").unwrap();
            let out = success(cli(
                dir,
                &[
                    "run",
                    "replace.shiki",
                    "--target",
                    target,
                    "--policy",
                    &format!("{name}.json"),
                ],
            ));
            let mut files: Vec<_> = fs::read_dir(&w)
                .unwrap()
                .map(|e| {
                    let e = e.unwrap();
                    let mode = e.metadata().unwrap().permissions().mode() & 0o777;
                    format!("{} {mode:o}", e.file_name().to_string_lossy())
                })
                .collect();
            files.sort();
            (out, files, fs::read_to_string(w.join("a.txt")).unwrap())
        };
        let expected = run("interpreter");
        assert_eq!(run("js"), expected, "{name}");
    }
}

/// The regex size limit (ADR 0179) sits where the 64-bit interpreter puts
/// it. The place depends on the pointer width, so the conformance fixture
/// stays far from it and the exact boundary is checked here.
#[test]
#[ignore = "requires Node.js 24"]
fn regex_size_limit_matches_the_interpreter() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("limit.shiki"),
        r#"
import std.regex
fn main() effects { Console } {
  for p in ["\\w{20}", "\\w{21}", "a{32761}", "a{32762}", ".{1048}", ".{1049}", "\\pL{24}", "\\pL{25}", "a{1000}{30}", "a{1000}{40}", "(?i)\\w{20}", "[a-z]{3000}"] {
    println(p + " " + regex.is_match(p, "x").to_string())
  }
}
"#,
    )
    .unwrap();
    let run = |target| success(cli(dir, &["run", "limit.shiki", "--target", target]));
    let expected = run("interpreter");
    assert!(
        expected.contains(
            "\\w{21} Err(\"invalid or oversized regex: compiled regex exceeds size limit of 1048576 bytes\")"
        ),
        "{expected}"
    );
    assert_eq!(run("js"), expected);
}

/// The standard library's limits of ADR 0221 (JSON and CSV text, std.bytes,
/// Array.filled) and the input-sized std.data tables of ADR 0246 sit where the
/// interpreter puts them, with the same errors.
#[test]
#[ignore = "requires Node.js 24"]
fn standard_limits_match_the_interpreter() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("limits.shiki"),
        r#"import std.bytes
import std.csv
import std.serde

struct A { a: Int }

fn main() effects { Console } {
  let mut parts: Array[String] = []
  for i in 0..<20000 { parts = parts.push("{\"id\":" + i.to_string() + ",\"tags\":[1.5,true,null]}") }
  let doc = "[" + parts.join(",") + "]"
  println(doc.byte_len())
  println(serde.get_path(serde.parse_json(doc).unwrap(), "/19999/id"))
  println(serde.parse_json("[" + "[" + "0,".repeat(524287) + "0]," + "[" + "0,".repeat(524287) + "0]]"))
  let mut big = "\""
  for _ in 0..<16 { big = big + "x".repeat(1048576) }
  println(serde.parse_json(big + "\""))
  let lenient: Result[A, String] = Json.decode_lenient("{\"a\":1,\"skip\":[" + "0,".repeat(524287) + "0]}")
  println(lenient)
  let row = "12345678,abcdefghij,0.123456789,2026-12-16,true\n"
  let mut block = ""
  for _ in 0..<1000 { block = block + row }
  let mut text = "a,b,c,d,e\n"
  for _ in 0..<120 { text = text + block }
  println(Csv.records(text, csv.options()).unwrap().len())
  let ones = "1\n".repeat(524288)
  println(Csv.columns("k\n" + ones + ones + ones, ',').unwrap()[0].1.len())
  let empty = Csv.columns("a,b\n" + ",\n".repeat(524288) + ",", ',').unwrap()
  println((empty[1].1.len(), empty[1].1[524288]))
  let mut s = ""
  for _ in 0..<16 { s = s + "é".repeat(524288) }
  println(bytes.utf8(s).unwrap().len())
  println(bytes.utf8(s + "x"))
  println(Array.filled(16777216, 0).len())
  println(Array.from_fn(1048577, fn(i: Int) { i })[1048576])
}
"#,
    )
    .unwrap();
    let run = |target| success(cli(dir, &["run", "limits.shiki", "--target", target]));
    let expected = run("interpreter");
    assert_eq!(
        expected,
        "708891\nOk(Some(Int(19999)))\nErr(\"too many values\")\nErr(\"JSON input exceeds 16 MiB\")\nOk(A { a: 1 })\n120001\n1572864\n(524289, None)\n16777216\nErr(\"byte limit exceeded\")\n16777216\n1048576\n"
    );
    assert_eq!(run("js"), expected);
}

#[test]
#[ignore = "requires Node.js 24"]
fn field_updates_mutate_in_place_and_preserve_shared_copies() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("field_push.shiki"),
        r#"
struct Bag { items: Array[Int], n: Int }
struct Outer { inner: Bag }

pub fn grow(n: Int) -> Int { filled(n).items.len() }

fn filled(n: Int) -> Bag {
  let mut b = Bag { items: [], n: 0 }
  for i in 0..<n {
    b.items = b.items.push(i)
    b.n += 1
  }
  b
}

fn main() effects { Console } {
  let mut b = filled(100000)
  let snap_bag = b
  let snap_items = b.items
  b.items = b.items.push(999999)
  b.n += 1
  let mut o = Outer { inner: Bag { items: [1], n: 1 } }
  let snap_outer = o
  o.inner.items = o.inner.items.push(2)
  o.inner.items = o.inner.items.push(3)
  println((b.items.len(), b.n, snap_bag.items.len(), snap_bag.n, snap_items.len(), o.inner.items.len(), snap_outer.inner.items.len()))
}
"#,
    )
    .unwrap();
    success(cli(
        dir,
        &[
            "build",
            "field_push.shiki",
            "--target",
            "js",
            "-o",
            "push.mjs",
        ],
    ));
    let start = std::time::Instant::now();
    let out = Command::new("node")
        .arg(dir.join("push.mjs"))
        .output()
        .unwrap();
    assert_eq!(
        success(out),
        "(100001, 100001, 100000, 100000, 100000, 3, 1)\n"
    );
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
    grows_linearly(dir, "push.mjs", 25000);
    let direct_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/conformance/direct-field-updates.shiki"
    );
    let expected = success(cli(dir, &["run", direct_path, "--target", "interpreter"]));
    let actual = success(cli(dir, &["run", direct_path, "--target", "js"]));
    assert_eq!(actual, expected);
}

/// ADR 0385. The engine has its own tables. The stability policy of Unicode
/// fixes the result for characters that its version has assigned.
#[test]
#[ignore = "requires Node.js 24"]
fn normalization_matches_the_interpreter() {
    let dir = tempdir().unwrap();
    let dir = dir.path();
    let fixture = include_str!("fixtures/native_basic/normalization.shiki");
    fs::write(dir.join("forms.shiki"), fixture).unwrap();
    assert_eq!(
        success(cli(dir, &["run", "forms.shiki", "--target", "js"])),
        success(cli(dir, &["run", "forms.shiki"]))
    );

    let rows = normalization::rows();
    fs::write(dir.join("rows.json"), serde_json::to_vec(&rows).unwrap()).unwrap();
    let known = node(
        dir,
        r#"import fs from "node:fs";
const rows = JSON.parse(fs.readFileSync("rows.json", "utf8"));
console.log(JSON.stringify(rows.map(row => !/\p{Cn}/u.test(row.join("")))));"#,
    );
    let known: Vec<bool> = serde_json::from_str(&known).unwrap();
    let rows: Vec<_> = rows
        .into_iter()
        .zip(known)
        .filter_map(|(row, known)| known.then_some(row))
        .collect();
    assert!(rows.len() > 8000, "{}", rows.len());
    fs::write(dir.join("rows.shiki"), normalization::program(&rows)).unwrap();
    assert_eq!(
        success(cli(dir, &["run", "rows.shiki", "--target", "js"])),
        "0\n"
    );
}

/// The chunks of `normalization.mjs` against the engine's own `normalize`. Chunks of
/// one unit try every place in the official rows where a text can be cut.
#[test]
#[ignore = "requires Node.js 24"]
fn normalization_in_chunks_matches_the_whole_text() {
    let dir = tempdir().unwrap();
    let dir = dir.path();
    let rows = normalization::rows();
    fs::write(dir.join("rows.json"), serde_json::to_vec(&rows).unwrap()).unwrap();
    let runtime = include_str!("../src/backend/javascript/normalization.mjs");
    fs::write(
        dir.join("part.js"),
        runtime.split_once("\nexport {").unwrap().0,
    )
    .unwrap();
    assert_eq!(
        node(
            dir,
            r#"import fs from "node:fs";
const part = fs.readFileSync("part.js", "utf8"), chunk = "NORMAL_CHUNK = 8192";
const load = n => new Function(part.replace(chunk, "NORMAL_CHUNK = " + n)
  + "return { normalized, isNormalized, exchangePacket };")();
if (!part.includes(chunk)) throw new Error("no chunk size");
const rows = JSON.parse(fs.readFileSync("rows.json", "utf8"));
const forms = ["NFC", "NFD", "NFKC", "NFKD"];
let wrong = 0;
const check = (js, s) => {
  for (const form of forms) {
    const whole = s.normalize(form);
    if (js.normalized(s, form) !== whole || js.isNormalized(s, form) !== (whole === s)) wrong++;
  }
};
for (const size of [1, 2]) for (const row of rows) for (const s of new Set(row)) check(sized(size), s);
function sized(size) { return (sized[size] ??= load(size)); }
for (let i = 0; i < rows.length; i += 700)
  for (let c = 0; c < 5; c++) {
    const joined = rows.slice(i, i + 700).map(row => row[c]).join("");
    for (const size of [7, 8192]) check(sized(size), joined);
  }
// Kirat Rai vowels compose backwards but are no marks. The parity of a run
// decides its result, as with the Jamo of Hangul.
const hard = ["\u{16d63}", "\u{16d67}", "\u{16d68}", "\u{16d69}", "\u1100", "\u1161", "\u11a8",
  "\uac00", "\u314f", "\uff9e", "\u0e33", "a", "\u0327", "\u0301", "\u0344", "\u{1d15e}", "\ufdfa"];
let seed = 7;
const random = n => (seed = (seed * 1103515245 + 12345) & 0x7fffffff) % n;
for (let i = 0; i < 20000; i++) {
  let s = "";
  for (let n = random(12) + 1; n--;) s += hard[random(hard.length)];
  check(sized(1 + i % 3), s);
}

const js = load(8192);
// A conversion stops at the limit instead of building 11.5 MB.
const normalize = String.prototype.normalize;
let built = 0;
String.prototype.normalize = function (form) {
  const text = normalize.call(this, form);
  built += text.length;
  return text;
};
if (js.normalized("\ufdfa".repeat(349525), "NFKD") !== null || built > 2_000_000) wrong++;
String.prototype.normalize = normalize;
// The normal forms of these are longer than a string can be.
for (const s of ["\ufdfa".repeat(1 << 25), "\u0344".repeat(1 << 28), "a" + "\u0344".repeat(1 << 28)])
  if (js.isNormalized(s, "NFKD")) wrong++;
if (js.isNormalized("a" + "\u0323".repeat(100_000) + "\u0301", "NFC")) wrong++;
if (!js.isNormalized("q" + "\u0323".repeat(100_000) + "\u0301", "NFC")) wrong++;

// The packets that shiki-providers refuses.
const packet = (...fields) => Uint8Array.from(fields.flatMap(f => {
  const data = typeof f === "string" ? [...new TextEncoder().encode(f)] : f;
  return [data.length & 255, data.length >> 8, 0, 0, ...data];
}));
const good = packet("unicode", "normalize", "NFKC", "①");
if (js.exchangePacket(good).join() !== "0,49") wrong++;
const refused = [packet("unicode", "normalize", "NFKC"), packet("unicode", "normalize", "NFKC", "a", ""),
  packet("unicode", "normalize", "nfkc", "a"), packet("unicode", "casefold", "NFKC", "a"),
  packet("unicode", "normalize", "NFKC", [255]), Uint8Array.of(...good, 0)];
for (let n = 0; n < good.length; n++) refused.push(good.subarray(0, n));
for (const p of refused) if (js.exchangePacket(p).join() !== "1") wrong++;
console.log(wrong);"#,
        )
        .trim(),
        "0"
    );
}

/// The same limits in a program: an early `Err`, and a check that answers for
/// a text whose normal form the engine cannot build.
#[test]
#[ignore = "requires Node.js 24"]
fn normalization_of_a_growing_text_is_bounded() {
    let dir = tempdir().unwrap();
    let dir = dir.path();
    let source = r#"import std.text

fn main() effects { Console } {
  let s = "\u{FDFA}"
  println(text.nfkd(s.repeat(349525)))
  println(text.nfkd(s.repeat(31775)).map(fn(t) { t.byte_len() }))
  println(text.nfd(s.repeat(349525)).map(fn(t) { t.byte_len() }))
  let huge = Array.filled(128, s.repeat(262144)).join("")
  println((text.is_nfkd(huge), text.is_nfkc(huge), text.is_nfd(huge), text.is_nfc(huge)))
}
"#;
    fs::write(dir.join("grow.shiki"), source).unwrap();
    assert_eq!(
        success(cli(dir, &["run", "grow.shiki", "--target", "js"])),
        "Err(\"normalization input or output exceeds 1 MiB\")\nOk(1048575)\nOk(1048575)\n(false, false, true, true)\n"
    );
}

#[test]
fn interval_elementary_matches_interpreter() {
    let dir = tempdir().unwrap();
    let dir = dir.path();
    fs::write(
        dir.join("interval_elementary.shiki"),
        include_str!("fixtures/wasm_compute/interval_elementary.shiki"),
    )
    .unwrap();
    let expected = success(cli(
        dir,
        &[
            "run",
            "interval_elementary.shiki",
            "--target",
            "interpreter",
        ],
    ));
    let actual = success(cli(
        dir,
        &["run", "interval_elementary.shiki", "--target", "js"],
    ));
    assert_eq!(actual, expected);
}

#[test]
fn js_host_grants_are_per_invocation() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("guest.shiki"), r#"
pub async fn draw(n: Int) -> Result[Array[Int], String] effects { Async, Random } { await Random.bytes(n) }
pub async fn uuid() -> Result[String, String] effects { Async, Random } { await Uuid.v4() }
pub async fn get(key: String) -> Result[Option[String], String] effects { Async, Environment } { await Env.get(key) }
pub async fn entries() -> Result[Array[(String, String)], String] effects { Async, Environment } { await Env.list() }
pub async fn now() -> Result[Int, String] effects { Async, Clock } { await Clock.now_millis() }
async fn main() effects { Async, Environment, Random, Clock, Console } {
  println(await Env.get("SHIKI_JS_A"))
  println(await Env.list())
  println(await Random.bytes(0))
  println(await Clock.now_millis())
  println(await Clock.monotonic_nanos())
}
"#).unwrap();
    success(cli(
        dir,
        &[
            "build",
            "guest.shiki",
            "--target",
            "js",
            "--bindings",
            "typescript",
            "-o",
            "pkg",
        ],
    ));
    let types = fs::read_to_string(dir.join("pkg/index.d.ts")).unwrap();
    for field in [
        "random?: boolean",
        "clock?: boolean",
        "environment?: ReadonlyArray<string>",
    ] {
        assert_eq!(types.matches(field).count(), 6);
    }
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import { draw, uuid, get, entries, now } from "./pkg/index.js";
const denied = op => ({tag:"Err", error:"permission denied: " + op});
for (const host of [undefined, {}, {random:false}]) {
  assert.deepEqual(await draw(2, host), denied("Random.bytes"));
  assert.deepEqual(await uuid(host), denied("Uuid.v4"));
}
const random = {random:true};
const sample = await draw(65536, random);
assert.equal(sample.value.length, 65536);
assert(sample.value.every(b => b >= 0n && b <= 255n));
for (const n of [-1, 65537]) assert.match((await draw(n, random)).error, /0\.\.65536/);
assert.match((await uuid(random)).value, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
assert.deepEqual(await draw(1), denied("Random.bytes"));
assert.deepEqual(await now({clock:false}), denied("Clock.now_millis"));
assert((await now()).value > 0n);
assert((await now({clock:null,files:null,body_limit:null})).value > 0n);
await assert.rejects(draw(1,{random:1}), TypeError);
await assert.rejects(now({clock:"false"}), TypeError);
process.env.SHIKI_JS_A = "alpha";
process.env.SHIKI_JS_B = "";
delete process.env.SHIKI_JS_C;
const env = {environment:["SHIKI_JS_B","SHIKI_JS_A","SHIKI_JS_A","SHIKI_JS_C"]};
assert.deepEqual(await entries(env), {tag:"Ok",value:[["SHIKI_JS_A","alpha"],["SHIKI_JS_B",""]]});
assert.deepEqual((await get("SHIKI_JS_C",env)).value,{tag:"None"});
assert.deepEqual((await get("SHIKI_JS_A",env)).value,{tag:"Some",value:"alpha"});
assert.deepEqual(await get("PATH",env),denied("Env.get"));
assert.deepEqual(await entries(),denied("Env.list"));
await assert.rejects(entries({environment:["A=B"]}), TypeError);
process.env.SHIKI_JS_A = "あ".repeat(22000);
assert.match((await entries(env)).error,/64 KiB/);
assert.match((await get("SHIKI_JS_A",env)).error,/64 KiB/);
await assert.rejects(entries({environmnt:[]}), /unknown JS policy field/);
await assert.rejects(entries({stream_limit:20}), /restriction/);
await assert.rejects(entries({sqlite:false}), /denial/);
"#,
    );
    fs::write(
        dir.join("policy.json"),
        r#"{"environment":["SHIKI_JS_A"],"random":true,"clock":false,"sqlite":true}"#,
    )
    .unwrap();
    success(cli(
        dir,
        &["build", "guest.shiki", "--target", "js", "-o", "guest.mjs"],
    ));
    let mut cli_run = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cli_run.args(["run", "guest.shiki", "--target", "js"]);
    let mut standalone = Command::new("node");
    standalone.arg("guest.mjs");
    for cmd in [&mut cli_run, &mut standalone] {
        let out = cmd
            .current_dir(dir)
            .env("SHIKI_JS_A", "ok")
            .args(["--policy", "policy.json"])
            .output()
            .unwrap();
        // The shared entry runner must leave policy loading to the host entry.
        assert_eq!(
            String::from_utf8_lossy(&out.stderr)
                .matches("warning: ignoring unsupported JS policy grant: sqlite")
                .count(),
            1,
            "{out:?}"
        );
        assert_eq!(
            success(out),
            "Ok(Some(\"ok\"))\nOk([(\"SHIKI_JS_A\", \"ok\")])\nOk([])\nErr(\"permission denied: Clock.now_millis\")\nErr(\"permission denied: Clock.monotonic_nanos\")\n"
        );
    }
}

#[test]
fn js_http_preserves_wire_values_and_enforces_limits() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("send.shiki"), r#"
pub async fn send(addr: String, path: String, headers: Array[(String, String)], body: Array[Int]) -> Result[(Int, Array[(String, String)], Array[Int]), String] effects { Async, Network } {
  await Http.request(addr, "POST", path, headers, body)
}
"#).unwrap();
    success(cli(
        dir,
        &["build", "send.shiki", "--target", "js", "-o", "send.mjs"],
    ));
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import { send } from "./send.mjs";
const denied = op => ({tag:"Err", error:"permission denied: " + op});
import http from "node:http";
let hits = 0;
const server = http.createServer(async (req,res) => {
  hits++;
  if (req.url === "/wait") return;
  assert.equal(req.url,"/a/../b?x=1");
  assert.equal(req.method,"POST");
  assert.equal(req.headers.host,"example.test");
  assert.deepEqual(req.headersDistinct["x-test"],["first","second"]);
  const chunks = [];
  for await (const c of req) chunks.push(c);
  assert.deepEqual([...Buffer.concat(chunks)], [255,0]);
  res.writeHead(418, {"Set-Cookie":["a=b","c=d"],"Content-Encoding":"gzip"});
  res.end(Buffer.from([0,255,128]));
});
await new Promise(resolve => server.listen(0,"127.0.0.1",resolve));
try {
  const addr = "127.0.0.1:" + server.address().port;
  const grant = {network:[addr]};
  const call = host => send(addr,"/a/../b?x=1",[["Host","example.test"],["x-test","first"],["X-Test","second"]],[255,0],host);
  assert.deepEqual(await call({}),denied("Http.request"));
  assert.deepEqual(await send("localhost:80","/",[],[],grant),denied("Http.request"));
  assert.match((await call({...grant,body_limit:1})).error,/HTTP body exceeds/);
  assert.match((await send(addr,"/",[["Content-Length","1"]],[],grant)).error,/reserved/);
  assert.match((await send(addr,"http://example.test",[],[],grant)).error,/origin-form/);
  assert.equal(hits,0);
  const [status, headers, body] = (await call(grant)).value;
  assert.equal(status,418n);
  assert.deepEqual(headers.filter(([k])=>k==="set-cookie"),[["set-cookie","a=b"],["set-cookie","c=d"]]);
  assert.deepEqual(body,[0n,255n,128n]);
  assert.match((await call({...grant,receive_limit:2})).error,/oversized/);
  assert.match((await send(addr,"/wait",[],[],{...grant,timeout_ms:40})).error,/timeout/);
} finally {
  server.closeAllConnections();
  server.close();
}
"#,
    );
}

#[test]
fn js_policy_classifies_fields_even_for_pure_entry_points() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("main.shiki"), "fn main() {}").unwrap();
    success(cli(
        dir,
        &["build", "main.shiki", "--target", "js", "-o", "main.mjs"],
    ));
    for (policy, message, ok) in [
        (r#"{"rnadom":true}"#, "rnadom", false),
        (r#"{"sqlite":true}"#, "warning:", true),
        (
            r#"{"processes":[],"listen":[],"databases":{}}"#,
            "warning:",
            true,
        ),
        (r#"{"clock":"false"}"#, "SHK-I005", false),
        (r#"{"random":null}"#, "SHK-I005", false),
        (r#"{"environment":[1]}"#, "SHK-I005", false),
        (r#"{"body_limit":0}"#, "SHK-I005", false),
        (
            r#"{"files":{"root":".","allow":["bad"]}}"#,
            "SHK-I005",
            false,
        ),
        (r#"{"sqlite":false}"#, "denial", false),
        (r#"{"idle_timeout_ms":10}"#, "restriction", false),
    ] {
        fs::write(dir.join("p.json"), policy).unwrap();
        for out in [
            cli(
                dir,
                &["run", "main.shiki", "--target", "js", "--policy", "p.json"],
            ),
            Command::new("node")
                .current_dir(dir)
                .args(["main.mjs", "--policy", "p.json"])
                .output()
                .unwrap(),
        ] {
            assert_eq!(out.status.success(), ok, "{out:?}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains(message),
                "{out:?}"
            );
        }
    }
}

#[test]
fn js_missing_primitives_fail_at_the_call_site() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    for (op, call) in [
        ("Eis.impedance", "Eis.impedance([0], [1.0], 1.0)"),
        ("Cnn.batch", "Cnn.batch(1, [1], [1.0])"),
    ] {
        let source = format!("fn main() effects {{ Console }} {{ println({call}) }}");
        fs::write(dir.join("main.shiki"), source).unwrap();
        let out = cli(
            dir,
            &["build", "main.shiki", "--target", "js", "--format=json"],
        );
        assert!(!out.status.success());
        let d: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(d["code"], "SHK-B001", "{d}");
        assert!(d["message"].as_str().unwrap().contains(op), "{d}");
        assert!(
            d["span"]["file"].as_str().unwrap().ends_with("main.shiki"),
            "{d}"
        );
    }
    fs::write(
        dir.join("main.shiki"),
        r#"import std.compress
import std.crypto
fn main() effects { Console } {
  println(compress.gzip_decompress(compress.gzip_compress([1, 255]).unwrap()))
  println(crypto.hmac_sha256([1], [2]).unwrap().len())
}"#,
    )
    .unwrap();
    assert_eq!(
        success(cli(dir, &["run", "main.shiki", "--target", "js"])),
        "Ok([1, 255])\n32\n"
    );
}

/// The fixtures of `wasm_compute.rs`, without a Stage 2 (#1077, #1082-#1084).
#[test]
fn js_shares_the_wasm_gc_codecs_and_solvers() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wasm_compute");
    std::thread::scope(|s| {
        for name in [
            "zstd",
            "pde",
            "pde_operators",
            "sparse_direct",
            "sparse_builtins",
            "formats",
            "samples",
            "raster",
            "safetensors",
            "safetensors_files",
            "column_scale",
        ] {
            let root = &root;
            s.spawn(move || {
                let file = format!("{name}.shiki");
                let expected = success(cli(root, &["run", &file]));
                let actual = success(cli(root, &["run", &file, "--target", "js"]));
                for (i, (a, b)) in actual.lines().zip(expected.lines()).enumerate() {
                    assert_eq!(a, b, "{name}, line {}", i + 1);
                }
                assert_eq!(actual.len(), expected.len(), "{name}");
            });
        }
    });
}

/// `read_dataset` and `inspect_file` under a policy, for each h5py fixture.
/// File grants need `/proc/self/fd`.
#[cfg(target_os = "linux")]
#[test]
fn js_reads_hdf5_files() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../shiki-interpreter/tests/fixtures/hdf5");
    let mut files = Vec::new();
    for entry in fs::read_dir(fixtures).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "h5") {
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            fs::copy(&path, dir.join(&name)).unwrap();
            files.push(name);
        }
    }
    files.sort();
    assert_eq!(files.len(), 11);
    fs::write(
        dir.join("main.shiki"),
        r#"import std.hdf5
async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console } {
  for file in await Cli.args()? {
    println(file)
    let listing = await hdf5.inspect_file(file)
    println(listing)
    if let Ok(all) = listing {
      for d in all.datasets.take(40) { println(await hdf5.read_dataset(file, d.path)) }
    }
  }
  println(await hdf5.read_dataset("missing.h5", "/x"))
  Ok(())
}
"#,
    )
    .unwrap();
    fs::write(dir.join("policy.json"), r#"{"read_root": "."}"#).unwrap();
    let run = |target: &str| {
        let mut args = vec!["run", "main.shiki", "--target", target];
        args.extend(["--policy", "policy.json", "--"]);
        args.extend(files.iter().map(String::as_str));
        success(cli(dir, &args))
    };
    let (expected, actual) = (run("interpreter"), run("js"));
    for (i, (a, b)) in actual.lines().zip(expected.lines()).enumerate() {
        assert_eq!(a, b, "line {}", i + 1);
    }
    assert_eq!(actual.len(), expected.len());
}

/// A program holds what it reaches of the modules of its own calls, and
/// nothing of others.
#[test]
fn js_output_has_only_the_modules_it_calls() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let marks = [
        ("shared", "function sharedOp("),
        ("compress", "function compFail("),
        ("zstd", "function zstdOp("),
        ("science", "function sciFail("),
        ("hdf5", "function hdf5Op("),
        ("raster", "function rasterBytes("),
        ("pixels", "function pixelOp("),
        ("safetensors", "const safetensorsOp ="),
        ("linalg", "function linearIndex("),
        ("sparse", "function sparseOp("),
        ("calendar", "function calendarOp("),
        ("zones", "TZ_DATA"),
        ("regex", "function regexOp("),
        ("digest", "function digestOp("),
        ("exact", "function exactOp("),
        ("crypto", "function cryptoOp("),
        ("serde", "function serdeParseJson("),
        ("database", "function dbTask("),
        ("documents", "function fmtCharge("),
    ];
    for (import, call, modules) in [
        ("", "1 + 1", &[][..]),
        // The name of a runtime function in a string is no call of it.
        (
            "",
            r#""sharedOp(hdf5Op, sharedOp(scienceOp, sharedOp(zstdOp, sharedOp(rasterOp, sharedOp(pixelOp, sharedOp(safetensorsOp, linearOp( sparseOp( compressOp(""#,
            &[],
        ),
        (
            "",
            r#""calendarOp(\"Calendar.format calendarOp( regexOp( digestOp( exactOp( cryptoOp( serdeParseJson( tensorFactor( dbTask.bind( \"Toml. \"Yaml.""#,
            &[],
        ),
        ("std.compress", "compress.gzip_compress([1])", &["compress"]),
        (
            "std.compress",
            "compress.zstd_compress([1])",
            &["shared", "compress", "zstd"],
        ),
        (
            "std.sparse",
            "sparse.csr(1, 1, [0, 1], [0], [1.0])",
            &["linalg"],
        ),
        (
            "std.sparse",
            "Linear.sparse_ordering((1, 1, [0, 1], [0], [1.0]), 0)",
            &["linalg", "sparse"],
        ),
        (
            "std.netcdf",
            "netcdf.decode([1])",
            &["shared", "compress", "science"],
        ),
        (
            "std.hdf5",
            "hdf5.inspect([1])",
            &["shared", "compress", "science", "hdf5"],
        ),
        (
            "std.image",
            "image.decode([1])",
            &["shared", "compress", "raster"],
        ),
        (
            "std.image",
            "image.rgb(1, 1, [1, 2, 3])",
            &["shared", "compress", "raster", "pixels"],
        ),
        (
            "std.safetensors",
            "safetensors.load([1], \"x\")",
            &["shared", "safetensors"],
        ),
    ] {
        let import = if import.is_empty() {
            String::new()
        } else {
            format!("import {import}\n")
        };
        let source = format!("{import}fn main() effects {{ Console }} {{ println({call}) }}\n");
        fs::write(dir.join("main.shiki"), source).unwrap();
        success(cli(
            dir,
            &["build", "main.shiki", "--target", "js", "-o", "main.mjs"],
        ));
        let code = fs::read_to_string(dir.join("main.mjs")).unwrap();
        for (name, mark) in marks {
            let count = usize::from(modules.contains(&name));
            assert_eq!(code.matches(mark).count(), count, "{name} in {call}");
        }
        success(
            Command::new("node")
                .current_dir(dir)
                .arg("main.mjs")
                .output()
                .unwrap(),
        );
    }
}

/// Both JSON readers in one program: their error classes share a name.
#[test]
fn js_shared_json_reader_keeps_its_own_scope() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("main.shiki"),
        r#"import std.safetensors
import std.serde
struct P { x: Int }
fn main() effects { Console } {
  println(safetensors.load([2, 0, 0, 0, 0, 0, 0, 0, 123, 33], "x"))
  println(serde.parse_json("{!"))
  println(serde.parse_json("[1, 2.5]"))
  let p: Result[P, String] = Json.decode("{\"x\": }")
  println(p)
}
"#,
    )
    .unwrap();
    let expected = success(cli(dir, &["run", "main.shiki"]));
    let actual = success(cli(dir, &["run", "main.shiki", "--target", "js"]));
    assert_eq!(actual, expected);
}

#[test]
fn js_verifies_asymmetric_jwt_and_jwks() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("jwt_test.shiki"),
        include_str!("fixtures/jwt.shiki"),
    )
    .unwrap();
    assert_eq!(
        success(cli(
            dir.path(),
            &["run", "jwt_test.shiki", "--target", "js"]
        )),
        "jwt ok\n"
    );
}

#[test]
fn js_nullable_policy_fields_use_defaults() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("main.shiki"),
        r#"async fn main() effects { Async, Clock, Console } {
      println((await Clock.now_millis()).is_ok())
    }"#,
    )
    .unwrap();
    success(cli(
        dir,
        &["build", "main.shiki", "--target", "js", "-o", "main.mjs"],
    ));
    fs::write(
        dir.join("p.json"),
        r#"{"clock":null,"body_limit":null,"files":null,"read_root":null}"#,
    )
    .unwrap();
    let run = || {
        Command::new("node")
            .current_dir(dir)
            .args(["main.mjs", "--policy", "p.json"])
            .output()
            .unwrap()
    };
    assert_eq!(success(run()), "true\n");
    assert_eq!(
        success(cli(
            dir,
            &["run", "main.shiki", "--target", "js", "--policy", "p.json"]
        )),
        "true\n"
    );
    fs::write(dir.join("p.json"), r#"{"clock":42}"#).unwrap();
    let out = run();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && err.contains("SHK-I005") && !err.contains("TypeError"),
        "{err}"
    );
}

#[test]
fn parquet_round_trip_matches_interpreter() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("table.shiki"), r#"import std.parquet as pq
import std.data as data

fn main() -> Result[Unit, String] effects { Console } {
  let df = data.frame([
    data.Ints(data.nullable("id", [Some(9223372036854775807), None, Some(-3), Some(-3)])),
    data.Floats(data.series("x", [-0.0, 1.25, -2.0, 1.25])),
    data.Strings(data.nullable("s", [Some("日本"), Some(""), None, Some("日本")])),
    data.Bools(data.nullable("b", [Some(false), Some(true), None, Some(true)])),
  ])?
  for codec in [pq.Uncompressed, pq.Gzip] {
    for dict in [false, true] {
      let options = pq.WriteOptions { compression: codec, dictionary: dict, metadata: [("units", "m")] }
      let t = pq.decode(pq.encode_frame(df, options)?)?
      assert t.rows == 4 && t.metadata_value("units") == Some("m")
      assert t.schema[0].nullable && !t.schema[1].nullable
      assert pq.to_frame(t)? == df
      println(data.to_csv(pq.to_frame(t)?)?)
    }
  }
  println(pq.decode([256]))
  println(pq.decode([80, 65, 82, 49]))
  Ok(())
}
"#).unwrap();
    let run = |target| success(cli(dir.path(), &["run", "table.shiki", "--target", target]));
    let reference = run("interpreter");
    assert!(reference.contains("9223372036854775807"));
    assert_eq!(run("js"), reference);
}

/// Basic methods of a known builtin type need no dispatch by name (#1149).
/// Receivers and arguments run once and in order, also those that the result
/// ignores. A missing value stays apart from `()`, and keys keep their
/// equality.
#[test]
#[ignore = "requires Node.js 24"]
fn known_builtin_methods_are_direct_and_keep_their_order() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let source = r#"@derive(Eq, Hash)
struct Key { a: Int, b: String }
fn say[T](x: T, s: String) -> T effects { Console } { println(s); x }
fn half(n: Int) -> Result[Int, String] { if n % 2 == 0 { Ok(n / 2) } else { Err("odd " + n.to_string()) } }
fn order() effects { Console } {
  let m = Map.from([(1, "one"), (2, "two")])
  println(say(m, "map").get(say(1, "key")).unwrap_or(say("none", "default")))
  println(say(m, "map").get(say(3, "key")).unwrap_or(say("none", "default")))
  println(say([4, 5], "array").get(say(1, "index")).unwrap_or(say(0, "default")))
  println((say([4, 5], "array").len(), say(m, "map").is_empty(), say(m, "map").contains_key(say(2, "key"))))
  println((half(say(4, "half")).unwrap_or(say(9, "default")), half(3).unwrap_or(say(9, "default"))))
  println((half(4).is_ok(), half(3).is_err(), m.get(1).is_some(), m.get(9).is_none()))
}
fn loops(n: Int) -> (Int, Int, Int) {
  let mut m: Map[Int, Int] = Map.new()
  for i in 0..<n { m = m.insert(i % 7, m.get(i % 7).unwrap_or(0) + i) }
  let xs = m.values().collect()
  let mut t = 0
  for i in 0..<xs.len() + 3 { t = t * 3 + xs.get(i).unwrap_or(-1) }
  let old = m
  m = m.insert(0, -1)
  (t, m.get(0).unwrap(), old.get(0).unwrap())
}
fn main() effects { Console } {
  order()
  println(loops(50))
  let units = Map.from([("a", ())])
  println((units.get("a"), units.get("b"), units.get("a").is_some(), units.get("a").unwrap_or(()), units.get("b").unwrap_or(())))
  let flags = Map.from([(true, 'a'), (false, 'b')])
  let words = Map.from([("1", 1), ("a", 2)])
  println((flags.get(1 > 2).unwrap_or('c'), words.get("1").unwrap_or(0), words.get("b").unwrap_or(0), words.contains_key("a")))
  let keys = Map.from([(Key { a: 1, b: "x" }, Some(1)), (Key { a: 2, b: "y" }, None)])
  println((keys.get(Key { a: 1, b: "x" }), keys.get(Key { a: 2, b: "y" }), keys.get(Key { a: 2, b: "z" }).unwrap_or(Some(5))))
  println((Set.from([(1, "a"), (2, "b")]).contains((2, "b")), Set.from([1, 2]).contains(3), Set.from([1, 1]).len()))
  let xs = [10, 20, 30]
  println((xs.get(-1), xs.get(3), xs.get(9007199254740993), xs.get(Int.MIN).unwrap_or(7), xs.get(2).unwrap()))
  println(([1].len() + [2, 3].len(), Map.from([(1, [1, 2])]).get(1).unwrap_or([]).len()))
  println(half(5).unwrap_or(1))
  println(xs.get(3).unwrap())
}
"#;
    fs::write(dir.join("known.shiki"), source).unwrap();
    let expected = cli(dir, &["run", "--target", "interpreter", "known.shiki"]);
    let actual = cli(
        dir,
        &["run", "--target", "js", "--pipeline", "core", "known.shiki"],
    );
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    assert!(text(&expected.stdout).lines().count() >= 30, "{expected:?}");
    assert_eq!(text(&actual.stdout), text(&expected.stdout));
    assert_eq!(text(&actual.stderr), text(&expected.stderr));
    assert_eq!(actual.status.code(), expected.status.code());
    let code = emitted(dir, source, "core");
    for name in [
        "len",
        "get",
        "contains_key",
        "contains",
        "unwrap_or",
        "is_some",
        "is_empty",
    ] {
        assert!(
            !code.contains(&format!(", \"{name}\", [")),
            "{name}\n{code}"
        );
    }
}

/// The files of one JavaScript library, built on every pipeline that takes it
/// and as a TypeScript package. Returns the imports of the modules.
fn library(dir: &Path, files: &[(&str, &str)], pipelines: &[&str]) -> Vec<String> {
    for (path, source) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }
    let build = |output: &str, extra: &[&str]| {
        let mut args = vec!["build", "lib.shiki", "--target", "js", "-o", output];
        args.extend(extra);
        success(cli(dir, &args));
    };
    let mut imports = vec![];
    for pipeline in pipelines {
        let output = format!("{pipeline}.mjs");
        build(&output, &["--pipeline", pipeline]);
        imports.push(format!("./{output}"));
    }
    build("typed", &["--bindings", "typescript"]);
    imports.push("./typed/index.js".into());
    imports
}

#[test]
fn exports_tell_same_named_types_of_two_modules_apart() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let modules = library(
        dir,
        &[
            (
                "x.shiki",
                "pub struct Model { pub a: Int }\npub fn initial() -> Model { Model { a: 1 } }",
            ),
            (
                "y.shiki",
                "pub struct Model { pub a: Int }\npub fn initial() -> Model { Model { a: 2 } }",
            ),
            (
                "lib.shiki",
                "import x\nimport y\npub struct Only { pub m: x.Model }
pub fn first() -> x.Model { x.initial() }
pub fn second() -> y.Model { y.initial() }
pub fn sum(p: Only, q: y.Model) -> Int { p.m.a * 10 + q.a }",
            ),
        ],
        &["auto", "core"],
    );
    for module in modules {
        let out = node(
            dir,
            &format!(
                "import * as m from '{module}'; import assert from 'node:assert/strict';
assert.deepEqual(m.first(), {{ a: 1n }}); assert.deepEqual(m.second(), {{ a: 2n }});
assert.equal(m.sum({{ m: {{ a: 3 }} }}, {{ a: 4n }}), 34n);
assert.throws(() => m.sum({{ m: {{ a: 'x' }} }}, {{ a: 4n }}), TypeError); console.log('ok');"
            ),
        );
        assert_eq!(out, "ok\n", "{module}");
    }
    let types = fs::read_to_string(dir.join("typed/index.d.ts")).unwrap();
    for line in [
        "export interface x_Model {",
        "export interface x_ModelInput {",
        "export interface y_Model {",
        // Only a name that collides takes the module path.
        "export interface Only {\n  readonly m: x_Model;\n}",
        "export interface OnlyInput {\n  readonly m: x_ModelInput;\n}",
        "declare function $api2(p: OnlyInput, q: y_ModelInput): bigint;",
    ] {
        assert!(types.contains(line), "{line}\n{types}");
    }
    assert!(!types.contains("interface Model"), "{types}");
}

#[test]
fn exports_qualify_nested_modules_enums_and_input_names() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let modules = library(
        dir,
        &[
            (
                "a/b.shiki",
                "pub struct Model { pub n: Int }\npub enum State { On, Off(Int) }",
            ),
            (
                "c/b.shiki",
                "pub struct Model { pub s: String }\npub enum State { Up(String), Down }",
            ),
            ("a_b.shiki", "pub struct Model { pub f: F64 }"),
            ("r.shiki", "pub struct Row { pub v: Bool }"),
            ("s.shiki", "pub struct RowInput { pub w: Bool }"),
            (
                "lib.shiki",
                "import a.b as p\nimport c.b as q\nimport a_b\nimport r\nimport s
pub struct Model { pub root: Bool }
pub type Alias = p.Model
pub fn one(m: Alias) -> Int { m.n }
pub fn two(m: q.Model) -> String { m.s }
pub fn three(m: a_b.Model) -> Model { Model { root: m.f > 1.0 } }
pub fn four(s: p.State) -> q.State { match s { p.State.On => q.State.Down, p.State.Off(n) => q.State.Up(n.to_string()) } }
pub fn five(x: r.Row) -> s.RowInput { s.RowInput { w: x.v } }",
            ),
        ],
        &["auto", "core"],
    );
    for module in modules {
        let out = node(
            dir,
            &format!(
                "import * as m from '{module}'; import assert from 'node:assert/strict';
assert.equal(m.one({{ n: 3 }}), 3n); assert.equal(m.two({{ s: 't' }}), 't');
assert.deepEqual(m.three({{ f: 1.5 }}), {{ root: true }});
assert.deepEqual(m.four({{ tag: 'On' }}), {{ tag: 'Down' }});
assert.deepEqual(m.four({{ tag: 'Off', value: 2n }}), {{ tag: 'Up', value: '2' }});
assert.throws(() => m.four({{ tag: 'Down' }}), TypeError);
assert.deepEqual(m.five({{ v: true }}), {{ w: true }}); console.log('ok');"
            ),
        );
        assert_eq!(out, "ok\n", "{module}");
    }
    let types = fs::read_to_string(dir.join("typed/index.d.ts")).unwrap();
    for name in [
        // `a_b.Model` and `a.b.Model` need `$`, which Shiki names cannot have.
        "interface a$b$Model ",
        "interface a_b$Model ",
        "interface c_b_Model ",
        // A type of the entry module keeps its name.
        "interface Model ",
        "interface ModelInput ",
        "type a_b_State ",
        "type c_b_State ",
        // `Row` also declares `RowInput`.
        "interface r_Row ",
        "interface s_RowInput ",
        "interface s_RowInputInput ",
    ] {
        assert_eq!(types.matches(name).count(), 1, "{name}\n{types}");
    }
}

#[test]
fn generic_exports_are_skipped_with_a_warning() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let source = "pub fn same[T](x: T) -> T { x }
pub fn pair[A, B](a: A, b: B) -> (A, B) { (a, b) }
pub fn one() -> Int { same(1) }";
    fs::write(dir.join("lib.shiki"), source).unwrap();
    let warning = "lib.shiki:1:8: warning[SHK-B009]: skipped generic export 'same'";
    for (args, module) in [
        (vec!["-o", "auto.mjs"], "./auto.mjs"),
        (vec!["-o", "core.mjs", "--pipeline", "core"], "./core.mjs"),
        (
            vec!["-o", "typed", "--bindings", "typescript"],
            "./typed/index.js",
        ),
    ] {
        let mut command = vec!["build", "lib.shiki", "--target", "js"];
        command.extend(&args);
        let out = cli(dir, &command);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        success(out);
        assert!(stderr.contains(warning), "{stderr}");
        assert_eq!(stderr.matches("SHK-B009").count(), 2, "{stderr}");
        assert_eq!(
            node(
                dir,
                &format!("import * as m from '{module}'; console.log(Object.keys(m), m.one())")
            ),
            "[ 'one' ] 1n\n"
        );
    }
    let types = fs::read_to_string(dir.join("typed/index.d.ts")).unwrap();
    assert!(!types.contains("same"), "{types}");

    // JSON output keeps the warning apart from the result.
    let out = cli(
        dir,
        &[
            "build",
            "lib.shiki",
            "--target",
            "js",
            "-o",
            "json.mjs",
            "--format=json",
        ],
    );
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stderr)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["code"], "SHK-B009");
    assert_eq!(lines[0]["severity"], "warning");
    assert_eq!(lines[0]["span"]["startByte"], 7);
    let stdout = success(out);
    // The Stage 2 route of a standalone file prints no build result.
    if !has_stage2() {
        let built: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(built["exports"], serde_json::json!(["one"]));
    }

    // `main` alone also makes the module useful.
    fs::write(
        dir.join("app.shiki"),
        "pub fn same[T](x: T) -> T { x }\nfn main() effects { Console } { println(same(2)) }",
    )
    .unwrap();
    let out = cli(
        dir,
        &["build", "app.shiki", "--target", "js", "-o", "app.mjs"],
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("SHK-B009"));
    success(out);
    let run = Command::new("node")
        .current_dir(dir)
        .arg("app.mjs")
        .output();
    assert_eq!(success(run.unwrap()), "2\n");

    // Without a concrete export the module would be empty.
    fs::write(dir.join("only.shiki"), "pub fn same[T](x: T) -> T { x }").unwrap();
    for pipeline in ["auto", "core"] {
        let args = [
            "build",
            "only.shiki",
            "--target",
            "js",
            "--pipeline",
            pipeline,
        ];
        let out = cli(dir, &args);
        assert!(!out.status.success(), "{pipeline}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("only.shiki:1:8: error[SHK-B001]") && stderr.contains("generic export"),
            "{stderr}"
        );
        assert!(!dir.join("only.js").exists());
    }
}

/// Whether the CLI has Stage 2, which packages with a Codec-bound method need.
fn has_stage2() -> bool {
    cfg!(shiki_embedded_stage2)
        || std::env::var_os("SHIKI_STAGE2_BIN").is_some()
        || std::env::var_os("SHIKI_TEST_JS_STAGE2").is_some()
}

#[test]
fn codec_methods_encode_and_decode_like_free_functions() {
    if !has_stage2() {
        return;
    }
    let temp = tempdir().unwrap();
    let dir = temp.path();
    // The program of #1171.
    fs::write(
        dir.join("exact.shiki"),
        "pub struct Request { pub body: String }
impl Request {
  pub fn json[T: Codec](self: Self, value: T) -> Request { Request { body: Json.encode(value).unwrap() } }
}
pub fn send(ids: Array[Int]) -> Request { Request { body: \"\" }.json(ids) }
",
    )
    .unwrap();
    success(cli(
        dir,
        &["build", "exact.shiki", "--target", "js", "-o", "exact.mjs"],
    ));
    assert_eq!(
        node(
            dir,
            "import { send } from './exact.mjs'; console.log(send([1n, 2n]))"
        ),
        "{ body: '[1,2]' }\n"
    );

    fs::write(
        dir.join("all.shiki"),
        r#"@derive(Eq)
pub struct User { pub id: Int, pub name: String, pub tags: Array[String] }
@derive(Eq)
pub enum Event { Ping, Login(User), Move(Int, Int) }
struct Body { text: String }
impl Body {
  fn json[T: Codec](self: Self, value: T) -> String { self.text + Json.encode(value).unwrap() }
  fn pretty[T: Codec](self: Self, value: T) -> String { Json.encode_pretty(value).unwrap() }
  fn read[T: Codec](self: Self) -> Result[T, String] { Json.decode(self.text) }
  fn lenient[T: Codec](self: Self) -> Result[T, String] { Json.decode_lenient(self.text) }
  fn toml[T: Codec](self: Self, value: T) -> Result[T, String] { Toml.decode(Toml.encode(value)?) }
  fn yaml[T: Codec](self: Self, value: T) -> Result[T, String] { Yaml.decode(Yaml.encode(value)?) }
}
trait Sink { fn put[T: Codec](self: Self, value: T) -> String }
impl Sink for Body { fn put[T: Codec](self: Self, value: T) -> String { "put " + self.json(value) } }
struct Pair[A] { first: A }
impl[A] Pair[A] {
  fn with[T: Codec](self: Self, second: T, show: fn(A) -> String) -> String {
    show(self.first) + " " + Json.encode(second).unwrap()
  }
}
fn free[T: Codec](value: T) -> String { Json.encode(value).unwrap() }
fn user() -> User { User { id: 7, name: "日本 \"q\"", tags: ["a"] } }
pub fn login(u: User) -> Event { Event.Login(u) }
pub fn decode_user(text: String) -> Result[User, String] { Body { text }.read() }
pub fn encode[T: Codec](value: T) -> String { free(value) }
fn main() effects { Console } {
  let b = Body { text: "" }
  let u = user()
  println(b.json(u) == free(u))
  for line in [b.json([1, 2]), b.json(Event.Login(u)), b.json(Event.Move(1, 2)), b.json(Some(1.5)), b.pretty(u), b.put((1, 'x'))] {
    println(line)
  }
  println(Pair { first: 3 }.with([true], fn(n: Int) { n.to_string() }))
  println((b.toml(u) == Ok(u), b.yaml(u) == Ok(u), decode_user(free(u)) == Ok(u)))
  println(decode_user("{\"id\":true}").unwrap_err())
  let more: Result[User, String] = Body { text: "{\"id\":1,\"name\":\"n\",\"tags\":[],\"x\":0}" }.lenient()
  println(more.unwrap().name)
}
"#,
    )
    .unwrap();
    let expected = success(cli(dir, &["run", "all.shiki"]));
    assert!(expected.contains("(true, true, true)\n"), "{expected}");
    assert_eq!(
        success(cli(dir, &["run", "all.shiki", "--target", "js"])),
        expected
    );
    let out = cli(
        dir,
        &["build", "all.shiki", "--target", "js", "-o", "all.mjs"],
    );
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("all.shiki:26:8: warning[SHK-B009]: skipped generic export 'encode'"),
        "{out:?}"
    );
    success(out);
    assert_eq!(
        node(
            dir,
            "import * as m from './all.mjs'; import assert from 'node:assert/strict';
const u = { id: 1n, name: 'n', tags: ['t'] };
assert.deepEqual(m.login(u), { tag: 'Login', value: u });
assert.deepEqual(m.decode_user('{\"id\":1,\"name\":\"n\",\"tags\":[\"t\"]}'), { tag: 'Ok', value: u });
assert.equal(m.decode_user('[]').tag, 'Err');
assert.throws(() => m.login({ id: 1 }), TypeError); console.log(Object.keys(m).join());"
        ),
        "decode_user,login,main\n"
    );
}

/// A package that only Stage 2 compiles gets its bindings from Stage 2.
#[test]
fn codec_methods_bind_types_of_several_modules() {
    if !has_stage2() {
        return;
    }
    let temp = tempdir().unwrap();
    let dir = temp.path();
    for (path, source) in [
        (
            "api.shiki",
            "pub struct Model { pub a: Int }
pub struct Client { base: String }
impl Client {
  pub fn new(base: String) -> Client { Client { base } }
  pub fn post[T: Codec](self: Self, value: T) -> String { self.base + Json.encode(value).unwrap() }
}
",
        ),
        (
            "other.shiki",
            "pub struct Model { pub a: Int }
pub newtype Port = Int where self > 0 && self < 65536
pub struct Range { pub lo: Int, pub hi: Int, invariant lo <= hi }
",
        ),
        (
            "lib.shiki",
            "import api
import other
pub fn first(m: api.Model) -> String { api.Client.new(\"/x \").post(m) }
pub fn second(n: Int) -> other.Model { other.Model { a: n } }
pub fn port(p: other.Port) -> Int { p.value() }
pub fn width(r: other.Range, scale: U8) -> Int { (r.hi - r.lo) * Int.from(scale) }
pub fn at(xs: Array[Int], i: Int) -> Int { api.Client.new(\"\").post(xs).len() + xs[i] }
",
        ),
    ] {
        fs::write(dir.join(path), source).unwrap();
    }
    success(cli(
        dir,
        &["build", "lib.shiki", "--target", "js", "-o", "lib.mjs"],
    ));
    let source = fs::read_to_string(dir.join("lib.shiki")).unwrap();
    let at = source.find("xs[i]").unwrap() + 3;
    assert_eq!(
        node(
            dir,
            "import * as m from './lib.mjs'; import assert from 'node:assert/strict';
assert.equal(m.first({ a: 1 }), '/x {\"a\":1}'); assert.deepEqual(m.second(2), { a: 2n });
assert.equal(m.port({ value: 80 }), 80n); assert.throws(() => m.port({ value: 0 }), /constructor rejected/);
assert.equal(m.width({ lo: 2, hi: 5 }, 10), 30n);
assert.throws(() => m.width({ lo: 5, hi: 2 }, 1), /constructor rejected/);
assert.throws(() => m.width({ lo: 1, hi: 2 }, 256), RangeError);
// The generated codecs do not move a trap.
try { m.at([1], 4); } catch (e) { console.log(e.code, e.span); }"
        ),
        format!("SHK-R007 0:{at}:{}\n", at + 1)
    );
    // Map arguments must use the same tree representation as the Stage 2 prelude.
    fs::write(
        dir.join("map.shiki"),
        "import api\npub fn f(m: Map[String, Int]) -> Int { m.insert(\"a\", 1).len() }",
    )
    .unwrap();
    success(cli(
        dir,
        &["build", "map.shiki", "--target", "js", "-o", "map.mjs"],
    ));
    assert_eq!(
        node(
            dir,
            "import { f } from './map.mjs'; console.log(String(f(new Map())))"
        ),
        "1\n"
    );
    for (source, reason) in [
        (
            "import api\npub fn f() -> api.Client { api.Client.new(\"\") }",
            "boundary record Client has private fields",
        ),
        (
            "import api\npub fn f[T: Codec](x: T) -> String { api.Client.new(\"\").post(x) }",
            "generic export (use a concrete pub fn wrapper)",
        ),
    ] {
        fs::write(dir.join("bad.shiki"), source).unwrap();
        let out = cli(dir, &["build", "bad.shiki", "--target", "js"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains("bad.shiki:2:8: error[SHK-B001]"),
            "{stderr}"
        );
        assert!(stderr.contains(reason), "{stderr}");
        assert!(!dir.join("bad.js").exists());
    }
}

/// Core holds the fields of a record-style variant in the variant (ADR 0120),
/// but JavaScript sees `{ tag, value: { field } }` as from the host backends.
#[test]
fn record_variants_cross_the_boundary_with_their_field_names() {
    let msg = "@derive(Eq)
pub enum Msg { Move { x: Int, y: U8 }, One { only: Array[Msg] }, Pair(Int, Int), Stop }
pub fn mk() -> Msg { Msg.Move { x: 10, y: 20 } }
pub fn back(m: Msg) -> Msg { m }
pub fn f(m: Msg) -> Int {
  match m { Msg.Move { x, y } => x - Int.from(y), Msg.One { only } => only.len(), Msg.Pair(a, b) => a * b, Msg.Stop => 0 }
}
pub fn same(m: Msg) -> Bool { m == mk() }
";
    // Only Stage 2 compiles a package with a Codec-bound method.
    let codec = "struct Body { text: String }
impl Body { fn json[T: Codec](self: Self, value: T) -> String { self.text + Json.encode(value).unwrap() } }
pub fn text(xs: Array[Int]) -> String { Body { text: \"\" }.json(xs) }
";
    // An async function adds frame types after the declared ones.
    let wait = "async fn one() -> Int effects { Async } { 1 }
pub async fn later(m: Msg) -> Int effects { Async } { await one() + f(m) }
";
    let mut cases = vec![("host", msg.to_owned())];
    if has_stage2() {
        cases.push(("sync", format!("{msg}{codec}")));
        cases.push(("async", format!("{msg}{codec}{wait}")));
    }
    let temp = tempdir().unwrap();
    let dir = temp.path();
    for (name, source) in cases {
        let (file, module) = (format!("{name}.shiki"), format!("{name}.mjs"));
        fs::write(dir.join(&file), source).unwrap();
        success(cli(dir, &["build", &file, "--target", "js", "-o", &module]));
        let out = node(
            dir,
            &format!(
                "import * as m from './{module}'; import assert from 'node:assert/strict';
const move = {{ tag: 'Move', value: {{ x: 10n, y: 20n }} }};
assert.deepEqual(m.mk(), move); assert.equal(m.f(m.mk()), -10n); assert.equal(m.same(move), true);
assert.equal(m.f({{ tag: 'Move', value: {{ y: 1, x: 5 }} }}), 4n);
const one = {{ tag: 'One', value: {{ only: [move, {{ tag: 'Stop' }}] }} }};
assert.deepEqual(m.back(one), one); assert.equal(m.f(one), 2n);
assert.equal(m.f({{ tag: 'Pair', value: [2, 3] }}), 6n); assert.deepEqual(m.back({{ tag: 'Stop' }}), {{ tag: 'Stop' }});
assert.throws(() => m.f({{ tag: 'Move' }}), /invalid case of .*Msg/);
assert.throws(() => m.f({{ tag: 'Move', value: [1, 2] }}), /invalid Shiki .*Msg@Move/);
assert.throws(() => m.f({{ tag: 'Move', value: {{ x: 1 }} }}), /missing .*Msg@Move.y/);
assert.throws(() => m.f({{ tag: 'Move', value: {{ x: 1, y: 256 }} }}), RangeError);
if (m.text) assert.equal(m.text([1, 2]), '[1,2]');
if (m.later) assert.equal(await m.later(move), -9n);
console.log(Object.keys(m).length);"
            ),
        );
        let exports = match name {
            "host" => 4,
            "sync" => 5,
            _ => 6,
        };
        assert_eq!(out, format!("{exports}\n"), "{name}");
    }
}

/// `main` is an export even without `pub`, so the types it returns need their
/// constructors as well.
#[test]
fn a_private_main_returns_a_guarded_type_of_another_module() {
    if !has_stage2() {
        return;
    }
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(
        dir.join("other.shiki"),
        "pub newtype Port = Int where self > 0 && self < 65536
pub struct Range { pub lo: Int, pub hi: Int, invariant lo <= hi }
struct Body { text: String }
impl Body { fn json[T: Codec](self: Self, value: T) -> String { self.text + Json.encode(value).unwrap() } }
pub fn size(xs: Array[Int]) -> Int { Body { text: \"\" }.json(xs).len() }
",
    )
    .unwrap();
    for (name, result, value, shown) in [
        (
            "port",
            "Option[other.Port]",
            "other.Port.try_from(other.size([1, 2])).ok()",
            "{ value: 5n }",
        ),
        (
            "range",
            "Option[other.Range]",
            "other.Range.try_from(1, other.size([])).ok()",
            "{ lo: 1n, hi: 2n }",
        ),
    ] {
        let (file, module) = (format!("{name}.shiki"), format!("{name}.mjs"));
        fs::write(
            dir.join(&file),
            format!("import other\nfn main() -> {result} {{ {value} }}"),
        )
        .unwrap();
        success(cli(dir, &["build", &file, "--target", "js", "-o", &module]));
        assert_eq!(
            node(
                dir,
                &format!("import {{ main }} from './{module}'; console.log(main())")
            ),
            format!("{{ tag: 'Some', value: {shown} }}\n")
        );
    }
}

/// The three programs of #1170, with room for small additions.
#[test]
fn bundles_hold_what_the_program_reaches() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    for (source, limit, minified, call, absent) in [
        (
            "pub fn f() -> Int { 1 }",
            20_000,
            14_000,
            "assert.equal(lib.f(), 1n);",
            &[
                "function method(",
                "function showValue(",
                "class JsonReader",
            ][..],
        ),
        (
            "pub fn f(text: String) -> Array[Int] { Json.decode[Array[Int]](text).unwrap() }",
            66_000,
            44_000,
            r#"assert.deepEqual(lib.f("[1, 2]"), [1n, 2n]);
assert.throws(() => lib.f("{}"), e => e.code === "SHK-R003" && e.message.includes('called unwrap on Err("JSON byte 0: expected'));"#,
            &[
                "class CsvReader",
                "class UnitParser",
                "function formatCodec(",
                "function writeJson(",
                "function emptyQueue(",
                "function exactBinary(",
                "function fmPow(",
                "function fmSin(",
                "function soaValue(",
            ],
        ),
        (
            "import std.time\npub fn f(ms: Int) -> String { time.from_millis(ms).unwrap().format_with(\"%Y-%m-%d %H:%M\", \"Asia/Tokyo\").unwrap() }",
            130_000,
            100_000,
            r#"assert.equal(lib.f(1700000000000), "2023-11-15 07:13");"#,
            &["function calStrptime(", "function compDeflateRaw("],
        ),
    ] {
        fs::write(dir.join("lib.shiki"), source).unwrap();
        for (options, limit) in [(&[][..], limit), (&["--minify"], minified)] {
            let args = ["build", "lib.shiki", "--target", "js", "-o", "lib.mjs"];
            success(cli(dir, &[&args, options].concat()));
            let code = fs::read_to_string(dir.join("lib.mjs")).unwrap();
            assert!(code.len() < limit, "{} bytes: {source}", code.len());
            for name in absent {
                assert!(!code.contains(name), "{name}: {source}");
            }
            assert_eq!(code.contains("\n  // "), options.is_empty());
            node(
                dir,
                &format!(
                    "import assert from 'node:assert/strict';\nimport * as lib from './lib.mjs';\n{call}"
                ),
            );
        }
        // TypeScript packages must meet the same budgets and expose the same API.
        success(cli(
            dir,
            &[
                "build",
                "lib.shiki",
                "--target",
                "js",
                "--bindings",
                "typescript",
                "--minify",
                "-o",
                "pkg",
            ],
        ));
        let package = fs::read_to_string(dir.join("pkg/index.js")).unwrap();
        assert!(
            package.len() < minified,
            "{} bytes: {source}",
            package.len()
        );
        for name in absent {
            assert!(!package.contains(name), "{name}: {source}");
        }
        assert!(!package.contains("\n  // "));
        node(
            dir,
            &format!(
                "import assert from 'node:assert/strict';\nimport * as lib from './pkg/index.js';\n{call}"
            ),
        );
        if !has_stage2() {
            assert_eq!(
                package,
                fs::read_to_string(dir.join("lib.mjs"))
                    .unwrap()
                    .replace("lib.mjs.map", "index.js.map")
            );
        }
        fs::remove_dir_all(dir.join("pkg")).unwrap();
    }
}

#[test]
fn minified_modules_keep_text_and_positions() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let source = r#"// A comment.
pub fn texts() -> Array[String] {
  ["// not a comment", "/* nor  this */", "a  b\n  c", "`${x}`", "'\"\\", "式  🍎"]
}

pub fn later(n: Int) -> Int {
  let kept = "  // 2  "
  // Before the trap.
  n - 1 - -kept.len()
}

pub fn words(s: String) -> Array[String] { s.split_whitespace() }

fn main() effects { Console } {
  println(texts())
  println(1.5e-3)
  println(later(1))
}
"#;
    fs::write(dir.join("lib.shiki"), source).unwrap();
    let build = |name: &str, options: &[&str]| {
        let args = ["build", "lib.shiki", "--target", "js", "-o", name];
        success(cli(dir, &[&args, options].concat()));
        let run = Command::new("node").current_dir(dir).arg(name).output();
        success(run.unwrap())
    };
    let plain = build("plain.mjs", &[]);
    assert!(plain.contains("not a comment") && plain.ends_with("0.0015\n8\n"));
    assert_eq!(build("small.mjs", &["--minify"]), plain);
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import { SourceMap } from "node:module";
import { readFileSync } from "node:fs";
import * as plain from "./plain.mjs";
import * as small from "./small.mjs";
assert.deepEqual(small.texts(), plain.texts());
assert.equal(small.texts()[2], "a  b\n  c");
assert.deepEqual(small.words(" a\t\u3000b "), ["a", "b"]);
const least = -(1n << 63n);
const trap = lib => { try { lib.later(least); } catch (e) { return e; } };
assert.equal(trap(small).message, trap(plain).message);
for (const lib of [plain, small])
  assert(trap(lib).stack.includes("lib.shiki:9:3"), trap(lib).stack);
// Every generated line still has the position it had.
const positions = name => {
  const map = JSON.parse(readFileSync(name + ".map"));
  const lines = readFileSync(name, "utf8").split("\n");
  const found = new SourceMap(map);
  return lines.map((line, i) => found.findEntry(i, 0))
    .filter((entry, i) => entry.generatedLine === i)
    .map(entry => [entry.originalLine, entry.originalColumn]);
};
assert(positions("small.mjs").length > 20);
assert.deepEqual(positions("small.mjs"), positions("plain.mjs"));
"#,
    );
    for args in [
        &["build", "lib.shiki", "--target", "wasm-gc", "--minify"][..],
        &["run", "lib.shiki", "--target", "js", "--minify"],
    ] {
        let out = cli(dir, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("--minify"),
            "{out:?}"
        );
    }
    // The GPU routes start before the host reads the options, also with an
    // external Stage 2, which must not even start.
    for args in [
        &[
            "build",
            "lib.shiki",
            "--target",
            "js",
            "--webgpu",
            "--minify",
        ][..],
        &[
            "build",
            "lib.shiki",
            "--minify",
            "--webgpu",
            "--target",
            "wasm-gc",
        ],
        &["build", "lib.shiki", "--target", "gpu", "--minify"],
        &["run", "lib.shiki", "--target", "gpu", "--minify"],
        &["run", "lib.shiki", "--target", "js", "--webgpu", "--minify"],
    ] {
        for stage2 in [false, true] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
            cmd.current_dir(dir).args(args).env_remove("SHIKI_FRONTEND");
            if stage2 {
                cmd.env("SHIKI_STAGE2_BIN", dir.join("missing"));
            } else {
                cmd.env_remove("SHIKI_STAGE2_BIN");
            }
            let out = cmd.output().unwrap();
            assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
            assert!(
                String::from_utf8_lossy(&out.stderr)
                    .contains("--minify requires shiki build --target js without --webgpu"),
                "{args:?}: {out:?}"
            );
        }
    }
}

/// Node reads what the minifier leaves of each slash.
#[test]
fn minified_slashes_mean_the_same() {
    use shiki_compiler::compiler_host::js_output::assemble;
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let text = include_str!("fixtures/javascript/slashes.mjs");
    let (library, program) = text.split_at(text.find("export const").unwrap());
    fs::write(dir.join("plain.mjs"), text).unwrap();
    let short = assemble(library, program, true);
    assert!(short.runtime.len() < library.len());
    fs::write(dir.join("compact.mjs"), short.runtime + &short.program).unwrap();
    let long = assemble("", text, true).program;
    assert_eq!(long.lines().count(), text.lines().count());
    fs::write(dir.join("lines.mjs"), long).unwrap();
    node(
        dir,
        r#"
import assert from "node:assert/strict";
import { results } from "./plain.mjs";
assert.equal(results.length, 12);
assert.deepEqual(results[0], [3, 1, "a/b", "  kept  "]);
assert.deepEqual(results[4], [1, 2, "a  b", 4, 5, 1.5, 6]);
for (const name of ["compact", "lines"])
  assert.deepEqual((await import(`./${name}.mjs`)).results, results, name);
"#,
    );
}

/// The packed time zones, of which the interpreter reads the TZif files.
#[test]
fn packed_time_zones_match_the_interpreter() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let zones: Vec<_> = jiff_tzdb::available().map(|z| format!("{z:?}")).collect();
    assert!(zones.len() > 590);
    // From the first local mean times to years that only the rules cover.
    let source = format!(
        r#"import std.time
fn main() -> Result[Unit, String] effects {{ Console }} {{
  let mut line = ""
  for zone in [{}] {{
    line = zone
    for i in 0..<28 {{
      let ms = -4_000_000_000_000 + i * 271_828_182_845
      line = line + time.from_millis(ms)?.format_with(" %d%H%M%z%Z", zone)?
    }}
    println(line)
  }}
  Ok(())
}}
"#,
        zones.join(", ")
    );
    fs::write(dir.join("zones.shiki"), source).unwrap();
    let run = |target| success(cli(dir, &["run", "zones.shiki", "--target", target]));
    let (expected, actual) = std::thread::scope(|s| {
        let expected = s.spawn(|| run("interpreter"));
        (expected.join().unwrap(), run("js"))
    });
    assert_eq!(expected.lines().count(), zones.len());
    for (a, b) in actual.lines().zip(expected.lines()) {
        assert_eq!(a, b);
    }
    assert_eq!(actual.len(), expected.len());
}

const OPAQUE: &str = r#"import std.js.{Opaque}

pub struct Row { pub id: Int, pub name: String, pub xs: Array[F64] }
pub struct Model { pub rows: Array[Row], pub step: Int, secret: String }
pub struct Other { pub n: Int }
pub struct Pair { pub left: Opaque[Model], pub right: Option[Opaque[Model]] }

pub fn load(n: Int) -> Opaque[Model] {
  let rows = (0..<n).map(fn(i: Int) { Row { id: i, name: "row", xs: [1.0, 2.0] } }).collect()
  Opaque.new(Model { rows: rows, step: 0, secret: "s" })
}
pub fn size(m: Opaque[Model]) -> Int { m.value().rows.len() }
pub fn step(m: Opaque[Model]) -> Int { m.value().step }
pub fn same(m: Opaque[Model]) -> Opaque[Model] { m }
pub fn update(m: Opaque[Model], action: String) -> Opaque[Model] {
  let mut model = m.value()
  model.step += 1
  model.rows = model.rows.push(Row { id: model.step, name: action, xs: [] })
  model.rows[0].name = action
  model.rows[0].xs[0] = 9.0
  Opaque.new(model)
}
pub fn first(m: Opaque[Model]) -> Row { m.value().rows[0] }
pub fn other() -> Opaque[Other] { Opaque.new(Other { n: 1 }) }
pub fn many(ms: Array[Opaque[Model]]) -> (Int, Option[Opaque[Model]]) { (ms.len(), ms.first()) }
pub fn swap(p: Pair) -> Pair { Pair { left: p.right.unwrap_or(p.left), right: Some(p.left) } }
pub fn through(m: Opaque[Model], f: fn(Opaque[Model]) -> Opaque[Model]) -> Opaque[Model] { f(m) }
pub fn numbers() -> Opaque[Array[Int]] { Opaque.new([1, 2, 3]) }
pub fn push(m: Opaque[Array[Int]], x: Int) -> Opaque[Array[Int]] {
  let mut xs = m.value()
  xs = xs.push(x)
  xs[0] = x
  Opaque.new(xs)
}
pub fn read(m: Opaque[Array[Int]]) -> Array[Int] { m.value() }
"#;

/// ADR 0483: a handle has one identity, tells nothing and cannot be made.
#[test]
fn opaque_values_pass_as_handles() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("lib.shiki"), OPAQUE).unwrap();
    let build = ["build", "lib.shiki", "--target", "js"];
    success(cli(dir, &[&build[..], &["-o", "lib.mjs"]].concat()));
    success(cli(
        dir,
        &[&build[..], &["--minify", "-o", "small.mjs"]].concat(),
    ));
    success(cli(
        dir,
        &[&build[..], &["--bindings", "typescript", "-o", "pkg"]].concat(),
    ));
    let declarations = fs::read_to_string(dir.join("pkg/index.d.ts")).unwrap();
    for line in [
        "export interface Opaque<Name extends string> { readonly [opaque]: Name }",
        r#"declare function $api3(m: Opaque<"Model">): Opaque<"Model">;"#,
        r#"declare function $api4(m: Opaque<"Model">, action: string): Opaque<"Model">;"#,
        r#"  readonly right: Option<Opaque<"Model">>;"#,
    ] {
        assert!(declarations.contains(line), "{line}\n{declarations}");
    }
    assert!(!declarations.contains("secret") && !declarations.contains("interface Model"));
    for module in ["lib.mjs", "small.mjs", "pkg/index.js"] {
        node(
            dir,
            &format!(
                "import * as m from './{module}';\nimport * as twin from './{module}?twin';\n{OPAQUE_CHECKS}"
            ),
        );
    }
}

const OPAQUE_CHECKS: &str = r#"
import assert from "node:assert/strict";
const a = m.load(3), other = m.other();
assert.equal(m.same(a), a);
assert.equal(m.same(m.same(a)), a);
assert.equal(m.through(a, x => { assert.equal(x, a); return x; }), a);
assert.deepEqual(m.swap({ left: a, right: null }), { left: a, right: { tag: "Some", value: a } });
assert.equal(m.many([a, m.load(1)])[1].value, a);
// An update never reaches a handle that JavaScript holds.
const b = m.update(a, "add"), c = m.update(a, "again"), d = m.update(b, "third");
assert.notEqual(a, b);
assert.deepEqual([a, b, c, d].map(x => [m.size(x), m.step(x), m.first(x).name, m.first(x).xs[0]]),
  [[3n, 0n, "row", 1], [4n, 1n, "add", 9], [4n, 1n, "again", 9], [5n, 2n, "third", 9]]);
const xs = m.numbers(), ys = m.push(xs, 7), zs = m.push(xs, 8);
assert.deepEqual([xs, ys, zs].map(x => m.read(x)), [[1n, 2n, 3n], [7n, 2n, 3n, 7n], [8n, 2n, 3n, 8n]]);
// Nothing else is taken for one, and nothing in it can be read.
for (const [bad, actual] of [
  [null, "null"], [undefined, "undefined"], [1, "number"], [1n, "bigint"], ["x", "string"], [Symbol(), "symbol"],
  [() => 0, "function"], [other, "an opaque Shiki Other"], [xs, "an opaque Shiki Array[Int]"],
  ...[{}, [], { rows: [], step: 0n }, { ...a }, Object.create(a), new Proxy(a, {}), structuredClone(a),
    twin.load(3)].map(x => [x, "an object that this module did not make"]),
]) assert.throws(() => m.size(bad), { name: "TypeError", message: "expected an opaque Shiki Model, got " + actual });
assert(Object.isFrozen(a));
assert.deepEqual(Reflect.ownKeys(a), [Symbol.toStringTag]);
assert.equal(`${a}`, "[object Opaque<Model>]");
assert.equal(JSON.stringify(a), "{}");
// Constant time: 10,000 rows took 10 ms to convert (#1172).
const big = m.load(10000), start = performance.now();
for (let i = 0; i < 1000; i++) m.size(big);
assert((performance.now() - start) / 1000 < 0.1);
"#;

#[test]
fn opaque_names_are_not_ambiguous() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    for exports in [
        "pub fn f(m: js.Opaque[Int]) -> Opaque { Opaque { n: m.value() } }",
        "pub fn f(m: Opaque) -> js.Opaque[Int] { js.opaque(m.n) }",
    ] {
        let source = format!("import std.js\npub struct Opaque {{ pub n: Int }}\n{exports}\n");
        fs::write(dir.join("lib.shiki"), source).unwrap();
        let out = cli(
            dir,
            &["build", "lib.shiki", "--target", "js", "-o", "lib.mjs"],
        );
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("ambiguous binding name Opaque"), "{err}");
    }
}
