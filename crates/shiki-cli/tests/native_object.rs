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
        .env_remove("SHIKI_NATIVE_OPT_DISABLE")
        .env_remove("SHIKI_NATIVE_OPT_ENABLE")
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
        for name in ["cc", "clang"] {
            let driver = Path::new("/usr/bin").join(name);
            // Linux prefers clang if it is installed.
            if name == "clang" && !(cfg!(target_os = "linux") && driver.exists()) {
                continue;
            }
            let script = format!(
                r#"#!/bin/sh
if [ "$1" = "-std=c99" ]; then
    [ ! -e compiled ] || exit 42
    : > compiled
fi
exec {} "$@"
"#,
                driver.display()
            );
            let cc = bin.join(name);
            fs::write(&cc, script).unwrap();
            fs::set_permissions(&cc, fs::Permissions::from_mode(0o700)).unwrap();
        }
        for name in ["ld", "as", "clang", "xcrun"] {
            let src = Path::new("/usr/bin").join(name);
            if src.exists() && !bin.join(name).exists() {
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&cached).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    fs::write(cached.join("sha256"), b"corrupt").unwrap();
    #[cfg(unix)]
    fs::remove_file(dir.join("compiled")).unwrap();
    fs::write(dir.join("式.shiki"), &cases[2]).unwrap();
    success(build(dir, "app.exe").env("PATH", &path).output().unwrap());
    success(build(dir, "app.exe").env("PATH", &path).output().unwrap());
    success(Command::new(&exe).output().unwrap());
}

#[cfg(unix)]
#[test]
fn runtime_cache_repairs_group_writable_entries_but_refuses_symlinks() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("式.shiki"), "fn main() {}").unwrap();
    // Count compiles independently of the driver's staging directory.
    let cc = dir.join("cc");
    fs::write(
        &cc,
        r#"#!/bin/sh
if [ "$1" = "-std=c99" ]; then printf x >> "$0.count"; fi
export PATH="${PATH#*:}"
exec cc "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o700)).unwrap();
    let path = env::join_paths(
        std::iter::once(dir.to_owned()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let compile = || {
        let mut cmd = build(dir, "app.exe");
        success(cmd.env("PATH", &path).env("CC", "cc").output().unwrap());
    };
    compile();
    let count = dir.join("cc.count");
    assert_eq!(fs::read(&count).unwrap(), b"x");
    let entry = fs::read_dir(dir.join("cache/dev-rt-v1"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();

    // v0.13.0 with umask 0002 left a complete but untrusted directory.
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o775)).unwrap();
    fs::remove_file(&count).unwrap();
    compile();
    compile();
    assert_eq!(fs::read(&count).unwrap(), b"x");
    assert_eq!(
        entry.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );

    // A link to a valid entry must neither hit nor replace the target.
    let target = dir.join("original");
    fs::rename(&entry, &target).unwrap();
    symlink(&target, &entry).unwrap();
    compile();
    assert_eq!(fs::read(&count).unwrap(), b"xx");
    assert_eq!(fs::read_link(&entry).unwrap(), target);
    assert!(target.join("runtime.o").is_file());
}

/// Each driver logs its name and runs the real cc, so this needs no Clang.
#[cfg(target_os = "linux")]
#[test]
fn linux_prefers_clang_and_never_shares_its_runtime_object() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("式.shiki"), "fn main() {}").unwrap();
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
    let real = env::split_paths(&env::var_os("PATH").unwrap())
        .map(|p| p.join("cc"))
        .find(|p| p.is_file())
        .unwrap();
    let install = |name: &str, target: &str| {
        let script = format!(
            r#"#!/bin/sh
if [ "$1" = "-v" ]; then
    echo "Target: {target}" >&2
    echo "Selected GCC installation: /gcc" >&2
    exec {real} "$@"
fi
if [ "$1" = "-std=c99" ]; then echo "compile {name}" >> "{log}"; fi
if [ "$1" != "-std=c99" ] && [ "$1" != "--version" ]; then echo "link {name}" >> "{log}"; fi
exec {real} "$@"
"#,
            log = dir.join("log").display(),
            real = real.display()
        );
        let path = bin.join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    };
    for tool in ["ld", "as"] {
        let src = Path::new("/usr/bin").join(tool);
        if src.exists() {
            std::os::unix::fs::symlink(src, bin.join(tool)).unwrap();
        }
    }
    let host = format!("{}-pc-linux-gnu", env::consts::ARCH);
    let used = |cc: Option<&str>| {
        let _ = fs::remove_file(dir.join("log"));
        let mut cmd = build(dir, "app.exe");
        cmd.env("PATH", &bin);
        if let Some(cc) = cc {
            cmd.env("CC", cc);
        }
        success(cmd.output().unwrap());
        success(Command::new(dir.join("app.exe")).output().unwrap());
        fs::read_to_string(dir.join("log")).unwrap()
    };
    let entries = || fs::read_dir(dir.join("cache/dev-rt-v1")).unwrap().count();

    install("cc", &host);
    install("custom", &host);
    assert_eq!(used(None), "compile cc\nlink cc\n");
    assert_eq!(entries(), 1);
    install("clang", &host);
    assert_eq!(used(None), "compile clang\nlink clang\n");
    assert_eq!(used(Some("")), "link clang\n");
    assert_eq!(entries(), 2);
    // CC wins over clang. Every compiler has its own object, and all three stay valid.
    assert_eq!(used(Some("cc")), "link cc\n");
    assert_eq!(used(Some("custom")), "compile custom\nlink custom\n");
    assert_eq!(entries(), 3);
    assert_eq!(used(None), "link clang\n");
    // A Clang for another ABI is passed over, and so is one that hangs.
    for target in ["wasm32-unknown-wasi", "x86_64-linux-musl"] {
        install("clang", target);
        assert_eq!(used(None), "link cc\n");
    }
    fs::write(bin.join("clang"), "#!/bin/sh\n/bin/sleep 600\n").unwrap();
    let start = std::time::Instant::now();
    assert_eq!(used(None), "link cc\n");
    assert!(start.elapsed() < std::time::Duration::from_secs(120));
    // An object needs no C compiler, so nothing waits for this one.
    let probed = dir.join("probed");
    let script = format!("#!/bin/sh\n: > '{}'\n", probed.display());
    fs::write(bin.join("clang"), script).unwrap();
    success(build(dir, "app.o").env("PATH", &bin).output().unwrap());
    assert!(!probed.exists());
    assert_eq!(used(None), "link cc\n");
    assert!(probed.exists());
    fs::remove_file(bin.join("clang")).unwrap();
    assert_eq!(used(None), "link cc\n");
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
            fs::write(
                &src,
                "async fn main() effects { Async, Console } { let args = await Cli.args() }",
            )
            .unwrap();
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
fn release_and_wasi_use_core() {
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
    assert_eq!(trace.matches("\"actualRoute\":\"core\"").count(), 2);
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
                        if !line.starts_with("retain_count=") {
                            diagnostic.push_str(line);
                        }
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
            if path.ends_with("bounds.shiki") {
                // A literal and its borrowed view need no heap owner.
                assert_eq!(counts[0], 0);
            } else {
                assert!(counts[0] > 0, "{path:?}");
            }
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

#[test]
fn local_closure_counts_and_trap_frames() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (src, trap) in [
        (
            include_str!("../../shiki-interpreter/tests/escape/loop.shiki"),
            false,
        ),
        (
            include_str!("../../shiki-interpreter/tests/escape/trap.shiki"),
            true,
        ),
    ] {
        fs::write(dir.join("式.shiki"), src).unwrap();
        let run = |mut cmd: Command, disable: &str, count: bool| {
            cmd.current_dir(dir)
                .env("SHIKI_BACKTRACE", "full")
                .env("SHIKI_EXCERPT", "0")
                .env("SHIKI_OPT_DISABLE", disable)
                .env_remove("SHIKI_NATIVE_COUNTS");
            if count {
                cmd.env("SHIKI_NATIVE_COUNTS", "1");
            }
            cmd.output().unwrap()
        };
        let cli = |target: &str, pipeline: &str| {
            let mut c = Command::new(CLI);
            c.args([
                "run",
                "式.shiki",
                "--target",
                target,
                "--pipeline",
                pipeline,
            ]);
            c
        };
        let legacy = run(cli("interpreter", "legacy"), "none", false);
        assert_eq!(legacy.status.success(), !trap);
        for (disable, n) in [("escape-analysis", 1), ("none", 0)] {
            success(
                build(dir, "local")
                    .env("SHIKI_OPT_DISABLE", disable)
                    .output()
                    .unwrap(),
            );
            for (cmd, native) in [
                (cli("interpreter", "core"), false),
                (cli("jit", "core"), true),
                (Command::new(dir.join("local")), true),
            ] {
                let output = run(cmd, disable, native);
                assert_eq!(output.status.code(), legacy.status.code(), "{output:?}");
                assert_eq!(output.stdout, legacy.stdout);
                let mut stderr = String::from_utf8(output.stderr).unwrap();
                if native {
                    let counts = format!("alloc_count={n} free_count={n}\n");
                    assert!(stderr.contains(&counts), "{stderr}");
                    stderr = stderr
                        .replacen(&counts, "", 1)
                        .split_inclusive('\n')
                        .filter(|line| !line.starts_with("retain_count="))
                        .collect();
                }
                assert_eq!(stderr.as_bytes(), legacy.stderr);
            }
        }
    }
}

#[test]
fn escaping_closures_retain_heap_environments() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (src, expected_stdout) in [
        (
            "fn make_adder(a: Int) -> fn(Int) -> Int { fn(x: Int) { x + a } }\n\
             fn keep(f: fn(Int) -> Int) -> fn(Int) -> Int { f }\n\
             fn choose(b: Bool, a: Int) -> Int {\n\
               let g = if b { fn(x: Int) { x + a } } else { fn(x: Int) { x - a } }\n\
               g(40)\n\
             }\n\
             fn main() effects { Console } {\n\
               let add2 = make_adder(2)\n\
               let kept = keep(fn(x: Int) { x + 5 })\n\
               println(add2(40) + kept(37) + choose(true, 2))\n\
             }\n",
            b"126\n".as_slice(),
        ),
        (
            "fn main() effects { Console } {\n\
               let a = 2\n\
               let fs = [fn(x: Int) { x + a }]\n\
               let g = fs[0]\n\
               println(g(40))\n\
             }\n",
            b"42\n".as_slice(),
        ),
    ] {
        fs::write(dir.join("式.shiki"), src).unwrap();
        let legacy = Command::new(CLI)
            .current_dir(dir)
            .args([
                "run",
                "式.shiki",
                "--target",
                "interpreter",
                "--pipeline",
                "legacy",
            ])
            .output()
            .unwrap();
        assert!(legacy.status.success(), "{legacy:?}");
        assert_eq!(legacy.stdout, expected_stdout);

        for disable in ["none", "escape-analysis"] {
            success(
                build(dir, "escaping")
                    .env("SHIKI_OPT_DISABLE", disable)
                    .output()
                    .unwrap(),
            );
            let output = Command::new(dir.join("escaping"))
                .current_dir(dir)
                .env("SHIKI_NATIVE_COUNTS", "1")
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            assert_eq!(output.stdout, expected_stdout);
            let stderr = String::from_utf8(output.stderr).unwrap();
            let row = stderr
                .lines()
                .find_map(|line| line.strip_prefix("alloc_count="))
                .unwrap_or_else(|| panic!("missing counts in stderr: {stderr:?}"));
            let (alloc, free) = row.split_once(" free_count=").unwrap();
            let alloc: usize = alloc.parse().unwrap();
            let free: usize = free.parse().unwrap();
            assert!(alloc > 0, "disable={disable}: expected alloc > 0, got 0");
            assert_eq!(alloc, free, "disable={disable}: {stderr}");
        }
    }
}

