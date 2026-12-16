//! Uniqueness inference (ADR 0105): a local's last use moves its value, so
//! updates of uniquely owned arrays, maps, sets, queues and structs reuse
//! their storage. Values are never changed through another binding.
use shiki_interpreter::{Policy, check};
use shiki_syntax::parse;
use std::time::Instant;

fn run(src: &str) -> String {
    let program = parse(src).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    String::from_utf8(out).unwrap()
}

/// `(line, update, reason)` of each update that copies its operand.
fn copies(src: &str) -> Vec<(usize, String, &'static str)> {
    let program = parse(src).unwrap();
    let checked = check(&program).unwrap();
    checked
        .copy_report(&|_| true)
        .into_iter()
        .map(|note| {
            let line = src[..note.span.start].matches('\n').count() + 1;
            (line, note.update, note.reason.kind())
        })
        .collect()
}

#[test]
fn shared_values_are_never_updated_in_place() {
    // Aliases, tuples, records, postconditions, defer, shadowing, branches,
    // labeled loops, closures, match guards, field and element updates,
    // strings, maps, sets, deques, iterators and generators.
    let src = r###"struct Box { items: Array[Int], meta: Map[String, Int] }

fn keep_and_grow(xs: Array[Int]) -> (Array[Int], Array[Int]) {
  let grown = xs.push(9)
  (xs, grown)
}

fn checked_push(xs: Array[Int], x: Int) -> Array[Int]
  ensures result.len() == xs.len() + 1
{
  xs.push(x)
}

fn deferred(xs: Array[Int]) -> Array[Int] effects { Console } {
  defer { println(("defer sees", xs)) }
  xs.push(1)
}

generator fn counter(limit: Int) -> Iterator[Int] {
  let mut i = 0
  while i < limit {
    yield i
    i += 1
  }
}

fn main() effects { Console } {
  // aliases through let, tuples, structs and arrays
  let a = [1]
  let pair = (a, 0)
  let boxed = Box { items: a, meta: Map.new() }
  let nested = [a, a]
  let b = a.push(2)
  println((a, pair, boxed.items, nested, b))

  // a moved parameter result and the caller's copy
  let (kept, grown) = keep_and_grow([5])
  println((kept, grown))

  // postconditions and defer read the old value
  println(checked_push([1, 2], 3))
  println(deferred([4]))

  // shadowing: the inner binding moves, the outer stays
  let s = [1]
  let t = {
    let s = s.push(2)
    s.push(3)
  }
  println((s, t))

  // branches: only one side moves
  let c = [7]
  let d = if t.len() > 2 { c.push(8) } else { c }
  println(d)
  let e = [1]
  let f = if t.len() > 9 { e.push(2) } else { [0] }
  println((e, f))

  // loops with break and continue and labels
  let base = [0]
  let mut found = []
  'outer: for i in 0..<4 {
    for j in 0..<4 {
      if j > i { continue 'outer }
      if i == 3 { break 'outer }
      found = found.push(base.push(i * 10 + j).len())
    }
  }
  println((base, found))

  // while loops mutate an outer variable and read an alias
  let mut w = [1]
  let w0 = w
  let mut k = 0
  while k < 3 {
    w = w.push(k)
    k += 1
  }
  println((w0, w))

  // closures keep snapshots, also when called after updates
  let mut grow = [1]
  let g1 = grow
  let snap = fn() { g1.len() }
  grow = grow.push(2)
  let g2 = grow
  let snap2 = fn(x: Int) { g2.push(x) }
  grow = grow.push(3)
  println((snap(), snap2(9), snap2(8), grow, g1, g2))

  // match payloads and guards
  let opt = Some([1, 2])
  let r = match opt {
    Some(v) if v.len() > 5 => v.push(0),
    Some(v) => v.push(3),
    None => [],
  }
  println((opt, r))

  // place updates with aliases
  let mut bx = Box { items: [1], meta: Map.new() }
  let bx0 = bx
  bx.items = bx.items.push(2)
  bx.meta = bx.meta.insert("k", 1)
  let bx1 = bx
  bx.items[0] = 100
  bx.items = bx.items.concat([3])
  println((bx0, bx1, bx))

  // strings
  let mut str = "a"
  let str0 = str
  str = str + str
  str = str + "!"
  println((str0, str))

  // maps, sets and deques
  let m = Map.new().insert("x", 1)
  let m2 = m.insert("y", 2)
  let m3 = m.remove("x")
  println((m, m2, m3))
  let st = Set.new().insert(1)
  let st2 = st.insert(2)
  println((st, st2))
  let dq: Deque[Int] = Deque.new()
  let dq2 = dq.push_back(1)
  let dq3 = dq2.push_front(0)
  println((dq, dq2, dq3))

  // iterators and generators keep their own snapshot
  let src = [1, 2, 3]
  let it = src.iter().map(fn(x: Int) { x * 2 })
  let src2 = src.push(4)
  println((it.collect(), src2))
  let mut total = 0
  for x in counter(3) {
    total += x
  }
  println(total)

  // indexing and field reads at the last use
  let rows = [[1, 2], [3]]
  let first = rows[0]
  println((first.push(9), rows))
  let tuple = ([1], [2])
  let left = tuple.0
  println((left.push(5), tuple))
}
"###;
    assert_eq!(
        run(src),
        r###"([1], ([1], 0), [1], [[1], [1]], [1, 2])
([5], [5, 9])
[1, 2, 3]
("defer sees", [4])
[4, 1]
([1], [1, 2, 3])
[7, 8]
([1], [0])
([0], [2, 2, 2, 2, 2, 2])
([1], [1, 0, 1, 2])
(1, [1, 2, 9], [1, 2, 8], [1, 2, 3], [1], [1, 2])
(Some([1, 2]), [1, 2, 3])
(Box { items: [1], meta: Map{} }, Box { items: [1, 2], meta: Map{"k": 1} }, Box { items: [100, 2, 3], meta: Map{"k": 1} })
("a", "aa!")
(Map{"x": 1}, Map{"x": 1, "y": 2}, Map{})
(Set{1}, Set{1, 2})
(Deque[], Deque[1], Deque[0, 1])
([2, 4, 6], [1, 2, 3, 4])
3
([1, 2, 9], [[1, 2], [3]])
([1, 5], ([1], [2]))
"###
    );
}

#[test]
fn tasks_and_awaits_receive_snapshots() {
    let src = r###"async fn extended(xs: Array[Int], x: Int, delay: Int) -> Array[Int] effects { Async, Clock } {
  let _ = await Task.sleep(delay)
  xs.push(x)
}

async fn main() effects { Async, Clock, Console } {
  let base = [1]
  let both = await Task.join(extended(base, 2, 20), extended(base, 3, 1))
  println((base, both))
  let mut acc = [0]
  for i in 0..<3 {
    acc = await extended(acc, i, 0)
  }
  let before = acc
  let after = await extended(acc, 9, 0)
  println((before, after))
  let last = await extended(after, 10, 0)
  println(last)
}
"###;
    let program = parse(src).unwrap();
    let mut out = vec![];
    check(&program)
        .unwrap()
        .run_with(&mut out, &Policy::default())
        .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        r###"([1], [[1, 2], [1, 3]])
([0, 0, 1, 2], [0, 0, 1, 2, 9])
[0, 0, 1, 2, 9, 10]
"###
    );
}

