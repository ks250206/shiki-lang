//! Phase 14 passes on the same functions: scalar replacement (#615) feeds
//! caller-pinned calls (#616) whose bodies are versioned array loops (#612).
//! In-place reuse (#617) takes the ADTs that stay on the heap.
#![cfg(not(target_family = "wasm"))]

#[path = "support/array_clif.rs"]
mod array_clif;
use array_clif::stride_loads;
use shiki_interpreter::{
    check, ir,
    native_abi::{self as abi, CallReason},
    native_codegen::{self, jit},
};
use shiki_syntax::parse;

struct Case {
    reasons: Vec<CallReason>,
    clif: String,
    counts: jit::Counts,
}

/// Runs the user AOT pipeline with and without scalar replacement. Both must
/// agree with the evaluator and release every reference, also after a trap.
fn compile(src: &str, error: Option<&str>) -> [Case; 2] {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let expected = checked.run(&mut vec![]).err();
    assert_eq!(expected.as_ref().map(|d| d.code), error, "{expected:?}");
    [true, false].map(|scalar| {
        let config = ir::opt::OptConfig::all().set(ir::opt::OptPass::EscapeAnalysis, scalar);
        let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
        let (verified, _) = ir::opt::verify_aot_counted(&mut core, &config).unwrap();
        let plan = abi::lower(&verified).unwrap();
        abi::verify_plan(&plan).unwrap();
        let reasons = plan
            .functions
            .iter()
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.steps)
            .flat_map(|s| s.call_reasons.clone())
            .collect();
        let mut clif = String::new();
        native_codegen::bridge_object(
            &verified,
            |_, _| Ok(vec![0; 16]),
            Some(&mut clif),
            false,
            false,
        )
        .unwrap();
        let jit = jit::compile_verified(&verified).unwrap();
        let mut counts = jit::Counts::default();
        let actual = jit
            .call_counted(jit.function("main").unwrap(), None, &mut counts)
            .err();
        assert_eq!(
            actual.as_ref().map(|d| (d.code, d.span, &d.message)),
            expected.as_ref().map(|d| (d.code, d.span, &d.message)),
        );
        assert_eq!(counts.alloc_count, counts.free_count);
        assert_eq!(
            counts.alloc_count + counts.retain_count,
            counts.release_count
        );
        Case {
            reasons,
            clif,
            counts,
        }
    })
}

/// The runtime stride is loaded once by the dispatch and once by the
/// generic loop.
fn versioned(clif: &str, function: usize) -> bool {
    stride_loads(clif.split("\n}").nth(function).unwrap()) == 2
}

const TOTAL: &str = r#"
fn total(xs: Array[Int], k: Int) -> Int {
    let mut s = 0
    for i in 0..<xs.len() { s += xs[i] * k }
    s
}
"#;

#[test]
fn scalar_fields_are_pinned_into_versioned_loops() {
    let [scalar, boxed] = compile(
        &format!(
            r#"{TOTAL}
struct Window {{ data: Array[Int], scale: Int }}
fn run(xs: Array[Int], wide: Bool) -> Int {{
    let w = if wide {{ Window {{ data: xs, scale: 3 }} }} else {{ Window {{ data: xs, scale: 2 }} }}
    let data = w.data
    let scale = w.scale
    total(data, scale) + total(data, 1) + data[0]
}}
fn main() {{
    let mut xs = [1, 2, 3, 4]
    assert run(xs, true) == 41
    assert run(xs, false) == 31
    xs[0] = 5
    assert total(xs, 1) == 14
}}
"#
        ),
        None,
    );
    use CallReason::*;
    let pinned = |c: &Case| c.reasons.iter().filter(|r| **r == PinnedRead).count();
    assert!(pinned(&scalar) >= 2, "{:?}", scalar.reasons);
    assert!(versioned(&scalar.clif, 0) && versioned(&boxed.clif, 0));
    // Only the array itself. No pin outlives its call, so the update reuses
    // the caller's unique buffer.
    assert_eq!(
        (scalar.counts.alloc_count, boxed.counts.alloc_count),
        (1, 3)
    );
    assert_eq!((scalar.counts.cow_count, scalar.counts.copy_bytes), (0, 0));
}

#[test]
fn a_versioned_loop_traps_on_a_pin_read_by_the_handler() {
    let [scalar, boxed] = compile(
        &format!(
            r#"{TOTAL}
fn main() {{
    let xs = [7, Int.MAX, 1]
    let w = (xs, 2)
    let data = w.0
    let scale = w.1
    defer {{ assert data[0] == 7 && data.len() == 3 }}
    let x = total(data, scale)
}}
"#
        ),
        Some("SHK-R001"),
    );
    for case in [&scalar, &boxed] {
        assert_eq!(case.reasons, [CallReason::UnwindPinnedRead]);
        assert!(versioned(&case.clif, 0));
    }
    assert_eq!(
        (scalar.counts.alloc_count, boxed.counts.alloc_count),
        (1, 2)
    );
    assert_eq!(scalar.counts.retain_count, 0);
}

