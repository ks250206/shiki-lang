//! ADR 0422. Execute precisely the verified AOT graph in the native JIT.
#![cfg(not(target_family = "wasm"))]
use serde_json::Value;
use shiki_interpreter::{
    CALL_DEPTH_LIMIT, check,
    ir::{
        self,
        core::{Function, Op},
        opt::{OptConfig, OptPass, refusal, verify_aot, verify_aot_counted},
    },
    native_abi,
    native_codegen::{self, jit},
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
        assert_eq!(calls(work), 0, "{}", ir::dump_core(p));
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
fn runtime_word_mask_preserves_depth_inside_a_non_leaf() {
    for (frames, ok) in [(4, true), (3, false)] {
        let src = format!(
            r#"
fn mask(x: Int) -> Int {{ x & 0xFFFFFFFF }}
fn wrapper(x: Int) -> Int {{ mask(x) }}
fn down(n: Int) -> Int {{
  if n == 0 {{ wrapper(n) }} else {{ down(n - 1) }}
}}
fn main() effects {{ Console }} {{ println(down({})) }}
"#,
            CALL_DEPTH_LIMIT - frames
        );
        let run = compare(&src, |p| {
            let down = named(p, "down");
            assert_eq!(calls(down), 0);
            assert!(down.blocks.iter().flat_map(|b| &b.instructions).any(|i| {
                matches!(i.op, Op::NativeCallCheck(_))
                    && i.result.span.start == src.find("mask(x)").unwrap()
            }));
        });
        if ok {
            run.result.unwrap();
            assert_eq!(run.output, b"0\n");
        } else {
            let d = run.result.unwrap_err();
            assert_eq!(d.code, "SHK-R005");
            let trace = d.backtrace.unwrap();
            assert_eq!(trace.frames[0].function, "mask");
            assert_eq!(trace.frames[1].function, "wrapper");
        }
    }
}

#[test]
fn trapping_word_helper_keeps_its_frame_and_division_span() {
    let src = r#"
fn divide(x: Int) -> Int { 100 / x }
fn wrapper(x: Int) -> Int { divide(x) }
fn main() effects { Console } { println(wrapper(0)) }
"#;
    let run = compare(src, |p| assert_eq!(calls(named(p, "main")), 0));
    let d = run.result.unwrap_err();
    assert_eq!(d.code, "SHK-R002");
    assert_eq!(d.span.start, src.find("100 / x").unwrap());
    let trace = d.backtrace.unwrap();
    assert_eq!(trace.frames[0].function, "divide");
    assert_eq!(trace.frames[1].function, "wrapper");
}

/// A leaf that `specialize` turns into one `NativeCallCheck` per call.
const LEAF: &str = r#"
fn leaf(x: Int, k: Int) -> Int {
  if k == 1 { return x ^ 17 } else { return x + k }
}
fn opaque(n: Int) -> Int { if n <= 0 { 1 } else { opaque(n - 1) } }
"#;

/// (own, shared) entry tests emitted for `main` programs over [`LEAF`].
fn entry_tests(src: &str, rename: &[(&str, &str)]) -> (usize, usize) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    verify_aot(&mut p, &OptConfig::all()).unwrap();
    for (from, to) in rename {
        let f = p.functions.iter_mut();
        let mut found = f.filter(|f| f.signature.item.name == *from);
        found.next().unwrap().signature.item.name = (*to).to_owned();
    }
    let checks = p
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
        .filter(|i| matches!(i.op, Op::NativeCallCheck(_)))
        .count();
    let v = ir::verify(&p).unwrap();
    let (own, shared) = jit::compile_verified(&v).unwrap().call_checks();
    // Sharing never removes a check from Core, nor its slow path.
    assert_eq!(own + shared, checks);
    (own, shared)
}

