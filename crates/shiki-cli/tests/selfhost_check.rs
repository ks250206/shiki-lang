//! Differential checks of the self-hosted name resolution and type
//! inference stage (ADRs 0294 and 0295): `check.describe(check.check_package(m))`
//! against `shiki_interpreter::check` on the program that
//! `shiki_syntax::load` links from the same modules.
//!
//! Both sides print one line per resolved reference (`def site target`),
//! one line per typed span (`type span Ty`) and, for a rejected program,
//! only the first diagnostic (`! code span message`). Spans are
//! `file:start:end` with the loader's file numbering (the entry is file 0,
//! each imported module the next number when it is first reached).
#[path = "selfhost/literal.rs"]
mod literal;
#[path = "selfhost/program.rs"]
mod program;
use program::{root, shiki_files, shiki_string};
use shiki_syntax::Span;

/// Spans of generated code (ADR 0108) have no source text.
const SYNTHETIC: usize = 1 << 31;

fn span(s: Span) -> String {
    format!("{}:{}:{}", s.file, s.start, s.end)
}

fn diagnostic(d: &shiki_syntax::Diagnostic) -> String {
    format!(
        "! {} {} {}\n",
        d.code,
        span(d.span),
        literal::escape(&d.message)
    )
}

/// A package: the entry source, then the modules it may import, by
/// dotted path.
type Package = Vec<(String, String)>;

/// The Rust reference in the line format of `check.describe`.
fn reference(package: &Package) -> String {
    let (entry, modules) = package.split_first().unwrap();
    let program = shiki_syntax::load(&entry.1, |path, _| {
        modules
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, s)| s.clone())
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "not found"))
    });
    let program = match program {
        Ok(p) => p,
        Err(d) => return diagnostic(&d),
    };
    let checked = match shiki_interpreter::check(&program) {
        Ok(c) => c,
        Err(d) => return diagnostic(&d),
    };
    let real = |s: &Span| s.start < SYNTHETIC && s.end < SYNTHETIC;
    let mut defs = checked
        .resolved_bindings()
        .filter(|(s, t)| real(s) && real(t))
        .map(|(s, t)| {
            (
                (s.file, s.start, s.end),
                format!("def {} {}", span(s), span(t)),
            )
        })
        .collect::<Vec<_>>();
    defs.sort();
    let mut types = checked
        .typed_spans()
        .filter(|(s, _)| real(s))
        .map(|(s, t)| ((s.file, s.start, s.end), format!("type {} {t}", span(s))))
        .collect::<Vec<_>>();
    types.sort();
    let mut out = String::new();
    for (_, line) in defs.into_iter().chain(types) {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

fn frame<'a>(input: &mut &'a str) -> &'a str {
    let (len, rest) = input.split_once('\n').unwrap();
    let count = len.parse::<usize>().unwrap();
    let mut chars = rest.chars();
    for _ in 0..count {
        chars.next().unwrap();
    }
    *input = chars.as_str();
    &rest[..rest.len() - input.len()]
}

/// Run the self-hosted stage on each package in one interpreter process.
fn run(packages: &[Package]) -> String {
    let dir = tempfile::tempdir().unwrap();
    for entry in std::fs::read_dir(root().join("compiler")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "shiki")
            && path.file_name().unwrap() != "main.shiki"
        {
            std::fs::copy(&path, dir.path().join(path.file_name().unwrap())).unwrap();
        }
    }
    let inputs = packages
        .iter()
        .map(|p| {
            let modules = p
                .iter()
                .map(|(path, source)| format!("({}, {})", shiki_string(path), shiki_string(source)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("[{modules}]")
        })
        .collect::<Vec<_>>()
        .join(",\n");
    let driver = format!(
        r#"module main
import check
fn main() effects {{ Console }} {{
  let packages: Array[Array[(String, String)]] = [{inputs}]
  for p in packages {{
    let lines = check.describe(check.check_package(p))
    let report = if lines.is_empty() {{ "" }} else {{ lines.join("\n") + "\n" }}
    println(report.len())
    print(report)
  }}
}}"#
    );
    let path = dir.path().join("main.shiki");
    std::fs::write(&path, driver).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("run")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn mismatch(name: &str, want: &str, got: &str) -> String {
    // The first line only one side has, in sorted order.
    let want_lines = want.lines().collect::<std::collections::BTreeSet<_>>();
    let got_lines = got.lines().collect::<std::collections::BTreeSet<_>>();
    let missing = want_lines
        .difference(&got_lines)
        .take(6)
        .collect::<Vec<_>>();
    let extra = got_lines
        .difference(&want_lines)
        .take(6)
        .collect::<Vec<_>>();
    format!(
        "{name}: {} wanted, {} got; missing {missing:?}; unexpected {extra:?}",
        want_lines.len(),
        got_lines.len()
    )
}

/// Compares every package and returns the names of those that differ,
/// with a description of each difference.
fn compare(names: &[String], packages: &[Package]) -> Vec<(String, String)> {
    let actual = std::thread::scope(|scope| {
        let jobs = packages
            .chunks(packages.len().div_ceil(8).max(1))
            .map(|chunk| scope.spawn(move || run(chunk)))
            .collect::<Vec<_>>();
        jobs.into_iter()
            .map(|job| job.join().unwrap())
            .collect::<String>()
    });
    let mut parts = actual.as_str();
    let mut failures = vec![];
    for (name, package) in names.iter().zip(packages) {
        let got = frame(&mut parts);
        // Deep programs recurse far in the debug checker.
        let want = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(256 << 20)
                .spawn_scoped(scope, || reference(package))
                .unwrap()
                .join()
                .unwrap()
        });
        if let Ok(dir) = std::env::var("SHIKI_SELFHOST_DUMP") {
            let file = name.replace(['/', '"', ' ', '\\'], "_");
            let file = file.chars().take(60).collect::<String>();
            std::fs::write(format!("{dir}/{file}.want"), &want).unwrap();
            std::fs::write(format!("{dir}/{file}.got"), got).unwrap();
        }
        if got != want {
            failures.push((name.clone(), mismatch(name, &want, got)));
        }
    }
    assert!(parts.is_empty());
    failures
}

