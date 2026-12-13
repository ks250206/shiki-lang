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
        .env_remove("SHIKI_LEAN")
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

const SQUARE: &str =
    "fn square(x:Int)->Int\nrequires x>=0\nrequires x<=1000\nensures result>=0\n{x*x}";

fn shiki(args: &[&str]) -> Output {
    let empty = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("PATH", empty.path())
        .env_remove("SHIKI_LEAN")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn trust_and_solver_flags_are_validated() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("proof.shiki");
    fs::write(&src, EXAMPLE).unwrap();
    let path = src.to_str().unwrap();
    for args in [
        vec!["prove", path, "--trust", "checked"],
        vec!["prove", path, "--solver", "z3"],
        vec!["prove", path, "--proof-terms", "--solver", "z3"],
        vec!["prove", path, "--proof-terms", "--trust", "maybe"],
        vec![
            "prove",
            path,
            "--proof-terms",
            "--trust",
            "solver",
            "--solver",
            "yices",
        ],
        vec![
            "prove",
            path,
            "--proof-terms",
            "--trust",
            "solver",
            "--solver",
            "z3,z3",
        ],
        vec!["prove", path, "--proof-terms", "--timeout-ms", "100"],
    ] {
        let out = shiki(&args);
        assert!(!out.status.success(), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn checked_trust_keeps_kernel_evidence_and_replays_schema_3() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("proof.shiki");
    let cert = dir.path().join("terms.json");
    fs::write(&src, EXAMPLE).unwrap();
    let checked = ["--trust", "checked"];
    let report = ok(run(&src, &[&checked[..], &["--format", "json"]].concat()));
    assert_eq!(report["status"], "kernel_checked");
    assert_eq!(report["trust"], "kernel");
    assert_eq!(report["requestedTrust"], "checked");
    assert_eq!(report["proofSystem"], "linear-integer");
    assert_eq!(report["trustLevels"], json!({"kernel": 2}));
    assert!(report["solver"].is_null());
    let mut p = ok(run(&src, &[&checked[..], &["--emit-certificate"]].concat()));
    assert_eq!(p["schemaVersion"], 3);
    assert_eq!(p["trust"], "checked");
    for q in p["queries"].as_array().unwrap() {
        assert_eq!(q["trust"], "kernel");
        assert!(q.get("proofTree").is_none() && q.get("lean").is_none());
    }
    fs::write(&cert, p.to_string()).unwrap();
    let replay = [&checked[..], &["--certificate", cert.to_str().unwrap()]].concat();
    let replayed = ok(run(&src, &[&replay[..], &["--format", "json"]].concat()));
    assert_eq!(replayed["certificateReplayed"], true);
    assert_eq!(replayed["status"], "kernel_checked");
    // Schema 3 is not a kernel certificate, and kernel replay of it fails.
    let kernel = run(
        &src,
        &["--certificate", cert.to_str().unwrap(), "--format", "json"],
    );
    assert!(!kernel.status.success());
    let reject = |fake: &Value| {
        fs::write(&cert, fake.to_string()).unwrap();
        let out = run(&src, &[&replay[..], &["--emit-lean"]].concat());
        assert!(!out.status.success(), "{fake}");
        assert!(out.stdout.is_empty());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("SHK-K002"), "{fake}: {err}");
    };
    // A query without a trust level, a claimed level stronger evidence
    // cannot back, and an unknown level are all rejected.
    let original = p.clone();
    p["queries"][0].as_object_mut().unwrap().remove("trust");
    reject(&p);
    let mut p = original.clone();
    p["queries"][0]["trust"] = json!("proof-tree-checked");
    reject(&p);
    let mut p = original.clone();
    p["queries"][0]["trust"] = json!("kernel-ish");
    reject(&p);
    let mut p = original.clone();
    p["queries"][0]["trust"] = json!("solver-trusted");
    reject(&p);
    // Kernel entries carry no other evidence.
    for (field, value) in [
        ("proofTree", json!("((proof (asserted false)))")),
        ("lean", json!("sha256:00")),
        ("solvers", json!(["Z3 version 4.8.12"])),
        ("preconditionTrust", json!("solver-trusted")),
    ] {
        let mut p = original.clone();
        p["queries"][0][field] = value;
        reject(&p);
    }
}

/// A stand-in `lean` that reports a version and then behaves as `body`.
#[cfg(unix)]
fn fake_lean(dir: &Path, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("fake-lean");
    fs::write(
        &path,
        format!("#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Lean (version 0.0.0-fake)'; exit 0; fi\n{body}\n"),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
#[cfg(unix)]
fn an_incomplete_lean_run_closes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("square.shiki");
    fs::write(&src, SQUARE).unwrap();
    for body in [
        // Exits cleanly without checking anything.
        "exit 0",
        // Reports one error, then aborts before the end of the file.
        "echo \"$1:100:0: error: unsolved goals\"; exit 134",
        // Reports one error and exits as if done, but stopped early.
        "echo \"$1:100:0: error: unsolved goals\"; exit 1",
        // Crashes with output no theorem accounts for.
        "echo 'INTERNAL PANIC: out of memory'; exit 1",
    ] {
        let lean = fake_lean(dir.path(), body);
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("PATH", dir.path().join("none"))
            .env("SHIKI_LEAN", &lean)
            .args(["prove", src.to_str().unwrap(), "--profile", "strict"])
            .args(["--proof-terms", "--trust", "checked", "--format", "json"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{body}: {out:?}");
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        let reason = report["reason"].as_str().unwrap();
        assert!(
            reason.contains("Lean: the check did not complete"),
            "{body}: {reason}"
        );
    }
}

#[test]
fn general_goals_are_never_labelled_beyond_the_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("square.shiki");
    fs::write(&src, SQUARE).unwrap();
    // Kernel trust is unchanged: nonlinear goals fail.
    assert!(!run(&src, &["--format", "json"]).status.success());
    // Without Z3 or Lean nothing independent can be established.
    let out = run(&src, &["--trust", "checked", "--format", "json"]);
    assert!(!out.status.success());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["status"], "unverified");
    assert_eq!(report["code"], "SHK-K002");
    let reason = report["reason"].as_str().unwrap();
    assert!(reason.contains("Lean: unavailable"), "{reason}");
    assert!(reason.contains("proof tree: Z3 unavailable"), "{reason}");
    // An unavailable alternative solver degrades cleanly.
    let out = run(
        &src,
        &["--trust", "solver", "--solver", "cvc5", "--format", "json"],
    );
    assert!(!out.status.success());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["code"], "SHK-K002");
    assert!(
        report["reason"]
            .as_str()
            .unwrap()
            .contains("solver cvc5: unavailable")
    );
}

/// A directory holding only a link to `tool` from the caller's `PATH`.
fn only(tool: &str, dir: &Path) -> std::path::PathBuf {
    let found = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|p| p.join(tool))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{tool} not on PATH"));
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(found, bin.join(tool)).unwrap();
    bin
}