#[test]
fn an_entry_test_is_shared_in_a_straight_line_region_or_by_a_loop() {
    let leaf = "x = leaf(x, 1)\n";
    for (name, body, want) in [
        ("first", leaf.to_owned(), (1, 0)),
        ("straight", leaf.repeat(6), (1, 5)),
        (
            "checked arithmetic",
            format!("{leaf} x = x * 3 + 1\n {leaf} x = x / 2\n {leaf}"),
            (1, 2),
        ),
        (
            "call",
            format!("{leaf}{leaf} x += opaque(x)\n {leaf}"),
            (2, 1),
        ),
        (
            "perform",
            format!("{leaf} println(x)\n {leaf}{leaf}"),
            (2, 1),
        ),
        (
            "allocation",
            format!("{leaf} let xs = [x, 2]\n {leaf} x += xs[1]"),
            (2, 0),
        ),
        (
            "join",
            format!("{leaf}{leaf} if x > n {{ {leaf} }} else {{ {leaf}{leaf} }}\n {leaf}{leaf}"),
            (4, 3),
        ),
        // One test at the entry of the function, for all of its checks.
        (
            "back edge",
            format!("{leaf} while x < n {{ {leaf}{leaf} x += 40 }}\n {leaf}{leaf}"),
            (0, 5),
        ),
    ] {
        let src = format!(
            "{LEAF}fn main() effects {{ Console }} {{\n\
             let n = opaque(3)\n let mut x = n\n {body}\n println(x) }}"
        );
        compare(&src, |_| {}).result.unwrap();
        assert_eq!(entry_tests(&src, &[]), want, "{name}");
    }
}

#[path = "support/loop_depth.rs"]
mod loop_depth;

/// The loops of these programs have a copy without depth checks, in functions
/// with and without a frame. `loops_without_depth_checks_still_stop_at_the_limit`
/// of the CLI runs them. A JIT publishes no limit, so that it always takes the
/// original loop.
#[test]
fn loop_copies_leave_out_every_depth_check() {
    for name in loop_depth::LOOPS {
        for missing in 0..4 {
            let depth = CALL_DEPTH_LIMIT - loop_depth::LEVELS + missing;
            let run = compare(&loop_depth::program(name, depth), |_| {});
            assert_eq!(run.result.is_err(), missing > 0, "{name}");
        }
    }
    // Every program has all of the loops.
    let src = loop_depth::program("framed", 1);
    let ast = parse(&src).unwrap();
    let checked = check(&ast).unwrap();
    let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let v = verify_aot(&mut p, &OptConfig::all()).unwrap();
    let count = |f: &Function| {
        let ops = f.blocks.iter().flat_map(|b| &b.instructions);
        ops.filter(|i| matches!(i.op, Op::NativeCallCheck(_)))
            .count()
    };
    let counts = loop_depth::LOOPS.map(|name| count(named(v.program(), name)));
    assert_eq!(counts, [4, 3, 3, 3, 3]);
    let jit = jit::compile_verified(&v).unwrap();
    assert_eq!(jit.hoisted_checks(), counts.iter().sum::<usize>());
}

#[path = "support/decoder.rs"]
mod decoder;

/// Like above, for a loop that converts and pushes characters (#1262).
/// `decoders_agree_in_objects` of the CLI runs the copy.
#[test]
fn loop_copies_decode_characters() {
    use ir::intrinsic::Intrinsic::CharFrom;
    let mut p = decoder::core();
    let v = verify_aot(&mut p, &OptConfig::all()).unwrap();
    let decode = named(v.program(), "decode");
    let ops = decode.blocks.iter().flat_map(|b| &b.instructions);
    let count = |is: fn(&Op) -> bool| ops.clone().filter(|i| is(&i.op)).count();
    let found = [
        count(|op| matches!(op, Op::NativeCallCheck(_))),
        count(|op| matches!(op, Op::Push(..))),
        count(|op| matches!(op, Op::Intrinsic(CharFrom, _))),
    ];
    assert_eq!(found, [1, 1, 1]);
    let code = jit::compile_verified(&v).unwrap();
    // The one copy of the loop also keeps the buffer of `codes` (#1264).
    assert_eq!((code.hoisted_checks(), code.invariant_copies()), (1, 1));
    let run = jit_run(&v, None);
    assert_eq!(String::from_utf8(run.output).unwrap(), decoder::OUTPUT);
    let trap = run.result.unwrap_err();
    assert_eq!(trap.code, decoder::CODE);
    let frames = trap.backtrace.unwrap().frames;
    let names: Vec<_> = frames.iter().map(|f| &*f.function).collect();
    assert_eq!(names, decoder::FRAMES);
    let c = &run.counts;
    assert_eq!(c.alloc_count, c.free_count);
    assert_eq!(c.alloc_count + c.retain_count, c.release_count);
}