#[test]
fn rc_elision_matches_legacy_on_both_backends() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for name in [
        "rc/branch",
        "rc/aliases",
        "rc/loop",
        "rc/trap",
        "rc/cleanup",
        "rc/dyn_local",
        "rc/defer_loop",
        "rc/defer_trap",
        "rc/switch_move",
        "rc/borrow_trap",
        "rc/pinned",
        "rc/unwind_pin",
        "rc/shared_pin",
        "native_cases/dyn",
        "native_cases/swaps",
        "native_cases/recursion",
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../shiki-interpreter/tests/{name}.shiki"));
        fs::copy(path, dir.join("式.shiki")).unwrap();
        let cli = |target, pipeline| {
            let mut c = Command::new(CLI);
            c.args([
                "run",
                "式.shiki",
                "--target",
                target,
                "--pipeline",
                pipeline,
            ]);
            c
        };
        let run = |mut c: Command, disable: &str, native: bool| {
            c.current_dir(dir)
                .env("SHIKI_OPT_DISABLE", disable)
                .env("SHIKI_EXCERPT", "0")
                .env("SHIKI_BACKTRACE", "full")
                .env_remove("SHIKI_NATIVE_COUNTS");
            if native {
                c.env("SHIKI_NATIVE_COUNTS", "1");
            }
            c.output().unwrap()
        };
        let expected = run(cli("interpreter", "legacy"), "none", false);
        if name == "rc/dyn_local" {
            // The aliasing `dyn` argument read after an in-place push.
            assert_eq!(expected.stdout, b"102\n");
        }
        assert_eq!(
            expected.status.success(),
            !matches!(
                name,
                "rc/trap"
                    | "rc/cleanup"
                    | "rc/defer_trap"
                    | "rc/borrow_trap"
                    | "rc/unwind_pin"
                    | "native_cases/recursion"
            ),
            "{expected:?}"
        );
        let mut baseline = None;
        // These calls have no retain left after expansion. Also check
        // strict RC improvements with the physical calls intact.
        let eliminated = matches!(name, "rc/pinned" | "rc/unwind_pin" | "native_cases/dyn");
        let variants: &[&str] = if eliminated {
            &["inline,rc-elision", "inline", "rc-elision", "none"]
        } else {
            &["rc-elision", "none"]
        };
        for &disable in variants {
            success(
                build(dir, "rc.exe")
                    .env("SHIKI_OPT_DISABLE", disable)
                    .output()
                    .unwrap(),
            );
            let mut jit_counts = None;
            for cmd in [cli("jit", "core"), Command::new(dir.join("rc.exe"))] {
                let output = run(cmd, disable, true);
                assert_eq!(
                    output.status.code(),
                    expected.status.code(),
                    "{name}: {output:?}"
                );
                assert_eq!(output.stdout, expected.stdout, "{name}");
                let mut counts = vec![];
                let mut diagnostic = String::new();
                for line in std::str::from_utf8(&output.stderr)
                    .unwrap()
                    .split_inclusive('\n')
                {
                    if line.starts_with("alloc_count=") || line.starts_with("retain_count=") {
                        counts.extend(
                            line.split_whitespace()
                                .map(|s| s.split_once('=').unwrap().1.parse::<usize>().unwrap()),
                        );
                    } else {
                        diagnostic.push_str(line);
                    }
                }
                assert_eq!(
                    diagnostic.as_bytes(),
                    expected.stderr,
                    "{name}: {diagnostic}"
                );
                assert_eq!(counts.len(), 4);
                assert_eq!(counts[0], counts[1]);
                assert_eq!(counts[0] + counts[2], counts[3]);
                assert_eq!(jit_counts.get_or_insert_with(|| counts.clone()), &counts);
                if disable.ends_with("rc-elision") {
                    baseline = Some((counts[2], counts[3]));
                } else if eliminated && disable == "none" {
                    assert_eq!(baseline, Some((0, counts[3])), "{name}");
                    assert_eq!(counts[2], 0, "{name}");
                } else {
                    let (r, d) = baseline.unwrap();
                    assert!(
                        counts[2] < r && counts[3] < d,
                        "{name}: {counts:?} vs {baseline:?}"
                    );
                }
            }
            println!("{name} {disable} {jit_counts:?}");
        }
    }
}

#[test]
fn maps_and_text_views_match_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("式.shiki"), include_str!("dense/map_views.shiki")).unwrap();
    let interpreter = |pipeline: &str| {
        let out = Command::new(CLI)
            .current_dir(dir)
            .args([
                "run",
                "式.shiki",
                "--target",
                "interpreter",
                "--pipeline",
                pipeline,
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{pipeline}: {out:?}");
        out.stdout
    };
    let reference = interpreter("legacy");
    assert_eq!(interpreter("core"), reference);
    for (native, core) in [
        ("none", "none"),
        ("option-repr", "none"),
        ("none", "rc-elision"),
    ] {
        success(
            build(dir, "app.exe")
                .env("SHIKI_NATIVE_OPT_DISABLE", native)
                .env("SHIKI_OPT_DISABLE", core)
                .output()
                .unwrap(),
        );
        let mut jit = Command::new(CLI);
        jit.args(["run", "式.shiki", "--target", "jit", "--pipeline", "core"]);
        for mut cmd in [jit, Command::new(dir.join("app.exe"))] {
            let actual = cmd
                .current_dir(dir)
                .env("SHIKI_NATIVE_OPT_DISABLE", native)
                .env("SHIKI_OPT_DISABLE", core)
                .env("SHIKI_NATIVE_COUNTS", "1")
                .output()
                .unwrap();
            assert!(actual.status.success(), "{cmd:?} {actual:?}");
            assert_eq!(actual.stdout, reference, "{cmd:?}");
            let counts = String::from_utf8(actual.stderr).unwrap();
            let pair = counts
                .split_whitespace()
                .filter_map(|f| {
                    f.strip_prefix("alloc_count=")
                        .or_else(|| f.strip_prefix("free_count="))
                })
                .collect::<Vec<_>>();
            assert_eq!(pair.len(), 2, "{counts}");
            assert_eq!(pair[0], pair[1], "{counts}");
        }
    }
}

#[test]
fn native_opt_toggles_control_option_repr_and_simd_across_jit_and_object() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("式.shiki"),
        r#"fn step(i: Int) -> Result[Int, Int] {
  if i > 3 { Err(i) } else { Ok(i * 10) }
}
fn sum(xs: Array[Int]) -> Int {
  let mut acc = 0
  for i in 0..<xs.len() { acc = acc + xs[i] }
  acc
}
fn main() effects { Console } {
  let mut total = 0
  let mut i = 0
  while i < 6 {
    match step(i) {
      Ok(v) => { total = total + v },
      Err(e) => { total = total - e },
    }
    i = i + 1
  }
  let opt: Option[Int] = Some(total)
  match opt {
    Some(v) => println(v + sum([1, 2, 3])),
    None => println(0),
  }
}
"#,
    )
    .unwrap();

    // Default (`option-repr` enabled, `simd` disabled): only `[1, 2, 3]` allocates (1 alloc).
    success(build(dir, "app_default.exe").output().unwrap());
    let obj_default = Command::new(dir.join("app_default.exe"))
        .env("SHIKI_NATIVE_COUNTS", "1")
        .output()
        .unwrap();
    success(obj_default.clone());
    assert_eq!(obj_default.stdout, b"57\n");
    assert!(
        String::from_utf8_lossy(&obj_default.stderr).contains("alloc_count=1 free_count=1"),
        "{:?}",
        String::from_utf8_lossy(&obj_default.stderr)
    );

    // Core SROA threads the six mixed Result joins and the direct Some.
    // Without it, all seven wrappers need boxes in addition to the array.
    for (disable, n) in [("none", 1), ("escape-analysis", 8)] {
        success(
            build(dir, "app_boxed.exe")
                .env("SHIKI_OPT_DISABLE", disable)
                .env("SHIKI_NATIVE_OPT_DISABLE", "option-repr")
                .output()
                .unwrap(),
        );
        let obj_boxed = Command::new(dir.join("app_boxed.exe"))
            .env("SHIKI_NATIVE_COUNTS", "1")
            .output()
            .unwrap();
        success(obj_boxed.clone());
        assert_eq!(obj_boxed.stdout, b"57\n");
        let counts = String::from_utf8_lossy(&obj_boxed.stderr);
        assert!(
            counts.contains(&format!("alloc_count={n} free_count={n}")),
            "{disable}: {counts}"
        );
    }

    // Opt in to `simd` on both JIT and AOT Object: output and counts match default.
    success(
        build(dir, "app_simd.exe")
            .env("SHIKI_NATIVE_OPT_ENABLE", "simd")
            .output()
            .unwrap(),
    );
    let obj_simd = Command::new(dir.join("app_simd.exe"))
        .env("SHIKI_NATIVE_COUNTS", "1")
        .output()
        .unwrap();
    success(obj_simd.clone());
    assert_eq!(obj_simd.stdout, b"57\n");
    assert!(String::from_utf8_lossy(&obj_simd.stderr).contains("alloc_count=1 free_count=1"));

    let jit_simd = Command::new(CLI)
        .current_dir(dir)
        .args(["run", "式.shiki", "--target", "jit"])
        .env("SHIKI_NATIVE_OPT_ENABLE", "simd")
        .env("SHIKI_NATIVE_COUNTS", "1")
        .output()
        .unwrap();
    success(jit_simd.clone());
    assert_eq!(jit_simd.stdout, b"57\n");
    assert!(String::from_utf8_lossy(&jit_simd.stderr).contains("alloc_count=1 free_count=1"));

    // Invalid pass token is rejected before execution with SHK-B001.
    let bad = build(dir, "bad.exe")
        .env("SHIKI_NATIVE_OPT_DISABLE", "unknown-pass")
        .arg("--format=json")
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<Value>(&bad.stderr).unwrap()["code"],
        "SHK-B001"
    );
}

#[path = "../src/backend/object/validation.rs"]
mod validation;

fn c_driver() -> std::ffi::OsString {
    env::var_os("CC")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| if cfg!(windows) { "clang" } else { "cc" }.into())
}

#[test]
fn forged_abi_is_rejected_before_linking() {
    use object::{Object, ObjectSection, ObjectSymbol};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("式.shiki"), "fn main() { () }").unwrap();
    success(build(dir, "app.o").output().unwrap());
    let bytes = fs::read(dir.join("app.o")).unwrap();
    validation::validate(&bytes).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let abi = shiki_rt::SHIKI_RT_ABI_VERSION;
    for (name, offset, expected) in [
        ("shiki_program_abi_version", 0, abi),
        ("shiki_program_frames", 0, abi),
        (
            "shiki_program_frames",
            4,
            shiki_interpreter::native_codegen::SLOT_VERSION,
        ),
    ] {
        let sym = file
            .symbols()
            .find(|s| {
                s.is_definition()
                    && s.name()
                        .is_ok_and(|n| n.strip_prefix('_').unwrap_or(n) == name)
            })
            .unwrap();
        let section = file.section_by_index(sym.section_index().unwrap()).unwrap();
        let at =
            (section.file_range().unwrap().0 + sym.address() - section.address()) as usize + offset;
        let mut forged = bytes.clone();
        forged[at..at + 4].copy_from_slice(&99u32.to_ne_bytes());
        assert_eq!(
            validation::validate(&forged).unwrap_err(),
            format!("native ABI mismatch: expected {expected}, found 99 ({name})")
        );
    }
}

