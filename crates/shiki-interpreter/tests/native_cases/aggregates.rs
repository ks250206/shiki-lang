//! Issue #1244: records of scalars leave their boxes one flow at a time, and
//! a use that needs a box gets one of its own.
use super::*;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const PIPELINES: [(&str, bool); 6] = [
    ("none", true),
    ("none", false),
    ("inline", true),
    ("inline", false),
    ("inline,reuse", true),
    ("dce,inline", true),
];

/// Run `src` in the evaluator and natively with and without composite calls.
/// Output, diagnostics and backtraces agree, no reference leaks, and the
/// records are never built more often. Returns the runs without inlining.
fn agree(src: &str) -> (Run, Run) {
    on_big_stack(|| {
        let ast = parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
        let mut out = vec![];
        let expected = checked.run(&mut out).map(|_| ());
        let mut last = None;
        for (disable, tail) in PIPELINES {
            let config = NativeOptConfig::all();
            let new = native(&checked, disable, config, tail, None);
            let off = format!("{disable},composite-calls");
            let old = native(&checked, &off, config, tail, None);
            for run in [&new, &old] {
                let c = &run.counts;
                assert_eq!(
                    run.output,
                    String::from_utf8_lossy(&out),
                    "{disable}\n{src}"
                );
                assert_eq!(failure(&run.result), failure(&expected), "{disable}\n{src}");
                assert_eq!(c.alloc_count, c.free_count, "{disable}\n{src}");
                assert_eq!(
                    c.alloc_count + c.retain_count,
                    c.release_count,
                    "{disable}\n{src}"
                );
            }
            // The same types may take the storage of other dead records than
            // before, so count every construction.
            let built = |run: &Run| run.counts.alloc_count + run.counts.reuse_hit_count;
            assert!(
                built(&new) <= built(&old),
                "{disable}: {} > {}\n{src}",
                built(&new),
                built(&old)
            );
            if (disable, tail) == ("inline", true) {
                last = Some((new, old));
            }
        }
        last.unwrap()
    })
}

fn allocations(src: &str) -> (usize, usize) {
    let (new, old) = agree(src);
    new.result.as_ref().unwrap();
    (new.counts.alloc_count, old.counts.alloc_count)
}

/// The parameter types of the `n`th function, in source order.
fn signature(run: &Run, n: usize) -> Vec<String> {
    let line = run
        .clif
        .lines()
        .filter(|l| l.starts_with("function "))
        .nth(n)
        .unwrap();
    let args = line.split_once('(').unwrap().1.split_once(')').unwrap().0;
    args.split(", ").map(str::to_owned).collect()
}

fn floats(run: &Run, n: usize) -> usize {
    signature(run, n).iter().filter(|t| *t == "f64").count()
}

fn fields(names: &[String], value: impl Fn(usize) -> String) -> String {
    let all: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, f)| format!("{f}: {}", value(i)))
        .collect();
    all.join(", ")
}

#[test]
fn wide_records_cross_calls_in_registers_and_stack_words() {
    for n in [7usize, 9, 13, 16, 20, 24] {
        let names: Vec<_> = (0..n).map(|i| format!("f{i}")).collect();
        let sum = |v: &str| {
            let all: Vec<_> = names.iter().map(|f| format!("{v}.{f}")).collect();
            all.join(" + ")
        };
        // Distinct weights reveal any exchanged stack word.
        let src = format!(
            "struct W {{ {} }}
fn make(x: F64) -> W {{ W {{ {} }} }}
fn mix(k: Int, w: W, x: F64) -> F64 {{ {} + x * k.to_f64() }}
fn step(n: Int, w: W) -> W {{
  if n <= 0 {{ w }} else {{ step(n - 1, W {{ {} }}) }}
}}
fn main() effects {{ Console }} {{
  for i in 0..<5 {{
    let w = step(i, make(i.to_f64() + 0.5))
    println(mix(i, w, 0.25))
    println({})
  }}
}}",
            fields(&names, |_| "F64".into()),
            fields(&names, |i| format!("x * {}.0 + {i}.5", i * i + 1)),
            (0..n)
                .map(|i| format!("w.f{i} * {}.0", 3 * i + 1))
                .collect::<Vec<_>>()
                .join(" + "),
            fields(&names, |i| format!("w.f{} + 1.0", (i + 1) % n)),
            sum("w"),
        );
        let (new, old) = agree(&src);
        new.result.as_ref().unwrap();
        assert_eq!(new.counts.alloc_count, 0, "{n}\n{src}");
        assert!(old.counts.alloc_count > 0, "{n}");
        assert_eq!(floats(&new, 1), n + 1, "{src}");
        for name in ["mix", "step"] {
            assert!(new.of(name).frameless, "{n} {name}");
        }
    }
}

