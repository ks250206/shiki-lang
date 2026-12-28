use std::{
    fs,
    process::{Command, Output},
};

pub struct Guest {
    pub dir: tempfile::TempDir,
    pub seed: bool,
}

pub fn guests() -> impl Iterator<Item = Guest> {
    let wasmtime = Command::new("wasmtime").arg("--version").output().is_ok();
    if !wasmtime {
        assert!(
            std::env::var_os("SHIKI_REQUIRE_WASI").is_none(),
            "missing Wasmtime"
        );
        eprintln!("Wasmtime unavailable");
    }
    let stage2 = cfg!(shiki_embedded_stage2) || std::env::var_os("SHIKI_STAGE2_BIN").is_some();
    [true, false]
        .into_iter()
        .filter(move |seed| wasmtime && (*seed || stage2))
        .map(|seed| Guest {
            dir: tempfile::tempdir().unwrap(),
            seed,
        })
}

pub fn success(out: Output) -> Output {
    assert!(out.status.success(), "{out:?}");
    out
}

impl Guest {
    pub fn file(&self, name: &str, text: &str) {
        fs::write(self.dir.path().join(name), text).unwrap();
    }
    pub fn source(&self, text: &str) {
        self.file("main.shiki", text);
    }
    pub fn command(&self, exe: &str) -> Command {
        let mut cmd = Command::new(exe);
        cmd.current_dir(&self.dir)
            .env("RUSTC", "/nonexistent/rustc")
            .env("CARGO", "/nonexistent/cargo")
            .env("VISIBLE", "a=b雪")
            .env("HIDDEN", "secret")
            .env_remove("UNSET_547")
            .env_remove("SHIKI_FRONTEND")
            .env_remove("SHIKI_PIPELINE_TRACE");
        if self.seed {
            cmd.env("SHIKI_FRONTEND", "stage0")
                .env_remove("SHIKI_STAGE2_BIN")
                .env_remove("SHIKI_TEST_EMITTER");
        }
        cmd
    }
    pub fn cli(&self, action: &str) -> Command {
        let mut cmd = self.command(env!("CARGO_BIN_EXE_shiki"));
        cmd.args([action, "main.shiki", "--target", "wasip2"]);
        cmd
    }
    pub fn standalone(&self, flags: &[&str]) -> Command {
        let mut cmd = self.command("wasmtime");
        cmd.arg("run").args(flags).arg("guest.wasm");
        cmd
    }
}
