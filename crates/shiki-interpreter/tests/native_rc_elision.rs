#![cfg(not(target_family = "wasm"))]
use shiki_interpreter::{
    check, ir, native_abi as abi,
    native_codegen::{self, jit},
};
use shiki_syntax::parse;
use std::{process::Command, time::Instant};

const LOOP: &str = include_str!("rc/loop.shiki");

#[test]
fn replay_transfers_and_reject_missing_cleanup() {
    let ast = parse("fn main() { let a = [1]\n let b = if true { a } else { [2] }\n defer { let n = b.len() }\n let x = b[0] }").unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core(&checked).unwrap();
    let mut plan = abi::lower_staged(&ir::verify(&core).unwrap()).unwrap();
    let replay = |p: &abi::Plan| {
        abi::verify_plan(p).unwrap();
        abi::verify_paths(p, ir::FnId(0), 512)
            .unwrap()
            .into_iter()
            .map(|t| (t.trapped, t.allocations, t.retains, t.releases))
            .collect::<Vec<_>>()
    };
    let before = replay(&plan);
    abi::elide_rc(&mut plan);
    let after = replay(&plan);
    assert_eq!(before.len(), after.len());
    for (a, b) in before.iter().zip(&after) {
        assert_eq!((a.0, a.1), (b.0, b.1));
        assert_eq!(a.2 - b.2, a.3 - b.3);
    }
    assert!(after.iter().any(|t| t.0));
    assert!(after.iter().any(|t| !t.0));
    assert!(
        before
            .iter()
            .zip(&after)
            .any(|(a, b)| a.2 > b.2 && a.3 > b.3)
    );
    let step = plan.functions[0]
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.steps)
        .find(|s| !s.failure.is_empty())
        .unwrap();
    step.failure.pop();
    assert!(abi::verify_plan(&plan).is_err());
}

#[test]
fn loop_counts() {
    if std::env::var_os("SHIKI_RC_CHILD").is_none() {
        let run = |disable: &str| {
            let out = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "loop_counts", "--nocapture"])
                .env("SHIKI_RC_CHILD", "1")
                .env("SHIKI_OPT_DISABLE", disable)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            let stdout = String::from_utf8(out.stdout).unwrap();
            let row = stdout
                .lines()
                .find_map(|l| l.strip_prefix("metrics "))
                .unwrap();
            println!(
                "{disable} static-retain/release dynamic-retain/release alloc bytes median-ns {row}"
            );
            row.split_whitespace()
                .map(|v| v.parse::<usize>().unwrap())
                .collect::<Vec<_>>()
        };
        let off = run("rc-elision");
        let on = run("none");
        for i in 0..4 {
            assert!(off[i] > on[i]);
        }
        assert_eq!(on[4], 1);
        return;
    }
    let ast = parse(LOOP).unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let verified = ir::verify(&core).unwrap();
    let mut plan = abi::lower_staged(&verified).unwrap();
    abi::verify_plan(&plan).unwrap();
    if ir::opt::OptConfig::from_env().unwrap().rc_elision {
        abi::elide_rc(&mut plan);
    }
    abi::verify_plan(&plan).unwrap();
    let (r, d) = plan.rc_counts();
    let jit = jit::compile_verified(&verified).unwrap();
    let main = jit.function("main").unwrap();
    let mut counts = jit::Counts::default();
    let mut times = [0; 11];
    for t in &mut times {
        let start = Instant::now();
        for _ in 0..100 {
            jit.call_counted(main, None, &mut counts).unwrap();
            assert_eq!(counts.alloc_count, counts.free_count);
        }
        *t = start.elapsed().as_nanos() / 100;
    }
    times.sort();
    println!(
        "metrics {r} {d} {} {} {} {} {}",
        counts.retain_count,
        counts.release_count,
        counts.alloc_count,
        jit.code_bytes(),
        times[5]
    );
}

fn plan_of(src: &str) -> abi::Plan {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let plan = abi::lower(&ir::verify(&core).unwrap()).unwrap();
    abi::verify_plan(&plan).unwrap();
    plan
}

fn jit_counts(src: &str) -> jit::Counts {
    jit_run(src).1
}

/// Counts of a program that must not trap.
fn ok_counts(src: &str) -> jit::Counts {
    let (result, counts) = jit_run(src);
    result.unwrap();
    counts
}

