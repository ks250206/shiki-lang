use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn prebuilt_library() -> Option<PathBuf> {
    let raw = env::var_os("SHIKI_TEST_COMPILER_HOST_LIB").filter(|v| !v.is_empty())?;
    let path = PathBuf::from(raw);
    let canonical = fs::canonicalize(&path).unwrap_or_else(|e| {
        panic!(
            "SHIKI_TEST_COMPILER_HOST_LIB={} could not be resolved: {e}",
            path.display()
        )
    });
    assert!(
        canonical.is_file(),
        "SHIKI_TEST_COMPILER_HOST_LIB={} must be a regular file",
        canonical.display()
    );
    assert!(
        canonical
            .to_str()
            .is_some_and(|s| s.ends_with(env::consts::DLL_SUFFIX)),
        "SHIKI_TEST_COMPILER_HOST_LIB={} must end with {}",
        canonical.display(),
        env::consts::DLL_SUFFIX
    );
    Some(canonical)
}

pub fn library() -> &'static Path {
    static LIB: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    LIB.get_or_init(|| {
        if let Some(prebuilt) = prebuilt_library() {
            return prebuilt;
        }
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
