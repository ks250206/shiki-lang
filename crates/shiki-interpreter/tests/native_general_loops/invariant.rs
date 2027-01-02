//! Issue #1264: loops that carry Strings and maps or call, and still keep the
//! buffers of the arrays they never change in registers. Every program runs in
//! the evaluator, with the original loops and with the copies, and no run may
//! leak.
use super::{compare, compile, on_big_stack, parity};
use shiki_interpreter::{check, native_codegen::jit};
use shiki_syntax::parse;
use std::time::{Duration, Instant};

/// How many loops have such a copy, after a comparison of all builds.
fn copies(src: &str) -> usize {
    parity(src);
    compile(src, |jit| jit.invariant_copies())
}

/// The scanner of a template: characters, a String, and a table of Strings.
/// `shiki-cli --test native_value_ops` has a program with a map and a heap.
#[test]
fn a_loop_with_strings_and_lookups_keeps_the_characters() {
    let src = r#"
struct Var { name: Char, text: String }
fn get(vars: Array[Var], name: Char) -> Option[String] {
    for v in vars { if v.name == name { return Some(v.text) } }
    None
}
fn show(c: Char) -> String {
    match c { '{' => "{", '}' => "}", '<' => "<", '>' => ">", 'a' => "a", 'p' => "p", _ => "q" }
}
fn render(cs: Array[Char], vars: Array[Var]) -> String {
    let n = cs.len()
    let mut out = ""
    let mut i = 0
    while i < n {
        if i + 1 < n && cs[i] == '{' && cs[i + 1] == '{' {
            let mut j = i + 2
            while j + 1 < n {
                if cs[j] == '}' && cs[j + 1] == '}' { break }
                j += 1
            }
            if j + 1 < n {
                match get(vars, cs[i + 2]) {
                    Some(v) => { out += v },
                    None => {},
                }
                i = j + 2
                continue
            }
        }
        out += show(cs[i])
        i += 1
    }
    out
}
fn main() {
    let vars = [Var { name: 'a', text: "one" }, Var { name: 'b', text: "" }]
    assert render([], vars) == ""
    assert render(['p', 'q'], vars) == "pq"
    let text = ['<', '{', '{', 'a', '}', '}', '{', '{', 'b', '}', '}', '{', '{', 'c', '}', '}', '>', '{', '{', 'a']
    assert render(text, vars) == "<one>{{a"
    assert render(['{', '{', 'a', '}', '}', '{', '{', 'a', ' ', '}', '}'], vars) == "oneone"
    assert text.len() == 20
}"#;
    assert!(copies(src) >= 1);
}

#[test]
fn a_trap_in_such_a_loop_reports_the_same_and_frees_everything() {
    for (head, body, lanes) in [
        // Out of bounds behind, before and inside a call.
        ("", "log += a[i].to_string()", "[7, 8, 9]"),
        ("", "log += \"-\"\n s += a[i]", "[7, 8, 9]"),
        ("", "let t = [log]\n s += t.len() * a[i]", "[7, 8, 9]"),
        ("", "s += 1\n log += a[i].to_string()", "[]"),
    ] {
        let run = format!(
            "fn run(a: Array[Int], n: Int) -> String {{
                {head}
                let mut log = \"\"
                let mut s = 0
                let mut i = 0
                while i < n {{
                    {body}
                    i += 1
                }}
                log + s.to_string()
            }}"
        );
        let good = format!("{run}\nfn main() {{ let _ = run([1, 2, 3], 3) }}");
        assert_eq!(copies(&good), 1, "{body}");
        let bad = format!("{run}\nfn main() {{ let _ = run({lanes}, 4) }}");
        compare(&bad, Some(("SHK-R007", "i")));
        compare(
            &bad.replace(", 4)", ", 1)").replace("i = 0", "i = -1"),
            Some(("SHK-R007", "i")),
        );
    }
    // Another trap than that of the array.
    let src = "fn run(a: Array[Int]) -> String {
        let mut log = \"\"
        for i in 0..<9 { log += (a[i & 3] + Int.MAX).to_string() }
        log
    }
    fn main() { let _ = run([1, 2, 3, 4]) }";
    compare(src, Some(("SHK-R001", "(a[i & 3] + Int.MAX)")));
    assert_eq!(compile(src, |jit| jit.invariant_copies()), 1);
}

