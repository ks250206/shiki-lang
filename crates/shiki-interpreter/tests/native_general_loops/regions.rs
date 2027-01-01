//! Issue #1255: copies of larger loops, of a part of a loop, with more arrays,
//! with records that are compared, and in functions without a Slot frame.
//! Every program runs in the evaluator, with the original loops and with the
//! copies, and no run may leak.
use super::{compare, compile, parity};

/// How many general loops have a copy. A copy of only some blocks is part of one
/// cycle with the original loop, so the CLIF does not tell.
fn copies(src: &str) -> usize {
    parity(src);
    compile(src, |jit| jit.general_copies())
}

/// `names` arrays of which the first `written` take a value in each iteration.
fn mixing(names: &[&str], written: usize) -> String {
    let all = |f: fn(&str) -> String, sep: &str| {
        let parts: Vec<_> = names.iter().map(|n| f(n)).collect();
        parts.join(sep)
    };
    let stores: String = names[..written]
        .iter()
        .map(|n| format!("            if {n}[i] < s {{ {n}[i] = s - {n}[i] }}\n"))
        .collect();
    format!(
        "fn mix({}) -> Int {{
        let mut s = 1
        let mut i = 0
        while i < a.len() {{
            s = (s * 3 + {}) % 97
{stores}            i += 1
        }}
        for k in 0..<a.len() {{ s = (s * 31 + {}) % 1000003 }}
        s
    }}",
        all(|n| format!("mut {n}: Array[Int]"), ", "),
        all(|n| format!("{n}[i]"), " + "),
        all(|n| format!("{n}[k]"), " * 7 + "),
    )
}

#[test]
fn eight_buffers_share_one_copy() {
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    for count in 5..=8 {
        let names = &names[..count];
        for written in [0, 1, count / 2, count] {
            let run = mixing(names, written);
            let fresh: Vec<_> = (0..count).map(|k| format!("[{k}, 5, 2, 9, 1]")).collect();
            // `x` has other references, and then it is passed several times:
            // the guard must see both, and the original loop makes the copies.
            let mut alias = fresh.clone();
            alias[0] = "x".into();
            let mut twice = alias.clone();
            twice[count - 1] = "x".into();
            let short = {
                let mut short = fresh.clone();
                short[count - 1] = "[1, 2, 3]".into();
                short.join(", ")
            };
            let all = vec!["x"; count].join(", ");
            let found = copies(&format!(
                "{run}
                fn main() {{
                    let x = [4, 0, 8, 3, 6]
                    let want = mix({})
                    assert want == mix({})
                    let _ = mix({})
                    let _ = mix({})
                    let _ = mix({all})
                    assert x == [4, 0, 8, 3, 6]
                }}",
                fresh.join(", "),
                fresh.join(", "),
                alias.join(", "),
                twice.join(", "),
            ));
            // Without a store, this is a counted loop.
            assert_eq!(found > 0, written > 0, "{count} {written}");
            let last = names[count - 1];
            let src = format!("{run}\nfn main() {{ let _ = mix({short}) }}");
            compare(&src, Some(("SHK-R007", "i")));
            assert!(src.contains(&format!("{last}[i]")));
        }
    }
}

/// A loop with `arms` conditionals in a chain, each with two blocks of its own.
fn machine(arms: usize) -> String {
    let chain: String = (0..arms)
        .map(|k| {
            format!("if x == {k} {{ if s > {k} {{ out[{k}] = s }} else {{ s = s + a[i] }} }} else ")
        })
        .collect();
    format!(
        "fn run(a: Array[Int], mut out: Array[Int]) -> Int {{
        let mut s = 0
        let mut i = 0
        while i < a.len() {{
            let x = a[i]
            {chain} {{ s = (s * 2 + x) & 255 }}
            i += 1
        }}
        for k in 0..<out.len() {{ s = (s * 31 + out[k]) % 1000003 }}
        s
    }}"
    )
}

