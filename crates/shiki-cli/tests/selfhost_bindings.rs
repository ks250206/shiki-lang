//! #690, #692, #696 and #697. Stage 2 and the host around the frozen Stage 0
//! frontend must bind the same names, so run each program through both and
//! through the direct backends.
#![cfg(not(target_family = "wasm"))]
#[cfg(not(shiki_embedded_stage2))]
#[path = "selfhost/stage1.rs"]
mod stage1;

use std::{fmt::Write as _, fs, path::Path, process::Command};

const NAMES: [&str; 14] = [
    "Cell", "Channel", "Task", "Random", "Process", "Mutex", "Regex", "Http", "Clock", "Cli", "Fs",
    "Io", "Decimal", "BigInt",
];
const TARGETS: [&[&str]; 5] = [
    &["check"],
    &["run"],
    &["run", "--target", "native"],
    &["run", "--target", "wasm"],
    &["run", "--target", "js"],
];

struct Host {
    dir: tempfile::TempDir,
}

impl Host {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(not(shiki_embedded_stage2))]
        {
            use std::sync::OnceLock;
            static STAGE: OnceLock<tempfile::TempDir> = OnceLock::new();
            let stage = STAGE.get_or_init(|| {
                let dir = tempfile::tempdir().unwrap();
                stage1::build(&dir.path().join("stage1.exe"));
                dir
            });
            fs::hard_link(stage.path().join("stage1.exe"), dir.path().join("s2.exe")).unwrap();
        }
        Self { dir }
    }

    fn write(&self, name: &str, code: &str) {
        fs::write(self.path().join(name), code).unwrap();
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn shiki(&self, stage2: bool, args: &[&str]) -> (bool, String, String) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(self.path())
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_PIPELINE_TRACE")
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .env("SHIKI_TEST_CACHE", self.path().join("cache"));
        if stage2 && cfg!(not(shiki_embedded_stage2)) {
            cmd.env("SHIKI_STAGE2_BIN", self.path().join("s2.exe"));
        }
        let out = cmd.args(args).output().unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
        (out.status.success(), text(&out.stdout), text(&out.stderr))
    }

    /// Run `code` on every target, and without Stage 2 on the host.
    fn prints(&self, code: &str, expected: &str) {
        self.write("main.shiki", code);
        let host: [(bool, &[&str]); 2] = [(false, TARGETS[0]), (false, TARGETS[1])];
        for (stage2, args) in host.into_iter().chain(TARGETS.map(|t| (true, t))) {
            let (ok, stdout, stderr) = self.shiki(stage2, &[args, &["main.shiki"]].concat());
            assert!(ok, "stage2={stage2} {args:?}: {stderr}\n{code}");
            let expected = if args[0] == "run" { expected } else { "" };
            assert_eq!(stdout, expected, "stage2={stage2} {args:?}\n{code}");
        }
    }

    /// `check` and `run` report `error` with `code` in both frontends.
    fn fails(&self, source: &str, code: &str, error: &str) {
        self.write("main.shiki", source);
        for stage2 in [false, true] {
            for args in [TARGETS[0], TARGETS[1]] {
                let (ok, _, stderr) = self.shiki(stage2, &[args, &["main.shiki"]].concat());
                assert!(
                    !ok && stderr.contains(code)
                        && stderr.trim_end().ends_with(error)
                        // The names that the host writes stay internal.
                        && !stderr.contains("__shiki")
                        && !stderr.contains("_ignored"),
                    "stage2={stage2} {args:?}: {stderr}\n{source}"
                );
            }
        }
    }
}

fn each(line: impl Fn(&str) -> String) -> String {
    NAMES.iter().fold(String::new(), |mut out, name| {
        writeln!(out, "{}", line(name)).unwrap();
        out
    })
}

