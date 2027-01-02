//! Issue #610: direct calls that pass `Option` values of scalars without a
//! Slot frame. Every program runs in the evaluator and in native code with
//! and without `SHIKI_OPT_DISABLE=composite-calls`. Output, diagnostics,
//! backtraces and references must agree, and every frame that disappears
//! must be a frameless call.
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    CALL_DEPTH_LIMIT, check, ir,
    ir::opt::{OptConfig, verify_aot, verify_native},
    native_abi::NativeOptConfig,
    native_codegen::{
        Exclusion, SlotStats,
        jit::{self, Counts, Deadline},
    },
};
use shiki_syntax::{Diagnostic, parse};

#[path = "native_cases/aggregates.rs"]
mod aggregates;
#[path = "native_cases/cells.rs"]
mod cells;
#[path = "native_cases/depths.rs"]
mod depths;
#[path = "native_cases/handles.rs"]
mod handles;
#[path = "native_cases/states.rs"]
mod states;
#[path = "native_cases/updates.rs"]
mod updates;

struct Run {
    output: String,
    result: Result<(), Diagnostic>,
    counts: Counts,
    frames: Vec<SlotStats>,
    clif: String,
}

impl Run {
    fn of(&self, name: &str) -> &SlotStats {
        let mut found = self.frames.iter().filter(|f| f.function == name);
        let f = found.next().unwrap_or_else(|| panic!("{name}"));
        assert!(found.next().is_none(), "{name}");
        f
    }
    fn composites(&self) -> usize {
        self.frames.iter().filter(|f| f.composite).count()
    }
    fn saved(&self, old: &Run) -> usize {
        old.counts.frame_count - self.counts.frame_count
    }
}

/// Deep recursion needs more than the default test thread stack.
fn on_big_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    on_stack(64 << 20, f)
}

fn on_stack<T: Send>(bytes: usize, f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(bytes)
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
) -> Run {
    let mut core = ir::lower_checked_to_core_with(checked, ir::Extensions::NATIVE).unwrap();
    let opt = OptConfig::from_disable_list(disable).unwrap();
    let verified = if tail {
        verify_aot(&mut core, &opt)
    } else {
        verify_native(&mut core, &opt)
    }
    .unwrap();
    let jit = jit::compile_verified_with_opt(&verified, repr, &opt).unwrap();
    let mut counts = Counts::default();
    let mut output = vec![];
    let main = jit.function("main").unwrap();
    let result = jit
        .call_with_output(main, deadline, &mut counts, Some(&mut output))
        .map(|_| ());
    Run {
        output: String::from_utf8(output).unwrap(),
        result,
        counts,
        frames: jit.slot_frames().to_vec(),
        clif: jit.clif().to_owned(),
    }
}

fn failure(r: &Result<(), Diagnostic>) -> Option<String> {
    r.as_ref()
        .err()
        .map(|d| format!("{} {:?} {} {:?}", d.code, d.span, d.message, d.backtrace))
}

/// Every body is scalar, composite, or excluded for one reason.
fn partition(name: &str, frames: &[SlotStats]) {
    let count = |f: fn(&SlotStats) -> bool| frames.iter().filter(|s| f(s)).count();
    let parts = [
        count(|s| s.frameless && !s.composite),
        count(|s| s.frameless && s.composite),
        count(|s| matches!(s.exclusion, Some(Exclusion::Root(..)))),
        count(|s| matches!(s.exclusion, Some(Exclusion::Callee(_)))),
    ];
    assert_eq!(parts.iter().sum::<usize>(), frames.len(), "{name}");
    for s in frames {
        assert_eq!(s.frameless, s.exclusion.is_none(), "{name}: {s:?}");
    }
}

fn compare(name: &str, new: &Run, old: &Run) {
    assert_eq!(new.output, old.output, "{name}");
    assert_eq!(failure(&new.result), failure(&old.result), "{name}");
    assert_eq!(new.counts.alloc_count, old.counts.alloc_count, "{name}");
    // An inspected option is not retained again for its unread payload.
    assert!(new.counts.retain_count <= old.counts.retain_count, "{name}");
    for c in [&new.counts, &old.counts] {
        assert_eq!(c.alloc_count, c.free_count, "{name}: {c:?}");
        assert_eq!(c.alloc_count + c.retain_count, c.release_count, "{name}");
    }
    assert!(new.counts.frame_count <= old.counts.frame_count, "{name}");
    assert_eq!(old.composites(), 0, "{name}");
    for (a, b) in new.frames.iter().zip(&old.frames) {
        assert_eq!(a.function, b.function);
        // Scalar calls stay frameless, and no layout needs a fallback.
        assert!(a.frameless || !b.frameless, "{name}: {a:?}");
        assert_eq!(a.identity, b.identity, "{name}: {a:?}");
        assert!(
            matches!(a.identity, None | Some("disabled")),
            "{name}: {a:?}"
        );
        if a.composite {
            assert!(a.frameless && a.physical == 0, "{name}: {a:?}");
        }
    }
    partition(name, &new.frames);
    partition(name, &old.frames);
    // Scalar functions differ only by a shared result area.
    let (a, b) = (stack_slots(new), stack_slots(old));
    if new.composites() == 0 {
        assert!(a.iter().zip(&b).all(|(a, b)| a <= b), "{name}");
        assert!(a != b || new.clif == old.clif, "{name}");
    }
}

/// Without inlining, so that every source call stays a call. The other
/// pipelines are compared as well.
fn differential(src: &str) -> (Run, Run) {
    on_big_stack(|| {
        let ast = parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let mut out = vec![];
        let expected = checked.run(&mut out).map(|_| ());
        let mut last = None;
        for (disable, repr, tail) in [
            ("none", NativeOptConfig::all(), true),
            ("inline", NativeOptConfig::none(), false),
            ("inline,rc-elision", NativeOptConfig::all(), false),
            ("inline,slot-compression", NativeOptConfig::all(), true),
            ("inline", NativeOptConfig::all(), false),
        ] {
            let off = format!("{disable},composite-calls");
            let new = native(&checked, disable, repr, tail, None);
            let old = native(&checked, &off, repr, tail, None);
            compare(src, &new, &old);
            assert_eq!(new.output, String::from_utf8_lossy(&out), "{src}");
            assert_eq!(failure(&new.result), failure(&expected), "{src}");
            if !repr.option_repr {
                assert_eq!(new.composites(), 0, "boxed options need a frame");
            }
            last = Some((new, old));
        }
        last.unwrap()
    })
}

#[test]
fn scalar_options_keep_every_slot_field() {
    // Printing reads kind, inner and the variant name. Equality and the array
    // read the stored word and payload.
    let (new, old) = differential(
        r#"
fn int(n: Int) -> Option[Int] { if n < 0 { None } else { Some(n) } }
fn bool(n: Int) -> Option[Bool] { if n < 0 { None } else { Some(n > 0) } }
fn unit(n: Int) -> Option[Unit] { if n < 0 { None } else { Some(()) } }
fn same(o: Option[Int]) -> Option[Int] { o }
fn flag(o: Option[Bool]) -> Int { match o { Some(b) => if b { 2 } else { 1 }, None => 0 } }
fn done(o: Option[Unit]) -> Bool { match o { Some(_) => true, None => false } }
fn main() effects { Console } {
  for n in [-1, 0, 7] {
    println(int(n))
    println(bool(n))
    println(unit(n))
    println(same(int(n)))
    println(flag(bool(n)))
    println(done(unit(n)))
    println(int(n) == Some(0))
    println(int(n) == None)
    println([int(n), None, Some(3)])
  }
}
"#,
    );
    for name in ["int", "bool", "unit", "same", "flag", "done"] {
        assert!(new.of(name).composite, "{name}");
        assert_eq!(
            old.of(name).exclusion.as_ref().map(ToString::to_string),
            Some(format!(
                "root:{}/InlineOption",
                if ["same", "flag", "done"].contains(&name) {
                    "parameter"
                } else {
                    "result"
                }
            ))
        );
    }
    // 3 iterations: int 6 times, bool and unit twice, the others once.
    assert_eq!(new.saved(&old), 3 * (6 - 1 + 2 + 2 + 3));
}

/// Issue #1269: a callee may end the last owner of the net, or write to it,
/// while the caller still reads an array inside one of its rows.
#[test]
fn nested_arrays_survive_a_callee_that_takes_their_parent() {
    let rows = include_str!("support/nested_rows.shiki");
    let src = format!(
        "{rows}
fn end(net: Net) -> Int {{ net.nodes.len() }}
fn clear(net: Net, n: Int) -> Net {{
  let mut nodes = net.nodes
  nodes[n] = Node {{ value: 9.0, ins: [], outs: [n] }}
  Net {{ nodes, edges: net.edges }}
}}
fn read(net: Net, s: Int) -> Int {{ net.nodes[s].ins[1] * 10 + net.edges[s].to }}
fn only_read(net: Net) -> Int {{
  let mut sum = 0
  for n in 0..<net.nodes.len() {{ for s in net.nodes[n].ins {{ sum += read(net, s) + s }} }}
  sum
}}
fn taken(net: Net) -> Int {{
  let ins = net.nodes[1].ins
  let mut sum = end(net)
  for s in ins {{ sum += s * 10 }}
  sum
}}
fn cleared(start: Net) -> Int {{
  let mut net = start
  let mut sum = 0
  for n in 0..<net.nodes.len() {{
    for s in net.nodes[n].ins {{ net = clear(net, n); sum += s * 10 + net.nodes[n].ins.len() }}
  }}
  sum
}}
fn main() effects {{ Console }} {{
  println((only_read(net(4)), taken(net(4)), cleared(net(4))))
  let a = net(5)
  println((only_read(a), taken(a), cleared(a)))
  println((a.nodes[1].ins, a.nodes[4].outs))
}}
"
    );
    on_big_stack(|| {
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap();
        let mut out = vec![];
        checked.run(&mut out).unwrap();
        for disable in ["none", "inline", "inline,composite-calls", "inline,reuse"] {
            let run = native(&checked, disable, NativeOptConfig::all(), true, None);
            assert!(run.result.is_ok(), "{disable}: {:?}", run.result);
            assert_eq!(run.output, String::from_utf8_lossy(&out), "{disable}");
            let c = &run.counts;
            assert_eq!(c.alloc_count, c.free_count, "{disable}: {c:?}");
            assert_eq!(c.alloc_count + c.retain_count, c.release_count, "{disable}");
        }
    });
}

