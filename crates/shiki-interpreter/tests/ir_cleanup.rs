//! Early exits and cleanup in Core IR (ADR 0269, #468): `defer`,
//! `errdefer`, `?`, `return`, `break`, `continue`, traps and contracts run
//! the same cleanups, in the same order and the same number of times, as
//! the legacy evaluator, and every trap keeps its code, span, message and
//! backtrace. Each program is lowered, verified and dumped twice (the text
//! must not change) before it runs on the Phase 0 VM.
use shiki_interpreter::{
    check,
    ir::{
        core::{Exit, Op},
        *,
    },
};
use shiki_syntax::{Diagnostic, Span, parse};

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

/// Run `main` on both paths: the same stdout and the same trap, if any,
/// frame for frame. Returns the output and the trap.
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

fn lines(out: &str) -> Vec<&str> {
    out.lines().collect()
}

fn site(src: &str, s: &str) -> Span {
    let start = src.find(s).unwrap_or_else(|| panic!("{s:?} not in source"));
    Span {
        file: 0,
        start,
        end: start + s.len(),
    }
}

/// `defer` = 1, `errdefer` = 2 in `work`; 30/31 in its inner block.
const EXITS: &str = r#"fn work(n: Int) -> Result[Int, Int] effects { Console } {
  defer { println(1) }
  errdefer { println(2) }
  {
    errdefer { println(30) }
    defer { println(31) }
    println(3)
  }
  if n == 0 {
    return Err(7)
  }
  if n == 1 {
    return Ok(8)
  }
  if n == 2 {
    return { errdefer { println(40) }; Err(9) }
  }
  let r: Result[Int, Int] = if n == 3 { Ok(n) } else { Err(n) }
  r
}
fn maybe(n: Int) -> Option[Int] effects { Console } {
  defer { println(100) }
  errdefer { println(101) }
  let x = if n > 0 { Some(n) } else { None }
  let y = x?
  Some(y + 1)
}
fn relay(n: Int) -> Result[Int, Int] effects { Console } {
  defer { println(200) }
  errdefer { println(201) }
  let v = work(n)?
  Ok(v * 10)
}
fn unit() effects { Console } {
  defer { println(300) }
  errdefer { println(301) }
}
fn show(r: Result[Int, Int]) -> Int {
  match r { Ok(v) => v, Err(e) => 0 - e }
}
fn main() effects { Console } {
  println(show(work(0)))
  println(show(work(1)))
  println(show(work(2)))
  println(show(work(3)))
  println(show(work(5)))
  println(match maybe(0) { Some(v) => v, None => 0 - 1 })
  println(match maybe(4) { Some(v) => v, None => 0 - 1 })
  println(show(relay(0)))
  println(show(relay(1)))
  unit()
}
"#;

#[test]
fn normal_return_err_tail_and_try_run_each_cleanup_once_in_order() {
    let (out, trap) = both(EXITS);
    assert!(trap.is_none());
    // The inner block exits normally: its `errdefer` (30) never runs, not
    // even when `work` later returns an `Err`.
    let inner = ["3", "31"];
    let mut want: Vec<&str> = vec![];
    for (cleanups, value) in [
        (&["2", "1"][..], "-7"),       // return Err(7)
        (&["1"][..], "8"),             // return Ok(8)
        (&["40", "2", "1"][..], "-9"), // return of a block whose tail is Err
        (&["1"][..], "3"),             // tail Ok
        (&["2", "1"][..], "-5"),       // tail Err, tested at run time
    ] {
        want.extend(inner);
        want.extend(cleanups);
        want.push(value);
    }
    // `?` on None returns None: no `errdefer`.
    want.extend(["100", "-1", "100", "5"]);
    // `?` on Err returns Err: both of `relay`'s cleanups, once each.
    want.extend(inner);
    want.extend(["2", "1", "201", "200", "-7"]);
    want.extend(inner);
    want.extend(["1", "200", "80"]);
    want.push("300");
    assert_eq!(lines(&out), want);
}

