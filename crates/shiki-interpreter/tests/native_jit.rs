//! The Cranelift JIT runtime of `shiki run/test --target jit` (ADR 0274):
//! every result and trap (code, span, message, backtrace) equals the
//! evaluator's, and nothing runs before the whole program compiled.
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    CALL_DEPTH_LIMIT, TestOptions, check,
    ir::{
        self, Extensions, Literal,
        core::{Edge, Exit},
    },
    native_codegen::jit::{self, Deadline, Rejection},
};
use shiki_syntax::{Diagnostic, Span, parse};
use std::time::{Duration, Instant};

const CHOOSE: &str = "\u{feff}// 分岐で選ばれた加算だけが溢れる\r\nfn choose(flag: Bool, a: Int, b: Int) -> Int {\r\n  if flag { a + b } else { a }\r\n}\r\n";

fn site(src: &str, s: &str) -> Span {
    let start = src.find(s).unwrap();
    Span {
        file: 0,
        start,
        end: start + s.len(),
    }
}

fn same(a: &Diagnostic, b: &Diagnostic) {
    assert_eq!(
        (a.code, a.span, &a.message, &a.backtrace),
        (b.code, b.span, &b.message, &b.backtrace)
    );
}

/// Every `@test` of `src` on the evaluator and on the JIT, in plan order.
fn tests(src: &str) -> Vec<(String, Result<(), Diagnostic>)> {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let jit = jit::compile(&checked).unwrap_or_else(|e| panic!("{e:?}"));
    let options = TestOptions::default();
    checked
        .test_plan()
        .unwrap()
        .iter()
        .map(|case| {
            let legacy = checked.run_test_case(case, &mut vec![], &options);
            let f = jit.function_at(case.span).unwrap();
            let native = jit.call(f, None).map(|v| assert_eq!(v, Literal::Unit));
            match (&legacy, &native) {
                (Ok(None), Ok(())) => {}
                (Err(a), Err(b)) => same(a, b),
                _ => panic!("{}: {legacy:?} vs {native:?}", case.name),
            }
            (case.name.clone(), native)
        })
        .collect()
}

#[test]
fn passing_and_failing_tests_match_the_evaluator() {
    let src = format!(
        "{CHOOSE}fn flip(b: Bool) -> Bool {{ if b {{ false }} else {{ true }} }}\r\n\
         fn twice(x: Int) -> Int {{ let y = {{ let x = x + x; x }}; y }}\r\n\
         @test fn holds() {{ assert flip(false); let r = twice(choose(false, 20, 1)) }}\r\n\
         @test fn fails() {{ assert flip(true) }}\r\n\
         @test fn overflows() {{ let r = twice(choose(true, Int.MAX, 1)) }}\r\n\
         @test fn divides() {{ let q = 7 / 2; let z = 1 / (q + -3) }}\r\n\
         @test fn negates() {{ let r = Int.MIN / -1 }}\r\n"
    );
    let results = tests(&src);
    let names = results.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>();
    assert_eq!(names, ["holds", "fails", "overflows", "divides", "negates"]);
    assert!(results[0].1.is_ok());
    let error = |i: usize| results[i].1.as_ref().unwrap_err();
    assert_eq!(
        (error(1).code, error(1).span, error(1).message.as_str()),
        ("SHK-R003", site(&src, "flip(true)"), "assertion failed")
    );
    assert_eq!(
        (error(2).code, error(2).span),
        ("SHK-R001", site(&src, "a + b"))
    );
    let frames = &error(2).backtrace.as_ref().unwrap().frames;
    assert_eq!(
        frames
            .iter()
            .map(|f| f.function.as_str())
            .collect::<Vec<_>>(),
        ["choose", "overflows"]
    );
    assert_eq!(
        (error(3).code, error(3).span),
        ("SHK-R002", site(&src, "1 / (q + -3)"))
    );
    assert_eq!(
        (error(4).code, error(4).span),
        ("SHK-R001", site(&src, "Int.MIN / -1"))
    );
}