fn jit_run(src: &str) -> (Result<(), String>, jit::Counts) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let jit = jit::compile_verified(&ir::verify(&core).unwrap()).unwrap();
    let mut counts = jit::Counts::default();
    let result = jit
        .call_counted(jit.function("main").unwrap(), None, &mut counts)
        .map(|_| ())
        .map_err(|e| format!("{e:?}"));
    assert_eq!(counts.alloc_count, counts.free_count);
    assert_eq!(
        counts.alloc_count + counts.retain_count,
        counts.release_count
    );
    (result, counts)
}

#[test]
fn last_projection_unpins_arrays_before_updates() {
    let counts = ok_counts(
        r#"
        struct Buffers { data: Array[Int], temp: Array[Int] }
        fn buffers() -> Buffers { Buffers { data: [1], temp: [2] } }
        fn main() {
            let pair = buffers()
            let mut a = pair.data
            let mut b = pair.temp
            a[0] = b[0]
            b[0] = 3
            assert a[0] == 2 && b[0] == 3
        }
        "#,
    );
    // Two arrays and the containing record, with no CoW allocations.
    assert_eq!(counts.alloc_count, 3);
}

#[test]
fn last_reads_unpin_arrays_before_updates() {
    let counts = ok_counts(
        r#"
        struct Buffer { data: Array[Int], size: Int }
        fn buffer() -> Buffer { Buffer { data: [1, 2], size: 2 } }
        fn main() {
            let buffer = buffer()
            let mut a = buffer.data
            let first = buffer.data[0]
            a[1] = first + buffer.size
            assert a[0] == 1 && a[1] == 3
        }
        "#,
    );
    // The inline reads of the element and of the last field end the second
    // reference and the record, so the write happens in place.
    assert_eq!(counts.alloc_count, 2);
}

#[test]
fn dead_ranges_keep_their_buffer() {
    let counts = |n: usize| {
        ok_counts(&format!(
            r#"
            struct Item {{ name: String, at: Int }}
            fn pop(xs: Array[Item]) -> Option[(Item, Array[Item])] {{
                let n = xs.len()
                if n == 0 {{ None }} else {{ Some((xs[n - 1], xs.view(0, n - 1).to_array())) }}
            }}
            fn main() {{
                let names = ["even" + " item", "odd" + " item"]
                let mut stack: Array[Item] = []
                for i in 0..<{n} {{ stack = stack.push(Item {{ name: names[i % 2], at: i }}) }}
                let mut left = {n}
                while left > 0 {{
                    match pop(stack) {{
                        Some((item, rest)) => {{
                            stack = rest
                            left = left - 1
                            assert item.at == left && item.name == names[left % 2]
                        }},
                        None => {{ return }},
                    }}
                }}
                assert left == 0
            }}
            "#
        ))
    };
    let (small, large) = (counts(64), counts(1024));
    // Linear, not quadratic: 16 times the elements, 16 times the copies.
    assert!(
        large.copy_bytes < 20 * small.copy_bytes,
        "{small:?} {large:?}"
    );
    assert!(large.retain_count < 20 * small.retain_count);
}

#[test]
fn shared_ranges_leave_other_owners_alone() {
    ok_counts(
        r#"
        fn main() {
            let words = ["a", "b", "c", "d"]
            assert words.view(0, 3).to_array() == ["a", "b", "c"]
            assert words == ["a", "b", "c", "d"]
            let part = words.view(1, 3)
            assert part.to_array() == ["b", "c"] && part.len() == 2
            assert words.view(2, 4).to_array() == ["c", "d"]
            let mut xs = [1, 2, 3, 4]
            let ys = xs
            xs = xs.view(1, 4).to_array()
            xs[0] = 9
            assert xs == [9, 3, 4] && ys == [1, 2, 3, 4]
            let names = ["p", "q", "r"]
            assert names.view(1, 3).to_array().push("s") == ["q", "r", "s"]
            let reals = [1.5, 2.5, 3.5]
            assert reals.view(1, 3).to_array().push(4.5) == [2.5, 3.5, 4.5]
        }
        "#,
    );
}

