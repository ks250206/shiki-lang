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
        "fn f(a:String)->Bool\nensures result\n{a < \"b\"}",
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
        ("x.filter(fn(n:Int){n>0})", "Option"),
        ("x.map(fn(n:Int){n+1})", "Option"),
    ] {
        let src = format!("// 式\nfn f(x:Option[Int]){{ let _ = {expression}; assert true }}");
        let out = run(&src, &["prove", "--profile", "strict"], true);
        assert!(!out.status.success());
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "unknown", "{row}");
        assert!(row["reason"].as_str().unwrap().contains(reason), "{row}");
        let span = &row["span"];
        let start = src.find(expression).unwrap();
        // Line and column count characters from 1 (ADR 0166).
        let column = src[..start].rsplit('\n').next().unwrap().chars().count() + 1;
        assert_eq!(
            span,
            &serde_json::json!({"file":0,"startByte":start,"endByte":start+expression.len(),
                "line":2,"column":column})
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
        // Ghost results, Unit lemmas, constants and algebraic parameters.
        format!(
            "ghost fn limit()->Int {{100}}\n{SUM_TO}ghost fn grows(n:Int)\nrequires n>=0\ndecreases n\nensures forall k: Int :: 0<=k && k<=n ==> sum_to(k)<=sum_to(n)\n{{if n>0 {{grows(n-1)}}}}\nghost fn value(x:Option[Int])->Int {{match x {{Some(v)=>v, None=>0}}}}\nfn pick(x:Option[Int])->Int\nensures result==value(x) && value(None)<limit()\n{{match x {{Some(v)=>v, None=>0}}}}"
        ),
    ] {
        let out = run(&src, &["prove"], false);
        assert!(out.status.success(), "{src}: {}", result(&out));
    }
    // Allow extra time for IEEE 754 bit-blasting on shared CI runners.
    let half = "ghost fn half(x:F64)->F64 {x/2.0}\nfn f(x:F64)->F64\nrequires x>=0.0 && x<=100.0\nensures result==half(x)\n{x/2.0}";
    let out = run(half, &["prove", "--timeout-ms", "15000"], false);
    assert!(out.status.success(), "{half}: {}", result(&out));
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

const INDUCTION: &str = include_str!("../../../examples/induction.shiki");

/// The rows of a `shiki prove` report that are neither proven nor typed.
fn unproven(report: &Value) -> Vec<&Value> {
    report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| !matches!(row["status"].as_str(), Some("proven" | "typed")))
        .collect()
}

#[test]
#[ignore = "requires z3 (CI)"]
fn structural_induction_proves_list_and_tree_lemmas() {
    let out = run(INDUCTION, &["prove"], false);
    let report = result(&out);
    assert!(out.status.success(), "{report}");
    assert!(unproven(&report).is_empty(), "{report}");
    // One-line mutations: a wrong step is refuted with its obligation.
    for (from, to, function, kind) in [
        (
            "Cons(_, t) => append_length(t, ys),",
            "Cons(_, t) => append_length(xs, ys),",
            "append_length",
            "recursive decreases",
        ),
        (
            "Cons(_, rest) => 1 + len(rest),",
            "Cons(_, rest) => 1 + len(l),",
            "len",
            "recursive decreases",
        ),
        (
            "Cons(h, t) => Cons(h, concat(t, ys)),",
            "Cons(h, t) => Cons(h, concat(Cons(h, t), ys)),",
            "concat",
            "recursive decreases",
        ),
        (
            "Node(l, x, r) => Node(flip(r), x, flip(l)),",
            "Node(l, x, r) => Node(flip(l), x, flip(r)),",
            "flip",
            "postcondition",
        ),
        (
            "ensures reverse(append(xs, Cons(x, Nil))) == Cons(x, reverse(xs))",
            "ensures reverse(append(xs, Cons(x, Nil))) == Cons(x, xs)",
            "reverse_snoc",
            "postcondition",
        ),
        (
            "ensures append(append(xs, ys), zs) == append(xs, append(ys, zs))",
            "ensures append(append(xs, ys), zs) == append(ys, append(xs, zs))",
            "append_assoc",
            "postcondition",
        ),
        (
            "Node(l, _, r) => count(l) + 1 + count(r),",
            "Node(l, _, r) => count(l) + count(r),",
            "count",
            "postcondition",
        ),
    ] {
        assert_eq!(INDUCTION.matches(from).count(), 1, "{from}");
        let report = result(&run(&INDUCTION.replace(from, to), &["prove"], false));
        let row = report["functions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["function"] == function)
            .unwrap();
        assert_eq!(row["status"], "disproven", "{to}: {row}");
        assert_eq!(row["violations"][0]["kind"], kind, "{to}: {row}");
        assert!(
            row["counterexample"]["constructors"]
                .as_object()
                .is_some_and(|c| !c.is_empty()),
            "{row}"
        );
    }
    // A missing proof step: the claim is true, but never proven without it.
    for (from, function) in [
        ("  append_length(xs, ys)\n  len(", "total_length"),
        ("  mirror_mirror(t)\n  flip(flip(t))", "flip_twice"),
        ("      reverse_snoc(reverse(t), h)\n", "reverse_reverse"),
        ("      mirror_size(r)\n", "mirror_size"),
        ("    Cons(_, t) => append_nil(t),", "append_nil"),
    ] {
        assert_eq!(INDUCTION.matches(from).count(), 1, "{from}");
        let to = if from.contains("=>") {
            "    Cons(_, t) => {},"
        } else if from.ends_with("len(") {
            "  len("
        } else if from.ends_with("flip(flip(t))") {
            "  flip(flip(t))"
        } else {
            ""
        };
        let mutated = INDUCTION.replace(from, to);
        let out = run(&mutated, &["prove", "--timeout-ms", "1500"], false);
        assert!(!out.status.success());
        let report = result(&out);
        let rows = unproven(&report);
        assert_eq!(rows.len(), 1, "{function}: {report}");
        assert_eq!(rows[0]["function"], function, "{report}");
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn structural_measures_and_lemma_calls_never_prove_unsound_steps() {
    const LIST: &str = "enum List { Nil, Cons(Int, List) }\nghost fn length(l: List) -> Int\ndecreases l\nensures result >= 0\n{match l {Nil => 0, Cons(_, rest) => 1 + length(rest)}}\nghost fn append(xs: List, ys: List) -> List\ndecreases xs\n{match xs {Nil => ys, Cons(h, t) => Cons(h, append(t, ys))}}\n";
    // A strict subterm two levels down, or a value with fewer constructors.
    for body in [
        "ghost fn f(l: List) -> Int\ndecreases l\n{match l {Cons(_, Cons(_, rest)) => f(rest), _ => 0}}",
        "ghost fn f(l: List) -> Int\ndecreases l\n{match l {Cons(a, Cons(b, rest)) => f(Cons(a + b, rest)), _ => 0}}",
        "fn f(l: List) -> Int\ndecreases l\nensures result >= 0\n{match l {Nil => 0, Cons(h, rest) => if h > 0 {f(rest)} else {0}}}",
        // Mutual recursion over the same list.
        "ghost fn even(l: List) -> Bool\ndecreases l\n{match l {Nil => true, Cons(_, t) => odd(t)}}\nghost fn odd(l: List) -> Bool\ndecreases l\n{match l {Nil => false, Cons(_, t) => even(t)}}",
    ] {
        let src = format!("{LIST}{body}");
        let out = run(&src, &["prove"], false);
        assert!(out.status.success(), "{body}: {}", result(&out));
    }
    for (body, kind) in [
        (
            "ghost fn f(l: List) -> Int\ndecreases l\n{match l {Nil => 0, Cons(_, rest) => f(l)}}",
            "recursive decreases",
        ),
        (
            "ghost fn f(l: List) -> Int\ndecreases l\n{match l {Nil => 0, Cons(x, rest) => f(Cons(x + 1, rest))}}",
            "recursive decreases",
        ),
        (
            "lemma fn f(l: List)\ndecreases l\nensures length(l) == 0\n{f(l)}",
            "recursive decreases",
        ),
        (
            "lemma fn f(xs: List)\ndecreases xs\nensures length(append(xs, xs)) == length(xs)\n{match xs {Nil => {}, Cons(_, t) => f(t)}}",
            "postcondition",
        ),
        (
            "lemma fn pos(l: List)\nrequires length(l) > 0\nensures l != Nil\n{}\nfn f(l: List) -> Int\n{pos(l)\n0}",
            "lemma precondition",
        ),
        (
            "lemma fn pos(l: List)\nrequires length(l) > 0\nensures l != Nil\n{}\nlemma fn g(l: List)\nensures l != Nil\n{pos(l)}",
            "lemma precondition",
        ),
    ] {
        let src = format!("{LIST}{body}");
        let out = run(&src, &["prove"], false);
        assert!(!out.status.success());
        let report = result(&out);
        let row = report["functions"].as_array().unwrap().last().unwrap();
        assert_eq!(row["status"], "disproven", "{body}: {report}");
        assert_eq!(row["violations"][0]["kind"], kind, "{body}: {report}");
    }
    // A caller never uses a lemma that is not proven itself.
    let src = format!(
        "{LIST}lemma fn lie(l: List)\nensures length(l) == 7\n{{}}\nfn f(l: List) -> Bool\nensures length(l) == 7\n{{lie(l)\ntrue}}"
    );
    let report = result(&run(&src, &["prove"], false));
    let rows = &report["functions"];
    assert_eq!(rows[2]["status"], "disproven", "{report}");
    assert_eq!(rows[3]["status"], "unknown", "{report}");
    assert_eq!(rows[3]["dependency"], "lie", "{report}");
    // Nor an unsupported lemma (for example one using an unmodeled operation).
    let src = format!(
        "{LIST}lemma fn any(l: List)\nensures length(l) >= 0\n{{let _ = \"a\".byte_len()}}\nfn f(l: List) -> Bool\nensures length(l) >= 0\n{{any(l)\ntrue}}"
    );
    let report = result(&run(&src, &["prove"], false));
    assert_eq!(report["functions"][2]["status"], "unknown", "{report}");
    assert_eq!(report["functions"][3]["status"], "unknown", "{report}");
    assert_eq!(report["functions"][3]["dependency"], "any", "{report}");
    // Mutually recursive lemmas cannot certify an unsound cycle.
    let cycle = "lemma fn a(n: Int)\nrequires n >= 0\ndecreases n + 1\nensures false\n{ b(n) }\nlemma fn b(n: Int)\nrequires n >= 0\ndecreases n\nensures false\n{ a(n) }\nfn exploit() -> Bool\nensures false\n{ a(0)\ntrue }";
    let report = result(&run(cycle, &["prove"], false));
    for row in report["functions"].as_array().unwrap() {
        assert_ne!(row["status"], "proven", "{report}");
    }
    // An effectful function that calls a lemma is selected, and reported as
    // unverifiable rather than skipped.
    let src = format!(
        "{LIST}lemma fn any(l: List)\nensures length(l) >= 0\n{{}}\nfn main() effects {{ Console }} {{any(Nil)\nprintln(1)}}"
    );
    let out = run(&src, &["prove"], false);
    assert!(!out.status.success());
    let report = result(&out);
    assert_eq!(report["functions"][3]["status"], "unknown", "{report}");
}

#[test]
fn lemma_diagnostics_need_no_solver() {
    for (src, code) in [
        ("lemma fn f() -> Int { 1 }", "SHK-P001"),
        ("lemma fn f(x: Int) effects { Console } {}", "SHK-E001"),
        ("lemma fn f(n: Int) { f(n - 1) }", "SHK-T005"),
        (
            "lemma fn l(x: Int) {}\nfn f(x: Int) -> Int\nensures { l(x); true }\n{x}",
            "SHK-T005",
        ),
        (
            "lemma fn l(x: Int) {}\nlemma fn m(x: Int)\nensures true\n{ assert { l(x); true } }",
            "SHK-T005",
        ),
        (
            "lemma fn l(x: Int) {}\nfn f(x: Int) -> Int\nrequires { let c = fn() { l(x) }; c(); true }\n{x}",
            "SHK-T005",
        ),
        (
            "lemma fn l(x: Int) {}\nghost fn g(x: Int) -> Int { l(x)\nx }",
            "SHK-T005",
        ),
        ("fn f(s: String) -> Int\ndecreases s\n{0}", "SHK-T001"),
    ] {
        let out = run(src, &["check"], true);
        assert!(!out.status.success(), "{src}");
        let error = serde_json::from_slice::<Value>(&out.stderr)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
        assert_eq!(error["code"], code, "{src} {error}");
    }
    // The verifier reports what it cannot prove, with a reason, without Z3.
    let out = run(INDUCTION, &["prove", "--proof-terms"], true);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains("ghost functions are unsupported in proof terms")
    );
    // A local variable shadowing a lemma name is NOT selected as a lemma caller.
    let shadowed = "lemma fn step(n: Int)\nensures true\n{}\nfn unrelated() -> Int {\n  let step = fn(x: Int) -> Int { x + 1 }\n  step(1)\n}";
    let report = result(&run(shadowed, &["prove"], true));
    let row = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["function"] == "unrelated")
        .unwrap();
    assert_eq!(row["status"], "typed", "{report}");
}

/// The status of each function of a report, by name.
fn statuses(report: &Value) -> std::collections::BTreeMap<String, Value> {
    report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["function"].as_str().unwrap().to_owned(), row.clone()))
        .collect()
}

