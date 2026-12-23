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
    let mut bridge = None;
    let mut dirs = std::collections::BTreeSet::new();
    let mut linked_paths = std::collections::BTreeSet::<String>::new();
    for line in build.stdout.split(|&c| c == b'\n') {
        let Ok(msg) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        // Native libraries can live outside Cargo's artifact directories.
        if msg["reason"] == "build-script-executed" {
            for path in msg["linked_paths"].as_array().unwrap() {
                linked_paths.insert(path.as_str().unwrap().to_owned());
            }
        }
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
            } else if msg["target"]["name"] == "shiki_compiler"
                && path
                    .extension()
                    .is_some_and(|ext| ext == std::env::consts::DLL_EXTENSION)
            {
                bridge = Some(path.to_owned());
            }
        }
    }
    // A concurrent cargo build may replace the unversioned library while
    // rustc is compiling the generated source. Pin the bytes it will link.
    let source_library = library.expect("shiki_compiler rlib");
    let library = dir.path().join("libshiki_compiler.rlib");
    fs::copy(source_library, &library).unwrap();
    use sha2::{Digest, Sha256};
    let mut rustc = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
    // Use the same bridge identity as native stages. The Stage 1 executable
    // digest separately identifies the producer with its statically linked rlib.
    let bridge = bridge.expect("shiki_compiler cdylib");
    rustc.env(
        "SHIKI_BRIDGE_SHA256",
        format!("{:x}", Sha256::digest(fs::read(bridge).unwrap())),
    );
    rustc.args([
        "--edition=2024",
        "-Awarnings",
        "-Copt-level=1",
        "-Ccodegen-units=64",
    ]);
    // Every dependency adds a search path. In a deep checkout they exceed the
    // 32 KiB command line of Windows, so pass them in an argument file.
    let mut search = String::new();
    for path in dirs
        .iter()
        .map(|dir| dir.to_str().expect("UTF-8 artifact path"))
        .chain(linked_paths.iter().map(String::as_str))
    {
        search.push_str("-L\n");
        search.push_str(path);
        search.push('\n');
    }
    let args = dir.path().join("search.args");
    fs::write(&args, search).unwrap();
    rustc.arg(format!("@{}", args.display()));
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