#[test]
fn user_binary_has_no_compiler_symbols() {
    use object::{Object, ObjectSymbol};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("式.shiki"),
        "fn main() effects { Console } { println(42) }",
    )
    .unwrap();
    success(build(dir, "app.o").output().unwrap());
    success(build(dir, "app.exe").output().unwrap());
    let run = Command::new(dir.join("app.exe")).output().unwrap();
    success(run.clone());
    assert_eq!(run.stdout, b"42\n");

    let collect_names = |file: &object::File<'_>| {
        let mut names = Vec::new();
        for sym in file.symbols().chain(file.dynamic_symbols()) {
            if let Ok(name) = sym.name()
                && !name.is_empty()
            {
                names.push(name.to_lowercase());
            }
        }
        if let Ok(imports) = file.imports() {
            for imp in imports.flatten() {
                if let object::NameOrOrdinal::Name(name) = imp.name() {
                    names.push(String::from_utf8_lossy(name).to_lowercase());
                }
                if !imp.library().is_empty() {
                    names.push(String::from_utf8_lossy(imp.library()).to_lowercase());
                }
            }
        }
        if let Ok(exports) = file.exports() {
            for exp in exports.flatten() {
                if let object::NameOrOrdinal::Name(name) = exp.name() {
                    names.push(String::from_utf8_lossy(name).to_lowercase());
                }
            }
        }
        names
    };
    let has_entry = |file: &object::File<'_>| {
        file.symbols().any(|s| {
            s.is_definition()
                && s.name()
                    .is_ok_and(|n| n.strip_prefix('_').unwrap_or(n) == "shiki_program_main")
        })
    };
    let forbidden = ["cranelift", "shiki_jit", "regex_automata", "aes_gcm"];

    let obj_bytes = fs::read(dir.join("app.o")).unwrap();
    let obj_file = object::File::parse(&*obj_bytes).unwrap();
    assert!(has_entry(&obj_file));
    let obj_names = collect_names(&obj_file);
    for bad in forbidden {
        assert!(
            !obj_names.iter().any(|n| n.contains(bad)),
            "app.o unexpectedly referenced {bad}: {obj_names:?}"
        );
    }

    let exe_bytes = fs::read(dir.join("app.exe")).unwrap();
    let exe_file = object::File::parse(&*exe_bytes).unwrap();
    if exe_file.symbols().next().is_some() {
        assert!(has_entry(&exe_file));
    }
    let exe_names = collect_names(&exe_file);
    assert!(!exe_names.is_empty());
    for bad in forbidden {
        assert!(
            !exe_names.iter().any(|n| n.contains(bad)),
            "app.exe unexpectedly referenced {bad}: {exe_names:?}"
        );
    }

    #[cfg(unix)]
    {
        let out = Command::new("nm")
            .arg(dir.join("app.exe"))
            .output()
            .unwrap();
        assert!(out.status.success());
        let symbols = String::from_utf8(out.stdout).unwrap().to_lowercase();
        assert!(symbols.contains("shiki_program_main"));
        for bad in forbidden {
            assert!(!symbols.contains(bad), "{bad}");
        }
    }
}

#[test]
fn startup_rejects_incompatible_program_before_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("runtime.c"), shiki_rt::c_runtime_source()).unwrap();
    let cc = c_driver();
    let expected = shiki_rt::SHIKI_RT_ABI_VERSION;
    assert_eq!(expected, 4);
    let slots = shiki_interpreter::native_codegen::SLOT_VERSION;
    assert_eq!(slots, 4);
    for (program_abi, frames_abi, slot_version, expected) in [
        (99, expected, slots, expected),
        (expected, 99, slots, expected),
        (expected, expected, 99, slots),
    ] {
        fs::write(
            dir.join("stub.c"),
            format!(
                r#"
#include <stdint.h>
#include <stdio.h>
const uint32_t shiki_program_abi_version = {program_abi};
const uint32_t shiki_program_frames[] = {{{frames_abi},{slot_version},0,0}};
uint32_t shiki_program_main(void *ctx, int64_t *out) {{ puts("entered"); return 0; }}
"#
            ),
        )
        .unwrap();
        success(
            Command::new(&cc)
                .current_dir(dir)
                .args(["-std=c99", "-c", "stub.c", "-o", "stub.o"])
                .output()
                .unwrap(),
        );
        success(
            Command::new(&cc)
                .current_dir(dir)
                .args(["-std=c99", "runtime.c", "stub.o"])
                .args(cfg!(unix).then_some("-lm"))
                .args(["-o", "app.exe"])
                .output()
                .unwrap(),
        );
        for json in [false, true] {
            let mut cmd = Command::new(dir.join("app.exe"));
            cmd.env_remove("SHIKI_DIAGNOSTIC_FORMAT");
            if json {
                cmd.arg("--format=json");
            }
            let out = cmd.output().unwrap();
            assert_eq!(out.status.code(), Some(1));
            assert!(out.stdout.is_empty());
            let err = String::from_utf8(out.stderr).unwrap();
            if json {
                let report: Value = serde_json::from_str(&err).unwrap();
                assert_eq!(
                    report,
                    serde_json::json!({
                        "schemaVersion": 1,
                        "severity": "error",
                        "code": "SHK-B002",
                        "message": format!(
                            "Shiki runtime ABI mismatch: expected {expected}, found 99"
                        ),
                        "span": {
                            "file": "",
                            "startByte": 0,
                            "endByte": 0,
                        },
                        "suggestedFixes": [],
                    })
                );
            } else {
                assert_eq!(
                    err,
                    format!(
                        "error[SHK-B002]: Shiki runtime ABI mismatch: expected {expected}, found 99\n"
                    )
                );
            }
        }
    }
}

#[test]
fn frame_allocation_failure_reports_shk_b002_and_unwinds() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("式.shiki"),
        "fn fail_frame() -> Array[Int] { [1, 2] }\nfn main() { let keep = [99]\n let ys = fail_frame() }\n",
    )
    .unwrap();
    // Fault injection patches the callee's physical Frame allocation.
    success(
        build(dir, "app.o")
            .env("SHIKI_OPT_DISABLE", "inline")
            .output()
            .unwrap(),
    );
    let mut bytes = fs::read(dir.join("app.o")).unwrap();
    let mut needle = Vec::with_capacity(20);
    for word in [0u32, 3, 13, 0, 0] {
        needle.extend_from_slice(&word.to_ne_bytes());
    }
    let matches: Vec<usize> = bytes
        .windows(needle.len())
        .enumerate()
        .filter_map(|(i, w)| (w == needle.as_slice()).then_some(i))
        .collect();
    assert_eq!(matches.len(), 1, "expected unique frame spec Site");
    let pos = matches[0];
    let orig_slots = i64::from_ne_bytes(bytes[pos - 8..pos].try_into().unwrap());
    assert!(
        (1..64).contains(&orig_slots),
        "unexpected slot count {orig_slots}"
    );
    bytes[pos - 8..pos].copy_from_slice(&(-1i64).to_ne_bytes());
    fs::write(dir.join("patched.o"), &bytes).unwrap();
    fs::write(dir.join("runtime.c"), shiki_rt::c_runtime_source()).unwrap();
    let cc = c_driver();
    success(
        Command::new(&cc)
            .current_dir(dir)
            .args(["-std=c99", "-c", "runtime.c", "-o", "runtime.o"])
            .output()
            .unwrap(),
    );
    let mut link = Command::new(&cc);
    link.current_dir(dir);
    if cfg!(target_env = "msvc") {
        link.arg("-Wl,/STACK:16777216");
    }
    success(
        link.args(["patched.o", "runtime.o"])
            .args(cfg!(unix).then_some("-lm"))
            .args(["-o", "oom.exe"])
            .output()
            .unwrap(),
    );

    for json in [false, true] {
        let mut cmd = Command::new(dir.join("oom.exe"));
        cmd.current_dir(dir)
            .env("SHIKI_BACKTRACE", "full")
            .env("SHIKI_NATIVE_COUNTS", "1")
            .env_remove("SHIKI_DIAGNOSTIC_FORMAT");
        if json {
            cmd.arg("--format=json");
        }
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.contains("alloc_count=1 free_count=1"),
            "caller frame slot was not freed on callee frame OOM: {stderr}"
        );
        if json {
            let line = stderr.lines().find(|l| l.starts_with('{')).unwrap();
            let report: Value = serde_json::from_str(line).unwrap();
            assert_eq!(report["schemaVersion"], 1);
            assert_eq!(report["severity"], "error");
            assert_eq!(report["code"], "SHK-B002");
            assert_eq!(report["message"], "allocation failed");
            assert_eq!(
                report["span"],
                serde_json::json!({"file": "式.shiki", "startByte": 3, "endByte": 13})
            );
            assert_eq!(report["suggestedFixes"], serde_json::json!([]));
            let bt = report["backtrace"].as_array().unwrap();
            assert_eq!(bt.len(), 2);
            assert_eq!(bt[0]["function"], "fail_frame");
            assert_eq!(bt[1]["function"], "main");
        } else {
            assert!(
                stderr.contains("式.shiki:1:4: error[SHK-B002]: allocation failed\n"),
                "{stderr}"
            );
            assert!(
                stderr.contains("  0: fail_frame at 式.shiki:1:4\n"),
                "{stderr}"
            );
            assert!(stderr.contains("  1: main at 式.shiki:3:"), "{stderr}");
        }
    }
}

#[path = "selfhost/math_bits.rs"]
mod math_bits;

