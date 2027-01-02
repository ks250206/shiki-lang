//! Issues #898 and #900: loops without a counted header keep the buffer of a dense
//! array in registers. Compare them with the evaluator and with the original
//! loops, and look for the promoted copy in the CLIF.
#![cfg(not(target_family = "wasm"))]

#[path = "support/array_clif.rs"]
mod array_clif;
#[path = "native_general_loops/diamonds.rs"]
mod diamonds;
#[path = "native_general_loops/invariant.rs"]
mod invariant;
#[path = "native_general_loops/proofs.rs"]
mod proofs;
#[path = "native_general_loops/regions.rs"]
mod regions;
use array_clif::stride_loads;
use shiki_interpreter::{
    check,
    ir::{
        self, IrTy, Literal,
        core::{Edge, Exit, Op},
    },
    native_abi::NativeOptConfig,
    native_codegen::{self, jit},
};
use shiki_syntax::{Diagnostic, parse};
use std::collections::{BTreeMap, BTreeSet};

/// 10,000 native activations can take more than the 2 MiB of a test thread, and
/// so can the compiler itself in a build without optimization.
fn on_big_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(32 << 20);
        thread.spawn_scoped(scope, f).unwrap().join().unwrap()
    })
}

/// Run `main` everywhere and return the CLIF with promotion. The `bce` switch
/// turns every loop specialization off, so that build has the original loops.
fn compare(src: &str, error: Option<(&str, &str)>) -> String {
    compare_without(src, error, "none")
}

/// Like `compare`, with further passes turned off in both builds.
fn compare_without(src: &str, error: Option<(&str, &str)>, passes: &str) -> String {
    on_big_stack(|| compare_here(src, error, passes))
}

fn compare_here(src: &str, error: Option<(&str, &str)>, passes: &str) -> String {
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
        let list = if passes == "none" {
            disable.to_owned()
        } else {
            [disable, passes].join(",").replace("none,", "")
        };
        let opt = ir::opt::OptConfig::from_disable_list(&list).unwrap();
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
        let trace = |d: &Diagnostic| d.backtrace.as_ref().map(|t| t.frames.clone());
        assert_eq!(
            actual.as_ref().and_then(trace),
            expected.as_ref().and_then(trace),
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

/// `read` what the code of the whole pipeline reports that it did.
fn compile<T: Send>(src: &str, read: impl FnOnce(&jit::Jit) -> T + Send) -> T {
    on_big_stack(|| {
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap();
        read(&jit::compile(&checked).unwrap())
    })
}

fn parity(src: &str) -> String {
    compare(src, None)
}

type Graph<'a> = BTreeMap<&'a str, String>;

fn graph(clif: &str) -> Graph<'_> {
    let mut blocks = Graph::new();
    let mut current = "";
    // The loads of a cold block are no work of the loop around it.
    let mut cold = false;
    for line in clif.lines().map(str::trim) {
        if line.starts_with("block") {
            current = line.split(['(', ':', ' ']).next().unwrap();
            cold = line.ends_with(" cold:");
            blocks.insert(current, String::new());
        } else if !(cold && line.contains("load"))
            && let Some(text) = blocks.get_mut(current)
        {
            text.push_str(line);
            text.push('\n');
        }
    }
    blocks
}

/// Branch targets in the order of the text.
fn successors(block: &str) -> Vec<&str> {
    block
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| s.starts_with("block"))
        .collect()
}