#[test]
fn nested_and_mixed_scalars_keep_their_order() {
    let src = r#"
struct P { on: Bool, x: F64, tag: Char }
struct Q { n: Int, p: P, y: F32 }
struct R { a: Q, b: P, c: Q, k: Int, off: Bool, z: F64 }
fn p(n: Int) -> P { P { on: n % 2 == 0, x: n.to_f64() / 4.0, tag: 'c' } }
fn q(n: Int) -> Q { Q { n: n * 3, p: p(n + 1), y: (n.to_f64() / 3.0).to_f32() } }
fn r(n: Int) -> R { R { a: q(n), b: p(n), c: q(n + 7), k: n, off: n > 2, z: -0.0 } }
fn pick(s: R, deep: Bool) -> Q { if deep { s.c } else { s.a } }
fn swap(s: R) -> R { R { a: s.c, b: s.a.p, c: s.a, k: -s.k, off: !s.off, z: s.b.x } }
fn show(s: R) -> Int {
  let bits = (if s.a.p.on { 1 } else { 0 }) + (if s.b.on { 2 } else { 0 }) +
    (if s.c.p.on { 4 } else { 0 }) + (if s.off { 8 } else { 0 })
  let real = s.a.p.x * 2.0 + s.b.x * 3.0 + s.c.p.x * 5.0 + s.z
  bits + s.a.n * 100 + s.c.n * 10000 + s.k + (if real > 20.0 { 1000000 } else { 0 })
}
fn narrow(v: F32) -> F64 { v.to_f64() }
fn main() effects { Console } {
  for i in 0..<5 {
    let s = swap(r(i))
    println(show(s))
    println(show(swap(s)))
    println(narrow(pick(s, i % 2 == 0).y))
    println(pick(s, i % 2 == 1).p.tag)
  }
}
"#;
    let (new, old) = agree(src);
    new.result.as_ref().unwrap();
    assert_eq!(new.counts.alloc_count, 0);
    assert!(old.counts.alloc_count > 20);
    // Two Q of 5 words each, a P of 3 and three scalars.
    let show = signature(&new, 5);
    assert!(new.of("show").frameless && show.iter().filter(|t| *t == "f64").count() == 4);
}

#[test]
fn unread_fields_stay_behind() {
    let src = r#"
struct W { a: F64, b: F64, c: F64, d: F64, e: F64, f: F64, g: F64, h: F64, i: F64, j: F64, k: F64, l: F64 }
struct Two { l: W, r: W }
fn two(w: W) -> F64 { w.b - w.k }
fn forward(n: Int, w: W) -> F64 { if n == 0 { two(w) } else { forward(n - 1, w) } }
fn half(t: Two) -> F64 { two(t.r) + t.l.a }
fn none(w: W, x: F64) -> F64 { x }
fn make(x: F64) -> W {
  W { a: x, b: x * 2.0, c: x, d: x, e: x, f: x, g: x, h: x, i: x, j: x, k: x / 8.0, l: x }
}
fn main() effects { Console } {
  for i in 0..<4 {
    let w = make(i.to_f64())
    println(forward(i, w))
    println(half(Two { l: make(9.0), r: w }))
    println(none(w, 0.5))
  }
}
"#;
    let (new, _) = agree(src);
    new.result.as_ref().unwrap();
    assert_eq!(new.counts.alloc_count, 0);
    for (n, words) in [(0, 2), (1, 2), (2, 3), (3, 1)] {
        assert_eq!(floats(&new, n), words, "{:?}", signature(&new, n));
    }
}