/// The entry of an `std.ffi` helper is no cancellation point in a task build
/// (ADR 0375), so its test says nothing about the check of another callee.
#[test]
fn an_ffi_entry_test_never_covers_another_callee() {
    let f = "x = c_leaf(x, 1)\n";
    let g = "x = leaf(x, 1)\n";
    let c_leaf = LEAF.replace("leaf", "c_leaf").replace("opaque", "unused");
    for (body, plain, ffi) in [
        (format!("{f}{g}"), (1, 1), (2, 0)),
        (format!("{g}{f}"), (1, 1), (1, 1)),
        (format!("{f}{f}"), (1, 1), (1, 1)),
        // The test of `leaf` replaces that of the helper from there on.
        (format!("{f}{g}{f}{g}"), (1, 3), (2, 2)),
        (format!("{g}{f}{g}"), (1, 2), (1, 2)),
    ] {
        let src = format!(
            "{LEAF}{c_leaf}fn main() effects {{ Console }} {{\n\
             let mut x = opaque(3)\n {body} println(x) }}"
        );
        assert_eq!(entry_tests(&src, &[]), plain, "{body}");
        assert_eq!(
            entry_tests(&src, &[("c_leaf", "std.ffi.c_leaf")]),
            ffi,
            "{body}"
        );
    }
}

