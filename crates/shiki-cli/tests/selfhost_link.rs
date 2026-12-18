#![cfg(not(target_family = "wasm"))]
use object::{Object, ObjectSymbol};
use serde_json::{Value, json};
use shiki_interpreter::ir;
use std::{
    env, fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

const CLI: &str = env!("CARGO_BIN_EXE_shiki");

fn request(source: &str) -> Value {
    let ast = shiki_syntax::parse(source).unwrap();
    let checked = shiki_interpreter::check(&ast).unwrap();
    let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    json!({"sources":[["main.shiki",source]],"abi":shiki_rt::SHIKI_RT_ABI_VERSION,"core":core})
}

fn link(input: &Value, out: &Path, cc: Option<&Path>) -> Output {
    let bin = Path::new(CLI).parent().unwrap();
    let name = format!(
        "{}shiki_compiler{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX
    );
    // Cargo may place the cdylib in a per-unit output directory. Use the
    // current test's dependency search path, never a stale top-level build.
    let search = if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_FALLBACK_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let lib = env::split_paths(&env::var_os(search).unwrap_or_default())
        .filter(|dir| dir.starts_with(bin))
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
        .expect("compiler cdylib in Cargo test dependency path");
    let mut cmd = Command::new("python3");
    cmd.arg(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/link_core.py"
    ))
    .arg(CLI)
    .arg(lib)
    .arg(out)
    .env_remove("CC");
    if let Some(cc) = cc {
        cmd.env("CC", cc);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn differential() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let app = dir.join("式 app.exe");
    for (source, code) in [
        ("fn main() {}", ""),
        (
            "fn main() effects { Console } { let a = [41, 2]\n println(a[0] + 1) }",
            "",
        ),
        ("fn main() { let r = Int.MAX + 1 }", "SHK-R001"),
        ("// 分母\nfn main() { let r = 1 / 0 }", "SHK-R002"),
        (
            "fn spin(x: Int) -> Int { spin(x + 1) } fn main() { let r = spin(0) }",
            "SHK-R005",
        ),
    ] {
        let o = link(&request(source), &app, None);
        assert!(o.status.success(), "{o:?}");
        let bytes = fs::read(&app).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        for sym in file.symbols().chain(file.dynamic_symbols()) {
            let name = sym.name().unwrap_or("").to_lowercase();
            assert!(
                !name.contains("cranelift") && !name.contains("regalloc2"),
                "{name}"
            );
        }
        eprintln!("{} bytes, {code}", bytes.len());
        fs::write(dir.join("main.shiki"), source).unwrap();
        let o = Command::new(CLI)
            .current_dir(dir)
            .args([
                "build",
                "main.shiki",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                "reference.exe",
            ])
            .env_remove("CC")
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        let run = |path: &Path| Command::new(path).arg("--format=json").output().unwrap();
        let actual = run(&app);
        let expected = run(&dir.join("reference.exe"));
        assert_eq!(actual.status.code(), expected.status.code());
        assert_eq!(actual.stdout, expected.stdout);
        assert_eq!(actual.stderr, expected.stderr);
        if !code.is_empty() {
            assert_eq!(
                serde_json::from_slice::<Value>(&actual.stderr).unwrap()["code"],
                code
            );
        }
    }
}

#[test]
fn failures_preserve_output() {
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("app");
    fs::write(&out, "original").unwrap();
    let fail = |v: &Value, cc: Option<&Path>, code: &str, msg: &str| {
        let o = link(v, &out, cc);
        assert!(!o.status.success(), "{o:?}");
        let d: Value = serde_json::from_slice(&o.stderr).unwrap_or_else(|_| panic!("{o:?}"));
        assert_eq!(d["code"], code);
        assert!(d["message"].as_str().unwrap().contains(msg), "{d}");
        assert_eq!(fs::read(&out).unwrap(), b"original");
    };
    let v: Value = serde_json::from_str(include_str!("selfhost_link/minimal.json")).unwrap();
    let mut bad = v.clone();
    bad["abi"] = json!(999);
    fail(&bad, None, "SHK-B002", "ABI mismatch");
    bad = v.clone();
    bad["core"]["functions"][0]["blocks"][0]["terminator"] = Value::Null;
    fail(&bad, None, "SHK-B001", "verification");
    fail(&request("fn other() {}"), None, "SHK-B001", "emission");
    fail(
        &v,
        Some(&tmp.path().join("missing")),
        "SHK-B002",
        "cannot run",
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let cc = tmp.path().join("bad cc");
        fs::write(
            &cc,
            "#!/bin/sh\necho partial > \"$6\"\necho broken-link >&2\nexit 42\n",
        )
        .unwrap();
        fs::set_permissions(&cc, fs::Permissions::from_mode(0o700)).unwrap();
        fail(&v, Some(&cc), "SHK-B002", "42: broken-link");
    }
    let src = tmp.path().join("input.shiki");
    fs::write(&src, "source").unwrap();
    assert!(!link(&v, &src, None).status.success());
    assert_eq!(fs::read(&src).unwrap(), b"source");
}