fn assert_same(cases: &[&str]) {
    let names = cases.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>();
    let packages = cases
        .iter()
        .map(|c| vec![("@".to_owned(), (*c).to_owned())])
        .collect::<Vec<_>>();
    let failures = compare(&names, &packages);
    assert!(
        failures.is_empty(),
        "{}",
        failures
            .iter()
            .map(|(_, f)| f.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The modules of `compiler/`, entry first.
fn compiler_package(entry: &str) -> Package {
    let mut paths = vec![];
    shiki_files(&root().join("compiler"), &mut paths);
    paths.sort();
    let mut package = vec![(
        "@".to_owned(),
        std::fs::read_to_string(root().join("compiler").join(entry)).unwrap(),
    )];
    for path in paths {
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        if format!("{stem}.shiki") != entry {
            package.push((stem, std::fs::read_to_string(&path).unwrap()));
        }
    }
    package.push((
        "std.serde".into(),
        include_str!("../../shiki-syntax/std/serde.shiki").into(),
    ));
    package.push((
        "std.process".into(),
        include_str!("../../shiki-syntax/std/process.shiki").into(),
    ));
    package
}

/// Every module of the self-hosted compiler, reached from its two entry
/// points, resolves and infers exactly as in Rust.
#[test]
fn compiler_modules() {
    let names = [
        "compiler/main.shiki".to_owned(),
        "compiler/ir_corpus.shiki".to_owned(),
    ];
    let packages = [
        compiler_package("main.shiki"),
        compiler_package("ir_corpus.shiki"),
    ];
    let failures = compare(&names, &packages);
    assert!(
        failures.is_empty(),
        "{}",
        failures
            .iter()
            .map(|(_, f)| f.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Scoping and shadowing (each `def` line pins the declaration a use
/// resolves to), generic functions, structs, enums and aliases, closures,
/// `.Variant`, tuples, arrays, recursive ADTs, inherent methods, labelled
/// loops and positional structs.
#[test]
fn inference_cases() {
    assert_same(&[
        "fn channel(q: Channel) -> Channel[String] { q }",
        r#"fn main() effects { Console } {
  let x = 1
  let y = {
    let x = "inner"
    x.len()
  }
  let x = x + y
  for x in [true, false] {
    if x { println("t") }
  }
  let f = fn(x: Int) { x * 2 }
  match Some(x) {
    Some(x) => println(x.to_string()),
    None => (),
  }
  println((f(x) + x).to_string())
}
"#,
        r#"struct Pair[A, B] { first: A, second: B }
enum Tree[T] { Leaf, Node(Tree[T], T, Tree[T]) }
type Grid = Array[Array[Int]]

fn swap[A, B](p: Pair[A, B]) -> Pair[B, A] { Pair { first: p.second, second: p.first } }

fn size[T](t: Tree[T]) -> Int {
  match t {
    Tree.Leaf => 0,
    Tree.Node(l, _, r) => size(l) + 1 + size(r),
  }
}

fn insert(t: Tree[Int], v: Int) -> Tree[Int] {
  match t {
    .Leaf => .Node(.Leaf, v, .Leaf),
    .Node(l, x, r) => if v < x { .Node(insert(l, v), x, r) } else { .Node(l, x, insert(r, v)) },
  }
}

fn total(g: Grid) -> Int {
  let mut sum = 0
  for row in g {
    for cell in row { sum += cell }
  }
  sum
}

fn main() effects { Console } {
  let p = swap(Pair { first: 1, second: "a" })
  let (a, b) = (p.first, p.second)
  let t = insert(insert(Tree.Leaf, 3), 1)
  let xs = [1, 2, 3].iter().map(fn(x) { x * 2 }).filter(fn(x) { x > 2 }).collect()
  let [h, ..] = xs else { return }
  let grid: Grid = [[1, 2], [3]]
  println(a + b.to_string() + size(t).to_string() + h.to_string() + total(grid).to_string())
}
"#,
        r#"fn compose[A, B, C](f: fn(A) -> B, g: fn(B) -> C) -> fn(A) -> C { fn(x: A) { g(f(x)) } }

fn apply_twice(f: fn(Int) -> Int, x: Int) -> Int { f(f(x)) }

fn main() effects { Console } {
  let inc = fn(x: Int) { x + 1 }
  let show = compose(inc, fn(n: Int) { n.to_string() })
  let mut acc: Array[String] = []
  for i in 0..<3 { acc = acc.push(show(i)) }
  let m = Map.new().insert("a", 1).insert("b", 2)
  let keys = m.keys().collect()
  let id = fn(v: Int) { v }
  let n = id(4)
  println(acc.join(",") + apply_twice(inc, n).to_string() + keys.len().to_string())
}
"#,
        r#"enum Mode { Fast, Slow(Int), Off }
fn pick(n: Int) -> Mode {
  if n > 3 { .Slow(n) } else if n == 0 { .Off } else { Mode.Fast }
}
fn speed(m: Mode) -> Int {
  match m {
    .Fast => 10,
    .Slow(k) => k,
    .Off => 0,
  }
}
fn main() effects { Console } {
  let m = pick(5)
  let same = m == .Off
  let o: Option[Int] = .Some(3)
  let r: Result[Int, String] = .Err("bad")
  let n = match r {
    .Ok(v) => v,
    .Err(_) => 0,
  }
  let chosen = match n {
    0 => Mode.Off,
    _ => .Fast,
  }
  println(speed(m).to_string() + same.to_string() + o.unwrap_or(0).to_string() + speed(chosen).to_string())
}
"#,
        r#"struct Counter { count: Int, name: String }
impl Counter {
  fn new(name: String) -> Counter { Counter { count: 0, name: name } }
  fn bump(self: Self, by: Int) -> Counter { Counter { count: self.count + by, ..self } }
  fn label(self: Self) -> String { self.name + "=" + self.count.to_string() }
}
fn parse_all(xs: Array[String]) -> Result[Array[Int], String] {
  let mut out: Array[Int] = []
  for x in xs {
    let n = x.to_int().ok_or("not a number: " + x)?
    out = out.push(n)
  }
  Ok(out)
}
fn main() effects { Console } {
  let c = Counter.new("hits").bump(2).bump(3)
  let mut total = 0
  'outer: for i in 0..<10 {
    let mut j = 0
    while j < i {
      if i * j > 20 { break 'outer }
      j += 1
      total += j
    }
  }
  let words = "a b c".split(" ").iter().map(fn(w: String) { w.to_upper() }).collect()
  let r = parse_all(["1", "2"])
  let loops = loop {
    total -= 1
    if total < 5 { break total }
  }
  let (q, rem) = (17 / 5, 17 % 5)
  println(c.label() + words.join("") + r.unwrap_or([]).len().to_string() + loops.to_string() + (q + rem).to_string())
}
"#,
        r#"newtype Id = Int
struct P(Int, String)
fn main() effects { Console } {
  let i = Id(3)
  let p = P(1, "a")
  println(p.1 + i.value().to_string())
}
"#,
        r#"fn main() effects { Console } {
  let mut n = 0
  let steps = 'search: loop {
    while true {
      n += 1
      if n % 7 == 0 {
        break 'search n
      }
    }
  }
  println(steps.to_string())
}
"#,
        r#"struct Up { n: Int }
impl Up {
  fn next(self: Self) -> Option[(Int, Up)] { if self.n >= 3 { None } else { Some((self.n, Up { n: self.n + 1 })) } }
}
fn main() {
}
"#,
    ]);
}

/// The first diagnostic of a rejected program: its code, span and message,
/// including the occurs check and "did you mean" hints.
#[test]
fn diagnostic_cases() {
    assert_same(&[
        r#"fn main() {
  let x: Int = "a"
}
"#,
        r#"struct P { x: Int }
fn main() {
  let p = P { x: 1 }
  let s: String = p.x
}
"#,
        r#"fn main() {
  let f = fn(x) { x(x) }
}
"#,
        r#"fn main() {
  let mut xs = []
  xs = [xs]
}
"#,
        r#"fn main() {
  let xs = []
}
"#,
        r#"fn add(a: Int, b: Int) -> Int { a + b }
fn main() {
  let x = add(1)
}
"#,
        r#"fn f(x: Int, y: String) -> Int { x }
fn main() {
  let a = f(1, 2)
}
"#,
        r#"fn compute(total: Int) -> Int { totl + 1 }
fn main() {
}
"#,
        r#"fn compute(total: Int) -> Int { total }
fn main() {
  let x = compte(1)
}
"#,
        r#"struct Point { x: Int, y: Int }
fn main() {
  let p = Point { x: 1, y: 2 }
  let z = p.z
}
"#,
        r#"fn main() {
  let t = (1, "a")
  let z = t.2
}
"#,
        r#"fn main() {
  let x = true + 1
}
"#,
        r#"fn main() {
  let x = 1
  x = 2
}
"#,
        r#"fn f(b: Bool) -> Int {
  if b { return "no" }
  1
}
fn main() {
}
"#,
        r#"fn main() {
  let x = match 1 {
    0 => "a",
    _ => 2,
  }
}
"#,
        r#"enum Color { Red, Green, Blue }
