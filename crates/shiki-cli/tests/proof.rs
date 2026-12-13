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
    // Constructed and mutated arrays are modelled (ADR 0083); what remains
    // outside the subset fails closed with a specific reason.
    for (src, reason) in [
        (
            "fn f(a:Array[String])->Int\nensures result>=0\n{let mut b=a\nb=b.push(\"x\")\nb.len()}",
            "only Int and Bool array elements",
        ),
        (
            "fn f(a:Array[Int],b:Array[Int])->Bool\nensures result\n{a==b}",
            "array equality is unsupported",
        ),
        (
            "fn f(a:Array[Int])->Int\nensures result>=0\n{match a.slice(0,1) {Some(s)=>s.len(), None=>0}}",
            "a slice must be unwrapped",
        ),
        (
            "fn f(a:Array[Int])->Option[Array[Int]]\nensures true\n{a.slice(0,1)}",
            "a slice must be unwrapped",
        ),
    ] {
        let out = run(src, &["prove"], true);
        assert!(!out.status.success());
        let report = result(&out);
        let row = &report["functions"][0];
        assert_eq!(row["status"], "unknown", "{src} {report}");
        assert!(row["reason"].as_str().unwrap().contains(reason), "{report}");
    }
    let out = run(
        "fn f(a:Array[Int])->Bool\nensures result\n{a.is_permutation_of(a)}",
        &["prove", "--proof-terms"],
        true,
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains("permutations are unsupported in proof terms")
    );
    let out = run(
        "fn f(a:Array[Int])->Array[Int]\nensures result.len()==a.len()+1\n{a.push(0)}",
        &["prove", "--proof-terms"],
        true,
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains("array construction is unsupported in proof terms")
    );
}

/// Arrays built and rewritten by the program, and permutations (ADR 0083).
const ARRAY_OK: &[&str] = &[
    include_str!("../../../examples/prove-arrays.shiki"),
    // Value semantics: writing through the copy leaves the parameter alone.
    "fn f(xs:Array[Int])->Int\nrequires xs.len()>0\nensures result==xs[0]\n{let mut ys=xs\nys[0]=ys[0]/2+1\nxs[0]}",
    "fn f(xs:Array[Int],i:Int,v:Int)->Array[Int]\nrequires 0<=i && i<xs.len()\nensures result.len()==xs.len() && result[i]==v\nensures forall k: Int :: 0<=k && k<xs.len() && k!=i ==> result[k]==xs[k]\n{let mut ys=xs\nys[i]=v\nys}",
    "fn f(b:Bool)->Array[Int]\nensures result.len()==2 && result[1]==7\n{let mut xs=[1,2]\nif b {xs[0]=5} else {xs=[0,0]}\nxs[1]=7\nxs}",
    "fn f()->Array[Bool]\nensures result.len()==3 && !result[1] && result.is_permutation_of([true,true,false])\n{[true,false,true]}",
    "fn f(a:Array[Int],b:Array[Int])->Array[Int]\nensures result.len()==a.len()+b.len()\nensures result.is_permutation_of(b.concat(a))\nensures forall k: Int :: 0<=k && k<a.len() ==> result[k]==a[k]\n{a.concat(b)}",
    "fn f(a:Array[Int],i:Int)->Bool\nrequires 0<=i && i<=a.len()\nensures result\n{a.slice(0,i).unwrap().concat(a.slice(i,a.len()).unwrap()).is_permutation_of(a)}",
    "fn f(a:Array[Int],i:Int)->Bool\nensures result == (0<=i && i<=a.len())\n{a.slice(0,i).is_some()}",
    "fn f(xs:Array[Int],i:Int,j:Int)->Array[Int]\nrequires 0<=i && i<xs.len() && 0<=j && j<xs.len()\nensures result.is_permutation_of(xs)\n{let mut ys=xs\nlet t=ys[i]\nys[i]=ys[j]\nys[j]=t\nys}",
    "fn grow(a:Array[Int])->Array[Int]\nensures result.len()==a.len()+1 && result.is_permutation_of(a.push(0))\n{a.push(0)}\nfn f(a:Array[Int])->Array[Int]\nensures result.len()==a.len()+2\n{grow(grow(a))}",
    "fn f(n:Int)->Array[Int]\nrequires n>=0 && n<100\nensures result.len()==n\nensures forall k: Int :: 0<=k && k<n ==> result[k]==k\n{let mut out=[]\nfor i in 0..<n\ninvariant out.len()==i\ninvariant forall k: Int :: 0<=k && k<i ==> out[k]==k\n{out=out.push(i)}\nout}",
    "fn f(xs:Array[Int])->Array[Int]\nensures result.len()<=xs.len()\nensures forall k: Int :: 0<=k && k<result.len() ==> result[k]>0\n{let mut out=[]\nfor i in 0..<xs.len()\ninvariant out.len()<=i\ninvariant forall k: Int :: 0<=k && k<out.len() ==> out[k]>0\n{if xs[i]>0 {out=out.push(xs[i])}}\nout}",
    "fn f()->Int\nensures result==3\n{let mut a=[1]\na[{a[0]=2\n0}]+=1\na[0]}",
];

