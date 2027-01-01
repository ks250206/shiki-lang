//! Issue #1255: a conditional between two scalar arms is a selection. No trap of
//! an arm may happen unless the program takes that arm.
use super::{compare, compile, parity};
use shiki_interpreter::check;
use shiki_syntax::parse;

fn selected(src: &str) -> usize {
    compile(src, |jit| jit.selected_branches())
}

const CRC: &str = "
fn crc32(data: Array[Int]) -> Int {
    let mut crc = 0xffffffff
    for x in data {
        crc = crc ^ x
        for j in 0..<8 {
            crc = if (crc & 1) != 0 { (crc / 2) ^ 0xedb88320 } else { crc / 2 }
        }
    }
    crc ^ 0xffffffff
}";

#[test]
fn the_bits_of_a_checksum_have_no_branch() {
    let src = format!(
        "{CRC}
fn main() {{
    assert crc32([49, 50, 51, 52, 53, 54, 55, 56, 57]) == 0xcbf43926
    assert crc32([]) == 0
}}"
    );
    parity(&src);
    // In the original inner loop and in its copy.
    assert!(selected(&src) >= 2, "{}", selected(&src));
}

/// Each arm of `step` with a check that only the taken arm may fail.
#[test]
fn only_the_taken_arm_traps() {
    let arms = [
        ("s + big", "s", true),
        ("s", "s - 1 - big", true),
        ("s * big", "s * 2 - 3", true),
        ("-(s - big - 1)", "s & 7", true),
        ("s + big", "s - 1 - big - 1", true),
        // These stop the processor, so they keep the branch.
        ("1 / zero", "s", false),
        ("s", "s % zero", false),
        ("big / (zero - 1)", "s + 1", false),
        ("a[s & 7]", "s", false),
    ];
    let agree = |(yes, no, selects): (&str, &str, bool)| {
        let run = format!(
            "fn run(a: Array[Int], big: Int, zero: Int, start: Int) -> Int {{
                let mut s = start
                for i in 0..<a.len() {{
                    s = if a[i] > 0 {{ {yes} }} else {{ {no} }}
                }}
                s
            }}"
        );
        // The values that no arm can fail for.
        let fine = format!(
            "{run}\nfn main() {{
                assert run([1, 0, -1, 1, 0], 1, 2, 1) != 12345
                assert run([], Int.MAX, 0, 1) == 1
            }}"
        );
        parity(&fine);
        assert_eq!(selected(&fine) > 0, selects, "{yes} / {no}");
        // Every prefix of either arm with values for which one of them fails.
        for input in ["[1]", "[0]", "[0, 0, 1]", "[1, 1, 0]", "[-1, 1, 1]"] {
            for big in ["Int.MAX", "Int.MIN", "0"] {
                for start in ["0", "5", "-5"] {
                    let src = format!(
                        "{run}\nfn main() {{ assert run({input}, {big}, 0, {start}) == 12345 }}"
                    );
                    let ast = parse(&src).unwrap();
                    let error = check(&ast).unwrap().run(&mut vec![]).unwrap_err();
                    let text = src[error.span.start..error.span.end].to_owned();
                    compare(&src, Some((error.code, &text)));
                }
            }
        }
    };
    std::thread::scope(|scope| {
        for arm in arms {
            scope.spawn(move || agree(arm));
        }
    });
}

