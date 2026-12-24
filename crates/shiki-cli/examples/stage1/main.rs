//! Stage 0 builder for the trusted compiler sources only (ADR 0297).
pub fn main() {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(build)
        .unwrap()
        .join()
        .unwrap();
}

fn ms(d: std::time::Duration) -> u64 {
    ((d.as_nanos() + 500_000) / 1_000_000) as u64
}

fn build() {
    use std::{fs, path::Path, process::Command, time::Instant};
    let t_total = Instant::now();
    let output = std::env::args_os().nth(1).expect("stage1 OUTPUT");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler");
    let t_read = Instant::now();
    let source = fs::read_to_string(root.join("main.shiki")).unwrap();
    let mut source_io = t_read.elapsed();
    let t_load = Instant::now();
    let program = shiki_syntax::load(&source, |path, _| {
        let t = Instant::now();
        let res = fs::read_to_string(root.join(format!("{path}.shiki")));
        source_io += t.elapsed();
        res
    })
    .unwrap();
    let parse_dur = t_load.elapsed().saturating_sub(source_io);
    let t_check = Instant::now();
    let checked = shiki_interpreter::check(&program).unwrap();
    let typecheck_dur = t_check.elapsed();
    let t_lower = Instant::now();
    // Split lowered compiler units into 32 balanced submodule files so rustc
    // avoids single-file AST-lowering and O(N^2) glob-import overhead.
    const STAGE1_MODULE_CHUNKS: usize = 32;
    let mut krate = checked
        .lower_bootstrap_modules(STAGE1_MODULE_CHUNKS)
        .unwrap();
    krate.root.push_str(include_str!("host.rs.in"));
    let lower_dur = t_lower.elapsed();
    let t_write = Instant::now();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("stage1.rs");
    let mut generated_bytes = krate.root.len();
    let generated_files = 1 + krate.modules.len();
    fs::write(&file, krate.root).unwrap();
    for (name, body) in krate.modules {
        generated_bytes += body.len();
        fs::write(dir.path().join(name), body).unwrap();
    }
    let write_dur = t_write.elapsed();
    // Ask Cargo for the matching compiler library and dependency paths.
    // Never select an artifact by mtime: several profiles may coexist.
    let t_cargo = Instant::now();
    let mut cargo = Command::new(env!("CARGO"));
    cargo.current_dir(env!("CARGO_MANIFEST_DIR")).args([
        "build",
        "--locked",
        "--lib",
        "-p",
        "shiki-cli",
        "--message-format=json",
    ]);
    if cfg!(feature = "stage1-builder") {
        cargo.args(["--features", "stage1-builder"]);
    }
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
    let bridge_sha = format!("{:x}", Sha256::digest(fs::read(bridge).unwrap()));
    rustc.env("SHIKI_BRIDGE_SHA256", &bridge_sha);
    let rustc_flags = [
        "--edition=2024",
        "-Awarnings",
        "-Copt-level=1",
        "-Clto=off",
        "-Cdebuginfo=0",
        "-Ccodegen-units=16",
    ];
    rustc.args(rustc_flags);
    // Cargo may give every package its own directory. Together their paths can
    // exceed the longest command line of Windows.
    let paths: String = dirs
        .iter()
        .map(|dir| dir.to_str().expect("UTF-8 path"))
        .chain(linked_paths.iter().map(String::as_str))
        .map(|path| format!("-L\n{path}\n"))
        .collect();
    let search = dir.path().join("search.args");
    fs::write(&search, paths).unwrap();
    let cargo_dur = t_cargo.elapsed();
    let t_rustc = Instant::now();
    let status = rustc
        .arg(format!("@{}", search.display()))
        .arg("--extern")
        .arg(format!("shiki_compiler={}", library.display()))
        .arg(file)
        .arg("-o")
        .arg(output)
        .status()
        .unwrap();
    assert!(status.success());
    let rustc_dur = t_rustc.elapsed();
    let total_dur = t_total.elapsed();
    if let Some(path) = std::env::var_os("SHIKI_STAGE1_TIMINGS_PATH").filter(|p| !p.is_empty()) {
        let report = serde_json::json!({
            "sourceLoadMs": ms(source_io),
            "parseMs": ms(parse_dur),
            "typecheckMs": ms(typecheck_dur),
            "lowerEmitMs": ms(lower_dur),
            "writeSourceMs": ms(write_dur),
            "cargoLibMs": ms(cargo_dur),
            "rustcMs": ms(rustc_dur),
            "totalMs": ms(total_dur),
            "generatedBytes": generated_bytes,
            "generatedFiles": generated_files,
            "rustcFlags": rustc_flags,
        });
        fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&report).unwrap()),
        )
        .unwrap();
    }
}