/// Wrong array programs: never `proven`, each with the violated obligation.
const ARRAY_BAD: &[(&str, &str)] = &[
    (
        "fn f(xs:Array[Int])->Array[Int]\nensures result.len()==xs.len()\n{let n=xs.len()\nlet mut out=[]\nlet mut i=0\nwhile i<n\ninvariant 0<=i && i<=n && out.len()==i\ndecreases n-i\n{out=out.push(xs[n-i])\ni+=1}\nout}",
        "array bounds",
    ),
    (
        "fn f(xs:Array[Int])->Array[Int]\nensures result.is_permutation_of(xs)\n{let mut ys=xs\nif ys.len()>1 {ys[0]=ys[1]}\nys}",
        "postcondition",
    ),
    (
        "fn f(xs:Array[Int])->Array[Int]\nensures result.len()==xs.len()\nensures forall k: Int :: 0<=k && k+1<result.len() ==> result[k]<=result[k+1]\n{let mut ys=xs\nlet mut i=0\nwhile i<ys.len()-1\ninvariant 0<=i\ninvariant ys.len()==xs.len()\ndecreases ys.len()-i\n{if ys[i]>ys[i+1] {let t=ys[i]\nys[i]=ys[i+1]\nys[i+1]=t}\ni+=1}\nys}",
        "postcondition",
    ),
    (
        "fn f(xs:Array[Int])->Array[Int]\nensures result.len()==xs.len()\n{let mut ys=xs\nys[ys.len()]=0\nys}",
        "array bounds",
    ),
    (
        "fn f(xs:Array[Int])->Array[Int]\nensures result.len()==xs.len()\n{let mut ys=xs\nys[0]=1\nys}",
        "array bounds",
    ),
    (
        "fn f(xs:Array[Int],v:Int)->Array[Int]\nrequires xs.len()>0\n{let mut ys=xs\nys[0]={ys=[]\nv}\nys}",
        "array bounds",
    ),
    (
        "fn f(xs:Array[Int])->Array[Int]\nrequires xs.len()>0\n{let mut ys=xs\nys[0]+=1\nys}",
        "overflow",
    ),
    (
        "fn f(a:Array[Int],i:Int)->Array[Int]\nensures result.len()<=a.len()\n{a.slice(i,a.len()).unwrap()}",
        "slice bounds",
    ),
    (
        "fn f(xs:Array[Int])->Int\nrequires xs.len()>0\nensures result==xs[0]\n{let mut ys=xs\nys[0]=ys[0]/2+1\nys[0]}",
        "postcondition",
    ),
    (
        "fn f()->Bool\nensures result\n{[1,2,2].is_permutation_of([1,1,2])}",
        "postcondition",
    ),
    (
        "fn f(a:Array[Int],b:Array[Int])->Bool\nensures result\n{a.concat(b).is_permutation_of(b.concat(a).push(0))}",
        "postcondition",
    ),
    (
        "fn f(b:Bool)->Array[Int]\nensures result.len()==2\n{let mut xs=[1,2]\nif b {xs=[0]}\nxs}",
        "postcondition",
    ),
    (
        "fn f(xs:Array[Int])->Array[Int]\nensures result.len()==xs.len()\n{let mut out=[]\nfor x in xs\ninvariant out.len()<=xs.len()\n{out=out.push(x)}\nout}",
        "postcondition",
    ),
    (
        "fn grow(a:Array[Int])->Array[Int]\nensures result.len()==a.len()+1\n{a.push(0)}\nfn f(a:Array[Int])->Array[Int]\nensures result.is_permutation_of(a)\n{grow(a)}",
        "postcondition",
    ),
    (
        "fn f()\n{let mut a=[1]\na[{a[0]=2\n0}]+=1\nassert a[0]==2}",
        "assertion",
    ),
    (
        "fn f()->Array[Int] ensures result.len() >= 0\n{let mut a=[1]\na[{a=[]\n0}]=2\na}",
        "array bounds",
    ),
];

