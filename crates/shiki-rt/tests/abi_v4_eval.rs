//! Issue #618: the ABI v4 layout prototype (benchmarks/native/abi_v4_eval).
//! Nothing here is linked into the shipped runtime, which stays on ABI v3.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

const SOURCE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../benchmarks/native/abi_v4_eval"
);
const SANITIZE: [&str; 4] = [
    "-g",
    "-fsanitize=address,undefined",
    "-fno-sanitize-recover=all",
    "-fno-omit-frame-pointer",
];

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("shiki-v4-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn build(source: &Path, exe: &Path, flags: &[&str]) -> Result<(), String> {
    let out = Command::new("cc")
        .args(["-std=c99", "-O1", "-pthread"])
        .args(flags)
        .arg(source)
        .arg("-o")
        .arg(exe)
        .output()
        .unwrap();
    if out.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&out.stderr).into_owned())
}

fn execute(exe: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new(exe);
    command.args(args);
    // Apple's AddressSanitizer rejects this option.
    if cfg!(target_os = "linux") {
        command.env("ASAN_OPTIONS", "detect_leaks=1");
    }
    let out = command.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("{}: {out:?}", exe.display()));
    }
    Ok(String::from_utf8(out.stdout).unwrap())
}

fn run(exe: &Path, args: &[&str]) -> String {
    execute(exe, args).unwrap_or_else(|e| panic!("{e}"))
}

/// Only a host without working sanitizer runtimes may skip the sanitized
/// builds. Linking is not enough: the runtime may still fail to start.
fn has_sanitizers(dir: &Path) -> bool {
    let probe = dir.join("probe.c");
    std::fs::write(&probe, "int main(void) { return 0; }\n").unwrap();
    let exe = dir.join("probe");
    let works = build(&probe, &exe, &SANITIZE).and_then(|()| execute(&exe, &[]));
    if let Err(error) = &works {
        assert_ne!(
            std::env::var("SHIKI_RT_SANITIZE").as_deref(),
            Ok("1"),
            "{error}"
        );
        eprintln!("no working sanitizer runtime; plain builds only: {error}");
    }
    works.is_ok()
}

/// Layout tables, alignment, empty payloads, the depth limit, iterative release
/// on a small stack, release order, failed allocations and leaks, per design.
#[test]
fn prototype_invariants() {
    let dir = Dir::new("proto");
    let source = Path::new(SOURCE).join("proto.c");
    let sanitizers = has_sanitizers(&dir.0);
    for (index, name) in ["v3-separate", "v3-inline", "typed80", "typed40", "slots40"]
        .iter()
        .enumerate()
    {
        let design = format!("-DDESIGN={}", index + 1);
        for parallel in [false, true] {
            for sanitize in [false, true] {
                if sanitize && !sanitizers {
                    continue;
                }
                // The counters also check that every byte was freed.
                let mut flags = vec![design.as_str(), "-DCOUNT"];
                if parallel {
                    flags.push("-DSHIKI_PARALLEL");
                }
                if sanitize {
                    flags.extend(SANITIZE);
                }
                let exe = dir.0.join(format!("{name}-{parallel}-{sanitize}"));
                build(&source, &exe, &flags).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(run(&exe, &["check"]), format!("{name} ok\n"));
            }
        }
    }
}

/// The prototype's v3 mirror equals the shipped layout (checked at compile
/// time), and no build configuration changes the shipped layout.
#[test]
fn shipped_v3_layout_is_the_same_in_every_configuration() {
    let dir = Dir::new("layout");
    let source = Path::new(SOURCE).join("shipped_layout.c");
    let mut rows = Vec::new();
    for (i, flags) in [
        &[][..],
        &["-DSHIKI_PARALLEL"],
        &["-DSHIKI_USER_HOST"],
        &["-DSHIKI_USER_C"],
        &["-DSHIKI_PARALLEL", "-DSHIKI_USER_HOST", "-DSHIKI_USER_C"],
    ]
    .iter()
    .enumerate()
    {
        let exe = dir.0.join(format!("config-{i}"));
        build(&source, &exe, flags).unwrap_or_else(|e| panic!("{flags:?}: {e}"));
        rows.push(run(&exe, &[]));
    }
    assert!(rows.iter().all(|r| r == &rows[0]), "{rows:?}");
    for size in ["Header 80", "Slot 48", "Hamt 96", "Table 144"] {
        assert!(rows[0].contains(&format!("sizeof {size}\n")), "{}", rows[0]);
    }
}