// The Windows and macOS native jobs also run this test without a bootstrap
// compiler. Exercise the very same opcodes and inputs as selfhost_native.
#[test]
fn portable_unary_bits() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("math.shiki"), math_bits::source()).unwrap();
    let reference = Command::new(CLI)
        .current_dir(dir)
        .env("SHIKI_FRONTEND", "stage0")
        .args([
            "run",
            "math.shiki",
            "--target",
            "interpreter",
            "--pipeline",
            "legacy",
        ])
        .output()
        .unwrap();
    assert!(reference.status.success(), "{reference:?}");
    let inputs = math_bits::MAGNITUDES
        .iter()
        .map(|n| format!("UINT64_C({n})"))
        .collect::<Vec<_>>()
        .join(",");
    let probe = format!(
        r#"#include <inttypes.h>
#include <stdlib.h>
#include <string.h>
typedef uint32_t U;
// numbers.c takes the runtime's counters (#598). These unary ops never touch them.
typedef struct Counts Counts;
static void *rt_malloc(Counts *c, size_t n) {{ (void)c; return malloc(n); }}
static void rt_copy(Counts *c, void *d, const void *s, size_t n) {{ (void)c; memcpy(d, s, n); }}
#include "numbers.c"
int main(void) {{
  const uint64_t inputs[] = {{{inputs}}};
  const U ops[] = {{95,96,97,98,103,104,105,106}};
  for (size_t i = 0; i < sizeof inputs / sizeof *inputs; ++i)
    for (uint64_t sign = 0; sign < 2; ++sign)
      for (size_t j = 0; j < sizeof ops / sizeof *ops; ++j)
        printf("%" PRIu64 "\n", (uint64_t)rt_number(NULL, ops[j], inputs[i] | (sign << 63), 0, 0, NULL, 0));
}}
"#
    );
    fs::write(dir.join("probe.c"), probe).unwrap();
    let mut cc = Command::new(if cfg!(windows) { "clang" } else { "cc" });
    cc.current_dir(dir)
        .args(["-std=c99", "-O3", "-DNDEBUG", "-I"])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../shiki-rt/c"))
        .args(["probe.c", "-o", "probe.exe"]);
    if cfg!(unix) {
        cc.arg("-lm");
    }
    success(cc.output().unwrap());
    let out = Command::new(dir.join("probe.exe")).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let words = |data: Vec<u8>| {
        String::from_utf8(data)
            .unwrap()
            .lines()
            .map(|line| line.parse::<u64>().unwrap())
            .collect::<Vec<_>>()
    };
    let actual = words(out.stdout);
    assert_eq!(actual, words(reference.stdout));
    assert_eq!(actual.len(), math_bits::MAGNITUDES.len() * 16);
    // Lock the common bit stream as well as comparing the two local
    // implementations: an architecture-dependent NaN can affect both.
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for word in &actual {
        digest.update(word.to_be_bytes());
    }
    assert_eq!(
        format!("{:x}", digest.finalize()),
        "94bdfb8f6fa05f4775c61ff766e4522017456104cc6464cdc6b602e4760f500e"
    );
    for (&bits, pair) in math_bits::MAGNITUDES.iter().zip(actual.as_chunks::<16>().0) {
        let x = f64::from_bits(bits);
        for row in pair.as_chunks::<8>().0 {
            if x > 1.0 {
                assert_eq!(&row[1..3], &[0x7ff8_0000_0000_0000; 2]);
            }
            if x.is_infinite() {
                assert_eq!(row[0], 0x7ff8_0000_0000_0000);
            }
        }
    }
}

#[test]
fn unary_math_and_order_stay_on_core() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let order = include_str!("selfhost/native_order.shiki");
    let explicit = include_str!("selfhost/native_order_simd.shiki");
    let programs = [
        "fn main() effects { Console } {
          let x = 0.75
          println([x.tan(), x.asin(), x.acos(), x.atan(), x.sinh(), x.cosh(), x.tanh(), x.cbrt()])
        }",
        order,
        explicit,
    ];
    for src in programs {
        fs::write(dir.join("main.shiki"), src).unwrap();
        let run = |target: &str, simd: &str| {
            let mut cmd = Command::new(CLI);
            cmd.current_dir(dir).env("SHIKI_FRONTEND", "stage0").args([
                "run",
                "main.shiki",
                "--target",
                target,
            ]);
            if target == "native" {
                cmd.env("SHIKI_PIPELINE_TRACE", dir.join("trace"))
                    .env_remove("SHIKI_NATIVE_OPT_ENABLE")
                    .env_remove("SHIKI_NATIVE_OPT_DISABLE")
                    .env(simd, "simd");
            } else {
                cmd.args(["--pipeline", "legacy"]);
            }
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "{out:?}");
            out.stdout
        };
        let reference = run("interpreter", "");
        if src == order {
            assert_eq!(reference, b"1\n1\n0\n0\n");
        } else if src == explicit {
            assert_eq!(reference, b"1\n0\n");
        }
        for simd in ["SHIKI_NATIVE_OPT_DISABLE", "SHIKI_NATIVE_OPT_ENABLE"] {
            assert_eq!(run("native", simd), reference);
        }
    }
    let trace = fs::read_to_string(dir.join("trace")).unwrap();
    assert_eq!(trace.lines().count(), programs.len() * 2);
    assert!(
        trace
            .lines()
            .all(|line| serde_json::from_str::<Value>(line).unwrap()["actualRoute"] == "core"),
        "{trace}"
    );
}

#[path = "selfhost/assertions.rs"]
mod assertions;

#[test]
fn aggregate_assertions_stay_on_core() {
    let tmp = tempfile::tempdir().unwrap();
    assertions::compare(tmp.path(), Path::new(CLI), true);
}

fn check_ad_backends(src: &str, expected: &[u8]) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("式.shiki"), src).unwrap();
    let check = |out: Output| {
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, expected);
    };
    for target in ["interpreter", "jit"] {
        check(
            Command::new(CLI)
                .current_dir(dir)
                .args(["run", "式.shiki", "--target", target])
                .env("SHIKI_CACHE_DIR", dir.join("cache"))
                .env("SHIKI_DATA_THREADS", "2")
                .output()
                .unwrap(),
        );
    }
    success(build(dir, "ad.exe").output().unwrap());
    let out = Command::new(dir.join("ad.exe"))
        .env("SHIKI_DATA_GRAIN_NS", "0")
        .env("SHIKI_DATA_THREADS", "2")
        .env("SHIKI_NATIVE_COUNTS", "full")
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("worker_count=0 "),
        "{out:?}"
    );
    check(out);
}

#[test]
fn ad_tensors_structs_and_higher_derivatives() {
    // Stage 0 Core only lowers the method spelling of F64 exponentiation.
    // The self-hosted native test runs the original ** expression.
    let source =
        include_str!("selfhost/native_ad_parity.shiki").replace("(x ** 1.2)", "x.pow(1.2)");
    check_ad_backends(
        &source,
        br#"[2, 4, 6]
Ok(Params { a: 20, b: 4 })
Ok((20, 4))
Ok(18)
Ok(3)
Ok(24)
[3, 6, 9]
[2, 4, 6]
(Params { a: 1, b: 14 }, [2, 0], [10, 20, 30])
Err("non-finite value or derivative")
[0, 0, 0]
"#,
    );
}

#[test]
fn ad_matmul_tracks_output_lanes_and_preserves_shared_parents() {
    check_ad_backends(
        r#"
fn square(p: Tensor[F64, 2, 2]) -> F64 { p.matmul(p).sum() }
fn main() effects { Console } {
  let p = Tensor[F64, 2, 2]([1.0, 2.0, 3.0, 4.0])
  assert p.grad(square).unwrap().data() == [7.0, 11.0, 9.0, 13.0]
  assert p.hvp(square, p).unwrap().data() == [7.0, 11.0, 9.0, 13.0]
  let cube = p.grad(fn(x: Tensor[F64, 2, 2]) { x.matmul(x).matmul(x).sum() })
  assert cube.unwrap().data() == [51.0, 87.0, 67.0, 111.0]
  let row = Tensor[F64, 1, 2]([2.0, 3.0])
  let g = p.grad(fn(x: Tensor[F64, 2, 2]) { row.matmul(x).data()[1] })
  assert g.unwrap().data() == [0.0, 2.0, 0.0, 3.0]
  // Only the second output contributes. The first has a singular parent.
  assert 0.0.grad(fn(x: F64) {
    Tensor[F64, 2, 1]([x.sqrt(), x]).matmul(Tensor[F64, 1, 1]([2.0])).data()[1]
  }) == Ok(2.0)
  assert 0.0.grad(fn(x: F64) {
    Tensor[F64, 2, 1]([x.sqrt(), x]).matmul(Tensor[F64, 1, 1]([2.0])).data()[0] * 0.0
  }).is_err()
  let large = Tensor[F32, 1, 1]([1.0e30])
  assert large.grad(fn(x: Tensor[F32, 1, 1]) { x.matmul(x).tanh().sum() }).is_err()
  // Each pullback dot must finish in F64 before adding the two contributions.
  let cancel = Tensor[F32, 2, 2]([18014398509481984.0, -36028797018963968.0, 1.0, 0.0])
  assert cancel.grad(fn(x: Tensor[F32, 2, 2]) { x.matmul(x).sum() }).unwrap().data()[0] == 0.0
  // Round the primal on store, but preserve the scalar parent's F64 adjoint.
  assert 1.0.value_and_grad(fn(x: F64) {
    Tensor[F16, 1, 2]([x, x]).matmul(Tensor[F16, 2, 1]([1.0, 0.00048828125])).sum()
  }) == Ok((1.0, 1.00048828125))
  assert 1.0.value_and_grad(fn(x: F64) {
    Tensor[BF16, 1, 2]([x, x]).matmul(Tensor[BF16, 2, 1]([1.0, 0.00390625])).sum()
  }) == Ok((1.0, 1.00390625))
  // Only the second column contributes to the loss.
  assert 0.0.grad(fn(x: F64) {
    Tensor[F64, 1, 1]([3.0]).matmul(Tensor[F64, 1, 2]([x.sqrt(), x])).data()[1]
  }) == Ok(3.0)
  // A product before and after a nested tape must not hide its pullback.
  assert 2.0.grad(fn(x: F64) {
    let a = Tensor[F64, 1, 1]([x])
    let y = a.matmul(a).data()[0]
    let z = y.grad(fn(t: F64) {
      let b = Tensor[F64, 1, 1]([t])
      b.matmul(b).sum()
    }).unwrap()
    a.matmul(Tensor[F64, 1, 1]([z])).sum()
  }) == Ok(24.0)
  // 128 pairs of 4096-element operands exhaust the saved-value budget.
  let v = Tensor[F64, 1, 4096](Array.filled(4096, 1.0))
  let b = Tensor[F64, 4096, 1](Array.filled(4096, 1.0))
  assert v.grad(fn(a: Tensor[F64, 1, 4096]) {
    let mut total = 0.0
    for _ in 0..<129 { total += a.matmul(b).sum() }
    total
  }) == Err("gradient tape limit exceeded")
  let big = Tensor[F32, 128, 128](Array.filled(16384, 1.0))
  let pair = big.value_and_grad(fn(x: Tensor[F32, 128, 128]) { x.matmul(x).sum() }).unwrap()
  assert pair.0 == 2097152.0
  assert pair.1.data() == Array.filled(16384, 256.0)
  println("ok")
}
"#,
        b"ok\n",
    );
}

#[test]
fn ad_unique_uses_the_same_keys_across_the_tape_boundary() {
    // A Map assertion links the full Stage 0 collection prelude, including
    // array_unique. Exercise both insertion orders and a live tape index.
    check_ad_backends(
        r#"
fn main() effects { Console } {
  let mut cap: Array[Option[F64]] = []
  for i in 0..<2 { cap = cap.push(Some(i.to_f64())) }
  let m: Map[Int, Option[F64]] = Map.from([(1, cap[1])])
  assert m.get(1) == Some(cap[1])
  println(2.0.grad(fn(x: F64) { x * [cap[1], Some(1.0)].unique().len().to_f64() }))
  println(1.0.grad(fn(x: F64) { x * [Some(x), m.get(1).unwrap()].unique().len().to_f64() }))
}
"#,
        b"Ok(1)\nOk(1)\n",
    );
}

#[test]
fn ad_par_map_keeps_indirect_results_on_the_recording_thread() {
    // Large enough to run in workers outside AD. The stored closure
    // produces a tracked value that the parallel callback captures.
    check_ad_backends(
        r#"
fn main() effects { Console } {
  let mut src: Array[Int] = []
  for i in 0..<4096 { src = src.push(i) }
  let k = 3.0
  let fs = [fn(y: F64) { y * y }, fn(y: F64) { k * y * y }]
  println(2.0.grad(fn(x: F64) {
    let f = fs[1]
    let y = f(x)
    let a = src.par_map(fn(i: Int) { y * i.to_f64() })
    a[1] + a[4095]
  }))
}
"#,
        b"Ok(49152)\n",
    );
}

