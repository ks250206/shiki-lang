//! Regression tests for Batch 5 core language, effects, concurrency, and memory fixes:
//! #261, #277, #291, #293, #294, #296, #297, #298, #313, #323, #327.

use shiki_interpreter::check;
use shiki_syntax::{Diagnostic, Fallible, format_source, parse};

fn run(source: &str) -> Fallible<String> {
    let program = parse(source)?;
    let checked = check(&program)?;
    let mut out = Vec::new();
    checked.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

fn diagnose(source: &str) -> Diagnostic {
    parse(source)
        .and_then(|p| check(&p).map(|_| ()))
        .expect_err(source)
}

#[test]
fn recursive_codec_shapes_release_memory_on_drop_261() {
    let src = r#"
struct Node { value: Int, next: Option[Node] }
struct Alpha { name: String, beta: Option[Beta] }
struct Beta { count: Int, alpha: Option[Alpha] }
enum Tree { Leaf(Int), Branch(Array[Tree]) }

fn main() effects { Console } {
    let n = Node { value: 1, next: Some(Node { value: 2, next: None }) }
    let jn = Json.encode(n).unwrap()
    let dn: Node = Json.decode(jn).unwrap()
    let a = Alpha {
        name: "a",
        beta: Some(Beta { count: 3, alpha: Some(Alpha { name: "b", beta: None }) }),
    }
    let ja = Json.encode(a).unwrap()
    let da: Alpha = Json.decode(ja).unwrap()
    let t = Tree.Branch([Tree.Leaf(1), Tree.Branch([Tree.Leaf(2)])])
    let jt = Json.encode(t).unwrap()
    let dt: Tree = Json.decode(jt).unwrap()
    println(format("{} {} {}", dn == n, da == a, dt == t))
}
"#;
    let program = parse(src).unwrap();
    // Simulate repeated LSP re-checks of a file with recursive and mutually
    // recursive types: every check's named shape cells must drop cleanly.
    let mut all_weaks = Vec::new();
    for i in 0..8 {
        let checked = check(&program).unwrap();
        let weaks = checked.codec_named_weak();
        assert!(
            weaks.len() >= 3,
            "expected recursive named shapes (Node, Alpha, Tree), got {}",
            weaks.len()
        );
        for w in &weaks {
            assert_eq!(
                w.strong_count(),
                1,
                "cell should have exactly 1 strong owner"
            );
        }
        if i == 0 {
            let mut out = Vec::new();
            checked.run(&mut out).unwrap();
            assert_eq!(String::from_utf8(out).unwrap(), "true true true\n");
        }
        drop(checked);
        for w in &weaks {
            assert_eq!(
                w.strong_count(),
                0,
                "recursive codec shape leaked after dropping Checked"
            );
            assert!(w.upgrade().is_none());
        }
        all_weaks.extend(weaks);
    }
    assert!(all_weaks.iter().all(|w| w.upgrade().is_none()));
}

#[test]
fn async_host_ops_without_await_report_shk_e002_277() {
    for src in [
        "fn main() { let _ = Clock.now_millis() }",
        "fn main() { let _ = Clock.monotonic_nanos() }",
        "fn main() { let _ = Fs.read_text(\"a.txt\") }",
        "fn main() { let _ = Http.get(\"https://example.com\") }",
        "fn main() { Task.sleep(1) }",
        "fn main() { let _ = Env.get(\"HOME\") }",
        "fn main() { let _ = Uuid.v4() }",
        "fn main() { let _ = Random.bytes(4) }",
        "fn main() { let _ = Gc.heap() }",
    ] {
        let d = diagnose(src);
        assert_eq!(d.code, "SHK-E002", "{src}: {d:?}");
        assert!(
            d.message.contains("await "),
            "{src}: expected await hint, got: {}",
            d.message
        );
    }
    // Truly unknown members still report SHK-N001.
    let unknown = diagnose("fn main() { let _ = Clock.nonexistent() }");
    assert_eq!(unknown.code, "SHK-N001", "{unknown:?}");

    // A user type named `Fs` is not hijacked by the async host op check.
    let user_enum =
        diagnose("enum Fs { Local(String) }\nfn main() { let _ = Fs.read_text(\"a\") }");
    assert_eq!(user_enum.code, "SHK-N001", "{user_enum:?}");
}

#[test]
fn explicit_generic_function_value_with_witnesses_291() {
    let src = r#"
trait Zero {
    fn zero() -> Self
}
struct Counter { n: Int }
impl Zero for Counter {
    fn zero() -> Counter { Counter { n: 0 } }
}
fn make_default[T: Default]() -> T { T.default() }
fn make_zero[T: Zero]() -> T { T.zero() }
fn add_two[T: Add[T, Output = T]](a: T, b: T) -> T { a + b }

fn main() effects { Console } {
    let f = make_default[Int]
    let g = make_default[String]
    let h = make_zero[Counter]
    let add_u8 = add_two[U8]
    println(format("{} '{}' {} {}", f(), g(), h().n, add_u8(200u8, 55u8)))
}
"#;
    assert_eq!(run(src).unwrap(), "0 '' 0 255\n");

    // Verify fixed-width overflow witness is actually threaded through `add_two[U8]`.
    let overflow = r#"
fn add_two[T: Add[T, Output = T]](a: T, b: T) -> T { a + b }
fn main() {
    let add_u8 = add_two[U8]
    let _ = add_u8(200u8, 100u8)
}
"#;
    let err = run(overflow).unwrap_err();
    assert_eq!(err.code, "SHK-R001", "{err:?}");
}

#[test]
fn dyn_trait_object_display_supertrait_293() {
    let src = r##"
trait Label: Display {
    fn tag(self: Self) -> String
}
struct Item { name: String }
impl Display for Item {
    fn to_string(self: Self) -> String { "Item(" + self.name + ")" }
}
impl Label for Item {
    fn tag(self: Self) -> String { "#" + self.name }
}

fn show(x: dyn Label) effects { Console } {
    println(x.tag())
    println(x.to_string())
    println(x)
    println(format("fmt={}", x))
}

fn main() effects { Console } {
    let item: dyn Label = Item { name: "alpha" }
    show(item)
}
"##;
    assert_eq!(
        run(src).unwrap(),
        "#alpha\nItem(alpha)\nItem(alpha)\nfmt=Item(alpha)\n"
    );

    // Non-object-safe standard supertraits (Ord, Eq) must NOT be satisfied by dyn Trait.
    let bad_ord = diagnose(
        r#"
trait Keyed: Ord { fn key(self: Self) -> Int }
@derive(Eq, Ord)
struct A { v: Int }
@derive(Eq, Ord)
struct B { s: String }
impl Keyed for A { fn key(self: Self) -> Int { self.v } }
impl Keyed for B { fn key(self: Self) -> Int { 0 } }
fn lt[T: Ord](a: T, b: T) -> Bool { a < b }
fn main() {
    let x: dyn Keyed = A { v: 1 }
    let y: dyn Keyed = B { s: "b" }
    let _ = lt(x, y)
}
"#,
    );
    assert_eq!(bad_ord.code, "SHK-T007", "{bad_ord:?}");
}

#[test]
fn inherent_methods_with_static_trait_bounds_294() {
    let src = r#"
trait Zero {
    fn zero() -> Self
}
impl Zero for Int {
    fn zero() -> Int { 0 }
}
struct Factory {}
impl Factory {
    fn make[T: Default](self: Factory) -> T { T.default() }
    fn zero_of[T: Zero](self: Factory) -> T { T.zero() }
}
struct Holder[T] { v: T }
impl[T: Default] Holder[T] {
    fn reset(self: Holder[T]) -> Holder[T] { Holder { v: T.default() } }
}

fn main() effects { Console } {
    let f = Factory {}
    let n: Int = f.make[Int]()
    let s: String = f.make[String]()
    let z: Int = f.zero_of[Int]()
    let h = Holder { v: 42 }.reset()
    println(format("{} '{}' {} {}", n, s, z, h.v))
}
"#;
    assert_eq!(run(src).unwrap(), "0 '' 0 0\n");
}

#[test]
fn bool_and_user_ord_tuple_ordering_operators_296() {
    let src = r#"
@derive(Eq)
struct Rev { v: Int }
impl Ord for Rev {
    fn cmp(self: Self, other: Rev) -> Int {
        if self.v > other.v { -1 } else if self.v < other.v { 1 } else { 0 }
    }
}
fn min2[T: Ord](a: T, b: T) -> T { if a < b { a } else { b } }

fn main() effects { Console } {
    println(format(
        "{} {} {} {} {} {}",
        min2(true, false),
        false < true,
        true > false,
        true <= false,
        (1, false) < (1, true),
        (Rev { v: 2 }, 0) < (Rev { v: 1 }, 0)
    ))
    println(format(
        "{} {} {}",
        (0, Rev { v: 1 }) <= (0, Rev { v: 1 }),
        (0, Rev { v: 1 }) > (0, Rev { v: 2 }),
        (Rev { v: 2 }, false) >= (Rev { v: 2 }, true)
    ))
}
"#;
    assert_eq!(
        run(src).unwrap(),
        "false true true false true true\ntrue true false\n"
    );
}

#[test]
fn explicit_type_args_accept_tuple_and_dyn_trait_297() {
    let src = r#"
trait Show {
    fn show(self: Self) -> String
}
struct Tag { s: String }
impl Show for Tag {
    fn show(self: Self) -> String { self.s }
}
struct Boxed[T] { v: T }
impl[T] Boxed[T] {
    fn of(v: T) -> Boxed[T] { Boxed { v: v } }
    fn map[U](self: Self, f: fn(T) -> U) -> Boxed[U] { Boxed { v: f(self.v) } }
}
fn id[T](x: T) -> T { x }

fn main() effects { Console } {
    let ft = id[(Int, String)]
    let fd = id[dyn Show]
    let b1 = Boxed[(Int, String)].of((1, "a"))
    let t: dyn Show = Tag { s: "ok" }
    let b2 = Boxed[dyn Show].of(t)
    let b3 = Boxed.of(7).map[(Int, String)](fn(n: Int) { (n, "x") })
    println(format("{} {} {} {} {}", ft((1, "hi")), fd(Tag { s: "dyn" }).show(), b1.v, b2.v.show(), b3.v))
}
"#;
    assert_eq!(
        run(src).unwrap(),
        "(1, \"hi\") dyn (1, \"a\") ok (7, \"x\")\n"
    );

    let bad =
        diagnose("trait Show { fn show(self: Self) -> String }\nfn main() { let x = dyn Show }");
    assert_eq!(bad.code, "SHK-T001", "{bad:?}");
}

#[test]
fn pipeline_supports_explicit_type_args_closures_and_field_closures_298() {
    let src = r#"
const K: Int = 1
fn id[T](x: T) -> T { x }
fn pair_arr(x: Int) -> Array[Int] { [x, x + 1] }
struct Inner { inc: fn(Int) -> Int }
struct S { f: fn(Int) -> Int, add: fn(Int, Int) -> Int, inner: Inner }

fn main() effects { Console } {
    let a = 5 |> id[Int]
    let b = 5 |> fn(x: Int) { x + 1 }
    let s = S {
        f: fn(x: Int) { x * 2 },
        add: fn(x: Int, y: Int) { x + y },
        inner: Inner { inc: fn(x: Int) { x + 10 } },
    }
    let c = 5 |> s.f
    let d = 5 |> s.add(3)
    let e = 5 |> s.inner.inc
    let p = 5 |> (fn(x: Int) { x * 3 })
    let i = 1
    let idx_local = 5 |> pair_arr[i]
    let idx_const = 5 |> pair_arr[K]
    println(format("{} {} {} {} {} {} {} {}", a, b, c, d, e, p, idx_local, idx_const))
}
"#;
    let formatted = format_source(src).unwrap();
    assert_eq!(formatted, format_source(&formatted).unwrap());
    for code in [src, &formatted] {
        assert_eq!(run(code).unwrap(), "5 6 10 8 15 15 6 6\n");
    }
}

#[test]
fn nested_timeout_inside_outer_defer_gets_cleanup_grace_313() {
    let src = r#"
async fn inner() -> Int effects { Async, Clock, Console } {
    defer {
        let mut s = 0
        for i in 0..<50 { s = s + i }
        println(s)
    }
    await Task.sleep(100)
    1
}

async fn outer() -> Int effects { Async, Clock, Console } {
    defer {
        let _ = await Task.timeout(5, inner())
    }
    await Task.sleep(100)
    2
}

async fn main() effects { Async, Clock, Console } {
    let _ = await Task.timeout(10, outer())
}
"#;
    assert_eq!(run(src).unwrap(), "1225\n");
}

#[test]
fn task_all_worker_closure_accepts_async_method_323() {
    let src = r#"
struct Item { v: Int }
impl Item {
    async fn dbl(self: Self) -> Int effects { Async, Clock } {
        await Task.sleep(0)
        self.v * 2
    }
}

async fn main() effects { Async, Clock, Console } {
    let items = [Item { v: 1 }, Item { v: 2 }, Item { v: 3 }]
    let out = await Task.all(items, 2, fn(b: Item) { b.dbl() })
    println(out)
}
"#;
    assert_eq!(run(src).unwrap(), "[2, 4, 6]\n");
}

#[test]
fn function_return_type_with_effects_parenthesized_and_adr0050_327() {
    let src = r#"
effect Get() -> Int

fn make_adder_paren(k: Int) -> (fn(Int) -> Int effects { Get }) {
    fn(x: Int) effects { Get } { x + k + Get() }
}

// ADR 0050: unparenthesized `-> fn(...) -> ... effects { Console }` attaches
// `effects { Console }` to the outer declaration (and outer callback).
fn make_pure_logging(k: Int) -> fn(Int) -> Int effects { Console } {
    println("pure")
    fn(x: Int) { x + k }
}

fn make_both(k: Int) -> (fn(Int) -> Int effects { Get }) effects { Console } {
    println("both")
    fn(x: Int) effects { Get } { x + k + Get() }
}

fn call_cb(h: fn(Int) -> fn(Int) -> Int effects { Console }) -> Int effects { Console } {
    let inner = h(3)
    inner(7)
}

fn main() effects { Console } {
    let b = make_adder_paren(20)
    let c = make_pure_logging(3)
    let d = make_both(4)
    let r = Get.handle(fn() effects { Get } { b(2) + d(5) }, fn() { 100 })
    let cb = call_cb(make_pure_logging)
    println(format("{} {} {}", c(7), r, cb))
}
"#;
    let formatted = format_source(src).unwrap();
    assert_eq!(formatted, format_source(&formatted).unwrap());
    for code in [src, &formatted] {
        assert_eq!(run(code).unwrap(), "pure\nboth\npure\n10 231 10\n");
    }
}
