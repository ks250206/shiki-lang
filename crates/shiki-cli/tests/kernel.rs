use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Output},
};
fn run(file: &std::path::Path, cmd: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg(cmd)
        .arg(file)
        .args(args)
        .output()
        .unwrap()
}
fn json_of(output: Output) -> Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)))
}
const EXAMPLE: &str = include_str!("../../../examples/equality.shiki");

#[test]
fn check_proofs_then_erase() {
    let parsed = shiki_syntax::parse(EXAMPLE).unwrap();
    assert_eq!(parsed.cst.text(EXAMPLE), EXAMPLE);
    let checked = shiki_interpreter::check(&parsed).unwrap();
    assert_eq!(checked.proofs.len(), 4);
    let lowered = checked.lower().unwrap();
    assert!(!lowered.contains("add_zero") && !lowered.contains("evidence"));
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("theorem.shiki");
    fs::write(&file, EXAMPLE).unwrap();
    assert_eq!(run(&file, "run", &[]).stdout, b"42\n");
    let report = json_of(run(&file, "prove", &["--format", "json"]));
    assert_eq!(report["status"], "kernel_checked");
    assert_eq!(report["functions"][0]["status"], "typed");
    assert!(report["solver"].is_null());
    for src in [
        "theorem bad(n:Nat): n==n by {}",
        "theorem bad(n:Nat): n==n by { rfl; rfl }",
        "theorem bad(x:Nat,x:Nat): x==x by { rfl }",
        "theorem bad(h: x==x,x:Nat): x==x by { exact h }",
        "theorem bad(x:Nat): x==y by { rfl }",
        "theorem bad(x:Nat,y:Nat,h:x==y): x==1 by { exact h }",
        "theorem bad: 9223372036854775807+9223372036854775807+2==0 by { simp }",
    ] {
        fs::write(&file, src).unwrap();
        let out = run(&file, "check", &[]);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("SHK-K001"),
            "{src} {out:?}"
        );
    }
}

#[test]
fn assumptions_propagate_and_block_verification() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("assumed.shiki");
    fs::write(&file,"axiom gap: 0 == 1\ntheorem one: 1 == 0 by { symm; exact gap }\ntheorem two: 0 == 1 by { symm; apply one }").unwrap();
    for cmd in ["prove", "kernel"] {
        let out = run(&file, cmd, &["--format", "json"]);
        assert!(!out.status.success());
        let report = json_of(out);
        assert_eq!(report["theorems"][2]["axioms"], json!(["gap"]));
        assert_eq!(report["theorems"][2]["status"], "assumed");
    }
    assert!(
        !run(&file, "check", &["--profile", "verified"])
            .status
            .success()
    );
    assert!(
        !run(&file, "kernel", &["--emit-certificate"])
            .status
            .success()
    );
}

#[test]
fn replay_checks_terms_coverage_and_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("source.shiki");
    let path = tmp.path().join("proof.json");
    fs::write(&src, EXAMPLE).unwrap();
    let cert = json_of(run(&src, "kernel", &["--emit-certificate"]));
    let replay = |c: &Value| {
        fs::write(&path, c.to_string()).unwrap();
        run(&src, "kernel", &["--certificate", path.to_str().unwrap()])
            .status
            .success()
    };
    assert!(replay(&cert));
    for fake in [
        json!([]),
        json!(["Convert"]),
        json!([{"Use":{"name":"flip","args":["x","y","h"]}}]),
    ] {
        let mut altered = cert.clone();
        altered["terms"]["flip"] = fake;
        assert!(!replay(&altered));
    }
    let mut missing = cert.clone();
    missing["terms"].as_object_mut().unwrap().remove("chain");
    assert!(!replay(&missing));
    fs::write(&src, format!("{EXAMPLE}\n")).unwrap();
    assert!(!replay(&cert));
}

#[test]
fn finite_models_report_shortest_trace_and_deadlocks() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("model.json");
    let run_model = |m: &Value| {
        fs::write(&path, m.to_string()).unwrap();
        run(&path, "model", &[])
    };
    let mut m: Value =
        serde_json::from_str(include_str!("../../../examples/workflow.json")).unwrap();
    let good = run_model(&m);
    assert!(good.status.success());
    assert_eq!(json_of(good)["reachable"].as_array().unwrap().len(), 3);
    m["terminal"] = json!([]);
    assert_eq!(json_of(run_model(&m))["reason"], "deadlock");
    m["transitions"]
        .as_array_mut()
        .unwrap()
        .push(json!(["draft", "withdrawn"]));
    let bad = run_model(&m);
    assert!(!bad.status.success());
    assert_eq!(json_of(bad)["trace"], json!(["draft", "withdrawn"]));
    m["initial"] = json!("undefined");
    assert!(!run_model(&m).status.success());
}
