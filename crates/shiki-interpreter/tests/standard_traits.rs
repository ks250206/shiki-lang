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
        "[\"z\", \"x\", \"y\"]\nSome(\"z\")\nSome(\"y\")\n[\"y\", \"x\"]\nSome(\"y\")\nSome(8)\n"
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
        "Some(\"red\")\nfalse\n2\n1\n2\ntrue\nSet{Box(1, 2), Dot}\n"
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
         Err(\"expected r,g,b\")\nOk(Rgb { b: 9, g: 8, r: 7 })\nOk(12)\n\
         Settings { name: \"\", retries: 0, tags: [], verbose: false }\n0\n\
         Err(\"cannot parse 'x' as Int\")\nOk(2.5)\nOk(true)\nErr(\"cannot parse '300' as U8\")\nOk(200)\n"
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
        "5\n7\nOk(50)\ntrue\nSome(\"out of range\")\nOk(255)\ntrue\n\
         Err(\"-129 is out of range for I8\")\n9\nx\n"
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
        "missing k\nNone\nSome(\"missing k\")\n<cat>\na dog\n"
    );
}

#[test]
fn derive_diagnostics_are_specific() {
    reject(
        "@derive(Eq, Ord)\nstruct P { x: F64 }\nfn main() {}\n",
        "SHK-T007",
        "comparing with `a.total_cmp(b)`",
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
        "fn conv[T: Index[Int]](x: T) -> Int { 0 }\nfn main() {}\n",
        "SHK-P001",
        "'Index[...]' is not supported as a bound",
    );
    reject(
        "fn conv[T: From](x: Int) -> T { T.from(x) }\nfn main() {}\n",
        "SHK-T007",
        "a bound on From needs a type argument",
    );
    reject(
        "fn conv[A, B: From[A]](x: A) -> B { B.from(x) }\nfn main() {}\n",
        "SHK-T007",
        "a bound on From takes a concrete source type",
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
        "[\"2023-12-31\", \"2024-01-15\", \"2024-03-01\"]\ntrue\n2\nSome(1)\ntrue\n1000\ntrue\n\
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

#[test]
fn review_regressions_p0_and_p1() {
    // P0-1: string literals starting with `\u{0}` must not collide with
    // deferred witness placeholders.
    let nul_strings = r#"
fn make[T: Default](s: String) -> (T, String) { (T.default(), s) }
fn main() effects { Console } {
  let a = make("\u{0}hello")
  let a0: Int = a.0
  let b = make("\u{0}0")
  let b0: Int = b.0
  println((a0, a.1.len(), b0, b.1.len(), b.1 == "\u{0}0"))
}
"#;
    assert_eq!(output(nul_strings), "(0, 6, 0, 2, true)\n");

    // P0-2: generic `From` impl bounds must be checked at conversion sites.
    reject(
        r#"
struct Box[T] { v: T }
impl[T: Default] From[Int] for Box[T] {
  fn from(_: Int) -> Box[T] { Box { v: T.default() } }
}
struct NoDefault { x: Int }
fn main() {
  let b: Box[NoDefault] = 1.into()
}
"#,
        "SHK-T007",
        "Box[NoDefault] does not implement From",
    );

    // P0-3: Map/Set key Hash requirements cannot be bypassed via Default or
    // struct field declarations.
    reject(
        r#"
struct BadKey { x: F64 }
@derive(Default)
struct Holder { m: Map[BadKey, Int] }
fn main() { let h = Holder.default() }
"#,
        "SHK-T008",
        "BadKey",
    );
    reject(
        r#"
struct BadKey { x: F64 }
fn empty[T: Default]() -> T { T.default() }
fn main() { let m: Map[BadKey, Int] = empty() }
"#,
        "SHK-T007",
        "Map[BadKey, Int] does not implement Default",
    );
    reject(
        r#"
@derive(Default)
struct BadKey { x: F64 }
@derive(Default)
struct Box[K] { m: Map[K, Int] }
fn main() { let b: Box[BadKey] = Box.default() }
"#,
        "SHK-T007",
        "Map[K, Int] does not implement Default",
    );

    // P1-1: imported module declaring a type named `Error` or `Display` must
    // not hijack the standard trait of the same name.
    let linked = load(
        r#"
import mylib
fn main() effects { Console } {
  let e = mylib.Error.NotFound
  println(e.message())
  println(mylib.Display { x: 7 }.to_string())
}
"#,
        |path, _| {
            if path == "mylib" {
                Ok(r#"
pub enum Error { NotFound, BadInput }
impl Error for Error {
  fn message(self: Error) -> String { "not found" }
}
@derive(Display)
pub struct Display { pub x: Int }
"#
                .to_owned())
            } else {
                Err(ErrorKind::NotFound.into())
            }
        },
    )
    .unwrap();
    let mut out = vec![];
    check(&linked).unwrap().run(&mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "not found\nDisplay { x: 7 }\n"
    );

    // P1-2: user-defined `trait Default` / `trait Parse` are not treated as
    // standard witness-requiring traits, so functions bounded by them remain
    // first-class values.
    let shadowed_default = r#"
trait Default { fn val(self: Self) -> Int }
struct S { n: Int }
impl Default for S { fn val(self: S) -> Int { self.n } }
fn read[T: Default](x: T) -> Int { x.val() }
fn apply(f: fn(S) -> Int, s: S) -> Int { f(s) }
fn main() effects { Console } {
  println(apply(read, S { n: 42 }))
}
"#;
    assert_eq!(output(shadowed_default), "42\n");

    // P1-3: `@derive(Ord)` must not collide with struct fields or inherent
    // methods named `cmp`.
    let cmp_collision = r#"
@derive(Eq, Ord)
struct FieldCmp { cmp: Int }
@derive(Eq, Ord)
struct Outer1 { inner: FieldCmp }

@derive(Eq, Ord)
struct MethodCmp { v: Int }
impl MethodCmp {
  fn cmp(self: MethodCmp, other: MethodCmp) -> String { "inherent" }
}
@derive(Eq, Ord)
struct Outer2 { inner: MethodCmp }

fn main() effects { Console } {
  println(Outer1 { inner: FieldCmp { cmp: 1 } } < Outer1 { inner: FieldCmp { cmp: 2 } })
  println(Outer2 { inner: MethodCmp { v: 1 } } < Outer2 { inner: MethodCmp { v: 2 } })
  println(MethodCmp { v: 1 }.cmp(MethodCmp { v: 2 }))
}
"#;
    assert_eq!(output(cmp_collision), "true\ntrue\ninherent\n");

    // P1-4: `dyn Error` and `dyn Display` are object-safe; non-object-safe
    // standard traits report an object-safety SHK-T007 error.
    let dyn_std = r#"
struct IoErr { msg: String }
impl Error for IoErr {
  fn message(self: IoErr) -> String { self.msg }
}
struct WrapErr { msg: String, cause: String }
impl Error for WrapErr {
  fn message(self: WrapErr) -> String { self.msg }
  fn source(self: WrapErr) -> Option[String] { Some(self.cause) }
}
@derive(Display)
struct Tag { name: String }
struct Custom { n: Int }
impl Display for Custom {
  fn to_string(self: Custom) -> String { "C#" + self.n.to_string() }
}
fn main() effects { Console } {
  let errs: Array[dyn Error] = [IoErr { msg: "io" }, WrapErr { msg: "wrap", cause: "root" }]
  for e in errs {
    println(e.message())
    println(e.source())
  }
  let items: Array[dyn Display] = [Tag { name: "ok" }, Custom { n: 9 }, 42]
  for item in items {
    println(format("[{}]", item))
    println(item)
  }
}
"#;
    assert_eq!(
        output(dyn_std),
        "io\nNone\nwrap\nSome(\"root\")\n[Tag { name: \"ok\" }]\nTag { name: \"ok\" }\n[C#9]\nC#9\n[42]\n42\n"
    );
    reject(
        "fn f(x: dyn Ord) {}\nfn main() {}\n",
        "SHK-T007",
        "cannot be used as dyn Ord",
    );

    // P1-5: custom Iterator supports sum, product, min, max, flat_map,
    // to_sorted_map, and min/max on user Ord elements.
    let custom_iter_all = r#"
struct Countdown { n: Int }
impl Iterator for Countdown {
  type Item = Int
  fn next(self: Countdown) -> Option[(Int, Countdown)] {
    if self.n <= 0 { None } else { Some((self.n, Countdown { n: self.n - 1 })) }
  }
}
struct Pairs { n: Int }
impl Iterator for Pairs {
  type Item = (String, Int)
  fn next(self: Pairs) -> Option[((String, Int), Pairs)] {
    if self.n <= 0 { None } else { Some((("k" + self.n.to_string(), self.n), Pairs { n: self.n - 1 })) }
  }
}
@derive(Eq, Ord)
struct Score { v: Int }
struct Scores { n: Int }
impl Iterator for Scores {
  type Item = Score
  fn next(self: Scores) -> Option[(Score, Scores)] {
    if self.n <= 0 { None } else { Some((Score { v: self.n }, Scores { n: self.n - 1 })) }
  }
}
fn main() effects { Console } {
  println(Countdown { n: 4 }.sum())
  println(Countdown { n: 4 }.product())
  println(Countdown { n: 4 }.min())
  println(Countdown { n: 4 }.max())
  println(Countdown { n: 2 }.flat_map(fn(x: Int) { [x, x * 10] }).collect())
  println(Pairs { n: 2 }.to_sorted_map().len())
  println(Scores { n: 3 }.min().map(fn(s: Score) { s.v }))
  println(Scores { n: 3 }.max().map(fn(s: Score) { s.v }))
}
"#;
    assert_eq!(
        output(custom_iter_all),
        "10\n24\nSome(1)\nSome(4)\n[2, 20, 1, 10]\n2\nSome(1)\nSome(3)\n"
    );

    // P1-6: uppercase `const` and unit enum variants calling `.parse`
    // must not be rewritten into static trait calls.
    let const_and_variant = r#"
enum Mode { Fast }
impl Mode {
  fn parse(self: Mode, s: String) -> Int { s.len() }
}
const RAW: String = "42"
fn main() effects { Console } {
  println(Fast.parse("abc"))
  println(RAW.parse[Int]())
}
"#;
    assert_eq!(output(const_and_variant), "3\nOk(42)\n");

    // P1-6 (linked multi-module): unit enum variants inside and across modules
    // calling inherent `.parse` resolve in the value namespace.
    let linked_variant = load(
        r#"
import a
fn main() effects { Console } {
  println(a.local_call("hello"))
  println(a.Fast.parse("xy"))
}
"#,
        |path, _| {
            if path == "a" {
                Ok(r#"
pub enum Mode { Fast }
impl Mode {
  pub fn parse(self: Mode, s: String) -> Int { s.len() }
}
pub fn local_call(s: String) -> Int { Fast.parse(s) }
"#
                .to_owned())
            } else {
                Err(ErrorKind::NotFound.into())
            }
        },
    )
    .unwrap();
    let mut out = vec![];
    check(&linked_variant).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "5\n2\n");

    // P1-8: non-operator/non-conversion standard traits on built-in types are rejected cleanly.
    reject(
        r#"
struct Local { x: Int }
impl Display for Int { fn to_string(self: Self) -> String { "x" } }
fn main() {}
"#,
        "SHK-T007",
        "only binary operator and conversion traits",
    );
    // From/TryFrom for a built-in type with a non-local argument is still rejected.
    reject(
        r#"
impl From[Int] for String { fn from(x: Int) -> String { x.to_string() } }
fn main() {}
"#,
        "SHK-T007",
        "needs a trait argument defined in this module",
    );
    // From/TryFrom for a built-in target with a local argument is permitted
    // (covered type parameter) and works with From.from, .into(), TryFrom, and `?`.
    let from_local_to_builtin = r#"
enum LocalErr { Bad(Int) }
impl From[LocalErr] for String {
  fn from(e: LocalErr) -> String {
    match e { Bad(n) => "bad " + n.to_string() }
  }
}
impl TryFrom[LocalErr] for Int {
  type Error = String
  fn try_from(e: LocalErr) -> Result[Int, String] {
    match e {
      Bad(n) if n >= 0 => Ok(n),
      Bad(_) => Err("negative"),
    }
  }
}
fn fail_local() -> Result[Int, LocalErr] { Err(Bad(7)) }
fn propagate_to_string() -> Result[Int, String] { Ok(fail_local()? + 1) }
fn main() effects { Console } {
  let e = Bad(5)
  let s: String = e.into()
  println(s)
  println(String.from(Bad(9)))
  println(Int.try_from(Bad(4)))
  println(Int.try_from(Bad(-1)))
  println(propagate_to_string())
}
"#;
    assert_eq!(
        output(from_local_to_builtin),
        "bad 5\nbad 9\nOk(4)\nErr(\"negative\")\nErr(\"bad 7\")\n"
    );

    // P2-1: tuples of user Ord types work in `.sorted()`, `.min()`, `.max()`.
    let tuple_ord = r#"
@derive(Eq, Ord)
struct Key { v: Int }
fn main() effects { Console } {
  let xs = [(Key { v: 2 }, 1), (Key { v: 1 }, 9), (Key { v: 2 }, 0)]
  println(xs.sorted().iter().map(fn(p: (Key, Int)) { (p.0.v, p.1) }).collect())
  println(xs.iter().min().map(fn(p: (Key, Int)) { (p.0.v, p.1) }))
}
"#;
    assert_eq!(
        output(tuple_ord),
        "[(1, 9), (2, 0), (2, 1)]\nSome((1, 9))\n"
    );

    // P2-2: `@derive` on `affine struct` reports SHK-T007, not a parse error.
    reject(
        "@derive(Eq)\naffine struct S { x: Int }\nfn main() {}\n",
        "SHK-T007",
        "@derive requires a copyable struct or enum, not an affine one",
    );

    // P2-3: `@derive(Eq, Ord)` on empty enum compiles cleanly.
    let empty_enum =
        "@derive(Eq, Ord)\nenum Empty {}\nfn main() effects { Console } { println(1) }\n";
    assert_eq!(output(empty_enum), "1\n");

    // P2-4: `@derive(Display)` when `trait Display` shadows the standard trait
    // is rejected cleanly.
    reject(
        "trait Display { fn show(self: Self) -> String }\n@derive(Display)\nstruct S { x: Int }\nfn main() {}\n",
        "SHK-T007",
        "shadows the standard trait",
    );

    // P2-5: `Array[NoDefault]` and `Option[NoDefault]` implement `Default`.
    let container_default = r#"
struct NoDefault { x: Int }
@derive(Default)
struct Holder { xs: Array[NoDefault], opt: Option[NoDefault] }
fn main() effects { Console } {
  let h = Holder.default()
  println((h.xs.len(), h.opt.is_none()))
}
"#;
    assert_eq!(output(container_default), "(0, true)\n");
}

#[test]
fn derives_cover_vector_soa_and_enum_collection_fields() {
    // Vectors (ADR 0107), structs of arrays (ADR 0109) and enum-indexed
    // collections (ADR 0110) compare and print structurally.
    let src = r#"enum C { A, B }
@derive(Eq, Display)
struct R { x: Int }
@derive(Eq, Display)
struct P { v: Vector[Int, 2], tags: EnumSet[C], m: EnumMap[C, Int], rows: Soa[R] }
fn main() effects { Console } {
  let p = P { v: [1, 2], tags: EnumSet.single(C.A), m: EnumMap { A: 1, B: 2 }, rows: Soa.new().push(R { x: 1 }) }
  let q = P { v: [1, 3], ..p }
  println((p == q, p == p, q))
}"#;
    assert_eq!(
        output(src),
        "(false, true, P { m: EnumMap{A: 1, B: 2}, rows: Soa[R { x: 1 }], tags: EnumSet{A}, v: [1, 3] })\n"
    );
    // They are not hashed collection keys.
    reject(
        "enum C { A }\n@derive(Eq, Hash)\nstruct P { tags: EnumSet[C] }\nfn main() {}",
        "SHK-T007",
        "EnumSet[C], which does not implement Hash",
    );
}

#[test]
fn lossless_widenings_are_builtin_from() {
    let out = output(
        r#"
fn main() effects { Console } {
  let a: U8 = 200
  let b: U16 = U16.from(a)
  let c: I32 = I32.from(b)
  let e: I128 = I128.from(Int.MIN)
  let f: I128 = I128.from(U64.MAX)
  let k: F32 = F32.from(0.5.to_f16())
  let l: U32 = a.into()
  println((b, c, e, f, k, l, Int.from(U32.MAX), F64.from(1.5.to_f32())))
}
"#,
    );
    assert_eq!(
        out,
        "(200, 200, -9223372036854775808, 18446744073709551615, 0.5, 200, 4294967295, 1.5)\n"
    );
    for (from, to) in [
        ("U8", "I8"),
        ("I32", "U64"),
        ("U64", "Int"),
        ("F64", "F32"),
        ("Int", "F64"),
    ] {
        let value = if from.starts_with('F') { "1.0" } else { "1" };
        reject(
            &format!("fn main() {{\n  let a: {from} = {value}\n  let b: {to} = {to}.from(a)\n}}\n"),
            "SHK-T007",
            &format!("{to} does not implement From[{from}]"),
        );
    }
}

#[test]
fn map_and_set_from_arrays() {
    let out = output(
        r#"
@derive(Eq, Hash)
struct Id { n: Int }

fn main() effects { Console } {
  let prices = Map.from([("apple", 3), ("pear", 5), ("apple", 4)])
  let tags = Set.from(["b", "a", "b"])
  let ids = Map.from([(Id { n: 2 }, "two"), (Id { n: 1 }, "one")])
  let empty: Set[Int] = Set.from([])
  println((prices, tags, ids.get(Id { n: 1 }), empty.len()))
}
"#,
    );
    assert_eq!(
        out,
        "(Map{\"apple\": 4, \"pear\": 5}, Set{\"a\", \"b\"}, Some(\"one\"), 0)\n"
    );
    reject(
        "fn main() { let m = Map.from([(1.5, 1)]) }\n",
        "SHK-T008",
        "found F64",
    );
    reject(
        "fn main() { let m = Map.from([1, 2]) }\n",
        "SHK-T001",
        "expected (_, _), found Int",
    );
    reject(
        "fn main() { let s = Set.from([1], [2]) }\n",
        "SHK-T002",
        "'Set.from' expects 1 argument(s), found 2",
    );
}

#[test]
fn derived_traits_of_a_newtype_delegate_to_its_base_type() {
    // #246: a newtype derives Eq, Hash, Ord, Display and Default from its
    // base type, so it can be a Map key or Set element and can be sorted.
    let program = r#"
@derive(Eq, Hash, Ord, Display, Default)
newtype UserId = Int

@derive(Eq, Hash, Ord)
pub newtype Name = String where self.len() > 0

@derive(Eq, Hash)
newtype Pair = (Int, String)

fn main() effects { Console } {
  let m: Map[UserId, String] = Map.new().insert(UserId(1), "ada").insert(UserId(7), "bob")
  println(m.get(UserId(1)))
  println(m.get(UserId(2)))
  let s: Set[UserId] = Set.new().insert(UserId(3)).insert(UserId(3)).insert(UserId(1))
  println(s.len())
  println([UserId(5), UserId(2), UserId(9)].sorted())
  println(UserId(2) < UserId(3))
  println(UserId.default())
  println(UserId(4).to_string())
  match Name.try_from("ann") {
    Ok(n) => println(Set.new().insert(n).contains(Name.try_from("ann").unwrap()))
    Err(e) => println(e)
  }
  println(Set.new().insert(Pair((1, "a"))).contains(Pair((1, "a"))))
}
"#;
    assert_eq!(
        output(program),
        "Some(\"ada\")\nNone\n2\n[UserId(2), UserId(5), UserId(9)]\ntrue\nUserId(0)\n\
         UserId(4)\ntrue\ntrue\n"
    );
    // A trait the base type does not have is rejected at the derive.
    reject(
        "@derive(Eq, Hash)\nnewtype Score = F64\nfn main() {}\n",
        "SHK-T007",
        "cannot derive Hash for Score: its base type is F64",
    );
    reject(
        "@derive(Eq, Ord)\nnewtype Xs = Array[Int]\nfn main() {}\n",
        "SHK-T007",
        "cannot derive Ord for Xs: its base type is Array[Int], which does not implement Ord",
    );
    reject(
        "@derive(Default)\nnewtype R = Result[Int, String]\nfn main() {}\n",
        "SHK-T007",
        "Result[Int, String] does not implement Default",
    );
    reject(
        "@derive(Hash)\nnewtype Id = Int\nfn main() {}\n",
        "SHK-T007",
        "Hash requires Eq; add @derive(Eq) to Id",
    );
    // A derived default must satisfy the newtype's predicate.
    reject(
        "@derive(Default)\nnewtype Pos = Int where self > 0\nfn main() {}\n",
        "SHK-T012",
        "does not satisfy its where predicate",
    );
    assert_eq!(
        output(
            "@derive(Default)\nnewtype Count = Int where self >= 0\nfn main() effects { Console } { println(Count.default()) }\n"
        ),
        "Count(0)\n"
    );
    // Eq and Hash stay structural: a newtype derives them rather than
    // implementing them by hand.
    reject(
        "newtype Id = Int\nimpl Eq for Id {}\nfn main() {}\n",
        "SHK-T007",
        "add @derive(Eq) to the declaration",
    );
    reject(
        "@derive(Eq)\nfn f() {}\nfn main() {}\n",
        "SHK-P001",
        "@derive expects a struct, enum or newtype",
    );
}

#[test]
fn question_mark_converts_errors_only_through_from() {
    // ADR 0194 replaces ADR 0104's "`?` does not convert": without a From
    // implementation the error names the missing one.
    reject(
        r#"
struct E { m: String }
fn f() -> Result[Int, E] {
  let n = "1".parse[Int]()?
  Ok(n)
}
fn main() {}
"#,
        "SHK-T001",
        "'?' cannot convert the error String to E: implement From[String] for E",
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
    assert_eq!(
        output(explicit),
        "true\nSome(\"cannot parse 'x' as Int\")\n"
    );
}

#[test]
fn try_converts_errors_with_from() {
    // #253: `?` on Result[T, E1] in a function returning Result[U, E2]
    // converts the error with From[E1] for E2.
    let program = r#"
enum AppError { Io(String), Code(Int) }

impl From[String] for AppError {
  fn from(s: String) -> AppError { Io(s) }
}

impl From[Int] for AppError {
  fn from(n: Int) -> AppError { Code(n) }
}

fn read(fail: Bool) -> Result[Int, String] { if fail { Err("boom") } else { Ok(1) } }
fn code(fail: Bool) -> Result[Int, Int] { if fail { Err(7) } else { Ok(2) } }
fn same(fail: Bool) -> Result[Int, AppError] { if fail { Err(Code(0)) } else { Ok(3) } }

fn run(a: Bool, b: Bool, c: Bool) -> Result[Int, AppError] {
  let x = read(a)?
  let y = code(b)?
  Ok(x + y + same(c)?)
}

fn nested(fail: Bool) -> Result[Int, AppError] {
  let f = fn(x: Bool) -> Result[Int, AppError] { Ok(read(x)? * 10) }
  f(fail)
}

fn main() effects { Console } {
  println(run(false, false, false))
  println(run(true, false, false))
  println(run(false, true, false))
  println(run(false, false, true))
  println(nested(false))
  println(nested(true))
}
"#;
    assert_eq!(
        output(program),
        "Ok(6)\nErr(Io(\"boom\"))\nErr(Code(7))\nErr(Code(0))\nOk(10)\nErr(Io(\"boom\"))\n"
    );
    reject(
        "enum AppError { Io(String) }
fn read() -> Result[Int, Bool] { Err(true) }
fn run() -> Result[Int, AppError] { Ok(read()?) }",
        "SHK-T001",
        "'?' cannot convert the error Bool to AppError: implement From[Bool] for AppError",
    );
    // When the orphan rule forbids implementing From[source] for target in
    // this module (e.g. String -> std.http.Response), `?` should not suggest
    // an impossible `impl From[...]`.
    let foreign_err = check(
        &load(
            "import std.http\nfn f() -> Result[Int, http.Response] {\n  let n = \"1\".parse[Int]()?\n  Ok(n)\n}\nfn main() {}\n",
            |_, _| Err(ErrorKind::NotFound.into()),
        )
        .unwrap(),
    )
    .err()
    .expect("expected SHK-T001");
    assert_eq!(foreign_err.code, "SHK-T001");
    assert!(
        foreign_err
            .message
            .contains("convert it with .map_err(...)"),
        "{}",
        foreign_err.message
    );
    assert!(
        !foreign_err.message.contains("implement From["),
        "should not suggest impossible orphan impl: {}",
        foreign_err.message
    );

    // Nested local types inside built-in container arguments (Option[L], Array[L])
    // satisfy the orphan rule for From / TryFrom on built-in targets.
    assert_eq!(
        output(
            r#"
struct Tag { name: String }
impl From[Option[Tag]] for Bool {
  fn from(x: Option[Tag]) -> Bool { x.is_some() }
}
impl From[Array[Tag]] for String {
  fn from(xs: Array[Tag]) -> String { xs.len().to_string() }
}
fn main() effects { Console } {
  let a: Bool = Some(Tag { name: "x" }).into()
  let none: Option[Tag] = None
  let b: Bool = Bool.from(none)
  let c: String = [Tag { name: "a" }, Tag { name: "b" }].into()
  println((a, b, c))
}
"#
        ),
        "(true, false, \"2\")\n"
    );
}

#[test]
fn from_and_try_from_generic_bounds_work_with_try_and_conversions() {
    let program = r#"
enum AppErr {
  Msg(String),
  Code(Int),
}

impl From[String] for AppErr {
  fn from(s: String) -> AppErr { AppErr.Msg(s) }
}

impl From[Int] for AppErr {
  fn from(n: Int) -> AppErr { AppErr.Code(n) }
}

struct Positive { n: Int }

impl TryFrom[Int] for Positive {
  type Error = String
  fn try_from(v: Int) -> Result[Positive, String] {
    if v > 0 { Ok(Positive { n: v }) } else { Err("must be positive") }
  }
}

struct Tag { name: String }
impl From[Tag] for String {
  fn from(t: Tag) -> String { "tag:" + t.name }
}

fn parse_int[E: From[String]](s: String) -> Result[Int, E] {
  let n = s.parse[Int]()?
  Ok(n)
}

fn multi_err[E: From[String] + From[Int]](flag: Int) -> Result[Int, E] {
  if flag == 0 {
    let n = "bad".parse[Int]()?
    return Ok(n)
  }
  if flag == 1 {
    return Err(E.from(404))
  }
  let f = fn(msg: String) -> E { E.from(msg) }
  Err(f("closure"))
}

fn widen_u8[T: From[U8]](x: U8) -> T {
  T.from(x)
}

fn narrow_int[T: TryFrom[Int, Error = String]](x: Int) -> Result[T, String] {
  T.try_from(x)
}

fn tag_into[T: From[Tag]](t: Tag) -> T {
  t.into()
}

async fn parse_async[E: From[String]](s: String) -> Result[Int, E] effects { Async } {
  let n = s.parse[Int]()?
  Ok(n)
}

async fn main() effects { Async, Console } {
  let a: Result[Int, AppErr] = parse_int("42")
  let b: Result[Int, AppErr] = parse_int("nope")
  let c: Result[Int, String] = parse_int("nope")
  let d: Result[Int, AppErr] = multi_err(0)
  let e: Result[Int, AppErr] = multi_err(1)
  let f: Result[Int, AppErr] = multi_err(2)
  let w1: Int = widen_u8(7u8)
  let w2: U16 = widen_u8(7u8)
  let n1: Result[U8, String] = narrow_int(200)
  let n2: Result[U8, String] = narrow_int(300)
  let n3: Result[Positive, String] = narrow_int(5)
  let n4: Result[Positive, String] = narrow_int(-1)
  let t: String = tag_into(Tag { name: "v1" })
  let g: Result[Int, AppErr] = await parse_async("99")
  let h: Result[Int, AppErr] = await parse_async("bad")
  println((a, b.is_err(), c.is_err(), d.is_err(), e, f, w1, w2, n1, n2.is_err(), n3, n4, t, g, h.is_err()))
}
"#;
    assert_eq!(
        output(program),
        "(Ok(42), true, true, true, Err(Code(404)), Err(Msg(\"closure\")), 7, 7, Ok(200), true, Ok(Positive { n: 5 }), Err(\"must be positive\"), \"tag:v1\", Ok(99), true)\n"
    );

    reject(
        "fn parse_int[E: From[String]](s: String) -> Result[Int, E] { Ok(s.parse[Int]()?) }\nfn main() { let _: Result[Int, Bool] = parse_int(\"1\") }\n",
        "SHK-T007",
        "Bool does not implement From[String]",
    );
    reject(
        "fn dup[E: From[String] + From[String]](s: String) -> E { E.from(s) }\nfn main() {}\n",
        "SHK-T007",
        "duplicate trait bound",
    );
}

#[test]
fn associated_constants_work_in_traits_impls_generics_and_modules() {
    let program = r#"
trait Bounded {
  const MIN: Int
  const MAX: Int
  fn label(self: Self) -> String
}

struct Byte { v: Int }

impl Byte {
  pub const ZERO: Int = 0
  const STEP: Int = 1
}

impl Bounded for Byte {
  const MIN: Int = Self.ZERO
  const MAX: Int = 255
  fn label(self: Self) -> String {
    "Byte(" + self.v.to_string() + "/" + Self.MAX.to_string() + ")"
  }
}

impl Bounded for Int {
  const MIN: Int = -100
  const MAX: Int = 100
  fn label(self: Self) -> String { self.to_string() }
}

fn clamp_for[T: Bounded](x: Int) -> Int {
  if x < T.MIN { T.MIN } else if x > T.MAX { T.MAX } else { x }
}

async fn async_max[T: Bounded]() -> Int effects { Async } {
  T.MAX
}

async fn main() effects { Async, Console } {
  let b = Byte { v: 42 }
  println((Byte.ZERO, Byte.STEP, Byte.MIN, Byte.MAX, b.label()))
  println((clamp_for[Byte](-5), clamp_for[Byte](300), clamp_for[Int](500)))
  println((await async_max[Byte](), await async_max[Int]()))
}
"#;
    assert_eq!(
        output(program),
        "(0, 1, 0, 255, \"Byte(42/255)\")\n(0, 255, 100)\n(255, 100)\n"
    );

    // Cross-module inherent & trait associated constants + privacy check.
    let lib = r#"
pub trait Bounded {
  const MAX: Int
}
pub struct Byte { pub v: Int }
impl Byte {
  pub const ZERO: Int = 0
  const SECRET: Int = 99
}
impl Bounded for Byte {
  const MAX: Int = 255
}
"#;
    let main = r#"
import lib
fn read_max[T: lib.Bounded]() -> Int { T.MAX }
fn main() effects { Console } {
  println((lib.Byte.ZERO, lib.Byte.MAX, read_max[lib.Byte]()))
}
"#;
    let linked = load(main, |path, _| {
        if path == "lib" {
            Ok(lib.into())
        } else {
            Err(ErrorKind::NotFound.into())
        }
    })
    .unwrap();
    let mut buf = Vec::new();
    check(&linked).unwrap().run(&mut buf).unwrap();
    assert_eq!(String::from_utf8(buf).unwrap(), "(0, 255, 255)\n");

    let priv_err = load(
        "import lib\nfn main() { let _ = lib.Byte.SECRET }\n",
        |path, _| {
            if path == "lib" {
                Ok(lib.into())
            } else {
                Err(ErrorKind::NotFound.into())
            }
        },
    )
    .unwrap_err();
    assert_eq!(priv_err.code, "SHK-N004");

    reject(
        "trait B { const MAX: Int }\nstruct S {}\nimpl B for S {}\nfn main() {}\n",
        "SHK-T007",
        "missing associated constant 'MAX'",
    );
    reject(
        "trait B { const MAX: Int }\nstruct S {}\nimpl B for S { const MAX: String = \"hi\" }\nfn main() {}\n",
        "SHK-T007",
        "associated constant 'MAX' must have type Int, not String",
    );
    reject(
        "trait B { const MAX: Int }\nstruct S {}\nimpl B for S { const MAX: Int = 1\n const EXTRA: Int = 2 }\nfn main() {}\n",
        "SHK-T007",
        "does not declare associated constant 'EXTRA'",
    );
    // Clean diagnostics without internal `@const#` / `@@const#` / `TryFrom#` names.
    reject(
        "struct S {}\nimpl S { const Z: Int = 1\n const Z: Int = 2 }\nfn main() {}\n",
        "SHK-N002",
        "duplicate name 'S.Z'",
    );
    reject(
        "trait B { const MAX: Int }\nstruct S {}\nimpl B for S { const MAX: Int = { println(\"x\")\n 1 } }\nfn main() {}\n",
        "SHK-E001",
        "associated constant MAX cannot perform effects",
    );
    reject(
        "trait Lim { const MAX: Int }\nfn f(x: dyn Lim) {}\nfn main() {}\n",
        "SHK-T007",
        "'MAX' is an associated constant",
    );
    reject(
        "fn f[T: TryFrom[Int, Error = String]](x: Int) -> Result[T, String] { T.try_from(x) }\nfn main() { let _: Result[Int, String] = f(1) }\n",
        "SHK-T007",
        "Int does not implement TryFrom[Int]",
    );
}

#[test]
fn blanket_trait_impls_work_for_nominal_builtin_generics_and_dyn() {
    let program = r##"
trait Show {
  fn show(self: Self) -> String
}
trait Banner {
  fn banner(self: Self) -> String
}
trait DoubleBanner {
  fn double_banner(self: Self) -> String
}

impl[T: Show] Banner for T {
  fn banner(self: Self) -> String {
    "[" + self.show() + "]"
  }
}

impl[T: Banner] DoubleBanner for T {
  fn double_banner(self: Self) -> String {
    self.banner() + self.banner()
  }
}

struct User { name: String }
impl Show for User {
  fn show(self: Self) -> String { self.name }
}
impl Show for Int {
  fn show(self: Self) -> String { "#" + self.to_string() }
}

fn print_banner[B: Banner](x: B) effects { Console } {
  println(x.banner())
}

fn call_blanket_from_bound[T: Show](x: T) -> String {
  x.banner()
}

trait Fancy: Banner {
  fn fancy(self: Self) -> String
}
impl Fancy for User {
  fn fancy(self: Self) -> String { "fancy:" + self.banner() }
}

fn main() effects { Console } {
  let u = User { name: "Ada" }
  println(u.banner())
  println(42.banner())
  println(u.double_banner())
  println(call_blanket_from_bound(u))
  println(u.fancy())
  print_banner(u)
  print_banner(7)
  let items: Array[dyn Banner] = [u, 99]
  for item in items {
    println(item.banner())
  }
}
"##;
    assert_eq!(
        output(program),
        "[Ada]\n[#42]\n[Ada][Ada]\n[Ada]\nfancy:[Ada]\n[Ada]\n[#7]\n[Ada]\n[#99]\n"
    );

    // Supertrait backed by a blanket impl MUST still check the blanket's bounds.
    reject(
        "trait Show { fn show(self: Self) -> String }\ntrait Banner { fn banner(self: Self) -> String }\nimpl[T: Show] Banner for T { fn banner(self: Self) -> String { self.show() } }\ntrait Fancy: Banner { fn fancy(self: Self) -> String }\nstruct Plain {}\nimpl Fancy for Plain { fn fancy(self: Self) -> String { \"x\" } }\nfn main() {}\n",
        "SHK-T007",
        "requires an implementation of its supertrait Banner",
    );

    // Cyclic blanket impls are rejected cleanly.
    reject(
        "trait A { fn a(self: Self) -> Int }\ntrait B { fn b(self: Self) -> Int }\nimpl[T: B] A for T { fn a(self: Self) -> Int { self.b() } }\nimpl[T: A] B for T { fn b(self: Self) -> Int { self.a() } }\nfn main() {}\n",
        "SHK-T007",
        "cyclic blanket trait implementation",
    );

    // Type parameter with type arguments in blanket position gives a clear error.
    reject(
        "trait Show { fn show(self: Self) -> String }\ntrait Banner { fn banner(self: Self) -> String }\nimpl[T: Show] Banner for T[Int] { fn banner(self: Self) -> String { \"x\" } }\nfn main() {}\n",
        "SHK-T007",
        "type parameter 'T' cannot take type arguments",
    );

    // Unsatisfied blanket bound is rejected cleanly.
    reject(
        "trait Show { fn show(self: Self) -> String }\ntrait Banner { fn banner(self: Self) -> String }\nimpl[T: Show] Banner for T { fn banner(self: Self) -> String { self.show() } }\nstruct Plain {}\nfn f[B: Banner](x: B) -> String { x.banner() }\nfn main() { let _ = f(Plain {}) }\n",
        "SHK-T007",
        "Plain does not implement Banner",
    );

    // Overlapping blanket + concrete impl is rejected (both orders).
    reject(
        "trait Show { fn show(self: Self) -> String }\ntrait Banner { fn banner(self: Self) -> String }\nstruct S {}\nimpl Banner for S { fn banner(self: Self) -> String { \"s\" } }\nimpl[T: Show] Banner for T { fn banner(self: Self) -> String { self.show() } }\nfn main() {}\n",
        "SHK-T007",
        "conflicting trait implementation",
    );
    reject(
        "trait Show { fn show(self: Self) -> String }\ntrait Banner { fn banner(self: Self) -> String }\nstruct S {}\nimpl[T: Show] Banner for T { fn banner(self: Self) -> String { self.show() } }\nimpl Banner for S { fn banner(self: Self) -> String { \"s\" } }\nfn main() {}\n",
        "SHK-T007",
        "conflicting trait implementation",
    );

    // Blanket impl on trait with associated function/constant is rejected.
    reject(
        "trait Show { fn show(self: Self) -> String }\ntrait Zero { fn zero() -> Self }\nimpl[T: Show] Zero for T { fn zero() -> Self { T.zero() } }\nfn main() {}\n",
        "SHK-T007",
        "a blanket impl cannot implement Zero",
    );

    // Orphan rule blocks blanket impl of standard or foreign traits.
    reject(
        "trait Show { fn show(self: Self) -> String }\nimpl[T: Show] Display for T { fn to_string(self: Self) -> String { self.show() } }\nfn main() {}\n",
        "SHK-T007",
        "Display",
    );
}
