//! Synchronous operation continuations (ADR 0280).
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

fn observe(src: &str, expected: &[i64], trap: bool) {
    let (out, err) = both(src);
    assert_eq!(
        out,
        expected
            .iter()
            .map(|i| format!("{i}\n"))
            .collect::<String>()
    );
    assert_eq!(err.is_some(), trap);
}

const CALL: &str = r#"effect Ask(x: Int) -> Int
fn leaf(x: Int) -> Int effects { Console, Ask } {
  defer { println(6) }
  errdefer { println(5) }
  println(1)
  let y = Ask(x)
  println(4)
  x + y
}
fn body() -> Int effects { Console, Ask } {
  defer { println(8) }
  errdefer { println(7) }
  leaf(10)
}
fn main() effects { Console } {
  defer { println(11) }
  errdefer { println(9) }
  let delta = 2
  println(Ask.handle(body, fn(x: Int) effects { Console } {
    defer { println(3) }
    errdefer { println(0) }
    println(2)
    x + delta
  }))
}"#;

#[test]
fn return_resumes_once_after_handler_cleanup() {
    observe(CALL, &[1, 2, 3, 4, 6, 8, 22, 11], false);
    observe(
        &CALL.replace("x + delta", "return delta"),
        &[1, 2, 3, 4, 6, 8, 12, 11],
        false,
    );
}
#[test]
fn abandon_and_trap_after_resume() {
    observe(
        &CALL.replace("x + delta", "x / (delta - 2)"),
        &[1, 2, 0, 3, 5, 6, 7, 8, 9, 11],
        true,
    );
    observe(
        &CALL.replace("x + y", "y / (x - 10)"),
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 11],
        true,
    );
}
#[test]
fn forward_and_restore() {
    let src = r#"effect Ask(x: Int) -> Int
effect Other(x: Int) -> Int
fn inner() -> Int effects { Ask, Console } {
  defer { println(Ask(3)) }
  Ask(1) + Ask(2)
}
fn middle() -> Int effects { Ask, Other, Console } {
  Ask.handle(inner, fn(x: Int) effects { Ask, Other } { Other(Ask(x)) })
}
fn outer() -> Int effects { Other, Console } {
  Ask.handle(middle, fn(x: Int) { x + 10 })
}
fn main() effects { Console } {
  println(Other.handle(outer, fn(x: Int) { x * 2 }))
}"#;
    observe(src, &[26, 46], false);
}
#[test]
fn err_is_a_value_until_propagated() {
    observe(
        r#"effect Ask() -> Result[Int, Int]
fn body() -> Result[Int, Int] effects { Ask, Console } {
  defer { println(4) }
  errdefer { println(3) }
  let v = Ask()?
  Ok(v)
}
fn main() effects { Console } {
  let r = Ask.handle(body, fn() -> Result[Int, Int] effects { Console } {
    defer { println(2) }
    errdefer { println(1) }
    Err(42)
  })
  println(5)
}"#,
        &[1, 2, 3, 4, 5],
        false,
    );
}

#[test]
fn tail_perform_and_shadowing() {
    observe(
        r#"effect Ask() -> Int
fn body() -> Int effects { Ask } { Ask() }
fn outer() -> Int effects { Ask } {
  Ask.handle(body, fn() { 2 }) * 10 + Ask()
}
fn main() effects { Console } {
  println(Ask.handle(outer, fn() { 3 }))
}"#,
        &[23],
        false,
    );
}

#[test]
fn scoped_local_capture_and_rejected_escapes() {
    let scoped = CALL
        .replace(
            "let delta = 2",
            "let data = [2]; let local delta = data.as_slice()",
        )
        .replace("x + delta", "x + delta[0]");
    observe(&scoped, &[1, 2, 3, 4, 6, 8, 22, 11], false);
    for src in [
        CALL.replace("x + delta", "resume(x)"),
        "effect Keep(xs: Slice[Int])
fn body() effects { Keep } {
  let data = [2]
  let local view = data.as_slice()
  Keep(view)
}
fn main() { Keep.handle(body, fn(xs: Slice[Int]) { () }) }"
            .to_owned(),
    ] {
        let ast = parse(&src).unwrap();
        assert!(check(&ast).is_err(), "{src}");
    }
}

#[test]
fn inconsistent_operation_signature_is_rejected_before_execution() {
    let mut p = lowered(CALL);
    let args = p
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.instructions)
        .find_map(|i| match &mut i.op {
            core::Op::Perform(EffectOpId(3), args) => Some(args),
            _ => None,
        })
        .unwrap();
    args.clear();
    assert!(verify(&p).err().unwrap().iter().any(|v| matches!(
        v.kind,
        ViolationKind::ArityMismatch {
            expected: 1,
            found: 0
        }
    )));
}