/// A range has the depth of the elements it keeps, not of those it drops.
#[test]
fn dropped_elements_do_not_count_toward_the_depth_limit() {
    let run = |body: &str| {
        jit_run(&format!(
            r#"
            enum Tree {{ Leaf, Node(Array[Tree]) }}
            fn pop(xs: Array[Tree]) -> Array[Tree] {{ xs.view(0, xs.len() - 1).to_array() }}
            fn wrap(n: Int) -> Array[Tree] {{
                let mut xs: Array[Tree] = []
                for i in 0..<n {{ xs = [Tree.Node(xs)] }}
                xs
            }}
            fn main() {{
                let mut xs: Array[Tree] = []
                {body}
            }}
            "#
        ))
    };
    for (body, limit) in [
        // The buffer is unique, or shared with `pair`.
        (
            "for i in 0..<60000 { xs = pop([Tree.Leaf, Tree.Node(xs)]) }
             assert xs.len() == 1",
            false,
        ),
        (
            "for i in 0..<60000 {
                 let pair = [Tree.Leaf, Tree.Node(xs)]
                 xs = pair.view(0, 1).to_array()
                 assert pair.len() == 2
             }
             assert xs.len() == 1",
            false,
        ),
        (
            "for i in 0..<60000 { xs = [Tree.Node(xs), Tree.Leaf].view(1, 2).to_array() }
             assert xs.len() == 1",
            false,
        ),
        (
            "xs = [Tree.Leaf, Tree.Leaf]
             for i in 0..<60000 { xs = pop(xs.push(Tree.Node(xs))) }
             assert xs.len() == 2",
            false,
        ),
        // The kept element really is that deep.
        (
            "for i in 0..<60000 { xs = pop([Tree.Node(xs), Tree.Leaf]) }",
            true,
        ),
        (
            "for i in 0..<60000 {
                 let pair = [Tree.Node(xs), Tree.Leaf]
                 xs = pair.view(0, 1).to_array()
                 assert pair.len() == 2
             }",
            true,
        ),
        // Exactly the limit is allowed, also after a deeper element is gone.
        (
            "xs = pop(wrap(49999).push(Tree.Leaf))
             let top = [Tree.Node(xs)]
             assert top.len() == 1",
            true,
        ),
        (
            "xs = pop(wrap(49997).push(Tree.Node(wrap(49998))))
             xs = [Tree.Node([Tree.Node(xs)])]
             assert xs.len() == 1",
            false,
        ),
    ] {
        let (result, counts) = run(body);
        match result {
            Ok(()) => assert!(!limit, "{body}"),
            Err(e) => assert!(limit && e.contains("SHK-R005"), "{body}: {e}"),
        }
        assert!(counts.copy_bytes < 60_000 * 1024, "{body}: {counts:?}");
    }
}

/// A deep element that comes and goes on a large array, and a stack of ever
/// deeper elements, copy nothing. tests/hotpaths.c bounds the visits.
#[test]
fn dropping_deep_elements_stays_in_place() {
    let counts = ok_counts(
        r#"
        enum Tree { Leaf, Node(Array[Tree]) }
        fn pop(xs: Array[Tree]) -> Array[Tree] { xs.view(0, xs.len() - 1).to_array() }
        fn main() {
            let mut deep: Array[Tree] = []
            for i in 0..<2000 { deep = [Tree.Node(deep)] }
            let mut xs: Array[Tree] = []
            for i in 0..<20000 { xs = xs.push(Tree.Leaf) }
            for i in 0..<60000 { xs = pop(xs.push(Tree.Node(deep))) }
            assert xs.len() == 20000
            let mut stack: Array[Tree] = []
            for i in 0..<20000 {
                stack = stack.push(Tree.Node(deep))
                deep = [Tree.Node(deep)]
            }
            for i in 0..<9000 { stack = pop(stack) }
            assert stack.len() == 11000
        }
        "#,
    );
    assert_eq!(counts.cow_count, 0, "{counts:?}");
    assert!(counts.copy_bytes < 1 << 20, "{counts:?}");
}

