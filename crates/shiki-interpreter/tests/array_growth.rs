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