fn main() {
  let c: Color = .Purple
}
"#,
        r#"fn main() {
  let s = "abc"
  let n = s.lenght()
}
"#,
        r#"fn main() {
  let n = [3, 1].iter().sorted()
}
"#,
        r#"fn main() {
  let n = [3, 1].filter(fn(x: Int) { x > 1 })
}
"#,
    ]);
}

/// Duplicate declarations, parameters, fields, variants and members
/// are rejected (`SHK-N002`, `SHK-T007`); `let` shadowing stays legal.
#[test]
fn declarations() {
    assert_same(&[
        r#"fn f() {}
fn f() {}
fn main() {}
"#,
        r#"fn f(x: Int, x: String) -> String { x }
fn main() {}
"#,
        r#"fn main() {
  let (x, x) = (1, 2)
}
"#,
        r#"struct S { a: Int, a: Int }
fn main() {}
"#,
        r#"struct S { a: Int }
struct S { b: Int }
fn main() {}
"#,
        r#"enum E { A, B }
enum F { A, C }
fn main() {}
"#,
        r#"type A = Int
type A = String
fn main() {}
"#,
        r#"fn main() {
  let f = fn(x: Int, x: Int) { x }
}
"#,
        r#"struct S { a: Int }
impl S {
  fn m(self: Self, y: Int, y: Int) -> Int { y }
}
fn main() {}
"#,
        r#"enum E { A, A }
fn main() {}
"#,
        r#"struct S { a: Int }
enum S { A }
fn main() {}
"#,
        r#"fn A() {}
enum E { A }
fn main() {}
"#,
        r#"fn main() {
  let x = 1
  let x = "a"
}
"#,
        r#"struct S { a: Int }
impl S {
  fn m(self: Self) -> Int { 1 }
  fn m(self: Self) -> Int { 2 }
}
fn main() {}
"#,
        r#"struct Foo { a: Int }
fn main() {
  let f = Foo { a: 1, a: 2 }
}
"#,
        r#"struct Foo { a: Int, b: Int }
fn main() {
  let f = Foo { a: 1, b: 2 }
  let Foo { a, a: c, .. } = f
}
"#,
    ]);
}

/// Written types: unknown names (`SHK-N001`), wrong type-argument counts
/// and bare generic types (`SHK-T002`), and type aliases checked where
/// they are declared, cycles included.
#[test]
fn written_types() {
    assert_same(&[
        r#"fn f(x: Option[Int, String]) {}
fn main() {}
"#,
        r#"fn f(x: Int[String]) {}
fn main() {}
"#,
        r#"struct S[T] { a: T }
fn f(x: S[Int, String]) {}
fn main() {}
"#,
        r#"struct S[T] { a: T }
fn f(x: S) {}
fn main() {}
"#,
        r#"fn f(x: Missing[Int]) {}
fn main() {}
"#,
        r#"fn f(x: Missing) {}
fn main() {}
"#,
        r#"fn f(x: Option) {}
fn main() {}
"#,
        r#"fn f(x: Cell) {}
fn main() {}
"#,
        r#"enum E[T] { A(T) }
fn f(x: E) {}
fn main() {}
"#,
        r#"type A[T] = Array[T]
fn f(x: A) {}
fn main() {}
"#,
        r#"fn main() {
  let x: Array = []
}
"#,
        r#"fn f(x: Map[Int]) {}
fn main() {}
"#,
        r#"fn f(x: Deque) {}
fn main() {}
"#,
        r#"type A = A
fn f(x: A) {}
fn main() {}
"#,
        r#"type A = B
type B = A
fn main() {}
"#,
        r#"type A = Unknown
fn main() {}
"#,
        r#"type A = Option
fn main() {}
"#,
    ]);
}

/// Explicit type arguments (ADR 0169) on generic functions, variants,
/// associated functions, user and built-in methods, and a generic
/// function as a value; and the expected type of a generic call reading
/// its literal arguments.
#[test]
fn explicit_type_arguments() {
    assert_same(&[
        r#"fn id[T](x: T) -> T { x }
fn main() {
  let a = id[Int](1)
}
"#,
        r#"fn id[T](x: T) -> T { x }
fn main() {
  let a = id[Int]("x")
}
"#,
        r#"fn id[T](x: T) -> T { x }
fn main() {
  let a = id[Int, String](1)
}
"#,
        r#"enum E[T] { A(T), B }
fn main() {
  let a = E.A[Int](1)
}
"#,
        r#"struct S[T] { a: T }
fn main() {
  let a = S[Int] { a: 1 }
}
"#,
        r#"struct S { a: Int }
impl S {
  fn new[T](x: T) -> S { S { a: 1 } }
  fn get[T](self: Self, x: T) -> T { x }
}
fn main() {
  let s = S.new[Int](1)
  let t = s.get[String]("a")
}
"#,
        r#"fn f(x: Int) -> Int { x }
fn main() {
  let a = f[Int](1)
}
"#,
        r#"struct S { a: Int }
impl S {
  fn get[T](self: Self, x: T) -> T { x }
}
fn main() {
  let s = S { a: 1 }
  let t = s.get[String](1)
}
"#,
        r#"fn main() {
  let xs = [1, 2]
  let w = xs.iter().map[String](fn(x) { x.to_string() }).collect()
  let n = xs.iter().fold[U8](250, fn(acc, x) { acc })
}
"#,
        r#"fn main() {
  let xs = [1, 2]
  let w = xs.iter().map[String, Int](fn(x) { x.to_string() })
}
"#,
        r#"fn main() {
  let xs = [1, 2]
  let w = xs.len[Int]()
}
"#,
        r#"fn pair[A, B](a: A, b: B) -> (A, B) { (a, b) }