#[test]
fn a_reused_slot_loses_its_old_fields() {
    let (new, old) = differential(
        r#"
fn b(n: Int) -> Option[Bool] { if n % 3 == 0 { None } else { Some(n % 2 == 0) } }
fn i(n: Int) -> Option[Int] { if n % 2 == 0 { None } else { Some(n) } }
fn main() effects { Console } {
  let mut keep: Option[Int] = Some(41)
  for n in 0..<7 {
    println(b(n))
    println(i(n))
    let old = keep
    keep = i(n + 1)
    println(old)
    println(b(n + 1))
  }
  println(keep)
}
"#,
    );
    assert!(new.of("b").composite && new.of("i").composite);
    assert_eq!(new.saved(&old), 28);
    let main = new.of("main");
    assert!(main.immediate_slots < main.immediates, "{main:?}");
}

#[test]
fn options_flow_through_loops_and_parallel_copies() {
    let (new, old) = differential(
        r#"
fn spin(n: Int, start: Option[Int], flag: Option[Bool]) -> Option[Int] {
  let mut a = start
  let mut b: Option[Int] = None
  let mut c = flag
  let mut k = 0
  while k < n {
    let t = a
    a = b
    b = t
    match a { Some(x) => { if x % 5 == 0 { c = None } else { c = Some(x > 9) }; b = Some(x + k) }, None => {} }
    k = k + 1
  }
  match c { Some(true) => a, Some(false) => b, None => Some(0 - k) }
}
fn mix(x: F64, o: Option[Int], c: Char, p: Option[Unit]) -> F64 {
  let base = match o { Some(n) => x + n.to_f64(), None => x - 1.0 }
  match p { Some(_) => base * 2.0, None => if c == 'a' { base + 97.0 } else { base } }
}
fn main() effects { Console } {
  for n in 0..<9 {
    println(spin(n, Some(n), Some(true)))
    println(spin(n, None, None))
    println(mix(0.5, spin(n, Some(3), None), 'a', Some(())) > 4.0)
    println(mix(0.5, None, 'a', None) == 96.5)
  }
}
"#,
    );
    assert!(new.of("spin").composite && new.of("mix").composite);
    assert_eq!(new.saved(&old), 9 * 5);
}

/// Equal owners do not imply equal Slots: the interior pointer, the length
/// and the inner kind differ. These calls keep the ordinary boundary.
/// `selfhost_slots` adds views that start inside their owner, which only the
/// Stage 2 route can put into an unboxed option.
#[test]
fn owned_and_boxed_options_keep_the_slot_boundary() {
    let (new, old) = differential(
        r#"
struct P { name: String }
fn text(n: Int, s: String) -> Option[String] { if n > 0 { Some(s) } else { None } }
fn list(n: Int, xs: Array[Int]) -> Option[Array[Int]] { if n > 0 { Some(xs) } else { None } }
fn echo[T](o: Option[T]) -> Option[T] { o }
fn is_text(o: Option[String]) -> Bool { match o { Some(_) => true, None => false } }
fn total(o: Option[Array[Int]]) -> Int {
  match o { Some(xs) => { let mut s = 0; for x in xs { s = s + x }; s }, None => 0 - 1 }
}
fn nested(n: Int) -> Option[Option[Int]] { if n > 1 { Some(Some(n)) } else if n > 0 { Some(None) } else { None } }
fn pair(n: Int) -> Option[P] { if n > 0 { Some(P { name: "p" + "q" }) } else { None } }
fn real(n: Int) -> Option[F64] { if n > 0 { Some(0.5) } else { None } }
fn main() effects { Console } {
  let shared = [10, 20, 30, 40]
  let word = "ab" + "cdef"
  let views = [shared, [1, 2]]
  for n in 0..<3 {
    println(echo(text(n, word)))
    println(echo(text(n, "x" + word)))
    println(is_text(text(n, word)))
    println(echo(list(n, shared)))
    println(total(list(n, views[1])))
    println(total(echo(list(n, shared.push(n)))))
    println(echo(nested(n)))
    println(match echo(pair(n)) { Some(p) => p.name, None => "none" })
    println(match echo(real(n)) { Some(x) => x > 0.0, None => false })
    println(echo(Some(n)))
  }
  println(shared)
  println(word)
}
"#,
    );
    let why = |name: &str| new.of(name).exclusion.as_ref().map(ToString::to_string);
    for (name, want) in [
        ("total", "root:parameter/NicheOption"),
        ("text", "root:parameter/String"),
        ("nested", "root:result/BoxedAdt"),
        ("pair", "root:result/NicheOption"),
    ] {
        assert_eq!(why(name).as_deref(), Some(want), "{name}");
    }
    assert!(new.of("real").composite, "an F64 needs no owner");
    // Of all instances of `echo`, those of Option[Int] and Option[F64] are
    // direct.
    let echo: Vec<_> = new
        .frames
        .iter()
        .filter(|f| f.function.starts_with("echo") && f.composite)
        .collect();
    assert_eq!(echo.len(), 2, "{echo:?}");
    assert!(new.of("is_text").composite, "only asks for the variant");
    assert_eq!(new.saved(&old), 3 + 3 + 2 * 3);
    assert!(new.counts.alloc_count > 0 && new.counts.retain_count > 0);
}

/// The callee learns only `owner != NULL`. The Slot and its reference stay
/// with the caller, which releases a consumed argument exactly once.
#[test]
fn inspected_options_keep_their_owner_in_the_caller() {
    let src = |last: i64| {
        format!(
            r#"
fn some[T](o: Option[T]) -> Bool {{ match o {{ Some(_) => true, None => false }} }}
fn check(o: Option[String], p: Option[Array[Int]], n: Int) -> Option[Int] {{
  let a = match o {{ Some(_) => 100 / n, None => 1 }}
  match p {{ Some(_) => Some(a), None => None }}
}}
fn make(n: Int) -> Option[String] {{ if n % 2 == 0 {{ Some("m" + n.to_string()) }} else {{ None }} }}
fn work(n: Int, shared: Array[Int]) effects {{ Console }} {{
  let kept = "kept" + n.to_string()
  defer {{ println(kept) }}
  let o = make(n)
  println(some(o))
  println(o)
  println(some(make(n + 1)))
  println(some(Some(shared.push(5))))
  println(check(o, Some(shared), 5))
  println(check(o, None, 5))
  println(check(make(0), Some([1, 2].push(n)), n))
}}
fn main() effects {{ Console }} {{
  let shared = [1, 2, 3, 4]
  work(4, shared)
  work(1, shared)
  println(shared)
  work({last}, shared)
}}
"#
        )
    };
    for (last, code) in [(2, None), (0, Some("SHK-R002"))] {
        let (new, old) = differential(&src(last));
        assert_eq!(new.result.as_ref().err().map(|d| d.code), code);
        assert!(new.of("check").composite);
        let some = |f: &&SlotStats| f.function.starts_with("some") && f.composite;
        assert_eq!(new.frames.iter().filter(some).count(), 2);
        assert!(
            new.frames
                .iter()
                .filter(|f| f.frameless)
                .all(|f| f.owner_slots + f.physical == 0 && f.register_only == f.values)
        );
        assert_eq!(new.saved(&old), 3 * 6);
        assert!(new.counts.retain_count < old.counts.retain_count);
    }
}

#[test]
fn recursive_groups_stay_or_fall_together() {
    let group = |extra: &str, last: &str| {
        format!(
            r#"
{extra}
fn a(n: Int, o: Option[Int]) -> Option[Int] {{ if n <= 0 {{ o }} else {{ b(n - 1, o) }} }}
fn b(n: Int, o: Option[Int]) -> Option[Int] {{
  let r = c(n - 1, match o {{ Some(x) => Some(x + n), None => Some(0) }})
  match r {{ Some(x) if x % 7 == 0 => None, _ => r }}
}}
fn c(n: Int, o: Option[Int]) -> Option[Int] {{ let r = a(n - 1, o); {last} }}
fn main() effects {{ Console }} {{ for n in 0..<20 {{ println(a(n, None)) }} }}
"#
        )
    };
    let (pure, old) = differential(&group("", "r"));
    for name in ["a", "b", "c"] {
        assert!(pure.of(name).composite, "{name}");
        assert!(!old.of(name).frameless, "{name}");
    }
    // Only the frame of main is left.
    assert_eq!(pure.counts.frame_count, 1);
    let (mixed, old) = differential(&group(
        "fn size(xs: Array[Int]) -> Int { xs.len() }",
        "if size([n]) == 1 { r } else { None }",
    ));
    assert_eq!(mixed.saved(&old), old.counts.frame_count - 1);
    for name in ["a", "b", "c", "size"] {
        assert!(mixed.of(name).frameless);
    }

    // Scalar recursion with one call per body is the same in both modes.
    let (new, old) = differential(
        r#"
fn even(n: Int) -> Bool { if n == 0 { true } else { odd(n - 1) } }
fn odd(n: Int) -> Bool { if n == 0 { false } else { even(n - 1) } }
fn main() effects { Console } { println([1]); println(even(31)) }
"#,
    );
    assert!(new.of("even").frameless && new.of("odd").frameless);
    assert_eq!((new.saved(&old), new.composites()), (0, 0));
    assert!(!new.clif.contains("stack_load"));
}

