use serde_json::Value;
use std::{
    fs,
    process::{Command, Output},
};
fn run(source: &str, args: &[&str], no_solver: bool) -> Output {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("proof.shiki");
    fs::write(&path, source).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    if no_solver {
        cmd.env("PATH", tmp.path());
    }
    cmd.args(args)
        .arg(path)
        .args(["--format", "json"])
        .output()
        .unwrap()
}
fn result(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)))
}
const GOOD: &str = "fn inc(x:Int)->Int\nrequires x<Int.MAX\nensures result>x\n{x+1}";
#[test]
fn unavailable_timeout_and_unannotated_do_not_verify() {
    for (args, source, expected) in [
        (vec!["prove"], GOOD, "unknown"),
        (vec!["prove", "--timeout-ms", "0"], GOOD, "timeout"),
        (vec!["prove"], "fn ident(x:Int)->Int{x}", "typed"),
        (
            vec!["prove"],
            "fn f(x:F64)->F64\nensures result==x\n{x}",
            "unknown",
        ),
    ] {
        let out = run(source, &args, true);
        assert!(!out.status.success());
        assert_eq!(result(&out)["functions"][0]["status"], expected);
    }
}
#[test]
fn checks_initial_and_preserved_invariants_and_progress() {
    for body in [
        "let mut i=0\nwhile i<0\ninvariant i>0\n{i+=1}",
        "let mut i=0\nwhile i<1\ninvariant i==0\n{i+=1}",
        "let mut i=0\nwhile i<1\ndecreases 1\n{i+=1}",
        "for i in 0..<3\ndecreases i\n{}",
        "bad(1)",
    ] {
        let source = format!("fn bad(n:Int)\ndecreases n\n{{bad(n)}}\nfn main(){{{body}}}");
        let out = run(&source, &["run"], false);
        assert!(!out.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
            "SHK-R004",
            "{body}"
        );
    }
}
#[test]
#[ignore = "requires z3 (CI)"]
fn solver_proves_safe_programs_and_returns_a_counterexample_for_each_violation() {
    for src in [
        GOOD,
        "fn div(a:Int,b:Int)->Int\nrequires b!=0\nrequires !(a==Int.MIN && b== -1)\nensures result==a/b\n{a/b}",
        "fn down(x:Int)->Int\nrequires x>=0\ndecreases x\nensures result==0\n{if x==0 {0}else{down(x-1)}}",
        include_str!("../../../tests/conformance/refinements.shiki"),
    ] {
        let out = run(src, &["check", "--profile", "verified"], false);
        assert!(out.status.success(), "{:?}", result(&out));
        assert_eq!(result(&out)["status"], "verified");
    }
    for (src, kind) in [
        ("fn f(x:Int)->Int\nensures result>x\n{x+1}", "overflow"),
        ("fn f(x:Int)->Int\nensures result<x\n{x}", "postcondition"),
        ("fn f(x:Int){assert x==0}", "assertion"),
        (
            "fn f(x:Int)->Int\nrequires x>=0\ndecreases x\n{f(x)}",
            "recursive decreases",
        ),
        (
            "fn f(){let mut i=0\nwhile i<2\ninvariant i==0\n{i+=1}}",
            "invariant preservation",
        ),
    ] {
        let out = run(src, &["prove"], false);
        assert!(!out.status.success());
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "disproven", "{row}");
        assert_eq!(row["violations"][0]["kind"], kind);
        assert!(row["counterexample"]["model"].is_string());
    }
}