#[test]
#[ignore = "requires Z3"]
fn proof_trees_are_rechecked_on_replay_without_z3() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("square.shiki");
    let cert = dir.path().join("terms.json");
    fs::write(&src, SQUARE).unwrap();
    let bin = only("z3", dir.path());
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
    let mut p = ok(emit);
    assert_eq!(p["queries"][0]["trust"], "proof-tree-checked");
    let tree = p["queries"][0]["proofTree"].as_str().unwrap().to_owned();
    assert!(tree.contains("asserted"));
    fs::write(&cert, p.to_string()).unwrap();
    let replay = [
        "--trust",
        "checked",
        "--certificate",
        cert.to_str().unwrap(),
    ];
    let report = ok(run(&src, &[&replay[..], &["--format", "json"]].concat()));
    assert_eq!(report["status"], "proof_tree_checked");
    assert_eq!(report["trust"], "proof-tree-checked");
    assert_eq!(report["certificateReplayed"], true);
    // A tree whose conclusion is not justified by its premises is rejected.
    for forged in [
        tree.replacen("asserted", "hypothesis", 1),
        tree.replacen("(<= ", "(>= ", 1),
        "((proof (asserted false)))".to_owned(),
    ] {
        p["queries"][0]["proofTree"] = json!(forged);
        fs::write(&cert, p.to_string()).unwrap();
        let out = run(&src, &[&replay[..], &["--format", "json"]].concat());
        assert!(!out.status.success(), "{forged}");
    }
    // Evidence of another level, or a changed precondition record.
    p["queries"][0]["proofTree"] = json!(tree);
    for (field, value) in [
        ("lean", json!("sha256:00")),
        ("solvers", json!(["Z3 version 4.8.12"])),
        ("preconditionTrust", json!("solver-trusted")),
        ("witness", json!([-1])),
    ] {
        let mut forged = p.clone();
        forged["queries"][0][field] = value;
        fs::write(&cert, forged.to_string()).unwrap();
        let out = run(&src, &[&replay[..], &["--format", "json"]].concat());
        assert!(!out.status.success(), "{field}");
    }
    // A proof tree replays without Z3 even where Lean is installed: Lean
    // is not consulted for a level the certificate does not claim.
    #[cfg(unix)]
    {
        fs::write(&cert, p.to_string()).unwrap();
        let lean = fake_lean(dir.path(), "echo 'SHIKI_LEAN_EOF'; exit 0");
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("PATH", dir.path().join("none"))
            .env("SHIKI_LEAN", &lean)
            .args([
                "prove",
                src.to_str().unwrap(),
                "--profile",
                "strict",
                "--proof-terms",
            ])
            .args(replay)
            .args(["--format", "json"])
            .output()
            .unwrap();
        let report = ok(out);
        assert_eq!(report["status"], "proof_tree_checked");
    }
}

