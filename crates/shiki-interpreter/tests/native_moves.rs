//! Updates of a child inside a container (#659). A container that nothing else
//! can see is updated in place, so the copied bytes do not grow with its
//! length. One that a variable, a closure or a handler can still name is
//! copied. Every program also runs in the evaluator and must agree with it.
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    check, ir,
    native_abi::{self as abi},
    native_codegen,
};
use shiki_syntax::parse;
use std::process::Command;

fn core(src: &str) -> ir::Program<ir::core::Function> {
    let ast = parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap()
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Copies {
    count: usize,
    bytes: usize,
}

const KEY: &str = "SHIKI_MOVES_CHILD";

/// Counters are process-wide, so every program runs in a child.
fn child() {
    if let Ok(src) = std::env::var(KEY) {
        use shiki_interpreter::native_codegen::jit;
        let mut core = core(&src);
        let config = ir::opt::OptConfig::from_env().unwrap();
        let (verified, _) = ir::opt::verify_aot_counted(&mut core, &config).unwrap();
        let jit = jit::compile_verified(&verified).unwrap();
        if let Err(d) = jit.call(jit.function("main").unwrap(), None) {
            eprintln!("trap {} {:?} {}", d.code, d.span, d.message);
        }
        std::process::exit(0);
    }
}

fn run(test: &str, src: &str) -> (Copies, Option<String>) {
    let (on, _, error) = compare(test, src);
    (on, error)
}

fn compare(test: &str, src: &str) -> (Copies, Copies, Option<String>) {
    let ast = parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let mut printed = vec![];
    let expected = checked
        .run(&mut printed)
        .err()
        .map(|d| format!("{} {:?} {}", d.code, d.span, d.message));
    let mut copies = vec![];
    for disable in ["none", "reuse", "rc-elision"] {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(KEY, src)
            .env("SHIKI_OPT_DISABLE", disable)
            .env("SHIKI_NATIVE_COUNTS", "full")
            .output()
            .unwrap();
        assert!(out.status.success(), "{disable}: {out:?}\n{src}");
        let text = String::from_utf8(out.stderr).unwrap();
        let actual = text.lines().find_map(|l| l.strip_prefix("trap "));
        assert_eq!(actual, expected.as_deref(), "{disable}\n{src}");
        // The harness prints its own lines around the output of the program.
        let stdout = String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n");
        let printed = String::from_utf8(printed.clone()).unwrap();
        assert!(stdout.contains(&printed), "{disable}: {stdout}\n{src}");
        let line = text
            .lines()
            .find_map(|l| l.strip_prefix("native_counts "))
            .unwrap();
        let get = |key: &str| -> usize {
            line.split(' ')
                .find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
                .unwrap()
                .parse()
                .unwrap()
        };
        assert_eq!(get("alloc_count"), get("free_count"), "{disable}\n{src}");
        assert_eq!(
            get("alloc_count") + get("retain_count"),
            get("release_count"),
            "{disable}\n{src}"
        );
        copies.push(Copies {
            count: get("cow_count"),
            bytes: get("cow_bytes"),
        });
    }
    // Reuse of dead objects must not decide which buffers are unique.
    assert_eq!(copies[0], copies[1], "{src}");
    (copies[0], copies[2], expected)
}

/// Runs `body`, which updates a container `n` times, at two lengths.
fn linear(test: &str, items: &str, body: &str) {
    let at = |n: usize| {
        let src = format!(
            "{items}\nfn work(n: Int) -> Int {{\n{body}\n}}\nfn main() {{ assert work({n}) == {n} }}"
        );
        let (copies, error) = run(test, &src);
        assert_eq!(error, None, "{src}");
        copies
    };
    let (small, large) = (at(200), at(400));
    // Any copy that the length can repeat would show in the second run.
    assert_eq!(small, large, "copies grow with the length:\n{body}");
    assert!(large.count <= 4, "{large:?}\n{body}");
}

const ST: &str = "struct St { xs: Array[Int], k: Int, name: String }\nfn st() -> St { St { xs: [], k: 0, name: \"s\" } }";

macro_rules! linear {
    ($($name:ident: $items:expr, $body:expr;)*) => {
        $(#[test] fn $name() { child(); linear(stringify!($name), $items, $body); })*
    };
}

const FILL: &str = "fn fill(n: Int, x: Int) -> Array[Int] { let mut a: Array[Int] = []\n for _ in 0..<n { a = a.push(x) }\n a }\nfn total(a: Array[Int]) -> Int { let mut t = 0\n for i in 0..<a.len() { t = t + a[i] }\n t }";

linear! {
    a_field_is_replaced: ST, "let mut s = st()\nfor i in 0..<n { s = St { xs: s.xs.push(i), k: s.k, name: s.name } }\ns.xs.len() + s.k";
    record_spread: ST, "let mut s = st()\nfor i in 0..<n { s = St { xs: s.xs.push(i), k: s.k, name: s.name } }\ns.xs.len() + s.k";
    method_returning_self: &format!("{ST}\nimpl St {{ fn add(self: Self, i: Int) -> St {{ St {{ xs: self.xs.push(i), k: self.k, name: self.name }} }} }}"),
        "let mut s = st()\nfor i in 0..<n { s = s.add(i) }\ns.xs.len() + s.k";
    destructure_and_rebuild: ST, "let mut s = st()\nfor i in 0..<n {\n let St { xs, k, name } = s\n s = St { xs: xs.push(i), k: k + 1, name }\n}\ns.k";
    swap_out_and_back: ST, "let mut s = st()\nfor i in 0..<n {\n let xs = s.xs\n s = St { xs: [], k: s.k, name: s.name }\n s = St { xs: xs.push(i), k: s.k, name: s.name }\n}\ns.xs.len()";
    field_index: &format!("{ST}\n{FILL}"), "let mut s = st()\ns = St { xs: fill(n, 0), k: s.k, name: s.name }\nfor i in 0..<n {\n let mut xs = s.xs\n xs[i] = i\n s = St { xs, k: s.k, name: s.name }\n}\ns.xs[n - 1] + 1";
    field_index_from_itself: &format!("{ST}\n{FILL}"), "let mut s = st()\ns = St { xs: fill(n, 1), k: s.k, name: s.name }\nfor i in 1..<n {\n let mut xs = s.xs\n xs[i] = s.xs[i - 1] + 1\n s = St { xs, k: s.k, name: s.name }\n}\ns.xs[n - 1]";
    field_text: ST, "let mut s = st()\ns = St { name: \"\", xs: s.xs, k: s.k }\nfor i in 0..<n { s = St { name: s.name + \"x\", xs: s.xs, k: s.k } }\ns.name.byte_len()";
    nested_records: &format!("{ST}\nstruct Outer {{ a: St, b: St, k: Int }}"),
        "let mut o = Outer { a: st(), b: st(), k: 0 }\nfor i in 0..<n { o = Outer { b: St { xs: o.b.xs.push(i), k: o.b.k, name: o.b.name }, a: o.a, k: o.k } }\no.b.xs.len() + o.k";
    tuple_rebuild: "", "let mut st: (Array[Int], Int) = ([], 0)\nfor i in 0..<n {\n let (a, k) = st\n st = (a.push(i), k + 1)\n}\nst.1";
    tuple_of_two_arrays: "", "let mut st: (Array[Int], Array[Int]) = ([], [])\nfor i in 0..<n {\n let (a, b) = st\n st = if i % 2 == 0 { (a.push(i), b) } else { (a, b.push(i)) }\n}\nst.0.len() + st.1.len()";
    option_field: "struct Op { xs: Option[Array[Int]], k: Int }\nfn or_empty(o: Option[Array[Int]]) -> Array[Int] { match o { Some(a) => a, None => [] } }",
        "let mut o = Op { xs: None, k: 0 }\nfor i in 0..<n { o = Op { xs: Some(or_empty(o.xs).push(i)), k: o.k } }\nor_empty(o.xs).len() + o.k";
    nested_array_push: "", "let mut g: Array[Array[Int]] = [[], [], [], []]\nfor i in 0..<n { g[i % 4] = g[i % 4].push(i) }\ng[0].len() + g[1].len() + g[2].len() + g[3].len()";
    grid_update: FILL, "let mut g: Array[Array[Int]] = [fill(n, 0), fill(n, 0)]\nfor i in 0..<n { g[i % 2][i] += 1 }\ntotal(g[0]) + total(g[1])";
    grid_in_a_record: &format!("{FILL}\nstruct G {{ g: Array[Array[Int]], k: Int }}"),
        "let mut g = G { g: [fill(n, 0), fill(n, 0)], k: 0 }\nfor i in 0..<n {\n let mut rows = g.g\n rows[i % 2][i] += 1\n g = G { g: rows, k: g.k }\n}\ntotal(g.g[0]) + total(g.g[1])";
    text_in_an_array: "", "let mut g = [\"\", \"\"]\nfor i in 0..<n { g[i % 2] += \"x\" }\ng[0].byte_len() + g[1].byte_len()";
    row_of_records: "struct Node { edges: Array[Int], tag: Int }",
        "let mut rs = [Node { edges: [], tag: 1 }, Node { edges: [], tag: 0 }]\nfor i in 0..<n {\n let k = i % 2\n let mut q = rs[k].edges\n q = q.push(i)\n rs[k] = Node { edges: q, tag: rs[k].tag }\n}\nrs[0].edges.len() + rs[1].edges.len() + rs[1].tag";
    scalar_after_a_captured_record: "struct Ring { cap: Int, items: Array[Int] }\nfn add(s: Ring, v: Int) -> Ring {\n let f = fn(x: Int) { x + s.cap }\n let mut q = s.items\n q = q.push(f(v))\n Ring { cap: s.cap, items: q }\n}",
        "let mut s = Ring { cap: 4, items: [] }\nfor i in 0..<n { s = add(s, i) }\ns.items.len() + s.cap - 4";
    scalar_on_each_branch: "struct Ring { cap: Int, on: Bool, items: Array[Int] }\nfn each(f: fn(Int) -> Int, n: Int) -> Int { if n == 0 { f(n) } else { each(f, n - 1) } }\nfn add(s: Ring, v: Int) -> Ring {\n let mut q = s.items\n let k = each(fn(x: Int) { x + s.cap }, 2)\n q = if v % 2 == 0 { q.push(k) } else { q.push(v) }\n if s.on { Ring { cap: s.cap + 1, on: false, items: q } } else { Ring { cap: s.cap - 1, on: true, items: q } }\n}",
        "let mut s = Ring { cap: 4, on: true, items: [] }\nfor i in 0..<n { s = add(s, i) }\ns.items.len() + s.cap - 4";
    one_field_record: "struct One { xs: Array[Int] }", "let mut one = One { xs: [] }\nfor i in 0..<n { one = One { xs: one.xs.push(i) } }\none.xs.len()";
}

macro_rules! same_result {
    ($($name:ident: $src:expr;)*) => {
        $(#[test] fn $name() {
            child();
            let (_, error) = run(stringify!($name), $src);
            assert_eq!(error, None);
        })*
    };
}

// Every update of the table above, with something that still sees the value
// from before.
same_result! {
    a_kept_record_does_not_change: r#"
struct St { xs: Array[Int], k: Int, name: String }
impl St { fn add(self: Self, i: Int) -> St { St { xs: self.xs.push(i), k: self.k, name: self.name } } }
fn main() {
    let first = St { xs: [1, 2], k: 5, name: "s" }
    let mut s = first
    let inner = s.xs
    s = St { xs: s.xs.push(3), k: s.k, name: s.name }
    let second = s
    s = St { xs: s.xs.push(4), k: s.k, name: s.name }
    let third = s
    s = s.add(5)
    let fourth = s
    let St { xs, k, name } = s
    s = St { xs: xs.push(6), k: k + 1, name }
    let mut ys = s.xs
    ys[0] = 9
    s = St { xs: ys, k: s.k, name: s.name }
    let fifth = s
    ys[1] = s.xs[0]
    s = St { xs: ys, k: s.k, name: s.name }
    s = St { name: s.name + "x", xs: s.xs, k: s.k }
    let out = s.xs
    s = St { xs: [], k: s.k, name: s.name }
    s = St { xs: out.push(7), k: s.k, name: s.name }
    assert inner == [1, 2]
    assert first == St { xs: [1, 2], k: 5, name: "s" }
    assert second.xs == [1, 2, 3]
    assert third.xs == [1, 2, 3, 4]
    assert fourth.xs == [1, 2, 3, 4, 5]
    assert xs == [1, 2, 3, 4, 5]
    assert fifth == St { xs: [9, 2, 3, 4, 5, 6], k: 6, name: "s" }
    assert out == [9, 9, 3, 4, 5, 6]
    assert s == St { xs: [9, 9, 3, 4, 5, 6, 7], k: 6, name: "sx" }
}"#;
    a_kept_tuple_or_option_does_not_change: r#"
fn or_empty(o: Option[Array[Int]]) -> Array[Int] { match o { Some(a) => a, None => [] } }
struct Op { xs: Option[Array[Int]], k: Int }
fn main() {
    let mut st: (Array[Int], Int) = ([1], 0)
    let before = st
    let (a, k) = st
    st = (a.push(2), k + 1)
    assert before == ([1], 0) && a == [1] && st == ([1, 2], 1)
    let mut o = Op { xs: Some([1]), k: 0 }
    let kept = o
    let option = o.xs
    o = Op { xs: Some(or_empty(o.xs).push(2)), k: o.k }
    let twice = o.xs
    o = Op { xs: Some(or_empty(o.xs).push(3)), k: o.k }
    assert kept.xs == Some([1]) && option == Some([1])
    assert twice == Some([1, 2]) && o.xs == Some([1, 2, 3])
}"#;
    a_kept_row_or_grid_does_not_change: r#"
fn main() {
    let mut g = [[1], [2]]
    let whole = g
    let row = g[0]
    g[0] = g[0].push(3)
    let after = g
    g[0][0] = 8
    g[1] = g[0].push(4)
    let mut t = ["a", "b"]
    let texts = t
    let text = t[0]
    t[0] += "c"
    assert whole == [[1], [2]] && row == [1] && after == [[1, 3], [2]]
    assert g == [[8, 3], [8, 3, 4]]
    assert texts == ["a", "b"] && text == "a" && t == ["ac", "b"]
}"#;
    a_closure_keeps_what_it_captured: r#"
struct St { xs: Array[Int], k: Int }
fn main() {
    let mut s = St { xs: [1], k: 0 }
    let mut g = [[1]]
    let seen = fn() { (s.xs, g) }
    let field = s.xs
    let inner = fn() { field }
    s = St { xs: s.xs.push(2), k: s.k }
    g[0] = g[0].push(2)
    assert seen() == ([1], [[1]]) && inner() == [1]
    assert s.xs == [1, 2] && g == [[1, 2]]
}"#;
    the_right_hand_side_reads_the_container: r#"
struct St { xs: Array[Int], k: Int }
fn sum(xs: Array[Int]) -> Int { let mut t = 0
    for i in 0..<xs.len() { t = t + xs[i] }
    t }
fn total(s: St) -> Int { sum(s.xs) + s.k }
fn main() {
    let mut s = St { xs: [1, 2], k: 3 }
    s = St { xs: s.xs.push(total(s)), k: s.k }
    s = St { xs: s.xs.push(s.xs.len()), k: s.k }
    s = St { xs: s.xs.push(sum(s.xs)), k: s.xs.len() }
    assert s == St { xs: [1, 2, 6, 3, 12], k: 4 }
    let mut g = [[1], [2]]
    g[0] = g[0].push(g[0].len() + g[1].len())
    g[1] = g[0]
    g[1] = g[1].push(9)
    assert g == [[1, 2], [1, 2, 9]]
}"#;
    a_changed_index_reads_another_row: r#"
fn main() {
    let mut g = [[1], [2], [3]]
    let mut i = 0
    while i < 2 {
        let row = g[i]
        i += 1
        g[i] = row.push(i)
    }
    assert g == [[1], [1, 1], [1, 1, 2]]
}"#;
    only_one_branch_writes_back: r#"
struct St { xs: Array[Int], k: Int }
fn step(s: St, write: Bool) -> St {
    let xs = s.xs.push(1)
    if write { St { xs, k: s.k } } else { s }
}
fn row(g: Array[Array[Int]], write: Bool) -> Array[Array[Int]] {
    let mut out = g
    let r = out[0].push(1)
    if write { out[0] = r }
    out
}
fn main() {
    let s = step(step(St { xs: [0], k: 1 }, false), true)
    assert step(s, false).xs == [0, 1]
    assert row(row([[0]], false), true) == [[0, 1]]
}"#;
    a_kept_row_of_records_does_not_change: r#"
struct Node { edges: Array[Int], tag: Int }
fn main() {
    let mut rs = [Node { edges: [1], tag: 1 }, Node { edges: [2], tag: 2 }]
    let whole = rs
    let row = rs[0]
    let edges = rs[1].edges
    for k in 0..<2 {
        let mut q = rs[k].edges
        q = q.push(9)
        rs[k] = Node { edges: q, tag: rs[k].tag + 1 }
    }
    let after = rs
    let mut q = rs[0].edges
    q = q.push(rs[0].edges.len())
    rs[0] = Node { edges: q, tag: rs[1].tag }
    assert whole == [Node { edges: [1], tag: 1 }, Node { edges: [2], tag: 2 }]
    assert row == Node { edges: [1], tag: 1 } && edges == [2]
    assert after == [Node { edges: [1, 9], tag: 2 }, Node { edges: [2, 9], tag: 3 }]
    assert rs[0] == Node { edges: [1, 9, 2], tag: 3 } && rs[1] == after[1]
}"#;
    scalars_read_early_keep_their_record: r#"
struct Ring { cap: Int, items: Array[Int] }
fn apply(f: fn() -> Int, n: Int) -> Int { if n == 0 { f() } else { apply(f, n - 1) } }
fn add(s: Ring, v: Int) -> (Ring, Int, Ring) {
    let seen = fn() { s.items.len() * 10 + s.cap }
    let mut q = s.items
    let first = s.cap
    for i in 0..<3 { q = q.push(v + i) }
    let later = apply(seen, 2)
    (Ring { cap: s.cap + first, items: q }, later, s)
}
fn main() {
    let r = Ring { cap: 4, items: [1, 2] }
    let (next, seen, old) = add(r, 7)
    assert next == Ring { cap: 8, items: [1, 2, 7, 8, 9] }
    assert seen == 24 && old == Ring { cap: 4, items: [1, 2] } && r == old
}"#;
    rows_moved_out_of_a_loop_keep_every_alias: include_str!("../../shiki-cli/tests/fixtures/wasm_compute/row_updates.shiki");
    a_row_goes_back_on_the_arm_of_a_match: r#"
enum Found { At(Int, Array[Int]), No }
fn find(n: Int, i: Int, xs: Array[Option[Int]]) -> (Array[Array[Int]], Int) {
    let mut c = [[0, 1, 2], [10, 11, 12], [20, 21, 22]]
    let mut found = -1
    for j in 0..<n {
        c[i][j] += 1
        match xs[j] {
            Some(v) => { found = v; break }
            None => {}
        }
    }
    (c, found)
}
fn two(n: Int, i: Int, xs: Array[Found]) -> (Array[Array[Int]], Int, Array[Int]) {
    let mut c = [[0, 1, 2], [10, 11, 12], [20, 21, 22]]
    let old = c
    let mut at = -1
    let mut row = old[0]
    for j in 0..<n {
        c[i][j] += 1
        match xs[j] {
            Found.At(k, r) => { at = k + c[i][j]; row = r; break }
            Found.No => {}
        }
    }
    assert old == [[0, 1, 2], [10, 11, 12], [20, 21, 22]]
    (c, at, row)
}
fn main() {
    assert find(3, 1, [None, Some(7), None]) == ([[0, 1, 2], [11, 12, 12], [20, 21, 22]], 7)
    assert find(3, 2, [None, None, None]) == ([[0, 1, 2], [10, 11, 12], [21, 22, 23]], -1)
    assert find(0, 9, []) == ([[0, 1, 2], [10, 11, 12], [20, 21, 22]], -1)
    let end = [5, 6]
    assert two(3, 0, [Found.No, Found.At(3, end), Found.No]) == ([[1, 2, 2], [10, 11, 12], [20, 21, 22]], 5, end)
    assert two(2, 0, [Found.No, Found.No]) == ([[1, 2, 2], [10, 11, 12], [20, 21, 22]], -1, [0, 1, 2])
}"#;
    an_array_stored_whole_keeps_its_rows: r#"
fn keep(n: Int, i: Int) -> (Array[Array[Int]], Array[Array[Array[Int]]]) {
    let mut c = [[0, 1], [10, 11]]
    let mut cube = [c, c]
    for j in 0..<n {
        c[i][j] += 1
        cube[i] = c
    }
    (c, cube)
}
fn trail(n: Int, i: Int) -> Array[Array[Array[Int]]] {
    let mut c = [[0, 1], [10, 11]]
    let mut cube = [c, c]
    for j in 0..<n {
        cube[j] = c
        c[i][j] += 1
    }
    cube
}
fn main() {
    let old = [[0, 1], [10, 11]]
    let new = [[0, 1], [11, 12]]
    assert keep(2, 1) == (new, [old, new])
    assert keep(0, 5) == (old, [old, old])
    assert trail(2, 1) == [old, [[0, 1], [11, 11]]]
}"#;
    the_deepest_child_moves_and_returns: r#"
enum Tree { Leaf, Node(Array[Tree]) }
fn deep(n: Int) -> Tree {
    let mut t = Leaf
    for _ in 0..<n { t = Node([t]) }
    t
}
fn main() {
    let mut g = [[deep(20)], [Leaf]]
    g[0] = g[0].push(Leaf)
    g[0] = []
    for _ in 0..<3 { g = [g[1], g[0], g[1]] }
    assert g.len() == 3
}"#;
}

// Something in the middle of the update fails, returns or runs a handler. Every
// value that is still visible then must be the complete old one.
#[test]
fn a_failed_update_leaves_the_old_value() {
    child();
    let head = r#"
struct St { xs: Array[Int], k: Int }
fn bad(xs: Array[Int], i: Int) -> Array[Int] { xs.push(xs[i]) }
fn fallible(xs: Array[Int], ok: Bool) -> Result[Array[Int], String] { if ok { Ok(xs.push(1)) } else { Err("no") } }
"#;
    let cases = [
        // A later failure in the function reaches the handler of `defer`.
        "let mut s = St { xs: [1, 2], k: 3 }\n defer { println(s.xs) }\n s = St { xs: bad(s.xs, 7), k: s.k }",
        "let mut s = St { xs: [1, 2], k: 3 }\n defer { println(s.xs) }\n s = St { xs: s.xs.push(4), k: s.k }\n let mut xs = s.xs\n xs[9] = 1\n s = St { xs, k: s.k }",
        "let s = St { xs: [1, 2], k: 3 }\n defer { println(s.xs) }\n let t = St { xs: bad(s.xs, 9), k: s.k }\n println(t.k)",
        "let mut g = [[1], [2]]\n defer { println(g) }\n g[0] = bad(g[0], 5)",
        "let st = ([1, 2], 3)\n defer { println(st) }\n let (a, k) = st\n println(bad(a, k))",
        // Without a handler nothing is visible after the failure.
        "let mut s = St { xs: [1, 2], k: 3 }\n s = St { xs: bad(s.xs, 7), k: s.k }\n println(s.k)",
        "let mut g = [[1], [2]]\n g[0] = bad(g[0], 5)\n println(g)",
        // A row of records whose collection has moved into the failing call.
        "let mut rs = [St { xs: [1, 2], k: 3 }, St { xs: [4], k: 5 }]\n defer { println(rs) }\n rs[1] = St { xs: bad(rs[1].xs, 5), k: rs[1].k }",
        "let mut rs = [St { xs: [1, 2], k: 3 }, St { xs: [4], k: 5 }]\n rs[0] = St { xs: bad(rs[0].xs, 5), k: rs[0].k }\n println(rs)",
    ];
    for body in cases {
        let src = format!("{head}fn main() effects {{ Console }} {{\n {body}\n}}");
        let (_, error) = run("a_failed_update_leaves_the_old_value", &src);
        assert!(error.is_some(), "{src}");
    }
    let early = format!(
        r#"{head}
fn step(s: St, ok: Bool) -> Result[St, String] effects {{ Console }} {{
    defer {{ println(s.xs) }}
    let next = St {{ xs: fallible(s.xs, ok)?, k: s.k }}
    Ok(next)
}}
fn quiet(s: St, ok: Bool) -> Result[St, String] {{ Ok(St {{ xs: fallible(s.xs, ok)?, k: s.k }}) }}
fn main() effects {{ Console }} {{
    let s = St {{ xs: [1], k: 0 }}
    for ok in [true, false] {{
        println(step(s, ok))
        println(quiet(s, ok))
        println(s.xs)
    }}
    println(step(St {{ xs: [5], k: 0 }}, false))
}}"#
    );
    assert_eq!(run("a_failed_update_leaves_the_old_value", &early).1, None);
}

/// `c[i][j] += x` takes the row out of a loop which keeps `i` (ADR 0486). A
/// failure must still come at the same iteration, with the same diagnostic.
#[test]
fn a_row_moved_out_of_a_loop_fails_where_the_source_does() {
    child();
    for body in [
        "for j in 0..<n { println(j); c[n][j] += 1 }",
        "for j in 0..<n { println(j); c[n - 4][j] += 1 }",
        "for j in 0..<n + 2 { println(j); c[1][j] += 1 }",
        "for j in 0..<n { println(j); if j == 2 { c[n + 4][j] = 1 } }",
        "for j in 0..<n { println(c[1][j]); c[1][j] += 9223372036854775790 }",
        "let z = n - 3\n for j in 0..<n { println(j); c[n][j] = 10 / z }",
        "let mut s = 0\n for j in 0..<n { println(s); s += c[n][j] }",
        "c[1] = [7]\n for i in 0..<n { for j in 0..<n { println(i + j); c[i][j] += 1 } }",
    ] {
        let src = format!(
            "fn go(n: Int) effects {{ Console }} {{\n let mut c = [[0, 1, 2], [10, 11, 22], [20, 21, 22]]\n {body}\n println(c)\n}}\nfn main() effects {{ Console }} {{ go(3) }}"
        );
        let (_, error) = run(
            "a_row_moved_out_of_a_loop_fails_where_the_source_does",
            &src,
        );
        assert!(error.is_some(), "{src}");
    }
}

/// The plan verifier follows every hole on its own.
#[test]
fn the_verifier_rejects_a_visible_hole() {
    // `s` is read again as a whole, so its field must not move out.
    let core = core(
        "struct St { xs: Array[Int], k: Int }\nfn f(s: St) -> (Array[Int], St) { (s.xs.push(1), s) }\nfn g(s: St) -> St { St { xs: s.xs.push(1), k: s.k } }\nfn main() { assert f(g(St { xs: [], k: 0 })).1.k == 0 }",
    );
    let verified = ir::verify(&core).unwrap();
    let mut plan = abi::lower(&verified).unwrap();
    abi::plan_moves(&verified, &mut plan);
    abi::verify_repr_plan(&verified, &plan, true).unwrap();
    let mut takes = 0;
    let mut rejected = 0;
    for f in 0..plan.functions.len() {
        for b in 0..plan.functions[f].blocks.len() {
            for s in 0..plan.functions[f].blocks[b].steps.len() {
                let step = &mut plan.functions[f].blocks[b].steps[s];
                if step.take {
                    takes += 1;
                    continue;
                }
                if !matches!(step.kind, abi::Kind::Project { .. }) {
                    continue;
                }
                step.take = true;
                let ok = abi::verify_repr_plan(&verified, &plan, true).is_ok();
                plan.functions[f].blocks[b].steps[s].take = false;
                rejected += usize::from(!ok);
            }
        }
    }
    assert_eq!(takes, 1);
    assert!(rejected > 0);
}

#[test]
fn compact_replacements_do_not_pin_the_array() {
    child();
    for (field, init, replacement) in [("Int", "i", "i + 1"), ("Kind", "Kind.A(i)", "Kind.B(i)")] {
        for swap in [false, true] {
            let update = if swap {
                "let old = a[i]\n let other = a[j]\n a[i] = other\n a[j] = old\n assert a[i] == other\n assert a[j] == old".into()
            } else {
                format!(
                    "a[i] = R {{ n: i + 1, value: {replacement} }}\n assert a[i].value == {replacement}"
                )
            };
            let src = format!(
                "enum Kind {{ A(Int), B(Int) }}
                 struct R {{ n: Int, value: {field} }}
                 fn main() {{
                   let mut a: Array[R] = []
                   for i in 0..<4000 {{ a = a.push(R {{ n: i, value: {init} }}) }}
                   for i in 0..<4000 {{
                     let j = 3999 - i
                     {update}
                   }}
                   assert a[1234].n == {}
                 }}",
                if swap { 1234 } else { 1235 }
            );
            let (copies, trap) = run("compact_replacements_do_not_pin_the_array", &src);
            assert_eq!(trap, None);
            assert_eq!(copies, Copies { count: 0, bytes: 0 }, "{src}");
        }
    }
}

// #803. The baseline retains all child reads. Use independent rows so
// preserving an input snapshot does not require a first-write copy.
#[test]
fn row_and_guarded_field_updates_remove_repeated_copies() {
    child();
    let matrix = r#"
fn main() {
    let mut g = [[1.0, 2.0, 3.0], [2.0, 3.0, 4.0], [3.0, 4.0, 5.0], [4.0, 5.0, 6.0]]
    for _ in 0..<128 {
        for i in 1..<3 {
            let mut row = g[i]
            let left = g[i - 1]
            let right = g[i + 1]
            for j in 1..<2 { row[j] = (left[j] + right[j] + row[j - 1] + row[j + 1]) * 0.25 }
            g[i] = row
        }
    }
    assert g[1][1] == 3.0
}"#;
    let lu = r#"
fn main() {
    let mut a = [[1.0, 2.0, 3.0], [2.0, 3.0, 4.0], [3.0, 4.0, 5.0]]
    for _ in 0..<128 {
        let pivot = a[0]
        for i in 1..<3 {
            let mut row = a[i]
            let factor = row[0]
            for j in 1..<3 { row[j] = row[j] - factor * pivot[j] }
            a[i] = row
        }
    }
    assert a[1][1] == -509.0
}"#;
    let maze = r#"
enum Kind { Wall, Space }
struct Maze { kinds: Array[Kind], neighbors: Array[Array[Int]] }
fn main() {
    let mut m = Maze { kinds: [Space, Wall], neighbors: [[1], [0]] }
    for i in 0..<256 {
        let k = i % 2
        if m.kinds[k] == Space {
            let mut kinds = m.kinds
            kinds[k] = Wall
            m = Maze { kinds, neighbors: m.neighbors }
        }
        let mut kinds = m.kinds
        kinds[m.neighbors[k][0]] = Space
        m = Maze { kinds, neighbors: m.neighbors }
    }
    assert m.kinds == [Space, Wall]
}"#;
    let cache = r#"
struct Node { key: String, value: String, prev: Int, next: Int }
struct Cache { nodes: Array[Node], head: Int }
fn relink(mut c: Cache, n: Int) -> Cache {
    let prev = c.nodes[n].prev
    let next = c.nodes[n].next
    if prev != -1 {
        let mut nodes = c.nodes
        let old = nodes[prev]
        nodes[prev] = Node { key: old.key, value: old.value, prev: old.prev, next }
        c = Cache { nodes, head: c.head }
    }
    c
}
fn main() {
    let mut c = Cache { nodes: [Node { key: "a", value: "b", prev: -1, next: 1 },
        Node { key: "c", value: "d", prev: 0, next: -1 }], head: 0 }
    for i in 0..<128 {
        let value = c.nodes[1].value
        c = relink(c, 1)
        assert value == "d"
        let mut nodes = c.nodes
        let old = nodes[0]
        nodes[0] = Node { key: "item_" + i.to_string(), value: old.value, prev: old.prev, next: old.next }
        c = Cache { nodes, head: c.head }
    }
    assert c.nodes[0].next == -1 && c.nodes[0].key == "item_127"
}"#;
    let test = "row_and_guarded_field_updates_remove_repeated_copies";
    // Fused concatenation counts the shared literal prefix as CoW (#804).
    // Measure it in isolation so even one extra row copy fails the cache test.
    let (prefix, generic_prefix, trap) = compare(
        test,
        r#"fn main() {
            let mut key = ""
            for i in 0..<128 { key = "item_" + i.to_string() }
            assert key == "item_127"
        }"#,
    );
    assert_eq!(trap, None);
    assert_eq!(prefix, generic_prefix);
    assert_eq!(
        prefix,
        Copies {
            count: 128,
            bytes: 128 * "item_".len()
        }
    );
    let (on, off, trap) = compare(test, cache);
    assert_eq!(trap, None);
    assert_eq!(on, prefix);
    assert!(
        off.count >= prefix.count + 100 && off.bytes > prefix.bytes,
        "{off:?}"
    );

    for src in [matrix, lu, maze] {
        let (on, off, trap) = compare(test, src);
        assert_eq!(trap, None);
        assert!(off.count >= 100, "{off:?}\n{src}");
        assert!(
            on.count * 100 <= off.count && on.bytes * 100 <= off.bytes,
            "{on:?} vs {off:?}\n{src}"
        );
    }
}