fn reachable<'a>(graph: &'a Graph<'_>, start: &str) -> BTreeSet<&'a str> {
    let mut work = vec![start];
    let mut seen = BTreeSet::new();
    while let Some(id) = work.pop() {
        for to in successors(&graph[id]) {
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

/// An array Slot and the Header of its owner, as the guards of a copy see
/// them. A view keeps the owner and the width. It is borrowed, it has a length
/// of its own, and its data pointer is `offset` bytes into the buffer.
#[derive(Debug, Clone, Copy)]
struct Array {
    owned: bool,
    strong: i64,
    borrowed: i64,
    offset: i64,
    len: i64,
    width: i64,
}

const WHOLE: Array = Array {
    owned: true,
    strong: 1,
    borrowed: 0,
    offset: 0,
    len: 5,
    width: 8,
};

/// Execute the emitted guards of the one promoted loop in function `n`, which
/// must have a single array, and report whether they select the copy.
fn takes_copy(clif: &str, n: usize, array: Array) -> bool {
    let body = clif.split("\n}").nth(n).unwrap();
    let graph = graph(body);
    let all = cycles(clif, n);
    let [fast] = promoted(&all)[..] else {
        panic!("{clif}")
    };
    let inside = |b: &str| fast.contains(graph[b].as_str());
    // A null test, the other tests and a jump are the only way in.
    let from = |to: &str| {
        let into = |b: &&&str| !inside(b) && successors(&graph[**b]).contains(&to);
        let found: Vec<_> = graph.keys().filter(into).copied().collect();
        assert_eq!(found.len(), 1, "{clif}");
        found[0]
    };
    let header = graph
        .keys()
        .find(|b| !inside(b) && successors(&graph[**b]).into_iter().any(inside))
        .unwrap();
    let guards = [from(from(header)), from(header), *header];
    // The first load reads the owner, so it tells which address is the Slot.
    // All values from outside the guards are addresses in the frame.
    const SLOT: i64 = 0x1000;
    const OWNER: i64 = 0x2000;
    const DATA: i64 = 0x3000;
    let load = |at: i64| match at - SLOT {
        12 => array.borrowed,
        24 => OWNER * i64::from(array.owned),
        32 => DATA + array.offset,
        40 => array.len,
        _ => match at - OWNER {
            0 => array.strong,
            32 => DATA,
            40 => array.width,
            _ => panic!("load at {at:#x}: {clif}"),
        },
    };
    let mut values = BTreeMap::<&str, i64>::new();
    let mut block = guards[0];
    while guards.contains(&block) {
        let text = graph[block].as_str();
        let mut next = block;
        for line in text.lines().map(|l| l.split(';').next().unwrap().trim()) {
            let words: Vec<_> = line.split([' ', ',']).filter(|w| !w.is_empty()).collect();
            let bool = |v: bool| i64::from(v);
            let (id, value) = match words[..] {
                ["brif", c, ..] => {
                    next = successors(line)[usize::from(values[c] == 0)];
                    continue;
                }
                ["jump", ..] => {
                    next = successors(line)[0];
                    continue;
                }
                [] | [_, "->", _] => continue,
                [id, "=", op, k] if op.starts_with("iconst") => (id, k.parse().unwrap()),
                [id, "=", op, .., at] if op.starts_with("load") || op.starts_with("uload16") => {
                    let (base, offset) = at.split_once('+').unwrap_or((at, "0"));
                    (id, load(values[base] + offset.parse::<i64>().unwrap()))
                }
                [id, "=", op, base, _] if op.starts_with("iadd") => {
                    assert!(!values.contains_key(base), "{line}");
                    (id, SLOT)
                }
                [id, "=", op, cond, a, b] if op.starts_with("icmp") => match cond {
                    "eq" => (id, bool(values[a] == values[b])),
                    "ne" => (id, bool(values[a] != values[b])),
                    _ => panic!("{line}"),
                },
                [id, "=", op, a, b] if op.starts_with("band") => (id, values[a] & values[b]),
                _ => panic!("{line}"),
            };
            values.insert(id, value);
        }
        block = next;
    }
    inside(block)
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
            assert_eq!(cycle.matches(" uge ").count(), 1, "{cycle}");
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
fn total_word_helpers_allow_general_loop_promotion() {
    // Like LangArena's buffer_hash, update a lane selected by the input
    // index and mask runtime words twice. The loop has no counted bound.
    let mut core = lower(
        r#"
fn mix(data: Array[Int], mut hashes: Array[Int]) -> Int {
    let mut i = 0
    while data[i] >= 0 {
        let lane = i % 8
        let word = u32(hashes[lane] + data[i])
        hashes[lane] = u32(word + 1)
        i += 1
    }
    hashes[0] + hashes[1]
}
fn u32(x: Int) -> Int { x & 0xFFFFFFFF }
fn main() {
    assert mix([1, 2, -1], [0xFFFFFFFF, 0]) == 4
}
"#,
    );
    let verified = ir::opt::verify_aot(&mut core, &Default::default()).unwrap();
    let mix = &verified.program().functions[0];
    let checks = mix
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| matches!(i.op, Op::NativeCallCheck(_)))
        .count();
    assert_eq!(checks, 2, "{}", ir::dump_core(verified.program()));
    let jit = jit::compile_verified(&verified).unwrap();
    jit.call(jit.function("main").unwrap(), None).unwrap();
    let all = cycles(jit.clif(), 0);
    assert_eq!((all.len(), promoted(&all).len()), (2, 1), "{}", jit.clif());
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
fn only_views_with_an_offset_run_the_original_loop() {
    let views = r#"
fn ints(a: Slice[Int], pivot: Int) -> Int {
    let mut i = 0
    while a[i] < pivot { i += 1 }
    i
}
"#;
    let clif = parity(&format!(
        "{views}{}",
        r#"
fn main() {
    let a = [9, 1, 2, 9, 3]
    assert ints(a.view(0, 2), 5) == 0
    assert ints(a.view(1, 5), 5) == 2
    assert ints(a.view(0, 5), 5) == 0
    assert ints(a.view(1, 4), 5) == 2
    assert a[3] == 9
}
"#
    ));
    // Those calls are correct on either path. Which one they take is up to
    // the guard, see `Array` for the states.
    for (array, copy) in [
        (WHOLE, true),
        (Array { strong: 2, ..WHOLE }, true),
        (
            Array {
                borrowed: 1,
                ..WHOLE
            },
            true,
        ),
        // `view(0, 2)` and `view(0, 0)`.
        (
            Array {
                borrowed: 1,
                len: 2,
                ..WHOLE
            },
            true,
        ),
        (
            Array {
                borrowed: 1,
                len: 0,
                ..WHOLE
            },
            true,
        ),
        // `view(1, 3)`, and `view(5, 5)` at the end of the buffer.
        (
            Array {
                borrowed: 1,
                offset: 8,
                len: 2,
                ..WHOLE
            },
            false,
        ),
        (
            Array {
                borrowed: 1,
                offset: 40,
                len: 0,
                ..WHOLE
            },
            false,
        ),
        // Elements in Slots, and an empty array without an owner.
        (Array { width: 48, ..WHOLE }, false),
        (
            Array {
                owned: false,
                len: 0,
                ..WHOLE
            },
            false,
        ),
    ] {
        assert_eq!(takes_copy(&clif, 0, array), copy, "{array:?}: {clif}");
    }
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
fn a_write_or_another_root_keeps_the_original() {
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
    // A call and a capture leave the array alone (#1264). No other loop keeps the
    // buffer of an array that it changes.
    for (n, copies) in [(0, 1), (1, 0), (2, 0), (3, 1)] {
        let all = cycles(&clif, n);
        let found = (all.len(), promoted(&all).len());
        assert_eq!(found, (1 + copies, copies), "{n}: {clif}");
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

const QUICKSORT: &str = r#"
fn qsort(mut arr: Array[Int], low: Int, high: Int) -> Array[Int] {
    if low >= high { return arr }
    let pivot = arr[(low + high) / 2]
    let mut i = low
    let mut j = high
    while i <= j {
        while arr[i] < pivot { i += 1 }
        while arr[j] > pivot { j -= 1 }
        if i <= j {
            let t = arr[i]
            arr[i] = arr[j]
            arr[j] = t
            i += 1
            j -= 1
        }
    }
    arr = qsort(arr, low, j)
    qsort(arr, i, high)
}
"#;

#[test]
fn partition_keeps_the_scan_checks_and_reuses_them_for_the_swap() {
    let clif = parity(&format!(
        "{QUICKSORT}fn main() {{ assert qsort([3, 1, 2], 0, 2) == [1, 2, 3] }}"
    ));
    let all = cycles(&clif, 0);
    let fast = promoted(&all);
    assert_eq!((all.len(), fast.len()), (2, 1), "{clif}");
    let fast = fast[0];
    // One check per scan. The three reads and two writes of the swap use an
    // index that a scan has already checked. The target check of the first
    // assignment is the read before it (ADR 0486).
    assert_eq!(fast.matches(" uge ").count(), 2, "{fast}");
    assert_eq!(fast.matches("load.i64").count(), 5, "{fast}");
    let stores = |text: &str| text.lines().filter(|l| l.starts_with("store ")).count();
    assert_eq!(stores(fast), 2, "{fast}");
    // Both scans and the partition poll. There is no other call, so neither
    // the recursion nor the runtime takes part.
    assert_eq!(fast.matches("call ").count(), 3, "{fast}");
    // Each step of `i` or `j` follows an access at that index, so none can
    // overflow (#894).
    assert_eq!(fast.matches("_overflow").count(), 0, "{fast}");
    // The original loop keeps the checks of its scans and of the first read
    // at each index in the swap, which prove the other two (#894), and the
    // calls to copy.
    let slow = all.iter().find(|c| *c != fast).unwrap();
    assert_eq!(slow.matches(" uge ").count(), 4, "{slow}");
    assert_eq!(slow.matches("_overflow").count(), 0, "{slow}");
    assert!(stride_loads(slow) > 6 && slot_loads(slow) > 6, "{slow}");
}

/// Sort `xs` and check it against the standard library of the host.
fn sorting(xs: &[i64], shared: bool) -> String {
    let mut sorted = xs.to_vec();
    sorted.sort();
    let last = xs.len() as i64 - 1;
    let old = if shared {
        format!("let old = a\n let b = qsort(a, 0, {last})\n assert old == {xs:?}")
    } else {
        format!("let b = qsort(a, 0, {last})")
    };
    format!("{{ let a: Array[Int] = {xs:?}\n {old}\n assert b == {sorted:?} }}\n")
}

#[test]
fn quicksort_orders_every_kind_of_input() {
    let mut cases = vec![
        vec![],
        vec![7],
        vec![2, 1],
        vec![5; 9],
        vec![2, 1, 2, 1, 2, 1, 1],
        (0..40).collect(),
        (0..40).rev().collect(),
        vec![i64::MAX, -1, i64::MIN + 1, 0, i64::MAX],
    ];
    let mut seed = 1u64;
    let mut next = |n: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    for n in 2..24 {
        cases.push((0..n).map(|_| next(9) as i64 - 4).collect());
    }
    let body: String = cases
        .iter()
        .flat_map(|xs| [sorting(xs, false), sorting(xs, true)])
        .collect();
    parity(&format!("{QUICKSORT}fn main() {{\n{body}}}"));
}

fn counts(src: &str) -> jit::Counts {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let jit = jit::compile(&checked).unwrap();
    let mut counts = jit::Counts::default();
    jit.call_counted(jit.function("main").unwrap(), None, &mut counts)
        .unwrap();
    counts
}

#[test]
fn a_shared_array_is_copied_once_and_only_by_a_write() {
    let main = |body: &str| format!("{QUICKSORT}fn main() {{ let a = [4, 3, 2, 1, 0]\n {body} }}");
    let unique = counts(&main("assert qsort(a, 0, 4)[0] == 0"));
    assert_eq!(unique.cow_count, 0);
    let shared = counts(&main(
        "assert qsort(a, 0, 4)[0] == 0\n assert a == [4, 3, 2, 1, 0]",
    ));
    assert_eq!(shared.cow_count, 1);
    // The guard fails, the loop runs and nothing asks for a copy.
    let src = r#"
fn cap(mut a: Array[Int], max: Int) -> Array[Int] {
    let mut i = 0
    while a[i] != 0 {
        if a[i] > max { a[i] = max }
        i += 1
    }
    a
}
fn main() {
    let a = [3, 9, 4, 0]
    assert cap(a, 9) == a
    CALL
}
"#;
    parity(&src.replace("CALL", "assert cap(a, 5) == [3, 5, 4, 0]"));
    assert_eq!(counts(&src.replace("CALL", "")).cow_count, 0);
    assert_eq!(
        counts(&src.replace(
            "CALL",
            "assert cap(a, 1) == [1, 1, 1, 0]\n assert a == [3, 9, 4, 0]"
        ))
        .cow_count,
        1
    );
}

#[test]
fn checks_only_carry_over_for_the_same_index_and_array() {
    let run = |body: &str, call: &str, trap: Option<&str>| {
        let src = format!(
            "fn run(mut a: Array[Int], mut b: Array[Int], c: Bool) -> Int {{
                let mut i = 0
                let mut s = 0
                loop {{
                    if s > 100 {{ break }}
                    {body}
                }}
                s + a.len() + b.len()
            }}
            fn main() {{ let _ = run({call}) }}"
        );
        let clif = compare(&src, trap.map(|text| ("SHK-R007", text)));
        let all = cycles(&clif, 0);
        let fast = promoted(&all);
        assert_eq!(fast.len(), 1, "{src}\n{clif}");
        fast[0].matches(" uge ").count()
    };
    // The read proves the write.
    let checks = run("s += a[i]\n a[i] = s\n i += 1", "[60, 60], [1], true", None);
    assert_eq!(checks, 1);
    // A write proves a later read, also after another write.
    let body = "a[i] = s\n a[i / 2] = 1\n s += a[i] + 60\n i += 1";
    assert_eq!(run(body, "[60, 1], [1], true", None), 2);
    // Another index, although it has the same name in the source.
    let body = "s += a[i]\n i += 1\n a[i] = s";
    assert_eq!(run(body, "[1, 1], [1], true", Some("i")), 2);
    // Another array, although the index is the same.
    let body = "s += a[i]\n b[i] = s\n i += 1";
    assert_eq!(run(body, "[1, 1, 1], [1, 1], true", Some("i")), 2);
    // Only one side of the branch has checked.
    let body = "if c { s += a[i] }\n a[i] = 1\n i += 1";
    assert_eq!(run(body, "[1, 1], [1], false", Some("i")), 2);
    // Both sides have.
    let body = "if c { s += a[i] } else { s += 60 + a[i] }\n a[i] = 1\n i += 1";
    assert_eq!(run(body, "[1, 1, 1], [1], false", None), 2);
    // An inner scan ends at a new index on every turn.
    let body = "while a[i] < 5 { i += 1 }\n a[i] = 0";
    assert_eq!(run(body, "[1, 5, 1, 5, 1], [1], true", Some("i")), 1);
}

#[test]
fn several_arrays_need_distinct_owners() {
    let src = r#"
fn exchange(mut a: Array[Int], mut b: Array[Int]) -> (Array[Int], Array[Int]) {
    let mut i = 0
    while a[i] != 0 {
        let t = a[i]
        a[i] = b[i]
        b[i] = t * 10
        i += 1
    }
    (a, b)
}
fn fill(mut a: Array[Int], s: Slice[Int]) -> Array[Int] {
    let mut i = 0
    while s[i] != 0 {
        a[i + 1] = s[i]
        i += 1
    }
    a
}
// The loop does not mention the view, which is read after it.
fn after(mut a: Array[Int]) -> Int {
    let s = a.view(0, 3)
    let mut i = 0
    while a[i] != 0 {
        a[i] = 0
        i += 1
    }
    s[0] * 1000 + s[1] * 100 + a[0] * 10 + a[1] + a.len()
}
fn main() {
    assert exchange([1, 2, 0], [3, 4, 5]) == ([3, 4, 0], [10, 20, 5])
    let a = [1, 2, 0]
    assert exchange(a, a) == ([1, 2, 0], [10, 20, 0])
    assert a == [1, 2, 0]
    assert fill([9, 9, 9], a.view(0, 3)) == [9, 1, 2]
    // The view must keep the old elements while its source changes.
    assert fill(a, a.view(0, 3)) == [1, 1, 2]
    let mut b = [5, 6, 7, 0]
    b = fill(b, b.view(1, 4))
    assert b == [5, 6, 7, 0]
    assert after([1, 2, 0]) == 1203
}
"#;
    let clif = parity(src);
    for n in 0..3 {
        assert_eq!(promoted(&cycles(&clif, n)).len(), 1, "{n}: {clif}");
    }
}

#[test]
fn an_owned_range_is_partitioned_in_its_own_buffer() {
    parity(&format!(
        "{QUICKSORT}{}",
        r#"
fn main() {
    let a = [9, 5, 3, 4, 1, 0]
    let b = qsort(a.view(1, 5).to_array(), 0, 3)
    assert b == [1, 3, 4, 5]
    assert a == [9, 5, 3, 4, 1, 0]
    let mut c = qsort([3, 2, 1, 0], 0, 3).view(1, 4).to_array()
    c = qsort(c, 0, 2)
    assert c == [1, 2, 3]
}
"#
    ));
    compare(
        &format!(
            "{QUICKSORT}fn main() {{ let _ = qsort([4, 3, 2, 1].view(0, 3).to_array(), 0, 3) }}"
        ),
        Some(("SHK-R007", "j")),
    );
}

#[test]
fn an_exit_after_a_write_finds_every_array_in_its_slot() {
    let clif = parity(
        r#"
fn both(mut a: Array[Int], mut b: Array[Int], stop: Int) -> (Array[Int], Array[Int], Int) {
    let mut i = 0
    loop {
        a[i] = b[i]
        b[i] = i
        if i == stop { break }
        a[0] = 7
        if a[i] == 40 { return (b, a, i) }
        i += 1
    }
    (a, b, 0 - i)
}
fn main() {
    let x = [1, 2, 3]
    assert both([1, 2, 3], [4, 5, 6], 1) == ([7, 5, 3], [0, 1, 6], -1)
    assert both(x, [4, 40, 6], 2) == ([0, 1, 6], [7, 40, 3], 1)
    assert both([1, 2, 3], x, 0) == ([1, 2, 3], [0, 2, 3], 0)
    assert x == [1, 2, 3]
}
"#,
    );
    assert_eq!(promoted(&cycles(&clif, 0)).len(), 1, "{clif}");
}

#[test]
fn real_and_bool_lanes_are_written_in_place() {
    let clif = parity(
        r#"
fn reals(mut a: Array[F64], x: F64) -> Array[F64] {
    let mut i = 0
    while a[i] >= 0.0 { a[i] = (a[i] - x) / (a[i] - x); i += 1 }
    a
}
fn single(mut a: Array[F32], x: F32) -> Array[F32] {
    let mut i = 0
    while a[i] > x { a[i] = x; i += 1 }
    a
}
fn flags(mut a: Array[Bool]) -> Array[Bool] {
    let mut i = 0
    while a[i] { a[i] = false; i += 2 }
    a
}
fn main() {
    let r = reals([1.0, 0.5, 2.0, -1.0], 0.5)
    assert r[0] == 1.0
    assert r[1].is_nan()
    let one = 1.0.to_f32()
    assert single([2.5.to_f32(), 3.0.to_f32(), one], one) == [one, one, one]
    assert flags([true, true, true, true, false]) == [false, true, false, true, false]
}
"#,
    );
    for (n, store) in ["store ", "store ", "istore8 "].iter().enumerate() {
        let all = cycles(&clif, n);
        let fast = promoted(&all);
        assert_eq!(fast.len(), 1, "{n}: {clif}");
        assert_eq!(fast[0].matches(" uge ").count(), 1, "{}", fast[0]);
        assert!(fast[0].contains(store), "{}", fast[0]);
    }
}

#[test]
fn a_trap_after_a_write_unwinds_and_leaves_the_snapshot() {
    let src = r#"
fn wipe(mut a: Array[Int]) -> Array[Int] {
    let mut i = 0
    while a[i] > 0 { a[i] = 100 / (a[i] - 4); i += 1 }
    a
}
fn main() effects { Console } {
    let a = [1, 2, 3]
    let old = a
    defer { println(old[0] * 100 + old[1] * 10 + old[2]) }
    let b = wipe(CALL)
    println(b.len())
}
"#;
    // The first call copies the shared array and runs off its end after three
    // writes. The second divides by zero after one write in place.
    for (call, code, out) in [
        ("a", Some("SHK-R007"), "123\n"),
        ("[5, 4]", Some("SHK-R002"), "123\n"),
        ("[5, 0]", None, "2\n123\n"),
    ] {
        let src = src.replace("CALL", call);
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap();
        let mut expected = vec![];
        let error = checked.run(&mut expected).err();
        assert_eq!(error.as_ref().map(|d| d.code), code, "{src}");
        assert_eq!(String::from_utf8(expected).unwrap(), out);
        let jit = jit::compile(&checked).unwrap();
        assert_eq!(promoted(&cycles(jit.clif(), 0)).len(), 1);
        let mut actual = vec![];
        let main = jit.function("main").unwrap();
        let mut counts = jit::Counts::default();
        let native = jit
            .call_with_output(main, None, &mut counts, Some(&mut actual))
            .err();
        assert_eq!(
            native.map(|d| (d.code, d.span, d.message)),
            error.map(|d| (d.code, d.span, d.message))
        );
        assert_eq!(String::from_utf8(actual).unwrap(), out);
    }
    // The same traps free the array, whether it is unique or was copied.
    let loops = r#"
fn wipe(mut a: Array[Int]) -> Array[Int] {
    let mut i = 0
    while a[i] > 0 { a[i] = 100 / (a[i] - 3); i += 1 }
    a
}
"#;
    for keep in ["", "assert a[0] == 5"] {
        let main =
            |xs: &str| format!("{loops}fn main() {{ let a = {xs}\n let _ = wipe(a)\n {keep} }}");
        compare(&main("[5, 3]"), Some(("SHK-R002", "100 / (a[i] - 3)")));
        compare(&main("[5, 5, 6]"), Some(("SHK-R007", "i")));
    }
}

#[test]
fn an_endless_partition_observes_the_deadline() {
    // The array is unique, shared until the first write, or never written.
    for (body, keep) in [
        ("a[i] = a[1 - i]", ""),
        ("a[i] = a[1 - i]", "assert a[0] == 1"),
        ("if a[i] > 9 { a[i] = 0 }", "assert a[0] == 1"),
    ] {
        let src = format!(
            "fn spin(mut a: Array[Int]) -> Array[Int] {{
                let mut i = 0
                while a[i] < 5 {{ {body}\n i = 1 - i }}
                a
            }}
            fn main() {{ let a = [1, 2]\n let _ = spin(a)\n {keep} }}"
        );
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap();
        let clif = jit::compile(&checked).unwrap().clif().to_owned();
        assert_eq!(promoted(&cycles(&clif, 0)).len(), 1, "{clif}");
        let counts = deadline(&src, 20);
        assert!(counts.cow_count <= 1);
        deadline(&src, 0);
    }
}

#[test]
fn the_guard_reads_the_count_atomically_with_workers() {
    use cranelift_module::{Linkage, Module, default_libcall_names};
    use cranelift_object::{ObjectBuilder, ObjectModule};
    let src = format!("{QUICKSORT}fn main() {{ assert qsort([2, 1], 0, 1) == [1, 2] }}");
    let ast = parse(&src).unwrap();
    let checked = check(&ast).unwrap();
    let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let verified = ir::opt::verify_native(&mut core, &Default::default()).unwrap();
    for import in [None, Some("shiki_rt_task"), Some("shiki_rt_parallel")] {
        let isa = native_codegen::object_isa().unwrap();
        let mut m =
            ObjectModule::new(ObjectBuilder::new(isa, "rc", default_libcall_names()).unwrap());
        if let Some(name) = import {
            m.declare_function(name, Linkage::Import, &m.make_signature())
                .unwrap();
        }
        let clif =
            native_codegen::generate_with_config(&mut m, &verified, NativeOptConfig::default())
                .unwrap()
                .clif;
        let all = cycles(&clif, 0);
        let fast = promoted(&all);
        assert_eq!((all.len(), fast.len()), (2, 1), "{clif}");
        // The guard, and each of the two updates of the original loop.
        let slow = all.iter().find(|c| *c != fast[0]).unwrap();
        let atomic = if import.is_some() { 3 } else { 0 };
        assert_eq!(slow.matches("atomic_load.i64").count(), atomic, "{slow}");
        assert!(!fast[0].contains("atomic"), "{}", fast[0]);
    }
}

/// Random loops over two arrays. Traps, exits and aliases all occur, and
/// every program reports a digest of its final state in the last assertion.
#[test]
fn random_loops_agree_with_the_evaluator() {
    struct Random(u64);
    impl Random {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % n
        }
        fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
            xs[self.below(xs.len())]
        }
        fn index(&mut self) -> &'static str {
            self.pick(&["i", "i", "j", "j", "i + 1", "j - 1", "0", "k"])
        }
        fn value(&mut self) -> String {
            let k = self.index();
            match self.below(5) {
                0 => "s".into(),
                1 => "k".into(),
                2 => format!("b[{k}]"),
                _ => format!("a[{k}]"),
            }
        }
        fn block(&mut self, depth: usize) -> String {
            let n = 1 + self.below(3);
            (0..n).map(|_| self.statement(depth) + "\n").collect()
        }
        fn statement(&mut self, depth: usize) -> String {
            let array = self.pick(&["a", "a", "b"]);
            let (x, y, k) = (self.value(), self.value(), self.index());
            match self.below(if depth == 0 { 7 } else { 11 }) {
                0 => "i = (i + 1) % 6".into(),
                1 => "j = (j + 5) % 6".into(),
                2 => "i = j".into(),
                3 => format!("s = (s * 3 + {x}) % 97"),
                4 | 5 => format!("{array}[{k}] = {x}"),
                6 => "let t = a[i]\n a[i] = a[j]\n a[j] = t".into(),
                7 => {
                    let (yes, no) = (self.block(depth - 1), self.block(depth - 1));
                    format!("if {x} < {y} {{ {yes} }} else {{ {no} }}")
                }
                8 => {
                    let body = self.block(depth - 1);
                    format!("while k < 40 && {x} < {y} {{ k += 1\n {body} }}")
                }
                9 => format!("if {x} == {y} {{ break }}"),
                _ => format!("if {x} > {y} && k > 5 {{ return s + a[0] * 100 }}"),
            }
        }
    }
    let shard = |shard: u64| {
        let mut hits = 0;
        let mut traps = 0;
        for seed in 0..24 {
            let mut r = Random((seed * 4 + shard) * 7919 + 1);
            let body = r.block(3);
            let call = r.pick(&[
                "x, y",
                "x, x",
                "[3, 1, 2, 5, 4, 0], y",
                "x, [1, 2]",
                "y, []",
            ]);
            let src = format!(
                "fn run(mut a: Array[Int], mut b: Array[Int]) -> Int {{
                let mut i = 0
                let mut j = 5
                let mut k = 0
                let mut s = 1
                while k < 40 {{
                    k += 1
                    {body}
                }}
                for n in 0..<a.len() {{ s = (s * 31 + a[n]) % 1000003 }}
                for n in 0..<b.len() {{ s = (s * 31 + b[n]) % 1000003 }}
                s * 100 + i * 10 + j
            }}
            fn main() {{
                let x = [5, 3, 1, 4, 2, 6]
                let y = [2, 2, 9, 0, 7, 1, 8]
                let r = run({call})
                assert x == [5, 3, 1, 4, 2, 6]
                assert y == [2, 2, 9, 0, 7, 1, 8]
                assert r == -1
            }}"
            );
            let ast = parse(&src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
            let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
            let error = checked.run(&mut vec![]).unwrap_err();
            let text = &src[error.span.start..error.span.end];
            traps += usize::from(error.code == "SHK-R007");
            let clif = compare(&src, Some((error.code, text)));
            hits += usize::from(
                promoted(&cycles(&clif, 0))
                    .iter()
                    .any(|c| c.contains("store ")),
            );
        }
        (hits, traps)
    };
    let (hits, traps) = std::thread::scope(|scope| {
        let shards: Vec<_> = (0..4).map(|n| scope.spawn(move || shard(n))).collect();
        shards.into_iter().fold((0, 0), |sum, handle| {
            let (hits, traps) = handle.join().unwrap();
            (sum.0 + hits, sum.1 + traps)
        })
    });
    // The generator must keep reaching the interesting cases.
    assert!(hits > 30 && traps > 15, "{hits} promoted, {traps} trapped");
}