#[test]
fn a_deferred_block_runs_on_every_way_out() {
    let run = r#"
fn run(a: Array[Int], stop: Int) -> String effects { Console } {
    let mut log = ""
    for i in 0..<9 {
        defer { println(log + "/" + a[0].to_string()) }
        if i == stop { return log }
        if i == stop - 20 { break }
        log += a[i].to_string()
    }
    log + "."
}"#;
    let good = format!(
        "{run}\nfn main() effects {{ Console }} {{
            let a = [1, 2, 3]
            println(run(a, 2))
            println(run(a, 0))
            println(run(a, 22))
            println(a)
        }}"
    );
    assert!(copies(&good) >= 1);
    let bad = format!("{run}\nfn main() effects {{ Console }} {{ println(run([4, 5], 7)) }}");
    compare(&bad, Some(("SHK-R007", "i")));
}

#[test]
fn early_exits_leave_the_copy() {
    let src = r#"
fn find(words: Array[String], codes: Array[Int], want: Int) -> String {
    let mut seen = ""
    let mut i = 0
    loop {
        if i == codes.len() { break }
        if codes[i] == want { return words[i] + "@" + seen }
        if codes[i] < 0 { i += 1; continue }
        seen += words[i]
        i += 1
    }
    seen + "!"
}
fn main() {
    let (w, c) = (["a", "b", "c", "d"], [4, -1, 6, 7])
    assert find(w, c, 4) == "a@"
    assert find(w, c, 7) == "d@ac"
    assert find(w, c, 9) == "acd!"
    assert find([], [], 9) == "!"
    assert w == ["a", "b", "c", "d"] && c == [4, -1, 6, 7]
}"#;
    assert!(copies(src) >= 1);
}

#[test]
fn every_lane_and_a_field_of_a_record_have_buffers() {
    let src = r#"
enum Kind { Word, Space, Mark }
struct Text { chars: Array[Char], flags: Array[Bool], weights: Array[F64], small: Array[F32], name: String }
fn walk(t: Text, kinds: Array[Kind], n: Int) -> String {
    let mut out = t.name
    let mut sum = 0.0
    for i in 0..<n {
        if t.flags[i] { out += if t.chars[i] == 'y' { "y" } else { "x" } }
        match kinds[i] {
            Word => { sum = sum + t.weights[i] },
            Space => { out += "_" },
            Mark => { sum = sum + t.small[i].to_f64() },
        }
    }
    out + sum.to_string()
}
fn main() {
    let t = Text {
        chars: ['x', 'y', 'z'], flags: [true, false, true],
        weights: [0.5, 0.25, 2.0], small: [1.5f32, 0.5f32, 4.0f32], name: ">",
    }
    assert walk(t, [Word, Space, Mark], 3) == ">x_x4.5"
    assert walk(t, [Word, Space, Mark], 0) == ">0"
    assert walk(t, [Mark, Mark, Mark], 3) == ">xx6"
}"#;
    assert_eq!(copies(src), 1);
    compare(
        &src.replace("Mark], 3)", "Mark], 4)"),
        Some(("SHK-R007", "i")),
    );
}

#[test]
fn shared_views_and_narrow_lanes_read_the_same() {
    // The guards refuse a view with an offset and an empty array. Such a
    // call runs the original loop.
    let src = r#"
fn total(a: Slice[Int], tag: String) -> String {
    let mut out = tag
    for i in 0..<a.len() { out += a[i].to_string() }
    out
}
fn real(a: Array[F64], tag: String) -> String {
    let mut out = tag
    for i in 0..<a.len() { out += a[i].to_string() }
    out
}
fn main() {
    let a = [1, 2, 3, 4]
    let b = a
    assert total(a.view(0, 4), "") == "1234"
    assert total(a.view(1, 3), "x") == "x23"
    assert total(b.view(2, 2), "y") == "y"
    assert real([1.0, 2.5], "") == "12.5"
    assert real([], "z") == "z"
}"#;
    assert_eq!(copies(src), 2);
}

