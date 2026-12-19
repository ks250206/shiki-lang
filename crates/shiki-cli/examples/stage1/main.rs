//! Stage 0 builder for the trusted compiler sources only (ADR 0297).
fn main() {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(build)
        .unwrap()
        .join()
        .unwrap();
}

fn build() {
    use std::{fs, path::Path, process::Command};
    let output = std::env::args_os().nth(1).expect("stage1 OUTPUT");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler");
    let source = fs::read_to_string(root.join("main.shiki")).unwrap();
    let program = shiki_syntax::load(&source, |path, _| {
        fs::read_to_string(root.join(format!("{path}.shiki")))
    })
    .unwrap();
    let checked = shiki_interpreter::check(&program).unwrap();
    let mut code = checked.lower_bootstrap().unwrap();
    code.push_str("mod frame {");
    code.push_str(include_str!("../../../shiki-interpreter/src/frame.rs"));
    code.push_str("}\n");
    code.push_str(include_str!("host.rs.in"));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("stage1.rs");
    fs::write(&file, code).unwrap();
    // Ask Cargo for the matching compiler library and dependency paths.
    // Never select an artifact by mtime: several profiles may coexist.
    let mut cargo = Command::new(env!("CARGO"));
    cargo.current_dir(env!("CARGO_MANIFEST_DIR")).args([
        "build",
        "--locked",
        "--lib",
        "-p",
        "shiki-cli",
        "--message-format=json",
    ]);
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    let build = cargo.output().unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let mut library = None;
    let mut dirs = std::collections::BTreeSet::new();
    for line in build.stdout.split(|&c| c == b'\n') {
        let Ok(msg) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        if msg["reason"] != "compiler-artifact" {
            continue;
        }
        for filename in msg["filenames"].as_array().unwrap() {
            let path = Path::new(filename.as_str().unwrap());
            dirs.insert(path.parent().unwrap().to_owned());
            if msg["target"]["name"] == "shiki_compiler"
                && path.extension().is_some_and(|ext| ext == "rlib")
            {
                library = Some(path.to_owned());
            }
        }
    }
    let library = library.expect("shiki_compiler rlib");
    let mut rustc = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
    rustc.args(["--edition=2024", "-Awarnings"]);
    for dir in dirs {
        rustc.arg("-L").arg(dir);
    }
    let status = rustc
        .arg("--extern")
        .arg(format!("shiki_compiler={}", library.display()))
        .arg(file)
        .arg("-o")
        .arg(output)
        .status()
        .unwrap();
    assert!(status.success());
}
