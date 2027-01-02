//! Issue #609: physical Slot assignment. A frame holds only the Slots its
//! simultaneously live values need. Every program here runs in the evaluator
//! and in native code with the compressed and the identity layout
//! (`SHIKI_OPT_DISABLE=slot-compression`). Output, diagnostics, backtraces
//! and reference counts must agree.
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    check, ir,
    ir::opt::{OptConfig, verify_aot, verify_native},
    native_abi::NativeOptConfig,
    native_codegen::{
        SlotStats,
        jit::{self, Counts, Deadline},
    },
};
use shiki_syntax::{Diagnostic, parse};
use std::{collections::BTreeMap, fs, path::Path};

const COMPRESSED: &str = "none";
const IDENTITY: &str = "slot-compression";

struct Run {
    output: String,
    result: Result<(), Diagnostic>,
    counts: Counts,
    frames: Vec<SlotStats>,
}

/// Deep recursion needs more than the default test thread stack.
fn on_big_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn_scoped(scope, f)
            .unwrap()
            .join()
            .unwrap()
    })
}

fn native(
    checked: &shiki_interpreter::Checked<'_>,
    disable: &str,
    repr: NativeOptConfig,
    tail: bool,
    deadline: Option<Deadline>,
) -> Result<Run, String> {
    let mut core = ir::lower_checked_to_core_with(checked, ir::Extensions::NATIVE)
        .map_err(|e| format!("{e:?}"))?;
    let opt = OptConfig::from_disable_list(disable).unwrap();
    let verified = if tail {
        verify_aot(&mut core, &opt)
    } else {
        verify_native(&mut core, &opt)
    }
    .map_err(|e| format!("{e:?}"))?;
    let jit =
        jit::compile_verified_with_opt(&verified, repr, &opt).map_err(|e| format!("{e:?}"))?;
    let mut counts = Counts::default();
    let mut output = vec![];
    let main = jit.function("main").ok_or("no main")?;
    let result = jit
        .call_with_output(main, deadline, &mut counts, Some(&mut output))
        .map(|_| ());
    Ok(Run {
        output: String::from_utf8(output).unwrap(),
        result,
        counts,
        frames: jit.slot_frames().to_vec(),
    })
}

fn failure(r: &Result<(), Diagnostic>) -> Option<String> {
    r.as_ref()
        .err()
        .map(|d| format!("{} {:?} {} {:?}", d.code, d.span, d.message, d.backtrace))
}

/// Compressed against identity, then both reference-count balances.
fn compare(name: &str, new: &Run, old: &Run) {
    assert_eq!(new.output, old.output, "{name}");
    assert_eq!(failure(&new.result), failure(&old.result), "{name}");
    let rc = |c: &Counts| {
        (
            c.alloc_count,
            c.free_count,
            c.retain_count,
            c.release_count,
            c.frame_count,
        )
    };
    assert_eq!(rc(&new.counts), rc(&old.counts), "{name}");
    for run in [new, old] {
        let c = &run.counts;
        assert_eq!(c.alloc_count, c.free_count, "{name}: {c:?}");
        assert_eq!(c.alloc_count + c.retain_count, c.release_count, "{name}");
    }
    assert!(
        new.counts.frame_init_bytes <= old.counts.frame_init_bytes,
        "{name}"
    );
    for (a, b) in new.frames.iter().zip(&old.frames) {
        assert_eq!((&a.function, a.values), (&b.function, b.values), "{name}");
        // The verifier falls back to identity on a conflict. That is safe,
        // but here it would mean a bug in the allocator.
        assert!(
            matches!(a.identity, None | Some("differentiation adapter")),
            "{name}: {a:?}"
        );
        assert_eq!(b.identity, Some("disabled"));
        assert_eq!(b.physical, b.logical);
        assert!(a.physical <= b.physical, "{name}: {a:?}");
        if a.identity.is_none() && !a.frameless {
            assert_eq!(
                a.physical,
                a.owner_slots + a.immediate_slots + a.scalar_slots + a.scratch + a.staging,
                "{name}: {a:?}"
            );
        }
        if !a.frameless {
            assert_eq!(
                a.values,
                a.register_only + a.owners + a.immediates + a.scalars
            );
        }
    }
}