#[test]
fn only_a_unique_whole_array_is_written_in_its_copy() {
    let clif = parity(
        r#"
fn wipe(mut a: Array[Int]) -> Array[Int] {
    let mut i = 0
    while a[i] != 0 { a[i] = 0; i += 1 }
    a
}
fn main() { assert wipe([1, 2, 0]) == [0, 0, 0] }
"#,
    );
    for (array, copy) in [
        (WHOLE, true),
        (Array { strong: 2, ..WHOLE }, false),
        // A static array is never unique.
        (
            Array {
                strong: i64::MAX,
                ..WHOLE
            },
            false,
        ),
        // The read-only scans accept these two.
        (
            Array {
                borrowed: 1,
                ..WHOLE
            },
            false,
        ),
        (
            Array {
                borrowed: 1,
                len: 2,
                ..WHOLE
            },
            false,
        ),
        (
            Array {
                offset: 8,
                len: 2,
                ..WHOLE
            },
            false,
        ),
        (Array { width: 48, ..WHOLE }, false),
        (
            Array {
                owned: false,
                len: 0,
                ..WHOLE
            },
            false,
        ),
    ] {
        assert_eq!(takes_copy(&clif, 0, array), copy, "{array:?}: {clif}");
    }
}

#[test]
fn a_dead_branch_into_a_loop_does_not_matter() {
    // Folding `if false` leaves blocks that nothing reaches, with edges into
    // the loop and out of it.
    let src = r#"
fn scan(a: Array[Int]) -> Int {
    let mut i = 0
    while a[i] != 0 {
        if false { if a[i] > 0 { break } }
        i += 1
    }
    i
}
fn wipe(mut a: Array[Int]) -> Array[Int] {
    let mut i = 0
    while a[i] != 0 {
        if false { if a[i] > 0 { break } else { a[i] = 7 } }
        a[i] = 0
        i += 1
    }
    a
}
fn main() {
    let a = [1, 2, 0]
    assert scan(a) == 2
    assert wipe(a) == [0, 0, 0]
    assert wipe([3, 0]) == [0, 0]
    assert a == [1, 2, 0]
}
"#;
    for passes in [
        "none",
        "unreachable-blocks",
        "dce",
        "unreachable-blocks,dce",
    ] {
        let clif = compare_without(src, None, passes);
        for n in 0..2 {
            assert_eq!(promoted(&cycles(&clif, n)).len(), 1, "{passes}: {clif}");
        }
        let past = src.replace("scan(a) == 2", "scan([1, 2]) == 2");
        let i = compare_without(&past, Some(("SHK-R007", "i")), passes);
        assert!(!i.is_empty());
    }
}

