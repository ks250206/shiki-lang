//! Issue #612: compare Slots loop versions with the evaluator and the
//! generic emitter. These loops deliberately don't match the SIMD sum.
#![cfg(not(target_family = "wasm"))]

#[path = "support/array_clif.rs"]
mod array_clif;
#[path = "support/array_stack.rs"]
mod array_stack;
use array_clif::stride_loads;
use shiki_interpreter::{
    check, ir,
    native_abi::NativeOptConfig,
    native_codegen::{self, jit},
};
use shiki_syntax::parse;
use std::collections::{BTreeMap, BTreeSet};

fn parity(src: &str) -> String {
    compare(src, None)
}

fn compare(src: &str, error: Option<&str>) -> String {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let expected = checked.run(&mut vec![]).err();
    let fast = jit::compile_with_config(&checked, NativeOptConfig::default()).unwrap();
    let generic = jit::compile_with_scalar_clif_loop(&checked, true).unwrap();
    for j in [&generic, &fast] {
        let actual = j.call(j.function("main").unwrap(), None).err();
        assert_eq!(
            actual.as_ref().map(|d| (d.code, d.span, &d.message)),
            expected.as_ref().map(|d| (d.code, d.span, &d.message)),
            "{src}"
        );
    }
    assert_eq!(expected.map(|d| d.code), error);
    fast.clif().to_owned()
}

const SUM: &str = r#"
fn sum(a: Slice[Int]) -> Int {
    let mut s = 0
    for i in 0..<a.len() { s = s + a[i] * 2 }
    s
}
"#;

#[test]
fn dense_and_offset_views() {
    let clif = parity(&format!(
        "{SUM}{}",
        r#"
fn main() {
    let empty: Array[Int] = []
    assert sum(empty.view(0, 0)) == 0
    let a = [Int.MAX, 7, -3, 5, Int.MAX]
    assert sum(a.view(4, 4)) == 0
    assert sum(a.view(1, 2)) == 14
    assert sum(a.view(1, 4)) == 18
}
"#
    ));
    // One generic and one specialized copy. Both increments and indexes
    // retain the same BCE facts and both multiplications can overflow.
    let sum = clif.split("\n}").next().unwrap();
    assert_eq!(sum.matches("smul_overflow").count(), 2, "{sum}");
    assert!(!sum.contains("icmp uge"));
    // The generic loop checks for a narrow lane. The function entry also
    // compares depth with the limit, outside both loop copies.
    let graph = blocks(sum);
    let checks = graph
        .iter()
        .filter(|(id, _)| reachable(&graph, id).contains(*id))
        .map(|(_, body)| body.matches("icmp ult").count())
        .sum::<usize>();
    assert_eq!(checks, 1, "{sum}");
    assert_eq!(sum.matches("sadd_overflow").count(), 2);
    check_dispatch(sum, "load.i64");
}

#[test]
fn bridge_object_versions_user_loops_and_keeps_simd_dot() {
    let ast = parse(
        r#"
fn sum(a: Array[Int]) -> Int {
    let mut s = 0
    for i in 0..<a.len() { s += a[i] }
    s
}
fn flags(a: Array[Bool]) -> Bool {
    let mut b = false
    for i in 0..<a.len() { b = b != a[i] }
    b
}
fn dot(a: Array[F64], b: Array[F64]) -> F64 {
    let mut s = 0.0
    for i in 0..<a.len() { s = s + a[i] * b[i] }
    s
}
fn main() {
    assert sum([1, 2, 3]) == 6
    assert flags([true])
    assert dot([1.0, 2.0], [3.0, 4.0]) == 11.0
}
"#,
    )
    .unwrap();
    let checked = check(&ast).unwrap();
    let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let (verified, _) =
        ir::opt::verify_aot_counted(&mut core, &ir::opt::OptConfig::default()).unwrap();
    let mut clif = String::new();
    // Same profile as emit_input for user objects, without deterministic capture.
    native_codegen::bridge_object(
        &verified,
        |_, _| Ok(vec![0; 16]),
        Some(&mut clif),
        false,
        false,
    )
    .unwrap();
    let mut funcs = clif.split("\n}");
    check_dispatch(funcs.next().unwrap(), "load.i64");
    check_dispatch(funcs.next().unwrap(), "uload8.i64");
    let dot = funcs.next().unwrap();
    assert_eq!(dot.matches("load.f64x2").count(), 2, "{dot}");
    assert_eq!(dot.matches("extractlane").count(), 2, "{dot}");
}

type Blocks<'a> = BTreeMap<&'a str, String>;

/// The text of each block. The loads of a cold block are left out, because
/// they are no work of the loop around it.
fn blocks(clif: &str) -> Blocks<'_> {
    let mut blocks = BTreeMap::new();
    let mut current = "";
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

fn edges<'a>(blocks: &'a Blocks<'_>, id: &str) -> Vec<&'a str> {
    blocks[id]
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| s.starts_with("block"))
        .collect()
}

fn reachable<'a>(blocks: &'a Blocks<'_>, start: &str) -> BTreeSet<&'a str> {
    let mut work = edges(blocks, start);
    let mut seen = BTreeSet::new();
    while let Some(id) = work.pop() {
        if seen.insert(id) {
            work.extend(edges(blocks, id));
        }
    }
    seen
}

/// The latches of all copies ask for a cancellation (ADR 0352). These loops
/// share a budget. A generic copy counts it down, and there the cold poll can
/// be bypassed, but the decrement cannot. A specialized copy compares its
/// counter with the end of a chunk, and the poll is on the way to the next one.
#[test]
fn every_copy_polls_on_its_back_edge() {
    let clif = parity(&format!(
        "{SUM}{}",
        r#"
fn rows(a: Array[Int], b: Array[Bool]) -> Int {
    let mut s = 0
    let mut j = 0
    while j < 3 {
        for i in 0..<a.len() { s += a[i] }
        for i in 0..<b.len() { s = if b[i] { s + 1 } else { s } }
        j += 1
    }
    s
}
fn main() {
    assert sum([1, 2, 3].view(1, 3)) == 10
    assert rows([1, 2, 3], [true, false]) == 21
}
"#
    ));
    // `rows`: both copies of each inner loop, then the outer one. The branch
    // on `b[i]` leaves its loop to the general promotion (#898).
    for (text, polls) in clif.split("\n}").zip([2, 5]) {
        let all = blocks(text);
        let cyclic = |blocks: &Blocks<'_>| {
            blocks
                .iter()
                .filter(|(id, _)| reachable(blocks, id).contains(**id))
                .map(|(_, code)| code.matches("call ").count())
                .collect::<Vec<_>>()
        };
        assert_eq!(cyclic(&all).iter().sum::<usize>(), polls, "{text}");
        let mut quiet = all.clone();
        for code in quiet.values_mut().filter(|c| c.contains("call ")) {
            code.clear();
        }
        assert!(!cyclic(&quiet).is_empty(), "{text}");
        assert!(text.contains("iconst.i32 64"), "{text}");
        for code in quiet
            .values_mut()
            .filter(|c| c.contains("iconst.i32 -1") && c.contains("iadd"))
        {
            code.clear();
        }
        // The ends of the chunks: at the entry of each copy, and after a poll.
        let chunks = text.matches("smin").count();
        assert!(chunks > 0 && chunks % 2 == 0, "{text}");
        for code in quiet.values_mut().filter(|c| c.contains("smin")) {
            code.clear();
        }
        let ends: Vec<_> = quiet
            .iter()
            .filter(|(id, code)| code.contains(" slt ") && reachable(&quiet, id).contains(**id))
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(ends.len(), chunks / 2, "{text}");
        for id in ends {
            quiet.get_mut(id).unwrap().clear();
        }
        assert!(cyclic(&quiet).is_empty(), "{text}");
    }
}