#[test]
fn last_projection_unpins_arrays_before_calls() {
    let counts = ok_counts(
        r#"
        fn grow(mut xs: Array[Int], depth: Int) -> (Array[Int], Int) {
            let at = xs.len()
            xs = xs.push(depth)
            if depth > 0 {
                let (left, l) = grow(xs, depth - 1)
                let (right, r) = grow(left, depth - 1)
                xs = right
                xs[at] = l + r
            }
            (xs, at)
        }
        fn main() {
            let (xs, _) = grow([], 7)
            assert xs.len() == 255
        }
        "#,
    );
    assert_eq!(counts.cow_count, 0, "{counts:?}");
}

/// `M::mix` marks `a` local, the trait does not: a `dyn` caller transfers an
/// Own reference, so the implementation must not run on the caller's pin.
#[test]
fn dyn_boundary_blocks_entry_borrow() {
    let mut plan = plan_of(include_str!("rc/dyn_local.shiki"));
    let mix = plan
        .functions
        .iter()
        .position(|f| {
            !f.declaration && f.params.contains(&abi::PassMode::Borrow) && !f.boundaries.is_empty()
        })
        .unwrap();
    let frame = &mut plan.functions[mix];
    assert_eq!(frame.boundaries.len(), 1);
    assert!(frame.entry_borrows.is_empty(), "{:?}", frame.entry_borrows);
    let a = frame.blocks[0].inputs[1];
    frame.entry_borrows.push(a);
    assert_eq!(abi::verify_plan(&plan), Err("unsound entry borrow"));
    let counts = jit_counts(include_str!("rc/dyn_local.shiki"));
    assert_eq!(counts.alloc_count, 4);
}

/// A direct `local` parameter used only in the entry block stays on the
/// caller's pin, also when the callee traps.
#[test]
fn direct_entry_borrow_survives_callee_trap() {
    let mut plan = plan_of(include_str!("rc/borrow_trap.shiki"));
    let at = &mut plan.functions[0];
    assert_eq!(at.entry_borrows, at.blocks[0].inputs);
    assert!(at.boundaries.is_empty());
    // A Borrow threaded into a later block owns its reference there.
    let v = at.entry_borrows[0];
    at.blocks.push(abi::Block {
        inputs: vec![v],
        steps: vec![],
        exits: vec![],
        unwind: None,
        selector: None,
        tokens: vec![],
        abandon: vec![],
    });
    assert_eq!(abi::verify_plan(&plan), Err("unsound entry borrow"));
    let counts = jit_counts(include_str!("rc/borrow_trap.shiki"));
    assert_eq!((counts.alloc_count, counts.retain_count), (1, 0));
}

/// Moving a Switch selector on the same edge that projects its payload.
#[test]
fn switch_selector_and_payload_move_together() {
    let plan = plan_of(include_str!("rc/switch_move.shiki"));
    assert!(plan.functions.iter().flat_map(|f| &f.blocks).any(|b| {
        b.selector.is_some_and(|s| {
            b.exits
                .iter()
                .all(|e| e.args.contains(&abi::Action::Move(s)))
        })
    }));
    jit_counts(include_str!("rc/switch_move.shiki"));
}

/// Only the handler's inputs stay pinned in a `defer` scope, so the loop
/// still reuses the unique buffer in place.
#[test]
fn defer_scope_keeps_in_place_reuse() {
    let counts = jit_counts(include_str!("rc/defer_loop.shiki"));
    assert_eq!((counts.alloc_count, counts.retain_count), (2, 0));
    let plan = plan_of(include_str!("rc/defer_loop.shiki"));
    assert!(plan.functions[0].blocks.iter().any(|b| {
        b.unwind.is_some()
            && b.steps
                .iter()
                .any(|s| s.args.iter().any(|a| matches!(a, abi::Action::Move(_))))
    }));
}

/// Owners moved before a trap are cleared slots, so unwinding through
/// `defer`/`errdefer` neither double frees nor leaks.
#[test]
fn move_then_trap_through_handlers() {
    let counts = jit_counts(include_str!("rc/defer_trap.shiki"));
    assert_eq!(counts.retain_count, 0); // keep[0] is immortal
}

fn calls(plan: &abi::Plan) -> Vec<&abi::Step> {
    plan.functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.steps)
        .filter(|s| matches!(s.kind, abi::Kind::Call(_)))
        .collect()
}

