//! `xs = xs.push(v)` (and concat/extend) grows the variable's own storage.
//! The result must be exactly what the copying evaluation produced.
use shiki_interpreter::check;
use shiki_syntax::parse;

fn run(src: &str) -> Result<String, shiki_syntax::Diagnostic> {
    let program = parse(src).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn in_place_growth_keeps_value_semantics() {
    let out = run(r#"
struct Stack { items: Array[Int] }
impl Stack {
  fn push(self: Self, x: Int) -> Stack { Stack { items: self.items.push(x * 10) } }
}
fn main() effects { Console } {
  let a = [1, 2]
  let mut b = a
  b = b.push(3)
  b = b.concat([4, 5])
  println(a)
  println(b)
  let mut xs: Array[Int] = []
  for _ in 0..<5 { xs = xs.push(xs.len()) }
  println(xs)
  let mut ys = [1]
  ys = ys.push({ ys = [7, 7]; 2 })
  println(ys)
  let mut s = Stack { items: [] }
  s = s.push(4)
  println(s.items)
  let mut zs: Array[F64] = []
  zs = zs.push(1.5)
  zs = zs.concat([2.5, 3.5])
  println(zs == [1.5, 2.5, 3.5])
  let mut words: Array[String] = []
  words = words.push("a")
  words = words.extend(["b"])
  println(words)
  let mut nest: Array[Array[Int]] = []
  nest = nest.push([1])
  nest = nest.push([])
  println(nest)
  let snapshot = words
  words = words.push("c")
  println(snapshot.len() * 10 + words.len())
}
"#)
    .unwrap();
    assert_eq!(
        out,
        "[1, 2]\n[1, 2, 3, 4, 5]\n[0, 1, 2, 3, 4]\n[1, 2]\n[40]\ntrue\n[\"a\", \"b\"]\n[[1], []]\n23\n"
    );
}

#[test]
fn growing_one_item_at_a_time_is_linear() {
    // 200k pushes took minutes when every push copied the array.
    let start = std::time::Instant::now();
    let out = run(r#"
fn main() effects { Console } {
  let mut xs: Array[Int] = []
  let mut names: Array[String] = []
  for i in 0..<200000 {
    xs = xs.push(i)
    names = names.push("n")
  }
  println(xs.len() + names.len())
}
"#)
    .unwrap();
    assert_eq!(out, "400000\n");
    assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
}

#[test]
fn growth_still_enforces_the_value_depth_limit() {
    // Each round nests the array two levels deeper. Dropping the deep value
    // recurses, so run on a large stack as the CLI does (ADR 0117).
    let rounds = shiki_interpreter::VALUE_DEPTH_LIMIT / 2 + 1;
    let error = std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(move || {
            run(&r#"
enum Tree { Leaf, Node(Array[Tree]) }
fn main() effects { Console } {
  let mut items: Array[Tree] = [Leaf]
  for _ in 0..<ROUNDS {
    let node = Node(items)
    items = [Leaf]
    items = items.push(node)
  }
  println(items.len())
}
"#
            .replace("ROUNDS", &rounds.to_string()))
            .unwrap_err()
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(error.code, "SHK-R005");
}

#[test]
fn insert_and_string_append_update_the_variable_in_place() {
    // ADR 0127: `xs = xs.insert(i, v)` and `s += t` reuse the local's
    // storage when it is unique and copy once when it is shared.
    let out = run(r#"
fn main() effects { Console } {
  let mut xs = [1, 2]
  let kept = xs
  xs = xs.insert(2, 3)
  xs = xs.insert(0, 0)
  println(kept)
  println(xs)
  let mut s = "ab"
  let before = s
  s += "ç"
  s += s
  println(before)
  println(s)
  println(s.len())
  let mut n = 3
  n += 4
  println(n)
}
"#)
    .unwrap();
    assert_eq!(out, "[1, 2]\n[0, 1, 2, 3]\nab\nabçabç\n6\n7\n");
    let error = run(r#"
fn main() effects { Console } {
  let mut xs = [1, 2]
  xs = xs.insert(3, 9)
  println(xs)
}
"#)
    .unwrap_err();
    assert_eq!(error.code, "SHK-R007");
}

#[test]
fn inserting_at_the_end_and_appending_text_are_linear() {
    // 50k inserts took 0.69 s and 200k appends 2.1 s in a release build
    // when each step copied the whole value.
    let start = std::time::Instant::now();
    let out = run(r#"
fn main() effects { Console } {
  let mut xs: Array[Int] = []
  let mut s = ""
  for i in 0..<100000 {
    xs = xs.insert(xs.len(), i)
    s += "x"
  }
  println(xs.len() + s.len())
}
"#)
    .unwrap();
    assert_eq!(out, "200000\n");
    assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
}

/// An array spread runs as `a.concat(b).concat(c)` (ADR 0359). The operands
/// are evaluated from left to right before the one result is made.
#[test]
fn concat_chains_keep_their_order_and_meaning() {
    let out = run(r#"
struct Log { text: String }
impl Log {
  fn concat(self: Self, other: Log) -> Log effects { Console } {
    println(self.text + "+" + other.text)
    Log { text: self.text + other.text }
  }
}
fn say(s: String, xs: Array[Int]) -> Array[Int] effects { Console } { println(s)
  xs }
fn main() effects { Console } {
  println(say("a", [1]).concat(say("b", [2, 3])).concat(say("c", [])).concat(say("d", [4])))
  let xs = [1, 2]
  println(xs.concat(xs).concat(xs))
  let mut ys = [1]
  println(ys.concat({ ys = [7, 7]
    [2] }).concat(ys))
  for _ in 0..<3 { ys = ys.concat(ys).concat([9]) }
  println(ys.len())
  println(Log { text: "x" }.concat(Log { text: "y" }).concat(Log { text: "z" }).text)
  println(["a"].concat(["b"]).concat(["c"]))
  println([Some(1)].concat([None]).concat([Some(2)]))
  println([0.5].concat([1.25]).concat([0.1]))
}
"#)
    .unwrap();
    assert_eq!(
        out,
        "a\nb\nc\nd\n[1, 2, 3, 4]\n[1, 2, 1, 2, 1, 2]\n[1, 2, 7, 7]\n23\nx+y\nxy+z\nxyz\n[\"a\", \"b\", \"c\"]\n[Some(1), None, Some(2)]\n[0.5, 1.25, 0.1]\n"
    );
}

/// A trait can give another type its own `concat` (ADR 0174). The checker
/// rewrites that call, so it is not part of the chain that follows it.
#[test]
fn a_trait_concat_begins_a_chain() {
    let pair = r#"
trait Pair {
  fn concat(self: Self, other: Int) -> Array[Int]
}
impl Pair for Int {
  fn concat(self: Self, other: Int) -> Array[Int] {
    [self, other]
  }
}
"#;
    for (body, expected) in [
        ("println(x.concat(2).concat([3]))", "[1, 2, 3]\n"),
        (
            "println(x.concat(2).concat([3]).concat(x.concat(4)).concat([5]))",
            "[1, 2, 3, 1, 4, 5]\n",
        ),
        (
            "println([0].concat(x.concat(2)).concat(x.concat(3).concat([4])))",
            "[0, 1, 2, 1, 3, 4]\n",
        ),
        ("println(join(x))", "[1, 2, 3, 4]\n"),
    ] {
        let out = run(&format!(
            "{pair}fn join[T: Pair](x: T) -> Array[Int] {{ x.concat(2).concat([3]).concat([4]) }}\nfn main() effects {{ Console }} {{\n  let x = 1\n  {body}\n}}\n"
        ))
        .unwrap();
        assert_eq!(out, expected, "{body}");
    }
}

#[test]
fn a_chain_of_pushes_equals_one_push_at_a_time() {
    let out = run(r#"
fn next(items: Array[Int]) -> Int effects { Console } {
  println(items.len())
  items.len()
}
fn main() effects { Console } {
  let a = [1, 2]
  let mut xs = a
  for i in 0..<2 { xs = xs.push(i).push(i + 10).push(i + 20) }
  println((a, xs))
  let mut ys: Array[Int] = []
  for _ in 0..<3 { ys = ys.push(ys.len()).push(ys.len()) }
  println(ys)
  for _ in 0..<2 { ys = ys.push(next(ys)).push(next(ys.push(0))) }
  println(ys)
  let mut zs = [1]
  zs = zs.push({ zs = [7, 7]; 2 }).push(zs.len())
  println(zs)
}
"#)
    .unwrap();
    assert_eq!(
        out,
        "([1, 2], [1, 2, 0, 10, 20, 1, 11, 21])\n[0, 0, 2, 2, 4, 4]\n\
         6\n7\n8\n9\n[0, 0, 2, 2, 4, 4, 6, 7, 8, 9]\n[1, 2, 2]\n"
    );
}

#[test]
fn chained_pushes_are_linear() {
    // The evaluator copied the array for every self-referencing chain: 200k
    // of them took minutes (#689).
    let start = std::time::Instant::now();
    let out = run(r#"
fn main() effects { Console } {
  let mut xs: Array[Int] = []
  for i in 0..<200000 { xs = xs.push(xs.len()).push(xs.len() + i) }
  println(xs.len())
}
"#)
    .unwrap();
    assert_eq!(out, "400000\n");
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

#[test]
fn a_chain_enforces_the_value_depth_limit_before_later_items() {
    // The deepest value fits a variable but no array: its own push fails,
    // before the next item divides by zero. An empty array takes the first
    // item alone; one that has items grows in place.
    for start in ["[]", "[Leaf, Node([Leaf])]"] {
        let src = r#"
enum Tree { Leaf, Node(Array[Tree]) }
fn main() effects { Console } {
  let mut deep = Node([])
  for _ in 0..<ROUNDS { deep = Node([deep]) }
  println("built")
  let mut xs: Array[Tree] = START
  for i in 0..<1 { xs = xs.push(deep).push([Leaf][1 / i]) }
  println(xs.len())
}
"#
        .replace("START", start)
        .replace(
            "ROUNDS",
            &(shiki_interpreter::VALUE_DEPTH_LIMIT / 2 - 1).to_string(),
        );
        let (out, code) = std::thread::Builder::new()
            .stack_size(1 << 30)
            .spawn(move || {
                let program = parse(&src).unwrap();
                let mut out = vec![];
                let error = check(&program).unwrap().run(&mut out).unwrap_err();
                (String::from_utf8(out).unwrap(), error.code.to_string())
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(
            (out.as_str(), code.as_str()),
            ("built\n", "SHK-R005"),
            "{start}"
        );
    }
}