#[test]
fn a_branching_loop_of_medium_size_has_a_copy() {
    let zeros = vec!["0"; 40].join(", ");
    for (arms, copied) in [(5, true), (7, true), (40, false)] {
        let run = machine(arms);
        let good = format!(
            "{run}
            fn main() {{
                let out = [{zeros}]
                let r = run([3, 1, 4, 1, 5, 9, 2, 6, 5, 3, 5, 8, 39, 7], out)
                assert out == [{zeros}]
                assert r == run([3, 1, 4, 1, 5, 9, 2, 6, 5, 3, 5, 8, 39, 7], [{zeros}])
                assert run([], []) == 0
            }}"
        );
        let found = copies(&good);
        // The last loop reads `out`, and it always has one.
        assert_eq!(found, usize::from(copied), "{arms}");
        let bad = format!("{run}\nfn main() {{ let _ = run([9, 9, 4, 4], [1, 2, 3]) }}");
        compare(&bad, Some(("SHK-R007", "4")));
    }
}

/// The copy leaves through the arm that pushes or calls. The next iteration
/// starts in the original loop, and its latch enters the copy again.
#[test]
fn a_block_that_cannot_be_copied_stays_out() {
    let run = r#"
fn twice(f: fn(Int) -> Int, x: Int) -> Int { f(f(x)) }
fn walk(next: Array[Int], seen: Array[Bool], stack: Array[Int], at: Int) -> (Array[Int], Array[Bool]) {
    let mut out = stack
    let mut marks = seen
    let mut i = at
    while i < next.len() {
        let n = next[i]
        if !marks[n] {
            marks[n] = true
            if n % 2 == 0 { out = out.push(n * 10) }
        }
        i += 1
    }
    (out, marks)
}
fn jump(mut a: Array[Int], f: fn(Int) -> Int) -> Array[Int] {
    let mut i = 0
    while i < a.len() {
        if a[i] > 5 { a[i] = twice(f, a[i]) } else { a[i] = a[i] + 1 }
        i += 1
    }
    a
}
fn clear(mut a: Array[Int], other: Array[Int], stop: Int) -> (Array[Int], Int) {
    let mut i = 0
    let mut n = 0
    while i < a.len() {
        if a[i] == stop { a = other; n += 1 } else { a[i] = 0 }
        i += 1
    }
    (a, n)
}
"#;
    let no = ["false"; 9].join(", ");
    let found = copies(&format!(
        "{run}
fn main() {{
    let none = [{no}]
    let (out, marks) = walk([4, 1, 4, 8, 3, 2, 8], none, [], 0)
    assert out == [40, 80, 20]
    assert marks == [false, true, true, true, true, false, false, false, true]
    assert none == [{no}]
    let a = [1, 9, 3, 7]
    assert jump(a, fn(x: Int) {{ x * 2 }}) == [2, 36, 4, 28]
    assert a == [1, 9, 3, 7]
    let other = [7, 7, 7, 7]
    let (b, n) = clear([1, 2, 3, 4], other, 2)
    assert b == [7, 7, 0, 0] && n == 1
    assert other == [7, 7, 7, 7]
}}"
    ));
    assert_eq!(found, 3);
    for (call, code, text) in [
        ("walk([4, 9, 1], [{no}], [], 0)", "SHK-R007", "n"),
        ("walk([4, 1], [{no}], [], -1)", "SHK-R007", "i"),
        (
            "jump([1, 9], fn(x: Int) { x / (x - 9) })",
            "SHK-R002",
            "x / (x - 9)",
        ),
    ] {
        let call = call.replace("{no}", &no);
        compare(
            &format!("{run}\nfn main() {{ let _ = {call} }}"),
            Some((code, text)),
        );
    }
}