#[test]
fn aggregate_comparisons_keep_both_operands_on_the_failure_edge() {
    let cases = tests(
        r#"
        enum State { Empty, Full(Array[Int]) }
        struct Row { name: String, state: State }
        fn row(n: Int) -> Row { Row { name: "雪", state: State.Full([n]) } }
        @test fn same() { assert [row(1)] == [row(1)] }
        @test fn different() { assert [row(1)] == [row(2)] }
        @test fn negated() { assert [row(1)] != [row(1)] }
        @test fn ordered() { assert "雪" < "a" }
    "#,
    );
    assert!(cases[0].1.is_ok());
    for (_, result) in &cases[1..] {
        assert_eq!(result.as_ref().unwrap_err().code, "SHK-R003");
    }
}

#[test]
fn main_runs_and_traps_like_the_evaluator() {
    let src = format!("{CHOOSE}fn main() {{ let r = choose(true, Int.MAX, 1) }}\r\n");
    let ast = parse(&src).unwrap();
    let checked = check(&ast).unwrap();
    let legacy = checked.run(&mut vec![]).unwrap_err();
    let jit = jit::compile(&checked).unwrap();
    let native = jit.call(jit.function("main").unwrap(), None).unwrap_err();
    same(&legacy, &native);
    assert!(jit.clif().contains("sadd_overflow"));
    let ok =
        parse("fn add(a: Int, b: Int) -> Int { a + b }\nfn entry() -> Int { add(40, 2) }").unwrap();
    let checked = check(&ok).unwrap();
    let jit = jit::compile(&checked).unwrap();
    // Re-running finalized code repeats nothing: each call has fresh state.
    for _ in 0..3 {
        assert_eq!(
            jit.call(jit.function("entry").unwrap(), None).unwrap(),
            Literal::Int(42)
        );
    }
    assert_eq!(
        jit.call(jit.function("add").unwrap(), None)
            .unwrap_err()
            .code,
        "SHK-T001"
    );
}

#[test]
fn scalar_recursion_in_a_slot_module() {
    let src = r#"
        fn recur(n: Int, x: F64, enabled: Bool, c: Char) -> F64 {
            if n == 0 { if enabled && c == 'a' { x } else { 0.0 } }
            else { recur(n - 1, x + 0.5, !enabled, c) }
        }
        fn divide(n: Int) -> Int { if n > 0 { divide(n - 1) } else { 1 / n } }
        fn add(x: Int) -> Int { x + 1 }
        @test fn ok() { let a = [1.0]; assert recur(3, a[0], false, 'a') == 2.5 }
        @test fn bad() { let a = [3]; defer { let n = a.len() }; let v = divide(a[0]) }
        @test fn overflow() { let a = [Int.MAX]; let v = add(a[0]) }
    "#;
    let results = tests(src);
    assert!(results[0].1.is_ok());
    assert_eq!(results[1].1.as_ref().unwrap_err().code, "SHK-R002");
    assert_eq!(results[2].1.as_ref().unwrap_err().code, "SHK-R001");
}

