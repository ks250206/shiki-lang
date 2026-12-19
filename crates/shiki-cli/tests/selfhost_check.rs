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
    // Host and collection APIs outside the method table.
    "tests/conformance/collection-numeric-additions.shiki",
    "tests/conformance/local-views.shiki",
    "tests/conformance/map-set-from.shiki",
    // Tensor syntax and numeric operations.
    "examples/autodiff/train.shiki",
    "examples/curvature.shiki",
    "examples/kernel.shiki",
    "examples/power.shiki",
    "examples/precision.shiki",
    "tests/conformance/tensor-map.shiki",
    "tests/conformance/tensor-scalar-ops.shiki",
    // Optional chaining, derived and type-qualified associated functions
    // (`Box[U8].of`, `Pair[U8].default()`) and built-in method forms.
    "tests/conformance/explicit-type-argument-lists.shiki",
    "tests/conformance/explicit-type-arguments.shiki",
    "tests/conformance/iterator-collections.shiki",
    "tests/conformance/phase0-ergonomics.shiki",
    "tests/conformance/review-regressions.shiki",
    // Tensors, autodiff and numeric towers.
    "examples/calibration/fit.shiki",
    "examples/interop/tensor.shiki",
    "examples/tensor_grad.shiki",
    "tests/conformance/autodiff-parity.shiki",
    "tests/conformance/complex.shiki",
    "tests/conformance/struct-grad.shiki",
    "tests/conformance/tensor-factorizations.shiki",
    "tests/conformance/tensor-scalar-grad.shiki",
    // Remaining combinations of traits, containers and tensor operations.
    "examples/type_system.shiki",
    "tests/conformance/dyn-trait.shiki",
    "tests/conformance/language-fixes.shiki",
    // Units of measure.
    "examples/exchange.shiki",
    "examples/complex.shiki",
    "examples/fft/signal.shiki",
    "examples/measurements.shiki",
    "examples/resistance.shiki",
    "examples/science.shiki",
    "tests/conformance/direct-structs-quantities.shiki",
    "tests/conformance/json-serde.shiki",
];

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
fn layouts_codecs_and_columns_reject_invalid_data() {
    let cases = [
        "@bitfield(U8, msb0) struct B { @bits(9) x: U8 }",
        "@bitfield(U8, lsb0) struct B { @bits(0) x: U8 }",
        "@bitfield(U8, msb0) struct B { @bits(4) x: U8, @bits(3, at = 2) y: U8 }",
        "@bitfield(U8, lsb0) struct B { x: U8, y: Bool }",
        "@bitfield(U16, msb0) struct B { x: Bool } @packet struct P { b: B }",
        "@packet struct P { n: U32 }",
        "@bitfield(U8, big) struct B { x: Bool }",
        r#"@serde(rename_all = "camelCase") struct S { cb: fn(Int) -> Int }
fn f(x: S) -> Result[String, String] { Json.encode(x) }"#,
        "fn f(x: Set[Int]) -> Result[String, String] { Yaml.encode(x) }",
        "fn f(x: Map[Int, Bool]) -> Result[String, String] { Toml.encode(x) }",
        "fn f[T](x: T) -> Result[String, String] { Json.encode(x) }",
        "fn g[T: Codec](x: T) {} fn f(x: Set[Int]) { g(x) }",
        "struct S { @serde(flatten) x: Int }",
        "struct S { @serde(skip_if_none) x: Int }",
        "fn f(x: Int) -> Result[String, String] { Csv.encode(x) }",
        "fn f(x: Option[Option[Int]]) -> Result[String, String] { Json.encode(x) }",
        "struct P { x: Int, invariant x > 0 } fn f(s: String) -> Result[P, String] { Json.decode(s) }",
        "fn f(x: Soa[Int]) {}",
        "fn f() { let x = Soa.from_array([1]) }",
        "struct P { x: Int } fn f() { let mut ps: Soa[P] = Soa.new(); ps.x = 1 }",
        "struct P { x: Int, invariant x > 0 } fn f() { let mut ps: Soa[P] = Soa.new(); ps.x = [1] }",
        "struct P { x: Int } fn f() { let xs = Soa.from_columns(P {}) }",
    ];
    for src in cases {
        let report = reference(&vec![("@".into(), src.into())]);
        assert!(report.starts_with("! "), "expected rejection of {src}");
    }
    assert_same(&cases);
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
fn review_526_layouts_and_bounds() {
    assert_same(&[
        "struct String { x: Int } @packet struct P { x: U8 }",
        "@packet(1) struct P { x: U8 }",
        "@packet struct P { x: Array[U8] }",
        "@packet struct P { x: U8[Int] }",
        "@bitfield(U8, msb0) struct B { x: U8[Int] }",
        "@bitfield(U8, msb0) struct B { @bits(4, pos = 0) x: U8 }",
        "@bitfield(U8, msb0) struct B { @bits(-1) x: U8 }",
        "@bitfield(U8, msb0) struct B { @bits(4, at = -1) x: U8 }",
        "@bitfield(U8, msb0) struct B { @bits(129) x: U8 }",
        "@bitfield(U8) struct B { x: Bool }",
        "@bitfield(U8, msb0, extra) struct B { x: Bool }",
        "struct U8 { v: Int } @bitfield(U8, msb0) struct B { x: Bool }",
        "struct U16 { v: Int } @packet struct P { x: U16Be }",
        "fn g[T: Codec](x: T) {} fn f[U: Codec](u: U) { g(u) }",
        "fn g[T: Codec](x: T) {} fn f[U](u: U) { g(u) }",
        "struct Box[T: Codec] { v: T } fn f[U](u: U) -> Box[U] { Box { v: u } }",
        "struct Box[T: Codec] { v: T } fn f[U: Codec](u: U) -> Box[U] { Box { v: u } }",
        "struct Box[T: Codec] { v: T } fn f(x: Box[Set[Int]]) {}",
        "struct S { x: Int } impl Codec for S {}",
        "fn f() { let o = Some(Soa.from_array([1])) }",
        "fn f() { let o = Some(Soa.new()); let x: Option[Soa[Int]] = o }",
        "fn f() { let o = [Soa.from_array([1])] }",
        "fn f() { let o = (1, Soa.from_array([1])) }",
        "struct P { x: Int } impl P { fn try_from(x: Int) -> Int { x } } fn f(s: String) -> Result[P, String] { Json.decode(s) }",
        "struct P { x: Int } impl P { fn try_from(x: Int) -> Int { x } } fn f() { let mut s = Soa.from_columns(P { x: [1] }); s.x = [2] }",
    ]);
    let packages = [
        vec![
            (
                "@".into(),
                "import m\nfn f(mut s: Soa[m.P]) { s.x = [1] }".into(),
            ),
            (
                "m".into(),
                "module m\npub struct P { pub x: Int, y: Int }".into(),
            ),
        ],
        vec![
            (
                "@".into(),
                "import m\nfn f() { let s = Soa.from_columns(m.Tok { id: [1] }) }".into(),
            ),
            (
                "m".into(),
                "module m\npub affine struct Tok { pub id: Int }".into(),
            ),
        ],
    ];
    for p in &packages {
        assert!(reference(p).starts_with("! SHK-N004"), "{}", reference(p));
    }
    let failures = compare(&["private".into(), "affine".into()], &packages);
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn review_526_serde_declarations() {
    let cases = [
        r#"@serde(nope) struct S { x: Int }"#,
        "struct S { @serde(bad) x: Int }",
        "struct S { @json(skip) x: Int }",
        "struct S { @json(default = None) x: Int }",
        "struct S { @serde(default = [1]) x: Array[Int] }",
        r#"struct S { @serde(with = "") x: Int }"#,
        r#"struct S { @serde(with = "a::b") x: Int }"#,
        r#"@serde(untagged) @serde(unit = "string") enum E { A }"#,
        r#"struct S { @csv("b") a: Int, b: Int }"#,
        "enum E { @serde(skip) A }",
        r#"@serde(tag = "k") struct S { x: Int }"#,
        r#"@serde(content = "k") struct S { x: Int }"#,
        "@serde(untagged) struct S { x: Int }",
        "@serde(deny_unknown_fields, allow_unknown_fields) struct S { x: Int }",
        "@serde(deny_unknown_fields, deny_unknown_fields) struct S { x: Int }",
        r#"@serde(rename_all = "bad") struct S { x: Int }"#,
        r#"struct S { @serde(rename = "") x: Int }"#,
        r#"struct S { a: Int, @serde(rename = "a") b: Int }"#,
        r#"struct S { a: Int, @json(rename = "a") b: Int }"#,
        r#"@serde(rename_all = "camelCase") struct S { my_key: Int, myKey: Int }"#,
        r#"struct S { @serde(skip, rename = "a") x: Int }"#,
        "struct S { @serde(skip, flatten) x: Int }",
        "struct S { @serde(skip, serialize = enc) x: Int }",
        "struct S { @serde(skip, deserialize = dec) x: Int }",
        r#"struct S { @serde(skip, with = "my") x: Int }"#,
        "struct S { @serde(skip) cb: fn(Int) -> Int }",
        "struct R { x: Int } struct S { @serde(skip) r: R }",
        r#"struct S { @serde(flatten, rename = "a") x: Int }"#,
        "struct S { @serde(flatten) x: Map[Int, String] }",
        "struct S { @serde(flatten) x: Map[String, Int], @serde(flatten) y: Map[String, Int] }",
        "struct A { @serde(flatten) b: B } struct B { @serde(flatten) a: A }",
        "struct A { x: Int } struct S { @serde(flatten) a: A, x: String }",
        r#"struct A { @serde(rename = "key") x: Int } struct S { @serde(flatten) a: A, key: String }"#,
        "struct S { @serde(default = 1) x: String }",
        "struct S { @serde(default = true) x: Int }",
        "struct S { @serde(default = []) x: Int }",
        "struct S { @serde(default = None) x: Int }",
        "struct S { @serde(default = Some(1)) x: Option[String] }",
        "struct S { @serde(default = missing) x: Int }",
        "struct S { @serde(default = val) x: Int } fn val() -> Bool { true }",
        "struct S { @json(default = 1) x: String }",
        "struct S { @serde(serialize = enc) x: Int }",
        "struct S { @serde(deserialize = dec) x: Int }",
        r#"struct S { @serde(with = "bogus") x: Int }"#,
        r#"struct S { @serde(with = "my", serialize = enc) x: Int }"#,
        "struct S { @serde(serialize = enc, deserialize = dec) x: Int } fn enc() -> Int { 0 }",
        "struct S { @serde(serialize = enc, deserialize = dec) x: Int } fn enc[T](x: T) -> T { x }",
        "struct S { @serde(serialize = enc, deserialize = dec) x: Int } fn enc(x: String) -> Int { 1 }",
        "struct S { @serde(serialize = enc, deserialize = dec) x: Int } fn enc(x: Int) -> Int { x } fn dec(x: Bool) -> Int { 1 }",
        "struct S { @serde(serialize = enc, deserialize = dec) x: Int } fn enc(x: Int) -> Int { x } fn dec(x: Int) -> Bool { true }",
        r#"@serde(content = "v") enum E { A }"#,
        r#"@serde(tag = "v", content = "v") enum E { A }"#,
        r#"@serde(tag = "k") enum E { A(Int) }"#,
        r#"@serde(tag = "k") enum E { A(Int, Int) }"#,
        r#"struct P { k: Int } @serde(tag = "k") enum E { A(P) }"#,
        r#"enum E { A, @serde(rename = "A") B }"#,
        r#"@serde(rename_all = "snake_case") enum E { MyKey, My_Key }"#,
        r#"@serde(untagged, tag = "v") enum E { A }"#,
        r#"@serde(unit = "other") enum E { A }"#,
    ];
    for src in cases {
        let report = reference(&vec![("@".into(), src.into())]);
        assert!(
            report.starts_with("! SHK-T011") || report.starts_with("! SHK-P001"),
            "{src} {report}"
        );
    }
    assert_same(&cases);
}

#[test]
fn review_526_wire_types_and_csv() {
    assert_same(&[
        r#"struct Holder { @serde(with = "my") items: Set[Int] }
fn my_encode(x: Set[Int]) -> Int { 1 }
fn my_decode(x: Int) -> Set[Int] { Set.new() }
fn f(x: Holder) -> Result[String, String] { Json.encode(x) }"#,
        r#"struct Holder { @serde(with = "my") items: Set[Int] }
fn my_encode(x: Set[Int]) -> Result[Int, String] { Ok(1) }
fn my_decode(x: Int) -> Result[Set[Int], String] { Ok(Set.new()) }
fn f(x: String) -> Result[Holder, String] { Json.decode(x) }"#,
        r#"struct S { @serde(serialize = enc, deserialize = dec) x: Int }
fn enc(x: Int) -> Set[Int] { Set.new() }
fn dec(x: Set[Int]) -> Int { 0 }
fn f(x: S) -> Result[String, String] { Json.encode(x) }"#,
        r#"struct S { @serde(with = "my") x: Int }
fn my_encode(x: Int) -> Set[Int] { Set.new() }
fn my_decode(x: Set[Int]) -> Int { 0 }
fn f(x: String) -> Result[S, String] { Json.decode(x) }"#,
        "fn f(s: String) { let cols = Csv.columns(s, ',') }",
        "fn f[T: Codec](xs: Array[T]) -> Result[String, String] { Csv.encode(xs) }",
        "struct Row { a: Int, @serde(skip, default = []) hidden: Array[Int] } fn f(xs: Array[Row]) -> Result[String, String] { Csv.encode(xs) }",
        "struct A { x: Int } struct Row { a: A } fn f(xs: Array[Row]) -> Result[String, String] { Csv.encode(xs) }",
        "struct A { x: Int } struct Row { @serde(flatten) a: A } fn f(xs: Array[Row]) -> Result[String, String] { Csv.encode(xs) }",
        "enum E { A, B(Int) } struct Row { a: E } fn f(xs: Array[Row]) -> Result[String, String] { Csv.encode(xs) }",
        "enum E { A, B } struct Row { a: E } fn f(xs: Array[Row]) -> Result[String, String] { Csv.encode(xs) }",
        r#"@serde(unit = "string") enum E { A, B } struct Row { a: Option[E] } fn f(xs: Array[Row]) -> Result[String, String] { Csv.encode(xs) }"#,
        "affine struct Tok { id: Int } fn f(x: Tok) -> Result[String, String] { Json.encode(x) }",
        "newtype Id = Int\nfn f(x: Id) -> Result[String, String] { Json.encode(x) }",
        "newtype Id = Int\nfn f(x: String) -> Result[Id, String] { Json.decode(x) }",
        "struct S[T] { @serde(skip) x: T } struct R { x: Int } fn f(x: S[R]) -> Result[String, String] { Json.encode(x) }",
        "fn f(x: U128) -> Result[String, String] { Json.encode(x) }",
        "fn f(x: I128) -> Result[String, String] { Json.encode(x) }",
        "fn f(x: Set[Int]) { let bad = Json.encode(x); let unresolved = [] }",
    ]);
}

#[test]
fn followup_526() {
    assert_same(&[
        r#"struct Inner { x: Int } struct S { @serde(flatten) a: Inner, @serde(rename = "a") b: Int }"#,
        "fn g[T: Codec](x: T) {} fn f[U](u: Array[U]) { g(u) }",
        "fn g[T: Codec](x: T) {} fn f[U: Default](u: U) { g(u) }",
        "struct P { x: Int } struct S[T] { @serde(flatten) a: T, x: Int } fn f(s: S[P]) -> Result[String, String] { Json.encode(s) }",
        "struct S[T] { @serde(flatten) a: T, @serde(flatten) b: Map[String, Int] } fn f(s: S[Map[String, Int]]) -> Result[String, String] { Json.encode(s) }",
        r#"@serde(tag = "k") enum E[T] { A(T) } fn f(s: E[Int]) -> Result[String, String] { Json.encode(s) }"#,
        r#"struct P { k: Int } @serde(tag = "k") enum E[T] { A(T) } fn f(s: String) -> Result[E[P], String] { Json.decode(s) }"#,
        r#"@serde(tag = "k") enum E[T] { A(T) } fn f(s: E[Map[String, Int]]) -> Result[String, String] { Json.encode(s) }"#,
        "@derive(Default) @packet struct P { x: U8 }",
        "@bitfield(U8, msb0) @derive(Default) struct P { @bits(8) x: U8 }",
        "affine struct Tok { id: Int } fn f(s: Soa[Tok]) {}",
        "affine struct Tok { id: Int } fn f() { let s: Soa[Tok] = Soa.new() }",
    ]);
}

#[test]
fn followup_526_modules() {
    let with = "import m\nstruct S { @serde(with = \"m\") x: Int }";
    let packages = [
        vec![
            ("@".into(), with.into()),
            (
                "m".into(),
                "module m\npub fn encode(x: Int) -> Int { x } pub fn decode(x: Int) -> Int { x }"
                    .into(),
            ),
        ],
        vec![
            ("@".into(), with.into()),
            (
                "m".into(),
                "module m\nfn encode(x: Int) -> Int { x } pub fn decode(x: Int) -> Int { x }"
                    .into(),
            ),
        ],
        vec![
            (
                "@".into(),
                "import m\nfn f(mut t: m.Tok) { t.id = 1 }".into(),
            ),
            (
                "m".into(),
                "module m\npub affine struct Tok { pub id: Int }".into(),
            ),
        ],
    ];
    let failures = compare(
        &["with".into(), "private".into(), "write".into()],
        &packages,
    );
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn instantiated_codec_shapes() {
    assert_same(&[
        "struct S[T] { @serde(flatten) a: T } fn f[U: Codec](s: S[U]) -> Result[String, String] { Json.encode(s) }",
        r#"@serde(tag = "k") enum E[T] { A(T) } fn f[U: Codec](e: E[U]) -> Result[String, String] { Json.encode(e) }"#,
        "struct Guarded { x: Int, invariant x > 0 } struct S[T] { @serde(flatten) a: T } fn f(s: S[Guarded]) -> Result[String, String] { Json.encode(s) }",
        "struct Guarded { x: Int, invariant x > 0 } struct S[T] { @serde(flatten) a: T } fn f(s: String) -> Result[S[Guarded], String] { Json.decode(s) }",
        r#"struct Guarded { x: Int, invariant x > 0 } @serde(tag = "k") enum E[T] { A(T) } fn f(e: E[Guarded]) -> Result[String, String] { Json.encode(e) }"#,
        r#"struct Guarded { x: Int, invariant x > 0 } @serde(tag = "k") enum E[T] { A(T) } fn f(s: String) -> Result[E[Guarded], String] { Json.decode(s) }"#,
        "struct A[T] { @serde(flatten) a: T } fn f(s: A[Map[Int, String]]) -> Result[String, String] { Json.encode(s) }",
        r#"@serde(tag = "k") enum E[T] { A(T) } fn f(e: E[Map[Int, String]]) -> Result[String, String] { Json.encode(e) }"#,
        r#"@serde(tag = "k") enum E[T, U] { A(T), B(U) } fn f(e: E[Int, Map[Int, String]]) -> Result[String, String] { Json.encode(e) }"#,
    ]);
}

#[test]
fn qualified_codec_diagnostics() {
    let mut names = Vec::new();
    let mut packages = Vec::new();
    for path in ["m", "a.m"] {
        for functions in [
            "pub fn encode(x: String) -> String { x } pub fn decode(x: Int) -> Int { x }",
            "pub fn encode() -> Int { 0 } pub fn decode(x: Int) -> Int { x }",
            "pub fn encode[T](x: T) -> T { x } pub fn decode(x: Int) -> Int { x }",
            "pub fn encode(x: Int) -> Int effects { Console } { println(x); x } pub fn decode(x: Int) -> Int { x }",
            "pub fn encode(x: Int) -> Int { x } pub fn decode(x: String) -> String { x }",
            "pub fn decode(x: Int) -> Int { x }",
            "pub fn encode(x: Int) -> Int { x }",
        ] {
            names.push(format!("{path}: {functions}"));
            packages.push(vec![
                (
                    "@".into(),
                    format!("import {path}\nstruct S {{ @serde(with = \"m\") x: Int }}"),
                ),
                (path.into(), format!("module {path}\n{functions}")),
            ]);
        }
    }
    let failures = compare(&names, &packages);
    assert!(failures.is_empty(), "{failures:?}");
}
