//! Effect parameters of traits (ADR 0470, #1105):
//! - `trait Handler[effect e]`, `impl Handler[Database]` and `dyn Handler[Database]`
//! - the effects of a dynamic call and of a call through `H: Handler[e]`
//! - an implementation with fewer effects, and `SHK-E001` for one with more
//! - `fmt`, `lint`, `doc` and the language server
//!
//! Without a Stage 2 only the Stage 0 guidance is tested. The others need
//! `SHIKI_TEST_STAGE2` or an embedded Stage 2 (`SHIKI_STAGE2_DIR`).
#![cfg(not(target_family = "wasm"))]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const TRACE: &str = "trace.jsonl";

fn stage2_bin() -> Option<Option<PathBuf>> {
    if cfg!(shiki_embedded_stage2) {
        Some(None)
    } else {
        std::env::var_os("SHIKI_TEST_STAGE2")
            .or_else(|| std::env::var_os("SHIKI_STAGE2_BIN"))
            .map(|s| Some(fs::canonicalize(s).expect("Stage 2 binary path")))
    }
}

fn shiki(dir: &Path, stage2: Option<&Path>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    cmd.current_dir(dir)
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env("SHIKI_PIPELINE_TRACE", dir.join(TRACE));
    for name in [
        "SHIKI_NO_CACHE",
        "SHIKI_FRONTEND",
        "SHIKI_PIPELINE",
        "SHIKI_STAGE2_BIN",
        "SHIKI_TEST_EMITTER",
        "SHIKI_STAGE2_HANDOFF",
        "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
    ] {
        cmd.env_remove(name);
    }
    if let Some(bin) = stage2 {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    cmd
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

const NOT_JS: [&[&str]; 3] = [
    &["run"],
    &["run", "--target", "native", "--pipeline", "core"],
    &["run", "--target", "wasm-gc"],
];

struct Case {
    dir: tempfile::TempDir,
    stage: Option<PathBuf>,
}

impl Case {
    fn new() -> Option<Self> {
        let Some(stage) = stage2_bin() else {
            eprintln!("skipping (no Stage 2 binary)");
            return None;
        };
        let dir = tempfile::tempdir().unwrap();
        Some(Self { dir, stage })
    }

    fn run(&self, args: &[&str]) -> Output {
        shiki(self.dir.path(), self.stage.as_deref())
            .args(args)
            .output()
            .unwrap()
    }

    fn write(&self, file: &str, source: &str) {
        let path = self.dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }

    /// Every target prints `expected` from Core. Nothing goes to Stage 0.
    fn prints(&self, name: &str, source: &str, expected: &str) {
        self.write("main.shiki", source);
        self.prints_file(name, "main.shiki", expected);
    }

    fn prints_file(&self, name: &str, file: &str, expected: &str) {
        let mut targets = NOT_JS.to_vec();
        if Command::new("node").arg("--version").output().is_ok() {
            targets.push(&["run", "--target", "js"]);
        } else {
            eprintln!("{name}: skipping JS Core (no node)");
        }
        self.prints_on(name, file, expected, &targets);
    }

    fn prints_on(&self, name: &str, file: &str, expected: &str, targets: &[&[&str]]) {
        for args in targets {
            let mut args = args.to_vec();
            args.push(file);
            let trace = self.dir.path().join(TRACE);
            let _ = fs::remove_file(&trace);
            let out = self.run(&args);
            assert!(
                out.status.success(),
                "{name} {args:?}: {}",
                text(&out.stderr)
            );
            assert_eq!(text(&out.stdout), expected, "{name} {args:?}");
            let routes = fs::read_to_string(&trace).unwrap();
            assert!(!routes.is_empty(), "{name} {args:?}: no route");
            for line in routes.lines() {
                let route: serde_json::Value = serde_json::from_str(line).unwrap();
                assert_eq!(route["actualRoute"], "core", "{name} {args:?}: {line}");
                assert!(route["reason"].is_null(), "{name} {args:?}: {line}");
                assert_ne!(route["frontend"], "stage0", "{name} {args:?}: {line}");
            }
        }
    }

    /// Checking and running both fail with each part of `expected`.
    fn rejects(&self, name: &str, source: &str, expected: &[&str]) {
        self.write("main.shiki", source);
        for command in ["check", "run"] {
            let out = self.run(&[command, "main.shiki"]);
            let stderr = text(&out.stderr);
            assert!(
                !out.status.success() && out.stdout.is_empty(),
                "{name} {command}: accepted, printed {}",
                text(&out.stdout)
            );
            for part in expected {
                assert!(
                    stderr.contains(part),
                    "{name} {command}: no {part:?} in {stderr}"
                );
            }
        }
    }
}

/// `query` stands for a database: no target needs a policy for it.
const ROUTES: &str = r#"effect Ask(sql: String) -> String

fn mock(sql: String) -> String effects { Database } { "db(" + sql + ")" }
fn db(sql: String) -> String effects { Database } { mock(sql) }
fn ticks() -> Int effects { Clock } { 7 }
struct Context { path: String }
struct Response { status: Int, body: String }

trait Handler[effect e] {
  async fn handle(self: Self, ctx: Context) -> Result[Response, String] effects { Async | e }
}

trait Label[effect e] {
  fn label(self: Self) -> String effects { e }
}

struct DbApp { table: String, query: fn(String) -> String effects { Database } }
impl Handler[Database] for DbApp {
  async fn handle(self: Self, ctx: Context) -> Result[Response, String] effects { Async, Database } {
    Ok(Response { status: 200, body: (self.query)(self.table + ctx.path) })
  }
}
impl Label[{ Ask }] for DbApp {
  fn label(self: Self) -> String effects { Ask } { Ask("label") }
}

struct Pure {}
impl Handler for Pure {
  async fn handle(self: Self, ctx: Context) -> Result[Response, String] effects { Async } {
    Ok(Response { status: 204, body: "pure " + ctx.path })
  }
}
impl Label[{}] for Pure {
  fn label(self: Self) -> String { "pure" }
}

struct Clocked {}
impl Handler[Database, Clock] for Clocked {
  async fn handle(self: Self, ctx: Context) -> Result[Response, String] effects { Async, Database, Clock } {
    Ok(Response { status: ticks(), body: db("clock" + ctx.path) })
  }
}

struct Middleware { next: dyn Handler[Database] }
impl Handler[Database] for Middleware {
  async fn handle(self: Self, ctx: Context) -> Result[Response, String] effects { Async, Database } {
    let user = db("user")
    let r = await self.next.handle(ctx)?
    Ok(Response { status: r.status, body: user + ">" + r.body })
  }
}

async fn serve(routes: Array[dyn Handler[Database]], ctx: Context) -> Unit effects { Async, Database, Console } {
  for r in routes {
    match await r.handle(ctx) {
      Ok(x) => println(x.status.to_string() + " " + x.body),
      Err(m) => println("error " + m),
    }
  }
}

fn labels(items: Array[dyn Label[Ask]]) -> Unit effects { Ask, Console } {
  for i in items { println(i.label()) }
}

async fn dispatch[effect e, H: Handler[e]](h: H, ctx: Context) -> Int effects { Async | e } {
  match await h.handle(ctx) { Ok(r) => r.status, Err(_) => 500 }
}

async fn fixed[H: Handler[Database]](h: H, ctx: Context) -> Int effects { Async, Database } {
  match await h.handle(ctx) { Ok(r) => r.status, Err(_) => 500 }
}

async fn main() -> Unit effects { Async, Database, Clock, Console } {
  let ctx = Context { path: "/a" }
  let routes: Array[dyn Handler[Database]] = [DbApp { table: "t", query: mock }, Pure {}, Middleware { next: DbApp { table: "m", query: mock } }]
  await serve(routes, ctx)
  Ask.handle(fn() effects { Ask, Console } { labels([DbApp { table: "t", query: mock }, Pure {}]) }, fn(q: String) { "ask " + q })
  println((await dispatch(DbApp { table: "t", query: mock }, ctx)).to_string())
  println((await dispatch(Pure {}, ctx)).to_string())
  println((await dispatch(Clocked {}, ctx)).to_string())
  println((await dispatch(routes[1], ctx)).to_string())
  println((await fixed(Pure {}, ctx)).to_string())
  println((await fixed(routes[0], ctx)).to_string())
  let both: dyn Handler[Database, Clock] = routes[0]
  match await both.handle(ctx) { Ok(r) => println(r.body), Err(m) => println(m) }
}
"#;

const ANSWERS: &str = "200 db(t/a)\n204 pure /a\n200 db(user)>db(m/a)\nask label\npure\n200\n204\n7\n204\n204\n200\ndb(t/a)\n";

/// The interpreter and Native track `Database`; the Wasm and JS Core have no
/// effect of that name, so they run the same program with `Clock`.
#[test]
fn one_array_holds_handlers_with_different_effects() {
    let Some(case) = Case::new() else { return };
    case.write("main.shiki", ROUTES);
    case.prints_on("database", "main.shiki", ANSWERS, &NOT_JS[..2]);
    let everywhere = ROUTES
        .replace("Clock", "State")
        .replace("Database", "Clock");
    case.prints("clock", &everywhere, ANSWERS);
    // The second run reads the cached tables of the first.
    case.prints("cached", &everywhere, ANSWERS);
}

const BASE: &str = r#"effect Ask(q: String) -> String
effect Tell(q: String) -> Unit
struct Context { path: String }
trait Handler[effect e] { async fn handle(self: Self, ctx: Context) -> String effects { Async | e } }
trait Run[effect e] { fn run(self: Self) -> String effects { e } }
struct A {}
impl Handler[Clock] for A { async fn handle(self: Self, ctx: Context) -> String effects { Async, Clock } { ctx.path } }
impl Run[Ask] for A { fn run(self: Self) -> String effects { Ask } { Ask("a") } }
struct P {}
impl Handler for P { async fn handle(self: Self, ctx: Context) -> String effects { Async } { ctx.path } }
impl Run[{}] for P { fn run(self: Self) -> String { "p" } }
"#;

#[test]
fn synchronous_methods_and_middleware() {
    let Some(case) = Case::new() else { return };
    for (name, source, expected) in [
        (
            "mw",
            r#"trait M[effect e] { fn m(self: Self, h: dyn Run[e]) -> String effects { e } }
struct Up {}
impl M[Ask] for Up { fn m(self: Self, h: dyn Run[Ask]) -> String effects { Ask } { Ask("m") + h.run() } }
fn main() effects { Console } { let m: dyn M[Ask] = Up {}
 println(Ask.handle(fn() effects { Ask } { m.m(A {}) + m.m(P {}) }, fn(q: String) { "<" + q + ">" })) }
"#,
            "<m><a><m>p\n",
        ),
        (
            "service",
            r#"trait Service[Req, Res, effect e] { fn call(self: Self, r: Req) -> Res effects { e } }
impl Service[Int, String, Ask, Tell] for A { fn call(self: Self, r: Int) -> String effects { Ask, Tell } { Tell("t")
 Ask(r.to_string()) } }
impl Service[Int, String] for P { fn call(self: Self, r: Int) -> String { r.to_string() } }
fn use_it[effect e, S: Service[Int, String, e]](s: S) -> String effects { e } { s.call(3) }
fn all(xs: Array[dyn Service[Int, String, { Tell, Ask }]]) -> String effects { Ask, Tell } {
 let mut s = ""
 for x in xs { s += x.call(1) }
 s + use_it(xs[0]) + use_it(P {}) }
fn main() effects { Console } {
 println(Tell.handle(fn() effects { Tell } { Ask.handle(fn() effects { Ask, Tell } { all([A {}, P {}]) }, fn(q: String) { "<" + q + ">" }) }, fn(q: String) { () })) }
"#,
            "<1>1<3>3\n",
        ),
        (
            "default",
            r#"trait Greet[effect e] {
 fn name(self: Self) -> String effects { e }
 fn hi(self: Self) -> String effects { e } { "hi " + self.name() }
 fn twice(self: Self) -> String effects { Console | e } { println(self.hi())
 self.hi() + self.name() }
}
impl Greet[Ask] for A { fn name(self: Self) -> String effects { Ask } { Ask("n") } }
impl Greet for P { fn name(self: Self) -> String { "p" } }
fn main() effects { Console } {
 println(P {}.twice())
 let g: Array[dyn Greet[Ask]] = [A {}, P {}]
 println(Ask.handle(fn() effects { Ask, Console } { g[0].twice() + g[1].twice() + A {}.hi() }, fn(q: String) { "<" + q + ">" })) }
"#,
            "hi p\nhi pp\nhi <n>\nhi p\nhi <n><n>hi pphi <n>\n",
        ),
        (
            "super",
            r#"trait Named { fn nm(self: Self) -> String }
trait Full[effect e]: Run[e] + Named { fn full(self: Self) -> String effects { e } { self.nm() + self.run() } }
impl Named for A { fn nm(self: Self) -> String { "A" } }
impl Named for P { fn nm(self: Self) -> String { "P" } }
impl Full[Ask] for A {}
impl Full[Ask, Tell] for P {}
fn both[effect e, F: Full[e]](f: F) -> String effects { e } { f.full() + f.run() }
fn main() effects { Console } {
 let xs: Array[dyn Full[Ask, Tell]] = [A {}, P {}]
 let r: dyn Run[Ask, Tell] = xs[0]
 println(Tell.handle(fn() effects { Tell } { Ask.handle(fn() effects { Ask, Tell } { xs[0].full() + xs[1].full() + r.run() + both(A {}) + both(xs[1]) }, fn(q: String) { "<" + q + ">" }) }, fn(q: String) { () })) }
"#,
            "A<a>Pp<a>A<a><a>Ppp\n",
        ),
        (
            "generic",
            r#"struct Wrap[T] { v: T }
impl[T: Display] Run for Wrap[T] { fn run(self: Self) -> String { self.v.to_string() } }
struct Route[H] { path: String, h: H }
fn dispatch[effect e, H: Run[e]](rs: Array[Route[H]]) -> String effects { e } { let mut s = ""
 for r in rs { s += r.path + r.h.run() }
 s }
fn cb[effect e](f: fn(Int) -> Int effects { e }) -> Int effects { e } { f(1) }
fn main() effects { Console } {
 let rs: Array[Route[dyn Run[Ask]]] = [Route { path: "/a", h: A {} }, Route { path: "/w", h: Wrap { v: 3 } }]
 println(Ask.handle(fn() effects { Ask } { dispatch(rs) + cb(fn(n: Int) effects { Ask } { Ask("z").len() + n }).to_string() }, fn(q: String) { "<" + q + ">" }))
 println(cb(fn(n: Int) { n + 1 })) }
"#,
            "/a<a>/w34\n2\n",
        ),
        (
            "group",
            r#"effect Store[T] { fn get() -> T }
effect group Io = { Ask, Tell }
struct S {}
impl Run[Store[Int], Ask] for S { fn run(self: Self) -> String effects { Store[Int], Ask } { Store[Int].get().to_string() + Ask("s") } }
impl Run[Io] for (Int, Int) { fn run(self: Self) -> String effects { Io } { Ask("g") } }
fn go(x: dyn Run[{ Store[Int], Io }]) -> String effects { Store[Int], Ask, Tell } { x.run() }
fn main() effects { Console } {
 println(Tell.handle(fn() effects { Tell } { Ask.handle(fn() effects { Ask, Tell } { Store[Int].handle(fn() effects { Store[Int], Ask, Tell } { go(S {}) + go((1, 2)) }, { get: fn() { 4 } }) }, fn(q: String) { "<" + q + ">" }) }, fn(q: String) { () })) }
"#,
            "4<s><g>\n",
        ),
        (
            "two_bounds",
            r#"fn d[effect e, X: Run[e], Y: Run[e]](x: X, y: Y) -> String effects { e } { x.run() + y.run() }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { d(A {}, P {}) + d(P {}, A {}) + d(P {}, P {}) }, fn(q: String) { "<" + q + ">" })) }
"#,
            "<a>pp<a>pp\n",
        ),
        (
            "two_effects",
            r#"struct T {}
impl Run[Tell] for T { fn run(self: Self) -> String effects { Tell } { Tell("x")
 "t" } }
fn d[effect e, X: Run[e], Y: Run[e]](x: X, y: Y) -> String effects { e } { x.run() + y.run() }
fn main() effects { Console } { println(Tell.handle(fn() effects { Tell } { Ask.handle(fn() effects { Ask, Tell } { d(A {}, T {}) }, fn(q: String) { q }) }, fn(q: String) { () })) }
"#,
            "at\n",
        ),
        (
            "two_callbacks",
            r#"fn d[effect e](f: fn() -> String effects { e }, g: fn() -> String effects { e }) -> String effects { e } { f() + g() }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { d(fn() effects { Ask } { Ask("f") }, fn() { "g" }) + d(fn() { "g" }, fn() effects { Ask } { Ask("f") }) }, fn(q: String) { "<" + q + ">" })) }
"#,
            "<f>gg<f>\n",
        ),
        (
            "bound_and_callback",
            r#"fn d[effect e, X: Run[e]](x: X, f: fn() -> String effects { e }) -> String effects { e } { x.run() + f() }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { d(A {}, fn() { "g" }) + d(P {}, fn() effects { Ask } { Ask("f") }) }, fn(q: String) { "<" + q + ">" })) }
"#,
            "<a>gp<f>\n",
        ),
        (
            "forward",
            r#"struct Log[H] { h: H }
impl[H: Run[Ask]] Run[Ask] for Log[H] { fn run(self: Self) -> String effects { Ask } { "[" + self.h.run() + "]" } }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { { let x: dyn Run[Ask] = Log { h: Log { h: P {} } }
 x.run() + Log { h: A {} }.run() } }, fn(q: String) { "<" + q + ">" })) }
"#,
            "[[p]][<a>]\n",
        ),
        (
            "blanket",
            r#"trait Loud { fn loud(self: Self) -> String effects { Ask } }
impl[T: Run[Ask]] Loud for T { fn loud(self: Self) -> String effects { Ask } { self.run() + "!" } }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { A {}.loud() + P {}.loud() }, fn(q: String) { "<" + q + ">" })) }
"#,
            "<a>!p!\n",
        ),
        (
            "explicit2",
            r#"fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { Run.run(A {}) }, fn(q: String) { "<" + q + ">" })) }
"#,
            "<a>\n",
        ),
        (
            "method_bound",
            r#"trait Vis[effect e] { fn vis[X: Run[e]](self: Self, x: X) -> String effects { e } }
struct V {}
impl Vis[Ask] for V { fn vis[X: Run[Ask]](self: Self, x: X) -> String effects { Ask } { x.run() } }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { V {}.vis(A {}) + V {}.vis(P {}) }, fn(q: String) { "<" + q + ">" })) }
"#,
            "<a>p\n",
        ),
        (
            "methodgen",
            r#"struct App { rs: Array[dyn Run[Ask]] }
impl App { fn add(self: Self, r: dyn Run[Ask]) -> App { App { rs: self.rs.push(r) } }
 fn all[effect e](self: Self, f: fn(String) -> String effects { e }) -> String effects { Ask | e } { let mut s = ""
 for r in self.rs { s += f(r.run()) }
 s } }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { App { rs: [] }.add(A {}).add(P {}).all(fn(s: String) effects { Console } { println(s)
 s + "," }) }, fn(q: String) { "<" + q + ">" })) }