#[test]
fn rows_of_arrays_split_at_the_index() {
    let src = r#"
struct V { x: F64, y: F64, z: F64 }
struct Ball { at: V, r: F64, hue: V }
fn dot(a: V, b: V) -> F64 { a.x * b.x + a.y * b.y + a.z * b.z }
fn lit(b: Ball, v: V, t: F64) -> F64 { dot(b.at, v) * t + b.hue.x + b.r }
fn trace(scene: Array[Ball], rows: Array[V], n: Int) -> F64 {
  let mut sum = 0.0
  for i in 0..<n {
    let v = rows[i % rows.len()]
    sum = sum + lit(scene[i % scene.len()], v, 0.5) + dot(v, rows[i / 9])
  }
  sum
}
fn v(k: F64) -> V { V { x: k, y: k + 1.0, z: -k } }
fn main() effects { Console } {
  let scene = [Ball { at: v(1.0), r: 0.5, hue: v(3.0) }, Ball { at: v(4.0), r: 0.25, hue: v(2.0) }]
  let rows = [v(0.5), v(1.5), v(2.5)]
  println(trace(scene, rows, 27))
  println(trace(scene, rows, 28))
}
"#;
    let (new, old) = agree(src);
    // `rows[3]` is out of bounds in the second run.
    assert_eq!(new.result.as_ref().unwrap_err().code, "SHK-R007");
    assert!(new.counts.alloc_count <= 11, "{:?}", new.counts);
    assert!(new.counts.retain_count <= 4, "{:?}", new.counts);
    assert!(old.counts.retain_count > 150, "{:?}", old.counts);
}

#[test]
fn a_boxed_use_boxes_only_itself() {
    let header = r#"
struct V { x: F64, y: F64, z: F64 }
fn norm(v: V) -> F64 { v.x * v.x + v.y * v.y + v.z * v.z }
fn add(a: V, b: V) -> V { V { x: a.x + b.x, y: a.y + b.y, z: a.z + b.z } }
"#;
    // (body, records that really need a box)
    for (body, boxes) in [
        // Print on a cold path, next to hot calls.
        (
            "fn main() effects { Console } {
  let mut sum = 0.0
  for i in 0..<100 {
    let v = add(V { x: i.to_f64(), y: 1.0, z: 2.0 }, V { x: 1.0, y: 0.0, z: 0.0 })
    sum = sum + norm(v) + norm(add(v, v))
    if i == 70 { println(v) }
  }
  println(sum)
}",
            1,
        ),
        // An indirect call and a comparison.
        (
            "fn main() effects { Console } {
  let f = fn(v: V) -> F64 { v.x + 1.0 }
  let mut sum = 0.0
  for i in 0..<50 {
    let v = add(V { x: i.to_f64(), y: 1.0, z: 2.0 }, V { x: 1.0, y: 0.0, z: 0.0 })
    sum = sum + norm(v)
    if i % 25 == 3 { sum = sum + f(v) }
  }
  println(sum)
}",
            2,
        ),
        // The callee stores its parameter, but only once.
        (
            "fn keep(v: V, yes: Bool) -> Array[V] { if yes { [v] } else { [] } }
fn main() effects { Console } {
  let mut sum = 0.0
  for i in 0..<20 { sum = sum + norm(add(V { x: 1.0, y: 1.0, z: 1.0 }, V { x: i.to_f64(), y: 0.0, z: 0.0 })) }
  println(sum)
  println(keep(V { x: sum, y: 0.0, z: 0.0 }, true))
}",
            3,
        ),
    ] {
        let src = format!("{header}{body}");
        let (new, old) = allocations(&src);
        assert!(new <= boxes + 2, "{new} of {old}\n{src}");
        assert!(old >= 40, "{old}\n{src}");
        let (run, _) = agree(&src);
        // The same holds for what the inliner leaves of them.
        let inlined = heap_run(&src, "none").counts.alloc_count;
        assert!(inlined <= boxes + 2, "{inlined}\n{src}");
        assert_eq!(floats(&run, 0), 3, "{src}");
        assert_eq!(floats(&run, 1), 6, "{src}");
    }
}

/// A box which a path needs several times is built where the record was, also
/// if loops, calls or storage reuse carry the fields in between.
#[test]
fn one_saved_allocation_pays_for_one_box() {
    for body in [
        "let mut v = make(1.0)
  for i in 0..<40 { println(v); if i == 20 { v = add(v, v) } }",
        "let mut v = make(1.0)
  let mut w = v
  for i in 0..<9 { if i % 4 == 3 { v = make(w.x); w = v }; println(norm(v) + norm(w)) }
  println(v)
  println(w)",
        "let v = make(2.0)
  for i in 0..<9 { println(twice(v, i)) }",
        "let v = make(2.0)
  println(v)
  let w = add(v, make(1.0))
  println(w)
  println(both(w, w))",
    ] {
        let src = format!(
            "struct V {{ x: F64, y: F64 }}
fn norm(v: V) -> F64 {{ v.x * v.x + v.y * v.y }}
fn make(x: F64) -> V {{ V {{ x: x, y: x + 1.0 }} }}
fn add(a: V, b: V) -> V {{ V {{ x: a.x + b.x, y: a.y - b.y }} }}
fn twice(v: V, n: Int) -> Int effects {{ Console }} {{ if n > 3 {{ println(v) }}; n }}
fn both(a: V, b: V) -> F64 effects {{ Console }} {{ println(a); println(b); norm(a) }}
fn main() effects {{ Console }} {{
  {body}
}}"
        );
        let (new, old) = allocations(&src);
        assert!(new <= old, "{new} > {old}\n{src}");
    }
}