#[test]
fn direct_read_uses_caller_pin_across_blocks_and_unwind() {
    use abi::{Action, CallReason::*};
    for (src, reason) in [
        (include_str!("rc/pinned.shiki"), PinnedRead),
        (include_str!("rc/unwind_pin.shiki"), UnwindPinnedRead),
    ] {
        let mut plan = plan_of(src);
        let step = calls(&plan)[0];
        assert_eq!(step.call_reasons, [reason]);
        let [Action::Borrow(v)] = step.args[..] else {
            panic!("{step:?}")
        };
        assert!(step.failure.contains(&Action::Release(v)));
        let counts = jit_counts(src);
        assert_eq!((counts.retain_count, counts.release_count), (0, 1));
        assert_eq!((counts.cow_count, counts.copy_bytes), (0, 0));
        let step = plan
            .functions
            .iter_mut()
            .flat_map(|f| &mut f.blocks)
            .flat_map(|b| &mut b.steps)
            .find(|s| !s.call_reasons.is_empty())
            .unwrap();
        step.args[0] = Action::Move(v);
        step.failure.retain(|a| *a != Action::Release(v));
        assert!(abi::verify_plan(&plan).is_err());
    }
}

#[test]
fn pin_is_per_call_and_does_not_replace_the_final_move() {
    use abi::CallReason::*;
    let src = r#"
        fn at(xs: Array[Int], i: Int) -> Int {
            if i < xs.len() { xs[i] } else { 0 }
        }
        fn main() {
            let xs = [1, 2]
            assert at(xs, 0) + at(xs, 1) == 3
        }
    "#;
    let mut plan = plan_of(src);
    let sites = calls(&plan);
    assert_eq!(sites[0].call_reasons, [PinnedRead]);
    assert_eq!(sites[1].call_reasons, [LastUse]);
    assert!(matches!(sites[1].args[..], [abi::Action::Move(_)]));
    let paths = abi::verify_paths(&plan, ir::FnId(1), 1024).unwrap();
    assert!(paths.iter().any(|p| !p.trapped && p.retains == 0));
    assert!(paths.iter().any(|p| p.trapped));
    assert_eq!(jit_counts(src).retain_count, 0);
    let last = plan
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.steps)
        .find(|s| s.call_reasons == [LastUse])
        .unwrap();
    let abi::Action::Move(v) = last.args[0] else {
        unreachable!()
    };
    last.args[0] = abi::Action::Borrow(v);
    last.call_reasons[0] = PinnedRead;
    last.failure.push(abi::Action::Release(v));
    assert_eq!(abi::verify_plan(&plan), Err("unpinned read"));
}

#[test]
fn a_local_parameter_can_forward_its_pin() {
    let src = r#"
        fn at(xs: Array[Int]) -> Int { xs[0] }
        fn forward(local xs: Array[Int]) -> Int { at(xs) }
        fn main() { assert forward([1]) == 1 }
    "#;
    let plan = plan_of(src);
    assert_eq!(calls(&plan)[0].call_reasons, [abi::CallReason::PinnedRead]);
    assert_eq!(
        calls(&plan)[1].call_reasons,
        [abi::CallReason::DeclaredBorrow]
    );
    assert_eq!(jit_counts(src).retain_count, 0);
}

#[test]
fn duplicates_and_distinct_windows_have_different_obligations() {
    use abi::{Action::*, CallReason::*};
    let src = include_str!("rc/shared_pin.shiki");
    let plan = plan_of(src);
    let sites = calls(&plan);
    assert_eq!(sites[0].call_reasons, [Duplicate, Duplicate]);
    assert!(matches!(sites[0].args[..], [Retain(x), Move(y)] if x == y));
    assert_eq!(sites[1].call_reasons, [PinnedRead, PinnedRead, LastUse]);
    assert!(matches!(sites[1].args[..], [Borrow(a), Borrow(b), Move(_)] if a != b));
    let counts = jit_counts(src);
    // One retain for the duplicate, one per window. The updated array
    // shares its header with both windows, so it must copy exactly once.
    assert_eq!(
        (counts.retain_count, counts.cow_count, counts.copy_bytes),
        (3, 1, 24)
    );
}