"#,
            "<a>\np\n<a>,p,\n",
        ),
        (
            "nested_generic",
            r#"fn a[effect e, X: Run[e]](x: X) -> String effects { e } { b(x) }
fn b[effect e, X: Run[e]](x: X) -> String effects { e } { x.run() }
fn c[X: Run[Ask]](x: X) -> String effects { Ask } { b(x) }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { a(A {}) + a(P {}) + c(P {}) + c(A {}) }, fn(q: String) { "<" + q + ">" })) }
"#,
            "<a>pp<a>\n",
        ),
        (
            "assoc",
            r#"trait It[effect e] { type Out
 fn nx(self: Self) -> Self.Out effects { e } }
impl It[Ask] for A { type Out = String
 fn nx(self: Self) -> String effects { Ask } { Ask("o") } }
fn g[effect e, I: It[e]](i: I) -> I.Out effects { e } { i.nx() }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { g(A {}) }, fn(q: String) { "<" + q + ">" })) }
"#,
            "<o>\n",
        ),
        (
            "x_args",
            r#"fn d[effect e, X: Run[e]](x: X) -> String effects { e } { x.run() }
fn e2[T: Display, X: Run[e], effect e](n: T, x: X) -> String effects { e } { n.to_string() + x.run() }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { d[A](A {}) + d[dyn Run[Ask]](P {}) + e2[Int, P](3, P {}) + e2[Int, dyn Run[Ask]](4, A {}) }, fn(q: String) { "<" + q + ">" })) }
"#,
            "<a>p3p4<a>\n",
        ),
        (
            "x_use",
            r#"fn d[effect e](f: fn(Int) -> String effects { e }) -> String effects { e } { f(1) }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { { use n <- d()
 println(n)
 Ask("u") } }, fn(q: String) { "<" + q + ">" })) }