/// Each program must be proven (`None`) or disproven with the violation
/// kind (`Some`). A counterexample always comes with a model.
fn expect_rich(source: &str, cases: &[(&str, Option<&str>)]) {
    let report = result(&run(source, &["prove"], false));
    let rows = statuses(&report);
    for (name, kind) in cases {
        let row = rows
            .get(*name)
            .unwrap_or_else(|| panic!("{name}: {report}"));
        match kind {
            None => assert_eq!(row["status"], "proven", "{name}: {row}"),
            Some(kind) => {
                assert_eq!(row["status"], "disproven", "{name}: {row}");
                assert_eq!(row["violations"][0]["kind"], *kind, "{name}: {row}");
                assert!(row["counterexample"]["model"].is_string(), "{row}");
            }
        }
    }
}

const ACCOUNT: &str = "struct Account {\n  owner: String,\n  balance: Int,\n  invariant balance >= 0 && !owner.is_empty()\n}\nnewtype Percent = Int where self >= 0 && self <= 100\n";

#[test]
fn rich_types_outside_the_subset_are_unknown_with_a_reason() {
    for (source, reason) in [
        // UTF-8 bytes and code point order are not renaming-invariant.
        (
            "fn f(s:String)->Int\nensures result>=0\n{s.byte_len()}",
            "byte_len",
        ),
        (
            "fn f(s:String)->Bool\nensures result\n{s < \"b\"}",
            "ordering",
        ),
        (
            "fn f()->Bool\nensures result\n{\"\u{30000}\" != \"\"}",
            "U+2FFFF",
        ),
        (
            "fn f(m:Map[Char,Int])->Int\nensures result>=0\n{m.len()}",
            "keys must be",
        ),
        (
            "fn f(m:Map[Int,Int])->Option[Int]\nensures true\n{m.min_key()}",
            "Map or Set",
        ),
        (
            "fn f(x:Int)->Bool\nensures forall k: Int :: (k & x) >= 0 || true\n{true}",
            "bitwise",
        ),
        (
            "fn f(x:U8)->Bool\nensures result\n{x.count_ones() >= 0}",
            "unsupported",
        ),
    ] {
        let out = run(source, &["prove"], true);
        assert!(!out.status.success());
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "unknown", "{source} {row}");
        let found = row["reason"].as_str().unwrap();
        assert!(found.contains(reason), "{source} {row}");
        assert!(!found.contains("Z3"), "{source} {row}");
    }
    // The values of the example are those of every runtime.
    let out = run(
        include_str!("../../../examples/prove-rich-types.shiki"),
        &["run"],
        false,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn nonlinear_timeouts_suggest_a_longer_limit_and_a_lemma() {
    let product = "fn f(x:Int,y:Int)->Int\nrequires 0<=x && x<1000 && 0<=y && y<1000\nensures result>=0\n{x*y}";
    let out = run(product, &["prove", "--timeout-ms", "0"], true);
    let row = &result(&out)["functions"][0];
    assert_eq!(row["status"], "timeout", "{row}");
    let reason = row["reason"].as_str().unwrap();
    assert!(reason.contains("nonlinear"), "{row}");
    assert!(reason.contains("--timeout-ms 1000"), "{row}");
    assert!(reason.contains("ghost fn"), "{row}");
    // Linear arithmetic keeps the plain status.
    let out = run(GOOD, &["prove", "--timeout-ms", "0"], true);
    assert!(result(&out)["functions"][0].get("reason").is_none());
}

#[test]
#[ignore = "requires z3 (CI)"]
fn bitfield_errors_are_proven_with_the_runtime_spelling_of_the_record() {
    // With an import, linking qualifies the record as `@::Flags`; the
    // runtime messages still say `Flags`, and so must the proof.
    let layout = "import std.binary\n@bitfield(U8, lsb0)\nstruct Flags {\n  a: Bool,\n  @bits(3) b: U8,\n}\n";
    for (message, status) in [
        ("Flags: unused bits must be zero (mask 0xf0)", "proven"),
        (
            "@::Flags: unused bits must be zero (mask 0xf0)",
            "disproven",
        ),
    ] {
        let source = format!(
            "{layout}fn f(bits: U8) -> Bool\n  requires bits == 16u8\n  ensures result\n{{\n  match Flags.from_bits(bits) {{\n    Ok(_) => false,\n    Err(e) => e == \"{message}\",\n  }}\n}}\n"
        );
        let out = run(&source, &["prove"], false);
        assert_eq!(
            result(&out)["functions"][0]["status"],
            status,
            "{message} {}",
            result(&out)
        );
    }
    for (message, status) in [
        ("Flags.b: value does not fit in 3 bits", "proven"),
        ("@::Flags.b: value does not fit in 3 bits", "disproven"),
    ] {
        let source = format!(
            "{layout}fn f(x: Flags) -> Bool\n  ensures result\n{{\n  match x.with_b(8u8) {{\n    Ok(_) => false,\n    Err(e) => e == \"{message}\",\n  }}\n}}\n"
        );
        let out = run(&source, &["prove"], false);
        assert_eq!(
            result(&out)["functions"][0]["status"],
            status,
            "{message} {}",
            result(&out)
        );
    }
    // The program prints the same messages.
    let main = format!(
        "{layout}fn main() effects {{ Console }} {{\n  println(Flags.from_bits(16u8))\n  println(Flags.try_from(true, 1).unwrap().with_b(8u8))\n}}\n"
    );
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("main.shiki");
    fs::write(&path, main).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("run")
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "Err(\"Flags: unused bits must be zero (mask 0xf0)\")\nErr(\"Flags.b: value does not fit in 3 bits\")\n"
    );
}

