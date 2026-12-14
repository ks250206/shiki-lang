//! Trait objects (ADR 0080): coercion sites, dispatch, object safety,
//! markers, affine values, equality, codecs and the contextual keyword.
use shiki_interpreter::check;
use shiki_syntax::{Fallible, format_source, load, parse};

const SHAPES: &str = r#"
trait Shape {
  fn area(self: Self) -> F64
  fn name(self: Self) -> String
}
struct Circle { r: F64 }
struct Rect { w: F64, h: F64 }
enum Blob { Dot, Square(F64) }
impl Shape for Circle {
  fn area(self: Self) -> F64 { 3.0 * self.r * self.r }
  fn name(self: Self) -> String { "circle" }
}
impl Shape for Rect {
  fn area(self: Self) -> F64 { self.w * self.h }
  fn name(self: Self) -> String { "rect" }
}
impl Shape for Blob {
  fn area(self: Self) -> F64 { match self { Dot => 0.0, Square(s) => s * s } }
  fn name(self: Self) -> String { "blob" }
}
impl Circle {
  fn diameter(self: Self) -> F64 { 2.0 * self.r }
}
"#;

fn run(text: &str) -> Fallible<String> {
    let program = parse(text)?;
    assert_eq!(program.cst.text(text), text);
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

fn check_only(text: &str) -> Fallible<()> {
    check(&parse(text)?).map(|_| ())
}

fn shapes(main: &str) -> Fallible<String> {
    run(&format!("{SHAPES}\n{main}"))
}

fn reject(main: &str, code: &str, message: &str) {
    let err = shapes(main).unwrap_err();
    assert_eq!(err.code, code, "{main}: {err:?}");
    assert!(err.message.contains(message), "{main}: {err:?}");
}

#[test]
fn heterogeneous_arrays_dispatch_on_the_concrete_value() {
    let main = r#"
fn total(xs: Array[dyn Shape]) -> F64 {
  xs.iter().map(fn(s: dyn Shape) -> F64 { s.area() }).sum()
}
fn main() effects { Console } {
  let mixed: Array[dyn Shape] = [Circle { r: 1.0 }, Rect { w: 2.0, h: 3.0 }, Square(2.0), Dot]
  for s in mixed {
    println((s.name(), s.area()))
  }
  println(total(mixed))
  println(mixed[0])
  println(mixed)
}
"#;
    assert_eq!(
        shapes(main).unwrap(),
        "(\"circle\", 3)\n(\"rect\", 6)\n(\"blob\", 4)\n(\"blob\", 0)\n13\nCircle { r: 1 }\n\
         [Circle { r: 1 }, Rect { h: 3, w: 2 }, Square(2), Dot]\n"
    );
}

#[test]
fn every_coercion_site_accepts_an_implementation() {
    let main = r#"
struct Scene { shapes: Array[dyn Shape], focus: Option[dyn Shape] }
struct Holder[T] { item: T }
enum Slot { Filled(dyn Shape), Empty }
fn pick(big: Bool) -> dyn Shape {
  if big { Rect { w: 10.0, h: 10.0 } } else { Circle { r: 1.0 } }
}
fn early(n: Int) -> dyn Shape {
  if n > 0 { return Square(2.0) }
  Dot
}
fn boxed[S: Shape](s: S) -> dyn Shape { s }
fn id[T](x: T) -> T { x }
fn measure(s: dyn Shape) -> F64 { s.area() }
fn main() effects { Console } {
  let s: dyn Shape = Circle { r: 2.0 }
  let mut current: dyn Shape = Dot
  current = Rect { w: 4.0, h: 4.0 }
  let scene = Scene { shapes: [s, current, Dot], focus: Some(Circle { r: 1.0 }) }
  let held: Holder[dyn Shape] = Holder { item: Square(3.0) }
  let slot = Filled(Rect { w: 1.0, h: 5.0 })
  let pair: (dyn Shape, Int) = (Circle { r: 1.0 }, 3)
  let found: Option[dyn Shape] = id(Some(Dot))
  let chosen = match scene.focus { Some(f) => f, None => Dot }
  let lazy: Result[dyn Shape, String] = Ok(Rect { w: 1.0, h: 1.0 })
  let more = scene.shapes.push(Circle { r: 1.0 }).push(boxed(Rect { w: 2.0, h: 2.0 }))
  println(measure(Circle { r: 1.0 }))
  println(pick(true).area() + pick(false).area())
  println(early(1).area() + early(0).area())
  println(held.item.area())
  println(match slot { Filled(x) => x.name(), Empty => "empty" })
  println(pair.0.area() + pair.1.to_f64())
  println(found.map(fn(x: dyn Shape) -> String { x.name() }))
  println(chosen.name())
  println(lazy.map(fn(x: dyn Shape) -> F64 { x.area() }))
  println(more.len())
  let by_area = more.sort_by_key(fn(x: dyn Shape) -> F64 { x.area() })
  println(by_area.iter().map(fn(x: dyn Shape) -> String { x.name() }).collect())
  let names: Map[String, dyn Shape] = Map.new().insert("a", Circle { r: 1.0 })
  println(names.get("a").map(fn(x: dyn Shape) -> F64 { x.area() }))
}
"#;
    assert_eq!(
        shapes(main).unwrap(),
        "3\n103\n4\n9\nrect\n6\nSome(\"blob\")\ncircle\nOk(1)\n5\n\
         [\"blob\", \"circle\", \"rect\", \"circle\", \"rect\"]\nSome(3)\n"
    );
}

#[test]
fn trait_objects_satisfy_their_own_bound() {
    let main = r#"
trait Named { fn label(self: Self) -> String }
fn largest[S: Shape](xs: Array[S]) -> F64 {
  let mut best = 0.0
  for x in xs { if x.area() > best { best = x.area() } }
  best
}
fn main() effects { Console } {
  let xs: Array[dyn Shape] = [Dot, Rect { w: 3.0, h: 3.0 }, Circle { r: 1.0 }]
  println(largest(xs))
  println(largest[dyn Shape](xs))
}
"#;
    assert_eq!(shapes(main).unwrap(), "9\n9\n");
    let other = r#"
trait Named { fn label(self: Self) -> String }
fn show[S: Named](x: S) -> String { x.label() }
fn main() { let s: dyn Shape = Dot; let _ = show(s) }
"#;
    reject(other, "SHK-T007", "dyn Shape does not implement Named");
}

#[test]
fn objects_expose_only_trait_methods() {
    for (main, code, message) in [
        (
            "fn main() { let s: dyn Shape = Circle { r: 1.0 }; let _ = s.diameter() }",
            "SHK-T001",
            "no method 'diameter' on dyn Shape",
        ),
        (
            "fn main() { let s: dyn Shape = Circle { r: 1.0 }; let _ = s.r }",
            "SHK-T001",
            "not defined for dyn Shape",
        ),
        (
            "fn main() { let s: dyn Shape = Dot; let _ = match s { Dot => 1, Square(_) => 2 } }",
            "SHK-T001",
            "dyn Shape",
        ),
        (
            "fn main() { let s: dyn Shape = Circle { r: 1.0 }; let _ = s.aera() }",
            "SHK-T001",
            "did you mean 'area'",
        ),
    ] {
        reject(main, code, message);
    }
}

#[test]
fn coercion_requires_an_implementation_and_an_expected_type() {
    for (main, code, message) in [
        (
            "struct Plain {} fn main() { let _: dyn Shape = Plain {} }",
            "SHK-T007",
            "Plain does not implement Shape",
        ),
        (
            "fn main() { let _: dyn Shape = 1 }",
            "SHK-T007",
            "Int does not implement Shape",
        ),
        (
            "fn main() { let _: Array[dyn Shape] = [Dot, \"x\"] }",
            "SHK-T007",
            "String does not implement Shape",
        ),
        // Without an expected type the elements must agree, as before.
        (
            "fn main() { let _ = [Dot, Circle { r: 1.0 }] }",
            "SHK-T001",
            "expected Blob",
        ),
        // Containers are not covariant: convert each element explicitly.
        (
            "fn main() { let c = [Circle { r: 1.0 }]; let _: Array[dyn Shape] = c }",
            "SHK-T001",
            "expected dyn Shape, found Circle",
        ),
        (
            "fn f(g: fn(dyn Shape) -> F64) -> F64 { g(Dot) } fn h(c: Circle) -> F64 { c.r } fn main() { let _ = f(h) }",
            "SHK-T001",
            "expected dyn Shape, found Circle",
        ),
    ] {
        reject(main, code, message);
    }
    let explicit = r#"
fn main() effects { Console } {
  let circles = [Circle { r: 1.0 }, Circle { r: 2.0 }]
  let all: Array[dyn Shape] = circles.iter().map(fn(c: Circle) -> dyn Shape { c }).collect()
  println(all.len())
}
"#;
    assert_eq!(shapes(explicit).unwrap(), "2\n");
}

#[test]
fn object_safety_is_checked_where_dyn_is_written() {
    for (decl, message) in [
        (
            "trait Grow { fn grow(self: Self) -> Self }",
            "method 'grow' returns Self",
        ),
        (
            "trait Merge { fn merge(self: Self, other: Self) -> Int }",
            "method 'merge' takes Self in a parameter other than self",
        ),
        (
            "trait Many { fn all(self: Self) -> Array[Option[Self]] }",
            "method 'all' returns Self",
        ),
        (
            "trait Hook { fn on(self: Self, f: fn(Self) -> Int) -> Int }",
            "method 'on' takes Self",
        ),
        (
            "trait Source { type Item; fn read(self: Self) -> Self.Item }",
            "associated type 'Item'",
        ),
    ] {
        let name = decl.split_whitespace().nth(1).unwrap();
        for use_site in [
            format!("fn f(x: dyn {name}) {{}}"),
            format!("struct Keep {{ x: Array[dyn {name}] }}"),
            format!("fn main() {{ let _: Option[dyn {name}] = None }}"),
        ] {
            let err = run(&format!("{decl}\n{use_site}")).unwrap_err();
            assert_eq!(err.code, "SHK-T007", "{decl} {use_site}: {err:?}");
            assert!(
                err.message.contains(message) && err.message.contains("cannot be used as dyn"),
                "{decl} {use_site}: {err:?}"
            );
        }
        // The trait itself stays usable through generics.
        check_only(&format!("{decl}\nfn f[T: {name}](x: T) {{}}")).unwrap();
    }
    for (ty, code, message) in [
        ("dyn Send", "SHK-T007", "dyn requires a declared trait"),
        (
            "dyn Circle",
            "SHK-T007",
            "dyn requires a trait, found type 'Circle'",
        ),
        ("dyn Missing", "SHK-N001", "unknown trait 'Missing'"),
        (
            "dyn Shape + Shape",
            "SHK-T007",
            "only Send and Sync may follow",
        ),
        (
            "dyn Shape + Send + Send",
            "SHK-T007",
            "duplicate trait bound",
        ),
    ] {
        reject(&format!("fn f(x: {ty}) {{}}"), code, message);
    }
}

#[test]
fn equality_ordering_and_codecs_are_rejected() {
    for (main, code, message) in [
        (
            "fn main() { let a: dyn Shape = Dot; let b: dyn Shape = Dot; let _ = a == b }",
            "SHK-T001",
            "a trait object promises no equality",
        ),
        (
            "fn main() { let a: dyn Shape = Dot; let _ = a == Dot }",
            "SHK-T001",
            "a trait object promises no equality",
        ),
        (
            "fn main() { let xs: Array[dyn Shape] = [Dot]; let _ = xs.contains(Dot) }",
            "SHK-T001",
            "a trait object promises no equality",
        ),
        (
            "struct Scene { s: Array[dyn Shape] } fn main() { let a = Scene { s: [] }; let _ = a == a }",
            "SHK-T001",
            "operator 'equality' is not defined for Scene",
        ),
        (
            "fn main() { let a: dyn Shape = Dot; let _ = a < a }",
            "SHK-T001",
            "'<' is not defined for dyn Shape",
        ),
        (
            "fn main() { let xs: Array[dyn Shape] = [Dot]; let _ = Json.encode(xs) }",
            "SHK-T011",
            "trait objects cannot be serialized",
        ),
        (
            "fn main() { let _: Result[dyn Shape, String] = Json.decode(\"{}\") }",
            "SHK-T011",
            "trait objects cannot be serialized",
        ),
    ] {
        reject(main, code, message);
    }
    // `format` shows a trait object as println does (ADR 0123).
    assert_eq!(
        shapes("fn main() effects { Console } { let s: dyn Shape = Dot; println(format(\"{}|{:?}\", s, s)); println(s) }")
            .unwrap(),
        "Dot|Dot\nDot\n"
    );
    for key in ["Map[dyn Shape, Int]", "Set[dyn Shape]"] {
        reject(
            &format!("fn f(x: {key}) {{}}"),
            "SHK-T008",
            "found dyn Shape",
        );
    }
}

#[test]
fn affine_values_cannot_hide_in_trait_objects() {
    let decl = "affine struct Ticket { id: Int }
        impl Shape for Ticket {
          fn area(self: Self) -> F64 { 0.0 }
          fn name(self: Self) -> String { \"ticket\" }
        }";
    for main in [
        "fn main() { let _: dyn Shape = Ticket { id: 1 } }",
        "fn f(s: dyn Shape) {} fn main() { f(Ticket { id: 1 }) }",
        "fn main() { let _: Array[dyn Shape] = [Dot, Ticket { id: 1 }] }",
        "fn g[S: Shape](s: S) -> dyn Shape { s } fn main() { let _ = g(Ticket { id: 1 }) }",
    ] {
        let err = shapes(&format!("{decl}\n{main}")).unwrap_err();
        assert_eq!(err.code, "SHK-T013", "{main}: {err:?}");
        assert!(err.message.contains("affine"), "{main}: {err:?}");
    }
    // A trait object is copyable: it can be used twice and stored in loops.
    let reuse = "fn main() effects { Console } {
        let s: dyn Shape = Square(2.0)
        let xs: Array[dyn Shape] = [s, s]
        let mut n = 0.0
        for x in xs { n = n + x.area() }
        println(n + s.area())
    }";
    assert_eq!(shapes(reuse).unwrap(), "12\n");
}

#[test]
fn send_and_sync_are_promised_explicitly() {
    let decl = "struct Lazy { f: fn() -> F64 }
        impl Shape for Lazy {
          fn area(self: Self) -> F64 { (self.f)() }
          fn name(self: Self) -> String { \"lazy\" }
        }
        async fn measure(s: dyn Shape + Send + Sync) -> F64 effects { Async } { s.area() }
        async fn plain(s: dyn Shape) -> F64 effects { Async } { s.area() }";
    let ok = "async fn main() effects { Async, Console } {
        let a: dyn Shape + Send + Sync = Circle { r: 1.0 }
        let b: dyn Shape + Sync + Send = Rect { w: 2.0, h: 2.0 }
        let weaker: dyn Shape + Send = a
        let plain_one: dyn Shape = weaker
        println(await Task.join(measure(a), measure(b)))
        println(plain_one.area())
    }";
    assert_eq!(shapes(&format!("{decl}\n{ok}")).unwrap(), "[3, 4]\n3\n");
    for (main, message) in [
        (
            "fn main() { let _: dyn Shape + Send = Lazy { f: fn() -> F64 { 1.0 } } }",
            "Lazy does not implement Send",
        ),
        (
            "fn main() { let _: dyn Shape + Sync = Lazy { f: fn() -> F64 { 1.0 } } }",
            "Lazy does not implement Sync",
        ),
        (
            "async fn main() effects { Async } { let s: dyn Shape = Dot; let _ = await Task.join(plain(s), plain(s)) }",
            "dyn Shape does not implement Send",
        ),
        (
            "async fn main() effects { Async } { let s: dyn Shape + Send = Dot; let _ = await Task.join(plain(s), plain(s)) }",
            "dyn Shape + Send does not implement Sync",
        ),
        (
            "fn need[T: Send](x: T) {} fn main() { let s: dyn Shape = Dot; need(s) }",
            "dyn Shape does not implement Send",
        ),
    ] {
        let err = shapes(&format!("{decl}\n{main}")).unwrap_err();
        assert_eq!(err.code, "SHK-T007", "{main}: {err:?}");
        assert!(err.message.contains(message), "{main}: {err:?}");
    }
    // Markers can be dropped, never added.
    let err = shapes(&format!(
        "{decl}\nfn main() {{ let a: dyn Shape = Dot; let _: dyn Shape + Send = a }}"
    ))
    .unwrap_err();
    assert_eq!(err.code, "SHK-T001");
    assert!(
        err.message
            .contains("expected dyn Shape + Send, found dyn Shape")
    );
}

#[test]
fn effects_and_generic_impls_follow_the_trait() {
    let src = r#"
trait Report { fn report(self: Self) -> Int effects { Console } }
trait Count { fn count(self: Self) -> Int }
struct Samples { xs: Array[Int] }
struct Group[T] { item: T }
impl Report for Samples {
  fn report(self: Self) -> Int effects { Console } { println(self.xs); self.xs.len() }
}
impl Count for Samples { fn count(self: Self) -> Int { self.xs.len() } }
impl[T: Count] Count for Group[T] { fn count(self: Self) -> Int { self.item.count() + 1 } }
fn main() effects { Console } {
  let r: dyn Report = Samples { xs: [1, 2] }
  println(r.report())
  let cs: Array[dyn Count] = [Samples { xs: [] }, Group { item: Samples { xs: [1] } }, Group { item: Group { item: Samples { xs: [] } } }]
  println(cs.iter().map(fn(c: dyn Count) -> Int { c.count() }).collect())
}
"#;
    assert_eq!(run(src).unwrap(), "[1, 2]\n2\n[0, 2, 2]\n");
    let pure = src.replace(
        "fn main() effects { Console } {",
        "fn quiet(r: dyn Report) -> Int { r.report() }\nfn main() effects { Console } {",
    );
    assert_eq!(run(&pure).unwrap_err().code, "SHK-E001");
    // The constrained impl requires its argument to implement Count.
    let missing = src.replace(
        "Group { item: Group { item: Samples { xs: [] } } }]",
        "Group { item: 1 }]",
    );
    let err = run(&missing).unwrap_err();
    assert_eq!(err.code, "SHK-T007", "{err:?}");
    assert!(err.message.contains("Group[Int] does not implement Count"));
}

#[test]
fn dyn_is_contextual_and_formats_stably() {
    // Existing identifiers, parameters and type names spelled dyn still work.
    let src = r#"
struct dyn { value: Int }
fn get(dyn: dyn) -> Int { dyn.value }
fn main() effects { Console } {
  let dyn = dyn { value: 4 }
  println(get(dyn))
}
"#;
    assert_eq!(run(src).unwrap(), "4\n");
    let param =
        "fn same[dyn](x: dyn) -> dyn { x }\nfn main() effects { Console } { println(same(1)) }";
    assert_eq!(run(param).unwrap(), "1\n");
    let typed = "trait Shape { fn area(self: Self) -> F64 }\nstruct S {\n  a: dyn\n  b: Int\n}\nstruct dyn {}\n";
    check_only(typed).unwrap();
    let messy = "trait   Shape{fn area(self:Self)->F64}\nfn total(xs:Array[ dyn   Shape+Send ],f:fn(dyn Shape)->F64)->Option[dyn Shape]{None}\n";
    let formatted = format_source(messy).unwrap();
    assert_eq!(
        formatted,
        "trait Shape { fn area(self: Self) -> F64 }\nfn total(xs: Array[dyn Shape + Send], f: fn(dyn Shape) -> F64) -> Option[dyn Shape] { None }\n"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);
    check_only(&formatted).unwrap();
}

#[test]
fn imported_traits_keep_their_visibility() {
    let api = r#"
pub trait Shape { fn area(self: Self) -> F64 }
trait Hidden { fn secret(self: Self) -> Int }
pub struct Square { pub side: F64 }
impl Shape for Square { fn area(self: Self) -> F64 { self.side * self.side } }
impl Hidden for Square { fn secret(self: Self) -> Int { 7 } }
pub type Leak = dyn Hidden
pub fn make() -> dyn Hidden { Square { side: 1.0 } }
pub fn leak() -> Leak { Square { side: 2.0 } }
pub fn inside() -> Int { make().secret() }
pub fn make_shape() -> dyn Shape { Square { side: 3.0 } }
"#;
    let load_with = |main: &str| {
        load(main, |name, _| {
            assert_eq!(name, "geo");
            Ok(api.to_owned())
        })
    };
    let main = r#"
import geo
struct Disk { r: F64 }
impl geo.Shape for Disk { fn area(self: Self) -> F64 { 3.0 * self.r * self.r } }
fn main() effects { Console } {
  let xs: Array[dyn geo.Shape] = [geo.Square { side: 2.0 }, Disk { r: 1.0 }]
  println(xs.iter().map(fn(s: dyn geo.Shape) -> F64 { s.area() }).collect())
  let s: dyn geo.Shape = Disk { r: 2.0 }
  println(s)
}
"#;
    let program = load_with(main).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "[4, 3]\nDisk { r: 2 }\n");
    let err = load_with("import geo\nfn f(x: dyn geo.Hidden) {}").unwrap_err();
    assert_eq!(err.code, "SHK-N004", "{err:?}");
    // A private trait that leaks through a public signature, an inferred
    // binding or a public alias keeps its methods private.
    for main in [
        "import geo\nfn main() { let _ = geo.make().secret() }",
        "import geo\nfn main() { let x = geo.make(); let _ = x.secret() }",
        "import geo\nfn main() { let x: geo.Leak = geo.leak(); let _ = x.secret() }",
        "import geo\nfn main() { let xs = [geo.make()]; for x in xs { let _ = x.secret() } }",
        "import geo\nfn peek(x: geo.Leak) -> Int { x.secret() }\nfn main() {}",
    ] {
        let program = load_with(main).unwrap();
        let err = check(&program).err().unwrap_or_else(|| panic!("{main}"));
        assert_eq!(err.code, "SHK-N004", "{main}: {err:?}");
        assert!(
            err.message.contains("method 'secret' is private"),
            "{main}: {err:?}"
        );
    }
    // The declaring module may still call them, and public traits work
    // through the same leaked values.
    let program = load_with(
        "import geo\nfn main() effects { Console } { println(geo.inside()); println(geo.make_shape().area()) }",
    )
    .unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "7\n9\n");
    let program = load_with("import geo\nfn f(x: dyn geo.Shape) -> Int { x }").unwrap();
    let err = check(&program).err().unwrap();
    assert!(err.message.contains("dyn geo.Shape"), "{err:?}");
}