// Follow CLIF branch targets rather than relying on layout or block IDs.
fn check_dispatch(clif: &str, load: &str) {
    let blocks = blocks(clif);
    let edges = |id: &str| edges(&blocks, id);
    let reachable = |start: &str| reachable(&blocks, start);
    let dispatch = *blocks
        .iter()
        .find(|(_, code)| stride_loads(code) == 1 && code.contains("icmp eq"))
        .unwrap()
        .0;
    // A leaf has the buffer and the length in registers from the start.
    let [data, len] = ["+24", "+32"].map(|off| blocks[dispatch].contains(off));
    assert_eq!(data, len);
    assert!(!reachable(dispatch).contains(dispatch));
    let guard = *blocks
        .iter()
        .find(|(id, code)| code.contains(" slt ") && edges(id).first() == Some(&dispatch))
        .unwrap()
        .0;
    assert_eq!(edges(guard)[0], dispatch);
    assert!(!reachable(edges(guard)[1]).contains(dispatch));
    let fast = edges(dispatch)[0];
    let cycle = reachable(fast);
    assert!(cycle.contains(fast));
    let body = cycle
        .into_iter()
        .filter(|id| reachable(id).contains(fast))
        .map(|id| blocks[id].as_str())
        .collect::<String>();
    assert_eq!(body.matches("load").count(), 1, "{body}");
    assert!(body.contains(load), "{body}");
    assert!(!body.contains("icmp ult"));
    assert!(body.contains("call "), "backedge poll: {body}");
}

#[test]
fn typed_lanes_and_slot_fallback() {
    let clif = parity(
        r#"
fn total(a: Slice[F64]) -> F64 {
    let mut s = 0.0
    for i in 0..<a.len() { s = s + a[i] }
    s
}
fn flags(a: Array[Bool]) -> Bool {
    let mut b = false
    for i in 0..<a.len() { b = b != a[i] }
    b
}
fn last(a: Array[Char]) -> Char {
    let mut x = 'x'
    for i in 0..<a.len() { x = a[i] }
    x
}
fn single(a: Array[F32]) -> F32 {
    let mut x = 0.0.to_f32()
    for i in 0..<a.len() { x = a[i] }
    x
}
fn main() {
    assert single([1.5.to_f32(), 2.5.to_f32()]) == 2.5.to_f32()
    assert total([F64.INFINITY, F64.NEG_INFINITY].view(0, 2)).is_nan()
    assert total([42.0, 0.5, 1.5, 2.0].view(1, 4)) == 4.0
    assert total([42.0, 0.1, 0.2, 0.3].view(1, 4)) == 0.1 + 0.2 + 0.3
    assert total([42.0].view(1, 1)) == 0.0
    assert flags([true, false, false])
    assert !flags([false])
    assert last(['a', 'b', '猫']) == '猫'
}
"#,
    );
    let mut funcs = clif.split("\n}");
    let real = funcs.next().unwrap();
    assert_eq!(real.matches("fpromote").count(), 1, "{real}");
    assert_eq!(real.matches("fadd").count(), 2);
    let flags = funcs.next().unwrap();
    assert_eq!(flags.matches("uload8").count(), 2, "{flags}");
    // Packed characters have a copy of the loop, too (#1247).
    let chars = funcs.next().unwrap();
    assert_eq!(stride_loads(chars), 2, "{chars}");
    let single = funcs.next().unwrap();
    assert_eq!(stride_loads(single), 2, "{single}");
}

#[test]
fn earlier_trap_and_overflow_spans() {
    compare(
        &format!("{SUM}fn main() {{ let x = sum([2, Int.MAX].view(0, 2)) }}"),
        Some("SHK-R001"),
    );
    let clif = compare(
        r#"
fn before(a: Array[Int], n: Int) -> Int {
    let mut s = 0
    for i in 0..<a.len() { s = (n + 1) + a[i] }
    s
}
fn main() {
    let e: Array[Int] = []
    assert before(e, Int.MAX) == 0
    let x = before([1], Int.MAX)
}
"#,
        Some("SHK-R001"),
    );
    assert_eq!(stride_loads(clif.split("\n}").next().unwrap()), 2);
}

#[test]
fn widening_and_aliases_preserve_value_semantics() {
    let clif = parity(
        r#"
fn widen(a: Array[F64]) -> F64 {
    let mut b = a
    let mut s = 0.0
    for i in 0..<a.len() {
        s += a[i]
        b[i] = 0.1
    }
    s + b[0]
}
fn grow(a: Array[Int]) -> Int {
    let mut b = a
    let mut s = 0
    for i in 0..<a.len() {
        s += a[i]
        b = b.push(i)
    }
    s + b.len()
}
fn mutate() -> F64 {
    let mut b = [0.5, 1.0, 2.0]
    let mut s = 0.0
    for i in 0..<b.len() {
        s += b[i]
        b[2] = 0.1
    }
    s
}
fn main() {
    let a = [0.5, 1.0, 2.0]
    assert widen(a) == 3.6
    assert a[0] == 0.5
    assert grow([1, 2, 3, 4, 5]) == 25
    assert mutate() == 1.6
}
"#,
    );
    // `grow` only reads `a`, so it has a copy with another addition to `s`
    // (#1264). `mutate` changes the array that it reads, and has none.
    for (f, expected) in clif.split("\n}").zip([3, 3, 2]) {
        assert_eq!(
            f.matches("sadd_overflow").count() + f.matches("fadd").count(),
            expected,
            "{f}"
        );
    }
}