#[test]
fn escaping_and_effect_arguments_still_require_owners() {
    let src = r#"
        fn escape(xs: Array[Int]) -> Array[Int] { xs }
        fn store(xs: Array[Int]) -> Array[Array[Int]] { [xs] }
        fn capture(xs: Array[Int]) -> fn() -> Int { fn() { xs[0] } }
        fn log(xs: Array[Int]) effects { Console } { println(xs.len()) }
        fn main() effects { Console } {
            let xs = [9]
            let a = escape(xs)
            let b = store(xs)
            let c = capture(xs)
            log(xs)
            assert a[0] + b[0][0] + c() == 3 * xs[0]
        }
    "#;
    let mut plan = plan_of(src);
    let sites = calls(&plan);
    assert_eq!(sites.len(), 4);
    for s in sites {
        assert_eq!(s.call_reasons, [abi::CallReason::RequiresOwner]);
        assert!(matches!(s.args[..], [abi::Action::Retain(_)]));
    }
    let step = plan
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.steps)
        .find(|s| !s.call_reasons.is_empty())
        .unwrap();
    let abi::Action::Retain(v) = step.args[0] else {
        unreachable!()
    };
    step.args[0] = abi::Action::Borrow(v);
    step.call_reasons[0] = abi::CallReason::PinnedRead;
    assert!(abi::verify_plan(&plan).is_err());
    jit_counts(src);
}

#[test]
fn direct_pins_propagate_across_projections_calls_and_joins() {
    let src = include_str!("../../../benchmarks/native/heap_calls/forward.shiki");
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let verified = ir::verify(&core).unwrap();
    let mut plan = abi::lower(&verified).unwrap();
    abi::verify_repr_plan(&verified, &plan, true).unwrap();
    for (name, n) in [("read", 1), ("relay", 2)] {
        let idx = core
            .functions
            .iter()
            .position(|f| f.signature.item.name == name)
            .unwrap();
        let summary = &plan.functions[idx].escape;
        let args = &core.functions[idx].blocks[0].params;
        assert_eq!(
            summary.non_escaping,
            args[..n].iter().map(|d| d.id).collect()
        );
        assert!(summary.pinned.len() > n, "{name}: {summary:?}");
    }
    plan.functions[0].escape.pinned.clear();
    assert_eq!(
        abi::verify_repr_plan(&verified, &plan, true),
        Err("direct pin contract")
    );
}

#[test]
fn mutations_and_escaped_aliases_reject_transitive_pins() {
    let src = r#"
fn modify(mut xs: Array[Int], old: Array[Int]) -> Int {
  xs[0] = 99
  old[0] + xs[0]
}
fn relay(a: Array[Int], b: Array[Int], k: Bool) -> Int {
  let x = if k { a } else { b }
  modify(x, x)
}
fn escape(xs: Array[Int]) -> Array[Int] { xs }
fn main() {
  let a = [3]
  assert relay(escape(a), [5], true) == 102
  assert a[0] == 3
}
"#;
    let plan = plan_of(src);
    assert!(
        !plan.functions[0]
            .escape
            .non_escaping
            .contains(&plan.functions[0].blocks[0].inputs[0])
    );
    for f in &plan.functions[1..3] {
        assert!(f.escape.non_escaping.is_empty());
    }
    assert_eq!(ok_counts(src).cow_count, 1);
}

