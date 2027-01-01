//! The stack program of issue #1242, shared by the JIT and the AOT tests.
pub const STACKS: &str = r#"enum Or[T] { Good(T), Bad(String) }
struct Pair { vertex: Int, distance: Int }
struct Wide { a: Int, b: F64, c: Bool, d: Char, e: F32, f: Int }
struct Named { name: String, at: Int, tags: Array[Int] }
struct Work { stack: Array[Pair], done: Int }
enum Task { Visit(Int, String), Leave(Int), Stop }
enum Tree { Leaf(Int), Fork(Tree, Tree) }

fn pop[T](xs: Array[T]) -> Option[(T, Array[T])] {
  let n = xs.len()
  if n == 0 { None } else { Some((xs[n - 1], xs.view(0, n - 1).to_array())) }
}
fn unwrap[T](o: Option[T]) -> Or[T] {
  match o { Some(x) => Good(x), None => Bad("called unwrap on None") }
}
fn good[T](o: Or[T]) -> T { match o { Good(x) => x, Bad(why) => panic(why) } }

// Depth-first walks with every form of a consuming pop.
fn rows(n: Int) -> Int {
  let mut stack = [Pair { vertex: 0, distance: 0 }]
  let mut sum = 0
  while stack.len() > 0 {
    let (cur, rest) = good(unwrap(pop(stack)))
    stack = rest
    sum += cur.distance
    let v = cur.vertex
    if v * 2 + 1 < n { stack = stack.push(Pair { vertex: v * 2 + 1, distance: cur.distance + 1 }) }
    if v * 2 + 2 < n { stack = stack.push(Pair { vertex: v * 2 + 2, distance: cur.distance + 1 }) }
  }
  sum
}
fn tuples(n: Int) -> Int {
  let mut stack = [(0, true)]
  let mut sum = 0
  while let Some(((v, left), rest)) = pop(stack) {
    stack = rest
    if left { sum += v } else { sum -= v }
    if v * 2 + 1 < n { stack = stack.push((v * 2 + 1, true)) }
    if v * 2 + 2 < n { stack = stack.push((v * 2 + 2, false)) }
  }
  sum
}
fn ints(n: Int) -> Int {
  let mut stack = [0]
  let mut sum = 0
  while true {
    match pop(stack) {
      Some((v, rest)) => {
        stack = rest
        sum += v
        if v * 2 + 1 < n { stack = stack.push(v * 2 + 1) }
        if v * 2 + 2 < n { stack = stack.push(v * 2 + 2) }
      },
      None => break,
    }
  }
  sum
}
fn reals(n: Int) -> F64 {
  let mut xs: Array[F64] = []
  for i in 0..<n { xs = xs.push(0.5) }
  let mut sum = 0.0
  while let Some((x, rest)) = pop(xs) { xs = rest; sum += x }
  sum
}
fn flags(n: Int) -> Int {
  let mut xs: Array[Bool] = []
  for i in 0..<n { xs = xs.push(i % 3 == 0) }
  let mut sum = 0
  while let Some((x, rest)) = pop(xs) { xs = rest; if x { sum += 1 } }
  sum
}
fn texts(n: Int) -> Int {
  let mut xs: Array[String] = []
  for i in 0..<n { xs = xs.push("item {i}") }
  let mut sum = 0
  while let Some((x, rest)) = pop(xs) { xs = rest; sum += x.byte_len() }
  sum
}
fn nested(n: Int) -> Int {
  let mut xs: Array[Array[Int]] = []
  for i in 0..<n { xs = xs.push([i, 1]) }
  let mut sum = 0
  while let Some((x, rest)) = pop(xs) { xs = rest; sum += x[0] + x[1] }
  sum
}
fn named(n: Int) -> Int {
  let mut xs: Array[Named] = []
  for i in 0..<n { xs = xs.push(Named { name: "item {i}", at: i, tags: [i] }) }
  let mut sum = 0
  while let Some((x, rest)) = pop(xs) { xs = rest; sum += x.at + x.name.byte_len() + x.tags[0] }
  sum
}
fn tasks(n: Int) -> Int {
  let mut stack = [Visit(1, "root")]
  let mut sum = 0
  while let Some((t, rest)) = pop(stack) {
    stack = rest
    match t {
      Visit(v, s) => {
        sum += s.byte_len()
        stack = stack.push(Leave(v))
        if v * 2 <= n { stack = stack.push(Visit(v * 2, s + "l")) }
        if v * 2 + 1 <= n { stack = stack.push(Visit(v * 2 + 1, s)) }
      },
      Leave(v) => { sum += v },
      Stop => { sum = 0 - 1 },
    }
  }
  sum
}
fn grow(n: Int) -> Tree { if n == 0 { Leaf(1) } else { Fork(grow(n - 1), grow(n - 1)) } }
fn trees(n: Int) -> Int {
  let mut stack = [grow(n)]
  let mut sum = 0
  while let Some((t, rest)) = pop(stack) {
    stack = rest
    match t { Leaf(k) => { sum += k }, Fork(a, b) => { stack = stack.push(a).push(b) } }
  }
  sum
}