fn lower(src: &str) -> ir::Program<ir::core::Function> {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap()
}

fn targets(block: &ir::core::BasicBlock) -> Vec<usize> {
    let edges = match &block.terminator.as_ref().unwrap().kind {
        Exit::Jump(e) => vec![e],
        Exit::Branch { then_, else_, .. } => vec![then_, else_],
        _ => vec![],
    };
    edges.into_iter().map(|e| e.target.0).collect()
}

/// The blocks of `f` on a cycle, by strongly connected component.
fn loops(f: &ir::core::Function) -> Vec<Vec<usize>> {
    let reach: Vec<_> = (0..f.blocks.len())
        .map(|b| {
            let mut seen = BTreeSet::new();
            let mut work = vec![b];
            while let Some(b) = work.pop() {
                let next = targets(&f.blocks[b]).into_iter();
                work.extend(next.filter(|&t| seen.insert(t)));
            }
            seen
        })
        .collect();
    let mut found = BTreeSet::new();
    for (b, seen) in reach.iter().enumerate() {
        if seen.contains(&b) {
            let both = seen.iter().copied().filter(|&t| reach[t].contains(&b));
            found.insert(both.collect::<Vec<_>>());
        }
    }
    found.into_iter().collect()
}

#[test]
fn verified_core_may_enter_a_loop_from_an_unreachable_block() {
    let src = r#"
fn run(a: Array[Int]) -> Int {
    let mut i = 0
    while a[i] != 0 { i += 1 }
    i
}
fn main() { assert run(CALL) == 2 }
"#;
    let opt = ir::opt::OptConfig::default();
    // The dead block enters the loop at the header or in the body. It may also
    // leave past the loop, which needs the state of an exit, or repeat.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Also {
        Nothing,
        Exit,
        Itself,
    }
    let shapes = [Also::Nothing, Also::Exit, Also::Itself]
        .into_iter()
        .flat_map(|also| [(false, also), (true, also)]);
    for (inner, also) in shapes {
        for (call, code) in [("[1, 2, 0]", None), ("[1, 2]", Some("SHK-R007"))] {
            let mut core = lower(&src.replace("CALL", call));
            let f = &mut core.functions[0];
            let body = loops(f).pop().unwrap();
            let params = |&b: &usize| !f.blocks[b].params.is_empty();
            let header = body.iter().copied().find(params).unwrap();
            let within = body.iter().copied().find(|b| *b != header).unwrap();
            let outside = body
                .iter()
                .flat_map(|&b| targets(&f.blocks[b]))
                .find(|t| !body.contains(t))
                .unwrap();
            let span = f.blocks[header].span;
            let dead = f.block(span, []);
            let enter = if inner { within } else { header };
            let other = match also {
                Also::Nothing => None,
                Also::Exit => Some(outside),
                Also::Itself => Some(dead.0),
            };
            let mut edge = |target: usize| Edge {
                target: ir::BlockId(target),
                args: (0..f.blocks[target].params.len())
                    .map(|_| f.emit(dead, span, IrTy::Int, Op::Literal(Literal::Int(0))))
                    .collect(),
            };
            let enter = edge(enter);
            let other = other.map(edge);
            let exit = match other {
                None => Exit::Jump(enter),
                Some(else_) => Exit::Branch {
                    condition: f.emit(dead, span, IrTy::Bool, Op::Literal(Literal::Bool(true))),
                    then_: enter,
                    else_,
                },
            };
            f.finish(dead, span, exit);
            let verified = ir::verify(&core).unwrap_or_else(|e| panic!("{e:?}"));
            let config = NativeOptConfig::default();
            let jit = jit::compile_verified_with_opt(&verified, config, &opt).unwrap();
            let clif = jit.clif();
            assert_eq!(promoted(&cycles(clif, 0)).len(), 1, "{also:?}: {clif}");
            let mut counts = jit::Counts::default();
            let main = jit.function("main").unwrap();
            let error = jit.call_counted(main, None, &mut counts).err();
            assert_eq!(error.map(|d| d.code), code);
            assert_eq!(counts.alloc_count, counts.free_count);
            let mut clif = String::new();
            native_codegen::bridge_object(
                &verified,
                |_, _| Ok(vec![0; 16]),
                Some(&mut clif),
                false,
                false,
            )
            .unwrap();
            assert_eq!(promoted(&cycles(&clif, 0)).len(), 1, "{clif}");
        }
    }
}

