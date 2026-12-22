//! ADR 0351. Stage 1 lowers suspending `async fn`, async trait methods and
//! `generator fn` to Core state machines for `--target native --pipeline
//! core`. Each executable must match the reference interpreter byte for
//! byte, balance its allocations, and stay clean under ASan and UBSan. A
//! build succeeds only after `compiler/verify.shiki` and the Rust
//! `ir::verify` (run by `verify_native_counted` before and after every pass)
//! accept the state machine.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

macro_rules! fixtures {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("fixtures/native_async/", $name, ".shiki")))),*]
    };
}

const FIXTURES: &[(&str, &str)] = fixtures![
    "values",
    "temps",
    "traits",
    "recursive",
    "errors",
    "cancel",
    "failure",
    "combinators",
    "generators",
    "liveness",
    "nested",
    "guards",
    "relay",
    "host",
    "buffered_failure",
    "select_cleanup",
    "composed",
    "output",
];

// Fixtures that read files run under this policy, in both runs.
const POLICY: &[&str] = &["--policy", "reader.json"];

fn build(stage: &Path, dir: &Path, name: &str, exe: &str, cc: Option<&Path>) {
    let mut cmd = Command::new(stage);
    cmd.current_dir(dir).args([
        "build",
        &format!("{name}.shiki"),
        "--target",
        "native",
        "--pipeline",
        "core",
        "-o",
        exe,
    ]);
    if let Some(cc) = cc {
        cmd.arg("--cc").arg(cc);
    }
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{name}: {o:?}");
}

fn reference(dir: &Path, name: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(dir)
        .args(["run", &format!("{name}.shiki")])
        .args(POLICY)
        .output()
        .unwrap()
}

fn native(dir: &Path, exe: &str, counts: bool) -> Output {
    let mut cmd = Command::new(dir.join(exe));
    cmd.current_dir(dir)
        .args(POLICY)
        .env_remove("SHIKI_NATIVE_COUNTS")
        .env("ASAN_OPTIONS", "detect_leaks=1:abort_on_error=0")
        .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1");
    if counts {
        cmd.env("SHIKI_NATIVE_COUNTS", "1");
    }
    cmd.output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

// `alloc_count=A free_count=F` and `retain_count=R release_count=L`.
fn counts(stderr: &str) -> [u64; 4] {
    let mut out = [u64::MAX; 4];
    for (i, key) in [
        "alloc_count=",
        "free_count=",
        "retain_count=",
        "release_count=",
    ]
    .iter()
    .enumerate()
    {
        let at = stderr
            .find(key)
            .unwrap_or_else(|| panic!("{key} in {stderr}"));
        let rest = &stderr[at + key.len()..];
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        out[i] = rest[..end].parse().unwrap();
    }
    out
}

fn same(name: &str, actual: &Output, expected: &Output) {
    assert_eq!(
        text(&actual.stdout),
        text(&expected.stdout),
        "{name} stdout"
    );
    assert_eq!(
        text(&actual.stderr),
        text(&expected.stderr),
        "{name} stderr"
    );
    assert_eq!(
        actual.status.code(),
        expected.status.code(),
        "{name} status"
    );
}

// Use ASan and UBSan when the host C compiler can link them.
fn sanitizer(dir: &Path) -> Option<std::path::PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let wrapper = dir.join("cc-san");
    fs::write(
        &wrapper,
        "#!/bin/sh\nexec cc -fsanitize=address,undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer \"$@\"\n",
    )
    .unwrap();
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

#[test]
fn coroutines_match_the_interpreter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    let san = sanitizer(dir);
    fs::write(dir.join("reader.json"), r#"{"read_root":"."}"#).unwrap();
    for (name, source) in FIXTURES {
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        let exe = format!("{name}.exe");
        build(&stage, dir, name, &exe, None);
        let expected = reference(dir, name);
        let actual = native(dir, &exe, false);
        same(name, &actual, &expected);
        if *name == "select_cleanup" {
            // Both runs could agree on a missing cleanup.
            assert_eq!(text(&actual.stdout), "loser defer\n(0, 1)\nmain done\n");
            assert_eq!(actual.status.code(), Some(0), "{name} status");
        }
        let counted = native(dir, &exe, true);
        let [alloc, free, retain, release] = counts(&text(&counted.stderr));
        assert_eq!(alloc, free, "{name}: {}", text(&counted.stderr));
        assert_eq!(release, retain + alloc, "{name}: {}", text(&counted.stderr));
        if let Some(cc) = &san {
            let checked = format!("{name}-san.exe");
            build(&stage, dir, name, &checked, Some(cc));
            let run = native(dir, &checked, false);
            assert_eq!(text(&run.stdout), text(&actual.stdout), "{name} sanitized");
            assert_eq!(text(&run.stderr), text(&actual.stderr), "{name} sanitized");
            assert_eq!(run.status.code(), actual.status.code(), "{name} sanitized");
        }
    }
}

/// Unsupported coroutine forms stop before code generation with SHK-B001
/// and the reason (ADR 0351, ADR 0352).
#[test]
fn rejected_coroutines_report_their_site() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    for (source, code, expected) in [
        // The interpreter runs this cleanup when an unfinished iterator is
        // dropped; a native frame cannot.
        (
            "generator fn bad() -> Iterator[Int] {\n  defer { assert false }\n  yield 1\n}\n\nfn main() effects { Console } {\n  println(bad().first())\n}\n",
            "SHK-B001",
            "defer across yield in a Native generator",
        ),
        (
            "generator fn g() -> Stream[Int] {\n  yield 1\n}\n\nfn main() effects { Console } {\n  let s = g()\n  println(s.next())\n}\n",
            "SHK-B001",
            "Stream",
        ),
        (
            "async generator fn g() -> AsyncStream[Int] effects { Async } {\n  yield 1\n}\n\nasync fn main() effects { Async, Console } {\n  let s = g()\n  println(await s.next())\n}\n",
            "SHK-B001",
            "AsyncStream",
        ),
    ] {
        fs::write(dir.join("main.shiki"), source).unwrap();
        let o = Command::new(&stage)
            .current_dir(dir)
            .args([
                "build",
                "main.shiki",
                "--target",
                "native",
                "--pipeline",
                "core",
                "-o",
                "main.exe",
            ])
            .output()
            .unwrap();
        assert!(!o.status.success(), "{source}");
        let stderr = text(&o.stderr);
        assert!(
            stderr.contains(code) && stderr.contains(expected),
            "{stderr}"
        );
    }
}
