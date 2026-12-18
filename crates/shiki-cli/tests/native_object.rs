#![cfg(not(target_family = "wasm"))]
use serde_json::Value;
use std::{
    env, fs,
    path::Path,
    process::{Command, Output},
};

const CLI: &str = env!("CARGO_BIN_EXE_shiki");
const CHOOSE: &str = "\u{feff}// 式\r\nfn choose(flag: Bool, a: Int, b: Int) -> Int {\r\n if flag { a + b } else { a }\r\n}\r\n";
fn build(dir: &Path, out: &str) -> Command {
    let mut c = Command::new(CLI);
    c.current_dir(dir)
        .args([
            "build",
            "式.shiki",
            "--target",
            "native",
            "--pipeline",
            "core",
            "-o",
            out,
        ])
        .env("SHIKI_CACHE_DIR", dir.join("cache"))
        .env("SHIKI_PIPELINE_TRACE", dir.join("trace"))
        .env_remove("CC");
    c
}

fn success(o: Output) {
    assert!(o.status.success(), "{o:?}");
}

#[test]
fn cold_and_warm_without_rust() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    #[cfg(unix)]
    let path = {
        use std::os::unix::fs::symlink;
        let bin = dir.join("bin");
        fs::create_dir(&bin).unwrap();
        // Reject a second runtime compile even if the cache directory exists.
        use std::os::unix::fs::PermissionsExt;
        let cc = bin.join("cc");
        fs::write(
            &cc,
            r#"#!/bin/sh
if [ "$1" = "-std=c99" ]; then
    [ ! -e compiled ] || exit 42
    : > compiled
fi
exec /usr/bin/cc "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(&cc, fs::Permissions::from_mode(0o700)).unwrap();
        for name in ["ld", "as", "clang", "xcrun"] {
            let src = Path::new("/usr/bin").join(name);
            if src.exists() {
                symlink(src, bin.join(name)).unwrap();
            }
        }
        assert!(
            !Command::new("/usr/bin/which")
                .arg("rustc")
                .env("PATH", &bin)
                .status()
                .unwrap()
                .success()
        );
        bin.into_os_string()
    };
    #[cfg(windows)]
    let path = env::join_paths(env::split_paths(&env::var_os("PATH").unwrap()).filter(|d| {
        !d.join("rustc.exe").exists()
            && !d.join("cargo.exe").exists()
            && ["clang.exe", "link.exe", "kernel32.dll"]
                .iter()
                .any(|n| d.join(n).exists())
    }))
    .unwrap();
    assert!(
        env::split_paths(&path)
            .all(|p| !p.join(format!("rustc{}", env::consts::EXE_SUFFIX)).exists())
    );
    let exe = dir.join("app.exe");
    let cases = [
        format!("{CHOOSE}fn main() {{ let r = choose(false, Int.MAX, 1) }}"),
        "fn f(b: Bool, x: Int) -> Int { if b { f(false, x + 1) } else { let x = x + 1; x } } fn main() { let v = f(true, 2) }".into(),
        "fn choose(a: Bool, b: Bool) -> Int { if a { 1 } else { if b { 2 } else { 3 } } }\nfn main() { let r = choose(true, false) + choose(false, true) + choose(false, false) }".into(),
        format!("{CHOOSE}fn main() {{ let r = choose(true, Int.MAX, 1) }}"),
        "// 分母\nfn main() { let r = 1 / 0 }".into(),
        "fn spin(x: Int) -> Int { spin(x + 1) } fn main() { let r = spin(0) }".into()
    ];
    for (i, src) in cases.iter().enumerate() {
        fs::write(dir.join("式.shiki"), src).unwrap();
        let mut cmd = build(dir, "app.exe");
        cmd.env("PATH", &path);
        if i == 2 {
            cmd.env("CC", "");
        }
        success(cmd.output().unwrap());
        assert_eq!(
            fs::read_dir(dir.join("cache/dev-rt-v1")).unwrap().count(),
            1
        );
        let actual = Command::new(&exe)
            .env("SHIKI_BACKTRACE", "full")
            .arg("--format=json")
            .output()
            .unwrap();
        if i < 3 {
            success(actual);
            continue;
        }
        let expected = Command::new(CLI)
            .current_dir(dir)
            .args([
                "run",
                "式.shiki",
                "--target",
                "interpreter",
                "--pipeline",
                "auto",
                "--format=json",
            ])
            .env("SHIKI_BACKTRACE", "full")
            .output()
            .unwrap();
        assert_eq!(actual.status.code(), Some(1), "{actual:?}");
        assert_eq!(actual.status.code(), expected.status.code());
        let diagnostic = |o: &Output| {
            serde_json::from_slice::<Value>(&o.stderr).unwrap_or_else(|_| panic!("{o:?}"))
        };
        assert_eq!(
            diagnostic(&actual)["code"],
            ["SHK-R001", "SHK-R002", "SHK-R005"][i - 3]
        );
        assert_eq!(diagnostic(&actual), diagnostic(&expected));
        assert!(diagnostic(&actual)["backtrace"].is_array());
        let text = Command::new(&exe)
            .env("SHIKI_BACKTRACE", "full")
            .env_remove("SHIKI_DIAGNOSTIC_FORMAT")
            .output()
            .unwrap();
        let reference = Command::new(CLI)
            .current_dir(dir)
            .args(["run", "式.shiki", "--target", "interpreter"])
            .env("SHIKI_BACKTRACE", "full")
            .env("SHIKI_EXCERPT", "0")
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&text.stderr),
            String::from_utf8_lossy(&reference.stderr)
        );
    }
    let trace = fs::read_to_string(dir.join("trace")).unwrap();
    assert_eq!(trace.lines().count(), 6);
    assert!(
        trace
            .lines()
            .all(|l| serde_json::from_str::<Value>(l).unwrap()["actualRoute"] == "core")
    );

    // A damaged cache directory is replaced atomically so the next build hits it again.
    let cached = fs::read_dir(dir.join("cache/dev-rt-v1"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(cached.join("sha256"), b"corrupt").unwrap();
    #[cfg(unix)]
    fs::remove_file(dir.join("compiled")).unwrap();
    fs::write(dir.join("式.shiki"), &cases[2]).unwrap();
    success(build(dir, "app.exe").env("PATH", &path).output().unwrap());
    success(build(dir, "app.exe").env("PATH", &path).output().unwrap());
    success(Command::new(&exe).output().unwrap());
}

#[test]
fn object_only_and_refusal_preserve_output() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = dir.join("式.shiki");
    fs::write(&src, "fn main() { () }").unwrap();
    success(
        build(dir, "a.o")
            .env("CC", "missing-driver")
            .output()
            .unwrap(),
    );
    let bytes = fs::read(dir.join("a.o")).unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("shiki_program_frames"));
    for release in [true, false] {
        let mut cmd = build(dir, "a.o");
        if release {
            cmd.arg("--release");
        } else {
            fs::write(&src, "fn main() effects { Console } { println(1.5) }").unwrap();
        }
        let result = cmd.arg("--format=json").output().unwrap();
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&result.stderr).unwrap()["code"],
            "SHK-B001"
        );
        assert_eq!(fs::read(dir.join("a.o")).unwrap(), bytes);
    }
    let trace = fs::read_to_string(dir.join("trace")).unwrap();
    assert_eq!(trace.matches("\"actualRoute\":\"unsupported\"").count(), 2);
}