#[test]
fn unknown_calls_keep_read_only_buffers_and_paired_inputs_are_guarded() {
    let clif = parity(
        r#"
fn apply(a: Array[Int], f: fn(Int) -> Int) -> Int {
    let mut s = 0
    for i in 0..<a.len() { s += f(a[i]) }
    s
}
fn pair(a: Array[Int], b: Array[Int]) -> Int {
    let mut s = 0
    for i in 0..<a.len() { s += a[i] + b[i] }
    s
}
fn main() {
    assert apply([1, 2, 3], fn(x: Int) { x + 1 }) == 9
    assert apply([], fn(x: Int) { x + 1 }) == 0
    assert pair([1, 2], [3, 4]) == 10
}
"#,
    );
    let mut funcs = clif.split("\n}");
    // The guard of the copy for the read-only array reads one more, and so does
    // the private entry (#1263), which tells an array from bytes by its stride.
    assert_eq!(stride_loads(funcs.next().unwrap()), 3);
    let pair = funcs.next().unwrap();
    // A cold trap also reads the stride of the array that it reports.
    let hot = blocks(pair)
        .values()
        .map(|b| stride_loads(b))
        .sum::<usize>();
    assert_eq!(hot, 4, "{pair}");
    // The second input is checked once in dispatch and in the generic copy.
    assert_eq!(pair.matches(" uge ").count(), 2);
}

#[test]
fn outer_iterations_redispatch_dense_int_and_byte_views() {
    use ir::{IrTy, Literal, core::Op, intrinsic::Intrinsic};
    // Substitute the native std.bytes intrinsics for the placeholder array
    // to exercise a BYTE_ARRAY with non-ASCII unsigned bytes.
    let ast = parse(
        r#"
fn alternate(bytes: Array[Int], dense: Array[Int]) -> Int {
    let mut s = 0
    for j in 0..<4 {
        let a = if j % 2 == 0 { dense } else { bytes }
        for i in 0..<a.len() { s += a[i] }
    }
    s
}
fn entry() -> Int {
    let text = "é"
    let a = [0]
    alternate(a, [1000, 2000])
}
"#,
    )
    .unwrap();
    let checked = check(&ast).unwrap();
    let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let block = &mut p.functions[1].blocks[0];
    let text = block
        .instructions
        .iter()
        .find(|i| matches!(i.op, Op::Text(_)))
        .unwrap()
        .result
        .id;
    let zero = block
        .instructions
        .iter_mut()
        .find(|i| matches!(i.op, Op::Literal(Literal::Int(0))))
        .unwrap();
    zero.result.ty = IrTy::Octets;
    zero.op = Op::Intrinsic(Intrinsic::DenseUtf8, vec![text]);
    let bytes = zero.result.id;
    let array = block
        .instructions
        .iter_mut()
        .find(|i| matches!(i.op, Op::Array(_)))
        .unwrap();
    array.op = Op::Intrinsic(Intrinsic::DenseArray, vec![bytes]);
    let verified = ir::opt::verify_native(&mut p, &ir::opt::OptConfig::default()).unwrap();
    let j = jit::compile_verified_with_config(&verified, NativeOptConfig::default()).unwrap();
    // One dispatch per entry into the inner loop, plus the generic Index, and
    // one for each of the two parameters in the private entry (#1263).
    let inner = j.clif().split("\n}").next().unwrap();
    assert_eq!(stride_loads(inner), 2 + 2, "{inner}");
    assert_eq!(
        j.call(j.function("entry").unwrap(), None).unwrap(),
        Literal::Int(2 * (1000 + 2000 + 195 + 169))
    );
}

#[test]
fn cloning_budget_is_per_function() {
    let clif = parity(
        r#"
fn run(a: Array[Int]) -> Int {
    let mut s = 0
    for i in 0..<a.len() { s += a[i] * 2 }
    for i in 0..<a.len() { s += a[i] * 3 }
    for i in 0..<a.len() { s += a[i] * 4 }
    s
}
fn limit(a: Array[Int]) -> Int {
    let mut s = 0
    for i in 0..<a.len() { s = s + a[i] * i + i + i }
    s
}
fn larger(a: Array[Int]) -> Int {
    let mut s = 0
    for i in 0..<a.len() { s = s + a[i] * i + i + i + i }
    s
}
fn main() {
    assert run([1, 2, 3]) == 54
    assert limit([1, 2, 3]) == 14
    assert larger([1, 2, 3]) == 17
}
"#,
    );
    // All three loops and both sides of the former eight-op cutoff qualify.
    for (body, copies) in clif.split("\n}").zip([6, 2, 2]) {
        assert_eq!(body.matches("smul_overflow").count(), copies, "{body}");
    }
}

#[test]
fn rc_load_matches_worker_configuration() {
    use cranelift_module::{Linkage, Module, default_libcall_names};
    use cranelift_object::{ObjectBuilder, ObjectModule};
    let ast = parse("fn main() { let mut a = [1,2]\n a[0] = 3\n assert a[0] == 3 }").unwrap();
    let checked = check(&ast).unwrap();
    let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let verified = ir::opt::verify_native(&mut core, &Default::default()).unwrap();
    for import in [None, Some("shiki_rt_task"), Some("shiki_rt_parallel")] {
        let mut m = ObjectModule::new(
            ObjectBuilder::new(
                native_codegen::object_isa().unwrap(),
                "rc",
                default_libcall_names(),
            )
            .unwrap(),
        );
        if let Some(name) = import {
            m.declare_function(name, Linkage::Import, &m.make_signature())
                .unwrap();
        }
        let code =
            native_codegen::generate_with_config(&mut m, &verified, NativeOptConfig::default())
                .unwrap()
                .clif;
        assert!(stride_loads(&code) > 0, "{code}");
        assert_eq!(
            m.get_name("shiki_rt_workers_started").is_some(),
            import.is_some()
        );
        for load in ["atomic_load.i32", "atomic_load.i64"] {
            assert_eq!(code.contains(load), import.is_some(), "{code}");
        }
    }
    assert!(native_codegen::parallel_execution(false, false, true));
    assert!(native_codegen::TASK_HOST.contains(&"Channel.new"));
}

#[test]
fn update_clone_pins_one_owner_and_preserves_shared_input() {
    let src = r#"
fn stencil(a: Array[Int]) -> Int {
    let mut b = a
    for i in 1..<a.len() - 1 {
        b[i] = a[i-1] + a[i+1]
    }
    a[2] * 100 + b[2]
}
fn main() {
    let a = [1,2,3,4,5]
    assert stencil(a) == 306
    assert a[2] == 3
}
"#;
    let clif = parity(src);
    let text = clif.split("\n}").next().unwrap();
    let graph = blocks(text);
    // A specialized cycle has direct lane stores and no Slot writes, owner
    // checks, Slot reloads or calls other than the cold poll.
    let fast = graph.iter().any(|(id, body)| {
        if !body.contains("store") || !reachable(&graph, id).contains(*id) {
            return false;
        }
        let cycle = reachable(&graph, id)
            .into_iter()
            .filter(|v| reachable(&graph, v).contains(*id))
            .map(|v| graph[v].as_str())
            .collect::<String>();
        cycle.matches("store").count() == 1
            && cycle.matches("call ").count() == 1
            && stride_loads(&cycle) == 0
            && !["+24", "+32", "+40"]
                .iter()
                .any(|offset| cycle.contains(offset))
    });
    assert!(fast, "{text}");
}