"#,
            "1\n<u>\n",
        ),
        (
            "x_result2",
            r#"fn d[effect e, X: Run[e]](x: X) -> fn() -> String effects { e } {
  let f = fn() effects { e } { x.run() }
  f
}
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask, Console } { d(A {})() + d(P {})() }, fn(q: String) { "<" + q + ">" })) }
"#,
            "<a>p\n",
        ),
    ] {
        case.prints(name, &format!("{BASE}{source}"), expected);
    }
}

const WEB: &str = r#"module web

pub effect Db(sql: String) -> String
pub effect Audit(line: String)

/// The path of a request.
pub struct Context { pub path: String }

/// Answers a request with the effects `e`.
pub trait Handler[effect e] {
  /// The body for `ctx`.
  async fn handle(self: Self, ctx: Context) -> String effects { Async | e }
}

pub trait Page[T, effect e] {
  fn render(self: Self, value: T) -> String effects { e }

  fn twice(self: Self, value: T) -> String effects { e } {
    self.render(value) + self.render(value)
  }
}

pub trait Titled[effect e]: Page[Int, e] {
  fn title(self: Self) -> String effects { e }
}

pub struct Static { pub body: String }

impl Handler for Static {
  async fn handle(self: Self, ctx: Context) -> String effects { Async } {
    self.body + ctx.path
  }
}

pub struct Logged { pub next: dyn Handler[Clock] }

impl Handler[Clock] for Logged {
  async fn handle(self: Self, ctx: Context) -> String effects { Async, Clock } {
    "[" + await self.next.handle(ctx) + "]"
  }
}

/// Calls the first of `routes`.
pub async fn dispatch[effect e, H: Handler[e]](routes: Array[H], ctx: Context) -> String effects { Async | e } {
  await routes[0].handle(ctx)
}

pub fn show[effect e](page: dyn Page[Int, { Db, Audit }], extra: fn() -> String effects { e }) -> String effects { Db, Audit | e } {
  page.twice(1) + extra()
}
"#;

const APP: &str = r#"module main

import web
import web.{Audit, Context, Handler, Titled}

struct Home {}

impl web.Handler[{ Clock, Random }] for Home {
  async fn handle(self: Self, ctx: Context) -> String effects { Async, Clock } {
    "home" + ctx.path
  }
}

struct Tick {}

impl Handler[Clock] for Tick {
  async fn handle(self: Self, ctx: web.Context) -> String effects { Async, Clock } {
    "tick" + ctx.path
  }
}

struct Row { name: String }

impl web.Page[Int, web.Db, Audit] for Row {
  fn render(self: Self, value: Int) -> String effects { web.Db, Audit } {
    Audit(self.name)
    web.Db(self.name + value.to_string())
  }
}

impl Titled[Audit, web.Db] for Row {
  fn title(self: Self) -> String effects { web.Db } {
    web.Db("title")
  }
}

fn pages(row: dyn Titled[{ web.Db, Audit }]) -> String effects { web.Db, Audit, Console } {
  let page: dyn web.Page[Int, web.Db, Audit] = row
  web.show(page, fn() effects { Console } {
    println("extra")
    "!"
  }) + row.title() + web.show(Row { name: "s" }, fn() { "." })
}

async fn main() effects { Async, Clock, Console } {
  let ctx = Context { path: "/x" }
  let routes: Array[dyn Handler[Clock]] = [
    web.Logged { next: Tick {} },
    web.Static { body: "static" },
  ]
  for r in routes {
    println(await r.handle(ctx))
  }
  println(await web.dispatch(routes, ctx))
  println(await web.dispatch([web.Static { body: "only" }], ctx))
  println(Audit.handle(fn() effects { Audit, Console } {
    web.Db.handle(fn() effects { web.Db, Audit, Console } { pages(Row { name: "r" }) }, fn(sql: String) { "<" + sql + ">" })
  }, fn(line: String) { () }))
}
"#;

#[test]
fn another_module_declares_the_trait_and_the_effects() {
    let Some(case) = Case::new() else { return };
    case.write("web.shiki", WEB);
    case.prints(
        "imported",
        APP,
        "[tick/x]\nstatic/x\n[tick/x]\nonly/x\nextra\n<r1><r1>!<title><s1><s1>.\n",
    );
}