/// An array that the loop changes keeps its checks and its copies on write,
/// even if it starts as the one that the loop reads.
#[test]
fn a_changed_array_never_keeps_its_buffer() {
    for body in [
        // Written, extended, replaced, and given away.
        "log += b[i].to_string()\n b[i] = i",
        "log += b[i].to_string()\n b = b.push(i)",
        "log += b[i].to_string()\n b = [i, i, i, i]",
        "log += b[i].to_string()\n b = touch(b, i)",
        "b[i] = i\n log += b[3 - i].to_string()",
        "let old = b\n b[i] = 9\n log += old[i].to_string() + b[i].to_string()",
    ] {
        let src = format!(
            r#"
fn touch(mut b: Array[Int], i: Int) -> Array[Int] {{ b[i] = b[i] * 2; b }}
fn run(a: Array[Int]) -> String {{
    let mut b = a
    let mut log = ""
    for i in 0..<4 {{
        {body}
    }}
    log + ";" + b[0].to_string() + b[1].to_string() + b[2].to_string() + b[3].to_string()
}}
fn main() effects {{ Console }} {{
    let a = [5, 6, 7, 8]
    println(run(a))
    println(run([5, 6, 7, 8]))
    println(a)
}}"#
        );
        assert_eq!(copies(&src), 0, "{body}");
        // The array behind it keeps its value and its buffer.
        let both = src.replace("log += ", "log += a[i].to_string() + ");
        assert_eq!(copies(&both), 1, "{body}");
    }
}

/// The array of the copy is the source of an update in the same loop. This is
/// no write to it, but such an array stays out as well.
#[test]
fn an_array_that_an_update_starts_from_stays_out() {
    let src = r#"
fn run(a: Array[Int]) -> String {
    let mut log = ""
    for i in 0..<3 {
        let mut b = a
        b[i] = 0
        log += a[i].to_string() + b[i].to_string() + b[0].to_string()
    }
    log
}
fn main() {
    let a = [1, 2, 3]
    assert run(a) == "100201301" || run(a) == "100200300"
    assert run([1, 2, 3]) == run(a)
    assert a == [1, 2, 3]
}"#;
    assert_eq!(copies(src), 0);
}

#[test]
fn closures_and_calls_may_hold_the_array() {
    // The callee and the closure have references of their own, and change their
    // array while the loop has the buffer.
    let src = r#"
fn bump(mut a: Array[Int], i: Int) -> Int { a[i] += 100; a = a.push(1); a[i] + a.len() }
fn run(a: Array[Int], f: fn(Int) -> Int) -> String {
    let mut log = ""
    let mut kept: Array[Array[Int]] = []
    for i in 0..<a.len() {
        log += a[i].to_string() + "," + bump(a, i).to_string() + "," + f(i).to_string() + ";"
        kept = kept.push(a)
        if a[i] > 2 { kept = [] }
    }
    log + kept.len().to_string()
}
fn main() {
    let a = [1, 2, 3]
    let f = fn(i: Int) { let mut b = a; b[i] = b[i] * 7; b[i] + a[i] }
    assert run(a, f) == "1,105,8;2,106,16;3,107,24;0"
    assert a == [1, 2, 3]
}"#;
    assert_eq!(copies(src), 1);
}

#[test]
fn a_copied_loop_still_polls() {
    let src = r#"fn main() {
        let a = [0, 1, 2, 3]
        let mut i = 0
        let mut log = ""
        loop {
            log = a[i & 3].to_string()
            i += a[1]
            if log == "x" { break }
        }
        assert a[0] == 0
    }"#;
    on_big_stack(|| {
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap();
        let jit = jit::compile(&checked).unwrap();
        assert_eq!(jit.invariant_copies(), 1);
        let mut counts = jit::Counts::default();
        let start = Instant::now();
        let main = jit.function("main").unwrap();
        let deadline = Some(jit::Deadline::after(10));
        let err = jit.call_counted(main, deadline, &mut counts).unwrap_err();
        assert_eq!(err.code, "SHK-R009");
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(counts.alloc_count > 0);
        assert_eq!(counts.alloc_count, counts.free_count);
    });
}

