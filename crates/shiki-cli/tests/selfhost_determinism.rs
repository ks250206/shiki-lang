//! ADR 0301. Independent source roots, working directories and signed output names.
#![cfg(not(target_family = "wasm"))]

use serde_json::Value;
use std::{fs, path::Path, process::Command, thread, time::Duration};

fn ok(cmd: &mut Command) -> Vec<u8> {
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{cmd:?}: {output:?}");
    output.stdout
}

fn tool() -> Command {
    let mut cmd = Command::new(if cfg!(windows) { "python" } else { "python3" });
    cmd.arg(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/selfhost_determinism.py"
    ));
    cmd
}

fn compare(root: &Path, success: bool) -> Value {
    let result = tool()
        .current_dir(root)
        .args(["compare", "a", "b"])
        .output()
        .unwrap();
    assert_eq!(result.status.success(), success, "{result:?}");
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn independent_builds() {
    double_build(false);
}

#[test]
#[ignore = "Stage 1 currently rejects ast.Program.bitfields (SHK-B001), see ADR 0301"]
fn stage2_self_build() {
    double_build(true);
}

fn double_build(compiler: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let stage = root.join("stage1.exe");
    ok(Command::new(env!("CARGO"))
        .args([
            "run",
            "--locked",
            "-p",
            "shiki-cli",
            "--example",
            "stage1",
            "--",
        ])
        .arg(&stage));
    // IR capture must work before a new Core feature has native ABI support.
    let patterns = root.join("patterns.shiki");
    fs::write(
        &patterns,
        r#"fn classify(x: String) -> Int {
  match x { "linux" => 1, "macos" => 2, _ => 0 }
}
enum Token { Empty, Code(Int) }
fn digit(c: Char) -> Token { match c { '0' => Token.Empty, _ => Token.Code(c.to_int()) } }
fn main() {}"#,
    )
    .unwrap();
    let bytes = ok(Command::new(&stage)
        .arg("build")
        .arg(patterns)
        .args(["--emit", "core-json"]));
    let request: Value = serde_json::from_slice(&bytes).unwrap();
    let program: shiki_interpreter::ir::Program<shiki_interpreter::ir::core::Function> =
        serde_json::from_value(request["core"].clone()).unwrap();
    shiki_interpreter::ir::verify(&program).unwrap();
    for name in ["a", "b"] {
        if name == "b" {
            thread::sleep(Duration::from_millis(1100));
        }
        let src = root.join(format!("source-{name}"));
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        fs::create_dir(&src).unwrap();
        if compiler {
            for entry in fs::read_dir(repo.join("compiler")).unwrap() {
                let entry = entry.unwrap();
                if entry.path().extension().is_some_and(|ext| ext == "shiki") {
                    fs::copy(entry.path(), src.join(entry.file_name())).unwrap();
                }
            }
        } else {
            fs::create_dir(src.join("math")).unwrap();
            for file in ["main.shiki", "math/geometry.shiki"] {
                fs::copy(repo.join("examples/modules").join(file), src.join(file)).unwrap();
            }
        }
        let app = format!("out_{name}.exe");
        ok(tool()
            .current_dir(&src)
            .env("SHIKI_NOISE", name)
            .env("SOURCE_DATE_EPOCH", if name == "a" { "17" } else { "42" })
            .arg("capture")
            .arg(&stage)
            .arg("main.shiki")
            .arg(root.join(name))
            .arg("--name")
            .arg(&app));
        let mut executable = root.join(name).join(app);
        if compiler {
            let program = root.join(name).join("modules.exe");
            ok(Command::new(executable)
                .arg("build")
                .arg(repo.join("examples/modules/main.shiki"))
                .arg("-o")
                .arg(&program));
            executable = program;
        }
        assert_eq!(ok(&mut Command::new(executable)), b"25\n");
    }
    let report = compare(root, true);
    assert_eq!(report["ok"], true);
    println!("{report}");
    // Leave later faults in place to verify precedence.
    for (file, stage) in [
        ("out_b.exe", "link"),
        ("artifacts/program.o", "object"),
        ("artifacts/core.json", "ir"),
        ("artifacts/core.txt", "ir"),
    ] {
        let path = root.join("b").join(file);
        let mut bytes = fs::read(&path).unwrap();
        bytes[17] ^= 1;
        fs::write(path, bytes).unwrap();
        let diff = compare(root, false);
        assert_eq!(diff["stage"], stage);
        assert_eq!(diff["offset"], 17);
        assert_ne!(diff["left"]["byte"], diff["right"]["byte"]);
    }
}
