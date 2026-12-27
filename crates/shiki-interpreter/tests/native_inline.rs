//! ADR 0422. Execute precisely the verified AOT graph in the native JIT.
#![cfg(not(target_family = "wasm"))]
use shiki_interpreter::{
    CALL_DEPTH_LIMIT, check,
    ir::{
        self,
        core::{Function, Op},
        opt::{OptConfig, OptPass, verify_aot, verify_aot_counted},
    },
    native_abi,
};
use shiki_syntax::parse;
#[path = "support/native_frames.rs"]
mod native_frames;
use native_frames::{Run, calls, jit_run, on_big_stack, same};

fn compare(src: &str, inspect: impl Fn(&ir::Program<Function>) + Sync) -> Run {
    on_big_stack(|| {
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap();
        let runs = [false, true].map(|inline| {
            let config = OptConfig::all().set(OptPass::Inline, inline);
            let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
            let (v, _) = verify_aot_counted(&mut p, &config).unwrap();
            if inline {
                inspect(v.program());
            }
            let plan = native_abi::lower(&v).unwrap();
            native_abi::verify_plan(&plan).unwrap();
            let run = jit_run(&v, None);
            assert_eq!(run.counts.alloc_count, run.counts.free_count);
            assert_eq!(
                run.counts.alloc_count + run.counts.retain_count,
                run.counts.release_count
            );
            run
        });
        let [before, after] = &runs;
        assert_eq!(before.output, after.output);
        match (&before.result, &after.result) {
            (Err(a), Err(b)) => same(a, b),
            (Ok(()), Ok(())) => {}
            other => panic!("{other:?}"),
        }
        let [_, after] = runs;
        after
    })
}

fn named<'a>(p: &'a ir::Program<Function>, name: &str) -> &'a Function {
    p.functions
        .iter()
        .find(|f| f.signature.item.name == name)
        .unwrap()
}

#[test]
fn nested_unwind_early_return_switch_and_first_trap() {
    let src = r#"
fn inner(n: Int) -> Int effects { Console } {
  let xs = [6, 7]
  defer { println(6) }
  if n < 0 { return xs[1] }
  let mut s = 0
  for i in 0..<n { s += xs[i] }
  s / n
}
fn outer(n: Option[Int]) -> Int effects { Console } {
  defer { println(5) }
  errdefer { println(4); assert false }
  match n { Some(k) => inner(k), None => 9 }
}
fn main() effects { Console } {
  defer { println(3) }
  errdefer { println(2) }
  println(outer(Some(-1)))
  println(outer(Some(0)))
}
"#;
    let run = compare(src, |p| {
        assert_eq!(calls(named(p, "outer")), 0);
        assert_eq!(calls(named(p, "main")), 0);
    });
    assert_eq!(run.output, b"6\n5\n7\n6\n4\n5\n2\n3\n");
    let diagnostic = run.result.unwrap_err();
    assert_eq!(diagnostic.code, "SHK-R002");
    assert_eq!(diagnostic.span.start, src.find("s / n").unwrap());
    let trace = diagnostic.backtrace.unwrap();
    assert_eq!(
        trace
            .frames
            .iter()
            .map(|f| f.function.as_str())
            .collect::<Vec<_>>(),
        ["inner", "outer", "main"]
    );
}

#[test]
fn question_mark_returns_through_the_correct_cleanup() {
    let src = r#"
fn read(x: Result[Int, Int]) -> Result[Int, Int] effects { Console } {
  defer { println(1) }
  errdefer { println(2) }
  let n = x?
  Ok(n + 1)
}
fn main() effects { Console } {
  defer { println(3) }
  println(read(Ok(8)))
  println(read(Err(7)))
}
"#;
    let run = compare(src, |p| assert_eq!(calls(named(p, "main")), 0));
    run.result.unwrap();
    assert_eq!(run.output, b"1\nOk(9)\n2\n1\nErr(7)\n3\n");
}

