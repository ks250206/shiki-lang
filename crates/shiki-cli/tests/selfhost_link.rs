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

#[path = "../examples/link_core/policy.rs"]
mod policy;

fn library() -> &'static Path {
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

fn link(input: &Value, out: &Path, cc: Option<&Path>) -> Output {
    let cc = cc.unwrap_or_else(|| Path::new(if cfg!(windows) { "clang" } else { "cc" }));
    let (mut cmd, _policy) = policy::command(Path::new(CLI), library(), out, cc, None).unwrap();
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
                !name.contains("cranelift")
                    && !name.contains("regalloc2")
                    && !name.contains("shiki_emit")
                    && !name.contains("shiki_compiler")
                    && !name.contains("shiki_jit"),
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
    fail(&bad, None, "SHK-B002", "found 999");
    bad = v.clone();
    bad["core"]["functions"][0]["blocks"][0]["terminator"] = Value::Null;
    fail(&bad, None, "SHK-B001", "MissingTerminator");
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
    let directory = tmp.path().join("directory");
    fs::create_dir(&directory).unwrap();
    assert!(!link(&v, &directory, None).status.success());
    #[cfg(unix)]
    {
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&src, &alias).unwrap();
        assert!(!link(&v, &alias, None).status.success());
        assert!(alias.is_symlink());
    }
    assert!(fs::read_dir(tmp.path()).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".shiki-")
    }));
}

#[test]
fn large_request_and_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("large.exe");
    let mut v = request("fn main() {}");
    v["sources"][0][1] = json!(" ".repeat(2 * 1024 * 1024));
    let result = link(&v, &out, None);
    assert!(result.status.success(), "{result:?}");
    assert!(Command::new(out).status().unwrap().success());
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    v["sources"][0][1] = json!(" ".repeat(5 * 1024 * 1024));
    fs::write(tmp.path().join("input.json"), v.to_string()).unwrap();
    let cc = Path::new(if cfg!(windows) { "clang" } else { "cc" });
    let (mut cmd, _policy) = policy::command(
        Path::new(CLI),
        library(),
        &tmp.path().join("file.exe"),
        cc,
        Some(Path::new("input.json")),
    )
    .unwrap();
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{output:?}");
}