#[test]
fn errdefer_in_a_block_runs_when_that_block_yields_err() {
    let src = r#"fn pick(n: Int) -> Int effects { Console } {
  let r: Result[Int, Int] = {
    defer { println(1) }
    errdefer { println(2) }
    if n > 0 { Ok(n) } else { Err(n) }
  }
  match r { Ok(v) => v, Err(_) => 0 }
}
fn main() effects { Console } {
  println(pick(1))
  println(pick(0))
}
"#;
    let (out, _) = both(src);
    assert_eq!(lines(&out), ["1", "1", "2", "1", "0"]);
}

#[test]
fn overflow_unwinds_nested_loops_blocks_and_frames() {
    let src = r#"fn inner(n: Int) -> Int effects { Console } {
  defer { println(10) }
  errdefer { println(11) }
  let mut acc = 0
  for i in 0..<n {
    defer { println(20 + i) }
    errdefer { println(30 + i) }
    acc = acc + 1
  }
  acc
}
fn outer(n: Int) -> Int effects { Console } {
  defer { println(1) }
  errdefer { println(2) }
  {
    defer { println(3) }
    inner(n) + Int.MAX
  }
}
fn main() effects { Console } {
  defer { println(0) }
  errdefer { println(9) }
  println(outer(2))
}
"#;
    let (out, trap) = both(src);
    assert_eq!(lines(&out), ["20", "21", "10", "3", "2", "1", "9", "0"]);
    let trap = trap.unwrap();
    assert_eq!(trap.code, "SHK-R001");
    assert_eq!(trap.span, site(src, "inner(n) + Int.MAX"));
}

#[test]
fn trap_inside_a_loop_body_runs_its_iteration_cleanups_once() {
    let src = r#"fn run(n: Int) -> Int effects { Console } {
  defer { println(10) }
  let mut i = 0
  while i < n {
    defer { println(20 + i) }
    errdefer { println(30 + i) }
    i = i + 1
    if i == 3 {
      println(100 / (i - 3))
    }
  }
  i
}
fn main() effects { Console } {
  errdefer { println(9) }
  println(run(5))
}
"#;
    let (out, trap) = both(src);
    // The trapping iteration sees i = 3 in both of its cleanups.
    assert_eq!(lines(&out), ["21", "22", "33", "23", "10", "9"]);
    let trap = trap.unwrap();
    assert_eq!(
        (trap.code, trap.span),
        ("SHK-R002", site(src, "100 / (i - 3)"))
    );
}

#[test]
fn the_first_trap_wins_and_later_cleanups_still_run() {
    // While `1 / 0` is in flight, the cleanup that overflows is cut short;
    // every other cleanup still runs, once.
    let src = r#"fn g() -> Int effects { Console } {
  errdefer { println(4) }
  defer { println(Int.MAX + 1) }
  defer { println(5) }
  let x = 1 / 0
  x
}
fn main() effects { Console } {
  errdefer { println(9) }
  defer { println(8) }
  println(g())
}
"#;
    let (out, trap) = both(src);
    assert_eq!(lines(&out), ["5", "4", "8", "9"]);
    let trap = trap.unwrap();
    assert_eq!((trap.code, trap.span), ("SHK-R002", site(src, "1 / 0")));
}

#[test]
fn a_trapping_cleanup_supersedes_a_normal_exit_and_enables_errdefer() {
    let src = r#"fn f() -> Int effects { Console } {
  errdefer { println(1) }
  defer { println(2 / 0) }
  defer { println(3) }
  5
}
fn main() effects { Console } {
  defer { println(8) }
  println(f())
}
"#;
    let (out, trap) = both(src);
    assert_eq!(lines(&out), ["3", "1", "8"]);
    let trap = trap.unwrap();
    assert_eq!((trap.code, trap.span), ("SHK-R002", site(src, "2 / 0")));
}

