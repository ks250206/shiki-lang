//! Standard traits and `@derive` (ADR 0104): derived and hand-written
//! implementations, operator and conversion traits, static members,
//! iteration, diagnostics, formatting and standard-library implementations.
use shiki_interpreter::check;
use shiki_syntax::{Diagnostic, Fallible, format_source, load};
use std::io::ErrorKind;

fn run(text: &str) -> Fallible<String> {
    let program = load(text, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

fn output(text: &str) -> String {
    run(text).unwrap_or_else(|d| panic!("{text}\n{d:?}"))
}

fn error(text: &str) -> Diagnostic {
    match run(text) {
        Ok(out) => panic!("expected an error, got output {out:?} for\n{text}"),
        Err(d) => d,
    }
}

fn reject(text: &str, code: &str, message: &str) {
    let d = error(text);
    assert_eq!(d.code, code, "{text}\n{d:?}");
    assert!(d.message.contains(message), "{text}\n{d:?}");
}

#[test]
fn derived_eq_hash_ord_default_and_display() {
    let program = r#"
@derive(Eq, Hash, Ord, Default, Display)
struct Pair[T] { a: T, b: T }

@derive(Eq, Hash, Ord, Display)
enum Suit { Clubs, Diamonds(Int), Hearts }

fn main() effects { Console } {
  let p: Pair[Int] = Pair.default()
  println(p)
  println(p < Pair { a: 0, b: 1 })
  println(Pair { a: 2, b: 0 } > Pair { a: 1, b: 9 })
  println(Pair { a: "x", b: "y" } == Pair { a: "x", b: "y" })
  println(Pair { a: 1, b: 2 }.hash() == Pair { a: 1, b: 2 }.hash())
  println(Pair { a: 1, b: 2 }.hash() != Pair { a: 2, b: 1 }.hash())
  println(Pair { a: 1, b: 2 }.cmp(Pair { a: 1, b: 3 }))
  println(Suit.Clubs < Suit.Diamonds(0))
  println(Suit.Diamonds(5) < Suit.Diamonds(7))
  println(Suit.Hearts.max(Suit.Clubs))
  println(Pair { a: 5, b: 1 }.clamp(Pair { a: 1, b: 1 }, Pair { a: 3, b: 3 }))
  println(Suit.Diamonds(2).to_string())
}
"#;
    assert_eq!(
        output(program),
        "Pair { a: 0, b: 0 }\ntrue\ntrue\ntrue\ntrue\ntrue\n-1\ntrue\ntrue\nHearts\n\
         Pair { a: 3, b: 3 }\nDiamonds(2)\n"
    );
}

#[test]
fn user_ord_drives_sorting_selection_and_heaps() {
    let program = r#"
@derive(Eq)
struct Job { cost: Int, name: String }

impl Ord for Job {
  fn cmp(self: Job, other: Job) -> Int { other.cost.cmp(self.cost) }
}

fn biggest[T: Ord](xs: Array[T]) -> Option[T] { xs.iter().max() }

fn main() effects { Console } {
  let jobs = [Job { cost: 4, name: "x" }, Job { cost: 2, name: "y" }, Job { cost: 9, name: "z" }]
  println(jobs.sorted().iter().map(fn(j: Job) { j.name }).collect())
  println(jobs.iter().min().map(fn(j: Job) { j.name }))
  println(biggest(jobs).map(fn(j: Job) { j.name }))
  println(jobs.top_k(2).iter().map(fn(j: Job) { j.name }).collect())
  let heap = BinaryHeap.max().push(jobs[0]).push(jobs[1]).push(jobs[2])
  println(heap.peek().map(fn(j: Job) { j.name }))
  println(biggest([3, 8, 1]))
}
"#;
    assert_eq!(
        output(program),
        "[z, x, y]\nSome(z)\nSome(y)\n[y, x]\nSome(y)\nSome(8)\n"
    );
}

#[test]
fn hashable_user_types_are_map_keys_and_set_elements() {
    let program = r#"
@derive(Eq, Hash)
struct Rgb { r: Int, g: Int, b: Int }

@derive(Eq, Hash)
enum Shape { Dot, Box(Int, Int) }

fn main() effects { Console } {
  let names = Map.new().insert(Rgb { r: 255, g: 0, b: 0 }, "red").insert(Rgb { r: 0, g: 0, b: 255 }, "blue")
  println(names.get(Rgb { r: 255, g: 0, b: 0 }))
  println(names.contains_key(Rgb { r: 1, g: 1, b: 1 }))
  println(names.insert(Rgb { r: 255, g: 0, b: 0 }, "crimson").len())
  println(names.remove(Rgb { r: 0, g: 0, b: 255 }).len())
  let shapes = Set.new().insert(Shape.Box(1, 2)).insert(Shape.Dot).insert(Shape.Box(1, 2))
  println(shapes.len())
  println(shapes.contains(Shape.Dot))
  println(shapes)
}
"#;
    assert_eq!(
        output(program),
        "Some(red)\nfalse\n2\n1\n2\ntrue\nSet{Box(1, 2), Dot}\n"
    );
}

#[test]
fn display_default_and_parse_work_through_bounds() {
    let program = r#"
struct Meters { value: Int }

impl Display for Meters {
  fn to_string(self: Meters) -> String { self.value.to_string() + "m" }
}

@derive(Eq, Display)
struct Rgb { r: Int, g: Int, b: Int }

impl Parse for Rgb {
  type Error = String
  fn parse(text: String) -> Result[Rgb, String] {
    let parts = text.split(",")
    if parts.len() != 3 {
      return Err("expected r,g,b")
    }
    Ok(Rgb { r: parts[0].parse[Int]()?, g: parts[1].parse[Int]()?, b: parts[2].parse[Int]()? })
  }
}

@derive(Default, Display)
struct Settings { retries: Int, name: String, verbose: Bool, tags: Array[String] }

fn show[T: Display](x: T) -> String { "[" + x.to_string() + "]" }
fn fresh[T: Default]() -> T { T.default() }
fn read[T: Parse](text: String) -> Result[T, T.Error] { text.parse[T]() }

fn main() effects { Console } {
  let m = Meters { value: 5 }
  println(m)
  println(show(m))
  println(show(42))
  println(format("{} and {}", m, Rgb { r: 1, g: 2, b: 3 }))
  println(m.to_string() + "!")
  println("1,2,3".parse[Rgb]())
  println(Rgb.parse("1,2"))
  let r: Result[Rgb, String] = read("7,8,9")
  println(r)
  let n: Result[Int, String] = read("12")
  println(n)
  let s: Settings = fresh()
  println(s)
  println(Int.default())
  println("x".parse[Int]())
  println("2.5".parse[F64]())
  println("true".parse[Bool]())
  println("300".parse[U8]())
  println("200".parse[U8]())
}
"#;
    assert_eq!(
        output(program),
        "5m\n[5m]\n[42]\n5m and Rgb { b: 3, g: 2, r: 1 }\n5m!\nOk(Rgb { b: 3, g: 2, r: 1 })\n\
         Err(expected r,g,b)\nOk(Rgb { b: 9, g: 8, r: 7 })\nOk(12)\n\
         Settings { name: , retries: 0, tags: [], verbose: false }\n0\n\
         Err(cannot parse 'x' as Int)\nOk(2.5)\nOk(true)\nErr(cannot parse '300' as U8)\nOk(200)\n"
    );
}

#[test]
fn conversions_use_from_and_try_from() {
    let program = r#"
struct Meters { value: Int }

impl From[Int] for Meters {
  fn from(value: Int) -> Meters { Meters { value: value } }
}

struct Percent { value: Int }

impl TryFrom[Int] for Percent {
  type Error = String
  fn try_from(value: Int) -> Result[Percent, String] {
    if value < 0 || value > 100 { Err("out of range") } else { Ok(Percent { value: value }) }
  }
}

fn main() effects { Console } {
  let m: Meters = 5.into()
  println(m.value)
  println(Meters.from(7).value)
  println(Percent.try_from(50).map(fn(p: Percent) { p.value }))
  println(Percent.try_from(500).is_err())
  let p: Result[Percent, String] = 120.try_into()
  println(p.err())
  println(U8.try_from(255))
  println(U8.try_from(300).is_err())
  println(I8.try_from(-129))
  let small: U16 = 9.to_u16().unwrap()
  let wide: Int = small.into()
  println(wide)
  let c: String = 'x'.into()
  println(c)
}
"#;
    assert_eq!(
        output(program),
        "5\n7\nOk(50)\ntrue\nSome(out of range)\nOk(255)\ntrue\n\
         Err(-129 is out of range for I8)\n9\nx\n"
    );
}

#[test]
fn operator_traits_with_outputs_and_right_hand_sides() {
    let program = r#"
@derive(Eq, Display)
struct Vec2 { x: F64, y: F64 }

impl Add for Vec2 {
  type Output = Vec2
  fn add(self: Vec2, o: Vec2) -> Vec2 { Vec2 { x: self.x + o.x, y: self.y + o.y } }
}

impl Sub for Vec2 {
  type Output = Vec2
  fn sub(self: Vec2, o: Vec2) -> Vec2 { Vec2 { x: self.x - o.x, y: self.y - o.y } }
}

impl Mul[F64] for Vec2 {
  type Output = Vec2
  fn mul(self: Vec2, k: F64) -> Vec2 { Vec2 { x: self.x * k, y: self.y * k } }
}

impl Mul[Vec2] for F64 {
  type Output = Vec2
  fn mul(self: F64, v: Vec2) -> Vec2 { v * self }
}

impl Div[F64] for Vec2 {
  type Output = Vec2
  fn div(self: Vec2, k: F64) -> Vec2 { Vec2 { x: self.x / k, y: self.y / k } }
}

impl Neg for Vec2 {
  type Output = Vec2
  fn neg(self: Vec2) -> Vec2 { Vec2 { x: -self.x, y: -self.y } }
}

struct Clock { minutes: Int }

impl Rem[Int] for Clock {
  type Output = Int
  fn rem(self: Clock, m: Int) -> Int { self.minutes % m }
}

struct Grid { cells: Array[Int], width: Int }

impl Index[(Int, Int)] for Grid {
  type Output = Int
  fn index(self: Grid, at: (Int, Int)) -> Int { self.cells[at.0 * self.width + at.1] }
}

fn sum2[T: Add](a: T, b: T) -> T.Output { a + b }

fn main() effects { Console } {
  let v = Vec2 { x: 1.0, y: 2.0 }
  println(v + Vec2 { x: 0.5, y: 0.5 })
  println(v - v)
  println(v * 2.0)
  println(3.0 * v)
  println(v / 4.0)
  println(-v)
  println(Clock { minutes: 135 } % 60)
  println(Grid { cells: [1, 2, 3, 4, 5, 6], width: 3 }[(1, 2)])
  println(sum2(v, v))
  println(sum2(1, 2))
  println(sum2(1.5, 2.25))
  println(sum2("a", "b"))
  println(2.0 * 3.0)
  println(7 % 4)
}
"#;
    assert_eq!(
        output(program),
        "Vec2 { x: 1.5, y: 2.5 }\nVec2 { x: 0, y: 0 }\nVec2 { x: 2, y: 4 }\nVec2 { x: 3, y: 6 }\n\
         Vec2 { x: 0.25, y: 0.5 }\nVec2 { x: -1, y: -2 }\n15\n6\nVec2 { x: 2, y: 4 }\n3\n3.75\nab\n6\n3\n"
    );
}

#[test]
fn custom_iterators_drive_for_loops_and_adapters() {
    let program = r#"
struct Countdown { n: Int }

impl Iterator for Countdown {
  type Item = Int
  fn next(self: Countdown) -> Option[(Int, Countdown)] {
    if self.n == 0 { None } else { Some((self.n, Countdown { n: self.n - 1 })) }
  }
}

struct Bag { items: Array[String] }

impl IntoIterator for Bag {
  type Item = String
  fn into_iter(self: Bag) -> Iterator[String] { self.items.iter() }
}

fn first[T: Iterator](it: T) -> Option[T.Item] {
  match it.next() {
    Some(pair) => Some(pair.0),
    None => None,
  }
}

fn main() effects { Console } {
  let c = Countdown { n: 3 }
  for x in c { print(x) }
  println("")
  println(Countdown { n: 4 }.map(fn(x: Int) { x * 10 }).collect())
  println(Countdown { n: 5 }.filter(fn(x: Int) { x % 2 == 1 }).sum())
  let bag = Bag { items: ["x", "y"] }
  for item in bag { print(item) }
  println("")
  println(first(Countdown { n: 9 }))
}
"#;
    assert_eq!(output(program), "321\n[40, 30, 20, 10]\n9\nxy\nSome(9)\n");
}

#[test]
fn error_and_trait_default_methods() {
    let program = r#"
struct NotFound { key: String }

impl Error for NotFound {
  fn message(self: NotFound) -> String { "missing " + self.key }
}

struct Wrapped { inner: NotFound }

impl Error for Wrapped {
  fn message(self: Wrapped) -> String { "lookup failed" }
  fn source(self: Wrapped) -> Option[String] { Some(self.inner.message()) }
}

trait Describe {
  fn name(self: Self) -> String
  fn describe(self: Self) -> String { "<" + self.name() + ">" }
}

struct Cat {}

impl Describe for Cat {
  fn name(self: Cat) -> String { "cat" }
}

struct Dog {}

impl Describe for Dog {
  fn name(self: Dog) -> String { "dog" }
  fn describe(self: Dog) -> String { "a dog" }
}

fn main() effects { Console } {
  let e = NotFound { key: "k" }
  println(e.message())
  println(e.source())
  println(Wrapped { inner: e }.source())
  println(Cat {}.describe())
  println(Dog {}.describe())
}
"#;
    assert_eq!(
        output(program),
        "missing k\nNone\nSome(missing k)\n<cat>\na dog\n"
    );
}

#[test]
fn derive_diagnostics_are_specific() {
    reject(
        "@derive(Eq, Ord)\nstruct P { x: F64 }\nfn main() {}\n",
        "SHK-T007",
        "comparing with F64.total_cmp",
    );
    reject(
        "@derive(Eq, Hash)\nstruct P { x: F64 }\nfn main() {}\n",
        "SHK-T007",
        "F64 has no hash consistent with ==",
    );
    reject(
        "@derive(Ord)\nstruct P { x: Int }\nfn main() {}\n",
        "SHK-T007",
        "Ord requires Eq; add @derive(Eq) to P",
    );
    reject(
        "@derive(Clone)\nstruct P { x: Int }\nfn main() {}\n",
        "SHK-T007",
        "cannot derive 'Clone'",
    );
    reject(
        "struct Q { y: Int }\n@derive(Default)\nstruct P { q: Q }\nfn main() {}\n",
        "SHK-T007",
        "Q does not implement Default",
    );
    reject(
        "@derive(Eq, Hash)\nstruct P[T] { x: T }\nfn main() { let m = Map.new().insert(P { x: 1.5 }, 2) }\n",
        "SHK-T008",
        "found P[F64]",
    );
    // A derived Display needs every field to be displayable.
    let ok = "@derive(Display)\nstruct P { x: Array[Int] }\nfn main() effects { Console } { println(P { x: [1] }) }\n";
    assert_eq!(output(ok), "P { x: [1] }\n");
}

#[test]
fn implementation_and_bound_diagnostics() {
    reject(
        "struct P { x: Int }\nimpl Eq for P {}\nfn main() {}\n",
        "SHK-T007",
        "Eq is structural and cannot be implemented by hand",
    );
    reject(
        "struct P { x: Int }\nimpl Ord for P { fn cmp(self: P, other: P) -> Int { 0 } }\nfn main() {}\n",
        "SHK-T007",
        "Ord requires Eq",
    );
    reject(
        "struct P { x: Int }\nimpl Into[Int] for P { fn into(self: P) -> Int { self.x } }\nfn main() {}\n",
        "SHK-T007",
        "implement From for the target type instead",
    );
    reject(
        "struct P { x: Int }\nimpl TryFrom[Int] for P { fn try_from(v: Int) -> Result[P, String] { Ok(P { x: v }) } }\nfn main() {}\n",
        "SHK-T007",
        "missing associated type 'Error'",
    );
    reject(
        "struct P {\n  x: Int,\n  invariant x >= 0\n}\nimpl TryFrom[Int] for P {\n  type Error = String\n  fn try_from(v: Int) -> Result[P, String] { Err(\"no\") }\n}\nfn main() {}\n",
        "SHK-T007",
        "P.try_from is its checked constructor",
    );
    reject(
        "struct P { x: Int }\nimpl Add for P { fn add(self: P, o: P) -> P { self } }\nfn main() {}\n",
        "SHK-T007",
        "missing associated type 'Output'",
    );
    reject(
        "fn conv[T: From[Int]](x: Int) -> T { T.from(x) }\nfn main() {}\n",
        "SHK-P001",
        "'From[...]' is not supported as a bound",
    );
    reject(
        "struct P { x: Int }\nfn big[T: Ord](xs: Array[T]) -> Option[T] { xs.iter().max() }\nfn main() { let b = big([P { x: 1 }]) }\n",
        "SHK-T007",
        "P does not implement Ord",
    );
    reject(
        "fn big[T: Ord](xs: Array[T]) -> Option[T] { xs.iter().max() }\nfn main() { let b = big([1.5]) }\n",
        "SHK-T007",
        "F64 does not implement Ord",
    );
    reject(
        "struct P { x: Int }\nfn main() { let m = Map.new().insert(P { x: 1 }, 2) }\n",
        "SHK-T008",
        "add @derive(Eq, Hash) to its declaration",
    );
    reject(
        "struct P { x: Int }\nfn main() { let b = P { x: 1 } < P { x: 2 } }\n",
        "SHK-T001",
        "implement Ord or add @derive(Eq, Ord)",
    );
    reject(
        "struct V { x: Int }\nfn main() { let v = V { x: 1 } + V { x: 2 } }\n",
        "SHK-T001",
        "implement Add for V",
    );
    reject(
        "struct P { x: Int }\nfn main() { let p = \"1\".parse[P]() }\n",
        "SHK-T007",
        "P does not implement Parse",
    );
    reject(
        "struct C { v: F64 }\nfn main() { let x: Int = C { v: 1.0 }.into() }\n",
        "SHK-T007",
        "Int does not implement From[C]",
    );
}

#[test]
fn question_mark_does_not_convert_errors() {
    reject(
        r#"
struct E { m: String }
impl From[String] for E { fn from(m: String) -> E { E { m: m } } }
fn f() -> Result[Int, E] {
  let n = "1".parse[Int]()?
  Ok(n)
}
fn main() {}
"#,
        "SHK-T001",
        "expected E, found String",
    );
    let explicit = r#"
struct E { m: String }
impl From[String] for E { fn from(m: String) -> E { E { m: m } } }
fn f(s: String) -> Result[Int, E] {
  let n = s.parse[Int]().map_err(fn(m: String) { E.from(m) })?
  Ok(n)
}
fn main() effects { Console } {
  println(f("4").is_ok())
  println(f("x").err().map(fn(e: E) { e.m }))
}
"#;
    assert_eq!(output(explicit), "true\nSome(cannot parse 'x' as Int)\n");
}

#[test]
fn user_traits_shadow_standard_names() {
    // Edition 2026 programs may already declare traits with these names.
    let program = r#"
trait Display { fn show(self: Self) -> String }
trait Hash { fn digest(self: Self) -> Int }
struct P { x: Int }
impl Display for P { fn show(self: P) -> String { "p" + self.x.to_string() } }
impl Hash for P { fn digest(self: P) -> Int { self.x * 31 } }
fn render[T: Display](x: T) -> String { x.show() }
fn main() effects { Console } {
  println(render(P { x: 1 }))
  println(P { x: 2 }.digest())
  println(P { x: 3 })
}
"#;
    assert_eq!(output(program), "p1\n62\nP { x: 3 }\n");
}

#[test]
fn formatting_preserves_derive_generic_impls_and_defaults() {
    let messy = "@derive(Eq,Hash,  Ord)\nstruct P{x:Int}\nimpl From[ Int ] for P{fn from(v:Int)->P{P{x:v}}}\ntrait T{fn a(self:Self)->Int\nfn b(self:Self)->Int{self.a()+1}}\nfn main(){}\n";
    let formatted = format_source(messy).unwrap();
    assert!(
        formatted.contains("@derive(Eq, Hash, Ord)\nstruct P"),
        "{formatted}"
    );
    assert!(formatted.contains("impl From[Int] for P"), "{formatted}");
    assert!(
        formatted.contains("fn b(self: Self) -> Int { self.a() + 1 }"),
        "{formatted}"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);
    run(&formatted).unwrap();
}

#[test]
fn standard_library_types_implement_traits() {
    let program = r#"
import std.time
import std.uuid
import std.exact

fn show[T: Display](x: T) -> String { "<" + x.to_string() + ">" }
fn same[T: Eq](a: T, b: T) -> Bool { a == b }

fn run() -> Result[Unit, String] effects { Console } {
  let a = "2024-03-01".parse[time.Date]()?
  let b = time.date("2023-12-31")?
  let c = time.date("2024-01-15")?
  println([a, b, c].sorted().iter().map(fn(d: time.Date) { d.iso }).collect())
  println(b < a)
  println(Set.new().insert(a).insert(b).insert(a).len())
  println(Map.new().insert(c, 1).get(c))
  println("nope".parse[time.Date]().is_err())
  let t: time.Timestamp = "1970-01-01T00:00:01Z".parse[time.Timestamp]()?
  println(t.millis)
  println(time.from_millis(0)? < t)
  println([time.millis(30), time.millis(5)].sorted())
  let u = "123E4567-E89B-12D3-A456-426614174000".parse[uuid.UUID]()?
  println(u.to_string())
  println(uuid.parse("023e4567-e89b-12d3-a456-426614174000")? < u)
  println(Set.new().insert(u).contains(u))
  let n = exact.bigint("123456789012345678901234567890")?
  println(show(n))
  println(same(n + n, n * exact.bigint("2")?))
  println(n > exact.bigint("1")?)
  Ok(())
}

fn main() effects { Console } {
  match run() {
    Ok(_) => {},
    Err(e) => println("error: " + e),
  }
}
"#;
    assert_eq!(
        output(program),
        "[2023-12-31, 2024-01-15, 2024-03-01]\ntrue\n2\nSome(1)\ntrue\n1000\ntrue\n\
         [Duration { millis: 5 }, Duration { millis: 30 }]\n\
         123e4567-e89b-12d3-a456-426614174000\ntrue\ntrue\n\
         <123456789012345678901234567890>\ntrue\ntrue\n"
    );
}

#[test]
fn imported_static_members_resolve_in_linked_programs() {
    // Entry-module names are qualified once a program imports a module.
    let program = r#"
import std.time
@derive(Default, Display)
struct P { a: Int }
fn main() effects { Console } {
  let p = P.default()
  println(p)
  println(time.millis(1) < time.millis(2))
}
"#;
    assert_eq!(output(program), "P { a: 0 }\ntrue\n");
}