#[test]
fn records_are_compared_in_registers() {
    let run = r#"
struct Key { a: Int, b: Bool, c: Char }
fn rank(rows: Array[(Int, Int)], order: Array[Int], mut out: Array[Int]) -> Array[Int] {
    let mut r = 0
    let mut last = order[0]
    for i in 1..<order.len() {
        let id = order[i]
        if rows[id] != rows[last] { r += 1 }
        out[id] = r
        last = id
    }
    out
}
fn same(keys: Array[Key]) -> Int {
    let mut n = 0
    let mut i = 1
    while i < keys.len() { if keys[i] == keys[i - 1] { n += 1 }
        i += 1 }
    n
}
fn reals(rows: Array[(Int, F64)]) -> Int {
    let mut n = 0
    let mut i = 1
    while i < rows.len() { if rows[i] == rows[i - 1] { n += 1 }
        i += 1 }
    n
}
"#;
    let found = copies(&format!(
        "{run}
fn key(a: Int, b: Bool, c: Char) -> Key {{ Key {{ a: a, b: b, c: c }} }}
fn main() {{
    let rows = [(1, 2), (1, 2), (1, 3), (0, 3), (0, 3)]
    assert rank(rows, [3, 4, 0, 1, 2], [9, 9, 9, 9, 9]) == [1, 1, 2, 9, 0]
    assert same([key(1, true, 'a'), key(1, true, 'a'), key(1, false, 'a'), key(1, false, 'b')]) == 1
    assert reals([(1, 0.0), (1, -0.0), (1, 0.0 / 0.0), (1, 0.0 / 0.0)]) >= 1
}}"
    ));
    // `same` is also inlined in `main`. Floats are equal under other rules than
    // their bits, so `reals` keeps the boxes.
    assert_eq!(found, 3);
    let call = "rank([(1, 2)], [0, 1], [0])";
    compare(
        &format!("{run}\nfn main() {{ let _ = {call} }}"),
        Some(("SHK-R007", "id")),
    );
}

/// The fields of a record are those from the time when it was read, even if
/// its element changes later. So are those of a record that is used again after
/// the loop has left the copy.
#[test]
fn a_record_is_a_snapshot_of_its_element() {
    let run = r#"
struct P { x: Int, y: Int }
fn shift(mut a: Array[P], k: Int) -> (Array[P], Int) {
    let mut s = 0
    let mut i = 0
    while i + 1 < a.len() {
        let old = a[i]
        a[i] = P { x: old.y, y: old.x + k }
        let now = a[i]
        a[i + 1] = P { x: old.x, y: now.y }
        s = s * 7 + old.x * 3 + old.y + now.x
        i += 1
    }
    (a, s)
}
fn swap(mut a: Array[(Int, Int)]) -> Array[(Int, Int)] {
    let mut i = 0
    let mut j = a.len() - 1
    while i < j {
        let t = a[i]
        a[i] = a[j]
        a[j] = (t.1, t.0)
        i += 1
        j -= 1
    }
    a
}
"#;
    let found = copies(&format!(
        "{run}
fn main() {{
    let a = [P {{ x: 1, y: 2 }}, P {{ x: 3, y: 4 }}, P {{ x: 5, y: 6 }}]
    let (b, s) = shift(a, 10)
    let (c, t) = shift([P {{ x: 1, y: 2 }}, P {{ x: 3, y: 4 }}, P {{ x: 5, y: 6 }}], 10)
    assert b == c && s == t
    assert a == [P {{ x: 1, y: 2 }}, P {{ x: 3, y: 4 }}, P {{ x: 5, y: 6 }}]
    assert b[0] == P {{ x: 2, y: 11 }}
    let p = [(1, 2), (3, 4), (5, 6), (7, 8)]
    assert swap(p) == [(7, 8), (5, 6), (4, 3), (2, 1)]
    assert p[0] == (1, 2)
}}"
    ));
    assert_eq!(found, 2);
}

