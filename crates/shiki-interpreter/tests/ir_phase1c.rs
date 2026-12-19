//! The Phase 1c Core IR features together (#464–#468): monomorphized
//! generics with trait bounds, closures, arrays, strings and `local` views,
//! ADTs and guarded `match`, loops, `?`, `defer`/`errdefer` and contracts in
//! one program. Each program runs on the legacy evaluator and, lowered,
//! verified and dumped twice (the text must not change), on the Phase 0 VM:
//! stdout and the trap, if any, must agree frame for frame.
use shiki_interpreter::{check, ir::*};
use shiki_syntax::{Diagnostic, parse};

fn lowered(src: &str) -> Program<core::Function> {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    lower_checked_to_core(&checked).unwrap_or_else(|e| {
        panic!(
            "{e}: {:?}",
            src.get(e.span.start..e.span.end).unwrap_or_default()
        )
    })
}

/// Run `main` on both paths and return the shared stdout and trap.
fn both(src: &str) -> (String, Option<Diagnostic>) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut out = Vec::new();
    let legacy = checked.run(&mut out).err();
    let legacy_out = String::from_utf8(out).unwrap();

    let core = lowered(src);
    let text = dump_core(&core);
    assert_eq!(text, dump_core(&lowered(src)), "deterministic dump");
    if let Err(v) = verify(&core) {
        panic!("{v:#?}\n{text}");
    }
    let main = prepare_main(&checked).unwrap();
    let mut printed = String::new();
    let core = main
        .run_with(&mut |stderr, s| {
            assert!(!stderr);
            printed.push_str(s);
            Ok(())
        })
        .err();
    assert_eq!(legacy_out, printed, "stdout\n{text}");
    match (&legacy, &core) {
        (None, None) => {}
        (Some(l), Some(c)) => {
            assert_eq!(
                (l.code, l.span, &l.message),
                (c.code, c.span, &c.message),
                "trap\n{text}"
            );
            assert_eq!(l.backtrace, c.backtrace, "backtrace");
        }
        _ => panic!("legacy {legacy:?}, core {core:?}\n{text}"),
    }
    (printed, core)
}

const ALL: &str = include_str!("native_cases/all.shiki");

#[test]
fn every_phase_1c_feature_in_one_program_matches_the_evaluator() {
    let (out, trap) = both(ALL);
    assert!(trap.is_none(), "{trap:?}");
    let lines: Vec<&str> = out.lines().collect();
    // run(2): two swaps leave a = [1, 2, 3], b = [7, 8] and t = "y";
    // a[0] = 1 + 2, k = 3 * 2 + 2, and `ensures` holds for Ok(20 + 8).
    // run(5): an odd number of swaps leaves a = [7, 8] and s = "y"; `?`
    // returns Err(5) after the errdefer and then the defer have run.
    assert_eq!(lines, ["1", "Some(1)", "y", "8", "3", "28", "y", "2", "5"]);
}

/// A trapping element update inside cleanup scopes that read the array:
/// the bounds check traps before the update, and both cleanups still see
/// the array as it was. The later in-place `push` is the last use of the
/// updated array, which the cleanups' handler there does not read; see
/// `core_ir`'s liveness tests for a handler that does.
const TRAPPED_UPDATE: &str = include_str!("native_cases/trapped_update.shiki");

#[test]
fn a_cleanup_reads_an_array_after_its_update_traps() {
    let (out, trap) = both(TRAPPED_UPDATE);
    let trap = trap.expect("out-of-bounds update");
    assert_eq!(trap.code, "SHK-R007");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["[1, 9, 3, 4]", "a", "4", "[1, 2, 3]", "a"]
    );
}

/// Block parameters of every value-register type swapped in one parallel
/// copy across a backedge: arrays, strings, views and ADT values.
const SWAPS: &str = include_str!("native_cases/swaps.shiki");

#[test]
fn value_registers_of_every_type_swap_across_a_backedge() {
    let (out, trap) = both(SWAPS);
    assert!(trap.is_none(), "{trap:?}");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        [
            "[2, 2]", "tt", "3", "None", "5", "[1]", "s", "1", "Some(1)", "7"
        ]
    );
}