#[test]
fn neighbor_reads_preserve_snapshots_and_unwind() {
    child();
    let test = "neighbor_reads_preserve_snapshots_and_unwind";
    let alias = r#"
fn edit(mut g: Array[Array[Int]], i: Int) -> Array[Array[Int]] {
  let mut r = g[i]
  r[0] += g[i - 1][0] + g[i + 1][0]
  g[i] = r
  g
}
fn alias(mut g: Array[Array[Int]], i: Int, j: Int) -> Array[Array[Int]] {
  let mut r = g[i]
  r[0] += g[i - 1][0]
  r[0] += g[j][0]
  g[i] = r
  g
}
fn main() {
  let g = [[1], [2], [3]]
  let snap = g
  let row = g[1]
  let changed = edit(g, 1)
  assert snap == [[1], [2], [3]] && row == [2] && changed[1] == [6]
  assert alias([[1], [2], [3]], 1, 1)[1] == [5]
  let other = [[1], [2], [3]]
  let keep = other[1]
  assert edit(other, 1)[1] == [6] && keep == [2]
  let shared = [7]
  assert edit([shared, shared, shared], 1) == [[7], [21], [7]]
}
"#;
    assert_eq!(run(test, alias).1, None);
    for handler in ["", "defer { println(g) }", "defer { println(r) }"] {
        for expr in [
            "g[i + 1][0]",
            "g[i - 1][9]",
            "1 / (i - 1)",
            "g[i + 9223372036854775807][0]",
        ] {
            let src = format!(
                r#"
fn fail(mut g: Array[Array[Int]], i: Int) effects {{ Console }} {{
    let mut r = g[i]
    {handler}
    r[0] += g[i - 1][0]
    r[0] += {expr}
    g[i] = r
    println(g)
}}
fn main() effects {{ Console }} {{ fail([[1], [2]], 1) }}"#
            );
            let (copies, trap) = run(test, &src);
            assert!(trap.is_some(), "{src}");
            if handler.is_empty() {
                assert_eq!(copies.count, 0, "{src}");
            }
        }
    }
}