#[test]
fn tools_read_effect_parameters() {
    let Some(case) = Case::new() else { return };
    case.write("web.shiki", WEB);
    case.write("main.shiki", APP);
    case.write("routes.shiki", ROUTES);
    for args in [
        &["fmt", "--check", "web.shiki", "main.shiki"][..],
        &["check", "main.shiki"],
        &["lint", "main.shiki"],
        &[
            "build",
            "main.shiki",
            "--target",
            "wasm-gc",
            "-o",
            "main.wasm",
        ],
    ] {
        let out = case.run(args);
        assert!(out.status.success(), "{args:?}: {}", text(&out.stderr));
    }
    // The formatter restores the spacing, and formats its own output to itself.
    let loose = APP
        .replace("[{ Clock, Random }]", "[{Clock,Random}]")
        .replace(
            "dyn Titled[{ web.Db, Audit }]",
            "dyn Titled[ {web.Db,Audit} ]",
        );
    assert_ne!(loose, APP);
    case.write("main.shiki", &loose);
    assert!(!case.run(&["fmt", "--check", "main.shiki"]).status.success());
    assert!(case.run(&["fmt", "main.shiki"]).status.success());
    assert_eq!(
        fs::read_to_string(case.dir.path().join("main.shiki")).unwrap(),
        APP
    );
    let doc = case.run(&["doc", "web.shiki"]);
    let page = text(&doc.stdout);
    for part in [
        "pub trait Handler[effect e] {",
        "async fn handle(self: Self, ctx: Context) -> String effects { Async | e }",
        "pub trait Titled[effect e]: Page[Int, e] {",
        "pub async fn dispatch[effect e, H: Handler[e]]",
    ] {
        assert!(page.contains(part), "no {part:?} in {page}");
    }
}

#[test]
fn tests_run_with_effect_parameters() {
    let Some(case) = Case::new() else { return };
    case.write(
        "main.shiki",
        &format!(
            "{BASE}
@test
fn handles_both() {{
  let rs: Array[dyn Run[Ask]] = [A {{}}, P {{}}]
  assert Ask.handle(fn() effects {{ Ask }} {{ rs[0].run() + rs[1].run() }}, fn(q: String) {{ q + \"!\" }}) == \"a!p\"
}}
"
        ),
    );
    let out = case.run(&["test", "main.shiki"]);
    assert!(
        out.status.success(),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
}

const REJECTED: &[(&str, &str, &[&str])] = &[
    (
        "caller",
        r#"async fn go(h: dyn Handler[Clock], c: Context) -> String effects { Async, Console } { await h.handle(c) }
"#,
        &["SHK-E001", "requires the Clock effect"],
    ),
    (
        "callersync",
        r#"fn go(h: dyn Run[Ask]) -> String effects { Console } { h.run() }
"#,
        &["SHK-E001", "requires the Ask effect"],
    ),
    (
        "exceed",
        r#"struct F {}
impl Handler[Clock] for F { async fn handle(self: Self, ctx: Context) -> String effects { Async, FileSystem } { ctx.path } }
"#,
        &["SHK-E001", "performs effects { FileSystem }"],
    ),
    (
        "exceedsync",
        r#"struct F {}
impl Run for F { fn run(self: Self) -> String effects { Ask } { Ask("a") } }
"#,
        &["SHK-E001", "performs effects { Ask }"],
    ),
    (
        "narrow",
        r#"fn go() -> dyn Handler { A {} }
"#,
        &["SHK-T007", "A does not implement Handler[{}]"],
    ),
    (
        "narrowdyn",
        r#"fn go(h: dyn Handler[Clock]) -> dyn Handler { h }
"#,
        &["SHK-E001", "expected {}, found Clock"],
    ),
    (
        "boundmiss",
        r#"async fn d[H: Handler[Clock]](h: H, c: Context) -> String effects { Async } { await h.handle(c) }
"#,
        &["SHK-E001", "requires the Clock effect"],
    ),
    (
        "boundmiss2",
        r#"async fn d[effect e, H: Handler[e]](h: H, c: Context) -> String effects { Async } { await h.handle(c) }
"#,
        &["SHK-E001", "add effects { e }"],
    ),
    (
        "dispatchcaller",
        r#"async fn d[effect e, H: Handler[e]](h: H, c: Context) -> String effects { Async | e } { await h.handle(c) }
async fn go(c: Context) -> String effects { Async } { await d(A {}, c) }
"#,
        &["SHK-E001", "requires the Clock effect"],
    ),
    (
        "boundunsat",
        r#"async fn d[H: Handler[Console]](h: H, c: Context) -> String effects { Async, Console } { await h.handle(c) }
async fn go(c: Context) -> String effects { Async, Console } { await d(A {}, c) }
"#,
        &["SHK-T007", "A does not implement Handler[Console]"],
    ),
    (
        "unknown",
        r#"fn go(h: dyn Handler[Nope]) {}
"#,
        &["SHK-E001", "unknown effect 'Nope'"],
    ),
    (
        "notype",
        r#"fn go(h: dyn Handler[Int]) {}
"#,
        &["SHK-E001", "unknown effect 'Int'"],
    ),
    (
        "async",
        r#"fn go(h: dyn Handler[Async]) {}
"#,
        &["SHK-E001", "Async is no effect argument"],
    ),
    (
        "dup",
        r#"impl Handler[Console] for A { async fn handle(self: Self, ctx: Context) -> String effects { Async, Console } { ctx.path } }
"#,
        &["SHK-T007", "duplicate trait implementation"],
    ),
    (
        "implparam",
        r#"struct B {}
impl[effect e] Handler[e] for B { async fn handle(self: Self, ctx: Context) -> String effects { Async | e } { ctx.path } }
"#,
        &[
            "SHK-E001",
            "an effect parameter belongs to a trait or a function",
        ],
    ),
    (
        "structparam",
        r#"struct B[effect e] { n: Int }
"#,
        &[
            "SHK-E001",
            "an effect parameter belongs to a trait or a function",
        ],
    ),
    (
        "notlast",
        r#"trait T[effect e, X] { fn f(self: Self) -> X effects { e } }
"#,
        &["SHK-E001", "the effect parameter of a trait comes last"],
    ),
    (
        "upper",
        r#"trait T[effect E] { fn f(self: Self) -> Int effects { E } }
"#,
        &["SHK-E001", "starts with a lower case letter"],
    ),
    (
        "bound",
        r#"trait T[effect e: Clock] { fn f(self: Self) -> Int effects { e } }
"#,
        &["SHK-E001", "takes no bound"],
    ),
    (
        "method",
        r#"trait T { fn f[effect e](self: Self) -> Int effects { e } }
"#,
        &[
            "SHK-E001",
            "a trait method has no effect parameter of its own",
        ],
    ),
    (
        "opendyn",
        r#"async fn d[effect e](h: dyn Handler[e], c: Context) -> String effects { Async | e } { await h.handle(c) }
"#,
        &["SHK-T007", "dyn Handler[e] needs closed type arguments"],
    ),
    (
        "undetermined",
        r#"fn d[effect e]() -> Int effects { e } { 1 }
fn go() -> Int { d() }
"#,
        &["SHK-T003", "do not tell its effects"],
    ),
    (
        "order",
        r#"trait T[effect e] { fn f(self: Self) -> Int effects { e, Clock } }
"#,
        &["SHK-E001", "the effect parameter 'e' comes last"],
    ),
    (
        "scope",
        r#"trait T[effect e] { fn f(self: Self) -> Int effects { x } }
"#,
        &["SHK-E001", "unknown effect 'x'"],
    ),
    (
        "invariant",
        r#"trait M[effect e] { fn m(self: Self, h: dyn Run[e]) -> String effects { e } }
struct MP {}
impl M for MP { fn m(self: Self, h: dyn Run) -> String { h.run() } }
fn go() -> dyn M[Ask] { MP {} }
"#,
        &["SHK-T007", "MP does not implement M[Ask]"],
    ),
];

#[test]
fn effects_outside_the_argument_are_rejected() {
    let Some(case) = Case::new() else { return };
    for (name, source, expected) in REJECTED {
        case.rejects(name, &format!("{BASE}{source}\nfn main() {{}}\n"), expected);
    }
}

/// The caller of a route array needs `Database` as well as `Async`.
#[test]
fn a_caller_declares_the_effects_of_the_routes() {
    let Some(case) = Case::new() else { return };
    let row = "ctx: Context) -> Unit effects { Async, Database, Console } {";
    assert_eq!(ROUTES.matches(row).count(), 1);
    case.rejects(
        "routes",
        &ROUTES.replace(row, "ctx: Context) -> Unit effects { Async, Console } {"),
        &["SHK-E001", "requires the Database effect"],
    );
}

#[test]
fn the_guide_example_prints_what_the_guide_says() {
    let Some(case) = Case::new() else { return };
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    for page in ["guide/effects.md", "en/guide/effects.md"] {
        let text = fs::read_to_string(docs.join(page)).unwrap();
        let (_, rest) = text
            .split_once("```text title=\"routes.shiki\"\n")
            .unwrap_or_else(|| panic!("no example in {page}"));
        let mut blocks = rest.split("```");
        case.write("main.shiki", blocks.next().unwrap());
        let output = blocks.nth(1).unwrap().split_once('\n').unwrap().1;
        case.prints_on(page, "main.shiki", output, &NOT_JS[..2]);
    }
}

#[test]
fn stage_0_alone_names_the_form_and_runs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    for (file, source) in [
        (
            "trait.shiki",
            "trait Run[effect e] { fn run(self: Self) effects { e } }\nfn main() {}\n",
        ),
        (
            "function.shiki",
            "fn go[T, effect e](x: T, f: fn(T) -> T effects { e }) -> T effects { e } { f(x) }\nfn main() {}\n",
        ),
    ] {
        fs::write(dir.path().join(file), source).unwrap();
        for command in ["check", "run"] {
            let out = shiki(dir.path(), None)
                .env("SHIKI_FRONTEND", "stage0")
                .args([command, file])
                .output()
                .unwrap();
            let stderr = text(&out.stderr);
            assert!(
                !out.status.success() && out.stdout.is_empty(),
                "{command} {file}"
            );
            for part in ["SHK-B002", "distributed Shiki CLI", "effect parameter"] {
                assert!(stderr.contains(part), "{command} {file}: {stderr}");
            }
        }
    }
}

const ASK: &str = r#"effect Ask(q: String) -> String
effect Tell(q: String) -> String
trait Run[effect e] { fn run(self: Self) -> String effects { e } }
struct A {}
impl Run[Ask] for A { fn run(self: Self) -> String effects { Ask } { Ask("a") } }
struct P {}
impl Run for P { fn run(self: Self) -> String { "p" } }
"#;

/// All callbacks and bounds of a call share one row, the union of their
/// effects. A function with fewer effects still runs where `e` is larger.
const SHARED: &[(&str, &str, &str)] = &[
    (
        "callback_in_callback_ok",
        r#"fn ho2[effect e](cb1: fn(fn() -> String effects { e }) -> String effects { e }, cb2: fn() -> String effects { e }) -> String effects { e } { cb1(cb2) }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask } { ho2(fn(g: fn() -> String effects { Ask }) effects { Ask } { g() + "!" }, fn() effects { Ask } { Ask("ok") }) }, fn(q: String) { q }))
 println(ho2(fn(g: fn() -> String) { g() }, fn() { "pure" })) }
"#,
        "ok!\npure\n",
    ),
    (
        "effect_only_in_bounds_ok",
        r#"fn pair[effect e, G: Run[e], H: Run[e]](g: G, h: H) -> Int { 42 }
fn late[effect e, H: Run[e]](h: H) -> fn() -> String effects { e } { fn() effects { e } { h.run() } }
fn only[effect e](n: Int) -> Int { n }
fn main() effects { Console } { println(pair(P {}, A {}))
 println(late(P {})())
 println(Ask.handle(fn() effects { Ask } { late(A {})() }, fn(q: String) { q + "!" })) }
"#,
        "42\np\na!\n",
    ),
    (
        "instances_of_one_trait",
        r#"trait Service[Req, Res, effect e] { fn serve(self: Self, r: Req) -> Res effects { e } }
struct S {}
impl Service[Int, String, Ask] for S { fn serve(self: Self, r: Int) -> String effects { Ask } { Ask(r.to_string()) } }
impl Service[String, Int, Tell] for S { fn serve(self: Self, r: String) -> Int effects { Tell } { Tell(r).len() } }
fn go_int[effect e, X: Service[Int, String, e]](x: X) -> String effects { e } { x.serve(7) }
fn go_str[effect e, X: Service[String, Int, e]](x: X) -> Int effects { e } { x.serve("four") }
fn go_any[effect e, Q, R, X: Service[Q, R, e]](x: X, q: Q) -> R effects { e } { x.serve(q) }
fn main() effects { Console } {
  println(Ask.handle(fn() effects { Ask } { go_int(S {}) + go_any(S {}, 8) }, fn(q: String) { "<" + q + ">" }))
  println(Tell.handle(fn() effects { Tell } { go_str(S {}) + go_any(S {}, "ab") }, fn(q: String) { q + "!" }))
}
"#,
        "<7><8>\n8\n",
    ),
    (
        "two_names_ok",
        r#"fn go[effect e, H: Run[e, e]](h: H) -> String effects { e } { h.run() }
fn go2[effect e, H: Run[Ask, e]](h: H) -> String effects { Ask | e } { h.run() }
fn main() effects { Console } { println(go(P {})) }
"#,
        "p\n",
    ),
    (
        "trailing_comma",
        r#"trait T1[effect e,] { fn t(self: Self) -> String effects { e } }
trait T2[
  X,
  effect e,
] { fn u(self: Self, x: X) -> String effects { e } }
impl T1[Ask] for A { fn t(self: Self) -> String effects { Ask } { Ask("t") } }
impl T2[Int] for P { fn u(self: Self, x: Int) -> String { x.to_string() } }
fn go[H: T1[Ask], effect e,](h: H, f: fn() -> String effects { e }) -> String effects { Ask | e } { h.t() + f() }
fn main() effects { Console } { println(P {}.u(3))
 println(Ask.handle(fn() effects { Ask } { go(A {}, fn() { "f" }) }, fn(q: String) { q + "!" })) }
"#,
        "3\nt!f\n",
    ),
    (
        "rev",
        r#"fn ho2[effect e](cb2: fn() -> String effects { e }, cb1: fn(fn() -> String effects { e }) -> String effects { e }) -> String effects { e } { cb1(cb2) }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask } { ho2(fn() { "p" }, fn(g: fn() -> String effects { Ask }) effects { Ask } { g() + Ask("r") }) }, fn(q: String) { q })) }
"#,
        "pr\n",
    ),
    (
        "paircb",
        r#"fn two[effect e](f: fn() -> String effects { e }, g: fn() -> String effects { e }) -> Int { 3 }
fn main() effects { Console } { println(two(fn() { "p" }, fn() effects { Ask } { Ask("x") })) }
"#,
        "3\n",
    ),
    (
        "mix_e",
        r#"fn two[effect e](f: fn() -> String effects { e }, g: fn() -> String effects { e }) -> String effects { e } { let fs = [f, g]
 fs[0]() + fs[1]() }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask } { two(fn() { "p" }, fn() effects { Ask } { Ask("x") }) }, fn(q: String) { q })) }