// Appending rows of scalars across every growth of the buffer.
fn append(n: Int) -> Int {
  let mut xs: Array[Pair] = []
  for i in 0..<n { xs = xs.push(Pair { vertex: i, distance: n - i }) }
  let mut sum = 0
  for i in 0..<xs.len() { if xs[i].vertex != i || xs[i].distance != n - i { panic("row {i}") } }
  xs.len()
}
fn wide(n: Int) -> Int {
  let mut xs: Array[Wide] = []
  for i in 0..<n { xs = xs.push(Wide { a: i, b: 1.5, c: i % 2 == 0, d: 'x', e: 2.5f32, f: 0 - i }) }
  let mut sum = 0
  while let Some((x, rest)) = pop(xs) {
    xs = rest
    if x.a + x.f != 0 || x.b != 1.5 || x.d != 'x' || x.e != 2.5f32 { panic("wide {x.a}") }
    if x.c { sum += x.a }
  }
  sum
}

// A snapshot keeps its elements, whichever way the other name changes.
fn snapshots() effects { Console } {
  let a = [Pair { vertex: 1, distance: 2 }, Pair { vertex: 3, distance: 4 }]
  let mut b = a
  let mut c = a
  while let Some((x, rest)) = pop(b) { b = rest; println(x) }
  c = c.push(Pair { vertex: 5, distance: 6 })
  println(a); println(b); println(c)
  let words = ["a" + "1", "b" + "2", "c" + "3"]
  let (last, rest) = good(unwrap(pop(words)))
  println(words); println(last); println(rest)
  let (x, more) = good(unwrap(pop(rest)))
  println(rest.push("z")); println(x); println(more)
  let deep = [[1], [2, 3]]
  let (inner, outer) = good(unwrap(pop(deep)))
  println(inner.push(9)); println(outer.push([7])); println(deep)
  let ks = [1, 2, 3]
  let (k, ls) = good(unwrap(pop(ks)))
  println(ls.push(k * 10)); println(ks)
  let ts = [(1, 'a'), (2, 'b')]
  let (t, us) = good(unwrap(pop(ts)))
  println(us.push((9, 'c'))); println(t); println(ts)
}
// The element has a second owner before, during or after the pop.
fn aliases() effects { Console } {
  let mut xs = ["p" + "q", "r" + "s"]
  let kept = xs[1]
  let (x, rest) = good(unwrap(pop(xs)))
  xs = rest.push(x).push(kept)
  println(xs); println(kept)
  let mut ys = [[1, 2], [3]]
  let inner = ys[1]
  while let Some((y, more)) = pop(ys) { ys = more; println(y.push(0)) }
  println(inner); println(ys)
}
fn short(xs: Array[Int]) -> Array[Int] { xs.view(0, xs.len() - 1).to_array() }
fn shorter(xs: Array[String], n: Int) -> Array[String] { xs.view(0, n).to_array() }
fn ranges() effects { Console } {
  let xs = [1, 2, 3, 4]
  println(short(xs)); println(short(short(xs))); println(xs)
  let ys = ["a" + "b", "c" + "d", "e" + "f"]
  println(shorter(ys, 1)); println(shorter(shorter(ys, 3), 0)); println(ys)
  println(xs.view(1, 4).to_array()); println(xs.view(1, 3).to_array().push(8))
}
fn step(w: Work) -> Work {
  match pop(w.stack) {
    Some((x, rest)) => {
      let stack = if x.vertex > 0 { rest.push(Pair { vertex: x.vertex - 1, distance: 0 }) } else { rest }
      Work { stack, done: w.done + 1 }
    },
    None => w,
  }
}
fn fields(n: Int) -> Int {
  let mut w = Work { stack: [Pair { vertex: n, distance: 0 }], done: 0 }
  while w.stack.len() > 0 { w = step(w) }
  w.done
}
// Large buffers shrink and grow again, and an empty one is filled again.
fn waves(n: Int) -> Int {
  let mut xs: Array[Pair] = []
  let mut ks: Array[Int] = []
  let mut ws: Array[String] = []
  let mut sum = 0
  for round in 1..<4 {
    for i in 0..<n * round {
      xs = xs.push(Pair { vertex: i, distance: round })
      ks = ks.push(i)
      ws = ws.push("w{i}")
    }
    let keep = if round == 2 { 0 } else { n / 7 }
    while xs.len() > keep {
      let (x, a) = good(unwrap(pop(xs)))
      let (k, b) = good(unwrap(pop(ks)))
      let (w, c) = good(unwrap(pop(ws)))
      xs = a; ks = b; ws = c
      sum += x.vertex + x.distance + k + w.byte_len()
    }
  }
  sum + xs.len() + ks.len() + ws.len()
}
fn empties() effects { Console } {
  let none: Array[Pair] = []
  let text: Array[String] = []
  match pop(none) { Some(_) => println("some"), None => println("none") }
  while let Some((x, rest)) = pop(text) { println(x) }
  let (x, rest) = good(unwrap(pop([Pair { vertex: 7, distance: 8 }])))
  println(x); println(rest); println(rest.push(x))
}
fn all(n: Int) effects { Console } {
  println(rows(n)); println(tuples(n)); println(ints(n)); println(reals(n)); println(flags(n))
  println(texts(n)); println(nested(n)); println(named(n)); println(tasks(n)); println(trees(6))
  println(append(n)); println(wide(n)); println(fields(n)); println(waves(n))
}
fn underflow(n: Int) effects { Console } {
  let mut xs: Array[String] = []
  for i in 0..<n { xs = xs.push("x{i}") }
  let mut rows = [Pair { vertex: 1, distance: 1 }]
  defer { println("left") }
  for i in 0..<n + 1 {
    let (x, rest) = good(unwrap(pop(xs)))
    xs = rest
    rows = rows.push(Pair { vertex: i, distance: i })
    println(x)
  }
}
"#;