/// The direct route has no `Int.to_string`; the helper adds more owners.
const NUM: &str = r#"
fn num(n: Int) -> String {
  let ds = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]
  if n < 0 { "-" + num(0 - n) } else if n < 10 { ds[n] } else { num(n / 10) + ds[n % 10] }
}
"#;

/// Evaluator and native code in every representation and both layouts.
fn differential(src: &str) -> Run {
    differential_in(src, &[NativeOptConfig::none(), NativeOptConfig::all()])
}

fn differential_in(src: &str, reprs: &[NativeOptConfig]) -> Run {
    let src = &format!("{src}{NUM}");
    on_big_stack(|| {
        let ast = parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let mut out = vec![];
        let expected = checked.run(&mut out).map(|_| ());
        let mut last = None;
        for &repr in reprs {
            for (new, old) in [
                (COMPRESSED, IDENTITY),
                ("rc-elision", "rc-elision,slot-compression"),
                ("inline", "inline,slot-compression"),
            ] {
                let run = |d| {
                    native(&checked, d, repr, true, None).unwrap_or_else(|e| panic!("{e}\n{src}"))
                };
                let (new, old) = (run(new), run(old));
                compare(src, &new, &old);
                assert_eq!(new.output, String::from_utf8_lossy(&out), "{src}");
                assert_eq!(failure(&new.result), failure(&expected), "{src}");
                last = Some(new);
            }
        }
        last.unwrap()
    })
}

/// Layout of one function, compiled without inlining.
fn frame(src: &str, name: &str) -> SlotStats {
    // Audit the physical allocator even for functions now eligible for
    // direct calls. The differential run above exercises both layouts.
    differential(src);
    let src = format!("{src}{NUM}");
    let ast = parse(&src).unwrap();
    let checked = check(&ast).unwrap();
    let run = native(
        &checked,
        "inline,composite-calls",
        NativeOptConfig::all(),
        true,
        None,
    )
    .unwrap();
    let found: Vec<_> = run.frames.iter().filter(|f| f.function == name).collect();
    assert_eq!(found.len(), 1, "{name}");
    found[0].clone()
}

#[test]
fn half_tensor_views_survive_slot_reuse() {
    differential(
        r#"fn main() effects { Console } {
  let source = [0.1, 1.003, -0.0]
  let a = Tensor[F16, 3](source)
  let b = Tensor[BF16, 3](source)
  let view = a.data()
  println((a + a, b + b, view, b.data(), source))
}"#,
    );
}

#[test]
fn values_on_opposite_arms_share_slots() {
    let arms = |n: usize| {
        let mut s = String::from("fn pick(k: Int, xs: Array[Int]) -> Int {\n");
        for i in 0..n {
            s += &format!(
                "  if k == {i} {{ let a = xs.push({i}); let b = a.push(k); return a.len() * 10 + b[b.len() - 1] }}\n"
            );
        }
        s + "  0\n}\nfn main() effects { Console } {\n  let mut i = 0\n  while i < 14 { println(pick(i, [1, 2])); i += 1 }\n}\n"
    };
    let (one, twelve) = (frame(&arms(1), "pick"), frame(&arms(12), "pick"));
    assert_eq!(one.owner_slots, twelve.owner_slots, "{one:?}\n{twelve:?}");
    assert!(twelve.owners > one.owners);
    assert!(twelve.physical < twelve.logical / 5, "{twelve:?}");

    let shape = |cases: &str| {
        format!(
            "enum S {{ A(String), B(String), C(Array[String]) }}\nfn show(s: S) -> String {{\n  match s {{\n{cases}\n  }}\n}}\nfn main() effects {{ Console }} {{\n  println(show(S.A(\"a\")))\n  println(show(S.B(\"b\")))\n  println(show(S.C([\"c\", \"d\"])))\n}}\n"
        )
    };
    let m = frame(
        &shape(
            "    S.A(x) => { let t = x + \"!\"; t + t },\n    S.B(y) => { let u = y + \"?\"; u + u },\n    S.C(z) => { let v = z[0] + z[1]; v + v }",
        ),
        "show",
    );
    assert!(m.physical < m.logical, "{m:?}");
    assert!(m.owner_slots < m.owners, "{m:?}");
}

