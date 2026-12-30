//! `Simd[T, N]` in `lint`, `doc`, `show` and the language server (#1069).
//! The self-hosted checker sees the vector type through a hidden module,
//! which must never show: not in names, not in spans, not as a file.
#![cfg(not(target_family = "wasm"))]
#![allow(dead_code)]
include!("support/lsp_client.rs");

const HIDDEN: [&str; 6] = [
    "<simd>",
    "std.simd",
    "std::simd",
    "__hidden",
    "Simd@",
    "_static",
];

fn frontends() -> Vec<Option<PathBuf>> {
    let stage2 = stage2();
    assert!(
        stage2.is_some() || env::var("SHIKI_REQUIRE_STAGE2_TESTS").as_deref() != Ok("1"),
        "Stage 2 tests required but the compiler is unavailable"
    );
    [None].into_iter().chain(stage2.map(Some)).collect()
}

/// Run `shiki` with Stage 0 or the given Stage 2: exit code and all output.
fn shiki(dir: &Path, stage: Option<&Path>, args: &[&str]) -> (i32, String) {
    let mut cmd = Command::new(CLI);
    cmd.current_dir(dir)
        .args(args)
        .env_remove("SHIKI_STAGE2_HANDOFF")
        .env("SHIKI_CACHE_DIR", dir.join("cache"));
    match stage {
        Some(binary) => cmd
            .env_remove("SHIKI_FRONTEND")
            .env("SHIKI_STAGE2_BIN", binary),
        None => cmd
            .env_remove("SHIKI_STAGE2_BIN")
            .env("SHIKI_FRONTEND", "stage0"),
    };
    let out = cmd.output().unwrap();
    let text = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
    for name in HIDDEN {
        // The seed checker names static methods with an at sign.
        if stage.is_some() || !matches!(name, "Simd@" | "_static") {
            assert!(!text.contains(name), "{args:?} shows {name}: {text}");
        }
    }
    (out.status.code().unwrap(), text)
}

const KERNELS: &str = "\
/// SIMD dot.
pub fn dot4(xs: Array[F64]) -> F64 {
  let a = Simd.splat[F64, 4](2.0)
  let b = Simd.load[F64, 4](xs, 0)
  Simd.fma(a, b, a).reduce_add()
}

/// Twice every lane.
pub fn double(v: Simd[F64, 4]) -> Simd[F64, 4] { v + v }
";

#[test]
fn lint_and_doc_accept_vectors_in_one_file() {
    for stage in frontends() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("dot.shiki"), KERNELS).unwrap();
        let run = |args: &[&str]| shiki(dir.path(), stage.as_deref(), args);
        assert_eq!(run(&["lint", "dot.shiki"]), (0, String::new()), "{stage:?}");
        let (code, doc) = run(&["doc", "dot.shiki"]);
        assert_eq!(code, 0, "{doc}");
        assert!(doc.contains("SIMD dot."), "{doc}");
        assert!(
            doc.contains("pub fn double(v: Simd[F64, 4]) -> Simd[F64, 4]"),
            "{doc}"
        );
        assert_eq!(doc.matches("\n## ").count(), 2, "{doc}");
        assert!(!doc.contains("struct Simd"), "{doc}");
    }
}

#[test]
fn errors_and_warnings_keep_the_written_place() {
    // Text before and after the rewritten names, on one line and in a field
    // of an interpolated string, must not move a span.
    let cases = [
        (
            "pub fn f(v: Simd[F64, 4]) -> Simd[F64, 4] { v + 1 }\n",
            "1:49: error[SHK-T001]: expected Simd[F64, 4], found Int",
        ),
        (
            "module m.é\n\npub fn f(v: Simd[F64, 4]) -> F64 {\n  let w = Simd.fma(v, v, v); w.reduce_add() + \"é\"\n}\n",
            "4:47: error[SHK-T001]: expected F64, found String",
        ),
        (
            "pub fn f(v: Simd[F64, 4]) -> Simd[F64, 4] { Simd.fma(v, v) }\n",
            "1:45: error[SHK-T002]: 'Simd",
        ),
        (
            "pub fn f(v: Simd[F64, 3]) -> Int { v.len() }\n",
            "1:23: error[SHK-T002]: Simd lane count must be a power of two from 1 to 64, not 3",
        ),
        (
            "pub fn f() -> Int { Simd.splat[String, 4](\"\").len() }\n",
            "1:32: error[SHK-T002]: Simd lanes must be F32, ",
        ),
    ];
    for stage in frontends() {
        for (source, wanted) in cases {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("bad.shiki"), source).unwrap();
            for command in ["lint", "doc"] {
                let (code, text) = shiki(dir.path(), stage.as_deref(), &[command, "bad.shiki"]);
                assert_eq!(code, 1, "{command} {source} {text}");
                assert!(
                    text.contains(&format!("bad.shiki:{wanted}")),
                    "{stage:?} {command} {text}"
                );
            }
        }
        let Some(stage) = stage else { continue };
        let dir = tempfile::tempdir().unwrap();
        let source = "fn main() effects { Console } {\n  let v = Simd.splat[F64, 4](2.0)\n  let _w = Simd.fma(v, v, v)\n  println(f\"{Simd.fma(v, v, v).reduce_add()}\"); let unused = 1\n}\n";
        fs::write(dir.path().join("warn.shiki"), source).unwrap();
        let (code, text) = shiki(dir.path(), Some(&stage), &["lint", "warn.shiki"]);
        assert_eq!(code, 1, "{text}");
        assert!(
            text.contains("warn.shiki:4:53: warning[SHK-W003]"),
            "{text}"
        );
        assert_eq!(text.matches("SHK-W003").count(), 1, "{text}");
        assert!(!text.contains("SHK-W005"), "{text}");
    }
}

