//! Issue #898: loops without a counted header keep the buffer of a dense
//! array in registers. Compare them with the evaluator and with the original
//! loops, and look for the promoted copy in the CLIF.
#![cfg(not(target_family = "wasm"))]

#[path = "support/array_clif.rs"]
mod array_clif;
use array_clif::stride_loads;
use shiki_interpreter::{
    check, ir,
    native_abi::NativeOptConfig,
    native_codegen::{self, jit},
};
use shiki_syntax::parse;
use std::collections::{BTreeMap, BTreeSet};

/// Run `main` everywhere and return the CLIF with promotion. The `bce` switch
/// turns every loop specialization off, so that build has the original loops.
fn compare(src: &str, error: Option<(&str, &str)>) -> String {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let expected = checked.run(&mut vec![]).err();
    if let Some(d) = &expected {
        let (code, text) = error.unwrap_or_else(|| panic!("{d:?}\n{src}"));
        assert_eq!((d.code, &src[d.span.start..d.span.end]), (code, text));
    } else {
        assert_eq!(error, None, "{src}");
    }
    let mut clif = String::new();
    for disable in ["bce", "none"] {
        let opt = ir::opt::OptConfig::from_disable_list(disable).unwrap();
        let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
        let verified = ir::opt::verify_native(&mut core, &opt).unwrap();
        let jit =
            jit::compile_verified_with_opt(&verified, NativeOptConfig::default(), &opt).unwrap();
        let mut counts = jit::Counts::default();
        let main = jit.function("main").unwrap();
        let actual = jit.call_counted(main, None, &mut counts).err();
        assert_eq!(
            actual.as_ref().map(|d| (d.code, d.span, &d.message)),
            expected.as_ref().map(|d| (d.code, d.span, &d.message)),
            "{disable}: {src}"
        );
        assert_eq!(
            counts.alloc_count, counts.free_count,
            "{disable} leaks: {src}"
        );
        clif = jit.clif().to_owned();
    }
    clif
}

fn parity(src: &str) -> String {
    compare(src, None)
}

type Graph<'a> = BTreeMap<&'a str, String>;

fn graph(clif: &str) -> Graph<'_> {
    let mut blocks = Graph::new();
    let mut current = "";
    for line in clif.lines().map(str::trim) {
        if line.starts_with("block") {
            current = line.split(['(', ':', ' ']).next().unwrap();
            blocks.insert(current, String::new());
        } else if let Some(text) = blocks.get_mut(current) {
            text.push_str(line);
            text.push('\n');
        }
    }
    blocks
}

fn reachable<'a>(graph: &'a Graph<'_>, start: &str) -> BTreeSet<&'a str> {
    let mut work = vec![start];
    let mut seen = BTreeSet::new();
    while let Some(id) = work.pop() {
        for to in graph[id]
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| s.starts_with("block"))
        {
            if seen.insert(to) {
                work.push(to);
            }
        }
    }
    seen
}

/// The text of every maximal cycle of the function called `n` in Core order.
fn cycles(clif: &str, n: usize) -> Vec<String> {
    let graph = graph(clif.split("\n}").nth(n).unwrap());
    let reach: BTreeMap<_, _> = graph.keys().map(|&b| (b, reachable(&graph, b))).collect();
    let mut done = BTreeSet::new();
    let mut out = vec![];
    for &b in graph.keys() {
        if reach[b].contains(b) && !done.contains(b) {
            let cycle: Vec<_> = reach[b]
                .iter()
                .copied()
                .filter(|&c| reach[c].contains(b))
                .collect();
            out.push(cycle.iter().map(|c| graph[c].as_str()).collect());
            done.extend(cycle);
        }
    }
    out
}

/// Slot offsets of the owner, the data pointer and the length.
fn slot_loads(text: &str) -> usize {
    text.lines()
        .filter(|l| l.contains(" = load.") && ["+24", "+32", "+40"].iter().any(|o| l.ends_with(o)))
        .count()
}