const LOOPS: &str = r#"fn scan(limit: Int) -> Result[Int, Int] effects { Console } {
  defer { println(1) }
  errdefer { println(2) }
  let mut total = 0
  let mut row = 0
  while row < 3 {
    defer { println(10 + row) }
    row = row + 1
    for col in 0..=2 {
      defer { println(100 + col) }
      errdefer { println(200 + col) }
      if col == 1 { continue }
      if row == 2 { break }
      total = total + col
      if total > limit { return Err(total) }
      let checked: Result[Int, Int] = if total == limit { Err(0 - total) } else { Ok(total) }
      let t = checked?
      total = t
    }
  }
  Ok(total)
}
fn show(r: Result[Int, Int]) -> Int {
  match r { Ok(v) => v, Err(e) => 1000 + e }
}
fn main() effects { Console } {
  println(show(scan(100)))
  println(show(scan(3)))
  println(show(scan(2)))
}
"#;

#[test]
fn nested_loops_run_iteration_cleanups_per_exit_and_function_cleanups_once() {
    let (out, trap) = both(LOOPS);
    assert!(trap.is_none());
    let out = lines(&out);
    // The function-level `defer` runs once per call, the `errdefer` only
    // for the two `Err` returns.
    assert_eq!(out.iter().filter(|l| **l == "1").count(), 3);
    assert_eq!(out.iter().filter(|l| **l == "2").count(), 2);
    // Completed call: 3 rows; per row the inner loop's cleanups ran once
    // per iteration that entered the body (continue and break included).
    // The row's `defer` reads `row` when it runs, after the increment.
    let first = out.iter().position(|l| *l == "1").unwrap();
    assert_eq!(
        &out[..=first],
        [
            "100", "101", "102", "11", // row 1: col 0, continue at 1, col 2
            "100", "12", // row 2: break at col 0
            "100", "101", "102", "13", // row 3
            "1",  // Ok(4)
        ]
    );
    assert_eq!(out[first + 1], "4");
    // `return Err` and `?` from the inner loop: inner `errdefer` (200 +
    // col) and `defer`, then the row's `defer`, then the function's.
    assert_eq!(
        &out[first + 2..],
        [
            // scan(3): `return Err(4)` at row 3, col 2
            "100", "101", "102", "11", "100", "12", "100", "101", "202", "102", "13", "2", "1",
            "1004", // scan(2): `?` on Err(-2) at row 1, col 2
            "100", "101", "202", "102", "11", "2", "1", "998",
        ]
    );
}

#[test]
fn mutable_locals_flow_through_loops_branches_and_cleanups() {
    let src = r#"fn sum(n: Int) -> Int {
  let mut log = 0
  let mut i = 0
  while i < n {
    defer { log = log * 10 + 1 }
    i += 1
    if i == 2 { continue }
    if i == 4 { break }
    log = log * 10 + 2
  }
  for k in 1..=3 {
    log = if k == 2 { log } else { log + k }
  }
  log
}
fn count() -> Int {
  let mut c = 0
  loop {
    c = c + 1
    if c == 7 { break }
  }
  c
}
fn main() effects { Console } {
  println(sum(5))
  println(count())
}
"#;
    let (out, _) = both(src);
    assert_eq!(lines(&out), ["211215", "7"]);
}

#[test]
fn inclusive_range_to_int_max_ends_without_overflow() {
    let src = r#"fn tail() -> Int {
  let mut n = 0
  for i in Int.MAX - 2..=Int.MAX {
    n = n + 1
  }
  n
}
fn main() effects { Console } {
  println(tail())
}
"#;
    let (out, _) = both(src);
    assert_eq!(out, "3\n");
}

#[test]
fn requires_fails_before_the_body_and_runs_caller_cleanups() {
    let src = r#"fn positive(x: Int) -> Int effects { Console }
  requires x > 0
{
  defer { println(5) }
  println(6)
  x
}
fn main() effects { Console } {
  defer { println(2) }
  errdefer { println(3) }
  println(1)
  println(positive(0))
}
"#;
    let (out, trap) = both(src);
    assert_eq!(lines(&out), ["1", "3", "2"]);
    let trap = trap.unwrap();
    assert_eq!((trap.code, trap.span), ("SHK-R004", site(src, "x > 0")));
    assert_eq!(trap.message, "precondition failed");
}