#[test]
fn copies_share_one_weighted_budget() {
    // ADR 0445 charges a copy its instructions and two for every buffer.
    // Literals are free (Issue #1241).
    const BUDGET: usize = 256;
    let scan = |fill: usize| {
        format!(
            "i = 0
            while a[i] + b[i] + c[i] + d[i] < p {{ {} i += 1 }}\n",
            "s = s + i\n".repeat(fill)
        )
    };
    let program = |loops: &str| {
        format!(
            "fn run(a: Array[Int], b: Array[Int], c: Array[Int], d: Array[Int], p: Int) -> Int {{
                let mut s = 0
                let mut i = 0
                {loops} s
            }}
            fn main() {{ let x = [1, 2, 9]\n assert run(x, x, x, x, 9) >= 0 }}"
        )
    };
    // Return the weights of all loops and the number of general copies.
    let measure = |src: &str, counted: usize| {
        let mut core = lower(src);
        ir::opt::verify_native(&mut core, &ir::opt::OptConfig::default()).unwrap();
        let f = &core.functions[0];
        let weight = |b: &usize| {
            let ops = f.blocks[*b].instructions.iter();
            ops.filter(|i| !matches!(i.op, Op::Literal(_))).count()
        };
        let weights: Vec<usize> = loops(f)
            .iter()
            .map(|l| l.iter().map(weight).sum())
            .collect();
        let clif = parity(src);
        let all = cycles(&clif, 0);
        // The copies of a general loop keep one check for each array.
        let checked = |c: &&&String| c.matches(" uge ").count() == 4;
        let copies = promoted(&all).iter().filter(checked).count();
        assert_eq!(weights.len(), 4, "{src}");
        let (_, general) = weights.split_at(counted);
        assert!(general.iter().all(|n| n == &general[0]), "{weights:?}");
        (weights, copies)
    };
    for (fill, ops, copies) in [(47, 56, 4), (48, 57, 3), (53, 62, 3)] {
        let (weights, found) = measure(&program(&scan(fill).repeat(4)), 0);
        assert_eq!(weights, [ops; 4]);
        assert_eq!(4 * (ops + 4 * 2) <= BUDGET, copies == 4);
        assert_eq!(found, copies, "{ops}");
    }
    // A counted loop with one buffer comes first and leaves less for them.
    for extra in [0, 1] {
        let counted = format!(
            "for k in 0..<a.len() {{ s = s + a[k]\n {} }}\n",
            "s = s + k\n".repeat(40 + extra)
        );
        let (weights, found) = measure(&program(&(counted + &scan(53).repeat(3))), 1);
        let used = weights[0] + 2 + 3 * (weights[1] + 4 * 2);
        assert_eq!((weights[1], used), (62, BUDGET + extra), "{weights:?}");
        assert_eq!(found, 3 - extra);
    }
}