/// An inner loop over an array that only it leaves alone gets its own copy, and
/// so does what remains around it.
#[test]
fn an_inner_loop_with_more_to_keep_has_its_own_copy() {
    let src = r#"
fn run(rows: Array[Array[Int]], weight: Array[Int]) -> String {
    let mut log = ""
    for r in 0..<rows.len() {
        let row = rows[r]
        if weight[r] > 0 {
            let mut i = 0
            while i < row.len() {
                log += (row[i] * weight[r]).to_string()
                i += 1
            }
        }
        log += weight[r].to_string() + ";"
    }
    log
}
fn main() {
    assert run([[1, 2], [], [3], [4, 5]], [1, 2, 0, 3]) == "121;2;0;12153;"
    assert run([], []) == ""
}"#;
    assert_eq!(copies(src), 2);
}

#[derive(Clone)]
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

    fn value(&mut self) -> String {
        let k = self.pick(&["i", "i", "j", "i + 1", "s & 3", "(i + j) % 6", "0"]);
        let array = self.pick(&["a", "a", "a", "b", "t.xs", "w", "s", "r"]);
        match array {
            "s" => "s".into(),
            "r" => format!("rows[{k}].len()"),
            _ => format!("{array}[{k}]"),
        }
    }

    fn block(&mut self, depth: usize) -> String {
        let n = 1 + self.below(3);
        (0..n).map(|_| self.statement(depth) + "\n").collect()
    }

    fn statement(&mut self, depth: usize) -> String {
        let (x, y) = (self.value(), self.value());
        match self.below(if depth == 0 { 15 } else { 20 }) {
            0 => "i = (i + 1) % 6".into(),
            1 => "j = (j + 5) % 6".into(),
            2 | 3 => format!("s = (s * 3 + {x}) % 997"),
            4 | 5 => format!("log += {x}.to_string()"),
            6 => format!("m = m.push(\"v\" + {x}.to_string())"),
            7 => "log += m[s % m.len()]".into(),
            8 => format!("w[j] = {x}"),
            9 => format!("w = w.push({x})"),
            10 => "w = a".into(),
            11 => "w = b".into(),
            12 => format!("s = (s + f({x})) % 997"),
            13 => format!("rows = rows.push([{x}])"),
            14 => format!("s = (s + change(a, j, {x})) % 997"),
            15 | 16 => {
                let (yes, no) = (self.block(depth - 1), self.block(depth - 1));
                format!("if {x} < {y} {{ {yes} }} else {{ {no} }}")
            }
            17 => {
                let body = self.block(depth - 1);
                format!("for z in rows[j % rows.len()] {{ s = (s + z) % 997\n {body} }}")
            }
            18 => format!("if {x} > {y} && k > 9 {{ break }}"),
            _ => format!("if {x} == {y} && k > 4 {{ return log }}"),
        }
    }
}