#[test]
fn traps_release_owners_and_leave_the_old_result() {
    // `last` keeps the value of the previous success when a later call traps.
    let src = |n: i64| {
        format!(
            r#"
fn div(n: Int, d: Option[Int]) -> Option[Int] {{ match d {{ Some(x) => Some(n / x), None => None }} }}
fn relay(n: Int, d: Option[Int]) -> Option[Int] {{
  let r = div(n, d)
  match r {{ Some(x) => Some(x + 9223372036854775800), None => r }}
}}
fn work(xs: Array[String], d: Int) -> Option[Int] effects {{ Console }} {{
  let name = xs[0] + "!"
  let mut last: Option[Int] = Some(5)
  defer {{ println(name) }}
  defer {{ println(last) }}
  last = div(8, Some(4))
  last = relay(100, Some(d))
  println(name + xs[1])
  last
}}
fn main() effects {{ Console }} {{
  println(work(["a" + "b", "c"], 50))
  println(work(["d" + "e", "f"], {n}))
}}
"#
        )
    };
    for (n, code, trace) in [(0, "SHK-R002", 4), (1, "SHK-R001", 3)] {
        let (new, old) = differential(&src(n));
        let d = new.result.as_ref().unwrap_err();
        assert_eq!(d.code, code);
        assert_eq!(d.backtrace.as_ref().unwrap().frames.len(), trace, "{d:?}");
        assert!(new.output.ends_with("Some(2)\nde!\n"), "{}", new.output);
        assert!(new.of("div").composite && new.of("relay").composite);
        assert!(new.saved(&old) >= 5);
    }
}

/// The result area is read, and the result Slot written, only in the block
/// reached with a zero status.
#[test]
fn a_failed_call_never_reads_the_result_area() {
    let src = r#"struct Wide { a: Int, b: Int, c: Int, d: Int, e: Int, f: Int }
fn wide(k: Int) -> Wide {
  Wide { f: k + 5, a: k, b: k + 1, c: k + 2, d: k + 3, e: k + 4 }
}
fn main() effects { Console } {
  let a = wide(2)
  let b = wide(5)
  println(a.f + b.b)
  let bad = wide(Int.MAX)
  println(bad.a)
}
"#;
    let new = heap_run(src, "inline");
    assert_eq!(new.output, "13\n");
    assert_eq!(new.result.as_ref().unwrap_err().code, "SHK-R001");
    assert!(new.of("wide").frameless);
    assert_eq!(new.counts.alloc_count, 0);
    let mut calls = 0;
    for function in new.clif.split("\nfunction ") {
        let mut areas = std::collections::BTreeMap::new();
        let (mut ok, mut block) = (std::collections::BTreeSet::new(), String::new());
        let mut pending: Option<String> = None;
        for line in function.lines().map(str::trim) {
            if line.starts_with("block") {
                block = line.split(['(', ':', ' ']).next().unwrap().into();
            } else if let Some((_, area)) = line.split_once("= stack_addr.i64 ") {
                let addr = line.split_whitespace().next().unwrap();
                let slot = area.split('+').next().unwrap();
                areas.insert(addr, slot.to_owned());
            } else if line.contains("= call ") {
                pending = line
                    .split(['(', ')', ',', ' '])
                    .find_map(|v| areas.get(v).cloned());
            } else if let Some((_, addr)) = line.split_once("= load.i64 notrap ")
                && let Some(slot) = areas.get(addr)
            {
                assert!(
                    ok.contains(&(slot.clone(), block.clone())),
                    "{line} in {block}: {ok:?}"
                );
            } else if let Some(area) = pending.clone()
                && line.starts_with("brif ")
            {
                // brif status, failure, ok
                let target = line.rsplit(", ").next().unwrap();
                ok.insert((
                    area,
                    target.split([' ', ';', '(']).next().unwrap().to_owned(),
                ));
                pending = None;
                calls += 1;
            } else if let Some((_, rest)) = line.split_once("= stack_load") {
                let area = rest
                    .split_whitespace()
                    .find(|w| w.starts_with("ss"))
                    .unwrap();
                let area = area.split(['+', ',']).next().unwrap();
                assert!(
                    ok.iter().any(|(a, b)| a == area && *b == block),
                    "{line} in {block}: {ok:?}\n{function}"
                );
            }
        }
    }
    assert_eq!(calls, 3, "{calls}\n{}", new.clif);
}

/// A direct function writes an array that only it owns in place. A shared
/// array and growth still take the runtime path, and a failing index still
/// reports its own position.
#[test]
fn updates_of_owned_arrays_need_no_runtime_call() {
    let walk = |more: &str, extra: &str| {
        format!(
            r#"
fn ints(mut a: Array[Int], i: Int) -> Array[Int] {{
  if i >= a.len() {{ a }} else {{
    let mut b = ints(a, i + 1)
    b[i] = b[i] * 2 + 1
    b
  }}
}}
fn reals(mut a: Array[F64], i: Int) -> Array[F64] {{
  if i < 0 {{ a }} else {{ a[i] = a[i] / 4.0; reals(a, i - 1) }}
}}
fn flags(mut a: Array[Bool], i: Int, on: Bool) -> Array[Bool] {{
  if i < 0 {{ a }} else {{ a[i] = on; flags(a, i - 1, !on) }}
}}
fn grow(mut a: Array[Int], n: Int) -> Array[Int] {{
  if n == 0 {{ a }} else {{ a = a.push(n); grow(a, n - 1) }}
}}
fn keep(mut a: Array[Int], n: Int) -> Array[Int] {{
  if n == 0 {{ a }} else {{
    let old = a
    a[n] = n * 100
    let mut b = keep(a, n - 1)
    b[0] = b[0] + old[n]
    b
  }}
}}
fn main() effects {{ Console }} {{
  let kept = [1, 2, 3, 4, 5]
  let a = ints(kept, 0)
  println(a)
  println(kept)
  println(reals([1.0, -0.0, 6.0], 2))
  println(flags([false, false, false, false], 3, true))
  println(grow([], 9))
  println(keep(kept, 4))
  println(kept)
  println(ints([{more}1], 0)[0])
{extra}}}
"#
        )
    };
    let (new, old) = differential(&walk("", ""));
    assert!(new.result.is_ok());
    for name in ["ints", "reals", "flags", "grow", "keep"] {
        assert!(new.of(name).composite, "{name}: {:?}", new.of(name));
        assert!(!old.of(name).composite, "{name}");
    }
    // Two elements more are two updates more, which the runtime does not see.
    let calls = |r: &Run| r.counts.opcode_count;
    let (more, _) = differential(&walk("8, 9, ", ""));
    assert_eq!(calls(&more), calls(&new));
    assert_eq!(more.counts.alloc_count, new.counts.alloc_count);
    let (bad, _) = differential(&walk("", "  println(reals([1.0], 1))\n"));
    assert_eq!(bad.result.unwrap_err().code, "SHK-R007");
}

#[test]
fn depth_limit_and_backtrace_match() {
    let src = r#"
fn down(n: Int, o: Option[Int]) -> Option[Int] {
  let r = down(n + 1, match o { Some(x) => Some(x + 1), None => Some(0) })
  match r { Some(x) => Some(x - 1), None => r }
}
fn main() effects { Console } {
  let kept = "kept" + ""
  defer { println(kept) }
  println(down(0, None))
}
"#;
    let (new, _) = differential(src);
    let d = new.result.as_ref().unwrap_err();
    assert_eq!((d.code, new.output.as_str()), ("SHK-R005", "kept\n"));
    assert!(new.of("down").composite);
    assert_eq!(new.counts.frame_count, 1);
}

/// One entry check per call of `leaf` stays in its caller (#897).
const LEAF: &str = r#"
fn leaf(x: Int, k: Int) -> Int {
  if k == 1 { return x ^ 17 } else { return x + k }
}
"#;

/// The evaluator, and native code where `mix` is a direct callee or, without
/// inlining, calls every `leaf`. The first run is the direct one.
fn checked_leaves(src: &str) -> Run {
    on_big_stack(|| {
        let ast = parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let mut out = vec![];
        let expected = checked.run(&mut out).map(|_| ());
        let [new, old] =
            ["none", "inline"].map(|d| native(&checked, d, NativeOptConfig::all(), true, None));
        for run in [&new, &old] {
            assert_eq!(run.output, String::from_utf8_lossy(&out), "{src}");
            assert_eq!(failure(&run.result), failure(&expected), "{src}");
            assert_eq!(run.counts.alloc_count, run.counts.free_count, "{src}");
            partition(src, &run.frames);
        }
        new
    })
}

#[test]
fn entry_checks_need_no_slot_frame() {
    let body = "  x = leaf(x, 1)\n".repeat(48);
    // `main`, `relay` down to zero, `mix`, then `leaf`.
    for (deepest, code) in [
        (CALL_DEPTH_LIMIT - 1, None),
        (CALL_DEPTH_LIMIT, None),
        (CALL_DEPTH_LIMIT + 1, Some("leaf")),
        (CALL_DEPTH_LIMIT + 2, Some("mix")),
    ] {
        let run = checked_leaves(&format!(
            r#"{LEAF}
fn mix(seed: Int) -> Int {{
  let mut x = seed
{body}  x
}}
fn relay(n: Int) -> Int {{ if n == 0 {{ mix(n) }} else {{ relay(n - 1) + 1 }} }}
fn main() effects {{ Console }} {{
  let kept = "kept" + ""
  defer {{ println(kept) }}
  println(relay({}))
}}
"#,
            deepest - 4
        ));
        // `relay` no longer inherits an exclusion from `mix`.
        for name in ["mix", "relay"] {
            let f = run.of(name);
            assert!(f.frameless && f.physical == 0, "{f:?}");
        }
        assert_eq!(run.counts.frame_count, 1, "only main");
        assert_eq!(run.result.is_ok(), code.is_none(), "{deepest}");
        if let Some(callee) = code {
            let d = run.result.unwrap_err();
            assert_eq!(d.code, "SHK-R005");
            assert_eq!(d.backtrace.unwrap().frames[0].function, callee);
        }
    }
}

/// An entry check removes one obstacle only.
#[test]
fn entry_checks_do_not_admit_other_operations() {
    let body = "  x = leaf(x, 1)\n".repeat(48);
    let run = checked_leaves(&format!(
        r#"{LEAF}
fn talk(seed: Int) -> Int effects {{ Console }} {{
  let mut x = seed
{body}  println(x)
  x
}}
fn strict(seed: Int) -> Int {{
  let mut x = seed
{body}  assert x >= 0
  x
}}
fn above(n: Int) -> Int {{
  let mut x = strict(n)
{body}  x
}}
fn looped(xs: Array[Int]) -> Int {{
  let mut x = 0
  for y in xs {{ x += y }}
{body}  x
}}
fn main() effects {{ Console }} {{
  println(talk(3) + above(4) + looped([1, 2]))
}}
"#
    ));
    for name in ["talk", "strict", "looped"] {
        let f = run.of(name);
        assert!(!f.frameless, "{f:?}");
        assert!(matches!(f.exclusion, Some(Exclusion::Root(..))), "{f:?}");
    }
    let above = run.of("above").exclusion.clone();
    assert!(matches!(above, Some(Exclusion::Callee(f)) if f.ends_with("strict")));
}