#[test]
fn an_arm_may_be_missing_or_have_several_results() {
    let src = "
fn bounds(a: Array[Int]) -> (Int, Int, Int) {
    let mut lo = Int.MAX
    let mut hi = Int.MIN
    let mut n = 0
    for x in a {
        if x < lo { lo = x
            n += 1 }
        if x > hi { hi = x }
        if x & 1 != 0 { lo -= 1
 n += 2 }
    }
    (lo, hi, n)
}
fn collatz(start: Int) -> Int {
    let mut n = start
    let mut steps = 0
    while n != 1 { n = if n % 2 == 0 { n / 2 } else { 3 * n + 1 }
        steps += 1 }
    steps
}
fn main() {
    assert bounds([4, 7, 2, 9, 2]) == (1, 9, 6)
    assert bounds([]) == (Int.MAX, Int.MIN, 0)
    assert collatz(27) == 111
    assert collatz(-4 + 5) == 0
}";
    parity(src);
    assert!(selected(src) >= 3, "{}", selected(src));
    // The product overflows on the way.
    compare(
        &format!("{src}\nfn far() -> Int {{ collatz(Int.MAX) }}")
            .replace("assert collatz(27) == 111", "let _ = collatz(Int.MAX)"),
        Some(("SHK-R001", "3 * n")),
    );
}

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
    fn index(&mut self) -> &'static str {
        self.pick(&["i", "i", "j", "k % 6", "(i + k) & 3", "k"])
    }
    fn scalar(&mut self) -> String {
        let (i, j, n) = (self.index(), self.index(), self.below(9));
        match self.below(12) {
            0 => format!("a[{i}]"),
            1 => format!("b[{i}]"),
            2 => format!("c[{i}] + d[{j}]"),
            3 => format!("e[{i}] * 3"),
            4 => format!("rows[{i}].x"),
            5 => format!("rows[{i}].y - {n}"),
            6 => format!("s * {n} - t"),
            7 => "t + big".into(),
            8 => "(s ^ t) & 1023".into(),
            9 => format!("s / (t - {n})"),
            10 => "(s * 8) / 4".into(),
            _ => format!("{n}"),
        }
    }
    fn condition(&mut self) -> String {
        let (i, j) = (self.index(), self.index());
        match self.below(6) {
            0 => format!("rows[{i}] == rows[{j}]"),
            1 => format!("f[{i}]"),
            2 => "s & 1 == 0".into(),
            _ => {
                let (x, y) = (self.scalar(), self.scalar());
                format!("{x} {} {y}", self.pick(&["<", "==", "!=", ">="]))
            }
        }
    }
    fn statement(&mut self, depth: usize) -> String {
        let (i, x, y) = (self.index(), self.scalar(), self.scalar());
        match self.below(if depth == 0 { 9 } else { 13 }) {
            0 => format!("s = ({x}) % 9973"),
            1 => format!("t = ({x}) % 977"),
            2 => format!("{}[{i}] = ({x}) % 100", self.pick(&["a", "b", "c", "d"])),
            3 => format!("rows[{i}] = P {{ x: ({x}) % 50, y: ({y}) % 50 }}"),
            4 => format!("f[{i}] = {}", self.condition()),
            5 => "i = (i + 1) % 6".into(),
            6 => "j = (j + 5) % 6".into(),
            7 | 8 => {
                let to = self.pick(&["s", "t"]);
                let condition = self.condition();
                format!("{to} = if {condition} {{ {x} }} else {{ {y} }}")
            }
            9 => format!(
                "let old = rows[{i}]\n {} \n s = (s + old.x * 5 + old.y) % 9973",
                self.block(depth - 1)
            ),
            10 => format!("if {} {{ log = log.push(s) }}", self.condition()),
            11 => format!("if {} {{ a = b }}", self.condition()),
            _ => {
                let condition = self.condition();
                let (yes, no) = (self.block(depth - 1), self.block(depth - 1));
                format!("if {condition} {{ {yes} }} else {{ {no} }}")
            }
        }
    }
    fn block(&mut self, depth: usize) -> String {
        let n = 1 + self.below(3);
        (0..n).map(|_| self.statement(depth) + "\n").collect()
    }
}

