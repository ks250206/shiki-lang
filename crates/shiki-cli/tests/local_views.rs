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

/// The Core pipeline (ADR 0268, #467) runs views and `local` borrows: the
/// same trap as the evaluator, recorded as the `core` route, and the same
/// SHK-T016 before any pipeline is chosen.
#[test]
fn core_pipeline_matches_legacy_on_views_and_lifetimes() {
    let dir = tempdir().unwrap();
    let trap = "fn head(local xs: Slice[Int]) -> Int { let local p = xs.view(0, 2); p[0] + p[1] }
fn cut(local v: StrView, hi: Int) -> Int { v.view(1, hi).byte_len() }
fn main() {
  let mut a = [1, 2, 3];
  let b = a;
  a[0] = 9;
  let r = head(b.as_slice()) + cut(\"🍎式ABC\".as_view(), 9)
}
";
    let escape = "fn first(local xs: Slice[Int]) -> Slice[Int] { xs }\nfn main() {}\n";
    for (name, src) in [("trap.shiki", trap), ("escape.shiki", escape)] {
        fs::write(dir.path().join(name), src).unwrap();
        let trace = dir.path().join(format!("{name}.jsonl"));
        let run = |pipeline: &str| {
            let _ = fs::remove_file(&trace);
            let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
                .current_dir(dir.path())
                .args(["run", name, "--format=json", "--pipeline", pipeline])
                .env("SHIKI_PIPELINE_TRACE", &trace)
                .env_remove("SHIKI_PIPELINE")
                .env_remove("SHIKI_TEST_FORCE_LEGACY_FALLBACK")
                .output()
                .unwrap();
            let route = fs::read_to_string(&trace).unwrap_or_default();
            (
                out.status.code(),
                String::from_utf8(out.stderr).unwrap(),
                route,
            )
        };
        let (core_status, core_err, core_route) = run("core");
        let (legacy_status, legacy_err, _) = run("legacy");
        assert_eq!(
            (core_status, &core_err),
            (legacy_status, &legacy_err),
            "{name}"
        );
        assert_eq!(core_status, Some(1), "{name}");
        let d: Value = serde_json::from_str(core_err.lines().next().unwrap()).unwrap();
        if name == "trap.shiki" {
            assert_eq!(d["code"], "SHK-R007");
            assert_eq!(d["message"], "view 1..<9 out of bounds for length 5");
            let route: Value = serde_json::from_str(core_route.lines().next().unwrap()).unwrap();
            assert_eq!(route["actualRoute"], "core", "{core_route}");
        } else {
            assert_eq!(d["code"], "SHK-T016");
        }
    }
}