/// A trap between two checks, in a direct callee of a caller with owners.
#[test]
fn a_trap_after_an_entry_check_unwinds_like_a_slot_frame() {
    let body = "  x = leaf(x, 1)\n".repeat(24);
    for (d, code) in [(3, None), (0, Some("SHK-R002"))] {
        let run = checked_leaves(&format!(
            r#"{LEAF}
fn mix(seed: Int, d: Int) -> Int {{
  let mut x = seed
{body}  x = x / d
{body}  x
}}
fn work(xs: Array[String], d: Int) -> Int effects {{ Console }} {{
  let own = xs[0] + "!"
  defer {{ println(own) }}
  mix(xs.len(), d)
}}
fn main() effects {{ Console }} {{
  defer {{ println("end") }}
  println(work(["a" + "b"], {d}))
}}
"#
        ));
        assert!(run.of("mix").frameless);
        assert_eq!(run.result.err().map(|d| d.code), code);
    }
}

/// `calls` sequential option calls in the base case of a deep recursion, and
/// in one arm of a caller that has a Slot frame.
fn many_calls(calls: usize, depth: usize) -> String {
    let flips = "    x = flip(x)\n".repeat(calls);
    let scalars = "    x = Some(neg(or0(x)))\n".repeat(calls);
    format!(
        r#"
fn flip(o: Option[Int]) -> Option[Int] {{ match o {{ Some(x) => Some(0 - x), None => Some(1) }} }}
fn or0(o: Option[Int]) -> Int {{ match o {{ Some(x) => x, None => 0 }} }}
fn neg(n: Int) -> Int {{ 0 - n }}
fn down(n: Int, o: Option[Int]) -> Option[Int] {{
  if n == 0 {{
    let mut x = o
{flips}    return x
  }}
  match down(n - 1, o) {{ Some(x) => Some(x + 1), None => None }}
}}
fn mixed(n: Int, o: Option[Int]) -> Option[Int] {{
  if n == 0 {{
    let mut x = o
{scalars}    return x
  }}
  match mixed(n - 1, o) {{ Some(x) => Some(x + 1), None => None }}
}}
fn framed(o: Option[Int]) -> Array[Option[Int]] {{
  let mut x = o
  if or0(o) > 1 {{
{flips}  }} else {{
{flips}  }}
  [x]
}}
fn main() effects {{ Console }} {{
  let kept = ["kept" + ""]
  defer {{ println(kept) }}
  println(framed(Some(2)))
  println(mixed({depth}, Some(3)))
  println(down({depth}, None))
}}
"#
    )
}

/// `relay` and `chain` hold no option. They are frameless only because the
/// options below them no longer exclude their callers.
fn transitive_calls(calls: usize, depth: usize) -> String {
    let relays = "    x = relay(x)\n".repeat(calls);
    format!(
        r#"
fn maybe(n: Int) -> Option[Int] {{ if n == 0 {{ None }} else {{ Some(0 - n) }} }}
fn step(n: Int) -> Int {{ match maybe(n) {{ Some(x) => x, None => 0 }} }}
fn relay(n: Int) -> Int {{ step(n) }}
fn chain(n: Int, o: Int) -> Int {{
  if n == 0 {{
    let mut x = o
{relays}    return x
  }}
  chain(n - 1, o) + 1
}}
fn main() effects {{ Console }} {{
  let kept = ["kept" + ""]
  defer {{ println(kept) }}
  println(chain({depth}, 5))
}}
"#
    )
}

/// Stack slots that Cranelift reserves in each function of a listing.
fn stack_slots(run: &Run) -> Vec<usize> {
    run.clif
        .split("\nfunction ")
        .map(|f| f.matches("= explicit_slot ").count())
        .collect()
}

#[test]
fn one_result_area_serves_every_call_of_an_activation() {
    let (few, many) = (many_calls(1, 3), many_calls(130, 3));
    let (few, many) = (differential(&few).0, differential(&many).0);
    for run in [&few, &many] {
        for name in ["flip", "or0", "down", "mixed"] {
            assert!(run.of(name).composite, "{name}");
        }
        assert!(run.of("framed").frameless);
    }
    let (few, many) = (stack_slots(&few), stack_slots(&many));
    assert_eq!(few, many);
    assert!(few.iter().sum::<usize>() >= 1, "{few:?}");
}

#[test]
fn scalar_callers_share_their_result_area_too() {
    let [few, many] = [1, 256].map(|n| differential(&transitive_calls(n, 3)));
    for (new, old) in [&few, &many] {
        assert!(new.of("step").composite);
        for name in ["relay", "chain"] {
            assert!(new.of(name).frameless && !new.of(name).composite);
            assert!(!old.of(name).frameless);
        }
    }
    assert_eq!(stack_slots(&few.0), stack_slots(&many.0));
    // Without the switch, scalar calls keep the code of #609.
    let fib = "fn fib(n: Int) -> Int { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\n\
               fn main() effects { Console } { println([1]); println(fib(9)) }\n";
    let (new, old) = differential(fib);
    assert!(new.of("fib").frameless && old.of("fib").frameless);
    let count = |r| stack_slots(r).iter().sum::<usize>();
    assert_eq!(count(&old), count(&new) + 3);
}

/// The logical limit must stop a recursion before the 16 MiB stack ends, no
/// matter how many calls the body contains.
#[test]
fn deep_recursion_fits_the_native_stack() {
    for (depth, end) in [(9000, None), (10_001, Some("SHK-R005"))] {
        let src = many_calls(128, depth);
        let ast = parse(&src).unwrap();
        let checked = on_big_stack(|| check(&ast).unwrap());
        let run = on_stack(16 << 20, || {
            native(&checked, "inline", NativeOptConfig::all(), false, None)
        });
        assert!(run.of("down").composite && run.of("mixed").composite);
        assert_eq!(run.result.as_ref().err().map(|d| d.code), end);
        let expected = match end {
            None => "[Some(2)]\nSome(9003)\nSome(8999)\n[\"kept\"]\n",
            Some(_) => "[Some(2)]\n[\"kept\"]\n",
        };
        assert_eq!(run.output, expected);
        assert_eq!(run.counts.alloc_count, run.counts.free_count);

        let src = transitive_calls(256, depth);
        let ast = parse(&src).unwrap();
        let checked = on_big_stack(|| check(&ast).unwrap());
        let run = on_stack(16 << 20, || {
            native(&checked, "inline", NativeOptConfig::all(), false, None)
        });
        assert!(run.of("chain").frameless && !run.of("chain").composite);
        assert_eq!(run.result.as_ref().err().map(|d| d.code), end);
        let sum = if end.is_none() { "9005\n" } else { "" };
        assert_eq!(run.output, format!("{sum}[\"kept\"]\n"));
    }
}

#[test]
fn differentiation_specializes_only_callback_targets() {
    let src = r#"
fn square(x: F64) -> F64 { x * x }
fn apply(f: fn(F64) -> F64, x: F64) -> F64 { f(x) }
fn cube(x: F64) -> F64 {
  let saved = Some(square(x))
  let multiply = fn(y: F64) { x * y }
  match saved { Some(v) => apply(multiply, v), None => 0.0 }
}
fn both(f: fn(F64) -> F64) effects { Console } {
  println((apply(f, 2.0), 2.0.grad(f), 2.0.value_and_grad(f), 2.0.hvp(f, 3.0)))
}
fn main() effects { Console } {
  println(square(3.0))
  both(cube)
  both(fn(x: F64) { apply(square, x) })
}
"#;
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut expected = vec![];
    checked.run(&mut expected).unwrap();
    let run = native(&checked, "inline", NativeOptConfig::all(), false, None);
    assert!(run.result.is_ok());
    assert_eq!(run.output.as_bytes(), expected);
    assert_eq!(
        run.output,
        "9\n(8, Ok(12), Ok((8, 12)), Ok(36))\n(4, Ok(4), Ok((4, 4)), Ok(6))\n"
    );
    partition(src, &run.frames);
    let square: Vec<_> = run
        .frames
        .iter()
        .filter(|f| f.function == "square")
        .collect();
    assert_eq!(square.len(), 2);
    assert!(square[0].frameless && square[0].physical == 0);
    assert!(run.clif.contains("fmul"));
    assert_eq!(
        square[1].exclusion,
        Some(Exclusion::Root("differentiation", None))
    );
    assert!(!square[1].frameless && square[1].physical > 0);
    assert_ne!(run.of("both").exclusion, square[1].exclusion);
    assert_eq!(run.counts.alloc_count, run.counts.free_count);
}

#[test]
fn cancellation_inside_a_direct_callee() {
    let src = r#"
fn wait(o: Option[Int], n: Int) -> Option[Int] {
  let mut x = o
  while n >= 0 { x = match x { Some(n) => if n > 1000 { None } else { Some(n + 1) }, None => Some(0) } }
  x
}
fn main() effects { Console } {
  let kept = "kept" + ""
  let mut last: Option[Int] = Some(1)
  defer { println(kept) }
  defer { println(last) }
  last = wait(Some(2), 1)
}
"#;
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let run = |d| {
        native(
            &checked,
            d,
            NativeOptConfig::all(),
            false,
            Some(Deadline::after(30)),
        )
    };
    let (new, old) = (run("inline"), run("inline,composite-calls"));
    assert!(new.of("wait").composite, "{:?}", new.of("wait"));
    assert_eq!(new.result.as_ref().unwrap_err().code, "SHK-R009");
    assert_eq!(new.output, "Some(1)\nkept\n");
    compare("cancel", &new, &old);
    assert_eq!(new.saved(&old), 1);
}