#[test]
fn values_read_together_never_share() {
    // Both strings are built on different arms but meet at one use.
    let merged = frame(
        r#"
fn both(c: Bool, x: String) -> String {
  let mut a = x
  let mut b = x
  if c { a = x + "1"; b = x + "2" } else { a = x + "3"; b = x + "4" }
  a + "/" + b
}
fn main() effects { Console } { println(both(true, "t")); println(both(false, "f")) }
"#,
        "both",
    );
    assert!(merged.owner_slots >= 3, "{merged:?}");

    // `kept` is read only by cleanup handlers and by the error path.
    let src = r#"
fn risky(n: Int, xs: Array[Int]) -> Int effects { Console } {
  let kept = "kept " + num(n)
  defer { println(kept) }
  let a = xs.push(1)
  let b = a.push(2)
  let c = b.push(3)
  println(c.len())
  c[n]
}
fn main() effects { Console } {
  println(risky(1, [7]))
  println(risky(9, [7]))
}
"#;
    let run = differential(src);
    assert_eq!(run.result.unwrap_err().code, "SHK-R007");
    assert_eq!(run.output, "4\nkept 1\n1\n4\nkept 9\n");
    assert!(frame(src, "risky").owner_slots >= 2);
}

/// A loop carries owners that most rounds do not touch. Each one stays in the
/// Slot of the loop header, so only the branch that replaces it moves it back.
#[test]
fn owners_carried_through_a_loop_stay_in_place() {
    let scan = |extra: usize| {
        let names: Vec<_> = (0..extra).map(|i| format!("a{i}")).collect();
        let each = |f: &dyn Fn(&String) -> String| names.iter().map(f).collect::<String>();
        format!(
            "fn scan(buf: Array[Int]) -> Int {{\n  let mut hits = 0\n{}  let mut i = 0\n  while i < buf.len() {{\n    let b = buf[i]\n    if b == 1 {{ hits += 1 }} else if b == 2 {{\n{}    }}\n    i += 1\n  }}\n  hits{}\n}}\nfn main() effects {{ Console }} {{ println(scan([0, 1, 2, 0, 2, 1, 1])) }}\n",
            each(&|a| format!("  let mut {a}: Array[String] = []\n")),
            each(&|a| format!("      {a} = {a}.push(\"x\")\n")),
            each(&|a| format!(" + {a}.len()")),
        )
    };
    for extra in [1, 4] {
        let src = scan(extra);
        assert_eq!(differential(&src).output, format!("{}\n", 3 + 2 * extra));
        let f = frame(&src, "scan");
        // The result of `push` needs its own Slot while the operand lives.
        assert_eq!(f.edge_moves - f.kept_moves, extra, "{f:?}");
        assert!(f.kept_moves >= 3 * extra, "{f:?}");
    }
}

/// Values of one web that are alive together, or that a back edge permutes,
/// must still be copied.
#[test]
fn owners_exchanged_by_a_loop_are_still_copied() {
    let src = r#"
fn turn(n: Int) -> String {
  let mut a = ["a"]
  let mut b = ["b"]
  let mut c = ["c"]
  let mut i = 0
  while i < n {
    if i % 3 == 2 { c = a } else {
      let t = a
      a = b
      b = c
      c = t
    }
    i += 1
  }
  a[0] + b[0] + c[0]
}
fn main() effects { Console } {
  let mut n = 0
  while n < 8 { println(turn(n)); n += 1 }
}
"#;
    let run = differential(src);
    assert_eq!(run.output, "abc\nbca\ncab\ncac\nacc\ncca\nccc\nccc\n");
    let f = frame(src, "turn");
    assert!(f.kept_moves < f.edge_moves, "{f:?}");
}