#[test]
fn user_types_named_after_builtin_namespaces() {
    let host = Host::new();
    let declare = |name: &str| {
        format!(
            r#"pub struct {name} {{ side: Int }}
impl {name} {{
  pub fn new(side: Int) -> {name} {{ {name} {{ side }} }}
  pub fn unit() -> {name} {{ {name}.new(1) }}
  pub fn square(self: {name}) -> Int {{ self.side * self.side }}
}}
impl From[Int] for {name} {{ fn from(side: Int) -> {name} {{ {name}.new(side) }} }}
impl Default for {name} {{ fn default() -> {name} {{ {name}.new(3) }} }}"#
        )
    };
    let generic = |name: &str| {
        format!(
            "pub struct {name}[T] {{ item: T }}
impl[T] {name}[T] {{
  pub fn new(n: Int, item: T) -> {name}[T] {{ {name} {{ item }} }}
  pub fn get(self: {name}[T]) -> T {{ self.item }}
}}"
        )
    };
    let variants = |name: &str| {
        format!(
            "pub enum {name} {{ On(Int), Off }}
impl {name} {{
  pub fn new(side: Int) -> {name} {{ if side > 0 {{ {name}.On(side) }} else {{ {name}.Off }} }}
}}"
        )
    };
    let main = |body: String| format!("fn main() effects {{ Console }} {{\n{body}}}\n");
    let list = NAMES.join(", ");
    let calls = |prefix: &str| {
        main(each(|n| {
            format!(
                "  println({prefix}{n}.new(2).square() + {prefix}{n}.unit().square() + {prefix}{n}.new(\n    3).square())"
            )
        }))
    };
    let printed = "14\n".repeat(NAMES.len());
    // In the same module, qualified and imported by name.
    host.prints(&(each(declare) + &calls("")), &printed);
    host.write("geo.shiki", &each(declare));
    host.prints(&format!("import geo\n{}", calls("geo.")), &printed);
    host.prints(&format!("import geo.{{{list}}}\n{}", calls("")), &printed);
    host.prints(
        &format!(
            "import geo.{{\n  {list},\n}} // Cell.new(1)\n{}",
            main(each(|n| format!(
                "  println({n}.from(4).square() + {n}.default().square())"
            )))
        ),
        &"25\n".repeat(NAMES.len()),
    );
    // Type arguments, where the built-in constructors take another count.
    host.write("boxes.shiki", &each(generic));
    let generic_calls = main(each(|n| {
        format!("  println({n}.new(1, 5).get() + {n}[Int].new(1, 6).get())")
    }));
    let sums = "11\n".repeat(NAMES.len());
    host.prints(&(each(generic) + &generic_calls), &sums);
    host.prints(&format!("import boxes.{{{list}}}\n{generic_calls}"), &sums);
    // Constructors of variants and patterns keep their own spelling.
    host.write("states.shiki", &each(variants));
    host.prints(
        &format!(
            "import states.{{{list}}}\n{}",
            main(each(|n| format!(
                "  println(match {n}.new(5) {{ {n}.On(x) => x, {n}.Off => 0 }})\n  println(match {n}.Off {{ {n}.On(x) => x, {n}.Off => 0 }})"
            )))
        ),
        &"5\n0\n".repeat(NAMES.len()),
    );
    host.fails(
        "import geo.{Cell}\nfn main() { let c = Cell.missing(1) }\n",
        "SHK-N001",
        "",
    );
}

#[test]
fn a_reexported_type_replaces_the_builtin_namespace() {
    let host = Host::new();
    host.write(
        "geo.shiki",
        "pub struct Cell { pub n: Int }\nimpl Cell { pub fn new(n: Int) -> Cell { Cell { n: n * 100 } } }\n",
    );
    host.write("api.shiki", "pub import geo.{Cell}\n");
    // Direct backends do not link re-exported types.
    host.write(
        "main.shiki",
        "import api.{Cell}\nfn main() effects { Console } { println(Cell.new(2).n) }\n",
    );
    for stage2 in [false, true] {
        let (ok, stdout, stderr) = host.shiki(stage2, &["run", "main.shiki"]);
        assert!(ok, "{stderr}");
        assert_eq!(stdout, "200\n");
    }
}