#[test]
fn uniquely_owned_updates_through_calls_and_fields_are_linear() {
    // Each update copied a 100k-element map or array before ADR 0105:
    // minutes instead of well under a second in a release build.
    let start = Instant::now();
    let out = run(r#"
struct Acc { items: Array[Int], seen: Map[Int, Int], tags: Set[Int] }

fn add(acc: Acc, v: Int) -> Acc {
  let mut a = acc
  a.items = a.items.push(v)
  a.seen = a.seen.insert(v, v)
  a.tags = a.tags.insert(v)
  a
}

fn appended(xs: Array[Int], v: Int) -> Array[Int] {
  xs.push(v)
}

fn main() effects { Console } {
  let mut acc = Acc { items: [], seen: Map.new(), tags: Set.new() }
  let mut xs = []
  let mut grid = [[0], [0]]
  let mut queue: Deque[Int] = Deque.new()
  for i in 0..<100000 {
    acc = add(acc, i)
    xs = appended(xs, i)
    grid[1] = grid[1].push(i)
    let next = queue.push_back(i)
    queue = next
  }
  println((acc.items.len(), acc.seen.len(), acc.tags.len(), xs.len(), grid[1].len(), queue.len()))
}
"#);
    assert_eq!(out, "(100000, 100000, 100000, 100000, 100001, 100000)\n");
    assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
}

#[test]
fn string_scans_with_len_and_get_are_linear() {
    // `len()` counted and `get(i)` walked the text on every call, so this
    // scan was quadratic: about 20 s for 160k chars unoptimized. Both now
    // use the counts cached in the string, which appends in place clear.
    let start = Instant::now();
    let out = run(r#"
fn main() effects { Console } {
  let mut s = ""
  for i in 0..<400000 {
    s = s + (if i % 1000 == 7 { "式" } else { "a" })
  }
  let mut wide = 0
  for i in 0..<s.len() {
    if s.get(i) == Some('式') { wide = wide + 1 }
  }
  let mut back = 0
  let mut i = s.len() - 1
  while i >= 0 {
    if s.get(i) == Some('a') { back = back + 1 }
    i = i - 1
  }
  println((s.len(), wide, back, s.get(400000)))
}
"#);
    assert_eq!(out, "(400000, 400, 399600, None)\n");
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

#[test]
fn copy_report_names_each_reason() {
    let src = r###"struct Bag { items: Array[Int] }

fn used_later(xs: Array[Int]) -> Int {
  let ys = xs.push(1)
  xs.len() + ys.len()
}

fn next_iteration(xs: Array[Int]) -> Int {
  let mut n = 0
  for i in 0..<3 {
    n += xs.push(i).len()
  }
  n
}

fn deferred(xs: Array[Int]) -> Array[Int] effects { Console } {
  defer { println(xs.len()) }
  xs.push(1)
}

fn postcondition(xs: Array[Int]) -> Array[Int]
  ensures result.len() > xs.len()
{
  xs.push(1)
}

fn captured(xs: Array[Int]) -> Int {
  let f = fn() { xs.len() }
  xs.push(1).len() + f()
}

fn iterated(xs: Array[Int]) -> Array[Int] {
  let mut ys = xs
  for y in ys {
    ys = ys.push(y)
  }
  ys
}

fn shared(xs: Array[Int]) -> Int {
  let alias = xs
  let ys = xs.push(1)
  alias.len() + ys.len()
}

fn callee(xs: Array[Int]) -> Array[Int] {
  xs.push(1)
}

fn forwarder(xs: Array[Int]) -> Array[Int] {
  callee(xs)
}

fn field(b: Bag) -> Bag {
  let mut c = b
  c.items = c.items.push(1)
  c
}

fn closures(fs: Array[fn() -> Int]) -> Int {
  let gs = fs.push(fn() { 1 })
  gs.len()
}

fn unique(xs: Array[Int]) -> Array[Int] {
  let mut ys = xs.push(1)
  ys = ys.push(2)
  let mut b = Bag { items: ys }
  b.items = b.items.push(3)
  b.items
}

fn main() effects { Console } {
  let xs = [1]
  println(used_later(xs) + next_iteration(xs) + captured(xs) + shared(xs))
  println((deferred(xs), postcondition(xs), iterated(xs)))
  println(forwarder(xs))
  let b = Bag { items: xs }
  println((field(b), b))
  println(closures([]))
  println(unique([0]))
}
"###;
    assert_eq!(
        copies(src),
        [
            (4, "xs.push(..)".into(), "used-later"),
            (11, "xs.push(..)".into(), "next-iteration"),
            (18, "xs.push(..)".into(), "defer"),
            (24, "xs.push(..)".into(), "postcondition"),
            (29, "xs.push(..)".into(), "shared"),
            (35, "ys.push(..)".into(), "iterated"),
            (42, "xs.push(..)".into(), "shared"),
            (47, "xs.push(..)".into(), "argument"),
            (56, "c.items = ..".into(), "argument"),
            (61, "fs.push(..)".into(), "resource"),
        ]
    );
    assert_eq!(
        run(src),
        "15\n1\n([1, 1], [1, 1], [1, 1])\n[1, 1]\n(Bag { items: [1, 1] }, Bag { items: [1] })\n1\n[0, 1, 2, 3]\n"
    );
}

#[test]
fn copy_report_describes_the_holder() {
    let src = "fn f(xs: Array[Int]) -> Int {\n  let alias = xs\n  let ys = xs.push(1)\n  alias.len() + ys.len()\n}\nfn main() { let _ = f([1]) }\n";
    let program = parse(src).unwrap();
    let checked = check(&program).unwrap();
    let notes = checked.copy_report(&|_| true);
    assert_eq!(notes.len(), 1);
    let line = |s: shiki_syntax::Span| src[..s.start].matches('\n').count() + 1;
    assert_eq!(
        notes[0].reason.describe(&notes[0].variable, &line),
        "'xs' shares its value with 'alias' (line 2), which is used again at line 4"
    );
    assert_eq!(line(notes[0].reason.related()), 4);
}

/// A scalar or string cannot hold an array's or a record's storage, so
/// reading one from a collection, or passing one to a constructor, never
/// makes an update copy (ADR 0232). Values that do hold storage still do.
#[test]
fn copy_report_ignores_values_without_storage() {
    let src = r###"struct Node { t: F64 }
struct Net { ns: Array[Node] }

fn filled(n: Int) -> Int {
  let mut xs = Array.filled(n, false)
  xs[0] = true
  xs.len() + n
}

fn element() -> Int {
  let mut arr = [1, 2, 3]
  let p = arr[0]
  arr[1] = p
  arr.len() + p
}

fn prefix(n: Int) -> Int {
  let mut counts = Array.filled(n, 1)
  let mut positions = Array.filled(n, 0)
  let mut total = 0
  for i in 0..<n {
    positions[i] = total
    total += counts[i]
  }
  counts[0] = total
  positions.len() + counts.len() + total
}

fn field() -> F64 {
  let mut nn = Net { ns: [Node { t: 1.0 }] }
  let mut tmp = 0.0
  for n in 0..<1 {
    tmp = nn.ns[n].t
    nn.ns[n].t += 1.0
  }
  tmp + nn.ns[0].t
}

fn label(names: Array[String]) -> Int {
  let mut xs = names
  let first = xs[0]
  xs[0] = "x"
  first.len() + xs.len()
}

fn status(n: Int) -> Int {
  let mut xs = [Some(n)]
  let o = xs[0]
  xs[0] = None
  o.unwrap_or(0) + xs.len()
}

struct Pair { vertex: Int, distance: Int }

fn queue() -> Int {
  let mut queue = [Pair { vertex: 0, distance: 0 }]
  let current = queue[0]
  queue = queue.push(Pair { vertex: 1, distance: current.distance + 1 })
  queue[0] = Pair { vertex: 2, distance: 2 }
  current.distance + queue.len()
}

fn chars(cs: Array[Char]) -> (Array[Array[Int]], Int) {
  ([[cs.len()]], 0)
}

fn nested(cs: Array[Char], depth: Int) -> Array[Array[Int]] {
  let mut res: Array[Array[Int]] = []
  if depth > 0 {
    let inner = nested(cs, depth - 1)
    res = res.concat(inner)
  }
  res = res.push([cs.len()])
  res
}

fn kinds() -> Int {
  let cs = ['a', 'b']
  let mut res: Array[Array[Int]] = []
  let (inner, n) = chars(cs)
  res = res.push([n])
  res.len() + nested(cs, 2).len() + cs.len() + inner.len()
}

fn element_field() -> Int {
  let mut queue = [Pair { vertex: 0, distance: 0 }]
  let current = queue[0]
  queue[0].distance = 5
  current.distance + queue[0].distance
}

fn rows() -> Int {
  let mut grid = [[1, 2], [3]]
  let row = grid[0]
  grid[0][1] = 5
  row.len() + grid.len()
}

fn alias(n: Int) -> Int {
  let mut xs = Array.filled(n, 0)
  let ys = xs
  xs[0] = 1
  ys.len() + xs.len()
}

fn main() effects { Console } {
  println((filled(2), element(), prefix(3), field(), label(["a"]), status(1), rows(), alias(2)))
  println((queue(), kinds(), element_field()))
}
"###;
    assert_eq!(
        copies(src),
        [
            (88, "queue[_].distance = ..".into(), "shared"),
            (95, "grid[_][_] = ..".into(), "shared"),
            (102, "xs[_] = ..".into(), "shared"),
        ]
    );
    assert_eq!(run(src), "(4, 4, 9, 3, 2, 2, 4, 4)\n(2, 7, 5)\n");
}

/// A loop over one part of a value keeps only that part, so an update of
/// another part writes in place; an update of the iterated part copies it
/// (ADR 0232).
#[test]
fn copy_report_keeps_updates_beside_an_iterated_part_in_place() {
    let src = r###"struct Syn { w: F64 }
struct Neu { ins: Array[Int] }
struct Net { neurons: Array[Neu], syns: Array[Syn] }

fn main() effects { Console } {
  let mut nn = Net { neurons: [Neu { ins: [0, 1] }], syns: [Syn { w: 1.0 }, Syn { w: 2.0 }] }
  for s in nn.neurons[0].ins {
    nn.syns[s].w += 1.0
  }
  for n in nn.neurons {
    nn.neurons[0].ins[0] = n.ins.len()
  }
  println((nn.syns[1].w, nn.neurons[0].ins))
}
"###;
    assert_eq!(
        copies(src),
        [(11, "nn.neurons[_].ins[_] = ..".into(), "iterated")]
    );
    assert_eq!(run(src), "(3, [2, 1])\n");
}

/// An argument of an awaited call is passed by a plain call: only the
/// awaited call starts a task (ADR 0232).
#[test]
fn copy_report_starts_a_task_only_at_the_awaited_call() {
    let src = r###"fn fill(xs: Array[Int]) -> Array[Int] {
  let mut ys = xs
  ys[0] = 1
  ys
}

async fn total(xs: Array[Int]) -> Int effects { Async } {
  xs.len()
}

async fn main() effects { Async, Console } {
  let xs = [0, 0]
  let n = await total(fill(xs))
  let m = await total(xs)
  println((n, m, xs))
}
"###;
    assert_eq!(copies(src), [(3, "ys[_] = ..".into(), "argument")]);
    let program = parse(src).unwrap();
    let checked = check(&program).unwrap();
    let notes = checked.copy_report(&|_| true);
    let line = |s: shiki_syntax::Span| src[..s.start].matches('\n').count() + 1;
    assert_eq!(
        notes[0].reason.describe(&notes[0].variable, &line),
        "the call at line 13 passes 'xs', and 'xs' is used again at line 14"
    );
}

#[test]
fn last_uses_of_unique_values_are_not_reported() {
    let src = r#"
struct Bag { items: Array[Int], index: Map[String, Int] }

fn grown(xs: Array[Int], n: Int) -> Array[Int] {
  let mut out = xs
  for i in 0..<n {
    out = out.push(i)
  }
  out
}

fn tagged(bag: Bag, key: String) -> Bag {
  let mut next = bag
  next.items = next.items.push(next.items.len())
  next.index = next.index.insert(key, next.items.len())
  next
}

fn main() effects { Console } {
  let bag = tagged(Bag { items: grown([], 3), index: Map.new() }, "a")
  let more = tagged(bag, "b")
  println(more)
}
"#;
    assert_eq!(copies(src), []);
    assert_eq!(
        run(src),
        "Bag { index: Map{\"a\": 4, \"b\": 5}, items: [0, 1, 2, 3, 4] }\n"
    );
}

#[test]
fn while_decreases_and_condition_break_preserve_live_locals() {
    // P0-1: `decreases` runs after `cond` succeeds, so `cond` must not move `xs`
    // even when `body` breaks or overwrites `xs`.
    assert_eq!(
        run(r#"
fn main() effects { Console } {
  let xs = [1, 2, 3]
  while xs.len() > 0
    decreases xs.len()
  {
    break
  }
  let mut ys = [4, 5]
  while ys.len() > 0
    decreases ys.len()
  {
    ys = []
  }
  println("ok")
}
"#),
        "ok\n"
    );

    // P0-2: `break` inside an inner `while` condition exits the outer loop,
    // so `xs` (read after the outer loop) must stay live through the inner `cond`.
    assert_eq!(
        run(r#"
fn main() effects { Console } {
  let mut xs = [1, 2, 3]
  let mut done = false
  while !done {
    done = true
    while ({ let _ = xs.push(4); break }) {
      xs = [0]
    }
    xs = [9, 9]
  }
  println(xs.len())
}
"#),
        "3\n"
    );

    // P2-1: impl method parameters also report caller-side shared argument copies.
    let method_src = r#"
struct Boxed { items: Array[Int] }
impl Boxed {
  fn append(self: Self, xs: Array[Int]) -> Array[Int] {
    xs.push(self.items.len())
  }
}
fn main() effects { Console } {
  let b = Boxed { items: [1] }
  let shared = [10, 20]
  let out = b.append(shared)
  println((shared.len(), out.len()))
}
"#;
    let notes = copies(method_src);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].1, "xs.push(..)");
    assert_eq!(notes[0].2, "argument");
}

#[test]
fn derived_impls_and_default_helpers_report_no_copies() {
    // `@derive` bodies share the attribute's span and default helpers are
    // generated (ADR 0104, ADR 0111): neither moves nor shows in --explain.
    let src = r#"@derive(Eq, Ord, Default, Display)
struct K { a: String, b: String = "z" }
struct O { xs: Array[Int] = [1, 2] }
fn main() effects { Console } {
  let x = K { a: "s", b: "p" }
  let y = K { a: "s", .. }
  let o = O { .. }
  let mut ys = o.xs
  ys = ys.push(3)
  println((x < y, x.cmp(y), y > x, x, K.default(), ys))
}
"#;
    assert_eq!(
        run(src),
        "(true, -1, true, K { a: \"s\", b: \"p\" }, K { a: \"\", b: \"z\" }, [1, 2, 3])\n"
    );
    assert!(
        copies(src).iter().all(|(line, ..)| *line > 3),
        "{:?}",
        copies(src)
    );
}

#[test]
fn field_updates_of_array_elements_are_constant_time() {
    // `ps[i].y += 1` rescanned every element's depth before each write:
    // quadratic, over 30 s for these updates in a debug build.
    let start = Instant::now();
    let out = run(r#"
struct P { x: Int, y: Int, tags: Array[Int] }
fn main() effects { Console } {
  let n = 40000
  let mut ps = (0..<n).map(fn(i: Int) { P { x: i, y: 0, tags: [] } }).collect()
  for i in 0..<n {
    ps[i].y += 1
    ps[i].x = ps[i].x * 2
  }
  ps[3].tags = [1]
  let mut nested = [[[1]], [[2]]]
  nested[0][0] = [5, 6]
  nested[1] = []
  println((ps[n - 1].x, ps[n - 1].y, ps[3].tags, nested))
}
"#);
    assert_eq!(out, "(79998, 1, [1], [[[5, 6]], []])\n");
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
}

#[test]
fn renaming_a_generic_value_moves_it() {
    // ADR 0164: `let S { .. } = self` and `let m = m0` in the block that
    // declares the binding rename it, so even a value whose type mentions
    // a type parameter moves and its maps update in place.
    let src = r#"struct Bag[K: Hash, V] { items: Map[K, V], count: Int }
impl[K: Hash, V] Bag[K, V] {
  fn add(self: Self, k: K, v: V) -> Self {
    let Bag { items, count } = self
    let mut items = items
    items = items.insert(k, v)
    Bag { items: items, count: count + 1 }
  }
}
fn keep[V](m: Map[Int, V], k: Int, v: V) -> (Map[Int, V], Map[Int, V]) {
  let old = m
  let mut fresh = m
  fresh = fresh.insert(k, v)
  (old, fresh)
}
fn main() effects { Console } {
  let mut bag: Bag[String, Int] = Bag { items: Map.new(), count: 0 }
  for i in 0..<30000 {
    bag = bag.add(i.to_string(), i)
  }
  let before = bag
  let after = bag.add("x", 1)
  println((before.count, after.count, before.items.len(), after.items.len()))
  println(keep(Map.new().insert(1, "a"), 2, "b"))
}
"#;
    let start = Instant::now();
    assert_eq!(
        run(src),
        "(30000, 30001, 30000, 30001)\n(Map{1: \"a\"}, Map{1: \"a\", 2: \"b\"})\n"
    );
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    // Only `keep` copies: `old` still refers to the map `fresh` updates.
    let notes = copies(src);
    assert!(notes.iter().all(|(line, ..)| *line >= 10), "{notes:?}");
}