#[test]
fn a_users_own_simd_keeps_its_meaning() {
    let own = "pub struct Simd { lanes: Int }\n\nimpl Simd {\n  pub fn make(n: Int) -> Simd { Simd { lanes: n } }\n  pub fn width(self: Self) -> Int { self.lanes }\n}\n\npub fn two() -> Int { Simd.make(2).width() }\n";
    let generic =
        "pub fn Simd[T](x: T) -> T { x }\n\npub fn two() -> Int { Simd[Int](1) + Simd(1) }\n";
    let both = "pub fn Simd(x: Int) -> Int { x }\n\npub fn sum(v: Simd[Int, 4]) -> Int { v.reduce_add() + Simd(2) }\n\npub fn six() -> Int { sum(Simd.splat[Int, 4](1)) }\n";
    let local = "pub fn pick(Simd: Array[Int]) -> Int { Simd[0] + Simd[1] }\n";
    let field = "pub struct Pt { pub x: Int }\n\npub fn f(Simd: Pt) -> Int { Simd.x }\n\npub fn sum(v: Simd[Int, 4]) -> Int { v.reduce_add() }\n";
    let associated = "trait Lib {\n  type Simd\n  fn f(self: Self) -> Int\n}\n\npub fn sum(v: Simd[Int, 4]) -> Int { v.reduce_add() }\n";
    let applied = "pub fn Simd[A, B](_x: A, y: B) -> B { y }\n\npub fn sum(v: Simd[Int, 4]) -> Int { Simd[Int, Int](1, 2) + v.reduce_add() }\n";
    let cases = [
        (own, 2),
        (GENERIC_TYPE, 2),
        (generic, 2),
        (GENERIC_FUNCTION, 2),
        (applied, 2),
        (both, 3),
        (local, 1),
        (field, 3),
        (associated, 1),
    ];
    for stage in frontends() {
        for (source, items) in cases {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("own.shiki"), source).unwrap();
            let run = |command| shiki(dir.path(), stage.as_deref(), &[command, "own.shiki"]);
            let (code, text) = run("lint");
            assert_eq!(code, 0, "{stage:?} {source} {text}");
            let (code, text) = run("doc");
            assert_eq!(code, 0, "{stage:?} {source} {text}");
            assert!(text.matches("\n## ").count() >= items, "{text}");
        }
    }
}

/// A declaration has brackets, as the vector type has.
const GENERIC_TYPE: &str =
    "pub struct Simd[T] { x: T }\n\npub fn val(s: Simd[Int]) -> Int { s.x }\n";
/// Two type arguments of a call are not a lane type and a count.
const GENERIC_FUNCTION: &str =
    "pub fn Simd[A, B](_x: A, y: B) -> B { y }\n\npub fn two() -> Int { Simd[Int, Int](1, 2) }\n";
/// A parameter named `Simd` has to be renamed in the request.
const PARAMETER: &str = "pub fn f(v: Simd[Int, 4]) -> Int { v.reduce_add() }\n\npub fn g(Simd: Int) -> Int { Simd + 1 }\n";
/// Names and text close to those that the request once added.
const SIMILAR: &str = "pub struct MySimd { pub x: Int }\n\nimpl MySimd {\n  pub fn fma_static(x: Int) -> MySimd { MySimd { x: x } }\n}\n\npub fn sum(v: Simd[Int, 4]) -> Int { v.reduce_add() }\n\npub fn Simd(x: Int) -> Int { x }\n\npub fn Simd__value() -> Int { 2 }\n\npub fn Simd__hidden0() -> Int { 3 }\n\npub const TEXT: String = \"Simd@std.simd.Simd\"\n";

