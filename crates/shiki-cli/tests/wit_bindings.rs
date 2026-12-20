use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn success(dir: &Path, args: &[&str]) -> String {
    let out = cli(dir, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn wit_bindings_generates_the_example_without_overwriting() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for f in ["labels.wit", "labels.wat", "main.shiki", "policy.json"] {
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/wit")
                .join(f),
            dir.join(f),
        )
        .unwrap();
    }
    let source = success(dir, &["wit-bindings", "labels.wit"]);
    assert_eq!(source, include_str!("../../../examples/wit/labels.shiki"));
    let generate = ["wit-bindings", "labels.wit", "-o", "labels.shiki"];
    success(dir, &generate);
    assert_eq!(
        success(dir, &["run", "main.shiki", "--policy", "policy.json"]),
        "測定\n42\n"
    );
    assert!(!cli(dir, &["run", "main.shiki"]).status.success());
    fs::write(dir.join("labels.shiki"), "existing").unwrap();
    assert!(!cli(dir, &generate).status.success());
    assert_eq!(
        fs::read_to_string(dir.join("labels.shiki")).unwrap(),
        "existing"
    );
}

#[test]
fn shiki_component_round_trips_through_generated_bindings() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("guest.shiki"),
        "pub fn caption(a: String, b: String) -> String { a + b }",
    )
    .unwrap();
    success(dir, &["build", "guest.shiki", "--target", "wit"]);
    success(
        dir,
        &[
            "build",
            "guest.shiki",
            "--target",
            "component",
            "-o",
            "guest.component.wasm",
        ],
    );
    success(dir, &["wit-bindings", "guest.wit", "-o", "api.shiki"]);
    fs::write(dir.join("policy.json"), r#"{"wit_modules":{"shiki:library/library":{"interface":"guest.wit","module":"guest.component.wasm","exports":["caption"]}}}"#).unwrap();
    fs::write(
        dir.join("main.shiki"),
        r#"import api
async fn main() effects { Async, Unsafe, Console } {
    println(await api.caption("north","🌙"))
}"#,
    )
    .unwrap();
    assert_eq!(
        success(dir, &["run", "main.shiki", "--policy", "policy.json"]),
        "Ok(\"north🌙\")\n"
    );
}

#[test]
fn wit_bindings_round_trips_shiki_build_wit_types_427() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("rt.shiki"),
        r#"pub enum Status {
  Good,
  Bad(Int),
  Pair(Int, F32),
}

pub fn check_f32(x: F32) -> Result[Status, String] {
  if x > 0.0f32 { Ok(Status.Good) } else { Ok(Status.Bad(1)) }
}

pub fn nested_opt(x: Option[Option[Int]]) -> Option[Option[Int]] {
  x
}

pub fn unit_results(flag: Bool) -> Result[Unit, String] {
  if flag { Ok(()) } else { Err("nope") }
}
"#,
    )
    .unwrap();
    success(
        dir,
        &["build", "--target", "wit", "-o", "rt.wit", "rt.shiki"],
    );
    let generated = success(dir, &["wit-bindings", "rt.wit", "-o", "client.shiki"]);
    assert!(generated.is_empty());
    let client = fs::read_to_string(dir.join("client.shiki")).unwrap();
    assert!(client.contains("pub enum Status"), "{client}");
    assert!(client.contains("x: F32"), "{client}");
    assert!(client.contains("Result[Status, String]"), "{client}");
    assert!(client.contains("Option[Option[Int]]"), "{client}");
    assert!(client.contains("Result[Unit, String]"), "{client}");
    success(dir, &["check", "client.shiki"]);
}
