//! Allocation-free functions (ADR 0106): `@no_alloc` bodies, the callees
//! they reach, trait methods and the annotated standard library kernels.
use shiki_interpreter::{check, diagnostics};
use shiki_syntax::load;
use std::io::ErrorKind;

fn run(src: &str) -> Result<String, (String, String)> {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into()))
        .map_err(|e| (e.code.to_string(), e.message))?;
    let mut out = Vec::new();
    check(&program)
        .map_err(|e| (e.code.to_string(), e.message))?
        .run(&mut out)
        .map_err(|e| (e.code.to_string(), e.message))?;
    Ok(String::from_utf8(out).unwrap())
}

/// The SHK-T014 message for `src`, and the source text at its span.
fn rejected(src: &str) -> (String, String) {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let Err(error) = check(&program) else {
        panic!("accepted:\n{src}");
    };
    assert_eq!(error.code, "SHK-T014", "{}\n{src}", error.message);
    let at = src[error.span.start..error.span.end].to_string();
    (error.message, at)
}

#[test]
fn allocation_free_kernels_check_and_run_unchanged() {
    let src = r#"
struct Grid {
  rows: Int,
  cols: Int,
  data: Array[F64],
}

impl Grid {
  @no_alloc
  pub fn at(self: Self, r: Int, c: Int) -> F64 { self.data[r * self.cols + c] }
}

trait Shape {
  @no_alloc
  fn area(self: Self) -> F64
  fn name(self: Self) -> String
}

struct Circle { r: F64 }

impl Shape for Circle {
  @no_alloc
  fn area(self: Self) -> F64 { 3.0 * self.r * self.r }
  fn name(self: Self) -> String { "circle" }
}

// A bound and a trait object dispatch to @no_alloc implementations.
@no_alloc
fn total[T: Shape](a: T, b: T) -> F64 { a.area() + b.area() }

@no_alloc
fn dynamic(s: dyn Shape) -> F64 { s.area() }

// Inferred: no attribute, but neither allocates.
fn square(x: F64) -> F64 { x * x }

// Mutual recursion allocates nothing on the heap.
@no_alloc
fn even(n: Int) -> Bool { if n == 0 { true } else { odd(n - 1) } }
fn odd(n: Int) -> Bool { if n == 0 { false } else { even(n - 1) } }

@no_alloc
pub fn dot(a: Array[F64], b: Array[F64]) -> F64
  requires a.len() == b.len()
{
  let mut s = 0.0
  for i in 0..<a.len() {
    s += a[i] * b[i]
  }
  assert s == s
  s
}

@no_alloc
fn norm(xs: Array[F64]) -> F64 {
  let mut m = 0.0
  for x in xs { m = m.max(x.abs()) }
  square(m).sqrt()
}

// Reading and returning existing heap values is not an allocation.
@no_alloc
fn pick(a: String, b: String, first: Bool) -> String { if first { a } else { b } }

@no_alloc
fn first_or(xs: Array[Array[Int]], o: Option[Int]) -> Int {
  let row = xs[0]
  match o {
    Some(n) => n + row.len(),
    None => row[0],
  }
}

fn main() effects { Console } {
  let g = Grid { rows: 2, cols: 2, data: [1.0, 2.0, 3.0, 4.0] }
  println(g.at(1, 0))
  println(total(Circle { r: 1.0 }, Circle { r: 2.0 }))
  println(dynamic(Circle { r: 1.0 }))
  println(even(7))
  println(dot([1.0, 2.0], [3.0, 4.0]))
  println(norm([-3.0, 2.0]))
  println(pick("a", "b", false))
  println(first_or([[5, 6]], None))
}
"#;
    assert_eq!(run(src).unwrap(), "3\n15\n3\nfalse\n11\n3\nb\n5\n");
}