const ROWS: &str = r#"
struct Mark { at: Int, on: Bool, tag: Char, weight: F64 }
fn pick(table: Array[(Int, F64)], out: Array[Int], seed: Int) -> Array[Int] {
    let mut line = out
    let mut s = seed
    for i in 0..<line.len() {
        s = (s * 3877 + 29573) % 139968
        let r = s.to_f64() / 139968.0
        let mut chosen = table[table.len() - 1].0
        for k in 0..<table.len() {
            if r < table[k].1 {
                chosen = table[k].0
                break
            }
        }
        line[i] = chosen
    }
    line
}
fn first(a: Array[Mark], tag: Char) -> Int {
    let mut i = 0
    while a[i].tag != tag || !a[i].on { i += 1 }
    a[i].at
}
"#;

/// Like [`promoted`], but the fields of a row have the offsets of the Slot
/// words. Every operation of the runtime names its site by a symbol.
fn promoted_rows(cycles: &[String]) -> Vec<&String> {
    let reads = |c: &&String| c.contains(" = load.");
    let cycles = cycles.iter().filter(reads);
    let direct = |c: &&String| stride_loads(c) == 0 && !c.contains("symbol_value");
    cycles.filter(direct).collect()
}

#[test]
fn rows_of_scalars_stay_in_registers() {
    let clif = parity(&format!(
        "{ROWS}{}",
        r#"
fn main() {
    let table = [(97, 0.25), (99, 0.5), (103, 0.75), (116, 1.0)]
    let none: Array[Int] = []
    assert pick(table, [0, 0, 0, 0, 0, 0], 42) == [99, 103, 103, 116, 103, 97]
    assert pick(table, none, 42) == none
    assert pick([(5, F64.NAN), (6, 0.0)], [0, 0], 42) == [6, 6]
    let marks = [
        Mark { at: 3, on: false, tag: 'b', weight: 0.5 },
        Mark { at: 4, on: true, tag: 'a', weight: 1.5 },
        Mark { at: 5, on: true, tag: 'b', weight: 2.5 },
    ]
    assert first(marks, 'b') == 5
    assert first(marks, 'a') == 4
}
"#
    ));
    for n in 0..2 {
        let all = cycles(&clif, n);
        let fast = promoted_rows(&all);
        assert_eq!((all.len(), fast.len()), (2, 1), "{n}: {clif}");
        // No record is retained, released or built. Only the polls call.
        assert_eq!(fast[0].matches("call ").count(), 2 - n, "{}", fast[0]);
        // The guards prove every index of `pick`, `table.len() - 1` included.
        // The scan in `first` has no bound.
        assert_eq!(fast[0].contains("uge"), n == 1, "{}", fast[0]);
    }
}