/// A promoted cycle never asks for the lane width, and never reads the Slot.
fn promoted(cycles: &[String]) -> Vec<&String> {
    cycles
        .iter()
        .filter(|c| c.contains(" = load.") || c.contains("uload8"))
        .filter(|c| stride_loads(c) == 0 && slot_loads(c) == 0)
        .collect()
}

const SCANS: &str = r#"
fn ints(a: Array[Int], pivot: Int, from: Int) -> Int {
    let mut i = from
    while a[i] < pivot { i += 1 }
    i
}
fn reals(a: Array[F64], pivot: F64, from: Int) -> Int {
    let mut i = from
    while a[i] > pivot { i -= 1 }
    i
}
fn flags(a: Array[Bool], from: Int) -> Int {
    let mut i = from
    while a[i] { i += 1 }
    i
}
"#;

fn check_scans(clif: &str) {
    for (n, load) in ["load.i64", "load.f64", "uload8.i64"].iter().enumerate() {
        let all = cycles(clif, n);
        // One original and one promoted loop. Both keep the bounds check
        // and the cancellation poll.
        assert_eq!(all.len(), 2, "{clif}");
        for cycle in &all {
            assert_eq!(cycle.matches("icmp uge").count(), 1, "{cycle}");
            assert!(cycle.contains("iconst.i32 -1"), "poll countdown: {cycle}");
            assert!(cycle.contains("call "), "poll: {cycle}");
        }
        let fast = promoted(&all);
        assert_eq!(fast.len(), 1, "{clif}");
        // The element is the only load, and no branch depends on its width.
        assert_eq!(fast[0].matches("load").count(), 1, "{}", fast[0]);
        assert!(fast[0].contains(load), "{}", fast[0]);
        assert!(!fast[0].contains("icmp ult"), "{}", fast[0]);
        let slow = all.iter().find(|c| *c != fast[0]).unwrap();
        assert_eq!((stride_loads(slow), slot_loads(slow)), (1, 3), "{slow}");
    }
}

#[test]
fn scans_hoist_the_buffer_and_keep_every_check() {
    let src = format!(
        "{SCANS}{}",
        r#"
fn main() {
    assert ints([1, 2, 3, 9, 4], 5, 0) == 3
    assert ints([7], 5, 0) == 0
    assert reals([0.5, 2.5, 3.5], 1.0, 2) == 0
    assert reals([0.5, F64.NAN, 3.5], 1.0, 2) == 1
    assert flags([true, true, false], 0) == 2
}
"#
    );
    check_scans(&parity(&src));
    // Objects for user programs take the same path.
    let ast = parse(&src).unwrap();
    let checked = check(&ast).unwrap();
    let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let (verified, _) = ir::opt::verify_aot_counted(&mut core, &Default::default()).unwrap();
    let mut clif = String::new();
    native_codegen::bridge_object(
        &verified,
        |_, _| Ok(vec![0; 16]),
        Some(&mut clif),
        false,
        false,
    )
    .unwrap();
    check_scans(&clif);
}

#[test]
fn a_scan_past_either_end_traps_at_the_index() {
    for (call, text) in [
        // No element stops these scans. The pivot is no sentinel.
        ("ints([1, 2, 3], 5, 0)", "i"),
        ("ints([1], 5, 0)", "i"),
        ("ints([1, 2], 5, -1)", "i"),
        ("ints([1, 2], 5, 2)", "i"),
        ("ints([1, 2], 5, Int.MIN)", "i"),
        ("reals([2.0, 3.0], 1.0, 1)", "i"),
        ("flags([true, true], 0)", "i"),
        // An empty array has no elements to inspect, and maybe no owner.
        ("ints([], 5, 0)", "i"),
        ("reals([], 1.0, -1)", "i"),
        ("flags([], 0)", "i"),
    ] {
        compare(
            &format!("{SCANS}fn main() {{ let _ = {call} }}"),
            Some(("SHK-R007", text)),
        );
    }
    // The first trap in program order wins, not the one of the array guard.
    compare(
        "fn both(a: Array[Int], b: Array[Int]) -> Int {
            let mut i = 0
            while a[i + 1] < b[i] { i += 1 }
            i
        }
        fn main() { let _ = both([0, 0, 0, 0], [1, 1]) }",
        Some(("SHK-R007", "i")),
    );
    compare(
        "fn step(a: Array[Int]) -> Int {
            let mut i = 0
            while a[i] < 5 { i += Int.MAX }
            i
        }
        fn main() { let _ = step([1, 9]) }",
        Some(("SHK-R007", "i")),
    );
}