#[test]
fn branches_join_in_any_order_and_keep_common_markers() {
    // An arm that is a trait object draws in the arms before it as well.
    let main = r#"
fn pick(n: Int, s: dyn Shape) -> String {
  let m = match n {
    0 => Circle { r: 1.0 },
    1 => Rect { w: 1.0, h: 1.0 },
    _ => s,
  }
  m.name()
}
fn either(c: Bool, a: dyn Shape + Send, b: dyn Shape) -> String {
  let x = if c { a } else { b }
  let y = match c {
    true => Dot,
    false => a,
  }
  x.name() + y.name()
}
fn shared(c: Bool, a: dyn Shape + Send + Sync, b: dyn Shape + Sync) -> F64 {
  let z = match c {
    true => a,
    false => b,
  }
  let keep: dyn Shape + Sync = z
  keep.area()
}
fn main() effects { Console } {
  let s: dyn Shape = Square(1.0)
  println([pick(0, s), pick(1, s), pick(2, s)])
  let a: dyn Shape + Send = Circle { r: 1.0 }
  println([either(true, a, s), either(false, a, s)])
  let b: dyn Shape + Send + Sync = Rect { w: 2.0, h: 2.0 }
  let c: dyn Shape + Sync = Dot
  println([shared(true, b, c), shared(false, b, c)])
}
"#;
    assert_eq!(
        shapes(main).unwrap(),
        "[\"circle\", \"rect\", \"blob\"]\n[\"circleblob\", \"blobcircle\"]\n[4, 0]\n"
    );
    for (main, code, message) in [
        // The joined object keeps only the promises every branch makes.
        (
            "fn f(c: Bool, a: dyn Shape + Send, b: dyn Shape) -> dyn Shape + Send { match c { true => a, false => b } }",
            "SHK-T001",
            "expected dyn Shape + Send, found dyn Shape",
        ),
        (
            "fn f(c: Bool, a: dyn Shape + Send, b: dyn Shape) -> F64 { let x = if c { a } else { b }; let y: dyn Shape + Send = x; y.area() }",
            "SHK-T001",
            "expected dyn Shape + Send, found dyn Shape",
        ),
        // Every other arm must still implement the trait.
        (
            "struct Plain {} fn f(n: Int, s: dyn Shape) -> F64 { let m = match n { 0 => Plain {}, _ => s }; m.area() }",
            "SHK-T007",
            "Plain does not implement Shape",
        ),
        // Without a trait object the arms must agree, as before.
        (
            "fn f(n: Int) -> Int { let m = match n { 0 => Dot, _ => Circle { r: 1.0 } }; 1 }",
            "SHK-T001",
            "expected Blob, found Circle",
        ),
    ] {
        reject(main, code, message);
    }
    let other = r#"
trait Named { fn label(self: Self) -> String }
fn f(c: Bool, a: dyn Shape, b: dyn Named) -> Int { let _ = if c { a } else { b }; 1 }
"#;
    reject(other, "SHK-T001", "expected dyn Shape, found dyn Named");
}

