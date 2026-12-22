//! Issue #656. Programs that the checker accepts must also pass Core
//! verification and print what the reference interpreter prints, and every
//! command must name the line and column that the user wrote.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};

fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("stage1.exe");
            stage1::build(&exe);
            (dir, exe)
        })
        .1
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn run(exe: &Path, dir: &Path, args: &[&str]) -> Output {
    Command::new(exe)
        .current_dir(dir)
        .args(args)
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_STAGE2_HANDOFF")
        .output()
        .unwrap()
}

/// The seed's evaluator. A distribution binary defaults to its embedded
/// Stage 2, which must not be its own reference.
fn interpret(dir: &Path, file: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(["run", file])
        .env("SHIKI_FRONTEND", "stage0")
        .output()
        .unwrap()
}

fn native(dir: &Path, file: &str) -> Output {
    run(
        compiler(),
        dir,
        &["run", file, "--target", "native", "--pipeline", "core"],
    )
}

fn printed(out: Output, label: &str) -> String {
    assert!(out.status.success(), "{label}: {}", text(&out.stderr));
    text(&out.stdout)
}

fn main_of(body: &str) -> String {
    format!("fn main() effects {{ Console, State }} {{\n{body}\n}}\n")
}

/// The checker's method table, the prelude and the intrinsics agree.
#[test]
fn prelude_signatures_match_the_checker() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler");
    for file in fs::read_dir(sources).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|e| e == "shiki") && !path.ends_with("main.shiki") {
            fs::copy(&path, dir.join(path.file_name().unwrap())).unwrap();
        }
    }
    let prelude = include_str!("../../shiki-interpreter/src/ir/prelude.shiki");
    let driver = include_str!("selfhost/prelude_signatures.shiki").replace(
        "let source = PRELUDE",
        &format!("let source = {}", serde_json::to_string(prelude).unwrap()),
    );
    fs::write(dir.join("driver.shiki"), driver).unwrap();
    let out = printed(interpret(dir, "driver.shiki"), "audit");
    let checked = out
        .strip_prefix("checked ")
        .and_then(|n| n.trim_end().parse::<usize>().ok())
        .unwrap_or_else(|| panic!("the prelude and the checker disagree:\n{out}"));
    assert!(checked >= 270, "only {checked} signatures were compared");
}

/// The programs of the issue, in its order.
#[test]
fn issue_programs() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (i, (body, expected)) in [
        ("  println((-2.4).to_int())", "Some(-2)\n"),
        ("  println(\"値\".pad_end(4, \"・\"))", "値・・・\n"),
        (
            "  println([\"a\", \"b\", \"c\"].iter().collect_string())",
            "abc\n",
        ),
        (
            "  println([1, 2].iter().flat_map(fn(x) { [x, x] }).collect())",
            "[1, 1, 2, 2]\n",
        ),
        // Kept out of the fixtures: the seed's lexer has no format specs.
        (
            "  let (a, b) = (\"a\", \"b\")\n  println(f\"{7:03} {a:>4} {b:<4}|\")",
            "007    a b   |\n",
        ),
        ("  println([1, 2] + [3, 4])", "[4, 6]\n"),
        ("  println([1, 2] < [1, 3])", "[false, true]\n"),
        (
            "  let xs: Option[Array[Int]] = [Some(1), Some(2)].iter().collect()\n  println(xs)",
            "Some([1, 2])\n",
        ),
        (
            "  let total = Cell.new(0)\n  [1, 2, 3].iter().for_each(fn(x) effects { State } { total.set(total.get() + x) })\n  println(total.get())",
            "6\n",
        ),
        (
            "  println(Quantity[F64, Kilo[Meter]](1.2))",
            "1200 Meter\n",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let file = format!("case{i}.shiki");
        fs::write(dir.join(&file), main_of(body)).unwrap();
        assert_eq!(printed(interpret(dir, &file), body), expected, "{body}");
        assert_eq!(printed(native(dir, &file), body), expected, "{body}");
    }
    // The error conversion, compound collection and bounded `+=` cases.
    let conformance = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance");
    for name in [
        "trait-collect-compound",
        "error-conversion",
        "bound-equalities",
    ] {
        let expected = fs::read_to_string(conformance.join(format!("{name}.stdout"))).unwrap();
        let file = conformance.join(format!("{name}.shiki"));
        let out = native(dir, file.to_str().unwrap());
        assert_eq!(printed(out, name), expected, "{name}");
    }
}