#[test]
fn ensures_checks_every_return_after_the_body_cleanups() {
    let src = r#"fn bad(x: Int) -> Result[Int, Int] effects { Console }
  ensures match result { Ok(v) => v > x, Err(e) => e < 0 }
{
  defer { println(6) }
  errdefer { println(7) }
  if x == 3 { return Ok(x + 1) }
  let r: Result[Int, Int] = if x == 4 { Err(0 - 1) } else { Ok(x) }
  let v = r?
  if x == 5 { return Err(v) }
  Ok(v)
}
fn main() effects { Console } {
  defer { println(2) }
  errdefer { println(3) }
  println(match bad(3) { Ok(v) => v, Err(e) => e })
  println(match bad(4) { Ok(v) => v, Err(e) => e })
  println(match bad(5) { Ok(v) => v, Err(e) => e })
}
"#;
    let (out, trap) = both(src);
    // bad(5) returns Err(5): its cleanups run, then `ensures` fails.
    assert_eq!(lines(&out), ["6", "4", "7", "6", "-1", "7", "6", "3", "2"]);
    let trap = trap.unwrap();
    assert_eq!(trap.code, "SHK-R004");
    assert_eq!(trap.message, "postcondition failed");
    assert_eq!(
        trap.span,
        site(src, "match result { Ok(v) => v > x, Err(e) => e < 0 }")
    );
}

#[test]
fn handlers_are_explicit_in_the_dump() {
    let core = lowered(LOOPS);
    let text = dump_core(&core);
    assert!(text.contains(" unwind b"), "{text}");
    assert!(text.contains("    resume @"), "{text}");
    verify(&core).unwrap();
    // No loop header is entry, and every handler is entered without
    // arguments.
    for f in &core.functions {
        for b in &f.blocks {
            if let Some(h) = b.unwind {
                assert_ne!(h.0, 0);
                assert!(f.blocks[h.0].params.is_empty());
            }
        }
    }
}

/// A protected block, its handler and an ordinary block of `f`.
fn protected(core: &Program<core::Function>) -> (usize, usize, usize) {
    let f = &core.functions[0];
    let (b, h) = f
        .blocks
        .iter()
        .enumerate()
        .find_map(|(b, blk)| blk.unwind.map(|h| (b, h.0)))
        .expect("a protected block");
    let normal = f
        .blocks
        .iter()
        .position(|blk| matches!(blk.terminator.as_ref().unwrap().kind, Exit::Return(_)))
        .unwrap();
    (b, h, normal)
}

const SIMPLE: &str = "fn f(n: Int) -> Int effects { Console } {\n  defer { println(n) }\n  let m = n + 1\n  m\n}\nfn main() effects { Console } { println(f(1)) }\n";

#[test]
fn verifier_rejects_misused_handlers() {
    let kinds = |core: &Program<core::Function>| -> Vec<ViolationKind> {
        verify(core)
            .unwrap_err()
            .into_iter()
            .map(|v| v.kind)
            .collect()
    };
    // `resume` where no trap is in flight.
    let mut core = lowered(SIMPLE);
    let (_, _, normal) = protected(&core);
    core.functions[0].blocks[normal]
        .terminator
        .as_mut()
        .unwrap()
        .kind = Exit::Resume;
    assert!(kinds(&core).contains(&ViolationKind::ResumeOutsideHandler));

    // `return` from a handler.
    let mut core = lowered(SIMPLE);
    let (_, h, _) = protected(&core);
    let v = core.functions[0].blocks[0].params[0].id;
    core.functions[0].blocks[h]
        .terminator
        .as_mut()
        .unwrap()
        .kind = Exit::Return(v);
    assert!(kinds(&core).contains(&ViolationKind::ReturnInHandler));

    // A handler entered with arguments it cannot receive.
    let mut core = lowered(SIMPLE);
    let (b, _, _) = protected(&core);
    let f = &mut core.functions[0];
    let target = f.blocks.len() - 1;
    let span = f.blocks[target].span;
    let fresh = f.block(span, [(span, IrTy::Int)]);
    f.finish(fresh, span, Exit::Resume);
    f.set_unwind(BlockId(b), Some(fresh));
    assert!(kinds(&core).contains(&ViolationKind::HandlerParams));

    // The entry is never a handler.
    let mut core = lowered(SIMPLE);
    let (b, _, _) = protected(&core);
    core.functions[0].set_unwind(BlockId(b), Some(BlockId(0)));
    assert!(kinds(&core).contains(&ViolationKind::EdgeToEntry));
}