#[test]
fn a_record_boxed_once_is_shared_not_rebuilt() {
    let src = r#"
struct V { x: F64, y: F64 }
fn norm(v: V) -> F64 { v.x * v.x + v.y * v.y }
fn make(x: F64) -> V { V { x: x, y: x + 1.0 } }
fn many(v: V, n: Int) -> Array[Array[V]] {
  let mut all: Array[Array[V]] = []
  for i in 0..<n { all = all.push([v, v]) }
  all
}
fn main() effects { Console } {
  let v = make(3.0)
  println(norm(v))
  for i in 0..<30 { println(v) }
  println(many(v, 20).len())
}
"#;
    let (new, old) = allocations(src);
    assert!(new <= old, "{new} > {old}");
}

#[test]
fn reused_storage_is_not_given_up_for_registers() {
    let src = r#"
struct S { n: Int, sum: Int, hot: Bool }
fn zero() -> S { S { n: 0, sum: 0, hot: false } }
fn grow(s: S, x: Int) -> S { S { n: s.n + 1, sum: s.sum + x, hot: x > 2 } }
fn run(n: Int) -> S { let mut s = zero(); for i in 0..<n { s = grow(s, i) }; s }
fn main() effects { Console } { println(run(0)); println(run(40)) }
"#;
    let (new, old) = allocations(src);
    assert!(new <= old, "{new} > {old}");
}

#[test]
fn traps_below_wide_calls_unwind_every_owner() {
    for (n, code) in [(3, None), (0, Some("SHK-R002")), (-5, Some("SHK-R007"))] {
        let src = format!(
            r#"
struct W {{ a: F64, b: F64, c: F64, d: F64, e: F64, f: F64, g: F64, h: F64, i: Int, j: Int, k: F64, l: F64, m: F64, n: F64 }}
fn deep(w: W, xs: Array[String], k: Int) -> W effects {{ Console }} {{
  let kept = xs[0] + "!"
  defer {{ println(kept) }}
  if k > 0 {{ return deep(W {{ a: w.a, b: w.b, c: w.c, d: w.d, e: w.e, f: w.f, g: w.g, h: w.h, i: w.i - 1, j: w.j, k: w.k, l: w.l, m: w.m, n: w.n }}, xs, k - 1) }}
  let q = 100 / w.i
  println(xs[w.i + 2])
  W {{ a: w.b, b: w.a, c: w.c, d: w.d, e: w.e, f: w.f, g: w.g, h: w.h, i: w.i, j: q, k: w.k, l: w.l, m: w.m, n: w.n }}
}}
fn main() effects {{ Console }} {{
  let x = 0.5
  let w = W {{ a: x, b: x, c: x, d: x, e: x, f: x, g: x, h: x, i: {n}, j: 1, k: x, l: x, m: x, n: 7.5 }}
  defer {{ println("outer") }}
  let all = [w]
  let r = deep(w, ["a" + "b", "c", "d" + "e", "f", "g", "h"], 0)
  println(r)
  println(all[0].n + deep(all[0], ["a" + "b", "c", "d" + "e", "f", "g", "h"], 2).n)
}}
"#
        );
        let (new, _) = agree(&src);
        assert_eq!(new.result.as_ref().err().map(|e| e.code), code, "{src}");
    }
}