#[test]
fn handwritten_programs_match_the_identity_layout() {
    let cases = [
        // Parallel swaps of owners, scalars and mixtures on a backedge.
        r#"
fn main() effects { Console } {
  let mut a = "a" + ""
  let mut b = "b" + ""
  let mut c = [1, 2]
  let mut d = [3]
  let mut i = 0
  let mut j = 100
  while i < 7 {
    let s = a
    a = b
    b = s
    let e = d.push(i)
    d = c
    c = e
    let t = i
    i = i + 1
    j = j - t
    if i == 4 { continue }
    println(a + b)
  }
  println(c)
  println(d)
  println(j)
}
"#,
        // A reused Slot previously held an old heap owner, shared or not.
        r#"
struct P { name: String, xs: Array[Int] }
fn main() effects { Console } {
  let mut p = P { name: "p" + "", xs: [1] }
  let keep = p
  let mut log = [p.name]
  for i in 0..<5 {
    let q = P { name: p.name + num(i), xs: p.xs.push(i) }
    p = q
    log = log.push(p.name)
  }
  println(p.xs)
  println(keep.name + num(keep.xs.len()))
  println(log)
}
"#,
        // Unboxed Option/Result constructors keep their payload until the
        // edge, and an empty owner Slot may then carry a borrowed mark.
        r#"
fn half(n: Int) -> Result[Int, String] { if n % 2 == 0 { Ok(n / 2) } else { Err("odd " + num(n)) } }
fn name(n: Int) -> Option[String] { if n > 2 { Some("n" + num(n)) } else { None } }
fn steps(n: Int) -> Result[Int, String] {
  let a = half(n)?
  let b = half(a)?
  Ok(a + b)
}
fn main() effects { Console } {
  let mut xs = [0, 0, 0]
  for i in 0..<9 {
    match steps(i) { Ok(v) => { xs[i % 3] = xs[i % 3] + v; println(v) }, Err(e) => println(e) }
    match name(i) { Some(s) => println(s + s), None => println("none") }
    let r = half(i)
    let s = name(i)
    println(r)
    println(s)
  }
  println(xs)
}
"#,
        // In-place updates beside pinned borrows and copy on write.
        r#"
fn fill(n: Int) -> Array[Int] {
  let mut xs: Array[Int] = []
  for i in 0..<n { xs = xs.push(0) }
  for i in 0..<n { xs[i] = i * i; if i > 0 { xs[i] = xs[i] + xs[i - 1] } }
  xs
}
fn main() effects { Console } {
  let a = fill(6)
  let mut b = a
  b[0] = 99
  let mut fs = [0.5, 1.5, 2.5]
  for i in 0..<3 { fs[i] = fs[i] * 2.0; b[i] = b[i] + 1 }
  println(a)
  println(b)
  println(fs)
}
"#,
        // Recursion with live owners, then a trap below them.
        r#"
fn dig(n: Int, s: String, xs: Array[String]) -> Int {
  if n == 0 { return xs[7].len() }
  let t = s + num(n)
  let r = dig(n - 1, t, xs.push(t))
  r + t.len()
}
fn main() effects { Console } {
  println(dig(8, "", []))
  println(dig(3, "", []))
}
"#,
        // The depth limit unwinds thousands of frames.
        r#"
fn forever(n: Int, s: String) -> Int { let t = s + "x"; forever(n + 1, s) + t.len() }
fn main() effects { Console } { defer { println("done") }; println(forever(0, "s")) }
"#,
        // Assertion operands are not operands of the trap block in Core.
        r#"
fn check(n: Int, s: String) -> Int { let t = s + s; assert t.len() == n; let u = t + t; assert u.len() > n * 3; u.len() }
fn main() effects { Console } { println(check(2, "a")); }
"#,
        r#"
fn main() effects { Console } {
  let xs = [1, 2, 3]
  for x in xs { let y = x * 2; println(y); assert y < 5 }
}
"#,
        // Unit results in the middle of scalar pressure.
        r#"
fn say(n: Int) effects { Console } { println(n) }
fn main() effects { Console } {
  let mut t = 0
  for i in 0..<4 { let u = say(i); let v = say(t); t = t + i * 3; println(t); u; v }
  let f = fn(n: Int) -> Int { n + t }
  println(f(1) + f(2))
}
"#,
        // Closures, scoped effects, nested handlers and resumption (#586).
        r#"
effect Ask(x: String) -> Int
effect Tell(n: Int) -> Unit
fn body(tag: String) -> Int effects { Console, Ask, Tell } {
  let xs = [tag, "argument"]
  defer { println("defer " + xs[0]) }
  let a = Ask(xs[1])
  Tell(a)
  let b = Ask(xs[0] + num(a))
  a + b
}
fn main() effects { Console } {
  let shared = ["handler", "outer"]
  defer { println(shared[1]) }
  let run = fn(tag: String) -> Int effects { Console } {
    Ask.handle(
      fn() effects { Console, Ask } { Tell.handle(fn() effects { Console, Ask, Tell } { body(tag) }, fn(n: Int) effects { Console } { println(shared[0] + num(n)) }) },
      fn(x: String) effects { Console } { println(x); x.len() },
    )
  }
  println(run("one"))
  println(run("three"))
}
"#,
        // Recursive enums with boxed payloads.
        r#"
enum T { Leaf, Node(T, String, T) }
fn insert(t: T, k: String) -> T {
  match t {
    T.Leaf => T.Node(T.Leaf, k, T.Leaf),
    T.Node(l, v, r) => if k < v { T.Node(insert(l, k), v, r) } else if v < k { T.Node(l, v, insert(r, k)) } else { t },
  }
}
fn walk(t: T, out: Array[String]) -> Array[String] {
  match t { T.Leaf => out, T.Node(l, v, r) => walk(r, walk(l, out).push(v)) }
}
fn main() effects { Console } {
  let words = ["m", "c", "x", "a", "d", "m", "z"]
  let mut t = T.Leaf
  for w in words {
    t = insert(t, w)
  }
  println(walk(t, []))
  println(words)
}
"#,
    ];
    for src in cases {
        differential(src);
    }
}