#[test]
fn a_handler_cannot_use_values_its_protected_block_defines() {
    let mut core = lowered(SIMPLE);
    let (b, h, _) = protected(&core);
    let f = &mut core.functions[0];
    // The protected block's own result (`n + 1`) may not have been
    // computed when the trap enters the handler.
    let defined = f.blocks[b]
        .instructions
        .iter()
        .find(|i| matches!(i.op, Op::CheckedAdd(..)))
        .map(|i| i.result.id)
        .expect("n + 1 in the protected block");
    let perform = f.blocks[h]
        .instructions
        .iter_mut()
        .find(|i| matches!(i.op, Op::Perform(..)))
        .expect("println in the handler");
    let Op::Perform(_, args) = &mut perform.op else {
        unreachable!()
    };
    args[0] = defined;
    let violations = verify(&core).unwrap_err();
    assert!(
        violations
            .iter()
            .any(|v| v.kind == ViolationKind::DominanceViolation && v.value == Some(defined)),
        "{violations:#?}"
    );
}

#[test]
fn exits_out_of_cleanup_bodies_stay_unsupported() {
    let src = "fn f() -> Int {\n  let mut i = 0\n  while i < 3 {\n    defer { if i == 1 { break } }\n    i = i + 1\n  }\n  i\n}\n";
    let ast = parse(src).unwrap();
    if let Ok(checked) = check(&ast) {
        let err = lower_checked_to_core(&checked).unwrap_err();
        assert_eq!(err.feature, "exit from cleanup");
    }
}

#[test]
fn ensures_sees_only_parameters_and_result_after_mutation() {
    let src = r#"fn scan(limit: Int) -> Result[Int, Int] effects { Console }
  requires limit >= 0
  ensures match result { Ok(v) => v <= limit, Err(_) => true }
{
  defer { println(1) }
  errdefer { println(2) }
  let mut total = 0
  for col in 0..=3 {
    defer { println(col) }
    if col == 1 { continue }
    if col == 3 { break }
    total = total + col
    if total > limit { return Err(total) }
  }
  let r: Result[Int, Int] = Ok(total)
  let t = r?
  Ok(t + limit)
}
fn main() effects { Console } {
  println(match scan(1) { Ok(v) => v, Err(e) => 0 - e })
  println(match scan(5) { Ok(v) => v, Err(e) => 0 - e })
}
"#;
    let (out, trap) = both(src);
    assert_eq!(
        lines(&out),
        ["0", "1", "2", "2", "1", "-2", "0", "1", "2", "3", "1"]
    );
    let trap = trap.unwrap();
    assert_eq!(
        (trap.code, trap.message.as_str()),
        ("SHK-R004", "postcondition failed")
    );
}

/// `f` of SIMPLE (`f(n: Int) -> Int`) rebuilt by `build`, the rest of the
/// program unchanged; returns the violations of the result.
fn rebuilt(build: impl FnOnce(&mut core::Function, BlockId, Span)) -> Vec<Violation> {
    let mut core = lowered(SIMPLE);
    let mut f = core::Function::new(core.functions[0].signature.clone());
    let span = core.functions[0].blocks[0].span;
    let entry = f.block(span, [(span, IrTy::Int)]);
    build(&mut f, entry, span);
    core.functions[0] = f;
    verify(&core).unwrap_err()
}

fn trap() -> Exit {
    Exit::Trap {
        code: "SHK-R004".into(),
        message: "postcondition failed".into(),
    }
}

