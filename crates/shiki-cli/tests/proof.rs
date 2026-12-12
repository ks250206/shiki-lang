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

#[test]
#[ignore = "requires z3 (CI)"]
fn immutable_array_bounds_and_direct_calls_are_verified_on_reachable_paths() {
    for source in [
        include_str!("../../../examples/bounds.shiki"),
        include_str!("../../../examples/neutrality.shiki"),
        "fn item(xs:Array[Bool],i:Int)->Bool\nensures result == (i>=0 && i<xs.len() && xs[i])\n{ if i>=0 && i<xs.len() { xs[i] } else { false } }",
        "fn first(x:Array[Int])->Int\nrequires x.len()>0\nensures result==x[0]\n{let a=x[0]\na}",
        "fn id(x:Int)->Int {x}\nfn f(x:Int)->Int\nensures result == id(x)\n{id(id(x))}",
        "fn walk(xs:Array[Int]) { let mut i=0\nwhile i<xs.len()\ninvariant i>=0 && i<=xs.len()\ndecreases xs.len()-i\n{let a=xs[i]\ni+=1} }",
    ] {
        let out = run(source, &["prove"], false);
        assert!(out.status.success(), "{source}: {}", result(&out));
    }
    for (src, kind) in [
        (
            "fn f(a:Array[Int])->Int\nensures result==a[0]\n{a[0]}",
            "array bounds",
        ),
        (
            "fn f(a:Array[Int],i:Int)->Int\nrequires i<a.len()\nensures result==a[i]\n{a[i]}",
            "array bounds",
        ),
        (
            "fn f(a:Array[Int])->Int\nrequires !a.is_empty()\nensures result==a[0]\n{a[a.len()]}",
            "array bounds",
        ),
        (
            "fn f(xs:Array[Bool])->Bool\nrequires xs.len()>0\nensures result\n{xs[0]}",
            "postcondition",
        ),
        (
            "fn at(xs:Array[Int],i:Int)->Int\nrequires i>=0 && i<xs.len()\n{xs[i]}\nfn f(a:Array[Int])->Int\nensures result>0\n{at(a,0)}",
            "callee precondition",
        ),
        (
            "fn wrong(x:Int)->Int\nensures result>x\n{x}\nfn f(x:Int)->Int\nensures result>x\n{wrong(x)}",
            "callee postcondition",
        ),
        (
            "fn bad(x:Int)->Int{x+1}\nfn f(x:Int)->Int\nensures result>x\n{bad(x)}",
            "overflow",
        ),
    ] {
        let out = run(src, &["prove"], false);
        assert!(!out.status.success());
        let report = result(&out);
        let row = report["functions"].as_array().unwrap().last().unwrap();
        assert_eq!(row["status"], "disproven", "{src} {row}");
        assert!(
            row["violations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["kind"] == kind),
            "{src} {row}"
        );
    }
}

#[test]
fn verification_rejects_unsupported_arrays_and_call_cycles_without_a_solver() {
    for src in [
        "fn f(a:Array[F64])->Int\nensures result>=0\n{a.len()}",
        "fn f(a:Array[Int])->Int\nensures result>=0\n{let mut b=a\nb[0]=2\nb.len()}",
        "fn f(x:Int)->Int\nensures result==x\n{g(x)}\nfn g(y:Int)->Int{f(y)}",
    ] {
        let out = run(src, &["prove"], true);
        let report = result(&out);
        assert_eq!(
            report["functions"][0]["status"], "unknown",
            "{src} {report}"
        );
        assert!(
            !report["functions"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("Z3")
        );
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn algebraic_data_checks_constructors_ordered_guards_and_payload_ranges() {
    for src in [
        "fn f(x:Option[Int])->Int\nensures result >= 0\n{match x {Some(v) if v>0=>v, _=>0}}",
        "fn f(x:Option[Int])->Bool\nensures result==x.is_none()\n{match x {Some(v)=>false, None=>true}}",
        "fn f(x:Int)->Option[Int]\nensures result.is_some() == (x>0)\n{if x>0 {Some(x)} else {None}}",
        "fn f(x:Result[Int,Bool])->Result[Int,Bool]\nensures result==x\n{match x {Ok(v)=>Ok(v), Err(e)=>Err(e)}}",
        "enum Reading[T]{Known(T), Missing}\nfn f(r:Reading[Option[Int]])->Int\nensures result>=0\n{match r {Known(Some(v)) if v>0=>v, Known(None)=>1, _=>0}}",
        "enum Pair{Empty, Both(Int,Bool)}\nfn f(r:Pair)->Int\nensures result>=0\n{match r {Both(v,true) if v>=0=>v, _=>0}}",
        "enum X {A,B}\nfn other(x:X)->X {match x {A=>B,B=>A}}\nfn f(x:X)->X\nensures result!=x\n{other(x)}",
        "struct Pair[T] { first:T, second:T }\nfn f(p:Pair[Int])->Pair[Int]\nensures result.first==p.second && result.second==p.first\n{Pair{second:p.first,first:p.second}}",
        "struct Reading { value:Int }\nenum Sample { Valid(Reading), Missing }\nfn f(x:Sample)->Int\nensures result>=0\n{match x {Valid(r) if r.value>0=>r.value,_=>0}}",
        "fn f(x:Result[Int,String])->Bool\nensures result == (x==Err(\"異常\"))\n{match x { Err(\"異常\")=>true,_=>false }}",
        "fn f(p:(Int,Bool))->Bool\nensures result==p.1\n{let (_,flag)=p\nflag}",
        "fn f(x:Result[Int,String])->Int\nensures x.is_ok() || result==7\n{x.unwrap_or(7)}",
        "fn f(p:(Int,Bool))->Int\nensures result==p.0\n{match p {(v,_)=>v}}",
        "fn f(x:Option[Int])->Int\nensures result>=Int.MIN && result<=Int.MAX\n{match x {Some(v)=>v,None=>0}}",
        "fn f(x:Option[Int])->Int\nrequires x!=Some(0)\nensures result>= -1\n{match x {Some(v) if 1/v>0=>1, _=>0}}",
        "fn f(x:Option[Int])->Int\nensures result>=0\n{match x {Some(0)=>0,Some(v) if 1/v>0=>1,_=>0}}",
    ] {
        let out = run(src, &["check", "--profile", "verified"], false);
        assert!(out.status.success(), "{src} {}", result(&out));
    }
    for (src, kind) in [
        (
            "fn f(x:Option[Int])->Int\nensures result>=0\n{match x {Some(v)=>v, None=>0}}",
            "postcondition",
        ),
        (
            "fn f(x:Option[Int])->Int\nensures result>=0\n{match x {Some(v) if 1/v>0=>1, _=>0}}",
            "zero divisor",
        ),
        (
            "fn f(x:Option[Int])->Int\nensures result>=0\n{match x {Some(v) if v>0=>v+1, _=>0}}",
            "overflow",
        ),
        (
            "fn f(x:Option[Int])->Int\nrequires x.is_some()\nensures result==x.unwrap_or(0)\n{x.unwrap_or(1/0)}",
            "zero divisor",
        ),
        (
            "enum Light{Red,Green}\nfn f(x:Light)->Light\nensures result==Green\n{x}",
            "postcondition",
        ),
        (
            "fn f(x:Result[Int,Bool])->Bool\nensures result == x.is_ok()\n{match x {Err(false)=>false,_=>true}}",
            "postcondition",
        ),
    ] {
        let out = run(src, &["prove"], false);
        assert!(!out.status.success());
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "disproven", "{src} {row}");
        assert_eq!(row["violations"][0]["kind"], kind, "{src} {row}");
        assert!(
            !row["counterexample"]["constructors"]
                .as_object()
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn unsupported_and_recursive_payloads_never_verify() {
    for src in [
        "fn f(a:String)->String\nensures result==a\n{a+\"\"}",
        "fn f(x:Option[F64])->Bool\nensures result\n{true}",
        "enum Rec { End, Next(Rec) }\nfn f(x:Rec)->Bool\nensures result\n{true}",
        "enum Rec[T] { End, Next(Rec[(T,T)]) }\nfn f(x:Rec[Int])->Bool\nensures result\n{true}",
    ] {
        let out = run(src, &["prove"], true);
        assert!(!out.status.success());
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "unknown", "{src} {row}");
        assert!(!row["reason"].as_str().unwrap().contains("Z3"));
    }
}