#[test]
fn ad_tape_limit_counts_operations_in_both_layouts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("式.shiki"),
        r#"fn chain(x: F64) -> F64 {
  let mut y = x
  for i in 0..<262144 { y += 1.0 }
  y
}
fn over(x: F64) -> F64 { chain(x) + 1.0 }
fn main() effects { Console } {
  println((1.0.grad(chain), 1.0.value_and_grad(chain), 1.0.hvp(chain, 2.0)))
  println((1.0.grad(over), 1.0.hvp(over, 2.0)))
}
"#,
    )
    .unwrap();
    success(build(dir, "limit.exe").output().unwrap());
    let out = Command::new(dir.join("limit.exe")).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        out.stdout,
        b"(Ok(1), Ok((262145, 1)), Ok(0))\n\
          (Err(\"gradient tape limit exceeded\"), Err(\"gradient tape limit exceeded\"))\n"
    );
}

#[test]
fn inlined_helpers_preserve_ad_and_parallel_callbacks() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (src, expected, workers) in [
        (
            r#"fn square(x: F64) -> F64 { x * x }
fn main() effects { Console } {
  println(3.0.grad(fn(x: F64) { square(x) + x }))
}"#,
            "Ok(7)\n",
            false,
        ),
        (
            r#"fn down(x: F64, n: Int) -> F64 {
  if n == 0 { x } else { down(x * 2.0, n - 1) }
}
fn main() effects { Console } {
  println((down(2.0, 10), 2.0.grad(fn(x: F64) { down(x, 10) })))
}"#,
            "(2048, Ok(1024))\n",
            false,
        ),
        (
            r#"fn slope(x: Int) -> F64 {
  match x.to_f64().grad(fn(y: F64) { y * y }) { Ok(g) => g, Err(_) => -1.0 }
}
fn main() effects { Console } {
  let mut src: Array[Int] = []
  for i in 0..<4096 { src = src.push(i) }
  let a = src.par_map(fn(i) { slope(i) })
  println((a[1], a[4095]))
}"#,
            "(2, 8190)\n",
            true,
        ),
        (
            r#"fn bump(x: Int) -> Int { if x == 0 { 8 } else { x + 1 } }
fn main() effects { Console } {
  let mut src: Array[Int] = []
  for i in 0..<4096 { src = src.push(i) }
  let a = src.par_map(fn(i) { bump(i) })
  println((a[0], a[4095]))
}"#,
            "(8, 4096)\n",
            true,
        ),
        (
            r#"fn read(xs: Array[Int], i: Int) -> Int { xs[0] + i }
fn main() effects { Console } {
  let mut src: Array[Int] = []
  for i in 0..<4096 { src = src.push(i) }
  let a = src.par_map(fn(i) { read([1], i) })
  println((a[0], a[4095]))
}"#,
            "(1, 4096)\n",
            true,
        ),
    ] {
        fs::write(dir.join("式.shiki"), src).unwrap();
        for disable in ["inline", "none"] {
            success(
                build(dir, "callback.exe")
                    .env("SHIKI_OPT_DISABLE", disable)
                    .output()
                    .unwrap(),
            );
            let out = Command::new(dir.join("callback.exe"))
                .env("SHIKI_NATIVE_COUNTS", "full")
                .env("SHIKI_DATA_GRAIN_NS", "0")
                .env("SHIKI_DATA_THREADS", "2")
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            assert_eq!(out.stdout, expected.as_bytes());
            let counts = String::from_utf8(out.stderr).unwrap();
            let row = counts
                .lines()
                .find_map(|l| l.strip_prefix("alloc_count="))
                .unwrap();
            let (alloc, free) = row.split_once(" free_count=").unwrap();
            assert_eq!(alloc, free);
            if workers && std::thread::available_parallelism().is_ok_and(|n| n.get() >= 2) {
                assert!(counts.contains("parallel_workers=2"), "{counts}");
            }
        }
    }
}

/// Each view must survive the recursive call. A deep activation must not
/// put all those bundles on the native stack before the depth check.
#[cfg(unix)]
#[test]
fn wide_recursive_views_reach_the_depth_limit_on_eight_mib() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut src = String::from("fn wide(xs: Array[Int], n: Int) -> Int {\n");
    for i in 0..18 {
        src.push_str(&format!("  let v{i} = xs.view({i}, 24)\n"));
    }
    src.push_str("  let k = wide(xs, n + 1)\n  k");
    for i in 0..18 {
        src.push_str(&format!(" + v{i}[0]"));
    }
    src.push_str(&format!(
        "\n}}\nfn main() effects {{ Console }} {{ println(wide({:?}, 0)) }}\n",
        (0..24).collect::<Vec<_>>()
    ));
    fs::write(dir.join("式.shiki"), src).unwrap();
    let built = build(dir, "wide.exe")
        .env("SHIKI_OPT_DISABLE", "inline")
        .env("SHIKI_NATIVE_SLOTS", "full")
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let report = String::from_utf8(built.stderr).unwrap();
    assert!(
        report
            .lines()
            .any(|l| l.contains("function=\"wide\"") && l.contains("call=root:stack-budget")),
        "{report}"
    );
    let run = Command::new("/bin/sh")
        .current_dir(dir)
        .args(["-c", "ulimit -s 8192 && exec ./wide.exe"])
        .env("SHIKI_NATIVE_COUNTS", "full")
        .output()
        .unwrap();
    let err = String::from_utf8(run.stderr).unwrap();
    assert_eq!(run.status.code(), Some(1), "{err}");
    assert!(
        err.contains("SHK-R005") && err.contains("frame_count=10000 "),
        "{err}"
    );
}

#[test]
fn bootstrap_process_accepts_compact_argument_views() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("runtime.c"), shiki_rt::c_runtime_source()).unwrap();
    fs::write(
        dir.join("compiler_host.c"),
        include_bytes!("../src/compiler_host.c"),
    )
    .unwrap();
    fs::write(dir.join("test.c"), include_bytes!("compiler_host_v4.c")).unwrap();
    fs::write(
        dir.join("stub.c"),
        "const unsigned shiki_program_frames[] = {0,0,0,0};\n",
    )
    .unwrap();
    success(
        Command::new(c_driver())
            .current_dir(dir)
            .args(["-std=c99", "test.c", "stub.c"])
            .args(cfg!(unix).then_some("-lm"))
            .args(["-o", "host.exe"])
            .output()
            .unwrap(),
    );
    success(Command::new(dir.join("host.exe")).output().unwrap());
}

/// Exercise the shipped prelude and grouped handlers through the native
/// object bridge. Neither the seed nor a hand-built Core fixture has both.
#[test]
fn ordered_endpoints_and_scalar_clauses_stay_incremental() {
    let stage = env::var_os("SHIKI_TEST_STAGE2").map(|p| fs::canonicalize(p).unwrap());
    if stage.is_none() && !cfg!(shiki_embedded_stage2) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("式.shiki"),
        r#"
effect Store[T] {
  fn get() -> T
  fn put(v: T)
}
fn work() -> Int effects { Store[Int] } {
  let mut m: SortedMap[Int, Int] = SortedMap.new()
  for i in 0..<256 { m = m.insert(-i, i) }
  let mut s = 0
  for i in 0..<256 {
    let (k, v) = m.min().unwrap()
    s += k + m.max_key().unwrap() + Store[Int].get()
    Store[Int].put(v)
    m = m.remove(k)
    m = m.insert(i + 1, i)
  }
  s
}
fn main() effects { Console } {
  println(Store[Int].handle(work, { get: fn() { 3 }, put: fn(v: Int) { () } }))
}
"#,
    )
    .unwrap();
    let mut cmd = build(dir, "ends.exe");
    if let Some(bin) = stage {
        cmd.env("SHIKI_STAGE2_BIN", bin);
    }
    success(
        cmd.arg("--release")
            .env("SHIKI_NATIVE_INSTRUMENT", "1")
            .output()
            .unwrap(),
    );
    let out = Command::new(dir.join("ends.exe"))
        .env("SHIKI_NATIVE_COUNTS", "full")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "768");
    let counts = String::from_utf8_lossy(&out.stderr);
    let count = |key: &str| -> usize {
        counts
            .split_whitespace()
            .find_map(|s| s.strip_prefix(key))
            .unwrap()
            .parse()
            .unwrap()
    };
    assert_eq!(count("alloc_count="), count("free_count="));
    assert!(count("copy_bytes=") < 100_000, "{counts}");
    assert!(count("frameless_count=") >= 512, "{counts}");
}