/// The parameters of a block already exist if it traps, but nothing that the
/// split adds to the block does. So they keep the box that the handler reads.
#[test]
fn handlers_read_the_parameters_of_the_blocks_they_protect() {
    for (k, trap) in [(3, false), (0, true)] {
        // `v` enters the protected entry block of `f`.
        let entry = format!(
            "struct V {{ x: F64, y: F64 }}
fn f(v: V, a: Int, k: Int) -> F64 effects {{ Console }} {{
  defer {{ println(v.x) }}
  let q = a / k
  if k == 2 {{ println(v) }}
  if k > 1 {{ f(V {{ x: v.x + 1.0, y: v.y }}, a, k - 1) }} else {{ v.x + q.to_f64() }}
}}
fn main() effects {{ Console }} {{
  let v = V {{ x: 1.5, y: 2.5 }}
  println(f(v, 100, {k}))
}}"
        );
        // `x` joins two records in front of a protected block.
        let join = |deferred: &str| {
            format!(
                "struct V {{ x: F64, y: F64 }}
fn f(p: V, a: Int, k: Int, cond: Bool) -> F64 effects {{ Console }} {{
  let x = if cond {{ p }} else {{ V {{ x: 9.0, y: 8.0 }} }}
  defer {{ println({deferred}) }}
  let q = a / k
  println(x)
  x.x + q.to_f64()
}}
fn main() effects {{ Console }} {{
  println(f(V {{ x: 1.5, y: 2.5 }}, 100, 2, true))
  println(f(V {{ x: 3.5, y: 4.5 }}, 100, {k}, false))
}}"
            )
        };
        for src in [entry, join("x"), join("x.y")] {
            let (new, _) = agree(&src);
            let code = new.result.as_ref().err().map(|e| e.code);
            assert_eq!(code, trap.then_some("SHK-R002"), "{src}");
        }
    }
}

/// Without `dce` the Core keeps blocks that nothing reaches. They neither
/// need a box nor take one from the flows that run.
#[test]
fn unreachable_blocks_do_not_take_part_in_a_flow() {
    let header = "struct V { x: F64, y: F64 }
fn norm(v: V) -> F64 { v.x * v.x + v.y * v.y }
fn make(x: F64) -> V { V { x: x, y: 4.0 } }
";
    for body in [
        // A record of the dead block.
        "fn f(v: V) -> F64 effects { Console } {
  if true {
    return norm(v)
  } else {
    let w = V { x: 1.0, y: 2.0 }
    println(w)
    return norm(w)
  }
}",
        // Dead uses of a parameter and of a result.
        "fn f(v: V) -> F64 effects { Console } {
  if true {
    return norm(v)
  } else {
    println(v)
    println(make(2.0))
    println([v, make(3.0)])
    return norm(v)
  }
}",
        // A dead edge into a join of the flow.
        "fn f(v: V) -> F64 effects { Console } {
  let mut w = v
  for i in 0..<3 {
    if false { println(w); w = make(7.0) } else { w = make(w.x + 1.0) }
  }
  norm(w)
}",
    ] {
        let src = format!(
            "{header}{body}
fn main() effects {{ Console }} {{
  println(f(V {{ x: 3.0, y: 4.0 }}))
  println(norm(make(3.0)))
}}"
        );
        let (new, old) = allocations(&src);
        assert!(new <= old, "{new} > {old}\n{src}");
        let run = heap_run(&src, "dce,inline");
        run.result.as_ref().unwrap();
        assert_eq!(run.counts.alloc_count, 0, "{src}");
        // The inliner leaves no call whose flow could leave its box.
        let [inlined, boxed] =
            ["dce", "dce,composite-calls"].map(|d| heap_run(&src, d).counts.alloc_count);
        assert!(inlined <= boxed, "{inlined} > {boxed}\n{src}");
    }
}

#[test]
fn recursion_with_stack_arguments_fits_the_native_stack() {
    let names: Vec<_> = (0..20).map(|i| format!("f{i}")).collect();
    let swap = |i: usize, j: usize| {
        let of = |k| {
            if k == i {
                j
            } else if k == j {
                i
            } else {
                k
            }
        };
        fields(&names, |k| format!("w.f{}", of(k)))
    };
    for body in [
        // Direct, also through a framed function.
        format!(
            "fn down(w: W, n: Int) -> F64 {{ down(W {{ {} }}, n + 1) + w.f19 }}",
            swap(0, 1)
        ),
        format!(
            "fn hop(w: W, n: Int, f: fn(W, Int) -> F64) -> F64 {{ f(W {{ {} }}, n + 1) + w.f7 }}
fn down(w: W, n: Int) -> F64 {{ hop(w, n, down) + w.f19 }}",
            swap(3, 4)
        ),
    ] {
        let src = format!(
            "struct W {{ {} }}\n{body}\nfn main() effects {{ Console }} {{\n  defer {{ println(77) }}\n  let w = W {{ {} }}\n  println(down(w, 0) + down(w, 1))\n}}",
            fields(&names, |_| "F64".into()),
            fields(&names, |i| format!("{i}.5")),
        );
        for disable in ["none", "inline"] {
            let run = heap_run(&src, disable);
            let framed = heap_run(&src, &format!("{disable},composite-calls"));
            assert_eq!(run.output, "77\n");
            assert_eq!(run.result.as_ref().unwrap_err().code, "SHK-R005");
            assert_eq!(failure(&run.result), failure(&framed.result));
        }
    }
}