#[test]
fn allocating_operations_are_rejected_with_their_reason_and_span() {
    for (body, reason, at) in [
        (
            "fn f(a: String, b: String) -> String { a + b }",
            "string concatenation allocates a new String",
            "a + b",
        ),
        (
            "fn f(x: Int) -> String { format(\"{}\", x) }",
            "format builds a new String",
            "format",
        ),
        (
            "fn f(x: Int) -> String { x.to_string() }",
            "'Int.to_string' builds a new String",
            "to_string",
        ),
        (
            "fn f() -> String { \"literal\" }",
            "a string literal allocates a new String",
            "\"literal\"",
        ),
        (
            "fn f(xs: Array[Int]) -> Array[Int] { xs.push(1) }",
            "'Array[Int].push' builds a new Array[Int]",
            "push",
        ),
        (
            "fn f(a: Array[Int], b: Array[Int]) -> Array[Int] { a.concat(b) }",
            "'Array[Int].concat' builds a new Array[Int]",
            "concat",
        ),
        (
            "fn f(x: Int) -> Array[Int] { [x, x] }",
            "an array literal allocates a new Array",
            "[x, x]",
        ),
        (
            "fn f(xs: Array[F64]) -> F64 {\n  let mut ys = xs\n  ys[0] = 1.0\n  ys[0]\n}",
            "writing an element of 'ys' copies the value first if it is shared (copy-on-write)",
            "ys",
        ),
        (
            "fn f(m: Map[String, Int]) -> Map[String, Int] { m.insert(\"k\", 1) }",
            "'Map[String, Int].insert' builds a new Map[String, Int]",
            "insert",
        ),
        (
            "fn f(x: Int) -> Int {\n  let k = 2\n  let g = fn(y: Int) { y * k }\n  g(x)\n}",
            "creating a closure allocates its environment, capturing 'k'",
            "fn(y: Int) { y * k }",
        ),
        (
            "fn f(x: Int) -> Result[Int, String] { if x < 0 { Err(\"negative\") } else { Ok(x) } }",
            "constructing the enum variant 'Err' allocates its payload",
            "Err",
        ),
        (
            "fn f(x: Int) -> Option[Int] { Some(x) }",
            "constructing the enum variant 'Some' allocates its payload",
            "Some",
        ),
        (
            "fn f(x: Int) -> (Int, Int) { (x, x) }",
            "constructing a tuple allocates",
            "(x, x)",
        ),
        (
            "struct P { x: Int }\n@no_alloc\nfn g(x: Int) -> P { P { x: x } }",
            "constructing the record 'P' allocates",
            "P { x: x }",
        ),
        (
            "fn f(x: Int) -> Int effects { Console } {\n  println(x)\n  x\n}",
            "'println' performs host I/O",
            "println",
        ),
        (
            "fn f(xs: Array[Int]) -> Int {\n  let mut s = 0\n  for x in xs.iter() { s += x }\n  s\n}",
            "iterating Iterator[Int] allocates an iterator; loop over a range, an Array or a view",
            "xs.iter()",
        ),
        (
            "fn f(xs: Array[Int]) -> Int { xs.iter().count() }",
            "'Array[Int].iter' builds a new Iterator[Int]",
            "iter",
        ),
        (
            "fn f(x: Int) -> Int {\n  let r = 0..<x\n  x\n}",
            "a range outside a for loop header allocates an iterator",
            "0..<x",
        ),
        (
            "fn g(x: Int) -> Int { x }\n@no_alloc\nfn h(x: Int) -> Int {\n  let k = g\n  k(x)\n}",
            "using function 'g' as a value allocates a function value",
            "g",
        ),
        (
            "fn f(g: fn(Int) -> Int, x: Int) -> Int { g(x) }",
            "calling the function value 'g' is an indirect call whose target cannot be verified",
            "g",
        ),
    ] {
        let src = if body.contains("@no_alloc") {
            body.to_string()
        } else {
            format!("@no_alloc\n{body}")
        };
        let (message, span) = rejected(&src);
        assert!(message.ends_with(reason), "{message}\n{src}");
        assert!(message.starts_with("@no_alloc function '"), "{message}");
        assert_eq!(span, at, "{message}");
    }
}