#[test]
fn update_trap_releases_the_pinned_slot() {
    let src = r#"fn main() {
        let mut a = [0, 1, Int.MAX, 4]
        for i in 0..<a.len() { a[i] = a[i] + 1 }
    }"#;
    compare(src, Some("SHK-R001"));
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let jit = jit::compile(&checked).unwrap();
    let mut counts = jit::Counts::default();
    let err = jit
        .call_counted(jit.function("main").unwrap(), None, &mut counts)
        .unwrap_err();
    assert_eq!(err.code, "SHK-R001");
    assert!(counts.alloc_count > 0);
    assert_eq!(counts.alloc_count, counts.free_count);
}

#[test]
fn host_only_worker_objects_use_atomic_rc() {
    use ir::core::Op;
    // Replace a well-typed placeholder with the corresponding host operation.
    // The bridge declares imports itself. None of these programs has a
    // parallel kernel, and Http.listen does not import shiki_rt_task either.
    for name in ["Task.sleep", "Channel.new", "Http.listen"] {
        let http = name == "Http.listen";
        let src = if http {
            r#"struct Server { handle: Int }
            fn main() -> Result[Server, String] effects { Console } {
                let mut a = [1,2]
                a[0] = 5
                let addr = "127.0.0.1:0"
                Ok(Server { handle: a[0] })
            }"#
        } else {
            "fn main() -> Result[Int,String] effects { Console } { let mut a = [1,2]\n a[0] = 5\n Ok(a[0] + 1) }"
        };
        let ast = parse(src).unwrap();
        let mut core =
            ir::lower_checked_to_core_with(&check(&ast).unwrap(), ir::Extensions::NATIVE).unwrap();
        core.operations[0].item.name = name.into();
        let block = &mut core.functions[0].blocks[0];
        let op = ir::EffectOpId(0);
        if http {
            core.adts
                .iter_mut()
                .find(|a| a.item.name == "Server")
                .unwrap()
                .item
                .name = "@host::HttpServer".into();
            let addr = block
                .instructions
                .iter()
                .find(|i| matches!(i.op, Op::Text(_)))
                .unwrap()
                .result
                .id;
            block
                .instructions
                .iter_mut()
                .find(|i| matches!(i.op, Op::Variant(..)))
                .unwrap()
                .op = Op::Perform(op, vec![addr]);
            assert!(native_codegen::net::defines(&core).unwrap().1);
        } else {
            let site = block
                .instructions
                .iter_mut()
                .find(|i| matches!(i.op, Op::CheckedAdd(..)))
                .unwrap();
            let Op::CheckedAdd(x, _) = site.op else {
                panic!()
            };
            site.op = Op::Perform(op, vec![x]);
        }
        let verified = ir::verify(&core).unwrap();
        let mut clif = String::new();
        native_codegen::bridge_object(
            &verified,
            |_, _| Ok(vec![0; 16]),
            Some(&mut clif),
            false,
            false,
        )
        .unwrap();
        assert!(clif.contains("atomic_load"), "{name}: {clif}");
    }
}

#[test]
fn promoted_real_updates_and_runtime_length_fallback() {
    let clif = parity(
        r#"
fn fill(value: F32) -> F32 {
    let mut a = [1.0.to_f32(),2.0.to_f32()]
    for i in 0..<a.len() { a[i] = value }
    a[1]
}
fn main() {
    assert fill(3.5.to_f32()) == 3.5.to_f32()
    let mut a = [0.1,0.2,0.3]
    let mut i = 0
    while i < a.len() { a[i] = a[i] + 0.5; i += 1 }
    assert a[2] == 0.8
}
"#,
    );
    assert!(clif.contains("fdemote"), "{clif}");
    compare(
        r#"
fn pair(a: Array[Int], b: Array[Int]) -> Int {
    let mut s = 0
    for i in 0..<a.len() { s += a[i] + b[i] }
    s
}
fn main() {
    let empty: Array[Int] = []
    assert pair(empty, empty) == 0
    let _ = pair([1],empty)
}
"#,
        Some("SHK-R007"),
    );
}

#[test]
fn publishing_a_snapshot_keeps_the_generic_update() {
    parity(
        r#"
fn main() {
    let mut a = [1,2,3]
    let mut old = a
    for i in 0..<a.len() {
        old = a
        a[i] = 10
    }
    assert old[2] == 3
    assert old[1] == 10
    assert a[2] == 10
}
"#,
    );
}

#[test]
fn polling_across_short_update_loops_cancels_and_frees_the_frame() {
    let src = "fn main() {
        let mut a = [0,1,2,3]
        loop {
            for i in 0..<a.len() { a[i] += 1 }
        }
    }";
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let jit = jit::compile(&checked).unwrap();
    let mut counts = jit::Counts::default();
    let start = std::time::Instant::now();
    let err = jit
        .call_counted(
            jit.function("main").unwrap(),
            Some(jit::Deadline::after(10)),
            &mut counts,
        )
        .unwrap_err();
    assert_eq!(err.code, "SHK-R009");
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert!(counts.alloc_count > 0);
    assert_eq!(counts.alloc_count, counts.free_count);
}

#[test]
fn finite_slot_loop_observes_deadline_before_a_later_trap() {
    // The final deadline check in invoke() masks a late success, but it
    // cannot replace a different trap. Force CoW on each iteration.
    let src = r#"fn main() {
        let mut a = [1,2,3,4]
        let mut sum = 0
        for i in 0..<20000 {
            let old = a
            a[0] = i
            sum += old[0]
        }
        assert sum < 0
    }"#;
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let jit = jit::compile(&checked).unwrap();
    let main = jit.function("main").unwrap();
    assert_eq!(jit.call(main, None).unwrap_err().code, "SHK-R003");
    let mut counts = jit::Counts::default();
    let err = jit
        .call_counted(main, Some(jit::Deadline::after(0)), &mut counts)
        .unwrap_err();
    assert_eq!(err.code, "SHK-R009");
    assert!(counts.alloc_count > 0 && counts.alloc_count < 1024);
    assert_eq!(counts.alloc_count, counts.free_count);
}

#[test]
fn exactly_representable_f64_updates_use_the_wide_loop() {
    let run = |first: &str, expected: &str| {
        let src = format!(
            r#"fn main() {{
            let mut a = [{first},2.0,3.0,4.0]
            for i in 0..<a.len() {{ a[i] = a[i] + 0.5 }}
            assert a[0] == {expected}
            assert a[1] == 2.5
            assert a[2] == 3.5
            assert a[3] == 4.5
        }}"#
        );
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap();
        let jit = jit::compile(&checked).unwrap();
        assert_eq!(jit.clif().matches("fadd").count(), 2);
        let mut counts = jit::Counts::default();
        jit.call_counted(jit.function("main").unwrap(), None, &mut counts)
            .unwrap();
        assert_eq!(counts.alloc_count, counts.free_count);
        counts.opcode_count
    };
    // Even when every value fits in binary32, both use the same 8 B lanes.
    assert_eq!(run("1.0", "1.5"), run("0.1", "0.6"));
}