#[test]
fn only_the_selected_operation_is_masked() {
    observe(
        r#"effect A() -> Int
effect B() -> Int
fn inner() -> Int effects { A } { A() }
fn body() -> Int effects { A } { B.handle(inner, fn() { 101 }) }
fn outer() -> Int effects { B } { A.handle(body, fn() effects { B } { B() }) }
fn main() effects { Console } { println(B.handle(outer, fn() { 0 })) }"#,
        &[101],
        false,
    );
}

#[test]
fn recursive_body_and_clause_have_the_same_depth_limit() {
    for (body, clause) in [("body()", "1"), ("Ask()", "clause()")] {
        let src = format!(
            "effect Ask() -> Int
fn body() -> Int effects {{ Ask }} {{ {body} }}
fn clause() -> Int {{ {clause} }}
fn main() effects {{ Console }} {{ println(Ask.handle(body, clause)) }}"
        );
        let d = both(&src).1.unwrap();
        assert_eq!(d.code, "SHK-R005");
        assert!(d.backtrace.is_some());
    }
}

#[test]
fn cleanup_performs_again_without_replacing_the_first_trap() {
    let src = r#"effect Ask(x: Int) -> Int
fn body() -> Int effects { Ask } {
  defer { let ignored = Ask(2) }
  Ask(1)
}
fn main() effects { Console } {
  println(Ask.handle(body, fn(x: Int) effects { Console } {
    println(x)
    if x == 1 { 1 / 0 } else { 2 / 0 }
  }))
}"#;
    let (out, d) = both(src);
    assert_eq!(out, "1\n2\n");
    let span = d.unwrap().span;
    assert_eq!(&src[span.start..span.end], "1 / 0");
}

#[test]
fn handler_borrow_and_mutation_guards() {
    for (code, src) in [
        (
            "SHK-T016",
            "effect Ask() -> Int
fn escape() -> Slice[Int] {
  let data = [1]
  let local v = data.as_slice()
  Ask.handle(fn() effects { Ask } { let x = Ask(); v }, fn() { 1 })
}
fn main() {}",
        ),
        (
            "SHK-T004",
            "effect Ask() -> Int
fn main() {
  let mut n = 0
  let x = Ask.handle(fn() effects { Ask } { Ask() }, fn() { n = 1; n })
}",
        ),
        (
            "SHK-T007",
            "fn main() effects { State } { let data = [1]; let c = Cell.new(data.as_slice()) }",
        ),
    ] {
        let ast = parse(src).unwrap();
        let d = check(&ast).err().expect("must reject");
        assert_eq!(d.code, code, "{}", d.message);
    }
}

#[test]
fn local_function_shadows_operation_by_definition() {
    observe(
        "effect Ask(x: Int) -> Int
fn main() effects { Console } {
  let Ask = fn(x: Int) { x + 1 }
  println(Ask(3))
}",
        &[4],
        false,
    );
}

#[test]
fn unhandled_operation_names_the_declaration() {
    let p = lowered(
        "effect Ask() -> Int
fn body() -> Int effects { Ask } { Ask() }",
    );
    let exe = compile(&verify(&p).unwrap()).unwrap();
    let d = exe.call(exe.function("body").unwrap(), &[]).unwrap_err();
    assert_eq!(d.code, "SHK-E001");
    assert_eq!(d.message, "unhandled operation Ask");
    #[cfg(not(target_family = "wasm"))]
    {
        let jit =
            shiki_interpreter::native_codegen::jit::compile_verified(&verify(&p).unwrap()).unwrap();
        let native = jit.call(jit.function("body").unwrap(), None).unwrap_err();
        assert_eq!(
            (native.code, native.span, native.message, native.backtrace),
            (d.code, d.span, d.message, d.backtrace)
        );
    }
}

#[test]
fn async_frames_are_fresh_and_keep_locals_across_a_timeout() {
    let src = r#"
async fn reader(q: Channel) -> Int effects { Console, Async } {
    let before = 40 + 2
    defer { println(before) }
    errdefer { println(9) }
    println(await Channel.recv(q))
    before
}
async fn main() -> Result[Unit,String] effects { Console, Async } {
    let q = (await Channel.new(1))?
    println(await Task.timeout(3, reader(q)))
    (await Channel.send(q,"value"))?
    println(await reader(q))
    Ok(())
}"#;
    let p = lowered(src);
    assert_eq!(dump_core(&p), dump_core(&lowered(src)));
    let vm = compile(&verify(&p).unwrap()).unwrap();
    for _ in 0..2 {
        let mut output = String::new();
        vm.call_with(vm.function("main").unwrap(), &[], &mut |_, s| {
            output += s;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            output,
            "9\n42\nErr(\"timeout\")\nOk(Some(\"value\"))\n42\n42\n"
        );
    }
}
