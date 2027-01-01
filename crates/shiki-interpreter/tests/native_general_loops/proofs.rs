//! Issue #1241: what the guard of a loop copy proves about branches, masks,
//! remainders and checked arithmetic. Every program runs in the evaluator,
//! with the original loops, and with the copies.
use super::{compare, cycles, graph, on_big_stack, parity, promoted, reachable};
use shiki_interpreter::{check, ir, native_codegen::jit};
use shiki_syntax::{Diagnostic, parse};
use std::{collections::BTreeMap, thread};

/// (bounds checks, overflow checks) in the only copy of the first function.
fn checks(clif: &str) -> (usize, usize) {
    let all = cycles(clif, 0);
    let all = promoted(&all);
    let [copy] = &all[..] else {
        panic!("{} copies: {clif}", all.len())
    };
    let count = |s: &str| copy.matches(s).count();
    (count(" uge "), count("_overflow"))
}

/// Run several calls of `run`, each of which has to return the same in all
/// builds, and then the calls that trap, one at a time.
fn cases(run: &str, good: &[&str], traps: &[(&str, &str, &str)]) -> String {
    let calls: String = good.iter().map(|c| format!("    println({c})\n")).collect();
    let clif = parity(&format!(
        "{run}\nfn main() effects {{ Console }} {{\n{calls}}}"
    ));
    for (call, code, text) in traps {
        let src = format!("{run}\nfn main() {{ let _ = {call} }}");
        compare(&src, Some((code, text)));
    }
    clif
}

const SIXTEEN: &str = "[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]";

#[test]
fn masked_indices_need_no_check() {
    let run = "fn run(mut a: Array[Int], from: Int, n: Int) -> Int {
        let mut s = 0
        for i in from..<n {
            s = (s + a[i & 15]) & 1023
            a[(i + 3) & 15] = s
        }
        s
    }";
    let long = |args: &str| format!("run({SIXTEEN}, {args})");
    let clif = cases(
        run,
        &[
            &long("0, 100"),
            &long("0, 0"),
            // `i + 3` overflows after the last access of the copy, or not at all.
            &long("Int.MAX - 9, Int.MAX - 3"),
            // A mask also turns a negative counter into an index.
            &long("-40, 7"),
            &long("7, -40"),
            // Nothing is read, or only what a short array has.
            "run([], 0, 0)",
            "run([1, 2, 3, 4, 5, 6, 7, 8], 0, 5)",
        ],
        &[
            ("run([], 0, 1)", "SHK-R007", "i & 15"),
            ("run([1, 2, 3], 0, 9)", "SHK-R007", "(i + 3) & 15"),
            ("run([1, 2, 3], -1, 9)", "SHK-R007", "i & 15"),
            (&long("Int.MAX - 9, Int.MAX"), "SHK-R001", "(i + 3)"),
        ],
    );
    let (bounds, overflow) = checks(&clif);
    // `s + a[..]` keeps its check: an element can be any number.
    assert_eq!((bounds, overflow), (0, 1), "{clif}");
}

#[test]
fn a_mask_of_an_invariant_size_is_a_guard() {
    let run = "fn run(a: Array[Int], n: Int, m: Int) -> Int {
        let mut s = 0
        for i in 0..<m { s = (s + a[i & (n - 1)]) & 1023 }
        s
    }";
    let clif = cases(
        run,
        &[
            &format!("run({SIXTEEN}, 16, 100)"),
            &format!("run({SIXTEEN}, 8, 100)"),
            // `n - 1` is negative here, so the mask keeps the counter.
            &format!("run({SIXTEEN}, 0, 10)"),
            // No iteration computes `n - 1`, which would overflow.
            &format!("run({SIXTEEN}, Int.MIN, 0)"),
            "run([7], 1, 9)",
            "run([], 0, 0)",
        ],
        &[
            ("run([1, 2], 4, 9)", "SHK-R007", "i & (n - 1)"),
            ("run([1, 2], 0, 9)", "SHK-R007", "i & (n - 1)"),
            ("run([1, 2], Int.MIN, 1)", "SHK-R001", "(n - 1)"),
        ],
    );
    assert_eq!(checks(&clif).0, 0, "{clif}");
}