macro_rules! fixtures {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("fixtures/core_verify/", $name, ".shiki")))),*]
    };
}

const PROGRAMS: &[(&str, &str)] = fixtures![
    "arrays",
    "callbacks",
    "complex",
    "errors",
    "iterators",
    "numbers",
    "opaque",
    "operators",
    "pads",
    "quantities",
    "temperatures",
    "text",
];

#[test]
fn programs_match_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut wrong = vec![];
    for (name, source) in PROGRAMS {
        let file = format!("{name}.shiki");
        fs::write(dir.join(&file), source).unwrap();
        let expected = printed(interpret(dir, &file), name);
        let out = native(dir, &file);
        let found = text(&out.stdout) + &text(&out.stderr);
        if found != expected {
            wrong.push(format!("{name}: {found}\nnot {expected}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Traps of the new lowerings carry the evaluator's text and place.
#[test]
fn traps_match_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for body in [
        "  println([1, 2] + [1, 2, 3])",
        "  let mut xs = [1, 2]\n  xs += [1]\n  println(xs)",
        "  println(\"a\".pad_end(-1, \"x\"))",
        "  println(\"a\".pad_start(2000000, \"x\"))",
        "  println([1, 2] / [1, 0])",
    ] {
        fs::write(dir.join("trap.shiki"), main_of(body)).unwrap();
        let expected = interpret(dir, "trap.shiki");
        assert!(!expected.status.success(), "{body}");
        let found = native(dir, "trap.shiki");
        assert_eq!(text(&found.stderr), text(&expected.stderr), "{body}");
    }
}

/// An iterator is opaque on every target.
#[test]
fn iterators_print_the_same_on_every_target() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let source = "fn main() effects { Console } {
  println(Map.new().insert(1, 2).keys())
  println((1, Some([2].iter())))
  println(Map.new().insert(1, 2).keys().map(fn(x) { x * 2 }).collect())
}
";
    fs::write(dir.join("keys.shiki"), source).unwrap();
    let expected = "<iterator>\n(1, Some(<iterator>))\n[2]\n";
    assert_eq!(
        printed(interpret(dir, "keys.shiki"), "interpreter"),
        expected
    );
    assert_eq!(printed(native(dir, "keys.shiki"), "native"), expected);
    for target in ["js", "wasm-gc"] {
        let out = run(compiler(), dir, &["run", "keys.shiki", "--target", target]);
        assert_eq!(printed(out, target), expected, "{target}");
    }
    // A user's type of the same name is an ordinary record.
    let user =
        "struct WgIter { n: Int }\nfn main() effects { Console } { println(WgIter { n: 1 }) }\n";
    fs::write(dir.join("user.shiki"), user).unwrap();
    assert_eq!(
        printed(native(dir, "user.shiki"), "user"),
        "WgIter { n: 1 }\n"
    );
}

/// `line:column` of the last `«` in `marked`, and the text without it.
fn mark(marked: &str) -> (String, usize, usize) {
    let at = marked.find('«').unwrap();
    let line = marked[..at].matches('\n').count() + 1;
    let column = marked[..at].rsplit('\n').next().unwrap().chars().count() + 1;
    (marked.replace('«', ""), line, column)
}

fn located(out: &Output, file: &str, line: usize, column: usize, code: &str, label: &str) {
    assert!(!out.status.success(), "{label}");
    let stderr = text(&out.stderr);
    let expected = format!("{file}:{line}:{column}: error[{code}]: ");
    assert!(
        stderr.lines().any(|l| l.starts_with(&expected)),
        "{label}: expected {expected}, found {stderr}{}",
        text(&out.stdout)
    );
}

fn located_json(out: &Output, file: &str, line: usize, column: usize, code: &str, label: &str) {
    assert!(!out.status.success(), "{label}");
    let all = text(&out.stderr) + &text(&out.stdout);
    let found = all
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|d| d["code"] == code)
        .unwrap_or_else(|| panic!("{label}: no {code} in {all}"));
    assert_eq!(found["line"], line, "{label}: {found}");
    assert_eq!(found["column"], column, "{label}: {found}");
    assert_eq!(found["span"]["file"], file, "{label}: {found}");
}