#[test]
fn two_versions_recheck_sharing_on_every_inner_loop_entry() {
    let src = r#"fn main() {
        let mut a = [1,2,3,4]
        for i in 0..<a.len() { a[i] = a[i] * 2 }
        let mut snapshots = 0
        for j in 0..<3 {
            let mut b = a
            for i in 0..<a.len() { b[i] = a[i] - 1 }
            snapshots += a[0]
            a = b
        }
        assert snapshots == 3
        assert a[0] == -1
        assert a[3] == 5
    }"#;
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let jit = jit::compile(&checked).unwrap();
    // Each arithmetic site has a dense and a generic copy.
    for op in ["smul_overflow", "ssub_overflow"] {
        assert_eq!(jit.clif().matches(op).count(), 2, "{op}");
    }
    let mut counts = jit::Counts::default();
    jit.call_counted(jit.function("main").unwrap(), None, &mut counts)
        .unwrap();
    assert_eq!(counts.cow_count, 3);
    assert_eq!(counts.alloc_count, counts.free_count);
}

#[test]
fn arithmetic_chain_normalizes_only_at_the_return_boundary() {
    let clif = parity(
        r#"
fn chain(x: F64) -> F64 { ((x + 1.0) * x - x).sqrt() / x }
fn main() { assert chain(0.0).is_nan() }
"#,
    );
    let body = clif.split("\n}").next().unwrap();
    assert_eq!(body.matches("fcmp uno").count(), 1, "{body}");
    assert!(
        body.find("fdiv").unwrap() < body.find("fcmp uno").unwrap(),
        "{body}"
    );
}

#[test]
fn compact_rows_carry_scalars_and_preserve_snapshots() {
    let clif = parity(
        r#"
struct Body { x: F64, v: F64 }
fn step(mut a: Array[Body], first: Int) -> Array[Body] {
    let mut p = a[0]
    for i in first..<a.len() {
        let mut b = a[i]
        let dx = p.x - b.x
        p = Body { x: p.x, v: p.v + dx }
        a[i] = Body { x: b.x, v: b.v - dx }
    }
    a[0] = p
    a
}
fn main() {
    let a = [Body { x: 1.0, v: 0.0 }, Body { x: 3.0, v: 0.0 }, Body { x: 5.0, v: 2.0 }]
    let b = step(a,1)
    assert a[0].v == 0.0 && a[1].v == 0.0 && a[2].v == 2.0
    assert b[0].v == -6.0 && b[1].v == 2.0 && b[2].v == 6.0
    assert step(b,3)[0].v == -6.0
}
"#,
    );
    let step = clif.split("\n}").next().unwrap();
    assert_eq!(step.matches("fadd").count(), 2, "{step}");
    let graph = blocks(step);
    assert!(
        graph.iter().any(|(id, body)| {
            if !body.contains("fadd") {
                return false;
            }
            let cycle = reachable(&graph, id)
                .into_iter()
                .filter(|v| reachable(&graph, v).contains(*id))
                .map(|v| graph[v].as_str())
                .collect::<String>();
            // Only v changes. The compact row keeps x in place.
            cycle.matches("call ").count() == 1
                && cycle.matches("store").count() == 1
                && cycle
                    .lines()
                    .any(|line| line.contains("store ") && line.ends_with("+8"))
        }),
        "{step}"
    );
}

#[test]
fn affine_and_triangular_endpoints_preserve_trap_order() {
    let kernel = r#"
fn row(a: Array[Int], first: Int, n: Int, stride: Int, k: Int) -> Int {
    let mut total = 0
    for j in first..<n { total += a[j * stride + k] }
    total
}
"#;
    let clif = parity(&format!(
        "{kernel}{}",
        r#"
fn main() {
    let a = [1,2,3,4,5,6]
    assert row(a,1,3,2,1) == 10
    assert row(a,0,3,-2,5) == 12
    assert row(a,3,3,Int.MAX,1) == 0
}"#
    ));
    let row = clif.split("\n}").next().unwrap();
    let graph = blocks(row);
    assert!(
        graph.iter().any(|(id, body)| {
            let successors = reachable(&graph, id);
            body.contains("imul")
                && successors.contains(*id)
                && successors
                    .into_iter()
                    .filter(|v| reachable(&graph, v).contains(*id))
                    .all(|v| !graph[v].contains("smul_overflow") && !graph[v].contains("icmp uge"))
        }),
        "{row}"
    );
    for (args, code) in [
        ("-1,2,1,0", "SHK-R007"),
        ("0,3,1,0", "SHK-R007"),
        ("1,3,Int.MAX,1", "SHK-R001"),
        ("1,3,Int.MAX,0", "SHK-R007"),
        ("2,3,Int.MAX,0", "SHK-R001"),
    ] {
        compare(
            &format!("{kernel}fn main() {{ let x = row([1,2],{args}) }}"),
            Some(code),
        );
    }
}

#[test]
fn signed_constant_division_rounds_toward_zero() {
    let clif = parity(
        r#"
fn reduce(x: Int) -> Int { (x / 8) + (x % 8) + (x / -4) + (x % -4) }
fn check(x: Int) {
    assert x / Int.MIN == (if x == Int.MIN { 1 } else { 0 })
    assert x % Int.MIN == (if x == Int.MIN { 0 } else { x })
    assert x / 3 * 3 + x % 3 == x
    assert x / -7 * -7 + x % -7 == x
}
fn main() {
    assert reduce(-15) == -8
    assert reduce(15) == 8
    assert reduce(Int.MIN) == 1152921504606846976
    for x in [Int.MIN, Int.MIN + 1, -15, -1, 0, 1, 15, Int.MAX] { check(x) }
}
"#,
    );
    let f = clif.split("\n}").next().unwrap();
    assert!(!f.contains("sdiv") && !f.contains("srem"), "{f}");
}

#[test]
fn projected_array_indirection_falls_back_at_the_failing_iteration() {
    let kernel = r#"
struct Neuron { inputs: Array[Int], x: F64 }
struct Net { neurons: Array[Neuron] }
fn sum(net: Net, ids: Array[Int]) -> F64 {
    let mut s = 0.0
    for j in 0..<ids.len() { s += net.neurons[ids[j]].x }
    s
}
fn main() {
    let n = Net { neurons: [Neuron { inputs: [2], x: 1.0 }, Neuron { inputs: [1], x: 3.0 }] }
    assert sum(n,[1,0]) == 4.0
}
"#;
    let clif = parity(kernel);
    let sum = clif.split("\n}").next().unwrap();
    assert_eq!(sum.matches("fadd").count(), 2, "{sum}");
    compare(
        &kernel.replace("sum(n,[1,0])", "sum(n,[1,2])"),
        Some("SHK-R007"),
    );
}