/// Loops over up to seven arrays with records, pushes, aliases and selections.
/// Some functions call themselves from the loop and have no frame. Every
/// program ends in a trap or in an assertion that shows its final state.
#[test]
fn random_regions_agree_with_the_evaluator() {
    let seeds = std::env::var("SHIKI_REGION_SEEDS").map_or(20, |n| n.parse().unwrap());
    let shard = |shard: u64| {
        let (mut traps, mut selections, mut copies) = (0, 0, 0);
        for seed in 0..seeds as u64 {
            let mut r = Random((seed * 8 + shard) * 104729 + 1);
            let body = r.block(2);
            let recursive = r.below(2) == 0;
            let call = if recursive {
                "if k == 3 && depth > 0 { s = (s + run(a, b, c, d, e, f, rows, big, depth - 1)) % 9973 }"
            } else {
                ""
            };
            let head = r.pick(&["while k < 24 {", "for z in 0..<24 {"]);
            let arrays = r.pick(&[
                "x, y, [1, 2, 3, 4, 5, 6], [6, 5, 4, 3, 2, 1]",
                "x, x, x, y",
                "y, x, [3, 3, 3, 3, 3, 3], x",
                "x, [1, 2, 3], y, y",
            ]);
            let big = r.pick(&["1", "-3", "Int.MAX - 300", "Int.MIN + 200"]);
            let src = format!(
                "struct P {{ x: Int, y: Int }}
            fn run(mut a: Array[Int], mut b: Array[Int], mut c: Array[Int], mut d: Array[Int],
                e: Array[Int], mut f: Array[Bool], mut rows: Array[P], big: Int, depth: Int) -> Int {{
                let mut log: Array[Int] = []
                let (mut i, mut j, mut k, mut s, mut t) = (0, 5, 0, 1, 2)
                {head}
                    k += 1
                    {body}
                    {call}
                }}
                for v in [a, b, c, d, e, log] {{ for n in v {{ s = (s * 31 + n) % 1000003 }} }}
                for p in rows {{ s = (s * 31 + p.x * 7 + p.y) % 1000003 }}
                for v in f {{ s = s * 2 % 1000003 + if v {{ 1 }} else {{ 0 }} }}
                s * 100 + i * 10 + j + t
            }}
            fn main() {{
                let x = [5, 3, 1, 4, 2, 6]
                let y = [2, 2, 9, 0, 7, 1, 8]
                let rows = [P {{ x: 1, y: 2 }}, P {{ x: 1, y: 2 }}, P {{ x: 0, y: 2 }}, P {{ x: 3, y: 3 }}, P {{ x: 1, y: 2 }}, P {{ x: 9, y: 0 }}]
                let f = [true, false, false, true, true, false]
                let r = run({arrays}, x, f, rows, {big}, 2)
                assert x == [5, 3, 1, 4, 2, 6]
                assert y == [2, 2, 9, 0, 7, 1, 8]
                assert rows[0] == P {{ x: 1, y: 2 }} && rows[5] == P {{ x: 9, y: 0 }}
                assert f == [true, false, false, true, true, false]
                assert r == -1
            }}"
            );
            let ast = parse(&src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
            let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
            let error = checked.run(&mut vec![]).unwrap_err();
            let text = src[error.span.start..error.span.end].to_owned();
            compare(&src, Some((error.code, &text)));
            traps += usize::from(text != "r == -1");
            let (selected, copied) =
                compile(&src, |jit| (jit.selected_branches(), jit.general_copies()));
            selections += usize::from(selected > 0);
            copies += usize::from(copied > 0);
        }
        (traps, selections, copies)
    };
    let (traps, selections, copies) = std::thread::scope(|scope| {
        let shards: Vec<_> = (0..8).map(|n| scope.spawn(move || shard(n))).collect();
        shards.into_iter().fold((0, 0, 0), |sum, handle| {
            let (traps, selections, copies) = handle.join().unwrap();
            (sum.0 + traps, sum.1 + selections, sum.2 + copies)
        })
    });
    // The generator must keep reaching the interesting cases.
    assert!(
        (seeds..7 * seeds).contains(&traps) && selections > seeds && copies > seeds,
        "{traps} {selections} {copies}"
    );
}