/// Boxes of a framed function live in its Slots. Without them, a recursion over
/// several records needs more native stack than it may use.
#[test]
fn a_framed_recursion_keeps_the_boxes_that_its_stack_has_no_room_for() {
    for (n, live) in [(4, 2), (12, 1), (12, 3), (24, 1), (24, 2), (24, 5)] {
        let names: Vec<_> = (0..n).map(|i| format!("f{i}")).collect();
        let lets: Vec<_> = (0..live)
            .map(|k| format!("  let a{k} = step(w, {k}.5)\n"))
            .collect();
        let sums: Vec<_> = (0..live).map(|k| format!("total(a{k})")).collect();
        let src = format!(
            "struct W {{ {} }}
fn step(w: W, x: F64) -> W {{ W {{ {} }} }}
fn total(w: W) -> F64 {{ {} }}
fn down(w: W, n: Int) -> F64 effects {{ Console }} {{
  defer {{ if n < 0 {{ println(n) }} }}
{}  let t = down(a0, n + 1)
  t + total(w) + {}
}}
fn main() effects {{ Console }} {{ println(down(W {{ {} }}, 0)) }}
",
            fields(&names, |_| "F64".into()),
            fields(&names, |i| format!("w.f{} + x", (i + 1) % n)),
            names
                .iter()
                .map(|f| format!("w.{f}"))
                .collect::<Vec<_>>()
                .join(" + "),
            lets.concat(),
            sums.join(" + "),
            fields(&names, |i| format!("{i}.25")),
        );
        for disable in ["none", "inline"] {
            let run = on_stack(8 << 20, || {
                let ast = parse(&src).unwrap();
                let checked = check(&ast).unwrap();
                native(&checked, disable, NativeOptConfig::all(), true, None)
            });
            assert_eq!(run.result.as_ref().unwrap_err().code, "SHK-R005", "{src}");
            assert_eq!(run.counts.alloc_count, run.counts.free_count);
        }
    }
}

/// Programs over nested records: constructors, projections, calls, joins,
/// loops, rows, and the uses that need a box.
struct Records {
    gen_: Gen,
    /// Parameter and result types of the functions so far.
    functions: Vec<(Vec<char>, char)>,
    vars: Vec<(String, char)>,
    names: usize,
}

const RECORDS: &str = "struct V { x: F64, y: F64, z: F64 }
struct M { n: Int, on: Bool, w: F32 }
struct N { v: V, m: M, k: Int }
struct D { a: N, b: V, c: N }
";
const CHILDREN: [(char, &[(&str, char)]); 4] = [
    ('V', &[("x", 'f'), ("y", 'f'), ("z", 'f')]),
    ('M', &[("n", 'i'), ("on", 'b'), ("w", 's')]),
    ('N', &[("v", 'V'), ("m", 'M'), ("k", 'i')]),
    ('D', &[("a", 'N'), ("b", 'V'), ("c", 'N')]),
];
const TYPES: [char; 7] = ['V', 'V', 'M', 'N', 'N', 'D', 'i'];

fn spelling(t: char) -> String {
    match t {
        'f' => "F64".into(),
        's' => "F32".into(),
        'i' => "Int".into(),
        'b' => "Bool".into(),
        t => t.into(),
    }
}