#[test]
fn invariant_numeric_field_is_a_guarded_buffer() {
    let kernel = r#"
struct Neuron { weights: Array[F64] }
fn dot(n: Neuron, x: Array[F64]) -> F64 {
    let mut total = 0.0
    for j in 0..<x.len() { total += n.weights[j] * x[j] }
    total
}
fn main() {
    let n = Neuron { weights: [1.0,2.0] }
    assert dot(n,[3.0,4.0]) == 11.0
}
"#;
    let clif = parity(kernel);
    let dot = clif.split("\n}").next().unwrap();
    assert_eq!(dot.matches("fmul").count(), 2, "{dot}");
    compare(&kernel.replace("[1.0,2.0]", "[1.0]"), Some("SHK-R007"));
}

#[test]
fn nested_record_and_enum_owners_use_generic_copy_on_write() {
    parity(
        r#"
enum Color { Dark, Light(Int) }
struct Vec2 { x: Int, y: Int }
struct Shape { center: Vec2, color: Color }
fn x(s: Shape) -> Int { s.center.x }
fn move_all(mut a: Array[Shape]) -> Array[Shape] {
    for i in 0..<a.len() {
        let s = a[i]
        a[i] = Shape { center: Vec2 { x: x(s) + 1, y: s.center.y }, color: s.color }
    }
    a
}
fn main() {
    let v = Vec2 { x: 3, y: 7 }
    let a = [Shape { center: v, color: Dark }, Shape { center: v, color: Light(9) }]
    let b = move_all(a)
    assert x(a[0]) == 3 && x(b[0]) == 4
    assert match b[1].color { Light(n) => n == 9, Dark => false }
}
"#,
    );
}

#[test]
fn four_buffers_and_eight_clones_share_a_bounded_budget() {
    let repeats = "for i in 0..<a.len() { s += a[i] + b[i] + c[i] + d[i] }\n".repeat(10);
    let src = format!(
        r#"
fn sum(a: Array[Int], b: Array[Int], c: Array[Int], d: Array[Int]) -> Int {{
    let mut s = 0
    {repeats}
    s
}}
fn main() {{ assert sum([1],[2],[3],[4]) == 100 }}
"#
    );
    let clif = parity(&src);
    let sum = clif.split("\n}").next().unwrap();
    // The private entry also reads the stride of each parameter (#1263).
    assert_eq!(stride_loads(sum), (1 + 10 + 8) * 4, "{sum}");
}

#[test]
fn invariant_padded_row_and_slot_backed_wide_record() {
    // Six scalar words need stride padding. Nine exceed the ABI descriptor.
    for n in [6, 9] {
        let list = |ty: &str| {
            (0..n)
                .map(|k| format!("p{k}: {ty}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let src = format!(
            r#"
struct Row {{ {} }}
fn sum(a: Array[Row], k: Int) -> F64 {{
    let mut s = 0.0
    for j in 0..<a.len() {{ s += a[k].p5 + a[j].p0 }}
    s
}}
fn main() {{
    let a = [Row {{ {} }}, Row {{ {} }}]
    assert sum(a, 1) == 7.0
}}
"#,
            list("F64"),
            list("1.0"),
            list("2.0")
        );
        let clif = parity(&src);
        let sum = clif.split("\n}").next().unwrap();
        assert_eq!(
            sum.matches("fadd").count(),
            if n == 6 { 4 } else { 2 },
            "{sum}"
        );
        compare(&src.replace("sum(a, 1)", "sum(a, 2)"), Some("SHK-R007"));
    }
}

// The incoming record can be live only on the header's exit edge. Exercise
// the actual native entry points, including the frame cleanup in each.
fn check_overwritten_record(program: &str, expected: &str) {
    use std::{fs, process::Command};

    let src = format!("struct B {{ x: Int, v: Int }}\n{program}");
    let ast = parse(&src).unwrap();
    let checked = check(&ast).unwrap();
    let mut reference = Vec::new();
    checked.run(&mut reference).unwrap();
    assert_eq!(reference, expected.as_bytes());

    let config = NativeOptConfig::default();
    let jit = jit::compile_with_config(&checked, config).unwrap();
    let mut counts = jit::Counts::default();
    let mut output = Vec::new();
    jit.call_with_output(
        jit.function("main").unwrap(),
        None,
        &mut counts,
        Some(&mut output),
    )
    .unwrap();
    assert_eq!(output, reference);
    assert_eq!(counts.alloc_count, counts.free_count);
    assert_eq!(
        counts.alloc_count + counts.retain_count,
        counts.release_count
    );

    // Successful runs only require the ABI header of the source table.
    let object = native_codegen::object_with_config(&checked, config, |_, _| {
        Ok([
            shiki_interpreter::ABI_VERSION,
            native_codegen::SLOT_VERSION,
            0,
            0,
        ]
        .into_iter()
        .flat_map(u32::to_ne_bytes)
        .collect())
    })
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("program.o"), object).unwrap();
    fs::write(dir.path().join("runtime.c"), shiki_rt::c_runtime_source()).unwrap();
    let cc = std::env::var_os("CC")
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| if cfg!(windows) { "clang" } else { "cc" }.into());
    let link = Command::new(cc)
        .current_dir(dir.path())
        .args(["-std=c99", "runtime.c", "program.o", "-o", "program.exe"])
        .args(cfg!(unix).then_some("-lm"))
        .output()
        .unwrap();
    assert!(link.status.success(), "{link:?}");
    let aot = Command::new(dir.path().join("program.exe"))
        .env("SHIKI_NATIVE_COUNTS", "1")
        .output()
        .unwrap();
    assert!(aot.status.success(), "{aot:?}");
    assert_eq!(aot.stdout, reference);
    assert_eq!(
        String::from_utf8(aot.stderr).unwrap().replace("\r\n", "\n"),
        format!(
            "alloc_count={} free_count={}\nretain_count={} release_count={}\n",
            counts.alloc_count, counts.free_count, counts.retain_count, counts.release_count
        )
    );
}

#[test]
fn carried_record_overwritten_before_first_read() {
    check_overwritten_record(
        r#"
fn last(a: Array[B]) -> Int {
    let mut p = a[0]
    for i in 0..<a.len() { p = a[i] }
    p.x
}
fn main() effects { Console } { println(last([B { x: 1, v: 2 }, B { x: 3, v: 4 }])) }
"#,
        "3\n",
    );
}

#[test]
fn carried_record_read_after_overwrite() {
    check_overwritten_record(
        r#"
fn sum(a: Array[B]) -> Int {
    let mut p = a[0]
    let mut t = 0
    for i in 0..<a.len() { p = a[i]; t += p.x }
    t + p.v
}
fn main() effects { Console } { println(sum([B { x: 1, v: 2 }, B { x: 3, v: 4 }])) }
"#,
        "8\n",
    );
}