/// The operand of an update keeps its column, although the seed runs a
/// rewritten `x = x.f(...)` or `x = x + ...`.
#[test]
fn update_operands_keep_their_location() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("dep.shiki"),
        "module dep\n\npub fn grow(z: Int) -> Array[Int] {\n  let mut 名前: Array[Int] = []\n  名前 .= push(7 / z)\n  名前\n}\n",
    )
    .unwrap();
    for (name, body) in [
        (
            "method",
            "  let mut long_name: Array[Int] = []\n  long_name .= push(«1 / z)\n  println(long_name)",
        ),
        (
            "wide",
            "  let mut 長い名前: Array[Int] = []\n  長い名前 .= push(«1 / z)\n  println(長い名前)",
        ),
        (
            "field",
            "  let mut s = S { xs: [] }\n  s.xs .= push(«1 / z)\n  println(s)",
        ),
        (
            "text",
            "  let mut s = \"\"\n  s += f\"値 {«1 / (s.len())}\"\n  println(s)",
        ),
        (
            "nested",
            "  let mut s = \"\"\n  s += f\"外 {f\"内 {«1 / z}\"}\"\n  println(s)",
        ),
        (
            "minus",
            "  let mut total = 1\n  total -= «1 / z\n  println(total)",
        ),
        (
            "index",
            "  let mut xs = [1, 2]\n  xs[1] += «1 / z\n  println(xs)",
        ),
        (
            "assign",
            "  let mut s = S { xs: [1] }\n  s.xs[0] = «1 / z\n  println(s)",
        ),
        (
            "lines",
            "  let mut xs: Array[Int] = []\n  xs .= push(\n    «1 / z,\n  )\n  println(xs)",
        ),
        (
            "repeated",
            "  let mut xs: Array[Int] = []\n  let mut ys = [1 / 1]\n  ys .= push(1 / 1)\n  xs .= push(«1 / z)\n  println(1 / 1)",
        ),
    ] {
        let (source, line, column) = mark(&format!(
            "struct S {{ xs: Array[Int] }}\n\nfn main() effects {{ Console }} {{\n  let z = 0\n{body}\n}}\n"
        ));
        let file = format!("{name}.shiki");
        fs::write(dir.join(&file), source).unwrap();
        located(
            &interpret(dir, &file),
            &file,
            line,
            column,
            "SHK-R002",
            name,
        );
        located(&native(dir, &file), &file, line, column, "SHK-R002", name);
        if name == "wide" || name == "text" {
            let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
                .current_dir(dir)
                .args(["run", "--format", "json", &file])
                .env("SHIKI_FRONTEND", "stage0")
                .output()
                .unwrap();
            located_json(&out, &file, line, column, "SHK-R002", name);
        }
    }
    fs::write(
        dir.join("imported.shiki"),
        "import dep\n\nfn main() effects { Console } { println(dep.grow(0)) }\n",
    )
    .unwrap();
    for out in [
        interpret(dir, "imported.shiki"),
        native(dir, "imported.shiki"),
    ] {
        located(&out, "dep.shiki", 5, 14, "SHK-R002", "imported");
    }
    // The same mapping serves `check`, whose spans the seed also reports.
    let (source, line, column) = mark(
        "fn main() effects { Console } {\n  let mut 値: Array[Int] = []\n  値 .= push(«\"x\")\n  println(値)\n}\n",
    );
    fs::write(dir.join("typed.shiki"), source).unwrap();
    for exe in [compiler(), Path::new(env!("CARGO_BIN_EXE_shiki"))] {
        let out = run(exe, dir, &["check", "typed.shiki"]);
        located(&out, "typed.shiki", line, column, "SHK-T001", "check");
    }
}