#[test]
fn a_remainder_is_an_index_behind_one_guard() {
    let run = "fn run(mut a: Array[Int], from: Int, m: Int, n: Int) -> Int {
        let mut s = 0
        for i in from..<m {
            s = (s + a[i % n]) & 1023
            a[(i + 1) % n] = s
        }
        s
    }";
    let clif = cases(
        run,
        &[
            "run([1, 2, 3], 0, 100, 3)",
            "run([1, 2, 3], 0, 100, 2)",
            "run([1, 2, 3], 5, 2, 0)",
            "run([1, 2, 3], -3, -3, 3)",
            // Every index is zero, whatever the sign of the counter.
            "run([1, 2, 3], -5, 5, 1)",
            "run([1, 2, 3], -5, 5, -1)",
            "run([], 0, 0, 0)",
        ],
        &[
            ("run([1, 2, 3], 0, 1, 0)", "SHK-R002", "i % n"),
            ("run([1, 2, 3], -1, 5, 3)", "SHK-R007", "i % n"),
            ("run([1, 2, 3], 0, 9, 4)", "SHK-R007", "(i + 1) % n"),
            ("run([], 0, 1, 1)", "SHK-R007", "i % n"),
            (
                "run([1], Int.MAX - 1, Int.MAX, 1) + Int.MAX",
                "SHK-R001",
                "run([1], Int.MAX - 1, Int.MAX, 1) + Int.MAX",
            ),
        ],
    );
    assert_eq!(checks(&clif), (0, 1), "{clif}");

    let run = "fn run(a: Array[Int], m: Int) -> Int {
        let mut s = 0
        for i in 0..<m { s = (s + a[i % a.len()]) & 1023 }
        s
    }";
    let clif = cases(
        run,
        &["run([5, 6, 7], 50)", "run([5], 50)", "run([], 0)"],
        &[("run([], 1)", "SHK-R002", "i % a.len()")],
    );
    assert_eq!(checks(&clif).0, 0, "{clif}");
}

#[test]
fn forward_branches_keep_the_proofs_of_a_counted_loop() {
    let run = "fn run(mut a: Array[Int], k: Array[Int], n: Int) -> Int {
        let mut c = 0
        for i in 0..<n {
            let t = if i < 4 { a[i] } else { (a[i & 3] + k[i % k.len()]) & 255 }
            if t & 1 == 1 { c = c ^ t } else { a[i & 3] = t }
            if t > 250 { c = c ^ 1 }
        }
        c
    }";
    let clif = cases(
        run,
        &[
            "run([1, 2, 3, 4], [5, 6, 7], 300)",
            "run([1, 2, 3, 4], [], 4)",
            "run([1, 2], [5], 2)",
            "run([], [], 0)",
            "run([1, 2, 3, 4], [5], -3)",
        ],
        &[
            ("run([1, 2, 3, 4], [], 5)", "SHK-R002", "i % k.len()"),
            ("run([1, 2], [1], 9)", "SHK-R007", "i"),
        ],
    );
    // Only `a[i]` behind `i < 4` has no proof, and it does not run each time.
    assert_eq!(checks(&clif).0, 1, "{clif}");

    // An access on every path needs no check, whatever the branches do.
    let run = "fn run(mut a: Array[Int], n: Int) -> Int {
        let mut c = 0
        for i in 0..<n {
            if a[i] & 1 == 0 {
                c += 1
                a[i] = i
            } else {
                if a[i] > 5 { a[i] = 0 }
            }
        }
        c
    }";
    let clif = cases(
        run,
        &["run([1, 2, 9, 4, 7], 5)", "run([1, 2], 1)", "run([], 0)"],
        &[
            ("run([2, 2], 3)", "SHK-R007", "i"),
            ("run([], 1)", "SHK-R007", "i"),
        ],
    );
    // The count itself has no bound that a guard could know.
    assert_eq!(checks(&clif), (0, 1), "{clif}");
}