#[test]
fn builtin_namespaces_stay_available() {
    let host = Host::new();
    // The module declares the same names, but only its qualified names and
    // the unrelated `Shape` are visible.
    host.write(
        "geo.shiki",
        &(each(|n| format!("pub struct {n} {{ pub n: Int }}")) + "pub struct Shape { pub n: Int }"),
    );
    let builtins = r#"
async fn portable() -> Result[Unit, String] effects { Async, Clock, Console, State } {
  let c = Cell.new(2)
  c.set(c.get() + 1)
  println(c.get() + Cell[Int].new(4).get())
  let q = await Channel.new(1)?
  await Channel.send(q, "sent")?
  println((await Channel.recv(q)?).unwrap_or("closed"))
  let m = await Mutex.new(10)?
  println(await Mutex.with(m, fn(n: Int) { (n + 1, n) })?)
  await Task.sleep(1)
  let _ = await Clock.now_millis()
  println(Regex.is_match("a+", "caat"))
  Ok(())
}
async fn main() effects { Async, Clock, Console, State } {
  match await portable() { Ok(_) => (), Err(e) => println(e) }
}
"#;
    for import in ["", "import geo\n", "import geo.{Shape}\n"] {
        host.prints(&format!("{import}{builtins}"), "7\nsent\n10\nOk(true)\n");
    }
    // `std.data` declares an enum `Cell` without `new`.
    host.prints(
        "import std.data.{Cell}\nfn main() effects { Console, State } { println(Cell.new(2).get()) }\n",
        "2\n",
    );
    let system = r#"
async fn serve() effects { Async, Network } {
  match await Http.listen("127.0.0.1:0") { Ok(s) => { let _ = await Http.close(s) }, Err(_) => () }
}
async fn main() effects { Async, Console, FileSystem, Process, Random } {
  let _ = await Random.bytes(4)
  let _ = await Cli.args()
  let _ = await Fs.list(".")
  let _ = await Process.run("/bin/echo", ["ok"])
  println((await Io.buffer()).is_ok())
  println(BigInt.add("99999999999999999999", "1"))
  println(Decimal.add("0.1", "0.2"))
}
"#;
    for import in ["", "import geo\n", "import geo.{Shape}\n"] {
        host.write("main.shiki", &format!("{import}{system}"));
        for stage2 in [false, true] {
            let (ok, stdout, stderr) = host.shiki(stage2, &["run", "main.shiki"]);
            assert!(ok, "{stderr}");
            assert_eq!(stdout, "true\nOk(\"100000000000000000000\")\nOk(\"0.3\")\n");
        }
    }
}

const EFFECTS: &str = "module a
pub effect Ask(x: Int) -> Int
pub effect Tell() -> Int
effect Hidden() -> Int
pub fn body() -> Int effects { Ask } { Ask(1) }
pub fn plain() -> Int { 1 }
";

#[test]
fn an_effect_row_names_an_imported_effect() {
    let host = Host::new();
    host.write("a.shiki", EFFECTS);
    host.write("b.shiki", "pub import a.{Ask, body}\n");
    let program = |import: &str, p: &str| {
        format!(
            "{import}
fn twice() -> Int effects {{ {p}Ask }} {{ {p}Ask(1) + {p}body() }}
fn run(f: fn() -> Int effects {{ {p}Ask }}) -> Int {{ {p}Ask.handle(f, fn(x: Int) {{ x + 1 }}) }}
fn main() effects {{ Console }} {{
  println(run(twice))
  println(run(fn() -> Int effects {{ {p}Ask }} {{ {p}Ask(4) }}))
}}
"
        )
    };
    for (import, prefix) in [
        ("import a.{Ask, body}", ""),
        ("import a.{\n  Ask, // Ask\n  body,\n}", ""),
        ("import a", "a."),
        ("import a as m", "m."),
        // A function that names the effect by its own module's spelling.
        ("import a\nimport a.{Ask}", "a."),
        ("import b.{Ask, body}", ""),
        ("import b", "b."),
    ] {
        host.write("main.shiki", &program(import, prefix));
        for stage2 in [false, true] {
            for args in [TARGETS[0], TARGETS[1]] {
                let (ok, stdout, stderr) = host.shiki(stage2, &[args, &["main.shiki"]].concat());
                assert!(ok, "stage2={stage2} {args:?} {import}: {stderr}");
                let expected = if args[0] == "run" { "4\n5\n" } else { "" };
                assert_eq!(stdout, expected, "stage2={stage2} {args:?} {import}");
            }
        }
    }
}

