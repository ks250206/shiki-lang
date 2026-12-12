use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const EXAMPLE: &str = include_str!("../../../examples/proof-terms.shiki");
const BRANCH: &str =
    "fn greater(x:Int,y:Int)->Int\nensures result>=x\nensures result>=y\n{if x>=y {x}else{y}}";

fn run(src: &Path, args: &[&str]) -> Output {
    // A successful replay must not depend on Z3 or Lean.
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("PATH", src.parent().unwrap())
        .arg("prove")
        .arg(src)
        .args(["--profile", "strict", "--proof-terms"])
        .args(args)
        .output()
        .unwrap()
}

fn ok(out: Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn check(source: &str) -> Output {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("test.shiki");
    fs::write(&src, source).unwrap();
    run(&src, &["--format", "json"])
}

#[test]
fn checks_branching_linear_arithmetic_and_boolean_connectives_without_a_solver() {
    for src in [
        EXAMPLE,
        BRANCH,
        "fn scale(x:Int)->Int\nrequires x>= -100\nrequires x<=100\nensures result==x+x+x\n{3*x}",
        "fn bounded(ok:Bool,x:Int)->Bool\nrequires ok && x>5\nensures result==ok\n{if ok {x>0}else{false}}",
        "fn neq(x:Int,y:Int)->Bool\nensures result==(x!=y)\n{x<y || x>y}",
        "fn safe(x:Int)->Int\nensures result>=x\n{if x<Int.MAX {x+1}else{x}}",
        "fn ordered(a:Int,b:Int,c:Int)->Int\nrequires a<b\nrequires b<=c\nensures result>a\n{c}",
        "fn both(a:Int,b:Int)->Int\nrequires a>=2\nrequires b>=3\nrequires a<=50\nrequires b<=40\nensures result>=5\n{a+b}",
    ] {
        let report = ok(check(src));
        assert_eq!(report["status"], "kernel_checked");
        assert_eq!(report["trust"], "kernel");
        assert!(report["solver"].is_null());
        assert_eq!(report["certificateReplayed"], false);
    }
}

#[test]
fn no_fallback_on_false_unsupported_or_inconsistent_goals() {
    for src in [
        "fn overflow(x:Int)->Int{x+1}",
        "fn bad(x:Int)->Int\nensures result>x\n{x}",
        "fn bad(x:Int)->Int\nensures result>x\n{if x<Int.MAX {x+1}else{x}}",
        "fn bad(a:Int,b:Int)->Bool\nensures result==(a!=b)\n{a<b}",
        "fn bad(b:Bool)->Bool\nensures result\n{!b}",
        "fn impossible(x:Int)->Int\nrequires x>x\nensures result>x\n{x}",
        "axiom bad: 1 == 0\nfn ident(x:Int)->Int{x}",
        "fn nonlinear(x:Int)->Int\nrequires x==0\n{x*x}",
        "fn quotient(x:Int)->Int{x/2}",
        "fn float(x:F64)->F64{x}",
        "enum List { Nil, Cons(Int,List) }\nfn ident(x:List)->List{x}",
        "theorem only: 0 == 0 by { simp }",
        "fn big(a:Int,b:Int,c:Int,d:Int,e:Int,f:Int,g:Int,h:Int,i:Int,j:Int,k:Int,l:Int,m:Int,n:Int,o:Int,p:Int,q:Int)->Int{a}",
    ] {
        let out = check(src);
        assert!(!out.status.success(), "{src}: {out:?}");
        let report: Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{src}: {out:?}"));
        assert_eq!(report["status"], "unverified");
        assert_eq!(report["code"], "SHK-K002");
        assert!(
            !report["reason"].as_str().unwrap().contains("Z3"),
            "{report}"
        );
    }
}

#[test]
fn replay_checks_supplied_terms_even_when_they_differ_from_search() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("proof.shiki");
    let cert = dir.path().join("terms.json");
    fs::write(&src, EXAMPLE).unwrap();
    let mut p = ok(run(&src, &["--emit-certificate"]));
    assert_eq!(p["schemaVersion"], 2);
    assert_eq!(p["trust"], "kernel");
    assert_eq!(p["queries"].as_array().unwrap().len(), 2);
    let q = &mut p["queries"][0];
    assert_eq!(q["witness"], json!([1]));
    assert!(q["smtlib"].as_str().unwrap().contains("bad1"));
    q["witness"] = json!([99]);
    // Positive rescaling is a different, equally valid proof. Merely
    // regenerating the producer's output would reject this certificate.
    for n in q["refutations"][0].as_array_mut().unwrap() {
        *n = json!(3 * n.as_u64().unwrap());
    }
    fs::write(&cert, p.to_string()).unwrap();
    let report = ok(run(
        &src,
        &["--certificate", cert.to_str().unwrap(), "--format", "json"],
    ));
    assert_eq!(report["certificateReplayed"], true);
    assert_eq!(report["status"], "kernel_checked");
}

