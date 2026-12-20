//! Compiler bridge paths for selfhost_determinism.py capture.
#[path = "library.rs"]
mod library;
pub use library::library;

pub fn compiler_host() -> std::path::PathBuf {
    // MSVC links the import library, but the runtime and digest use the DLL.
    let mut host = library().to_owned();
    if cfg!(target_env = "msvc") {
        host.set_extension("dll.lib");
    }
    host
}

#[allow(dead_code)]
pub fn stage2_or_capture(seed: &std::path::Path, stage: &std::path::Path) {
    if let Some(prebuilt) = std::env::var_os("SHIKI_TEST_STAGE2") {
        let prebuilt = std::path::PathBuf::from(prebuilt);
        let parent = stage.parent().unwrap();
        std::fs::create_dir_all(parent).unwrap();
        std::fs::copy(&prebuilt, stage).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(stage).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(stage, perms).unwrap();
        }
        let bridge = library();
        let sibling = prebuilt
            .parent()
            .and_then(|dir| bridge.file_name().map(|name| dir.join(name)))
            .filter(|p| p.is_file());
        let src = sibling.as_deref().unwrap_or(bridge);
        std::fs::copy(src, parent.join(bridge.file_name().unwrap())).unwrap();
        return;
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
        .current_dir(root)
        .args(["scripts/selfhost_determinism.py", "capture"])
        .arg(seed)
        .arg("compiler/main.shiki")
        .arg(stage.parent().unwrap())
        .arg("--compiler-host")
        .arg(compiler_host())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}