/// The JIT reads the deadline on every 1024th function entry. Each check in a
/// shared region has to count as an entry, although a region tests only once.
#[test]
fn every_shared_check_stays_an_observation_point() {
    const CALLS: usize = 48;
    let body = "  x = leaf(x, 1)\n".repeat(CALLS);
    let calls = "  x = mix(x)\n  println(x)\n".repeat(30);
    let src = format!(
        "{LEAF}fn mix(seed: Int) -> Int {{\n  let mut x = seed\n{body}  x\n}}\n\
         fn main() effects {{ Console }} {{\n  let mut x = 1\n{calls}}}\n"
    );
    assert_eq!(entry_tests(&src, &[]), (1, CALLS - 1));
    let ast = parse(&src).unwrap();
    let checked = check(&ast).unwrap();
    let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let v = verify_aot(&mut p, &OptConfig::all()).unwrap();
    let run = jit_run(&v, Some(jit::Deadline::after(0)));
    assert_eq!(run.result.unwrap_err().code, "SHK-R009");
    // `main`, then `mix` and its calls, over and over.
    let finished = (1024 - 1 - 1) / (CALLS + 1);
    assert_eq!(run.output, b"1\n".repeat(finished));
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

fn lowered(src: &str, rename: impl Fn(&str) -> Option<String>) -> ir::Program<Function> {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    for f in &mut p.functions {
        if let Some(name) = rename(&f.signature.item.name) {
            f.signature.item.name = name;
        }
    }
    p
}

fn renamed(src: &str, rename: impl Fn(&str) -> Option<String>) -> ir::Program<Function> {
    let mut p = lowered(src, rename);
    verify_aot(&mut p, &OptConfig::all()).unwrap();
    p
}

/// ADR 0471: a name keeps its calls only if the code generator reads it. The
/// prelude keeps them all, except for the small functions of ADR 0480 and 0482.
#[test]
fn standard_library_functions_expand_unless_their_name_selects_a_lowering() {
    let src = "fn checked(x: Int) -> Result[Int, String] {
  if x < 0 { Err(\"negative\") } else { Ok(x) }
}
fn total(n: Int) -> Result[Int, String] {
  let mut sum = 0
  for i in 0..<n { sum += checked(i)? }
  Ok(sum)
}
fn main() effects { Console } { println(total(4)) }
";
    for (name, kept) in [
        ("std.numpy::checked", 0),
        ("std.bench::black_box", 1),
        ("std.ffi::checked", 1),
        ("<prelude>::array_map", 1),
        ("<prelude>::other", 1),
        ("<prelude>::checked", 0), // One of the small functions of ADR 0480.
    ] {
        let p = renamed(src, |f| match f {
            "checked" => Some(name.into()),
            "total" => Some("std.numpy::total".into()),
            _ => None,
        });
        assert_eq!(calls(named(&p, "std.numpy::total")), kept, "{name}");
    }
}

/// Every program that imports a module carries its code.
#[test]
fn standard_library_functions_expand_only_in_loops() {
    let src = "fn step(x: Int) -> Int { if x > 9 { x - 9 } else { x + 1 } }
fn once(x: Int) -> Int { step(x) }
fn often(mut x: Int) -> Int {
  for _ in 0..<4 { x = step(x) }
  step(x)
}
";
    for (module, once, often) in [("std.numpy::", 1, 1), ("", 0, 0)] {
        let p = renamed(src, |f| Some(format!("{module}{f}")));
        assert_eq!(calls(named(&p, &format!("{module}once"))), once);
        assert_eq!(calls(named(&p, &format!("{module}often"))), often);
    }
}

#[test]
fn the_standard_library_leaves_the_budget_of_the_program_alone() {
    let mut src = cold_callers(0);
    for n in 0..60 {
        let body = "    x = inc(x)\n".repeat(40);
        src.push_str(&format!(
            "fn mix{n}(mut x: Int) -> Int {{\n  for _ in 0..<2 {{\n{body}  }}\n  x\n}}\n"
        ));
    }
    src.push_str("fn later(mut x: Int) -> Int {\n  x = inc(x)\n  inc(x)\n}\n");
    let later = |library: bool| {
        let p = renamed(&src, |f| {
            (library && f.starts_with("mix")).then(|| format!("std.numpy::{f}"))
        });
        calls(named(&p, "later"))
    };
    assert_eq!((later(false), later(true)), (2, 0));
}

/// Issue #1140: the prelude's scalar functions and tag matches leave neither
/// a call nor an aggregate in the loop of their caller. The seed frontend has
/// no builtin methods, so the test gives its own copies the names.
#[test]
fn small_prelude_matches_expand_without_aggregates() {
    let src = "enum Wg { WgOk(Int), WgFail(String) }
fn overflowed() -> Wg { WgFail(\"SHK-R001 integer overflow\") }
fn int_checked_neg(n: Int) -> Option[Int] { if n == Int.MIN { None } else { Some(0 - n) } }
fn int_checked_abs(n: Int) -> Option[Int] { if n < 0 { int_checked_neg(n) } else { Some(n) } }
fn checked(o: Option[Int]) -> Wg { match o { Some(n) => WgOk(n), None => overflowed() } }
fn int_abs_checked(n: Int) -> Wg { checked(int_checked_abs(n)) }
fn int_min(a: Int, b: Int) -> Int { if b < a { b } else { a } }
fn option_map(o: Option[Int], f: fn(Int) -> Int) -> Option[Int] { match o { Some(x) => Some(f(x)), None => None } }
fn option_unwrap_or(o: Option[Int], d: Int) -> Int { match o { Some(x) => x, None => d } }
fn abs(n: Int) -> Int { match int_abs_checked(n) { WgOk(x) => x, WgFail(_) => { assert false; 0 } } }
fn work(n: Int, low: Int) -> Int {
  let mut s = 0
  for i in 0..<n { s += int_min(abs(i * low), 5) }
  s
}
fn maps(n: Int) -> Int {
  let mut s = 0
  for i in 0..<n {
    let o = if i > 1 { Some(i) } else { None }
    s += option_unwrap_or(option_map(o, fn(x: Int) { x * 2 }), 1)
  }
  s
}
fn main() effects { Console } { println(work(4, -2) + maps(4)); println(work(2, Int.MIN)) }
";
    let p = renamed(src, |f| {
        ["int_", "option_", "checked", "overflowed"]
            .iter()
            .any(|prefix| f.starts_with(prefix))
            .then(|| format!("<prelude>::{f}"))
    });
    for (name, boxed) in [("work", 0), ("maps", 2)] {
        let f = named(&p, name);
        assert_eq!(calls(f), 0, "{}", ir::dump_core(&p));
        let aggregates = f
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .filter(|i| matches!(i.op, Op::Variant(..) | Op::Record(_) | Op::Closure(..)))
            .count();
        // The caller joins its own two tags before the first match.
        assert_eq!(aggregates, boxed, "{}", ir::dump_core(&p));
    }
    // The names never change a result, or where the overflow is reported.
    let run = compare(src, |_| {});
    assert_eq!(run.output, b"23\n");
    assert_eq!(run.result.unwrap_err().code, "SHK-R003");
    // Kernels and probes that the emitter finds by name keep their calls.
    let p = renamed(
        "fn array_len(n: Int) -> Int { n } fn f(n: Int) -> Int { array_len(n) }",
        |f| (f == "array_len").then(|| "<prelude>::array_len".into()),
    );
    assert_eq!(calls(named(&p, "f")), 1);
}

/// The same program twice, so that each use also checks for determinism.
fn expanded(src: &str) -> ir::Program<Function> {
    let build = || renamed(src, |_| None);
    let p = build();
    assert_eq!(ir::dump_core(&p), ir::dump_core(&build()));
    p
}

/// The source ranges of the calls that are left.
fn call_spans(f: &Function) -> Vec<std::ops::Range<usize>> {
    f.blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| matches!(i.op, Op::Call { .. }))
        .map(|i| i.result.span.start..i.result.span.end)
        .collect()
}

/// The only place of a call in the source.
fn only(src: &str, call: &str) -> std::ops::Range<usize> {
    let mut places = src.match_indices(call);
    let (at, _) = places.next().unwrap();
    assert_eq!(places.next(), None);
    at..at + call.len()
}

/// Functions that call `inc` 30 times outside of any loop. 40 of them ask for
/// more than the module budget.
fn cold_callers(count: usize) -> String {
    let body = "  x = inc(x)\n".repeat(30);
    let mut src = "fn inc(x: Int) -> Int { if x > 9 { x - 9 } else { x + 1 } }\n".to_owned();
    for n in 0..count {
        src.push_str(&format!(
            "fn cold{n}(mut x: Int) -> Int {{\n{body}  x\n}}\n"
        ));
    }
    src
}

/// Issue #1240: the order of the functions does not decide which calls expand.
#[test]
fn calls_in_loops_take_the_module_budget_before_cold_calls() {
    let hot = "fn hot(n: Int) -> Int {
  let mut s = 0
  for i in 0..<n { s += inc(i) }
  inc(s)
}
";
    let src = format!("{}{hot}", cold_callers(60));
    let p = expanded(&src);
    // The loop expands its call. The call behind it yields like other cold ones.
    assert_eq!(call_spans(named(&p, "hot")), [only(&src, "inc(s)")]);
    let left: Vec<_> = (0..60)
        .map(|n| calls(named(&p, &format!("cold{n}"))))
        .collect();
    // Among equals, callers keep their order.
    assert!(left[0] < 30 && left[59] == 30, "{left:?}");
    assert!(left.is_sorted(), "{left:?}");

    // Without pressure, everything expands.
    let p = expanded(&format!("{}{hot}", cold_callers(1)));
    assert_eq!(calls(named(&p, "hot")), 0);
}

/// Loops with one call each ask for more than the module budget. The deeper
/// calls expand, although their functions come last.
#[test]
fn deeper_loops_take_the_module_budget_first() {
    let mut src = cold_callers(0);
    let body = "    x = inc(x)\n".repeat(30);
    for n in 0..60 {
        src.push_str(&format!(
            "fn outer{n}(mut x: Int) -> Int {{\n  for _ in 0..<2 {{\n{body}  }}\n  x\n}}\n"
        ));
    }
    src.push_str(
        "fn inner(n: Int) -> Int {
  let mut s = 0
  for i in 0..<n {
    s = inc(s)
    for j in 0..<n { s += inc(j) }
  }
  s
}
",
    );
    let p = expanded(&src);
    // The call in the outer loop of this function yields.
    assert_eq!(call_spans(named(&p, "inner")), [only(&src, "inc(s)")]);
    assert!(calls(named(&p, "outer0")) < 30);
    assert_eq!(calls(named(&p, "outer59")), 30);
}

/// The budget of one caller has the same order. Each cold call has a block of
/// its own here, and all of these blocks precede the loops.
#[test]
fn calls_in_loops_take_the_budget_of_their_caller_first() {
    let body = "  if x > 5 { x = inc(x) }\n".repeat(60);
    let src = format!(
        "{}fn mixed(mut x: Int) -> Int {{
{body}  for i in 0..<9 {{ for j in 0..<9 {{ x += inc(j) }} }}
  x
}}
",
        cold_callers(0)
    );
    let p = expanded(&src);
    let left = call_spans(named(&p, "mixed"));
    assert!((1..60).contains(&left.len()), "{left:?}");
    assert!(!left.contains(&only(&src, "inc(j)")), "{left:?}");
}