#[test]
fn rejects_forged_terms_and_incomplete_coverage() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("proof.shiki");
    let cert = dir.path().join("terms.json");
    fs::write(&src, EXAMPLE).unwrap();
    let p = ok(run(&src, &["--emit-certificate"]));
    let reject = |fake: Value| {
        fs::write(&cert, fake.to_string()).unwrap();
        let out = run(
            &src,
            &["--certificate", cert.to_str().unwrap(), "--emit-lean"],
        );
        assert!(!out.status.success(), "{fake}");
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("SHK-K002"));
    };
    for (pointer, value) in [
        ("/schemaVersion", json!(1)),
        ("/compiler", json!("unknown")),
        ("/profile", json!("verified")),
        ("/trust", json!("solver-trusted")),
        ("/queries/0/name", json!("different")),
        ("/queries/0/file", json!(1)),
        ("/queries/0/smtlib", json!("(assert false)\n(check-sat)\n")),
        ("/queries/0/preconditions", Value::Null),
        ("/queries/0/witness", json!([0])),
        ("/queries/0/witness", json!([1, 1])),
        ("/queries/0/witness", Value::Null),
        ("/queries/1/witness", json!([])),
        ("/queries/0/refutations", json!([])),
        ("/queries/0/refutations/0", json!([1])),
        ("/queries/0/refutations/0/0", json!(-1)),
        ("/queries/0/refutations/0/0", json!(0)),
        ("/queries/0/refutations/0/2", json!(u64::MAX)),
        ("/queries/1/refutations/0/0", json!(0)),
    ] {
        let mut fake = p.clone();
        *fake.pointer_mut(pointer).unwrap() = value;
        reject(fake);
    }
    let mut fake = p.clone();
    fake["queries"][0]["axiom"] = json!(true);
    reject(fake);
    for pointer in [
        "/queries",
        "/queries/0/refutations",
        "/queries/0/refutations/0",
    ] {
        let mut missing = p.clone();
        missing
            .pointer_mut(pointer)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .pop();
        reject(missing);
        let mut extra = p.clone();
        let array = extra.pointer_mut(pointer).unwrap().as_array_mut().unwrap();
        array.push(array[0].clone());
        reject(extra);
    }
}

#[test]
fn source_hashes_cover_imports_and_profiles_cannot_be_mixed() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("entry.shiki");
    let dep = dir.path().join("dep.shiki");
    let cert = dir.path().join("terms.json");
    fs::write(&src, "import dep\nfn call()->Int {dep.twice(21)}").unwrap();
    let lib = "pub fn twice(x:Int)->Int\nrequires x==21\n{x+x}";
    fs::write(&dep, lib).unwrap();
    let p = ok(run(&src, &["--emit-certificate"]));
    assert_eq!(p["sources"].as_array().unwrap().len(), 2);
    fs::write(&cert, p.to_string()).unwrap();
    let opts = ["--certificate", cert.to_str().unwrap()];
    assert!(run(&src, &opts).status.success());
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("prove")
        .arg(&src)
        .arg("--proof-terms")
        .args(opts)
        .output()
        .unwrap();
    assert!(!out.status.success());
    fs::write(&dep, format!("{lib}\n")).unwrap();
    assert!(!run(&src, &opts).status.success());
}

#[test]
#[ignore = "requires Lean (CI)"]
fn lean_checks_actual_claims_multipliers_and_precondition_witnesses() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("proof.shiki");
    let cert = dir.path().join("terms.json");
    let target = dir.path().join("Proof.lean");
    fs::write(
        &src,
        format!("{EXAMPLE}\n{BRANCH}\nfn plain()->Bool\nensures result\n{{ true }}"),
    )
    .unwrap();
    let mut p = ok(run(&src, &["--emit-certificate"]));
    p["queries"][0]["witness"] = json!([99]);
    fs::write(&cert, p.to_string()).unwrap();
    let out = run(
        &src,
        &["--certificate", cert.to_str().unwrap(), "--emit-lean"],
    );
    assert!(out.status.success(), "{out:?}");
    let code = String::from_utf8(out.stdout).unwrap();
    assert!(code.contains("theorem noViolation2"));
    assert!(!code.contains("sorry") && !code.contains("axiom "));
    let lean = |text: &str| {
        fs::write(&target, text).unwrap();
        Command::new("lean")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../formal"))
            .arg("-DwarningAsError=true")
            .arg(&target)
            .output()
            .unwrap()
    };
    let result = lean(&code);
    assert!(result.status.success(), "{result:?}");
    let forged = code
        .replacen("⟨99, ?_⟩", "⟨0, ?_⟩", 1)
        .replacen("Shiki.Linear.combine 2 h0", "Shiki.Linear.combine 0 h0", 1)
        .replacen("(_v5 > _v0)", "(_v5 < _v0)", 1);
    let result = lean(&forged);
    let diagnostics = String::from_utf8_lossy(&result.stdout);
    assert!(
        !result.status.success() && diagnostics.matches("error:").count() >= 3,
        "{result:?}"
    );
}