#[test]
fn carried_record_zero_trip_keeps_initial_value() {
    check_overwritten_record(
        r#"
fn last(a: Array[B]) -> Int {
    let mut p = B { x: 7, v: 8 }
    for i in 0..<a.len() { p = a[i] }
    p.x
}
fn main() effects { Console } { println(last([])) }
"#,
        "7\n",
    );
}

#[test]
fn carried_record_overwrite_preserves_shared_initial_value() {
    check_overwritten_record(
        r#"
fn last(a: Array[B], p0: B) -> B {
    let mut p = p0
    for i in 0..<a.len() { p = a[i] }
    p
}
fn main() effects { Console } {
    let p0 = B { x: 7, v: 8 }
    let a = [B { x: 1, v: 2 }, B { x: 3, v: 4 }]
    let mut p = last(a, p0)
    p = B { x: p.x + 1, v: p.v }
    println(p.x)
    println(p0.x)
    println(a[1].x)
}
"#,
        "4\n7\n3\n",
    );
}

/// Marks every `step`th element, as a sieve does.
const STRIDED: &str = r#"
fn mark(mut a: Array[Bool], from: Int, to: Int, step: Int) -> Array[Bool] {
    let mut m = from
    while m <= to {
        a[m] = true
        m += step
    }
    a
}
fn blank(n: Int) -> Array[Bool] {
    let mut a: Array[Bool] = []
    for i in 0..<n { a = a.push(false) }
    a
}
fn digest(a: Array[Bool]) -> Int {
    let mut sum = 0
    for i in 0..<a.len() { if a[i] { sum += i * i + 1 } }
    sum
}
"#;

#[test]
fn strided_loops_take_every_step_in_chunks() {
    let mut body = String::new();
    // Around the poll interval, around powers of two, and steps near the end
    // of Int, whose distance to the end of a chunk wraps.
    let wide = [40, 57, 58, 62].map(|n| 1 << n);
    for step in [1i64, 2, 3, 5, 7, 8, 9, 63, 64, 65].into_iter().chain(wide) {
        for from in [0, 1, 6] {
            for to in [5, 640, 699] {
                let marks = (from..=to).step_by(step as usize);
                let sum: i64 = marks.map(|m| m * m + 1).sum();
                body.push_str(&format!(
                    "    assert digest(mark(blank(700), {from}, {to}, {step})) == {sum}\n"
                ));
            }
        }
    }
    let clif = parity(&format!("{STRIDED}\nfn main() {{\n{body}}}\n"));
    assert!(clif.contains("smin"), "{clif}");
}

/// A chunk counts the edges that the countdown would count. Nested loops share
/// one budget, so short inner loops cannot postpone a poll for long.
#[test]
fn strided_loops_poll_every_64_edges() {
    // With a deadline in the past, the first poll of a loop ends the program.
    let polls = |last: usize, body: &str| {
        let blank = vec!["false"; last + 1].join(", ");
        let src = format!("fn main() {{\n    let mut a = [{blank}]\n{body}    assert a[0]\n}}\n");
        let ast = parse(&src).unwrap();
        let checked = check(&ast).unwrap();
        let jit = jit::compile(&checked).unwrap();
        assert!(jit.clif().contains("smin"), "{src}");
        let main = jit.function("main").unwrap();
        let mut counts = jit::Counts::default();
        let err = jit
            .call_counted(main, Some(jit::Deadline::after(0)), &mut counts)
            .unwrap_err();
        assert_eq!(counts.alloc_count, counts.free_count);
        match err.code {
            "SHK-R009" => true,
            "SHK-R003" => false,
            code => panic!("{code}"),
        }
    };
    let strided = |name: &str, marks: usize, step: usize| {
        let last = marks * step;
        format!(
            r#"
    let mut {name} = {step}
    while {name} <= {last} {{
        a[{name}] = true
        {name} += {step}
    }}
"#
        )
    };
    let nested = |rounds: usize, marks: usize, step: usize| {
        let inner = strided("m", marks, step);
        polls(
            marks * step,
            &format!("for i in 0..<{rounds} {{{inner}}}\n"),
        )
    };
    // Every mark is an edge of the inner loop, every round one of the outer.
    for (rounds, marks) in [
        (1, 62),
        (1, 63),
        (1, 64),
        (7, 8),
        (8, 7),
        (7, 7),
        (31, 1),
        (32, 1),
    ] {
        let edges = rounds * (marks + 1);
        assert_eq!(nested(rounds, marks, 1), edges >= 64, "{rounds} {marks}");
        // Another step may give back less than is left, but never more.
        for step in [2, 3, 5, 8] {
            let early = nested(rounds, marks, step);
            assert!(early || edges < 64, "{rounds} {marks} {step}");
        }
    }
    // Consecutive loops share the budget as well. If the last edge of a loop
    // uses it up, the next edge polls, so each loop may add one edge.
    for loops in [
        &[63][..],
        &[64],
        &[65],
        &[66],
        &[40, 23],
        &[40, 27],
        &[64, 1],
        &[64, 3],
    ] {
        let names = ["m", "k"].iter().zip(loops);
        let body: String = names.map(|(m, &marks)| strided(m, marks, 1)).collect();
        let edges: usize = loops.iter().sum();
        let polled = polls(80, &body);
        assert!(polled || edges <= 64 + loops.len(), "{loops:?}");
        assert!(!polled || edges >= 64, "{loops:?}");
    }
}

/// Loops up to and including a bound (#1264), one per kind of access. `m` never
/// leaves the array in the last three, so their counter may come near the ends
/// of Int.
const INCLUSIVE: [&str; 9] = [
    "a[m] = m",
    "a[m] = a[m] * 2 + 1",
    "s = s ^ a[m]",
    "s = s ^ (a[m] + b[m])",
    "a[m] = b[m] + s",
    "x[m] = x[m] + 0.5",
    "p[m] = P { x: p[m].y, y: m }",
    "s = s ^ a[m & 3]",
    "a[m & 3] = b[(m + 1) & 3]",
];