/// A copy brings its own calls into the loop, and they have the same priority.
/// The helper itself can keep them.
#[test]
fn loops_also_expand_the_calls_of_their_helpers() {
    let src = format!(
        "{}fn twice(x: Int) -> Int {{ inc(inc(x)) }}
fn hot(n: Int) -> Int {{
  let mut s = 0
  for i in 0..<n {{ s += twice(i) }}
  s
}}
",
        cold_callers(60)
    );
    let p = expanded(&src);
    assert_eq!(calls(named(&p, "hot")), 0);
}

/// A leaf on words debits its caller only for its work, but the module for the
/// whole copy. Five such callers used to spend the budget of all later loops.
#[test]
fn one_caller_cannot_take_the_budget_of_other_loops() {
    let mut src = cold_callers(0);
    src.push_str("fn mix(x: Int) -> Int { ((((x & 4095) | 1) & 1023) | 2) ^ 5 & 511 }\n");
    let body = "    x = mix(x)\n".repeat(60);
    for n in 0..5 {
        src.push_str(&format!(
            "fn giant{n}(mut x: Int) -> Int {{\n  for _ in 0..<2 {{\n{body}  }}\n  x\n}}\n"
        ));
    }
    for n in 0..8 {
        src.push_str(&format!(
            "fn small{n}(mut x: Int) -> Int {{\n  for _ in 0..<2 {{ x = inc(x) }}\n  x\n}}\n"
        ));
    }
    let p = expanded(&src);
    for n in 0..5 {
        let left = calls(named(&p, &format!("giant{n}")));
        assert!((8..60).contains(&left), "{left}");
    }
    for n in 0..8 {
        assert_eq!(calls(named(&p, &format!("small{n}"))), 0);
    }
}

