//! Issue #611: carried scalar Slot stores (`slot-sync`) and dedicated entry
//! points for frequent `shiki_rt_value` operations (`value-ops`). Every case
//! runs on the evaluator and on the JIT with both passes off, each alone, and
//! both on: results, output, diagnostics and ownership counts agree. This is
//! done for optimized and for unoptimized Core, because an optimization such
//! as scalar replacement (Issue #615) may remove the operations under test.
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    check,
    native_codegen::{
        NativeOptConfig, NativeOptPass,
        jit::{self, Counts, Jit},
    },
};
use shiki_syntax::{Diagnostic, parse};

const BOTH: NativeOptConfig = NativeOptConfig::all().disable(NativeOptPass::Simd);
const SYNC: NativeOptConfig = BOTH.disable(NativeOptPass::ValueOps);
const OPS: NativeOptConfig = BOTH.disable(NativeOptPass::SlotSync);
const OFF: NativeOptConfig = SYNC.disable(NativeOptPass::SlotSync);

fn compile(src: &str, config: NativeOptConfig) -> Jit {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    jit::compile_with_config(&checked, config).unwrap_or_else(|e| panic!("{e:?}"))
}

/// Compile Core as lowered, without any Core optimization.
fn compile_raw(src: &str, config: NativeOptConfig) -> Jit {
    raw_with(src, config, "none")
}

fn raw_with(src: &str, config: NativeOptConfig, disable: &str) -> Jit {
    use shiki_interpreter::ir;
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let verified = ir::verify(&core).unwrap();
    let opt = ir::opt::OptConfig::from_disable_list(disable).unwrap();
    jit::compile_verified_with_opt(&verified, config, &opt).unwrap_or_else(|e| panic!("{e:?}"))
}

struct Seen {
    error: Option<Diagnostic>,
    output: String,
    counts: Counts,
}

fn run(jit: &Jit) -> Seen {
    let mut output = vec![];
    let mut counts = Counts::default();
    let main = jit.function("main").unwrap();
    let error = jit
        .call_with_output(main, None, &mut counts, Some(&mut output))
        .err();
    assert_eq!(counts.alloc_count, counts.free_count);
    assert_eq!(
        counts.alloc_count + counts.retain_count,
        counts.release_count
    );
    Seen {
        error,
        output: String::from_utf8(output).unwrap(),
        counts,
    }
}

