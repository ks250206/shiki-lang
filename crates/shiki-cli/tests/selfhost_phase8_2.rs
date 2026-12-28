//! ADRs 0318–0326. Stage 2 must adapt the original source before the host
//! builds stream frames, installs sync signatures and lifts nested timeouts.
#![cfg(not(target_family = "wasm"))]
#[cfg(not(shiki_embedded_stage2))]
#[path = "selfhost/stage1.rs"]
mod stage1;

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(cmd: &mut Command, root: &Path) -> Output {
    let out = cmd
        .current_dir(root)
        .env_remove("SHIKI_FRONTEND")
        .env_remove("SHIKI_NO_DBG")
        .env_remove("SHIKI_PIPELINE")
        .env("RUSTC", "/nonexistent/rustc")
        .env("CARGO", "/nonexistent/cargo")
        .output()
        .unwrap();
    assert!(out.status.success(), "{cmd:?}: {out:?}");
    out
}

fn verify(out: Output, target: &str) {
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n"),
        "sent=true\nOk(Item(7))\nv=9\nOk(Err(\"timeout\"))\n",
        "{target}"
    );
    assert_eq!(
        String::from_utf8(out.stderr).unwrap().replace("\r\n", "\n"),
        "[main.shiki:7] label(value: value) = v=9\n",
        "{target}"
    );
}

#[test]
fn virtual_deadline_during_stream_resume() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    const SOURCE: &str = include_str!("fixtures/phase8_2.shiki.in");
    fs::write(root.join("main.shiki"), SOURCE).unwrap();
    #[cfg(not(shiki_embedded_stage2))]
    stage1::build(&root.join("stage1.exe"));
    let cli = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_TEST_EMITTER");
        #[cfg(not(shiki_embedded_stage2))]
        cmd.env("SHIKI_STAGE2_BIN", root.join("stage1.exe"));
        run(cmd.args(args), root)
    };
    cli(&["check", "main.shiki"]);
    for target in ["interpreter", "js", "native", "wasm"] {
        verify(cli(&["run", "main.shiki", "--target", target]), target);
    }
    // A host fallback for `run` can use the current VM. Exercise the
    // independently packaged VM too, with no original source available.
    cli(&[
        "build",
        "main.shiki",
        "--target",
        "native",
        "--pipeline",
        "legacy",
        "-o",
        "app.exe",
    ]);
    let wasi = cfg!(shiki_providers)
        || Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/wasm32-wasip1/release/shiki.wasm")
            .is_file();
    if wasi {
        // Explicit `--pipeline legacy` is required to bundle the Tier 2 WASI runner (ADR 0373).
        cli(&[
            "build",
            "main.shiki",
            "--target",
            "wasm",
            "--pipeline",
            "legacy",
            "-o",
            "app.wasm",
        ]);
        let bytes = fs::read(root.join("app.wasm")).unwrap();
        assert!(
            wasmparser::Parser::new(0).parse_all(&bytes).any(|part| {
                matches!(part.unwrap(), wasmparser::Payload::ExportSection(exports)
                if exports.clone().into_iter().any(|e| e.unwrap().name == "SHIKI_BUNDLE"))
            }),
            "expected the Tier 2 WASI runner"
        );
    }
    assert_eq!(fs::read_to_string(root.join("main.shiki")).unwrap(), SOURCE);
    fs::remove_file(root.join("main.shiki")).unwrap();
    verify(
        run(&mut Command::new(root.join("app.exe")), root),
        "native bundle",
    );
    if wasi {
        verify(
            run(
                Command::new("wasmtime").args(["run", "-C", "cache=n", "app.wasm"]),
                root,
            ),
            "WASI bundle",
        );
    }
}