/// Everything reached through a table, a scheduler or an outside caller
/// keeps the five uniform pointers.
#[test]
fn indirect_and_external_calls_keep_the_slot_boundary() {
    let (new, old) = differential(
        r#"
trait Half { fn half(self: Self) -> Option[Int]; fn seen(self: Self, o: Option[Int]) -> Int }
struct N { n: Int }
impl Half for N {
  fn half(self: Self) -> Option[Int] { half(self.n) }
  fn seen(self: Self, o: Option[Int]) -> Int { or0(o) }
}
fn half(n: Int) -> Option[Int] { if n % 2 == 0 { Some(n / 2) } else { None } }
fn or0(o: Option[Int]) -> Int { match o { Some(x) => x, None => 0 } }
fn zero() -> Option[Int] { Some(0) }
fn each(f: fn(Int) -> Option[Int], n: Int) -> Int { or0(f(n)) }
fn use_dyn(d: dyn Half) -> Int { d.seen(d.half()) }
fn main() effects { Console } {
  let k = 3
  println(each(half, 8))
  println(each(fn(n: Int) { if n > k { Some(n - k) } else { None } }, 8))
  println(use_dyn(N { n: 12 }))
  println(zero())
  println(half(6))
}
"#,
    );
    assert!(new.of("half").composite && new.of("or0").composite);
    assert_eq!(
        new.of("zero").exclusion,
        Some(Exclusion::Root("external-entry", None))
    );
    for f in &new.frames {
        if f.function.contains("closure") {
            assert!(!f.frameless, "{f:?}");
        }
    }
    assert!(new.of("each").frameless);
    assert_eq!(new.saved(&old), 3 + 3 + 2);

    // The host reads eight bytes from the result area of an entry.
    let ast = parse("fn main() -> Option[Int] { Some(7) }").unwrap();
    let checked = check(&ast).unwrap();
    let run = native(&checked, "none", NativeOptConfig::all(), true, None);
    assert!(run.result.is_ok() && !run.of("main").frameless);
}

/// Small deterministic generator (xorshift) over options, integers and an
/// owner that stays live across direct calls.
struct Gen(u64);

impl Gen {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 8) % n
    }
    fn int(&mut self, d: u64) -> String {
        match self.below(if d == 0 { 2 } else { 6 }) {
            0 => format!("{}", self.below(12)),
            1 => "n".into(),
            2 => format!("({} + {})", self.int(d - 1), self.int(d - 1)),
            3 => format!("({} - {})", self.int(d - 1), self.int(d - 1)),
            4 => format!("({} / {})", self.int(d - 1), self.int(d - 1)),
            _ => format!(
                "(match {} {{ Some(x) => x, None => n }})",
                self.option(d - 1)
            ),
        }
    }
    fn option(&mut self, d: u64) -> String {
        match self.below(if d == 0 { 3 } else { 7 }) {
            0 => "o".into(),
            1 => "None".into(),
            2 => "Some(0)".into(),
            3 => format!("Some({})", self.int(d - 1)),
            4 => format!("f{}(n - 1, {})", self.below(3), self.option(d - 1)),
            5 => format!(
                "(match {} {{ Some(x) => Some(x % 9), None => {} }})",
                self.option(d - 1),
                self.option(d - 1)
            ),
            _ => format!(
                "(if {} < {} {{ {} }} else {{ {} }})",
                self.int(d - 1),
                self.int(d - 1),
                self.option(d - 1),
                self.option(d - 1)
            ),
        }
    }
}

#[test]
fn random_programs() {
    let (mut traps, mut saved) = (0, 0);
    for seed in 1..=24u64 {
        let mut g = Gen(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut src = String::new();
        for i in 0..3 {
            let (a, b) = (g.option(3), g.option(2));
            src += &format!(
                "fn f{i}(n: Int, o: Option[Int]) -> Option[Int] {{\n  if n <= 0 {{ return o }}\n  let mut o = o\n  let p = {a}\n  o = p\n  {b}\n}}\n"
            );
        }
        src += "fn main() effects { Console } {\n  let xs = [\"owner\" + \"\"]\n  defer { println(xs) }\n  for n in 0..<4 {\n    println(f0(n, None))\n    println(f1(n, Some(n)))\n    println(f2(n, f0(2, Some(1))))\n  }\n}\n";
        let (new, old) = differential(&src);
        traps += usize::from(new.result.is_err());
        saved += new.saved(&old);
    }
    println!("{traps} of 24 programs trap, {saved} frames saved");
    assert!((1..24).contains(&traps), "{traps}");
    assert!(saved > 500, "{saved}");
}

fn heap_run(src: &str, disable: &str) -> Run {
    let ast = parse(src).unwrap();
    let checked = on_big_stack(|| check(&ast).unwrap());
    let run = on_stack(16 << 20, || {
        native(&checked, disable, NativeOptConfig::all(), true, None)
    });
    assert_eq!(run.counts.alloc_count, run.counts.free_count);
    assert_eq!(
        run.counts.alloc_count + run.counts.retain_count,
        run.counts.release_count
    );
    run
}

#[test]
fn heap_bundles_keep_windows_and_copy_on_write() {
    let src = r#"fn array(a: Array[Int]) -> Array[Int] { a }
fn text(s: String) -> String { s }
fn read(a: Slice[Int]) -> Int { a[0] + a.len() }
fn change(a: Array[Int], n: Int) -> Int {
  let mut b = a
  b[0] = n
  a[0] + b[0]
}
fn main() effects { Console } {
  let xs = [8, 11, 12]
  println(change(xs, 99))
  println(xs)
  println(read(array(xs).view(1, 3)))
  println(text("é" + "雪"))
}
"#;
    let run = heap_run(src, "inline");
    assert_eq!(run.output, "107\n[8, 11, 12]\n13\né雪\n");
    run.result.as_ref().unwrap();
    for name in ["array", "text", "read", "change"] {
        assert!(run.of(name).frameless, "{name}");
    }
    assert_eq!(
        run.counts.cow_count,
        heap_run(src, "inline,composite-calls").counts.cow_count
    );
}

#[test]
fn direct_cleanup_on_early_return_and_unwind() {
    let src = r#"fn run(xs: Array[String], n: Int) -> String effects { Console } {
  let kept = xs[0] + "!"
  defer { println(kept) }
  errdefer { println("inner error") }
  defer { println("inner") }
  if n < 0 { return kept }
  xs[n]
}
fn main() effects { Console } {
  defer { println("outer") }
  println(run(["a" + "b"], -1))
  println(run(["c" + "d"], 4))
}
"#;
    let run = heap_run(src, "inline");
    let framed = heap_run(src, "inline,composite-calls");
    assert!(run.of("run").frameless);
    assert_eq!(
        run.output,
        "inner\nab!\nab!\ninner\ninner error\ncd!\nouter\n"
    );
    assert_eq!(failure(&run.result), failure(&framed.result));
    assert_eq!(run.result.unwrap_err().code, "SHK-R007");
}

#[test]
fn register_results_remove_scalar_record_and_tuple_allocations() {
    let src = include_str!("../../../benchmarks/native/heap_calls/bundles.shiki");
    let run = heap_run(src, "inline");
    run.result.as_ref().unwrap();
    assert_eq!(run.output, "81252074983\n");
    assert_eq!(run.counts.alloc_count, 0);
    for name in ["pair", "parts", "checked"] {
        assert!(run.of(name).frameless, "{name}");
    }
    if cfg!(target_arch = "aarch64") {
        assert_eq!(
            run.clif
                .lines()
                .filter(|l| l.starts_with("function ") && l.contains("-> i32, i64, i64 "))
                .count(),
            3
        );
        assert!(!run.clif.contains("stack_load"));
    }
}

#[test]
fn direct_and_indirect_recursion_with_inline_frames_fit_the_native_stack() {
    let direct = r#"
fn small(k: Int) -> Int { k + 1 }
fn step(xs: Array[Int], n: Int) -> Int { step(xs, small(n)) + xs[0] }
fn main() effects { Console } { defer { println(77) }; println(step([1],0)) }
"#;
    let indirect = r#"fn small(k: Int) -> Int { k + 1 }
fn apply(xs: Array[Int], n: Int, f: fn(Array[Int], Int) -> Int) -> Int {
  f(xs, small(n)) + 1
}
fn step(xs: Array[Int], n: Int) -> Int { apply(xs, n, step) + xs[0] }
fn main() effects { Console } {
  defer { println(77) }
  println(step([1], 0))
}
"#;
    for src in [direct, indirect] {
        let run = heap_run(src, "none");
        let framed = heap_run(src, "composite-calls");
        assert_eq!(run.output, "77\n");
        assert_eq!(run.result.as_ref().unwrap_err().code, "SHK-R005");
        assert_eq!(failure(&run.result), failure(&framed.result));
        assert!(
            run.frames
                .iter()
                .any(|f| matches!(f.function.as_str(), "apply" | "step") && f.frameless),
            "{:?}",
            run.frames
        );
    }
}

#[test]
fn recursive_results_preserve_immortal_owners_and_variant_names() {
    let src = r#"enum Tree { Leaf, Node(Int) }
fn pass(t: Tree, n: Int) -> Tree {
  if n <= 0 { t } else { pass(t, n - 1) }
}
fn choice(b: Bool) -> Result[Unit, Bool] { if b { Ok(()) } else { Err(false) } }
fn main() effects { Console } {
  println(pass(Leaf, 21))
  println(pass(Node(8), 21))
  println(choice(true))
  println(choice(false))
}
"#;
    let run = heap_run(src, "inline");
    run.result.as_ref().unwrap();
    assert_eq!(run.output, "Leaf\nNode(8)\nOk(())\nErr(false)\n");
    assert!(run.of("pass").frameless && run.of("choice").frameless);
    assert_eq!((run.counts.alloc_count, run.counts.retain_count), (1, 0));
}

#[test]
fn projection_and_phi_forwarding_keep_the_callers_pin() {
    let src = include_str!("../../../benchmarks/native/heap_calls/forward.shiki");
    let run = heap_run(src, "inline");
    run.result.as_ref().unwrap();
    assert_eq!(run.output, "6450000\n");
    assert!(run.of("relay").frameless && run.of("read").frameless);
    assert_eq!(run.counts.retain_count, 0);
}