/// Every shipped sample which the direct native route supports.
/// Issue #1269: how many updates and how many elements a function keeps.
fn stores(src: &str) -> (usize, usize) {
    let src =
        format!("struct Row {{ a: Int, b: Int, c: Int, xs: Array[Int] }}\n{src}\nfn main() {{}}\n");
    let checked = parse(&src).unwrap();
    let checked = check(&checked).unwrap();
    let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let verified = verify_aot(&mut core, &OptConfig::all()).unwrap();
    let f = verified.program().functions.iter();
    let f = f.clone().find(|f| f.signature.item.name == "f").unwrap();
    let ops = || f.blocks.iter().flat_map(|b| &b.instructions).map(|i| &i.op);
    let updates = ops().filter(|o| matches!(o, ir::core::Op::Update { .. }));
    let reads = ops().filter(|o| matches!(o, ir::core::Op::Index(..)));
    (updates.count(), reads.count())
}

#[test]
fn updates_of_one_row_become_one_store() {
    let set = |i: &str, field: &str, v: &str| {
        let value = |f: &str| match f == field {
            true => v.to_string(),
            false => format!("rs[{i}].{f}"),
        };
        let [a, b, c, xs] = ["a", "b", "c", "xs"].map(value);
        format!("  rs[{i}] = Row {{ a: {a}, b: {b}, c: {c}, xs: {xs} }}\n")
    };
    let f = |body: &str| {
        stores(&format!(
            "fn f(mut rs: Array[Row], i: Int, j: Int, v: Int) -> Array[Row] {{\n{body}  rs\n}}"
        ))
    };
    let [a, b, c] = ["a", "b", "c"].map(|x| set("i", x, "v"));
    assert_eq!(f(&a).0, 1);
    assert_eq!(f(&format!("{a}{b}")), (1, 1));
    assert_eq!(f(&format!("{a}{b}{c}")), (1, 1));
    // The same field twice, and values that read what was just written.
    assert_eq!(
        f(&format!("{a}{a}{}", set("i", "a", "rs[i].a + 1"))),
        (1, 1)
    );
    // The division may fail: the first read has already checked the index.
    assert_eq!(f(&format!("{a}{}", set("i", "b", "9 / v"))), (1, 1));
    assert_eq!(
        f(&format!("{}{}", set("0", "a", "v"), set("0", "c", "v"))),
        (1, 1)
    );
    // A new array stays the last thing to be written.
    assert_eq!(f(&format!("{a}{}", set("i", "xs", "[v]"))), (1, 1));

    // Another index may be the same one.
    let other = set("j", "b", "v");
    assert_eq!(f(&format!("{a}{other}")).0, 2);
    assert_eq!(f(&format!("{a}{other}{a}")).0, 3);
    // Somebody else sees the first store.
    assert_eq!(
        f(&format!(
            "{a}  let old = rs\n{b}  if v == 3 {{ return old }}\n"
        ))
        .0,
        2
    );
    assert_eq!(f(&format!("{}{b}", set("i", "xs", "[v]"))).0, 2);
    // Nothing has checked the index before the first store, so that it must
    // fail ahead of the division.
    let whole = |b: &str| format!("  rs[i] = Row {{ a: v, b: {b}, c: 1, xs: [] }}\n");
    assert_eq!(f(&format!("{}{}", whole("1"), whole("9 / v"))).0, 2);
}