#[test]
fn transitive_callees_traits_and_dynamic_dispatch_are_sound() {
    // An unannotated callee is inferred, through any number of calls.
    let (message, at) = rejected(
        "fn helper(n: Int) -> String { n.to_string() }
fn middle(n: Int) -> Int { helper(n).len() }
@no_alloc
fn f(n: Int) -> Int { middle(n) + 1 }",
    );
    assert_eq!(at, "middle");
    assert_eq!(
        message,
        "@no_alloc function 'f' calls 'middle', which may allocate (through 'middle' -> 'helper'): 'Int.to_string' builds a new String"
    );
    // A method from an impl is a callee like any other.
    let (message, at) = rejected(
        "struct S { n: Int }
impl S { fn label(self: Self) -> String { \"s\" + self.n.to_string() } }
@no_alloc
fn f(s: S) -> Int { s.label().len() }",
    );
    assert_eq!(at, "label");
    assert!(
        message.contains("calls 'S.label', which may allocate"),
        "{message}"
    );
    // A recursive cycle that allocates anywhere allocates everywhere.
    let (message, _) = rejected(
        "@no_alloc
fn ping(n: Int) -> Int { if n == 0 { 0 } else { pong(n - 1) } }
fn pong(n: Int) -> Int { if n == 0 { \"x\".len() } else { ping(n - 1) } }",
    );
    assert!(
        message.contains("calls 'pong'")
            && message.ends_with("a string literal allocates a new String"),
        "{message}"
    );
    // Dispatch through a trait whose method promises nothing.
    for (src, via) in [
        (
            "trait Shape { fn area(self: Self) -> F64 }\n@no_alloc\nfn f(s: dyn Shape) -> F64 { s.area() }",
            "the trait object dyn Shape",
        ),
        (
            "trait Shape { fn area(self: Self) -> F64 }\n@no_alloc\nfn f[T: Shape](s: T) -> F64 { s.area() }",
            "the type parameter T",
        ),
    ] {
        let (message, at) = rejected(src);
        assert_eq!(at, "area");
        assert!(
            message.contains(&format!("calling 'area' through {via} dispatches to an implementation chosen at run time; mark 'Shape.area' @no_alloc in the trait")),
            "{message}"
        );
    }
    // Every implementation of a @no_alloc trait method carries the attribute.
    let (message, at) = rejected(
        "trait Shape {\n  @no_alloc\n  fn area(self: Self) -> F64\n}
struct C { r: F64 }
impl Shape for C { fn area(self: Self) -> F64 { self.r } }",
    );
    assert_eq!(at, "area");
    assert_eq!(
        message,
        "method 'C.area' implements @no_alloc trait method 'Shape.area', so it must be marked @no_alloc"
    );
    // ...and is verified like any @no_alloc function.
    let (message, _) = rejected(
        "trait Shape {\n  @no_alloc\n  fn area(self: Self) -> F64\n}
struct C { r: F64 }
impl Shape for C {\n  @no_alloc\n  fn area(self: Self) -> F64 { \"no\".len().to_f64() * self.r }\n}",
    );
    assert!(
        message.starts_with("@no_alloc function 'C.area' may allocate"),
        "{message}"
    );
    // Entering a trait object counts as boxing the value.
    let (message, at) = rejected(
        "trait Shape { fn area(self: Self) -> F64 }
struct C { r: F64 }
impl Shape for C { fn area(self: Self) -> F64 { self.r } }
@no_alloc
fn erase(c: C) -> dyn Shape { c }",
    );
    assert_eq!(at, "c");
    assert!(
        message.ends_with("converting C to the trait object dyn Shape boxes the value"),
        "{message}"
    );
}

#[test]
fn cold_paths_follow_the_adr_rules() {
    // Traps (bounds, overflow, contracts) abort without returning, so the
    // runtime may build their diagnostic. Contracts themselves run.
    let src = "@no_alloc
fn at(xs: Array[Int], i: Int) -> Int
  requires i >= 0
{
  assert i < 100
  xs[i] / (i - 1)
}

fn main() effects { Console } {
  println(at([4, 5, 6], 1))
}
";
    let (code, message) = run(src).unwrap_err();
    assert_eq!(code, "SHK-R002", "{message}");
    // An error value is an ordinary result: building it is checked.
    let (message, _) = rejected("@no_alloc\nfn f(x: Int) -> Result[Int, String] { Err(\"bad\") }");
    assert!(message.contains("'Err'"), "{message}");
    // Ghost clauses never run, so they may mention anything.
    run("ghost fn label(n: Int) -> Int { n }
@no_alloc
fn f(n: Int) -> Int
  ensures result == label(n)
{ n }
fn main() effects { Console } { println(f(3)) }
")
    .unwrap();
    // Allocation in a runtime contract is rejected.
    let (message, _) =
        rejected("@no_alloc\nfn f(n: Int) -> Int\n  requires n.to_string().len() > 0\n{ n }");
    assert!(
        message.ends_with("'Int.to_string' builds a new String"),
        "{message}"
    );
}

#[test]
fn editors_see_every_violation_and_unannotated_programs_are_unaffected() {
    let src = "@no_alloc
fn a(x: String) -> String { x + x }
fn fine(x: Int) -> String { x.to_string() }
@no_alloc
fn b(x: Int) -> String { fine(x) }
";
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let found = diagnostics(&program);
    let codes: Vec<_> = found
        .iter()
        .map(|d| (d.code, &src[d.span.start..d.span.end]))
        .collect();
    assert_eq!(
        codes,
        [("SHK-T014", "x + x"), ("SHK-T014", "fine")],
        "{found:?}"
    );
    // Allocation outside @no_alloc functions is ordinary.
    assert_eq!(
        run("fn main() effects { Console } { println(\"a\" + [1].push(2).len().to_string()) }")
            .unwrap(),
        "a2\n"
    );
}

#[test]
fn standard_numeric_kernels_are_verified_no_alloc() {
    // std.linalg and std.signal annotate scalar inner kernels; every
    // program importing them re-verifies the attribute.
    for (module, names) in [
        (
            "std.linalg",
            &[
                "row_count",
                "col_count",
                "is_square",
                "to_flat",
                "frobenius_norm",
                "max_abs",
                "nearly_equal",
                "off_diagonal_max",
            ][..],
        ),
        ("std.signal", &["polynomial"][..]),
    ] {
        let source = shiki_interpreter::standard_module(module).unwrap();
        let program = shiki_syntax::parse(source).unwrap();
        let annotated: Vec<&str> = program
            .functions
            .iter()
            .chain(program.impls.iter().flat_map(|i| &i.methods))
            .filter(|f| f.no_alloc)
            .map(|f| f.name.text.as_str())
            .collect();
        for name in names {
            assert!(annotated.contains(name), "{module}.{name}: {annotated:?}");
        }
    }
    let out = run("import std.linalg as la
import std.signal

fn main() effects { Console } {
  let m = la.from_flat(2, 2, [3.0, 0.0, 0.0, 4.0]).unwrap()
  println(m.frobenius_norm())
  println(m.is_square())
  println(la.det(m))
  let smooth = signal.savitzky_golay([1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0], 5, 2, 1, 1.0).unwrap()
  println(smooth[3])
}
")
    .unwrap();
    assert_eq!(out, "5\ntrue\nOk(12)\n1\n");
}

#[test]
fn newtypes_dyn_coercions_effect_values_and_source_order_are_checked() {
    // P0-1: newtype constructors allocate (must not collide with `.value()`).
    for src in [
        "newtype Meters = Int\n@no_alloc\nfn make_meters(n: Int) -> Meters { Meters(n) }",
        "newtype Pos = Int where self > 0\n@no_alloc\nfn make_pos(n: Int) -> Result[Pos, String] { Pos.try_from(n) }",
    ] {
        let (message, _) = rejected(src);
        assert!(message.contains("may allocate"), "{message}\n{src}");
    }
    // Reading an existing newtype via `.value()` stays allocation-free.
    let read_ok = load(
        "newtype Meters = Int\n@no_alloc\nfn read_meters(m: Meters) -> Int { m.value() }",
        |_, _| Err(ErrorKind::NotFound.into()),
    )
    .unwrap();
    check(&read_ok).unwrap();

    // P0-2: all 7 `dyn Trait` coercion paths are caught.
    let preamble = "trait Shape {\n  @no_alloc\n  fn area(self: Self) -> F64\n}\nstruct C { r: F64 }\nimpl Shape for C {\n  @no_alloc\n  fn area(self: Self) -> F64 { self.r }\n}\n";
    for body in [
        "fn erase_helper(c: C) -> dyn Shape { c }\n@no_alloc\nfn bypass1(c: C) -> F64 { erase_helper(c).area() }",
        "@no_alloc\nfn bypass2(c: C) -> F64 {\n  let s: dyn Shape = { c }\n  s.area()\n}",
        "@no_alloc\nfn bypass3(flag: Bool, s: dyn Shape, c: C) -> F64 {\n  let x = if flag { s } else { c }\n  x.area()\n}",
        "fn id[T](x: T) -> T { x }\n@no_alloc\nfn bypass4a(c: C) -> F64 { id[dyn Shape](c).area() }",
        "fn id[T](x: T) -> T { x }\n@no_alloc\nfn bypass4b(c: C) -> F64 {\n  let s: dyn Shape = id(c)\n  s.area()\n}",
        "@no_alloc\nfn bypass5(c: C) { let _: dyn Shape = c }",
        "@no_alloc\nfn bypass6(flag: Bool, s: dyn Shape, c: C) -> F64 {\n  let x = loop { if flag { break s } else { break c } }\n  x.area()\n}",
        "trait Consumer {\n  @no_alloc\n  fn consume(self: Self, s: dyn Shape) -> F64\n}\n@no_alloc\nfn bypass7[T: Consumer](x: T, c: C) -> F64 { x.consume(c) }",
    ] {
        let src = format!("{preamble}{body}");
        let (message, _) = rejected(&src);
        assert!(message.contains("boxes the value"), "{message}\n{src}");
    }

    // P1-1: effect operation used as a first-class value allocates.
    let (message, at) =
        rejected("effect Ask() -> Int\n@no_alloc\nfn leak_op() -> Int {\n  let _ = Ask\n  0\n}");
    assert_eq!(at, "Ask");
    assert!(
        message.contains("using effect operation 'Ask' as a value allocates a function value"),
        "{message}"
    );

    // P2-3: earlier allocating call is reported before a later local allocation.
    let (message, at) = rejected(
        "fn alloc_helper(n: Int) -> String { n.to_string() }\n@no_alloc\nfn ordered(x: Int) -> String {\n  let _ = alloc_helper(x)\n  \"lit\"\n}",
    );
    assert_eq!(at, "alloc_helper");
    assert!(message.contains("calls 'alloc_helper'"), "{message}");

    // Cross-issue (#156 + #157 + #159): scalar-broadcast compound assign on
    // Array/Vector allocates a new array, while iterating a Vector does not.
    for src in [
        "@no_alloc\nfn scale_mut(xs: Array[F64]) -> F64 {\n  let mut a = xs\n  a *= 2.0\n  a[0]\n}",
        "@no_alloc\nfn scale_vec(v: Vector[F64, 2]) -> F64 {\n  let mut a = v\n  a += 1.0\n  a[0]\n}",
        "@no_alloc\nfn neg_arr(xs: Array[F64]) -> F64 {\n  let a = -xs\n  a[0]\n}",
        "enum Color { Red, Blue }\n@no_alloc\nfn make_em() -> Int {\n  let m = EnumMap { Red: 1, Blue: 2 }\n  m.len()\n}",
    ] {
        let (message, _) = rejected(src);
        assert!(message.contains("may allocate"), "{message}\n{src}");
    }
    let vec_loop_ok = load(
        "@no_alloc\nfn sum_vec(v: Vector[F64, 3]) -> F64 {\n  let mut s = 0.0\n  for x in v { s += x }\n  s\n}",
        |_, _| Err(ErrorKind::NotFound.into()),
    )
    .unwrap();
    check(&vec_loop_ok).unwrap();
}

#[test]
fn standard_traits_and_default_literals_are_checked() {
    // Scalars keep their built-in operators (ADR 0104).
    let ok = "@no_alloc\nfn f(a: Int, b: Int) -> Bool { a < b && -a < b }\nfn main() effects { Console } { println(f(1, 2)) }";
    assert_eq!(run(ok).unwrap(), "true\n");
    // A user operator runs a hook the analysis does not follow.
    let (why, at) = rejected(
        "@derive(Eq, Ord)\nstruct M { v: Int }\n@no_alloc\nfn f(a: M, b: M) -> Bool { a < b }\nfn main() {}",
    );
    assert!(why.contains("standard-trait operation"), "{why}");
    assert_eq!(at, "a < b");
    // Even when its output is a scalar.
    let (why, at) = rejected(
        "struct N { v: Int }\nimpl Neg for N { type Output = Int\n  fn neg(self: N) -> Int { -self.v } }\n@no_alloc\nfn f(n: N) -> Int { -n }\nfn main() {}",
    );
    assert!(why.contains("standard-trait operation"), "{why}");
    assert_eq!(at, "-n");
    // `S { .. }` builds a record (ADR 0111).
    let (why, at) = rejected(
        "struct O { a: Int = 1 }\n@no_alloc\nfn f() -> Int {\n  let o = O { .. }\n  o.a\n}\nfn main() {}",
    );
    assert!(
        why.contains("constructing the record 'O' allocates"),
        "{why}"
    );
    assert_eq!(at, "O { .. }");
}

#[test]
fn trait_qualified_and_renamed_calls_follow_the_method() {
    // Two traits declare `get` (ADR 0160), so each runs under a qualified
    // name. The analysis follows the chosen method instead of treating the
    // renamed call as a standard-trait operation.
    let decls = r#"
trait A {
  @no_alloc
  fn get(self: Self) -> Int
}
trait B {
  fn get(self: Self) -> String
}
struct P { n: Int }
impl A for P {
  @no_alloc
  fn get(self: Self) -> Int { self.n }
}
impl B for P {
  fn get(self: Self) -> String { "b" }
}
"#;
    let src = format!(
        "{decls}
@no_alloc
fn qualified(p: P) -> Int {{ A.get(p) + 1 }}
fn main() effects {{ Console }} {{
  println(qualified(P {{ n: 3 }}))
}}
"
    );
    assert_eq!(run(&src).unwrap(), "4\n");
    let src = format!(
        "{decls}
@no_alloc
fn other(p: P) -> Int {{ B.get(p).len() }}
fn main() {{}}
"
    );
    let (message, at) = rejected(&src);
    assert!(message.contains("calls 'P.get'"), "{message}");
    assert!(message.contains("a string literal allocates"), "{message}");
    assert_eq!(at, "get");
    // Instances of one generic trait are told apart by the expected result
    // (ADR 0161); the analysis follows the instance the checker chose, not
    // the first bound that declares `get`.
    let generic = r#"
trait G[T] {
  fn get(self: Self) -> T
}
struct P { n: Int }
impl G[Int] for P {
  @no_alloc
  fn get(self: Self) -> Int { self.n }
}
impl G[String] for P {
  fn get(self: Self) -> String { "b" }
}
"#;
    let src = format!(
        "{generic}
@no_alloc
fn expected(p: P) -> Int {{
  let n: Int = p.get()
  n * 2
}}
fn main() effects {{ Console }} {{
  println(expected(P {{ n: 3 }}))
}}
"
    );
    assert_eq!(run(&src).unwrap(), "6\n");
    for (body, chosen) in [
        ("let n: Int = x.get()\n  n", "G[Int].get"),
        ("let s: String = x.get()\n  s.len()", "G[String].get"),
        ("G[String].get(x).len()", "G[String].get"),
    ] {
        let src = format!(
            "{generic}
@no_alloc
fn other[T: G[String] + G[Int]](x: T) -> Int {{
  {body}
}}
fn main() {{}}
"
        );
        let (message, at) = rejected(&src);
        assert!(
            message.contains(&format!("mark '{chosen}' @no_alloc")),
            "{message}"
        );
        assert_eq!(at, "get");
    }
    // A trait-qualified call on a trait object runs the named trait's
    // method, not the method of the trait the object names.
    let objects = r#"
trait A {
  fn get(self: Self) -> Int
}
trait B: A {
  @no_alloc
  fn get(self: Self) -> Int
}
struct P { n: Int }
impl A for P {
  fn get(self: Self) -> Int { self.n }
}
impl B for P {
  @no_alloc
  fn get(self: Self) -> Int { self.n }
}
"#;
    let src = format!(
        "{objects}
@no_alloc
fn f(x: dyn B) -> Int {{ A.get(x) }}
fn main() {{}}
"
    );
    let (message, at) = rejected(&src);
    assert!(message.contains("mark 'A.get' @no_alloc"), "{message}");
    assert_eq!(at, "get");
    let src = format!(
        "{objects}
@no_alloc
fn f(x: dyn B) -> Int {{ B.get(x) }}
fn main() effects {{ Console }} {{
  let p: dyn B = P {{ n: 5 }}
  println(f(p))
}}
"
    );
    assert_eq!(run(&src).unwrap(), "5\n");
}

#[test]
fn quantities_are_scalars_and_complex_values_still_allocate() {
    let out = run("@no_alloc
fn joule_heat(current: Quantity[F64, Ampere], r: Quantity[F64, Ohm]) -> Quantity[F64, Watt] {
  current.powi(2) * r
}

@no_alloc
fn total(xs: Array[Quantity[F64, Meter]]) -> Quantity[F64, Meter] {
  let mut s = Quantity[F64, Meter](0.0)
  for x in xs { s += x }
  if s > Quantity[F64, Meter](1.0) { s } else { s * 2.0 }
}

@no_alloc
fn speed(d: Quantity[F64, Meter], t: Quantity[F64, Second]) -> F64 { (d / t).value().abs() }

fn main() effects { Console } {
  println(joule_heat(Quantity[F64, Ampere](2.0), Quantity[F64, Ohm](3.0)))
  println(total([Quantity[F64, Meter](0.25), Quantity[F64, Meter](0.5)]))
  println(speed(Quantity[F64, Meter](10.0), Quantity[F64, Second](4.0)))
}
")
    .unwrap();
    assert_eq!(out, "12 Watt\n1.5 Meter\n2.5\n");
    let (message, _) = rejected(
        "@no_alloc\nfn f(d: Quantity[F64, Meter]) -> String { d.to_string() }\nfn main() {}\n",
    );
    assert!(message.contains("may allocate"), "{message}");
    let (message, _) = rejected(
        "@no_alloc\nfn f(a: Complex[F64], b: Complex[F64]) -> Complex[F64] { a * b }\nfn main() {}\n",
    );
    assert!(message.contains("builds a new Complex"), "{message}");
}
