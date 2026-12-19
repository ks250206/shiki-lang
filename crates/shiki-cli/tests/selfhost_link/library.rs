use serde_json::{Value, json};
use std::{env, path::Path, process::Command};

pub fn library() -> &'static Path {
    static LIB: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    LIB.get_or_init(|| {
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
        let output = cargo.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        for line in output.stdout.split(|&c| c == b'\n') {
            let Ok(msg) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            if msg["reason"] == "compiler-artifact"
                && msg["target"]["name"] == "shiki_compiler"
                && msg["target"]["crate_types"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("cdylib"))
            {
                for file in msg["filenames"].as_array().unwrap() {
                    let path = file.as_str().unwrap();
                    if path.ends_with(env::consts::DLL_SUFFIX) {
                        return path.into();
                    }
                }
            }
        }
        panic!("missing shiki_compiler cdylib artifact")
    })
}