#[test]
fn sequence_kernels_preserve_values_traps_and_ownership() {
    let stage = env::var_os("SHIKI_TEST_STAGE2").map(|p| fs::canonicalize(p).unwrap());
    if stage.is_none() && !cfg!(shiki_embedded_stage2) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (source, trap) in [
        (
            r#"fn main() effects { Console } {
  let h = BinaryHeap.min_by_key(fn(x: Int) { x }).push(1)
  println(h)
  let trapping = BinaryHeap.min_by_key(fn(x: Int) { let _ = 1 / x; x })
  println(trapping.push(0))
}
"#,
            "SHK-R002",
        ),
        (
            r#"import std.fft
struct Row { key: Int, value: String }
fn main() effects { Console } {
  let empty: Array[String] = []
  println((empty.join("|"), "".split(""), "abc".split(""), "abc".replace("", "x")))
  println(("🙂式🙂".split(""), "🙂式🙂".replace("", "界"), "aaaaa".replace("aa","X")))
  println(("aaa".split("aa"), "a::b::::".split("::"), "".replace("","!")))
  let xs = [(2,"a"), (1,"b"), (2,"c"), (1,"d")]
  let ys = xs.sort_by(fn(a: (Int,String), b: (Int,String)) { a.0 - b.0 })
  assert ys == [(1,"b"), (1,"d"), (2,"a"), (2,"c")]
  assert xs[0].1 == "a"
  let rows = [Row {key: 1, value: "a"}, Row {key: 0, value: "b"}, Row {key: 1, value: "c"}]
  let sign = -1
  let sorted = rows.sort_by(fn(a: Row, b: Row) { sign * (a.key - b.key) })
  println((sorted[0].value, sorted[1].value, sorted[2].value, rows[1].value))
  let extremes = [Row {key: Int.MAX, value: "雪"}, Row {key: Int.MIN, value: "b"}, Row {key: Int.MAX, value: "a"}]
  let asc = extremes.sort_by(fn(a: Row, b: Row) {
    if a.key < b.key { -1 } else if b.key < a.key { 1 } else { 0 }
  })
  assert asc == [extremes[1], extremes[0], extremes[2]]
  let desc = extremes.sort_by(fn(a: Row, b: Row) {
    if b.key <= a.key { if a.key == b.key { 0 } else { -1 } } else { 1 }
  })
  assert desc == [extremes[0], extremes[2], extremes[1]]
  let by_name = extremes.sort_by(fn(a: Row, b: Row) {
    if a.value > b.value { -1 } else if a.value < b.value { 1 } else { 0 }
  })
  assert by_name == extremes
  let ties = [(1,2), (0,1), (1,1)]
  let multi = ties.sort_by(fn(a: (Int,Int), b: (Int,Int)) {
    if a.0 < b.0 { -1 } else if a.0 > b.0 { 1 } else { a.1 - b.1 }
  })
  assert multi == [(0,1), (1,1), (1,2)]
  let words = ["a", "bbb", "cc", "d"]
  println(words.sort_by(fn(a: String, b: String) { a.byte_len() - b.byte_len() }))
  let mut input: Array[Int] = []
  for i in 0..<1025 { input = input.push(i) }
  let suffix = "@" + input.len().to_string()
  let mapped = input.par_map(fn(i: Int) { i.to_string() + suffix })
  let nested = mapped.par_map(fn(v: String) { [v, suffix] })
  let flat = nested.par_reduce(empty, fn(a: Array[String], b: Array[String]) { a.concat(b) })
  let full = mapped.par_reduce("", fn(a: String,b: String) { a + b })
  assert flat[2048] == mapped[1024]
  assert full == mapped.join("")
  let floats = input.par_map(fn(x: Int) { x.to_f64() / 10.0 }).par_map(fn(x: F64) { x * 0.5 })
  println((flat.len(), floats.par_reduce(0.0, fn(a: F64,b: F64) { a + b })))
  println(input.par_reduce(1, fn(a: Int, b: Int) { a - b }))
  for n in [1, 2, 3, 5, 6, 7, 13, 16, 31, 64, 257] {
    let mut x: Array[F64] = []
    let mut z: Array[Complex[F64]] = []
    for i in 0..<n {
      let r = (i % 7).to_f64() - 3.0
      x = x.push(r)
      z = z.push(Complex(r, (i % 3).to_f64() - 1.0))
    }
    let spectrum = fft.rfft(x).unwrap()
    let back = fft.irfft(spectrum, n).unwrap()
    let bins = fft.fft(z).unwrap()
    let restored = fft.ifft(bins).unwrap()
    for i in 0..<n {
      assert (back[i] - x[i]).abs() < 1e-11
      assert (restored[i] - z[i]).abs() < 1e-11
    }
    println((n, spectrum[0], bins[n/2]))
  }
  let zero: Array[F64] = []
  println((zero.rfft(), [1.7e308,1.7e308].fft(), [Complex(0.0,(-1.0).sqrt())].ifft()))
  println(fft.irfft([Complex(1.0, 0.0)], 2))
}
"#,
            "",
        ),
        (
            r#"fn main() effects { Console } {
  let xs = [(3, "a"), (2, "b"), (0, "c"), (1, "d")]
  println(xs.sort_by(fn(a: (Int,String), b: (Int,String)) { 42 / (a.0 - 3) - b.0 }))
}
"#,
            "SHK-R002",
        ),
        (
            r#"fn main() effects { Console } {
  let mut xs: Array[Int] = []
  for i in 0..<2000 { xs = xs.push(i) }
  println(xs.par_map(fn(x: Int) { 10 / (x - 700) }).len())
}
"#,
            "SHK-R002",
        ),
        (
            r#"fn main() effects { Console } {
  let mut xs: Array[Int] = []
  for i in 0..<2000 { xs = xs.push(i) }
  println(xs.par_reduce(0, fn(a: Int,b: Int) { a + 10 / (b - 700) }))
}
"#,
            "SHK-R002",
        ),
        (
            r#"fn main() effects { Console } {
  let mut xs: Array[String] = []
  for i in 0..<1025 { xs = xs.push("word" + i.to_string()) }
  let needle = xs[700]
  println(xs.par_map(fn(x: String) { if x == needle { assert false }; x + needle }).len())
}
"#,
            "SHK-R003",
        ),
        (
            r#"fn main() effects { Console } {
  println([Int.MAX, -1].sort_by(fn(a: Int, b: Int) { a - b }))
}
"#,
            "SHK-R001",
        ),
        (
            r#"fn main() effects { Console } {
  println([(Int.MIN, "a"), (Int.MAX, "b")].sort_by(fn(a: (Int,String), b: (Int,String)) {
    if a.0 == b.0 { 0 } else { b.0 - a.0 }
  }))
}
"#,
            "SHK-R001",
        ),
    ] {
        fs::write(dir.join("式.shiki"), source).unwrap();
        let mut cmd = build(dir, "sequence.exe");
        if let Some(bin) = &stage {
            cmd.env("SHIKI_STAGE2_BIN", bin);
        }
        success(cmd.arg("--release").output().unwrap());
        let expected = trap.is_empty().then(|| {
            let out = Command::new(CLI)
                .current_dir(dir)
                .args(["run", "式.shiki", "--target", "interpreter"])
                .env_remove("SHIKI_STAGE2_BIN")
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            out.stdout
        });
        for workers in ["1", "4"] {
            let out = Command::new(dir.join("sequence.exe"))
                .env("SHIKI_DATA_THREADS", workers)
                .env("SHIKI_DATA_GRAIN_NS", "0")
                .env("SHIKI_BACKTRACE", "full")
                .env("SHIKI_NATIVE_COUNTS", "full")
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            if let Some(bytes) = &expected {
                assert!(out.status.success(), "{stderr}");
                assert_eq!(&out.stdout, bytes);
            } else {
                assert!(!out.status.success());
                assert!(
                    stderr.contains(trap) && stderr.contains("<closure> at"),
                    "{stderr}"
                );
            }
            let count = |key: &str| -> usize {
                stderr
                    .split_whitespace()
                    .find_map(|s| s.strip_prefix(key))
                    .unwrap()
                    .parse()
                    .unwrap()
            };
            assert_eq!(count("alloc_count="), count("free_count="), "{stderr}");
            assert_eq!(
                count("alloc_count=") + count("retain_count="),
                count("release_count="),
                "{stderr}"
            );
        }
    }
}

/// A compiler driver with ASan and UBSan, if its programs run on this host.
#[cfg(target_os = "linux")]
fn sanitizer(dir: &Path) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let cc = dir.join("cc-san");
    let flags = "-fsanitize=address,undefined -fno-sanitize-recover=undefined";
    fs::write(&cc, format!("#!/bin/sh\nexec cc {flags} \"$@\"\n")).unwrap();
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(dir.join("probe.c"), "int main(void) { return 0; }\n").unwrap();
    let mut probe = Command::new(&cc);
    probe.current_dir(dir).args(["probe.c", "-o", "probe.exe"]);
    let built = probe.status().is_ok_and(|s| s.success());
    let runs = || Command::new(dir.join("probe.exe")).status();
    (built && runs().is_ok_and(|s| s.success())).then_some(cc)
}

#[cfg(not(target_os = "linux"))]
fn sanitizer(_: &Path) -> Option<std::path::PathBuf> {
    None
}

/// #1246: `push` and `pop` of a keyed heap in place, against the calls of the
/// prelude functions that they replace.
#[test]
fn keyed_heap_edits_keep_values_traps_and_ownership() {
    let stage = env::var_os("SHIKI_TEST_STAGE2").map(|p| fs::canonicalize(p).unwrap());
    if stage.is_none() && !cfg!(shiki_embedded_stage2) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let san = sanitizer(dir);
    let make = |exe: &str, disable: &str, cc: Option<&Path>| {
        let mut cmd = build(dir, exe);
        if let Some(bin) = &stage {
            cmd.env("SHIKI_STAGE2_BIN", bin);
        }
        if let Some(cc) = cc {
            cmd.env("CC", cc);
        }
        cmd.env("SHIKI_NATIVE_OPT_DISABLE", disable);
        cmd.env("SHIKI_NATIVE_INSTRUMENT", "1");
        success(cmd.arg("--release").output().unwrap());
    };
    // The output with the trap and its backtrace, then the references.
    let run = |exe: &str, args: &[&str]| {
        let out = Command::new(dir.join(exe))
            .args(args)
            .env("SHIKI_BACKTRACE", "full")
            .env("SHIKI_NATIVE_COUNTS", "full")
            .env(
                "ASAN_OPTIONS",
                "detect_leaks=1:detect_stack_use_after_return=1",
            )
            .output()
            .unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(!stderr.contains("Sanitizer"), "{stderr}");
        assert!(!stderr.contains("runtime error"), "{stderr}");
        let count = |key: &str| -> usize {
            stderr
                .split_whitespace()
                .find_map(|s| s.strip_prefix(key))
                .unwrap_or_else(|| panic!("{stderr}"))
                .parse()
                .unwrap()
        };
        let (alloc, retain) = (count("alloc_count="), count("retain_count="));
        assert_eq!(alloc, count("free_count="), "{stderr}");
        assert_eq!(alloc + retain, count("release_count="), "{stderr}");
        let errors: Vec<_> = stderr
            .lines()
            .filter(|l| !l.contains("_count="))
            .map(str::to_owned)
            .collect();
        ((out.status.code(), out.stdout, errors), (alloc, retain))
    };
    let loops = r#"struct Cell { cost: Int, at: Int, seen: Bool }
struct Job { cost: Int, name: String }
fn cells(n: Int) -> Int {
  let mut h = BinaryHeap.min_by_key(fn(c: Cell) { c.cost })
  for i in 0..<8 { h = h.push(Cell { cost: i, at: i, seen: false }) }
  let mut sum = 0
  for i in 0..<n {
    if let Some((c, rest)) = h.pop() {
      h = rest.push(Cell { cost: c.cost + i % 5, at: c.at, seen: !c.seen })
      sum = (sum * 3 + c.at) % 1000003
    }
  }
  sum
}
fn jobs(n: Int) -> Int {
  let mut h = BinaryHeap.max_by_key(fn(j: Job) { j.cost })
  for i in 0..<8 { h = h.push(Job { cost: i, name: "j" + i.to_string() }) }
  let mut sum = 0
  for i in 0..<n {
    if let Some((j, rest)) = h.pop() {
      sum = (sum * 3 + j.name.byte_len()) % 1000003
      h = rest.push(j)
    }
  }
  sum
}
async fn main() -> Result[Unit, String] effects { Async, Console, Environment } {
  let args = await Cli.args()?
  let n = args[1].to_int().unwrap()
  println(if args[0] == "cells" { cells(n) } else { jobs(n) })
  Ok(())
}
"#;
    fs::write(dir.join("式.shiki"), loops).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| make("loops.exe", "", None));
        scope.spawn(|| make("calls.exe", "value-ops", None));
    });
    // Each round pops and pushes one item. A flat one stays in registers. One
    // with a reference leaves its row in the array for a box of its own, which
    // goes back there.
    for (kind, item) in [("cells", 0), ("jobs", 1)] {
        let (few, a) = run("loops.exe", &[kind, "100"]);
        let (many, b) = run("loops.exe", &[kind, "2100"]);
        let (calls, c) = run("calls.exe", &[kind, "2100"]);
        assert_eq!((few.0, many.0), (Some(0), Some(0)));
        assert_eq!(many, calls, "{kind}");
        let item = 2000 * item;
        assert_eq!((a.0 + item, a.1 + item), b, "{kind}");
        assert!(c.0 >= b.0 + 3 * 2000, "{kind}: {b:?} {c:?}");
    }
    for (source, args, trap) in [
        (
            include_str!("fixtures/sequences/keyed_heap_edits.shiki"),
            &[""][..],
            false,
        ),
        (
            include_str!("fixtures/sequences/keyed_heap_generic.shiki"),
            &[""][..],
            false,
        ),
        (
            include_str!("fixtures/sequences/keyed_heap_traps.shiki"),
            &["push", "unwrap", "item", "cell"][..],
            true,
        ),
    ] {
        fs::write(dir.join("式.shiki"), source).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| make("new.exe", "", None));
            scope.spawn(|| make("old.exe", "value-ops", None));
            if let Some(cc) = &san {
                scope.spawn(|| make("san.exe", "", Some(cc)));
            }
        });
        for args in args {
            let (new, a) = run("new.exe", &[args]);
            let (old, b) = run("old.exe", &[args]);
            assert_eq!(new, old, "{args:?}");
            assert!(a.0 <= b.0, "{args:?}: {a:?} {b:?}");
            if trap {
                assert_ne!(new.0, Some(0), "{args:?}");
            }
            if san.is_some() {
                assert_eq!(run("san.exe", &[args]), (new, a), "{args:?}");
            }
        }
    }
}