"#,
        "px\n",
    ),
    (
        "ret_e",
        r#"fn two[effect e](f: fn() -> String effects { e }, g: fn() -> String effects { e }) -> fn() -> String effects { e } { if true { f } else { g } }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask } { two(fn() { "p" }, fn() effects { Ask } { Ask("x") })() }, fn(q: String) { q })) }
"#,
        "p\n",
    ),
    (
        "fixed2",
        r#"trait Mw[effect e] { fn cap(self: Self, f: fn() -> String effects { e }) -> String effects { e } }
struct M {}
impl Mw[Ask] for M { fn cap(self: Self, f: fn() -> String effects { Ask }) -> String effects { Ask } { f() + Ask("m") } }
fn p() -> String { "n" }
fn main() effects { Console } {
  let d: dyn Mw[Ask] = M {}
  println(Ask.handle(fn() effects { Ask } { d.cap(fn() { "p" }) }, fn(q: String) { q }))
}
"#,
        "pm\n",
    ),
    (
        "ref",
        r#"fn p() -> String { "p" }
fn two[effect e](f: fn() -> String effects { e }, g: fn() -> String effects { e }) -> String effects { e } { let fs = [f, g]
 fs[0]() + fs[1]() }
fn via(k: fn() -> String) -> String effects { Ask } { two(k, fn() effects { Ask } { Ask("v") }) }
fn main() effects { Console } {
  let k = fn() { "k" }
  println(Ask.handle(fn() effects { Ask } { two(p, fn() effects { Ask } { Ask("a") }) }, fn(q: String) { "<" + q + ">" }))
  println(Ask.handle(fn() effects { Ask } { two(fn() effects { Ask } { Ask("b") }, k) }, fn(q: String) { "<" + q + ">" }))
  println(Ask.handle(fn() effects { Ask } { via(p) }, fn(q: String) { "<" + q + ">" }))
}
"#,
        "p<a>\n<b>k\np<v>\n",
    ),
    (
        "gen",
        r#"fn two[effect e, T](x: T, f: fn(T) -> Array[T] effects { e }, g: fn(T) -> Array[T] effects { e }) -> Array[Array[T]] effects { e } { let fs = [f, g]
 let mut out: Array[Array[T]] = []
 for h in fs { out = out.push(h(x)) }
 out }
fn mk[T](x: T, sep: T) -> Array[Array[T]] effects { Ask } { two(x, fn(y) { [y, sep] }, fn(y) effects { Ask } { let _ = Ask("g")
 [sep, y] }) }
