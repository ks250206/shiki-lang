use shiki_rt::{HEADER, SHIKI_RT_ABI_VERSION, check_abi};

// The C harnesses, optionally under ASan and UBSan (SHIKI_RT_SANITIZE=1).
#[cfg(unix)]
fn cc() -> std::process::Command {
    let mut cc = std::process::Command::new("cc");
    if std::env::var("SHIKI_RT_SANITIZE").as_deref() == Ok("1") {
        cc.args([
            "-g",
            "-fsanitize=address,undefined",
            "-fno-sanitize-recover=all",
            "-fno-omit-frame-pointer",
        ]);
    }
    cc
}

#[test]
fn no_compiler_or_provider_dependencies() {
    let tree = std::process::Command::new(env!("CARGO"))
        .args([
            "tree",
            "--locked",
            "-p",
            "shiki-rt",
            "--all-features",
            "--offline",
        ])
        .output()
        .unwrap();
    assert!(tree.status.success(), "{tree:?}");
    let tree = String::from_utf8(tree.stdout).unwrap();
    assert_eq!(tree.lines().count(), 1, "{tree}");
    let manifest = include_str!("../Cargo.toml");
    assert!(
        manifest
            .lines()
            .any(|line| line == r#"default = ["collections", "math"]"#)
    );
}

#[test]
fn agreement_with_c_header() {
    assert!(check_abi(SHIKI_RT_ABI_VERSION));
    assert!(!check_abi(SHIKI_RT_ABI_VERSION + 1));
    assert!(
        HEADER
            .lines()
            .any(|line| line == format!("#define SHIKI_RT_ABI_VERSION {SHIKI_RT_ABI_VERSION}u"))
    );
    #[cfg(feature = "memory")]
    for (name, value) in [
        ("DEPTH", shiki_rt::memory::CALL_DEPTH_LIMIT),
        ("SHIKI_VALUE_DEPTH", shiki_rt::memory::VALUE_DEPTH_LIMIT),
    ] {
        assert!(
            HEADER
                .lines()
                .any(|line| line == format!("#define {name} {value}"))
        );
    }
}
#[cfg(feature = "utf8")]
#[test]
fn scalar_boundaries() {
    use shiki_rt::utf8::*;
    assert_eq!(scalar_length("a式🙂"), 3);
    assert!(validate(&[0xed, 0xa0, 0x80]).is_err());
    assert_eq!(
        [0, 1, 2, 3, 4].map(|n| scalar_offset("a式🙂", n)),
        [Some(0), Some(1), Some(4), Some(8), None]
    );
}

#[cfg(unix)]
#[test]
fn formatting_tree_keys_can_exceed_collection_depth() {
    use std::process::Command;
    let exe = std::env::temp_dir().join(format!("shiki-tree-keys-{}", std::process::id()));
    let built = cc()
        .args([
            "-std=c99",
            "-I",
            env!("OUT_DIR"),
            "tests/tree_keys.c",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .status()
        .unwrap();
    assert!(built.success());
    let result = Command::new(&exe).status().unwrap();
    std::fs::remove_file(exe).unwrap();
    assert!(result.success());
}

#[cfg(unix)]
#[test]
fn string_growth_and_segmented_frames() {
    use std::process::Command;
    let exe = std::path::Path::new(env!("OUT_DIR")).join("hotpaths");
    let built = cc()
        .args([
            "-std=c99",
            "-I",
            env!("OUT_DIR"),
            "tests/hotpaths.c",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .status()
        .unwrap();
    assert!(built.success());
    assert!(Command::new(exe).status().unwrap().success());
}

#[cfg(unix)]
#[test]
fn host_operations_follow_the_policy_and_release_every_resource() {
    use std::process::Command;
    let exe = std::path::Path::new(env!("OUT_DIR")).join("host_ops");
    let built = cc()
        .args([
            "-std=c99",
            "-I",
            env!("OUT_DIR"),
            "tests/host_ops.c",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    run_host_ops(&mut Command::new(exe));
}

#[cfg(unix)]
fn run_host_ops(command: &mut std::process::Command) {
    let name = std::path::Path::new(command.get_program())
        .file_name()
        .unwrap()
        .to_string_lossy();
    let dir = std::env::temp_dir().join(format!("shiki-{name}-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let result = command.arg(&dir).output().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert!(result.status.success(), "{result:?}");
}

#[cfg(unix)]
#[test]
fn native_counts_and_worker_cleanup() {
    use std::process::Command;
    let exe = std::path::Path::new(env!("OUT_DIR")).join("counts");
    let built = cc()
        .args([
            "-std=c99",
            "-I",
            env!("OUT_DIR"),
            "tests/counts.c",
            "-pthread",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .status()
        .unwrap();
    assert!(built.success());
    assert!(Command::new(exe).status().unwrap().success());
}

#[cfg(unix)]
#[test]
fn tasks_unwind_and_refuse_opaque_messages() {
    use std::process::Command;
    let exe = std::path::Path::new(env!("OUT_DIR")).join("tasks");
    let built = cc()
        .args([
            "-std=c99",
            "-I",
            env!("OUT_DIR"),
            "-I",
            "../shiki-host-providers/include",
            "tests/tasks.c",
            "-pthread",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .status()
        .unwrap();
    assert!(built.success());
    assert!(Command::new(exe).status().unwrap().success());
}

#[cfg(unix)]
#[test]
fn tensor_kernels_preserve_values_and_diagnostics() {
    use std::process::Command;
    let exe = std::path::Path::new(env!("OUT_DIR")).join("tensor");
    let built = cc()
        .args([
            "-std=c99",
            "-I",
            env!("OUT_DIR"),
            "tests/tensor.c",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .status()
        .unwrap();
    assert!(built.success());
    assert!(Command::new(exe).status().unwrap().success());
}

// Issue #608. Parallel map input windows, copy fallback and teardown.
#[cfg(unix)]
fn c_harness(source: &str, name: &str, flags: &[&str], env: &[(&str, &str)]) -> String {
    use std::process::Command;
    let exe = std::path::Path::new(env!("OUT_DIR")).join(name);
    let built = Command::new("cc")
        .args(["-std=c99", "-I", env!("OUT_DIR")])
        .args(flags)
        .args([source, "-lm", "-pthread", "-o"])
        .arg(&exe)
        .status()
        .unwrap();
    assert!(built.success());
    let out = Command::new(&exe)
        .envs(env.iter().copied())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{source}: {stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

#[cfg(unix)]
fn parallel_harness(name: &str, flags: &[&str], env: &[(&str, &str)]) {
    let stdout = c_harness("tests/parallel.c", name, flags, env);
    for line in [
        "Int          n=512   width=2  window",
        "Option[Int]  n=512   width=2  copy",
    ] {
        assert!(stdout.contains(line), "{stdout}");
    }
}

#[cfg(unix)]
#[test]
fn parallel_input_windows_and_teardown() {
    parallel_harness("parallel", &[], &[]);
}

#[cfg(unix)]
#[test]
#[ignore = "requires a C compiler with AddressSanitizer, UBSan and ThreadSanitizer"]
fn parallel_input_windows_under_sanitizers() {
    let common = ["-g", "-O1", "-fno-omit-frame-pointer"];
    let asan = [
        &common[..],
        &[
            "-fsanitize=address,undefined",
            "-fno-sanitize-recover=undefined",
        ],
    ]
    .concat();
    let tsan = [&common[..], &["-fsanitize=thread"]].concat();
    let asan_env = [("ASAN_OPTIONS", "abort_on_error=1")];
    let tsan_env = [("TSAN_OPTIONS", "halt_on_error=1")];
    parallel_harness("parallel-asan", &asan, &asan_env);
    parallel_harness("parallel-tsan", &tsan, &tsan_env);
    c_harness("tests/counts.c", "counts-asan", &asan, &asan_env);
    c_harness("tests/counts.c", "counts-tsan", &tsan, &tsan_env);
}

#[cfg(unix)]
#[test]
fn fixed_objects_single_allocation() {
    use std::process::Command;
    let exe = std::path::Path::new(env!("OUT_DIR")).join("fixed_objects");
    let built = Command::new("cc")
        .args([
            "-std=c99",
            "-I",
            env!("OUT_DIR"),
            "tests/fixed_objects.c",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    assert!(Command::new(exe).status().unwrap().success());
}

/// Opt-in (`SHIKI_RT_SANITIZE=1`): every C harness under ASan and UBSan,
/// including leak detection. Needs a compiler with sanitizer runtimes.
#[cfg(unix)]
#[test]
fn c_harnesses_under_sanitizers() {
    use std::process::Command;
    if std::env::var_os("SHIKI_RT_SANITIZE").is_none_or(|v| v != "1") {
        return;
    }
    for name in [
        "counts",
        "hotpaths",
        "host_ops",
        "tensor",
        "tree_keys",
        "fixed_objects",
    ] {
        let exe = std::path::Path::new(env!("OUT_DIR")).join(format!("{name}-sanitized"));
        let built = Command::new("cc")
            .args([
                "-std=c99",
                "-g",
                "-O1",
                "-fsanitize=address,undefined",
                "-fno-sanitize-recover=all",
                "-fno-omit-frame-pointer",
                "-I",
                env!("OUT_DIR"),
            ])
            .arg(format!("tests/{name}.c"))
            .args(["-pthread", "-lm", "-o"])
            .arg(&exe)
            .output()
            .unwrap();
        assert!(built.status.success(), "{name}: {built:?}");
        let mut command = Command::new(&exe);
        command.env("ASAN_OPTIONS", "detect_leaks=1");
        if name == "host_ops" {
            run_host_ops(&mut command);
            continue;
        }
        let run = command.output().unwrap();
        assert!(run.status.success(), "{name}: {run:?}");
    }
}
