//! `local` bindings and zero-copy views (ADR 0252) through the command line:
//! machine-readable SHK-T016, `shiki explain`, `shiki fmt`, and the same
//! output from the interpreter and the JavaScript target.
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

fn shiki(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run shiki")
}

fn ok(out: Output) -> String {
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

const PROGRAM: &str = r#"struct Token { text: StrView, at: Int }

fn tokens(local line: StrView) -> Int {
  let local mut rest = line.trim()
  let mut n = 0
  while !rest.is_empty() {
    match rest.split_once(" ") {
      Some((word, tail)) => {
        let t = Token { text: word, at: n }
        if !t.text.is_empty() { n += 1 }
        rest = tail
      },
      None => {
        n += 1
        rest = rest.view(0, 0)
      },
    }
  }
  n
}

@no_alloc
fn total(local xs: Slice[Int]) -> Int {
  let mut s = 0
  for x in xs { s += x }
  s
}

fn main() effects { Console } {
  let local = 1
  let line = "  let x = 42 + y  "
  let view = line.as_view()
  let xs = [3, 1, 4, 1, 5, 9, 2, 6]
  println((tokens(view), total(xs.view(2, 6)), local))
  println(view.trim().split(" ").iter().map(fn(w: StrView) -> String { w.to_string() }).collect())
  println((xs.view(1, 4), xs.as_slice()[5], view.trim()[4], view.find("42")))
  let words = ["delta", "alpha", "charlie"].iter().map(fn(w: String) -> StrView { w.as_view() }).collect()
  println(words.sorted())
}
"#;

const OUTPUT: &str = "(6, 19, 1)\n\
[\"let\", \"x\", \"=\", \"42\", \"+\", \"y\"]\n\
([1, 4, 1], 9, 'x', Some(10))\n\
[\"alpha\", \"charlie\", \"delta\"]\n";

#[test]
fn interpreter_and_javascript_agree_on_views() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("main.shiki"), PROGRAM).unwrap();
    assert_eq!(ok(shiki(dir.path(), &["run", "main.shiki"])), OUTPUT);
    assert_eq!(
        ok(shiki(dir.path(), &["run", "main.shiki", "--target", "js"])),
        OUTPUT
    );
    // The program is already formatted.
    ok(shiki(dir.path(), &["fmt", "--check", "main.shiki"]));
}

#[test]
fn check_reports_escapes_as_json() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        "fn first(local xs: Slice[Int]) -> Slice[Int] {\n  xs\n}\n\nfn main() {}\n",
    )
    .unwrap();
    let out = shiki(dir.path(), &["check", "main.shiki", "--format", "json"]);
    assert!(!out.status.success());
    // Diagnostics go to stderr, one JSON object per line.
    let stderr = String::from_utf8(out.stderr).unwrap();
    let report: Value = serde_json::from_str(stderr.lines().next().unwrap()).unwrap();
    assert_eq!(report["code"], "SHK-T016", "{report}");
    assert_eq!(
        report["message"],
        "local 'xs' cannot be returned from 'first': a local value must not outlive the call"
    );
    assert_eq!((&report["line"], &report["column"]), (&2.into(), &3.into()));
}

#[test]
fn explain_describes_local_escapes() {
    let dir = tempdir().unwrap();
    let out = ok(shiki(dir.path(), &["explain", "SHK-T016", "--format=json"]));
    let help: Value = serde_json::from_str(&out).unwrap();
    let advice = help["advice"].as_str().unwrap();
    assert!(advice.contains("`local`"), "{advice}");
    assert!(advice.contains("to_string()"), "{advice}");
}

#[test]
fn fmt_normalizes_local_modifiers() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.shiki"),
        "fn f(local  v:StrView,local:Int)->Int{let local   mut w=v\nw=w.trim()\nw.len()+local}\n",
    )
    .unwrap();
    ok(shiki(dir.path(), &["fmt", "main.shiki"]));
    assert_eq!(
        fs::read_to_string(dir.path().join("main.shiki")).unwrap(),
        "fn f(local v: StrView, local: Int) -> Int {\n  let local mut w = v\n  w = w.trim()\n  w.len() + local\n}\n"
    );
}