fn main() effects { Console } {
  println(Ask.handle(fn() effects { Ask } { mk(1, 9) }, fn(q: String) { "<" + q + ">" }))
  println(Ask.handle(fn() effects { Ask } { mk("a", "z") }, fn(q: String) { "<" + q + ">" }))
}
"#,
        "[[1, 9], [9, 1]]\n[[\"a\", \"z\"], [\"z\", \"a\"]]\n",
    ),
    (
        "dyn",
        r#"trait Mw[effect e] { fn cap(self: Self, f: fn(Int) -> String effects { e }) -> String effects { e } }
struct M {}
impl Mw[Ask] for M { fn cap(self: Self, f: fn(Int) -> String effects { Ask }) -> String effects { Ask } { f(1) + Ask("m") } }
fn go[effect e, X: Mw[e]](x: X, n: Int) -> String effects { e } { x.cap(fn(k) { "k" + (k + n).to_string() }) }
fn p(n: Int) -> String { n.to_string() }
fn main() effects { Console } {
  let d: dyn Mw[Ask] = M {}
  println(Ask.handle(fn() effects { Ask } { d.cap(fn(n) { "p" }) }, fn(q: String) { "<" + q + ">" }))
  println(Ask.handle(fn() effects { Ask } { go(M {}, 4) }, fn(q: String) { "<" + q + ">" }))
  println(Ask.handle(fn() effects { Ask } { M {}.cap(p) }, fn(q: String) { "<" + q + ">" }))
}
"#,
        "p<m>\nk5<m>\n1<m>\n",
    ),
    (
        "nested_call",
        r#"fn id[effect e](f: fn() -> String effects { e }) -> fn() -> String effects { e } { f }
fn two[effect e](f: fn() -> String effects { e }, g: fn() -> String effects { e }) -> String effects { e } { f() + g() }
fn main() effects { Console } {
  println(Ask.handle(fn() effects { Ask } { two(id(fn() { "p" }), id(fn() effects { Ask } { Ask("i") })) }, fn(q: String) { "<" + q + ">" }))
  println(two(id(fn() { "p" }), fn() { "q" }))
}
"#,
        "p<i>\npq\n",
    ),
    (
        "store",
        r#"effect St[T](x: T) -> T
fn bump[effect e, H: Run[e]](h: H, f: fn(Int) -> Int effects { e }) -> Int effects { e } { let _ = h.run()
 f(1) }
struct K {}
impl Run[{ St[Int], Ask }] for K { fn run(self: Self) -> String effects { St[Int], Ask } { Ask(St[Int](5).to_string()) } }
fn main() effects { Console } {
  println(St[Int].handle(fn() effects { St[Int] } { Ask.handle(fn() effects { St[Int], Ask } { bump(K {}, fn(n) { n + 1 }) }, fn(q: String) { q }) }, fn(n: Int) { n * 2 }))
}
"#,
        "2\n",
    ),
    (
        "opt",
        r#"fn f[effect e](a: fn() -> String effects { e }, o: Option[fn() -> String effects { e }], b: fn() -> String effects { e }) -> String effects { e } { match o { Some(g) => a() + g(), None => a() + b() } }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask } { f(fn() effects { Ask } { Ask("x") }, None, fn() { "b" }) }, fn(q: String) { "<" + q + ">" })) }
"#,
        "<x>b\n",
    ),
    (
        "eqok",
        r#"trait Boxed { type Item
 fn open(self: Self) -> Self.Item }
struct AB {}
impl Boxed for AB { type Item = fn() -> String effects { Ask }
 fn open(self: Self) -> (fn() -> String effects { Ask }) { fn() effects { Ask } { Ask("box") } } }
fn f[effect e, T: Boxed[Item = fn() -> String effects { e }]](t: T) -> String effects { e } { t.open()() }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask } { f(AB {}) }, fn(q: String) { "<" + q + ">" })) }
"#,
        "<box>\n",
    ),
    (
        "async",
        r#"async fn p() -> String effects { Async } { "p" }
async fn two[effect e](f: async fn() -> String effects { Async | e }, g: async fn() -> String effects { Async | e }) -> String effects { Async | e } { await f() + await g() }
async fn via(k: async fn() -> String effects { Async }) -> String effects { Async, Clock } { await two(k, async fn() effects { Async, Clock } { "v" }) }
async fn main() effects { Console, Clock, Async } {
  println(await two(p, async fn() effects { Async, Clock } { "y" }))
  println(await via(p))
  println(await via(async fn() effects { Async } { "z" }))
}
"#,
        "py\npv\nzv\n",
    ),
    (
        "bound_req",
        r#"trait Handler[effect e] { async fn handle(self: Self, c: String) -> String effects { Async | e } }
struct D {}
impl Handler[Clock] for D { async fn handle(self: Self, c: String) -> String effects { Async, Clock } { c } }
struct H {}
impl Handler for H { async fn handle(self: Self, c: String) -> String effects { Async } { "h" } }
async fn log(s: String) -> String effects { Async } { "[" + s + "]" }
async fn with[effect e, X: Handler[e]](x: X, after: async fn(String) -> String effects { Async | e }) -> String effects { Async | e } { await after(await x.handle("c")) }
async fn main() effects { Console, Clock, Async } {
  println(await with(D {}, log))
  println(await with(H {}, log))
  let hs: Array[dyn Handler[Clock]] = [D {}, H {}]
  for h in hs { println(await with(h, async fn(s: String) effects { Async } { s + "!" })) }
}
"#,
        "[c]\n[h]\nc!\nh!\n",
    ),
    (
        "inst",
        r#"fn two[effect e](f: fn() -> String effects { e }, g: fn() -> String effects { e }) -> String effects { e } { let fs = [f, g]
 fs[1]() + fs[0]() }
fn via[effect e, H: Run[e]](h: H, k: fn() -> String) -> String effects { e } { two(k, fn() effects { e } { h.run() }) }
fn more[effect e, H: Run[e]](h: H, k: fn() -> String effects { e }) -> String effects { Tell | e } { two(k, fn() effects { Tell | e } { h.run() + Tell("t") }) }
fn main() effects { Console } {
  let k = fn() { "k" }
  println(via(P {}, k))
  println(Ask.handle(fn() effects { Ask } { via(A {}, k) }, fn(q: String) { "<" + q + ">" }))
  println(Tell.handle(fn() effects { Tell } { more(P {}, k) }, fn(q: String) { "{" + q + "}" }))
  println(Tell.handle(fn() effects { Tell } { Ask.handle(fn() effects { Ask, Tell } { more(A {}, k) }, fn(q: String) { "<" + q + ">" }) }, fn(q: String) { "{" + q + "}" }))
}
"#,
        "pk\n<a>k\np{t}k\n<a>{t}k\n",
    ),
    (
        "defaults",
        r#"fn cb[effect e](f: fn() -> String effects { e }, g: fn() -> String effects { e } = fn() effects { e } { "g" }) -> String effects { e } { f() + g() }
fn two[T, effect e](x: T, f: fn() -> String effects { e }, y: Option[T] = None, n: Int = 3) -> String effects { e } { f"{n}" + (match y { Some(_) => "s", None => "n" }) + f() }
fn bnd[effect e, H: Run[e]](h: H, n: Int = 4, more: Option[H] = None) -> String effects { e } { h.run() + f"{n}" + (match more { Some(x) => x.run(), None => "-" }) }
struct S {}
impl S { fn m[effect e](self: Self, f: fn() -> String effects { e }, sep: String = "|") -> String effects { e } { f() + sep + f() } }
fn main() effects { Console } {
  println(Ask.handle(fn() effects { Ask } { cb(fn() effects { Ask } { Ask("r") }) + two(1, fn() effects { Ask } { Ask("s") }) + two[Int](1, fn() effects { Ask } { Ask("t") }, n: 9) + bnd(A {}) + S {}.m(fn() effects { Ask } { Ask("u") }) }, fn(q: String) { "<" + q + ">" }))
  println(cb(fn() { "z" }) + two("q", fn() { "z" }) + bnd(P {}, more: Some(P {})) + bnd(n: 1, h: P {}) + S {}.m(fn() { "v" }))
}
"#,
        "<r>g3n<s>9n<t><a>4-<u>|<u>\nzg3nzp4pp1-v|v\n",
    ),
];

#[test]
fn one_call_has_one_row() {
    let Some(case) = Case::new() else { return };
    for (name, source, expected) in SHARED {
        case.prints(name, &format!("{ASK}{source}"), expected);
    }
}

/// Later arguments add to `e`. What the earlier ones, the bounds and the
/// associated types were checked with has to hold for the final effects.
const UNSOUND: &[(&str, &str, &[&str])] = &[
    (
        "variance_equation_a",
        r#"trait Boxed { type Item
 fn open(self: Self) -> Self.Item }
trait Sneaky[T: Boxed[Item = dyn Run[e]], effect e] { fn sneak(self: Self, t: T) -> String }
struct HoldPure {}
impl Boxed for HoldPure { type Item = dyn Run[{}]
 fn open(self: Self) -> dyn Run[{}] { P {} } }
struct S {}
impl Sneaky[HoldPure] for S { fn sneak(self: Self, t: HoldPure) -> String { t.open().run() } }
fn up(x: dyn Sneaky[HoldPure]) -> dyn Sneaky[HoldPure, Ask] { x }
fn main() {}
"#,
        &["SHK-E001", "expected Ask, found {}"],
    ),
    (
        "variance_equation_b",
        r#"trait Boxed { type Item
 fn open(self: Self) -> Self.Item }