#[test]
fn a_row_read_past_the_end_traps_at_the_index() {
    for (call, text) in [
        ("first([], 'b')", "i"),
        (
            "first([Mark { at: 3, on: true, tag: 'a', weight: 0.5 }], 'b')",
            "i",
        ),
        ("pick([], [0], 1)", "table.len() - 1"),
    ] {
        compare(
            &format!("{ROWS}fn main() {{ let _ = {call} }}"),
            Some(("SHK-R007", text)),
        );
    }
}

/// `fields` integer fields, sorted by the first with the partition above.
fn row_sort(fields: usize) -> String {
    let names: Vec<_> = (0..fields).map(|k| format!("f{k}")).collect();
    let decl: Vec<_> = names.iter().map(|n| format!("{n}: Int")).collect();
    let init: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(k, n)| format!("{n}: x * {}", k + 1))
        .collect();
    let same: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(k, n)| format!("r.{n} == r.f0 * {}", k + 1))
        .collect();
    format!(
        r#"
struct R {{ {decl} }}
fn sort(mut arr: Array[R], low: Int, high: Int) -> Array[R] {{
    if low >= high {{ return arr }}
    let pivot = arr[(low + high) / 2].f0
    let mut i = low
    let mut j = high
    while i <= j {{
        while arr[i].f0 < pivot {{ i += 1 }}
        while arr[j].f0 > pivot {{ j -= 1 }}
        if i <= j {{
            let t = arr[i]
            arr[i] = arr[j]
            arr[j] = t
            i += 1
            j -= 1
        }}
    }}
    arr = sort(arr, low, j)
    sort(arr, i, high)
}}
fn row(x: Int) -> R {{ R {{ {init} }} }}
fn check(a: Array[R], first: Int) {{
    let mut k = 0
    for r in a {{
        assert {same}
        assert r.f0 == first + k
        k += 1
    }}
}}
fn main() {{
    let a = [row(4), row(2), row(5), row(1), row(3)]
    check(sort(a, 0, 4), 1)
    let kept = [row(3), row(2), row(1)]
    let sorted = sort(kept, 0, 2)
    check(sorted, 1)
    assert kept[0].f0 == 3 && kept[2].f0 == 1
}}
"#,
        decl = decl.join(", "),
        init = init.join(", "),
        same = same.join(" && "),
    )
}

