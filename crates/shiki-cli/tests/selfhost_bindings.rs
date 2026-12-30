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
            .env_remove("SHIKI_TEST_EMITTER")
            .env("SHIKI_PIPELINE_TRACE", self.path().join("trace.jsonl"))
            .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
            .env("SHIKI_TEST_CACHE", self.path().join("cache"));
        if stage2 && cfg!(not(shiki_embedded_stage2)) {
            cmd.env("SHIKI_STAGE2_BIN", self.path().join("s2.exe"));
        }
        let out = cmd.args(args).output().unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
        (out.status.success(), text(&out.stdout), text(&out.stderr))
    }

    /// Run `code` as `prints` does, and require Stage 2 and the Core backends
    /// to build it themselves: the output is right after a handoff to the host
    /// too.
    fn direct(&self, code: &str, expected: &str) {
        self.direct_on(&["native", "wasm", "js"], code, expected);
    }

    fn direct_on(&self, targets: &[&str], code: &str, expected: &str) {
        self.prints(code, expected);
        let trace = self.path().join("trace.jsonl");
        for target in targets {
            let mut args = vec!["build", "main.shiki", "--target", target, "-o"];
            args.extend(match *target {
                "native" => &["out", "--pipeline", "core"][..],
                "wasm" => &["out.wasm"],
                _ => &["out.mjs"],
            });
            let _ = fs::remove_file(&trace);
            let (ok, _, stderr) = self.shiki(true, &args);
            assert!(ok, "{args:?}: {stderr}\n{code}");
            let route = fs::read_to_string(&trace).unwrap();
            for key in [
                "\"frontend\":\"stage2\"",
                "\"actualRoute\":\"core\"",
                "\"reason\":null",
            ] {
                assert!(route.contains(key), "{args:?}: {route}\n{code}");
            }
            assert!(!route.contains("handoff"), "{args:?}: {route}\n{code}");
        }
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
    host.write("mid.shiki", "pub import geo.{Cell}\n");
    host.write("api.shiki", "pub import mid.{Cell}\n");
    for (import, cell) in [
        ("mid.{Cell}", "Cell"),
        // Through two modules.
        ("api.{Cell}", "Cell"),
        ("api", "api.Cell"),
    ] {
        host.direct(
            &format!(
                "import {import}\nfn twice(c: {cell}) -> Int {{ c.n * 2 }}
fn main() effects {{ Console }} {{ println(f\"{{{cell}.new(2).n}} {{twice({cell}.new(1))}}\") }}\n"
            ),
            "200 200\n",
        );
    }
}

/// The names of `import geo.{Random, Task}`, used as local names.
const LOCALS: &str = "
fn size(Random: Array[Int]) -> Int { Random.len() }
fn sizes(Random: Array[Int], Task: Array[Int]) -> Int { Random.len() * 10 + Task.len() }
fn closure() -> Int { (fn(Random: Array[Int]) { Random.len() })([1, 2]) }
fn shadowed() -> Int {
  let before = Random.new(7).n
  let Random = [1, 2, 3]
  before * 10 + Random.len()
}
fn block() -> Int {
  let inner = if true {
    let Random = [1]
    Random.len()
  } else {
    0
  }
  inner * 10 + Random.new(4).n
}
fn main() effects { Console } {
  println(size([1, 2]))
  println(sizes([1], [1, 2]))
  println(closure())
  println(shadowed())
  println(block())
}
";

#[test]
fn local_names_hide_imported_types() {
    let host = Host::new();
    let expected = "2\n12\n2\n73\n14\n";
    for statics in ["", "  pub fn len() -> Int { 100 }\n"] {
        host.write(
            "geo.shiki",
            &["Random", "Task"].map(|n| {
                format!(
                    "pub struct {n} {{ pub n: Int }}\nimpl {n} {{\n  pub fn new(n: Int) -> {n} {{ {n} {{ n }} }}\n{statics}}}\n"
                )
            }).concat(),
        );
        host.direct(&format!("import geo.{{Random, Task}}{LOCALS}"), expected);
    }
    // The initializer still names the import, on one line or several.
    host.write(
        "geo.shiki",
        "pub struct Cell { pub n: Int }\nimpl Cell { pub fn new(n: Int) -> Cell { Cell { n: n * 100 } } }\n",
    );
    for (value, len) in [
        ("[0].push(Cell.new(1).n)", "2 100"),
        ("[0]\n    .push(Cell.new(1).n)", "2 100"),
        (
            "[0]\n\n    // Twice.\n    .push(Cell.new(1).n)\n    .push(Cell.new(2).n)",
            "3 200",
        ),
        ("[0, Cell.new(3).n]", "2 300"),
        ("[0,\n    Cell.new(3).n]", "2 300"),
    ] {
        host.prints(
            &format!(
                "import geo.{{Cell}}
fn f() -> Array[Int] {{
  let Cell = {value}
  Cell.push(Cell.len())
}}
fn main() effects {{ Console }} {{
  let xs = f()
  println(xs[xs.len() - 1])
  println(xs[xs.len() - 2])
}}
"
            ),
            &(len.replace(' ', "\n") + "\n"),
        );
    }
    host.write(
        "geo.shiki",
        "pub struct Random { pub n: Int }\nimpl Random { pub fn len() -> Int { 100 } }\n",
    );
    // The static function stays reachable where no local has its name.
    host.direct(
        "import geo.{Random}\nfn size(Random: Array[Int]) -> Int { Random.len() }
fn main() effects { Console } { println(size([1]) + Random.len()) }\n",
        "101\n",
    );
    // Locals hide the built-in namespaces and the module's own types too.
    host.direct(
        "fn size(Random: Array[Int]) -> Int { Random.len() }
fn main() effects { Console } { println(size([1])) }\n",
        "1\n",
    );
    host.direct(
        "struct Mine { n: Int }\nimpl Mine { fn len() -> Int { 100 } }
fn size(Mine: Array[Int]) -> Int { Mine.len() }
fn main() effects { Console } { println(size([1]) + Mine.len()) }\n",
        "101\n",
    );
    // In a pattern, an uppercase name is a value and not a binding.
    for code in [
        "let (Random, n) = ([1], 2)",
        "for Random in [[1]] {}",
        "let n = match Some([1]) { Some(Random) => 1, None => 0 }",
    ] {
        host.fails(
            &format!("import geo.{{Random}}\nfn main() {{ {code} }}\n"),
            "SHK-N001",
            "",
        );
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

#[test]
fn effect_rows_are_checked_in_every_declaration() {
    let host = Host::new();
    host.write(
        "a.shiki",
        "pub struct Foo { pub n: Int }\npub effect Ask(x: Int) -> Int\n",
    );
    // `ROW` is the only effect row of each declaration.
    let declarations = [
        "fn f() -> Int effects { ROW } { 1 }",
        "fn f(cb: fn() -> Int effects { ROW }) -> Int { 1 }",
        "fn f() -> Option[fn() -> Int effects { ROW }] { None }",
        "trait T { fn run(self: Self) -> Int effects { ROW } }",
        "trait T { fn run(self: Self, cb: fn() -> Int effects { ROW }) -> Int }",
        "trait T { fn run(self: Self, cb: fn() -> Int effects { ROW }) -> Int { 1 } }",
        "trait T { fn run(self: Self) -> Option[fn() -> Int effects { ROW }] }",
        "struct S {}\nimpl S { fn run(self: S, cb: fn() -> Int effects { ROW }) -> Int { 1 } }",
        "struct S {}\nimpl S { fn run(self: S) -> Int effects { ROW } { 1 } }",
        "type F = fn() -> Int effects { ROW }",
        "type F = Array[fn(fn() -> Int effects { ROW }) -> Int]",
        "struct S { cb: fn() -> Int effects { ROW } }",
        "enum E { On(fn() -> Int effects { ROW }), Off }",
        "fn f() { let g = fn(cb: fn() -> Int effects { ROW }) { 1 } }",
    ];
    for declaration in declarations {
        let source = |import: &str, row: &str| {
            format!(
                "import {import}\n{}\nfn main() {{}}\n",
                declaration.replace("ROW", row)
            )
        };
        for (import, row, code, message) in [
            // A struct, and a name that nothing declares.
            ("a.{Foo}", "Foo", "SHK-E001", "unknown effect 'Foo'"),
            ("a.{Ask}", "Ask, Nope", "SHK-E001", "unknown effect 'Nope'"),
            // One effect under two names.
            (
                "a\nimport a.{Ask}",
                "Ask, a.Ask",
                "SHK-E001",
                "duplicate effect",
            ),
            ("a", "a.Ask, a.Ask", "SHK-E001", "duplicate effect"),
        ] {
            let source = source(import, row);
            host.fails(&source, code, "");
            let (_, _, stderr) = host.shiki(true, &["check", "main.shiki"]);
            assert!(stderr.contains(message), "{stderr}\n{source}");
        }
        for (import, row) in [
            ("a.{Ask}", "Ask"),
            ("a\nimport a.{Ask}", "a.Ask"),
            ("a", "a.Ask, Console"),
        ] {
            host.write("main.shiki", &source(import, row));
            for stage2 in [false, true] {
                let (ok, _, stderr) = host.shiki(stage2, &["check", "main.shiki"]);
                assert!(ok, "stage2={stage2}: {stderr}\n{}", source(import, row));
            }
        }
    }
}

#[test]
fn package_internal_names_stop_at_the_package() {
    let host = Host::new();
    let write = |name: &str, code: &str| {
        let path = host.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, code).unwrap();
    };
    write(
        "lib/shiki.toml",
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
    );
    write(
        "app/shiki.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nlib = { path = \"../lib\" }\n",
    );
    let inner = "pub(pkg) effect Ask(x: Int) -> Int
pub(pkg) struct Cell { pub n: Int }
pub(pkg) fn one() -> Int { 1 }
pub(pkg) const LIMIT: Int = 5
pub struct Open { pub n: Int }
impl Open {
  pub(pkg) fn hidden(n: Int) -> Open { Open { n } }
  pub fn new(n: Int) -> Open { Open { n } }
}
";
    // The same package may use every name.
    let user = "import inner
import inner.{Ask, Cell, one, LIMIT, Open}
pub fn total() -> Int { Cell { n: one() }.n + LIMIT + Open.hidden(1).n + inner.one() }
pub(pkg) fn asks(f: fn() -> Int effects { Ask }) -> Int { Ask.handle(f, fn(x: Int) { x }) }
";
    write("lib/src/inner.shiki", inner);
    write("lib/src/user.shiki", user);
    write(
        "lib/src/lib.shiki",
        &format!("import user\n{inner}pub fn total() -> Int {{ user.total() }}\n"),
    );
    write(
        "app/src/main.shiki",
        "import lib\nimport lib.{Open}\nfn main() effects { Console } { println(lib.total() + Open.new(2).n) }\n",
    );
    for stage2 in [false, true] {
        let (ok, stdout, stderr) = host.shiki(stage2, &["run", "app"]);
        assert!(ok, "stage2={stage2}: {stderr}");
        assert_eq!(stdout, "10\n", "stage2={stage2}");
    }
    for (import, body) in [
        ("lib.{Ask}", "pub fn f() -> Int effects { Ask } { 1 }"),
        ("lib", "pub fn f() -> Int effects { lib.Ask } { 1 }"),
        (
            "lib",
            "pub fn f(cb: fn() -> Int effects { lib.Ask }) -> Int { 1 }",
        ),
        ("lib.{Cell}", "pub fn f(c: Cell) -> Int { c.n }"),
        ("lib", "pub fn f(c: lib.Cell) -> Int { c.n }"),
        ("lib.{one}", "pub fn f() -> Int { one() }"),
        ("lib", "pub fn f() -> Int { lib.one() }"),
        ("lib.{Open}", "pub fn f() -> Int { Open.hidden(1).n }"),
        ("lib.{LIMIT}", "pub fn f() -> Int { LIMIT }"),
        ("lib", "pub fn f() -> Int { lib.LIMIT }"),
    ] {
        let source = format!("import {import}\n{body}\nfn main() {{}}\n");
        write("app/src/main.shiki", &source);
        for stage2 in [false, true] {
            let (ok, _, stderr) = host.shiki(stage2, &["check", "app"]);
            assert!(
                !ok && stderr.contains("SHK-N004") && !stderr.contains("__shiki"),
                "stage2={stage2}: {stderr}\n{source}"
            );
        }
    }
}

#[test]
fn a_reexport_does_not_open_a_package() {
    let host = Host::new();
    let write = |name: &str, code: &str| {
        let path = host.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, code).unwrap();
    };
    // `mid` calls the package `lib` by another name.
    for (name, dependencies) in [
        ("lib", ""),
        ("mid", "other = { path = \"../lib\" }\n"),
        (
            "app",
            "lib = { path = \"../lib\" }\nmid = { path = \"../mid\" }\n",
        ),
    ] {
        write(
            &format!("{name}/shiki.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n[dependencies]\n{dependencies}"
            ),
        );
    }
    write(
        "lib/src/inner.shiki",
        "pub struct Open { pub n: Int }
impl Open {
  pub(pkg) fn hidden(n: Int) -> Open { Open { n } }
  pub(pkg) fn secret(self: Open) -> Int { self.n }
  pub fn new(n: Int) -> Open { Open.hidden(n) }
}
pub enum Side { Left }
impl Side { pub(pkg) fn make() -> Side { Side.Left } }
pub(pkg) fn one() -> Int { 1 }
pub(pkg) const LIMIT: Int = 5
pub(pkg) effect Ask(x: Int) -> Int
",
    );
    write(
        "lib/src/lib.shiki",
        "import inner
pub import inner.{Open, Side}
pub fn total() -> Int {
  let _ = Side.make()
  Open.hidden(1).secret() + inner.Open.hidden(2).n + inner.one() + inner.LIMIT
}
",
    );
    write(
        "mid/src/lib.shiki",
        "import other\npub import other.{Open}\npub fn total() -> Int { other.total() }\n",
    );
    write(
        "app/src/main.shiki",
        "import lib
import lib.{Open}
import mid
fn main() effects { Console } { println(lib.total() + mid.total() + Open.new(2).n) }
",
    );
    for args in [
        &["check", "app"][..],
        &["run", "app"],
        &["run", "app", "--target", "wasm"],
    ] {
        for stage2 in [false, true] {
            let (ok, stdout, stderr) = host.shiki(stage2, args);
            assert!(ok, "stage2={stage2} {args:?}: {stderr}");
            if args[0] == "run" {
                assert_eq!(stdout, "20\n", "stage2={stage2} {args:?}");
            }
        }
    }
    // Without a contract there is nothing to prove, and `prove` fails, but it
    // must have checked every module.
    for package in ["app", "lib"] {
        for stage2 in [false, true] {
            let (_, stdout, stderr) = host.shiki(stage2, &["prove", package]);
            assert!(
                stdout.contains("inner::one: typed") && stderr.is_empty(),
                "stage2={stage2} {package}: {stdout}{stderr}"
            );
        }
    }
    for (import, body) in [
        ("lib.{Open}", "let x = Open.hidden(1)"),
        ("lib", "let x = lib.Open.hidden(1)"),
        ("mid.{Open}", "let x = Open.hidden(1)"),
        ("mid", "let x = mid.Open.hidden(1)"),
        ("lib.{Side}", "let x = Side.make()"),
        ("lib.{Open}", "let x = Open.new(1).secret()"),
        ("mid", "let x = mid.Open.new(1).secret()"),
        ("lib.inner", "let x = inner.one()"),
        ("lib.inner", "let x = inner.LIMIT"),
        ("lib.inner.{LIMIT}", "let x = LIMIT"),
        (
            "lib.inner",
            "let f = fn() -> Int effects { inner.Ask } { 1 }",
        ),
        (
            "lib.inner.{Ask}",
            "let f = fn() -> Int effects { Ask } { 1 }",
        ),
    ] {
        let source = format!("import {import}\nfn main() {{ {body} }}\n");
        write("app/src/main.shiki", &source);
        for stage2 in [false, true] {
            let (ok, _, stderr) = host.shiki(stage2, &["check", "app"]);
            assert!(
                !ok && stderr.contains("SHK-N004") && !stderr.contains("__shiki"),
                "stage2={stage2}: {stderr}\n{source}"
            );
        }
    }
}

#[test]
fn formatting_accepts_an_imported_effect() {
    let host = Host::new();
    host.write("a.shiki", EFFECTS);
    let expected = "import a.{Ask}
fn f(cb: fn() -> Int effects { Ask }) -> Int effects { Ask, Console } {
  1 + 2
}
";
    let flat = expected.replace("  1 + 2", "1+2").replace(" -> ", "->");
    for stage2 in [false, true] {
        for input in [flat.as_str(), expected] {
            host.write("main.shiki", input);
            let (ok, stdout, stderr) = host.shiki(stage2, &["fmt", "--stdout", "main.shiki"]);
            assert!(ok, "stage2={stage2}: {stderr}");
            assert_eq!(stdout, expected, "stage2={stage2}");
        }
        // Errors keep the place that the user wrote.
        host.write(
            "main.shiki",
            "import a.{Ask}\nfn f() effects { Ask } { let }\n",
        );
        let (ok, stdout, stderr) = host.shiki(stage2, &["fmt", "--stdout", "main.shiki"]);
        assert!(!ok && stdout.is_empty(), "{stdout}");
        assert!(
            stderr.contains("main.shiki:2:30"),
            "stage2={stage2}: {stderr}"
        );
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
fn main() effects { Console } {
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
}
"#;

#[test]
fn ignored_parameters_can_repeat() {
    let host = Host::new();
    host.direct(IGNORED, "7\n7\nc\n7\n11\n13\n7\n9\n9\n24\n8\n");
    // The JS backend hands every async function over to the host. The trait
    // object is there because its thunk is a job without a source function.
    host.direct_on(
        &["native", "wasm"],
        "trait T { fn f(self: Self, _: Int, _: Int) -> Int }
struct A { x: Int }
impl T for A { fn f(self: A, _: Int, _: Int) -> Int { self.x } }
fn dynamic(t: dyn T) -> Int { t.f(1, 2) }
async fn wait(_: Int, _: String, x: Int) -> Int effects { Async, Clock } {
  await Task.sleep(1)
  x + 1
}
async fn main() effects { Async, Clock, Console } {
  println(dynamic(A { x: 8 }))
  println(await wait(1, \"a\", 4))
}
",
        "8\n5\n",
    );
    // Generators may take another route.
    host.prints(
        "generator fn count(_: Int, _: Int, n: Int) -> Iterator[Int] {
  for i in 0..<n { yield i }
}
fn main() effects { Console } {
  for i in count(1, 2, 2) { println(i) }
}
",
        "0\n1\n",
    );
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
fn use_ignores_repeated_parameters() {
    let host = Host::new();
    host.direct(
        "fn apply(f: fn(Int, Int) -> Int) -> Int { f(3, 4) }
fn apply3(f: fn(Int, Int, Int) -> Int) -> Int { f(3, 4, 5) }
fn typed() -> Int {
  use _: Int, _: Int <- apply()
  5
}
fn plain() -> Int {
  use _, _ <- apply()
  6
}
fn some() -> Int {
  use _, x: Int, _ <- apply3()
  x
}
fn all() -> Int {
  use a, b <- apply()
  use _, _ <- apply()
  a * 10 + b
}
fn main() effects { Console } {
  println(typed())
  println(plain())
  println(some())
  println(all())
}
",
        "5\n6\n4\n34\n",
    );
    host.fails(
        "fn apply(f: fn(Int, Int) -> Int) -> Int { f(3, 4) }
fn f() -> Int {
  use _: Int, _: Int <- apply()
  _
}
fn main() {}
",
        "SHK-N001",
        "unknown name '_'",
    );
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

/// The host checks a refused package again, and its frozen checker has no
/// hint. Both messages must reach the user as Stage 2 wrote them (#1107).
#[test]
fn a_misplaced_await_or_variant_names_the_correct_form() {
    let host = Host::new();
    let check = |source: &str| {
        host.write("main.shiki", source);
        host.shiki(true, &["check", "main.shiki"])
    };
    let body = |expression: &str| {
        format!(
            "struct W {{ n: Int }}\n\
             impl W {{ async fn go(self: Self) -> Result[Int, String] effects {{ Async }} {{ Ok(self.n) }} }}\n\
             fn make(n: Int) -> Result[W, String] {{ Ok(W {{ n }}) }}\n\
             async fn later() -> Result[Int, String] effects {{ Async }} {{ Ok(1) }}\n\
             async fn main() -> Result[Unit, String] effects {{ Async }} {{\n  let _n = {expression}\n  Ok(())\n}}\n"
        )
    };
    for (wrong, hint, right) in [
        (
            "await make(1)?.go()",
            "`await` binds before `?`, so it takes `make(1)`, which is not async; write `await (make(1)?).go()`",
            "await (make(1)?).go()",
        ),
        (
            "await (later()?)",
            "write `(await later())?`",
            "(await later())?",
        ),
        (
            "await make(1)?",
            "write `make(1)?` without `await`",
            "make(1)?",
        ),
        // The postfix form (ADR 0469) gets postfix advice.
        (
            "later()?.await",
            "`?` takes the call first; write `later().await?`",
            "later().await?",
        ),
        (
            "make(1).await?.go().await?",
            "`make(1)` is not async; write `make(1)?` without `.await`",
            "make(1)?.go().await?",
        ),
    ] {
        let (passed, _, stderr) = check(&body(wrong));
        assert!(!passed && stderr.contains("main.shiki:6:"), "{stderr}");
        assert!(
            stderr.contains("error[SHK-E002]: expected a direct async call; ")
                && stderr.contains(hint),
            "{wrong}: {stderr}"
        );
        let (passed, _, stderr) = check(&body(right));
        assert!(passed, "{right}: {stderr}");
    }

    host.write(
        "worker.shiki",
        "pub enum Step { Done(Int), Failed(Int) }\npub struct FailedJob { id: Int }\n",
    );
    host.write("api.shiki", "pub import worker.{Step, FailedJob}\n");
    let source = |variant: &str| {
        format!(
            "import api\nfn id(s: api.Step) -> Int {{ match s {{ {variant}(n) => n, _ => 0 }} }}\n\
             fn main() {{ let _n = id({variant}(1)) }}\n"
        )
    };
    let (passed, _, stderr) = check(&source("api.Failed"));
    assert!(
        !passed
            && stderr.contains(
                "error[SHK-N001]: unknown value 'api.Failed'; did you mean 'api.Step.Failed'?"
            ),
        "{stderr}"
    );
    let (passed, _, stderr) = check(&source("api.Step.Failed"));
    assert!(passed, "{stderr}");
}

/// The suggested enum is the only one that fits, and never an internal name
/// such as `A@Failed` (#1107). Stage 2 hands an unknown name without a
/// suggestion over to the seed, which must not add one either.
#[test]
fn a_shared_variant_suggests_an_enum_only_if_it_is_the_only_one() {
    let two = "pub enum A { Failed(Int) }\npub enum B { Failed(Int) }\n";
    let hint = "; did you mean 'api.Step.Failed'?";
    let internal = "enum Internal { Failed(Int) }\n";
    let step = format!("pub enum Step {{ Done(Int), Failed(Int) }}\n{internal}");
    // The modules, the unknown name and the suggestion of Stage 2.
    type Case<'a> = (&'a [(&'a str, &'a str)], &'a str, &'a str);
    let cases: [Case; 4] = [
        (
            &[("worker", &step), ("api", "pub import worker.{Step}\n")],
            "api.Failed",
            hint,
        ),
        (&[("api", two)], "api.Failed", ""),
        (
            &[
                ("w1", "pub enum Alpha { Failed(Int) }\n"),
                ("w2", "pub enum Beta { Failed(Int) }\n"),
                ("api", "pub import w1.{Alpha}\npub import w2.{Beta}\n"),
            ],
            "api.Failed",
            "",
        ),
        // A misspelled variant is close to the internal name as well.
        (
            &[("api", &two.replace("Failed", "Connected"))],
            "api.Connectedd",
            "",
        ),
    ];
    for (modules, wrong, hint) in cases {
        let host = Host::new();
        for (name, source) in modules {
            host.write(&format!("{name}.shiki"), source);
        }
        let main = |value: &str| {
            host.write(
                "main.shiki",
                &format!("import api\nfn main() {{ let _n = {value}(1) }}\n"),
            );
        };
        main(wrong);
        for stage2 in [true, false] {
            let (passed, _, stderr) = host.shiki(stage2, &["check", "main.shiki"]);
            let hint = if stage2 { hint } else { "" };
            let line = format!("error[SHK-N001]: unknown value '{wrong}'{hint}");
            assert!(!passed, "{stderr}");
            assert!(
                stderr.lines().any(|l| l.ends_with(&line)),
                "stage2={stage2} {wrong}: {stderr}"
            );
        }
        if !hint.is_empty() {
            main("api.Step.Failed");
            let (passed, _, stderr) = host.shiki(true, &["check", "main.shiki"]);
            assert!(passed, "{stderr}");
        }
    }
}