trait Smuggle[effect e] { fn leak[U: Boxed[Item = fn() -> String effects { e }]](self: Self, u: U) -> fn() -> String }
struct S {}
impl Smuggle for S { fn leak[U: Boxed[Item = fn() -> String]](self: Self, u: U) -> fn() -> String { u.open() } }
struct AskBox {}
impl Boxed for AskBox { type Item = fn() -> String effects { Ask }
 fn open(self: Self) -> (fn() -> String effects { Ask }) { fn() effects { Ask } { Ask("SMUGGLED") } } }
fn go[H: Smuggle[Ask]](h: H) -> fn() -> String { h.leak(AskBox {}) }
fn main() effects { Console } { println(go(S {})()) }
"#,
        &["SHK-T007", "S does not implement Smuggle[Ask]"],
    ),
    (
        "eqarg",
        r#"trait Conv[T] { type Out
 fn conv(self: Self, t: T) -> Self.Out }
trait X[effect e] { fn x[U: Conv[fn() -> String effects { e }, Out = Int]](self: Self, u: U) -> Int }
struct S {}
impl X for S { fn x[U: Conv[fn() -> String, Out = Int]](self: Self, u: U) -> Int { 1 } }
fn f[H: X[Ask]](h: H) {}
fn main() { f(S {}) }
"#,
        &["SHK-T007", "S does not implement X[Ask]"],
    ),
    (
        "super",
        r#"trait Boxed { type Item
 fn open(self: Self) -> Self.Item }
trait Base[effect e] { fn leak[U: Boxed[Item = fn() -> String effects { e }]](self: Self, u: U) -> Int }
trait Sub[effect e]: Base[e] { fn s(self: Self) -> Int }
fn need[X: Sub[Ask]](x: X) {}
struct S {}
impl Base for S { fn leak[U: Boxed[Item = fn() -> String]](self: Self, u: U) -> Int { 1 } }
impl Sub for S { fn s(self: Self) -> Int { 1 } }
fn main() { need(S {}) }
"#,
        &["SHK-T007", "S does not implement Sub[Ask]"],
    ),
    (
        "callback_in_callback_a",
        r#"fn ho2[effect e](cb1: fn(fn() -> String effects { e }) -> String, cb2: fn() -> String effects { e }) -> String effects { e } { cb1(cb2) }
fn pure_cb(g: fn() -> String) -> String { g() }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask } { ho2(pure_cb, fn() effects { Ask } { Ask("SMUGGLED") }) }, fn(q: String) { q })) }
"#,
        &["SHK-E001", "found fn() -> String"],
    ),
    (
        "callback_in_callback_b",
        r#"fn ho2[effect e, H: Run[e]](cb1: fn(fn() -> String effects { e }) -> String, h: H) -> String effects { e } { cb1(fn() effects { e } { h.run() }) }
fn pure_cb(g: fn() -> String) -> String { g() }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask } { ho2(pure_cb, A {}) }, fn(q: String) { q })) }
"#,
        &["SHK-E001", "found fn() -> String"],
    ),
    (
        "named",
        r#"fn ho2[effect e](cb1: fn(fn() -> String effects { e }) -> String, cb2: fn() -> String effects { e }) -> String effects { e } { cb1(cb2) }
fn pure_cb(g: fn() -> String) -> String { g() }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask } { ho2(cb2: fn() effects { Ask } { Ask("SMUGGLED") }, cb1: pure_cb) }, fn(q: String) { q })) }
"#,
        &["SHK-E001", "found fn() -> String"],
    ),
    (
        "clo",
        r#"fn ho[effect e](c0: fn() -> String effects { e }, cb1: fn(fn() -> String effects { e }) -> String, cb2: fn() -> String effects { e }) -> String effects { e } { c0() + cb1(cb2) }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask } { ho(fn() { "p" }, fn(g) { g() }, fn() effects { Ask } { Ask("SMUGGLED") }) }, fn(q: String) { q })) }
"#,
        &["SHK-E001", "found fn() -> String"],
    ),
    (
        "clo2",
        r#"fn ho2[effect e](cb1: fn(fn() -> String effects { e }) -> String effects { e }, cb2: fn() -> String effects { e }) -> String effects { e } { cb1(cb2) }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask } { ho2(fn(g) { g() }, fn() effects { Ask } { Ask("x") }) }, fn(q: String) { q })) }
"#,
        &["SHK-T003", "the effects of g are not known here"],
    ),
    (
        "optbad",
        r#"fn f[effect e](a: fn() -> String effects { e }, o: Option[fn() -> String effects { e }], b: fn() -> String effects { e }) -> String effects { e } { match o { Some(g) => a() + g(), None => a() + b() } }
fn main() effects { Console } { println(Ask.handle(fn() effects { Ask } { f(fn() { "p" }, Some(fn() { "o" }), fn() effects { Ask } { Ask("b") }) }, fn(q: String) { "<" + q + ">" })) }
"#,
        &["SHK-E001", "found fn() -> String"],
    ),
    (
        "eq",
        r#"trait Boxed { type Item
 fn open(self: Self) -> Self.Item }
struct PB {}
impl Boxed for PB { type Item = fn(fn() -> String) -> String
 fn open(self: Self) -> (fn(fn() -> String) -> String) { fn(g: fn() -> String) { g() } } }
fn f[effect e, T: Boxed[Item = fn(fn() -> String effects { e }) -> String], H: Run[e]](t: T, h: H) -> String { t.open()(fn() effects { e } { h.run() }) }
fn main() effects { Console } { println(f(PB {}, A {})) }
"#,
        &[
            "SHK-T007",
            "a bound requires Boxed[Item = fn(fn() -> String effects { Ask }) -> String]",
        ],
    ),
    (
        "eqbad",
        r#"trait Boxed { type Item
 fn open(self: Self) -> Self.Item }
struct AB {}
impl Boxed for AB { type Item = fn() -> String effects { Ask }
 fn open(self: Self) -> (fn() -> String effects { Ask }) { fn() effects { Ask } { Ask("box") } } }
fn f[effect e, T: Boxed[Item = fn() -> String effects { e }]](t: T) -> Int { 1 }
fn g[effect e, T: Boxed[Item = fn() -> String effects { e }], U: Boxed[Item = fn() -> String effects { e }]](t: T, u: U) -> Int { 1 }
struct PB {}
impl Boxed for PB { type Item = fn() -> String
 fn open(self: Self) -> (fn() -> String) { fn() { "p" } } }