/// Distinct windows of one buffer stay pinned while the caller's own
/// reference moves into an updating callee, which must still copy.
#[test]
fn pinned_views_keep_their_owner_across_an_update() {
    let [scalar, boxed] = compile(
        r#"
fn total(xs: Slice[Int]) -> Int {
    let mut s = 0
    for i in 0..<xs.len() { s += xs[i] }
    s
}
fn change(a: Slice[Int], mut xs: Array[Int]) -> Int {
    xs[1] = 100
    a[0] * 1000 + xs[1]
}
fn main() {
    let xs = [1, 2, 3, 4]
    let w = (xs.view(1, 3), xs.view(2, 4))
    let a = w.0
    let b = w.1
    assert total(a) + total(b) == 12
    assert change(a, xs) == 2100
    assert total(a) + total(b) == 12
}
"#,
        None,
    );
    assert!(versioned(&scalar.clif, 0) && versioned(&boxed.clif, 0));
    assert!(
        scalar
            .reasons
            .iter()
            .filter(|r| **r == CallReason::PinnedRead)
            .count()
            >= 3,
        "{:?}",
        scalar.reasons
    );
    for case in [&scalar, &boxed] {
        assert_eq!((case.counts.cow_count, case.counts.copy_bytes), (1, 32));
    }
    assert_eq!(scalar.counts.alloc_count + 1, boxed.counts.alloc_count);
}

/// Handlers (#586) keep whole values. The handler closure pins the captured
/// array and its evidence points into the installing frame, while pure
/// helpers called on either side of the operation still take caller pins.
#[test]
fn handlers_keep_captures_whole_around_pinned_calls() {
    let [scalar, boxed] = compile(
        &format!(
            r#"{TOTAL}
effect Ask(x: Int) -> Int
fn main() {{
    let xs = [1, 2, 3, 4]
    let w = (xs, 3)
    let data = w.0
    let scale = w.1
    let kept = (xs, 2)
    let n = Ask.handle(fn() effects {{ Ask }} {{
        let before = total(data, scale)
        before + Ask(1) + total(data, 1) + data[0]
    }}, fn(x: Int) {{ total(kept.0, kept.1) + x }})
    assert n == 62
    assert total(xs, 1) + kept.0[3] == 14
}}
"#
        ),
        None,
    );
    use CallReason::*;
    for case in [&scalar, &boxed] {
        assert!(versioned(&case.clif, 0));
        let pinned = case.reasons.iter().filter(|r| **r == PinnedRead).count();
        assert!(pinned >= 2, "{:?}", case.reasons);
        assert_eq!((case.counts.cow_count, case.counts.copy_bytes), (0, 0));
    }
    // Only the locally projected tuple disappears, never the captured one.
    // Boxed, the captured one is built in its storage (#617).
    let built = |c: &Case| c.counts.alloc_count + c.counts.reuse_hit_count;
    assert_eq!(built(&scalar) + 1, built(&boxed));
    assert_eq!(boxed.counts.reuse_hit_count, 1);
}

/// A trap in the handler unwinds through the perform, whose cleanup still
/// reads the array that an earlier pinned call borrowed.
#[test]
fn a_handler_trap_releases_pins_read_by_cleanup() {
    let cases = compile(
        &format!(
            r#"{TOTAL}
effect Ask(x: Int) -> Int
fn body(xs: Array[Int]) -> Int effects {{ Ask }} {{
    defer {{ assert xs[0] == 7 && total(xs, 1) == 10 }}
    let n = total(xs, 2)
    n + Ask(n) + xs[1]
}}
fn main() {{
    let xs = [7, 2, 1]
    let n = Ask.handle(fn() effects {{ Ask }} {{ body(xs) }}, fn(x: Int) {{
        let w = (xs, Int.MAX)
        total(w.0, w.1) + x
    }})
}}
"#
        ),
        Some("SHK-R001"),
    );
    for case in &cases {
        assert!(versioned(&case.clif, 0));
        assert!(
            case.reasons.contains(&CallReason::UnwindPinnedRead),
            "{:?}",
            case.reasons
        );
    }
}

