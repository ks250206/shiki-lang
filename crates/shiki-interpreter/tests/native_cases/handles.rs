//! Issue #1254: records keep their containers, cells and boxed values beside
//! the scalars, and cross private calls without a box even if the callee needs
//! a Slot frame. Like in [`super::states`], every program runs on the evaluator
//! and on the JIT with the passes turned off one after the other.
use super::depths::{self, Case};
use super::states::{Counts, Run, completes, traps};
use shiki_interpreter::native_codegen::NativeOptConfig;

/// One field of every kind that the flow does not look into.
const DESK: &str = "
enum Tree { Leaf, Node(Tree, Int, Tree) }
enum Mark { Plain, Named(String) }
struct Chain { link: Int, rest: Array[Chain] }
struct Desk {
  index: Map[String, Int], seen: Set[Int], hits: Cell[Int], jobs: BinaryHeap[Int], tree: Tree,
  mark: Mark, chain: Chain, maybe: Option[String], names: Array[String], n: Int, x: F64
}
fn desk(k: Int, c: Cell[Int]) -> Desk {
  let t = Tree.Node(Tree.Leaf, k, Tree.Node(Tree.Leaf, k + 1, Tree.Leaf))
  let m: Map[String, Int] = Map.new()
  let s: Set[Int] = Set.new()
  let h: BinaryHeap[Int] = BinaryHeap.min()
  Desk {
    index: m.insert(\"a\", k).insert(\"b\", 2), seen: s.insert(k).insert(7), hits: c, jobs: h.push(3).push(k), tree: t,
    mark: Mark.Named(\"m\" + k.to_string()), chain: Chain { link: k, rest: [Chain { link: 1, rest: [] }] },
    maybe: Some(\"o\" + k.to_string()), names: [\"x\", \"y\"], n: k, x: 0.5
  }
}
fn sum(t: Tree) -> Int { match t { Leaf => 0, Node(l, v, r) => sum(l) + v + sum(r) } }
fn show(d: Desk) effects { Console, State } {
  println(d.index)
  println(d.seen)
  println(d.hits.get())
  println(d.jobs.len())
  println(d.jobs.peek())
  println(d.tree)
  println(d.mark)
  println(d.chain)
  println(d.maybe)
  println((d.names, d.n, d.x))
}
";

fn desk(rest: &str) -> String {
    format!("{DESK}{rest}")
}

fn rounds(src: &str) -> [Run; 2] {
    [10, 210].map(|n| completes(&src.replace("ROUNDS", &n.to_string())))
}

/// What 200 more rounds allocate, with the boxes and without.
fn growth(src: &str) -> [usize; 2] {
    let [few, many] = rounds(src);
    let more = |a: &Counts, b: &Counts| b.alloc_count - a.alloc_count;
    [
        more(&few.boxed, &many.boxed),
        more(&few.counts, &many.counts),
    ]
}

#[test]
fn handles_need_no_box_in_a_loop() {
    let src = desk(
        "
fn run(d: Desk, n: Int) -> Desk effects { State } {
  let mut s = d
  for i in 0..<n {
    s.n = s.n * 3 % 1009 + s.index.get(\"a\").unwrap_or(0) + s.names.len()
    s.x = s.x * 0.5 + s.jobs.len().to_f64()
    if s.seen.contains(i) { s.n += 1 }
    s.hits.set(s.hits.get() + s.n % 2)
  }
  s
}
fn main() effects { Console, State } {
  let c = Cell.new(5)
  let d = run(desk(4, c), ROUNDS)
  println(c.get())
  show(d)
}
",
    );
    let [boxed, fields] = growth(&src);
    assert_eq!(fields, 0);
    assert!(boxed >= 200, "{boxed}");
}

/// One method has no frame, one needs it for the loop over an array, and the
/// last one has a block which nothing reaches.
#[test]
fn methods_pass_handles_without_a_box() {
    let src = desk(
        "
impl Desk {
  fn turn(self: Self, i: Int) -> Self effects { State } {
    let mut s = self
    s.n = (s.n * 3 + s.index.get(\"b\").unwrap_or(0) + i) % 1009
    s.hits.set(s.hits.get() + s.n % 2)
    s
  }
  fn fill(self: Self, xs: Array[Int]) -> Self {
    let mut s = self
    for x in xs { s.n = (s.n + x * s.seen.len()) % 1009 }
    s.names[xs[0]] = s.names[xs[1]]
    s.x = s.x * 0.5 + s.n.to_f64()
    s
  }
  fn last(self: Self, i: Int) -> Self {
    let mut s = self
    s.n += i % 2
    if 1 < 2 { return s }
    s.names = [\"lost\"]
    s
  }
}
fn main() effects { Console, State } {
  let mut d = desk(4, Cell.new(5))
  let xs = [1, 0, 2]
  for i in 0..<ROUNDS { d = d.turn(i).fill(xs).last(i) }
  show(d)
}
",
    );
    let [boxed, fields] = growth(&src);
    assert_eq!(fields, 0);
    assert!(boxed >= 600, "{boxed}");
}

/// The bodies keep their frames for a loop, and a store into a row.
const CACHE: &str = "
struct Node { key: Int, text: String, prev: Int, next: Int }
struct Cache { slots: Map[Int, Int], nodes: Array[Node], head: Int, tail: Int, size: Int, cap: Int }
impl Cache {
  fn front(self: Self, n: Int) -> Self {
    let mut c = self
    if c.head == n { return c }
    let p = c.nodes[n].prev
    let q = c.nodes[n].next
    if p >= 0 { c.nodes[p].next = q }
    if q >= 0 { c.nodes[q].prev = p }
    if c.tail == n { c.tail = p }
    c.nodes[n].prev = -1
    c.nodes[n].next = c.head
    if c.head >= 0 { c.nodes[c.head].prev = n }
    c.head = n
    if c.tail < 0 { c.tail = n }
    c
  }
  fn get(self: Self, key: Int) -> (Self, Option[String]) {
    match self.slots.get(key) {
      Some(n) => {
        let v = self.nodes[n].text
        (self.front(n), Some(v))
      },
      None => (self, None),
    }
  }
  fn oldest(self: Self) -> (Self, Int) {
    let mut c = self
    let n = c.tail
    c.slots = c.slots.remove(c.nodes[n].key)
    let p = c.nodes[n].prev
    if p >= 0 { c.nodes[p].next = -1 }
    c.tail = p
    c.size = c.size - 1
    (c, n)
  }
  fn put(self: Self, key: Int, text: String) -> Self {
    let mut c = self
    match c.slots.get(key) {
      Some(n) => {
        c.nodes[n].text = text
        return c.front(n)
      },
      None => {},
    }
    let mut n = c.nodes.len()
    if c.size >= c.cap {
      let (c2, k) = c.oldest()
      c = c2
      n = k
      c.nodes[n].key = key
      c.nodes[n].text = text
      c.nodes[n].prev = -1
      c.nodes[n].next = -1
    } else {
      c.nodes = c.nodes.push(Node { key: key, text: text, prev: -1, next: -1 })
    }
    c.slots = c.slots.insert(key, n)
    c.size += 1
    c.front(n)
  }
}
";

#[test]
fn a_cache_hands_its_state_from_call_to_call() {
    let src = format!(
        "{CACHE}
fn main() effects {{ Console }} {{
  let m: Map[Int, Int] = Map.new()
  let mut c = Cache {{ slots: m, nodes: [], head: -1, tail: -1, size: 0, cap: 5 }}
  let mut hits = 0
  let text = \"t\" + c.cap.to_string()
  for i in 0..<ROUNDS {{
    let (d, v) = c.get(i * i % 7)
    c = d
    if v.is_some() {{ hits += 1 }}
    c = c.put(i * i % 7, text)
    c = c.put(i % 6, text)
  }}
  println(hits)
  println((c.head, c.tail, c.size))
  println(c.nodes)
}}
"
    );
    let [boxed, fields] = growth(&src);
    // Four calls take and return a state in each round.
    assert!(fields + 3 * 200 <= boxed, "{fields} {boxed}");
}

#[test]
fn handles_come_back_from_every_escape() {
    // The flow ends in a framed caller, an array, an enum, a closure, a print,
    // a comparison and a debug text, each on one of two paths.
    let src = desk(
        "
enum Held { One(Desk), No }
fn grow(d: Desk, i: Int) -> Desk effects { State } {
  let mut s = d
  s.index = s.index.insert(\"k\" + (i % 3).to_string(), i)
  s.seen = s.seen.insert(i % 5)
  s.jobs = s.jobs.push(i % 4)
  s.tree = Tree.Node(s.tree, i, Tree.Leaf)
  s.names = s.names.push(\"n\" + i.to_string())
  s.n += sum(s.tree)
  s.hits.set(s.hits.get() + 1)
  s
}
fn some(d: Desk, i: Int) -> Option[Desk] effects { State } { if i % 2 == 0 { Some(grow(d, i)) } else { None } }
fn escapes(i: Int, c: Cell[Int]) effects { Console, State } {
  let mut d = grow(desk(i, c), i)
  let mut all: Array[Desk] = []
  for j in 0..<4 {
    d = grow(d, j)
    if (i + j) % 3 == 0 { all = all.push(d) }
    if (i + j) % 5 == 1 {
      d.mark = Mark.Plain
      d.maybe = None
    }
  }
  let held = if i % 2 == 0 { Held.One(d) } else { Held.No }
  let late = fn() { d.n + d.index.len() + d.names.len() }
  println((all.len(), late()))
  for a in all { show(a) }
  match held { One(h) => show(h), No => show(d) }
  match some(d, i) { Some(e) => println((e.index == d.index, e.tree == d.tree, e.chain == d.chain, e.mark == d.mark, e.maybe == d.maybe, e.names == d.names)), None => println(d.tree) }
}
fn main() effects { Console, State } {
  let c = Cell.new(0)
  for i in 0..<6 { escapes(i, c) }
  println(c.get())
}
",
    );
    completes(&src);
}

#[test]
fn a_record_of_containers_compares_and_prints_as_a_whole() {
    let src = "
enum List { End, More(Int, List) }
struct Bag { index: Map[String, Int], seen: Set[Int], list: List, maybe: Option[Int], text: String, k: Int }
fn bag(k: Int) -> Bag {
  let m: Map[String, Int] = Map.new()
  let s: Set[Int] = Set.new()
  Bag { index: m.insert(\"a\", k), seen: s.insert(k), list: List.More(k, List.End), maybe: if k % 2 == 0 { Some(k) } else { None }, text: \"t\" + k.to_string(), k: k }
}
fn next(b: Bag, i: Int) -> Bag {
  let mut s = b
  s.list = List.More(i, s.list)
  s.index = s.index.insert(\"b\", i % 2)
  s.seen = s.seen.insert(i % 3)
  s.k += i
  s
}
fn main() effects { Console } {
  for n in 0..<4 {
    let mut a = bag(n)
    let mut b = bag(n)
    for i in 0..<n {
      a = next(a, i)
      b = next(b, i)
      if i % 2 == 1 { println(a) }
    }
    println(a == b)
    println(a == next(b, 1))
    println(b)
    println(\"{a}\")
    println([a, b])
  }
}
";
    completes(src);
}

#[test]
fn one_handle_can_fill_several_fields() {
    let src = "
enum Tree { Leaf, Node(Tree, Int, Tree) }
struct Two {
  left: Map[Int, Int], right: Map[Int, Int], up: Set[Int], down: Set[Int],
  a: Cell[Int], b: Cell[Int], t: Tree, u: Tree, k: Int
}
fn turn(s: Two, i: Int) -> Two effects { State } {
  let mut r = s
  // The other field has the old contents.
  r.left = r.left.insert(i % 4, i)
  r.up = r.up.insert(i)
  r.a.set(r.b.get() * 2 % 1009 + 1)
  if i % 3 == 0 {
    r.right = r.left
    r.down = r.up
  }
  if i % 4 == 1 {
    r.left = r.right
    r.u = r.t
  }
  if i % 5 == 2 { r.t = Tree.Node(r.t, i, r.u) }
  if i % 7 == 6 { r.b = Cell.new(r.a.get() + 3) }
  r.k += r.left.len() * 100 + r.right.len() + r.a.get()
  r
}
fn main() effects { Console, State } {
  let m: Map[Int, Int] = Map.new()
  let m = m.insert(9, 9)
  let s: Set[Int] = Set.new()
  let c = Cell.new(1)
  let t = Tree.Node(Tree.Leaf, 1, Tree.Leaf)
  let mut two = Two { left: m, right: m, up: s, down: s, a: c, b: c, t: t, u: t, k: 0 }
  let first = two
  for i in 0..<16 {
    let before = two
    two = turn(two, i)
    if i % 6 == 5 { println((before.left, before.right, before.k, before.up)) }
  }
  println((two.left, two.right, two.up, two.down, two.k))
  println((two.a.get(), two.b.get(), c.get()))
  println(two.t)
  println(two.u == two.t)
  println((first.left, first.right, first.up, first.a.get(), m))
}
";
    completes(src);
}

#[test]
fn handlers_read_handles_after_a_return_and_a_trap() {
    for (stop, code) in [
        ("100 / (4 - i)", "SHK-R002"),
        (
            "s.names[5 - i].byte_len() + s.names[i].byte_len()",
            "SHK-R007",
        ),
        ("check(s, i)", "SHK-R003"),
    ] {
        let src = desk(
            "
fn work(d: Desk, n: Int, at: Int) -> Desk effects { Console, State } {
  let mut s = d
  defer { println((\"start\", d.index, d.hits.get(), d.n)) }
  for i in at..<n {
    let before = s
    defer { println((\"round\", before.index, before.seen, before.tree, before.hits.get())) }
    s.index = s.index.insert(\"a\", i)
    s.hits.set(i)
    s.seen = s.seen.insert(i * 2)
    s.n += STOP
    s.tree = Tree.Node(s.tree, s.n, s.tree)
    if s.n % 11 == 10 { return s }
  }
  s
}
fn check(d: Desk, i: Int) -> Int effects { State } {
  assert d.names.len() > i
  d.hits.get()
}
fn outer(d: Desk, n: Int, at: Int) -> Desk effects { Console, State } {
  let mut s = d
  defer { println((\"outer\", s.jobs.len(), s.maybe)) }
  s.jobs = s.jobs.push(n)
  s = work(s, n, at)
  s.jobs = s.jobs.push(n)
  work(s, n, at)
}
fn main() effects { Console, State } {
  let c = Cell.new(1)
  show(outer(desk(2, c), 3, 2))
  show(outer(desk(3, c), 6, 2))
}
",
        );
        let run = traps(
            &src.replace("STOP", stop).replace(
                "names: [\"x\", \"y\"]",
                "names: [\"x\", \"y\", \"z\", \"w\"]",
            ),
            code,
        );
        assert!(run.output.contains("(\"outer\""), "{}", run.output);
    }
}

#[test]
fn deep_recursion_passes_handles_and_stops_at_the_limit() {
    // The first recursion has no frame, the second one a loop over rows.
    let src = |depth: &str| {
        desk(&format!(
            "
fn down(d: Desk, n: Int) -> Desk {{
  if n == 0 {{ return d }}
  let mut s = d
  s.n = (s.n + n) % 1009
  let mut r = down(s, n - 1)
  r.n += r.index.len()
  r
}}
fn framed(d: Desk, rows: Array[Int], n: Int) -> Desk effects {{ Console }} {{
  if n == 0 {{ println(\"end\"); return d }}
  let mut s = d
  for r in rows {{
    s.n = (s.n + r) % 1009
    s.names[r] = s.names[1 - r]
  }}
  let mut r = framed(s, rows, n - 1)
  r.n += r.seen.len()
  r
}}
fn main() effects {{ Console, State }} {{
  let c = Cell.new(1)
  show(down(desk(1, c), 40))
  show(framed(desk(1, c), [0, 1], 40))
  {depth}
}}
"
        ))
    };
    completes(&src(""));
    traps(&src("show(down(desk(1, c), 1000000))"), "SHK-R005");
    traps(
        &src("show(framed(desk(1, c), [0, 1], 1000000))"),
        "SHK-R005",
    );
}

#[test]
fn a_lent_record_keeps_its_owner() {
    // `total` and `find` only read, also from records built for the call.
    let src = desk(
        "
fn total(d: Desk) -> Int effects { State } {
  let mut t = d.n
  for s in d.names { t += s.byte_len() }
  for i in 0..<3 { if d.seen.contains(i) { t += i } }
  t + sum(d.tree) + d.index.len() + d.hits.get()
}
fn find(d: Desk, at: Int) -> String { d.names[at] }
fn main() effects { Console, State } {
  let c = Cell.new(2)
  let mut d = desk(1, c)
  let mut t = 0
  for i in 0..<20 {
    t = (t + total(d)) % 10007
    d.n = t
    d.names = d.names.push(\"q\")
    let e = desk(i, c)
    t += total(e) + total(Desk { n: i, ..e })
    t += find(d, i).byte_len()
  }
  println(t)
  println(find(d, 21))
  println(find(d, 22))
}
",
    );
    traps(&src, "SHK-R007");
}

/// The programs that `native_value_ops` of the CLI runs under sanitizers.
#[test]
fn whole_programs_agree() {
    let cells = include_str!("../fixtures/handle_fields.shiki");
    let run = traps(cells, "SHK-R002");
    let saved = run.boxed.alloc_count - run.counts.alloc_count;
    assert!(saved > 20, "{saved}");
    traps(include_str!("../fixtures/handle_workers.shiki"), "SHK-R002");
}

/// Issue #1262: a recursion over the nodes of a tree keeps their boxes, although
/// the outermost caller needs none for the root. To take every node apart and
/// to build it anew allocates nothing more, but doubles the frames and the
/// moves. The state of a recursive reader still has no box.
#[test]
fn a_recursion_over_boxed_nodes_never_takes_them_apart() {
    let src = include_str!("../fixtures/tree_recursion.shiki");
    let runs = [1, 21].map(|n| {
        let src = src.replace("trees(1,", &format!("trees({n},"));
        traps(&src, "SHK-R002")
    });
    let saved = runs[0].boxed.alloc_count - runs[0].counts.alloc_count;
    assert!(saved > 15, "{saved}");
    // What a round over the trees adds.
    let round = |of: fn(&Run) -> &Counts| {
        let [few, many] = [0, 1].map(|n| {
            let c = of(&runs[n]);
            [c.alloc_count, c.frame_init_bytes, c.opcode_count]
        });
        [0, 1, 2].map(|n| (many[n] - few[n]) / 20)
    };
    let [allocs, bytes, moves] = round(|r| &r.counts);
    let boxed = round(|r| &r.boxed);
    assert_eq!(allocs, boxed[0]);
    assert!(bytes * 4 < boxed[1] * 5, "{bytes} {boxed:?}");
    assert!(moves < boxed[2] * 4, "{moves} {boxed:?}");
}

/// `states::agree` compares the whole diagnostic with the one of the evaluator.
fn stops(case: &Case) -> Run {
    let run = traps(&case.program, "SHK-R005");
    let at = depths::position(&case.program, run.at.unwrap());
    assert_eq!(at, case.position(), "{}", case.name);
    run
}

#[test]
fn constructors_without_a_box_check_the_depth_of_every_field() {
    std::thread::scope(|scope| {
        for case in depths::fields() {
            scope.spawn(move || {
                let run = stops(&case);
                let seen = "made\nleft\n19\nleft\n";
                assert_eq!(run.output, seen, "{}", case.name);
                // The record had no box in the first place.
                let (boxes, rest) = (run.boxed.alloc_count, run.counts.alloc_count);
                assert!(rest < boxes, "{}: {rest} {boxes}", case.name);
            });
        }
    });
    assert_eq!(stops(&depths::unread()).output, "3\nend\nend\n");
    assert_eq!(stops(&depths::returned()).output, "left\n15\nleft\n");
    let run = stops(&depths::niche());
    assert!(run.output.ends_with("end\n9\nend\n"), "{}", run.output);
}

#[test]
fn nested_records_without_a_box_count_every_level() {
    let made = "inner\n(\"outer\", [\"n2\"], ";
    // The list has one level more than it has items.
    let run = stops(&depths::nested([99_997, 99_998], "Outer { a: i, n"));
    assert!(run.output.starts_with(made), "{}", run.output);
    assert!(run.output.contains("made"), "{}", run.output);
    assert_eq!(run.output.matches("outer").count(), 2, "{}", run.output);
    let run = stops(&depths::nested([5, 99_999], "Inner { items: t, k"));
    assert!(run.output.ends_with("3\n"), "{}", run.output);
    assert_eq!(stops(&depths::row()).output, "1\nmade\n2\n5\n1\n2\n");
    let left = "(\"left\", [1, 2], 5)\n";
    let output = stops(&depths::joined()).output;
    assert_eq!(output, format!("[9]\n{left}3\n[9]\n{left}"));
}

#[test]
fn private_calls_pass_every_lane_of_a_depth_check() {
    std::thread::scope(|scope| {
        for case in depths::carried() {
            scope.spawn(move || {
                // The first depth still fits.
                let output = stops(&case).output;
                assert_eq!(output.lines().count(), 1, "{}: {output}", case.name);
            });
        }
    });
}

/// An activation may take about 800 bytes of an 8 MiB stack. The entry and the
/// call of a private boundary hold every word of the other arguments.
#[test]
fn wide_arguments_of_a_recursion_fit_the_native_stack() {
    let wide = [1, 2, 4, 10].map(|options| depths::wide(options, 1_000_000));
    let states = [(2, 0), (5, 1), (5, 6), (1, 9), (3, 6), (12, 2), (1, 20)];
    let states = states.map(|(arrays, plain)| depths::states(arrays, plain, 1_000_000));
    let kept = [(18, false), (18, true)];
    let kept = kept.map(|(records, callee)| depths::kept(records, callee, 1_000_000));
    for src in wide.into_iter().chain(states).chain(kept) {
        let ast = shiki_syntax::parse(&src).unwrap();
        let checked = crate::on_big_stack(|| shiki_interpreter::check(&ast).unwrap());
        let mut output = vec![];
        let error = crate::on_stack(256 << 20, || checked.run(&mut output).unwrap_err());
        for disable in ["none", "inline"] {
            let run = crate::on_stack(8 << 20, || {
                crate::native(&checked, disable, NativeOptConfig::all(), true, None)
            });
            let trap = run.result.unwrap_err();
            assert_eq!((trap.code, trap.span), ("SHK-R005", error.span));
            assert_eq!(run.output.as_bytes(), output);
            let c = &run.counts;
            assert_eq!(c.alloc_count, c.free_count);
            assert_eq!(c.alloc_count + c.retain_count, c.release_count);
        }
    }
}

/// A caller without the stack for the results of a private call finds them in
/// its own frame, and no exit takes them for owners of that frame.
#[test]
fn a_framed_recursion_owns_the_results_of_private_calls() {
    for arrays in [2, 5, 7, 9, 13] {
        completes(&depths::caller(arrays, 40, 1_000_000));
        // The second round fails below frames that hold such results.
        let run = traps(&depths::caller(arrays, 40, 7), "SHK-R002");
        assert_eq!(run.output.lines().count(), 1);
    }
}

struct Gen(u64);

impl Gen {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 8) % n
    }
    fn pick(&mut self, all: &[&str]) -> String {
        all[self.below(all.len() as u64) as usize].into()
    }
    fn int(&mut self, d: u64) -> String {
        match self.below(if d == 0 { 5 } else { 14 }) {
            0 => self.below(7).to_string(),
            1 => "i".into(),
            2 => "s.n".into(),
            3 => "t.n".into(),
            4 => "n".into(),
            5 => format!("({} + {}) % 97", self.int(d - 1), self.int(d - 1)),
            6 => format!("{}.get({}).unwrap_or(1)", self.map(0), self.int(0)),
            7 => format!("{}.len()", self.map(d - 1)),
            8 => format!("{}.get()", self.cell()),
            9 => format!("sum({})", self.tree(0)),
            10 if self.below(3) > 0 => {
                format!("{}[(i + {}) % 4]", self.array(0), self.int(0))
            }
            10 => format!("{}[{}]", self.array(0), self.below(3)),
            11 => format!("{}.byte_len()", self.text(d - 1)),
            12 => format!("(60 / ((i + {}) % 9 - 7))", self.int(0)),
            _ => format!("look({}, {})", self.state(0), self.int(0)),
        }
    }
    fn map(&mut self, d: u64) -> String {
        match self.below(if d == 0 { 3 } else { 6 }) {
            0 | 1 => self.pick(&["s.m", "t.m", "s.w", "t.w"]),
            2 => "base".into(),
            3 => format!("{}.remove({})", self.map(0), self.int(0)),
            _ => format!(
                "{}.insert({}, {})",
                self.map(d - 1),
                self.int(0),
                self.int(0)
            ),
        }
    }
    fn cell(&mut self) -> String {
        self.pick(&["s.c", "t.c", "shared"])
    }
    fn tree(&mut self, d: u64) -> String {
        match self.below(if d == 0 { 3 } else { 5 }) {
            0 | 1 => self.pick(&["s.t", "t.t"]),
            2 => "Tree.Leaf".into(),
            _ => format!("Tree.Node({}, {}, Tree.Leaf)", self.tree(0), self.int(0)),
        }
    }
    fn array(&mut self, d: u64) -> String {
        match self.below(if d == 0 { 2 } else { 4 }) {
            0 | 1 => self.pick(&["s.a", "t.a"]),
            2 => format!("{}.push({})", self.array(d - 1), self.int(0)),
            _ => format!("[{}, 1, {}]", self.int(0), self.int(0)),
        }
    }
    fn text(&mut self, d: u64) -> String {
        match self.below(if d == 0 { 3 } else { 4 }) {
            0 | 1 => self.pick(&["s.l", "t.l"]),
            2 => "\"é\"".into(),
            _ => format!("(\"q\" + ({}).to_string())", self.int(0)),
        }
    }
    fn option(&mut self) -> String {
        match self.below(4) {
            0 => "None".into(),
            1 => format!("Some({})", self.text(1)),
            _ => self.pick(&["s.o", "t.o"]),
        }
    }
    fn chain(&mut self) -> String {
        match self.below(3) {
            0 => format!("Chain {{ link: {}, rest: [s.z] }}", self.int(0)),
            _ => self.pick(&["s.z", "t.z"]),
        }
    }
    fn state(&mut self, d: u64) -> String {
        match self.below(if d == 0 { 2 } else { 9 }) {
            0 => "s".into(),
            1 => "t".into(),
            2 => format!(
                "St {{ m: {}, w: {}, c: {}, t: {}, a: {}, l: {}, o: {}, z: {}, n: {} }}",
                self.map(1),
                self.map(0),
                self.cell(),
                self.tree(1),
                self.array(1),
                self.text(1),
                self.option(),
                self.chain(),
                self.int(1)
            ),
            3 | 4 => format!("{}.turn({})", self.state(d - 1), self.int(0)),
            5 => format!("{}.fill({})", self.state(d - 1), self.int(0)),
            6 => format!(
                "f{}(n - 1, {}, {})",
                self.below(2),
                self.state(0),
                self.state(0)
            ),
            7 => format!("pair({}, {}).1", self.state(0), self.state(0)),
            _ => format!(
                "(if {} < {} {{ {} }} else {{ {} }})",
                self.int(0),
                self.int(0),
                self.state(d - 1),
                self.state(0)
            ),
        }
    }
    fn step(&mut self, d: u64) -> String {
        let to = self.pick(&["s", "t"]);
        match self.below(if d == 0 { 11 } else { 15 }) {
            0 | 1 => format!("{to} = {}", self.state(2)),
            2 => format!("{to}.m = {}", self.map(2)),
            3 => format!("{to}.w = {}", self.map(1)),
            4 => format!("{}.set({})", self.cell(), self.int(1)),
            5 => format!("{to}.t = {}", self.tree(1)),
            6 => format!("{to}.a[{}] = {}", self.below(3), self.int(1)),
            7 => format!("{to}.n = {}", self.int(2)),
            8 => format!("kept = kept.push({})", self.state(1)),
            9 => format!("{to}.o = {}", self.option()),
            10 => format!("{to}.z = {}", self.chain()),
            11 => format!(
                "if {} < {} {{ return {} }}",
                self.int(0),
                self.int(0),
                self.state(1)
            ),
            12 => format!("for i in 0..<2 {{\n    {}\n    }}", self.step(d - 1)),
            13 => format!("if {} % 5 == 0 {{ println({to}) }}", self.int(0)),
            _ => format!(
                "if {} < {} {{\n    {}\n    }} else {{\n    {}\n    }}",
                self.int(0),
                self.int(0),
                self.step(d - 1),
                self.step(d - 1)
            ),
        }
    }
}

const STATE: &str = "
enum Tree { Leaf, Node(Tree, Int, Tree) }
struct St { m: Map[Int, Int], w: Map[Int, Int], c: Cell[Int], t: Tree, a: Array[Int], l: String, o: Option[String], z: Chain, n: Int }
struct Chain { link: Int, rest: Array[Chain] }
fn sum(t: Tree) -> Int { match t { Leaf => 0, Node(l, v, r) => (sum(l) + v + sum(r)) % 101 } }
fn look(s: St, i: Int) -> Int effects { State } { s.m.len() * 7 + s.a[0] + s.c.get() + s.l.byte_len() + s.z.link + s.o.unwrap_or(\"none\").byte_len() + i }
fn pair(s: St, t: St) -> (Int, St, St) { if s.n < t.n { (0, s, t) } else { (1, t, s) } }
impl St {
  fn turn(self: Self, k: Int) -> Self effects { State } {
    let mut s = self
    s.m = s.m.insert(k % 5, s.n)
    s.c.set((s.c.get() + k) % 1009)
    if k % 3 == 0 { s.w = s.m; return s }
    s.n = (s.n + k) % 1009
    s
  }
  fn fill(self: Self, k: Int) -> Self {
    let mut s = self
    for i in 0..<3 { s.a[i] = (s.a[i] + k) % 1009 }
    s.l = if k % 2 == 0 { s.l } else { \"f\" + k.to_string() }
    s
  }
}
";

/// Maps, cells and trees beside arrays, strings and scalars, in loops, methods,
/// recursion, early returns, escapes, handlers and traps.
fn program(seed: u64) -> String {
    let mut g = Gen(u64::wrapping_mul(seed, 0x9e37_79b9_7f4a_7c15) | 1);
    let mut src = String::from(STATE);
    for f in 0..2 {
        let watch = if g.below(3) == 0 {
            "  defer { println((\"out\", s.m, s.c.get(), u.n)) }\n"
        } else {
            ""
        };
        let steps = [2, 1, 2, 1, 1].map(|d| format!("    {}\n", g.step(d)));
        let body = steps.concat();
        src += &format!(
            "fn f{f}(n: Int, u: St, v: St) -> St effects {{ Console, State }} {{\n  if n <= 0 {{ return u }}\n  let mut s = u\n  let mut t = v\n  let shared = v.c\n  let base = u.w\n  let mut kept: Array[St] = []\n{watch}  for i in 0..<4 {{\n{body}  }}\n  for k in kept {{ s.n = (s.n + k.a[0] + k.m.len()) % 1009 }}\n  let i = 1\n  {}\n}}\n",
            g.state(1),
        );
    }
    src += "fn main() effects { Console, State } {\n  let m: Map[Int, Int] = Map.new()\n  let m = m.insert(1, 2)\n  let c = Cell.new(3)\n  let s = St { m: m, w: m, c: c, t: Tree.Node(Tree.Leaf, 4, Tree.Leaf), a: [1, 2, 3], l: \"l\", o: None, z: Chain { link: 1, rest: [] }, n: 5 }\n  let t = St { m: m.insert(2, 1), w: m, c: Cell.new(1), t: s.t, a: s.a, l: \"r\", o: Some(\"o\"), z: s.z, n: 1 }\n  defer { println((\"main\", s.m, s.a, c.get(), t.m)) }\n  for n in 0..<3 {\n    println(f0(n, s, t))\n    println(f1(n, t, s).turn(n))\n  }\n}\n";
    src
}

fn random_programs(shard: u64) {
    let seeds = std::env::var("SHIKI_HANDLE_SEEDS").map_or(4, |n| n.parse().unwrap());
    let (mut trapped, mut saved) = (0, 0);
    for seed in (1..=seeds * 4).filter(|s| s % 4 == shard) {
        let run = super::states::agree(&program(seed));
        trapped += u64::from(run.code.is_some());
        assert!(run.counts.alloc_count <= run.boxed.alloc_count, "{seed}");
        saved += run.boxed.alloc_count - run.counts.alloc_count;
    }
    println!("{trapped} of {seeds} programs trap, {saved} boxes saved");
    assert!(trapped < seeds && saved > 20, "{trapped} {saved}");
}

#[test]
fn random_programs_0() {
    random_programs(0);
}

#[test]
fn random_programs_1() {
    random_programs(1);
}

#[test]
fn random_programs_2() {
    random_programs(2);
}

#[test]
fn random_programs_3() {
    random_programs(3);
}