/// The order of expansion changes neither a trap nor its backtrace, and the
/// object of a program is always the same.
#[test]
fn traps_keep_their_backtrace_when_loops_expand_first() {
    let src = format!(
        "{}fn share(x: Int) -> Int {{ 100 / (3 - x) }}
fn twice(x: Int) -> Int {{ share(x) + share(x + 1) }}
fn hot(n: Int) -> Int effects {{ Console }} {{
  defer {{ println(7) }}
  let mut s = 0
  for i in 0..<n {{
    for j in 0..<i {{ s += inc(j) }}
    s += twice(i)
  }}
  s
}}
fn main() effects {{ Console }} {{
  println(cold0(1) + cold59(2))
  println(hot(2))
  println(hot(4))
}}
",
        cold_callers(60)
    );
    let run = compare(&src, |p| assert_eq!(calls(named(p, "hot")), 0));
    let error = run.result.unwrap_err();
    assert_eq!(error.code, "SHK-R002");
    assert_eq!(
        error.span.start,
        src.find("100 / (3 - x)").unwrap(),
        "{error:?}"
    );
    let object = || {
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap();
        let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
        let verified = verify_aot(&mut p, &OptConfig::all()).unwrap();
        native_codegen::verified_object(&verified, |_, _| Ok(vec![0])).unwrap()
    };
    assert!(object() == object());
}

/// The report of a build, and the optimized program.
fn reported(src: &str, rename: impl Fn(&str) -> Option<String>) -> (Value, ir::Program<Function>) {
    let mut p = lowered(&format!("{src}fn main() {{}}\n"), rename);
    let (_, text) = refusal::capture(|| {
        let verified = verify_aot(&mut p, &OptConfig::all()).unwrap();
        native_codegen::verified_object(&verified, |_, _| Ok(vec![0])).unwrap()
    });
    (serde_json::from_str(&text).unwrap(), p)
}

/// The calls of `caller`, or of every function, that were refused for `reason`.
fn refused(r: &Value, caller: Option<&str>, reason: &str, looped: bool) -> u64 {
    let functions = r["functions"].as_array().unwrap().iter();
    functions
        .filter(|f| f["pass"] == "inline" && caller.is_none_or(|name| f["function"] == name))
        .flat_map(|f| f["refusals"].as_array().unwrap())
        .filter(|x| x["reason"] == reason && x["loop"] == looped)
        .map(|x| x["count"].as_u64().unwrap())
        .sum()
}