/// Type and syntax errors name `file:line:column` in every command, also
/// when Stage 2 does not hand the program to its host.
#[test]
fn compiler_errors_name_the_line_and_column() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = compiler();
    for (name, code, marked) in [
        (
            "types",
            "SHK-T001",
            "fn main() effects { Console } {\n  let n = 1\n  println(f\"値 {n}\")\n  let x: Int = «\"あ\"\n  println(x)\n}\n",
        ),
        (
            "lines",
            "SHK-T001",
            "fn main() effects { Console } {\n  println(f\"a {f\"b {1}\"}\")\n  let x: Array[Int] = [\n    1,\n    «\"い\",\n  ]\n  println(x)\n}\n",
        ),
        (
            "syntax",
            "SHK-P001",
            "fn main() effects { Console } {\n  println((1, 2)\n  «println(3)\n}\n",
        ),
    ] {
        let (source, line, column) = mark(marked);
        let file = format!("{name}.shiki");
        fs::write(dir.join(&file), &source).unwrap();
        for args in [
            &["check", &file][..],
            &["run", &file, "--target", "native", "--pipeline", "core"],
            &[
                "build",
                &file,
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                "out.exe",
            ],
            &["build", &file, "--target", "js", "-o", "out.mjs"],
        ] {
            let label = format!("{args:?}");
            located(&run(stage, dir, args), &file, line, column, code, &label);
            let json = [args, &["--format", "json"]].concat();
            located_json(&run(stage, dir, &json), &file, line, column, code, &label);
        }
        // The same error in an imported file.
        let module = format!("module {name}_dep\n{source}").replace("fn main", "pub fn go");
        fs::write(dir.join(format!("{name}_dep.shiki")), module).unwrap();
        let entry = format!("{name}_main.shiki");
        fs::write(
            dir.join(&entry),
            format!("import {name}_dep\nfn main() effects {{ Console }} {{ {name}_dep.go() }}\n"),
        )
        .unwrap();
        let dep = format!("{name}_dep.shiki");
        let out = run(stage, dir, &["check", &entry]);
        located(&out, &dep, line + 1, column, code, &entry);
        let out = run(stage, dir, &["check", &entry, "--format", "json"]);
        located_json(&out, &dep, line + 1, column, code, &entry);
    }
    let out = run(stage, dir, &["fmt", "--check", "syntax.shiki"]);
    located(&out, "syntax.shiki", 3, 3, "SHK-P001", "fmt");
}

/// Diagnostics that one of the language servers publishes for `source`.
fn published(exe: &Path, uri: &str, source: &str) -> Vec<serde_json::Value> {
    use std::io::{BufReader, Write};
    let mut child = Command::new(exe)
        .args(["lsp", "--stdio"])
        .env_remove("SHIKI_STAGE2_HANDOFF")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for mut message in [
        serde_json::json!({"id": 1, "method": "initialize", "params": {"capabilities": {}}}),
        serde_json::json!({"method": "initialized", "params": {}}),
        serde_json::json!({"method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": uri, "languageId": "shiki", "version": 1, "text": source}}}),
        serde_json::json!({"id": 2, "method": "shutdown", "params": null}),
        serde_json::json!({"method": "exit"}),
    ] {
        message["jsonrpc"] = "2.0".into();
        let body = message.to_string();
        write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }
    drop(stdin);
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut found = vec![];
    while let Some(message) = lsp_server::Message::read(&mut stdout).unwrap() {
        let message = serde_json::to_value(message).unwrap();
        if message["method"] == "textDocument/publishDiagnostics" && message["params"]["uri"] == uri
        {
            found = message["params"]["diagnostics"].as_array().unwrap().clone();
        }
    }
    child.wait().unwrap();
    found
}

/// The editor's range starts at the operand, in UTF-16 units.
#[test]
fn language_servers_locate_update_operands() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().canonicalize().unwrap().join("edit.shiki");
    let uri = url::Url::from_file_path(&path).unwrap().to_string();
    for body in [
        "  let mut 値: Array[Int] = []\n  値 .= push(«\"x\")\n  println(値)",
        "  let mut 値 = 1\n  値 += «\"x\"\n  println(f\"{値}\")",
        "  let mut xs = [1]\n  println(f\"値 {xs}\")\n  xs[0] = «\"x\"",
    ] {
        let (source, line, column) =
            mark(&format!("fn main() effects {{ Console }} {{\n{body}\n}}\n"));
        fs::write(&path, &source).unwrap();
        for exe in [compiler(), Path::new(env!("CARGO_BIN_EXE_shiki"))] {
            let found = published(exe, &uri, &source);
            let start = &found
                .iter()
                .find(|d| d["code"] == "SHK-T001")
                .unwrap_or_else(|| panic!("{exe:?}: {body}: {found:?}"))["range"]["start"];
            // Every character here is one UTF-16 unit.
            assert_eq!(start["line"], line - 1, "{exe:?}: {body}: {found:?}");
            assert_eq!(start["character"], column - 1, "{exe:?}: {body}: {found:?}");
        }
    }
}
