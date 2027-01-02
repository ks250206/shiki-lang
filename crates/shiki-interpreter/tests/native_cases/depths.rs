//! Programs at the limits of a record without a box (#1254): the value depth
//! which its constructor has to check, and the native stack of a recursion that
//! passes its fields. The JIT tests and the object tests of the CLI share them.

/// `Map[` makes the loader of [`super::cells`] link the containers.
const TYPES: &str = "
enum List { End, More(Int, List) }
enum Link { Stop, Next(Chain) }
struct Chain { link: Int, rest: Link }
struct Row { rest_of_row: List, mark: Int }
fn list(n: Int) -> List {
  let mut t = List.End
  for i in 0..<n { t = List.More(i % 7, t) }
  t
}
fn chain(n: Int) -> Chain {
  let mut c = Chain { link: 0, rest: Link.Stop }
  for i in 0..<n { c = Chain { link: i % 7, rest: Link.Next(c) } }
  c
}
fn index(t: List) -> Map[Int, List] {
  let m: Map[Int, List] = Map.new()
  m.insert(1, t)
}
";

pub struct Case {
    pub name: &'static str,
    pub program: String,
    /// The program completes what it does with the first depth, and the
    /// constructor at this text stops it for the second one.
    pub at: &'static str,
}

impl Case {
    /// The line and the column of the constructor.
    pub fn position(&self) -> (usize, usize) {
        let at = self.program.find(self.at).unwrap();
        assert!(!self.program[at + 1..].contains(self.at), "{}", self.name);
        position(&self.program, at)
    }
}

pub fn position(src: &str, at: usize) -> (usize, usize) {
    let before = &src[..at];
    let line = before.rfind('\n').map_or(0, |n| n + 1);
    (before.matches('\n').count() + 1, before.len() - line + 1)
}