#[test]
fn samples_match_the_identity_layout() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![];
    for dir in [
        "tests/native_cases",
        "../../tests/conformance",
        "../shiki-cli/tests/dense",
        "../shiki-cli/tests/selfhost",
    ] {
        for e in fs::read_dir(root.join(dir)).unwrap() {
            let path = e.unwrap().path();
            if path.extension().is_some_and(|x| x == "shiki") {
                files.push(path);
            }
        }
    }
    files.sort();
    let mut covered = 0;
    let mut skipped = BTreeMap::<String, usize>::new();
    let (mut logical, mut physical, mut reused) = (0, 0, 0);
    for path in files {
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        let src = fs::read_to_string(&path).unwrap();
        let row = on_big_stack(|| {
            let ast = parse(&src).ok()?;
            let checked = check(&ast).ok()?;
            let run = |d, tail| native(&checked, d, NativeOptConfig::all(), tail, None);
            let new = match run(COMPRESSED, false) {
                Ok(r) => r,
                Err(e) => return Some(Err(e)),
            };
            compare(&name, &new, &run(IDENTITY, false).unwrap());
            Some(Ok((
                new.frames.iter().map(|f| f.logical).sum::<usize>(),
                new.frames.iter().map(|f| f.physical).sum::<usize>(),
                new.frames
                    .iter()
                    .filter(|f| f.owner_slots < f.owners)
                    .count(),
            )))
        });
        match row {
            Some(Ok((l, p, r))) => {
                covered += 1;
                logical += l;
                physical += p;
                reused += r;
            }
            Some(Err(e)) => {
                let feature = e.rsplit("feature: ").next().unwrap().to_owned();
                *skipped.entry(feature).or_default() += 1;
            }
            None => {}
        }
    }
    println!(
        "{covered} programs, {logical} logical, {physical} physical, {reused} functions reuse an owner Slot, {} unsupported",
        skipped.values().sum::<usize>()
    );
    assert!(covered >= 25, "{covered}: {skipped:?}");
    assert!(physical * 2 < logical);
    assert!(reused > 30);
}

/// Cancellation inside a handler unwinds through reused Slots.
#[test]
fn cancellation_runs_cleanup() {
    let src = include_str!("native_cancel/handler_cancel.shiki");
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let run = |d| {
        native(
            &checked,
            d,
            NativeOptConfig::all(),
            true,
            Some(Deadline::after(30)),
        )
        .unwrap()
    };
    let (new, old) = (run(COMPRESSED), run(IDENTITY));
    assert_eq!(new.result.as_ref().unwrap_err().code, "SHK-R009");
    compare("handler_cancel", &new, &old);
}