/// Links the AOT object of `src` with ASan and UBSan and runs it. A host
/// without working sanitizer runtimes keeps only the JIT checks.
fn sanitized(src: &str) {
    const FLAGS: [&str; 6] = [
        "-std=c99",
        "-O1",
        "-g",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=all",
        "-fno-omit-frame-pointer",
    ];
    if !cfg!(target_os = "linux") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let cc = |args: &[&str]| {
        let mut cmd = Command::new("cc");
        cmd.current_dir(dir).args(FLAGS).args(args).output()
    };
    let exec = |name: &str| {
        Command::new(dir.join(name))
            .env("SHIKI_NATIVE_COUNTS", "1")
            .env("ASAN_OPTIONS", "detect_leaks=1")
            .output()
    };
    std::fs::write(dir.join("probe.c"), "int main(void) { return 0; }\n").unwrap();
    let works = cc(&["probe.c", "-o", "probe"]).is_ok_and(|o| o.status.success())
        && exec("probe").is_ok_and(|o| o.status.success());
    if !works {
        eprintln!("no working sanitizer runtime; JIT only");
        return;
    }
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    // An empty source table: both ABI versions, then no frames and no sites.
    let table = [
        shiki_rt::SHIKI_RT_ABI_VERSION,
        native_codegen::SLOT_VERSION,
        0,
        0,
    ];
    let table = table.iter().flat_map(|n| n.to_ne_bytes());
    let object = native_codegen::bridge_object(
        &ir::verify(&core).unwrap(),
        |_, _| Ok(table.chain([0; 48]).collect()),
        None,
        false,
        false,
    )
    .unwrap();
    std::fs::write(dir.join("program.o"), object).unwrap();
    std::fs::write(dir.join("runtime.c"), shiki_rt::c_runtime_source()).unwrap();
    let out = cc(&[
        "-DSHIKI_EXPECTED_ABI=4",
        "program.o",
        "runtime.c",
        "-lm",
        "-o",
        "app",
    ])
    .unwrap();
    assert!(out.status.success(), "{out:?}");
    let out = exec("app").unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The matched child is read through its parent, and both die on the edge
/// that rebuilds them. The edge drops the parent before it moves the payload
/// out of the child, so the child needs a reference of its own (#811, #617).
/// The other arm of `step` keeps the parent, so the read cannot take the child.
fn rebuilds_a_matched_child(body: &str) {
    let src = format!(
        r#"
        enum Node {{ Empty, Full(Array[Int], String) }}
        fn full(k: Int) -> Node {{ Full([k, k + 1], "node " + k.to_string()) }}
        fn total(n: Node) -> Int {{
            match n {{ Empty => 0, Full(xs, s) => xs[0] + xs[1] + s.len() }}
        }}
        {body}
        "#
    );
    let ast = parse(&src).unwrap();
    check(&ast).unwrap().run(&mut vec![]).unwrap();
    // The storage of the child is reused, not just released.
    let counts = ok_counts(&src);
    assert!(counts.reuse_hit_count >= 100, "{counts:?}");
    sanitized(&src);
}

/// The parent is a token as well. The edge releases its children first.
#[test]
fn a_reused_child_is_not_a_loan_from_a_reused_record() {
    rebuilds_a_matched_child(
        r#"
        struct Holder { node: Node, n: Int }
        fn step(h: Holder) -> Holder {
            match h.node {
                Full(xs, s) => Holder { node: Full(xs.push(1), s + "!"), n: 1 },
                Empty => h,
            }
        }
        fn main() {
            for k in 0..<100 {
                let h = step(step(Holder { node: full(k), n: 0 }))
                assert total(h.node) == 2 * k + 8 + k.to_string().len()
                assert step(Holder { node: Empty, n: k }).n == k
            }
        }
        "#,
    );
}

/// The parent has no storage to reuse. The edge releases it before any token.
#[test]
fn a_reused_child_is_not_a_loan_from_a_dying_array() {
    rebuilds_a_matched_child(
        r#"
        fn step(xs: Array[Node]) -> Node {
            match xs[0] {
                Full(a, s) => Full(a.push(1), s + "!"),
                Empty => Full([xs.len(), 0], ""),
            }
        }
        fn main() {
            for k in 0..<100 {
                assert total(step([full(k)])) == 2 * k + 7 + k.to_string().len()
                assert total(step([Empty])) == 1
            }
        }
        "#,
    );
}

/// The parent is itself read through the outer record. All three die here.
#[test]
fn a_reused_child_is_not_a_loan_from_a_borrowed_record() {
    rebuilds_a_matched_child(
        r#"
        struct Inner { node: Node, n: Int }
        struct Outer { inner: Inner, m: Int }
        fn step(o: Outer) -> Outer {
            let inner = o.inner
            match inner.node {
                Full(xs, s) => Outer { inner: Inner { node: Full(xs, s + "!"), n: 1 }, m: 2 },
                Empty => { assert total(inner.node) == 0; o },
            }
        }
        fn main() {
            for k in 0..<100 {
                let o = step(step(Outer { inner: Inner { node: full(k), n: 0 }, m: 0 }))
                assert total(o.inner.node) == 2 * k + 8 + k.to_string().len()
                let e = step(Outer { inner: Inner { node: Empty, n: k }, m: 4 })
                assert e.inner.n + e.m == k + 4
            }
        }
        "#,
    );
}