/// `shiki` with Stage 2 and its JSON answer, without looking for names.
fn json(dir: &Path, stage: &Path, args: &[&str]) -> Value {
    let out = Command::new(CLI)
        .current_dir(dir)
        .args(args)
        .env_remove("SHIKI_STAGE2_HANDOFF")
        .env_remove("SHIKI_FRONTEND")
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env("SHIKI_STAGE2_BIN", stage)
        .output()
        .unwrap();
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{args:?} {e}: {out:?}"))
}

#[test]
fn names_of_the_user_are_never_rewritten() {
    let Some(stage) = frontends().into_iter().flatten().next() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("own.shiki"), SIMILAR).unwrap();
    let doc = json(dir.path(), &stage, &["doc", "own.shiki", "--format=json"]);
    let list = |kind: &str, field: &str| -> Vec<String> {
        let items = doc[kind].as_array().unwrap().iter();
        items
            .map(|i| i[field].as_str().unwrap().to_owned())
            .collect()
    };
    let mut names = list("functions", "name");
    names.sort();
    assert_eq!(
        names,
        [
            "MySimd.fma_static",
            "Simd",
            "Simd__hidden0",
            "Simd__value",
            "sum"
        ]
    );
    assert_eq!(
        list("constants", "signature"),
        ["pub const TEXT: String = \"Simd@std.simd.Simd\""]
    );
    let lint = Command::new(CLI)
        .current_dir(dir.path())
        .args(["lint", "own.shiki"])
        .env_remove("SHIKI_FRONTEND")
        .env("SHIKI_STAGE2_BIN", &stage)
        .output()
        .unwrap();
    assert!(lint.status.success(), "{lint:?}");

    // One package has all of them, in modules of their own.
    let dir = tempfile::tempdir().unwrap();
    package(dir.path(), KERNELS);
    fs::write(dir.path().join("src/names.shiki"), SIMILAR).unwrap();
    fs::write(dir.path().join("src/params.shiki"), PARAMETER).unwrap();
    for (query, name, parameters, signature) in [
        (
            "g",
            "g",
            json!([{"name": "Simd", "type": "Int"}]),
            "pub fn g(Simd: Int) -> Int",
        ),
        (
            "Simd",
            "Simd",
            json!([{"name": "x", "type": "Int"}]),
            "pub fn Simd(x: Int) -> Int",
        ),
        (
            "names.Simd",
            "Simd",
            json!([{"name": "x", "type": "Int"}]),
            "pub fn Simd(x: Int) -> Int",
        ),
        (
            "Simd__value",
            "Simd__value",
            json!([]),
            "pub fn Simd__value() -> Int",
        ),
    ] {
        let shown = json(dir.path(), &stage, &["show", query, "--json"]);
        assert_eq!(shown["ok"], true, "{query} {shown}");
        let item = &shown["symbol"];
        assert_eq!(item["name"], name, "{query} {shown}");
        assert_eq!(item["parameters"], parameters, "{query} {shown}");
        assert_eq!(item["signature"], signature, "{query} {shown}");
    }
    // A package without vectors keeps its own type.
    fs::remove_file(dir.path().join("src/names.shiki")).unwrap();
    fs::remove_file(dir.path().join("src/params.shiki")).unwrap();
    fs::write(dir.path().join("src/main.shiki"), "fn main() {}\n").unwrap();
    for (source, name, signature) in [
        (GENERIC_TYPE, "val", "pub fn val(s: Simd[Int]) -> Int"),
        (
            GENERIC_FUNCTION,
            "Simd",
            "pub fn Simd[A, B](_x: A, y: B) -> B",
        ),
    ] {
        fs::write(dir.path().join("src/kernels.shiki"), source).unwrap();
        let shown = json(dir.path(), &stage, &["show", name, "--json"]);
        assert_eq!(shown["symbol"]["signature"], signature, "{shown}");
    }
}

/// The third line has a wrong count that is a named constant.
const NAMED_COUNT: &str =
    "const LANES: Int = 3\n\npub fn n(v: Simd[Int, LANES]) -> Int { v.len() }\n";