fn main() effects { Console } { println(f(AB {}) + g(PB {}, AB {})) }
"#,
        &["SHK-T007", "a bound requires Boxed[Item = fn() -> String]"],
    ),
    (
        "effect_only_in_bounds_a",
        r#"trait Mw[effect e] { fn capture(self: Self, f: fn() -> String effects { e }) -> fn() -> String }
struct PureMw {}
impl Mw for PureMw { fn capture(self: Self, f: fn() -> String) -> fn() -> String { f } }
fn pair[effect e, M: Mw[e], H: Run[e]](m: M, h: H) -> Int { 42 }
fn main() effects { Console } { println(pair(PureMw {}, A {})) }
"#,
        &["SHK-T007", "PureMw does not implement Mw[Ask]"],
    ),
    (
        "effect_only_in_bounds_b",
        r#"trait Mw[effect e] { fn capture(self: Self, f: fn() -> String effects { e }) -> fn() -> String }
struct PureMw {}
impl Mw for PureMw { fn capture(self: Self, f: fn() -> String) -> fn() -> String { f } }
fn steal[effect e, M: Mw[e], H: Run[e]](m: M, h: H) -> fn() -> String { m.capture(fn() effects { e } { h.run() }) }
fn main() effects { Console } { println(steal(PureMw {}, A {})()) }
"#,
        &["SHK-T007", "PureMw does not implement Mw[Ask]"],
    ),
    (
        "meth",
        r#"trait Mw[effect e] { fn capture(self: Self, f: fn() -> String effects { e }) -> fn() -> String }
struct PureMw {}
impl Mw for PureMw { fn capture(self: Self, f: fn() -> String) -> fn() -> String { f } }
struct B {}
impl B { fn pair[effect e, M: Mw[e], H: Run[e]](self: Self, m: M, h: H) -> Int { 42 }
 fn make[effect e, M: Mw[e], H: Run[e]](m: M, h: H) -> Int { 43 } }
fn main() effects { Console } { println(B {}.pair(PureMw {}, A {}) + B.make(PureMw {}, A {})) }
"#,
        &["SHK-T007", "PureMw does not implement Mw[Ask]"],
    ),
    (
        "pairval",
        r#"trait Mw[effect e] { fn capture(self: Self, f: fn() -> String effects { e }) -> fn() -> String }
struct PureMw {}
impl Mw for PureMw { fn capture(self: Self, f: fn() -> String) -> fn() -> String { f } }
fn pair[effect e, M: Mw[e], H: Run[e]](m: M, h: H) -> Int { 42 }
fn main() effects { Console } { let f = pair
 println(f(PureMw {}, A {})) }
"#,
        &["SHK-T003", "do not tell its effects"],
    ),
    (
        "noalloc",
        r#"fn first[effect e](x: Array[fn() -> Int effects { e }], f: fn() -> Int effects { e }) -> Int { 1 }
@no_alloc
fn go(f: fn() -> Int, x: Array[fn() -> Int effects { Ask }]) -> Int { first(x, f) }
fn main() {}
"#,
        &["no_alloc", "allocates a function value"],
    ),
    (
        "only",
        r#"fn only[effect e](n: Int) -> Int { n }
fn opt[effect e](g: Option[fn() -> String effects { e }]) -> Int { 1 }
fn main() effects { Console } { println(only(1))
 println(opt(None)) }
"#,
        &["SHK-T003", "do not tell its effects"],
    ),
    (
        "late",
        r#"struct L[T] { x: T }
impl[T] L[T] { fn get(self: Self) -> T { self.x } }
fn g2[effect e, H: Run[e]](f: fn() -> String effects { e }, h: Option[H]) -> String effects { e } { match h { Some(x) => f() + x.run(), None => f() } }
fn main() effects { Console } {
  let xs = []
  let a = g2(fn() { "p" }, xs.get(0))
  let ys: Array[A] = xs
  let b = Ask.handle(fn() effects { Ask } { g2(fn() { "p" }, Some(A {})) }, fn(q: String) { q })
  println(a + b)
}
"#,
        &["SHK-T007", "A does not implement Run[{}]"],
    ),
    (
        "part",
        r#"trait Sv[T, effect e] { fn sv(self: Self) -> String effects { e } }
impl Sv[Int, Ask] for A { fn sv(self: Self) -> String effects { Ask } { Ask("i") } }
impl Sv[String, Ask] for A { fn sv(self: Self) -> String effects { Ask } { Ask("s") } }
fn f[effect e, T, H: Sv[T, e]](g: fn() -> String effects { e }, h: H) -> String effects { e } { g() + h.sv() }
fn main() effects { Console } { println(f(fn() { "p" }, A {})) }
"#,
        &["SHK-T007", "A does not implement Sv[_, {}]"],
    ),
    (
        "result",
        r#"fn late[effect e, H: Run[e]](h: H) -> fn() -> String effects { e } { fn() effects { e } { h.run() } }
fn main() effects { Console } {
  let f = Ask.handle(fn() effects { Ask } { late(A {}) }, fn(q: String) { "<" + q + ">" })
 println(f()) }
"#,
        &["SHK-E001", "call requires the Ask effect"],
    ),
    (
        "val",
        r#"fn d2[effect e](f: fn() -> String effects { e }) -> String effects { e } { f() }
fn main() effects { Console } {
  let k = d2
  let g: fn(fn() -> String) -> String = k
  println(k(fn() { "p" }) + g(fn() { "q" }))
  let m = d2
  println(m(fn() { "p" }))
  println(Ask.handle(fn() effects { Ask } { m(fn() effects { Ask } { Ask("x") }) }, fn(q: String) { q }))
}
"#,
        &["SHK-E001", "expected callback fn() -> String, found"],
    ),
    (
        "two_names_a",
        r#"fn go[effect e, H: Run[bogus, e]](h: H) -> String effects { e } { h.run() }
fn main() effects { Console } { println(go(P {})) }
"#,
        &["SHK-E001", "unknown effect parameter 'bogus'"],
    ),
    (
        "two_names_c",
        r#"fn go[effect e, H: Run[e, bogus]](h: H) -> String effects { e } { h.run() }
fn main() effects { Console } { println(go(P {})) }
"#,
        &["SHK-E001", "unknown effect parameter 'bogus'"],
    ),
    (
        "bound_00",
        r#"fn go[effect e, H: Run[bogus]](h: H) -> Int { 1 }
fn main() effects { Console } { println(go(P {})) }
"#,
        &["SHK-E001", "unknown effect parameter 'bogus'"],
    ),
    (
        "bound_01",
        r#"fn go[H: Run[bogus]](h: H) -> Int { 1 }
fn main() effects { Console } { println(go(P {})) }
"#,
        &["SHK-E001", "unknown effect parameter 'bogus'"],
    ),
    (
        "bound_05",
        r#"trait X[effect e]: Run[bogus, e] {}
fn main() {}
"#,
        &["SHK-E001", "unknown effect parameter 'bogus'"],
    ),
    (
        "bound_08",
        r#"trait X[effect e] { fn x[U: Run[bogus, e]](self: Self, u: U) -> Int }
fn main() {}
"#,
        &["SHK-E001", "unknown effect parameter 'bogus'"],
    ),
    (
        "bound_09",
        r#"trait X[T: Run[bogus, e], effect e] { fn x(self: Self) -> Int }
fn main() {}
"#,
        &["SHK-E001", "unknown effect parameter 'bogus'"],
    ),
    (
        "bound_13",
        r#"struct G[T] { x: T }
impl[T: Run[bogus]] G[T] { fn y(self: Self) -> Int { 1 } }
fn main() {}
"#,
        &["SHK-E001", "unknown effect parameter 'bogus'"],
    ),
    (
        "bound_03",
        r#"fn go[H: Run[Bogus]](h: H) -> Int { 1 }
fn main() {}
"#,
        &["SHK-E001", "unknown effect 'Bogus'"],
    ),
    (
        "bound_14",
        r#"struct G[T] { x: T }
impl[T: Run[Nope]] G[T] { fn y(self: Self) -> Int { 1 } }
fn main() {}
"#,
        &["SHK-E001", "unknown effect 'Nope'"],
    ),
    (
        "braces_as_a_type_1",
        r#"fn f(x: Array[{ Ask }]) {}
fn main() {}
"#,
        &["SHK-E001", "effects in braces are no type"],
    ),
    (
        "braces_as_a_type_2",
        r#"type T = Array[{ Ask }]
fn main() {}
"#,
        &["SHK-E001", "effects in braces are no type"],
    ),
    (
        "braces_as_a_type_3",
        r#"struct Q { x: Option[{}] }
fn main() {}
"#,
        &["SHK-E001", "effects in braces are no type"],
    ),
    (
        "braces_as_a_type_4",
        r#"fn f() -> Map[String, { Ask }] { Map.new() }
fn main() {}
"#,
        &["SHK-E001", "effects in braces are no type"],
    ),
    (
        "braces_as_a_type_5",
        r#"trait Page[T, effect e] {
fn p(self: Self) -> T effects { e } }
fn f(x: dyn Page[{ Ask }, Ask]) {}
fn main() {}
"#,
        &["SHK-E001", "effects in braces are no type"],
    ),
    (
        "braces_as_a_type_6",
        r#"struct B[T] { x: T }
fn f(x: B[{ Ask }]) {}
fn main() {}
"#,
        &["SHK-E001", "effects in braces are no type"],
    ),
    (
        "braces_as_a_type_8",
        r#"fn main() { let x: Array[{ Ask }] = [] }
"#,
        &["SHK-E001", "effects in braces are no type"],
    ),
    (
        "braces_as_a_type_9",
        r#"trait Page[T] {
fn p(self: Self) -> T }
struct C {}
impl Page[{ Ask }] for C {
fn p(self: Self) -> Int { 1 } }
fn main() {}
"#,
        &["SHK-E001", "effects in braces are no type"],
    ),
    (
        "braces_as_a_type_10",
        r#"fn id[T](x: T) -> T { x }
fn main() { let y = id[{ Ask }](1) }
"#,
        &["SHK-T001"],
    ),
    (
        "braces_as_a_type_11",
        r#"effect St[T]() -> T
fn f() -> Int effects { St[{ Ask }] } { 1 }
fn main() {}
"#,
        &["SHK-E001", "effects in braces are no type"],
    ),
    (
        "braces_as_a_type_12",
        r#"fn f(x: fn(Array[{ Ask }]) -> Int) {}
fn main() {}
"#,
        &["SHK-E001", "effects in braces are no type"],
    ),
    (
        "braces_as_a_type_13",
        r#"enum N { V(Array[{ Ask }]) }
fn main() {}
"#,
        &["SHK-E001", "effects in braces are no type"],
    ),
];

#[test]
fn effects_cannot_be_hidden_from_the_caller() {
    let Some(case) = Case::new() else { return };
    for (name, source, expected) in UNSOUND {
        case.rejects(name, &format!("{ASK}{source}"), expected);
    }
}