#[test]
#[ignore = "requires z3 (CI)"]
fn arrays_built_and_rewritten_by_the_program_verify_or_are_disproven() {
    for source in ARRAY_OK {
        let out = run(source, &["prove"], false);
        assert!(out.status.success(), "{source}: {}", result(&out));
    }
    for (src, kind) in ARRAY_BAD {
        let out = run(src, &["prove"], false);
        assert!(!out.status.success(), "{src}");
        let report = result(&out);
        let row = report["functions"].as_array().unwrap().last().unwrap();
        assert_eq!(row["status"], "disproven", "{src} {row}");
        assert!(
            row["violations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["kind"] == *kind),
            "{src} {row}"
        );
    }
}

/// One-line mutations of `examples/prove-arrays.shiki`: wrong programs.
const MUTATIONS: &[(&str, &str)] = &[
    // reverse: off by one (reads past the end), or copies the wrong end.
    ("out = out.push(xs[n - 1 - i])", "out = out.push(xs[n - i])"),
    ("out = out.push(xs[n - 1 - i])", "out = out.push(xs[i])"),
    ("out = out.push(xs[n - 1 - i])", "out = out.push(xs[0])"),
    // insertion_sort: a lost element, a reversed comparison, a skipped
    // swap half.
    ("a[j - 1] = t", "a[j - 1] = a[j]"),
    (
        "while j > 0 && a[j - 1] > a[j]",
        "while j > 0 && a[j - 1] < a[j]",
    ),
    ("      a[j] = a[j - 1]\n", "\n"),
    ("let mut a = xs", "let mut a = xs.push(0)"),
    // insert_sorted: drops an element, inserts a different value.
    (
        "concat(a.slice(lo, a.len()).unwrap())",
        "concat(a.slice(lo + 1, a.len()).unwrap_or([]))",
    ),
    (".push(x).concat", ".push(lo).concat"),
    (".push(x).concat", ".concat"),
];

#[test]
#[ignore = "requires z3 (CI)"]
fn broken_reverse_and_sort_are_never_proven() {
    // Each line replaces one line of the verified example; every mutation
    // must be disproven (a counterexample), never proven or unknown.
    let example = include_str!("../../../examples/prove-arrays.shiki");
    for (good, bad) in MUTATIONS {
        assert!(example.contains(good), "{good}");
        let source = example.replacen(good, bad, 1);
        let out = run(&source, &["prove"], false);
        assert!(!out.status.success(), "{bad}");
        let report = result(&out);
        assert!(
            report["functions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["status"] == "disproven"),
            "{bad} {report}"
        );
        assert!(
            report["functions"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["status"] != "unknown"),
            "{bad} {report}"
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
fn unsupported_and_nonregular_payloads_never_verify() {
    for src in [
        "fn f(a:String)->String\nensures result==a\n{a+\"\"}",
        "fn f(x:Option[F64])->Bool\nensures result\n{true}",
        "enum Rec { Next(Rec) }\nfn f(x:Rec)->Bool\nensures result\n{true}",
        "enum Rec { End, Next(Option[Rec]) }\nfn f(x:Rec)->Bool\nensures result\n{true}",
        "enum A { End, More(B) }\nenum B { Next(A) }\nfn f(x:A)->Bool\nensures result\n{true}",
        "enum Rec[T] { End, Next(Rec[(T,T)]) }\nfn f(x:Rec[Int])->Bool\nensures result\n{true}",
    ] {
        let out = run(src, &["prove"], true);
        assert!(!out.status.success());
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "unknown", "{src} {row}");
        assert!(!row["reason"].as_str().unwrap().contains("Z3"));
    }
}

#[test]
fn strict_checks_unannotated_functions_and_requires_progress() {
    for (src, reason) in [
        ("fn main() effects { Console } { println(1) }", "pure"),
        (
            "fn forever() { while true\ninvariant true\n{} }",
            "decreases",
        ),
        ("fn next(x:Int) -> Int { x + 1 }", "Z3"),
    ] {
        let out = run(src, &["check", "--profile", "strict"], true);
        assert!(!out.status.success());
        let res = result(&out);
        assert_eq!(res["status"], "unverified");
        assert!(
            res["functions"][0]["reason"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{res}"
        );
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn strict_proves_ieee_operations_and_rejects_unreachable_contracts_and_traps() {
    let strict = ["prove", "--profile", "strict"];
    for good in [
        "fn ident(x:Int)->Int {x}",
        "fn sign(x:F64)->F64\nrequires x.is_finite()\nensures result==x\n{-(-x)}",
        "fn zero()->Bool\nensures result\n{ -0.0 == 0.0 }",
        "fn round()->F64\nensures result!=0.3\n{0.1+0.2}",
    ] {
        let out = run(good, &strict, false);
        assert!(out.status.success(), "{:?}", result(&out));
        assert_eq!(result(&out)["profile"], "strict");
    }
    for (src, reason) in [
        ("fn next(x:Int) -> Int {x+1}", "overflow"),
        ("fn f(x:F64)->F64\nensures result==x\n{x}", "postcondition"),
        ("fn f()->F64 {1.0/0.0}", "floating zero divisor"),
        (
            "fn main(){while 1.0/0.0 < 0.0\ninvariant true\ndecreases 0\n{}}",
            "floating zero divisor",
        ),
        ("fn f()->F64 {1e308 * 2.0}", "non-finite floating value"),
        ("fn f()->F64 {1e-300 * 1e-300}", "floating underflow"),
    ] {
        let out = run(src, &strict, false);
        assert!(!out.status.success());
        let row = &result(&out)["functions"][0];
        assert_eq!(row["violations"][0]["kind"], reason, "{row}");
    }
    let out = run("fn f(x:Int)->Int\nrequires x>x\n{x+1}", &strict, false);
    assert!(!out.status.success());
    assert_eq!(result(&out)["functions"][0]["status"], "inconsistent");
    let out = run(
        "fn f()->Bool\nensures result\n{let n=0.0/0.0\nn!=n}",
        &["prove"],
        false,
    );
    assert!(out.status.success(), "{:?}", result(&out));
}

#[test]
#[ignore = "requires z3 (CI)"]
fn certificates_recompute_the_solver_obligations_and_bind_every_source() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("main.shiki");
    let dep = dir.path().join("dep.shiki");
    let cert = dir.path().join("proof.json");
    fs::write(
        &dep,
        "pub fn twice(x:Int)->Int\nrequires x>=0 && x<=100\n{x+x}",
    )
    .unwrap();
    fs::write(&src, "import dep\nfn go()->Int { dep.twice(21) }").unwrap();
    let solve = |arg: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.arg("prove")
            .arg(&src)
            .args(["--profile", "strict", arg]);
        if arg == "--certificate" {
            cmd.arg(&cert);
        }
        cmd.output().unwrap()
    };
    let out = solve("--emit-certificate");
    assert!(out.status.success(), "{out:?}");
    let mut value = result(&out);
    assert_eq!(value["trust"], "solver-trusted");
    assert_eq!(value["sources"].as_array().unwrap().len(), 2);
    fs::write(&cert, &out.stdout).unwrap();
    assert!(solve("--certificate").status.success());
    value["queries"][0]["smtlib"] = Value::from("(check-sat)");
    fs::write(&cert, value.to_string()).unwrap();
    assert!(!solve("--certificate").status.success());
    fs::write(&cert, &out.stdout).unwrap();
    fs::write(&dep, format!("{}\n", fs::read_to_string(&dep).unwrap())).unwrap();
    assert!(!solve("--certificate").status.success());
}

#[test]
fn dependent_matrix_bounds_follow_each_axis_and_survive_substitution() {
    let source = include_str!("../../../examples/strict.shiki");
    let apply =
        "theorem useCell(x: Matrix[Nat, 2, 3], p: Fin[2], q: Fin[3]): x[p,q] == x[p,q] by { simp }";
    let good = format!(
        "{source}\n{apply}\ntheorem again(n:Nat, m:Nat, a:Matrix[Nat,n,m],i:Fin[n],j:Fin[m]): a[i,j]+m==m+a[i,j] by {{apply cell(n,m,a,i,j)}}"
    );
    let out = run(&good, &["check"], true);
    assert!(out.status.success(), "{out:?}");
    for bad in [
        apply.replace("Fin[3]", "Fin[2]"),
        apply.replace("p,q", "q,p"),
        apply.replace("== x[p,q]", "== x[p,p]"),
    ] {
        let out = run(&bad, &["check"], true);
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("SHK-K001"),
            "{out:?}"
        );
    }
}

#[test]
fn ordinary_profiles_keep_runtime_checks_and_cannot_bypass_proof_dispatch() {
    for profile in ["typed", "checked"] {
        let src = "fn fail(x:Int)\nrequires x>0\n{}\nfn main(){fail(0)}";
        assert!(
            run(src, &["check", "--profile", profile], true)
                .status
                .success()
        );
        let out = run(src, &["run", "--profile", profile], true);
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
            "SHK-R004"
        );
        for args in [
            vec!["prove", "--profile", profile],
            vec!["check", "--profile", profile, "--profile", "strict"],
        ] {
            assert_eq!(run(src, &args, true).status.code(), Some(2));
        }
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn recursive_enums_use_finite_values_and_check_nested_payloads() {
    let example = include_str!("../../../examples/recursive-adt.shiki");
    let out = run(example, &["prove", "--profile", "strict"], false);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(result(&out)["trust"], "solver-trusted");
    let list = "enum List[T] { Nil, Cons(T,List[T]) }\n";
    for src in [
        "fn tail(x:List[Int])->List[Int]\nensures result==Nil || result!=x\n{match x { Nil=>Nil, Cons(_,xs)=>xs }}",
        "fn second(x:List[Int])->Int\nensures result>=Int.MIN && result<=Int.MAX\n{match x {Cons(_,Cons(v,_))=>v,_=>0}}",
        "enum Tree { Leaf(Option[Int]), Branch(Tree,Tree) }\nfn copy(t:Tree)->Tree\nensures result==t\n{match t { Leaf(v)=>Leaf(v), Branch(a,b)=>Branch(a,b) }}",
        "fn read(x:List[Int],n:Int)->Int\nrequires n>=0\ndecreases n\nensures result>=0\n{match x { Cons(_,xs) if n>0=>read(xs,n-1), Cons(v,_) if v>0=>v, _=>0 }}",
    ] {
        let out = run(
            &format!("{list}{src}"),
            &["prove", "--profile", "strict"],
            false,
        );
        assert!(out.status.success(), "{src}: {out:?}");
    }
    for (body, kind) in [("v", "postcondition"), ("v+1", "overflow")] {
        let goal = if kind == "overflow" {
            "true"
        } else {
            "result>=0"
        };
        let src = format!(
            "{list}fn bad(x:List[Int])->Int\nensures {goal}\n{{match x {{Cons(_,Cons(v,_))=>{body},_=>0}}}}"
        );
        let out = run(&src, &["prove"], false);
        assert!(!out.status.success());
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "disproven", "{row}");
        assert!(
            row["violations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["kind"] == kind),
            "{row}"
        );
        assert_eq!(row["counterexample"]["constructors"]["c0_1"], "Cons");
    }
}

const MUTUAL: &str = include_str!("../../../examples/mutual-contracts.shiki");

#[test]
#[ignore = "requires z3 (CI)"]
fn mutable_joins_keep_side_effects_only_on_the_paths_that_execute_them() {
    for source in [
        MUTUAL,
        "fn f(b:Bool)->Int\nensures result==if b {1} else {0}\n{let mut n=0; if b {n+=1}; n}",
        "fn f(b:Bool)->Int\nensures result==if b {2} else {3}\n{let mut n=0; let x=b && {n=2; true}; let y=b || {n=3; false}; n}",
        "fn f(b:Bool)->Int\nensures result==if b {3} else {2}\n{let mut n=0; match b {true if {n=1;false}=>{n=99},_=>{n+=2}}; n}",
        "fn f(x:Option[Int])->Int\nensures result==if x.is_some() {2} else {3}\n{let mut n=2; match x {Some(n)=>{},None=>{n=3}}; n}",
        "fn f(b:Bool,x:Int)->Int\nensures result==if b {x} else {1}\n{let mut n=0; if b {n=x} else {n+=1}; n}",
    ] {
        let out = run(source, &["prove", "--profile", "strict"], false);
        assert!(out.status.success(), "{source}: {out:?}");
    }
    for (source, kind) in [
        (
            "fn bad(b:Bool)->Int\nensures result>=0\n{let mut x=0; if b {x= -1}; x}",
            "postcondition",
        ),
        (
            "fn bad(b:Bool)->Int\nensures result==0\n{let mut x=0; match b {true=>{x=1},_=>{}}; x}",
            "postcondition",
        ),
        (
            "fn bad(b:Bool)->Int\nensures result==1\n{let mut x=0; if b {x=Int.MAX}; x+=1; x}",
            "overflow",
        ),
    ] {
        let out = run(source, &["prove"], false);
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "disproven", "{row}");
        assert!(
            row["violations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["kind"] == kind)
        );
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn mutual_induction_checks_decrease_preconditions_and_the_other_body() {
    for (src, kind) in [
        (
            MUTUAL.replacen("count_b(n - 1)", "count_b(n)", 1),
            "recursive decreases",
        ),
        (
            MUTUAL.replacen("count_b(n - 1)", "count_b(n - 2)", 1),
            "recursive precondition",
        ),
    ] {
        let out = run(&src, &["prove"], false);
        let report = result(&out);
        let rows = &report["functions"];
        assert_eq!(rows[0]["violations"][0]["kind"], kind, "{report}");
        assert_eq!(rows[1]["status"], "unknown");
        assert_eq!(rows[1]["dependency"], "count_a");
    }
    let wrong = MUTUAL.replace("count_a(n - 1) + 1", "count_a(n - 1)");
    let out = run(&wrong, &["prove", "--profile", "strict"], false);
    let report = result(&out);
    assert_eq!(report["functions"][1]["status"], "disproven", "{report}");
    assert_eq!(report["functions"][0]["status"], "unknown");
    assert!(
        !run(&wrong, &["prove", "--proof-terms"], true)
            .status
            .success()
    );
    for bad in [
        MUTUAL.replacen("decreases n", "", 1),
        MUTUAL.replacen("ensures result == n", "", 1),
        MUTUAL.replacen("ensures result == n", "ensures result == count_b(n)", 1),
    ] {
        let out = run(&bad, &["prove"], true);
        assert!(!out.status.success());
        for row in &result(&out)["functions"].as_array().unwrap()[..2] {
            assert_eq!(row["status"], "unknown", "{row}");
            assert!(!row["reason"].as_str().unwrap().contains("Z3"));
        }
    }
}

const IEEE: &str = include_str!("../../../examples/ieee-rounding.shiki");

#[test]
fn explicit_rounding_preserves_runtime_semantics_and_rejects_invalid_modes() {
    let src =
        format!("{IEEE}\nfn main() {{ assert root()==3.0; assert rounded(); assert remainder() }}");
    let out = run(&src, &["run"], true);
    assert!(out.status.success(), "{out:?}");
    for (expr, code) in [
        ("1.to_f64_round(\"invalid\")", "SHK-R004"),
        ("(0.0 / 0.0).to_int_round(\"RTZ\")", "SHK-R001"),
        ("Int.MAX.to_f64().to_int_round(\"RTN\")", "SHK-R001"),
    ] {
        let out = run(&format!("fn main() {{ let x = {expr} }}"), &["run"], true);
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
            code
        );
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn ieee_square_root_remainder_and_conversions_have_counterexamples() {
    for (src, kind) in [
        ("fn f()->F64{ (-1.0).sqrt() }", "negative square root"),
        ("fn f()->F64 { 1.0 % 0.0 }", "floating zero divisor"),
        (
            "fn f()->Int { 9223372036854775808.0.to_int_round(\"RTZ\") }",
            "floating conversion out of range",
        ),
        (
            "fn f()->F64 { 1.to_f64_round(\"bogus\") }",
            "invalid rounding mode",
        ),
        (
            "fn f()->Int\nensures result==3\n{ 2.5.to_int_round(\"RNE\") }",
            "postcondition",
        ),
    ] {
        let out = run(src, &["prove", "--profile", "strict"], false);
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "disproven", "{row}");
        assert_eq!(row["violations"][0]["kind"], kind, "{row}");
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn strict_recursive_and_ieee_certificates_are_recomputed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("strict.json");
    let src = format!("{MUTUAL}\n{IEEE}");
    let out = run(
        &src,
        &["prove", "--profile", "strict", "--emit-certificate"],
        false,
    );
    assert!(out.status.success(), "{out:?}");
    fs::write(&path, &out.stdout).unwrap();
    let replay = |s: &str| {
        run(
            s,
            &[
                "prove",
                "--profile",
                "strict",
                "--certificate",
                path.to_str().unwrap(),
            ],
            false,
        )
    };
    let verified = replay(&src);
    assert!(verified.status.success(), "{verified:?}");
    assert_eq!(result(&verified)["certificateReplayed"], true);
    assert!(
        !replay(&src.replace("count_a(n - 1) + 1", "count_a(n - 1)"))
            .status
            .success()
    );
}

#[test]
#[ignore = "requires z3 (CI)"]
fn symbolic_float_inputs_are_constrained_before_conversion() {
    let src = r#"
        fn root(x:F64) -> F64
        requires x == 16.0
        ensures result == 4.0
        { x.sqrt() }

        fn cast(n:Int) -> F64
        requires n == 9007199254740993
        ensures result == 9007199254740994.0
        { n.to_f64_round("RNA") }

        fn bits(n:F64) -> Int
        requires n == -3.5
        ensures result == -4
        { n.to_int_round("RNE") }
    "#;
    let out = run(
        src,
        &["prove", "--profile", "strict", "--timeout-ms", "10000"],
        false,
    );
    assert!(out.status.success(), "{out:?}");
    let bad = run(
        &src.replace("16.0", "-1.0"),
        &["prove", "--profile", "strict", "--timeout-ms", "10000"],
        false,
    );
    let report = result(&bad);
    assert_eq!(
        report["functions"][0]["violations"][0]["kind"],
        "negative square root"
    );
    assert!(report["functions"][0]["counterexample"]["model"].is_string());
}

#[test]
fn if_let_proves_as_match_and_unmodeled_constructs_report_byte_ranges() {
    let checked = r#"
        fn get(x:Option[Int])->Int
        ensures result == x.unwrap_or(0)
        { if let Some(n)=x { n } else { 0 } }
        fn update(x:Option[Int])->Int
        ensures result == x.unwrap_or(0)
        { let mut y=0; if let Some(n)=x { y=n }; y }
    "#;
    if Command::new("z3").arg("--version").output().is_ok() {
        let out = run(checked, &["prove", "--profile", "strict"], false);
        assert!(out.status.success(), "{}", result(&out));
        for row in result(&out)["functions"].as_array().unwrap() {
            assert_eq!(row["status"], "proven");
        }
    }
    for (expression, reason) in [
        ("loop { break 1 }", "loop"),
        ("while let Some(n)=x { break }", "while let"),
        ("2 ** 3", "exponentiation"),
        ("x.unwrap()", "Option"),
        ("x.map(fn(n:Int){n+1})", "Option"),
    ] {
        let src = format!("// 式\nfn f(x:Option[Int]){{ {expression}; assert true }}");
        let out = run(&src, &["prove", "--profile", "strict"], true);
        assert!(!out.status.success());
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "unknown", "{row}");
        assert!(row["reason"].as_str().unwrap().contains(reason), "{row}");
        let span = &row["span"];
        let start = src.find(expression).unwrap();
        assert_eq!(
            span,
            &serde_json::json!({"file":0,"startByte":start,"endByte":start+expression.len()})
        );
    }
}

#[test]
#[ignore = "requires Z3"]
fn quotient_interval_requires_a_finite_positive_divisor_and_keeps_ieee_counterexamples() {
    let soc = "fn soc(remaining:F64, nominal:F64)->F64\nrequires nominal.is_finite() && nominal>0.0 && remaining>=0.0 && remaining<=nominal\nensures result>=0.0 && result<=1.0\n{remaining/nominal}";
    let row = |args: &[&str], src: &str| result(&run(src, args, false))["functions"][0].clone();
    let good = row(&["prove"], soc);
    assert_eq!(good["status"], "proven", "{good}");
    assert_eq!(good["method"], "ieee754-interval");
    let bad = row(
        &["prove"],
        "fn bad(x:F64)->F64\nrequires x>0.0 && !x.is_finite()\nensures result>=0.0\n{x/x}",
    );
    assert_eq!(bad["status"], "disproven", "{bad}");
    assert!(bad["counterexample"].is_object());
    let short = row(&["prove", "--timeout-ms", "0"], soc);
    let closed = row(
        &["prove", "--timeout-ms", "0"],
        "fn f()->Bool\nensures result\n{1.0<2.0}",
    );
    assert!(closed["reason"].as_str().unwrap().contains("--timeout-ms"));
    assert_eq!(short["status"], "timeout");
    assert!(short["reason"].as_str().unwrap().contains("--timeout-ms"));
}

#[test]
#[ignore = "requires z3 (CI)"]
fn quantifiers_for_loops_early_return_and_break_are_verified() {
    let out = run(
        include_str!("../../../examples/quantifiers.shiki"),
        &["prove"],
        false,
    );
    assert!(out.status.success(), "{}", result(&out));
    for row in result(&out)["functions"].as_array().unwrap() {
        assert!(
            matches!(row["status"].as_str(), Some("proven" | "typed")),
            "{row}"
        );
    }
    for (src, kind) in [
        // Without sortedness the search invariant is not preserved.
        (
            "fn s(a:Array[Int],x:Int)->Int\nrequires a.len()<1000000\nensures result == -1 ==> forall i: Int :: 0<=i && i<a.len() ==> a[i]!=x\n{let mut lo=0\nlet mut hi=a.len()\nwhile lo<hi\ninvariant 0<=lo && lo<=hi && hi<=a.len()\ninvariant forall i: Int :: 0<=i && i<lo ==> a[i]<x\ninvariant forall i: Int :: hi<=i && i<a.len() ==> a[i]>x\ndecreases hi-lo\n{let mid=lo+(hi-lo)/2\nif a[mid]<x {lo=mid+1} else if a[mid]>x {hi=mid} else {return mid}}\n-1}",
            "invariant preservation",
        ),
        // Every value of i must index the array.
        (
            "fn f(a:Array[Int])->Bool\nrequires forall i: Int :: a[i]>=0\n{true}",
            "array bounds",
        ),
        (
            "fn f(n:Int)\nrequires n>=0\n{let mut s=0\nfor i in 0..<n\ninvariant s==i\n{s=0}}",
            "invariant preservation",
        ),
        (
            "fn f(n:Int)\n{for i in 0..<n\ninvariant i>0\n{}}",
            "invariant initialization",
        ),
        (
            "fn f(n:Int)->Int\nrequires n>=0\nensures result>0\n{for i in 0..<n {if i==3 {return i-3}}\n1}",
            "postcondition",
        ),
        (
            "fn f(a:Array[Int])->Int\nensures result==a.len()\n{let mut c=0\nfor i in 0..<a.len()\ninvariant c==i\n{if a[i]<0 {break}\nc+=1}\nc}",
            "postcondition",
        ),
        (
            "fn f(a:Array[Int])->Int\nrequires a.len()>0\nensures exists i: Int :: 0<=i && i<a.len() && a[i]==result\n{0}",
            "postcondition",
        ),
    ] {
        let out = run(src, &["prove"], false);
        assert!(!out.status.success());
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "disproven", "{src} {row}");
        assert_eq!(row["violations"][0]["kind"], kind, "{src} {row}");
    }
    // % keeps its remainder meaning inside a quantifier, and a body that
    // always returns checks its postcondition at the return.
    for src in [
        "fn g(i:Int)->Bool\nensures forall k: Int :: k==5 ==> k%2==1\n{true}",
        "fn h()->Int\nensures result==1\n{return 1}",
    ] {
        let out = run(src, &["prove"], false);
        assert!(out.status.success(), "{src} {}", result(&out));
    }
    let out = run(
        "fn h()->Int\nensures result==2\n{return 1}",
        &["prove"],
        false,
    );
    assert_eq!(
        result(&out)["functions"][0]["violations"][0]["kind"],
        "postcondition"
    );
    // A caller with an early return in its callee uses the callee's contract.
    let src = "fn pick(n:Int)->Int\nensures result>=0\n{if n<0 {return 0}\nn}\nfn use_it(n:Int)->Int\nensures result>=0\n{pick(n)}";
    let out = run(src, &["prove"], false);
    assert!(out.status.success(), "{}", result(&out));
    let out = run(
        include_str!("../../../examples/quantifiers.shiki"),
        &["prove", "--proof-terms"],
        false,
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("quantifiers are unsupported in proof terms")
    );
}

const GHOST: &str = include_str!("../../../examples/ghost-functions.shiki");
const SUM_TO: &str =
    "ghost fn sum_to(n:Int)->Int\nrequires n>=0\ndecreases n\n{if n==0 {0} else {sum_to(n-1)+n}}\n";
const SUM: &str = "ghost fn sum(a:Array[Int],n:Int)->Int\nrequires 0<=n && n<=a.len()\ndecreases n\n{if n==0 {0} else {sum(a,n-1)+a[n-1]}}\n";

#[test]
#[ignore = "requires z3 (CI)"]
fn ghost_functions_prove_recursive_specifications_and_calls_in_quantifiers() {
    let out = run(GHOST, &["prove"], false);
    assert!(out.status.success(), "{}", result(&out));
    for row in result(&out)["functions"].as_array().unwrap() {
        assert!(
            matches!(row["status"].as_str(), Some("proven" | "typed")),
            "{row}"
        );
    }
    for src in [
        // Monotonicity by induction: a recursive lemma whose postcondition
        // calls a ghost fn on the bound variable.
        format!(
            "{SUM_TO}fn mono(n:Int)\nrequires n>=0\ndecreases n\nensures forall k: Int :: 0 <= k && k <= n ==> sum_to(k) <= sum_to(n)\n{{if n>0 {{mono(n-1)}}}}"
        ),
        // A non-recursive runtime function is inlined inside a quantifier.
        "fn double(x:Int)->Int {x*2}\nfn f(n:Int)->Bool\nensures forall k: Int :: 0<=k && k<n ==> double(k)==k+k\n{true}".into(),
        // Calls over an outer bound variable inside a nested quantifier.
        format!(
            "{SUM_TO}ghost fn mono(n:Int)->Bool\nrequires n>=0\ndecreases n\nensures result\nensures forall k: Int :: 0<=k && k<=n ==> sum_to(k)<=sum_to(n)\n{{n==0 || mono(n-1)}}\nfn f(n:Int)->Bool\nrequires n>=0\nensures forall i: Int :: forall j: Int :: 0<=i && i<=j && j<=n ==> mono(j) && sum_to(i)<=sum_to(j)\n{{true}}"
        ),
        "fn f(a:Array[Int])->Bool\nrequires forall i: Int :: forall j: Int :: 0<=i && i<j && j<a.len() ==> a[i]<a[j]\nensures a.len()>=3 ==> a[0]<a[2]\n{true}".into(),
        // IEEE 754 division in a ghost definition.
        "ghost fn half(x:F64)->F64 {x/2.0}\nfn f(x:F64)->F64\nrequires x>=0.0 && x<=100.0\nensures result==half(x)\n{x/2.0}".into(),
        // Ghost results, Unit lemmas, constants and algebraic parameters.
        format!(
            "ghost fn limit()->Int {{100}}\n{SUM_TO}ghost fn grows(n:Int)\nrequires n>=0\ndecreases n\nensures forall k: Int :: 0<=k && k<=n ==> sum_to(k)<=sum_to(n)\n{{if n>0 {{grows(n-1)}}}}\nghost fn value(x:Option[Int])->Int {{match x {{Some(v)=>v, None=>0}}}}\nfn pick(x:Option[Int])->Int\nensures result==value(x) && value(None)<limit()\n{{match x {{Some(v)=>v, None=>0}}}}"
        ),
    ] {
        let out = run(&src, &["prove"], false);
        assert!(out.status.success(), "{src}: {}", result(&out));
    }
    // A wrong specification reports the violated obligation and the values
    // of the ghost calls in the counterexample.
    let wrong = format!(
        "{SUM}fn wrong(a:Array[Int])->Int\nrequires a.len()<=3\nensures result==sum(a,a.len())\n{{if a.len()==0 {{0}} else {{a[0]}}}}"
    );
    let out = run(&wrong, &["prove"], false);
    assert!(!out.status.success());
    let report = result(&out);
    let row = &report["functions"][1];
    assert_eq!(row["status"], "disproven", "{row}");
    assert_eq!(row["violations"][0]["kind"], "postcondition", "{row}");
    let call = &row["counterexample"]["calls"][0];
    assert_eq!(call["function"], "sum", "{row}");
    assert_eq!(call["startByte"], wrong.find("sum(a,a.len())").unwrap());
    assert!(call["value"].is_string(), "{row}");
    for (src, kind) in [
        (
            format!("{SUM_TO}fn f(n:Int)->Int\nensures result==sum_to(n)\n{{0}}"),
            "callee precondition",
        ),
        (
            // Every value of k reaching the call must satisfy n >= 0.
            format!(
                "{SUM_TO}fn f(n:Int)->Bool\nrequires n>=0\nensures forall k: Int :: k<=n ==> sum_to(k)<=sum_to(n)\n{{true}}"
            ),
            "callee precondition",
        ),
        (
            format!(
                "{SUM_TO}fn f(n:Int)->Int\nrequires 0<=n && n<=10\nensures forall k: Int :: 0<=k && k<=n ==> sum_to(k)<=50\n{{0}}"
            ),
            "postcondition",
        ),
        (
            format!(
                "{SUM}fn total(a:Array[Int])->Int\nrequires a.len()<=1000\nensures result==sum(a,a.len())\n{{let mut s=0\nfor (i,x) in a.iter().enumerate()\ninvariant s==sum(a,i)\n{{s+=x}}\ns}}"
            ),
            "overflow",
        ),
    ] {
        let out = run(&src, &["prove"], false);
        assert!(!out.status.success());
        let report = result(&out);
        let row = report["functions"].as_array().unwrap().last().unwrap();
        assert_eq!(row["status"], "disproven", "{src} {row}");
        assert_eq!(row["violations"][0]["kind"], kind, "{src} {row}");
        assert!(row["counterexample"]["model"].is_string());
    }
    // A measure that does not decrease is refuted. A caller is never proven
    // from the inconsistent definition of a non-terminating ghost fn.
    let src = "ghost fn bad(n:Int)->Int\nrequires n>=0\ndecreases n\n{bad(n)+1}\nfn f(n:Int)->Int\nrequires n>=0\nensures result==bad(n)\n{0}";
    let out = run(src, &["prove"], false);
    assert!(!out.status.success());
    let report = result(&out);
    let rows = &report["functions"];
    assert_eq!(rows[0]["status"], "disproven", "{report}");
    assert_eq!(rows[0]["violations"][0]["kind"], "recursive decreases");
    assert_eq!(rows[1]["status"], "unknown", "{report}");
    assert_eq!(rows[1]["dependency"], "bad");
    // Nor from a ghost fn whose recursion inside a quantifier is unsupported.
    let src = "ghost fn bad(n:Int)->Bool\nrequires n>=0\ndecreases n\nensures result\n{n==0 || forall k: Int :: 0<=k && k<n ==> (bad(k) && bad(n+1))}\nfn f(n:Int)->Bool\nrequires n>=0\nensures bad(n)\n{true}";
    let report = result(&run(src, &["prove"], false));
    let rows = &report["functions"];
    assert_eq!(rows[0]["status"], "unknown", "{report}");
    assert_eq!(rows[1]["status"], "unknown", "{report}");
    assert_eq!(rows[1]["dependency"], "bad", "{report}");
    // A false postcondition is never used as an axiom by a proof.
    let src = "ghost fn big(n:Int)->Int\nensures result>100\n{n}\nfn f(n:Int)->Bool\nensures big(n)>100\n{true}";
    let report = result(&run(src, &["prove"], false));
    assert_eq!(report["functions"][0]["status"], "disproven", "{report}");
    assert_eq!(report["functions"][1]["status"], "unknown", "{report}");
    // Each ghost fn proves its mutual induction against the other.
    let broken = GHOST.replace(
        "ensures result == (n % 2 == 1)",
        "ensures result == (n % 2 == 0)",
    );
    let report = result(&run(&broken, &["prove"], false));
    let odd = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["function"] == "odd")
        .unwrap();
    assert_eq!(odd["status"], "disproven", "{report}");
}

#[test]
fn ghost_function_diagnostics_need_no_solver() {
    for (src, code) in [
        ("ghost fn f(x:Int)->Int effects { Console } {x}", "SHK-E001"),
        (
            "ghost fn f(n:Int)->Int {if n==0 {0} else {f(n-1)}}",
            "SHK-T005",
        ),
        (
            &format!("{SUM_TO}fn main() {{ let x = sum_to(3) }}"),
            "SHK-T005",
        ),
        (
            "fn g(n:Int)->Int {n}\nghost fn f(n:Int)->Int {g(n)}",
            "SHK-T005",
        ),
        ("ghost async fn f() effects { Async } {}", "SHK-P001"),
    ] {
        let out = run(src, &["check"], true);
        assert!(!out.status.success(), "{src}");
        let error = serde_json::from_slice::<Value>(&out.stderr)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
        assert_eq!(error["code"], code, "{src} {error}");
    }
    for (src, reason) in [
        (
            "fn r(n:Int)->Int\nrequires n>=0\ndecreases n\nensures result>=0\n{if n==0 {0} else {r(n-1)}}\nfn f(n:Int)->Bool\nensures forall k: Int :: 0<=k ==> r(k)>=0\n{true}",
            "use a ghost fn",
        ),
        (
            "ghost fn f(n:Int)->Int\nrequires n>=0 && (n==0 || f(n-1)>=0)\ndecreases n\n{if n==0 {0} else {f(n-1)+1}}",
            "own recursive component",
        ),
        (
            // The induction hypothesis of a call is never assumed inside a
            // quantifier, so bad(n + 1) cannot hide behind it.
            "ghost fn bad(n:Int)->Bool\nrequires n>=0\ndecreases n\nensures result\n{n==0 || forall k: Int :: 0<=k && k<n ==> (bad(k) && bad(n+1))}",
            "recursive ghost calls inside quantifiers are unsupported",
        ),
    ] {
        let out = run(src, &["prove"], true);
        assert!(!out.status.success());
        let report = result(&out);
        let row = report["functions"].as_array().unwrap().last().unwrap();
        assert_eq!(row["status"], "unknown", "{report}");
        assert!(row["reason"].as_str().unwrap().contains(reason), "{report}");
    }
    let out = run(GHOST, &["prove", "--proof-terms"], true);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains("ghost functions are unsupported in proof terms")
    );
}

const RECORDS: &str = "struct Point { x: Int, y: Int }
struct Segment { from: Point, to: Point, tag: Int }
";

#[test]
#[ignore = "requires z3 (CI)"]
fn field_assignments_and_struct_updates_rebuild_the_record() {
    for body in [
        "fn f(p: Point, dx: Int) -> Point\nrequires dx > 0 && p.x < 1000 && dx < 1000\nensures result.x > p.x && result.y == p.y\n{let mut q = p\nq.x += dx\nq}",
        "fn f(s: Segment) -> Segment\nrequires s.to.x < 100\nensures result.to.x == s.to.x + 1 && result.from == s.from && result.tag == 7\n{let mut t = s\nt.to.x = t.to.x + 1\nt.tag = 7\nt}",
        "fn f(s: Segment, tag: Int) -> Segment\nensures result.tag == tag && result.from == s.from && result.to == s.to\n{Segment { tag: tag, ..s }}",
        "fn f(p: Point) -> Int\nensures result == p.x\n{let mut q = p\nlet before = q\nq.x = 0\nbefore.x}",
        "fn f() -> Int\nensures result == 2\n{let mut p = Point { x: 0, y: 1 }\np.x = { p.y = 2\n10 }\np.y}",
    ] {
        let src = format!("{RECORDS}{body}");
        let out = run(&src, &["prove"], false);
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "proven", "{body} {row}");
    }
    for (body, kind) in [
        (
            "fn f(p: Point) -> Point\nensures result.y == p.y\n{let mut q = p\nq.y = 0\nq}",
            "postcondition",
        ),
        (
            "fn f(p: Point) -> Point\nensures result.x >= p.x\n{let mut q = p\nq.x += 1\nq}",
            "overflow",
        ),
        (
            "fn f(s: Segment) -> Segment\nensures result.from == s.from\n{Segment { from: s.to, ..s }}",
            "postcondition",
        ),
        (
            "fn f() -> Int\nensures result == 1\n{let mut p = Point { x: 0, y: 1 }\np.x = { p.y = 2\n10 }\np.y}",
            "postcondition",
        ),
    ] {
        let src = format!("{RECORDS}{body}");
        let out = run(&src, &["prove"], false);
        assert!(!out.status.success());
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "disproven", "{body} {row}");
        assert_eq!(row["violations"][0]["kind"], kind, "{body} {row}");
    }
}

#[test]
fn element_paths_in_field_assignments_never_verify() {
    for body in [
        "struct Bag { xs: Array[Int], n: Int }\nfn f(b: Bag) -> Int\nrequires b.xs.len() > 0\nensures result == 1\n{let mut c = b\nc.xs[0] = 5\n1}",
        "struct Item { v: Int }\nfn f(items: Array[Item]) -> Int\nrequires items.len() > 0\nensures result == 1\n{let mut ys = items\nys[0].v = 1\n1}",
    ] {
        let out = run(body, &["prove"], true);
        assert!(!out.status.success());
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "unknown", "{body} {row}");
        assert!(!row["reason"].as_str().unwrap().is_empty());
    }
}

// Dynamic dispatch is never inlined or assumed (ADR 0080).
#[test]
fn trait_objects_are_unknown_not_assumed() {
    const SHAPE: &str = "trait Shape { fn area(self: Self) -> Int }\nstruct Sq { s: Int }\nimpl Shape for Sq { fn area(self: Self) -> Int { 0 } }\n";
    for (function, reason) in [
        (
            "fn f(x: dyn Shape) -> Int\nensures result >= 0\n{ 0 }",
            "trait objects (dyn) are outside the verification subset",
        ),
        (
            "fn f(n: Int) -> dyn Shape\nrequires n >= 0\n{ Sq { s: n } }",
            "trait objects (dyn) are outside the verification subset",
        ),
        (
            "fn f(n: Int) -> Int\nrequires n >= 0\nensures result >= 0\n{ let s: dyn Shape = Sq { s: n }\n s.area() }",
            "dynamic dispatch through a trait object (dyn)",
        ),
    ] {
        let source = format!("{SHAPE}{function}");
        let out = run(&source, &["prove"], true);
        assert!(!out.status.success());
        let report = result(&out);
        let row = report["functions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["function"] == "f")
            .unwrap();
        assert_eq!(row["status"], "unknown", "{report}");
        assert!(row["reason"].as_str().unwrap().contains(reason), "{report}");
        // Proof terms are never emitted for a dispatching function either.
        let out = run(&source, &["prove", "--proof-terms"], true);
        assert!(!out.status.success());
        let report = result(&out);
        assert_eq!(report["status"], "unverified", "{report}");
        assert!(
            report["reason"].as_str().unwrap().contains(reason),
            "{report}"
        );
    }
}

// The checker records types before each coercion, so a body may look
// concrete although it builds a trait object. Declared and inferred trait
// objects anywhere in a function, or in a callee that would be inlined,
// keep it unknown instead of proven (ADR 0080).
#[test]
fn hidden_trait_objects_are_unknown_in_every_profile() {
    const S: &str = "trait S { fn v(self: Self) -> Int }\nstruct P {}\nimpl S for P { fn v(self: Self) -> Int { 1 } }\ntype Obj = dyn S\n";
    const TRAIT: &str = "trait objects (dyn) are outside the verification subset";
    const DISPATCH: &str = "dynamic dispatch through a trait object (dyn)";
    for (function, reason) in [
        (
            "fn f() -> Int\nensures result == 1\n{\n  let obj: dyn S = P {}\n  1\n}",
            TRAIT,
        ),
        (
            "fn f(n: Int) -> Int\nensures result == n\n{\n  let _: dyn S = P {}\n  n\n}",
            TRAIT,
        ),
        ("fn f() -> dyn S\nensures true\n{ return P {} }", TRAIT),
        ("fn f() -> Obj\nensures true\n{ return P {} }", TRAIT),
        (
            "fn f(n: Int) -> Int\nensures result == n\n{\n  let _: Array[Option[Obj]] = [Some(P {})]\n  n\n}",
            TRAIT,
        ),
        (
            "fn g() -> Int {\n  let o: dyn S = P {}\n  1\n}\nfn f() -> Int\nensures result == 1\n{ g() }",
            TRAIT,
        ),
        (
            "fn g(o: dyn S) -> Int { 1 }\nfn f() -> Int\nensures result == 1\n{ g(P {}) }",
            TRAIT,
        ),
        (
            "fn g() -> Int {\n  let o: dyn S = P {}\n  o.v()\n}\nfn f() -> Int\nensures result == 1\n{ g() }",
            DISPATCH,
        ),
        (
            "fn g() -> Int {\n  let o: dyn S = P {}\n  return o.v()\n}\nfn f() -> Int\nensures result == 1\n{\n  let _ = g()\n  1\n}",
            DISPATCH,
        ),
    ] {
        let source = format!("{S}{function}");
        for profile in [
            &["prove"][..],
            &["prove", "--profile", "strict"],
            &["prove", "--proof-terms"],
        ] {
            let out = run(&source, profile, true);
            assert!(!out.status.success());
            let report = result(&out);
            if profile.contains(&"--proof-terms") {
                assert_eq!(
                    report["status"], "unverified",
                    "{function} {profile:?} {report}"
                );
                assert!(
                    report["reason"].as_str().unwrap().contains(reason),
                    "{function} {profile:?} {report}"
                );
                continue;
            }
            let row = report["functions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["function"] == "f")
                .unwrap_or_else(|| panic!("{report}"));
            assert_eq!(row["status"], "unknown", "{function} {profile:?} {report}");
            assert!(
                row["reason"].as_str().unwrap().contains(reason),
                "{function} {profile:?} {report}"
            );
        }
    }
    // The same contracts without a trait object still reach the solver.
    let plain = format!("{S}fn f(n: Int) -> Int\nensures result == n\n{{ n }}");
    let report = result(&run(&plain, &["prove"], true));
    let row = &report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["function"] == "f")
        .unwrap()
        .clone();
    assert!(row["reason"].as_str().unwrap().contains("Z3"), "{report}");
}