fn id[T](x: T) -> T { x }
fn main() {
  let g = pair[U8, String]
  let f = id[String]
  let x = g(250, "a")
  let n = [1, 2].iter().map(id[Int]).collect()
}
"#,
        r#"fn id[T](x: T) -> T { x }
fn main() {
  let f = id[String, Int]
}
"#,
        r#"fn main() effects { State } {
  let c: Cell[U8] = Cell.new(1)
}
"#,
        r#"fn main() {
  let x: Option[U8] = Some(1)
  let a: Array[U8] = [1, 2]
  let r: Result[U8, String] = Ok(3)
}
"#,
        r#"fn wrap[T](x: T) -> Option[T] { Some(x) }
fn main() {
  let x: Option[U8] = wrap(1)
}
"#,
    ]);
}

/// Imports across modules: qualified and selected names, visibility
/// (`pub`, `pub(pkg)`, private) and the linker's diagnostics.
#[test]
fn module_cases() {
    let geo = r#"module geo
pub struct Point { pub x: Int, pub y: Int }
pub enum Shape { Dot(Point), Box(Point, Point) }
pub fn origin() -> Point { Point { x: 0, y: 0 } }
pub(pkg) fn internal() -> Int { 1 }
fn hidden() -> Int { 2 }
pub fn area(s: Shape) -> Int {
  match s {
    Shape.Dot(_) => 0,
    Shape.Box(a, b) => (b.x - a.x) * (b.y - a.y) + hidden(),
  }
}
"#;
    let entries = [
        r#"import geo
import geo.{Point, area}
fn main() effects { Console } {
  let p = geo.origin()
  let q = Point { x: 3, y: 4 }
  let s = geo.Shape.Box(p, q)
  println((area(s) + geo.internal() + q.x).to_string())
}
"#,
        r#"import geo
fn main() {
  let x = geo.hidden()
}
"#,
        r#"import geo
fn main() {
  let x = geo.orign()
}
"#,
        r#"import geo
import geo
fn main() {
}
"#,
        r#"import geo.{Point, Point}
fn main() {
}
"#,
        r#"import geo
fn geo() -> Int { 1 }
fn main() {
}
"#,
        r#"import missing
fn main() {
}
"#,
        r#"import geo.{Pointy}
fn main() {
}
"#,
        r#"import geo
fn f(p: geo.Pont) -> Int { 1 }
fn main() {
}
"#,
        // A local that shadows the module alias is the receiver (#252).
        r#"import geo
fn main() {
  let geo = [1]
  let n = geo.len()
}
"#,
        r#"import geo
fn f(geo: Array[Int]) -> Int { geo.len() }
fn main() {
  let n = geo.internal()
}
"#,
        r#"import geo
fn main() {
  let geo = "abc"
  let n = geo.len() + geo.origin()
}
"#,
        r#"import geo
struct P { x: Int }
fn main() {
  let geo = P { x: 1 }
  let n = geo.x
  let m = geo.origin
}
"#,
        // A local shadows the alias only where it is in scope (#252): not
        // before its `let`, not in its own initializer, not after its block.
        r#"import geo
fn f() -> Int {
  let a = geo.hidden()
  let geo = [1]
  a
}
fn main() {}
"#,
        r#"import geo
fn f() -> Int {
  {
    let geo = [1]
  }
  geo.hidden()
}
fn main() {}
"#,
        r#"import geo
fn f() -> Int {
  let geo = geo.hidden()
  geo
}
fn main() {}
"#,
        r#"import geo
fn f() -> Int {
  let a = geo.missing()
  let geo = [1]
  a
}
fn main() {}
"#,
        r#"import geo
fn f() -> Int {
  {
    let geo = [1]
  }
  geo.missing()
}
fn main() {}
"#,
        r#"import geo
fn f() -> Int {
  let geo = geo.missing()
  geo
}
fn main() {}
"#,
        r#"import geo
fn f() -> Int {
  let n = {
    let geo = [1]
    geo.len()
  }
  n
}
fn main() {}
"#,
        r#"import geo
fn f(xs: Array[Int]) -> Int {
  let g = fn(geo: Array[Int]) { geo.len() }
  g(xs) + geo.hidden()
}
fn main() {}
"#,
    ];
    let names = entries.iter().map(|e| format!("{e:?}")).collect::<Vec<_>>();
    let packages = entries
        .iter()
        .map(|e| {
            vec![
                ("@".to_owned(), (*e).to_owned()),
                ("geo".to_owned(), geo.to_owned()),
            ]
        })
        .collect::<Vec<_>>();
    let failures = compare(&names, &packages);
    assert!(
        failures.is_empty(),
        "{}",
        failures
            .iter()
            .map(|(_, f)| f.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The programs of `examples/` and `tests/conformance/` that import no
/// module. Those that use traits, effect handlers or contracts, which the
/// next stages check (ADR 0294), are listed as known gaps: each must still
/// differ, so that the list shrinks as the stages land.
#[test]
fn repository_corpus() {
    let mut paths = vec![];
    for folder in ["examples", "tests/conformance"] {
        shiki_files(&root().join(folder), &mut paths);
    }
    paths.sort();
    if let Ok(filter) = std::env::var("SHIKI_SELFHOST_FILTER") {
        paths.retain(|p| p.to_string_lossy().contains(&filter));
    }
    let sources = paths
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect::<Vec<_>>();
    let (names, packages): (Vec<String>, Vec<Package>) = paths
        .iter()
        .zip(&sources)
        .filter(|(_, s)| !s.lines().any(|l| l.trim_start().starts_with("import ")))
        .map(|(p, s)| {
            let name = p.strip_prefix(root()).unwrap_or(p).display().to_string();
            (name, vec![("@".to_owned(), s.clone())])
        })
        .unzip();
    let failures = compare(&names, &packages);
    if std::env::var("SHIKI_SELFHOST_REPORT").is_ok() {
        for (name, f) in &failures {
            eprintln!("GAP {name}\n    {f}");
        }
    }
    let gaps = failures.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>();
    let mut expected: Vec<&str> = KNOWN_GAPS
        .iter()
        .copied()
        .filter(|k| names.iter().any(|n| n == k))
        .collect();
    expected.sort_unstable();
    assert_eq!(gaps, expected);
}

/// Programs whose checking needs a later stage (ADRs 0294 and 0295), by what they
/// need. Each must still differ: remove a line when its program agrees.
const KNOWN_GAPS: &[&str] = &[
    // Binary layouts.
    "examples/bitfields.shiki",
    "examples/layouts/chain.shiki",
    "examples/layouts/compact.shiki",
    // Codecs and SoA.
    "tests/conformance/codecs.shiki",
    "tests/conformance/generic-codecs-only.shiki",
    "tests/conformance/generic-codecs.shiki",
    "tests/conformance/soa-direct.shiki",
    "tests/conformance/std-toml-codecs.shiki",
    "tests/conformance/std-yaml-codecs.shiki",
    "tests/conformance/std-yaml-text.shiki",
];

#[test]
fn scientific_types() {
    assert_same(&[
        "fn f(a: Tensor[F64, 0]) {}",
        "fn f(a: Tensor[F64, Int]) {}",
        "fn f(a: Vector[F64, 0]) {}",
        "fn f(a: Quantity[F64, Foo]) {}",
        "fn f(a: Tensor[F64, 1]) { let b = -a }",
        "fn f(a: Quantity[F64, Meter]) { let b = a.to(Second) }",
        "fn f(a: Complex[Int]) {}",
        "fn f() -> F64 { Quantity[F64, Micro[Meter]](2.0).to(Nano[Meter]) }",
        "fn f(x: Quantity[F64, Meter]) -> Quantity[F64, Meter] { x.pow(2).sqrt() }",
        "fn f(x: Quantity[F64, Meter]) -> Quantity[F64, Meter ^ -2] { x.powi(-2) }",
        "fn f(x: Quantity[F64, Meter], y: Quantity[F64, Second]) -> F64 { (x + y).value() }",
        "fn f(x: Quantity[F64, Meter]) -> Quantity[F64, Second] { x }",
        "fn f(x: Quantity[F64, Meter]) -> F64 { x.sqrt().value() }",
        "fn f(x: Quantity[F64, Meter]) -> Quantity[F64, CubicMeter] { x ** 3 }",
        "fn f(x: Quantity[F64, Meter], n: Int) -> F64 { x.pow(n).value() }",
        "fn f(x: Quantity[F64, Meter]) -> F64 { x.to(Milli[Second]) }",
        "fn f(x: Quantity[F64, Meter]) -> F64 { x.to(Milli[Meter]) }",
        "fn f(x: Quantity[F64, Meter], y: Quantity[F64, Second]) { let z = Complex(x, y) }",
        "fn f(a: Tensor[F32, 2], b: Tensor[F64, 2]) { let z = a + b }",
        "fn f(a: Tensor[F32, 2]) -> Tensor[F32, 3] { a }",
        "fn f(a: Tensor[F32, 2]) { let z = 1.0 - a }",
        "fn f(a: Tensor[F32, 2, 3]) { let z = a.matmul(a) }",
        "fn f(a: Tensor[F32, 2, 3]) { let z = a.inverse() }",
        "fn f(a: Tensor[F64, 3]) { let z = a.transpose() }",
        "fn f() { let z = Tensor[F64, 2]([1.0]) }",
        "fn f() { let z = Tensor[Int, 2]([1.0, 2.0]) }",
        "fn f() { let z = Tensor[F64, 0]([]) }",
        "struct P { x: Int } fn f(p: P) { let z = p.grad(fn(x: P) { 1.0 }) }",
        "fn f(p: Tensor[F64, 2]) { let z = p.grad(fn(x: Tensor[F64, 2]) { x }) }",
        "fn f(p: Tensor[F64, 2]) { let z = p.grad(fn(x: Int) { 1.0 }) }",
    ]);
}

/// `compiler/signatures.shiki` lists the built-in method table of
/// `shiki_interpreter::prelude::signatures`, entry for entry and in order.
#[test]
fn method_table_in_step() {
    let source = std::fs::read_to_string(root().join("compiler/signatures.shiki")).unwrap();
    let listed = source
        .lines()
        .filter_map(|l| l.trim().strip_prefix('"')?.strip_suffix("\","))
        .map(|l| l.replace("\\\"", "\""))
        .collect::<Vec<_>>();
    let expected = shiki_interpreter::prelude::signatures()
        .into_iter()
        .map(|(name, signature)| format!("{name} => {signature}"))
        .collect::<Vec<_>>();
    assert_eq!(listed, expected);
}

#[test]
fn probe() {
    let Ok(src) = std::env::var("PROBE") else {
        return;
    };
    // `PROBE=entry.shiki [PROBE_MODULES="path=file.shiki ..."]`
    let mut package: Package = vec![("@".into(), std::fs::read_to_string(&src).unwrap())];
    for module in std::env::var("PROBE_MODULES")
        .unwrap_or_default()
        .split_whitespace()
    {
        let (path, file) = module.split_once('=').unwrap();
        package.push((path.into(), std::fs::read_to_string(file).unwrap()));
    }
    let report = reference(&package);
    match std::env::var("PROBE_OUT") {
        Ok(out) => std::fs::write(out, report).unwrap(),
        Err(_) => print!("{report}"),
    }
}

#[test]
fn contract_clauses() {
    assert_same(&[
        "struct R { x: Int, invariant x > 0 }\nfn f() { let mut rows: Soa[R] = Soa.with_capacity(1)\n rows.x = [0] }",
        "struct R { x: Int, invariant forall i: Int :: i > x }",
        "struct R { x: Int, invariant x > 0 }\nfn f(x: Int) -> Result[R, String] { R.try_from(x) }",
        "lemma fn proof() {}\nfn f() requires proof() {}",
        "fn f() { assert exists i: Int :: i }",
        "fn f() { while false invariant 1\n {} }",
        "fn f(x: Int) -> Int requires x > 0 ensures result == x { x }",
        "fn f(x: Int) requires x { }",
        "fn f() requires println(1) { }",
        "ghost fn g() -> Int { 1 }\nfn f() -> Int { g() }",
        "fn f() -> Bool { forall i: Int :: i == i }",
        "fn f() { assert forall i: Int :: i == i }",
        "struct R { x: Int, invariant x > 0 }\nfn f() -> R { R { x: 0 } }",
        "struct R { x: Int = 0, invariant x > 0 }",
        "struct R { x: Int, invariant x > 0 }\nfn f() { let mut r = R { x: 1 }\n r.x = 2 }",
    ]);
}

#[test]
fn effect_rows() {
    assert_same(&[
        "async fn f() effects { Async } {}\nfn g() { f() }",
        "async fn f() effects { Async } { let _ = await Task.sleep(1) }",
        "async fn f() effects { Async } { let _ = await Channel.new[Int](1) }",
        "effect R() -> Int\nfn f() -> Int { R.handle(fn() effects { R } { R() }, fn() { true }) }",
        "fn f[E](cb: fn() -> Unit effects { | E }) effects { | E } { cb() }\nfn g() effects { Console } { f(fn() effects { Console } { println(1) }) }",
        "fn f() { println(1) }",
        "fn f() { let _ = fn() { println(1) } }",
        "fn f() { await g() }",
        "async fn f() {}",
        "effect Read() -> Int\nfn f() -> Int { Read() }",
        "effect Read() -> Int\nfn f() -> Int effects { Read } { Read() }\nfn g() -> Int { Read.handle(f, fn() { 1 }) }",
        "fn run[E](f: fn() -> Unit effects { | E }) effects { | E } { f() }\nfn g() { run(fn() effects { Console } { println(1) }) }",
    ]);
}

#[test]
fn trait_resolution() {
    assert_same(&[
        "trait A { fn f(self: Self, x:Int) }\nstruct S { x:Int }\nimpl A for S { fn f(self: Self, x:Bool) {} }",
        "trait A { fn f(self: Self) }\nstruct S { x:Int }\nimpl A for S { fn f(self: Self) effects { Console } {} }",
        "trait A { type Item }\nstruct S {x:Int}\nimpl A for S {}",
        "trait A { fn f(self:Self)\n fn f(self:Self) }",
        "trait A {}\ntrait B: A {}\nstruct S { x: Int }\nimpl B for S {}",
        "trait A { fn f(self: Self) -> Self }\nfn f(x: dyn A) {}",
        "trait A { fn f(self: Self) -> Int }\nfn f(x: dyn A) -> Int { x.f() }",
        "trait A { fn f(self: Self) -> Int { 1 } }\nstruct S { x: Int }\nimpl A for S {}\nfn g(x: S) -> Int { x.f() }",
        "trait A { fn zero() -> Self }\nstruct S { x: Int }\nimpl A for S { fn zero() -> Self { S { x: 0 } } }\nfn g[T: A]() -> T { T.zero() }\nfn f() -> S { S.zero() }",
        "trait A { fn f(self: Self) -> Int }\nimpl[T] A for T { fn f(self: Self) -> Int { 1 } }\nstruct S { x: Int }\nimpl A for S { fn f(self: Self) -> Int { 2 } }",
        "fn add[T: Add[Output = T]](a:T,b:T)->T { a+b }\nfn f()->Int { add(1,2) }",
        "trait A { fn f(self: Self) -> Int }\nstruct S { x: Int }\nimpl A for S {}",
        "trait A {}\nstruct S { x: Int }\nimpl A for S {}\nimpl A for S {}",
        "trait A { fn f(self: Self) -> Int }\nstruct S { x: Int }\nimpl A for S { fn f(self: Self) -> Bool { true } }",
        "trait A { fn f(self: Self) -> Int }\ntrait B { fn f(self: Self) -> Int }\nstruct S { x: Int }\nimpl A for S { fn f(self: Self) -> Int { 1 } }\nimpl B for S { fn f(self: Self) -> Int { 2 } }\nfn g(s: S) -> Int { s.f() }",
        "trait A {}\nfn f[T: A](x: T) {}\nfn g() { f(1) }",
        "trait A { fn f(self: Self) -> Int }\nstruct S { x: Int }\nimpl A for S { fn f(self: Self) -> Int { self.x } }\nfn g(s: S) -> Int { s.f() }",
    ]);
}

#[test]
fn imported_traits_and_invariants() {
    let geo = "module geo\npub struct Sq { pub x:Int }\npub fn sq()->Sq { Sq { x:1 } }\npub trait Area { fn area(self:Self)->Int }\nimpl Area for Sq { fn area(self:Self)->Int { self.x } }\npub trait Mk { fn make()->Self }\npub trait Surface: Area {}\npub struct Pos { pub x:Int, invariant x > 0 }";
    let entries = [
        "import geo\nfn f()->Int { geo.sq().area() }",
        "import geo\nfn f[T: geo.Area](x:T)->Int { x.area() }",
        "import geo.{Area}\nfn f[T: Area](x:T)->Int { x.area() }",
        "import geo.{Sq}\ntrait Area { fn area(self:Self)->Int }\nimpl Area for Sq { fn area(self:Self)->Int { 1 } }\nfn f(x:Sq)->Int { x.area() }",
        "import geo\ntrait Size { fn size(self:Self)->Int }\nimpl Size for geo.Sq { fn size(self:Self)->Int { 1 } }\nfn f(x:geo.Sq)->Int { x.size() }",
        "import geo.{Area}\nfn h(x:dyn Area)->Int { x.area() }",
        "import geo.{Area}\nstruct S { x:Int }\nimpl Area for S { fn area(self:Self)->Bool { true } }",
        "import geo.{Mk}\nfn h(x:dyn Mk) {}",
        "import geo\nfn f()->geo.Pos { geo.Pos { x:0 } }",
        "import geo.{Sq}\ntrait Length { fn length(self:Self)->Int }\nimpl Length for Sq { fn length(self:Self)->Int { 1 } }\nfn f(x:Sq)->Int { x.length() }",
        "import geo.{Area}\nstruct S { x:Int }\nimpl Area for S { fn area(self:Self, x:Bool)->Int { 1 } }",
        "import geo.{Surface}\nstruct S { x:Int }\nimpl Surface for S {}",
        "import geo.{Surface}\nfn f[T:Surface](x:T)->Int { x.area() }",
    ];
    let names = entries.iter().map(|e| e.to_string()).collect::<Vec<_>>();
    let packages = names
        .iter()
        .map(|e| vec![("@".into(), e.clone()), ("geo".into(), geo.into())])
        .collect::<Vec<_>>();
    let failures = compare(&names, &packages);
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn adversarial_traits_and_contracts() {
    assert_same(&[
        "trait Conv[T] { fn conv(self:Self)->T }\nimpl Conv[String] for Int { fn conv(self:Self)->String { \"a\" } }\nfn f()->String { 1.conv() }",
        "trait Conv[T] { fn conv(self:Self)->T }\nfn f[X:Conv[Int]](x:X)->Int { x.conv() }",
        "fn f[T:Ord](x:T) {}\nfn g[U](x:U) { f(x) }",
        "fn f[T:Eq](x:T) {}\nfn g[U](x:U) { f(x) }",
        "fn f[T:Eq](x:T) {}\nfn g() { f(fn()->Int { 1 }) }",
        "fn f[T:Hash](x:T) {}\nfn g() { f(1.0) }",
        "fn f[T:Ord](x:T) {}\nfn g() { f(1.0) }",
        "fn f[T:Eq](x:T) {}\nfn g() { f((1,2))\n f(Some([1.0])) }",
        "trait A[T] { fn f(self:Self,x:T) }\nstruct S {x:Int}\nimpl A[Int] for S { fn f(self:Self,x:Bool) {} }",
        "trait A { fn f(self:Self)->Int }\nstruct B[T] {x:T}\nimpl[T] A for B[T] { fn f(self:Self)->Bool { true } }",
        "trait A { type Item\n fn f(self:Self)->Self.Item }\nstruct S {x:Int}\nimpl A for S { type Item = Int\n fn f(self:Self)->Bool { true } }",
        "trait A { fn f[T](self:Self,x:T) }\nstruct S {x:Int}\nimpl A for S { fn f(self:Self,x:Int) {} }",
        "trait A { fn f(self:Self,local x:StrView) }\nstruct S {x:Int}\nimpl A for S { fn f(self:Self,x:StrView) {} }",
        "struct V {x:Int}\nimpl Add for V { type Output = Int\n fn add(self:Self,rhs:Self)->Int { 1 } }\nfn f(x:V)->Int { x+x }",
        "struct V {x:Int}\nimpl Add[Int] for V { type Output = V\n fn add(self:Self,rhs:Int)->V { self } }\nfn f(x:V)->V { x+1 }",
        "struct V {x:Int}\nfn f(x:V)->V { x+x }",
        "trait A {}\ntrait B:A {}\nfn f[T:B](x:T) {}\nfn g() { f(1) }",
        "fn f() requires (fn() effects { Console } { println(1)\n true })() {}",
        "fn lim()->Int { 2 }\nstruct R { x:Int, invariant x > lim() }\nfn f()->R { R { x:1 } }",
        "fn lim()->Int { 2 }\nstruct R { x:Int = 1, invariant x > lim() }",
        "struct R { s:String, invariant s.len() > 0 }\nfn f()->R { R { s:\"\" } }",
        "struct R { xs:Array[Int], invariant xs.len() > 0 }\nfn f()->R { R { xs:[] } }",
        "struct R { xs:Array[Int] = [1], invariant xs.len() > 1 }",
        "fn f[T:Eq](x:T) {}\nfn g[U:Ord](x:U) { f(x) }",
        "trait A { async fn f(self:Self) effects { Async } }\nstruct S {x:Int}\nimpl A for S { fn f(self:Self) {} }",
        "trait A { fn f[T:Eq](self:Self,x:T) }\nstruct S {x:Int}\nimpl A for S { fn f[T](self:Self,x:T) {} }",
        "struct V {x:Int}\nimpl Neg for V { type Output = Int\n fn neg(self:Self)->Int { 1 } }\nfn f(x:V)->Int { -x }",
        "trait Conv[T] { fn conv(self:Self)->T }\nimpl Conv[String] for Int { fn conv(self:Self)->String { \"a\" } }\nimpl Conv[F64] for Int { fn conv(self:Self)->F64 { 1.0 } }\nfn f() { let x = 1.conv() }",
        "trait Conv[T] { fn conv(self:Self)->T }\nimpl Conv[String] for Int { fn conv(self:Self)->String { \"a\" } }\nfn f()->Bool { 1.conv() }",
    ]);
}

#[test]
fn link_module() {
    let failures = compare(&["link".into()], &[compiler_package("link.shiki")]);
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn testing_signatures() {
    assert_same(&[
        "@bench fn bad[T]() {}",
        "@bench fn bad(x: Int) {}",
        "@bench fn bad() -> Int { 1 }",
        "@test fn bad[T]() {}",
        "@test fn bad(x: Int) {}",
        "@test fn bad() -> Int { 1 }",
        "@bench async fn ok() effects { Async } {}",
        "@bench pub fn ok() {}",
        "@bench generator fn bad() {}",
        "@bench generator fn bad() -> Iterator[Int] { yield 1 }",
        "effect Custom()
@bench fn bad() effects { Custom } {}",
    ]);
}

#[test]
fn associated_calls_and_collections() {
    assert_same(&[
        "fn f() -> Map[Int, String] { Map[Int, String].new() }",
        "fn f() -> Set[Int] { [1].iter().collect() }",
        r#"fn f() -> Map[Int, String] { [(1, "a")].iter().collect() }"#,
        "fn f() -> Array[Int] { [1].iter().collect[Array[Int]]() }",
        r#"fn f() -> Int { Some("abc")?.len() ?? 0 }"#,
        "fn f() -> Option[Int] { Some(1) ?? Some(2) }",
        "fn f() -> Result[Array[Int], String] { [Ok(1)].iter().collect() }",
    ]);
}

#[test]
fn dyn_associated_calls_and_collection_bounds() {
    assert_same(&[
        "fn f(x: dyn Missing) {}",
        "struct Data {} fn f(x: dyn Data) {}",
        "trait A { fn same(self: Self, other: Self) -> Bool } fn f(x: dyn A) {}",
        "trait A {} struct D { n: Int } impl A for D {} fn f(x: D) -> dyn A + Sync + Send { x }",
        "trait A {} fn f(x: dyn A + Send) -> dyn A + Sync { x }",
        "fn f(x: dyn Send) {}",
        "fn f(x: dyn Sync) {}",
        "trait A {} trait B {} fn f(x: dyn A + B) {}",
        "trait A {} fn f(x: dyn A + Send + Send) {}",
        "trait Show {} fn f(x: dyn Show) -> dyn Show + Send { x }",
        "trait Show {} fn f(x: dyn Show + Send) -> dyn Show { x }",
        "trait Show {} struct S { g: GcRoot } impl Show for S {} fn f(x: S) -> dyn Show + Send { x }",
        "trait Show {} struct S { g: GcRoot } impl Show for S {} fn f(x: S) -> dyn Show + Sync { x }",
        "trait Show {} struct S {} fn f(x: S) -> dyn Show + Send { x }",
        "trait A {} struct D {} impl A for D {} fn f(xs: Array[D]) -> Array[dyn A] { xs }",
        "trait A {} struct D {} impl A for D {} fn f() -> Array[dyn A] { [D {}, D {}] }",
        "trait Show {} struct NoShow {} struct Box[T] { v: T } impl[T: Show] Box[T] { fn of(v: T) -> Box[T] { Box { v } } } fn f() -> Box[NoShow] { Box[NoShow].of(NoShow {}) }",
        "struct NoDef {} @derive(Default) struct Box[T] { v: T } fn f() -> Box[NoDef] { Box[NoDef].default() }",
        "trait Mk { fn make() -> Self } struct Box[T] { v: T } impl[T: Default] Mk for Box[T] { fn make() -> Self { Box { v: T.default() } } } fn f() -> Box[Int] { Box[Int].make() }",
        "struct NoDef {} trait Mk { fn make() -> Self } struct Box[T] { v: T } impl[T: Default] Mk for Box[T] { fn make() -> Self { Box { v: T.default() } } } fn f() -> Box[NoDef] { Box[NoDef].make() }",
        "struct Box[T] { v: T } impl[T] Box[T] { async fn load(v: T) -> Box[T] effects { Async } { Box { v } } } fn f() -> Box[Int] { Box[Int].load(1) }",
        "struct Box[T] { v: T } impl[T] Box[T] { fn of(v: T) -> Box[T] { Box { v } } } fn f() -> Box[Int] { Box[1].of(1) }",
        "struct Box[T] { v: T } fn f() -> Int { Box[U8].nope(1) }",
        "struct Pair[T,U] { v: T, w: U } impl[T,U] Pair[T,U] { fn of(v: T, w: U) -> Self { Pair { v, w } } } fn f() -> Int { Pair[U8, Int].nope(1) }",
        "struct Box[T] { v: T } impl[T] Box[T] { fn get(self: Self) -> T { self.v } } fn f(b: Box[Int]) -> Int { Box[Int].get(b) }",
        "struct A { n: Int } struct B {} impl B { fn take(self: Self, x: Int) -> Option[Int] { Some(x) } } fn f(a: Option[A], b: Option[B]) -> Option[Int] { b?.take(a?.n) ?? Some(0) }",
        "struct K {} fn f() -> BinaryHeap[K] { BinaryHeap.min() }",
        "struct K {} fn f() -> BinaryHeap[K] { BinaryHeap.max() }",
        "struct K {} fn f() -> BinaryHeap[K] { BinaryHeap.new() }",
        "struct K {} fn f() -> BinaryHeap[K] { BinaryHeap.from([K {}]) }",
        "struct K {} fn f() -> BinaryHeap[Int] { BinaryHeap.min_by_key(fn(x: Int) { K {} }) }",
        "struct K {} fn f() -> BinaryHeap[Int] { BinaryHeap.max_by_key(fn(x: Int) { K {} }) }",
        "struct K {} fn f() -> Map[K, Int] { Map.from([(K {}, 1)]) }",
        "struct K {} fn f() -> Set[K] { Set.from([K {}]) }",
        "struct K {} fn f() -> Map[K, Int] { SortedMap.from([(K {}, 1)]) }",
        "struct K {} fn f() -> Set[K] { SortedSet.from([K {}]) }",
        "struct K {} fn f(k: K, m: Map[K, Int]) -> Bool { k in m }",
        "struct K {} fn f(k: K, m: Set[K]) -> Bool { k in m }",
        "struct K {} fn f(k: K) -> Bool { k in SortedSet.from([k]) }",
        "struct K {} fn f(k: K) -> Bool { k in SortedMap.from([(k, 0)]) }",
        "fn f() { Mutex.new(1) }",
        "fn f() { Mutex.with() }",
        "fn f() { Semaphore.with() }",
        "fn f() { Atomic.new(1) }",
        "fn f() { Task.join() }",
        "fn f() { Task.timeout() }",
        "fn f() { Semaphore.new(1) }",
        "fn f(x: Int) -> Bool { x in 0..<10 }",
    ]);
}

#[test]
fn associated_bounds_and_dyn_invariance() {
    assert_same(&[
        "struct Box[T] { v: T } impl[T: Send] Box[T] { fn of(v: T) -> Self { Box { v } } } fn f() -> Box[Int] { Box[Int].of(1) }",
        "trait Mk { fn make() -> Self } struct Box[T] {} impl[T: Sync] Mk for Box[T] { fn make() -> Self { Box {} } } fn f() -> Box[Int] { Box[Int].make() }",
        "trait Send {} struct Box[T] { v: T } impl[T: Send] Box[T] { fn of(v: T) -> Self { Box { v } } } fn f() -> Box[Int] { Box[Int].of(1) }",
        "trait Show {} struct NoShow {} struct Box[T] {} impl[T: Show] Default for Box[T] { fn default() -> Self { Box {} } } fn f() -> Box[NoShow] { Box[NoShow].default() }",
        "trait Show {} struct NoShow {} struct Box[T] { v: T } impl[T: Show] Show for Box[T] {} fn f(b: Box[NoShow]) -> dyn Show { b }",
        "trait Show {} struct Box[T] { v: T } impl[T: Send] Show for Box[T] {} fn f(b: Box[Int]) -> dyn Show { b }",
        "trait Show {} struct Box[T] { v: T } impl[T: Sync] Show for Box[T] {} fn f(b: Box[Cell[Int]]) -> dyn Show { b }",
        "trait A {} struct D {} impl A for D {} fn f(x: Option[D]) -> Option[dyn A] { x }",
        "trait Show {} fn f(x: Option[dyn Show + Send]) -> Option[dyn Show] { x }",
        "trait A {} struct D {} impl A for D {} fn f() { let x: Option[dyn A] = Some(D {}) }",
        "trait A { fn f(self: Self) -> Self } trait B: A {} fn g(x: dyn B) {}",
        "trait A { fn f(self: Self) -> Self } trait B: A {} trait C: B {} fn g(x: dyn C) {}",
        "fn f() -> BinaryHeap[Int] { BinaryHeap.nope() }",
        "struct Mutex {} impl Mutex { fn new(v: Int) -> Self { Mutex {} } } fn f() -> Mutex { Mutex.new(1) }",
        "enum Channel { Closed } fn f() { Channel.recv() }",
    ]);
}

#[test]
fn imported_generic_associated_calls() {
    let lib = "module lib\npub struct Item {} pub struct Box[T] { pub v: T } impl[T] Box[T] { pub fn of(v: T) -> Box[T] { Box { v } } fn secret(v: T) -> T { v } }";
    let entries = [
        "import lib\nstruct Box[T] { v: T } impl[T] Box[T] { fn of(v: T) -> Self { Box { v } } } fn f() -> Box[lib.Item] { Box[lib.Item].of(lib.Item {}) }",
        "import lib\nfn f() -> lib.Box[lib.Item] { lib.Box[lib.Item].of(lib.Item {}) }",
        "import lib\nfn f() -> lib.Box[Array[lib.Item]] { lib.Box[Array[lib.Item]].of([lib.Item {}]) }",
        "import lib\nfn f() -> U8 { lib.Box[U8].of(200).v }",
        "import lib\nfn f() -> Int { lib.Box.secret(1) }",
    ];
    let packages = entries
        .iter()
        .map(|e| vec![("@".into(), (*e).into()), ("lib".into(), lib.into())])
        .collect::<Vec<_>>();
    let failures = compare(&entries.map(String::from), &packages);
    assert!(failures.is_empty(), "{failures:?}");
}