/// A record which something else keeps needs its box.
#[test]
fn an_escaping_record_keeps_its_box() {
    for (body, text) in [
        // Returned, stored elsewhere, or passed to a function.
        ("if p.x == k { return s + p.y + keep(p) }", "a return"),
        ("out = out.push(p)", "another array"),
        ("s += keep(p)", "a call"),
        ("held = Some(p)", "an enum"),
        ("let f = fn(n: Int) { p.x + n }\n s += f(1)", "a closure"),
        ("defer { s += p.y }", "a cleanup"),
    ] {
        let src = format!(
            "struct P {{ x: Int, y: Int }}
            fn keep(p: P) -> Int {{ if p.x < -100 {{ keep(P {{ x: p.y, y: p.x }}) }} else {{ p.x * 2 }} }}
            fn run(mut a: Array[P], k: Int) -> Int {{
                let mut out: Array[P] = []
                let mut held: Option[P] = None
                let mut s = 0
                let mut i = 0
                while i < a.len() {{
                    let p = a[i]
                    a[i] = P {{ x: p.y, y: 0 }}
                    {body}
                    s = s * 3 + a[i].x
                    i += 1
                }}
                for p in out {{ s = s * 5 + p.x + p.y }}
                match held {{ Some(p) => s * 10 + p.y, None => s }}
            }}
            fn main() {{
                let a = [P {{ x: 1, y: 2 }}, P {{ x: 3, y: 4 }}, P {{ x: 5, y: 6 }}]
                let n = run(a, 3)
                assert a[1] == P {{ x: 3, y: 4 }}
                assert n == run([P {{ x: 1, y: 2 }}, P {{ x: 3, y: 4 }}, P {{ x: 5, y: 6 }}], 3)
                assert n == -1
            }}"
        );
        compare(&src, Some(("SHK-R003", "n == -1")));
        let found = compile(&src, |jit| jit.general_copies());
        assert_eq!(found, usize::from(text == "a return"), "{text}");
    }
}

/// An enum without payloads is a tag in the copy, and its elements keep the
/// name that `show` prints.
#[test]
fn tags_are_written_in_place() {
    let found = copies(
        r#"
enum Cell { Wall, Space, Goal(Int) }
enum Kind { Red, Green, Blue }
fn paint(mut kinds: Array[Kind], at: Array[Int]) -> Array[Kind] {
    let mut i = 0
    while i < at.len() {
        let n = at[i]
        if kinds[n] == Kind.Red { kinds[n] = Kind.Blue } else {
            kinds[n] = match kinds[n] { Green => Kind.Red, _ => Kind.Green }
        }
        i += 1
    }
    kinds
}
fn goals(cells: Array[Cell]) -> Int {
    let mut s = 0
    for c in cells { match c { Goal(n) => { s += n }, _ => {} } }
    s
}
fn main() {
    let kinds = [Kind.Red, Kind.Green, Kind.Blue, Kind.Red]
    let out = paint(kinds, [0, 1, 2, 2, 2, 1])
    assert out == [Kind.Blue, Kind.Blue, Kind.Blue, Kind.Red]
    assert kinds == [Kind.Red, Kind.Green, Kind.Blue, Kind.Red]
    assert goals([Cell.Wall, Cell.Goal(4), Cell.Space, Cell.Goal(3)]) == 7
}
"#,
    );
    assert_eq!(found, 1);
}

/// The record stays where it is, and the guard looks up its array.
#[test]
fn an_array_in_a_record_is_read_through_one_buffer() {
    let run = r#"
struct Grid { kinds: Array[Int], links: Array[Array[Int]], width: Int }
fn open(g: Grid, at: Int, stack: Array[Int]) -> Array[Int] {
    let mut out = stack
    for n in g.links[at] {
        if g.kinds[n] == 0 { out = out.push(n) }
    }
    out
}
fn spread(start: Grid, at: Int) -> (Grid, Array[Int]) {
    let mut g = start
    let mut stack = [at]
    let mut i = 0
    while i < stack.len() {
        let cell = stack[i]
        i += 1
        if g.kinds[cell] != 0 { continue }
        let mut kinds = g.kinds
        kinds[cell] = g.width
        g = Grid { kinds: kinds, links: g.links, width: g.width }
        for n in g.links[cell] { if g.kinds[n] == 0 { stack = stack.push(n) } }
    }
    (g, stack)
}
"#;
    let grid = "Grid { kinds: [0, 1, 0, 0], links: [[1, 2], [0], [3, 0], [2]], width: 7 }";
    let found = copies(&format!(
        "{run}
fn main() {{
    let g = {grid}
    assert open(g, 0, [5]) == [5, 2]
    assert open(g, 2, []) == [3, 0]
    let (h, rest) = spread(g, 0)
    assert h.kinds == [7, 1, 7, 7] && rest == [0, 2, 3]
    assert g.kinds == [0, 1, 0, 0]
}}"
    ));
    assert_eq!(found, 2);
    let broken = grid.replace("[3, 0]", "[3, 4]");
    for call in ["open(g, 2, [1, 2])", "spread(g, 0)"] {
        let src = format!("{run}\nfn main() {{ let g = {broken}\n let _ = {call} }}");
        compare(&src, Some(("SHK-R007", "n")));
    }
}