/// As in Spectralnorm, both loops consist of a pure leaf and array accesses.
/// The copy spans several inlined calls, and its traps belong to them.
#[test]
fn inlined_leaves_stay_in_the_copy_of_a_general_loop() {
    let run = "fn run(v: Array[F64], mut out: Array[F64], n: Int, k: Int) -> Array[F64] {
        for i in 0..<n {
            let mut s = 0.0
            for j in 0..<n { s += eval_a(i * k, j) * at(v, j) }
            out[i] = s
        }
        out
    }
    fn eval_a(i: Int, j: Int) -> F64 { 1.0 / ((i + j) * (i + j + 1) / 2 + i + 1).to_f64() }
    fn at(v: Array[F64], j: Int) -> F64 { v[j] }";
    cases(
        run,
        &[
            "run([1.0, 0.5, 0.25], [0.0, 0.0, 0.0], 3, 1)",
            "run([1.0, 0.5, 0.25], [0.0, 0.0, 7.0], 2, 1)",
            "run([1.0, 0.5], [0.0, 0.0], 2, -9)",
            "run([], [1.0], 0, Int.MAX)",
        ],
        &[
            ("run([1.0], [0.0, 0.0], 2, 1)", "SHK-R007", "j"),
            ("run([1.0, 2.0], [0.0], 2, 1)", "SHK-R007", "i"),
            (
                "run([1.0, 2.0], [0.0, 0.0], 2, 4000000000)",
                "SHK-R001",
                "(i + j) * (i + j + 1)",
            ),
            (
                "run([1.0, 2.0], [0.0, 0.0], 2, Int.MAX)",
                "SHK-R001",
                "(i + j + 1)",
            ),
        ],
    );
    // Only the pipeline of an object expands a leaf that can trap.
    on_big_stack(|| {
        for (call, trap) in [
            ("run([1.0, 0.5, 0.25], [0.0, 0.0, 0.0], 3, 1)", None),
            ("run([1.0], [0.0, 0.0], 2, 1)", Some("SHK-R007")),
            ("run([1.0, 2.0], [0.0, 0.0], 2, Int.MAX)", Some("SHK-R001")),
        ] {
            let src = format!("{run}\nfn main() {{ let _ = {call} }}");
            let ast = parse(&src).unwrap();
            let checked = check(&ast).unwrap();
            let want = checked.run(&mut vec![]).err();
            let mut core =
                ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
            let verified = ir::opt::verify_aot(&mut core, &Default::default()).unwrap();
            let jit = jit::compile_verified(&verified).unwrap();
            let got =
                jit.call_counted(jit.function("main").unwrap(), None, &mut Default::default());
            let site = |d: &Diagnostic| (d.code, d.span, d.backtrace.clone());
            assert_eq!(got.err().as_ref().map(site), want.as_ref().map(site));
            assert_eq!(want.map(|d| d.code), trap);
            assert_eq!(checks(jit.clif()).0, 0, "{}", jit.clif());
        }
    });
}

#[test]
fn nested_counters_form_one_index() {
    let run = "fn run(a: Array[Int], mut out: Array[Int], h: Int, w: Int) -> Int {
        for y in 0..<h {
            let mut s = 0
            for x in 0..<w {
                if a[y * w + x] > 2 { s = s ^ a[y * w + x] }
            }
            out[y] = s
        }
        out.len()
    }";
    let good = [
        "run([1, 2, 3, 4, 5, 6], [0, 0], 2, 3)",
        "run([1, 2, 3, 4, 5, 6], [0, 0, 0], 3, 2)",
        "run([1, 2, 3, 4, 5, 6], [0, 0], 2, 1)",
        "run([], [0, 0], 2, 0)",
        "run([], [], 0, 9)",
        "run([], [0], 1, -4)",
        "run([], [], -1, Int.MAX)",
    ];
    let traps = [
        ("run([1, 2, 3], [0, 0], 2, 3)", "SHK-R007", "y * w + x"),
        ("run([1, 2, 3], [0], 2, 1)", "SHK-R007", "y"),
        ("run([1], [0, 0], 2, Int.MAX)", "SHK-R007", "y * w + x"),
    ];
    let clif = cases(run, &good, &traps);
    assert_eq!(checks(&clif), (0, 0), "{clif}");
}