impl Records {
    fn below(&mut self, n: usize) -> usize {
        self.gen_.below(n as u64) as usize
    }
    fn name(&mut self) -> String {
        self.names += 1;
        format!("v{}", self.names)
    }
    /// A variable of type `t`, or a path through one.
    fn path(&mut self, t: char) -> Option<String> {
        let mut found = vec![];
        let mut work = self.vars.clone();
        while let Some((path, kind)) = work.pop() {
            if let Some((_, children)) = CHILDREN.iter().find(|c| c.0 == kind) {
                work.extend(children.iter().map(|(f, t)| (format!("{path}.{f}"), *t)));
            }
            if kind == t {
                found.push(path);
            }
        }
        (!found.is_empty()).then(|| {
            let i = self.below(found.len());
            found.swap_remove(i)
        })
    }
    fn expr(&mut self, t: char, d: usize) -> String {
        if (d == 0 || self.below(4) == 0)
            && let Some(path) = self.path(t)
        {
            return path;
        }
        if d == 0 && matches!(t, 'f' | 'i') {
            return format!("{}{}", self.below(9), if t == 'f' { ".5" } else { "" });
        }
        let less = d.saturating_sub(1);
        if d > 0 && self.below(3) == 0 {
            let fits: Vec<_> = (0..self.functions.len())
                .filter(|&i| self.functions[i].1 == t)
                .collect();
            if !fits.is_empty() {
                let i = fits[self.below(fits.len())];
                return self.call(i, less);
            }
        }
        if d > 0 && self.below(6) == 0 {
            let (c, a, b) = (self.expr('b', less), self.expr(t, less), self.expr(t, less));
            return format!("(if {c} {{ {a} }} else {{ {b} }})");
        }
        if d > 0 && matches!(t, 'V' | 'N') && self.below(4) == 0 {
            let at = self.expr('i', 0);
            return format!("rows{t}[({at} % 3 + 3) % {}]", 3 + self.below(2));
        }
        match t {
            'f' => match self.below(3) {
                0 => format!("{}.5", self.below(9)),
                1 => format!("({} * 0.5)", self.expr('f', less)),
                _ => format!("({} - {})", self.expr('f', less), self.expr('f', less)),
            },
            's' => format!("{}.to_f32()", self.expr('f', 0)),
            'i' => match self.below(8) {
                0..3 => format!("{}", self.below(7)),
                3 => format!("({} / {})", self.expr('i', less), self.expr('i', less)),
                4 => format!("({} % 5)", self.expr('i', less)),
                _ => format!("({} - {})", self.expr('i', less), self.expr('i', less)),
            },
            'b' => match self.below(3) {
                0 => format!("({} < {})", self.expr('f', less), self.expr('f', less)),
                1 => format!("({} == {})", self.expr('V', less), self.expr('V', less)),
                _ => format!("({} < {})", self.expr('i', less), self.expr('i', less)),
            },
            t => {
                let children = CHILDREN.iter().find(|c| c.0 == t).unwrap().1;
                // Evaluation order differs from the order of the fields.
                let turn = self.below(children.len());
                let fields: Vec<_> = (0..children.len())
                    .map(|i| {
                        let (f, t) = children[(i + turn) % children.len()];
                        format!("{f}: {}", self.expr(t, less))
                    })
                    .collect();
                format!("{t} {{ {} }}", fields.join(", "))
            }
        }
    }
    fn call(&mut self, i: usize, d: usize) -> String {
        let params = self.functions[i].0.clone();
        let args: Vec<_> = params.iter().map(|&t| self.expr(t, d)).collect();
        format!("f{i}(rowsV, rowsN, {})", args.join(", "))
    }
    fn block(&mut self, out: &mut String, depth: usize, count: usize) {
        let scope = self.vars.len();
        for _ in 0..count {
            let t = TYPES[self.below(TYPES.len())];
            match self.below(if depth == 0 { 5 } else { 9 }) {
                0..3 => {
                    let (name, e) = (self.name(), self.expr(t, 2));
                    *out += &format!("let {name} = {e}\n");
                    self.vars.push((name, t));
                }
                3 => *out += &format!("println({})\n", self.expr(t, 1)),
                4 => {
                    let (x, v) = (self.expr('V', 1), self.expr('N', 1));
                    *out += &format!(
                        "println(apply({x}, {v}, fn(a: V, b: N) -> V {{ if b.k > 2 {{ b.v }} else {{ a }} }}))\n"
                    );
                }
                5 | 6 => {
                    // A record carried by a loop, perhaps past its end.
                    let (name, e, i) = (self.name(), self.expr(t, 1), self.name());
                    *out += &format!("let mut {name} = {e}\nfor {i} in 0..<3 {{\n");
                    self.vars.push((name.clone(), t));
                    self.vars.push((i, 'i'));
                    self.block(out, depth - 1, 2);
                    *out += &format!("{name} = {}\n}}\n", self.expr(t, 2));
                    self.vars.pop();
                }
                7 => {
                    let c = self.expr('b', 1);
                    *out += &format!("if {c} {{\n");
                    self.block(out, depth - 1, 2);
                    *out += "}\n";
                }
                _ => {
                    let name = self.name();
                    let (a, b) = (self.expr(t, 1), self.expr(t, 1));
                    *out += &format!("let {name} = [{a}, {b}, {a}]\nprintln({name})\n");
                    *out += &format!("let {name}x = {name}[{}]\n", self.below(3));
                    self.vars.push((format!("{name}x"), t));
                }
            }
        }
        self.vars.truncate(scope);
    }
    fn program(seed: u64) -> String {
        let mut g = Self {
            gen_: Gen(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            functions: vec![],
            vars: vec![],
            names: 0,
        };
        let mut src =
            format!("{RECORDS}fn apply(a: V, b: N, f: fn(V, N) -> V) -> V {{ f(a, b) }}\n");
        for i in 0..5 {
            let params: Vec<_> = (0..1 + g.below(4))
                .map(|_| TYPES[g.below(TYPES.len())])
                .collect();
            let result = TYPES[g.below(6)];
            g.vars = params
                .iter()
                .enumerate()
                .map(|(k, &t)| (format!("p{k}"), t))
                .collect();
            let list: Vec<_> = params
                .iter()
                .enumerate()
                .map(|(k, &t)| format!("p{k}: {}", spelling(t)))
                .collect();
            // A handler of the entry, or behind a join, that reads records.
            let mut cleanup = String::new();
            let kind = g.below(3);
            if kind == 1 {
                let (name, t) = (g.name(), TYPES[g.below(6)]);
                let (c, a, b) = (g.expr('b', 1), g.expr(t, 1), g.expr(t, 1));
                cleanup = format!("let {name} = if {c} {{ {a} }} else {{ {b} }}\n");
                g.vars.push((name, t));
            }
            if kind < 2 {
                let k = g.below(g.vars.len());
                let t = g.vars[k].1;
                cleanup += &format!("defer {{ println({}) }}\n", g.expr(t, 0));
            }
            let (effects, mut body) = if g.below(3) == 0 {
                let mut body = String::new();
                let n = 2 + g.below(3);
                g.block(&mut body, 1, n);
                (" effects { Console }", body)
            } else {
                let name = g.name();
                let t = TYPES[g.below(6)];
                let e = g.expr(t, 2);
                g.vars.push((name.clone(), t));
                ("", format!("let {name} = {e}\n"))
            };
            // Only a function with the effect may print below itself.
            let _ = effects;
            body = cleanup + &body + &g.expr(result, 3);
            src += &format!(
                "fn f{i}(rowsV: Array[V], rowsN: Array[N], {}) -> {} effects {{ Console }} {{\n{body}\n}}\n",
                list.join(", "),
                spelling(result)
            );
            g.functions.push((params, result));
        }
        g.vars.clear();
        src += "fn main() effects { Console } {
  let v = V { x: 1.5, y: -2.0, z: 0.25 }
  let m = M { n: 4, on: true, w: 0.5.to_f32() }
  let rowsV = [v, V { x: 3.0, y: 0.5, z: 0.25 }, V { x: 1.5, y: 9.0, z: -0.0 }]
  let rowsN = [N { v: v, m: m, k: 1 }, N { v: rowsV[1], m: M { n: -3, on: false, w: m.w }, k: 5 }, N { v: rowsV[2], m: m, k: 2 }]
  defer { println(rowsN[1]) }
";
        g.vars = vec![("v".into(), 'V'), ("m".into(), 'M')];
        let mut body = String::new();
        for i in 0..5 {
            body += &format!("println({})\n", g.call(i, 1));
        }
        g.block(&mut body, 2, 4);
        src + &body + "}\n"
    }
}

#[test]
fn random_record_programs() {
    let number =
        |name, default| std::env::var(name).map_or(default, |s: String| s.parse().unwrap());
    let (first, count) = (number("SHIKI_TEST_SEED", 1), number("SHIKI_TEST_SEEDS", 16));
    let next = AtomicU64::new(first);
    let (traps, saved) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, Ordering::Relaxed);
                    if seed >= first + count {
                        return;
                    }
                    let (new, old) = agree(&Records::program(seed));
                    traps.fetch_add(new.result.is_err().into(), Ordering::Relaxed);
                    let less = old
                        .counts
                        .alloc_count
                        .saturating_sub(new.counts.alloc_count);
                    saved.fetch_add(less, Ordering::Relaxed);
                }
            });
        }
    });
    let (traps, saved) = (traps.into_inner(), saved.into_inner());
    println!("{traps} of {count} programs trap, {saved} allocations saved");
    assert!(traps > 0 && saved > 0, "{traps} {saved}");
}