#[test]
fn generic_results_prefer_the_types_their_arguments_fix() {
    let main = r#"
fn first[T](xs: Array[T]) -> T { xs[0] }
fn choose[T](c: Bool, a: T, b: T) -> T { if c { a } else { b } }
fn wrap(xs: Array[Circle]) -> dyn Shape { first(xs) }
fn main() effects { Console } {
  let circles = [Circle { r: 1.0 }, Circle { r: 2.0 }]
  println(wrap(circles).area())
  let s: dyn Shape = first(circles)
  let picked: dyn Shape = choose(false, Circle { r: 1.0 }, Rect { w: 2.0, h: 3.0 })
  let some: Option[dyn Shape] = Some(Dot)
  let mapped: dyn Shape = circles.iter().map(fn(c: Circle) -> Circle { c }).collect()[1]
  let joined: Array[dyn Shape] = [first(circles), choose(true, Dot, Square(1.0))]
  println([s.area(), picked.area(), some.map(fn(x: dyn Shape) -> F64 { x.area() }).unwrap_or(9.0), mapped.area()])
  println(joined.iter().map(fn(x: dyn Shape) -> String { x.name() }).collect())
}
"#;
    assert_eq!(
        shapes(main).unwrap(),
        "3\n[3, 6, 0, 12]\n[\"circle\", \"blob\"]\n"
    );
    for (main, code, message) in [
        (
            "struct Plain {} fn main() { let _: Option[dyn Shape] = Some(Plain {}) }",
            "SHK-T007",
            "Plain does not implement Shape",
        ),
        (
            "struct Plain {} fn first[T](xs: Array[T]) -> T { xs[0] } fn main() { let _: dyn Shape = first([Plain {}]) }",
            "SHK-T007",
            "Plain does not implement Shape",
        ),
        // A failed attempt leaves no trace: the retry reports its own error.
        (
            "fn first[T](xs: Array[T]) -> T { xs[0] } fn main() { let c = [Circle { r: 1.0 }]; let _: dyn Shape = first(c, 1) }",
            "SHK-T002",
            "",
        ),
    ] {
        reject(main, code, message);
    }
}