#[test]
fn direct_and_mutual_depth_with_taken_and_untaken_helper() {
    for mutual in [false, true] {
        for (depth, take, ok) in [
            (3, true, true),
            (2, true, false),
            (2, false, true),
            (1, false, false),
        ] {
            let next = if mutual { "other" } else { "down" };
            let src = format!(
                r#"
fn helper(x: Int) -> Int {{ x + 7 }}
fn down(n: Int, take: Bool) -> Int {{
  if n == 0 {{ if take {{ helper(n) }} else {{ 5 }} }} else {{ {next}(n - 1, take) }}
}}
fn other(n: Int, take: Bool) -> Int {{
  if n == 0 {{ if take {{ helper(n) }} else {{ 5 }} }} else {{ down(n - 1, take) }}
}}
fn main() effects {{ Console }} {{ defer {{ println(42) }}; println(down({}, {take})) }}
"#,
                CALL_DEPTH_LIMIT - depth
            );
            let run = compare(&src, |p| {
                let down = named(p, "down");
                assert_eq!(calls(down), usize::from(mutual));
                if mutual {
                    assert_eq!(calls(named(p, "other")), 1);
                }
            });
            assert_eq!(run.result.is_ok(), ok);
            if !ok {
                let d = run.result.unwrap_err();
                assert_eq!(d.code, "SHK-R005");
                if take {
                    assert_eq!(d.backtrace.unwrap().frames[0].function, "helper");
                }
                assert_eq!(run.output, b"42\n");
            }
        }
    }
}

#[test]
fn callback_and_aggregate_returns_need_no_heap_or_callee_frames() {
    let src = r#"
struct P { a: Int, b: Int }
fn pair(x: Int) -> P { P { a: x, b: x + 1 } }
fn tuple(x: Int) -> (Int, Int) { (x, x * 2) }
fn maybe(x: Int) -> Option[Int] { Some(x) }
fn result_of(x: Int) -> Result[Int, Int] { Ok(x) }
fn apply(x: Int, f: fn(Int) -> Int) -> Int { f(x) }
fn twice(x: Int) -> Int { x * 2 }
fn work(x: Int) -> Int {
  let p = pair(x)
  let t = tuple(p.a + p.b)
  let a = match maybe(t.1) { Some(v) => v, None => 0 }
  let b = match result_of(a) { Ok(v) => v, Err(_) => 0 }
  apply(b, fn(v: Int) { v + x }) + apply(x, twice)
}
fn main() effects { Console } { println(work(3)) }
"#;
    let run = compare(src, |p| {
        let work = named(p, "work");
        assert_eq!(calls(work), 0);
        for i in work.blocks.iter().flat_map(|b| &b.instructions) {
            assert!(
                !matches!(
                    i.op,
                    Op::Closure(..) | Op::Environment(..) | Op::Record(_) | Op::Variant(..)
                ),
                "{:?}",
                i.op
            );
        }
    });
    run.result.unwrap();
    assert_eq!(run.output, b"23\n");
    assert_eq!(run.counts.alloc_count, 0);
    assert_eq!(run.counts.frame_count, 1);
}

#[test]
fn matching_only_an_option_tag_keeps_the_payload_borrowed() {
    let src = r#"
fn seen(x: Option[String]) -> Bool { match x { Some(_) => true, None => false } }
fn main() effects { Console } {
  let xs: Array[Option[String]] = [Some("n" + (1).to_string()), None]
  let mut count = 0
  for i in 0..<READS { if seen(xs[i % 2]) { count += 1 } }
  println(count)
}
"#;
    // Subtract a single pair of reads so the fixed cost of packing the
    // array cannot mask a second retain of the unused Some payload.
    let pair = compare(&src.replace("READS", "2"), |_| {});
    pair.result.unwrap();
    assert_eq!(pair.output, b"1\n");
    assert!(pair.counts.retain_count <= 3);
    let run = compare(&src.replace("READS", "128"), |_| {});
    run.result.unwrap();
    assert_eq!(run.output, b"64\n");
    assert!(
        run.counts.retain_count <= pair.counts.retain_count + 63,
        "retains for 1 and 64 pairs: {} and {}",
        pair.counts.retain_count,
        run.counts.retain_count
    );
}

#[test]
fn specialized_leaves_still_check_each_logical_entry() {
    // The caller is deliberately too large to inline into the recursion.
    // Its 48 calls have a constant guard and a runtime-varying operand.
    let body = "  x = select_word(x, 1)\n".repeat(48);
    for (frames, ok) in [(4, true), (3, false)] {
        let src = format!(
            r#"
fn select_word(x: Int, k: Int) -> Int {{
  if k == 1 {{ return x ^ 17 }} else {{ return x + k }}
}}
fn mix(seed: Int) -> Int {{
  let mut x = seed
{body}
  x
}}
fn down(n: Int) -> Int {{
  if n == 0 {{ mix(n) }} else {{ down(n - 1) }}
}}
fn main() effects {{ Console }} {{ println(down({})) }}
"#,
            CALL_DEPTH_LIMIT - frames
        );
        let run = compare(&src, |p| {
            let mix = named(p, "mix");
            assert_eq!(calls(mix), 0);
            assert_eq!(
                mix.blocks
                    .iter()
                    .flat_map(|b| &b.instructions)
                    .filter(|i| matches!(i.op, Op::NativeCallCheck(_)))
                    .count(),
                48
            );
        });
        if ok {
            run.result.unwrap();
            assert_eq!(run.output, b"0\n");
        } else {
            let d = run.result.unwrap_err();
            assert_eq!(d.code, "SHK-R005");
            assert_eq!(d.backtrace.unwrap().frames[0].function, "select_word");
        }
    }
}

