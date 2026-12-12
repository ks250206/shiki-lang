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

#[test]
fn temporal_properties_cover_all_paths_and_report_finite_or_repeating_witnesses() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("machine.json");
    let model = |m: &Value| {
        fs::write(&file, m.to_string()).unwrap();
        run(&file, "model", &[])
    };
    let mut m: Value =
        serde_json::from_str(include_str!("../../../examples/workflow.json")).unwrap();
    m["temporal"] = json!([
        {"op":"AG","states":["draft","review","published"]},
        {"op":"AF","states":["review"]},
        {"op":"AGAF","states":["review","published"]},
    ]);
    let out = model(&m);
    assert!(out.status.success());
    assert_eq!(json_of(out)["temporal"], m["temporal"]);
    m["temporal"][1]["states"] = json!(["published"]);
    let bad = model(&m);
    assert!(!bad.status.success());
    let witness = json_of(bad);
    assert_eq!(witness["propertyIndex"], 1);
    assert_eq!(witness["trace"], json!(["draft", "review", "draft"]));
    assert_eq!(witness["loopStart"], 0);
    m["temporal"] = json!([{"op":"AG","states":["draft","review"]}]);
    assert_eq!(
        json_of(model(&m))["trace"],
        json!(["draft", "review", "published"])
    );
    m["temporal"] = json!([{"op":"AF","states":["draft"]}]);
    assert!(model(&m).status.success());
    m["temporal"][0]["op"] = json!("AGAF");
    let witness = json_of(model(&m));
    assert_eq!(witness["witness"], "terminal");
    assert_eq!(witness["from"], 1);
    assert_eq!(witness["trace"], json!(["draft", "review", "published"]));
    m["transitions"][1] = json!(["review", "review"]);
    let witness = json_of(model(&m));
    assert_eq!(witness["witness"], "cycle");
    assert_eq!(witness["trace"], json!(["draft", "review", "review"]));
    assert_eq!(witness["loopStart"], 1);
    for prop in [
        json!({"op":"AG","states":["undefined"]}),
        json!({"op":"AF","states":[]}),
        json!({"op":"unknown","states":["draft"]}),
        json!({"op":"AF","states":["review"],"fairness":true}),
    ] {
        m["temporal"] = json!([prop]);
        let bad = model(&m);
        assert!(!bad.status.success());
        assert!(String::from_utf8_lossy(&bad.stderr).contains("SHK-M001"));
    }
}

#[test]
fn vector_lengths_and_indices_are_rechecked_after_each_dependent_substitution() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("vector.shiki");
    let cert = temp.path().join("vector.json");
    let src = "
theorem flip_at(n: Nat, v: Vector[Nat, n + 1], i: Fin[1+n], x: Nat, h: v[i] == x):
    x == v[i] by { symm; exact h }
theorem use_at(m: Nat, a: Vector[Nat, 1 + m], j: Fin[a.len()], y: Nat, h: a[j] == y):
    y == a[j] by { apply flip_at(m, a, j, y, h) }
theorem length(k: Nat, b: Vector[Nat, k + 1], i: Fin[b.len()]):
    b[i] + b.len() == 1 + k + b[i] by { simp }
fn main() effects { Console } { println(7) }";
    fs::write(&file, src).unwrap();
    let mut proof = json_of(run(&file, "kernel", &["--emit-certificate"]));
    let replay = |c: &Value| {
        fs::write(&cert, c.to_string()).unwrap();
        run(&file, "kernel", &["--certificate", cert.to_str().unwrap()])
            .status
            .success()
    };
    assert!(replay(&proof));
    assert_eq!(run(&file, "run", &[]).stdout, b"7\n");
    proof["terms"]["use_at"][0]["Use"]["args"][0] = json!("y");
    assert!(!replay(&proof));
    for bad in [
        "theorem bad(n:Nat,v:Vector[Nat,n],i:Fin[n+1]): v[i]==v[i] by {rfl}",
        "theorem bad(n:Nat,v:Vector[Nat,n],i:Nat): v[i]==v[i] by {rfl}",
        "theorem bad(n:Nat,i:Fin[n]): i==i by {rfl}",
        "theorem bad(i:Fin[n],n:Nat): n==n by {rfl}",
        "theorem bad(n:Nat,v:Vector[Nat,n]): v.len()==n+1 by {simp}",
        "theorem bad(n:Nat,v:Vector[Nat,n],i:Fin[n],j:Fin[n]): v[i]==v[j] by {rfl}",
        "theorem bad(n:Nat,v:Vector[Nat,n],u:Vector[Nat,n],i:Fin[n]): v[i]==u[i] by {rfl}",
        "theorem bad(n:Nat,v:Vector[Nat,n],i:Fin[n]): n.len()==n by {rfl}",
        "theorem bad(v:Vector[Nat,9223372036854775807+1]): v.len()+v.len()==0 by {simp}",
    ] {
        fs::write(&file, bad).unwrap();
        let out = run(&file, "kernel", &[]);
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("SHK-K001"),
            "{bad} {out:?}"
        );
    }
}