#[test]
fn fresh_builder_chains_fill_trait_object_collections() {
    let main = r#"
fn names(xs: Array[dyn Shape]) -> Array[String] {
  xs.iter().map(fn(x: dyn Shape) -> String { x.name() }).collect()
}
fn main() effects { Console } {
  let m: Map[Int, dyn Shape] = Map.new().insert(1, Circle { r: 1.0 }).insert(2, Dot)
  let xs: Array[dyn Shape] = [].push(Circle { r: 1.0 }).push(Rect { w: 1.0, h: 2.0 })
  let ys: Array[dyn Shape] = [Dot].push(Circle { r: 1.0 }).concat([Rect { w: 1.0, h: 1.0 }])
  let d: Deque[dyn Shape] = Deque.new().push_back(Dot).push_front(Circle { r: 1.0 })
  println(m.get(1).map(fn(x: dyn Shape) -> String { x.name() }))
  println(names(xs))
  println(names(ys))
  println(names(d.iter().collect()))
  println(names([].push(Dot).push(Rect { w: 1.0, h: 1.0 })))
}
"#;
    assert_eq!(
        shapes(main).unwrap(),
        "Some(\"circle\")\n[\"circle\", \"rect\"]\n[\"blob\", \"circle\", \"rect\"]\n[\"circle\", \"blob\"]\n[\"blob\", \"rect\"]\n"
    );
    // Existing containers keep their element type: no covariance.
    for main in [
        "fn main() { let cs = [Circle { r: 1.0 }]; let _: Array[dyn Shape] = cs.push(Dot) }",
        "fn main() { let cs = [Circle { r: 1.0 }]; let _: Array[dyn Shape] = cs.push(Circle { r: 2.0 }) }",
        "fn main() { let cs = [Circle { r: 1.0 }]; let _: Array[dyn Shape] = cs.push(Circle { r: 2.0 }).push(Dot) }",
        "struct Bag { cs: Array[Circle] } fn main() { let b = Bag { cs: [] }; let _: Array[dyn Shape] = b.cs.push(Dot) }",
        "fn main() { let m = Map.new().insert(1, Dot); let _: Map[Int, dyn Shape] = m.insert(2, Dot) }",
    ] {
        let err = shapes(main).unwrap_err();
        assert_eq!(err.code, "SHK-T001", "{main}: {err:?}");
    }
}

#[test]
fn bounded_generics_fall_back_to_concrete_type_before_coercing_to_dyn() {
    let main = r#"
trait Named { fn label(self: Self) -> String }
impl Named for Circle { fn label(self: Self) -> String { "circle-label" } }
fn inspect[T: Named](x: T) -> T { x }
fn send_id[T: Send](x: T) -> T { x }

fn main() effects { Console } {
  let a: dyn Shape = inspect(Circle { r: 1.0 })
  let b: dyn Shape = send_id(Circle { r: 2.0 })
  println(a.name())
  println(b.area())
}
"#;
    assert_eq!(shapes(main).unwrap(), "circle\n12\n");
}