#[test]
fn checked_arithmetic_moves_into_the_guard() {
    let run = "fn run(mut a: Array[Int], n: Int, k: Int) -> Int {
        let mut last = 0
        for i in 0..<n {
            last = i * k + k - 1
            a[i] = if last > 9 { last } else { 9 }
        }
        last
    }";
    let clif = cases(
        run,
        &[
            "run([1, 2, 3, 4], 4, 3)",
            "run([1, 2, 3, 4], 4, 0)",
            // The guard wants nonnegative factors. The loop does not.
            "run([1, 2, 3, 4], 4, -3)",
            "run([1, 2, 3, 4], 0, Int.MAX)",
            "run([1, 2, 3, 4], 1, Int.MAX)",
            "run([], 0, Int.MIN)",
        ],
        &[
            // The sum of the first product and `k` fits, but not the second.
            ("run([1, 2, 3, 4], 2, Int.MAX)", "SHK-R001", "i * k + k"),
            ("run([1, 2, 3, 4], 3, Int.MAX)", "SHK-R001", "i * k + k"),
            ("run([1, 2, 3, 4], 4, Int.MIN)", "SHK-R001", "i * k + k - 1"),
            ("run([1, 2], 4, Int.MAX / 3)", "SHK-R007", "i"),
        ],
    );
    assert_eq!(checks(&clif), (0, 0), "{clif}");
}

#[test]
fn steps_and_inclusive_bounds_stop_at_the_last_value() {
    let run = "fn run(a: Array[Int], from: Int, n: Int) -> Int {
        let mut s = 0
        let mut i = from
        while i <= n {
            if a[i] > 1 { s = s ^ a[i] }
            i += 3
        }
        s
    }";
    cases(
        run,
        &[
            // The bound is no index, but the counter never gets there.
            "run([1, 2, 3, 4, 5], 0, 5)",
            "run([1, 2, 3, 4, 5], 1, 6)",
            "run([1, 2, 3, 4, 5], 9, 5)",
            "run([], 0, -1)",
            "run([], 0, Int.MIN)",
            "run([], Int.MAX, Int.MIN)",
        ],
        &[
            ("run([1, 2, 3, 4, 5], 0, 6)", "SHK-R007", "i"),
            ("run([1, 2, 3, 4, 5], -1, 4)", "SHK-R007", "i"),
            ("run([1, 2, 3], Int.MAX, Int.MAX)", "SHK-R007", "i"),
        ],
    );
}

/// A guard that fails costs the whole copy. It must not ask for something
/// that the loop may never do.
#[test]
fn a_conditional_or_bounded_access_keeps_its_check() {
    for (body, kept) in [
        // The branch protects the access, so `n` may be past the end.
        ("if i < a.len() { a[i] = 1 }", 1),
        ("if s > 3 { break }\n s += a[i]", 1),
    ] {
        let run = format!(
            "fn run(mut a: Array[Int], n: Int) -> Int {{
                let mut s = 0
                for i in 0..<n {{ {body} }}
                s + a[0]
            }}"
        );
        let src = format!("{run}\nfn main() {{ assert run([1, 2, 3, 4], 4) > 0 }}");
        let clif = parity(&src);
        assert_eq!(checks(&clif).0, kept, "{body}: {clif}");
    }
}

#[test]
fn aliases_get_their_own_buffer_before_a_write() {
    let run = "fn run(mut a: Array[Int], b: Array[Int], n: Int) -> Int {
        for i in 0..<n {
            if b[i & 3] > 1 { a[(i + 1) & 3] = b[i % b.len()] + i } else { a[i & 3] = 0 }
        }
        a[0] * 1000 + a[1] * 100 + a[2] * 10 + a[3]
    }";
    let src = format!(
        "{run}
        fn main() effects {{ Console }} {{
            let x = [1, 2, 3, 4]
            println(run(x, x, 9))
            println(x)
            println(run(x, [5, 1, 5, 1], 9))
            println(run([0, 0, 0, 0], x, 9))
            println(x)
        }}"
    );
    let clif = parity(&src);
    assert_eq!(checks(&clif).0, 0, "{clif}");
}