#[test]
fn final_field_and_view_reads_preserve_in_place_push() {
    let bag = r#"struct Bag { xs: Array[Int], tag: Int }
fn add(b: Bag, i: Int) -> Array[Int] {
  let t = b.tag
  b.xs.push(i + t)
}
fn main() effects { Console } {
  let mut xs: Array[Int] = []
  for i in 0..<128 { xs = add(Bag { xs, tag: 1 }, i) }
  println(xs[127])
}
"#;
    let view = r#"fn add(xs: Array[Int], i: Int) -> Array[Int] {
  let v = xs.view(0, 1)
  let first = v[0]
  xs.push(first + i)
}
fn main() effects { Console } {
  let mut xs = [1]
  for i in 0..<128 { xs = add(xs, i) }
  println(xs[128])
}
"#;
    for src in [bag, view] {
        let run = heap_run(src, "inline");
        run.result.unwrap();
        assert_eq!(run.output, "128\n");
        assert!(
            run.frames
                .iter()
                .any(|f| f.function == "add" && f.frameless)
        );
        assert_eq!((run.counts.cow_count, run.counts.cow_bytes), (0, 0));
    }
}

#[test]
fn handler_keeps_the_parent_alive_after_the_last_normal_projection() {
    let src = r#"struct Bag { xs: Array[Int], tag: Int }
fn read(b: Bag, i: Int) -> Int effects { Console } {
  errdefer { println(b.xs) }
  let a = b.xs.push(b.tag)
  a[i]
}
fn main() effects { Console } { println(read(Bag { xs: [7], tag: 8 }, 3)) }
"#;
    let run = heap_run(src, "inline");
    assert!(run.of("read").frameless);
    assert_eq!(run.output, "[7]\n");
    assert_eq!(run.result.unwrap_err().code, "SHK-R007");
}

#[test]
fn borrowed_index_and_views_under_direct_and_slot_calls() {
    let src = r#"fn width(xs: Array[String], n: Int) -> Int {
  let v = xs.view(0, n)
  let word = v[0]
  word.byte_len() + v.len() + xs.len()
}
fn main() effects { Console } {
  let a = ["é" + "雪", "last"]
  let mut total = 0
  for _ in 0..<128 { total += width(a, 1) }
  println(total)
}
"#;
    for flags in ["inline", "inline,heap-calls"] {
        let run = heap_run(src, flags);
        run.result.unwrap();
        assert_eq!(run.output, "1024\n");
        // A view or index retain per iteration would add at least 128.
        assert!(run.counts.retain_count < 128, "{flags}: {:?}", run.counts);
    }
}

#[test]
fn borrowed_reads_end_before_mutation_or_escape() {
    let src = r#"struct Row { name: String, n: Int }
fn choose(xs: Array[String], yes: Bool) -> String {
  let x = xs[0]
  if yes { x } else { "other" + "!" }
}
fn main() effects { Console } {
  let mut a = ["old" + "!", "next" + "!"]
  let old = a[0]
  let view = a.view(0, 2)
  let keep = fn() { a[0] }
  let copy = fn() { old }
  let saved = [old, choose(a, true), choose(a, false)]
  a[0] = "new"
  a = a.push("added")
  println([view[0], keep(), copy(), a[0]])
  println(saved)
  let mut s = "a" + "b"
  let mut before = "start"
  for i in 0..<3 {
    println(before)
    before = s
    s = a[i]
  }
  println(before)
  let mut rows = [Row { name: "old" + " row", n: 1 }]
  let name = rows[0].name
  rows[0] = Row { name: "new", n: 2 }
  println([name, rows[0].name])
  let mut opts: Array[Option[String]] = [Some("payload" + "!")]
  let pick = match opts[0] { Some(x) => x, None => "none" + "!" }
  opts[0] = None
  println(pick)
}
"#;
    for flags in ["inline", "inline,heap-calls"] {
        let run = heap_run(src, flags);
        run.result.unwrap();
        assert_eq!(
            run.output,
            "[\"old!\", \"old!\", \"old!\", \"new\"]\n[\"old!\", \"old!\", \"other!\"]\nstart\nab\nnew\nnext!\n[\"old row\", \"new\"]\npayload!\n"
        );
    }
}

#[test]
fn borrowed_read_early_return_and_trap_cleanup() {
    for n in [0, 2] {
        let src = format!(
            r#"fn read(xs: Array[String], n: Int) -> Int effects {{ Console }} {{
  let v = xs.view(0, 1)
  let x = v[0]
  defer {{ println(xs.len()) }}
  if n == 0 {{ return x.byte_len() }}
  x.byte_len() + v[n].byte_len()
}}
fn main() effects {{ Console }} {{ println(read(["a" + "b"], {n})) }}
"#
        );
        for flags in ["inline", "inline,heap-calls"] {
            let run = heap_run(&src, flags);
            assert_eq!(run.result.is_err(), n != 0);
            assert_eq!(run.output, if n == 0 { "1\n2\n" } else { "1\n" });
        }
    }
}

#[test]
fn borrowed_compact_rows_end_before_swaps() {
    let src = r#"struct Row { n: Int, name: String }
fn main() effects { Console } {
  let mut rows = [Row { n: 1, name: "one" }, Row { n: 2, name: "two" }]
  let mut total = 0
  for i in 0..<128 {
    let row = rows[0]
    total += row.name.byte_len()
    rows[0] = Row { n: i, name: "one" }
    let old = rows[0]
    rows[0] = rows[1]
    rows[1] = old
  }
  println(total)
  println(rows[1].n)
}
"#;
    let run = heap_run(src, "inline");
    run.result.unwrap();
    assert_eq!(run.output, "384\n127\n");
    assert_eq!(run.counts.cow_count, 0);
}

#[test]
fn borrowed_loop_snapshots_do_not_follow_the_back_edge() {
    let src = r#"fn main() effects { Console } {
  let mut s = ["first" + "!"]
  let mut before = s.view(0, 1)
  for i in 0..<3 {
    let x = s[0]
    s = ["second" + "!"]
    println(before[0])
    println(x)
    before = s.view(0, 1)
    s[0] = "last"
  }
}
"#;
    let run = heap_run(src, "inline");
    run.result.unwrap();
    assert_eq!(run.output, "first!\nfirst!\nsecond!\nlast\nsecond!\nlast\n");
}

#[test]
fn only_reading_lengths_still_requires_a_snapshot_across_mutation() {
    // No publication or capture forces ownership here. The old owner dies
    // before the final length read, including on the loop back edge.
    let src = r#"fn main() effects { Console } {
  let mut a = ["abc" + "def"]
  let first = a[0]
  a[0] = "x"
  let window = a.view(0, 1)
  a = a.push("y")
  a[0] = "new" + " value"
  println(first.byte_len() + window[0].byte_len())
  let mut prev = a[0]
  let mut total = 0
  for i in 0..<3 {
    total += prev.byte_len()
    prev = a[0]
    a[0] = if i == 0 { "x" } else { "x" + "x" }
  }
  println(total + prev.byte_len())
}
"#;
    for flags in ["inline", "inline,heap-calls"] {
        let run = heap_run(src, flags);
        run.result.unwrap();
        assert_eq!(run.output, "7\n21\n");
    }
}

#[test]
fn compact_variants_keep_their_own_tag_through_direct_calls() {
    let src = r#"enum Item { Empty, One(Int), Pair(Int, Int) }
struct Row { item: Item, pair: (Int,Int) }
fn pass(v: Item) -> Item { v }
fn read(r: Row) -> Item { r.item }
fn pair(r: Row) -> (Int,Int) { r.pair }
fn main() effects { Console } {
  let items = [Item.Empty, Item.One(5), Item.Pair(9, 2)]
  let pairs = [(1,2), (3,4), (5,6)]
  for i in 0..<3 {
    let r = Row { item: items[i], pair: pairs[i] }
    println((pass(items[i]), read(r), pair(r)))
  }
}
"#;
    let run = heap_run(src, "inline");
    run.result.as_ref().unwrap();
    assert_eq!(
        run.output,
        "(Empty, Empty, (1, 2))\n(One(5), One(5), (3, 4))\n(Pair(9, 2), Pair(9, 2), (5, 6))\n"
    );
    for name in ["pass", "read", "pair"] {
        assert!(run.of(name).frameless, "{name}");
    }
}

#[test]
fn indirect_scalar_leaves_borrow_the_dispatch_operand() {
    let (run, _) = differential(
        r#"
trait Score { fn eval(self: Self, x: Int) -> Int }
struct Add { n: Int }
struct Twice { n: Int }
impl Score for Add { fn eval(self: Self, x: Int) -> Int { self.n + x } }
impl Score for Twice { fn eval(self: Self, x: Int) -> Int { self.n + x * 2 } }
fn make(n: Int) -> fn(Int) -> Int { fn(x: Int) { x + n } }
fn main() effects { Console } {
  let fs = [make(1), make(2)]
  let ds: Array[dyn Score] = [Add { n: 3 }, Twice { n: 5 }]
  let mut s = 0
  for i in 0..<128 {
    let f = fs[i & 1]
    s += ds[i & 1].eval(f(i))
  }
  println(s)
}
"#,
    );
    assert!(run.counts.frame_count < 10, "{:?}", run.counts);
    assert!(run.counts.retain_count < 10, "{:?}", run.counts);
}

#[test]
fn indirect_branching_comparators_borrow_both_rows() {
    let (run, _) = differential(
        r#"
struct Row { key: Int, id: Int, name: String }
fn make() -> fn(Row, Row) -> Int {
  fn(a: Row, b: Row) {
    if a.key < b.key { -1 } else if a.key > b.key { 1 } else { a.id - b.id }
  }
}
fn main() effects { Console } {
  let fs = [make(), make()]
  let x = Row { key: 1, id: 2, name: "first" }
  let y = Row { key: 1, id: 3, name: "second" }
  let mut total = 0
  for i in 0..<128 { total += fs[i & 1](x, y) }
  println((total, x.name, y.name))
}
"#,
    );
    assert!(run.counts.frame_count < 10, "{:?}", run.counts);
    assert!(run.counts.retain_count < 10, "{:?}", run.counts);
}

#[test]
fn indirect_leaf_overflow_keeps_its_logical_frame() {
    let (run, _) = differential(
        r#"
fn make(k: Int) -> fn(Int) -> Int { fn(x: Int) { x + k } }
fn main() effects { Console } {
  let fs = [make(1), make(3)]
  println(fs[0](Int.MAX))
}
"#,
    );
    assert_eq!(run.result.unwrap_err().code, "SHK-R001");
}