/// Recursive interpreters without a Slot frame, whose loop moves an array along
/// in registers and leaves its copy for a call, a push or a trap.
#[test]
fn random_frameless_loops_agree_with_the_evaluator() {
    const ARMS: [&str; 12] = [
        "cells[at] = (cells[at] + n) & 255",
        "cells[at] = cells[(at + n) % 4] - n",
        "at += n",
        "at = (at + 7) % 4",
        "if n > 2 { cells = cells.push(acc) }",
        "acc = if cells[at] & 1 == 0 { acc + n } else { acc * 2 - at }",
        "acc = (acc ^ cells[at]) & 1023",
        "acc = acc / (n - 3)",
        "acc = if n == 1 { acc * big } else { acc }",
        "if cells[at] > n { at = 0 } else { cells[at] = acc % 64 }",
        "let t = cells[0]\n cells[0] = cells[at]\n cells[at] = t",
        "assert acc != n",
    ];
    fn list(r: &mut Random, depth: usize) -> String {
        let n = 2 + r.below(6);
        let ops: Vec<_> = (0..n)
            .map(|_| match r.below(if depth == 0 { 5 } else { 7 }) {
                0 => "Op.A".to_owned(),
                1 => "Op.B".into(),
                k @ 2..=4 => format!("Op.{}({})", ["C", "D", "E"][k - 2], r.below(6)),
                _ => format!("Op.Loop({}, {})", 1 + r.below(3), list(r, depth - 1)),
            })
            .collect();
        format!("[{}]", ops.join(", "))
    }
    let seeds = std::env::var("SHIKI_REGION_SEEDS").map_or(20, |n| n.parse().unwrap());
    let shard = |shard: u64| {
        let (mut traps, mut copies) = (0, 0);
        for seed in 0..seeds as u64 {
            let mut r = Random((seed * 8 + shard) * 15485863 + 7);
            let arms: Vec<_> = (0..5).map(|_| r.pick(&ARMS)).collect();
            let fixed = |arm: &str| format!("{{ let n = 1\n {arm} }}");
            let (ops, big) = (list(&mut r, 2), r.pick(&["3", "Int.MAX"]));
            let cells = r.pick(&["xs", "[1, 2, 3, 4]", "[9, 0, 9, 0, 1]"]);
            let src = format!(
                "enum Op {{ A, B, C(Int), D(Int), E(Int), Loop(Int, Array[Op]) }}
            struct Tape {{ cells: Array[Int], at: Int, acc: Int }}
            fn run(ops: Array[Op], t: Tape, big: Int) -> Tape {{
                let Tape {{ cells: mut cells, at: mut at, acc: mut acc }} = t
                for i in 0..<ops.len() {{
                    match ops[i] {{
                        A => {},
                        B => {},
                        C(n) => {{ {} }},
                        D(n) => {{ {} }},
                        E(n) => {{ {} }},
                        Loop(times, body) => {{
                            let mut k = 0
                            while k < times {{
                                let next = run(body, Tape {{ cells: cells, at: at, acc: acc }}, big)
                                cells = next.cells
                                at = next.at
                                acc = (next.acc + k) % 100003
                                k += 1
                            }}
                        }},
                    }}
                }}
                Tape {{ cells: cells, at: at, acc: acc }}
            }}
            fn main() {{
                let xs = [4, 1, 7, 2]
                let t = run({ops}, Tape {{ cells: {cells}, at: 1, acc: 5 }}, {big})
                assert xs == [4, 1, 7, 2]
                let mut s = t.at * 7 + t.acc
                for x in t.cells {{ s = (s * 31 + x) % 1000003 }}
                assert s == -1
            }}",
                fixed(arms[0]),
                fixed(arms[1]),
                arms[2],
                arms[3],
                arms[4],
            );
            let ast = parse(&src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
            let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
            let error = checked.run(&mut vec![]).unwrap_err();
            let text = src[error.span.start..error.span.end].to_owned();
            compare(&src, Some((error.code, &text)));
            traps += usize::from(text != "s == -1");
            copies += usize::from(compile(&src, |jit| jit.general_copies()) > 0);
        }
        (traps, copies)
    };
    let (traps, copies) = std::thread::scope(|scope| {
        let shards: Vec<_> = (0..8).map(|n| scope.spawn(move || shard(n))).collect();
        shards.into_iter().fold((0, 0), |sum, handle| {
            let (traps, copies) = handle.join().unwrap();
            (sum.0 + traps, sum.1 + copies)
        })
    });
    assert!(
        (seeds..7 * seeds).contains(&traps) && copies > 4 * seeds,
        "{traps} {copies}"
    );
}