#[test]
fn a_label_counts_as_a_use_of_its_import() {
    let host = Host::new();
    host.write("a.shiki", EFFECTS);
    host.write(
        "main.shiki",
        "import a.{Ask, body, plain}\nfn main() {}\npub fn f() -> Int effects { Ask } { body() }\n",
    );
    for stage2 in [false, true] {
        let (_, stdout, stderr) = host.shiki(stage2, &["lint", "main.shiki"]);
        let out = stdout + &stderr;
        assert!(out.contains("unused import a.plain"), "{out}");
        assert!(!out.contains("a.Ask"), "{out}");
    }
}

#[test]
fn an_unknown_effect_is_still_an_error() {
    let host = Host::new();
    host.write("a.shiki", EFFECTS);
    let main = |import: &str, row: &str, body: &str| {
        format!("import {import}\nfn f() -> Int effects {{ {row} }} {{ {body} }}\nfn main() {{}}\n")
    };
    for (import, row, body, name) in [
        ("a.{Ask}", "Nope", "1", "Nope"),
        ("a.{Ask}", "Tell", "1", "Tell"),
        ("a.{Ask}", "Ask, Nope", "1", "Nope"),
        // Selected, but a function.
        ("a.{plain}", "plain", "1", "plain"),
    ] {
        let source = main(import, row, body);
        host.fails(&source, "SHK-E001", "");
        host.write("main.shiki", &source);
        let (_, _, stderr) = host.shiki(true, &["check", "main.shiki"]);
        assert!(
            stderr.contains(&format!("unknown effect '{name}'")),
            "{stderr}"
        );
    }
    for (import, row, body, code) in [
        ("a.{Ask}", "Console", "Ask(1)", "SHK-E001"),
        ("a.{Ask, body}", "Console", "body()", "SHK-E001"),
        ("a", "a.Nope", "1", "SHK-N001"),
        ("a", "a.plain", "1", "SHK-N001"),
        ("a", "a.Hidden", "1", "SHK-N004"),
        ("a.{Hidden}", "Hidden", "1", "SHK-N004"),
    ] {
        host.fails(&main(import, row, body), code, "");
    }
}

const QUANTIFIERS: &str = "fn count(n: Int) -> Int
  requires forall i: Int ::
  // The body starts after a comment.
  0 <= i ==>
  i > -n - 1
  ensures exists j: Int ::

  -j == 0
{
  let mut k = 0
  while k < n
    invariant exists i: Int ::
    i == k
  {
    k += 1
  }
  assert forall i: Int ::
    forall j: Int ::
    -i <= j || i + j < 0
  assert (exists b: Bool :: !b)
  k
}

fn main() effects { Console } {
  println(count(3))
}
";

#[test]
fn a_quantifier_body_can_start_on_the_next_line() {
    let host = Host::new();
    host.prints(QUANTIFIERS, "3\n");
    host.fails(
        "fn main() {\n  assert forall i: Int ::\n    missing > i\n}\n",
        "SHK-N001",
        "unknown name 'missing'",
    );
    host.fails(
        "fn main() {\n  assert forall i: Int ::\n}\n",
        "SHK-P001",
        "expected expression",
    );
}

#[test]
fn formatting_indents_a_quantifier_body() {
    let host = Host::new();
    let flat = QUANTIFIERS
        .lines()
        .map(|line| line.trim_start())
        .collect::<Vec<_>>()
        .join("\n")
        .replace("Bool :: !b", "Bool   ::   ! b");
    // The same layout as after `==>` (#398).
    let implied = "fn f(a: Bool, b: Bool) {\n  assert a ==>\n    b\n}\n";
    let literal = "fn f() -> String {\n  // forall i: Int ::\n  \"a :: true ==> b\"\n}\n";
    for stage2 in [false, true] {
        for (input, expected) in [
            (flat.as_str(), QUANTIFIERS),
            (QUANTIFIERS, QUANTIFIERS),
            (implied, implied),
            (literal, literal),
            (
                "fn f() {\nassert forall i: Int :: true ==>\n-i<=0||i>0\n}\n",
                "fn f() {\n  assert forall i: Int :: true ==>\n    -i <= 0 || i > 0\n}\n",
            ),
        ] {
            host.write("main.shiki", input);
            let (ok, stdout, stderr) = host.shiki(stage2, &["fmt", "--stdout", "main.shiki"]);
            assert!(ok, "stage2={stage2}: {stderr}");
            assert_eq!(stdout, expected, "stage2={stage2}");
        }
    }
}