#[test]
fn views_run_the_original_loop() {
    let views = r#"
fn ints(a: Slice[Int], pivot: Int) -> Int {
    let mut i = 0
    while a[i] < pivot { i += 1 }
    i
}
"#;
    parity(&format!(
        "{views}{}",
        r#"
fn main() {
    let a = [9, 1, 2, 9, 3]
    assert ints(a.view(1, 5), 5) == 2
    assert ints(a.view(0, 5), 5) == 0
    assert ints(a.view(1, 4), 5) == 2
    assert a[3] == 9
}
"#
    ));
    for view in ["1, 3", "4, 5", "2, 2", "5, 5"] {
        // The element after the view would stop the scan. It is not visible.
        compare(
            &format!("{views}fn main() {{ let _ = ints([9, 1, 2, 9, 3].view({view}), 5) }}"),
            Some(("SHK-R007", "i")),
        );
    }
    // A prefix has the data pointer of the whole array.
    compare(
        &format!("{views}fn main() {{ let _ = ints([1, 2, 9].view(0, 2), 5) }}"),
        Some(("SHK-R007", "i")),
    );
}

#[test]
fn shared_arrays_and_writes_between_scans() {
    parity(&format!(
        "{SCANS}{}",
        r#"
fn both(a: Array[Int], b: Array[Int]) -> Int {
    let mut i = 0
    while a[i] == b[i] && i < a.len() - 1 { i += 1 }
    i
}
fn main() {
    let mut a = [1, 2, 3, 9]
    let old = a
    assert both(a, a) == 3
    a[1] = 7
    assert both(a, old) == 1
    assert ints(a, 5, 0) == 1
    assert ints(old, 5, 0) == 3
    // Growth moves the buffer between two entries of one loop.
    let mut k = 0
    while k < 100 {
        a = a.push(k)
        assert ints(a, 9, 2) == 3
        k += 1
    }
    assert a.len() == 104
}
"#
    ));
}

#[test]
fn branches_nested_loops_and_early_exits() {
    let clif = parity(
        r#"
fn longest(a: Array[Int]) -> Int {
    let mut best = 0
    let mut i = 0
    while i < a.len() {
        let mut j = i
        while j < a.len() && a[j] == a[i] { j += 1 }
        if j - i > best { best = j - i }
        i = j
    }
    best
}
fn find(a: Array[Int], x: Int) -> Int {
    let mut i = 0
    loop {
        if i == a.len() { return -1 }
        if a[i] == x { break }
        i += 1
    }
    i * 10 + a[i]
}
fn main() {
    assert longest([]) == 0
    assert longest([4]) == 1
    assert longest([1, 1, 2, 2, 2, 3]) == 3
    assert find([5, 6, 7], 7) == 27
    assert find([5, 6, 7], 8) == -1
    assert find([], 8) == -1
}
"#,
    );
    // The outer loop of `longest` covers the inner one.
    let all = cycles(&clif, 0);
    assert_eq!((all.len(), promoted(&all).len()), (2, 1), "{clif}");
    assert_eq!(promoted(&cycles(&clif, 1)).len(), 1, "{clif}");
}

#[test]
fn a_call_a_write_a_capture_or_another_root_keeps_the_original() {
    let clif = parity(
        r#"
fn call(a: Array[Int], f: fn(Int) -> Int) -> Int {
    let mut i = 0
    while a[i] < 5 { i = f(i) }
    i
}
fn push(a: Array[Int]) -> Int {
    let mut b = a
    let mut i = 0
    while b[i] < 5 { b = b.push(i); i += 1 }
    b.len()
}
fn roots(x: Array[Int], y: Array[Int]) -> Int {
    let mut a = x
    let mut b = y
    let mut i = 0
    while a[i] < 5 {
        let t = a
        a = b
        b = t
        i += 1
    }
    i * 100 + a[0] * 10 + b[0]
}
fn capture(a: Array[Int]) -> Int {
    let mut i = 0
    let mut old: Array[Int] = []
    while a[i] < 5 { old = a; i += 1 }
    old.len()
}
fn main() {
    assert call([1, 2, 9], fn(i) { i + 1 }) == 2
    assert push([1, 2, 9]) == 5
    assert roots([1, 2, 3, 9], [4, 4, 9, 9]) == 341
    assert capture([1, 9]) == 2
}
"#,
    );
    for n in 0..4 {
        let all = cycles(&clif, n);
        assert_eq!((all.len(), promoted(&all).len()), (1, 0), "{n}: {clif}");
    }
}