/// Random loops with every kind of index, over aliased, short and empty
/// arrays, from negative starts, and with factors that overflow.
#[test]
fn random_counted_loops_agree_with_the_evaluator() {
    struct Random(u64);
    impl Random {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % n
        }
        fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
            xs[self.below(xs.len())]
        }
        fn index(&mut self, i: &str) -> String {
            let k = self.pick(&[
                "#",
                "#",
                "# & 3",
                "# & 7",
                "(# + 5) & 3",
                "# & (n - 1)",
                "# % n",
                "# % a.len()",
                "(# + k) % b.len()",
                "# + k",
                "# * k",
                "# * k + 1",
                "n - 1 - #",
                "# / 2",
                "#i * n + #",
                "s & 3",
                "k",
            ]);
            k.replace("#i", "i").replace('#', i)
        }
        fn value(&mut self, i: &str) -> String {
            let k = self.index(i);
            match self.below(6) {
                0 => "s".into(),
                1 => format!("({k})"),
                2 | 3 => format!("b[{k}]"),
                _ => format!("a[{k}]"),
            }
        }
        fn block(&mut self, i: &str, depth: usize) -> String {
            let n = 1 + self.below(2);
            (0..n).map(|_| self.statement(i, depth) + "\n").collect()
        }
        fn statement(&mut self, i: &str, depth: usize) -> String {
            let (x, y, k) = (self.value(i), self.value(i), self.index(i));
            match self.below(if depth == 0 { 4 } else { 8 }) {
                0 => format!("s = (s * 3 + {x}) & 1023"),
                1 => format!("s = s ^ ({x} & 255)"),
                2 | 3 => format!("a[{k}] = {x} & 255"),
                4 => format!("if {x} < {y} {{ {} }}", self.block(i, depth - 1)),
                5 => {
                    let (yes, no) = (self.block(i, depth - 1), self.block(i, depth - 1));
                    format!("if {x} & 1 == 0 {{ {yes} }} else {{ {no} }}")
                }
                6 if i == "i" => {
                    let from = self.pick(&["0", "i", "k"]);
                    format!("for j in {from}..<n {{ {} }}", self.block("j", depth - 1))
                }
                _ => format!("if {x} > 900 {{ break }}"),
            }
        }
    }
    const SHARDS: u64 = 4;
    let shard = |shard: u64| {
        let (mut hits, mut traps) = (0, 0);
        for seed in 0..40 {
            let mut r = Random((seed * SHARDS + shard) * 7919 + 1);
            let body = r.block("i", 2);
            let arrays = r.pick(&["x, y", "x, x", "x, x", "y, x", "x, []", "[], y", "[1], x"]);
            let from = r.pick(&["0", "0", "0", "1", "-2"]);
            let n = r.pick(&["4", "4", "8", "3", "1", "0", "-1", "9"]);
            let k = r.pick(&["1", "1", "0", "2", "-1", "Int.MAX", "4611686018427387904"]);
            let step = r.pick(&["for i in from..<n", "for i in from..<n", "while i <= n"]);
            let (head, tail) = if step.starts_with("while") {
                ("let mut i = from\n", "i += 2")
            } else {
                ("", "")
            };
            let src = format!(
                "fn run(mut a: Array[Int], b: Array[Int], from: Int, n: Int, k: Int) -> Int {{
                    let mut s = 1
                    {head}
                    {step} {{
                        {body}
                        {tail}
                    }}
                    for v in a {{ s = (s * 31 + v) % 1000003 }}
                    s
                }}
                fn main() {{
                    let x = [1, 2, 3, 4, 250, 6, 7, 8]
                    let y = [9, 8, 7, 6]
                    let got = run({arrays}, {from}, {n}, {k})
                    assert x == [1, 2, 3, 4, 250, 6, 7, 8]
                    assert y == [9, 8, 7, 6]
                    assert got < 0
                }}"
            );
            let ast = parse(&src).unwrap();
            let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
            let d = checked.run(&mut vec![]).unwrap_err();
            let text = &src[d.span.start..d.span.end];
            traps += usize::from(d.code != "SHK-R003");
            let all = cycles(&compare(&src, Some((d.code, text))), 0);
            hits += usize::from(!promoted(&all).is_empty());
        }
        (hits, traps)
    };
    let found: Vec<_> = thread::scope(|s| {
        let all: Vec<_> = (0..SHARDS).map(|n| s.spawn(move || shard(n))).collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let hits: usize = found.iter().map(|f| f.0).sum();
    let traps: usize = found.iter().map(|f| f.1).sum();
    println!("{hits} copies, {traps} traps");
    // Most programs have a copy. Some trap, and many return.
    assert!(hits > 80 && (20..140).contains(&traps), "{found:?}");
}

/// With the mask on the left, the other operand is tried as a mask first. It
/// is none, so no guard covers its arithmetic, which has to keep every check.
#[test]
fn an_operand_that_is_no_mask_keeps_its_checks() {
    let index = [
        ("(n % 0)", "SHK-R002"),
        ("(Int.MIN % -1)", "SHK-R001"),
        ("(n % k)", "SHK-R002"),
        ("(m % (k - 1))", "SHK-R001"),
        ("(i + Int.MAX)", "SHK-R001"),
        ("(Int.MIN - i)", "SHK-R001"),
        ("(i * Int.MAX)", "SHK-R001"),
        ("((i + Int.MAX) % 4)", "SHK-R001"),
    ];
    for (index, code) in index {
        // A chain of blocks gets a counted copy, a branch a general one.
        for body in [
            "s = (s + a[3 & INDEX]) & 1023",
            "a[3 & INDEX] = s",
            "if s > 512 { s = 0 } else { s = (s + a[3 & INDEX]) & 1023 }",
            "s = (s + a[i & 3]) & 1023
             if s & 1 == 0 { a[3 & INDEX] = s } else { a[3 & INDEX] = 1 }",
        ] {
            let run = format!(
                "fn run(mut a: Array[Int], n: Int, k: Int, m: Int) -> Int {{
                    let mut s = 0
                    for i in 0..<n {{ {} }}
                    s + a[0]
                }}",
                body.replace("INDEX", index)
            );
            let main = |n| {
                let call = format!("run([1, 2, 3, 4], {n}, 0, Int.MIN)");
                format!("{run}\nfn main() {{ let _ = {call} }}")
            };
            let inner = index.strip_suffix(" % 4)").map(|x| &x[1..]);
            let span = inner.unwrap_or(index);
            let clif = compare(&main(4), Some((code, span)));
            assert!(!promoted(&cycles(&clif, 0)).is_empty(), "{body}: {clif}");
            // Nothing traps in a loop without iterations.
            parity(&main(0));
        }
    }
}

