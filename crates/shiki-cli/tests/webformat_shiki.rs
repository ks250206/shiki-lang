//! WebFormat is the Shiki module std.webformat (ADR 0291). Its golden output
//! is that of the Rust implementation it replaced, so every target, the
//! REPL and the diagnostics keep the behavior of the built-in.
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const CORPUS: &str = include_str!("fixtures/webformat/corpus.shiki");
const GOLDEN: &str = include_str!("fixtures/webformat/corpus.stdout");

fn run(dir: &Path, source: &str, target: &str) -> Output {
    std::fs::write(dir.join("main.shiki"), source).unwrap();
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(["run", "main.shiki", "--target", target])
        .output()
        .unwrap()
}

/// A call at the deepest frame succeeds as the built-in's did: the
/// module's functions take no frame. One frame deeper still traps.
fn depth(target: &str) {
    let dir = tempfile::tempdir().unwrap();
    for (target_depth, expected) in [
        (9999, Ok("Ok(\"a%20b\")\nOk(\"k=v\")\n9999\n")),
        (
            10000,
            Err("main.shiki:1:4: error[SHK-R005]: call depth limit exceeded\n"),
        ),
    ] {
        let source = format!(
            "fn dive(n: Int, target: Int) -> Int effects {{ Console }} {{\n  if n == target {{\n    println(WebFormat.encode(\"a b\"))\n    println(WebFormat.cookie(\"k\", \"v\"))\n    return n\n  }}\n  dive(n + 1, target)\n}}\nfn main() effects {{ Console }} {{ println(dive(1, {target_depth})) }}\n"
        );
        let out = run(dir.path(), &source, target);
        match expected {
            Ok(stdout) => {
                assert!(out.status.success(), "{target}: {out:?}");
                assert_eq!(String::from_utf8_lossy(&out.stdout), stdout, "{target}");
            }
            Err(stderr) => {
                assert_eq!(out.status.code(), Some(1), "{target}: {out:?}");
                assert!(
                    String::from_utf8_lossy(&out.stderr).starts_with(stderr),
                    "{target}: {out:?}"
                );
            }
        }
    }
}

fn golden(target: &str) {
    let dir = tempfile::tempdir().unwrap();
    let out = run(dir.path(), CORPUS, target);
    assert!(out.status.success(), "{target}: {out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), GOLDEN, "{target}");
}

#[test]
fn interpreter_and_js_match_the_replaced_builtin() {
    golden("interpreter");
    golden("js");
    depth("interpreter");
    depth("js");
}

#[test]
#[ignore = "requires rustc and the wasm32-wasip1 target"]
fn native_and_wasi_match_the_replaced_builtin() {
    golden("native");
    golden("wasm");
    depth("native");
    depth("wasm");
}

#[test]
fn diagnostics_name_the_namespace_not_the_module() {
    let dir = tempfile::tempdir().unwrap();
    for (source, expected) in [
        (
            r#"fn main() effects { Console } { println(WebFormat.encod("x")) }"#,
            "main.shiki:1:41: error[SHK-N001]: unknown name 'WebFormat.encod'; did you mean 'WebFormat.encode'?\n",
        ),
        (
            r#"fn main() effects { Console } { println(WebFormat.encode("a", "b")) }"#,
            "main.shiki:1:41: error[SHK-T002]: 'WebFormat.encode' expects 1 argument(s), found 2\n",
        ),
        (
            // A private helper of the module is as unknown as before.
            r#"fn main() effects { Console } { println(WebFormat.over_byte_limit(3)) }"#,
            "main.shiki:1:41: error[SHK-N001]: unknown name 'WebFormat.over_byte_limit'; expected one of 'WebFormat.encode', 'WebFormat.decode', 'WebFormat.query', 'WebFormat.form' or 'WebFormat.cookie'\n",
        ),
    ] {
        let out = run(dir.path(), source, "interpreter");
        assert_eq!(out.status.code(), Some(1), "{source}");
        assert_eq!(String::from_utf8(out.stderr).unwrap(), expected, "{source}");
    }
}

#[test]
fn own_declarations_and_explicit_imports_take_precedence() {
    let dir = tempfile::tempdir().unwrap();
    // A file's own type named WebFormat is not the namespace.
    let own = "struct WebFormat { x: Int }\nfn main() effects { Console } { println(WebFormat { x: 1 }.x) }";
    let out = run(dir.path(), own, "interpreter");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n", "{out:?}");
    // An explicit import of the module under another alias also works.
    let explicit = "import std.webformat as wf\nfn main() effects { Console } {\n  println(wf.encode(\"a b\"))\n  println(WebFormat.decode(\"a%20b\"))\n}";
    let out = run(dir.path(), explicit, "interpreter");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "Ok(\"a%20b\")\nOk(\"a b\")\n",
        "{out:?}"
    );
}

#[test]
fn repl_links_the_namespace() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("repl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"println(WebFormat.encode(\"a b\"))\nlet q = WebFormat.query(\"a=1\")\nprintln(q)\n:quit\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "Ok(\"a%20b\")\nOk([(\"a\", \"1\")])\n",
        "{out:?}"
    );
}