#[test]
fn boxed_lanes_fail_the_guard() {
    parity(
        r#"
fn chars(a: Array[Char]) -> Int {
    let mut i = 0
    while a[i] != 'x' { i += 1 }
    i
}
fn single(a: Array[F32]) -> Int {
    let mut i = 0
    while a[i] < 2.0.to_f32() { i += 1 }
    i
}
fn main() {
    assert chars(['a', 'b', 'x']) == 2
    assert single([1.0.to_f32(), 1.5.to_f32(), 2.5.to_f32()]) == 2
}
"#,
    );
}

#[test]
fn a_byte_view_of_int_fails_the_guard() {
    use ir::{IrTy, Literal, core::Op, intrinsic::Intrinsic};
    // Only std.bytes builds a BYTE_ARRAY. Put its intrinsics in the place of
    // the array literal.
    let ast = parse(
        r#"
fn find(a: Array[Int], x: Int) -> Int {
    let mut i = 0
    while a[i] != x { i += 1 }
    i
}
fn entry() -> Int {
    let text = "aé"
    let a = [0]
    find(a, 169) * 10 + find([5, 169], 169)
}
"#,
    )
    .unwrap();
    let checked = check(&ast).unwrap();
    let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let block = &mut p.functions[1].blocks[0];
    let mut ops = block.instructions.iter_mut();
    let text = ops.find(|i| matches!(i.op, Op::Text(_))).unwrap();
    let text = text.result.id;
    let zero = ops
        .find(|i| matches!(i.op, Op::Literal(Literal::Int(0))))
        .unwrap();
    zero.result.ty = IrTy::Octets;
    zero.op = Op::Intrinsic(Intrinsic::DenseUtf8, vec![text]);
    let bytes = zero.result.id;
    let array = ops.find(|i| matches!(i.op, Op::Array(_))).unwrap();
    array.op = Op::Intrinsic(Intrinsic::DenseArray, vec![bytes]);
    let verified = ir::opt::verify_native(&mut p, &Default::default()).unwrap();
    let j = jit::compile_verified_with_config(&verified, NativeOptConfig::default()).unwrap();
    assert_eq!(promoted(&cycles(j.clif(), 0)).len(), 1);
    let entry = j.function("entry").unwrap();
    assert_eq!(j.call(entry, None).unwrap(), Literal::Int(21));
}

fn deadline(src: &str, ms: u32) -> jit::Counts {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let jit = jit::compile(&checked).unwrap();
    let mut counts = jit::Counts::default();
    let start = std::time::Instant::now();
    let err = jit
        .call_counted(
            jit.function("main").unwrap(),
            Some(jit::Deadline::after(ms)),
            &mut counts,
        )
        .unwrap_err();
    assert_eq!(err.code, "SHK-R009");
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert!(counts.alloc_count > 0);
    assert_eq!(counts.alloc_count, counts.free_count);
    counts
}

#[test]
fn an_endless_scan_observes_the_deadline() {
    let src = "fn spin(a: Array[Int]) -> Int {
        let mut i = 0
        while a[i] < 5 { i = 1 - i }
        i
    }
    fn main() { let _ = spin([1, 2]) }";
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let clif = jit::compile(&checked).unwrap().clif().to_owned();
    assert_eq!(promoted(&cycles(&clif, 0)).len(), 1, "{clif}");
    deadline(src, 20);
    // Already expired: the first poll of the promoted latch reports it.
    deadline(src, 0);
}