/// Issue #1269: only an array that comes in as an argument has an owner that
/// the call passes on. Updates of any other array can be copied.
#[test]
fn updates_of_arrays_in_records_expand_into_hot_loops() {
    let net = "struct Row { x: F64, y: F64 }
struct Net { rows: Array[Row], n: Int }
fn write(net: Net, xs: Array[F64], i: Int) -> Net {
  let mut rows = net.rows
  let x = xs[i]
  rows[i] = Row { x, y: rows[i].y }
  rows[i] = Row { x: rows[i].x, y: x * 2.0 }
  Net { rows, n: net.n + 1 }
}
fn fill(mut ys: Array[F64], i: Int, x: F64) -> Array[F64] {
  ys[i] = x
  ys
}
fn joined(mut ys: Array[F64], i: Int, x: F64) -> Array[F64] {
  if i > 1 { ys = ys.push(x) }
  ys[i] = x
  ys
}
fn train(start: Net, xs: Array[F64], rounds: Int) -> Net {
  let mut net = start
  for r in 0..<rounds { for i in 0..<xs.len() { net = write(net, xs, i) } }
  net
}
fn other(xs: Array[F64]) -> Array[F64] {
  let mut ys = xs
  for i in 0..<xs.len() { ys = fill(ys, i, 1.0); ys = joined(ys, i, 2.0) }
  ys
}
fn total(rows: Array[Row]) -> F64 {
  let mut sum = 0.0
  for i in 0..<rows.len() { sum += rows[i].x * rows[i].y }
  sum
}
";
    let (r, p) = reported(net, |_| None);
    assert_eq!(refused(&r, Some("train"), "array-update", true), 0);
    assert_eq!(calls(named(&p, "train")), 0);
    assert_eq!(refused(&r, Some("other"), "array-update", true), 2);
    let loops = |function: &str| -> u64 {
        let all = r["functions"].as_array().unwrap().iter();
        all.filter(|f| f["function"] == function)
            .filter(|f| f["pass"] == "counted-loop" || f["pass"] == "general-loop")
            .map(|f| f["accepted"].as_u64().unwrap())
            .sum()
    };
    assert_eq!(loops("total"), 1);
    assert!(loops("train") >= 1, "{r}");
    let [spent, limit] = program_budget(&r);
    assert!(spent <= limit);
    let run = compare(
        &format!(
            "{net}fn main() effects {{ Console }} {{
  let start = Net {{ rows: [Row {{ x: 0.0, y: 0.0 }}, Row {{ x: 0.0, y: 0.0 }}], n: 0 }}
  let net = train(start, [1.5, 2.0], 3)
  println((total(net.rows), total(start.rows), net.n, other([3.0, 4.0])))
  println(train(start, [1.5, 2.0, 3.0], 1).n)
}}"
        ),
        |_| {},
    );
    assert_eq!(run.output, b"(12.5, 0, 6, [2, 2])\n");
    assert_eq!(run.result.unwrap_err().code, "SHK-R007");
}

fn program_budget(r: &Value) -> [u64; 2] {
    ["spent", "limit"].map(|k| r["budgets"]["inline-program"][k].as_u64().unwrap())
}

/// Like many benchmarks in one binary: each module has a loop over small
/// helpers, a helper with a loop of its own, and code that runs once.
fn modules(count: usize) -> String {
    let mut src = cold_callers(0);
    src.push_str(
        "struct Vector { x: F64, y: F64, z: F64 }
fn dot(a: Vector, b: Vector) -> F64 { a.x * b.x + a.y * b.y + a.z * b.z }
fn sub(a: Vector, b: Vector) -> Vector { Vector { x: a.x - b.x, y: a.y - b.y, z: a.z - b.z } }
fn array_pop(n: Int) -> Option[Int] { if n > 0 { Some(n - 1) } else { None } }
",
    );
    let once = "  x = inc(x)\n".repeat(8);
    let steps = "  y = (y * 31 + x) % 1009\n".repeat(40);
    for n in 0..count {
        src.push_str(&format!(
            "fn large{n}(x: Int) -> Int {{
  let mut y = x
{steps}  y
}}
fn nested{n}(x: Int) -> Int {{
  let mut s = x
  for j in 0..<4 {{ s += inc(j) }}
  s
}}
fn hot{n}(n: Int, a: Vector) -> F64 {{
  let mut s = 0
  let mut r = 0.0
  for i in 0..<n {{
    if let Some(x) = array_pop(i) {{ s += x }}
    s += nested{n}(i)
    r += dot(sub(a, Vector {{ x: r, y: 1.0, z: 2.0 }}), a)
  }}
  if s > 3 {{ r }} else {{ 0.0 }}
}}
fn setup{n}(mut x: Int) -> Int {{
{once}  large{n}(x)
}}
"
        ));
    }
    src
}

/// Issue #1253: the budget of a module follows the size of the program. With a
/// fixed one, a program of many modules lost the calls in its loops that each
/// of its modules expands alone.
#[test]
fn many_modules_expand_their_loops_like_one() {
    let rename = |f: &str| (f == "array_pop").then(|| "<prelude>::array_pop".into());
    let (one, _) = reported(&modules(1), rename);
    let (r, p) = reported(&modules(120), rename);
    assert!(p.functions.len() > 400);
    assert_eq!(program_budget(&one)[1], 8192);
    let [spent, limit] = program_budget(&r);
    // The loops alone need more than the budget of a small program.
    assert!(
        8192 < spent && spent <= limit && limit < 131_072,
        "{spent} of {limit}"
    );
    for reason in ["module-reserve", "module-budget"] {
        assert_eq!(refused(&r, None, reason, true), 0, "{reason}");
    }
    for n in [0, 60, 119] {
        assert_eq!(calls(named(&p, &format!("hot{n}"))), 0);
        assert_eq!(calls(named(&p, &format!("nested{n}"))), 0);
    }
}