#[test]
fn specialized_rotations_leave_module_budget_for_later_callers() {
    use ir::{
        IrTy::{Bool, Int},
        Literal,
        core::{Compare, Edge, Exit},
        intrinsic::Intrinsic::{IntBitAnd, IntBitOr, IntShl, IntShr},
    };

    let mut src = "fn rotate(x: Int, k: Int) -> Int { x }\n".to_owned();
    let rotations = "  x = rotate(x, 7)\n".repeat(50);
    // Four callers would exhaust MODULE at the original price. Keep adding
    // callers after the unrelated one to exercise the module cap as well.
    for n in 0..30 {
        if n == 4 {
            src.push_str("fn inc(x: Int) -> Int { x + 1 }\nfn later(mut x: Int) -> Int {\n");
            src.push_str(&"  x = inc(x)\n".repeat(12));
            src.push_str("  x\n}\n");
        }
        src.push_str(&format!(
            "fn mix{n}(mut x: Int) -> Int {{\n{rotations}  x\n}}\n"
        ));
    }
    let ast = parse(&src).unwrap();
    let checked = check(&ast).unwrap();
    let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();

    // Use the shipped frontend's guarded shift shape. The Rust frontend
    // lowers shifts to prelude calls, which are deliberately never inlined.
    let mut f = Function::new(named(&p, "rotate").signature.clone());
    let s = f.signature.item.span;
    let entry = f.block(s, [(s, Int), (s, Int)]);
    let (x, k) = (f.param(entry, 0), f.param(entry, 1));
    let mask = f.emit(entry, s, Int, Op::Literal(Literal::Int(4294967295)));
    let word = f.emit(entry, s, Int, Op::Intrinsic(IntBitAnd, vec![x, mask]));
    let width = f.emit(entry, s, Int, Op::Literal(Literal::Int(32)));
    let j = f.emit(entry, s, Int, Op::CheckedSub(width, k));
    let mut block = entry;
    for count in [k, j] {
        let next = f.block(s, []);
        let trap = f.block(s, []);
        let high = f.emit(block, s, Int, Op::Literal(Literal::Int(-64)));
        let bits = f.emit(block, s, Int, Op::Intrinsic(IntBitAnd, vec![count, high]));
        let zero = f.emit(block, s, Int, Op::Literal(Literal::Int(0)));
        let valid = f.emit(block, s, Bool, Op::Compare(Compare::Eq, bits, zero));
        let edge = |target| Edge {
            target,
            args: vec![],
        };
        f.finish(
            block,
            s,
            Exit::Branch {
                condition: valid,
                then_: edge(next),
                else_: edge(trap),
            },
        );
        f.finish(
            trap,
            s,
            Exit::Trap {
                code: "SHK-R001".into(),
                message: "invalid shift".into(),
            },
        );
        block = next;
    }
    let l = f.emit(block, s, Int, Op::Intrinsic(IntShl, vec![word, k]));
    let r = f.emit(block, s, Int, Op::Intrinsic(IntShr, vec![word, j]));
    let joined = f.emit(block, s, Int, Op::Intrinsic(IntBitOr, vec![l, r]));
    let result = f.emit(block, s, Int, Op::Intrinsic(IntBitAnd, vec![joined, mask]));
    f.finish(block, s, Exit::Return(result));
    *p.functions
        .iter_mut()
        .find(|f| f.signature.item.name == "rotate")
        .unwrap() = f;

    verify_aot(&mut p, &OptConfig::all()).unwrap();
    assert_eq!(calls(named(&p, "later")), 0);
    for n in 0..4 {
        assert_eq!(calls(named(&p, &format!("mix{n}"))), 0);
    }
    assert_eq!(calls(named(&p, "mix29")), 50);
}

