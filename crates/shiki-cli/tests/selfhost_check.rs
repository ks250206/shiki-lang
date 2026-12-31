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
#[path = "../src/hints/message.rs"]
mod hints;
#[path = "selfhost/literal.rs"]
mod literal;
#[path = "selfhost/program.rs"]
mod program;
#[path = "selfhost/stage1.rs"]
mod stage1;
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
    let mut files = std::collections::HashMap::from([(0, entry.1.as_str())]);
    let program = shiki_syntax::load(&entry.1, |path, id| {
        let (_, source) = modules
            .iter()
            .find(|(p, _)| p == path)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "not found"))?;
        files.insert(id, source);
        Ok(source.clone())
    });
    // The CLI completes the messages of the frozen front end (#1177).
    let diagnostic = |mut d: shiki_syntax::Diagnostic| {
        hints::enrich(files.get(&d.span.file).copied().unwrap_or(""), &mut d);
        diagnostic(&d)
    };
    let mut program = match program {
        Ok(p) => p,
        Err(d) => return diagnostic(d),
    };
    // The frozen table lacks the operations of ADRs 0381 and 0382, so the
    // host adds their signatures before it checks a program.
    if package.iter().any(|(_, s)| {
        ["read_at", "seek", "position", "write_at"]
            .iter()
            .any(|op| s.contains(&format!("Fs.{op}(")))
            || s.contains("Compress.")
    }) {
        let mut prelude = shiki_interpreter::sync_api::Prelude::default();
        let mut sources = package.clone();
        for (_, source) in package {
            prelude.prepare(source);
        }
        prelude.install(&mut program, &mut sources).unwrap();
    }
    let checked = match shiki_interpreter::check(&program) {
        Ok(c) => c,
        // ADR 0406 expands the valid field types named by this diagnostic.
        // Keep the seed's code, location and actual field type in the comparison.
        Err(d) if d.code == "SHK-T011" => {
            return diagnostic(d).replace(
                "@serde(unit = ...) requires Quantity[F64, D], Option[Quantity[F64, D]], or Array[Quantity[F64, D]], found ",
                "@serde(unit = ...) requires Quantity[F64, D], Quantity[F32, D], Option[Quantity[T, D]], or Array[Quantity[T, D]], found ",
            );
        }
        Err(d) => return diagnostic(d),
    };
    // ADR 0400 gives generated methods synthetic spans. The seed reuses
    // the derive argument for the method, its end for a generic witness,
    // and the field declarations for generated reads and initializers.
    // Identify those rows from the seed AST, keeping source references,
    // diagnostics and all handwritten impls in the comparison.
    let mut methods = std::collections::HashSet::new();
    let mut fields = std::collections::HashSet::new();
    for item in program.impls.iter().filter(|item| item.derived) {
        for method in &item.methods {
            let site = method.name.span;
            methods.insert(site);
            if !method.generics.is_empty() {
                methods.insert(Span {
                    start: site.end,
                    ..site
                });
            }
            method.body.any(&mut |expr| {
                use shiki_syntax::ExprKind;
                match &expr.kind {
                    // The newtype constructor also types its own name at @inner.
                    ExprKind::Field(_, name) if name.text != "@inner" => {
                        fields.insert(name.span);
                    }
                    ExprKind::Struct(_, values) | ExprKind::Validated(_, values) => {
                        fields.extend(
                            values
                                .iter()
                                .filter(|(name, _)| name.text != "@inner")
                                .map(|(name, _)| name.span),
                        );
                    }
                    _ => {}
                }
                false
            });
        }
    }
    let real = |s: &Span| {
        s.file < package.len() && s.start < SYNTHETIC && s.end < SYNTHETIC && !methods.contains(s)
    };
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
        .filter(|(s, _)| real(s) && !fields.contains(s))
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
    // The driver runs compiler/check.shiki itself: skip the Stage 2 preflight.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("SHIKI_FRONTEND", "stage0")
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
        .map(|c| {
            let mut package = vec![("@".to_owned(), (*c).to_owned())];
            if c.contains("import std.constants") {
                package.push((
                    "std.constants".into(),
                    include_str!("../../shiki-syntax/std/constants.shiki").into(),
                ));
            }
            package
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
        r#"fn f() -> String { "x".pad_start(4, '🍎').pad_end(6, "式") }"#,
        r#"fn f() -> String { "x".pad_start(4, true) }"#,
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

#[test]
fn match_coverage_in_check_lint_and_editor() {
    use serde_json::{Value, json};
    use std::io::Write;
    use std::process::{Command, Stdio};

    let cases = [
        ("E", "E.A | E.B => 1", "E.C => 0"),
        ("Bool", "true => 1", "false => 0"),
        ("Option[Int]", "Some(n) => n", "None => 0"),
        ("Result[Int, String]", "Ok(n) => n", "Err(_) => 0"),
        ("E", "E.A if _y > 0 => 1, E.B => 2, E.C => 3", "E.A => 0"),
        ("Int", "0 => 0, 1 => 1", "_ => 2"),
        (
            "(Bool, Bool)",
            "(true, true) | (false, false) => 1",
            "(true, false) | (false, true) => 0",
        ),
    ];
    let dir = tempfile::tempdir().unwrap();
    let stage =
        std::env::var_os("SHIKI_TEST_STAGE2").or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"));
    let cli = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(dir.path()).env_remove("SHIKI_FRONTEND");
        if let Some(exe) = &stage {
            cmd.env("SHIKI_STAGE2_BIN", exe);
        }
        cmd
    };
    let mut sources = vec![];
    for (ty, arms, extra) in cases {
        for valid in [false, true] {
            let more = if valid {
                format!(", {extra}")
            } else {
                String::new()
            };
            let source = format!(
                "pub enum E {{ A, B, C }}\npub fn f(x: {ty}, _y: Int) -> Int {{ match x {{ {arms}{more} }} }}\nfn main() {{}}\n"
            );
            sources.push(source.clone());
            if stage.is_none() && !cfg!(shiki_embedded_stage2) {
                continue;
            }
            std::fs::write(dir.path().join("main.shiki"), &source).unwrap();
            assert!(
                cli()
                    .args(["fmt", "main.shiki"])
                    .status()
                    .unwrap()
                    .success()
            );
            let source = std::fs::read_to_string(dir.path().join("main.shiki")).unwrap();
            let program = shiki_syntax::load(&source, |_, _| unreachable!()).unwrap();
            let expected = shiki_interpreter::check(&program).err();
            assert_eq!(expected.is_none(), valid, "{source}");
            for action in ["check", "lint"] {
                let out = cli()
                    .args([action, "main.shiki", "--format=json"])
                    .output()
                    .unwrap();
                assert_eq!(out.status.success(), valid, "{action} {source} {out:?}");
                if let Some(d) = &expected {
                    let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
                    assert_eq!(diag["code"], "SHK-M001");
                    assert_eq!(diag["message"], d.message);
                    assert_eq!(diag["span"]["startByte"], d.span.start);
                    assert_eq!(diag["span"]["endByte"], d.span.end);
                }
            }
            let request = json!({"schemaVersion":1,"documentVersion":1,"graphGeneration":1,
                "modules":[{"key":"@","path":"main.shiki","source":source}]});
            let mut child = cli()
                .arg("analysis")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(request.to_string().as_bytes())
                .unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success());
            let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
            let errors: Vec<_> = reply["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|d| d["severity"] == "error")
                .collect();
            assert_eq!(errors.len(), usize::from(!valid), "{reply}");
            if let Some(d) = expected {
                assert_eq!(errors[0]["code"], "SHK-M001");
                assert_eq!(errors[0]["message"], d.message);
                assert_eq!(errors[0]["span"]["start"], d.span.start);
                assert_eq!(errors[0]["span"]["end"], d.span.end);
            }
        }
    }
    // Check specialization of products, payloads, ranges and slice lengths
    // against the seed, including the order used to select a witness.
    sources.extend([
        "fn f(x: (Bool, Bool)) -> Int { match x { (false, false) | (true, true) => 1 } }",
        "fn f(x: Result[Option[Bool], Int]) -> Int { match x { Ok(Some(true)) => 1, Err(_) => 2 } }",
        "fn f(x: U8) -> Int { match x { 0..=127 => 0, 128..=255 => 1 } }",
        "fn f(x: Array[Int]) -> Int { match x { [] => 0, [_, ..] => 1 } }",
        "enum Empty {}\nfn f(x: Empty) -> Int { match x {} }",
        "struct S { a: Bool, b: Int }\nfn f(x: S) -> Int { match x { S { a: true, .. } => 1, S { a: false, .. } => 2 } }",
    ].map(String::from));
    assert_same(&sources.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn missing_field_defaults() {
    let cases = [
        (
            "P { a: 1, b: 2 }",
            "missing field 'c'; it has a default, add '..' to use it",
        ),
        ("P { b: 2 }", "missing field 'a'"),
        ("Q { a: 1 }", "missing field 'c'"),
    ];
    let mut sources = vec![];
    for (literal, message) in cases {
        let source = format!(
            "struct P {{ a: Int, b: Int = 0, c: Int = 0 }}\nstruct Q {{ a: Int, c: Int }}\nfn main() {{ let x = {literal} }}"
        );
        let program = shiki_syntax::load(&source, |_, _| unreachable!()).unwrap();
        let d = shiki_interpreter::check(&program).err().unwrap();
        assert_eq!((d.code, d.message.as_str()), ("SHK-T002", message));
        assert_eq!(shiki_interpreter::diagnostics(&program)[0].message, message);
        sources.push(source);
    }
    assert_same(&sources.iter().map(String::as_str).collect::<Vec<_>>());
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

/// Issue #657. Programs that Stage 0 rejects must not reach Native Core.
#[test]
fn compile_fail_fixtures() {
    macro_rules! files {
        ($($name:literal),* $(,)?) => {
            &[$(include_str!(concat!("../../../tests/compile-fail/", $name, ".shiki"))),*]
        };
    }
    assert_same(files![
        "literal_width",
        "literal_width_negative",
        "literal_width_unsigned",
        "literal_width_pattern",
        "or_pattern_bindings",
        "or_pattern_names",
        "or_pattern_types",
        "format_specifier",
        "format_unused_argument",
    ]);
}

/// The bounds of every width, and one past them, with and without a suffix.
#[test]
fn literal_widths() {
    let mut cases = vec![];
    for (width, min, max) in [
        ("I8", i128::from(i8::MIN), i128::from(i8::MAX)),
        ("I16", i16::MIN.into(), i16::MAX.into()),
        ("I32", i32::MIN.into(), i32::MAX.into()),
        ("U8", 0, u8::MAX.into()),
        ("U16", 0, u16::MAX.into()),
        ("U32", 0, u32::MAX.into()),
        ("U64", 0, u64::MAX.into()),
    ] {
        let suffix = width.to_lowercase();
        for value in [min, max, min - 1, max + 1] {
            cases.push(format!("fn main() {{\n  let x = {value}{suffix}\n}}\n"));
            cases.push(format!("fn main() {{\n  let x: {width} = {value}\n}}\n"));
        }
        let past = (max + 1).min(i64::MAX.into());
        cases.push(format!(
            "fn f(x: {width}) -> Int {{ match x {{ {past} => 1, _ => 2 }} }}\nfn main() {{}}\n"
        ));
        cases.push(format!(
            "fn f(x: {width}) -> {width} {{ x }}\nfn main() {{\n  let x = f({past})\n}}\n"
        ));
    }
    let cases = cases.iter().map(String::as_str).collect::<Vec<_>>();
    assert_same(&cases);
}

/// Bindings of or-patterns, range patterns and `format` templates.
#[test]
fn pattern_and_template_cases() {
    let or = |arm: &str| {
        format!(
            "enum E {{ A(Int, String), B(String, Int), C(Int), D }}\n\
             fn f(v: E) -> Int {{\n  match v {{\n    {arm}\n    _ => 0,\n  }}\n}}\nfn main() {{}}\n"
        )
    };
    let format = |call: &str| format!("fn main() {{\n  let s = format({call})\n}}\n");
    let mut cases = vec![
        or("A(n, s) | B(s, n) => n + s.len(),"),
        or("A(n, s) | B(n, s) => 1,"),
        or("A(n, _) | B(_, n) | C(n) => n,"),
        or("A(n, _) | C(m) => n,"),
        or("C(n) | D => n,"),
        or("D | C(n) => 1,"),
    ];
    for range in [
        "0..=9",
        "9..=0",
        "3..3",
        "3..=3",
        "0..=300",
        "'a'..='z'",
        "'z'..='a'",
    ] {
        let subject = if range.starts_with('\'') {
            "Char"
        } else {
            "U8"
        };
        cases.push(format!(
            "fn f(x: {subject}) -> Int {{ match x {{ {range} => 1, _ => 2 }} }}\nfn main() {{}}\n"
        ));
    }
    cases.extend(
        [
            r#""{:>05}", -3"#,
            r#""{0:1$}", 7, 5u64"#,
            r#""{:q}", 1"#,
            r#""{}", 1, 2"#,
            r#""{} {}", 1"#,
            r#""{1} {0}", 1, 2"#,
            r#""{1}", 1, 2"#,
            r#""{", 1"#,
            r#""}", 1"#,
            r#""{{}}""#,
            r#""{:x}", "a""#,
            r#""{:x}", 255u8"#,
            r#""{:e}", "a""#,
            r#""{:.2}", 1.5"#,
            r#""{:+}", "a""#,
            r#""{0:1$}", 7, "wide""#,
            r#""{:.1$}", 1.5, 2.5"#,
            r#""{:?}", "a""#,
        ]
        .map(format),
    );
    let cases = cases.iter().map(String::as_str).collect::<Vec<_>>();
    assert_same(&cases);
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

/// `SHK-M002`: an arm, a let-else block or an alternative that no value reaches.
#[test]
fn unreachable_arms() {
    assert_same(&[
        r#"enum E { A, B(Int), C { n: Int } }
fn f(x: E) -> Int { match x { _ => 1, E.A => 2 } }
fn main() {}
"#,
        r#"enum E { A, B(Int), C { n: Int } }
fn f(x: E) -> Int { match x { E.A => 1, E.B(_) => 2, E.C { .. } => 3, _ => 4 } }
fn main() {}
"#,
        r#"enum E { A, B(Int), C { n: Int } }
fn f(x: E) -> Int { match x { E.A => 1, E.A => 2, _ => 3 } }
fn main() {}
"#,
        r#"enum E { A, B(Int), C { n: Int } }
fn f(x: E) -> Int { match x { E.B(1) => 1, E.B(_) => 2, E.B(2) => 3, _ => 4 } }
fn main() {}
"#,
        r#"enum E { A, B(Int), C { n: Int } }
fn f(x: E) -> Int { match x { E.C { n: 1 } => 1, E.C { n: 1 } => 2, _ => 3 } }
fn main() {}
"#,
        r#"enum E { A, B(Int), C { n: Int } }
fn f(x: E) -> Int { match x { .A => 1, .A => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Bool) -> Int { match x { true => 1, false => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Bool) -> Int { match x { true => 1, true => 2, false => 3 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { _ => 1, 0 => 2 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { n => n, _ => 2 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { 0 => 1, 0 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { 1..=9 => 1, 1..=9 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: U8) -> Int { match x { 0 => 1, 0 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: U8) -> Int { match x { 0u8 => 1, 0u8 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Char) -> Int { match x { 'a' => 1, 'a' => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Char) -> Int { match x { 'a'..='z' => 1, 'a'..='z' => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: String) -> Int { match x { "a" => 1, "" => 2, "" => 3, _ => 4 } }
fn main() {}
"#,
        r#"fn f(x: String) -> Int { match x { "ab" .. rest => 1, "ab" .. more => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: String) -> Int { match x { "ab" .. rest => 1, "ab" .. "c" => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Option[Int]) -> Int { match x { Some(_) => 1, None => 2, Some(0) => 3 } }
fn main() {}
"#,
        r#"fn f(x: Option[Int]) -> Int { match x { Some(0) => 1, None => 2, Some(0) => 3, _ => 4 } }
fn main() {}
"#,
        r#"fn f(x: Result[Int, String]) -> Int { match x { Ok(_) => 1, Err(_) => 2, Err("a") => 3 } }
fn main() {}
"#,
        r#"fn f(x: Unit) -> Int { match x { () => 1, () => 2 } }
fn main() {}
"#,
        r#"fn f(x: Unit) -> Int { match x { () => 1, _ => 2 } }
fn main() {}
"#,
        r#"fn f(x: (Bool, Bool)) -> Int { match x { (true, _) => 1, (_, true) => 2, (false, false) => 3, (true, true) => 4 } }
fn main() {}
"#,
        r#"fn f(x: (Bool, Int)) -> Int { match x { (true, _) => 1, (false, n) => n, _ => 4 } }
fn main() {}
"#,
        r#"struct P { x: Int, y: Bool }
fn f(x: P) -> Int { match x { P { x: 1, .. } => 1, P { x: 1, y: true } => 2, _ => 3 } }
fn main() {}
"#,
        r#"struct P { x: Int, y: Bool }
fn f(x: P) -> Int { match x { P { .. } => 1, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Array[Int]) -> Int { match x { [x, ..rest] => x, [_, ..] => 1, _ => 0 } }
fn main() {}
"#,
        r#"fn f(x: Array[Int]) -> Int { match x { [] => 0, [_] => 1, [_, .., _] => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Array[Bool]) -> Int { match x { [true, ..] => 1, [.., true] => 2, [true, false] => 3, _ => 4 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { n @ 1 => n, 1 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { 1 | 2 => 1, 2 | 1 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { 1 | 2 => 1, 2 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { 1 | 2 | 1 => 0, _ => 1 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { 1 => 0, 1 | 2 => 1, _ => 2 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { 1..=9 | 5 => 0, _ => 1 } }
fn main() {}
"#,
        r#"fn f(x: Option[Int]) -> Int { match x { Some(1 | 1) => 0, _ => 1 } }
fn main() {}
"#,
        r#"fn f(x: Option[Int]) -> Int { match x { Some(1) => 0, Some(1 | 2) => 2, _ => 1 } }
fn main() {}
"#,
        r#"fn f(x: Option[Int]) -> Int { match x { Some(1) => 0, None | Some(1 | 2) => 1, _ => 2 } }
fn main() {}
"#,
        r#"fn f(x: Option[Int]) -> Int { match x { Some(1 | 2) | Some(2 | 3) => 0, _ => 1 } }
fn main() {}
"#,
        r#"fn f(x: (Int, Bool)) -> Int { match x { (1 | 2, true) => 0, (3 | 1, true | false) => 1, (2, true | false) => 2, (2 | 4, false) => 3, _ => 4 } }
fn main() {}
"#,
        r#"fn f(x: Array[Int]) -> Int { match x { [1 | 2, ..] => 0, [.., 1 | 2] => 1, [3 | 1] => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Array[Int]) -> Int { match x { [1 | 1, ..] => 0, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: String) -> Int { match x { "a" .. ("b" | "b") => 0, _ => 1 } }
fn main() {}
"#,
        r#"enum E { A, B(Int), C { n: Int } }
fn f(x: Option[Option[E]]) -> Int { match x { Some(Some(E.A | E.B(1 | 2))) => 0, Some(Some(E.B(2) | E.A)) => 1, _ => 2 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { 1 if x > 0 => 0, 1 => 1, 1 if x > 2 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { _ => 0, _ if x > 2 => 2 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { 1 | 1 if x > 0 => 0, _ => 1 } }
fn main() {}
"#,
        r#"enum E { A, B(Int), C { n: Int } }
fn f(x: E) -> Int { match x { E.A => 1, E.A => 2 } }
fn main() {}
"#,
        r#"fn f(n: Int) -> Int {
  let v = n else { return 0 }
  v
}
fn main() {}
"#,
        r#"fn f(n: Int) -> Int {
  let mut v = n else { return 0 }
  v
}
fn main() {}
"#,
        r#"fn f(p: (Int, Int)) -> Int {
  let _ = p else { return 0 }
  1
}
fn main() {}
"#,
        r#"fn f(p: (Int, Int)) -> Int {
  let (a, b) = p else { return 0 }
  a + b
}
fn main() {}
"#,
        r#"fn f(b: U8) -> Int {
  let 0..=255 = b else { return 0 }
  1
}
fn main() {}
"#,
        r#"const A: Int = 3
fn f(x: Int) -> Int { match x { A => 1, 3 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { let g = fn(y: Int) { match y { _ => 1, 0 => 2 } }
  g(x) }
fn main() {}
"#,
    ]);
}

/// A guard keeps later arms reachable, an integer interval is only a lint
/// (ADR 0138), and the arm that `if let` adds may be dead.
#[test]
fn reachable_arms() {
    assert_same(&[
        r#"fn f(x: Int) -> Int { match x { _ if x > 0 => 1, 0 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Bool) -> Int { match x { true if 1 > 0 => 1, true => 2, false => 3 } }
fn main() {}
"#,
        r#"enum E { A, B(Int), C { n: Int } }
fn f(x: E) -> Int { match x { E.A if true => 1, E.B(n) if n > 0 => n, E.A => 2, E.B(_) => 3, .C { n } => n } }
fn main() {}
"#,
        r#"fn f(x: U8) -> Int { match x { 0..=255 => 1, _ => 2 } }
fn main() {}
"#,
        r#"fn f(x: U8) -> Int { match x { 0..=99 => 1, 100..=255 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { 1..=5 => 1, 3 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: U8) -> Int { match x { 0 => 1, 0u8 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Int) -> Int { match x { 1..=9 => 1, 2 | 3 => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: Char) -> Int { match x { 'a'..='z' => 1, 'b' => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: String) -> Int { match x { "ab" .. rest => 1, "abc" => 2, "a" .. rest => 3, _ => 4 } }
fn main() {}
"#,
        r#"fn f(x: Option[Int]) -> Int { match x { Some(1 | 2) | None => 0, Some(_) => 1 } }
fn main() {}
"#,
        r#"fn f(x: Option[Int]) -> Int { match x { Some(1 | 2) | _ => 0 } }
fn main() {}
"#,
        r#"fn f(x: Array[Int]) -> Int { match x { [1 | 2, ..] => 0, [.., 1 | 2] => 1, _ => 3 } }
fn main() {}
"#,
        r#"fn f(x: (Bool, Bool)) -> Int { match x { (true, _) => 1, (_, true) => 2, _ => 3 } }
fn main() {}
"#,
        r#"fn f(o: Option[Int]) -> Int {
  if let v = o { v.unwrap_or(0) } else { 1 }
}
fn main() {}
"#,
        r#"fn f(o: Option[Int]) -> Int {
  let Some(v) = o else { return 0 }
  v
}
fn main() {}
"#,
        r#"fn f() -> Int { let mut n = 0
  while let (a, _) = (n, 1) { n = a + 1
 if n > 3 { break } }
  n }
fn main() {}
"#,
    ]);
}

/// `SHK-N002`: a `let` cannot take the name of a variant of its module, unless
/// several enums declare it (ADR 0124).
#[test]
fn let_names_a_variant() {
    assert_same(&[
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  let N = 42
  println(N)
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  let mut N = 42
  N = 1
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  let N: Int = 42
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  let Pair = 1
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  if true { let N = 1
 println(N) }
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  let f = fn() { let N = 1
 N }
  println(f())
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  let N = missing
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  let Red = 1
  println(Red)
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  let Other = 1
  println(Other)
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  let n = 1
  println(n)
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  let (a, b) = (1, 2)
  println(a + b)
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  for i in 0..<2 { let On = i
 println(On) }
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  let Op = 1
  println(Op)
}
"#,
        r#"enum Op { Nop, N, Pair(Int) }
enum L { Red, On }
enum M { Red, Off }
fn main() effects { Console } {
  let None = 5
}
"#,
        r#"fn f(N: Int) -> Int { N }
enum E { N }
fn main() {}
"#,
        r#"fn N() -> Int { 1 }
fn main() {
  let N = 1
}
"#,
    ]);
}

/// `SHK-T007`: an impl of a standard trait has the members of ADR 0104.
#[test]
fn standard_impls_disagree() {
    assert_same(&[
        // Associated types must be copyable, before any other rule of the impl.
        r#"affine struct Tok { v: Int }
struct P { x: Int }
impl Add for P { type Output = Tok
 fn add(self: Self, rhs: Self) -> Tok { Tok { v: self.x + rhs.x } } }
fn main() {}
"#,
        r#"affine struct Tok { v: Int }
struct P { x: Int }
impl Iterator for P { type Item = Option[Tok]
 fn next(self: Self) -> Option[(Option[Tok], P)] { None } }
fn main() {}
"#,
        r#"affine struct Tok { v: Int }
struct P { x: Int }
impl Add for P { type Output = (Int, Tok)
 fn wrong(self: Self, rhs: Self) -> Int { 1 } }
fn main() {}
"#,
        r#"affine struct Tok[T] { v: T }
struct P { x: Int }
impl TryFrom[Int] for P { type Error = Tok[Int]
 fn try_from(n: Int) -> Result[P, Tok[Int]] { Ok(P { x: n }) } }
fn main() {}
"#,
        r#"affine enum Tok { A(Int), B }
struct P { x: Int }
impl Add for P { type Output = Int
 type Output = Tok
 fn add(self: Self, rhs: Self) -> Int { 1 } }
fn main() {}
"#,
        // Hash requires Eq, before any rule about the fields.
        r#"@derive(Hash)
struct P { x: Int }
fn main() {}
"#,
        r#"@derive(Hash)
enum E { A(Int), B }
fn main() {}
"#,
        r#"@derive(Hash)
struct P { x: F64 }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display for Foo { fn totally_wrong(self: Self) -> Int { 1 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display for Foo { fn to_string(self: Self) -> Int { 42 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display for Foo { fn to_string(self: Self, n: Int) -> String { "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display for Foo { fn to_string() -> String { "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display for Foo { fn to_string(self: Self) -> String effects { Console } { println(1)
 "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display for Foo { fn to_string[U](self: Self) -> String { "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display for Foo { fn to_string(self: Self) -> String { "" }
fn to_string(self: Self) -> String { "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display for Foo { type Output = Int
 fn to_string(self: Self) -> String { "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display[Int] for Foo { fn to_string(self: Self) -> String { "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display for Int { fn to_string(self: Self) -> String { "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display for Missing { fn to_string(self: Self) -> String { "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Eq for Foo { fn eq(self: Self, other: Self) -> Bool { true } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Eq for Foo {}
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Eq for Int {}
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Hash for Foo { fn hash(self: Self) -> Int { 0 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl[T] Hash for Box[T] {}
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Ord for Foo {}
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Ord for K {}
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Ord for Foo { fn cmp(self: Self, other: Self) -> Int { 0 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Ord for K { fn cmp(self: Self, other: Self) -> Bool { true } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Ord for K { fn cmp(self: Self, other: Int) -> Int { 0 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Ord for K { fn min(self: Self, other: Self) -> Self { self } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Ord for K { fn cmp(self: Self, other: Self) -> Int { 0 }
 fn clamp(self: Self, lo: Self) -> Self { lo } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Default for Foo {}
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Default for Foo { fn default() -> Int { 1 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Default for Foo { fn default(self: Self) -> Self { self } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Default for Foo { fn default(n: Int) -> Self { Foo { x: n } } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl From for Foo { fn from(n: Int) -> Self { Foo { x: n } } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl From[Int] for Foo {}
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl From[Int] for Foo { fn from(n: Bool) -> Self { Foo { x: 1 } } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl From[Int] for Foo { fn from(n: Int) -> Int { n } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl From[Int, Int] for Foo { fn from(n: Int) -> Self { Foo { x: n } } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl From[Int] for String { fn from(n: Int) -> String { "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl From[Loc] for String { fn from(n: Loc) -> Int { 1 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl TryFrom[Int] for Foo { fn try_from(n: Int) -> Result[Self, String] { Err("") } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl TryFrom[Int] for Foo { type Error = Int
 fn try_from(n: Int) -> Result[Self, String] { Err("") } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl TryFrom[Int] for Foo { type Error = String }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl TryFrom[Int] for Foo { type Error = String
 type Error = Int
 fn try_from(n: Int) -> Result[Self, String] { Err("") } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Parse for Foo { type Error = String
 fn parse(n: Int) -> Result[Self, String] { Err("") } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Parse for Foo {}
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Iterator for Foo {}
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Iterator for Foo { type Item = Int }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Iterator for Foo { type Item = Int
 fn next(self: Self) -> Option[Int] { None } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl IntoIterator for Foo { type Item = Int
 fn into_iter(self: Self) -> Array[Int] { [] } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Add for Foo { fn add(self: Self, other: Self) -> Self { self } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Add for Foo { type Output = Foo }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Add for Foo { type Output = Int
 fn add(self: Self, other: Self) -> Self { self } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Add for Foo { type Output = Foo
 fn plus(self: Self, other: Self) -> Self { self } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Sub[Int] for Foo { type Output = Foo
 fn sub(self: Self, other: Self) -> Self { self } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Mul for Int { type Output = Int
 fn mul(self: Self, other: Int) -> Int { 1 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Mul[Loc] for F64 { type Output = F64
 fn mul(self: F64, other: Loc) -> Int { 1 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Neg for Foo { type Output = Foo
 fn neg(self: Self, n: Int) -> Self { self } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Index for Foo { type Output = Int
 fn index(self: Self, n: Int) -> Int { n } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Index[Int] for Foo { type Output = Int
 fn index(self: Self, n: Bool) -> Int { 1 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Neg for Int { type Output = Int
 fn neg(self: Self) -> Int { 1 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Index[Loc] for Int { type Output = Int
 fn index(self: Self, n: Loc) -> Int { 1 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl[T] Display for Box[T] { fn to_string(self: Self) -> Bool { true } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl[T] Default for Box[T] {}
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl[T] Display for Array[T] { fn to_string(self: Self) -> String { "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl[T] Iterator for Box[T] { type Item = T
 fn next(self: Self) -> Option[T] { None } }
fn main() {}
"#,
    ]);
}

/// Impls that agree with their standard trait, and a source trait of its name.
#[test]
fn standard_impls_agree() {
    assert_same(&[
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display for Foo { fn to_string(self: Self) -> String { "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Display for Foo {}
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Ord for K { fn cmp(self: Self, other: Self) -> Int { self.x - other.x }
 fn max(self: Self, other: Self) -> Self { self } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Default for Foo { fn default() -> Self { Foo { x: 1 } } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl From[Int] for Foo { fn from(n: Int) -> Self { Foo { x: n } } }
impl From[Bool] for Foo { fn from(n: Bool) -> Foo { Foo { x: 0 } } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl From[Loc] for String { fn from(n: Loc) -> String { "" } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl TryFrom[Int] for Foo { type Error = String
 fn try_from(n: Int) -> Result[Self, Self.Error] { Err("") } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Parse for Foo { type Error = Int
 fn parse(s: String) -> Result[Foo, Int] { Err(1) } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Iterator for Foo { type Item = Int
 fn next(self: Self) -> Option[(Int, Self)] { None } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl IntoIterator for Foo { type Item = Int
 fn into_iter(self: Self) -> Iterator[Int] { [1].iter() } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl[T] Iterator for Box[T] { type Item = T
 fn next(self: Self) -> Option[(T, Self)] { None } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Add for Foo { type Output = Int
 fn add(self: Foo, other: Foo) -> Int { 1 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Mul[Loc] for F64 { type Output = F64
 fn mul(self: F64, other: Loc) -> F64 { self } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Neg for Foo { type Output = Foo
 fn neg(self: Self) -> Self { self } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
impl Index[(Int, Int)] for Foo { type Output = Int
 fn index(self: Self, at: (Int, Int)) -> Int { at.0 } }
fn main() {}
"#,
        r#"struct Foo { x: Int }
struct Loc { v: Int }
struct Box[T] { v: T }
@derive(Eq)
struct K { x: Int }
trait Display { fn show(self: Self) -> Int }
impl Display for Foo { fn show(self: Self) -> Int { 1 } }
fn main() {}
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
/// module. Compare definitions, typed spans and the first diagnostic.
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
            let name = p
                .strip_prefix(root())
                .unwrap_or(p)
                .to_string_lossy()
                .replace('\\', "/");
            (name, vec![("@".to_owned(), s.clone())])
        })
        .unzip();
    let failures = compare(&names, &packages);
    if std::env::var("SHIKI_SELFHOST_REPORT").is_ok() {
        eprintln!(
            "Corpus matched {} / {}",
            names.len() - failures.len(),
            names.len()
        );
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

/// Stage 2 also notes the type of an `Ai.tool` call, from which it generates
/// the codec of the result (ADR 0349).
const KNOWN_GAPS: &[&str] = &["examples/ai-services.shiki"];

// ADR 0338 expands the constructor set and adds tensor negation. Pin both
// sides of these differences explicitly because the seed is frozen.
#[test]
fn tensor_extensions_since_stage0() {
    let cases = [
        (
            "fn f() { let x = Tensor[F64, 2].bogus([1.0, 2.0]) }",
            "! SHK-P001 0:37:38 expected from_csv\n",
            "! SHK-P001 0:37:38 expected tensor constructor\n",
        ),
        (
            "fn f() { let x = Tensor[F64, 2].from_milli(1.0) }",
            "! SHK-P001 0:42:43 expected from_csv\n",
            "! SHK-P001 0:42:43 expected tensor constructor\n",
        ),
        (
            "fn f(a: Tensor[F64, 1]) { let b = -a }",
            "! SHK-T001 0:34:36 operator '-' is not defined for Tensor[F64, 1]\n",
            concat!(
                "def 0:3:4 0:3:4\n",
                "def 0:5:6 0:5:6\n",
                "def 0:30:31 0:30:31\n",
                "def 0:35:36 0:5:6\n",
                "type 0:3:4 fn(Tensor[F64, 1]) -> Unit\n",
                "type 0:5:6 Tensor[F64, 1]\n",
                "type 0:24:38 Unit\n",
                "type 0:30:31 Tensor[F64, 1]\n",
                "type 0:34:36 Tensor[F64, 1]\n",
                "type 0:35:36 Tensor[F64, 1]\n",
            ),
        ),
    ];
    let packages = cases.map(|(source, _, _)| vec![("@".into(), source.into())]);
    let output = run(&packages);
    let mut parts = output.as_str();
    for (package, (source, seed, current)) in packages.iter().zip(cases) {
        assert_eq!(reference(package), seed, "{source}");
        assert_eq!(frame(&mut parts), current, "{source}");
    }
    assert!(parts.is_empty());
}

#[test]
fn scientific_types() {
    let mut cases = vec![
        "fn f(a: Array[Quantity[F64, Meter]]) { let x = 1.0 / a }",
        "fn f(v: Vector[Quantity[F64, Meter], 2]) { let x = 1.0 / v }",
        "fn f(m: Matrix[Quantity[F64, Meter], 2, 3]) { let x = 1.0 / m }",
        "fn f(v: Vector[F64, 2]) -> Vector[F64, 3] { v }",
        "fn f(m: Matrix[F64, 2, 3]) -> Matrix[F64, 3, 3] { m }",
        "fn f[const N: Nat](m: Matrix[F64, N, 3]) -> Matrix[F64, N, 2] { m }",
        "fn f() { let x = Quantity[F64, Meter].bogus(1.0) }",
        "fn f() { let x = Quantity[F64, Meter].x(1.0) }",
        r#"struct S { @serde(unit = "μm") x: Quantity[F64, Meter] }"#,
        r#"struct S { @serde(unit = "s⁻¹") x: Quantity[F64, Hertz] }"#,
        r#"struct S { @serde(unit = "m⁻²") x: Quantity[F64, Meter ^ -2] }"#,
        r#"struct S { @serde(unit = "m⁴") x: Quantity[F64, Meter ^ 4] }"#,
        r#"struct S { @serde(unit = "m¹⁰") x: Quantity[F64, Meter ^ 10] }"#,
        "struct R { h: Int, y: F64 } fn f(t: Quantity[F64, Second]) -> R { R { h: 1, y: t.to(h) } }",
        "fn f(t: Quantity[F64, Second]) -> F64 { let h = t.to(h); h }",
        r#"
struct S { x: Int }
impl S { fn to(self: S, n: Int) -> Int { self.x + n } }
fn closure(s: S) -> Int { let g: fn(Int) -> Int = fn(h) { s.to(h) }; g(2) }
fn tuple(s: S) -> Int { let (h, _) = (2, 3); s.to(h) }
fn branch(s: S, o: Option[Int]) -> Int { if let Some(h) = o { s.to(h) } else { 0 } }
fn arm(s: S, o: Option[Int]) -> Int { match o { Some(h) => s.to(h), None => 0 } }
fn record(s: S) -> Int { let S { x: h } = s; s.to(h) }
fn at_bind(s: S, n: Int) -> Int { match n { h @ _ => s.to(h) } }
fn loops(s: S, o: Option[Int], t: Quantity[F64, Second]) -> F64 {
  while let Some(h) = o { assert s.to(h) >= 0; break }
  for h in [1, 2] { assert s.to(h) >= 0 }
  t.to(h)
}
"#,
        "fn f(a: Tensor[F64, 0]) {}",
        "fn f(a: Tensor[F64, Int]) {}",
        "fn f(a: Vector[F64, 0]) {}",
        "fn f(a: Quantity[F64, Foo]) {}",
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
        // Unit conversions and errors from shiki-interpreter/tests/units.rs.
        include_str!("../../../examples/units.shiki"),
        r#"
fn main() effects { Console } {
  println(Quantity[F64, Joule](1.0e-9))
  println(Quantity[F64, Meter](1.0e10))
  println(Quantity[F64, Meter](0.0).format_unit(Meter, 3))
  println(Quantity[F64, Milli[Volt]](-12.5).format_unit(Milli[Volt], 2))
  println(Quantity[F64, Volt](9.9999).format_unit(Volt, 3))
  println(Quantity[F64, eV](1.0).format_unit(Joule, 5))
}
"#,
        r#"
fn voltage(v: Quantity[F64, Milli[Volt]]) -> Quantity[F64, Volt] { v }
fn main() {
  let v: Quantity[F64, Milli[Volt]] = voltage(Quantity[F64, Volt](1.25))
  assert v.to(Milli[Volt]) == 1250.0
  assert v == Quantity[F64, Milli[Volt]](1250.0)
  assert v == Quantity[F64, Volt].from_milli(1250.0)
  assert Quantity[F64, Milli[Ampere] * Hour / Gram](1.0).to(Coulomb / Kilogram) == 3600.0
  let conductance = Quantity[F64, Milli[Siemens] / Centi[Meter]](12.5)
  assert (conductance.to(SiemensPerMeter) - 1.25).abs() < 1e-14
  assert (conductance.to(Milli[Siemens] / Centi[Meter]) - 12.5).abs() < 1e-14
  let one = Quantity[F64, ElectronVolt](1.0)
  assert one.to(Joule) == 1.602176634e-19
  assert Quantity[F64, Joule](1.602176634e-19).to(eV) == 1.0
  assert Quantity[F64, Minute](60.0).to(Hour) == 1.0
  assert Quantity[F64, Milli[Liter]](1000.0).to(CubicMeter) == 0.001
  assert Quantity[F64, Angstrom](1.0).to(Meter) == 1.0e-10
  assert Quantity[F64, Å](1.0).to(Pico[Meter]) == 100.0
  assert Quantity[F64, atm](1.0).to(bar) == 1.01325
  let volume = Quantity[F64, Centi[Meter] ^ 3](10.0)
  assert (volume.to(Milli[Liter]) - 10.0).abs() < 1e-12
  assert Quantity[F64, Joule / (Ampere * Second)](1.0).to(Volt) == 1.0
}
"#,
        r#"
fn main() {
  let ice: Quantity[F64, Kelvin] = Quantity[F64, Celsius](0.0)
  assert ice.to(Kelvin) == 273.15
  assert (ice.to(Fahrenheit) - 32.0).abs() < 1.0e-10
  let steam = Quantity[F64, Fahrenheit](212.0)
  assert (steam.to(Celsius) - 100.0).abs() < 1.0e-10
  let difference: Quantity[F64, DeltaCelsius] = steam - ice
  assert (difference.to(DeltaFahrenheit) - 180.0).abs() < 1.0e-10
  let step = Quantity[F64, DeltaFahrenheit](18.0)
  assert step.to(DeltaKelvin) == 10.0
  assert (ice + step).to(Celsius) == 10.0
  assert (step + ice).to(Celsius) == 10.0
  assert (ice - step).to(Celsius) == -10.0
}
"#,
        r#"
import std.constants as c
fn main() {
  let v = Quantity[F64, Meter](-4.0)
  assert (v ** 2).sqrt() == v.abs()
  assert v.pow(0).to(One) == 1.0
  assert v.powi(-2).to(One / SquareMeter) == 0.0625
  assert v.min(Quantity[F64, Centi[Meter]](-500.0)).to(Meter) == -5.0
  assert v.max(v.abs()).to(Meter) == 4.0
  let speed = Quantity[F64, SquareMeter / Second ^ 2](25.0).sqrt()
  assert speed.to(MeterPerSecond) == 5.0
  assert (c.F().to(Coulomb / Mole) - 96485.33212331).abs() < 1e-7
  assert (c.R().to(Joule / (Mole * Kelvin)) - 8.31446261815324).abs() < 1e-13
  assert c.R() == c.k_B() * c.N_A()
  assert c.e() * Quantity[F64, Volt](1.0) == Quantity[F64, eV](1.0)
  assert c.h().to(Joule * Second) == 6.62607015e-34
  assert c.c().to(MeterPerSecond) == 299792458.0
}
"#,
        r#"
struct Sample { x: Int }
impl Sample { fn to(self: Sample, n: Int) -> Int { self.x + n } }
fn main() {
  let h = 4
  let s = Sample { x: 5 }
  assert s.to(h) == 9
  assert s.to((h)) == 9
  assert Quantity[F64, Watt](2.0).to((Joule / Second)) == 2.0
}
"#,
        r#"
fn main() effects { Console } {
  let ratio = Quantity[F64, Meter](3.0) / Quantity[F64, Meter](2.0)
  println(ratio)
  println([ratio, Quantity[F64, One](2.0e10)])
  println(Quantity[F64, Hertz](2.0) * Quantity[F64, Second](4.0))
}
"#,
        "fn main() { let n = 2; let x = Quantity[F64, Volt](1.0).to(Milli[Ampere]) }",
        "fn main() { let n = 2; let x = Quantity[F64, Milli[Siemens]](1.0).format_unit(SiemensPerMeter, 4) }",
        "fn main() { let n = 2; let x = Quantity[F64, Celsius](1.0).to(DeltaKelvin) }",
        "fn main() { let n = 2; let x = Quantity[F64, DeltaKelvin](1.0).to(Fahrenheit) }",
        "fn main() { let n = 2; let x = Quantity[F64, Kelvin](1.0) + Quantity[F64, Celsius](1.0) }",
        "fn main() { let n = 2; let x = Quantity[F64, DeltaKelvin](1.0) - Quantity[F64, Kelvin](1.0) }",
        "fn main() { let n = 2; let x = Quantity[F64, Milli[Celsius]](1.0) }",
        "fn main() { let n = 2; let x = Quantity[F64, Joule / Fahrenheit](1.0) }",
        "fn main() { let n = 2; let x = Quantity[F64, Celsius ^ 2](1.0) }",
        "fn main() { let n = 2; let x = Quantity[F64, Volt](1.0).sqrt() }",
        "fn main() { let n = 2; let x = Quantity[F64, Volt](1.0).min(Quantity[F64, Watt](1.0)) }",
        "fn main() { let n = 2; let x = Quantity[F64, Meter](1.0).powi(n) }",
        "fn main() { let n = 2; let x = Quantity[F64, Meter](1.0) ** n }",
        "fn main() { let n = 2; let x = Quantity[F64, SquareMeter](1.0).powi(32767) }",
        "fn main() { let n = 2; let x = Quantity[F64, Milli[Meter] ^ 200](1.0) }",
        "fn main() { let n = 2; let x = Quantity[F64, Hour ^ 200](1.0) }",
        "fn main() { let s = Quantity[F64, Ohm](1.0).format_unit(Ohm, 0) }",
        "fn main() { let s = Quantity[F64, Ohm](1.0).format_unit(Ohm, 18) }",
        "fn f(a: Quantity[F64, Celsius], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a+a }",
        "fn f(a: Quantity[F64, Celsius], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a-a }",
        "fn f(a: Quantity[F64, Celsius], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a*2.0 }",
        "fn f(a: Quantity[F64, Celsius], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = 2.0*a }",
        "fn f(a: Quantity[F64, Celsius], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a/2.0 }",
        "fn f(a: Quantity[F64, Celsius], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a ** 2 }",
        "fn f(a: Quantity[F64, Celsius], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a.pow(2) }",
        "fn f(a: Quantity[F64, Celsius], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a.sqrt() }",
        "fn f(a: Quantity[F64, Celsius], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = (a+b)*2.0 }",
        "fn f(a: Quantity[F64, Celsius], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = (a-b)*2.0 }",
        "fn f(a: Quantity[F64, Celsius], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a.min(k)*2.0 }",
        "fn f(a: Quantity[F64, Celsius], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = k.max(a)*2.0 }",
        "fn f(a: Quantity[F64, Fahrenheit], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a+a }",
        "fn f(a: Quantity[F64, Fahrenheit], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a-a }",
        "fn f(a: Quantity[F64, Fahrenheit], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a*2.0 }",
        "fn f(a: Quantity[F64, Fahrenheit], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = 2.0*a }",
        "fn f(a: Quantity[F64, Fahrenheit], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a/2.0 }",
        "fn f(a: Quantity[F64, Fahrenheit], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a ** 2 }",
        "fn f(a: Quantity[F64, Fahrenheit], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a.pow(2) }",
        "fn f(a: Quantity[F64, Fahrenheit], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a.sqrt() }",
        "fn f(a: Quantity[F64, Fahrenheit], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = (a+b)*2.0 }",
        "fn f(a: Quantity[F64, Fahrenheit], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = (a-b)*2.0 }",
        "fn f(a: Quantity[F64, Fahrenheit], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = a.min(k)*2.0 }",
        "fn f(a: Quantity[F64, Fahrenheit], b: Quantity[F64, DeltaKelvin], k: Quantity[F64, Kelvin]) { let x = k.max(a)*2.0 }",
        "fn f(x: Quantity[F64, Meter ^ 32767 * Meter]) {}",
        "fn f(x: Quantity[F64, SquareMeter ^ 32767]) {}",
        "fn f(x: Quantity[F64, Meter ^ -32768 / Meter]) {}",
        "fn f(x: Quantity[F64, Milli[Meter] ^ 105]) {}",
        "fn f(x: Quantity[F64, Hour ^ 200]) {}",
        "fn f(x: Quantity[F64, Meter ^ 32768]) {}",
        "fn f(a: Quantity[F64, Watt]) { let x = a.to(Milli[Foo]) }",
        "fn f(a: Quantity[F64, Watt]) { let x = a.to(Meter, 1) }",
        "fn f(a: Quantity[F64, Watt]) { let x = a.format_unit(Meter) }",
        "fn f(a: Quantity[F64, Watt]) { let x = a.format_unit((Joule / Second), 3) }",
        "fn f(a: Quantity[F64, Watt]) { let x = a.to((Joule / Second)) }",
        "fn f() { let x = Quantity[F64, Meter].from_csv(1.0) }",
        "fn f() { let x = Quantity[F64, Celsius].from_milli(1.0) }",
        "fn f(a: Complex) {}",
        "fn f(a: Complex[F64, F64]) {}",
        "fn f(a: Matrix[F64, 2]) {}",
        "fn f(a: Matrix[F64, 2, 3, 4]) {}",
        "fn f(a: Vector[F64]) {}",
        "fn f(a: Vector[F64, 2, 3]) {}",
        r#"type Mat[const M: Nat, const N: Nat] = Tensor[F64, M, N]
fn f(a: Mat[2, 0]) {}"#,
        r#"type Mat[const M: Nat, const N: Nat] = Tensor[F64, M, N]
fn f(a: Mat[2000, 2000]) {}"#,
        r#"type Mat[const M: Nat, const N: Nat] = Tensor[F64, M, N]
fn f(a: Mat[2, 3]) {}"#,
        r#"const N: Int = 3
fn f(a: Tensor[F64, N]) -> Tensor[F64, 3] { a }"#,
        r#"const N: Int = -1
fn f(a: Tensor[F64, N]) -> Tensor[F64, 3] { a }"#,
        r#"const N: Int = 0
fn f(a: Tensor[F64, N]) -> Tensor[F64, 3] { a }"#,
        r#"const N: Bool = true
fn f(a: Tensor[F64, N]) -> Tensor[F64, 3] { a }"#,
        r#"const N: Int = comptime { 1 + 2 }
fn f(a: Tensor[F64, N]) -> Tensor[F64, 3] { a }"#,
        "struct P { x: Int } impl P { fn grad(self: P, n: Int) -> Int { self.x + n } } fn f(p: P) -> Int { p.grad(1) }",
        "struct P { x: Int } impl P { fn value_and_grad(self: P, n: Int) -> Int { self.x + n } } fn f(p: P) -> Int { p.value_and_grad(1) }",
        "struct P { x: Int } impl P { fn hvp(self: P, n: Int) -> Int { self.x + n } } fn f(p: P) -> Int { p.hvp(1) }",
        "fn f[T](x: Tensor[F64, T]) {}",
        "fn f[const N: Nat](x: N) {}",
        "fn f[const N: Nat](x: Tensor[F32, N]) -> Tensor[F64, N] { x }",
        "fn f[const N: Nat](x: Tensor[F64, N, N]) -> Tensor[F64, N] { x }",
        "fn f(a: Vector[Int, 2]) { let z = a.norm() }",
        "fn f(a: Vector[Quantity[F64, Kelvin], 2]) { let z = a.norm() }",
        "fn f(a: Vector[Quantity[F64, DeltaKelvin], 2]) { let z = a.norm() }",
        "fn f(a: Vector[Quantity[F64, Meter], 2]) -> Quantity[F64, SquareMeter] { a.dot(a) }",
        "fn f(a: Matrix[F64, 2, 2]) { let z = a.sum() }",
        "fn f(a: Matrix[F64, 2, 3]) { let z = a.matmul(a.transpose()); let b = a[0][1]; let c = a.rows() + a.cols(); let d = a.to_array() }",
        "fn f(a: Vector[F64, 2]) { let z = a.get(0); let n = a.len(); let b = a.iter(); for x in a { assert x == 1.0 } }",
        "fn f() { let v: Vector[F64, 3] = [1.0, 2.0] }",
        "fn f(a: Vector[F64, 3]) { let b = a + [1.0, 2.0, 3.0]; let x = 2.0 * -a; let y = 10.0 - a; let z = a <= b }",
        "fn f(a: Vector[F64, 3]) { let mut b = a; b += a; b -= a; b *= 2.0; b /= 2.0 }",
        "fn f(a: Vector[F64, 3], b: Vector[F64, 4]) { let z = a + b }",
        "fn f[const N: Nat](a: Vector[F64, N], b: Vector[F64, 3]) { let z = a + b }",
        "fn f(d: Array[Quantity[F64, Meter]], t: Array[Quantity[F64, Second]]) -> Array[Quantity[F64, MeterPerSecond]] { d / t }",
        "fn f(x: Array[Quantity[F64, Meter]]) { let y = x.fft(); let z = x.coordinates() }",
        "fn f(x: Array[F32]) { let y = x.rfft() }",
        "fn f(x: Array[Complex[F64]]) { let y = x.window(\"hann\") }",
        "struct S { @serde(unit = \"m\") x: Quantity[F64, Second] }",
        "struct S { @serde(unit = \"foo\") x: Quantity[F64, Second] }",
        "struct S { @serde(unit = \"m\") x: Int }",
        "struct S { @serde(unit = \"ms\") x: Quantity[F64, Second] }",
        r#"fn main() effects { Console } {

        let a = Tensor[F64, 3, 3]([0.0, 4.0, 1.0, 1.0, 0.0, 2.0, 1.0, 2.0, 0.0])
        let x = Tensor[F64, 3, 2]([1.0, -2.0, 3.0, 4.0, 5.0, -6.0])
        let b = a.matmul(x)
        let answer: Result[Tensor[F64, 3, 2], String] = a.solve(b)
        match answer {
          Ok(y) => {
            println(y.shape())
            for r in (y - x).data() { assert r.abs() < 1.0e-13 }
          },
          Err(msg) => println(msg),
        }
        assert b == a.matmul(x)
        let p = Tensor[F32, 2, 2]([0.0, 2.0, 1.0, 0.0])
        let v = Tensor[F32, 2]([8.0, 3.0])
        assert p.solve(v) == Ok(Tensor[F32, 2]([3.0, 4.0]))
        assert p.solve(v) == p.least_squares(v)

}"#,
        r#"fn main() effects { Console } {

        let a = Tensor[F64, 4, 2]([1.0, 0.0, 1.0, 1.0, 1.0, 2.0, 1.0, 3.0])
        let b = Tensor[F64, 4, 2]([0.0, 2.0, 1.0, 3.0, 3.0, 7.0, 4.0, -2.0])
        let fit: Result[Tensor[F64, 2, 2], String] = a.least_squares(b)
        match fit {
          Ok(x) => {
            let residual = a.matmul(x) - b
            for v in a.transpose().matmul(residual).data() { assert v.abs() < 1.0e-12 }
            println(x.shape())
          },
          Err(e) => println(e),
        }
        let y: Result[Tensor[F64, 2], String] = a.least_squares(Tensor[F64, 4]([0.0, 1.0, 3.0, 4.0]))
        match y {
          Ok(x) => {
            assert (x.data()[0] + 0.1).abs() < 1.0e-12
            assert (x.data()[1] - 1.4).abs() < 1.0e-12
            println(x.shape())
          },
          Err(e) => println(e),
        }

}"#,
        r#"fn main() effects { Console } {

            let s = 1.0e200
            let same = Tensor[F64, 2, 2]([s, s, s, s])
            assert same.solve(Tensor[F64, 2]([s, s])).is_err()
            let a = Tensor[F64, 2, 2]([s, s, 0.0, s])
            match a.solve(Tensor[F64, 2]([3.0 * s, s])) {
              Ok(x) => {
                assert (x.data()[0] - 2.0).abs() < 1.0e-12
                assert (x.data()[1] - 1.0).abs() < 1.0e-12
                println(true)
              },
              Err(e) => println(e),
            }

}"#,
        r#"fn main() effects { Console } {

            let s = 1.0e-200
            let same = Tensor[F64, 2, 2]([s, s, s, s])
            assert same.solve(Tensor[F64, 2]([s, s])).is_err()
            let a = Tensor[F64, 2, 2]([s, s, 0.0, s])
            match a.solve(Tensor[F64, 2]([3.0 * s, s])) {
              Ok(x) => {
                assert (x.data()[0] - 2.0).abs() < 1.0e-12
                assert (x.data()[1] - 1.0).abs() < 1.0e-12
                println(true)
              },
              Err(e) => println(e),
            }

}"#,
        r#"fn main() effects { Console } {

            let s = 5.0e-324
            let same = Tensor[F64, 2, 2]([s, s, s, s])
            assert same.solve(Tensor[F64, 2]([s, s])).is_err()
            let a = Tensor[F64, 2, 2]([s, s, 0.0, s])
            match a.solve(Tensor[F64, 2]([3.0 * s, s])) {
              Ok(x) => {
                assert (x.data()[0] - 2.0).abs() < 1.0e-12
                assert (x.data()[1] - 1.0).abs() < 1.0e-12
                println(true)
              },
              Err(e) => println(e),
            }

}"#,
        r#"fn main() effects { Console } {

            let s = 5.0e307
            let same = Tensor[F64, 2, 2]([s, s, s, s])
            assert same.solve(Tensor[F64, 2]([s, s])).is_err()
            let a = Tensor[F64, 2, 2]([s, s, 0.0, s])
            match a.solve(Tensor[F64, 2]([3.0 * s, s])) {
              Ok(x) => {
                assert (x.data()[0] - 2.0).abs() < 1.0e-12
                assert (x.data()[1] - 1.0).abs() < 1.0e-12
                println(true)
              },
              Err(e) => println(e),
            }

}"#,
        r#"fn main() effects { Console } {

        let a = [1.0, 0.0, 0.0, 1.0e-8]
        println(Tensor[F32,2,2](a).solve(Tensor[F32,2]([1.0, 1.0])).is_err())
        println(Tensor[F64,2,2](a).solve(Tensor[F64,2]([1.0, 1.0])).is_ok())
        let large = Tensor[F64,1,1]([1.7e308])
        println(large.solve(Tensor[F64,1]([1.7e308])) == Ok(Tensor[F64,1]([1.0])))

}"#,
        r#"fn main() effects { Console } {

        let nan = (-1.0).sqrt()
        let b = Tensor[F64, 2]([1.0, 2.0])
        println(Tensor[F64,2,2]([1.0,2.0,2.0,4.0]).solve(b).is_err())
        println(Tensor[F64,2,2]([0.0,0.0,0.0,0.0]).solve(b).is_err())
        println(Tensor[F64,3,2]([1.0,2.0,2.0,4.0,3.0,6.0]).least_squares(Tensor[F64,3]([0.0,0.0,1.0])).is_err())
        println(Tensor[F64,2,2]([1.0,0.0,0.0,nan]).solve(b).is_err())
        println(Tensor[F64,1,1]([2.0]).solve(Tensor[F64,1]([nan])).is_err())
        println(Tensor[F32,1,1]([1.0e-20]).solve(Tensor[F32,1]([1.0e30])).is_err())
        println(Tensor[F64,1,1]([1.0e-200]).solve(Tensor[F64,1]([1.0e200])).is_err())

}"#,
        r#"fn main() effects { Console } {

            let tol=1.0e-5
            let a=Tensor[F32,3,3]([0.0,4.0,1.0,1.0,0.0,2.0,1.0,2.0,0.0])
            let eye=Tensor[F32,3,3]([1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0])
            assert (a.determinant().unwrap_or(0.0)-10.0).abs()<tol
            let inv=a.inverse().unwrap_or(a)
            for x in (a.matmul(inv)-eye).data() { assert x.abs()<tol }
            match a.lu() {
              Ok(t) => {
                for x in (t.0.matmul(a)-t.1.matmul(t.2)).data() {assert x.abs()<tol}
                assert t.0.matmul(t.0.transpose())==eye
                assert t.1.data()[1]==0.0 && t.1.data()[4]==1.0 && t.2.data()[6]==0.0
              },
              Err(e)=>println(e),
            }
            let b=Tensor[F32,3,3]([2.0,1.0,1.0,1.0,2.0,1.0,1.0,1.0,2.0])
            let l=b.cholesky().unwrap_or(b)
            for x in (l.matmul(l.transpose())-b).data(){assert x.abs()<tol}
            assert l.data()[1]==0.0 && l.data()[2]==0.0 && l.data()[5]==0.0
            match b.eigh() {
              Ok(pair)=>{
                let values=pair.0
                let q=pair.1
                for x in (values-Tensor[F32,3]([1.0,1.0,4.0])).data(){assert x.abs()<tol}
                let diag=Tensor[F32,3,3]([1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,4.0])
                for x in (b.matmul(q)-q.matmul(diag)).data() {assert x.abs()<tol}
                for x in (q.transpose().matmul(q)-eye).data() {assert x.abs()<tol}
              },
              Err(e)=>println(e),
            }
            let swap=Tensor[F32,2,2]([0.0,1.0,1.0,0.0])
            assert swap.determinant()==Ok(-1.0)
            match swap.eigh(){
              Ok(p)=>{assert p.0.data()==[-1.0,1.0]},
              Err(e)=>println(e),
            }

}"#,
        r#"fn main() effects { Console } {

            let tol=1.0e-5
            let a=Tensor[F64,3,3]([0.0,4.0,1.0,1.0,0.0,2.0,1.0,2.0,0.0])
            let eye=Tensor[F64,3,3]([1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0])
            assert (a.determinant().unwrap_or(0.0)-10.0).abs()<tol
            let inv=a.inverse().unwrap_or(a)
            for x in (a.matmul(inv)-eye).data() { assert x.abs()<tol }
            match a.lu() {
              Ok(t) => {
                for x in (t.0.matmul(a)-t.1.matmul(t.2)).data() {assert x.abs()<tol}
                assert t.0.matmul(t.0.transpose())==eye
                assert t.1.data()[1]==0.0 && t.1.data()[4]==1.0 && t.2.data()[6]==0.0
              },
              Err(e)=>println(e),
            }
            let b=Tensor[F64,3,3]([2.0,1.0,1.0,1.0,2.0,1.0,1.0,1.0,2.0])
            let l=b.cholesky().unwrap_or(b)
            for x in (l.matmul(l.transpose())-b).data(){assert x.abs()<tol}
            assert l.data()[1]==0.0 && l.data()[2]==0.0 && l.data()[5]==0.0
            match b.eigh() {
              Ok(pair)=>{
                let values=pair.0
                let q=pair.1
                for x in (values-Tensor[F64,3]([1.0,1.0,4.0])).data(){assert x.abs()<tol}
                let diag=Tensor[F64,3,3]([1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,4.0])
                for x in (b.matmul(q)-q.matmul(diag)).data() {assert x.abs()<tol}
                for x in (q.transpose().matmul(q)-eye).data() {assert x.abs()<tol}
              },
              Err(e)=>println(e),
            }
            let swap=Tensor[F64,2,2]([0.0,1.0,1.0,0.0])
            assert swap.determinant()==Ok(-1.0)
            match swap.eigh(){
              Ok(p)=>{assert p.0.data()==[-1.0,1.0]},
              Err(e)=>println(e),
            }

}"#,
        r#"fn main() effects { Console } {

        let singular=Tensor[F64,2,2]([1.0,2.0,2.0,4.0])
        assert singular.inverse().is_err() && singular.lu().is_err()
        assert singular.cholesky().is_err()
        assert singular.determinant()==Ok(0.0)
        let scaled=Tensor[F64,2,2]([1.0e200,0.0,0.0,1.0e-200])
        assert (scaled.determinant().unwrap_or(0.0)-1.0).abs()<1.0e-12
        let uneven=Tensor[F64,2,2]([1.0e200,1.0e-200,1.0e200,0.0])
        assert (uneven.determinant().unwrap_or(0.0)+1.0).abs()<1.0e-14
        assert (uneven.transpose().determinant().unwrap_or(0.0)+1.0).abs()<1.0e-14
        let tiny=Tensor[F64,3,3]([1.0e-200,0.0,0.0,0.0,1.0e-123,0.0,0.0,0.0,1.0e308])
        assert (tiny.determinant().unwrap_or(0.0)-1.0e-15).abs()<1.0e-28
        let large32=Tensor[F32,2,2]([1.0e20,0.0,0.0,1.0e20])
        assert (large32.determinant().unwrap_or(0.0)/1.0e40-1.0).abs()<1.0e-6
        let overflow=Tensor[F64,2,2]([1.0e200,0.0,0.0,1.0e200])
        assert overflow.determinant().is_err()
        let small=Tensor[F64,2,2]([2.0e-250,1.0e-250,1.0e-250,2.0e-250])
        assert small.cholesky().is_ok() && small.lu().is_ok() && small.inverse().is_ok()
        assert small.eigh().is_ok()
        let other=Tensor[F64,2,2]([1.0,2.0,3.0,4.0])
        assert other.cholesky().is_err() && other.eigh().is_err()
        assert Tensor[F64,2,2]([1.0,0.0,0.0,-1.0]).cholesky().is_err()
        let bad=Tensor[F64,1,1]([(-1.0).sqrt()])
        assert bad.inverse().is_err() && bad.determinant().is_err()
        assert bad.lu().is_err() && bad.cholesky().is_err()
        assert bad.eigh().is_err() && bad.svd().is_err()
        assert Tensor[F32,1,1]([1.0e-40]).inverse().is_err()
        let big=Tensor[F32,2,2]([3.0e38,3.0e38,3.0e38,3.0e38])
        assert big.eigh().is_err() && big.svd().is_err()
        let r=Quantity[F64,Ohm](4.0)
        let a=Tensor[F64,1,1]([r.value()])
        let inv=a.inverse().unwrap_or(a).data()[0]
        let volts=Quantity[F64,Volt](12.0)
        let current:Quantity[F64,Ampere]=volts*Quantity[F64,One / Ohm](inv)
        assert current.value()==3.0

}"#,
        r#"fn main() effects { Console } {

      let a: BF16 = 1.00390625bf16
      assert a == 1.0bf16 && a.to_f64() == 1.0
      assert (a + 0.00390625bf16) == a
      let b: F16 = 2049.0f16
      assert b == 2048.0f16 && b == 2049.0.to_f16()
      let c: F32 = 16777217.0f32
      assert c == 16777216.0.to_f32()
      assert !65520.0.to_f16().is_finite()
      assert !(65504.0f16 * 2.0f16).is_finite()
      let nan = 0.0bf16 / 0.0bf16
      assert nan != nan && !(nan < a)
      assert [b,-b].sorted() == [-b,b]
      assert Tensor[BF16,1,1].from_csv("4e38").is_err()
      assert Tensor[F16,1,1].from_csv("65520").is_err()
      let x = Tensor[BF16,1,2]([1.00390625, 1.01171875])
      assert x.data() == [1.0, 1.015625]
      assert x.matmul(x.transpose()).data() == [2.03125]
      assert (x * x).data() == [1.0, 1.03125]
      let p = Tensor[F16,1,1]([3.0])
      assert p.solve(p) == Ok(Tensor[F16,1,1]([1.0]))
      assert p.grad(fn(t: Tensor[F16,1,1]) { (t * t).sum() }) == Ok(Tensor[F16,1,1]([6.0]))
      assert 1.0.grad(fn(t: F64) { t.to_bf16().to_f64() }).is_err()

}"#,
        r#"fn main() effects { Console } {

        println(0.1f32)
        println(1.0f32 / 3.0f32)
        println((0.1f16, 1.0f16 / 3.0f16, 0.1bf16, 65504.0f16, 1.0e-7f32))
        println([Some(0.2f32)])
        println(Tensor[F16, 2]([0.1, 0.2]))
        println(format("{} {:.10}", 0.1f32, 0.1f32))
        println(0.3f32.to_string())

}"#,
        r#"fn main() effects { Console } {

        let f = fn(p: Array[F64]) {
          let a = Tensor[F64, 2, 3](p)
          let z = a.matmul(a.transpose()).add_bias(Tensor[F64, 2]([p[2], p[4]]))
          let h = z.tanh()
          (h * h + z).mean()
        }
        let p = [0.1, 0.2, 0.8, -0.4, 0.5, 0.0]
        let eps = 1.0e-6
        match p.value_and_grad(f) {
          Ok(pair) => {
            assert pair.0 == f(p)
            for i in 0..<6 {
              let mut hi = p
              let mut lo = p
              hi[i] = hi[i] + eps
              lo[i] = lo[i] - eps
              assert ((f(hi) - f(lo)) / (2.0 * eps) - pair.1[i]).abs() < 1.0e-7
            }
          },
          Err(e) => println(e),
        }
        let a = Tensor[F64, 3]([-2.0, 0.0, 3.0])
        match a.grad(fn(t: Tensor[F64, 3]) { (t.relu() * t.stop_gradient()).sum() }) {
          Ok(g) => println(g.data()),
          Err(e) => println(e),
        }

}"#,
        r#"fn main() effects { Console } {

        let p = [2.0,3.0]
        let f = fn(x: Array[F64]) { x[0]*x[0]*x[1] + x[1]*x[1] }
        assert p.hvp(f,[1.0,0.0]) == Ok([6.0,4.0])
        assert p.hvp(f,[0.0,1.0]) == Ok([4.0,2.0])
        assert p.hvp(f,[1.0]).is_err()
        assert p.hvp(f,[1.0,(-1.0).sqrt()]).is_err()
        assert 0.0.second_derivative(fn(x:F64){ x.abs() }).is_err()
        assert 0.0.second_derivative(fn(x:F64){ let unused=x.sqrt(); x*x }) == Ok(2.0)
        assert 3.0.second_derivative(fn(x:F64){ x*x.stop_gradient() }) == Ok(0.0)
        assert 1.0.hvp(fn(x:F64){ x*x*x },2.0) == Ok(12.0)
        let loss = fn(x:Array[F64]) {
          let t=Tensor[F64,1,2](x)
          let s=t.matmul(t.transpose()).sum()
          s*s
        }
        assert p.hvp(loss,[1.0,-1.0]) == Ok([36.0,-76.0])
        let empty:Array[F64]=[]
        assert empty.hvp(fn(x:Array[F64]){1.0},empty) == Ok([])

}"#,
        r#"fn main() effects { Console } {

        let f = fn(x: F64) {
          let a = Tensor[F64,1,1]([x + 1.0])
          let b = Tensor[F64,1,2]([x,x.sqrt()])
          a.matmul(b).data()[0] + b.transpose().matmul(a).data()[0]
        }
        assert 0.0.grad(f) == Ok(2.0)
        assert 0.0.second_derivative(f) == Ok(4.0)
        let reachable = fn(x: F64) {
          let b = Tensor[F64,1,2]([x,x.sqrt()])
          let y = Tensor[F64,1,1]([x+1.0]).matmul(b).data()
          y[0] + 0.0 * y[1]
        }
        assert 0.0.second_derivative(reachable).is_err()
        let mixed = fn(x:F64) {
          let y=Tensor[F64,2]([0.0,x]).sqrt().sum()
          y*y
        }
        assert 1.0.second_derivative(mixed) == Ok(0.0)
        assert 0.0.grad(mixed).is_err()

}"#,
        r#"fn main() effects { Console } {

        let f = fn(x:F64){ x.sin().exp()/x.sqrt() - x.tanh() + x*x*x }
        let g = fn(x:F64){ x.grad(f).unwrap_or(0.0) }
        for x in [0.25, 0.75, 1.5] {
          let h = 1.0e-5
          let expected = (g(x+h)-g(x-h))/(2.0*h)
          let nested = x.grad(g).unwrap_or(-9999.0)
          assert (nested-expected).abs() < 1.0e-7
          assert (nested-x.second_derivative(f).unwrap_or(0.0)).abs() < 1.0e-12
        }
        let p = [0.75,1.25]
        let loss = fn(v:Array[F64]) {
          let a = Tensor[F64,1,2](v)
          let q = a.matmul(a.transpose()).sum()
          q*q + v[0].sin()/v[1]
        }
        let dot = fn(x:Array[F64]) {
          let v = x.grad(loss).unwrap_or([])
          2.0*v[0]-3.0*v[1]
        }
        let nested = p.grad(dot).unwrap_or([])
        let hv = p.hvp(loss,[2.0,-3.0]).unwrap_or([])
        let hi = [0.750002,1.249997].grad(loss).unwrap_or([])
        let lo = [0.749998,1.250003].grad(loss).unwrap_or([])
        for i in 0..<2 {
          assert (nested[i]-hv[i]).abs() < 1.0e-12
          assert (nested[i]-(hi[i]-lo[i])/2.0e-6).abs() < 1.0e-7
        }

}"#,
        r#"fn main() effects { Console } {

        let f=fn(v:Tensor[F64,2,3]) {
          let p=(v.exp()/v.sqrt()).softmax()
          (p*v.tanh().relu()).row_sum().mean()+v.row_max().sum()+v.row_mean().max()
        }
        let x=Tensor[F64,2,3]([0.1,0.25,1.0,0.5,1.7,0.75])
        let d=Tensor[F64,2,3]([1.0,-2.0,1.0,0.0,1.0,-1.0])
        let e=Tensor[F64,2,3]([1.0e-6,-2.0e-6,1.0e-6,0.0,1.0e-6,-1.0e-6])
        let g=fn(v:Tensor[F64,2,3]) { v.grad(f).unwrap_or(v) }
        let nested=x.grad(fn(v:Tensor[F64,2,3]){(g(v)*d).sum()}).unwrap_or(x).data()
        let hv=x.hvp(f,d).unwrap_or(d).data()
        assert ((g(x)*d).sum()-(f(x+e)-f(x-e))/2.0e-6).abs()<1.0e-8
        let diff=(g(x+e)-g(x-e)).data()
        for i in 0..<6 {
          assert (nested[i]-hv[i]).abs()<1.0e-12
          assert (hv[i]-diff[i]/2.0e-6).abs()<1.0e-7
        }
        let a=Tensor[F64,3]([3.0,3.0,-1.0])
        assert a.grad(fn(t:Tensor[F64,3]){t.max()}).unwrap_or(a).data()==[0.5,0.5,0.0]

}"#,
        r#"
struct Layer { w: Tensor[F64, 2, 2], b: Tensor[F64, 2] }
struct Model { layer: Layer, scale: F64, extra: Array[F64], pair: (F64, Tensor[F32, 1]) }

fn loss(m: Model) -> F64 {
  let x = Tensor[F64, 1, 2]([1.0, 2.0])
  let h = x.matmul(m.layer.w).add_bias(m.layer.b).tanh()
  let s = m.extra[0] * m.extra[1]
  h.sum() * m.scale + s * s + m.pair.0 * m.pair.1.sum()
}

fn main() effects { Console } {
  let m = Model {
    layer: Layer { w: Tensor[F64, 2, 2]([0.1, -0.2, 0.3, 0.4]), b: Tensor[F64, 2]([0.0, 0.5]) },
    scale: 2.0,
    extra: [1.5, -1.0],
    pair: (3.0, Tensor[F32, 1]([0.25])),
  }
  let (l, g) = m.value_and_grad(loss).unwrap()
  assert l == loss(m)
  let gw = m.layer.w.grad(fn(w: Tensor[F64, 2, 2]) { loss(Model { layer: Layer { w: w, ..m.layer }, ..m }) }).unwrap()
  let gb = m.layer.b.grad(fn(b: Tensor[F64, 2]) { loss(Model { layer: Layer { b: b, ..m.layer }, ..m }) }).unwrap()
  let gs = m.scale.grad(fn(s: F64) { loss(Model { scale: s, ..m }) }).unwrap()
  let ge = m.extra.grad(fn(e: Array[F64]) { loss(Model { extra: e, ..m }) }).unwrap()
  assert g.layer.w == gw && g.layer.b == gb && g.scale == gs && g.extra == ge
  assert g.pair.0 == 0.25 && g.pair.1.data() == [3.0]
  println(g.extra)
  // H v with v = m: the Array block of the Hessian is [[2, -6], [-6, 4.5]].
  let hv = m.hvp(loss, m).unwrap()
  println((hv.extra, hv.pair.0, hv.pair.1.data()))
  // An inner grad inside a struct grad records a nested derivative.
  let pair = (2.0, 5.0)
  println(pair.grad(fn(q: (F64, F64)) { q.0.grad(fn(x: F64) { x * x * q.1 }).unwrap_or(0.0) }))
  // Non-finite inputs are rejected like any other gradient input.
  println((1.0, [0.0 / 0.0]).grad(fn(q: (F64, Array[F64])) { q.0 }))
}
"#,
        r#"
fn main() effects { Console } {
  let t = Tensor[F64, 2, 2]([0.5, -1.0, 2.0, 0.0])
  assert t.map(fn(x: F64) { x.tanh() }) == t.tanh()
  let g1 = t.grad(fn(p: Tensor[F64, 2, 2]) { p.map(fn(x: F64) { x.tanh() * 3.0 }).sum() }).unwrap()
  let g2 = t.grad(fn(p: Tensor[F64, 2, 2]) { (p.tanh() * 3.0).sum() }).unwrap()
  assert g1 == g2
  let h1 = t.hvp(fn(p: Tensor[F64, 2, 2]) { p.map(fn(x: F64) { x * x * x }).sum() }, t).unwrap()
  println(h1.data())
  println(Tensor[F32, 2]([1.0, 3.0]).map(fn(x: F64) { x / 3.0 }).data())
  println(t.grad(fn(p: Tensor[F64, 2, 2]) { p.map(fn(x: F64) { x.sqrt() }).sum() }))
}
"#,
        r#"
        type Mat[const M: Nat,const N: Nat] = Tensor[F32,M,N]
        struct Frame[const R:Nat,const C:Nat] { values:Mat[R,C] }
        impl[const M:Nat,const N:Nat] Frame[M,N] {
            fn transpose(self:Self)->Frame[N,M] { Frame {values:self.values.transpose()} }
        }
        fn gram[const M:Nat,const N:Nat](x:Frame[M,N])->Mat[N,N] {
            x.transpose().values.matmul(x.values)
        }
        fn double[const M:Nat,const N:Nat](x:Mat[M,N])->Mat[M,N] { x+x }
        fn main() effects {Console} {
            let f:Frame[2,1]=Frame {values:Tensor[F32,2,1]([3.0,4.0])}
            println(gram(f).data())
            println(double[2,1](f.values).data())
        }
    "#,
        r#"fn main() effects { Console } {
let a = Tensor[F64,3,2]([0.0,0.0,0.0,0.0,0.0,0.0])
let b = Tensor[F64,3]([0.0,1.0,2.0])
let x = a.solve(b)
}"#,
        r#"fn main() effects { Console } {
let a = Tensor[F64,3,2]([0.0,0.0,0.0,0.0,0.0,0.0])
let b = Tensor[F64,3]([0.0,1.0,2.0])
let x = a.least_squares(Tensor[F64,2]([0.0,1.0]))
}"#,
        r#"fn main() effects { Console } {
let a = Tensor[F64,3,2]([0.0,0.0,0.0,0.0,0.0,0.0])
let b = Tensor[F64,3]([0.0,1.0,2.0])
let x = a.least_squares(Tensor[F32,3]([0.0,1.0,2.0]))
}"#,
        r#"fn main() effects { Console } {
let a = Tensor[F64,3,2]([0.0,0.0,0.0,0.0,0.0,0.0])
let b = Tensor[F64,3]([0.0,1.0,2.0])
let x = a.least_squares(Tensor[F64,3,1,1]([0.0,1.0,2.0]))
}"#,
        r#"fn main() effects { Console } {
let a = Tensor[F64,3,2]([0.0,0.0,0.0,0.0,0.0,0.0])
let b = Tensor[F64,3]([0.0,1.0,2.0])
let x = a.transpose().least_squares(Tensor[F64,2]([0.0,1.0]))
}"#,
        r#"fn main() effects { Console } {
let a = Tensor[F64,3,2]([0.0,0.0,0.0,0.0,0.0,0.0])
let b = Tensor[F64,3]([0.0,1.0,2.0])
let x = b.solve(b)
}"#,
        r#"fn main() effects { Console } {
let a = Tensor[F64,3,2]([0.0,0.0,0.0,0.0,0.0,0.0])
let b = Tensor[F64,3]([0.0,1.0,2.0])
let x = a.least_squares(1)
}"#,
        r#"fn main() effects { Console } {
println(1.0.grad(fn(x: F64) { let a = Tensor[F64,1,1]([x]); let z = a.solve(Tensor[F64, 1]([1.0])); x }).is_err())
}"#,
        r#"fn main() effects { Console } {
println(1.0.grad(fn(x: F64) { let a = Tensor[F64,1,1]([x]); let z = a.least_squares(Tensor[F64, 1]([1.0])); x }).is_err())
}"#,
        r#"fn main() effects { Console } {
println(1.0.grad(fn(x: F64) { let a = Tensor[F64,1,1]([x]); let z = a.to_csv(); x }).is_err())
}"#,
        r#"fn main() effects { Console } {
let a = Tensor[F32,1,1]([1.0]); let z = a.add_bias(Tensor[F32, 2]([1.0, 2.0]))
}"#,
        r#"fn main() effects { Console } {
let a = Tensor[F32,1,1]([1.0]); let z = a.add_bias(Tensor[F64, 1]([1.0]))
}"#,
        r#"fn main() effects { Console } {
let a = Tensor[F32,1,1]([1.0]); let z = a.grad(fn(t: Tensor[F64,1,1]) { t.sum() })
}"#,
        r#"fn main() effects { Console } {
let t=Tensor[F64,1]([1.0]).row_sum()
}"#,
        r#"fn main() effects { Console } {
let t=Tensor[F16,1]([1.0]) + Tensor[BF16,1]([1.0])
}"#,
        r#"fn f[const N:Nat](x:Tensor[F64,N,0]) {}"#,
        r#"type A[const N:Nat]=Tensor[F64,N] fn f(x:A[0]) {}"#,
        r#"trait G { fn grad(self: Self, n: Int) -> Int } struct P { x: Int } impl G for P { fn grad(self: P, n: Int) -> Int { self.x + n } } fn f(p: P) -> Int { p.grad(1) }"#,
        "fn f(a: Quantity[F64, Meter]) { let s = a.format_unit(Meter,) }",
        "fn f(a: Vector[F64, 2]) { let mut x = a; x[0] = 1.0 }",
        "fn f(a: Vector[F64, 2]) { let x = [1.0, 2.0] + a; let b = a < x; let c = a > x; let d = a >= x }",
        "fn f(a: Matrix[F64, 2, 2]) { let x = a.iter(); let b = a.get(0); for row in a { assert row[1] == 1.0 } }",
        "fn f(x: Vector[Quantity[F64, Celsius], 2]) { let y = x.norm() }",
        "fn f(x: Vector[Quantity[F64, Kelvin], 2]) { let y = x.sum() }",
        "const N: Int = 3\nfn f(v: Vector[Int, N], m: Matrix[Int, N, N]) -> Vector[Int, 3] { m.mul_vec(v) }",
        "struct S { @serde(unit = \"m/s\") speed: Array[Quantity[F64, MeterPerSecond]] }",
        "struct S { @serde(unit = \"kJ\") energy: Option[Quantity[F64, Joule]] }",
        "type A[T]=Array[T] fn f(x:A[2]) {}",
        "fn f(a: Quantity[F64, Celsius]) { let t: Quantity[F64, Kelvin] = a; let z = t * 2.0 }",
        "struct S { x: Int } impl S { fn to(self: S, n: Int) -> Int { n } } fn f(s: S) -> Int { let g = 4; s.to((g)) }",
        "struct S { x: Int } impl S { fn to(self: S, n: Int) -> Int { n } } fn f(s: S) -> Int { let h = 4; s.to((h)) }",
        "struct S { x: Int } impl S { fn to(self: S, n: Int) -> Int { n } } fn f(s: S) -> Int { let bar = 4; s.to((bar)) }",
        "struct S { x: Int } impl S { fn to(self: S, n: Int) -> Int { n } } fn f(s: S) -> Int { let atm = 4; s.to((atm)) }",
        "struct S { x: Int } impl S { fn to(self: S, n: Int) -> Int { n } } fn f(s: S) -> Int { let min = 4; s.to((min)) }",
        "struct S { x: Int } impl S { fn to(self: S, n: Int) -> Int { n } } fn f(s: S) -> Int { let L = 4; s.to((L)) }",
        r#"
fn add[const N: Nat](a: Vector[F64, N], b: Vector[F64, N]) -> Vector[F64, N] { a + b }
fn main() effects { Console } {
  let v: Vector[F64, 3] = [1.0, 2.0, 2.0]
  let w: Vector[F64, 3] = [0.0, 1.0, 0.0]
  println(add(v, w))
  println((v.dot(w), v.norm(), v.sum(), v.len(), v[2]))
  println(v * [2.0, 2.0, 2.0] < 3.0)
  let m: Matrix[F64, 2, 3] = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]
  println(m.matmul(m.transpose()))
  println(m.mul_vec(v))
  println(m * 2.0 + m)
  println((m[1][2], m.rows(), m.cols(), m[0].len()))
  let mut q = v
  q[0] = 5.0
  q += w
  println(q.to_array())
  for row in m { println(row.sum()) }
  let ints: Matrix[Int, 2, 2] = [[1, 2], [3, 4]]
  println(ints.matmul(ints))
}
"#,
        r#"fn main() effects { Console } {

  let d = [Quantity[F64, Meter](1.0), Quantity[F64, Meter](3.0)]
  let t = [Quantity[F64, Second](2.0), Quantity[F64, Second](4.0)]
  let speed: Array[Quantity[F64, Meter / Second]] = d / t
  println(speed)
  println(d + d)
  println(d * 3.0)
  println(2.0 * d)
  println(d / Quantity[F64, Second](2.0))
  let r: Vector[Quantity[F64, Meter], 2] = [Quantity[F64, Meter](3.0), Quantity[F64, Meter](4.0)]
  println(r.norm())
  let area: Quantity[F64, Meter ^ 2] = r.dot(r)
  println(area)
  let mut x = d
  x -= d
  println(-x)
}"#,
        r#"fn main() effects { Console } {

  let mut v: Vector[F64, 3] = [1.0, 2.0, 3.0]
  v += [1.0, 0.0, -1.0]
  println(v)
  let mut m: Matrix[F64, 2, 2] = [[1.0, 2.0], [3.0, 4.0]]
  m += [[10.0, 20.0], [30.0, 40.0]]
  m[0] += [1.0, 1.0]
  println(m)
}"#,
        r#"fn f(x: Vector[Quantity[F64, Meter ^ 20000], 2]) { let _ = x.norm() }"#,
        r#"fn f(x: Vector[Bool, 2]) { let _ = -x }"#,
        r#"fn f[const N: Nat](v: Vector[F64, N]) { let _ = v + [1.0, 2.0] }"#,
        r#"fn f(a: Vector[F64, 3]) { let _ = a + [1.0, 2.0] }"#,
    ];

    // Exercise the generated shape and dtype cases from the interpreter's
    // linear.rs alongside the static linear algebra and autodiff examples.
    let mut generated = Vec::new();
    for op in ["inverse", "determinant", "lu", "cholesky", "eigh", "svd"] {
        generated.push(format!("fn main() {{ let x=Tensor[F64,1]([1.0]).{op}() }}"));
        if op != "svd" {
            generated.push(format!(
                "fn main() {{ let x=Tensor[F64,1,2]([1.0,1.0]).{op}() }}"
            ));
        }
        generated.push(format!("fn main() {{ assert 1.0.grad(fn(x:F64){{let y=Tensor[F64,1,1]([x]).{op}();x}}).is_err() }}"));
    }
    let mut svd = |dt: &str, m: usize, n: usize, data: &[f64]| {
        let k = m.min(n);
        generated.push(format!(r#"fn main() effects {{ Console }} {{
            let a=Tensor[{dt},{m},{n}]({data:?})
            let output:Result[(Tensor[{dt},{m},{k}],Tensor[{dt},{k}],Tensor[{dt},{k},{n}]),String]=a.svd()
            match output {{
                Ok(t)=>{{println(t.0.data());println(t.1.data());println(t.2.data())}},
                Err(e)=>println(e),
            }}
        }}"#));
    };
    for dt in ["F32", "F64"] {
        for (m, n) in [
            (1, 1),
            (1, 7),
            (7, 1),
            (5, 3),
            (3, 5),
            (7, 7),
            (17, 13),
            (11, 17),
        ] {
            let data: Vec<_> = (0..m * n)
                .map(|i| ((37 * i + 17 * i * i) % 101) as f64 - 50.)
                .collect();
            svd(dt, m, n, &data);
        }
        svd(dt, 3, 2, &[1., 2., 2., 4., 3., 6.]);
        svd(dt, 2, 3, &[1., 2., 3., 2., 4., 6.]);
        svd(dt, 4, 4, &[0.; 16]);
    }
    for s in [1e-250, 1e250] {
        svd("F64", 2, 2, &[s, s, 0., s]);
    }
    cases.extend(generated.iter().map(String::as_str));
    assert_same(&cases);
}

/// `compiler/signatures.shiki` lists the built-in method table of
/// `shiki_interpreter::prelude::signatures`, entry for entry and in order,
/// and the methods which only Stage 2 has: the checker of the seed is frozen.
#[test]
fn method_table_in_step() {
    // ADR 0355. Stage 2 spells it with `upsert` and `update` for the host.
    const STAGE2_ONLY: [(&str, &str); 1] =
        [("Map[K, V].update_or", "fn(K, V, fn(V) -> V) -> Map[K, V]")];
    let source = std::fs::read_to_string(root().join("compiler/signatures.shiki")).unwrap();
    let listed = source
        .lines()
        .filter_map(|l| l.trim().strip_prefix('"')?.strip_suffix("\","))
        .map(|l| l.replace("\\\"", "\""))
        .collect::<Vec<_>>();
    let mut table = shiki_interpreter::prelude::signatures();
    for (name, signature) in STAGE2_ONLY {
        let old = table.insert(name.into(), signature.into());
        assert_eq!(old, None, "{name} is no longer limited to Stage 2");
    }
    let expected = table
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
        // Bounds of trait methods are in selfhost_phase17_traits.rs: only the
        // self-hosted checker has them (ADR 0393).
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
        "trait Show {} struct NoShow {} impl[T: Show] Show for Array[T] {} fn f(a: Array[NoShow]) -> dyn Show { a }",
        "fn f() -> Map[Int, String] { Map.new() }",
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
    let lib = "module lib\npub fn val() -> Int { 1 } pub struct Item {} pub struct Box[T] { pub v: T } impl[T] Box[T] { pub fn of(v: T) -> Box[T] { Box { v } } fn secret(v: T) -> T { v } }";
    let entries = [
        "import lib\nstruct Box[T] { v: T } impl[T] Box[T] { fn of(v: T) -> Self { Box { v } } } fn f() -> Box[lib.Item] { Box[lib.Item].of(lib.Item {}) }",
        "import lib\nfn f() -> lib.Box[lib.Item] { lib.Box[lib.Item].of(lib.Item {}) }",
        "import lib\nfn f() -> lib.Box[Array[lib.Item]] { lib.Box[Array[lib.Item]].of([lib.Item {}]) }",
        "import lib\nfn f() -> U8 { lib.Box[U8].of(200).v }",
        "import lib\nstruct Box[T] { v: T } impl[T] Box[T] { fn of(v: T) -> Self { Box { v } } } fn f() { let x = Box[lib.val].of(1) }",
        "import lib\nfn f() -> Int { lib.Box.secret(1) }",
    ];
    let packages = entries
        .iter()
        .map(|e| vec![("@".into(), (*e).into()), ("lib".into(), lib.into())])
        .collect::<Vec<_>>();
    let failures = compare(&entries.map(String::from), &packages);
    assert!(failures.is_empty(), "{failures:?}");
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

#[test]
fn phase_6_2_specialization_and_diagnostics() {
    assert_same(&[
        r#"trait Conv[T] { fn make(self: Self, v: T) -> T { v } }
struct S {}
impl Conv[Int] for S {}
impl Conv[String] for S {}
fn f(s: S) { let x = Conv[String].make(s, 42) }"#,
        "struct P { pos: Vector[F64, 3] }\nfn f(v: Vector[F64, 2]) {\n   let s = Soa.from_columns(P { pos: [v] })\n}",
        r#"struct Bad { @serde(unit = "m s^-1") v: Quantity[F64, MeterPerSecond] }"#,
        r#"struct Bad { @serde(unit = "km²  μs⁻¹") v: Quantity[F64, Meter] }"#,
    ]);
}

#[test]
fn phase_6_2_scientific_trait_bounds() {
    let mut cases = Vec::new();
    for (decl, ty) in [
        ("", "Quantity[F64, Meter]"),
        ("", "Complex[F64]"),
        ("", "Vector[F64, 3]"),
        ("", "Matrix[F64, 2, 2]"),
        ("", "Tensor[F64, 2, 2]"),
        ("@derive(Eq, Display) struct P { x: Int }", "Soa[P]"),
        ("struct P { x: Int }", "Soa[P]"),
        ("struct P { root: GcRoot }", "Soa[P]"),
        ("struct P { root: GcRoot }", "Vector[P, 3]"),
        ("struct P { root: GcRoot }", "Matrix[P, 2, 2]"),
    ] {
        for (name, bound) in [
            ("show_it", "Display"),
            ("send_it", "Send"),
            ("sync_it", "Sync"),
            ("ordered", "Ord"),
            ("hashable", "Hash"),
            ("has_default", "Default"),
        ] {
            cases.push(format!(
                "{decl}\nfn {name}[T: {bound}](x: T) {{}} fn f(x: {ty}) {{ {name}(x) }}"
            ));
        }
        cases.push(format!(
            "{decl}\nfn same[T: Eq](a: T, b: T) {{}} fn f(x: {ty}) {{ same(x, x) }}"
        ));
        cases.push(format!(
            "{decl}\nfn f(x: {ty}) -> dyn Display + Send {{ x }}"
        ));
    }
    assert_same(&cases.iter().map(String::as_str).collect::<Vec<_>>());
}

// ADR 0320 extends the frozen reference. Check the inferred call types
// directly, including the receiver spelling formerly rejected by Stage 0.
#[test]
fn builtin_type_arguments() {
    for (source, expected) in [
        ("fn f() { let q = Deque.from[U8]([1]) }", "Deque[U8]"),
        ("fn f() { let a = Array.filled[U8](2, 1) }", "Array[U8]"),
        (
            r#"struct Soa[A, B] { a: A, b: B } impl[A, B] Soa[A, B] { fn new(a: A, b: B) -> Self { Soa { a, b } } } fn f() { let s = Soa.new[Int, String](1, "hi") }"#,
            "Soa[Int, String]",
        ),
        (
            "fn f() -> Map[Int, String] { Map[Int, String].new() }",
            "Map[Int, String]",
        ),
        (
            "fn f() { let m = Map.new[Int, String]() }",
            "Map[Int, String]",
        ),
        (
            "fn f(s: String) { let r = Json.decode[Array[Int]](s) }",
            "Result[Array[Int], String]",
        ),
        (
            "struct R { x: Int } fn f(s: String) { let r = Csv.decode[R](s) }",
            "Result[Array[R], String]",
        ),
    ] {
        let output = run(&[vec![("@".into(), source.into())]]);
        let got = frame(&mut output.as_str());
        let start = source.rfind(" { ").unwrap() + 3;
        let start = start + source[start..].find(" = ").map_or(0, |i| i + 3);
        let end = source.len() - 2;
        assert!(
            got.lines()
                .any(|line| line == format!("type 0:{start}:{end} {expected}")),
            "{source}: {got}"
        );
    }
}

#[test]
fn import_depth_boundary() {
    let chain = |depth| {
        let mut modules = vec![("@".into(), "import m1".into())];
        for i in 1..depth {
            modules.push((format!("m{i}"), format!("import m{}", i + 1)));
        }
        modules.push((format!("m{depth}"), String::new()));
        modules
    };
    let failures = compare(
        &["at depth limit".into(), "over depth limit".into()],
        &[chain(64), chain(65)],
    );
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn imported_macro_diagnostics() {
    let call = "import m as a\nfn f() -> Int { a.inc!(1) }";
    let public = "pub macro inc(x: Int) -> Int { x + 1 }";
    let selected = "import m.{inc}\nfn f() -> Int { inc!(1) }";
    let private = "macro inc(x: Int) -> Int { x }";
    let cases = [
        ("arity", call, "pub macro inc() -> Int { 0 }"),
        (
            "fold in definition",
            "import m\nfn f() -> Int { comptime { m.inc!(0) } }",
            "pub macro inc(x: Int) -> Int { 10 / x }",
        ),
        ("type", "import m\nfn f() -> Int { m.inc!(false) }", public),
        ("private", call, private),
        ("private selected", selected, private),
        ("private unused", "import m.{inc}\nfn main() {}", private),
        ("missing", call, "pub fn inc() {}"),
        ("missing selected", selected, "pub fn inc() {}"),
        ("missing alias", "fn main() { m.inc!(1) }", public),
        (
            "recursion",
            call,
            "pub macro inc(x: Int) -> Int { inc!(x) }",
        ),
        (
            "import cycle",
            call,
            "import m\npub macro inc(x: Int) -> Int { x }",
        ),
        (
            "free variable",
            call,
            "pub macro inc(x: Int) -> Int { outside }",
        ),
        ("re-export", "pub import m.{inc}\nfn main() {}", public),
        (
            "duplicate",
            "import m.{inc}\nmacro inc() -> Int { 1 }",
            public,
        ),
    ];
    let mut names = vec![];
    let mut packages = vec![];
    for (name, entry, lib) in cases {
        names.push(name.to_string());
        let package = vec![("@".into(), entry.into()), ("m".into(), lib.into())];
        assert!(reference(&package).starts_with("! "), "{name}");
        packages.push(package);
    }
    // A folded failure in a nested template still points into the leaf,
    // even after the middle module has validated and exported its wrapper.
    names.push("transitive definition".into());
    packages.push(vec![
        (
            "@".into(),
            "import m\nfn f() -> Int { comptime { m.inc!(0) } }".into(),
        ),
        (
            "m".into(),
            "import leaf\npub macro inc(x: Int) -> Int { leaf.inner!(x) }".into(),
        ),
        (
            "leaf".into(),
            "pub macro inner(x: Int) -> Int { 10 / x }".into(),
        ),
    ]);
    let failures = compare(&names, &packages);
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Issue #583. Host streams are opaque: Reader and Writer select the
/// operations, and equality, text, codecs and keys are not available.
#[test]
fn host_handles() {
    let with = |head: &str, body: &str| {
        format!(
            "struct Box {{ r: FileReader }}\n{head}\n\
             async fn main() -> Result[Unit, String] effects {{ Async, FileSystem, Console, Environment, Process }} {{\n  \
             let r = await Fs.open_reader(\"a\")?\n  let w = await Fs.create_writer(\"b\")?\n  {body}\n  Ok(())\n}}"
        )
    };
    let read = "async fn read[R: Reader](r: R) -> Result[Option[String], String] effects { Async } { await Io.read_line(r) }";
    let mut cases = vec![
        with(
            "",
            "let lines = await Fs.lines(\"a\")?\n  println(await Fs.next(lines)?)\n  await Fs.close(lines)?",
        ),
        with(
            "",
            "println(await Io.read_until(r, 10, 64)?)\n  await Io.write(w, \"a\")?\n  await Io.write(w, [1])?\n  await Io.flush(w)?\n  await Io.close(w)?",
        ),
        with(
            read,
            "println(await read(r)?)\n  println(await read(await Io.stdin()?)?)\n  println(await read(await Io.buffer()?)?)",
        ),
        with(
            "",
            "println(await Sys.platform()? == await Sys.platform()?)\n  println(await Fs.metadata(\"a\")? == await Fs.metadata(\"b\")?)",
        ),
        with(
            "",
            "let m: Map[String, FileReader] = Map.new().insert(\"r\", r)\n  println(m)",
        ),
        // The type of a generic call is a variable until it is resolved.
        with(
            "fn id[T](x: T) -> T { x }",
            "await Io.write(w, id(\"hello\"))?\n  await Io.write(id(w), id([1]))?\n  println(await Io.read(id(r), id(2))?)",
        ),
        // ADR 0381. Only a FileReader has a position.
        with(
            "",
            "println(await Fs.read_at(r, 0, 4)?)\n  println(await Fs.seek(r, \"end\", -1)? + await Fs.position(r)?)\n  await Fs.write_at(\"a\", 0, [1])?",
        ),
        // ADR 0382. A wrapped stream has the type of the one inside it.
        with(
            "async fn wrap[R: Reader](r: R) -> Result[R, String] effects { Async } { await Compress.open_reader(r, \"gzip\", [9]) }\nasync fn packed[W: Writer](w: W) -> Result[Unit, String] effects { Async } { await Compress.finish(await Compress.open_writer(w, \"zstd\", [])?) }",
            "println(await Io.read(await wrap(r)?, 1)?)\n  await packed(w)?\n  let b = await Compress.open_reader(await Io.buffer()?, \"archive\", [])?\n  println((await Compress.read_frame(b, \"take\", [512])?).len())\n  println(await Compress.write_frame(b, \"close\", [])?)\n  println(await Fs.position(await Compress.open_reader(r, \"range\", [0, 1])?)?)",
        ),
        // A source declaration may use the name of a handle.
        "struct Platform { x: Int }\nstruct Stdin { p: Platform }\nfn f() -> Int { Stdin { p: Platform { x: 1 } }.p.x }".into(),
    ];
    let accepted = cases.len();
    for body in [
        "println(r == r)",
        "println(w != w)",
        "println([r] == [r])",
        "println((r, 1) == (r, 1))",
        "println(Some(r) == None)",
        "println(Box { r } == Box { r })",
        "println([r].contains(r))",
        "println(await Io.stdout()? == await Io.stdout()?)",
        "println(await Io.buffer()? == await Io.buffer()?)",
        "println(await Fs.lines(\"a\")? == await Fs.lines(\"a\")?)",
        "println(r.to_string())",
        "println(r.path)",
        "let m: Map[Int, FileReader] = Map.new()\n  println(m.contains_value(r))",
        "println(await Sys.platform()?.cores)",
        "println((await Fs.metadata(\"a\")?).nope)",
        "await Io.write(r, \"x\")?",
        "println(await Io.read(w, 1)?)",
        "println(await Io.read(r, \"x\")?)",
        "println(await Io.read(r)?)",
        "await Io.write(w, 1)?",
        "await Io.write(w, Some(1).unwrap())?",
        "await Io.write(w, [Some(true).unwrap()])?",
        "println(await Fs.next(r)?)",
        "println(await read(w)?)",
        "println(await Clock.now_millis()?)",
        "println(await Random.bytes(1)?)",
        "println(await Fs.read_at(await Io.stdin()?, 0, 1)?)",
        "println(await Fs.seek(await Io.stdout()?, \"start\", 0)?)",
        "println(await Fs.position(await Io.stderr()?)?)",
        "println(await Fs.position(await Io.buffer()?)?)",
        "println(await Fs.read_at(w, 0, 1)?)",
        "println(await Fs.seek(await Fs.lines(\"a\")?, \"start\", 0)?)",
        "println(await Fs.read_at(r, 0)?)",
        "println(await Fs.seek(r, 0, 0)?)",
        "await Fs.write_at(\"a\", 0, \"text\")?",
        "await Fs.write_at(w, 0, [1])?",
        "println(await Compress.open_reader(w, \"gzip\", [1])?)",
        "println(await Compress.open_writer(r, \"gzip\", [])?)",
        "println(await Compress.open_reader(r, 1, [1])?)",
        "println(await Compress.open_reader(r, \"gzip\", 1)?)",
        "println(await Compress.open_reader(r, \"gzip\")?)",
        "println(await Compress.open_reader(1, \"gzip\", [1])?)",
        "await Compress.finish(r)?",
        "println(await Compress.read_frame(w, \"take\", [1])?)",
        "println(await Compress.write_frame(w, \"put\", [\"a\"])?)",
        "let x: FileWriter = await Compress.open_reader(r, \"gzip\", [1])?",
    ] {
        cases.push(with(read, body));
    }
    cases.push(format!(
        "{read}\nasync fn go(r: FileReader) -> Result[Option[String], String] effects {{ Async }} {{ await read(r) }}"
    ));
    cases.push(
        "async fn go(r: Stdin) -> Result[Option[String], String] effects { Async, FileSystem } { await Io.read_line(r) }".into(),
    );
    // ADR 0381. A socket has no position.
    let sockets = cases.len();
    for (call, result) in [
        ("seek(s, \"start\", 0)", "Int"),
        ("read_at(s, 0, 1)", "Array[Int]"),
        ("position(s)", "Int"),
    ] {
        cases.push(format!(
            "async fn go(s: TcpStream) -> Result[{result}, String] effects {{ Async, FileSystem }} {{ await Fs.{call} }}"
        ));
    }
    for (i, src) in cases.iter().enumerate() {
        let report = reference(&vec![("@".into(), src.clone())]);
        assert_eq!(report.starts_with('!'), i >= accepted, "{src} {report}");
        if i >= sockets {
            assert!(report.contains("SHK-T001"), "{src} {report}");
        }
    }
    let cases: Vec<&str> = cases.iter().map(String::as_str).collect();
    assert_same(&cases);
}

/// Issue #719. Differential checks covering multi-module `import` graphs,
/// aliases (`import m as a`), selective imports, single- and multi-hop
/// `pub import` re-exports, visibility/cycle diagnostics, and repository
/// multi-module examples.
#[test]
fn multi_module_imports_aliases_and_reexports() {
    let leaf = r#"module leaf
pub struct Item { pub v: Int }
pub enum Kind { Alpha, Beta(Int) }
pub trait Scale { fn scale(self: Self, k: Int) -> Int }
impl Scale for Item {
  fn scale(self: Self, k: Int) -> Int { self.v * k }
}
pub const BASE: Int = 10
fn secret() -> Int { 1 }
pub fn make(v: Int) -> Item { Item { v: v + secret() } }
"#;
    let mid = r#"module mid
pub import leaf.{Item, Kind, Scale, BASE, make}
pub fn doubled(x: Item) -> Int { x.scale(2) + BASE }
"#;
    let facade = r#"module facade
pub import mid.{Item, Kind, Scale, BASE, make, doubled}
pub fn summary(k: Kind) -> Int {
  match k {
    Kind.Alpha => BASE,
    Kind.Beta(n) => doubled(make(n)),
  }
}
"#;
    let shared = r#"module shared
pub struct Tag { pub id: Int }
pub fn tag(id: Int) -> Tag { Tag { id } }
"#;
    let left = r#"module left
import shared as s
pub fn from_left(n: Int) -> s.Tag { s.tag(n + 1) }
"#;
    let right = r#"module right
import shared.{Tag, tag}
pub fn from_right(t: Tag) -> Tag { tag(t.id * 2) }
"#;

    let mut names: Vec<String> = Vec::new();
    let mut packages: Vec<Package> = Vec::new();
    let mut push = |name: &str, pkg: Package| {
        names.push(name.to_owned());
        packages.push(pkg);
    };

    // Transitive multi-hop `pub import` with alias + selective imports and type identity.
    push(
        "transitive pub import + alias + selective",
        vec![
            (
                "@".into(),
                r#"import facade as f
import facade.{Item, Kind, Scale, BASE, make}
import leaf as raw

fn apply[T: Scale](x: T) -> Int { x.scale(3) }

fn main() effects { Console } {
  let a: raw.Item = make(4)
  let b: f.Item = a
  let k: f.Kind = Kind.Beta(b.v)
  println(apply(b) + f.summary(k) + BASE + f.doubled(a))
}
"#
                .into(),
            ),
            ("facade".into(), facade.into()),
            ("mid".into(), mid.into()),
            ("leaf".into(), leaf.into()),
        ],
    );

    // Diamond dependency graph (`@ -> left & right -> shared`) with mixed alias and selective imports.
    push(
        "diamond import graph",
        vec![
            (
                "@".into(),
                r#"import left as l
import right
import shared.{Tag}

fn main() effects { Console } {
  let t: Tag = right.from_right(l.from_left(5))
  println(t.id)
}
"#
                .into(),
            ),
            ("left".into(), left.into()),
            ("right".into(), right.into()),
            ("shared".into(), shared.into()),
        ],
    );

    // Nested dotted module paths with aliases and selective imports.
    push(
        "nested dotted module alias + selective",
        vec![
            (
                "@".into(),
                r#"import math.geometry as geo
import math.geometry.{Point, norm2}

fn main() effects { Console } {
  let p = geo.Point.new(3, 4)
  let q: Point = p
  println(geo.norm2(q) + norm2(p))
}
"#
                .into(),
            ),
            (
                "math.geometry".into(),
                include_str!("../../../examples/modules/math/geometry.shiki").into(),
            ),
        ],
    );

    // Repository multi-module example: `examples/modules`.
    push(
        "examples/modules",
        vec![
            (
                "@".into(),
                include_str!("../../../examples/modules/main.shiki").into(),
            ),
            (
                "math.geometry".into(),
                include_str!("../../../examples/modules/math/geometry.shiki").into(),
            ),
        ],
    );

    // Repository multi-module example: `examples/reexports`.
    push(
        "examples/reexports",
        vec![
            (
                "@".into(),
                include_str!("../../../examples/reexports/main.shiki").into(),
            ),
            (
                "shapes".into(),
                include_str!("../../../examples/reexports/shapes.shiki").into(),
            ),
            (
                "shapes.core".into(),
                include_str!("../../../examples/reexports/shapes/core.shiki").into(),
            ),
        ],
    );

    // Negative cases: private re-export, unknown re-export, duplicate re-export, cycle, alias conflict.
    for (label, pkg) in [
        (
            "pub import private item",
            vec![
                ("@".into(), "import bad\nfn main() {}\n".into()),
                (
                    "bad".into(),
                    "module bad\npub import leaf.{secret}\n".into(),
                ),
                ("leaf".into(), leaf.into()),
            ],
        ),
        (
            "pub import missing item",
            vec![
                ("@".into(), "import bad\nfn main() {}\n".into()),
                (
                    "bad".into(),
                    "module bad\npub import leaf.{Missing}\n".into(),
                ),
                ("leaf".into(), leaf.into()),
            ],
        ),
        (
            "pub import duplicate item",
            vec![
                ("@".into(), "import bad\nfn main() {}\n".into()),
                (
                    "bad".into(),
                    "module bad\npub import leaf.{Item, Item}\n".into(),
                ),
                ("leaf".into(), leaf.into()),
            ],
        ),
        (
            "pub import cycle",
            vec![
                ("@".into(), "import a\nfn main() {}\n".into()),
                ("a".into(), "module a\npub import b.{x}\n".into()),
                ("b".into(), "module b\npub import a.{x}\n".into()),
            ],
        ),
        (
            "import alias conflicts with fn",
            vec![
                (
                    "@".into(),
                    "import leaf as box\nfn box() -> Int { 1 }\nfn main() {}\n".into(),
                ),
                ("leaf".into(), leaf.into()),
            ],
        ),
    ] {
        assert!(reference(&pkg).starts_with("! "), "{label}");
        push(label, pkg);
    }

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

/// Issue #719. Multi-module incremental/import cache reuse comparing Stage 0
/// against Stage 2 across cold run, warm cache hit, body-only edit reuse
/// (decoding cached structured Nat/Dim/TraitRef tables), interface-change
/// invalidation, and revert.
#[test]
fn multi_module_import_cache_reuse_matches_stage0() {
    let dir = tempfile::tempdir().unwrap();
    let root_dir = dir.path();
    let stage_tmp = tempfile::tempdir().unwrap();
    let stage2 = if let Some(exe) = std::env::var_os("SHIKI_TEST_STAGE2") {
        std::fs::canonicalize(exe).unwrap()
    } else {
        let path = stage_tmp.path().join("stage1.exe");
        stage1::build(&path);
        path
    };

    let leaf_v1 = r#"module leaf
pub struct Metric { pub n: Int }
pub trait Score { fn score(self: Self) -> Int }
impl Score for Metric {
  fn score(self: Self) -> Int { self.n }
}
fn internal_bias() -> Int { 3 }
pub fn scale(m: Metric) -> Int { m.n + internal_bias() }
pub fn step(d: Quantity[F64, Meter], v: Vector[F64, 2]) -> F64 { d.value() + v.len().to_f64() }
pub fn read_score(x: dyn Score) -> Int { x.score() }
pub fn coerce_score(m: Metric) -> Int { read_score(m) }
"#;
    let facade_src = r#"module facade
pub import leaf.{Metric, Score, scale, step, read_score, coerce_score}
pub fn combine(m: Metric) -> Int { scale(m) + coerce_score(m) }
pub fn inspect(x: dyn Score) -> Int { read_score(x) }
"#;
    let main_src = r#"module main
import facade as f
import facade.{Metric, Score, scale, step}

fn show_score(x: dyn Score) -> Int { f.inspect(x) }

fn main() effects { Console } {
  let m = Metric { n: 7 }
  let d = Quantity[F64, Meter](2.5)
  let v: Vector[F64, 2] = [1.0, 2.0]
  println(f.combine(m) + scale(m))
  println(step(d, v))
}
"#;

    std::fs::write(root_dir.join("leaf.shiki"), leaf_v1).unwrap();
    std::fs::write(root_dir.join("facade.shiki"), facade_src).unwrap();
    std::fs::write(root_dir.join("main.shiki"), main_src).unwrap();

    let cache_dir = root_dir.join("cache");
    let run_stage0 = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(root_dir)
            .env("SHIKI_FRONTEND", "stage0")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER")
            .args(["check", "main.shiki"])
            .output()
            .unwrap()
    };
    let run_stage2 = || {
        std::process::Command::new(&stage2)
            .current_dir(root_dir)
            .env("SHIKI_CACHE_DIR", &cache_dir)
            .env_remove("SHIKI_NO_CACHE")
            .env_remove("SHIKI_STAGE2_HANDOFF")
            .env_remove("SHIKI_PIPELINE")
            .env("SHIKI_CACHE_TRACE", "1")
            .args(["check", "main.shiki"])
            .output()
            .unwrap()
    };

    // 1. Cold run: Stage 2 matches Stage 0 and populates the cache.
    let s0_cold = run_stage0();
    let s2_cold = run_stage2();
    assert!(s0_cold.status.success(), "{s0_cold:?}");
    assert!(s2_cold.status.success(), "{s2_cold:?}");
    let cold_trace = String::from_utf8_lossy(&s2_cold.stderr);
    assert!(cold_trace.contains("miss graph check"), "{cold_trace}");
    assert!(cold_trace.contains("miss module leaf"), "{cold_trace}");

    // 2. Warm cache run: hits the graph cache and still matches Stage 0.
    let s2_warm = run_stage2();
    assert!(s2_warm.status.success(), "{s2_warm:?}");
    let warm_trace = String::from_utf8_lossy(&s2_warm.stderr);
    assert!(warm_trace.contains("hit graph check"), "{warm_trace}");

    // 3. Body-only edit in `leaf.shiki`: reuses cached `@` and `facade` module tables
    //    (decoding cached structured Nat/Dim/TraitRef types via cache schema v2).
    let leaf_body_edit = leaf_v1.replace("{ 3 }", "{ 4200 }");
    std::fs::write(root_dir.join("leaf.shiki"), &leaf_body_edit).unwrap();
    let s0_body = run_stage0();
    let s2_body = run_stage2();
    assert!(s0_body.status.success(), "{s0_body:?}");
    assert!(s2_body.status.success(), "{s2_body:?}");
    let body_trace = String::from_utf8_lossy(&s2_body.stderr);
    assert!(
        body_trace.contains("hit module @ ")
            && body_trace.contains("hit module facade ")
            && body_trace.contains("miss module leaf "),
        "{body_trace}"
    );

    // 4. Interface-breaking edit in `leaf.shiki`: both Stage 0 and Stage 2 reject with SHK-T001.
    let leaf_bad = leaf_v1.replace(
        "pub fn scale(m: Metric) -> Int { m.n + internal_bias() }",
        "pub fn scale(m: Metric) -> String { \"bad\" }",
    );
    std::fs::write(root_dir.join("leaf.shiki"), &leaf_bad).unwrap();
    let s0_bad = run_stage0();
    let s2_bad = run_stage2();
    assert!(!s0_bad.status.success(), "{s0_bad:?}");
    assert!(!s2_bad.status.success(), "{s2_bad:?}");
    let s0_err = String::from_utf8_lossy(&s0_bad.stderr);
    let s2_err = String::from_utf8_lossy(&s2_bad.stderr);
    assert!(s0_err.contains("SHK-T001"), "{s0_err}");
    assert!(s2_err.contains("SHK-T001"), "{s2_err}");

    // 5. Revert to original `leaf.shiki`: warm graph cache hits again and matches Stage 0.
    std::fs::write(root_dir.join("leaf.shiki"), leaf_v1).unwrap();
    let s0_revert = run_stage0();
    let s2_revert = run_stage2();
    assert!(s0_revert.status.success(), "{s0_revert:?}");
    assert!(s2_revert.status.success(), "{s2_revert:?}");
    let revert_trace = String::from_utf8_lossy(&s2_revert.stderr);
    assert!(revert_trace.contains("hit graph check"), "{revert_trace}");
}

/// Issue #719 follow-up: explicit constructor type-argument validation (under-arity,
/// over-arity, explicit Nat const arguments), imported unit-struct associated calls
/// vs value construction, generic unit-struct construction (`Marker[Int]()`), and
/// qualified supertrait static witnesses (`trait Child: geo.Zero`).
#[test]
fn imported_constructors_unit_structs_and_qualified_supertraits() {
    let lib = r#"module lib
pub struct Pair[A, B](A, B)
pub struct Frame[const N: Nat](Vector[Int, N])
pub struct Marker[T]
pub struct U
impl U {
  pub fn code() -> Int { 42 }
}
pub trait Zero {
  fn zero() -> Self
}
pub struct Num { pub v: Int }
impl Zero for Num {
  fn zero() -> Self { Num { v: 7 } }
}
"#;

    let mut names: Vec<String> = Vec::new();
    let mut packages: Vec<Package> = Vec::new();
    let mut push = |name: &str, entry: &str, expect_err: bool| {
        let pkg = vec![("@".into(), entry.into()), ("lib".into(), lib.into())];
        let want = reference(&pkg);
        assert_eq!(
            want.starts_with("! "),
            expect_err,
            "{name}: unexpected Stage 0 result: {want}"
        );
        names.push(name.to_owned());
        packages.push(pkg);
    };

    // Finding 2: explicit generic constructor type-arg validation (valid, under-arity, over-arity, Nat).
    push(
        "imported positional generic valid",
        "import lib.{Pair}\nfn f() -> Pair[Int, String] { Pair[Int, String](1, \"ok\") }\nfn main() {}\n",
        false,
    );
    push(
        "imported positional generic under-arity",
        "import lib.{Pair}\nfn f() { let p = Pair[Int](1, 2) }\nfn main() {}\n",
        true,
    );
    push(
        "imported positional generic over-arity",
        "import lib.{Pair}\nfn f() { let p = Pair[Int, Int, Int](1, 2) }\nfn main() {}\n",
        true,
    );
    push(
        "imported positional explicit Nat valid",
        "import lib.{Frame}\nfn f(v: Vector[Int, 2]) -> Frame[2] { Frame[2](v) }\nfn main() {}\n",
        false,
    );
    push(
        "imported positional explicit Nat wrong kind",
        "import lib.{Frame}\nfn f(v: Vector[Int, 2]) { let x = Frame[Int](v) }\nfn main() {}\n",
        true,
    );
    push(
        "imported positional explicit Nat wrong arity",
        "import lib.{Frame}\nfn f(v: Vector[Int, 2]) { let x = Frame[2, 3](v) }\nfn main() {}\n",
        true,
    );
    push(
        "imported positional explicit Nat arithmetic expression rejected",
        "import lib.{Frame}\nfn f(v: Vector[Int, 2]) { let x = Frame[2 + 1](v) }\nfn main() {}\n",
        true,
    );
    push(
        "imported positional qualified explicit Nat arithmetic expression rejected",
        "import lib\nfn f(v: Vector[Int, 2]) { let x = lib.Frame[2 + 1](v) }\nfn main() {}\n",
        true,
    );

    // Finding 3: imported unit struct associated call (`U.code()`) AND value construction (`U`).
    push(
        "imported unit struct selective assoc call and value",
        "import lib.{U}\nfn f() -> (Int, U) { (U.code(), U) }\nfn main() {}\n",
        false,
    );
    push(
        "imported unit struct qualified assoc call and value",
        "import lib\nfn f() -> (Int, lib.U) { (lib.U.code(), lib.U) }\nfn main() {}\n",
        false,
    );

    // Finding 4: generic unit-struct construction (`Marker[Int]()`) and arity rejection.
    push(
        "imported generic unit struct selective construction",
        "import lib.{Marker}\nfn f() -> Marker[Int] { Marker[Int]() }\nfn main() {}\n",
        false,
    );
    push(
        "imported generic unit struct qualified construction",
        "import lib\nfn f() -> lib.Marker[Int] { lib.Marker[Int]() }\nfn main() {}\n",
        false,
    );
    push(
        "imported generic unit struct wrong arity",
        "import lib.{Marker}\nfn f() { let m = Marker[Int, String]() }\nfn main() {}\n",
        true,
    );

    // Finding 5: qualified supertrait with alias-only import (`trait Child: lib.Zero`) calling inherited static method.
    push(
        "qualified supertrait alias-only static witness",
        r#"import lib
trait Child: lib.Zero {
  fn label(self: Self) -> Int { 1 }
}
impl Child for lib.Num {}
fn make[T: Child]() -> T { T.zero() }
fn main() effects { Console } {
  let n: lib.Num = make()
  println(n.v + n.label())
}
"#,
        false,
    );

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

/// Issue #719 P0 regression: live Stage 2 native execution exercising
/// `Cell.get`/`set`/`replace`/`update`, `dbg!` tracing, and `dbg!` alongside `extern "C"`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn stage2_native_cell_and_dbg_ops() {
    let dir = tempfile::tempdir().unwrap();
    let root_dir = dir.path();
    let stage_tmp = tempfile::tempdir().unwrap();
    let stage2 = if let Some(exe) = std::env::var_os("SHIKI_TEST_STAGE2") {
        std::fs::canonicalize(exe).unwrap()
    } else {
        let path = stage_tmp.path().join("stage1.exe");
        stage1::build(&path);
        path
    };

    // 1. Cell.get / set / replace / update + dbg! tracing.
    let cell_dbg_src = r#"fn main() effects { State, Console } {
  let c = Cell.new(10)
  let a = c.get()
  c.set(a + 5)
  let prev = c.replace(20)
  c.update(fn(x: Int) { x + prev })
  let final_val = dbg!(c.get())
  println(final_val)
}
"#;
    std::fs::write(root_dir.join("cell_dbg.shiki"), cell_dbg_src).unwrap();
    let build_cell = std::process::Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(root_dir)
        .env("SHIKI_STAGE2_BIN", &stage2)
        .env_remove("SHIKI_FRONTEND")
        .env("SHIKI_CACHE_DIR", root_dir.join("cache"))
        .args([
            "build",
            "cell_dbg.shiki",
            "--target",
            "native",
            "--pipeline",
            "core",
            "-o",
            "cell_dbg.exe",
        ])
        .output()
        .unwrap();
    assert!(
        build_cell.status.success(),
        "{}",
        String::from_utf8_lossy(&build_cell.stderr)
    );
    let run_cell = std::process::Command::new(root_dir.join("cell_dbg.exe"))
        .output()
        .unwrap();
    assert!(
        run_cell.status.success(),
        "{}",
        String::from_utf8_lossy(&run_cell.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_cell.stdout), "35\n");
    let cell_err = String::from_utf8_lossy(&run_cell.stderr);
    assert!(cell_err.contains("c.get() = 35"), "{cell_err}");

    // 2. dbg! tracing alongside extern "C" import.
    std::fs::write(
        root_dir.join("helper.c"),
        "#include <stdint.h>\nint64_t helper_add(int64_t a, int64_t b) { return a + b; }\n",
    )
    .unwrap();
    let cc = std::process::Command::new("cc")
        .current_dir(root_dir)
        .args(["-std=c99", "-c", "helper.c", "-o", "helper.o"])
        .status()
        .unwrap();
    assert!(cc.success());
    let ar = std::process::Command::new("ar")
        .current_dir(root_dir)
        .args(["rcs", "libhelper.a", "helper.o"])
        .status()
        .unwrap();
    assert!(ar.success());
    std::fs::write(
        root_dir.join("policy.json"),
        r#"{"c_functions":{"helper_add":{"library":"libhelper.a","params":["Int","Int"],"result":"Int"}}}"#,
    )
    .unwrap();
    let c_dbg_src = r#"extern "C" fn helper_add(a: Int, b: Int) -> Int effects { Unsafe }
async fn main() effects { Async, Console, Unsafe } {
  let sum = dbg!(await helper_add(19, 23))
  println(sum)
}
"#;
    std::fs::write(root_dir.join("c_dbg.shiki"), c_dbg_src).unwrap();
    let build_c = std::process::Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(root_dir)
        .env("SHIKI_STAGE2_BIN", &stage2)
        .env_remove("SHIKI_FRONTEND")
        .env("SHIKI_CACHE_DIR", root_dir.join("cache"))
        .args([
            "build",
            "c_dbg.shiki",
            "--target",
            "native",
            "--pipeline",
            "core",
            "--policy",
            "policy.json",
            "-o",
            "c_dbg.exe",
        ])
        .output()
        .unwrap();
    assert!(
        build_c.status.success(),
        "{}",
        String::from_utf8_lossy(&build_c.stderr)
    );
    let run_c = std::process::Command::new(root_dir.join("c_dbg.exe"))
        .current_dir(root_dir)
        .args(["--policy", "policy.json"])
        .output()
        .unwrap();
    assert!(
        run_c.status.success(),
        "{}",
        String::from_utf8_lossy(&run_c.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_c.stdout), "Ok(42)\n");
    let c_err = String::from_utf8_lossy(&run_c.stderr);
    assert!(
        c_err.contains("await helper_add(19, 23) = Ok(42)"),
        "{c_err}"
    );
}