/// Small deterministic generator (xorshift) of programs that keep strings,
/// arrays, records and options alive over random control flow.
struct Gen {
    seed: u64,
    src: String,
    depth: usize,
    looped: bool,
    fresh: usize,
}

impl Gen {
    fn below(&mut self, n: u64) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 8) % n
    }
    fn string(&mut self) -> String {
        match self.below(5) {
            0 => format!("(s{} + s{})", self.below(3), self.below(3)),
            1 => format!("(s{} + num(n{}))", self.below(3), self.below(3)),
            2 => "p.name".into(),
            3 => format!("text(o{})", self.below(2)),
            _ => format!("s{}", self.below(3)),
        }
    }
    fn int(&mut self) -> String {
        match self.below(6) {
            0 => format!("(n{} + {})", self.below(3), self.below(9)),
            1 => format!("a{}.len()", self.below(2)),
            2 => format!("s{}.len()", self.below(3)),
            // Rarely out of range: a trap with live owners.
            3 if self.below(4) == 0 => {
                format!("a{}[n{} % (a0.len() + 1)]", self.below(2), self.below(3))
            }
            4 => format!("(n{} % 7 - {})", self.below(3), self.below(3)),
            _ => format!("n{}", self.below(3)),
        }
    }
    fn line(&mut self, text: &str) {
        self.src += &"  ".repeat(self.depth + 1);
        self.src += text;
        self.src.push('\n');
    }
    fn block(&mut self, open: &str, close: &str) {
        self.line(open);
        self.depth += 1;
        for _ in 0..1 + self.below(4) {
            self.statement();
        }
        self.depth -= 1;
        self.line(close);
    }
    fn statement(&mut self) {
        let nest = self.depth < 3;
        match self.below(if nest { 17 } else { 12 }) {
            0 | 1 => {
                let v = self.string();
                let n = self.below(3);
                self.line(&format!("s{n} = cut({v})"));
            }
            2 => {
                let v = self.int();
                let n = self.below(3);
                self.line(&format!("n{n} = {v} % 1000"));
            }
            3 => {
                let v = self.int();
                let (a, b) = (self.below(2), self.below(2));
                self.line(&format!("a{a} = keep(a{b}).push({v})"));
            }
            4 => {
                let v = self.int();
                let a = self.below(2);
                self.line(&format!("if a{a}.len() > 0 {{ a{a}[0] = {v} }}"));
            }
            5 => {
                let (a, b) = (self.below(3), self.below(3));
                if a != b {
                    let t = self.fresh;
                    self.fresh += 1;
                    self.line(&format!("let t{t} = s{a}"));
                    self.line(&format!("s{a} = s{b}"));
                    self.line(&format!("s{b} = t{t}"));
                } else {
                    let t = self.fresh;
                    self.fresh += 1;
                    self.line(&format!("let t{t} = a0"));
                    self.line("a0 = a1");
                    self.line(&format!("a1 = t{t}"));
                }
            }
            6 => {
                let (s, n) = (self.string(), self.below(2));
                self.line(&format!("p = P {{ name: cut({s}), xs: a{n} }}"));
            }
            7 => {
                let (s, n) = (self.string(), self.below(2));
                self.line(&format!(
                    "o{n} = if n0 % 2 == 0 {{ Some(cut({s})) }} else {{ None }}"
                ));
            }
            8 => {
                let s = self.string();
                self.line(&format!("println({s})"));
            }
            9 => {
                let s = self.int();
                self.line(&format!("println({s})"));
            }
            10 => {
                let (s, n) = (self.string(), self.int());
                self.line(&format!("n1 = deep(n0 % 4, {s}, a1) + {n} % 50"));
            }
            11 if self.looped => {
                let word = if self.below(2) == 0 {
                    "break"
                } else {
                    "continue"
                };
                let n = self.below(5);
                self.line(&format!("if n0 % 5 == {n} {{ {word} }}"));
            }
            12 | 13 => {
                let (a, b) = (self.int(), self.int());
                self.block(&format!("if {a} < {b} {{"), "}");
                if self.below(2) == 0 {
                    self.src.pop();
                    self.src += " else {\n";
                    self.depth += 1;
                    self.statement();
                    self.depth -= 1;
                    self.line("}");
                }
            }
            14 => {
                let (n, k) = (self.below(4) + 1, self.fresh);
                self.fresh += 1;
                let old = std::mem::replace(&mut self.looped, true);
                self.block(&format!("for i{k} in 0..<{n} {{ n0 = n0 + i{k}"), "}");
                self.looped = old;
            }
            15 => {
                let (n, k) = (self.below(2), self.fresh);
                self.fresh += 1;
                self.line(&format!("match o{n} {{"));
                self.depth += 1;
                self.block(&format!("Some(v{k}) => {{ s0 = cut(v{k} + s1)"), "},");
                self.block("None => {", "},");
                self.depth -= 1;
                self.line("}");
            }
            _ => {
                let s = self.string();
                self.line(&format!("let w{} = {s}", self.fresh));
                self.line(&format!("defer {{ println(w{}) }}", self.fresh));
                self.fresh += 1;
            }
        }
    }
}