#[test]
fn diamonds_have_bounded_growth() {
    let mut src = "fn f0(x: Int) -> Int { x + 1 }\n".to_owned();
    for i in 1..=120 {
        src.push_str(&format!(
            "fn f{i}(x: Int) -> Int {{ f{0}(x) + f{0}(x) }}\n",
            i - 1
        ));
    }
    let ast = parse(&src).unwrap();
    let checked = check(&ast).unwrap();
    let mut p = ir::lower_checked_to_core(&checked).unwrap();
    let size = |f: &Function| {
        f.blocks
            .iter()
            .map(|b| 1 + b.params.len() + b.instructions.len())
            .sum::<usize>()
    };
    let before: Vec<_> = p.functions.iter().map(size).collect();
    verify_aot(&mut p, &OptConfig::none().enable(OptPass::Inline)).unwrap();
    let mut total = 0;
    for (f, n) in p.functions.iter().zip(before) {
        let growth = size(f) - n;
        assert!(growth <= 320);
        total += growth;
    }
    assert!((1..=8192).contains(&total));
    assert_eq!(calls(named(&p, "f1")), 0);
}

#[test]
fn helper_index_is_covered_by_the_callers_loop_bound() {
    let src = r#"
fn read(xs: Array[Int], i: Int) -> Int { xs[i] }
fn sum(xs: Array[Int]) -> Int {
  let mut i = 0
  let mut s = 0
  while i < xs.len() {
    s += read(xs, i)
    i += 1
  }
  s
}
fn main() effects { Console } { println(sum([2, 3, 4])) }
"#;
    let run = compare(src, |p| {
        let sum = named(p, "sum");
        assert_eq!(calls(sum), 0);
        assert_eq!(ir::opt::bounds::proven_in_bounds(sum).len(), 1);
        assert_eq!(ir::opt::bounds::proven_increments(sum).len(), 1);
    });
    run.result.unwrap();
    assert_eq!(run.output, b"9\n");
}

#[test]
fn failing_callback_during_cleanup_preserves_the_first_diagnostic() {
    let src = r#"
fn apply(f: fn(Int) -> Int) -> Int { f(0) }
fn main() effects { Console } {
  let a = [17, 18]
  defer { println(a) }
  errdefer { println(apply(fn(x: Int) { a[x] / x })) }
  assert false
}
"#;
    let run = compare(src, |p| assert_eq!(calls(named(p, "main")), 0));
    assert_eq!(run.output, b"[17, 18]\n");
    assert_eq!(
        run.result.unwrap_err().span.start,
        src.find("false").unwrap()
    );
}

#[test]
fn mixed_tags_and_carried_records_pass_only_the_selected_payload() {
    let run = compare(
        r#"
struct Sample { v: Int }
fn step(x: Int) -> Option[Int] {
  if x % 3 == 0 { None } else { Some(x + 1) }
}
fn main() effects { Console } {
  let mut s = Sample { v: 1 }
  let mut sum = 0
  for i in 0..<12 {
    if let Some(x) = step(i) { s = Sample { v: s.v + x } }
    sum += s.v
  }
  println(sum)
}
"#,
        |p| {
            let main = named(p, "main");
            assert_eq!(calls(main), 0);
            for b in &main.blocks {
                assert!(!matches!(
                    b.terminator.as_ref().unwrap().kind,
                    ir::core::Exit::Switch { .. }
                ));
                assert!(
                    !b.instructions
                        .iter()
                        .any(|i| matches!(i.op, Op::Record(_) | Op::Field(..) | Op::Variant(..)))
                );
            }
        },
    );
    run.result.unwrap();
    assert_eq!(run.counts.alloc_count, 0);
}

#[test]
fn heap_payloads_survive_mixed_joins_and_error_cleanup() {
    let run = compare(
        r#"
fn choose(n: Int) -> Result[String, String] {
  if n == 2 { Err("bad" + "!") } else { Ok("hi" + "!") }
}
fn read(n: Int) -> Result[String, String] effects { Console } {
  errdefer { println(9) }
  let s = choose(n)?
  Ok(s + s)
}
fn main() effects { Console } {
  for i in 0..<3 { println(read(i)) }
}
"#,
        |p| {
            // The ? operator can take the selected payload straight from
            // choose, including the error passed through errdefer.
            let read = named(p, "read");
            assert_eq!(calls(read), 0);
            assert!(read.blocks.iter().all(|b| !matches!(
                b.terminator.as_ref().unwrap().kind,
                ir::core::Exit::Switch { .. }
            )));
        },
    );
    run.result.unwrap();
    assert_eq!(
        run.output,
        b"Ok(\"hi!hi!\")\nOk(\"hi!hi!\")\n9\nErr(\"bad!\")\n"
    );
}