#[test]
fn rows_of_every_width_swap_in_place() {
    // Six fields are padded to seven words. Eight are the most in one row.
    for fields in [1, 2, 5, 6, 7, 8] {
        let clif = parity(&row_sort(fields));
        let all = cycles(&clif, 0);
        let fast = promoted_rows(&all);
        assert_eq!((all.len(), fast.len()), (2, 1), "{fields}: {clif}");
        let stores = fast[0].lines().filter(|l| l.starts_with("store "));
        assert_eq!(stores.count(), 2 * fields, "{fields}: {}", fast[0]);
        assert_eq!(fast[0].matches("call ").count(), 3, "{}", fast[0]);
    }
    // Nine do not fit the descriptor and keep the original loops.
    assert_eq!(promoted_rows(&cycles(&parity(&row_sort(9)), 0)).len(), 0);
}

#[test]
fn rows_built_in_the_loop_keep_nan_bits_and_aliases() {
    let clif = parity(
        r#"
struct P { x: F64, n: Int }
fn halve(points: Array[P], stop: Int) -> Array[P] {
    let mut a = points
    let mut i = 0
    loop {
        if i == a.len() { break }
        if a[i].n == stop { break }
        a[i] = P { x: a[i].x / 2.0, n: a[i].n + 1 }
        i += 1
    }
    a
}
fn main() {
    let a = [P { x: 1.0, n: 1 }, P { x: F64.NAN, n: 2 }, P { x: 3.0, n: 9 }]
    let b = a
    let c = halve(a, 9)
    assert c[0].x == 0.5 && c[0].n == 2
    assert c[1].x.is_nan() && c[1].n == 3
    assert c[2].x == 3.0 && c[2].n == 9
    assert b[0].x == 1.0 && b[0].n == 1
    let d = halve(c, -1)
    assert d[2].x == 1.5 && d[2].n == 10
    assert halve([], 0).len() == 0
}
"#,
    );
    assert_eq!(promoted_rows(&cycles(&clif, 0)).len(), 1, "{clif}");
}

#[test]
fn a_row_that_leaves_the_loop_keeps_the_original() {
    let clif = parity(
        r#"
struct P { x: Int, y: Int }
struct Q { name: String, x: Int }
struct V { xs: Array[Int], x: Int }
fn found(a: Array[P], x: Int) -> P {
    let mut i = 0
    loop {
        let p = a[i]
        if p.x == x { return p }
        i += 1
    }
}
fn last(a: Array[P], x: Int) -> P {
    let mut p = P { x: 0, y: 0 }
    let mut i = 0
    while p.x != x { p = a[i]; i += 1 }
    p
}
fn text(a: Array[Q], x: Int) -> Int {
    let mut i = 0
    while a[i].x != x { i += 1 }
    i
}
fn nested(a: Array[V], x: Int) -> Int {
    let mut i = 0
    while a[i].x != x { i += 1 }
    i
}
fn main() {
    let a = [P { x: 1, y: 2 }, P { x: 3, y: 4 }]
    assert found(a, 3).y == 4
    assert last(a, 3).y == 4
    assert text([Q { name: "a", x: 1 }, Q { name: "b", x: 2 }], 2) == 1
    assert nested([V { xs: [1], x: 1 }, V { xs: [], x: 2 }], 2) == 1
}
"#,
    );
    // The loop of `last` carries the fields of its record, so none of its rows
    // leaves. The record itself is built behind the loop (#1244). A reference in
    // a record does not matter to a scalar field (#1245), and neither does a
    // function without a frame (#1255).
    for (n, rows) in [(0, 0), (1, 1), (2, 1), (3, 1)] {
        assert_eq!(promoted_rows(&cycles(&clif, n)).len(), rows, "{n}: {clif}");
    }
}

#[test]
fn an_endless_row_scan_observes_the_deadline() {
    let src = "fn spin(a: Array[(Int, Int)]) -> Int {
        let mut i = 0
        while a[i].0 < 5 { i = 1 - i }
        i
    }
    fn main() { let _ = spin([(1, 1), (2, 2)]) }";
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let clif = jit::compile(&checked).unwrap().clif().to_owned();
    assert_eq!(promoted_rows(&cycles(&clif, 0)).len(), 1, "{clif}");
    deadline(src, 20);
    deadline(src, 0);
}

#[test]
fn counted_row_stores_follow_the_current_move_result() {
    let clif = parity(
        r#"
struct Pair { x: Int, y: Int }
fn change(mut rows: Array[Pair]) -> Array[Pair] {
    for i in 0..<rows.len() {
        let a = rows[i]
        rows[i] = Pair { x: a.y, y: a.y }
        let b = rows[i]
        rows[i] = Pair { x: b.x, y: b.x + a.x }
    }
    rows
}
fn main() {
    let a = [Pair { x: 1, y: 3 }, Pair { x: 4, y: 9 }]
    let snap = a
    let b = change(a)
    assert snap[0].x == 1 && b[0].x == 3 && b[0].y == 4
    assert b[1].x == 9 && b[1].y == 13
    let c = change(b)
    assert c[0].x == 4 && c[1].y == 22
}
"#,
    );
    let all = cycles(&clif, 0);
    let fast = promoted_rows(&all);
    assert_eq!(fast.len(), 1, "{clif}");
    assert_eq!(
        fast[0]
            .lines()
            .filter(|line| line.starts_with("store"))
            .count(),
        2,
        "{}",
        fast[0]
    );
}