/// Loops with Strings, maps, calls and closures around reads of arrays. Some of
/// these are also written, pushed or shared. Each program ends in a trap or in
/// an assertion that shows its final state.
#[test]
fn random_invariant_arrays_agree_with_the_evaluator() {
    let seeds = std::env::var("SHIKI_REGION_SEEDS").map_or(20, |n| n.parse().unwrap());
    let shard = |shard: u64| {
        let (mut traps, mut copied) = (0, 0);
        for seed in 0..seeds as u64 {
            let mut r = Random((seed * 8 + shard) * 15485863 + 3);
            let body = r.block(2);
            let head = r.pick(&["while k < 24 {", "for _ in 0..<24 {"]);
            let call = r.pick(&["x, y", "x, x", "y, x", "x, [1, 2, 3, 4]", "[], x", "y, y"]);
            let defer = r.pick(&["", "", "defer { s += 1 }"]);
            let src = format!(
                "struct T {{ xs: Array[Int], name: String }}
            fn change(mut a: Array[Int], i: Int, x: Int) -> Int {{ a[i] = x; a[i] + a[0] }}
            fn run(a: Array[Int], b: Array[Int], t: T, f: fn(Int) -> Int) -> String {{
                let mut m = [\"-\", t.name]
                let mut rows = [a, b]
                let mut w = b
                let mut log = t.name
                let (mut i, mut j, mut k, mut s) = (0, 5, 0, 1)
                {head}
                    {defer}
                    k += 1
                    {body}
                }}
                for n in w {{ s = (s * 31 + n) % 1000003 }}
                for row in rows {{ s = (s * 31 + row.len()) % 1000003 }}
                log + \"|\" + s.to_string() + \"|\" + m.len().to_string()
            }}
            fn main() {{
                let x = [5, 3, 1, 4, 2, 6]
                let y = [2, 2, 9, 0, 7, 1, 8]
                let t = T {{ xs: x, name: \"t\" }}
                let r = run({call}, t, fn(v) {{ v + y[1] }})
                assert x == [5, 3, 1, 4, 2, 6]
                assert y == [2, 2, 9, 0, 7, 1, 8]
                assert t.xs == x
                assert r == \"\"
            }}"
            );
            let ast = parse(&src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
            let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
            let error = on_big_stack(|| checked.run(&mut vec![]).unwrap_err());
            let text = src[error.span.start..error.span.end].to_owned();
            compare(&src, Some((error.code, &text)));
            traps += usize::from(text != "r == \"\"");
            copied += usize::from(compile(&src, |jit| jit.invariant_copies()) > 0);
        }
        (traps, copied)
    };
    let (traps, copied) = std::thread::scope(|scope| {
        let shards: Vec<_> = (0..8).map(|n| scope.spawn(move || shard(n))).collect();
        shards.into_iter().fold((0, 0), |sum, handle| {
            let (traps, copied) = handle.join().unwrap();
            (sum.0 + traps, sum.1 + copied)
        })
    });
    // The generator must keep reaching the interesting cases.
    assert!(
        (seeds..7 * seeds).contains(&traps) && copied > 3 * seeds,
        "{traps} {copied}"
    );
}

/// A dense match is one switch in the loop and another one in its copy.
#[test]
fn a_dense_match_selects_the_same_arm_in_the_copy() {
    let src = r#"
fn spell(codes: Array[Int]) -> String {
    let mut out = ""
    let mut i = 0
    while i < codes.len() {
        let n = match codes[i] { 0 => 3, 1 => 10, 2 => 1, 3 => 8, 4 => 15, 5 => 6, 6 => 13, 7 => 4, 8 => 11, 9 => 2, 10 => 9, 11 => 0, 12 => 7, 13 => 14, 14 => 5, 15 => 12, _ => -1 }
        out += n.to_string()
        i += 1
    }
    out
}
fn main() {
    assert spell([0, 7, 15, 16, -1, 1, 1]) == "3412-1-11010"
    assert spell([5]) == "6"
    assert spell([]) == ""
    let mut all: Array[Int] = []
    for n in 0..<16 { all = all.push(15 - n) }
    assert spell(all) == "1251470921141361581103"
}"#;
    assert_eq!(copies(src), 1);
}

/// The digits of a code: an inner loop that reads none of the arrays keeps its
/// registers, and the reads around it take the buffer from the Slot.
#[test]
fn reads_around_an_idle_loop_agree() {
    for (outer, inner) in [
        ("a[i]", "i"),
        ("a[i] + a[i / 2]", "i"),
        ("a[i]", "a[i - i % 2]"),
    ] {
        let src = format!(
            "fn run(a: Array[Int]) -> String {{
    let mut out = \"\"
    let mut i = 0
    while i < a.len() {{
        let bits = {outer}
        let mut k = 3
        while k >= 0 {{
            out += ((bits + k) % 10 + {inner} * 10).to_string()
            k -= 1
        }}
        i += 1
    }}
    out
}}
fn main() {{
    assert run([5, 3]) != run([5, 4])
    assert run([15, 3, 4]) != run([15, 3])
    assert run([]) == \"\"
}}"
        );
        assert_eq!(copies(&src), 1, "{src}");
    }
}
