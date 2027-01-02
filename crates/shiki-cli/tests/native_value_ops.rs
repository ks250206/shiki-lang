//! Issue #611 on the shipped Stage 2 user route: `shiki_emit_v1` verifies
//! core.json and emits the object with `bridge_object`. Executables with the
//! `slot-sync` and `value-ops` passes on and off have the same output,
//! diagnostic, exit status and reference counts, also under ASan and UBSan.
#![cfg(all(unix, not(target_family = "wasm")))]
use object::{Object, ObjectSection, ObjectSymbol, RelocationTarget};
use shiki_interpreter::{check, ir};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

#[path = "../../shiki-interpreter/tests/native_cases/cells.rs"]
mod cells;
#[path = "../../shiki-interpreter/tests/native_cases/depths.rs"]
mod depths;

const PROGRAM: &str = r#"enum Color { Red, Green }
struct Item { name: String, color: Color, size: Option[Int] }
struct Box { items: Array[Item], first: Item }
fn item(k: Int, name: String) -> Item {
  let size = k * 3
  let color = if k % 2 == 0 { Color.Red } else { Color.Green }
  if k > 1 { Item { name, color, size: Some(size) } } else { Item { name, color, size: None } }
}
fn width(i: Item) -> Int { match i.size { Some(n) => n, None => 1 } }
fn find(b: Box, name: String) -> Int {
  let mut i = 0
  while i < b.items.len() {
    let it = b.items[i]
    if it.name == name && it.color == Color.Red { return width(it) + i }
    i += 1
  }
  0 - 1
}
fn both(b: Box) -> Array[Item] { [b.first, b.first] }
fn pick(b: Box, k: Int, tag: String) -> Item effects { Console } {
  let own = tag + "!"
  defer { println(own) }
  errdefer { println(b.first) }
  let at = k * 2
  let it = b.items[at]
  println(it.name + own)
  it
}
fn main() effects { Console } {
  let items = [item(0, "a"), item(1, "b"), item(2, "c"), item(3, "d")]
  let b = Box { items, first: items[3] }
  println(find(b, "c"))
  println(find(b, "d"))
  println(both(b))
  let say = fn(k: Int) { b.items[k].name + b.first.name }
  println(say(1) + say(2))
  println(pick(b, 1, "ok"))
  println(pick(b, 2, "bad"))
}
"#;

const CHILD: &str = "SHIKI_TEST_EMIT_DIR";

/// Emit in a process of its own: the route reads its passes from the
/// environment.
#[test]
fn emit_in_child() {
    let Some(dir) = std::env::var_os(CHILD) else {
        return;
    };
    let path: Vec<_> = dir
        .to_str()
        .unwrap()
        .chars()
        .map(|c| i64::from(u32::from(c)))
        .collect();
    // SAFETY: the vector outlives the call and the parent owns the directory.
    let status = unsafe { shiki_compiler::shiki_emit_v1(path.as_ptr(), path.len()) };
    let error = fs::read_to_string(Path::new(&dir).join("error.txt"));
    assert_eq!(status, 0, "{error:?}");
}

fn ok(cmd: &mut Command) -> Output {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{cmd:?}: {out:?}");
    out
}

fn emit(dir: &Path, core: &str, disable: &str) {
    emit_without(dir, core, ("SHIKI_NATIVE_OPT_DISABLE", disable));
}

fn emit_without(dir: &Path, core: &str, (passes, disable): (&str, &str)) {
    fs::create_dir(dir).unwrap();
    fs::write(dir.join("core.json"), core).unwrap();
    ok(Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "emit_in_child"])
        .env(CHILD, dir)
        .env(passes, disable));
}

/// Relocations to one runtime entry point.
fn calls(object: &[u8], name: &str) -> usize {
    let file = object::File::parse(object).unwrap();
    file.sections()
        .flat_map(|s| s.relocations())
        .filter(|(_, r)| {
            matches!(r.target(), RelocationTarget::Symbol(id)
                if file.symbol_by_index(id).unwrap().name().unwrap().trim_start_matches('_') == name)
        })
        .count()
}

#[test]
fn stage2_objects_agree_with_the_generic_path() {
    agree(&["-O2"]);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn stage2_objects_agree_under_sanitizers() {
    agree(&[
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ]);
}

/// Issue #1242. The stack program of the interpreter tests, on this route.
#[path = "../../shiki-interpreter/tests/support/array_stack_program.rs"]
mod array_stack_program;
use array_stack_program::STACKS;

#[test]
fn stacks_agree_with_the_generic_path() {
    stacks(&["-O2"]);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn stacks_agree_under_sanitizers() {
    stacks(&[
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ]);
}

fn stacks(flags: &[&str]) {
    let program = format!(
        "{STACKS}fn main() effects {{ Console }} {{
  for n in [1, 32, 33, 300] {{ all(n) }}
  snapshots(); aliases(); ranges(); empties(); underflow(40)
}}"
    );
    // The evaluator and the front end recurse deeply without optimizations.
    let front = std::thread::Builder::new().stack_size(256 << 20);
    let (input, expected) = front
        .spawn(move || {
            let ast = shiki_syntax::parse(&program).unwrap();
            let checked = check(&ast).unwrap();
            let mut expected = Vec::new();
            checked.run(&mut expected).unwrap_err();
            let mut core =
                ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
            // Stage 2 takes these functions from the prelude.
            for f in &mut core.functions {
                let name = &mut f.signature.item.name;
                match name.as_str() {
                    "pop" => *name = "<prelude>::array_pop".into(),
                    "unwrap" => *name = "<prelude>::option_unwrap".into(),
                    _ => {}
                }
            }
            for adt in &mut core.adts {
                if adt.item.name == "Or" {
                    adt.item.name = "<prelude>::WgOr".into();
                }
            }
            let sources = vec![("main.shiki", program.as_str()); core.source_file_count];
            let input = serde_json::json!({ "abi": 4, "sources": sources, "core": core });
            (input.to_string(), String::from_utf8(expected).unwrap())
        })
        .unwrap()
        .join()
        .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    for (name, disable) in [("generic", "value-ops"), ("fused", "")] {
        let dir = tmp.path().join(name);
        emit(&dir, &input, disable);
        ok(Command::new("cc")
            .current_dir(&dir)
            .args(["-std=c99", "-DSHIKI_EXPECTED_ABI=4"])
            .args(flags)
            .args(["program.o", "runtime.c", "-lm", "-o", "app"]));
        // Without counters the runtime takes its shortest paths.
        for counts in [false, true] {
            let mut app = Command::new(dir.join("app"));
            if counts {
                app.env("SHIKI_NATIVE_COUNTS", "1");
            }
            let out = app.output().unwrap();
            let stderr = String::from_utf8(out.stderr).unwrap();
            assert_ne!(out.status.code(), Some(0), "{name}");
            assert!(stderr.contains("called unwrap on None"), "{name}: {stderr}");
            assert!(!stderr.contains("Sanitizer"), "{name}: {stderr}");
            assert_eq!(String::from_utf8(out.stdout).unwrap(), expected, "{name}");
            if counts {
                balanced(&stderr);
            }
        }
    }
}