#[test]
#[ignore = "requires Z3"]
fn solver_trusted_preconditions_round_trip() {
    // The goal has a proof tree, but only a solver shows the nonlinear
    // precondition satisfiable: the query is solver-trusted, recorded with
    // solver evidence as its replay re-establishes it.
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("f.shiki");
    let cert = dir.path().join("terms.json");
    fs::write(
        &src,
        "fn f(x:Int)->Int\nrequires x>=0\nrequires x<=1000\nrequires x*x>=4\nensures result>=x\n{x+1}",
    )
    .unwrap();
    let bin = only("z3", dir.path());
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
    let p = ok(prove(&["--emit-certificate"]));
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
    let report = ok(prove(&["--certificate", cert, "--format", "json"]));
    assert_eq!(report["status"], "verified");
    assert_eq!(report["solver"], "z3");
}

#[test]
#[ignore = "requires Lean 4 and Z3"]
fn lean_export_of_general_queries_typechecks() {
    let formal = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../formal");
    let dir = tempfile::tempdir().unwrap();
    let sources = [
        ("linear", BRANCH),
        ("nonlinear", SQUARE),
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
        (
            "enum",
            "enum Shape {\n  Dot,\n  Box(Int),\n}\nfn area(s: Shape) -> Int\nensures result >= 0\n\
             {match s {\n Box(n) if n > 0 => n,\n _ => 0,\n}}",
        ),
    ];
    for (name, source) in sources {
        let src = dir.path().join(format!("{name}.shiki"));
        fs::write(&src, source).unwrap();
        // Lean runs where the export will be checked, so the toolchain of
        // `formal/` decides which goals the tactics close.
        let export = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(&formal)
            .args(["prove", src.to_str().unwrap(), "--proof-terms"])
            .args(["--trust", "solver", "--emit-lean"])
            .output()
            .unwrap();
        assert!(export.status.success(), "{name}: {export:?}");
        let text = String::from_utf8(export.stdout).unwrap();
        assert!(text.contains("theorem "), "{name}");
        assert!(
            text.contains("Shiki obligation summary") || name == "linear",
            "{name}"
        );
        let lean = dir.path().join(format!("{name}.lean"));
        fs::write(&lean, &text).unwrap();
        let checked = Command::new("lean")
            .current_dir(&formal)
            .arg(&lean)
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&checked.stdout);
        assert!(
            checked.status.success() && !log.contains("error"),
            "{name}: {log}"
        );
        // Every `sorry` the summary reports is the only gap Lean sees.
        let open = text.matches("\n  sorry\n").count();
        assert_eq!(
            log.matches("declaration uses 'sorry'").count(),
            open,
            "{name}: {log}"
        );
    }
}