/// The evaluator and the parser recurse once per nested `else`. A debug build
/// needs more than the 2 MiB of a test thread for a long chain.
fn on_a_deep_stack(test: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(test)
        .unwrap()
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

/// Compare every configuration with the evaluator and with the generic path.
/// Returns the runs of optimized Core.
fn agree(src: &str) -> [Seen; 4] {
    agree_on(src, |c, generic| {
        // An optimized path performs the same reference operations, except for
        // those of a child that its container keeps alive (#1269).
        let data = |c: &Counts| (c.alloc_count, c.copy_bytes);
        data(c) == data(generic) && c.retain_count <= generic.retain_count
    })
}

/// [`agree`] for updates of rows, which write only what changes.
fn agree_on_stores(src: &str) -> [Seen; 4] {
    agree_on(src, |c, generic| {
        let work = |c: &Counts| [c.alloc_count, c.copy_bytes, c.retain_count];
        work(c).iter().zip(work(generic)).all(|(c, g)| *c <= g)
    })
}

fn agree_on(src: &str, traffic: impl Fn(&Counts, &Counts) -> bool) -> [Seen; 4] {
    let ast = parse(src).unwrap();
    let mut output = vec![];
    let legacy = check(&ast).unwrap().run(&mut output).err();
    let output = String::from_utf8(output).unwrap();
    let [optimized, _] = [compile, compile_raw].map(|compile| {
        let seen = [OFF, SYNC, OPS, BOTH].map(|config| run(&compile(src, config)));
        for (i, s) in seen.iter().enumerate() {
            let key = |d: &Option<Diagnostic>| {
                d.as_ref()
                    .map(|d| (d.code, d.span, d.message.clone(), d.backtrace.clone()))
            };
            assert_eq!(key(&s.error), key(&legacy), "config {i}: {src}");
            assert_eq!(s.output, output, "config {i}: {src}");
            let [c, generic] = [&s.counts, &seen[0].counts];
            assert!(traffic(c, generic), "config {i}: {c:?} {generic:?} {src}");
        }
        seen
    });
    optimized
}

const SPAN: &str = "struct Span { file: Int, at: Int, name: String }\n\
fn span(file: Int, at: Int, name: String) -> Span { Span { file, at, name } }\n";

#[test]
fn a_store_in_a_dominating_block_is_not_repeated() {
    let src = format!(
        "{SPAN}fn make(a: Int, b: Int, s: String) -> Int {{
  let k = a * b
  let first = Span {{ file: k, at: a, name: s }}
  if a < b {{
    let second = Span {{ file: k, at: b, name: s }}
    second.file + second.at + first.at
  }} else {{
    let third = Span {{ file: a, at: k, name: s }}
    third.at + first.file
  }}
}}
fn main() effects {{ Console }} {{
  println(make(3, 5, \"x\"))
  println(make(5, 3, \"y\"))
}}\n"
    );
    agree(&src);
    // Core optimizations may scalarize the records, so count without them.
    let count = |c| raw_with(&src, c, "heap-calls").elided_syncs();
    assert_eq!((count(OFF), count(OPS)), (0, 0));
    assert!(count(SYNC) >= 3, "{}", count(SYNC));
}

#[test]
fn a_store_on_one_side_does_not_reach_the_merge() {
    let seen = agree(&format!(
        "{SPAN}fn pick(c: Bool, k: Int, s: String) -> Int {{
  let x = k * 7
  let mut n = 0
  if c {{
    let a = Span {{ file: x, at: k, name: s }}
    n = a.file
  }}
  let b = Span {{ file: x, at: k, name: s }}
  b.file * 100 + b.at + n
}}
fn main() effects {{ Console }} {{
  for i in 0..<4 {{ println(pick(i % 2 == 0, i + 1, \"m\")) }}
}}\n"
    ));
    assert_eq!(seen[0].output, "708\n1402\n2124\n2804\n");
}

#[test]
fn a_handler_does_not_inherit_stores_made_after_the_trap() {
    // The handler builds a record from `x`. The guarded block stores `x`
    // only after the indexing that fails.
    let src = format!(
        "{SPAN}fn guarded(a: Array[Int], i: Int, s: String) -> Int effects {{ Console }} {{
  let x = i * 11
  defer {{ println(span(x, i, s)) }}
  let v = a[i]
  let r = Span {{ file: x, at: v, name: s }}
  println(r)
  r.file
}}
fn main() effects {{ Console }} {{
  println(guarded([5, 6, 7], 2, \"ok\"))
  println(guarded([5, 6, 7], 3, \"bad\"))
}}\n"
    );
    let seen = agree(&src);
    let d = seen[0].error.as_ref().unwrap();
    assert_eq!(
        (d.code, d.message.as_str()),
        ("SHK-R007", "index 3 out of bounds for length 3")
    );
    assert!(seen[0].output.contains("33"), "{}", seen[0].output);
}

#[test]
fn a_cold_diagnostic_store_is_not_carried() {
    // The first failing index leaves its Slot written only on the failure
    // edge. The second one must write it again for its own message.
    for (first, second, message) in [
        ("[1, 2, 3]", "[4]", "index 2 out of bounds for length 1"),
        ("[1]", "[4, 5, 6]", "index 2 out of bounds for length 1"),
    ] {
        let seen = agree(&format!(
            "fn both(a: Array[Int], b: Array[Int], k: Int) -> Int {{
  let i = k * 2
  let x = a[i]
  if x > 0 {{ x + b[i] }} else {{ b[i + 1] }}
}}
fn main() {{ let r = both({first}, {second}, 1) }}\n"
        ));
        assert_eq!(seen[0].error.as_ref().unwrap().message, message);
    }
    let seen = agree(&format!(
        "{SPAN}fn equal(k: Int, c: Bool, s: String) -> Int {{
  let x = k * 3
  let y = k + 4
  let r = if c {{ span(x, 0, s).file }} else {{ 0 }}
  assert x == y
  r
}}
fn main() effects {{ Console }} {{ println(equal(2, false, \"a\")); println(equal(3, false, \"b\")) }}\n"
    ));
    assert_eq!(seen[0].output, "0\n");
    let message = &seen[0].error.as_ref().unwrap().message;
    assert!(message.contains("left: 9, right: 7"), "{message}");
}

#[test]
fn loop_values_are_stored_again_after_redefinition() {
    let src = format!(
        "{SPAN}fn walk(n: Int, s: String) -> Int {{
  let mut acc = 1
  for i in 0..<n {{
    let outer = span(i, acc, s)
    for j in 0..<3 {{
      let inner = Span {{ file: i, at: j + acc, name: s }}
      acc = (acc + inner.file * inner.at + outer.at) % 9973
    }}
    acc += outer.file
  }}
  acc
}}
fn main() effects {{ Console }} {{ println(walk(7, \"w\")) }}\n"
    );
    agree(&src);
    assert!(raw_with(&src, SYNC, "heap-calls").elided_syncs() > 0);
}

#[test]
fn projections_keep_owners_and_views() {
    let seen = agree(
        "struct Leaf { name: String, n: Int }
struct Node { left: Leaf, right: Leaf, tags: Array[String], pick: Option[String], z: Option[Int] }
fn text(o: Option[String]) -> String { match o { Some(s) => s, None => \"none\" } }
fn number(o: Option[Int]) -> Int { match o { Some(n) => n, None => 7 } }
fn swap(n: Node) -> Node { Node { left: n.right, right: n.left, tags: n.tags, pick: n.pick, z: n.z } }
fn pair(a: Array[String]) -> (Array[String], Array[String]) { (a.push(\"q\"), a) }
fn main() effects { Console } {
  let node = Node { left: Leaf { name: \"l\", n: 1 }, right: Leaf { name: \"r\", n: 2 },
    tags: [\"a\", \"b\", \"c\"], pick: Some(\"p\"), z: Some(4) }
  let s = swap(swap(swap(node)))
  println(s)
  println(s.left == node.right)
  let view = s.tags.view(1, 3)
  println(view[0] + view[1])
  let (more, same) = pair(s.tags)
  println(more[3] + same[2])
  let nested = [[\"x\"], more, same]
  println(nested[1][3] + nested[2][0])
  let say = fn(k: Int) { node.left.name + s.tags[k] + nested[k][0] }
  println(say(0) + say(2))
  let options = [Some(\"some\"), None]
  let numbers = [Some(3), None]
  println(text(options[0]) + text(options[1]))
  println(number(numbers[0]) + number(numbers[1]))
}\n",
    );
    assert!(
        seen[0].counts.opcode_count > seen[2].counts.opcode_count + 15,
        "{} -> {}",
        seen[0].counts.opcode_count,
        seen[2].counts.opcode_count
    );
}

#[test]
fn a_failed_index_reports_the_index_and_unwinds() {
    for k in ["3", "0 - 1", "9223372036854775807"] {
        let seen = agree(
            &format!(
                "struct Item {{ name: String }}
fn pick(items: Array[Item], k: Int, tag: String) -> String effects {{ Console }} {{
  let own = tag + \"!\"
  defer {{ println(own + k.to_string_radix(10)) }}
  errdefer {{ println(own) }}
  let first = items[0]
  let at = k - items.len() + 3
  let item = items[at]
  first.name + item.name + own
}}
fn main() effects {{ Console }} {{
  let items = [Item {{ name: \"a\" }}, Item {{ name: \"b\" }}, Item {{ name: \"c\" }}]
  println(pick(items, 2, \"ok\"))
  println(pick(items, {k}, \"bad\"))
}}\n"
            )
            .replace(" + k.to_string_radix(10)", ""),
        );
        let d = seen[0].error.as_ref().unwrap();
        assert_eq!(d.code, "SHK-R007", "{d:?}");
        assert!(d.message.ends_with("out of bounds for length 3"), "{d:?}");
    }
    // An empty array has no element, so its owner is not read.
    let seen = agree(
        "fn at(a: Array[String], k: Int) -> String { a[k] }
fn main() effects { Console } { println(at([\"x\"], 0)); println(at([], 0)) }\n",
    );
    assert_eq!(seen[0].output, "x\n");
}

#[test]
fn the_same_operand_twice_moves_once() {
    let seen = agree(
        "struct Two { a: Array[String], b: Array[String] }
struct Wrap { w: Array[Array[String]] }
fn two(x: Array[String]) -> Two { Two { a: x, b: x } }
fn list(x: Array[String]) -> Array[Array[String]] { [x, x] }
fn twice(s: String) -> String { let t = s + \"-\"; t + t }
fn equal(s: String) -> Bool { s == s }
fn deeper(w: Wrap, k: Int) -> Array[String] { w.w[k] }
fn main() effects { Console } {
  let t = two([\"m\", \"n\"])
  println(t.a.push(\"o\"))
  println(t.b)
  let l = list(t.a)
  println(l[0].push(l[1][1]))
  println(l)
  println(twice(\"ab\"))
  println(equal(twice(\"\")))
  println(deeper(Wrap { w: l }, 1))
}\n",
    );
    assert!(seen[0].output.contains("ab-ab-"), "{}", seen[0].output);
}

#[test]
fn string_equality_matches_the_generic_comparison() {
    let mut src = String::from(
        "fn eq(a: String, b: String) -> Bool { a == b }\nfn main() effects { Console } {\n",
    );
    let words = [
        "", "a", "b", "ab", "abc", "abd", "雪", "雪月", "aa\\0b", "aa\\0c",
    ];
    for a in words {
        for b in words {
            src += &format!(
                "  println(eq(\"{a}\", \"{b}\"))\n  println(\"{a}\" + \"x\" != \"{b}\" + \"x\")\n"
            );
        }
    }
    src += "}\n";
    let seen = agree(&src.replace("\\0", "\\n"));
    assert_eq!(seen[0].output.matches("true").count(), 100);
}

#[test]
fn a_projection_across_a_recursive_call_stays_valid() {
    // Every level replaces the array of the caller while the caller still
    // holds elements projected from it.
    agree(
        "struct Job { name: String, deps: Array[Int] }
struct State { jobs: Array[Job], log: Array[String] }
fn visit(state: State, k: Int) -> State {
  let job = state.jobs[k]
  let mut next = State { jobs: state.jobs.push(Job { name: job.name + \"'\", deps: [] }), log: state.log.push(job.name) }
  for d in job.deps { next = visit(next, d) }
  State { jobs: next.jobs, log: next.log.push(job.name) }
}
fn main() effects { Console } {
  let jobs = [Job { name: \"a\", deps: [1, 2] }, Job { name: \"b\", deps: [2] }, Job { name: \"c\", deps: [] }]
  let s = visit(State { jobs, log: [] }, 0)
  println(s.log)
  println(s.jobs.len())
}\n",
    );
}

/// Core lowering numbers a cleanup handler before the code it protects. An
/// optimizer may order the blocks differently, so emit the handler last.
#[test]
fn a_handler_emitted_after_its_body_stores_again() {
    use shiki_interpreter::ir::{self, BlockId, core::Exit};
    let ast = parse(&format!(
        "{SPAN}fn guarded(a: Array[Int], i: Int, s: String) -> Int effects {{ Console }} {{
  let x = i * 11
  defer {{ println(span(x, i, s)) }}
  let v = a[i]
  let r = Span {{ file: x, at: v, name: s }}
  r.file
}}
fn main() effects {{ Console }} {{
  println(guarded([5, 6, 7], 2, \"ok\"))
  println(guarded([5, 6, 7], 3, \"bad\"))
}}\n"
    ))
    .unwrap();
    let mut core = ir::lower_checked_to_core(&check(&ast).unwrap()).unwrap();
    let f = core
        .functions
        .iter_mut()
        .find(|f| f.signature.item.name == "guarded")
        .unwrap();
    let handler = f.blocks.iter().find_map(|b| b.unwind).unwrap().0;
    let last = f.blocks.len() - 1;
    assert!(0 < handler && handler < last);
    f.blocks.swap(handler, last);
    let rename = |b: &mut BlockId| {
        if b.0 == handler {
            b.0 = last;
        } else if b.0 == last {
            b.0 = handler;
        }
    };
    for b in &mut f.blocks {
        b.unwind.iter_mut().for_each(rename);
        match &mut b.terminator.as_mut().unwrap().kind {
            Exit::Jump(e) => rename(&mut e.target),
            Exit::Return(_) | Exit::Resume => {}
            other => panic!("{other:?}"),
        }
    }
    let verified = ir::verify(&core).unwrap();
    for config in [OFF, SYNC, BOTH] {
        let seen = run(&jit::compile_verified_with_config(&verified, config).unwrap());
        assert_eq!(seen.error.unwrap().code, "SHK-R007");
        assert_eq!(
            seen.output,
            "Span { at: 2, file: 22, name: \"ok\" }\n22\nSpan { at: 3, file: 33, name: \"bad\" }\n"
        );
    }
}

#[test]
fn differentiated_variants_and_dynamic_methods_agree() {
    agree(
        r#"
fn main() effects { Console } {
  let g = [2.0,3.0].grad(fn(p: Array[F64]) { p[0] * p[1] })
  let other: Result[Array[F64], String] = Ok([3.0, 2.0])
  println((g == other, other == g))
  println([1.0].hvp(fn(p: Array[F64]) { p[0] }, [1.0, 2.0]))
  println(0.0.value_and_grad(fn(x: F64) { x.sqrt() }))
  let cap = Some(3.0)
  println(3.0.grad(fn(x: F64) { if Some(x) == cap { x * x } else { x } }))
}
"#,
    );
    agree(
        r#"
trait Shape { fn area(self: Self) -> F64 }
struct Square { side: F64 }
impl Shape for Square { fn area(self: Self) -> F64 { self.side * self.side } }
fn area_of(x: F64) -> F64 {
  let s: dyn Shape = Square { side: x }
  s.area()
}
fn main() effects { Console } {
  println((area_of(3.0), 3.0.grad(area_of), 3.0.hvp(area_of, 2.0)))
}
"#,
    );
}

#[test]
fn differentiated_options_compare_nested_values_and_sort_in_both_orders() {
    use shiki_interpreter::ir::prelude;
    // Option has no < or cmp method. sorted() uses the total comparator
    // for a mixture of captured tags/immediates and newly boxed values.
    let src = r#"
struct Boxed { items: Array[Option[F64]] }
fn main() effects { Console } {
  let cap = Boxed { items: [None, Some(3.0)] }
  println(3.0.grad(fn(x: F64) {
    let b = Boxed { items: [None, Some(x)] }
    let low = Some(x - 1.0)
    let high = Some(x + 1.0)
    let a = [high, cap.items[1], cap.items[0], low].sorted()
    let c = [low, cap.items[0], cap.items[1], high].sorted()
    if b == cap && cap == b && a == c && a == [None, low, Some(x), high] { x*x } else { x }
  }))
}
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
    assert_eq!(expected, b"Ok(6)\n");
    for config in [OFF, SYNC, OPS, BOTH] {
        let seen = run(&jit::compile_with_config(&checked, config).unwrap());
        assert!(seen.error.is_none(), "{:?}", seen.error);
        assert_eq!(seen.output.as_bytes(), expected);
    }
}

#[test]
fn differentiated_handlers_and_traps_keep_their_call_paths() {
    agree(
        r#"
effect Scale(x: F64) -> F64
fn loss(x: F64) -> F64 {
  Scale.handle(fn() effects { Scale } { Scale(x * x) }, fn(y: F64) { x * y })
}
fn main() effects { Console } {
  println((loss(2.0), 2.0.grad(loss), 2.0.hvp(loss, 3.0)))
}
"#,
    );
    agree(
        r#"
fn inner(x: F64, i: Int) -> F64 { [x][i] }
fn outer(x: F64) -> F64 { inner(x, 1) }
fn main() effects { Console } { println(1.0.grad(outer)) }
"#,
    );
}

#[test]
fn nested_differentiation_preserves_captures_and_releases_both_tapes() {
    agree(
        r#"
fn inner(x: F64) -> F64 {
  match x.grad(fn(y: F64) { y * y }) { Ok(g) => g, Err(_) => 0.0 }
}
fn main() effects { Console } {
  println(2.0.grad(inner))
  println(2.0.grad(fn(x: F64) {
    match 3.0.grad(fn(y: F64) { x * y * y }) { Ok(g) => x * g, Err(_) => 0.0 }
  }))
  println(3.0.grad(fn(x: F64) {
    match x.value_and_grad(fn(y: F64) { x*y*y + y*x*x }) {
      Ok(pair) => pair.0 + x * pair.1,
      Err(_) => 0.0
    }
  }))
  println(3.0.grad(fn(x: F64) {
    match x.grad(fn(t: F64) { t*t*t }) {
      Ok(y) => match y.grad(fn(z: F64) { z*z*x }) { Ok(g) => g, Err(_) => 0.0 },
      Err(_) => 0.0
    }
  }))
  println(2.0.grad(fn(x: F64) {
    match x.grad(inner) { Ok(g) => g, Err(_) => 0.0 }
  }))
  println(2.0.grad(fn(x: F64) {
    match x.grad(fn(y: F64) { [y][1] }) { Ok(g) => g, Err(_) => 0.0 }
  }))
}
"#,
    );
}

#[test]
fn differentiated_aggregates_keep_their_shape_and_aliases() {
    agree(
        r#"
struct P { pair: (F64, Array[F64]), w: Tensor[F64, 2] }
fn loss(p: P) -> F64 { p.pair.0 * p.pair.1[1] + (p.w * p.w).sum() }
fn main() effects { Console } {
  let p = P { pair: (3.0, [4.0, 5.0]), w: Tensor[F64, 2]([1.0, 2.0]) }
  println(p.value_and_grad(loss))
  println(p.hvp(loss, p))
  println(p)
  println(p.w.grad(fn(x: Tensor[F64, 2]) { (x * x.stop_gradient()).sum() }))
  println(2.0.second_derivative(fn(x: F64) { x * x * x.stop_gradient() }))
}
"#,
    );
}

#[test]
fn packed_arrays_on_a_tape_keep_the_runtime_decoder() {
    // An AD body keeps F64 values in Slots, although the constant arrays
    // they come from are packed.
    agree(
        "fn main() effects { Console } {
  let weights = [0.5, 1.5, 2.5]
  println(2.0.grad(fn(x: F64) { x * weights[0] + x * x * weights[2] }))
  println(2.0.grad(fn(x: F64) { let parts = [x, x * weights[1]]; parts[0] * parts[1] }))
}\n",
    );
}

#[test]
fn values_without_an_owner_are_built_in_place() {
    let src = "enum Color { Red, Green, Blue }
struct Car { color: Color, age: Option[Int], sign: Option[String] }
fn next(c: Color) -> Color { match c { Color.Red => Color.Green, Color.Green => Color.Blue, Color.Blue => Color.Red } }
fn half(n: Int) -> Option[Int] { if n % 2 == 0 { Some(n / 2) } else { None } }
fn check(n: Int) -> Result[Int, Bool] { if n > 2 { Ok(n) } else { Err(n == 1) } }
fn flag(n: Int) -> Option[Bool] { if n > 1 { Some(n == 2) } else { None } }
fn sign(n: Int) -> Option[String] { if n == 1 { Some(\"one\") } else { None } }
fn letter(n: Int) -> Option[Char] { if n < 3 { Some('雪') } else { None } }
fn ratio(n: Int) -> Option[F64] { if n < 2 { Some(n.to_f64() / 4.0) } else { None } }
fn main() effects { Console } {
  let mut c = Color.Red
  let mut cars: Array[Car] = []
  for i in 0..<4 {
    println(half(i))
    println(check(i))
    println(flag(i))
    println(letter(i))
    println(ratio(i))
    println(c == Color.Blue)
    let add = fn(k: Int) { k + i }
    let name = fn(s: String) { match sign(i) { Some(t) => t + s, None => s } }
    println(name(\"!\") + name(\"?\"))
    println(add(add(1)))
    cars = cars.push(Car { color: c, age: half(i), sign: sign(i) })
    c = next(c)
  }
  println(cars)
  println(cars[0].color == cars[3].color)
}\n";
    agree(src);
    // Without a frame (#610), `half` and `flag` build their options in
    // registers. Give them one to count the operations of this pass.
    let calls = |config| {
        use shiki_interpreter::ir::{self, opt::OptConfig};
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap();
        let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
        let opt = OptConfig::from_disable_list("composite-calls").unwrap();
        let verified = ir::opt::verify_native(&mut core, &opt).unwrap();
        let jit = jit::compile_verified_with_opt(&verified, config, &opt).unwrap();
        run(&jit).counts.opcode_count
    };
    let (off, on) = (calls(OFF), calls(OPS));
    // Color now uses the direct scalar path even with value-ops disabled.
    // Keep a ceiling on the total and check the remaining option savings.
    assert!(off <= 96 && off > on + 20, "{off} -> {on}");
}

/// The standard library checks the range first. Put the bare operation into
/// Core to reach its own diagnostic.
#[test]
fn an_invalid_scalar_reports_like_the_runtime() {
    use shiki_interpreter::ir::{self, ValueId, core::Op, intrinsic::Intrinsic};
    let ast = parse(
        "fn code(n: Int, s: String) -> Int effects { Console } {
  let k = n - 1
  defer { println(s + \"!\") }
  let c = 'a'
  println(c)
  k
}
fn main() effects { Console } {
  for n in [55296, 57345, 1114112, 4] { println(code(n, \"end\")) }
}\n",
    )
    .unwrap();
    for (replace, message) in [
        ("-4", "invalid Unicode scalar"),
        ("55297", "invalid Unicode scalar"),
        ("57344", "invalid Unicode scalar"),
        ("1114113", "invalid Unicode scalar"),
    ] {
        let mut core = ir::lower_checked_to_core(&check(&ast).unwrap()).unwrap();
        let last: i64 = replace.parse().unwrap();
        let mut decremented = ValueId(0);
        for i in core
            .functions
            .iter_mut()
            .flat_map(|f| &mut f.blocks)
            .flat_map(|b| &mut b.instructions)
        {
            match &mut i.op {
                Op::CheckedSub(..) => decremented = i.result.id,
                Op::Literal(ir::Literal::Char('a')) => {
                    i.op = Op::Intrinsic(Intrinsic::CharFrom, vec![decremented]);
                }
                Op::Literal(ir::Literal::Int(n)) if *n == 4 => *n = last,
                _ => {}
            }
        }
        // A literal cannot fail, so it was lowered outside the handler.
        let code = core
            .functions
            .iter_mut()
            .find(|f| f.signature.item.name == "code")
            .unwrap();
        let at = |op: &Op| matches!(op, Op::Intrinsic(Intrinsic::CharFrom, _));
        let b = &mut code.blocks[0].instructions;
        let moved = b.remove(b.iter().position(|i| at(&i.op)).unwrap());
        let body = code.blocks.iter_mut().find(|b| b.unwind.is_some());
        body.unwrap().instructions.insert(0, moved);
        let verified = ir::verify(&core).unwrap();
        let [off, on] = [OFF, BOTH]
            .map(|config| run(&jit::compile_verified_with_config(&verified, config).unwrap()));
        assert_eq!(off.output, on.output);
        assert_eq!(on.output.matches("end!").count(), 4);
        assert!(on.output.starts_with("\u{d7ff}\nend!\n55295\n\u{e000}\n"));
        let (off, on) = (off.error.unwrap(), on.error.unwrap());
        assert_eq!((off.code, off.span), (on.code, on.span));
        assert_eq!((on.message.as_str(), &off.message), (message, &on.message));
        assert_eq!(on.backtrace, off.backtrace);
    }
}

/// Scalars are ordered in registers, by the same total order as the runtime.
#[test]
fn scalar_ordering_matches_the_runtime() {
    use shiki_interpreter::ir::{self, core::Op, intrinsic::Intrinsic};
    // The source language cannot write these bits. Core literals carry them.
    const BITS: [u64; 12] = [
        0x7ff8_0000_0000_0000, // +qNaN
        0xfff8_0000_0000_0000, // -qNaN
        0x7ff0_0000_0000_0001, // +sNaN
        0xfff0_0000_0000_0001, // -sNaN
        0x7fff_ffff_ffff_ffff,
        0xffff_ffff_ffff_ffff,
        0x7ff0_0000_0000_0000, // +inf
        0xfff0_0000_0000_0000, // -inf
        0x0000_0000_0000_0000,
        0x8000_0000_0000_0000,
        0x0000_0000_0000_0001,
        0x8000_0000_0000_0001,
    ];
    let marks: Vec<_> = (0..BITS.len()).map(|i| format!("{}.0", 1000 + i)).collect();
    let marks = format!("[{}]", marks.join(", "));
    for (ty, values) in [
        ("Int", "[0, 1, 0 - 1, Int.MAX, Int.MIN, 7]"),
        ("Bool", "[true, false]"),
        ("Char", "['a', 'b', '雪', '\\n']"),
        (
            "F64",
            "[0.0, -0.0, 1.5, -1.5, 1.0 / 0.0, -1.0 / 0.0, 0.0 / 0.0, 5.0e-324, -5.0e-324, 1.0e308]",
        ),
        ("F64", marks.as_str()),
    ] {
        let ast = parse(&format!(
            "fn order(a: {ty}, b: {ty}) -> Int {{ 77 }}
fn main() effects {{ Console }} {{
  let xs = {values}
  for a in xs {{ for b in xs {{ println(order(a, b)) }} }}
}}\n"
        ))
        .unwrap();
        let mut core = ir::lower_checked_to_core(&check(&ast).unwrap()).unwrap();
        let f = core
            .functions
            .iter_mut()
            .find(|f| f.signature.item.name == "order")
            .unwrap();
        let args: Vec<_> = f.blocks[0].params.iter().map(|p| p.id).collect();
        for i in &mut f.blocks[0].instructions {
            if matches!(i.op, Op::Literal(ir::Literal::Int(77))) {
                i.op = Op::Intrinsic(Intrinsic::ValueCmp, args.clone());
            }
        }
        let mut placed = 0;
        for i in core
            .functions
            .iter_mut()
            .flat_map(|f| &mut f.blocks)
            .flat_map(|b| &mut b.instructions)
        {
            if let Op::Literal(ir::Literal::F64(bits)) = &mut i.op
                && let x @ 1000.0..2000.0 = f64::from_bits(*bits)
            {
                *bits = BITS[x as usize - 1000];
                placed += 1;
            }
        }
        let verified = ir::verify(&core).unwrap();
        let [off, on] = [OFF, BOTH]
            .map(|config| run(&jit::compile_verified_with_config(&verified, config).unwrap()));
        assert!(off.error.is_none() && off.output.contains("-1"));
        assert_eq!(off.output, on.output, "{ty}");
        if values == marks {
            assert_eq!(placed, BITS.len());
            // All NaNs are equal and greatest, and -0.0 is below 0.0.
            let order = |a: f64, b: f64| match (a.is_nan(), b.is_nan()) {
                (false, false) => a.total_cmp(&b),
                (a, b) => a.cmp(&b),
            };
            let expected: String = BITS
                .iter()
                .flat_map(|&a| BITS.map(|b| order(f64::from_bits(a), f64::from_bits(b))))
                .map(|o| format!("{}\n", o as i32))
                .collect();
            assert_eq!(on.output, expected);
        }
        assert!(on.counts.opcode_count < off.counts.opcode_count);
    }
}

const BRIDGE: &str = "struct Row { key: String, next: Array[Int], n: Int }
fn find(rows: Array[Row], key: String) -> Int {
  let mut i = 0
  while i < rows.len() {
    let row = rows[i]
    if row.key == key { return row.n * i }
    i += 1
  }
  0 - 1
}
fn build(a: Int, b: Int, s: String) -> Row {
  let k = a * b
  let first = Row { key: s, next: [k], n: k }
  if a < b { Row { key: s, next: first.next, n: k } } else { Row { key: s, next: [a], n: k } }
}
fn main() effects { Console } { println(find([build(1, 2, \"a\"), build(4, 3, \"b\")], \"b\")) }\n";

/// Uses of a runtime entry point in machine code. A COFF object loads the
/// address of an import from one `.refptr` stub: the code refers to the stub,
/// and only the stub, which is data, refers to the import itself.
fn calls(bytes: &[u8], name: &str) -> usize {
    use object::{Object, ObjectSection, ObjectSymbol, RelocationTarget, SectionKind};
    let file = object::File::parse(bytes).unwrap();
    file.sections()
        .filter(|s| s.kind() == SectionKind::Text)
        .flat_map(|s| s.relocations())
        .filter(|(_, r)| match r.target() {
            RelocationTarget::Symbol(id) => {
                let symbol = file.symbol_by_index(id).unwrap();
                let target = symbol.name().unwrap();
                let target = target.strip_prefix(".refptr.").unwrap_or(target);
                target.trim_start_matches('_') == name
            }
            _ => false,
        })
        .count()
}

/// The object of the shipped Stage 2 route: relocations per runtime entry
/// point, and Slot kind stores in the final CLIF.
fn bridge() -> (usize, usize, usize, usize) {
    let ast = parse(BRIDGE).unwrap();
    let checked = check(&ast).unwrap();
    let core = shiki_interpreter::ir::lower_checked_to_core_with(
        &checked,
        shiki_interpreter::ir::Extensions::NATIVE,
    )
    .unwrap();
    let mut clif = String::new();
    let bytes = shiki_interpreter::native_codegen::bridge_object(
        &shiki_interpreter::ir::verify(&core).unwrap(),
        |_, _| Ok(vec![0; 16]),
        Some(&mut clif),
        false,
        false,
    )
    .unwrap();
    let count = |bytes: &[u8]| {
        let [value, project, text_eq] = ["shiki_rt_value", "shiki_rt_project", "shiki_rt_text_eq"]
            .map(|name| calls(bytes, name));
        (value, project + text_eq)
    };
    let (generic, dedicated) = count(&bytes);
    // The COFF writer reaches imports through stubs. Check it on every
    // x86-64 host, not only on Windows.
    #[cfg(all(target_arch = "x86_64", not(target_vendor = "apple")))]
    assert_eq!(
        count(
            &shiki_interpreter::native_codegen::msvc_bridge_object(
                &shiki_interpreter::ir::verify(&core).unwrap(),
                |_, _| Ok(vec![0; 16]),
                false,
            )
            .unwrap()
        ),
        (generic, dedicated)
    );
    let stores = clif
        .lines()
        .filter(|l| l.contains("+8") && l.trim().starts_with("store"))
        .count();
    (generic, dedicated, stores, calls(&bytes, "shiki_rt_frame"))
}

#[test]
fn the_stage2_bridge_object_uses_both_passes() {
    const CHILD: &str = "SHIKI_TEST_BRIDGE";
    if std::env::var_os(CHILD).is_some() {
        println!("bridge={:?}", bridge());
        return;
    }
    // The route reads its configuration from the environment. Use one
    // process per configuration instead of changing the shared environment.
    let with = |disable: &str, heap: bool| {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "the_stage2_bridge_object_uses_both_passes",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env(
                "SHIKI_OPT_DISABLE",
                if heap { "none" } else { "heap-calls" },
            )
            .env("SHIKI_NATIVE_OPT_DISABLE", disable)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let line = text
            .split("bridge=(")
            .nth(1)
            .unwrap_or_else(|| panic!("{text}"));
        let n: Vec<usize> = line
            .split(')')
            .next()
            .unwrap()
            .split(", ")
            .map(|n| n.parse().unwrap())
            .collect();
        (n[0], n[1], n[2], n[3])
    };
    // Preserve the independent Slot pass audit. With #770 enabled,
    // find() no longer has a Slot frame to synchronize.
    let off = with("slot-sync,value-ops", false);
    let sync = with("value-ops", false);
    let ops = with("slot-sync", false);
    let both = with("", false);
    let direct = with("", true);
    assert!(direct.3 < both.3, "{direct:?} {both:?}");
    eprintln!("{off:?} {sync:?} {ops:?} {both:?}");
    assert_eq!((off.1, sync.1), (0, 0));
    assert!(sync.0 == off.0 && sync.2 < off.2, "{off:?} {sync:?}");
    assert!(ops.0 < off.0 && ops.1 > 0, "{off:?} {ops:?}");
    assert!(both.0 == ops.0 && both.2 < ops.2, "{ops:?} {both:?}");
}

#[test]
fn rows_keep_nested_views_alive_after_replacement() {
    agree(
        r#"struct Point { label: String, x: Int }
struct Node { left: Point, right: Point }
fn pick(row: Node) -> String { row.left.label + row.right.label }
fn main() effects { Console } {
  let a = Point { label: "a", x: 1 }
  let b = Point { label: "b", x: 2 }
  let mut nodes = [Node { left: a, right: b }, Node { left: b, right: a }]
  let old = nodes[1]
  nodes[1] = Node { left: a, right: a }
  println(pick(old) + pick(nodes[1]))
  let mut more = nodes.push(Node { left: b, right: b })
  more[2] = Node { left: b, right: a }
  println(more.view(1, 3)[1].left.x)
  println(nodes)
  let mut xs = [Some(""), None, Some("xyz")]
  let ys = xs
  xs[0] = Some("foo")
  println(ys)
  println(xs)
}
"#,
    );
}

#[test]
fn fused_text_allocates_one_result_and_copies_each_byte_once() {
    for (expr, expected, allocs) in [
        (r#""id" + (0 - 1).to_string()"#, "id-1", 1),
        (r#"Int.MIN.to_string() + "雪""#, "-9223372036854775808雪", 1),
        // Literals join at compile time (#1148).
        (r#""" + ("" + "")"#, "", 0),
        (r#""ab" + ("中" + "🐇") + "e""#, "ab中🐇e", 0),
        (
            r#"Int.MAX.to_string() + ":" + 0.to_string() + ":" + 0.25.to_string()"#,
            "9223372036854775807:0:0.25",
            1,
        ),
    ] {
        let src = format!("fn main() effects {{ Console }} {{ println({expr}) }}");
        for seen in agree(&src) {
            assert_eq!(seen.output, format!("{expected}\n"));
            assert_eq!(seen.counts.alloc_count, allocs, "{expr}");
            assert_eq!(seen.counts.copy_bytes, allocs * expected.len(), "{expr}");
        }
    }
}

#[test]
fn fused_text_preserves_aliases_effects_and_traps() {
    let src = r#"fn mark(n: Int) -> Int effects { Console } { println(n); n }
fn main() effects { Console } {
  let shared = "雪" + mark(1).to_string()
  let snapshot = shared + ":" + shared
  println(shared + mark(2).to_string() + (snapshot + mark(3).to_string()))
  println(shared)
  println("a" + mark(4).to_string() + (1 / mark(0)).to_string() + mark(5).to_string())
}"#;
    for seen in agree(src) {
        assert!(seen.error.is_some());
        assert_eq!(seen.output, "1\n2\n3\n雪12雪1:雪13\n雪1\n4\n0\n");
    }
}

/// #1144. The arms own their payloads and literals as after single tests.
#[test]
fn jump_tables_keep_ownership() {
    let seen = agree(
        "enum Shape { Dot, Line(Int), Named(String, Int), Many(Array[String]) }
fn area(s: Shape) -> String { match s { Shape.Dot => \"dot\", Shape.Line(n) => if n > 2 { \"long\" } else { \"short\" }, Shape.Named(t, _) => t, Shape.Many(xs) => xs[1] } }
fn some_arms(s: Shape, k: String) -> String { match s { Shape.Many(xs) => xs[0], Shape.Dot => k, Shape.Named(t, n) if n > 2 => t + k, _ => \"other\" } }
fn table(n: Int, s: String) -> String {
  match n { -5 => s, -4 => \"a\", -3 => s + s, -2 => \"c\", -1 => \"d\", 0 => \"e\", 1 => \"f\", 2 => \"g\", 3 => \"h\", 4 => s, 5 => \"i\", 6 => \"j\", 8 => \"k\", 9 => \"l\", 10 => \"m\", 11 => \"n\", 40 => \"o\", 7 if s == \"s\" => \"p\", _ => s + \"q\" }
}
fn early(n: Int, s: String, t: String) -> String { match n { 0 => s, 1 => t + s, 2 => t, 3 => \"d\", 4 => \"e\", 5 => \"f\", 6 => \"g\", 7 => \"h\", 8 => \"i\", 9 => \"j\", 10 => \"k\", 11 => \"l\", 12 => \"m\", 13 => \"n\", 14 => \"o\", 15 => \"p\", 16 => \"q\", 17 => \"r\", 18 => \"s\", 19 => \"t\", _ => \"z\" } }
fn run(code: Array[Int]) -> Int {
  let mut acc = 0
  for op in code {
    match op { 0 => continue, 1 => { acc += 1 }, 2 => { acc += 2 }, 3 => { acc *= 3 }, 4 => { acc -= 4 }, 5 => { acc += 5 }, 6 => break, 7 => { acc += 7 }, 8 => { acc += 8 }, 9 => return acc, 10 => {}, 11 => { acc += 11 }, 12 => { acc += 12 }, 13 => { acc += 13 }, 14 => { acc += 14 }, 15 => { acc += 15 }, 16 => { acc += 9 / (acc - 100) }, _ => { acc = -acc } }
    acc += 100
  }
  acc + 1
}
fn main() effects { Console } {
  for s in [Shape.Dot, Shape.Line(1), Shape.Line(3), Shape.Named(\"n\", 2), Shape.Named(\"m\", 3), Shape.Many([\"x\", \"y\"])] { println(area(s)); println(some_arms(s, \"k\")) }
  for n in -7..<14 { println(table(n, \"s\")) }
  for n in [39, 40, 41, 4294967296, 4294967301, 9223372036854775807, -9223372036854775807] { println(table(n, \"t\")) }
  for n in 0..<22 { println(early(n, \"s\" + n.to_string(), \"t\" + n.to_string())) }
  println(run([1, 0, 2, 3, 17, 6, 1]))
  println(run([5, 4, -1, 9, 1]))
  println(run([10, 16]))
}\n",
    );
    assert_eq!(seen[0].error.as_ref().unwrap().code, "SHK-R002");
}

/// A literal dies on an ordinary edge, on a failure, in a handler and as an
/// argument. Its owner is static, so no count may change.
#[test]
fn text_literals_die_on_every_path() {
    let source = "struct Row { name: String, tags: Array[String] }
fn pick(c: Bool, s: String) -> String { if c { \"left\" } else { s } }
fn keep(xs: Array[String], i: Int) -> String effects { Console } {
  let head = \"head\"
  defer { println(head) }
  let tail = \"tail\"
  let x = xs[i]
  if x == tail { return head }
  tail + x
}
fn loops(n: Int) -> String {
  let mut a = \"a\"
  let mut b = \"b\"
  for i in 0..<n {
    let t = a
    a = b
    b = if i % 3 == 0 { \"c\" } else { t }
  }
  a + b
}
fn main() effects { Console } {
  println(pick(true, \"x\") + pick(false, \"right\"))
  for n in 0..<6 { println(loops(n)) }
  let row = Row { name: \"\", tags: [\"p\", \"p\", pick(true, \"q\")] }
  println(Row { name: \"new\", tags: row.tags })
  println(Some(\"né\"))
  println(keep([\"tail\", \"z\"], 0))
  println(keep([\"tail\", \"z\"], 1))
  println(keep([\"tail\", \"z\"], 2))
}\n";
    let seen = agree(source);
    assert_eq!(seen[0].error.as_ref().unwrap().code, "SHK-R007");
}

/// A literal of a skipped test can have its only reader in an arm. The table
/// has to define it, whatever its type and the side of the tested literal.
#[test]
fn literals_of_skipped_tests_reach_their_arms() {
    on_a_deep_stack(|| {
        // The test for `at` defines `k`, and only its own arm reads `k`.
        let chain = |head: &str, at: usize, k: &str, read: &str, flip: bool, other: &str| {
            let arm = |i: usize| match i == at {
                true => read.to_string(),
                false => other.replace('#', &i.to_string()),
            };
            let mut body = String::new();
            for i in 0..20 {
                let bind = if i == at {
                    format!("let k = {k}\n")
                } else {
                    String::new()
                };
                let test = if flip {
                    format!("{i} == n")
                } else {
                    format!("n == {i}")
                };
                body += &format!("{bind}if {test} {{ {} }} else {{\n", arm(i));
            }
            let last = other.replace('#', "99");
            format!("{head} {{\n{body}{last}{}\n}}\n", "}".repeat(20))
        };
        let mut source = String::new();
        let mut calls = String::new();
        let mut expected = String::new();
        for flip in [false, true] {
            let side = usize::from(flip);
            for (name, ty, k, read, other, shown) in [
                // One reader in all.
                ("int", "Int", "777", "k", "#", "777"),
                ("float", "F64", "3.25", "k", "#.5", "3.25"),
                ("flag", "Bool", "true", "k", "false", "true"),
                ("char", "Char", "'k'", "k", "'z'", "k"),
                // Folding `k + 1` leaves one of two readers.
                (
                    "folded",
                    "Int",
                    "777",
                    "if m > 0 { k } else { k + 1 }",
                    "#",
                    "777",
                ),
                // The arm reads the literal that the test compares, too.
                ("same", "Int", "5", "k + m", "#", "6"),
                // A frame, because the function owns strings.
                (
                    "text",
                    "String",
                    "1001",
                    "s + k.to_string()",
                    "s + \"#\"",
                    "y:1001",
                ),
                (
                    "real",
                    "String",
                    "2.5",
                    "s + k.to_string()",
                    "s + \"#\"",
                    "y:2.5",
                ),
            ] {
                let head = format!("fn {name}{side}(n: Int, m: Int, s: String) -> {ty}");
                source += &chain(&head, 5, k, read, flip, other);
                calls += &format!("  println({name}{side}(5, 1, \"y:\"))\n");
                calls += &format!("  println({name}{side}(4, 1, \"y:\"))\n");
                expected += &format!("{shown}\n");
                expected += match ty {
                    "Int" => "4\n",
                    "F64" => "4.5\n",
                    "Bool" => "false\n",
                    "Char" => "z\n",
                    _ => "y:4\n",
                };
            }
        }
        source += &format!("fn main() effects {{ Console }} {{\n{calls}}}\n");
        // With and without the optimizations of Core.
        for seen in agree(&source) {
            assert_eq!(seen.output, expected);
        }
        for compile in [compile, compile_raw] {
            let clif = compile(&source, BOTH);
            assert!(clif.clif().contains("br_table"), "no chain became a table");
        }
    });
}

/// The copy of a function that a gradient runs keeps `F64` out of registers.
#[test]
fn literals_of_skipped_tests_reach_their_arms_in_gradients() {
    on_a_deep_stack(|| {
        let mut source = String::new();
        let mut calls = String::new();
        let mut expected = String::new();
        for (side, test) in ["n == #", "# == n"].into_iter().enumerate() {
            for (name, k, read, shown) in [
                ("float", "3.25", "x * k", "3.25"),
                ("int", "777", "x * k.to_f64()", "777"),
            ] {
                source += &format!("fn {name}{side}(n: Int, x: F64) -> F64 {{\n");
                for i in 0..18 {
                    let (bind, arm) = match i {
                        5 => (format!("let k = {k}\n"), read.to_string()),
                        _ => (String::new(), format!("x * {i}.5")),
                    };
                    let test = test.replace('#', &i.to_string());
                    source += &format!("{bind}if {test} {{ {arm} }} else {{\n");
                }
                source += &format!("x * 99.5{}\n}}\n", "}".repeat(18));
                for n in [4, 5, 17, 30] {
                    calls += &format!("  println({name}{side}({n}, 1.0))\n");
                    calls +=
                        &format!("  println(2.0.grad(fn(x: F64) {{ {name}{side}({n}, x) }}))\n");
                }
                for y in ["4.5", shown, "17.5", "99.5"] {
                    expected += &format!("{y}\nOk({y})\n");
                }
            }
        }
        source += &format!("fn main() effects {{ Console }} {{\n{calls}}}\n");
        for seen in agree(&source) {
            assert_eq!(seen.output, expected);
        }
    });
}

#[test]
fn a_dispatch_is_one_jump_and_a_literal_needs_no_call() {
    let arms =
        |n: usize, arm: &dyn Fn(usize) -> String| (0..n).map(arm).collect::<Vec<_>>().join(", ");
    let literal = |n| {
        let arms = arms(n, &|i| format!("{i} => k + {}", 3 * i));
        format!("fn f(n: Int, k: Int) -> Int {{ match n {{ {arms}, _ => k }} }}\n")
    };
    let variant = |n| {
        let names = arms(n, &|i| format!("V{i}(Int)"));
        let arms = arms(n, &|i| format!("E.V{i}(x) => x + {}", 3 * i));
        format!("enum E {{ {names} }}\nfn f(e: E) -> Int {{ match e {{ {arms} }} }}\n")
    };
    let tables = |f: String, call: &str| {
        let source = format!("{f}fn main() effects {{ Console }} {{ println({call}) }}\n");
        compile_raw(&source, BOTH)
            .clif()
            .matches("br_table")
            .count()
    };
    assert_eq!(tables(literal(15), "f(3, 4)"), 0);
    assert_eq!(tables(literal(16), "f(3, 4)"), 1);
    assert_eq!(tables(variant(2), "f(E.V1(3))"), 0);
    assert_eq!(tables(variant(3), "f(E.V1(3))"), 1);
    let operations = |body: &str| {
        let source = format!(
            "fn f() -> Int {{ {body} }}\nfn main() effects {{ Console }} {{ println(f()) }}\n"
        );
        run(&compile_raw(&source, BOTH)).counts.opcode_count
    };
    assert_eq!(operations("\"text\".byte_len()"), operations("4"));
}

// These methods live in the linked prelude. Exercise both its original
// calls and the expansions left by the native inliner.
fn prelude_runs(src: &str) -> [Seen; 2] {
    prelude_runs_until(src, false)
}

/// The same for a program that ends with a trap if `traps`.
fn prelude_runs_until(src: &str, traps: bool) -> [Seen; 2] {
    use shiki_interpreter::ir::{self, prelude};
    let ast = shiki_syntax::load_package_with(
        src,
        &[prelude::MODULE.into()],
        |_, name| (0, name.into()),
        |_, _, _| Ok(prelude::stage0().into()),
    )
    .unwrap();
    let checked = check(&ast).unwrap();
    let mut expected = vec![];
    let error = checked.run(&mut expected).err();
    assert_eq!(error.is_some(), traps, "{error:?}");
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let raw = ir::verify(&core).unwrap();
    let a = jit::compile_verified_with_opt(&raw, BOTH, &ir::opt::OptConfig::none()).unwrap();
    let b = jit::compile_with_config(&checked, BOTH).unwrap();
    [a, b].map(|jit| {
        let seen = run(&jit);
        let key = |d: &Option<Diagnostic>| d.as_ref().map(|d| (d.code, d.span, d.message.clone()));
        assert_eq!(key(&seen.error), key(&error));
        assert_eq!(seen.output.as_bytes(), expected);
        seen
    })
}

#[test]
fn tuple_key_stability_and_signed_order() {
    let seen = prelude_runs(
        r#"
fn main() effects { Console } {
  let keys = [(Int.MIN, Int.MAX), (0, -1), (0, 0), (Int.MAX, Int.MIN), (0, -1), (-1, 1)]
  let mut xs = [-1]
  for i in 0..<97 { xs = xs.push(i) }
  let shared = xs[1..<98]
  let sorted = shared.sort_by_key(fn(i: Int) { keys[i % keys.len()] })
  println(sorted)
  println(shared[96])
  println(keys[1] == keys[4])
  println(keys[1] != keys[2])
  println(keys[0] == keys[3])
  println(["abcdefghz", "abcdefghb", "abcdefghb", "abcdefghx", "abcdefghy"].sorted())
}
"#,
    );
    for result in seen {
        assert!(result.output.starts_with("[0, 6, 12, 18, "));
        assert!(result.output.contains("\n96\ntrue\ntrue\nfalse\n"));
    }
}

#[path = "support/tuple_sort_program.rs"]
mod tuple_sort_program;

#[test]
fn scalar_pair_keys_sort_like_the_evaluator() {
    for seen in prelude_runs_until(&tuple_sort_program::sorts(), true) {
        assert_eq!(seen.error.unwrap().code, "SHK-R007");
    }
}

#[test]
fn tuple_word_equality_keeps_float_and_reference_semantics() {
    agree(
        r#"
fn main() effects { Console } {
  let xs = [(true, 'λ', 1), (true, 'λ', 1), (false, 'λ', 1)]
  println(xs[0] == xs[1])
  println(xs[1] != xs[2])
  let floats = [(1, 0.0), (1, -0.0)]
  println(floats[0] == floats[1])
  let refs = [(1, "a"), (1, "ab")]
  println(refs[0] != refs[1])
  println(xs[0] == xs[3])
}
"#,
    );
}

#[test]
fn char_text_and_bulk_collection_preserve_views_and_aliases() {
    let seen = prelude_runs(
        r#"
fn main() effects { Console } {
  let mut xs = ['!', 'A', '\u{0}', 'é', 'λ', '雪', '😀', '\u{10ffff}', '?']
  let shared = xs[1..<8]
  xs[1] = 'B'
  let text = shared.iter().collect_string()
  let mut out = ""
  for i in 0..<shared.len() { out += shared[i].to_string() }
  let saved = out
  out += xs[1].to_string()
  println(text)
  println(saved)
  println(out + ":" + text.byte_len().to_string() + xs[0].to_string())
  println(xs[2..<2].iter().collect_string())
  println(shared.iter().map(fn(c: Char) { if c == 'A' { 'Z' } else { c } }).collect_string())
}
"#,
    );
    let text = "A\0éλ雪😀\u{10ffff}";
    for result in seen {
        assert_eq!(
            result.output,
            format!("{text}\n{text}\n{text}B:17!\n\nZ{}\n", &text[1..])
        );
    }
}

#[test]
fn char_text_does_not_allocate_per_element() {
    for result in prelude_runs(
        r#"
fn main() effects { Console } {
  let xs = ['a', 'β', '漢', '😀', 'a', 'β', '漢', '😀']
  println(xs.iter().collect_string())
  let mut s = ""
  for i in 0..<64 { s += xs[i % 8].to_string() }
  println(s.byte_len())
}
"#,
    ) {
        assert_eq!(result.output, "aβ漢😀aβ漢😀\n160\n");
        assert!(
            result.counts.alloc_count <= 4,
            "{}",
            result.counts.alloc_count
        );
    }
}

#[test]
fn tuple_equality_avoids_detached_rows_in_a_loop() {
    let src = r#"
fn compare(xs: Array[(Int, Int)], n: Int) -> Int {
  let mut count = 0
  for i in 0..<n {
    if xs[i % 3] == xs[(i + 1) % 3] { count += 1 }
  }
  count
}
fn main() effects { Console } {
  println(compare([(0, 1), (0, 1), (0, 2)], 300))
}
"#;
    for seen in agree(src) {
        assert_eq!(seen.output, "100\n");
        assert!(seen.counts.alloc_count < 10, "{}", seen.counts.alloc_count);
        assert!(
            seen.counts.opcode_count < 30,
            "{}",
            seen.counts.opcode_count
        );
    }
}

// #1189. Unlike dedicated projection helpers, these stores deliberately
// remove reference traffic. Compare observable results and check the RC
// balance in run(), then require the fast path to do less actual work.
#[test]
fn compact_row_stores_skip_rebuilds_and_preserve_children() {
    let src = include_str!("support/row_stores.shiki");
    let mut output = vec![];
    check(&parse(src).unwrap())
        .unwrap()
        .run(&mut output)
        .unwrap();
    for build in [compile, compile_raw] {
        for config in [OFF, SYNC, OPS, BOTH] {
            let seen = run(&build(src, config));
            assert!(seen.error.is_none(), "{:?}", seen.error);
            assert_eq!(seen.output.as_bytes(), output);
        }
    }
    let [slow, fast] = [SYNC, BOTH].map(|config| run(&compile(src, config)).counts);
    // Both write a joined pair of updates once (#1269).
    assert!(fast.copy_bytes <= slow.copy_bytes, "{fast:?} vs {slow:?}");
    assert!(
        fast.retain_count < slow.retain_count && fast.opcode_count < slow.opcode_count,
        "{fast:?} vs {slow:?}"
    );
}

#[test]
fn compact_row_store_preserves_first_trap_and_unwind_snapshot() {
    for (index, rhs) in [
        ("0", "1 / n"),
        ("0", "Int.MAX + 1"),
        ("-1", "n"),
        ("1", "n"),
    ] {
        let seen = agree(&format!(
            r#"
struct Pair {{ a: Int, b: Int }}
fn edit(mut xs: Array[Pair], i: Int, n: Int) effects {{ Console }} {{
  let snap = xs
  defer {{ println((xs[0].a, xs[0].b, snap[0].a, snap[0].b)) }}
  xs[i] = Pair {{ a: 99, b: {rhs} }}
}}
fn main() effects {{ Console }} {{ edit([Pair {{ a: 3, b: 7 }}], {index}, 0) }}
"#
        ));
        assert!(seen[0].error.is_some());
        assert_eq!(seen[0].output, "(3, 7, 3, 7)\n");
    }
}

#[test]
fn compact_row_store_keeps_tracked_float_parents() {
    let seen = agree(
        r#"
struct R { x: F64, ids: Array[Int] }
fn loss(x: F64) -> F64 {
  let mut xs = [R { x: x, ids: [2] }]
  let a = xs[0]
  xs[0] = R { x: a.x * x, ids: a.ids }
  xs[0].x
}
fn main() effects { Console } { println(match 3.0.grad(loss) { Ok(g) => g, Err(_) => 0.0 }) }
"#,
    );
    assert!(seen[0].error.is_none());
    assert_eq!(seen[0].output.trim().parse::<f64>().unwrap(), 6.0);
}

#[test]
fn compact_row_store_handles_static_text_depth_and_live_projections() {
    let src = r#"
struct Item { n: Int, label: String, flag: Bool }
fn step(mut xs: Array[Item], order: Array[Int]) -> Array[Item] effects { Console } {
  for i in order {
    let row = xs[i]
    if row.flag {
      xs[i] = Item { n: row.n + 1, label: row.label, flag: false }
    } else {
      let label = row.label
      xs[i] = Item { n: row.n + 2, label: label, flag: true }
      println(label)
    }
  }
  xs
}
fn main() effects { Console } {
  let xs = [Item { n: 1, label: "row" + 1.to_string(), flag: true }]
  println(step(xs, [0, 0, 0]))
}
"#;
    let mut expected = vec![];
    check(&parse(src).unwrap())
        .unwrap()
        .run(&mut expected)
        .unwrap();
    for build in [compile, compile_raw] {
        for config in [SYNC, BOTH] {
            let seen = run(&build(src, config));
            assert!(seen.error.is_none(), "{:?}", seen.error);
            assert_eq!(seen.output.as_bytes(), expected);
        }
    }
}

#[test]
fn compact_row_store_skips_unused_projection_without_dce() {
    let src = include_str!("support/row_dead_projection.shiki");
    use shiki_interpreter::ir;
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let opt = ir::opt::OptConfig::from_disable_list("dce").unwrap();
    let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let verified = ir::opt::verify_native(&mut core, &opt).unwrap();
    for config in [SYNC, BOTH, NativeOptConfig::default()] {
        let seen = run(&jit::compile_verified_with_opt(&verified, config, &opt).unwrap());
        assert!(seen.error.is_none(), "{:?}", seen.error);
        assert_eq!(seen.output, "(4, true, [7])\n");
    }
}

#[test]
fn compact_row_store_preserves_byte_backed_array_fields() {
    use shiki_interpreter::ir::{self, IrTy, Literal, core::Op, intrinsic::Intrinsic};
    let ast = parse(
        r#"
struct R { n: Int, ids: Array[Int], label: String }
fn edit(mut xs: Array[R], i: Int) -> Array[R] {
  let a = xs[i]
  xs[i] = R { n: a.n + 1, ids: a.ids, label: a.label }
  xs
}
fn main() effects { Console } {
  let text = "aé"
  let ids = [0]
  let xs = edit([R { n: 5, ids: ids, label: "bytes" }], 0)
  let ys = edit([R { n: 7, ids: [300], label: "ints" }], 0)
  println((xs[0].n, xs[0].ids[2], xs[0].label))
  println((ys[0].n, ys[0].ids[0], ys[0].label))
}
"#,
    )
    .unwrap();
    let checked = check(&ast).unwrap();
    let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    // As in native_general_loops, replace [0] with std.bytes' immutable
    // UTF-8 view. Both calls have the same Core type but different lane kinds.
    let mut ops = core.functions[1].blocks[0].instructions.iter_mut();
    let text = ops.find(|i| matches!(i.op, Op::Text(_))).unwrap().result.id;
    let zero = ops
        .find(|i| matches!(i.op, Op::Literal(Literal::Int(0))))
        .unwrap();
    zero.result.ty = IrTy::Octets;
    zero.op = Op::Intrinsic(Intrinsic::DenseUtf8, vec![text]);
    let bytes = zero.result.id;
    let array = ops.find(|i| matches!(i.op, Op::Array(_))).unwrap();
    array.op = Op::Intrinsic(Intrinsic::DenseArray, vec![bytes]);
    let opt = ir::opt::OptConfig::default();
    let verified = ir::opt::verify_native(&mut core, &opt).unwrap();
    for config in [SYNC, BOTH] {
        let seen = run(&jit::compile_verified_with_opt(&verified, config, &opt).unwrap());
        assert!(seen.error.is_none(), "{:?}", seen.error);
        assert_eq!(seen.output, "(6, 169, \"bytes\")\n(8, 300, \"ints\")\n");
    }
}

// #1190. This fixture also runs in native_object's interpreter/JIT/AOT
// differential suite. Count only the traversal, by varying its trip count.
#[test]
fn recursive_cursor_cost_is_independent_of_trip_count() {
    let src = include_str!("native_cases/enum_cursor.shiki");
    let short = src.replace("300", "3");
    for disable in ["none", "heap-calls", "heap-calls,slot-compression"] {
        let small = run(&raw_with(&short, BOTH, disable));
        let long = run(&raw_with(src, BOTH, disable));
        assert_eq!(long.output, "1200\n2500\n");
        assert_eq!(
            long.counts.retain_count, small.counts.retain_count,
            "{disable}"
        );
        assert_eq!(
            long.counts.release_count, small.counts.release_count,
            "{disable}"
        );
    }
    let owned = run(&raw_with(src, BOTH, "rc-elision,heap-calls"));
    assert!(owned.counts.retain_count > 300);
    agree(src);
}

#[test]
fn sparse_switch_fields_and_escaping_cursors() {
    let src = r#"
enum Ast { Lit(Int), Add(Ast, String, Ast) }
struct Saved { node: Ast }
fn first(t: Ast) -> Ast {
  match t { Ast.Lit(_) => t, Ast.Add(x, _, _) => x }
}
fn last(t: Ast) -> Ast {
  match t { Ast.Lit(_) => t, Ast.Add(_, _, x) => x }
}
fn wrap(x: Ast) -> Saved { Saved { node: x } }
fn escape(root: Ast, n: Int) -> Ast {
  let mut cur = root
  let mut i = 0
  while i < n {
    cur = match cur { Ast.Lit(_) => root, Ast.Add(_, _, r) => r }
    if i == 1 { return cur }
    i += 1
  }
  cur
}
fn join(root: Ast, n: Int) -> Array[Saved] {
  let mut a = root
  let mut b = root
  let mut saved: Array[Saved] = []
  for i in 0..<n {
    let prev = b
    b = a
    a = match prev {
      Ast.Lit(_) => root,
      Ast.Add(l, _, r) => if i == 2 { Ast.Add(r, "new", l) } else { r },
    }
    saved = saved.push(wrap(a))
    if i == 5 { break }
  }
  saved
}
fn main() effects { Console } {
  let sub = Ast.Add(Ast.Lit(7), "inner", Ast.Lit(9))
  let tree = Ast.Add(Ast.Lit(1), "outer", sub)
  println(first(tree))
  println(last(tree))
  println(escape(tree, 3))
  println(join(tree, 8))
  println(tree)
}
"#;
    for seen in agree(src) {
        assert!(seen.error.is_none());
    }
    let reference = run(&raw_with(src, BOTH, "all"));
    for disable in ["heap-calls", "heap-calls,slot-compression", "reuse"] {
        assert_eq!(run(&raw_with(src, BOTH, disable)).output, reference.output);
    }
}

#[test]
fn recursive_cursor_trap_runs_cleanup() {
    let src = include_str!("native_cases/enum_cursor.shiki")
        .replace(
            "-> Int {",
            "-> Int effects { Console } {\n  defer { println(root) }",
        )
        .replace("i += 1", "assert i < 8\n    i += 1");
    for seen in agree(&src) {
        assert!(seen.error.is_some());
        assert!(seen.output.contains("Branch"));
    }
}

#[test]
fn sparse_scalar_payloads_survive_spills_and_row_views() {
    let src = r#"
enum Row { Empty, Data(Int, Bool, Int) }
enum Mixed { Empty, Data(String, Array[Int], Int) }
fn pick(row: Row, first: Bool) -> Int {
  if first {
    match row { Row.Empty => 0, Row.Data(x, _, _) => x }
  } else {
    match row { Row.Empty => 0, Row.Data(_, _, x) => x }
  }
}
fn count(row: Mixed, n: Int) -> Int {
  let mut sum = 0
  for i in 0..<n {
    match row { Mixed.Empty => {}, Mixed.Data(_, _, x) => { sum += x } }
  }
  sum
}
fn main() effects { Console } {
  let rows = [Row.Data(1, false, 9), Row.Empty, Row.Data(3, true, 7)]
  for row in rows { println([pick(row, true), pick(row, false)]) }
  println(count(Mixed.Data("held", [10, 20], 8), 100))
}
"#;
    // The compact array and the ordinary Slot array deliberately allocate
    // differently. Compare their results and balance each run separately.
    let mut expected = vec![];
    check(&parse(src).unwrap())
        .unwrap()
        .run(&mut expected)
        .unwrap();
    for build in [compile, compile_raw] {
        for config in [OFF, SYNC, OPS, BOTH] {
            let seen = run(&build(src, config));
            assert!(seen.error.is_none());
            assert_eq!(seen.output.as_bytes(), expected);
        }
    }
    for disable in ["none", "heap-calls", "heap-calls,slot-compression"] {
        let one = run(&raw_with(&src.replace("100", "1"), BOTH, disable));
        let many = run(&raw_with(src, BOTH, disable));
        assert_eq!(
            one.counts.retain_count, many.counts.retain_count,
            "{disable}"
        );
    }
}

#[test]
fn recursive_cursor_parallel_copy_and_trap() {
    let src = r#"
enum Tree { Tip(Int), Pair(Tree, Tree) }
fn walk(root: Tree, n: Int) -> Int {
  let mut x = root
  let mut y = root
  let mut total = 0
  for i in 0..<n {
    let tmp = x
    x = y
    match tmp {
      Tree.Tip(v) => { total += v; y = root },
      Tree.Pair(l, r) => { y = if i % 2 == 0 { l } else { r } },
    }
    if i == 17 { break }
  }
  total
}
fn main() effects { Console } {
  let shared = Tree.Pair(Tree.Tip(2), Tree.Tip(9))
  println(walk(Tree.Pair(shared, Tree.Tip(5)), 30))
  println(walk(shared, 20))
}
"#;
    for seen in agree(src) {
        assert!(seen.error.is_none());
    }
    let trap = src.replace("if i == 17 { break }", "assert i < 13");
    for seen in agree(&trap) {
        assert!(seen.error.is_some());
    }
}

#[test]
fn typed_direct_fields_match_the_evaluator_and_reduce_allocations() {
    let src = include_str!("fixtures/native_fields.shiki");
    agree(src);
    let boxed = run(&raw_with(src, BOTH, "heap-calls"));
    for disable in ["none", "dce", "inline", "reuse", "slot-compression"] {
        let jit = raw_with(src, BOTH, disable);
        let seen = run(&jit);
        assert!(seen.error.is_none(), "{:?}", seen.error);
        assert_eq!(seen.output, boxed.output);
        assert!(
            seen.counts.alloc_count < boxed.counts.alloc_count,
            "{disable}"
        );
    }
}

#[test]
fn owned_direct_fields_unwind_before_and_after_a_projection() {
    for k in [-1, 0, 1] {
        let src = format!(
            r#"
struct Tape {{ pos: Int, data: Array[Int] }}
fn recurse(t: Tape, n: Int, k: Int) -> Tape {{
  if n == 0 {{ return t }}
  let x = recurse(Tape {{ pos: t.pos + 1, data: t.data.push(n) }}, n - 1, k)
  let pos = x.pos + 1 / k
  let a = x.data
  Tape {{ data: a, pos: pos + a[k] }}
}}
fn main() effects {{ Console }} {{
  let t = recurse(Tape {{ pos: 0, data: [9] }}, 3, {k})
  println((t.pos, t.data))
}}
"#
        );
        let [seen, ..] = agree(&src);
        assert_eq!(seen.error.is_some(), k <= 0);
        for disable in ["dce", "inline", "reuse"] {
            let raw = run(&raw_with(&src, BOTH, disable));
            assert_eq!(raw.output, seen.output);
            assert_eq!(
                raw.error.as_ref().map(|d| (d.code, d.span, &d.backtrace)),
                seen.error.as_ref().map(|d| (d.code, d.span, &d.backtrace))
            );
        }
    }
}

#[test]
fn shared_fields_and_boxed_arguments_survive_sibling_moves() {
    agree(
        r#"
struct P { x: F64, y: F64 }
struct Label { name: String, value: Int }
fn sum(p: P) -> F64 { p.x + p.y }
fn make(n: Int, s: String) -> Label { Label { value: n, name: s } }
fn combine(a: Label, b: Label) -> Label {
  Label { name: a.name + b.name, value: a.value + b.value }
}
fn main() effects { Console } {
  let p = P { x: 0.25, y: 0.5 }
  println((sum(p), p))
  let l = make(2, "a" + "b")
  let r = combine(l, l)
  println((r.name, r.value))
}
"#,
    );
}

#[test]
fn field_abi_does_not_cross_a_shared_vtable_entry() {
    agree(
        r#"
struct Pair { x: F64, y: F64 }
trait Flip { fn flip(self: Self) -> Pair }
impl Flip for Pair {
  fn flip(self: Self) -> Pair { Pair { x: self.y, y: self.x } }
}
fn main() effects { Console } {
  let p = Pair { x: 1.0, y: 2.0 }
  let d: dyn Flip = Pair { x: 3.0, y: 4.0 }
  println((p.flip().x, d.flip().y))
}
"#,
    );
}

#[test]
fn counted_loops_read_virtual_array_fields() {
    let src = include_str!("fixtures/native_field_loops.shiki");
    // Disabling BCE forces all twelve projections through the framed path.
    for disable in ["none", "inline", "dce", "reuse", "slot-compression", "bce"] {
        let jit = raw_with(src, BOTH, disable);
        assert_eq!(
            jit.elided_checks().0,
            if disable == "bce" { 0 } else { 4 },
            "{disable}"
        );
        let seen = run(&jit);
        assert!(seen.error.is_none(), "{disable}: {:?}", seen.error);
        assert_eq!(seen.output, "14\n24\n10.25\n20.5\n4\n", "{disable}");
        // Only the two arrays are allocated. Borrowed reads add no retains,
        // and the returned records move them.
        assert_eq!(seen.counts.alloc_count, 2, "{disable}");
        assert_eq!(seen.counts.retain_count, 0, "{disable}");
    }

    // A failed length guard replays the loop with a borrowed view in a Slot.
    let short = src.replacen("0..<3", "0..<5", 1);
    let seen = run(&compile_raw(&short, BOTH));
    assert_eq!(seen.error.unwrap().code, "SHK-R007");
    assert!(seen.output.is_empty());
}

#[test]
fn compact_row_store_after_virtual_parent_projection() {
    // The last projection can donate a two-field reuse token to the
    // following row constructor. A flattened return has no box to donate.
    let src = r#"
struct Batch { rows: Array[Pair], offset: Int }
struct Pair { x: Int, y: Int }
fn make(n: Int, rows: Array[Pair]) -> Batch {
  if n == 0 { return Batch { rows: rows, offset: 7 } }
  make(n - 1, rows)
}
fn main() effects { Console } {
  let batch = make(2, [Pair { x: 2, y: 3 }])
  let mut rows = batch.rows
  let x = batch.offset
  rows[0] = Pair { x: x, y: 9 }
  println((rows[0].x, rows[0].y))
}
"#;
    for disable in ["none", "heap-calls", "reuse", "slot-compression"] {
        let seen = run(&raw_with(src, BOTH, disable));
        let boxed = disable == "heap-calls";
        assert_eq!(
            seen.counts.reuse_candidate_count,
            if boxed { 1 } else { 0 },
            "{disable}"
        );
        assert_eq!(
            seen.counts.reuse_abandoned_count,
            if boxed { 1 } else { 0 },
            "{disable}"
        );
        assert!(seen.error.is_none(), "{disable}: {:?}", seen.error);
        assert_eq!(seen.output, "(7, 9)\n");
    }
}

/// Issue #1269: `a[i].x = v; a[i].y = w` as the front end writes it.
const ROWS: &str = include_str!("support/nested_rows.shiki");

#[test]
fn joined_stores_agree_with_separate_ones() {
    let src = format!(
        "{ROWS}fn main() effects {{ Console }} {{
  let mut xs = [cell(1), cell(2), cell(3)]
  let snap = xs
  for k in 0..<6 {{ xs = four(xs, k % 3, k) }}
  for x in xs {{ println((x.a, x.b, x.c, x.d, x.tags, x.name)) }}
  for x in snap {{ println((x.a, x.b, x.c, x.d, x.tags, x.name)) }}
  let mut ys = [flat(1), flat(2)]
  let old = ys
  ys = twice(ys, 1, 7)
  ys = divided(ys, 0, 5)
  println((show(ys[0]), show(ys[1]), show(old[0]), show(old[1])))
}}
"
    );
    for seen in agree_on_stores(&src) {
        assert!(seen.error.is_none());
        assert!(
            seen.output.ends_with("(7011, 8722, 1111, 2222)\n"),
            "{}",
            seen.output
        );
    }
}

#[test]
fn joined_stores_fail_like_separate_ones() {
    // The array outlives the failure in the handler of the caller, which
    // must not see the first store.
    for (call, code, place) in [
        ("divided(xs, 1, 0)", "SHK-R002", "100 / v"),
        ("blind(xs, 1, 0)", "SHK-R002", "100 / v"),
        // The index comes first, although the division fails too.
        ("blind(xs, 9, 0)", "SHK-R007", "i] = Flat { a: v, b: 1"),
        ("blind(xs, -1, 3)", "SHK-R007", "i] = Flat { a: v, b: 1"),
        (
            "divided(xs, 2, 1)",
            "SHK-R007",
            "i] = Flat { a: v, b: xs[i].b",
        ),
    ] {
        let src = format!(
            "{ROWS}fn main() effects {{ Console }} {{
  let xs = [flat(4), flat(5)]
  defer {{ println((show(xs[0]), show(xs[1]))) }}
  let ys = {call}
  println(show(ys[0]))
}}
"
        );
        for seen in agree_on_stores(&src) {
            let error = seen.error.unwrap();
            assert_eq!(error.code, code, "{call}");
            let text = &src[error.span.start..];
            assert!(text.starts_with(place), "{call}: {}", &text[..40]);
            assert_eq!(seen.output, "(4444, 5555)\n", "{call}");
        }
    }
}

#[test]
fn derivatives_through_joined_stores_are_unchanged() {
    let src = r#"
struct W { a: F64, b: F64, tag: Array[Int] }
fn loss(x: F64) -> F64 {
  let mut ws = [W { a: x, b: 1.0, tag: [1] }, W { a: 2.0, b: x, tag: [2] }]
  for i in 0..<2 {
    ws[i] = W { a: ws[i].a * x, b: ws[i].b, tag: ws[i].tag }
    ws[i] = W { a: ws[i].a, b: ws[i].a + ws[i].b * x, tag: ws[i].tag }
  }
  let mut sum = 0.0
  for w in ws { for t in w.tag { sum += w.b * w.a * t.to_f64() } }
  sum
}
fn main() effects { Console } { println((loss(2.0), 2.0.grad(loss), 2.0.hvp(loss, 3.0))) }
"#;
    for seen in agree_on_stores(src) {
        assert!(seen.error.is_none());
    }
}

fn nested(body: &str, main: &str) -> [Seen; 4] {
    agree_on_stores(&format!(
        "{ROWS}{body}fn main() effects {{ Console }} {{ {main} }}\n"
    ))
}

#[test]
fn a_nested_array_is_borrowed_while_its_parent_lives() {
    let count = |rounds: usize| {
        let main = format!(
            "let a = net(4); let b = sweep(a, {rounds})
  for e in b.edges {{ println((e.w, e.prev)) }}
  println(a.edges[0].w)"
        );
        nested("", &main).map(|s| {
            assert!(s.error.is_none());
            assert!(s.output.ends_with("0.5\n"), "{}", s.output);
            s.counts.retain_count
        })
    };
    let [few, many] = [10, 50].map(count);
    // Without the dedicated paths each visit keeps its array, twice per node.
    assert!(many[0] - few[0] >= 40 * 8, "{few:?} {many:?}");
    assert_eq!(many[3], few[3], "{few:?} {many:?}");
}

#[test]
fn a_nested_array_outlives_a_change_of_its_parent() {
    // The loop must go on with the array that it started with.
    let replaced = r#"
fn walk(start: Net) -> Int effects { Console } {
  let mut net = start
  let mut sum = 0
  for n in 0..<net.nodes.len() {
    for s in net.nodes[n].ins {
      let mut nodes = net.nodes
      nodes[n] = Node { value: 0.0, ins: [s + 10, 7, 8], outs: [] }
      net = Net { nodes, edges: net.edges }
      sum += s * (n + 1)
    }
    println(net.nodes[n].ins)
  }
  sum
}
"#;
    // The parent goes away in the loop.
    let dropped = r#"
fn walk(start: Net) -> Int effects { Console } {
  let mut net = start
  let mut sum = 0
  for s in net.nodes[1].ins {
    net = Net { nodes: [], edges: [] }
    sum += s + net.nodes.len()
  }
  println(net.nodes.len())
  sum
}
"#;
    // The array itself changes in the loop.
    let child = r#"
fn walk(start: Net) -> Int effects { Console } {
  let mut mine = start.nodes[2].ins
  for s in start.nodes[2].ins { mine[0] = mine[0] + s; mine = mine.push(s) }
  println((mine, start.nodes[2].ins))
  mine.len()
}
"#;
    // The array is returned, and the net is not.
    let returned = r#"
fn pick(net: Net, k: Int) -> Array[Int] { net.nodes[k].ins }
fn walk(start: Net) -> Int effects { Console } {
  let xs = pick(start, 3)
  println(xs)
  xs.len()
}
"#;
    for (body, output) in [
        (
            replaced,
            "[11, 7, 8]\n[12, 7, 8]\n[13, 7, 8]\n[10, 7, 8]\n34\n",
        ),
        (dropped, "0\n3\n"),
        (child, "([7, 3, 2, 3], [2, 3])\n4\n"),
        (returned, "[3, 0]\n2\n"),
    ] {
        for shared in [false, true] {
            let (main, rest) = if shared {
                (
                    "let a = net(3 + 1); println(walk(a)); println(a.nodes[0].ins)",
                    "[0, 1]\n",
                )
            } else {
                ("println(walk(net(3 + 1)))", "")
            };
            for s in nested(body, main) {
                assert!(s.error.is_none(), "{:?}", s.error);
                assert_eq!(s.output, format!("{output}{rest}"));
            }
        }
    }
}

/// A borrowed field which only the generic operation can read, because its type
/// has no compact layout. The record dies with this read, so the next owner
/// gets its Slot, which has to be empty by then.
#[test]
fn a_borrowed_boxed_field_leaves_no_owner_in_the_slot_of_its_record() {
    let fields = include_str!("support/boxed_fields.shiki");
    for (call, output) in [
        ("closures(o, s, k % 3)", "76\n35\n34\n76\n"),
        (
            "texts(o, s, k % 3)",
            "7abcd-0abcd-333\nnoneabcd-1abcd-333\nemptyabcd-2abcd-333\n7abcd-0abcd-333\n",
        ),
    ] {
        let src = format!(
            "{fields}fn main() effects {{ Console }} {{
  let o = outer(); let s = \"ab\" + \"cd\"
  for k in 0..<4 {{ println({call}) }}
}}
"
        );
        let seen = agree(&src);
        for s in &seen {
            assert!(s.error.is_none(), "{:?}", s.error);
            assert_eq!(s.output, output);
        }
        // The record and its field were borrowed.
        let [generic, .., both] = seen.map(|s| s.counts.retain_count);
        assert!(both < generic, "{call}: {both} {generic}");
    }
}

#[test]
fn a_borrowed_nested_array_is_released_once_on_every_way_out() {
    for (stop, divisor, code) in [
        (9, 9, None),
        (1, 9, None),
        (2, 9, None),
        (9, 2, Some("SHK-R002")),
        (9, 0, Some("SHK-R002")),
    ] {
        let main = format!(
            "let a = net(4); defer {{ println(a.nodes[3].ins) }}; println(leave(a, {stop}, {divisor}))"
        );
        for s in nested("", &main) {
            assert_eq!(s.error.map(|e| e.code), code, "{stop} {divisor}");
            assert!(s.output.ends_with("[3, 0]\n"));
        }
    }
    let outside = r#"
fn walk(net: Net) -> Int {
  let mut sum = 0
  for n in 0..<9 { for s in net.nodes[n].ins { sum += net.edges[s].to } }
  sum
}
"#;
    for s in nested(outside, "println(walk(net(4)))") {
        assert_eq!(s.error.unwrap().code, "SHK-R007");
    }
}