const IGNORED: &str = r#"
trait T {
  fn f(self: Self, _: Int, _: Int) -> Int
  fn g(self: Self, _: Int, _: Int) -> Int { 5 }
}
struct A { x: Int }
impl T for A { fn f(self: A, _: Int, _: Int) -> Int { self.x } }
impl A {
  fn h(_: Int, _: Int) -> Int { 9 }
  fn m(self: A, _: Int, y: Int, _: String) -> Int { self.x * y }
}
fn second(_: Int, _: Int) -> Int { 7 }
fn mixed(_: String, x: Int, _: Bool, y: Int) -> Int { x - y }
fn generic[U](_: U, _: U, z: U) -> U { z }
fn apply(f: fn(Int, Int) -> Int) -> Int { f(1, 2) }
fn apply3(f: fn(Int, String, Int) -> Int) -> Int { f(1, "a", 3) }
fn dynamic(t: dyn T) -> Int { t.f(1, 2) }
async fn wait(_: Int, _: String, x: Int) -> Int effects { Async, Clock } {
  await Task.sleep(1)
  x + 1
}
generator fn count(_: Int, _: Int, n: Int) -> Iterator[Int] {
  for i in 0..<n { yield i }
}
async fn main() effects { Async, Clock, Console } {
  let a = A { x: 4 }
  let k = 10
  let _ignored1 = 1
  println(second(1, 2))
  println(mixed("s", 9, true, 2))
  println(generic("a", "b", "c"))
  println(apply(fn(_, _) { 7 }))
  println(apply(fn(_: Int, _: Int) -> Int { k + _ignored1 }))
  println(apply3(fn(_, _, z) { z + apply(fn(_, _) { k }) }))
  println(apply(second))
  println(a.f(1, 2) + a.g(1, 2))
  println(A.h(1, 2))
  println(a.m(1, 6, "x"))
  println(dynamic(A { x: 8 }))
  println(await wait(1, "a", 4))
  for i in count(1, 2, 2) { println(i) }
}
"#;

#[test]
fn ignored_parameters_can_repeat() {
    let host = Host::new();
    host.prints(IGNORED, "7\n7\nc\n7\n11\n13\n7\n9\n9\n24\n8\n5\n0\n1\n");
    // User effects have no direct backend.
    host.write(
        "main.shiki",
        "effect Two(_: Int, _: Int) -> Int
fn g() -> Int effects { Two } { Two(1, 2) }
fn main() effects { Console } { println(Two.handle(g, fn(_: Int, _: Int) { 3 })) }
",
    );
    for stage2 in [false, true] {
        let (ok, stdout, stderr) = host.shiki(stage2, &["run", "main.shiki"]);
        assert!(ok, "{stderr}");
        assert_eq!(stdout, "3\n");
    }
}

#[test]
fn an_ignored_parameter_has_no_name() {
    let host = Host::new();
    for code in [
        "fn f(_: Int) -> Int { _ }",
        "fn f(_: Int, _: Int) -> Int { _ }",
        "fn f(_: Int, x: Int, _: Int) -> Int { x + _ }",
        "fn f() -> Int { (fn(_: Int, _: Int) { _ })(1, 2) }",
    ] {
        host.fails(
            &format!("{code}\nfn main() {{}}\n"),
            "SHK-N001",
            "unknown name '_'",
        );
    }
    for code in [
        "fn f(x: Int, x: Int) -> Int { x }",
        "fn f(x: Int, _: Int, _: Int, x: Int) -> Int { x }",
    ] {
        host.fails(
            &format!("{code}\nfn main() {{}}\n"),
            "SHK-N002",
            "duplicate name 'x'",
        );
    }
}