/// Run the CLIF of a read-only leaf `run(a, ..ints)` up to its first loop, and
/// report whether that is the promoted copy. Only the context, the frame and
/// a nonempty array can be read, so a look at the Header of an empty one fails.
fn enters_copy(clif: &str, len: i64, ints: &[i64]) -> bool {
    const CONTEXT: i64 = 0x1000;
    const CALLERS: i64 = 0x2000;
    const FRAME: i64 = 0x3000;
    const OWNER: i64 = 0x4000;
    const DATA: i64 = 0x5000;
    let body = clif.split("\n}").next().unwrap();
    let all = cycles(clif, 0);
    let [fast] = promoted(&all)[..] else {
        panic!("{clif}")
    };
    let graph = graph(body);
    let code = |l: &str| l.split(';').next().unwrap().trim().to_owned();
    let lines: Vec<_> = body.lines().map(code).collect();
    let words = |l: &str| -> Vec<String> {
        let split = l.split([' ', ',', '(', ')', ':']);
        let words = split.filter(|w| !w.is_empty() && !w.starts_with("fn"));
        words.map(str::to_owned).collect()
    };
    let aliases: BTreeMap<_, _> = lines.iter().filter_map(|l| l.split_once(" -> ")).collect();
    let resolve = |v: &str| {
        let mut v = v.to_owned();
        while let Some(to) = aliases.get(v.as_str()) {
            v = to.to_string();
        }
        v
    };
    // Depth and limit, and an array of one word per element.
    let mut memory = BTreeMap::from([
        (CONTEXT, 1),
        (CONTEXT + 4, 1000),
        (CONTEXT + 16, 0),
        (CONTEXT + 80, CALLERS),
        (FRAME + 8, 0),
        (FRAME + 16, 0),
    ]);
    let array = if len > 0 { [OWNER, DATA] } else { [0, 0] };
    if len > 0 {
        memory.insert(OWNER + i64::from(shiki_rt::layout::LANE_WIDTH), 8);
    }
    let mut args = [&[CONTEXT, FRAME], &array[..], &[len], ints].concat();
    let mut values = BTreeMap::<String, i64>::new();
    let mut block = "block0".to_owned();
    loop {
        if reachable(&graph, &block).contains(block.as_str()) {
            return fast.contains(graph[block.as_str()].as_str());
        }
        let named = |l: &&String| {
            let rest = l.strip_prefix(&block);
            rest.is_some_and(|r| r.starts_with(['(', ':', ' ']))
        };
        let start = lines.iter().position(|l| named(&l)).unwrap();
        let params = words(&lines[start]);
        let params = params.iter().skip(1).filter(|w| w.starts_with('v'));
        values.extend(params.cloned().zip(args));
        let mut target = None;
        for line in lines[start + 1..].iter().take_while(|l| !l.is_empty()) {
            if line.contains(" -> ") {
                continue;
            }
            let get = |v: &str| match v.parse() {
                Ok(n) => n,
                Err(_) => *values
                    .get(&resolve(v))
                    .unwrap_or_else(|| panic!("{v} in {line}: {clif}")),
            };
            let at = |place: &str| {
                let sign = place.find(['+', '-']).unwrap_or(place.len());
                let (base, offset) = place.split_at(sign);
                get(base) + offset.parse::<i64>().unwrap_or(0)
            };
            let all = words(line);
            let all: Vec<_> = all.iter().map(String::as_str).collect();
            // A block with its arguments, up to the next block.
            let edge = |rest: &[&str]| {
                let args = rest[1..].iter().take_while(|w| w.starts_with('v'));
                (rest[0].to_owned(), args.map(|v| get(v)).collect::<Vec<_>>())
            };
            match all[..] {
                ["jump", ..] => target = Some(edge(&all[1..])),
                [op, c, ..] if op.starts_with("brif") => {
                    let blocks = all.iter().enumerate();
                    let mut blocks = blocks.filter(|(_, w)| w.starts_with("block"));
                    let to = blocks.nth(usize::from(get(c) == 0)).unwrap().0;
                    target = Some(edge(&all[to..]));
                }
                [op, x, .., place] if op.starts_with("store") => {
                    memory.insert(at(place), get(x));
                }
                [id, "=", op, .., place] if op.starts_with("load") || op.starts_with("uload") => {
                    let place = at(place);
                    let value = memory.get(&place);
                    let value = *value.unwrap_or_else(|| panic!("{place:#x} in {line}: {clif}"));
                    values.insert(id.into(), value);
                }
                [id, "=", op, slot] if op.starts_with("stack_addr") => {
                    let slot: i64 = slot[2..].parse().unwrap();
                    values.insert(id.into(), 0x10000 + slot * 0x1000);
                }
                [id, "=", op, x] => {
                    let op = op.split('.').next().unwrap();
                    assert!(matches!(op, "iconst" | "uextend"), "{line}: {clif}");
                    values.insert(id.into(), get(x));
                }
                [id, bit, "=", op, x, y] if op.starts_with("ssub_overflow") => {
                    let (value, overflow) = get(x).overflowing_sub(get(y));
                    values.insert(id.into(), value);
                    values.insert(bit.into(), i64::from(overflow));
                }
                [id, "=", op, cc, x, y] if op.starts_with("icmp") => {
                    let (x, y) = (get(x), get(y));
                    let bit = match cc {
                        "eq" => x == y,
                        "ne" => x != y,
                        "slt" => x < y,
                        "sge" => x >= y,
                        "sgt" => x > y,
                        "ult" => (x as u64) < y as u64,
                        "uge" => x as u64 >= y as u64,
                        _ => panic!("{line}: {clif}"),
                    };
                    values.insert(id.into(), i64::from(bit));
                }
                [id, "=", op, x, y] => {
                    let (x, y) = (get(x), get(y));
                    let value = match op.split('.').next().unwrap() {
                        "iadd" => x.wrapping_add(y),
                        "band" => x & y,
                        "ishl" => x << y,
                        "smin" => x.min(y),
                        _ => panic!("{line}: {clif}"),
                    };
                    values.insert(id.into(), value);
                }
                _ => panic!("{line}: {clif}"),
            }
        }
        (block, args) = target.unwrap_or_else(|| panic!("end of {block}: {clif}"));
    }
}

