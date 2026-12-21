#![cfg(not(target_family = "wasm"))]
use shiki_interpreter::{check, ir, native_abi as abi, native_codegen::jit};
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
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let jit = jit::compile_verified(&ir::verify(&core).unwrap()).unwrap();
    let mut counts = jit::Counts::default();
    let _ = jit.call_counted(jit.function("main").unwrap(), None, &mut counts);
    assert_eq!(counts.alloc_count, counts.free_count);
    assert_eq!(
        counts.alloc_count + counts.retain_count,
        counts.release_count
    );
    counts
}

#[test]
fn last_projection_unpins_arrays_before_updates() {
    let counts = jit_counts(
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
    assert_eq!((counts.alloc_count, counts.retain_count), (3, 0));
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
    assert_eq!(counts.retain_count, 1);
}