#[test]
fn tuple_sort_and_char_text_match_interpreter() {
    let stage = env::var_os("SHIKI_TEST_STAGE2").map(|p| fs::canonicalize(p).unwrap());
    if stage.is_none() && !cfg!(shiki_embedded_stage2) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("式.shiki"),
        r#"
fn main() effects { Console } {
  let mut xs = [-1]
  for i in 0..<99 { xs = xs.push(i) }
  let keys = [(Int.MIN, 1), (0, Int.MAX), (0, Int.MIN), (0, -1), (0, 0), (Int.MAX, 1)]
  let a = xs[1..<98]
  println(a.sort_by_key(fn(i: Int) effects { Console } {
    println(i)
    keys[i % keys.len()]
  }))
  println((keys[2] == keys[3], keys[1] != keys[0], a[0], xs[0]))
  let cs = ['!', 'a', '\u{0}', 'λ', '雪', '😀', '\u{10ffff}', '?']
  let mut rendered = ""
  for i in 1..<7 { rendered += cs[i].to_string() }
  println(rendered)
  println(cs[1..<7].iter().collect_string())
  println(cs[3..<3].iter().collect_string())
}
"#,
    )
    .unwrap();
    let expected = Command::new(CLI)
        .current_dir(dir)
        .args(["run", "式.shiki", "--target", "interpreter"])
        .env_remove("SHIKI_STAGE2_BIN")
        .output()
        .unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert!(expected.stdout.starts_with(b"0\n1\n2\n"));
    for disable in ["none", "all"] {
        let mut cmd = build(dir, "tuple-char.exe");
        if let Some(bin) = &stage {
            cmd.env("SHIKI_STAGE2_BIN", bin);
        }
        success(cmd.env("SHIKI_OPT_DISABLE", disable).output().unwrap());
        let out = Command::new(dir.join("tuple-char.exe")).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, expected.stdout);
    }
}

#[test]
fn compact_row_stores_match_across_jit_and_object() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = include_str!("../../shiki-interpreter/tests/support/row_stores.shiki");
    fs::write(dir.join("式.shiki"), src).unwrap();
    let run = |target: &str, pipeline: &str| {
        let mut cmd = Command::new(CLI);
        cmd.current_dir(dir).args([
            "run",
            "式.shiki",
            "--target",
            target,
            "--pipeline",
            pipeline,
        ]);
        cmd
    };
    let expected = run("interpreter", "legacy").output().unwrap();
    assert!(expected.status.success(), "{expected:?}");
    for core in ["none", "all"] {
        success(
            build(dir, "app.exe")
                .env("SHIKI_OPT_DISABLE", core)
                .output()
                .unwrap(),
        );
        for mut cmd in [run("jit", "core"), Command::new(dir.join("app.exe"))] {
            let result = cmd
                .current_dir(dir)
                .env("SHIKI_OPT_DISABLE", core)
                .env("SHIKI_NATIVE_COUNTS", "1")
                .output()
                .unwrap();
            assert!(result.status.success(), "{cmd:?} {result:?}");
            assert_eq!(result.stdout, expected.stdout, "{cmd:?}");
            let stderr = String::from_utf8(result.stderr).unwrap();
            let count = |prefix: &str| {
                stderr
                    .split_whitespace()
                    .find_map(|s| s.strip_prefix(prefix))
                    .unwrap()
                    .parse::<usize>()
                    .unwrap()
            };
            assert_eq!(count("alloc_count="), count("free_count="));
            assert_eq!(
                count("alloc_count=") + count("retain_count="),
                count("release_count=")
            );
        }
    }
}

/// Issue #1269: a loop over an array inside a row takes no reference to it as
/// long as the net that holds it lives.
#[test]
fn nested_arrays_of_a_live_parent_take_no_references() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let rows = include_str!("../../shiki-interpreter/tests/support/nested_rows.shiki");
    let retained = |rounds: usize, native: &str| {
        let main = format!(
            "fn main() effects {{ Console }} {{
  let a = net(4); let b = sweep(a, {rounds})
  for e in b.edges {{ println(e.w == e.prev) }}
  println(a.edges[0].w)
}}
"
        );
        fs::write(dir.join("式.shiki"), format!("{rows}{main}")).unwrap();
        success(
            build(dir, "rows.exe")
                .env("SHIKI_NATIVE_OPT_DISABLE", native)
                .output()
                .unwrap(),
        );
        let out = Command::new(dir.join("rows.exe"))
            .env("SHIKI_NATIVE_COUNTS", "full")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(out.stdout.ends_with(b"0.5\n"), "{out:?}");
        field_counts(&String::from_utf8(out.stderr).unwrap()).1
    };
    assert_eq!(retained(10, "none"), retained(50, "none"));
    // The generic path keeps an array for each of its loops.
    assert!(retained(50, "value-ops") >= retained(10, "value-ops") + 40 * 8);
}

#[test]
fn compact_row_dead_projection_without_dce_matches_jit_and_object() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = include_str!("../../shiki-interpreter/tests/support/row_dead_projection.shiki");
    fs::write(dir.join("式.shiki"), src).unwrap();
    success(
        build(dir, "app.exe")
            .env("SHIKI_OPT_DISABLE", "dce")
            .output()
            .unwrap(),
    );
    let mut jit = Command::new(CLI);
    jit.args(["run", "式.shiki", "--target", "jit", "--pipeline", "core"])
        .env("SHIKI_OPT_DISABLE", "dce")
        .env_remove("SHIKI_NATIVE_OPT_DISABLE")
        .env_remove("SHIKI_NATIVE_OPT_ENABLE");
    for mut cmd in [jit, Command::new(dir.join("app.exe"))] {
        let result = cmd.current_dir(dir).output().unwrap();
        assert!(result.status.success(), "{cmd:?} {result:?}");
        assert_eq!(result.stdout, b"(4, true, [7])\n", "{cmd:?}");
    }
}

#[test]
fn direct_fields_preserve_float_bits_and_balance_owners_on_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = include_str!("../../shiki-interpreter/tests/fixtures/native_fields.shiki");
    let expected = "(true, true, 8.25)\n(3, 1.5, true, '水', [7, 3, 2, 1], [7])\nOk(6)\n";
    let run = |source: &str, disable: &str, native: &str, error: Option<&str>| {
        fs::write(dir.join("式.shiki"), source).unwrap();
        success(
            build(dir, "fields.exe")
                .env("SHIKI_OPT_DISABLE", disable)
                .env("SHIKI_NATIVE_OPT_DISABLE", native)
                .output()
                .unwrap(),
        );
        let mut cmd = Command::new(dir.join("fields.exe"));
        if error == Some("SHK-R009") {
            cmd.env("SHIKI_NATIVE_TIMEOUT_MS", "10");
        }
        let out = cmd.env("SHIKI_NATIVE_COUNTS", "full").output().unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        if let Some(code) = error {
            assert_eq!(out.status.code(), Some(1), "{stderr}");
            assert!(stderr.contains(code), "{stderr}");
        } else {
            assert!(out.status.success(), "{stderr}");
            assert_eq!(out.stdout, expected.as_bytes());
        }
        field_counts(&stderr).0
    };
    for disable in ["none", "dce", "inline", "reuse"] {
        let boxed = run(src, &format!("{disable},heap-calls"), "none", None);
        assert!(run(src, disable, "none", None) < boxed, "{disable}");
    }
    run(src, "all", "all", None);
    run(src, "dce", "option-repr", None);
    for (body, code) in [
        (
            "if n == 0 { return t }\n let u = dive(t, n - 1)\n Tape { i: u.data[9], data: u.data }",
            "SHK-R007",
        ),
        (
            "if n == 0 { return t }\n let u = dive(t, n + 1)\n Tape { i: u.i + 1, data: u.data }",
            "SHK-R005",
        ),
        ("if n == 0 { return t }\n loop {}", "SHK-R009"),
    ] {
        let source = format!(
            "struct Tape {{ i: Int, data: Array[Int] }}\nfn dive(t: Tape, n: Int) -> Tape {{ {body} }}\nfn main() effects {{ Console }} {{ println(dive(Tape {{ i: 0, data: [1] }}, 2).i) }}"
        );
        assert_eq!(run(&source, "inline", "none", Some(code)), 1);
    }
}

fn field_counts(stderr: &str) -> (usize, usize) {
    let count = |key: &str| {
        stderr
            .split_whitespace()
            .find_map(|s| s.strip_prefix(key))
            .unwrap()
            .parse::<usize>()
            .unwrap()
    };
    let alloc = count("alloc_count=");
    assert_eq!(alloc, count("free_count="), "{stderr}");
    assert_eq!(
        alloc + count("retain_count="),
        count("release_count="),
        "{stderr}"
    );
    (alloc, count("retain_count="))
}

#[test]
fn counted_loops_read_virtual_array_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = include_str!("../../shiki-interpreter/tests/fixtures/native_field_loops.shiki");
    fs::write(dir.join("式.shiki"), src).unwrap();
    for disable in ["none", "inline", "dce", "reuse", "slot-compression", "bce"] {
        success(
            build(dir, "loops.exe")
                .env("SHIKI_OPT_DISABLE", disable)
                .output()
                .unwrap(),
        );
        let out = Command::new(dir.join("loops.exe"))
            .env("SHIKI_NATIVE_COUNTS", "full")
            .output()
            .unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{disable}: {stderr}");
        assert_eq!(out.stdout, b"14\n24\n10.25\n20.5\n4\n", "{disable}");
        assert_eq!(field_counts(&stderr), (2, 0), "{disable}: {stderr}");
    }
}

#[path = "../../shiki-interpreter/tests/support/loop_depth.rs"]
mod loop_depth;