fn edge(target: BlockId) -> core::Edge {
    core::Edge {
        target,
        args: vec![],
    }
}

#[test]
fn verifier_rejects_unwind_cycles() {
    let cycles = |vs: &[Violation]| -> Vec<usize> {
        vs.iter()
            .filter(|v| v.kind == ViolationKind::UnwindCycle)
            .map(|v| v.block.unwrap().0)
            .collect()
    };
    // b1 is its own handler.
    let vs = rebuilt(|f, b0, span| {
        let b1 = f.block(span, []);
        f.finish(b0, span, trap());
        f.set_unwind(b0, Some(b1));
        f.finish(b1, span, trap());
        f.set_unwind(b1, Some(b1));
    });
    assert_eq!(cycles(&vs), [1], "{vs:#?}");
    // b1 and b2 hand each other their traps.
    let vs = rebuilt(|f, b0, span| {
        let b1 = f.block(span, []);
        let b2 = f.block(span, []);
        f.finish(b0, span, trap());
        f.set_unwind(b0, Some(b1));
        f.finish(b1, span, trap());
        f.set_unwind(b1, Some(b2));
        f.finish(b2, span, trap());
        f.set_unwind(b2, Some(b1));
    });
    assert_eq!(cycles(&vs), [1, 2], "{vs:#?}");
    // b2 jumps back to b1, whose handler is b2.
    let vs = rebuilt(|f, b0, span| {
        let b1 = f.block(span, []);
        let b2 = f.block(span, []);
        f.finish(b0, span, trap());
        f.set_unwind(b0, Some(b1));
        f.finish(b1, span, trap());
        f.set_unwind(b1, Some(b2));
        f.finish(b2, span, Exit::Jump(edge(b1)));
    });
    assert_eq!(cycles(&vs), [1], "{vs:#?}");
    // A handler loops back to its own start.
    let vs = rebuilt(|f, b0, span| {
        let b1 = f.block(span, []);
        f.finish(b0, span, trap());
        f.set_unwind(b0, Some(b1));
        f.finish(b1, span, Exit::Jump(edge(b1)));
    });
    assert_eq!(cycles(&vs), [1], "{vs:#?}");
}

#[test]
fn a_value_is_unavailable_on_a_path_through_a_handler_of_its_block() {
    // b0 unwind b1 defines v, then jumps to b2 unwind b3, which traps; b1
    // jumps to b3. b0 dominates b3, but the path b0 (trap) -> b1 -> b3
    // never defines v.
    let mut v = None;
    let vs = rebuilt(|f, b0, span| {
        let b1 = f.block(span, []);
        let b2 = f.block(span, []);
        let b3 = f.block(span, []);
        let n = f.param(b0, 0);
        let x = f.emit(b0, span, IrTy::Int, Op::CheckedAdd(n, n));
        f.finish(b0, span, Exit::Jump(edge(b2)));
        f.set_unwind(b0, Some(b1));
        f.finish(b1, span, Exit::Jump(edge(b3)));
        f.finish(b2, span, trap());
        f.set_unwind(b2, Some(b3));
        f.emit(b3, span, IrTy::Int, Op::CheckedAdd(x, x));
        f.finish(b3, span, Exit::Resume);
        v = Some(x);
    });
    let bad: Vec<_> = vs
        .iter()
        .filter(|w| w.kind == ViolationKind::DominanceViolation)
        .map(|w| (w.block.unwrap().0, w.value))
        .collect();
    assert_eq!(bad, [(3, v), (3, v)], "{vs:#?}");
}

#[test]
fn resume_in_a_block_no_handler_reaches_is_rejected() {
    let vs = rebuilt(|f, b0, span| {
        let orphan = f.block(span, []);
        f.finish(b0, span, Exit::Return(f.param(b0, 0)));
        f.finish(orphan, span, Exit::Resume);
    });
    let kinds: Vec<_> = vs.iter().map(|v| (v.block.unwrap().0, &v.kind)).collect();
    assert_eq!(kinds, [(1, &ViolationKind::ResumeOutsideHandler)]);
}
