//! A C compiler for `--cc` which links the generated program with sanitizers.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Use ASan and UBSan when the host C compiler can link them.
pub fn wrapper(dir: &Path) -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let wrapper = dir.join("cc-san");
    fs::write(
        &wrapper,
        "#!/bin/sh\nexec cc -fsanitize=address,undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer \"$@\"\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(dir.join("probe.c"), "int main(void) { return 0; }\n").unwrap();
    let probe = Command::new(&wrapper)
        .current_dir(dir)
        .args(["probe.c", "-o", "probe.exe"])
        .output()
        .ok()?;
    let runs = probe.status.success()
        && Command::new(dir.join("probe.exe"))
            .status()
            .is_ok_and(|s| s.success());
    runs.then_some(wrapper)
}