#[test]
fn merged_row_update_traps_and_defers_with_the_original_parent() {
    use ir::core::Op;

    child();
    let src = r#"
fn replace(mut g: Array[Array[Int]], k: Int) effects { Console } {
    defer { println(g) }
    let row = g[0]
    g[k] = row
}
fn main() effects { Console } { replace([[1], [2]], 2) }
"#;
    // The valid row read lets CSE run. Only Update should check k,
    // so an earlier Index cannot mask a missing check on the write.
    let mut program = core(src);
    let verified = ir::opt::verify_aot(&mut program, &ir::opt::OptConfig::default()).unwrap();
    let (block, update) = verified
        .program()
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .find_map(|b| {
            b.instructions
                .iter()
                .find(|i| matches!(i.op, Op::Update { .. }))
                .map(|i| (b, i))
        })
        .unwrap();
    assert!(block.unwind.is_some());
    assert!(
        !block
            .instructions
            .iter()
            .any(|i| matches!(i.op, Op::Index(..)) && i.result.span == update.result.span)
    );
    let (_, trap) = run(
        "merged_row_update_traps_and_defers_with_the_original_parent",
        src,
    );
    assert!(trap.unwrap().starts_with("SHK-R007 "));
}

/// The record is built by a recursive call, which neither inlining nor scalar
/// replacement can take apart.
const LOOP_RECORD: &str = r#"
struct St { xs: Array[Int], k: Int }
fn mk(i: Int, d: Int) -> St { if d > 0 { mk(i + 1, d - 1) } else { St { xs: [i, i + 1], k: i } } }
"#;