/// Code that runs once cannot take the reserve, except for leaves whose copies
/// are about as small as their calls.
#[test]
fn only_tiny_leaves_take_the_reserve_outside_of_loops() {
    let long = "  y = (y * 31 + x) % 1009\n".repeat(4);
    let src = format!(
        "{}struct Vector {{ x: Int, y: Int, z: Int }}
fn dot(a: Vector, b: Vector) -> Int {{ a.x * b.x + a.y * b.y + a.z * b.z }}
fn next(x: Int) -> Int {{ x + 1 }}
fn mask(x: Int) -> Int {{ x & 255 }}
fn long(x: Int) -> Int {{
  let mut y = x
{long}  y
}}
fn branch(x: Int) -> Int {{ if x > 2 {{ x }} else {{ 2 }} }}
fn down(x: Int) -> Int {{ if x > 2 {{ down(x - 1) }} else {{ 2 }} }}
fn tiny(x: Int, a: Vector) -> Int {{ dot(a, a) + next(mask(x)) }}
fn longer(x: Int) -> Int {{ long(x) }}
fn branching(x: Int) -> Int {{ branch(x) }}
fn recursive(x: Int) -> Int {{ down(x) }}
",
        cold_callers(60)
    );
    let (r, p) = reported(&src, |_| None);
    assert_eq!(calls(named(&p, "tiny")), 0);
    for (caller, reason) in [
        ("longer", "module-reserve"),
        ("branching", "module-reserve"),
        ("recursive", "recursive"),
    ] {
        assert_eq!(calls(named(&p, caller)), 1, "{caller}");
        assert_eq!(refused(&r, Some(caller), reason, false), 1, "{caller}");
    }
    // The mask still checks its own depth in the frame of its caller.
    let tiny = named(&p, "tiny")
        .blocks
        .iter()
        .flat_map(|b| &b.instructions);
    let checks = tiny.filter(|i| matches!(i.op, Op::NativeCallCheck(_)));
    assert_eq!(checks.count(), 1);
    let [spent, limit] = program_budget(&r);
    assert!(spent <= limit * 7 / 8 + 40, "{spent} of {limit}");
}

/// The copies of a tiny leaf cost little, but not nothing.
#[test]
fn tiny_leaves_cannot_grow_without_bound() {
    let body = "  x = next(x)\n".repeat(100);
    let mut src = "fn next(x: Int) -> Int { x + 1 }\n".to_owned();
    for n in 0..40 {
        src.push_str(&format!("fn f{n}(mut x: Int) -> Int {{\n{body}  x\n}}\n"));
    }
    let (r, p) = reported(&src, |_| None);
    // No caller takes more than its own budget.
    for n in 0..40 {
        let left = calls(named(&p, &format!("f{n}")));
        assert!((50..100).contains(&left), "{left}");
    }
    let [spent, limit] = program_budget(&r);
    assert!(0 < spent && spent <= limit, "{spent} of {limit}");
}

/// Calls in loops spend the whole budget, and those outside of them leave the
/// reserve.
#[test]
fn only_calls_in_loops_take_the_reserve() {
    let (r, _) = reported(&cold_callers(60), |_| None);
    let [spent, limit] = program_budget(&r);
    assert!(
        (limit * 3 / 4..=limit * 7 / 8).contains(&spent),
        "{spent} of {limit}"
    );
    assert!(refused(&r, None, "module-reserve", false) > 0);
    assert_eq!(refused(&r, None, "module-budget", false), 0);

    let mut src = cold_callers(0);
    let body = "    x = inc(x)\n".repeat(30);
    for n in 0..60 {
        src.push_str(&format!(
            "fn hot{n}(mut x: Int) -> Int {{\n  for _ in 0..<2 {{\n{body}  }}\n  inc(x)\n}}\n"
        ));
    }
    let (r, _) = reported(&src, |_| None);
    let [spent, limit] = program_budget(&r);
    assert!(
        spent > limit * 7 / 8 && spent <= limit,
        "{spent} of {limit}"
    );
    // What is left does not pay for one more copy, and no reserve is involved.
    assert_eq!(refused(&r, None, "module-reserve", true), 0);
    assert!(refused(&r, None, "module-budget", true) > 0);
    // The calls behind the loops yield.
    let cold = ["module-reserve", "module-budget"].map(|reason| refused(&r, None, reason, false));
    assert!(cold.iter().sum::<u64>() > 0, "{cold:?}");
}