#[test]
fn profile_dispatch_keeps_verified_and_strict_scope_distinct() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("scoped.shiki");
    fs::write(
        &src,
        "fn ident(x:Int)->Int\nensures result==x\n{x}\nfn unchecked(x:Int)->Int{x+1}",
    )
    .unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .arg("check")
            .arg(&src)
            .args(args)
            .env("PATH", dir.path())
            .output()
            .unwrap()
    };
    let out = ok(invoke(&[
        "--profile",
        "verified",
        "--proof-terms",
        "--format",
        "json",
    ]));
    assert_eq!(out["functions"][0]["status"], "kernel_checked");
    assert_eq!(out["functions"][1]["status"], "typed");
    let strict = invoke(&["--profile", "strict", "--proof-terms"]);
    assert!(!strict.status.success());
    assert!(String::from_utf8_lossy(&strict.stderr).contains("unchecked"));
    for flags in [
        vec!["--profile", "checked", "--proof-terms"],
        vec!["--profile", "strict", "--emit-lean"],
        vec![
            "--profile",
            "strict",
            "--proof-terms",
            "--emit-certificate",
            "--emit-lean",
        ],
        vec!["--profile", "strict", "--proof-terms", "--timeout-ms", "0"],
    ] {
        assert_eq!(invoke(&flags).status.code(), Some(2));
    }
}

fn expanded_terms(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf, Value) {
    let src = dir.join("recursive.shiki");
    let cert = dir.join("terms.json");
    let mutual = include_str!("../../../examples/mutual-contracts.shiki");
    let ieee = include_str!("../../../examples/ieee-rounding.shiki");
    fs::write(&src, format!("{mutual}\n{ieee}")).unwrap();
    let first = ok(run(&src, &["--emit-certificate"]));
    fs::write(&cert, first.to_string()).unwrap();
    (src, cert, first)
}

#[test]
fn closed_float_evidence_is_regenerated_before_export() {
    let dir = tempfile::tempdir().unwrap();
    let (src, cert, mut record) = expanded_terms(dir.path());
    let args = ["--certificate", cert.to_str().unwrap(), "--emit-lean"];
    let valid = run(&src, &args);
    assert!(valid.status.success(), "{valid:?}");
    assert!(String::from_utf8_lossy(&valid.stdout).contains("theorem ieee"));
    let facts = record["queries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find_map(|q| q.get_mut("ieee"))
        .unwrap();
    facts[0] = json!("false");
    fs::write(&cert, record.to_string()).unwrap();
    let rejected = run(&src, &args);
    assert!(!rejected.status.success() && rejected.stdout.is_empty());
}

#[test]
#[ignore = "requires Lean 4"]
fn lean_rechecks_merged_environments_recursive_contracts_and_ieee() {
    let dir = tempfile::tempdir().unwrap();
    let (src, cert, _) = expanded_terms(dir.path());
    let lean = dir.path().join("Merged.lean");
    let export = run(
        &src,
        &["--certificate", cert.to_str().unwrap(), "--emit-lean"],
    );
    assert!(export.status.success(), "{export:?}");
    let claims = String::from_utf8(export.stdout).unwrap();
    let check = |code: &str| {
        fs::write(&lean, code).unwrap();
        Command::new("lean")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../formal"))
            .arg("-DwarningAsError=true")
            .arg(&lean)
            .output()
            .unwrap()
    };
    let checked = check(&claims);
    assert!(checked.status.success(), "{checked:?}");
    let forged = claims.replacen(
        "root 4611686018427387904 4609047870845172685",
        "root 4611686018427387904 4609047870845172686",
        1,
    );
    assert_ne!(claims, forged);
    assert!(!check(&forged).status.success());
}