#[test]
fn call_depth_in_a_test() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            let src = "fn spin(x: Int) -> Int { spin(x + 1) }\n@test fn deep() { let r = spin(0) }";
            for src in [
                src,
                &format!("{src}\nfn force_slots() -> Array[Int] {{ [1] }}"),
            ] {
                let results = tests(src);
                let d = results[0].1.as_ref().unwrap_err();
                assert_eq!((d.code, d.span), ("SHK-R005", site(src, "spin")));
                let bt = d.backtrace.as_ref().unwrap();
                assert_eq!(bt.frames.len() + bt.omitted, CALL_DEPTH_LIMIT + 1);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

fn rejected(src: &str) -> (Span, &'static str) {
    let ast = parse(src).unwrap();
    match jit::compile(&check(&ast).unwrap()) {
        Err(Rejection::Unsupported(u)) => (u.span, u.feature),
        Err(e) => panic!("{e:?}"),
        Ok(_) => panic!("accepted {src}"),
    }
}

#[test]
fn unsupported_programs_are_rejected_whole() {
    let src = "@test fn a() { assert true }\n@test(timeout_ms = 5) fn b() { () }";
    assert_eq!(rejected(src), (site(src, "b"), "function modifiers"));
    assert!(tests("@test fn sum() { assert 1 + 1 == 2 }")[0].1.is_ok());
    // The Phase 0 VM keeps its subset: tests and assert stay out.
    for src in ["@test fn t() { () }", "fn main() { assert true }"] {
        let checked_ast = parse(src).unwrap();
        let checked = check(&checked_ast).unwrap();
        assert!(ir::lower_checked_to_core(&checked).is_err(), "{src}");
        assert!(ir::lower_checked_to_core_with(&checked, Extensions::NATIVE).is_ok());
        assert!(ir::prepare_main(&checked).is_err(), "{src}");
    }
}

/// A cycle polls the runtime on its back edge, so a test deadline stops it.
#[test]
fn back_edges_poll_for_the_deadline() {
    let src = "fn spin(b: Bool) -> Int { if b { 1 } else { 2 } }\nfn entry() -> Int { spin(true) }";
    check_deadline(src);
    check_deadline(&format!("{src}\nfn force_slots() -> Array[Int] {{ [1] }}"));
}

fn check_deadline(src: &str) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut core = ir::lower_checked_to_core(&checked).unwrap();
    let spin = &mut core.functions[0];
    let Exit::Branch { then_, .. } = &spin.blocks[0].terminator.as_ref().unwrap().kind else {
        panic!()
    };
    let yes = then_.target;
    spin.blocks[yes.0].terminator.as_mut().unwrap().kind = Exit::Jump(Edge {
        target: yes,
        args: vec![],
    });
    let jit = jit::compile_verified(&ir::verify(&core).unwrap()).unwrap();
    assert!(jit.clif().matches("call").count() >= 4);
    let started = Instant::now();
    let d = jit
        .call(jit.function("entry").unwrap(), Some(Deadline::after(50)))
        .unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        (d.code, d.message.as_str(), d.span),
        ("SHK-R009", "test timed out after 50 ms", site(src, "entry"))
    );
}

#[test]
fn slots_shift_primitives_mask_counts_and_sign_extend() {
    use ir::{core::Op, intrinsic::Intrinsic};
    // Exercise the primitive after lowering. The source-level prelude
    // rejects invalid counts before reaching this masked operation.
    let ast = parse(
        "fn shift(x: Int, n: Int) -> Int { x + n }
         fn high() -> Int { shift(-8, 65) }
         fn negative() -> Int { shift(1, -1) }",
    )
    .unwrap();
    let checked = check(&ast).unwrap();
    let mut core = ir::lower_checked_to_core(&checked).unwrap();
    let Op::CheckedAdd(x, n) = core.functions[0].blocks[0].instructions[0].op else {
        panic!("expected the binary placeholder")
    };
    for (op, expected) in [
        (Intrinsic::IntShl, [-16, i64::MIN]),
        (Intrinsic::IntShr, [-4, 0]),
    ] {
        core.functions[0].blocks[0].instructions[0].op = Op::Intrinsic(op, vec![x, n]);
        let jit = jit::compile_verified(&ir::verify(&core).unwrap()).unwrap();
        for (entry, value) in ["high", "negative"].into_iter().zip(expected) {
            assert_eq!(
                jit.call(jit.function(entry).unwrap(), None).unwrap(),
                Literal::Int(value)
            );
        }
    }
}