#[test]
fn a_named_lane_count_is_checked() {
    let cases = [
        (NAMED_COUNT, "3:23", 3),
        (
            "const A: Int = -4\n\npub fn n(v: Simd[Int, A]) -> Int { v.len() }\n",
            "3:23",
            -4,
        ),
        (
            "const A: Int = 6\n\npub fn n() -> Int { Simd.splat[Int, A](1).len() }\n",
            "3:37",
            6,
        ),
        (
            "const B: Int = (A << 1) - 5\nconst A: Int = 0x08\n\npub fn n(v: Simd[Int, B]) -> Int { v.len() }\n",
            "4:23",
            11,
        ),
        (
            "import sizes.{BAD, GOOD}\n\npub fn n(v: Simd[Int, GOOD], w: Simd[Int, BAD]) -> Int { v.len() + w.len() }\n",
            "3:43",
            3,
        ),
        (
            "import sizes as s\n\npub fn n(v: Simd[Int, s.BAD]) -> Int { v.len() }\n",
            "3:23",
            3,
        ),
    ];
    let good = "import sizes.{GOOD}\n\nconst HALF: Int = GOOD / 2\n\npub fn n(v: Simd[Int, GOOD]) -> Int { v.len() }\n\npub fn m(v: Simd[Int, HALF]) -> Int { v.len() }\n\npub fn k[const N: Nat](v: Simd[Int, N]) -> Int { v.len() }\n";
    for stage in frontends() {
        let dir = tempfile::tempdir().unwrap();
        let sizes = "pub const GOOD: Int = 4\npub const BAD: Int = GOOD - 1\n";
        fs::write(dir.path().join("sizes.shiki"), sizes).unwrap();
        let file = dir.path().join("count.shiki");
        for (source, place, count) in cases {
            fs::write(&file, source).unwrap();
            for command in ["check", "lint", "doc"] {
                let (code, text) = shiki(dir.path(), stage.as_deref(), &[command, "count.shiki"]);
                assert_eq!(code, 1, "{command} {source} {text}");
                let wanted = format!(
                    "count.shiki:{place}: error[SHK-T002]: Simd lane count must be a power of two from 1 to 64, not {count}\n"
                );
                assert_eq!(text, wanted, "{stage:?} {command} {source}");
            }
        }
        fs::write(&file, good).unwrap();
        for command in ["check", "lint", "doc"] {
            let (code, text) = shiki(dir.path(), stage.as_deref(), &[command, "count.shiki"]);
            assert_eq!(code, 0, "{stage:?} {command} {text}");
        }
    }
}

const ENTRY: &str = "\
import kernels.{dot4, double}

fn main() effects { Console } {
  println(dot4([1.0, 2.0, 3.0, 4.0]))
  println(double(Simd.splat[F64, 4](1.0)).reduce_add())
}
";

fn package(dir: &Path, kernels: &str) {
    locked_project(dir);
    fs::write(dir.join("src/main.shiki"), ENTRY).unwrap();
    fs::write(dir.join("src/kernels.shiki"), kernels).unwrap();
}

#[test]
fn an_imported_module_can_use_vectors() {
    for stage in frontends() {
        let dir = tempfile::tempdir().unwrap();
        package(dir.path(), KERNELS);
        let run = |args: &[&str]| shiki(dir.path(), stage.as_deref(), args);
        assert_eq!(run(&["lint"]), (0, String::new()), "{stage:?}");
        let (code, doc) = run(&["doc"]);
        assert_eq!(code, 0, "{doc}");
        assert!(doc.contains("## `kernels.double`"), "{doc}");
        if stage.is_some() {
            let (code, text) = run(&["show", "double"]);
            assert_eq!(code, 0, "{text}");
            assert!(text.contains("kernels.shiki:9:8"), "{text}");
            assert!(
                text.contains("pub fn double(v: Simd[F64, 4]) -> Simd[F64, 4]"),
                "{text}"
            );
            let (code, text) = run(&["show", "Simd"]);
            assert_eq!(code, 1, "{text}");
            assert!(text.contains("no declaration found for 'Simd'"), "{text}");
        }
        let broken = KERNELS.replace("v + v", "v + dot4(v)");
        fs::write(dir.path().join("src/kernels.shiki"), broken).unwrap();
        for args in [&["lint"][..], &["doc"], &["show", "double"]] {
            let (code, text) = run(args);
            assert_eq!(code, 1, "{text}");
            if stage.is_none() && args[0] == "show" {
                continue; // It needs Stage 2.
            }
            assert!(text.contains("SHK-T001"), "{args:?} {text}");
            assert!(text.contains("kernels.shiki"), "{args:?} {text}");
            if args[0] != "show" {
                assert!(text.contains("kernels.shiki:9:59"), "{args:?} {text}");
            }
        }
    }
}

/// Send a request and return its result.
fn ask(c: &mut Client, method: &str, line: u32, character: u32) -> Value {
    c.request(7, method, line, character);
    loop {
        let msg = c.next();
        if msg["id"] == 7 {
            assert!(msg["error"].is_null(), "{msg}");
            return msg["result"].clone();
        }
    }
}