/// Run one call of a loop with `body` in the evaluator and in both builds.
/// Returns the code of the trap, if there is one.
fn inclusive(body: &str, head: &str, tail: &str, call: [i64; 3]) -> Option<&'static str> {
    let literal = |n: i64| match n {
        i64::MIN => "Int.MIN".into(),
        n => n.to_string(),
    };
    let [from, to, step] = call.map(literal);
    let src = format!(
        "struct P {{ x: Int, y: Int }}
fn run(mut a: Array[Int], b: Array[Int], mut x: Array[F64], mut p: Array[P], from: Int, to: Int, step: Int) -> Int {{
    let mut s = 7
    {head}
        {body}
        {tail}
    }}
    for v in a {{ s = (s * 31 + (v & 1023)) % 1000003 }}
    for v in x {{ if v > 1.0 {{ s = s * 3 % 1000003 }} }}
    for v in p {{ s = (s * 31 + v.x * 7 + v.y) % 1000003 }}
    s
}}
fn main() {{
    let a = [1, 2, 3, 4, 5]
    let p = [P {{ x: 1, y: 2 }}, P {{ x: 3, y: 4 }}, P {{ x: 5, y: 6 }}, P {{ x: 7, y: 8 }}, P {{ x: 9, y: 0 }}]
    let first = run(a, [5, 4, 3, 2, 1], [1.0, 0.5, 1.5, 0.0, 1.0], p, {from}, {to}, {step})
    let again = run([1, 2, 3, 4, 5], [5, 4, 3, 2, 1], [1.0, 0.5, 1.5, 0.0, 1.0], p, {from}, {to}, {step})
    let alias = run(a, a, [1.0, 0.5, 1.5, 0.0, 1.0], p, {from}, {to}, {step})
    assert first == again && alias >= 0
    assert a == [1, 2, 3, 4, 5] && p[1].x == 3
}}"
    );
    let ast = parse(&src).unwrap();
    let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let expected = checked.run(&mut vec![]).err();
    for j in [
        jit::compile_with_config(&checked, NativeOptConfig::default()).unwrap(),
        jit::compile_with_scalar_clif_loop(&checked, true).unwrap(),
        jit::compile(&checked).unwrap(),
    ] {
        let mut counts = jit::Counts::default();
        let main = j.function("main").unwrap();
        let actual = j.call_counted(main, None, &mut counts).err();
        assert_eq!(
            actual.as_ref().map(|d| (d.code, d.span, &d.message)),
            expected.as_ref().map(|d| (d.code, d.span, &d.message)),
            "{src}"
        );
        assert_eq!(counts.alloc_count, counts.free_count, "{src}");
    }
    expected.map(|d| d.code)
}

#[test]
fn inclusive_loops_agree_at_every_boundary() {
    const MAX: i64 = i64::MAX;
    const MIN: i64 = i64::MIN;
    let bodies = |(n, body): (usize, &'static str)| {
        let bounded = n >= 7;
        for (call, near, far) in [
            // No iteration, one, all, and every second one.
            ([3, 2, 1], None, None),
            ([0, -1, 1], None, None),
            ([0, MIN, 1], None, None),
            ([MAX, MIN, 1], None, None),
            ([MAX, MAX - 1, 1], None, None),
            ([2, 2, 1], None, None),
            ([4, 4, 9], None, None),
            ([0, 4, 1], None, None),
            ([0, 4, 2], None, None),
            ([1, 5, 2], None, Some("SHK-R007")),
            // The bound is no index, but the counter never gets there.
            ([0, 5, 2], None, None),
            ([0, 4, MAX], Some("SHK-R001"), None),
            ([0, 4, MAX - 4], None, None),
            ([1, 4, MAX - 3], None, None),
            ([2, 4, MAX - 3], None, None),
            ([2, 4, MAX - 1], Some("SHK-R001"), Some("SHK-R001")),
            // Past the end, and before the start.
            ([0, 5, 1], None, Some("SHK-R007")),
            ([-1, 3, 1], None, Some("SHK-R007")),
            ([3, 4, -1], Some("SHK-R001"), Some("SHK-R007")),
            // The next counter overflows, or it just fits.
            ([MAX - 9, MAX, 1], Some("SHK-R001"), Some("SHK-R007")),
            ([MAX - 9, MAX - 1, 1], None, Some("SHK-R007")),
            ([MAX - 9, MAX, 3], Some("SHK-R001"), Some("SHK-R007")),
            ([MAX - 9, MAX - 3, 3], None, Some("SHK-R007")),
            ([MAX - 9, MAX - 1, 4], Some("SHK-R001"), Some("SHK-R007")),
            ([MAX, MAX, 1], Some("SHK-R001"), Some("SHK-R007")),
            ([MAX, MAX, MAX], Some("SHK-R001"), Some("SHK-R007")),
        ] {
            // `-1` goes down to `Int.MIN` where no index stops it.
            if bounded && call[2] < 0 {
                continue;
            }
            let found = inclusive(
                body,
                "let mut m = from\n    while m <= to {",
                "m += step",
                call,
            );
            // `(m + 1) & 3` traps before the counter does, with the same code.
            let want = if bounded { near } else { far };
            if call == [0, 4, MAX] {
                assert_eq!(found, None, "{body} {call:?}");
            } else if n < 8 {
                assert_eq!(found, want, "{body} {call:?}");
            }
        }
        // The language counts such a range without a step past its end.
        for [from, to] in [[0, 4], [3, 2], [4, 4], [0, 5], [-1, 2], [0, MIN]] {
            inclusive(body, "for m in from..=to {", "", [from, to, 1]);
        }
        if bounded {
            for [from, to] in [[MAX - 3, MAX], [MAX, MAX], [MAX, MIN], [MAX - 3, MAX - 1]] {
                inclusive(body, "for m in from..=to {", "", [from, to, 1]);
            }
        }
        // Down to a bound, which has no copy. An index stops the last one.
        for call in [[4, 0, 1], [0, 0, 1], [0, 1, 1], [4, 1, 3], [3, -1, 1]] {
            inclusive(
                body,
                "let mut m = from\n    while m >= to {",
                "m -= step",
                call,
            );
        }
    };
    let bodies = &bodies;
    std::thread::scope(|scope| {
        for body in INCLUSIVE.into_iter().enumerate() {
            let thread = std::thread::Builder::new().stack_size(32 << 20);
            thread.spawn_scoped(scope, move || bodies(body)).unwrap();
        }
    });
}

#[test]
fn a_trap_inside_an_inclusive_loop_stops_at_its_iteration() {
    for (body, call, code) in [
        ("a[m] = a[m] / (3 - m)", [0, 4, 1], "SHK-R002"),
        ("s = s + a[m] + Int.MAX - 12", [0, 4, 2], "SHK-R001"),
        ("a[m] = b[m + 1]", [0, 4, 1], "SHK-R007"),
        ("a[m + 2] = m", [0, 4, 2], "SHK-R007"),
        ("a[m * 2] = m", [0, 4, 1], "SHK-R007"),
        ("a[4 - m] = m", [0, 5, 1], "SHK-R007"),
        ("s = s + b[step * 9 - m]", [5, 10, 1], "SHK-R007"),
    ] {
        let head = "let mut m = from\n    while m <= to {";
        let found = inclusive(body, head, "m += step", call);
        assert_eq!(found, Some(code), "{body}");
    }
    // The ends of such an index are no ends of the array.
    for (body, call) in [
        ("a[4 - m] = m", [0, 4, 1]),
        ("a[m * 2] = m", [0, 2, 1]),
        ("s = s + b[step * 9 - m]", [5, 9, 1]),
    ] {
        let head = "let mut m = from\n    while m <= to {";
        inclusive(body, head, "m += step", call);
    }
}