#[test]
fn native_numeric_builtins_match_the_evaluator() {
    use ir::prelude;
    let src = r#"
        fn main() effects { Console } {
            for x in [2.5, 3.5, -0.0, 0.1, F64.MAX, F64.NAN, F64.INFINITY, F64.NEG_INFINITY] {
                for digits in [-1, 0, 3, 18, 19] { println(x.to_fixed(digits)) }
            }
            for n in [0, -42, Int.MIN, Int.MAX] { println(n.to_string()) }
            let mut a = Array.filled(3, 0.5)
            let b = a
            a[0] = 1.5
            println(a)
            println(b)
            println(Array.filled(2, true))
            println(Array.filled(2, -42))
            println(Array.filled(0, 1))
            let mut flags = Array.filled(12, true)
            let saved = flags.view(9, 12)
            flags[10] = false
            assert saved[1]
            assert flags.view(9, 12).to_array() == [true, false, true]
            let mut ints = [Int.MIN, 0, Int.MAX]
            let old = ints.view(1, 3)
            ints = ints.push(-1)
            ints[2] = 7
            assert old.to_array().concat([0]) == [0, Int.MAX, 0]
            assert ints.view(1, 4).to_array() == [0, 7, -1]
            let mut reals = [0.5, 1.0]
            let snapshot = reals.as_slice()
            reals[1] = 0.1
            reals[0] = 0.2
            assert snapshot[1] == 1.0
            assert reals[0] == 0.2 && reals[1] == 0.1
            println(flags)
            println(ints)
        }
        fn negative() { let a = Array.filled(-1, false) }
        fn too_long() { let a = Array.filled(16777217, 0) }
    "#;
    let ast = shiki_syntax::load_package_with(
        src,
        &[prelude::MODULE.into()],
        |_, name| (0, name.into()),
        |_, _, _| Ok(prelude::stage0().into()),
    )
    .unwrap();
    let checked = check(&ast).unwrap();
    let mut expected = vec![];
    checked.run(&mut expected).unwrap();
    let core = ir::lower_reachable(&checked, &["main", "negative", "too_long"]).unwrap();
    let jit = jit::compile_verified(&ir::verify(&core).unwrap()).unwrap();
    let mut actual = vec![];
    jit.call_with_output(
        jit.function("main").unwrap(),
        None,
        &mut Default::default(),
        Some(&mut actual),
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(actual).unwrap(),
        String::from_utf8(expected).unwrap()
    );
    for name in ["negative", "too_long"] {
        let error = jit.call(jit.function(name).unwrap(), None).unwrap_err();
        assert_eq!(error.code, "SHK-R007");
        assert_eq!(error.message, "invalid array length: expected 0..=16777216");
    }
}

#[test]
fn scoped_effects_resume_forward_and_unwind() {
    let results = tests(
        r#"
effect Ask(x: Int) -> Int
effect Label() -> String
fn body() -> Int effects { Ask } { Ask(3) + Ask(4) }
fn inner(x: Int) -> Int effects { Ask, Label } { Ask(x) + Label().len() }
fn nested() -> Int effects { Ask, Label } { Ask.handle(body, inner) }
@test fn resume() {
  let suffix = "ab"
  let n = Label.handle(fn() effects { Label } {
    Ask.handle(nested, fn(x: Int) { x * 2 })
  }, fn() { suffix })
  assert n == 18
}
@test fn handler_trap() {
  let n = Ask.handle(body, fn(x: Int) { assert x != 4; x })
}
@test fn body_trap() {
  let n = Ask.handle(fn() effects { Ask } {
    let x = Ask(2)
    assert x != 2
    x
  }, fn(x: Int) { x })
}
"#,
    );
    assert!(results[0].1.is_ok());
    assert_eq!(results[1].1.as_ref().unwrap_err().code, "SHK-R003");
    assert_eq!(results[2].1.as_ref().unwrap_err().code, "SHK-R003");
}

#[test]
fn cancellation_unwinds_handler_before_continuation() {
    // The handler never returns on its own, so the program lives outside
    // native_cases, which other suites run to completion.
    let ast = parse(include_str!("native_cancel/handler_cancel.shiki")).unwrap();
    let checked = check(&ast).unwrap();
    let jit = jit::compile(&checked).unwrap();
    let mut counts = jit::Counts::default();
    let mut output = vec![];
    let error = jit
        .call_with_output(
            jit.function("main").unwrap(),
            Some(Deadline::after(20)),
            &mut counts,
            Some(&mut output),
        )
        .unwrap_err();
    assert_eq!(error.code, "SHK-R009");
    assert_eq!(output, b"argument\nhandler\nabandon\nbody\nouter\n");
    assert!(counts.alloc_count > 0);
    assert_eq!(counts.alloc_count, counts.free_count);
}