/// The handler of `defer` reads a parameter of the block which it protects,
/// here the join after the `if`. In a loop, that use also reaches the last read
/// of the record in the iteration before. That read releases the record, so it
/// must not take the field out as well ("invalid take").
#[test]
fn the_last_field_read_in_a_loop_with_a_handler_is_no_take() {
    child();
    let test = "the_last_field_read_in_a_loop_with_a_handler_is_no_take";
    let mut released = 0;
    for (seen, rest) in [
        ("t.k", "total += t.xs.push(7).len()"),
        ("t.k", "let k = t.k\n total += t.xs.push(7).len() + k"),
        ("t.k", "total += t.xs.push(7).len() + t.k"),
        (
            "t.k",
            "t = St { xs: t.xs.push(7), k: t.k }\n total += t.xs.len() + t.k",
        ),
        ("t.xs", "total += t.xs.push(7).len() + t.k"),
        ("t.xs", "total += t.k"),
        ("t", "total += t.xs.push(7).len() + t.k"),
    ] {
        for stop in [9, 2] {
            let src = format!(
                r#"{LOOP_RECORD}
fn work(n: Int) -> Int effects {{ Console }} {{
    let mut total = 0
    for i in 0..<n {{
        let mut t = mk(i, 2)
        if true {{
            defer {{ println({seen}) }}
            if i % 2 == 0 {{ t = mk(i + 10, 1) }}
            println(i)
            println(100 / ({stop} - i))
        }}
        {rest}
    }}
    total
}}
fn main() effects {{ Console }} {{ println(work(4)) }}"#
            );
            let mut core = core(&src);
            let verified = ir::opt::verify_aot(&mut core, &ir::opt::OptConfig::default()).unwrap();
            let mut plan = abi::lower(&verified).unwrap();
            abi::plan_moves(&verified, &mut plan);
            abi::verify_repr_plan(&verified, &plan, true).unwrap();
            native_codegen::verified_object(&verified, |_, _| Ok(vec![0])).unwrap();
            let steps = plan.functions.iter().flat_map(|f| &f.blocks);
            released += steps
                .flat_map(|b| &b.steps)
                .filter(|s| s.last_projection)
                .count();
            assert_eq!(run(test, &src).1.is_some(), stop == 2, "{src}");
        }
    }
    assert!(released > 0);
}