fn unseen(value: &Value) {
    let text = value.to_string();
    for name in HIDDEN {
        assert!(!text.contains(name), "{name} in {text}");
    }
}

#[test]
fn the_language_server_never_shows_the_hidden_module() {
    for stage in frontends() {
        let seed = stage.is_none();
        let binary = stage.unwrap_or_else(|| CLI.into());
        let mut c = Client::configured(Some(&binary), None, seed);
        package(c.dir.path(), KERNELS);
        c.uri = Url::from_file_path(c.dir.path().join("src/kernels.shiki"))
            .unwrap()
            .to_string();
        c.open(KERNELS);
        // A debug build first hashes its own large executable for the cache.
        let report = c.rx.recv_timeout(8 * WAIT).expect("first report");
        assert_eq!(report["params"]["version"], 1, "{report}");
        assert_eq!(report["params"]["diagnostics"], json!([]), "seed: {seed}");
        let symbols = ask(&mut c, "documentSymbol", 0, 0);
        let names: Vec<_> = symbols
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["dot4", "double"], "{symbols}");
        unseen(&symbols);
        // `b` in `Simd.fma(a, b, a)`, after a name that was rewritten.
        let hover = ask(&mut c, "hover", 4, 14);
        assert_eq!(hover["contents"]["value"], "b: Simd[F64, 4]", "{hover}");
        let at = json!({"line":4,"character":14});
        assert_eq!(hover["range"]["start"], at, "{hover}");
        let hover = ask(&mut c, "hover", 4, 8);
        assert_eq!(hover["contents"]["value"], "Simd[F64, 4]", "{hover}");
        if !seed {
            let definition = ask(&mut c, "definition", 4, 14);
            assert_eq!(definition["range"]["start"]["line"], 3, "{definition}");
            assert_eq!(definition["range"]["start"]["character"], 6);
            // The type and its functions have no declaration to go to.
            for (line, character) in [(4, 3), (4, 8), (8, 18)] {
                let hidden = ask(&mut c, "definition", line, character);
                assert!(
                    hidden.is_null() || hidden == json!([]),
                    "{line}:{character} {hidden}"
                );
                unseen(&ask(&mut c, "hover", line, character));
            }
            let completion = ask(&mut c, "completion", 4, 17);
            unseen(&completion);
        }
        let broken = KERNELS.replace("v + v", "v + 1");
        c.change(2, &broken);
        let report = c.report(2);
        unseen(&report);
        let list = report["diagnostics"].as_array().unwrap();
        assert_eq!(list.len(), 1, "{report}");
        assert_eq!(list[0]["code"], "SHK-T001");
        assert_eq!(list[0]["message"], "expected Simd[F64, 4], found Int");
        assert_eq!(
            list[0]["range"],
            json!({"start":{"line":8,"character":53},"end":{"line":8,"character":54}})
        );
        c.change(3, KERNELS);
        assert_eq!(c.report(3)["diagnostics"], json!([]));
        // The entry still imports the functions that these texts lack, but
        // an error there is not about this file.
        let mut version = 3;
        for (source, line) in [
            (GENERIC_TYPE, "pub fn val(s: Simd[Int]) -> Int"),
            (GENERIC_FUNCTION, "pub fn Simd[A, B](_x: A, y: B) -> B"),
            (PARAMETER, "pub fn g(Simd: Int) -> Int"),
        ] {
            version += 1;
            c.change(version, source);
            let report = c.report(version);
            assert_eq!(report["diagnostics"], json!([]), "seed: {seed} {source}");
            let at = source.lines().position(|l| l.starts_with(line)).unwrap() as u32;
            let symbols = ask(&mut c, "documentSymbol", 0, 0);
            unseen(&symbols);
            let name = line[7..].split(['(', '[']).next().unwrap();
            let symbol = symbols.as_array().unwrap().iter();
            let symbol = symbol.clone().find(|s| s["name"] == name);
            assert_eq!(
                symbol.unwrap_or_else(|| panic!("{symbols}"))["selectionRange"]["start"],
                json!({"line":at,"character":7})
            );
        }
        c.change(version + 1, NAMED_COUNT);
        let report = c.report(version + 1);
        let list = report["diagnostics"].as_array().unwrap();
        assert_eq!(list.len(), 1, "{report}");
        assert_eq!(list[0]["code"], "SHK-T002");
        let at = json!({"start":{"line":2,"character":22},"end":{"line":2,"character":27}});
        assert_eq!(list[0]["range"], at, "{report}");
        c.finish();
    }
}
