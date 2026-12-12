use serde_json::Value;
use std::{fs, process::Command};

fn notebook(source: &str, flags: &[&str]) -> String {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("demo.shiki"), source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir.path())
        .args(["notebook", "demo.shiki"])
        .args(flags)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn notebook_chart_and_approval_rules() {
    let source = include_str!("../../../examples/plot/notebook.shiki");
    let source = format!("{source}\nfn show() effects {{ Console }} {{ println(counts()) }}");
    let run = |flags: &[&str]| serde_json::from_str::<Value>(&notebook(&source, flags)).unwrap();
    let report = run(&[]);
    let cells = &report["cells"];
    assert_eq!(cells.as_array().unwrap().len(), 2);
    assert_eq!(cells[0]["name"], "counts");
    let chart: Value = serde_json::from_str(cells[0]["value"].as_str().unwrap()).unwrap();
    assert_eq!(
        chart["panels"][0]["series"][0]["y"],
        serde_json::json!([2.0, 5.0, 2.0, 2.0])
    );
    assert_eq!(cells[1]["status"], "approval_required");
    assert_eq!(cells[1]["dependencies"][0], "counts");
    let approved = run(&["--approve", "show"]);
    assert_eq!(
        approved["cells"][1]["stdout"].as_str().unwrap().trim(),
        cells[0]["value"].as_str().unwrap()
    );
    let html = notebook(&source.replace("標本", "</script><img>"), &["--html"]);
    assert!(html.contains("renderNotebook"));
    assert_eq!(html.matches("</script>").count(), 1);
    assert!(!html.contains("<img>"));
    assert!(html.contains("approval_required"));
}

#[test]
fn svg_export_and_interactive_view_share_axes_and_data() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/plot");
    let dir = tempfile::tempdir().unwrap();
    let policy = dir.path().join("files.json");
    fs::write(&policy, r#"{"create_root":"."}"#).unwrap();
    let run = |file: &str| {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(root)
            .args(["run", file, "--policy"])
            .arg(&policy)
            .args(["--", "result.svg"])
            .output()
            .unwrap()
    };
    let interactive = run("main.shiki");
    let tree: Value = serde_json::from_slice(&interactive.stdout).unwrap();
    assert_eq!(tree["panels"][0]["series"][1]["x"][5], 0.05);
    assert_eq!(tree["panels"][0]["series"][1]["y"][5], 2.62);
    assert!(run("save.shiki").status.success());
    let svg = fs::read_to_string(dir.path().join("result.svg")).unwrap();
    for p in tree["panels"].as_array().unwrap() {
        for key in ["x", "y"] {
            assert!(svg.contains(p[key]["label"].as_str().unwrap()));
        }
    }
    assert_eq!(svg.matches("<title>測定値").count(), 6);
    assert!(!run("save.shiki").status.success());
}