/// One deep value of every kind in the field of a record that crosses calls.
/// `chain` adds two levels per round.
pub fn fields() -> Vec<Case> {
    let kinds = [
        ("enum", "List", "list(d)", 99_998),
        ("array", "Array[List]", "[list(d)]", 99_997),
        ("map", "Map[Int, List]", "index(list(d))", 99_997),
        ("option", "Option[List]", "Some(list(d))", 99_997),
        (
            "text option",
            "Option[Array[List]]",
            "Some([list(d)])",
            99_996,
        ),
        (
            "result",
            "Result[Array[List], String]",
            "Ok([list(d)])",
            99_996,
        ),
        ("record", "Chain", "chain(d)", 49_998),
        ("tuple", "(Int, List)", "(1, list(d))", 99_997),
        ("closure", "fn(Int) -> Int", "keep(list(d))", 99_997),
    ];
    let case = |(name, ty, value, depth): (&'static str, &str, &str, usize)| Case {
        name,
        program: format!(
            "{TYPES}
struct State {{ items: {ty}, n: Int, text: String }}
fn keep(t: List) -> fn(Int) -> Int {{
  fn(k: Int) {{ match t {{ End => k, More(v, _) => v + k }} }}
}}
fn wrap(v: {ty}, k: Int) -> State {{
  State {{ items: v, n: k, text: \"t\" + k.to_string() }}
}}
fn next(s: State, k: Int) -> State {{ State {{ items: s.items, n: s.n + k, text: s.text }} }}
fn total(s: State, k: Int) -> Int {{
  if k == 0 {{ return s.n + s.text.byte_len() }}
  total(next(s, k), k - 1) + 1
}}
fn work(v: {ty}, d: Int) -> Int effects {{ Console }} {{
  defer {{ println(\"left\") }}
  let s = wrap(v, 3)
  println(\"made\")
  total(s, 4)
}}
fn main() effects {{ Console }} {{
  for d in [{depth}, {}] {{ println(work({value}, d)) }}
}}
",
            depth + 1
        ),
        at: "State { items: v",
    };
    kinds.map(case).into()
}

/// Two records without a box around a list, for lists of these lengths.
pub fn nested([shallow, deep]: [usize; 2], at: &'static str) -> Case {
    Case {
        name: "nested",
        program: format!(
            "{TYPES}
struct Inner {{ items: List, k: Int }}
struct Outer {{ a: Inner, n: Int, names: Array[String] }}
fn inner(t: List, k: Int) -> Inner {{ Inner {{ items: t, k: k }} }}
fn outer(i: Inner, n: Int) -> Outer effects {{ Console }} {{
  let names = [\"n\" + n.to_string()]
  defer {{ println((\"outer\", names, i.k)) }}
  Outer {{ a: i, n: n, names: names }}
}}
fn sum(o: Outer, k: Int) -> Int {{
  if k == 0 {{ o.n + o.a.k }} else {{ sum(Outer {{ a: o.a, n: o.n + k, names: o.names }}, k - 1) }}
}}
fn work(d: Int) -> Int effects {{ Console }} {{
  let t = list(d)
  defer {{ println(match t {{ End => 0, More(v, _) => v }}) }}
  let i = inner(t, d % 5)
  println(\"inner\")
  let o = outer(i, 2)
  println(\"made\")
  sum(o, 3)
}}
fn main() effects {{ Console }} {{
  for d in [{shallow}, {deep}] {{ println(work(d)) }}
}}
"
        ),
        at,
    }
}

/// A field of every kind whose depth can take more than its owner, in a record
/// that its callee only wraps once more. No other operation reads the kind of
/// the option, so the call has to pass it for the sake of the constructor:
/// straight to it, or over a join and another call.
pub fn carried() -> Vec<Case> {
    let kinds = [
        ("option", "Option[List]", "Some(list(d))", 99_996),
        ("result", "Result[List, Int]", "Ok(list(d))", 99_996),
        ("error", "Result[Int, List]", "Err(list(d))", 99_996),
        (
            "text result",
            "Result[Array[List], String]",
            "Ok([list(d)])",
            99_995,
        ),
        (
            "record",
            "Whole",
            "Whole { tree: list(d), unit: () }",
            99_996,
        ),
    ];
    let case = |(name, ty, value, depth): (&'static str, &str, &str, usize), call: &str| Case {
        name,
        program: format!(
            "{TYPES}
struct Whole {{ tree: List, unit: Unit }}
struct Inner {{ items: {ty}, k: Int }}
struct Outer {{ a: Inner, n: Int }}
fn outer(i: Inner, n: Int) -> Int {{
  if n > 2 {{ return outer(i, n - 1) + 1 }}
  let o = Outer {{ a: i, n: n }}
  o.n + o.a.k
}}
fn joined(i: Inner, n: Int) -> Int {{
  let mut j = i
  for r in 0..<n {{ if r % 2 == 1 {{ j = Inner {{ items: j.items, k: j.k + r }} }} }}
  outer(j, n) - 1
}}
fn main() effects {{ Console }} {{
  for d in [{depth}, {}] {{
    let i = Inner {{ items: {value}, k: d % 5 }}
    println({call}(i, 3))
  }}
}}
",
            depth + 1
        ),
        at: "Outer { a: i",
    };
    let calls = ["outer", "joined"];
    let all = kinds.into_iter();
    all.flat_map(|kind| calls.map(|call| case(kind, call)))
        .collect()
}

/// An array with the greatest depth shows an element of one level less. Only
/// the element counts for the record around it, and not the array behind it.
pub fn row() -> Case {
    Case {
        name: "row",
        program: format!(
            "{TYPES}
struct Inner {{ items: Row, k: Int }}
struct Outer {{ a: Inner, n: Int }}
fn pick(rows: Array[Row], i: Int) -> Inner {{ Inner {{ items: rows[i], k: i }} }}
fn outer(i: Inner, n: Int) -> Outer {{ Outer {{ a: i, n: n }} }}
fn work(d: Int) -> Int effects {{ Console }} {{
  let rows = [Row {{ rest_of_row: List.End, mark: 1 }}, Row {{ rest_of_row: list(d), mark: 2 }}]
  defer {{ println(rows.len()) }}
  let i = pick(rows, 1)
  println(i.k)
  let o = outer(i, i.items.mark)
  println(\"made\")
  o.n + o.a.k + o.a.items.mark
}}
fn main() effects {{ Console }} {{
  for d in [99996, 99997] {{ println(work(d)) }}
}}
"
        ),
        at: "Outer { a: i",
    }
}

/// The constructor is the last thing that could notice: nobody reads the field.
pub fn unread() -> Case {
    Case {
        name: "unread",
        program: format!(
            "{TYPES}
struct State {{ items: List, n: Int }}
fn main() effects {{ Console }} {{
  let m: Map[Int, Int] = Map.new()
  for d in [99998, 99999] {{
    let mut t = list(d)
    defer {{ println(\"end\") }}
    let s = State {{ items: t, n: 3 }}
    let u = turn(s, m.len())
    println(u.n)
  }}
}}
fn turn(s: State, k: Int) -> State {{
  if k > 2 {{ turn(turn(s, k - 1), k - 2) }} else {{ State {{ items: s.items, n: s.n + k }} }}
}}
"
        ),
        at: "State { items: t, n: 3 }",
    }
}

/// A recursion with a Slot frame for its loop, which forwards options of
/// five words each beside an unboxed record.
pub fn wide(options: usize, rounds: usize) -> String {
    let each = |f: &dyn Fn(usize) -> String| (0..options).map(f).collect::<Vec<_>>().join(", ");
    let params = each(&|i| format!("o{i}: Option[String]"));
    let args = each(&|i| format!("o{i}"));
    let given = each(&|i| {
        if i % 3 == 0 {
            "None".into()
        } else {
            format!("Some(\"s{i}\" + \"\")")
        }
    });
    let read = each(&|i| format!("text(o{i})"));
    format!(
        "struct State {{ a: Int, b: Int }}
fn down(s: State, n: Int, {params}) -> State {{
  if n == 0 {{ return s }}
  let mut t = s
  for x in [1, 2] {{ t = State {{ a: t.b % 1009 + x, b: t.a }} }}
  let r = down(t, n - 1, {args})
  State {{ a: r.a + 1, b: r.b % 1009 + n % 2 }}
}}
fn text(o: Option[String]) -> String {{ match o {{ Some(s) => s, None => \"-\" }} }}
fn show({params}) effects {{ Console }} {{ println([{read}]) }}
fn main() effects {{ Console }} {{
  let s = State {{ a: 1, b: 2 }}
  for n in [5, {rounds}] {{
    let r = down(s, n, {given})
    println((r.a, r.b))
  }}
  show({given})
}}
"
    )
}

/// A recursion that returns the record to itself, which puts it into the next
/// one (#1262). Only the outermost caller reads it without a box, and one of
/// the inner constructors stops.
pub fn returned() -> Case {
    Case {
        name: "returned",
        program: format!(
            "{TYPES}
struct Node {{ left: Option[Node], end: List, item: Int }}
fn node(t: List, n: Int) -> Node effects {{ Console }} {{
  defer {{ if n == 4 {{ println(\"left\") }} }}
  if n == 0 {{ return Node {{ left: None, end: t, item: 1 }} }}
  let l = node(t, n - 1)
  Node {{ left: Some(l), end: List.End, item: n }}
}}
fn sum(t: Node) -> Int {{
  let mut k = t.item
  if let Some(l) = t.left {{ k += sum(l) }}
  k
}}
fn main() effects {{ Console }} {{
  for d in [99990, 99991] {{
    let t = node(list(d), 4)
    println(t.item + sum(t))
  }}
}}
"
        ),
        at: "Node { left: Some(l)",
    }
}