/// The matched node dies on its edge. Its array is pinned by a versioned
/// loop, then moves into the node built in the same storage or, after a
/// trap, is read by the cleanup while the storage is still a token.
#[test]
fn a_reused_node_keeps_its_pinned_children() {
    let src = |next: &str, main: &str| {
        format!(
            r#"{TOTAL}
enum Work {{ Done, Step(Array[Int], Int, Work) }}
fn advance(w: Work) -> Work {{
    match w {{
        Done => Done,
        Step(xs, k, rest) => {{
            defer {{ assert xs[0] > 0 && total(xs, 1) > 0 }}
            let n = total(xs, k)
            Step(xs, {next}, advance(rest))
        }}
    }}
}}
fn read(w: Work) -> Int {{
    match w {{ Done => 0, Step(xs, k, rest) => total(xs, k) + read(rest) }}
}}
fn main() {{
    let mut w = Step([1, 2, 3], 1, Step([4, 5], 0, Done))
    {main}
}}
"#
        )
    };
    let shared = "for _ in 0..<10 { w = advance(w) }
    assert read(w) == 6 * 11 + 9 * 10
    let xs = [1, 2]
    let kept = Step(xs, 5, Done)
    assert read(advance(kept)) == 18 && read(kept) == 15 && xs[1] == 2";
    for case in compile(&src("k + 1", shared), None) {
        assert!(versioned(&case.clif, 0));
        assert_eq!(case.counts.reuse_hit_count, 20); // two steps per iteration
        // Only kept is shared. Done has a static owner.
        assert_eq!(case.counts.reuse_shared_count, 1);
        assert_eq!(case.counts.cow_count, 0);
    }
    // The outer node holds `n == 6`, the inner one divides by zero.
    for case in compile(&src("6 / n", "w = advance(w)"), Some("SHK-R002")) {
        assert!(case.reasons.contains(&CallReason::UnwindPinnedRead));
        assert_eq!(case.counts.reuse_hit_count, 0);
        assert_eq!(case.counts.reuse_abandoned_count, 2);
    }
}

#[test]
fn every_mutated_array_gets_a_stride_guard() {
    let src = r#"
fn step(mut a: Array[Int], mut b: Array[Int], mut c: Array[Int], mut d: Array[Int], n: Int) -> Int {
    for i in 0..<n {
        let x = a[i]
        let y = b[i]
        let u = c[i]
        let v = d[i]
        a[i] = x + u
        b[i] = y + v
        c[i] = u + 1
        d[i] = v - 1
    }
    a[0] + b[0] + c[0] + d[0]
}
fn main() {
    let shared = [3,4]
    assert step(shared, shared, [1,2], [5,6], 2) == 18
    assert shared[0] == 3
    assert step([3,4], [3,4], [1,2], [5,6], 2) == 18
}
"#;
    for case in compile(src, None) {
        let step = case.clif.split("\n}").next().unwrap();
        // Four dispatch guards, four generic reads and two width checks per
        // generic write (source and destination). The target check of each
        // assignment is the read before it (ADR 0486). The private boundary
        // of an array (#1263) reads the width of each argument once more, to
        // tell the kind of its Slot.
        assert_eq!(stride_loads(step), 16 + 4);
    }
}

#[test]
fn scalar_enum_match_uses_a_guarded_tag_and_payload() {
    let src = r#"
enum Op { Add(Int), Mul(Int), Boost(Int, Int) }
fn apply(xs: Array[Op]) -> Int {
    let mut x = 1
    for i in 0..<xs.len() {
        let next = match xs[i] { Op.Add(a) => x+a, Op.Mul(a) => x*a, Op.Boost(a,b) => x+a*b }
        x = next % 1000
    }
    x
}
fn main() {
    assert apply([Op.Add(2), Op.Mul(4), Op.Boost(3, 5)]) == 27
}
"#;
    for case in compile(src, None) {
        let apply = case.clif.split("\n}").next().unwrap();
        assert_eq!(stride_loads(apply), 1);
    }
}

/// Issue #1148: a scalar record of the program has one layout, so its fields
/// need no look at the descriptor. Anything else keeps the look.
#[test]
fn only_program_records_have_static_field_offsets() {
    // The guard of a versioned loop looks once, with trusted loads.
    let looks = |clif: &str| clif.matches("uload8.i32 v").count();
    let read = |fields: usize, ty: &str, extra: &str, use_: &str| {
        let decl: Vec<_> = (0..fields).map(|k| format!("f{k}: Int")).collect();
        let init: Vec<_> = (0..fields).map(|k| format!("f{k}: n + {k}")).collect();
        let last = fields - 1;
        format!(
            "struct P {{ {}, last: {ty} }}
fn make(n: Int) -> P {{ if n < 0 {{ make(n + 1) }} else {{ P {{ {}, last: {extra} }} }} }}
fn read(p: P, n: Int) -> Int {{ if n == 0 {{ 0 }} else {{ p.f{last} + p.f1 + read(p, n - 1) }} }}
fn main() {{
  let mut ps = [make(1), make(-2)]
  ps[1] = make(7)
  ps = ps.push(ps[0])
  let mut s = 0
  for p in ps {{ s += read(p, 2) }}
  assert s == {use_}
}}
",
            decl.join(", "),
            init.join(", ")
        )
    };
    let sum = |last: usize| 2 * (2 * (1 + last as i64 + 2) + (7 + last as i64 + 8));
    for (fields, ty, extra, looked) in [
        (2, "F64", "0.5", false),
        (7, "Char", "'x'", false),
        (8, "Bool", "true", true), // nine fields
        (2, "String", "\"s\"", true),
        (2, "(Int, Int)", "(n, n)", true),
    ] {
        for case in compile(&read(fields, ty, extra, &sum(fields - 1).to_string()), None) {
            assert_eq!(
                looks(&case.clif) > 0,
                looked,
                "{fields} {ty}\n{}",
                case.clif
            );
        }
    }
}