#[test]
#[ignore = "requires z3 (CI)"]
fn bitfield_example_verifies_bounds_packing_and_round_trips() {
    let source = include_str!("../../../examples/prove-bitfields.shiki");
    let out = run(source, &["prove"], false);
    assert!(out.status.success(), "{}", result(&out));
    let report = result(&out);
    assert_eq!(report["status"], "verified");
    let rows = report["functions"].as_array().unwrap();
    let proven = rows.iter().filter(|r| r["status"] == "proven").count();
    assert_eq!(proven, 7, "{report}");
    // Generated conversions have no source and are not reported.
    assert!(
        rows.iter().all(|r| {
            let name = r["function"].as_str().unwrap();
            !name.contains("@from") && !name.contains("bits") && !name.starts_with("with_")
        }),
        "{report}"
    );
    // Wrong claims about the layout have real counterexamples.
    let layout = &source[..source.find("// 0 <=").unwrap()];
    for (claim, model) in [
        // data_offset 8 sets the top bit.
        (
            "fn f(c: TcpControl) -> U16\nensures result < 32768u16\n{ c.to_bits() }",
            "#x08",
        ),
        // Bit 0 is FIN, not SYN.
        (
            "fn f(c: TcpControl) -> Bool\nensures result == c.syn\n{ c.to_bits() & 1u16 != 0u16 }",
            "c0_0",
        ),
        // with_ fails for 16.
        (
            "fn f(c: TcpControl, v: U8) -> Bool\nensures result\n{ c.with_data_offset(v).is_ok() }",
            "c0_0",
        ),
    ] {
        let out = run(&format!("{layout}{claim}"), &["prove"], false);
        let row = &result(&out)["functions"][0];
        assert_eq!(row["status"], "disproven", "{claim} {row}");
        assert!(
            row["counterexample"]["model"]
                .as_str()
                .unwrap()
                .contains(model),
            "{claim} {row}"
        );
    }
    // Packets are byte arrays: their conversions are not modeled.
    let packet = "@packet\nstruct P { a: U16Be }\nfn f(p: P) -> Int\nensures result == 2\n{ p.to_bytes().len() }";
    let out = run(packet, &["prove"], false);
    assert_eq!(result(&out)["functions"][0]["status"], "unknown");
}

#[test]
#[ignore = "requires z3 (CI)"]
fn rich_type_example_verifies() {
    let out = run(
        include_str!("../../../examples/prove-rich-types.shiki"),
        &["prove"],
        false,
    );
    assert!(out.status.success(), "{}", result(&out));
    assert_eq!(result(&out)["status"], "verified");
}

#[test]
#[ignore = "requires z3 (CI)"]
fn strings_count_unicode_scalar_values_never_utf8_bytes() {
    let source = r#"
fn kana() -> Int
ensures result == 3
{ "あいう".len() }
fn kana_bytes() -> Int
ensures result == 9
{ "あいう".len() }
fn accent(s: String) -> Int
requires s == "é"
ensures result == 1
{ s.len() }
fn accent_bytes(s: String) -> Int
requires s == "é"
ensures result == 2
{ s.len() }
fn emoji(s: String) -> Bool
requires s.starts_with("💡")
ensures result
{ s.len() >= 1 && !s.is_empty() && s.contains("💡") }
fn concat(a: String, b: String) -> String
requires a.len() < 1000 && b.len() < 1000
ensures result.len() == a.len() + b.len()
ensures result.starts_with(a) && result.ends_with(b)
{ a + b }
fn suffix(a: String, b: String) -> Bool
ensures result
{ (a + b).ends_with(a) }
fn head(s: String) -> String
requires s.len() >= 2
ensures result.len() == 2 && s.starts_with(result)
{ s.substring(0, 2).unwrap() }
fn bad_head(s: String) -> String
ensures result.len() == 2
{ s.substring(0, 2).unwrap() }
fn edges(s: String) -> Bool
requires s.len() < 1000
ensures result
{ s.substring(s.len(), s.len()) == Some("") && s.substring(0, s.len() + 1).is_none() }
fn escapes() -> Bool
ensures result
{ "\"\\".len() == 2 && "\u{41}" == "A" }
fn grow(s: String) -> String
requires s.len() < 10
ensures result.len() == s.len() + 2
{ let mut t = s
t = t + "語!"
t }
"#;
    expect_rich(
        source,
        &[
            ("kana", None),
            ("kana_bytes", Some("postcondition")),
            ("accent", None),
            ("accent_bytes", Some("postcondition")),
            ("emoji", None),
            ("concat", None),
            ("suffix", Some("postcondition")),
            ("head", None),
            ("bad_head", Some("unwrap")),
            ("edges", None),
            ("escapes", None),
            ("grow", None),
        ],
    );
    // Only a string of Int.MAX characters makes len() + 1 overflow: Z3
    // cannot build one, and the timeout suggests a bound.
    let out = run(
        "fn f(s:String)->Int\nensures true\n{s.len() + 1}",
        &["prove", "--timeout-ms", "1000"],
        false,
    );
    let row = &result(&out)["functions"][0];
    assert_ne!(row["status"], "proven", "{row}");
    if row["status"] == "timeout" {
        assert!(row["reason"].as_str().unwrap().contains("s.len()"), "{row}");
    }
    // The runtime agrees: "あいう" has 3 characters and 9 UTF-8 bytes.
    let out = run(
        "fn main() effects { Console } { println(\"あいう\".len())\nprintln(\"あいう\".byte_len()) }",
        &["run"],
        false,
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "3\n9\n");
}