#[test]
fn scalar_performs_restore_the_outer_handler() {
    let (run, _) = differential(
        r#"
effect Ask(x: Int) -> Int
fn loop_body() -> Int effects { Ask } {
  let mut n = 0
  for i in 0..<128 { n += Ask(i) }
  n
}
fn nested() -> Int effects { Ask } {
  Ask.handle(fn() effects { Ask } { Ask(2) }, fn(x: Int) effects { Ask } { Ask(x) + 1 })
}
fn main() effects { Console } {
  let k = 3
  let ans = Ask.handle(fn() effects { Ask } { nested() + loop_body() }, fn(x: Int) { x + k })
  println(ans)
}
"#,
    );
    assert!(run.counts.frame_count < 12, "{:?}", run.counts);
    assert!(run.counts.retain_count < 12, "{:?}", run.counts);
}

/// Every engine on a program whose state mixes scalars and one reference
/// (#1246). The boxes of the generic path may go, nothing else may change.
fn mixed(src: &str) -> (Run, Run) {
    on_big_stack(|| {
        let ast = parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let mut out = vec![];
        let expected = checked.run(&mut out).map(|_| ());
        let out = String::from_utf8(out).unwrap();
        let mut last = None;
        for (disable, repr, tail) in [
            ("none", NativeOptConfig::all(), true),
            ("inline,rc-elision", NativeOptConfig::none(), false),
            ("inline,slot-compression", NativeOptConfig::all(), true),
            ("inline,reuse", NativeOptConfig::all(), true),
            ("inline", NativeOptConfig::all(), true),
        ] {
            let off = format!("{disable},composite-calls");
            let new = native(&checked, disable, repr, tail, None);
            let old = native(&checked, &off, repr, tail, None);
            for r in [&new, &old] {
                let c = &r.counts;
                assert_eq!(r.output, out, "{disable}\n{src}");
                assert_eq!(failure(&r.result), failure(&expected), "{disable}\n{src}");
                assert_eq!(c.alloc_count, c.free_count, "{disable}: {c:?}\n{src}");
                assert_eq!(
                    c.alloc_count + c.retain_count,
                    c.release_count,
                    "{disable}: {c:?}\n{src}"
                );
            }
            assert!(
                new.counts.alloc_count <= old.counts.alloc_count,
                "{disable}\n{src}"
            );
            last = Some((new, old));
        }
        last.unwrap()
    })
}

#[test]
fn mixed_state_keeps_snapshots_early_returns_and_traps() {
    let (new, old) = mixed(include_str!("fixtures/mixed_state.shiki"));
    assert_eq!(new.result.as_ref().unwrap_err().code, "SHK-R002");
    assert!(new.output.ends_with("(\"state\", 209, 5)\n"));
    assert!(new.counts.alloc_count < old.counts.alloc_count);
    assert!(new.counts.frame_count < old.counts.frame_count);
}

/// #1248: a framed join takes a record with one reference out of its box
/// (#1246), next to records with more (#1245) which cross it in theirs.
/// Without escape analysis no loop state is split before.
#[test]
fn joins_keep_every_owner_of_their_records() {
    let src = include_str!("fixtures/joined_owners.shiki");
    let (new, _) = mixed(src);
    assert_eq!(new.result.as_ref().unwrap_err().code, "SHK-R002");
    on_big_stack(|| {
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap();
        for disable in [
            "escape-analysis",
            "inline,escape-analysis",
            "inline,escape-analysis,slot-compression",
            "inline,escape-analysis,reuse",
        ] {
            let run = native(&checked, disable, NativeOptConfig::all(), true, None);
            let off = format!("{disable},composite-calls");
            let boxed = native(&checked, &off, NativeOptConfig::all(), true, None);
            let c = &run.counts;
            assert!(c.alloc_count < boxed.counts.alloc_count, "{disable}: {c:?}");
            assert_eq!(run.output, new.output, "{disable}");
            assert_eq!(failure(&run.result), failure(&new.result), "{disable}");
            assert_eq!(c.alloc_count, c.free_count, "{disable}: {c:?}");
            assert_eq!(
                c.alloc_count + c.retain_count,
                c.release_count,
                "{disable}: {c:?}"
            );
        }
    });
}

/// #1263: one use that needs the box of a state, or one join of states, boxes
/// neither the methods of that state nor their calls.
#[test]
fn framed_methods_hand_on_every_array_of_a_state() {
    let src = include_str!("fixtures/framed_states.shiki");
    let (new, old) = mixed(src);
    assert_eq!(new.result.as_ref().unwrap_err().code, "SHK-R002");
    let built = |run: &Run| run.counts.alloc_count + run.counts.reuse_hit_count;
    assert!(built(&new) < built(&old));
    // The rounds hardly build a state, in its old storage or not. Most of what
    // remains are the nodes that an update stores.
    let rounds = |n: usize| {
        let more = src.replace("run(first, 5, 20)", &format!("run(first, {n}, 2000)"));
        assert_ne!(more, src);
        let (new, old) = mixed(&more);
        (built(&new), built(&old))
    };
    let (few, many) = (rounds(5), rounds(15));
    let (new, old) = (many.0 - few.0, many.1 - few.1);
    assert!(2 * new < old, "{new} {old}");
}

/// The order of the declarations decides neither which states leave their boxes
/// nor where the other ones get them: here a call forwards to the constructor.
#[test]
fn unboxed_states_do_not_depend_on_the_order_of_functions() {
    let functions = [
        "fn run(s: S, n: Int) -> S effects { Console } {
  let mut t = s
  for r in 0..<n { for k in 0..<n { t = wrap(t, k) } }
  println(t)
  t
}
",
        "fn wrap(s: S, k: Int) -> S { turn(s, k) }
",
        "fn turn(s: S, k: Int) -> S { S { a: s.b, b: s.a, n: s.n + k } }
",
    ];
    let decide = |order: [usize; 3]| {
        let src = format!(
            "struct S {{ a: Array[Int], b: Array[Int], n: Int }}
{}fn main() effects {{ Console }} {{
  let s = S {{ a: [1], b: [2], n: 0 }}
  let states = [s]
  println(run(states[0], 100).n)
  println(s.n)
}}
",
            order.map(|k| functions[k]).concat()
        );
        on_big_stack(|| {
            let ast = parse(&src).unwrap();
            let checked = check(&ast).unwrap();
            let mut run = native(&checked, "inline", NativeOptConfig::all(), true, None);
            assert!(run.result.is_ok());
            run.frames.sort_by(|a, b| a.function.cmp(&b.function));
            (run.output, format!("{:?}", run.counts), run.frames)
        })
    };
    let first = decide([0, 1, 2]);
    for order in [[0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        assert_eq!(decide(order), first, "{order:?}");
    }
}

/// The same boundary carries plain arrays past the Slots of both frames.
#[test]
fn framed_functions_take_plain_arrays_in_registers() {
    let (new, old) = mixed(include_str!("fixtures/framed_arrays.shiki"));
    assert_eq!(new.result.as_ref().unwrap_err().code, "SHK-R002");
    let (new, old) = (&new.counts, &old.counts);
    assert_eq!(new.cow_count, old.cow_count);
    assert!(new.copy_bytes <= old.copy_bytes);
}

#[test]
fn mixed_state_needs_no_box_in_a_loop_or_a_call() {
    // Each element takes one call with a mixed argument and a mixed result.
    let run = |n: usize| {
        let (new, old) = mixed(&format!(
            r#"struct Source {{ xs: Array[Int], at: Int, seen: Int }}
fn next(s: Source) -> (Int, Source) {{
  let x = if s.at < s.xs.len() {{ s.xs[s.at] }} else {{ 0 }}
  (x, Source {{ xs: s.xs, at: s.at + 1, seen: s.seen + x % 2 }})
}}
fn add(s: (Int, Int, Int, Array[Int]), x: Int) -> (Int, Int, Int, Array[Int]) {{
  let (a, b, c, ys) = s
  let mut ys = ys
  ys[x % 8] = a
  (b, c, (a + x) % 1009, ys)
}}
fn main() effects {{ Console }} {{
  let mut s = Source {{ xs: [3, 1, 4, 1, 5], at: 0, seen: 0 }}
  let mut t = (1, 2, 3, [0, 0, 0, 0, 0, 0, 0, 0])
  for i in 0..<{n} {{
    let (x, rest) = next(s)
    s = rest
    t = add(t, x + i % 3)
  }}
  println((s.at, s.seen, t.0, t.3))
}}
"#
        ));
        new.result.as_ref().unwrap();
        for name in ["next", "add"] {
            assert!(new.of(name).frameless && !old.of(name).frameless, "{name}");
        }
        (new.counts, old.counts)
    };
    let ((few, _), (many, generic)) = (run(100), run(1100));
    assert_eq!(few.alloc_count, many.alloc_count);
    assert_eq!(few.retain_count, many.retain_count);
    assert_eq!(few.frame_count, many.frame_count);
    assert!(generic.frame_count >= 2200, "{generic:?}");
}