/// Random programs of field updates, aliases, branches, loops and handlers.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len() as u64) as usize]
    }

    fn block(&mut self, depth: u32) -> String {
        (0..1 + self.below(4))
            .map(|_| self.statement(depth))
            .collect()
    }

    fn statement(&mut self, depth: u32) -> String {
        let (a, b) = (self.pick(&["t", "u"]), self.pick(&["t", "u"]));
        let line = match self.below(if depth == 0 { 13 } else { 20 }) {
            0 => format!("{a} = St {{ xs: {a}.xs.push(i), k: {a}.k, inn: {a}.inn, o: {a}.o }}"),
            1 => format!("{a} = St {{ k: {b}.k + 1, xs: {a}.xs, inn: {b}.inn, o: {a}.o }}"),
            2 => format!(
                "{a} = St {{ xs: {a}.xs, k: {a}.k, inn: In {{ ys: {a}.inn.ys.push(i), m: {a}.inn.m }}, o: {a}.o }}"
            ),
            3 => format!("total += {a}.xs.push(7).len()"),
            4 => format!("total += {a}.k + {b}.inn.m"),
            5 => format!("total += {a}.inn.ys.push(3).len() + {a}.k"),
            6 => format!("{a} = mk(i, {})", self.below(3)),
            7 => format!("{a} = {b}"),
            8 => format!(
                "if true {{ let mut r = {a}.xs\n r[0] = {b}.k\n {a} = St {{ xs: r, k: {a}.k, inn: {a}.inn, o: {a}.o }} }}"
            ),
            9 => format!(
                "g[i % 2] = St {{ xs: g[i % 2].xs.push(i), k: {a}.k, inn: g[i % 2].inn, o: g[i % 2].o }}"
            ),
            10 => format!("g[i % 2] = {a}"),
            11 => format!("{a} = g[(i + 1) % 2]"),
            12 => format!("println({a}.{})", self.pick(&["k", "xs", "inn.ys", "o"])),
            13 | 14 => {
                let seen = self.pick(&["k", "xs", "inn.m", "inn.ys"]);
                let (first, rest) = (self.statement(depth - 1), self.block(depth - 1));
                format!(
                    "if true {{\n defer {{ println({a}.{seen}) }}\n if i % 2 == 0 {{\n{first} }}\n println(i)\n{rest} }}"
                )
            }
            15 => format!(
                "if {a}.k % 2 == 0 {{\n{} }} else {{\n{} }}",
                self.block(depth - 1),
                self.block(depth - 1)
            ),
            16 => format!("for i in 0..<2 {{\n{} }}", self.block(depth - 1)),
            17 => format!(
                "match {a}.o {{ Some(r) => {{ {a} = St {{ xs: r.push(i), k: {a}.k, inn: {a}.inn, o: Some({a}.xs) }} }}, None => {{\n{} }} }}",
                self.block(depth - 1)
            ),
            18 => format!("if i == 2 {{ {} }}", self.pick(&["break", "continue"])),
            _ => format!("total += 60 / ({a}.k - {})", self.below(9)),
        };
        format!(" {line}\n")
    }

    fn program(&mut self) -> String {
        let mut out = String::from(
            r#"
struct In { ys: Array[Int], m: Int }
struct St { xs: Array[Int], k: Int, inn: In, o: Option[Array[Int]] }
fn mk(i: Int, d: Int) -> St {
    if d > 0 { mk(i + 1, d - 1) }
    else { St { xs: [i, i + 1], k: i, inn: In { ys: [i], m: i }, o: if i % 2 == 0 { Some([i]) } else { None } } }
}
"#,
        );
        let count = 6;
        for f in 0..count {
            out += &format!(
                "fn work{f}(n: Int) -> Int effects {{ Console }} {{\n let mut total = 0\n let mut u = mk(5, 1)\n let mut g = [mk(1, 1), mk(2, 1)]\n for i in 0..<n {{\n let mut t = mk(i, 2)\n{}{}{} }}\n println(u)\n println(g)\n total\n}}\n",
                self.block(3),
                self.block(3),
                self.block(3),
            );
        }
        out += "fn main() effects { Console } {\n";
        for f in 0..count {
            out += &format!(" println(work{f}(4))\n");
        }
        out + "}\n"
    }
}

#[test]
fn random_field_updates_agree_with_the_evaluator() {
    child();
    let seeds = std::env::var("SHIKI_MOVES_SEEDS").unwrap_or_else(|_| "1..9".into());
    let (from, to) = seeds.split_once("..").unwrap();
    for seed in from.parse().unwrap()..to.parse::<u64>().unwrap() {
        let src = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1).program();
        run("random_field_updates_agree_with_the_evaluator", &src);
    }
}