/// `run` needs no Slot frame. Its copy reads a boxed element, leaves for the
/// recursive call, and moves the tape along in registers.
#[test]
fn a_frameless_loop_has_a_copy() {
    let run = r#"
enum Op { Inc, Dec, Next, Prev, Loop(Array[Op]), Jump(Int) }
struct Tape { cells: Array[Int], at: Int, steps: Int }
fn run(ops: Array[Op], t: Tape) -> Tape {
    let Tape { cells: mut cells, at: mut at, steps: mut steps } = t
    for i in 0..<ops.len() {
        steps += 1
        match ops[i] {
            Inc => { cells[at] = (cells[at] + 1) & 255 },
            Dec => { cells[at] = (cells[at] - 1) & 255 },
            Next => { at += 1 },
            Prev => { at -= 1 },
            Jump(n) => { at = 12 / n },
            Loop(body) => {
                while cells[at] != 0 {
                    let next = run(body, Tape { cells: cells, at: at, steps: steps })
                    cells = next.cells
                    at = next.at
                    steps = next.steps
                }
            },
        }
    }
    Tape { cells: cells, at: at, steps: steps }
}
fn start(cells: Array[Int]) -> Tape { Tape { cells: cells, at: 0, steps: 0 } }
"#;
    let found = copies(&format!(
        "{run}
fn main() {{
    let add = [Op.Inc, Op.Inc, Op.Inc, Op.Loop([Op.Dec, Op.Next, Op.Inc, Op.Inc, Op.Prev])]
    let cells = [0, 0, 0, 0]
    let t = run(add, start(cells))
    assert t.cells == [0, 6, 0, 0] && t.at == 0 && t.steps == 19
    assert cells == [0, 0, 0, 0]
    let u = run(add, t)
    assert u.cells == [0, 12, 0, 0]
    assert run([Op.Jump(6), Op.Inc, Op.Jump(-20), Op.Dec], start([1, 0, 0])).cells == [0, 0, 1]
    assert run([], start([])).steps == 0
}}"
    ));
    assert_eq!(found, 1);
    for (ops, code, text) in [
        ("[Op.Inc, Op.Prev, Op.Inc]", "SHK-R007", "at"),
        ("[Op.Inc, Op.Jump(3), Op.Dec]", "SHK-R007", "at"),
        ("[Op.Inc, Op.Jump(0), Op.Dec]", "SHK-R002", "12 / n"),
        (
            "[Op.Inc, Op.Loop([Op.Next, Op.Next, Op.Next, Op.Inc])]",
            "SHK-R007",
            "at",
        ),
    ] {
        let src = format!("{run}\nfn main() {{ let _ = run({ops}, start([0, 0, 0])) }}");
        compare(&src, Some((code, text)));
    }
}

/// The depth limit, a failed `unwrap` and a division in and behind the copy of
/// a loop in a recursive function without a frame.
#[test]
fn a_frameless_loop_keeps_the_call_depth_and_its_traps() {
    let run = r#"
fn inc(x: Int) -> Int { x + 1 }
fn down(a: Array[Int], n: Int) -> Array[Int] {
    let mut out = a
    let mut i = 0
    while i < out.len() {
        if out[i] > 3 { assert out[i] != 7 } else { out[i] = 9 / inc(out[i]) }
        i += 1
    }
    if n == 0 { return out }
    let next = down(out, n - 1)
    next
}
"#;
    parity(&format!(
        "{run}
fn main() {{
    let a = [0, 2, 8]
    assert down(a, 0) == [9, 3, 8]
    assert down(a, 300).len() == 3
    assert a == [0, 2, 8]
}}"
    ));
    for (call, code, text) in [
        ("down([0, 7, 1], 0)", "SHK-R003", "out[i] != 7"),
        ("down([0, -1, 1], 3)", "SHK-R002", "9 / inc(out[i])"),
        ("down([8, 5], 1000000)", "SHK-R005", "down"),
    ] {
        let src = format!("{run}\nfn main() {{ let _ = {call} }}");
        compare(&src, Some((code, text)));
    }
}