/// A mask or a remainder makes the bound of the loop irrelevant for the array.
#[test]
fn a_bound_past_the_end_still_enters_the_counted_copy() {
    for (index, good, bad) in [
        ("i & 15", 16, 15),
        ("i & (n - 1)", 16, 15),
        ("i % n", 16, 15),
        ("i % k", 1, 0),
    ] {
        let run = format!(
            "fn run(a: Array[Int], n: Int, m: Int) -> Int {{
                let k = a.len()
                let mut s = 0
                for i in 0..<m {{ s = s ^ a[{index}] }}
                s
            }}"
        );
        let clif = cases(
            &run,
            &[&format!("run({SIXTEEN}, 16, 100)"), "run([], 16, 0)"],
            &[if index == "i % k" {
                ("run([], 16, 100)", "SHK-R002", index)
            } else {
                ("run([], 16, 100)", "SHK-R007", index)
            }],
        );
        assert_eq!(checks(&clif).0, 0, "{index}: {clif}");
        for (len, bound, copy) in [
            (16, 100, true),
            (16, 16, true),
            (16, 1, true),
            (good, 100, true),
            (bad, 100, false),
            (0, 100, false),
            (0, 1, false),
        ] {
            let got = enters_copy(&clif, len, &[16, bound]);
            assert_eq!(got, copy, "{index}, {len}, {bound}: {clif}");
        }
    }

    // The counter itself still needs an array as long as the loop.
    let run = "fn run(a: Array[Int], n: Int, m: Int) -> Int {
        let mut s = 0
        for i in 0..<m { s = s ^ a[i & 15] ^ a[i] }
        s
    }";
    let clif = cases(
        run,
        &[&format!("run({SIXTEEN}, 0, 16)"), "run([], 0, 0)"],
        &[
            (&format!("run({SIXTEEN}, 0, 17)"), "SHK-R007", "i"),
            ("run([], 0, 1)", "SHK-R007", "i & 15"),
        ],
    );
    for (len, bound, copy) in [(16, 16, true), (16, 17, false), (0, 1, false)] {
        assert_eq!(enters_copy(&clif, len, &[0, bound]), copy, "{clif}");
    }

    // Every end of an affine index has its own guard. Neither this loop nor one
    // with a mask may assume that its counter stays far from the end of Int.
    for index in ["i - k", "i & 15", "i % k"] {
        let run = format!(
            "fn run(a: Array[Int], from: Int, m: Int, k: Int) -> Int {{
                let mut s = 0
                for i in from..<m {{ s = s * 3 % 1009 + a[{index}] }}
                s
            }}"
        );
        let mut good = vec![format!("run({SIXTEEN}, 90, 100, 90)")];
        if index == "i - k" {
            good.push(format!("run({SIXTEEN}, Int.MAX - 9, Int.MAX, Int.MAX - 9)"));
            good.push(format!("run({SIXTEEN}, Int.MAX - 1, Int.MAX, Int.MAX - 9)"));
        } else {
            for from in [1, 9, 63, 64, 65, 200] {
                good.push(format!("run({SIXTEEN}, Int.MAX - {from}, Int.MAX, 16)"));
            }
        }
        if index == "i % k" {
            good.remove(0);
        }
        let good: Vec<_> = good.iter().map(String::as_str).collect();
        let clif = cases(
            &run,
            &good,
            &[(
                "run([], Int.MAX - 9, Int.MAX, Int.MAX - 9)",
                "SHK-R007",
                index,
            )],
        );
        let k = if index == "i - k" { 90 } else { 16 };
        for (len, copy) in [(16, true), (0, false)] {
            assert_eq!(
                enters_copy(&clif, len, &[90, 100, k]),
                copy,
                "{index}: {clif}"
            );
        }
        let (from, k) = (i64::MAX - 9, if k == 90 { i64::MAX - 9 } else { 16 });
        assert!(
            enters_copy(&clif, 16, &[from, i64::MAX, k]),
            "{index}: {clif}"
        );
    }

    // Written arrays, and two of them, of which one is empty.
    let run = "fn run(mut a: Array[Int], b: Array[Int], m: Int) -> Int {
        let mut s = 0
        for i in 0..<m {
            s = s ^ b[i & 3]
            a[i & 7] = s + i
        }
        s * 100 + a[0]
    }";
    let clif = cases(
        run,
        &[
            "run([1, 2, 3, 4, 5, 6, 7, 8], [9, 8, 7, 6], 100)",
            "run([1], [9], 1)",
        ],
        &[
            ("run([], [1, 2, 3, 4], 100)", "SHK-R007", "i & 7"),
            (
                "run([1, 2, 3, 4, 5, 6, 7, 8], [], 100)",
                "SHK-R007",
                "i & 3",
            ),
            ("run([], [], 1)", "SHK-R007", "i & 3"),
        ],
    );
    assert_eq!(checks(&clif).0, 0, "{clif}");
}