#[test]
#[ignore = "requires z3 (CI)"]
fn maps_and_sets_track_presence_and_length() {
    let source = r#"
fn count(m: Map[String, Int], k: String) -> Map[String, Int]
requires m.len() < 100 && !m.contains_key(k)
ensures result.len() == m.len() + 1 && result.get(k) == Some(1)
{ m.insert(k, 1) }
fn overwrite(m: Map[String, Int], k: String) -> Map[String, Int]
requires m.contains_key(k)
ensures result.len() == m.len() && result.get(k) == Some(5)
{ m.insert(k, 5) }
fn bad_overwrite(m: Map[String, Int], k: String) -> Map[String, Int]
requires m.len() < 100
ensures result.len() == m.len() + 1
{ m.insert(k, 5) }
fn fresh() -> Int
ensures result == 2
{ let m: Map[Int, Bool] = Map.new()
m.insert(1, true).insert(2, false).insert(1, false).len() }
fn bad_fresh() -> Int
ensures result == 3
{ let m: Map[Int, Bool] = Map.new()
m.insert(1, true).insert(2, false).insert(1, false).len() }
fn removed(s: Set[Int], x: Int) -> Set[Int]
ensures !result.contains(x) && result.len() <= s.len() && result.len() >= 0
{ s.remove(x) }
fn bad_removed(s: Set[Int], x: Int) -> Set[Int]
ensures result.len() == s.len() - 1
{ s.remove(x) }
fn added(s: Set[U8], x: U8) -> Set[U8]
requires s.len() < 256
ensures result.contains(x) && !result.is_empty() && result.len() <= s.len() + 1
{ s.insert(x) }
fn empty_has_none(m: Map[Int, Int], k: Int) -> Bool
requires m.is_empty()
ensures !result
{ m.contains_key(k) }
fn get_or(m: Map[Int, Int], k: Int) -> Int
ensures result == 0 || m.contains_key(k)
{ match m.get(k) { Some(v) => v, None => 0 } }
fn same() -> Bool
ensures result
{ let a: Map[Int, Int] = Map.new()
a.insert(1, 2).insert(3, 4) == a.insert(3, 4).insert(1, 2).remove(5) }
fn emptied(s: Set[Bool]) -> Set[Bool]
ensures result.is_empty()
{ s.remove(true).remove(false) }
"#;
    expect_rich(
        source,
        &[
            ("count", None),
            ("overwrite", None),
            ("bad_overwrite", Some("postcondition")),
            ("fresh", None),
            ("bad_fresh", Some("postcondition")),
            ("removed", None),
            ("bad_removed", Some("postcondition")),
            ("added", None),
            ("empty_has_none", None),
            ("get_or", None),
            ("same", None),
        ],
    );
    // A counterexample is a real map: its length is its number of keys.
    let report = result(&run(source, &["prove"], false));
    let rows = statuses(&report);
    let model = rows["bad_overwrite"]["counterexample"]["model"]
        .as_str()
        .unwrap();
    assert!(
        model.contains("lambda") || model.contains("store"),
        "{model}"
    );
    // Two distinct keys need a length of at least 2, which only counting
    // shows: never a counterexample with a length unlike any real map.
    for (source, status) in [
        (
            "fn f(m:Map[Int,Int],a:Int,b:Int)->Int\nrequires m.contains_key(a) && m.contains_key(b) && a != b\nensures result >= 2\n{m.len()}",
            "unknown",
        ),
        (
            "fn f(m:Map[Int,Int],a:Int,b:Int)->Int\nrequires m.contains_key(a) && m.contains_key(b)\nensures result >= 2\n{m.len()}",
            "disproven",
        ),
        // Only a map of Int.MAX entries overflows: no small counterexample.
        (
            "fn f(s:Set[Int])->Int\nensures true\n{s.len() + 1}",
            "unknown",
        ),
    ] {
        let row = &result(&run(source, &["prove"], false))["functions"][0];
        assert_eq!(row["status"], status, "{source} {row}");
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn fixed_width_and_bitwise_operations_follow_runtime_traps() {
    let source = r#"
fn masks(x: U8) -> U8
ensures (result & 0x0Fu8) == 0u8
{ x & 0xF0u8 }
fn bad_masks(x: U8) -> U8
ensures result == 0u8
{ x & 0xF0u8 }
fn low_byte(x: Int) -> Int
ensures result >= 0 && result <= 255
{ x & 0xFF }
fn nibble(x: Int) -> Int
ensures result == 0
{ (x & 0xF0) & 0x0F }
fn shift(x: Int, n: Int) -> Int
requires 0 <= n && n < 8 && 0 <= x && x < 256
ensures result >= 0 && result < 65536
{ x << n }
fn bad_shift(x: Int, n: Int) -> Int
requires 0 <= x && x < 256
ensures true
{ x << n }
fn wide_shift(x: Int) -> Int
ensures true
{ x >> 64 }
fn wrap() -> Int
ensures result == Int.MIN
{ 1 << 63 }
fn sign(x: Int) -> Int
requires x < 0
ensures result == -1
{ x >> 63 }
fn complement(x: Int) -> Int
ensures result == -1 - x
{ ~x }
fn xor_twice(x: Int, y: Int) -> Int
ensures result == x
{ (x ^ y) ^ y }
fn high(x: U8) -> U8
ensures result <= 15u8
{ x >> 4u8 }
fn bad_u8_shift(x: U8) -> U8
ensures true
{ x << 8u8 }
fn add(x: U8, y: U8) -> U8
requires x < 100u8 && y < 100u8
ensures result >= x
{ x + y }
fn bad_add(x: U8, y: U8) -> U8
ensures true
{ x + y }
fn bad_sub(x: U32, y: U32) -> U32
ensures true
{ x - y }
fn mul(x: U64, y: U64) -> U64
requires x < 4294967296u64 && y < 4294967296u64
ensures true
{ x * y }
fn bad_mul(x: U64, y: U64) -> U64
ensures true
{ x * y }
fn arithmetic_shift(x: I8) -> I8
requires x < 0i8
ensures result < 0i8
{ x >> 1i8 }
fn bad_signed_shift(x: I8, n: I8) -> I8
ensures true
{ x >> n }
fn neg(x: I32) -> I32
requires x != I32.MIN
ensures result + x == 0i32
{ -x }
fn bad_neg(x: I8) -> I8
ensures true
{ -x }
fn div(x: U32, y: U32) -> U32
requires y != 0u32
ensures result <= x
{ x / y }
fn bad_div(x: I16, y: I16) -> I16
requires y != 0i16
ensures true
{ x / y }
fn bad_rem(x: I32, y: I32) -> I32
requires y != 0i32
ensures true
{ x % y }
fn limits() -> Bool
ensures result
{ U8.MAX == 255u8 && I8.MIN < 0i8 && (U128.MAX | 1u128) == U128.MAX }
fn bump(x: U8) -> U8
requires x < 10u8
ensures result == x + 1u8
{ let mut y = x
y += 1u8
y }
"#;
    expect_rich(
        source,
        &[
            ("masks", None),
            ("bad_masks", Some("postcondition")),
            ("low_byte", None),
            ("nibble", None),
            ("shift", None),
            ("bad_shift", Some("shift amount")),
            ("wide_shift", Some("shift amount")),
            ("wrap", None),
            ("sign", None),
            ("complement", None),
            ("xor_twice", None),
            ("high", None),
            ("bad_u8_shift", Some("shift amount")),
            ("add", None),
            ("bad_add", Some("overflow")),
            ("bad_sub", Some("overflow")),
            ("mul", None),
            ("bad_mul", Some("overflow")),
            ("arithmetic_shift", None),
            ("bad_signed_shift", Some("shift amount")),
            ("neg", None),
            ("bad_neg", Some("overflow")),
            ("div", None),
            ("bad_div", Some("overflow")),
            ("bad_rem", Some("overflow")),
            ("limits", None),
            ("bump", None),
        ],
    );
    // Each disproven operation traps at run time with SHK-R001, and a left
    // shift discards the bits it shifts out.
    for (expression, output) in [
        ("1 << 64", None),
        ("1u8 << 8u8", None),
        ("I32.MIN % (0i32 - 1i32)", None),
        ("I8.MIN >> (0i8 - 1i8)", None),
        ("1 << 63", Some("-9223372036854775808\n")),
    ] {
        let out = run(
            &format!("fn main() effects {{ Console }} {{ println({expression}) }}"),
            &["run"],
            false,
        );
        match output {
            Some(text) => assert_eq!(String::from_utf8_lossy(&out.stdout), text),
            None => assert_eq!(
                serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
                "SHK-R001",
                "{expression}"
            ),
        }
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn try_from_checks_the_invariant_and_unwrap_never_traps_when_it_holds() {
    let source = format!(
        "{ACCOUNT}{}",
        r#"
fn open(owner: String, amount: Int) -> Account
requires amount >= 0 && owner.len() > 0
ensures result.balance == amount && result.owner == owner
{ Account.try_from(owner, amount).unwrap() }
fn bad_open(owner: String, amount: Int) -> Account
requires owner.len() > 0
ensures true
{ Account.try_from(owner, amount).unwrap() }
fn bad_owner(amount: Int) -> Account
requires amount >= 0
ensures true
{ Account.try_from("", amount).expect("account") }
fn withdraw(a: Account, x: Int) -> Result[Account, String]
requires x >= 0
ensures result.is_ok() == (a.balance >= x)
{ Account.try_from(a.owner, a.balance - x) }
fn classify(owner: String, amount: Int) -> Int
ensures (result == 1) == (amount >= 0 && owner != "")
{ match Account.try_from(owner, amount) { Ok(_) => 1, Err(_) => 0 } }
fn message(b: Int) -> Bool
requires b < 0
ensures result
{ match Account.try_from("x", b) { Ok(_) => false, Err(m) => m == "Account invariant failed" } }
fn percent(x: Int) -> Int
requires 0 <= x && x <= 100
ensures result == x
{ Percent.try_from(x).unwrap().value() }
fn bad_percent(x: Int) -> Int
requires 0 <= x
ensures true
{ Percent.try_from(x).unwrap().value() }
fn stored(p: Percent) -> Int
ensures result <= 100
{ p.value() }
"#
    );
    expect_rich(
        &source,
        &[
            ("open", None),
            ("bad_open", Some("unwrap")),
            ("bad_owner", Some("unwrap")),
            ("withdraw", None),
            ("classify", None),
            ("message", None),
            ("percent", None),
            ("bad_percent", Some("unwrap")),
            ("stored", None),
        ],
    );
    // The runtime traps on the counterexample of bad_open.
    let out = run(
        &format!(
            "{ACCOUNT}fn main() effects {{ Console }} {{ println(Account.try_from(\"a\", -1).unwrap().balance) }}"
        ),
        &["run"],
        false,
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
        "SHK-R003"
    );
}

/// Each program has functions with the given statuses under `args`.
fn expect_statuses(source: &str, args: &[&str], cases: &[(&str, &str)]) -> Value {
    let report = result(&run(source, args, false));
    let rows = statuses(&report);
    for (name, status) in cases {
        let row = rows
            .get(*name)
            .unwrap_or_else(|| panic!("{name}: {report}"));
        assert_eq!(row["status"], *status, "{name}: {row}");
    }
    report
}

#[test]
#[ignore = "requires z3 (CI)"]
fn mathematical_and_unexecuted_values_get_no_machine_facts() {
    let fast = ["prove", "--timeout-ms", "2000"];
    // A ghost fn's map holds unbounded integers: its "bound" is no axiom
    // that could prove false (Z3 may report either unknown or a genuine
    // counterexample with an out-of-range ghost value, never proven).
    let report = result(&run(
        "ghost fn peek(m: Map[Int, Int], k: Int) -> Option[Int]\nensures match result { Some(v) => v <= Int.MAX, None => true }\n{ m.get(k) }\nghost fn contra() -> Bool\nensures false\n{ match peek(Map.new().insert(0, Int.MAX + 1), 0) { Some(v) => v <= Int.MAX, None => true } }",
        &fast,
        false,
    ));
    let rows = statuses(&report);
    for name in ["peek", "contra"] {
        assert_ne!(rows[name]["status"], "proven", "{name}: {report}");
    }
    // Ghost strings and concatenations in contracts have no length bound.
    for (source, name) in [
        (
            "ghost fn slen(s: String) -> Int\nensures result <= Int.MAX\n{ s.len() }",
            "slen",
        ),
        (
            "fn f(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures (s + s).len() < 0 || result == 999\n{ 0 }",
            "f",
        ),
    ] {
        let report = result(&run(source, &fast, false));
        assert_ne!(statuses(&report)[name]["status"], "proven", "{report}");
    }
    // Map and guarded values of ghost fns are no counterexamples.
    expect_statuses(
        "ghost fn size(m: Map[Int, Int]) -> Int\nensures result >= 0\n{ m.len() }\nghost fn build(n: Int) -> Map[Int, Int]\nrequires n >= 0\nensures result.len() == n\ndecreases n\n{ if n == 0 { Map.new() } else { build(n - 1).insert(n, n) } }",
        &fast,
        &[("size", "unknown"), ("build", "unknown")],
    );
    // A bitwise operand in a contract may be a ghost result beyond 64
    // bits; a genuine violation over machine values is still reported.
    expect_statuses(
        "ghost fn huge(x: Int) -> Int { x * 4 }\nfn f(x: Int) -> Int\nensures (huge(x) | 0) == huge(x)\n{ 0 }\nfn g(x: Int) -> Int\nrequires 0 <= x && x < 1000\nensures (huge(x) & 3) == 1\n{ 0 }",
        &fast,
        &[("huge", "proven"), ("f", "unknown"), ("g", "disproven")],
    );
}

#[test]
#[ignore = "requires z3 (CI)"]
fn invariants_are_assumed_only_when_try_from_checked_them_at_run_time() {
    // helper's ghost precondition is erased: S.try_from(0) returns Ok at run
    // time, so assuming helper's contract would prove false.
    let exploit = "ghost fn bad() -> Bool { false }\nfn helper(x: Int) -> Bool\nrequires bad()\n{ true }\nstruct S { x: Int, invariant helper(x) }\nfn exploit(s: S) -> Bool\nensures false\n{ true }";
    expect_statuses(exploit, &["prove"], &[("exploit", "unknown")]);
    // An outer invariant is assumed although a nested set stays relaxed.
    expect_statuses(
        "struct Bag { items: Set[Int], n: Int, invariant n >= 0 }\nfn f(b: Bag) -> Int\nensures result >= 0\n{ b.n }",
        &["prove"],
        &[("f", "proven")],
    );
}

#[test]
#[ignore = "requires z3 (CI)"]
fn strict_checks_invariant_inputs_and_skips_generated_constructors() {
    let strict = ["prove", "--profile", "strict"];
    // An unsatisfiable invariant is an inconsistent precondition.
    expect_statuses(
        "struct Bad { x: Int, invariant x > 0 && x < 0 }\nfn f(b: Bad) -> Bool\nensures false\n{ true }",
        &strict,
        &[("f", "inconsistent")],
    );
    // A legal input is a real finite map, never a nested relaxed one.
    expect_statuses(
        "fn g(m: Map[Int, Int]) -> Int\nrequires m.len() == 1 && m.contains_key(1) && m.contains_key(2)\nensures false\n{ 0 }\nfn h(o: Option[Set[Int]]) -> Int\nrequires match o { Some(s) => s.len() == 1 && s.contains(1) && s.contains(2), None => false }\nensures false\n{ 0 }",
        &strict,
        &[("g", "unknown"), ("h", "unknown")],
    );
    // Generated try_from, constructors and value() are translated at each
    // call site; a program with invariants and newtypes verifies.
    let source = format!(
        "{ACCOUNT}newtype Meters = Int\nfn open(owner: String, amount: Int) -> Bool\nrequires amount >= 0 && !owner.is_empty()\nensures result\n{{ Account.try_from(owner, amount).is_ok() }}\nfn pct(x: Int) -> Int\nrequires x >= 0 && x <= 100\nensures result == x\n{{ Percent.try_from(x).unwrap().value() }}\nfn bal(a: Account) -> Int\nensures result >= 0\n{{ a.balance }}\n"
    );
    let report = expect_statuses(
        &source,
        &strict,
        &[("open", "proven"), ("pct", "proven"), ("bal", "proven")],
    );
    assert_eq!(report["status"], "verified", "{report}");
}

#[test]
#[ignore = "requires z3 (CI)"]
fn compound_assignments_to_array_elements_use_the_whole_operator() {
    expect_statuses(
        "fn f(a: Array[Int]) -> Int\nrequires a.len() > 0 && a[0] == 8\nensures result == 2\n{let mut b = a\nb[0] /= 4\nb[0]}\nfn g(a: Array[Int], k: Int) -> Int\nrequires a.len() > 0\n{let mut b = a\nb[0] %= k\nb[0]}",
        &["prove"],
        &[("f", "proven"), ("g", "disproven")],
    );
}

#[test]
#[ignore = "requires z3 (CI)"]
fn entry_module_functions_of_an_importing_program_are_still_checked() {
    // Linking names entry-module functions `@::name`: they are no
    // generated helpers and keep every obligation.
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("math.shiki"),
        "pub fn twice(x: Int) -> Int\nrequires x >= 0 && x < 1000\nensures result == x + x\n{ x * 2 }\n",
    )
    .unwrap();
    let main = tmp.path().join("main.shiki");
    fs::write(
        &main,
        "import math\nfn go(x: Int) -> Int\nrequires x >= 0 && x < 10\nensures result == 2 * x\n{ math.twice(x) }\nfn lie() -> Int\nensures false\n{ 0 }\n",
    )
    .unwrap();
    for profile in ["verified", "strict"] {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(["prove", "--profile", profile])
            .arg(&main)
            .args(["--format", "json"])
            .output()
            .unwrap();
        let report = result(&out);
        let rows = statuses(&report);
        assert_eq!(rows["@::go"]["status"], "proven", "{report}");
        assert_eq!(rows["@::lie"]["status"], "disproven", "{report}");
        assert_eq!(rows["math::twice"]["status"], "proven", "{report}");
        assert_eq!(report["status"], "unverified", "{report}");
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn contract_values_and_early_return_invariants_are_never_trusted() {
    for args in [
        &["prove", "--timeout-ms", "2000"][..],
        &["prove", "--profile", "strict", "--timeout-ms", "2000"],
    ] {
        // Maps and recursive lists built in a contract from an unexecuted
        // `s + s`, or holding a ghost map behind a match: no machine bounds.
        for (source, name) in [
            (
                "fn f(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures match Map.new().insert(0, (s + s).len()).get(0) { Some(v) => v <= Int.MAX, None => true }\n{ 0 }",
                "f",
            ),
            (
                "ghost fn gm() -> Map[Int, Int] { Map.new().insert(0, Int.MAX + 1) }\nfn g() -> Int\nensures match Some(gm()) { Some(m) => match m.get(0) { Some(v) => v <= Int.MAX, None => true }, None => true }\n{ 0 }",
                "g",
            ),
            (
                "enum SList { Nil, Cons(String, SList) }\nfn f(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures match SList.Cons(\"\", SList.Cons(s + s, SList.Nil)) { SList.Cons(_, tail) => false, SList.Nil => false }\n{ 0 }",
                "f",
            ),
        ] {
            let report = result(&run(source, args, false));
            assert_ne!(statuses(&report)[name]["status"], "proven", "{report}");
        }
    }
    // An early-return helper in an invariant: its result is unknown, so the
    // invariant is not assumed and no illegal counterexample is reported.
    expect_statuses(
        "fn pos(x: Int) -> Bool {\n  if x > 0 { return true }\n  false\n}\nstruct P { x: Int, invariant pos(x) }\nfn f(p: P) -> Int\nensures result > 0\n{ p.x }",
        &["prove"],
        &[("f", "unknown")],
    );
}

const UNEXECUTED: &str = "enum SList { Nil, Cons(String, SList) }\nghost fn gm() -> Map[Int, Int] { Map.new().insert(0, Int.MAX + 1) }\nghost fn gl(s: String) -> SList { SList.Cons(\"\", SList.Cons(s + s, SList.Nil)) }\nghost fn ok() -> Bool { true }\nfn peek(m: Map[Int, Int]) -> Option[Int] { m.get(0) }\nfn unwrap_tail(xs: SList) -> Bool { match xs { SList.Cons(_, tail) => false, SList.Nil => false } }\nfn dbl(s: String) -> String { s + s }\nfn a1() -> Int\nensures match peek(gm()) { Some(_) => false, None => false }\n{ 0 }\nfn a2(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures match peek(Map.new().insert(0, (s + s).len())) { Some(_) => false, None => false }\n{ 0 }\nfn a3(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures unwrap_tail(SList.Cons(\"\", SList.Cons(s + s, SList.Nil)))\n{ 0 }\nfn a4(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures dbl(s).len() < 0\n{ 0 }\nfn b1() -> Int\nensures false\n{ assert match gm().get(0) { Some(_) => false, None => false }\n  0 }\nfn b2(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures false\n{ assert match gl(s) { SList.Cons(_, tail) => false, SList.Nil => false }\n  0 }\nfn b3(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures false\n{ assert ok() && (s + s).len() < 0\n  0 }\nfn c1(m: Map[Int, Int]) -> Int\nensures result >= 0\n{ match peek(m) { Some(v) => 0, None => 0 } }\nfn c2(s: String) -> Int\nrequires s.len() < 10\nensures result == 2 * s.len()\n{ assert (s + s).len() == 2 * s.len()\n  dbl(s).len() }\n";

#[test]
#[ignore = "requires z3 (CI)"]
fn helpers_called_from_contracts_and_ghost_asserts_get_no_runtime_facts() {
    for args in [
        &["prove", "--timeout-ms", "1000"][..],
        &["prove", "--profile", "strict", "--timeout-ms", "1000"],
    ] {
        let report = result(&run(UNEXECUTED, args, false));
        let rows = statuses(&report);
        for name in ["a1", "a2", "a3", "a4", "b1", "b2", "b3"] {
            assert_ne!(rows[name]["status"], "proven", "{name}: {report}");
        }
        // gm()'s stored value is Int.MAX + 1: a genuine violation.
        assert_eq!(rows["b1"]["status"], "disproven", "{report}");
        // Executed helpers and asserts keep their facts.
        assert_eq!(rows["c1"]["status"], "proven", "{report}");
        assert_eq!(rows["c2"]["status"], "proven", "{report}");
    }
}

const NEVER_RUN: &str = "ghost fn big() -> Int { Int.MAX + 1 }\nghost fn g(a: Array[Int]) -> Int\nensures a.len() <= Int.MAX - 1\n{ a.push(0).len() }\nfn h(n: Int, x: Int) -> Int\nrequires n >= 0\nensures x <= Int.MAX\ndecreases n\n{ if n <= 0 { 0 } else { h(n - 1, x) } }\nfn p1() -> Int\nensures h(1, big()) == 0 && false\n{ 0 }\nfn p2a() -> Int\nensures [big()][0] >= 0 && false\n{ 0 }\nfn p2b(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures [(s + s).len()][0] < 0\n{ 0 }\nfn boom(xs: Array[Int]) -> Bool {\n  for (i, x) in xs.iter().enumerate()\n  invariant i >= 0\n  {}\n  false\n}\nfn p3() -> Int\nensures boom([big()])\n{ 0 }\nfn p4(a: Array[Int]) -> Int\nrequires a.len() > 5000000000000000000\nensures a.concat(a).len() < 0\n{ 0 }\nfn p5(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures false\n{ assert (forall k: Int :: false) || (s + s).len() < 0\n  0 }\nghost fn huge(x: Int) -> Int { x * 4 }\nfn bor(x: Int) -> Int { x | 0 }\nfn p6(x: Int) -> Int\nensures bor(huge(x)) == huge(x)\n{ 0 }\nfn c1(a: Array[Int]) -> Int\nrequires a.len() > 0\nensures a[0] + 0 == a[0]\n{ 0 }\nfn c2(a: Array[Int]) -> Int\nrequires a.len() > 0 && a.len() < 10\nensures result == a.len() + 1\n{ a.push(1).len() }\n";

#[test]
#[ignore = "requires z3 (CI)"]
fn arrays_loops_recursion_and_quantified_asserts_that_never_run_get_no_runtime_facts() {
    let report = result(&run(NEVER_RUN, &["prove", "--timeout-ms", "1000"], false));
    let rows = statuses(&report);
    for name in ["g", "p1", "p2a", "p2b", "p3", "p4", "p5", "p6"] {
        assert_ne!(rows[name]["status"], "proven", "{name}: {report}");
    }
    // A recursive call in code that never runs is no contract summary.
    assert_eq!(rows["p1"]["status"], "unknown", "{report}");
    // Genuine violations: [Int.MAX + 1][0] >= 0 && false, and a doubled
    // array is never shorter than zero.
    assert_eq!(rows["p2a"]["status"], "disproven", "{report}");
    assert_eq!(rows["p4"]["status"], "disproven", "{report}");
    // A loop in a helper of a contract, and bitwise operands beyond 64
    // bits: no model is an execution.
    assert_eq!(rows["p3"]["status"], "unknown", "{report}");
    assert_eq!(rows["p6"]["status"], "unknown", "{report}");
    // Parameter arrays in contracts and arrays the body builds keep their
    // machine bounds.
    assert_eq!(rows["c1"]["status"], "proven", "{report}");
    assert_eq!(rows["c2"]["status"], "proven", "{report}");
}

// Verified lemma modules and standard library contracts (ADR 0094).
const INT_LEMMAS: &str = include_str!("../../shiki-syntax/std/proof/int.shiki");
const ARRAY_LEMMAS: &str = include_str!("../../shiki-syntax/std/proof/array.shiki");
const MATH: &str = include_str!("../../shiki-syntax/std/math.shiki");
const BYTES: &str = include_str!("../../shiki-syntax/std/bytes.shiki");
const VERIFIED_STDLIB: &str = include_str!("../../../examples/verified-stdlib.shiki");
/// The standard functions whose contracts `shiki prove` establishes.
const CONTRACTED: [&str; 7] = [
    "std::math::gcd",
    "std::math::small_primes",
    "std::math::reduce",
    "std::math::gcd_nonnegative",
    "std::numeric::inf",
    "std::bytes::starts_with",
    "std::bytes::ends_with",
];

fn status<'a>(report: &'a Value, name: &str) -> &'a Value {
    &report["functions"]
        .as_array()
        .unwrap()
        .iter()
        // An entry file with imports qualifies its own names with `@::`.
        .find(|r| r["function"] == name || r["function"] == format!("@::{name}"))
        .unwrap_or_else(|| panic!("no row for {name}: {report}"))["status"]
}

/// `pub ghost fn` and `pub lemma fn` names declared by a lemma module.
fn declared(source: &str) -> Vec<&str> {
    source
        .lines()
        .filter_map(|l| {
            l.strip_prefix("pub ghost fn ")
                .or_else(|| l.strip_prefix("pub lemma fn "))
        })
        .map(|l| l.split('(').next().unwrap())
        .collect()
}

#[test]
#[ignore = "requires z3 (CI)"]
fn standard_lemmas_and_contracts_are_proven() {
    let source = format!("import std.numeric as numeric\n{VERIFIED_STDLIB}");
    let out = run(&source, &["prove"], false);
    let report = result(&out);
    assert!(out.status.success(), "{report}");
    assert_eq!(report["status"], "verified");
    let (ints, arrays) = (declared(INT_LEMMAS), declared(ARRAY_LEMMAS));
    assert!(
        ints.len() >= 25 && arrays.len() >= 25,
        "{ints:?} {arrays:?}"
    );
    // Every declaration is a proven row: none is skipped or merely typed.
    for name in ints.iter().map(|n| format!("std::proof::int::{n}")) {
        assert_eq!(status(&report, &name), "proven", "{name}");
    }
    for name in arrays.iter().map(|n| format!("std::proof::array::{n}")) {
        assert_eq!(status(&report, &name), "proven", "{name}");
    }
    for name in CONTRACTED {
        assert_eq!(status(&report, name), "proven", "{name}");
    }
    // The example's own functions rely on the lemmas and the contracts.
    for name in ["largest", "total", "reduced_denominator", "is_png"] {
        assert_eq!(status(&report, name), "proven", "{name}");
    }
    // Only the contracted functions of std.numeric are selected.
    let numeric = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| {
            r["function"]
                .as_str()
                .unwrap()
                .starts_with("std::numeric::")
        })
        .filter(|r| r["status"] != "typed")
        .count();
    assert_eq!(numeric, 1, "{report}");
}

#[test]
#[ignore = "requires z3 (CI)"]
fn broken_standard_lemmas_and_contracts_are_not_proven() {
    // One-line mutations: a stronger fact, a weaker premise or a missing
    // induction step. Each must leave its function unproven.
    for (source, from, to, name) in [
        (
            INT_LEMMAS,
            "ensures abs(x) >= 0",
            "ensures abs(x) > 0",
            "abs_nonneg",
        ),
        (
            INT_LEMMAS,
            "ensures a / b <= c / b",
            "ensures a / b < c / b",
            "div_monotone",
        ),
        (
            INT_LEMMAS,
            "  requires a >= 0 && b > 0\n  ensures 0 <= a / b",
            "  requires b > 0\n  ensures 0 <= a / b",
            "div_bounds",
        ),
        (
            INT_LEMMAS,
            "if m > 0 { pow_add(base, m - 1, n) }",
            "",
            "pow_add",
        ),
        (
            ARRAY_LEMMAS,
            "ensures sum(a, n) >= 0",
            "ensures sum(a, n) > 0",
            "sum_nonneg",
        ),
        (
            ARRAY_LEMMAS,
            "requires a.len() == 0 || a[a.len() - 1] <= x",
            "requires a.len() == 0 || a[0] <= x",
            "sorted_push",
        ),
        (
            ARRAY_LEMMAS,
            "if n > 1 { max_upper_bound(a, n - 1) }",
            "",
            "max_upper_bound",
        ),
        (
            ARRAY_LEMMAS,
            "  ensures a.is_permutation_of(c)",
            "  ensures a.is_permutation_of(c.push(0))",
            "permutation_trans",
        ),
        (
            MATH,
            "ensures result.unwrap_or(0) >= 0",
            "ensures result.unwrap_or(0) >= 1",
            "gcd",
        ),
        (MATH, "  requires m > 0\n", "", "reduce"),
        (
            BYTES,
            "  ensures result ==> prefix.len() <= data.len()",
            "  ensures result ==> prefix.len() < data.len()",
            "starts_with",
        ),
    ] {
        assert!(source.contains(from), "{from}");
        let mutated = source.replacen(from, to, 1);
        let out = run(&mutated, &["prove", "--timeout-ms", "3000"], false);
        assert!(!out.status.success(), "{name}");
        let report = result(&out);
        assert_ne!(status(&report, name), "proven", "{name}: {report}");
    }
}

#[test]
fn standard_lemma_modules_are_erased_at_run_time() {
    // Lemma calls never run, even with false premises; the ghost fns are
    // usable in contracts, and the contracted std functions still run.
    let source = "import std.proof.int as ints\nimport std.proof.array as arrays\nimport std.math as math\nimport std.bytes as bytes\n\
        fn f(x: Int) -> Int\nensures ints.abs(result) >= 0\n{\nints.div_rem(x, 0)\narrays.sum_bounds([1], 5, 3, 0)\nx\n}\n\
        fn main() effects { Console } {\nprintln((f(-3), math.gcd(-48, 18), math.gcd(0, 0), math.gcd(Int.MIN, 0).is_err()))\n\
        println((bytes.starts_with([1, 2, 3], [1, 2]), bytes.ends_with([1, 2, 3], [1, 3]), bytes.starts_with([1], [1, 2])))\n}";
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("main.shiki");
    fs::write(&path, source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("run")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "(-3, Ok(6), Ok(0), true)\n(true, false, false)\n"
    );
}

const OPAQUE: &str = "fn first_negative(xs: Array[Int]) -> Int {\n  for i in 0..<xs.len() {\n    if xs[i] < 0 { return i }\n  }\n  -1\n}\n";

#[test]
fn a_failed_proof_names_callees_without_a_contract() {
    let caller = "fn has_negative(xs: Array[Int]) -> Bool\nensures result ==> xs.len() > 0\n{\nfirst_negative(xs) >= 0\n}";
    // Without Z3 the row is unknown, and the hint still names the callee.
    let source = format!("{OPAQUE}{caller}");
    let report = result(&run(&source, &["prove"], true));
    let row = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["function"] == "has_negative")
        .unwrap();
    assert_eq!(row["status"], "unknown", "{report}");
    let hints = row["hints"].as_array().unwrap();
    assert_eq!(hints.len(), 1, "{row}");
    assert_eq!(hints[0]["kind"], "callee without contract");
    assert_eq!(hints[0]["function"], "first_negative");
    assert_eq!(
        hints[0]["startByte"],
        source.find("first_negative(xs) >=").unwrap()
    );
    assert!(
        hints[0]["message"]
            .as_str()
            .unwrap()
            .contains("Add `ensures` to 'first_negative'")
    );
    // The text report prints it under the row.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("hint.shiki");
    fs::write(&path, &source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("PATH", tmp.path())
        .arg("prove")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains("  hint: 'first_negative' has no ensures clause")
    );
    // A callee with a contract, or an inlined one, gives no hint.
    for source in [
        format!(
            "{}{caller}",
            OPAQUE.replacen("-> Int {", "-> Int\nensures result >= -1\n{", 1)
        ),
        format!(
            "fn first(xs: Array[Int]) -> Int {{ -1 }}\n{}",
            caller.replace("first_negative", "first")
        ),
    ] {
        let report = result(&run(&source, &["prove"], true));
        assert!(report["functions"][1].get("hints").is_none(), "{report}");
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn hints_accompany_counterexamples_and_disappear_with_a_contract() {
    let caller = "fn has_negative(xs: Array[Int]) -> Bool\nensures result ==> xs.len() > 0\n{\nfirst_negative(xs) >= 0\n}";
    let report = result(&run(&format!("{OPAQUE}{caller}"), &["prove"], false));
    let row = &report["functions"][1];
    assert_eq!(row["status"], "disproven", "{report}");
    assert_eq!(row["hints"][0]["function"], "first_negative");
    // The contract the hint asks for makes the caller provable.
    let contracted = OPAQUE.replacen(
        "-> Int {\n  for i in 0..<xs.len() {",
        "-> Int\nensures result < xs.len()\n{\n  for i in 0..<xs.len() {",
        1,
    );
    let out = run(&format!("{contracted}{caller}"), &["prove"], false);
    let report = result(&out);
    assert!(out.status.success(), "{report}");
    assert!(report["functions"][1].get("hints").is_none(), "{report}");
}

#[test]
#[ignore = "requires z3 (CI)"]
fn erased_lemma_arguments_do_not_introduce_runtime_map_bounds() {
    let src = "ghost fn gm() -> Map[Int, Int] { Map.new().insert(0, Int.MAX + 1) }\n\
               lemma fn ignore(x: Option[Int]) {}\n\
               fn f() -> Int\nensures false\n{ ignore(gm().get(0))\n0 }";
    let out = run(src, &["prove"], false);
    assert!(!out.status.success());
    let report = result(&out);
    let row = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["function"] == "f")
        .unwrap();
    assert_eq!(row["status"], "disproven", "{report}");
}

/// A directory holding only a link to `tool` from the caller's `PATH`.
fn only_tool(tool: &str, dir: &std::path::Path) -> std::path::PathBuf {
    let tool = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
    let found = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|p| p.join(&tool))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{tool} not on PATH"));
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(found, bin.join(tool)).unwrap();
    #[cfg(windows)]
    fs::copy(found, bin.join(tool)).unwrap();
    bin
}

#[test]
#[ignore = "requires z3 (CI)"]
fn proof_trees_are_rechecked_on_replay_without_z3() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("square.shiki");
    let cert = dir.path().join("terms.json");
    fs::write(
        &src,
        "fn square(x: Int) -> Int\nrequires x >= 0\nrequires x <= 1000\nensures result >= 0\n{ x * x }",
    )
    .unwrap();
    let bin = only_tool("z3", dir.path());
    let emit = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("PATH", &bin)
        .env_remove("SHIKI_LEAN")
        .args([
            "prove",
            src.to_str().unwrap(),
            "--profile",
            "strict",
            "--proof-terms",
        ])
        .args(["--trust", "checked", "--emit-certificate"])
        .output()
        .unwrap();
    assert!(
        emit.status.success(),
        "{}",
        String::from_utf8_lossy(&emit.stderr)
    );
    let mut p: Value = serde_json::from_slice(&emit.stdout).unwrap();
    assert_eq!(p["queries"][0]["trust"], "proof-tree-checked");
    let tree = p["queries"][0]["proofTree"].as_str().unwrap().to_owned();
    assert!(tree.contains("asserted"));
    fs::write(&cert, p.to_string()).unwrap();
    let replay_only = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("PATH", dir.path().join("none"))
            .env_remove("SHIKI_LEAN")
            .args([
                "prove",
                src.to_str().unwrap(),
                "--profile",
                "strict",
                "--proof-terms",
                "--trust",
                "checked",
                "--certificate",
                cert.to_str().unwrap(),
            ])
            .args(extra)
            .output()
            .unwrap()
    };
    let out = replay_only(&["--format", "json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "proof_tree_checked");
    assert_eq!(report["trust"], "proof-tree-checked");
    assert_eq!(report["certificateReplayed"], true);
    // A tree whose conclusion is not justified by its premises is rejected.
    for forged in [
        tree.replacen("asserted", "hypothesis", 1),
        tree.replacen("(<= ", "(>= ", 1),
        "((proof (asserted false)))".to_owned(),
    ] {
        p["queries"][0]["proofTree"] = serde_json::json!(forged);
        fs::write(&cert, p.to_string()).unwrap();
        assert!(
            !replay_only(&["--format", "json"]).status.success(),
            "{forged}"
        );
    }
    // Evidence of another level, or a changed precondition record.
    p["queries"][0]["proofTree"] = serde_json::json!(tree);
    for (field, value) in [
        ("lean", serde_json::json!("sha256:00")),
        ("solvers", serde_json::json!(["Z3 version 4.8.12"])),
        ("preconditionTrust", serde_json::json!("solver-trusted")),
        ("witness", serde_json::json!([-1])),
    ] {
        let mut forged = p.clone();
        forged["queries"][0][field] = value;
        fs::write(&cert, forged.to_string()).unwrap();
        assert!(
            !replay_only(&["--format", "json"]).status.success(),
            "{field}"
        );
    }
    // A proof tree replays without Z3 even where Lean is installed: Lean
    // is not consulted for a level the certificate does not claim.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(&cert, p.to_string()).unwrap();
        let lean = dir.path().join("fake-lean");
        fs::write(
            &lean,
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Lean (version 0.0.0-fake)'; exit 0; fi\necho 'SHIKI_LEAN_EOF'; exit 0\n",
        )
        .unwrap();
        fs::set_permissions(&lean, fs::Permissions::from_mode(0o755)).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("PATH", dir.path().join("none"))
            .env("SHIKI_LEAN", &lean)
            .args([
                "prove",
                src.to_str().unwrap(),
                "--profile",
                "strict",
                "--proof-terms",
                "--trust",
                "checked",
                "--certificate",
                cert.to_str().unwrap(),
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["status"], "proof_tree_checked");
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn solver_trusted_preconditions_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("f.shiki");
    let cert = dir.path().join("terms.json");
    fs::write(
        &src,
        "fn f(x:Int)->Int\nrequires x>=0\nrequires x<=1000\nrequires x*x>=4\nensures result>=x\n{x+1}",
    )
    .unwrap();
    let bin = only_tool("z3", dir.path());
    let prove = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("PATH", &bin)
            .env_remove("SHIKI_LEAN")
            .args(["prove", src.to_str().unwrap(), "--profile", "strict"])
            .args(["--proof-terms", "--trust", "solver"])
            .args(args)
            .output()
            .unwrap()
    };
    let out = prove(&["--emit-certificate"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let p: Value = serde_json::from_slice(&out.stdout).unwrap();
    let q = &p["queries"][0];
    assert_eq!(q["trust"], "solver-trusted");
    assert_eq!(q["preconditionTrust"], "solver-trusted");
    assert!(q["solvers"][0].as_str().unwrap().starts_with("Z3"), "{q}");
    assert!(
        q.get("proofTree").is_none() && q.get("lean").is_none(),
        "{q}"
    );
    fs::write(&cert, p.to_string()).unwrap();
    let cert = cert.to_str().unwrap();
    let out = prove(&["--certificate", cert, "--format", "json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "verified");
    assert_eq!(report["solver"], "z3");
}

#[test]
#[ignore = "requires z3 (CI)"]
fn general_lean_export_emits_quantified_and_array_theorems_with_z3() {
    let dir = tempfile::tempdir().unwrap();
    for (name, source) in [
        (
            "quantified",
            "fn first(a: Array[Int]) -> Int\nrequires a.len() > 0\nrequires a.len() < 1000\n\
             requires forall i: Int :: 0 <= i && i < a.len() ==> a[i] >= 0\nensures result >= 0\n{a[0]}",
        ),
        (
            "array",
            "fn put(a: Array[Int]) -> Array[Int]\nrequires a.len() > 2\nrequires a.len() < 1000\n\
             ensures result.len() == a.len()\nensures result[1] == 7\n\
             {let mut b = a\nb[1] = 7\nb}",
        ),
    ] {
        let src = dir.path().join(format!("{name}.shiki"));
        fs::write(&src, source).unwrap();
        let export = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(["prove", src.to_str().unwrap(), "--proof-terms"])
            .args(["--trust", "solver", "--emit-lean"])
            .output()
            .unwrap();
        assert!(export.status.success(), "{name}: {export:?}");
        let text = String::from_utf8(export.stdout).unwrap();
        assert!(text.contains("theorem "), "{name}");
        assert!(text.contains("Shiki obligation summary"), "{name}");
    }
}

#[test]
#[ignore = "requires z3 (CI)"]
fn proves_and_disproves_enum_set_and_enum_map_properties() {
    let source = r#"
enum Perm { Read, Write, Exec }

fn union_contains(a: EnumSet[Perm], b: EnumSet[Perm], p: Perm) -> Bool
  ensures result == (a.contains(p) || b.contains(p))
{
  a.union(b).contains(p)
}

fn insert_remove_diff(s: EnumSet[Perm], p: Perm) -> Bool
  ensures result
{
  let empty: EnumSet[Perm] = EnumSet.empty()
  let all: EnumSet[Perm] = EnumSet.all()
  empty.is_subset(s) &&
    s.is_subset(all) &&
    s.insert(p).contains(p) &&
    !s.remove(p).contains(p) &&
    s.intersection(all) == s &&
    s.difference(all).is_empty()
}

fn map_set_read(m: EnumMap[Perm, Int], k: Perm, v: Int) -> Int
  ensures result == v
{
  let m2 = m.set(k, v)
  m2[k]
}

fn map_other_unchanged(m: EnumMap[Perm, Int], v: Int) -> Int
  ensures result == m[Perm.Write]
{
  let m2 = m.set(Perm.Read, v)
  m2.get(Perm.Write)
}

fn bad_subset(a: EnumSet[Perm], b: EnumSet[Perm]) -> Bool
  ensures result
{
  a.is_subset(b)
}
"#;
    let out = run(source, &["prove"], false);
    let report = result(&out);
    assert_eq!(report["functions"][0]["status"], "proven", "{report}");
    assert_eq!(report["functions"][1]["status"], "proven", "{report}");
    assert_eq!(report["functions"][2]["status"], "proven", "{report}");
    assert_eq!(report["functions"][3]["status"], "proven", "{report}");
    assert_eq!(report["functions"][4]["status"], "disproven", "{report}");
}

#[test]
fn standard_trait_rewrites_report_unsupported_in_prove() {
    let source = r#"
@derive(Eq, Ord)
struct Meter { v: Int }
fn ordered(a: Meter, b: Meter) -> Bool
  ensures result == true || result == false
{ a < b }
"#;
    let out = run(source, &["prove"], true);
    assert!(!out.status.success());
    let report = result(&out);
    let row = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["function"] == "ordered")
        .unwrap_or_else(|| panic!("{report}"));
    assert_eq!(row["status"], "unknown", "{report}");
    assert!(
        row["reason"]
            .as_str()
            .unwrap()
            .contains("standard trait operations are unsupported"),
        "{report}"
    );
}

#[test]
fn prove_verifies_struct_defaults_and_rejects_unsupported_default_cleanly() {
    let source = r#"
struct Opts {
  tol: Int = 10,
  max_iter: Int = 100,
  extra: Int,
}
fn build(x: Int) -> Int
  requires x >= 0
  ensures result == x + 110
{
  let o = Opts { extra: x, .. }
  o.tol + o.max_iter + o.extra
}
"#;
    let out = run(source, &["prove"], true);
    let report = result(&out);
    let row = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["function"] == "build")
        .unwrap_or_else(|| panic!("{report}"));
    // When Z3 is installed it proves the postcondition; otherwise it reports solver unavailable without panicking.
    assert!(
        matches!(row["status"].as_str(), Some("proven" | "unknown")),
        "{report}"
    );
    if out.status.success() {
        assert_eq!(row["status"], "proven", "{report}");
    }
    // Synthesized @default$ helpers are never emitted as user proof rows.
    assert!(
        !report["functions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["function"]
                .as_str()
                .is_some_and(|n| n.contains("@default$"))),
        "{report}"
    );

    // A default expression using a standard trait reports `unknown` cleanly without panicking.
    let trait_default = r#"
@derive(Default)
struct Inner { v: Int }
struct Outer { inner: Inner = Inner.default(), x: Int }
fn make(x: Int) -> Int
  ensures result == x
{
  let o = Outer { x: x, .. }
  o.x
}
"#;
    let out2 = run(trait_default, &["prove"], true);
    assert!(!out2.status.success());
    let report2 = result(&out2);
    let row2 = report2["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["function"] == "make")
        .unwrap_or_else(|| panic!("{report2}"));
    assert_eq!(row2["status"], "unknown", "{report2}");
}

#[test]
fn prove_default_field_soundness_and_filters() {
    // Regression test for P0-2: local array inside a default body must NOT
    // clobber a caller's array binding `a`.
    let array_shadow = r#"
struct S {
  x: Int = {
    let a = [99]
    a[0]
  }
}
fn bad(a: Array[Int]) -> Int
  requires a.len() == 1 && a[0] == 1
  ensures result == 99
{
  let _ = S { .. }
  a[0]
}
"#;
    let out = run(array_shadow, &["prove"], true);
    assert!(!out.status.success(), "unsound proof succeeded: {out:?}");
    let report = result(&out);
    let row = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["function"] == "bad")
        .unwrap_or_else(|| panic!("{report}"));
    assert_ne!(row["status"], "proven", "{report}");

    // Regression test for P0-3: `return` inside a default body must NOT act as
    // an early return for the caller and prove an invalid postcondition.
    let return_in_default = r#"
struct S {
  x: Int = {
    if true { return 42 }
    0
  }
}
fn bad() -> Int
  ensures result == 42
{
  let _ = S { .. }
  0
}
"#;
    let out2 = run(return_in_default, &["prove"], true);
    assert!(
        !out2.status.success(),
        "unsound return proof succeeded: {out2:?}"
    );
    let report2 = result(&out2);
    let row2 = report2["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["function"] == "bad")
        .unwrap_or_else(|| panic!("{report2}"));
    assert_eq!(row2["status"], "unknown", "{report2}");
    assert!(
        row2["reason"]
            .as_str()
            .unwrap()
            .contains("early return in default field value is unsupported"),
        "{report2}"
    );

    // Regression test for P1-6: `--strict` and `--proof-terms` filter out both
    // `@default$` helpers and auto-`Default` derived impls (including generic `Bag[T]`).
    let strict_src = r#"
struct Bag[T] {
  items: Array[T] = [],
}
struct Opts {
  tol: Int = 10,
  extra: Int,
}
fn add(x: Int) -> Int
  requires x >= 0 && x <= 100
  ensures result == x + 10
{
  let o = Opts { extra: x, .. }
  o.tol + o.extra
}
"#;
    let out3 = run(strict_src, &["prove", "--profile", "strict"], true);
    let report3 = result(&out3);
    let fns: Vec<&str> = report3["functions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["function"].as_str())
        .collect();
    assert_eq!(fns, vec!["add"], "{report3}");

    // `--proof-terms` (including with `--profile strict`) must skip `@default$`
    // and auto-`Default` methods on `Bag[T]` and `Opts`, proving `inc` cleanly.
    let terms_src = r#"
struct Bag[T] {
  items: Array[T] = [],
}
struct Opts {
  tol: Int = 10,
}
fn inc(x: Int) -> Int
  requires x >= 0 && x <= 100
  ensures result == x + 1
{
  x + 1
}
"#;
    let out4 = run(
        terms_src,
        &["prove", "--profile", "strict", "--proof-terms"],
        true,
    );
    let report4 = result(&out4);
    assert!(
        out4.status.success(),
        "prove --profile strict --proof-terms failed: {report4}"
    );
    let term_fns: Vec<&str> = report4["functions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["function"].as_str())
        .collect();
    assert_eq!(term_fns, vec!["inc"], "{report4}");
}

/// A counterexample shows where the obligation fails in lines and columns
/// and the inputs as Shiki values; literals and updates of a record with an
/// invariant must establish it (ADR 0166).
#[test]
#[ignore = "requires Z3"]
fn counterexamples_show_positions_and_values_and_literals_check_invariants() {
    let src = r#"struct Range { lo: Int, hi: Int, invariant lo <= hi }

fn shrink(r: Range, by: Int) -> Range
  requires by >= 0 && by <= 100 && r.lo > -1000 && r.hi < 1000
{
  Range { hi: r.hi - by, ..r }
}

fn widen(r: Range, by: Int) -> Range
  requires by >= 0 && by <= 100 && r.hi < 1000
{
  Range { hi: r.hi + by, ..r }
}

fn make(a: Int) -> Range
  requires a >= 0 && a < 1000
{
  Range { lo: 0, hi: a }
}

fn first(xs: Array[Int], small: I8, o: Option[(Int, Bool)]) -> Int
  requires xs.len() > 2
  ensures result > 0
{
  xs[0]
}
"#;
    let out = run(src, &["prove"], false);
    let report = result(&out);
    let rows: std::collections::HashMap<_, _> = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["function"].as_str().unwrap().to_owned(), row.clone()))
        .collect();
    assert_eq!(rows["widen"]["status"], "proven", "{}", rows["widen"]);
    assert_eq!(rows["make"]["status"], "proven", "{}", rows["make"]);
    let shrink = &rows["shrink"];
    assert_eq!(shrink["status"], "disproven", "{shrink}");
    let violation = &shrink["violations"][0];
    assert_eq!(violation["kind"], "invariant", "{shrink}");
    assert_eq!(
        (violation["line"].as_u64(), violation["column"].as_u64()),
        (Some(6), Some(3))
    );
    let values = shrink["counterexample"]["values"].as_array().unwrap();
    assert_eq!(values[0]["name"], "r");
    assert!(
        values[0]["value"]
            .as_str()
            .unwrap()
            .starts_with("Range { lo: "),
        "{shrink}"
    );
    assert_eq!(values[1]["name"], "by");
    let first = &rows["first"];
    assert_eq!(first["status"], "disproven", "{first}");
    assert_eq!(first["violations"][0]["kind"], "postcondition");
    assert_eq!(first["violations"][0]["line"], 23);
    let values = first["counterexample"]["values"].as_array().unwrap();
    let names: Vec<_> = values.iter().map(|v| v["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["xs", "small", "o"]);
    let xs = values[0]["value"].as_str().unwrap();
    assert!(
        xs.starts_with('[') && xs.matches(", ").count() >= 2,
        "{first}"
    );
    let small: i64 = values[1]["value"].as_str().unwrap().parse().unwrap();
    assert!((-128..=127).contains(&small), "{first}");
    let o = values[2]["value"].as_str().unwrap();
    assert!(o == "None" || o.starts_with("Some(("), "{first}");
    // The text report prints the same.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("ranges.shiki");
    fs::write(&path, src).unwrap();
    let text = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("prove")
        .arg(&path)
        .output()
        .unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains(&format!(
            "  invariant may fail at {}:6:3\n  counterexample: r = Range {{ lo: ",
            path.display()
        )),
        "{text}"
    );
}