#[test]
#[ignore = "requires rustc, wasm32-wasip1 and Node.js"]
fn release_and_wasi_keep_the_legacy_backend() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("main.shiki"), "fn main() { () }").unwrap();
    for (target, out) in [("native", "app.exe"), ("wasm", "app.wasm")] {
        let mut cmd = Command::new(CLI);
        cmd.current_dir(dir)
            .args(["build", "main.shiki", "--target", target, "-o", out])
            .env("SHIKI_PIPELINE", "auto")
            .env("SHIKI_PIPELINE_TRACE", dir.join("trace"));
        if target == "native" {
            cmd.arg("--release");
        }
        success(cmd.output().unwrap());
        if target == "native" {
            success(Command::new(dir.join(out)).output().unwrap());
        } else {
            assert!(fs::read(dir.join(out)).unwrap().starts_with(b"\0asm"));
        }
    }
    let trace = fs::read_to_string(dir.join("trace")).unwrap();
    assert_eq!(
        trace.matches("\"actualRoute\":\"legacy_fallback\"").count(),
        2
    );
}

#[test]
fn phase_1c_diagnostics_and_release_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let cases =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../shiki-interpreter/tests/native_cases");
    for case in fs::read_dir(cases).unwrap() {
        let path = case.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("shiki") {
            continue;
        }
        fs::copy(&path, dir.join("式.shiki")).unwrap();
        success(build(dir, "app.exe").output().unwrap());
        for json in [false, true] {
            let run = |target: &str| {
                let mut c = if target == "object" {
                    Command::new(dir.join("app.exe"))
                } else {
                    let mut c = Command::new(CLI);
                    c.args(["run", "式.shiki", "--target", target]);
                    c
                };
                if json {
                    c.arg("--format=json");
                }
                if target != "interpreter" {
                    c.env("SHIKI_NATIVE_COUNTS", "1");
                }
                c.current_dir(dir)
                    .env("SHIKI_BACKTRACE", "full")
                    .env("SHIKI_EXCERPT", "0")
                    .output()
                    .unwrap()
            };
            let reference = run("interpreter");
            let mut counts = vec![];
            let mut stderrs = vec![];
            for target in ["jit", "object"] {
                let actual = run(target);
                assert_eq!(
                    actual.status.code(),
                    reference.status.code(),
                    "{path:?} {target}: {actual:?}"
                );
                assert_eq!(actual.stdout, reference.stdout, "{path:?} {target}");
                let stderr = String::from_utf8(actual.stderr).unwrap();
                let mut diagnostic = String::new();
                for line in stderr.split_inclusive('\n') {
                    if let Some(row) = line.strip_prefix("alloc_count=") {
                        let (alloc, free) = row.trim().split_once(" free_count=").unwrap();
                        assert_eq!(alloc, free, "{path:?} {target}");
                        counts.push(free.parse::<usize>().unwrap());
                    } else {
                        diagnostic.push_str(line);
                    }
                }
                assert_eq!(
                    diagnostic.as_bytes(),
                    reference.stderr,
                    "{path:?} {target} json={json}"
                );
                stderrs.push(stderr);
            }
            assert_eq!(counts.len(), 2, "{path:?}");
            assert_eq!(counts[0], counts[1], "{path:?}");
            assert!(counts[0] > 0);
            assert_eq!(stderrs[0], stderrs[1], "{path:?} json={json}");
        }
    }
}

#[test]
fn cancelled_frames_run_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("式.shiki"),"fn main() effects { Console } { let a = [1]\n defer { println(a) }\n errdefer { println(2) }\n loop {} }").unwrap();
    success(build(dir, "app.exe").output().unwrap());
    let mut jit = Command::new(CLI);
    jit.args(["run", "式.shiki", "--target", "jit"]);
    let mut obj = Command::new(dir.join("app.exe"));
    let mut reports = vec![];
    for cmd in [&mut jit, &mut obj] {
        let run = cmd
            .current_dir(dir)
            .env("SHIKI_NATIVE_TIMEOUT_MS", "10")
            .env("SHIKI_NATIVE_COUNTS", "1")
            .arg("--format=json")
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(1));
        assert_eq!(run.stdout, b"2\n[1]\n");
        let stderr = String::from_utf8(run.stderr).unwrap();
        assert!(stderr.contains("alloc_count=1 free_count=1"), "{stderr}");
        let report: Value =
            serde_json::from_str(stderr.lines().find(|s| s.starts_with('{')).unwrap()).unwrap();
        assert_eq!(report["code"], "SHK-R009");
        reports.push(report);
    }
    assert_eq!(reports[0], reports[1]);
}
