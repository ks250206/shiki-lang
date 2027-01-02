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

/// Framed joins of records with two owners, whose depth is checked behind the
/// loop only: on the edge itself nothing is constructed (#1263).
pub fn joined() -> Case {
    Case {
        name: "joined owners",
        program: format!(
            "{TYPES}
struct State {{ items: List, marks: Array[Int], n: Int }}
struct Outer {{ a: State, k: Int }}
fn turn(s: State, r: Int) -> State {{
  let mut marks = s.marks
  for i in 0..<marks.len() {{ marks[i] = marks[i] + r }}
  State {{ items: s.items, marks: marks, n: s.n + r }}
}}
fn work(s: State, other: State) -> Int effects {{ Console }} {{
  let mut t = s
  defer {{ println((\"left\", s.marks, other.n)) }}
  for r in 0..<4 {{
    t = if r % 2 == 0 {{ turn(t, r) }} else {{ State {{ items: t.items, marks: other.marks, n: t.n }} }}
  }}
  println(t.marks)
  let o = Outer {{ a: t, k: 1 }}
  o.a.n + o.k
}}
fn main() effects {{ Console }} {{
  let other = State {{ items: List.End, marks: [9], n: 5 }}
  for d in [99997, 99998] {{ println(work(State {{ items: list(d), marks: [1, 2], n: 0 }}, other)) }}
}}
"
        ),
        at: "Outer { a: t",
    }
}

/// A recursion with a Slot frame, which joins states of `arrays` arrays and
/// passes `plain` more next to them (#1263).
pub fn states(arrays: usize, plain: usize, rounds: usize) -> String {
    let each = |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<Vec<_>>();
    let fields = each(arrays, &|k| format!("a{k}: Array[Int]")).join(", ");
    let turned = each(arrays, &|k| format!("a{k}: t.a{}", (k + 1) % arrays)).join(", ");
    let fresh = each(arrays, &|k| format!("a{k}: [{k}, 1]")).join(", ");
    let params = each(plain, &|k| format!(", p{k}: Array[Int]")).concat();
    let args = each(plain, &|k| format!(", p{}", (k + 1) % plain)).concat();
    let given = each(plain, &|k| format!(", [{k}]")).concat();
    let read = each(plain, &|k| format!(" + p{k}[0]")).concat();
    format!(
        "struct State {{ {fields}, n: Int }}
fn down(s: State, n: Int{params}) -> State {{
  if n == 0 {{ return s }}
  let mut t = s
  for r in 0..<n % 3 {{ t = if r == 1 {{ s }} else {{ State {{ {turned}, n: t.n % 1009 + r{read} }} }} }}
  let r = down(t, n - 1{args})
  if r.n % 7 == 0 {{ r }} else {{ t }}
}}
fn main() effects {{ Console }} {{
  let s = State {{ {fresh}, n: 1 }}
  for n in [5, {rounds}] {{
    let r = down(s, n{given})
    println((r.a0, r.n))
  }}
}}
"
    )
}

/// A recursion that the effect of its cell keeps in a Slot frame without a
/// private boundary of its own. It calls `turn` across one, as far as its stack
/// has room (#1263). `limit` makes a call of `turn` fail.
pub fn caller(arrays: usize, rounds: usize, limit: usize) -> String {
    let each = |f: &dyn Fn(usize) -> String| (0..arrays).map(f).collect::<Vec<_>>().join(", ");
    let fields = each(&|k| format!("a{k}: Array[Int]"));
    let turned = each(&|k| {
        if k == 0 {
            "a0: xs".into()
        } else {
            format!("a{k}: s.a{}", (k + 1) % arrays)
        }
    });
    let fresh = each(&|k| format!("a{k}: [{k}, n]"));
    format!(
        "struct State {{ {fields}, n: Int }}
fn turn(s: State, k: Int, ys: Array[Int]) -> State {{
  let mut xs = s.a0
  for i in 0..<xs.len() {{ xs[i] = xs[i] + ys[i] % (k - {limit}) }}
  State {{ {turned}, n: s.n % 1009 + k }}
}}
fn down(c: Cell[Int], n: Int) -> Int effects {{ State }} {{
  if n == 0 {{ return c.get() }}
  let mut s = State {{ {fresh}, n: n }}
  let kept = s
  for r in 0..<n % 3 {{ s = turn(s, n - r, if r == 0 {{ s.a1 }} else {{ kept.a0 }}) }}
  c.set((c.get() + s.a0[1]) % 1009)
  let below = down(c, n - 1)
  (below + s.n + s.a1[0] + kept.a0[0]) % 1009
}}
fn main() effects {{ Console, State }} {{
  let c = Cell.new(0)
  for n in [5, {rounds}] {{ println(down(c, n)) }}
}}
"
    )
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

/// An option of a box, which is that box or null outside a Slot, is one level
/// deeper than the box. Nothing else here could notice the depth.
pub fn niche() -> Case {
    Case {
        name: "niche",
        program: format!(
            "{TYPES}
struct Tree {{ left: Option[Tree], right: Option[Tree], item: List }}
fn lift(t: List, k: Int) -> Option[List] {{ if k > 0 {{ Some(t) }} else {{ None }} }}
fn head(o: Option[List]) -> Int {{
  match o {{ Some(t) => match t {{ End => 0, More(v, rest) => v + head(lift(rest, v - 5)) }}, None => 9 }}
}}
fn grow(t: Tree, n: Int) -> Tree {{
  if n == 0 {{ t }} else {{ grow(Tree {{ left: None, right: Some(t), item: List.End }}, n - 1) }}
}}
fn main() effects {{ Console }} {{
  let leaf = Tree {{ left: None, right: None, item: list(9) }}
  let big = grow(leaf, 300)
  println(match big.right {{ Some(t) => match t.left {{ Some(_) => 1, None => 2 }}, None => 3 }})
  for d in [99_998, 99_999] {{
    let t = list(d)
    defer {{ println(\"end\") }}
    println(head(lift(t, 0 - d)))
    println(head(lift(t, d)))
  }}
}}
"
        ),
        at: "Some(t) } else",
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

/// A recursion that keeps `records` states of two arrays and a list across its
/// own call, and has no private boundary to give up for them (#1263). Each comes
/// out of a join of its own, or from a `callee` without a frame.
pub fn kept(records: usize, callee: bool, rounds: usize) -> String {
    let each = |f: &dyn Fn(usize) -> String| (0..records).map(f).collect::<String>();
    let made = each(&|k| {
        if callee {
            return format!("  let t{k} = make(l, n, {k})\n");
        }
        let odd = format!("State {{ tag: l, a: [n, {k}], b: [{k}, n] }}");
        let even = format!("State {{ tag: l, a: [{k}, n], b: [n, {k}] }}");
        let m = k + 2;
        format!("  let t{k} = if n % {m} == 1 {{ {odd} }} else {{ {even} }}\n")
    });
    let read = each(&|k| format!(" + t{k}.a[r % 2] + t{k}.b[r % 2]"));
    format!(
        "enum List {{ End, More(Int, List) }}
struct State {{ a: Array[Int], b: Array[Int], tag: List }}
fn make(l: List, n: Int, k: Int) -> State {{ State {{ tag: l, a: [n, k], b: [k, n] }} }}
fn down(n: Int, l: List) -> Int {{
  if n == 0 {{ return 0 }}
  for q in [1, 2] {{ if q > n + 1 {{ return q }} }}
{made}  let r = down(n - 1, l)
  (r{read}) % 1009
}}
fn main() effects {{ Console }} {{
  for n in [5, {rounds}] {{ println(down(n, List.End)) }}
}}
"
    )
}