/// Issue #1241. An object publishes the depth limit, so its loops run without
/// depth checks if there is room for every call in them. One level less, and
/// the original loop has to stop in the same iteration at the same call as
/// the interpreter, below the same frames.
#[test]
fn loops_without_depth_checks_still_stop_at_the_limit() {
    use shiki_interpreter::CALL_DEPTH_LIMIT;
    // The levels that are missing, and the innermost frames of the trap. The
    // call in `twice` is the first to find out in the sixth iteration.
    let missing: [(usize, &[&str]); 4] = [
        (0, &[]),
        (1, &["low", "twice"]),
        (2, &["low", ""]),
        (3, &["", "down"]),
    ];
    let case = |name: &str, missing: usize, frames: &[&str]| {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let depth = CALL_DEPTH_LIMIT - loop_depth::LEVELS + missing;
        let src = loop_depth::program(name, depth);
        fs::write(dir.join("式.shiki"), &src).unwrap();
        success(build(dir, "loop.exe").output().unwrap());
        let mut reference = Command::new(CLI);
        reference.args(["run", "式.shiki", "--target", "interpreter"]);
        reference.args(["--pipeline", "core"]);
        let [want, got] = [reference, Command::new(dir.join("loop.exe"))].map(|mut c| {
            c.current_dir(dir)
                .env("SHIKI_BACKTRACE", "full")
                .env_remove("SHIKI_NATIVE_COUNTS");
            c.output().unwrap()
        });
        let text = String::from_utf8(want.stderr.clone()).unwrap();
        assert_eq!(want.status.success(), frames.is_empty(), "{name}: {text}");
        if !frames.is_empty() {
            assert!(text.contains("error[SHK-R005]: call depth limit exceeded"));
        }
        for (n, frame) in frames.iter().enumerate() {
            let frame = if frame.is_empty() { name } else { frame };
            assert!(text.contains(&format!("\n  {n}: {frame} at ")), "{text}");
        }
        assert_eq!(
            (
                got.status.code(),
                &got.stdout,
                String::from_utf8(got.stderr).unwrap()
            ),
            (want.status.code(), &want.stdout, text),
            "{name}, {missing} levels missing"
        );
    };
    std::thread::scope(|s| {
        for name in loop_depth::LOOPS {
            s.spawn(move || {
                for (n, frames) in missing {
                    case(name, n, frames);
                }
            });
        }
    });
}

/// Issue #1241. In an object the copies of these loops really run. A trap in
/// an inlined leaf then reports the frames that the copy never entered.
#[test]
fn inlined_leaves_trap_below_their_frames_in_a_loop_copy() {
    const LOOPS: &str = "
fn eval_a(i: Int, j: Int, c: Int) -> Int { 1000000 / ((i + j) * (i + j + 1) / 2 + i + c) }
fn at(v: Array[Int], j: Int) -> Int { v[j] }
fn opaque(n: Int) -> Int { if n <= 0 { 1 } else { opaque(n - 1) } }
fn mul(v: Array[Int], mut out: Array[Int], from: Int, n: Int, c: Int) -> Array[Int] {
  for i in 0..<out.len() {
    let mut s = 0
    for j in from..<n { s += eval_a(i, j, c) * v[j & 7] }
    out[i] = s
  }
  out
}
fn scan(v: Array[Int], from: Int) -> Int {
  let mut i = from
  let mut s = opaque(0)
  while at(v, i) < 9 {
    s += eval_a(i, v[i], 1)
    i += 1
  }
  s + opaque(0)
}
fn main() effects { Console } {
  let v = [1, 2, 3, 4, 5, 6, 7, 9]
  println(mul(v, [0, 0, 0], 0, 20, 1))
  println(mul(v, [], 0, 20, 1))
  println(mul(v, v, 3, 3, 0))
  println(mul(v, v, 0, 9, 1))
  println(scan(v, 0))
  println(v)
  CALL
}
";
    let run = |call: &str, trap: Option<(&str, [&str; 2])>| {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("式.shiki"), LOOPS.replace("CALL", call)).unwrap();
        success(build(dir, "leaf.exe").output().unwrap());
        let mut reference = Command::new(CLI);
        reference.args(["run", "式.shiki", "--target", "interpreter"]);
        reference.args(["--pipeline", "core"]);
        let [want, got] = [reference, Command::new(dir.join("leaf.exe"))].map(|mut c| {
            c.current_dir(dir)
                .env("SHIKI_BACKTRACE", "full")
                .env_remove("SHIKI_NATIVE_COUNTS");
            c.output().unwrap()
        });
        let text = String::from_utf8(want.stderr).unwrap();
        assert_eq!(want.status.success(), trap.is_none(), "{call}: {text}");
        if let Some((code, frames)) = trap {
            assert!(text.contains(&format!("error[{code}]")), "{text}");
            for (n, frame) in frames.iter().enumerate() {
                assert!(text.contains(&format!("\n  {n}: {frame} at ")), "{text}");
            }
        }
        let error = String::from_utf8(got.stderr).unwrap();
        assert_eq!(
            (got.status.code(), got.stdout, error),
            (want.status.code(), want.stdout, text),
            "{call}"
        );
    };
    std::thread::scope(|s| {
        for (call, trap) in [
            ("", None),
            // The divisor is zero at `i == 0` and `j == 2`.
            (
                "println(mul(v, [0, 0, 0], 0, 9, -3))",
                Some(("SHK-R002", ["eval_a", "mul"])),
            ),
            (
                "println(mul(v, [0, 0], 4611686018427387904, Int.MAX, 1))",
                Some(("SHK-R001", ["eval_a", "mul"])),
            ),
            (
                "println(scan([1, 2, 3], 0))",
                Some(("SHK-R007", ["at", "scan"])),
            ),
            ("println(scan(v, -1))", Some(("SHK-R007", ["at", "scan"]))),
        ] {
            s.spawn(move || run(call, trap));
        }
    });
}

/// #1246: loop-carried and returned records of scalars and one reference.
#[test]
fn mixed_state_keeps_its_references_under_sanitizers() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = include_str!("../../shiki-interpreter/tests/fixtures/mixed_state.shiki");
    fs::write(dir.join("式.shiki"), src).unwrap();
    let san = sanitizer(dir);
    let expected = Command::new(CLI)
        .current_dir(dir)
        .args(["run", "式.shiki", "--target", "interpreter"])
        .output()
        .unwrap();
    let modes = ["none", "inline", "inline,slot-compression", "inline,reuse"];
    std::thread::scope(|scope| {
        for (n, disable) in modes.iter().enumerate() {
            let (san, expected) = (&san, &expected);
            scope.spawn(move || {
                let exe = format!("mixed{n}.exe");
                let mut cmd = build(dir, &exe);
                if let Some(cc) = san {
                    cmd.env("CC", cc);
                }
                cmd.env("SHIKI_OPT_DISABLE", disable);
                success(cmd.env("SHIKI_NATIVE_INSTRUMENT", "1").output().unwrap());
                let out = Command::new(dir.join(&exe))
                    .env("SHIKI_NATIVE_COUNTS", "full")
                    .env("ASAN_OPTIONS", "detect_leaks=1")
                    .output()
                    .unwrap();
                let stderr = String::from_utf8(out.stderr).unwrap();
                assert_eq!(out.stdout, expected.stdout, "{disable}: {stderr}");
                assert!(stderr.contains("SHK-R002"), "{disable}: {stderr}");
                assert!(!stderr.contains("Sanitizer"), "{disable}: {stderr}");
                assert!(!stderr.contains("runtime error"), "{disable}: {stderr}");
                field_counts(&stderr);
            });
        }
    });
}

/// The opcode count of each build of a fixture that ends in a trap, which has
/// to release what the program still holds.
fn trapping_fixture(src: &str, stage: Option<&Path>, modes: &[(&str, &str)]) -> Vec<usize> {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let san = sanitizer(root);
    fs::write(root.join("式.shiki"), src).unwrap();
    let run = |target: &str| {
        let mut cmd = Command::new(CLI);
        cmd.current_dir(root)
            .args(["run", "式.shiki", "--target", target])
            .env("SHIKI_NATIVE_COUNTS", "full");
        cmd
    };
    let expected = run("interpreter").output().unwrap();
    assert!(!expected.status.success(), "{expected:?}");
    let count = |out: Output, mode: &str| {
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), expected.status.code(), "{mode}");
        assert_eq!(out.stdout, expected.stdout, "{mode}: {stderr}");
        assert!(stderr.contains("SHK-R002"), "{mode}: {stderr}");
        assert!(!stderr.contains("Sanitizer"), "{mode}: {stderr}");
        assert!(!stderr.contains("runtime error"), "{mode}: {stderr}");
        field_counts(&stderr);
        let (_, n) = stderr.split_once("opcode_count=").unwrap();
        let n = n.split_whitespace().next().unwrap();
        n.parse::<usize>().unwrap()
    };
    if stage.is_none() {
        let mut jit = run("jit");
        jit.args(["--pipeline", "core"]);
        count(jit.output().unwrap(), "jit");
    }
    let object = |n: usize, (core, native): (&str, &str)| {
        let exe = format!("app{n}.exe");
        let mut cmd = build(root, &exe);
        if let Some(cc) = &san {
            cmd.env("CC", cc);
        }
        if let Some(stage) = stage.filter(|s| !s.as_os_str().is_empty()) {
            cmd.env("SHIKI_STAGE2_BIN", stage);
        }
        cmd.env("SHIKI_OPT_DISABLE", core)
            .env("SHIKI_NATIVE_OPT_DISABLE", native)
            .env("SHIKI_NATIVE_INSTRUMENT", "1");
        success(cmd.output().unwrap());
        let out = Command::new(root.join(&exe))
            .env("SHIKI_NATIVE_COUNTS", "full")
            .env("ASAN_OPTIONS", "detect_leaks=1")
            .output()
            .unwrap();
        count(out, &format!("{core}/{native}"))
    };
    std::thread::scope(|scope| {
        let jobs: Vec<_> = modes
            .iter()
            .enumerate()
            .map(|(n, &mode)| {
                let object = &object;
                scope.spawn(move || object(n, mode))
            })
            .collect();
        jobs.into_iter().map(|j| j.join().unwrap()).collect()
    })
}

/// #1256: appends and replacements of rows of scalars without a frame.
#[test]
fn row_stores_without_a_frame_keep_values_and_ownership() {
    let src = include_str!("fixtures/sequences/row_arena.shiki");
    let modes = [
        ("none", "none"),
        ("none", "value-ops"),
        ("inline", "none"),
        ("inline,heap-calls", "none"),
        ("rc-elision", "none"),
    ];
    let calls = trapping_fixture(src, None, &modes);
    // Nearly every append and every replacement in `grow`, a record and a
    // write each, stays out of the runtime.
    assert!(calls[0] + 2 * 1023 < calls[1], "{calls:?}");
}

/// #1256: a membership test that shares its probe with an insertion.
#[test]
fn set_probes_keep_values_and_ownership() {
    let stage = env::var_os("SHIKI_TEST_STAGE2").map(|p| fs::canonicalize(p).unwrap());
    if stage.is_none() && !cfg!(shiki_embedded_stage2) {
        return;
    }
    let src = include_str!("fixtures/sequences/set_probes.shiki");
    let modes = [
        ("none", "none"),
        ("inline", "none"),
        ("rc-elision", "none"),
        ("none", "value-ops"),
    ];
    let stage = stage.unwrap_or_default();
    trapping_fixture(src, Some(&stage), &modes);
}

/// #1257: the optimizations of #1253 to #1256 and #1258 on the same values.
#[test]
fn combined_optimizations_keep_values_and_ownership() {
    let stage = env::var_os("SHIKI_TEST_STAGE2").map(|p| fs::canonicalize(p).unwrap());
    if stage.is_none() && !cfg!(shiki_embedded_stage2) {
        return;
    }
    let src = include_str!("fixtures/sequences/combined.shiki");
    let modes = [
        ("none", "none"),
        ("inline", "none"),
        ("composite-calls", "none"),
        ("bce", "none"),
        ("rc-elision", "none"),
        ("none", "value-ops"),
    ];
    let stage = stage.unwrap_or_default();
    let calls = trapping_fixture(src, Some(&stage), &modes);
    assert!(calls[0] < calls[5], "{calls:?}");
}