/// Expressions over the mixed states `s` and `t` of one loop.
impl Gen {
    fn word(&mut self, d: u64) -> String {
        match self.below(if d == 0 { 5 } else { 10 }) {
            0 => format!("{}", self.below(9)),
            1 => "n".into(),
            2 => "i".into(),
            3 => "s.0".into(),
            4 => "t.1".into(),
            5 => format!("(({} + {}) % 97)", self.word(d - 1), self.word(d - 1)),
            6 => format!("{}.len()", self.row(d - 1)),
            7 => format!("({} - {})", self.word(d - 1), self.word(d - 1)),
            8 => format!("{}[0]", self.row(d - 1)),
            _ => format!("(60 / ({} % 9 - 4))", self.word(d - 1)),
        }
    }
    fn row(&mut self, d: u64) -> String {
        match self.below(if d == 0 { 2 } else { 6 }) {
            0 => "s.2".into(),
            1 => "t.2".into(),
            2 | 3 => format!("{}.push({})", self.row(d - 1), self.word(d - 1)),
            4 => format!("[{}]", self.word(d - 1)),
            _ => format!(
                "(if {} < {} {{ {} }} else {{ {} }})",
                self.word(d - 1),
                self.word(d - 1),
                self.row(d - 1),
                self.row(d - 1)
            ),
        }
    }
    fn state(&mut self, d: u64) -> String {
        match self.below(if d == 0 { 2 } else { 7 }) {
            0 => "s".into(),
            1 => "t".into(),
            2 | 3 => format!("({}, {}, {})", self.word(d), self.word(d), self.row(d)),
            4 => format!(
                "(match f{}(n - 1, {}, {}, {}) {{ (a, b, c) => (b, a, c) }})",
                self.below(3),
                self.word(d - 1),
                self.word(d - 1),
                self.row(d - 1)
            ),
            5 => format!("g({}, {})", self.state(d - 1), self.word(d - 1)),
            _ => format!(
                "(if {} < {} {{ {} }} else {{ {} }})",
                self.word(d - 1),
                self.word(d - 1),
                self.state(d - 1),
                self.state(d - 1)
            ),
        }
    }
    fn step(&mut self, d: u64) -> String {
        match self.below(if d == 0 { 5 } else { 8 }) {
            0 => format!("s = {}", self.state(2)),
            1 => format!("t = {}", self.state(2)),
            2 => format!("kept = kept.push({})", self.row(1)),
            3 => format!("let (a, b, c) = {}\n    s = (b, a, c)", self.state(1)),
            4 => format!(
                "let mut a = {}\n    a[0] = {}\n    t = (s.1, t.0, a)",
                self.row(1),
                self.word(1)
            ),
            5 => format!(
                "if {} < {} {{ return ({}, {}, {}) }}",
                self.word(1),
                self.word(1),
                self.word(1),
                self.word(1),
                self.row(1)
            ),
            6 => format!(
                "for i in 0..<{} {{\n    {}\n    }}",
                self.below(3) + 1,
                self.step(d - 1)
            ),
            _ => format!(
                "if {} < {} {{ {} }} else {{ {} }}",
                self.word(1),
                self.word(1),
                self.step(d - 1),
                self.step(d - 1)
            ),
        }
    }
}

#[test]
fn random_mixed_state() {
    let seeds = std::env::var("SHIKI_MIXED_SEEDS").map_or(16, |n| n.parse().unwrap());
    let (mut traps, mut saved) = (0, 0);
    for seed in 1..=seeds {
        let mut g = Gen(u64::wrapping_mul(seed, 0x9e37_79b9_7f4a_7c15) | 1);
        let mut src = String::from(
            "fn g(s: (Int, Int, Array[Int]), k: Int) -> (Int, Int, Array[Int]) {\n  let (a, b, c) = s\n  if k % 3 == 0 { s } else { (b, a + k, c.push(k)) }\n}\n",
        );
        for f in 0..3 {
            src += &format!(
                "fn f{f}(n: Int, x: Int, y: Int, xs: Array[Int]) -> (Int, Int, Array[Int]) {{\n  if n <= 0 {{ return (y, x, xs) }}\n  let mut s = (x, y, xs)\n  let mut t = (n, 1, [n, 2])\n  let mut kept: Array[Array[Int]] = []\n  for i in 0..<4 {{\n    {}\n    {}\n  }}\n  for k in kept {{ s = (s.0 + k.len(), s.1 + k[0] % 11, t.2) }}\n  let i = 0\n  let (a, b, c) = {}\n  (a, b, c)\n}}\n",
                g.step(2),
                g.step(1),
                g.state(1),
            );
        }
        src += "fn main() effects { Console } {\n  let xs = [7]\n  defer { println(xs) }\n  for n in 0..<3 {\n    let (a, b, c) = f0(n, 1, 2, xs)\n    println((a, b, c))\n    let (a, b, c) = f1(n, n, 0, [n])\n    println((a, b, c))\n    let (a, b, c) = f2(n, 3, n, xs)\n    println((a, b, c))\n  }\n}\n";
        let (new, old) = mixed(&src);
        traps += u64::from(new.result.is_err());
        saved += old.counts.alloc_count - new.counts.alloc_count;
    }
    println!("{traps} of {seeds} programs trap, {saved} boxes saved");
    assert!((1..seeds).contains(&traps), "{traps}");
    assert!(saved > 50, "{saved}");
}

/// Let each branch to an empty block pass the arguments of its jump itself.
/// The frontend puts such a block on every exit of a loop.
fn thread_exits(p: &mut ir::Program<ir::core::Function>) {
    use ir::core::Exit;
    for f in &mut p.functions {
        let jumps: Vec<_> = f
            .blocks
            .iter()
            .map(|b| match &b.terminator.as_ref()?.kind {
                Exit::Jump(e) if b.params.is_empty() && b.instructions.is_empty() => {
                    Some((e.target, e.args.clone()))
                }
                _ => None,
            })
            .collect();
        for b in &mut f.blocks {
            if let Exit::Branch { else_, .. } = &mut b.terminator.as_mut().unwrap().kind
                && let Some((target, args)) = &jumps[else_.target.0]
            {
                else_.target = *target;
                else_.args.clone_from(args);
            }
        }
    }
}

/// #1246: a versioned loop that leaves straight into a join of records in
/// registers passes the fields of its last iteration, not those before it.
#[test]
fn loop_exits_pass_the_last_state_to_a_virtual_join() {
    let src = include_str!("fixtures/loop_exit_state.shiki");
    on_big_stack(|| {
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap();
        let mut out = vec![];
        checked.run(&mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        // The loops of object files: the vectors of the JIT replace versioning.
        let config = NativeOptConfig {
            simd: false,
            ..NativeOptConfig::all()
        };
        for disable in [
            "inline,escape-analysis",
            "inline,escape-analysis,composite-calls",
            "inline,escape-analysis,slot-compression",
            "inline,escape-analysis,reuse",
            "inline,escape-analysis,bounds-check-elim",
            "inline,escape-analysis,rc-elision",
        ] {
            let mut core =
                ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
            let opt = OptConfig::from_disable_list(disable).unwrap();
            verify_aot(&mut core, &opt).unwrap();
            thread_exits(&mut core);
            let verified = ir::verify(&core).unwrap();
            let jit = jit::compile_verified_with_opt(&verified, config, &opt).unwrap();
            let mut c = Counts::default();
            let mut output = vec![];
            let main = jit.function("main").unwrap();
            jit.call_with_output(main, None, &mut c, Some(&mut output))
                .unwrap();
            assert_eq!(String::from_utf8(output).unwrap(), out, "{disable}");
            assert_eq!(c.alloc_count, c.free_count, "{disable}: {c:?}");
            assert_eq!(
                c.alloc_count + c.retain_count,
                c.release_count,
                "{disable}: {c:?}"
            );
        }
    });
}

/// #1266: an option of a box is the owner of that box, or null. It needs no
/// Slot, neither in a field nor across a call, a join or a tail edge.
#[test]
fn options_of_boxes_need_no_frame() {
    let src = |last: &str| {
        format!(
            r#"
struct Tree {{ left: Option[Tree], right: Option[Tree], item: Int }}
enum Shape {{ Dot, Line(Int, String), Pair(Shape, Shape) }}
struct Plain {{ name: String, n: Int }}
fn tree(item: Int, depth: Int) -> Tree {{
  if depth > 0 {{
    Tree {{ left: Some(tree(item - depth, depth - 1)), right: if item % 3 == 0 {{ None }} else {{ Some(tree(item + 1, depth - 1)) }}, item: item }}
  }} else {{ Tree {{ left: None, right: None, item: item }} }}
}}
fn sum(t: Tree) -> Int {{
  let mut total = t.item
  if let Some(l) = t.left {{ total = total + sum(l) }}
  if let Some(r) = t.right {{ total = total + sum(r) }}
  total
}}
fn child(t: Tree, right: Bool) -> Option[Tree] {{ if right {{ t.right }} else {{ t.left }} }}
fn first(a: Option[Tree], b: Option[Tree]) -> Option[Tree] {{ match a {{ Some(_) => a, None => b }} }}
fn item(o: Option[Tree]) -> Int {{ match o {{ Some(t) => 100 / t.item, None => -1 }} }}
fn shape(n: Int) -> Option[Shape] {{
  if n == 0 {{ None }} else if n == 1 {{ Some(Shape.Dot) }} else {{ Some(Shape.Pair(Shape.Line(n, "l" + n.to_string()), Shape.Dot)) }}
}}
fn size(o: Option[Shape]) -> Int {{
  match o {{ Some(s) => match s {{ Dot => 1, Line(n, t) => n + t.byte_len(), Pair(a, b) => size(Some(a)) + size(Some(b)) }}, None => 0 }}
}}
// A record of plain fields can be a row of an array, so this one keeps a Slot.
fn plain(o: Option[Plain]) -> Int {{ match o {{ Some(p) => p.n, None => 0 }} }}
fn main() effects {{ Console }} {{
  let t = tree(4, 5)
  println(sum(t))
  println((item(child(t, true)), item(child(t, false)), item(first(None, child(t, true)))))
  println(item(first(child(tree(3, 1), true), None)))
  let kept = [child(t, true), None, first(child(t, false), None)]
  for o in kept {{ println(match o {{ Some(x) => sum(x), None => 0 }}) }}
  for n in 0..<3 {{ println((shape(n), size(shape(n)))) }}
  let rows = [Plain {{ name: "a" + "b", n: 1 }}, Plain {{ name: "c", n: 2 }}]
  println((plain(Some(rows[1])), plain(None)))
  println(item(Some(Tree {{ left: child(t, true), right: None, item: {last} }})))
}}
"#
        )
    };
    for last in ["7", "0"] {
        let src = src(last);
        let run = states::agree(&src);
        assert_eq!(run.code, (last == "0").then_some("SHK-R002"));
        on_big_stack(|| {
            let ast = parse(&src).unwrap();
            let checked = check(&ast).unwrap();
            let all = NativeOptConfig::all();
            let new = native(&checked, "inline", all, true, None);
            for name in ["tree", "sum", "child", "first", "item", "shape", "size"] {
                assert!(new.of(name).frameless, "{name}");
            }
            // The callers keep each tree alive, so walking one counts nothing.
            let old = native(&checked, "inline,composite-calls", all, true, None);
            assert!(new.counts.retain_count * 4 < old.counts.retain_count);
        });
    }
}