fn random_program(seed: u64) -> String {
    let mut g = Gen {
        seed: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
        src: r#"struct P { name: String, xs: Array[Int] }
fn cut(s: String) -> String { if s.len() > 40 { "cut" + num(s.len()) } else { s } }
fn text(o: Option[String]) -> String { match o { Some(s) => s, None => "none" } }
fn keep(xs: Array[Int]) -> Array[Int] { if xs.len() > 12 { [xs[0]] } else { xs } }
fn deep(n: Int, s: String, xs: Array[Int]) -> Int {
  let t = cut(s + num(n))
  if n <= 0 { return t.len() + xs.len() }
  deep(n - 1, t, keep(xs).push(n)) + t.len()
}
fn work(k: Int) -> Int effects { Console } {
  let mut n0 = k
  let mut n1 = 3
  let mut n2 = k * 5
  let mut s0 = "s" + num(k)
  let mut s1 = "one"
  let mut s2 = s0 + s1
  let mut a0 = [k, 2, 3]
  let mut a1 = a0
  let mut p = P { name: s2, xs: a0 }
  let mut o0: Option[String] = Some(s1)
  let mut o1: Option[String] = None
"#
        .into(),
        depth: 0,
        looped: false,
        fresh: 0,
    };
    for _ in 0..14 {
        g.statement();
    }
    g.src += r#"  println(s0 + "|" + s1 + "|" + s2 + "|" + p.name)
  println(a0)
  println(a1)
  println(p.xs)
  println(o0)
  println(o1)
  n0 + n1 + n2
}
fn main() effects { Console } {
  for k in 0..<4 { println(work(k)) }
}
"#;
    g.src
}

/// Shards keep one test short; they run at the same time by default.
fn random_shard(shard: u64) {
    let (mut traps, mut reused) = (0, 0);
    let seeds = (1..=36).filter(|s| s % 4 == shard);
    for seed in seeds {
        let repr = if seed % 3 == 0 {
            NativeOptConfig::none()
        } else {
            NativeOptConfig::all()
        };
        let run = differential_in(&random_program(seed), &[repr]);
        traps += usize::from(run.result.is_err());
        reused += run
            .frames
            .iter()
            .filter(|f| f.owner_slots < f.owners)
            .count();
    }
    println!("{traps} of 9 programs trap, {reused} functions reuse an owner Slot");
    assert!((1..9).contains(&traps), "{traps}");
    assert!(reused >= 9);
}

#[test]
fn random_programs_0() {
    random_shard(0);
}

#[test]
fn random_programs_1() {
    random_shard(1);
}

#[test]
fn random_programs_2() {
    random_shard(2);
}

#[test]
fn random_programs_3() {
    random_shard(3);
}