fn count(stderr: &str, key: &str) -> u64 {
    let tail = stderr.split(key).nth(1).unwrap();
    let digits = tail.split(|c: char| !c.is_ascii_digit()).next();
    digits.unwrap().parse().unwrap()
}

fn execute(dir: &Path, flags: &[&str]) -> (Option<i32>, String, String) {
    let exe = dir.join("app");
    ok(Command::new("cc")
        .current_dir(dir)
        .args(["-std=c99", "-DSHIKI_EXPECTED_ABI=4"])
        .args(flags)
        .args(["program.o", "runtime.c", "-lm", "-lpthread", "-o"])
        .arg(&exe));
    let out = Command::new(&exe)
        .env("SHIKI_BACKTRACE", "full")
        .env("SHIKI_NATIVE_COUNTS", "1")
        // Threads take part from the first element on.
        .env("SHIKI_DATA_GRAIN_NS", "0")
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// No reference leaks or dies twice. Returns the number of allocations.
fn balanced(stderr: &str) -> u64 {
    let count = |key| count(stderr, key);
    let allocations = count("alloc_count=");
    assert_eq!(allocations, count("free_count="));
    assert_eq!(
        allocations + count("retain_count="),
        count("release_count=")
    );
    allocations
}

/// Issue #1244: records of 18 scalars cross calls partly on the stack, rows
/// split at the index, and only the uses that need a box build one.
const AGGREGATES: &str = r#"struct V { x: F64, y: F64, z: F64 }
struct Hit { at: V, n: V, hue: V, t: F64, id: Int, lit: Bool, w: F32, eye: V, k: Int, q: F64 }
struct Ball { at: V, r: F64, hue: V }
fn add(a: V, b: V) -> V { V { x: a.x + b.x, y: a.y + b.y, z: a.z + b.z } }
fn dot(a: V, b: V) -> F64 { a.x * b.x + a.y * b.y + a.z * b.z }
fn hit(b: Ball, eye: V, i: Int) -> Hit {
  let t = dot(b.at, eye) - b.r
  Hit {
    at: add(b.at, eye), n: V { x: t, y: -t, z: 0.5 }, hue: add(b.hue, b.hue), t: t, id: i,
    lit: i % 2 == 0, w: 0.5.to_f32(), eye: add(eye, eye), k: 7 - i, q: -0.0
  }
}
fn shade(d: Int, h: Hit) -> F64 {
  if d > 0 { return shade(d - 1, h) + dot(h.n, h.hue) }
  let part = 840 / h.k
  let base = if h.lit { dot(h.at, h.eye) } else { h.t + h.w.to_f64() }
  base + part.to_f64() + h.q
}
fn show(h: Hit, names: Array[String]) -> Hit effects { Console } {
  let name = names[h.id % 3] + "!"
  defer { println(name) }
  println(h)
  h
}
fn main() effects { Console } {
  let v = V { x: 1.0, y: 0.25, z: -2.0 }
  let scene = [Ball { at: v, r: 0.5, hue: v }, Ball { at: add(v, v), r: 1.5, hue: v }]
  let names = ["a" + "b", "c" + "d", "e" + "f"]
  let mut kept: Array[Hit] = []
  let mut sum = 0.0
  for i in 0..<9 {
    let h = hit(scene[i % 2], add(v, V { x: i.to_f64(), y: 0.0, z: 1.0 }), i)
    if i == 3 { kept = kept.push(show(h, names)) }
    sum = sum + shade(i % 3, h)
    println(sum)
  }
  println(kept)
}
"#;

/// Issue #1245: a loop carries five arrays and two scalars of a state across
/// calls, writes scalars beside the arrays and strings of its rows, and shares
/// the state, a row and an array now and then. Handlers read all of them, in
/// the end because of an index out of bounds.
const STATES: &str = r#"struct Row { xs: Array[Int], name: String, k: Int, x: F64 }
struct State { a: Array[Int], b: Array[Int], c: Array[F64], rows: Array[Row], log: Array[String], n: Int, x: F64 }
fn set(xs: Array[Int], i: Int, v: Int) -> Array[Int] {
  let mut ys = xs
  ys[i] = v
  ys
}
fn step(s: State, i: Int) -> State {
  let k = i % 4
  let a = set(s.a, k, s.a[k] + i)
  let b = set(s.b, k, a[(k + 1) % 4] - s.b[k] % 7)
  let mut c = s.c
  c[k] = c[k] * 0.5 + i.to_f64()
  State { a: a, b: b, c: c, rows: s.rows, log: s.log, n: s.n + 1, x: s.x + c[k] }
}
fn age(rows: Array[Row], d: F64) -> Array[Row] {
  let mut rs = rows
  for i in 0..<rs.len() { rs[i] = Row { xs: rs[i].xs, name: rs[i].name, k: rs[i].k + 1, x: rs[i].x + d } }
  for i in 0..<rs.len() {
    if rs[i].k % 3 == 0 { rs[i] = Row { xs: rs[i].xs, name: rs[i].name, k: rs[i].k, x: -rs[i].x } }
    else { rs[i] = Row { xs: rs[i].xs, name: rs[i].name, k: rs[i].k + 2, x: rs[i].x } }
  }
  rs
}
fn run(start: State, rounds: Int, last: Int) -> State effects { Console } {
  let mut s = start
  for i in 0..<rounds {
    let before = s
    defer { if i % 5 == 4 { println((before.b, before.rows[1], before.n)) } }
    s = step(s, i)
    s = State { a: s.a, b: s.b, c: s.c, rows: age(s.rows, 0.5), log: s.log, n: s.n, x: s.x }
    if i % 4 == 1 { s = State { a: s.b, b: s.b, c: s.c, rows: s.rows, log: s.log.push("r" + i.to_string()), n: s.n, x: s.x } }
    if i % 4 == 3 {
      let mut rows = s.rows
      rows[0] = rows[2]
      rows[1] = Row { xs: s.a, name: rows[0].name + "!", k: i, x: 0.25 }
      s = State { a: s.a, b: s.b, c: s.c, rows: rows, log: s.log, n: s.n, x: s.x }
    }
    if s.a[i % last] > 400 { return s }
  }
  s
}
fn main() effects { Console } {
  let xs = [1, 2, 3, 4]
  let mut rows: Array[Row] = []
  for i in 0..<3 { rows = rows.push(Row { xs: [i, i], name: "row" + i.to_string(), k: i, x: 0.0 }) }
  let s = State { a: xs, b: xs, c: [0.0, 0.0, 0.0, 0.0], rows: rows, log: [], n: 0, x: 0.0 }
  defer { println(s) }
  println(run(s, 9, 4))
  println(run(run(s, 30, 4), 12, 3))
  println(xs)
  println(run(s, 9, 7))
}
"#;

fn aggregates(flags: &[&str]) {
    compare(AGGREGATES, "composite-calls", flags, true);
}

/// The object with every pass agrees with the evaluator, and with the object
/// without `passes`, which allocates more unless `boxes` is off.
/// Returns what the former wrote to stderr.
fn compare(src: &str, passes: &str, flags: &[&str], boxes: bool) -> String {
    let ast = cells::load(src);
    let checked = check(&ast).unwrap();
    let mut expected = vec![];
    let error = checked.run(&mut expected).unwrap_err();
    let core = cells::Seed::new(src).core();
    let sources = vec![("main.shiki", src); core.source_file_count];
    let input = serde_json::json!({ "abi": 4, "sources": sources, "core": core }).to_string();
    let tmp = tempfile::tempdir().unwrap();
    let mut seen = vec![];
    let mut last = String::new();
    for (name, disable) in [("off", passes), ("on", "")] {
        let dir = tmp.path().join(name);
        emit_without(&dir, &input, ("SHIKI_OPT_DISABLE", disable));
        let (status, stdout, stderr) = execute(&dir, flags);
        assert_ne!(status, Some(0));
        assert_eq!(stdout.as_bytes(), expected, "{stdout}");
        assert!(stderr.contains(error.code), "{stderr}");
        assert!(!stderr.contains("runtime error"), "{stderr}");
        seen.push(balanced(&stderr));
        last = stderr;
    }
    assert!(!boxes || seen[1] < seen[0], "{seen:?}");
    last
}

#[test]
fn split_aggregates_agree_in_objects() {
    aggregates(&["-O2"]);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn split_aggregates_agree_under_sanitizers() {
    aggregates(&[
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ]);
}

#[test]
fn split_states_agree_in_objects() {
    compare(STATES, "rc-elision,composite-calls", &["-O2"], true);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn split_states_agree_under_sanitizers() {
    let flags = [
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ];
    for passes in ["rc-elision,composite-calls", "reuse", "dce,inline"] {
        compare(STATES, passes, &flags, false);
    }
}

/// Issue #1265: radix sorts by pairs of scalars, and keys taken from an array.
#[path = "../../shiki-interpreter/tests/support/tuple_sort_program.rs"]
mod tuple_sort_program;
use tuple_sort_program::sorts;

#[test]
fn scalar_pair_sorts_agree_in_objects() {
    compare(&sorts(), "inline", &["-O2"], false);
}

/// Keys of an indexed array need neither a call nor a box for each item.
#[test]
fn indexed_sort_keys_do_not_allocate_per_item() {
    let allocations = |key: &str| {
        let src = format!(
            "fn main() effects {{ Console }} {{
  let mut ks = Array.filled(1000, (0, 0.0))
  let mut xs = Array.filled(1000, 0)
  for i in 0..<1000 {{ ks[i] = (i * 7 % 13, 0.5) }}
  for i in 0..<1000 {{ xs[i] = 999 - i }}
  println(xs.sort_by_key(fn(i: Int) {{ {key} }}))
  println(xs[1000])
}}"
        );
        balanced(&compare(&src, "inline", &["-O2"], false))
    };
    let calls = allocations("if i < 0 { ks[0] } else { ks[i] }");
    let lookups = allocations("ks[i]");
    assert!(lookups + 900 < calls, "{lookups} and {calls}");
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn scalar_pair_sorts_agree_under_sanitizers() {
    let flags = [
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ];
    compare(&sorts(), "inline", &flags, false);
}

/// Issue #1266: the last self call is a loop with an accumulator.
const TAILS: &str = include_str!("../../shiki-interpreter/tests/fixtures/tail_accumulators.shiki");

/// The object with the loops, and the one with every call. Returns the
/// relocations of each to functions of the program.
fn tails(src: &str, flags: &[&str]) -> [usize; 2] {
    let core = cells::Seed::new(src).core();
    let sources = vec![("main.shiki", src); core.source_file_count];
    let input = serde_json::json!({ "abi": 4, "sources": sources, "core": core }).to_string();
    let tmp = tempfile::tempdir().unwrap();
    let mut seen = vec![];
    let all = [("calls", "tail-rec"), ("loops", "")].map(|(name, disable)| {
        let dir = tmp.path().join(name);
        emit_without(&dir, &input, ("SHIKI_OPT_DISABLE", disable));
        let (status, stdout, stderr) = execute(&dir, flags);
        assert!(!stderr.contains("runtime error"), "{stderr}");
        assert!(!stderr.contains("AddressSanitizer"), "{stderr}");
        balanced(&stderr);
        // Everything but the counters, so the whole backtrace too.
        let report = stderr.lines().filter(|l| !l.contains("_count="));
        let report: Vec<_> = report.map(str::to_owned).collect();
        seen.push((status, stdout, report));
        let object = fs::read(dir.join("program.o")).unwrap();
        (0..core.functions.len())
            .map(|n| calls(&object, &format!("shiki_fn_{n}")))
            .sum()
    });
    assert_eq!(seen[0], seen[1]);
    all
}

/// The runtime publishes its depth limit here, so inlined calls have virtual
/// frames, and a tail edge has to ask for their room again.
fn tail_loops(flags: &[&str]) {
    compare(TAILS, "rc-elision,composite-calls", flags, false);
    let [calls, loops] = tails(TAILS, flags);
    // One call less in each of the eight functions with a loop.
    assert_eq!(calls - loops, 8);
    let rest = TAILS.split("fn main()").next().unwrap();
    std::thread::scope(|scope| {
        for spine in [9994, 9995, 9996, 9997, 12_000] {
            scope.spawn(move || {
                let main = format!(
                    "fn main() effects {{ Console }} {{
  defer {{ println(\"end\") }}
  let t = Tree {{ left: Some(spine(3)), right: Some(spine({spine})), item: 1 }}
  println((sum_obj(t), bits_or(t, 0), bits_xor(t), bits_and(t)))
  println(rightmost(Some(t), t).item)
  println(sum_obj(Tree {{ left: Some(t), right: None, item: 1 }}))
}}
"
                );
                tails(&format!("{rest}{main}"), flags);
            });
        }
    });
}

#[test]
fn tail_loops_agree_in_objects() {
    tail_loops(&["-O2"]);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn tail_loops_agree_under_sanitizers() {
    tail_loops(&[
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ]);
}

/// Issue #1269: joined stores into one row, and arrays inside rows which a
/// loop borrows. Every way out of the loops releases what it took.
const ROWS: &str = include_str!("../../shiki-interpreter/tests/support/nested_rows.shiki");

fn nested_rows(flags: &[&str]) {
    let show = "  for x in xs { println((x.a, x.b, x.c, x.d, x.tags, x.name)) }
  for x in snap { println((x.a, x.b, x.c, x.d, x.tags, x.name)) }
";
    let stores = format!(
        "let mut xs = [cell(1), cell(2), cell(3)]
  let snap = xs
  for k in 0..<6 {{ xs = four(xs, k % 3, k) }}
{show}  println(four(xs, 3, 1).len())"
    );
    let sweeps = "let a = net(4); let b = sweep(a, 5)
  for e in b.edges { println((e.w, e.prev)) }
  println((a.edges[0].w, a.nodes[2].ins))
  println(leave(a, 1, 9)); println(leave(b, 2, 9))
  println(leave(b, 9, 2))";
    for main in [
        stores.as_str(),
        "let xs = [flat(4), flat(5)]; defer { println(show(xs[1])) }; println(show(divided(xs, 1, 0)[1]))",
        "let xs = [flat(4), flat(5)]; defer { println(show(xs[1])) }; println(show(blind(xs, 2, 0)[1]))",
        "println(show(twice([flat(4), flat(5)], -1, 0)[1]))",
        sweeps,
        // The loop itself fails, with and without another owner of the net.
        "println(leave(net(4), 9, 0))",
        "let a = net(3); println(leave(Net { nodes: a.nodes, edges: [] }, 9, 9))",
    ] {
        let src = format!("{ROWS}fn main() effects {{ Console }} {{ {main} }}\n");
        compare(&src, "rc-elision", flags, false);
        if main == sweeps {
            compare(&src, "inline,escape-analysis,reuse", flags, false);
        }
    }
}

#[test]
fn nested_rows_agree_in_objects() {
    nested_rows(&["-O1"]);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn nested_rows_agree_under_sanitizers() {
    nested_rows(&[
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ]);
}

/// Issue #1269: the record of a borrowed field dies, and its Slot is used again.
fn boxed_fields(flags: &[&str]) {
    let fields = include_str!("../../shiki-interpreter/tests/support/boxed_fields.shiki");
    let src = format!(
        "{fields}fn main() effects {{ Console }} {{
  let o = outer(); let s = \"ab\" + \"cd\"
  for k in 0..<7 {{ println(closures(o, s, k % 3)); println(texts(o, s, k % 3)) }}
  println(closures(o, s, 3))
}}
"
    );
    compare(&src, "rc-elision", flags, false);
}

#[test]
fn boxed_fields_agree_in_objects() {
    boxed_fields(&["-O1"]);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn boxed_fields_agree_under_sanitizers() {
    boxed_fields(&[
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ]);
}

/// Issue #1254: containers, cells and boxed values in records without a box.
const HANDLES: &str = include_str!("../../shiki-interpreter/tests/fixtures/handle_fields.shiki");
const WORKERS: &str = include_str!("../../shiki-interpreter/tests/fixtures/handle_workers.shiki");

/// Issue #1262: recursions over nodes with boxes, and with a state without one.
const TREES: &str = include_str!("../../shiki-interpreter/tests/fixtures/tree_recursion.shiki");

#[test]
fn split_handles_agree_in_objects() {
    compare(HANDLES, "composite-calls", &["-O2"], true);
    compare(TREES, "composite-calls", &["-O2"], true);
}

/// Issue #1268: updates of map entries with the closure in the caller.
const UPDATES: &str = include_str!("../../shiki-interpreter/tests/fixtures/map_updates.shiki");

#[test]
fn map_updates_agree_in_objects() {
    map_updates(&["-O2"]);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn map_updates_agree_under_sanitizers() {
    let flags = [
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ];
    map_updates(&flags);
    map_updates(&[&flags[..], &["-DSHIKI_RT_DISABLE_SIMD"]].concat());
}

fn map_updates(flags: &[&str]) {
    let stderr = compare(UPDATES, "inline", flags, true);
    // The expanded bodies keep their frames in the trace.
    for frame in ["<closure>", "map_upsert", "pick", "main"] {
        assert!(stderr.contains(frame), "{frame}: {stderr}");
    }
}

/// The first recursion has no Slot frame, the second one keeps it for its loop
/// behind a private boundary. Both reach the depth limit on the main stack.
#[test]
fn deep_recursion_with_handles_fits_the_native_stack() {
    for (name, work) in [
        (
            "down",
            "s = Desk { index: s.index, names: s.names, x: s.x, n: s.n + n }",
        ),
        (
            "fill",
            "for r in [0, 1] { s = Desk { index: s.index.insert(r, n), names: s.names, x: s.x, n: s.n + r } }",
        ),
    ] {
        let program = format!(
            "struct Desk {{ index: Map[Int, Int], names: Array[String], x: F64, n: Int }}
fn {name}(d: Desk, n: Int) -> Desk effects {{ Console }} {{
  if n == 0 {{ return d }}
  let mut s = d
  {work}
  let r = {name}(s, n - 1)
  if n % 50000 == 3 {{ println(r.index) }}
  Desk {{ index: r.index, names: r.names, x: r.x * 0.5, n: r.n % 1009 + n }}
}}
fn main() effects {{ Console }} {{
  let m: Map[Int, Int] = Map.new()
  for n in [5, 1000000] {{
    let d = {name}(Desk {{ index: m, names: [\"a\"], x: 1.0, n: 0 }}, n)
    println((d.index, d.names, d.x, d.n))
  }}
}}
"
        );
        // The evaluator needs more than the program.
        let front = std::thread::Builder::new().stack_size(256 << 20);
        let run = move || compare(&program, "composite-calls", &["-O2"], true);
        front.spawn(run).unwrap().join().unwrap();
    }
}

/// The same for the arguments beside the record: a recursion without the stack
/// for them has no private boundary.
#[test]
fn deep_recursion_with_wide_arguments_fits_the_native_stack() {
    std::thread::scope(|scope| {
        for options in [1, 2, 4, 10] {
            let front = std::thread::Builder::new().stack_size(256 << 20);
            let run = move || {
                let program = depths::wide(options, 1_000_000);
                compare(&program, "composite-calls", &["-O2"], false);
            };
            front.spawn_scoped(scope, run).unwrap();
        }
    });
}

/// #1263: the same for joins of states with many arrays and for plain arrays.
#[test]
fn deep_recursion_with_joined_states_fits_the_native_stack() {
    std::thread::scope(|scope| {
        let states = [(2, 0), (5, 1), (5, 6), (1, 9), (3, 6), (12, 2), (1, 20)];
        let states = states.map(|(arrays, plain)| depths::states(arrays, plain, 1_000_000));
        let callers = [2, 5, 7, 9, 13].map(|n| depths::caller(n, 1_000_000, 2_000_000));
        let kept = [(18, false), (18, true)];
        let kept = kept.map(|(records, callee)| depths::kept(records, callee, 1_000_000));
        for program in states.into_iter().chain(callers).chain(kept) {
            let front = std::thread::Builder::new().stack_size(256 << 20);
            let run = move || {
                compare(&program, "composite-calls", &["-O2"], false);
            };
            front.spawn_scoped(scope, run).unwrap();
        }
    });
}

/// Issue #1263: states with several arrays, joined in front of framed methods,
/// and plain arrays at the same boundary.
const FRAMED: [&str; 2] = [
    include_str!("../../shiki-interpreter/tests/fixtures/framed_states.shiki"),
    include_str!("../../shiki-interpreter/tests/fixtures/framed_arrays.shiki"),
];

#[test]
fn framed_boundaries_agree_in_objects() {
    for src in FRAMED {
        compare(src, "composite-calls", &["-O2"], false);
    }
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn framed_boundaries_agree_under_sanitizers() {
    let flags = [
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ];
    for src in FRAMED {
        for passes in ["composite-calls", "inline", "inline,escape-analysis"] {
            compare(src, passes, &flags, false);
        }
    }
    for arrays in [5, 9] {
        let program = depths::caller(arrays, 40, 7);
        compare(&program, "composite-calls", &flags, false);
    }
}

/// The evaluator, the boxed and the unboxed program stop at one constructor.
fn depth_limits(flags: &[&str]) {
    let mut cases = depths::fields();
    cases.extend(depths::carried());
    cases.extend([
        depths::nested([99_997, 99_998], "Outer { a: i, n"),
        depths::nested([5, 99_999], "Inner { items: t, k"),
        depths::row(),
        depths::unread(),
        depths::returned(),
        depths::joined(),
        depths::niche(),
    ]);
    std::thread::scope(|scope| {
        for case in cases {
            let front = std::thread::Builder::new().stack_size(256 << 20);
            let run = move || {
                let stderr = compare(&case.program, "composite-calls", flags, false);
                let (line, column) = case.position();
                let at = format!("main.shiki:{line}:{column}: error[SHK-R005]");
                assert!(stderr.contains(&at), "{} {at}: {stderr}", case.name);
            };
            front.spawn_scoped(scope, run).unwrap();
        }
    });
}

#[test]
fn constructors_without_a_box_stop_at_the_depth_limit() {
    depth_limits(&["-O2"]);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn constructors_without_a_box_stop_under_sanitizers() {
    depth_limits(&[
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ]);
}

#[path = "../../shiki-interpreter/tests/support/decoder.rs"]
mod decoder;

/// The same with a call of every leaf, and with a loop copy that has none of
/// them (#1262).
fn decoders(flags: &[&str]) {
    let core = decoder::core();
    let sources = vec![("main.shiki", decoder::SOURCE); core.source_file_count];
    let input = serde_json::json!({ "abi": 4, "sources": sources, "core": core }).to_string();
    let tmp = tempfile::tempdir().unwrap();
    let errors = [("calls", "inline"), ("copy", "")].map(|(name, disable)| {
        let dir = tmp.path().join(name);
        emit_without(&dir, &input, ("SHIKI_OPT_DISABLE", disable));
        let (status, stdout, stderr) = execute(&dir, flags);
        assert_ne!(status, Some(0), "{name}");
        assert_eq!(stdout, decoder::OUTPUT, "{name}");
        balanced(&stderr);
        // The counters come first.
        let error = stderr.lines().filter(|l| !l.contains("_count="));
        let error = error.collect::<Vec<_>>().join("\n");
        assert!(error.contains(decoder::CODE), "{name}: {error}");
        for (n, frame) in decoder::FRAMES.iter().enumerate() {
            let line = format!("\n  {n}: {frame} at ");
            assert!(error.contains(&line), "{name}: {error}");
        }
        error
    });
    assert_eq!(errors[0], errors[1]);
}

#[test]
fn decoders_agree_in_objects() {
    decoders(&["-O2"]);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn decoders_agree_under_sanitizers() {
    decoders(&[
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ]);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn split_handles_agree_under_sanitizers() {
    let flags = [
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ];
    for passes in ["rc-elision,composite-calls", "reuse", "dce,inline"] {
        compare(HANDLES, passes, &flags, false);
        compare(TREES, passes, &flags, false);
    }
    compare(WORKERS, "composite-calls", &flags, false);
}

#[test]
#[ignore = "requires ThreadSanitizer"]
fn split_handles_agree_across_threads() {
    for program in [HANDLES, WORKERS] {
        compare(
            program,
            "composite-calls",
            &["-O1", "-fsanitize=thread"],
            false,
        );
    }
}

/// Issue #1255: copies of a part of a loop, with many arrays, with records and
/// tags, in functions with and without a frame, and arms that are selected. A
/// trap ends the program inside of a copy.
const REGIONS: &str = r#"
enum Op { Inc, Dec, Next, Prev, Loop(Array[Op]) }
enum Kind { Red, Green, Blue }
struct Tape { cells: Array[Int], at: Int }
struct Grid { kinds: Array[Kind], links: Array[Array[Int]] }
struct P { x: Int, y: Int }
fn run(ops: Array[Op], t: Tape) -> Tape {
  let Tape { cells: mut cells, at: mut at } = t
  for i in 0..<ops.len() {
    match ops[i] {
      Inc => { cells[at] = (cells[at] + 1) & 255 },
      Dec => { cells[at] = (cells[at] - 1) & 255 },
      Next => { at += 1
        if at == cells.len() { cells = cells.push(0) } },
      Prev => { at -= 1 },
      Loop(body) => {
        while cells[at] != 0 {
          let next = run(body, Tape { cells: cells, at: at })
          cells = next.cells
          at = next.at
        }
      },
    }
  }
  Tape { cells: cells, at: at }
}
fn paint(mut kinds: Array[Kind], g: Grid, order: Array[Int]) -> (Array[Kind], Array[Int]) {
  let mut log: Array[Int] = []
  let mut i = 0
  while i < order.len() {
    let n = order[i]
    for m in g.links[n] { if g.kinds[m] == Kind.Green { log = log.push(m) } }
    if kinds[n] == Kind.Red { kinds[n] = Kind.Blue } else { log = log.push(n) }
    i += 1
  }
  (kinds, log)
}
fn mix(mut a: Array[Int], mut b: Array[Int], c: Array[Int], d: Array[Int], e: Array[Int], mut rows: Array[P]) -> (Array[Int], Array[P], Array[P]) {
  let mut kept: Array[P] = []
  let mut i = 0
  let mut s = 1
  while i < a.len() {
    let old = rows[i]
    rows[i] = P { x: old.y, y: old.x + s }
    s = if s & 1 == 0 { s / 2 } else { s * 3 + c[i] }
    a[i] = b[i] + d[i] - e[i] + old.x
    b[i] = s
    if rows[i] == rows[0] { kept = kept.push(P { x: i, y: old.y }) }
    i += 1
  }
  (a, rows, kept)
}
fn main() effects { Console } {
  let xs = [3, 1, 4, 1, 5]
  let rows = [P { x: 1, y: 2 }, P { x: 3, y: 4 }, P { x: 2, y: 1 }, P { x: 0, y: 2 }, P { x: 7, y: 7 }]
  println(mix(xs, [1, 2, 3, 4, 5], xs, xs, [0, 1, 0, 1, 0], rows))
  println(mix(xs, xs, xs, xs, xs, rows))
  println(xs)
  println(rows)
  let add = [Op.Inc, Op.Inc, Op.Inc, Op.Loop([Op.Dec, Op.Next, Op.Inc, Op.Inc, Op.Prev])]
  println(run(add, Tape { cells: [0], at: 0 }).cells)
  println(run(add, Tape { cells: xs, at: 2 }).cells)
  let kinds = [Kind.Red, Kind.Green, Kind.Red]
  let g = Grid { kinds: kinds, links: [[1, 2], [], [1, 1]] }
  println(paint(kinds, g, [0, 1, 2, 0]))
  println(paint([Kind.Red], g, [0]))
  println(kinds)
  println(xs)
  println(mix(xs, xs, xs, [1, 2, 3], xs, rows))
}
"#;

#[test]
fn loop_regions_agree_in_objects() {
    compare(REGIONS, "bce", &["-O2"], false);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn loop_regions_agree_under_sanitizers() {
    let flags = [
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ];
    for passes in ["bce", "rc-elision", "heap-calls,composite-calls"] {
        compare(REGIONS, passes, &flags, false);
    }
}

/// Issue #1264: loops up to and including a bound, and loops that keep the
/// buffers of the arrays they only read while they edit Strings, maps, heaps and
/// other arrays, call, defer and return early. The last call reads past the end.
const SCANS: &str = r#"
struct Edge { to: Int, cost: Int }
struct Graph { first: Array[Int], edges: Array[Edge], names: Array[String] }
fn sieve(n: Int) -> Array[Int] {
  let mut flags: Array[Int] = []
  for _ in 0..=n { flags = flags.push(1) }
  let mut p = 2
  while p * p <= n {
    if flags[p] == 1 {
      let mut m = p * p
      while m <= n {
        flags[m] = 0
        m += p
      }
    }
    p += 1
  }
  flags
}
fn paths(g: Graph, from: Int) -> (Array[Int], String) effects { Console } {
  let queue: BinaryHeap[Int] = BinaryHeap.min()
  let mut queue = queue.push(from)
  let mut best: Map[Int, Int] = Map.new().insert(from, 0)
  let mut out: Array[Int] = []
  let mut log = ""
  defer { println(log) }
  while true {
    let (key, rest) = match queue.pop() {
      Some(top) => top,
      None => { break },
    }
    queue = rest
    let at = key % 16
    if key / 16 > best.get(at).unwrap_or(1000) { continue }
    defer { log += "." }
    log += g.names[at]
    out = out.push(key)
    let mut e = g.first[at]
    while e < g.first[at + 1] {
      let cost = key / 16 + g.edges[e].cost
      let to = g.edges[e].to
      if cost < best.get(to).unwrap_or(1000) {
        best = best.insert(to, cost)
        queue = queue.push(cost * 16 + to)
      }
      e += 1
    }
  }
  (out, log)
}
fn code(c: Int) -> String { if c > 9 { "<" + c.to_string() + ">" } else { c.to_string() } }
fn scan(codes: Array[Int], stop: Int) -> (String, Map[String, Int]) effects { Console } {
  let mut out = ""
  let mut seen: Map[String, Int] = Map.new()
  let mut i = 0
  defer { println((i, seen)) }
  while i < 100 {
    let text = code(codes[i])
    defer { out += "," }
    if codes[i] == stop { return (out + text, seen) }
    seen = seen.insert(text, seen.get(text).unwrap_or(0) + codes[i])
    out += text
    i += 1
  }
  (out, seen)
}
// The loop changes the array that it reads, next to a call.
fn mark(codes: Array[Int], mut own: Array[Int]) -> (String, Array[Int]) {
  let mut out = ""
  let mut i = 0
  while i < codes.len() {
    own[i] = codes[i] + own[(i + 1) % own.len()]
    out += code(own[i])
    i += 1
  }
  (out, own)
}
fn main() effects { Console } {
  println(sieve(30))
  println(sieve(4))
  println(sieve(0))
  let edge = fn(to: Int, cost: Int) { Edge { to, cost } }
  let g = Graph {
    first: [0, 2, 4, 5, 5], names: ["a", "b", "c", "d"],
    edges: [edge(1, 7), edge(2, 2), edge(3, 1), edge(0, 1), edge(1, 3)]
  }
  println(paths(g, 0))
  println(paths(g, 3))
  let codes = [3, 12, 3, 40, 12, 5]
  println(mark(codes, codes))
  println(mark(codes, [1, 2, 3, 4, 5, 6]))
  println(codes)
  println(scan(codes, 5))
  println(scan(codes, 3))
  println(scan(codes, 6))
}
"#;

#[test]
fn scans_agree_in_objects() {
    compare(SCANS, "bce", &["-O2"], false);
}

#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn scans_agree_under_sanitizers() {
    let flags = [
        "-O1",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ];
    for passes in ["bce", "rc-elision", "heap-calls,composite-calls"] {
        compare(SCANS, passes, &flags, false);
    }
}

fn agree(flags: &[&str]) {
    let ast = shiki_syntax::parse(PROGRAM).unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let sources = vec![("main.shiki", PROGRAM); core.source_file_count];
    let input = serde_json::json!({ "abi": 4, "sources": sources, "core": core }).to_string();
    let tmp = tempfile::tempdir().unwrap();
    let mut seen = Vec::new();
    for (name, disable) in [
        ("off", "slot-sync,value-ops"),
        ("sync", "value-ops"),
        ("ops", "slot-sync"),
        ("both", ""),
    ] {
        let dir = tmp.path().join(name);
        emit(&dir, &input, disable);
        let object = fs::read(dir.join("program.o")).unwrap();
        let generic = calls(&object, "shiki_rt_value");
        let dedicated = calls(&object, "shiki_rt_project") + calls(&object, "shiki_rt_text_eq");
        seen.push((generic, dedicated, execute(&dir, flags)));
    }
    let (generic, dedicated, (status, stdout, stderr)) = &seen[0];
    assert_ne!(*status, Some(0));
    assert_eq!(*dedicated, 0);
    assert!(stdout.starts_with("8\n-1\n"), "{stdout}");
    assert!(stderr.contains("SHK-R007"), "{stderr}");
    assert!(
        stderr.contains("index 4 out of bounds for length 4"),
        "{stderr}"
    );
    // The dedicated paths borrow a child that its container keeps (#1269).
    // Everything else is the same, down to the trace.
    let refs = balanced(stderr) + count(stderr, "retain_count=");
    for (_, _, run) in &seen[1..] {
        let rest = |text: &str| {
            let lines = text.lines().filter(|l| !l.starts_with("retain_count="));
            lines.collect::<Vec<_>>().join("\n")
        };
        assert_eq!((run.0, &run.1), (*status, stdout));
        assert_eq!(rest(&run.2), rest(stderr));
        assert!(balanced(&run.2) + count(&run.2, "retain_count=") <= refs);
    }
    assert_eq!(seen[1].2, seen[0].2);
    assert_eq!((seen[1].0, seen[1].1), (*generic, 0));
    for (fewer, direct, _) in &seen[2..] {
        assert!(fewer < generic && *direct > 0, "{fewer} {generic} {direct}");
    }
}

/// The seed cannot lower the public U64 wrappers. Substitute their private
/// Core primitives so all engines execute the very same bit observations.
#[test]
fn deferred_arithmetic_and_raw_nan_bits() {
    use ir::core::{Callee, Op};
    use ir::intrinsic::Intrinsic;
    use shiki_interpreter::native_codegen::jit;

    let src = r#"
fn bits(x: F64) -> Int { 0 }
fn raw(x: Int) -> F64 { 0.0 }
fn order(x: F64, y: F64) -> Int { 0 }
struct Sample { raw: F64, root: F64 }
fn roots(mut rows: Array[Sample]) -> Array[Sample] {
  for j in 0..<rows.len() {
    let r = rows[j]
    rows[j] = Sample { raw: r.raw, root: r.raw.sqrt() }
  }
  rows
}
fn chain(x: F64) -> F64 { ((x + 1.0) * x - x).sqrt() / x }
fn choose(x: F64, keep: Bool) -> F64 { if keep { x } else { x + 1.0 } }
fn main() effects { Console } {
  let canon = 9221120237041090560
  for word in [9218868437227405313, 9221120237041090626, -2251799813685182] {
    let x = raw(word)
    let y = chain(x)
    let r = Sample { raw: x, root: 0.0 }
    let samples = roots([r,r,r])
    assert bits(samples[2].raw) == word && bits(samples[2].root) == canon
    assert bits(x) == word && bits(choose(x, true)) == word
    assert bits(choose(x, false)) == canon && bits(y) == canon
    assert bits(x + x) == canon && bits(x - x) == canon
    assert bits(x * x) == canon && bits(x / x) == canon && bits(x.sqrt()) == canon
    assert bits(-(x + x)) == -2251799813685248
    assert x != y && !(x == y) && !(x < y) && !(x <= y) && !(x > y) && !(x >= y)
    assert order(x, y) == 0 && order(y, 1.0) == 1
    let mut a = [x, y, x]
    for i in 1..<a.len() { a[i] = a[i] + 1.0 }
    assert bits(a[0]) == word && bits(a[1]) == canon && bits(a[2]) == canon
    println(bits(x))
    println(bits(y))
    println(y)
  }
  assert bits((-1.0).sqrt()) == canon
  assert bits(-0.0 / 1.0) == Int.MIN
}
"#;
    let ast = shiki_syntax::parse(src).unwrap();
    let mut core =
        ir::lower_checked_to_core_with(&check(&ast).unwrap(), ir::Extensions::NATIVE).unwrap();
    let names: Vec<_> = core
        .functions
        .iter()
        .map(|f| f.signature.item.name.clone())
        .collect();
    for i in core
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.instructions)
    {
        if let Op::Call {
            target: Callee::Direct(id),
            args,
            ..
        } = &i.op
        {
            let op = match names[id.0].as_str() {
                "bits" => Intrinsic::F64Bits,
                "raw" => Intrinsic::F64FromBits,
                "order" => Intrinsic::ValueCmp,
                _ => continue,
            };
            i.op = Op::Intrinsic(op, args.clone());
        }
    }
    let verified = ir::verify(&core).unwrap();
    let vm = ir::compile(&verified).unwrap();
    let mut expected = String::new();
    vm.call_with(vm.function("main").unwrap(), &[], &mut |_, text| {
        expected.push_str(text);
        Ok(())
    })
    .unwrap();
    assert_eq!(expected.matches("9221120237041090560\nNaN\n").count(), 3);
    let compiled = jit::compile_verified(&verified).unwrap();
    let mut out = vec![];
    compiled
        .call_uncounted(compiled.function("main").unwrap(), None, Some(&mut out))
        .unwrap();
    drop(compiled);
    assert_eq!(out, expected.as_bytes());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("nan");
    let sources = vec![("main.shiki", src); core.source_file_count];
    let input = serde_json::json!({ "abi": 4, "sources": sources, "core": core }).to_string();
    emit(&dir, &input, "");
    ok(Command::new("cc").current_dir(&dir).args([
        "-std=c99",
        "-O2",
        "program.o",
        "runtime.c",
        "-lm",
        "-o",
        "app",
    ]));
    assert_eq!(ok(&mut Command::new(dir.join("app"))).stdout, out);
    let wasm = shiki_interpreter::wasmgc::emit(&verified).unwrap();
    if Command::new("node")
        .args([
            "-e",
            "process.exit(Number(process.versions.node.split('.')[0]) >= 22 ? 0 : 1)",
        ])
        .status()
        .is_ok_and(|s| s.success())
    {
        fs::write(dir.join("nan.wasm"), wasm).unwrap();
        let host = r#"
const bytes = require('fs').readFileSync('nan.wasm');
const host = {enter:()=>0, print:()=>{}, trap:()=>{throw Error('trap')},
              math:()=>{throw Error('math')}, take:()=>{throw Error('take')}};
const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), {'shiki:host':host});
instance.exports.main();"#;
        ok(Command::new("node").current_dir(&dir).args(["-e", host]));
    }
}

#[test]
#[ignore = "requires ThreadSanitizer, AddressSanitizer and UBSan"]
fn static_and_dynamic_owners_across_worker_start() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("workers.shiki"),
        r#"enum Tree { Leaf, Node(Int) }
fn main() effects { Console } {
  let mut src: Array[Int] = []
  for i in 0..<4096 { src = src.push(i) }
  let before = "before" + src.len().to_string()
  let text = "shared"
  let long = "LONG_LITERAL"
  let leaf = Leaf
  let a = src.par_map(fn(i) { if i % 2 == 0 { text } else { before } })
  let after = "after" + src.len().to_string()
  let b = src.par_map(fn(i) { if i % 2 == 0 { leaf } else { Tree.Leaf } })
  let c = src.par_map(fn(i) { if i % 2 == 0 { before } else { after } })
  let d = src.par_map(fn(i) { long.len() + i })
  println((a[0], a[1], b[2], b[3], c[4], c[5], d[6]))
}
"#
        .replace("LONG_LITERAL", &"雪🙂".repeat(1000)),
    )
    .unwrap();
    ok(Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .env("SHIKI_FRONTEND", "stage0")
        .args([
            "build",
            "workers.shiki",
            "--target",
            "native",
            "-o",
            "program.o",
        ]));
    fs::write(dir.join("runtime.c"), shiki_rt::c_runtime_source()).unwrap();
    for flags in ["-fsanitize=thread", "-fsanitize=address,undefined"] {
        ok(Command::new("cc").current_dir(dir).args([
            "-std=c99",
            "-O1",
            "-g",
            "-DSHIKI_EXPECTED_ABI=4",
            "-DSHIKI_PARALLEL",
            flags,
            "-fno-sanitize-recover=all",
            "program.o",
            "runtime.c",
            "-pthread",
            "-lm",
            "-o",
            "workers",
        ]));
        let result = ok(Command::new(dir.join("workers"))
            .env("SHIKI_DATA_THREADS", "2")
            .env("SHIKI_DATA_GRAIN_NS", "0")
            .env("TSAN_OPTIONS", "halt_on_error=1")
            .env("SHIKI_NATIVE_COUNTS", "1"));
        assert_eq!(
            result.stdout,
            br#"("shared", "before4096", Leaf, Leaf, "before4096", "after4096", 2006)
"#
        );
        let trace = String::from_utf8(result.stderr).unwrap();
        if std::thread::available_parallelism().is_ok_and(|n| n.get() >= 2) {
            assert_eq!(trace.matches("parallel_workers=2").count(), 4, "{trace}");
        }
        let counts = trace
            .lines()
            .find_map(|l| l.strip_prefix("alloc_count="))
            .unwrap();
        let (alloc, free) = counts.split_once(" free_count=").unwrap();
        assert_eq!(alloc, free);
    }
}

/// Issue #1258. Every value made from a reserved buffer, the balance of its
/// references, and the cleanup of a trap. The seed has no native object for a
/// builtin call, so this needs a Stage 2, embedded or from the environment.
#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn reserved_buffers_agree_under_sanitizers() {
    let stage2 = std::env::var_os("SHIKI_TEST_STAGE2");
    if stage2.is_none() && !cfg!(shiki_embedded_stage2) {
        assert!(
            std::env::var_os("SHIKI_REQUIRE_STAGE2_TESTS").is_none(),
            "SHIKI_REQUIRE_STAGE2_TESTS is set but no Stage 2 binary is configured"
        );
        return;
    }
    let trap = r#"fn work(n: Int) -> Int effects { Console } {
  let mut s = String.with_capacity(300)
  let mut xs: Array[String] = Array.with_capacity(30)
  let ys = xs
  defer { println((s, xs, ys)) }
  for _ in 0..<n {
    s = s.push_char('é')
    xs = xs.push(s)
  }
  String.with_capacity(Int.MIN).byte_len() + n
}
fn main() effects { Console } { println(work(3)) }
"#;
    let programs = [
        (
            include_str!("selfhost/capacity.shiki"),
            include_str!("selfhost/capacity.out"),
            "",
        ),
        (
            trap,
            "(\"ééé\", [\"é\", \"éé\", \"ééé\"], [])\n",
            "[SHK-R007]: invalid string capacity: expected 0..=16777216",
        ),
    ];
    for (source, expected, error) in programs {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("main.shiki"), source).unwrap();
        let mut build = Command::new(env!("CARGO_BIN_EXE_shiki"));
        build
            .current_dir(dir)
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_STAGE2_BIN");
        if let Some(bin) = &stage2 {
            build.env("SHIKI_STAGE2_BIN", bin);
        }
        ok(build.args([
            "build",
            "main.shiki",
            "--target",
            "native",
            "-o",
            "program.o",
        ]));
        fs::write(dir.join("runtime.c"), shiki_rt::c_runtime_source()).unwrap();
        let (status, stdout, stderr) = execute(
            dir,
            &[
                "-O1",
                "-g",
                "-fsanitize=address,undefined",
                "-fno-sanitize-recover=all",
            ],
        );
        assert_eq!(status, Some(i32::from(!error.is_empty())), "{stderr}");
        assert_eq!(stdout, expected, "{stderr}");
        assert!(stderr.contains(error), "{stderr}");
        assert!(!stderr.contains("Sanitizer"), "{stderr}");
        assert!(!stderr.contains("runtime error"), "{stderr}");
        balanced(&stderr);
    }
}
