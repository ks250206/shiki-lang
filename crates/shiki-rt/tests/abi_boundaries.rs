use shiki_rt::{HEADER, SHIKI_RT_ABI_VERSION, check_abi};

#[cfg(windows)]
#[test]
fn windows_directory_handles() {
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("shiki-ntfs-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let exe = dir.join("probe.exe");
    let result = Command::new("clang")
        .args([
            "-std=c99",
            "-Werror",
            "-Wno-deprecated-declarations",
            "-I",
            env!("OUT_DIR"),
        ])
        .args(["tests/windows_files.c", "-o"])
        .arg(&exe)
        .status()
        .unwrap();
    let passed = result.success()
        && Command::new(exe)
            .current_dir(&dir)
            .status()
            .unwrap()
            .success();
    fs::remove_dir_all(dir).unwrap();
    assert!(passed);
}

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

/// Compare all three binary64 output modes with Rust. Set
/// SHIKI_RT_DECIMAL_RANDOM=2000000 for the extended differential run.
#[cfg(unix)]
#[test]
fn decimal_text_matches_rust() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    for portable in [false, true] {
        let name = if portable {
            "decimal-portable"
        } else {
            "decimal"
        };
        let exe = std::path::Path::new(env!("OUT_DIR")).join(name);
        let mut compiler = cc();
        compiler.args(["-std=c99", "-Wall", "-Wextra", "-Werror", "-O2"]);
        if portable {
            compiler.arg("-DSHIKI_RT_PORTABLE_DECIMAL");
        }
        let built = compiler
            .args(["tests/decimal.c", "-lm", "-o"])
            .arg(&exe)
            .output()
            .unwrap();
        assert!(built.status.success(), "{name}: {built:?}");
        let count = std::env::var("SHIKI_RT_DECIMAL_RANDOM")
            .map(|s| s.parse::<usize>().unwrap())
            .unwrap_or(10000);
        let mut child = Command::new(exe)
            .arg(count.to_string())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut seen = 0;
        for row in BufReader::new(child.stdout.take().unwrap()).lines() {
            let row = row.unwrap();
            let (bits, actual) = row.split_once(' ').unwrap();
            let x = f64::from_bits(u64::from_str_radix(bits, 16).unwrap());
            let expected = if x.is_finite() && x != 0.0 && !(1e-6..1e9).contains(&x.abs()) {
                format!("{x} {x:?} {x:e}")
            } else {
                format!("{x} {x:?} {x}")
            };
            assert_eq!(actual, expected, "{name}: {bits}");
            seen += 1;
        }
        assert!(child.wait().unwrap().success());
        // Eight special encodings and six samples per call to neighbors.
        assert_eq!(seen, count + 8 + 6 * (3 + 2098 + 633 + 4 * 64));
        eprintln!("{name}: {seen} binary64 inputs matched Rust");
    }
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
fn native_budget_isolates_single_invocations() {
    use std::process::Command;
    let exe = std::path::Path::new(env!("OUT_DIR")).join("bench-budget");
    let built = cc()
        .args([
            "-std=c99",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-I",
            env!("OUT_DIR"),
            "tests/bench_budget.c",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    for iterations in ["0", "1", "37"] {
        let run = Command::new(&exe)
            .env_remove("SHIKI_NATIVE_COUNTS")
            .args(["bench", "3", iterations, "--check-budget"])
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        let text = String::from_utf8(run.stdout).unwrap();
        let fields: Vec<_> = text.split_whitespace().collect();
        assert_eq!(fields.len(), 15);
        assert_eq!(fields[11..], ["1", "3", "7", "9"]);
    }
}

/// Builds and runs a C test, returning its standard output.
#[cfg(unix)]
fn run_c_test(source: &str, name: &str, flags: &[&str]) -> String {
    use std::process::Command;
    let exe = std::path::Path::new(env!("OUT_DIR")).join(name);
    let built = cc()
        .args(["-std=c99", "-I", env!("OUT_DIR")])
        .args(flags)
        .args([source, "-lm", "-o"])
        .arg(&exe)
        .output()
        .unwrap();
    assert!(built.status.success(), "{name}: {built:?}");
    let result = Command::new(exe).output().unwrap();
    assert!(result.status.success(), "{name}: {result:?}");
    String::from_utf8(result.stdout).unwrap()
}

/// Compiler flags to test: unoptimized, as built for release, and with the
/// address and undefined-behaviour sanitizers where the toolchain has them.
#[cfg(unix)]
fn c_test_builds(test: &str) -> Vec<(&'static str, Vec<&'static str>)> {
    use std::process::Command;
    let sanitize = vec![
        "-O1",
        "-g",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=all",
    ];
    let mut builds = vec![("plain", vec![]), ("optimized", vec!["-O3"])];
    let folder = std::path::Path::new(env!("OUT_DIR"));
    let probe = folder.join(format!("{test}-sanitizer-probe"));
    let source = folder.join(format!("{test}-sanitizer-probe.c"));
    std::fs::write(&source, "int main(void) { return 0; }\n").unwrap();
    let built = Command::new("cc")
        .args(&sanitize)
        .arg(&source)
        .arg("-o")
        .arg(&probe)
        .output()
        .unwrap();
    if built.status.success() && Command::new(&probe).status().unwrap().success() {
        builds.push(("sanitized", sanitize));
    } else {
        eprintln!("skipping the sanitizer builds: cc cannot link or run them");
    }
    builds
}

/// Runs a C test in every build, with the vector kernels and, at the same
/// time, with the portable ones. Returns the output of each build.
#[cfg(unix)]
fn run_with_and_without_simd(test: &str) -> Vec<(String, String)> {
    let source = format!("tests/{test}.c");
    let mut outputs = Vec::new();
    for (build, flags) in c_test_builds(test) {
        let scalar = [&flags[..], &["-DSHIKI_RT_DISABLE_SIMD"]].concat();
        let vector_name = format!("{test}-{build}");
        let scalar_name = format!("{vector_name}-scalar");
        let (vector, scalar) = std::thread::scope(|scope| {
            let vector = scope.spawn(|| run_c_test(&source, &vector_name, &flags));
            let scalar = run_c_test(&source, &scalar_name, &scalar);
            (vector.join().unwrap(), scalar)
        });
        outputs.push((vector_name, vector));
        outputs.push((scalar_name, scalar));
    }
    outputs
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

/// Issue #1239. A program with tasks polls and counts atomically only while
/// somebody else can run, cancel it or still drop one of its messages.
#[cfg(unix)]
#[test]
fn a_task_without_company_uses_plain_counts_and_fast_entries() {
    for (build, flags) in c_test_builds("task_modes") {
        let flags = [&flags[..], &["-I", "../shiki-host-providers/include"]].concat();
        let name = format!("task_modes-{build}");
        let stdout = c_harness("tests/task_modes.c", &name, &flags, &[]);
        assert_eq!(stdout, "task modes ok\n");
    }
}

/// Issue #590: a cleanup must not continue the operation its task waited for.
#[cfg(unix)]
#[test]
fn a_cleanup_starts_its_own_network_operations() {
    use std::process::Command;
    let exe = std::path::Path::new(env!("OUT_DIR")).join("net_tasks");
    let built = cc()
        .args([
            "-std=c99",
            "-I",
            env!("OUT_DIR"),
            "-I",
            "../shiki-host-providers/include",
            "tests/net_tasks.c",
            "-pthread",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let run = Command::new(exe).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout.split(|&b| b == b'\n').count(), 6, "{run:?}");
}

/// ADR 0382: wrapped streams call the one inside them, keep its type and
/// release it, also when they are nested, cancelled or refused.
#[cfg(unix)]
#[test]
fn wrapped_streams_use_and_release_the_stream_inside() {
    for (build, mut flags) in c_test_builds("streams") {
        flags.extend(["-I", "../shiki-providers/include"]);
        run_c_test("tests/streams.c", &format!("streams-{build}"), &flags);
    }
}

#[cfg(unix)]
#[test]
fn tensor_kernels_preserve_values_and_diagnostics() {
    run_with_and_without_simd("tensor");
}

/// The vector and portable kernels give the same bits in every build.
#[cfg(unix)]
#[test]
fn dense_kernels_match_scalar_references_with_and_without_simd() {
    let digests = run_with_and_without_simd("dense");
    let expected = &digests[0].1;
    assert_eq!(expected.trim().len(), 16, "{digests:?}");
    assert!(digests.iter().all(|(_, d)| d == expected), "{digests:?}");
}

/// Issue #1268. A flat table probes 16 control bytes at once, or one by one,
/// and leaves the same entries in the same buckets.
#[cfg(unix)]
#[test]
fn flat_tables_probe_alike_with_and_without_simd() {
    let mut digests = vec![];
    for (build, flags) in c_test_builds("flat_probes") {
        for (probes, define) in [("groups", None), ("bytes", Some("-DSHIKI_RT_DISABLE_SIMD"))] {
            let warnings = ["-Wall", "-Wextra", "-Werror"];
            let flags: Vec<_> = flags
                .iter()
                .copied()
                .chain(warnings)
                .chain(define)
                .collect();
            let name = format!("flat_probes-{build}-{probes}");
            digests.push((run_c_test("tests/flat_probes.c", &name, &flags), name));
        }
    }
    let expected = &digests[0].0;
    assert_eq!(expected.trim().len(), 16, "{digests:?}");
    assert!(digests.iter().all(|(d, _)| d == expected), "{digests:?}");
}

#[cfg(unix)]
#[test]
#[ignore = "requires a C compiler with AddressSanitizer and UBSan"]
fn value_operations_under_sanitizers() {
    let flags = [
        "-g",
        "-O1",
        "-fno-omit-frame-pointer",
        "-fsanitize=address,undefined",
        "-fno-sanitize-recover=undefined",
    ];
    let options = "abort_on_error=1:detect_stack_use_after_return=1";
    let env = [("ASAN_OPTIONS", options)];
    c_harness("tests/hotpaths.c", "hotpaths-asan", &flags, &env);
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

// Issue #660. The harness counts the bytes that position queries examine, so
// its complexity checks do not depend on time.
#[cfg(unix)]
fn text_harness(name: &str, flags: &[&str], env: &[(&str, &str)]) {
    let stdout = c_harness("tests/text.c", name, flags, env);
    assert!(stdout.ends_with("text ok\n"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn text_positions_are_cached_shared_and_do_not_retain_large_texts() {
    text_harness("text", &["-O2"], &[]);
    text_harness("text-serial", &["-DTEXT_SERIAL"], &[]);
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
    text_harness("text-asan", &asan, &asan_env);
    text_harness("text-tsan", &tsan, &tsan_env);
    c_harness("tests/counts.c", "counts-asan", &asan, &asan_env);
    c_harness("tests/counts.c", "counts-tsan", &tsan, &tsan_env);
    // Issue #614. A request that cancels the ranges of a section.
    let include = ["-I", "../shiki-host-providers/include"];
    let (asan, tsan) = (
        [&asan[..], &include].concat(),
        [&tsan[..], &include].concat(),
    );
    c_harness("tests/tasks.c", "tasks-asan", &asan, &asan_env);
    c_harness("tests/tasks.c", "tasks-tsan", &tsan, &tsan_env);
    c_harness("tests/task_modes.c", "modes-tsan", &tsan, &tsan_env);
}

/// Concurrent readers race to publish the order and the persistent base.
#[cfg(unix)]
#[test]
fn flat_map_snapshots_with_atomic_counts() {
    c_harness(
        "tests/hotpaths.c",
        "maps-parallel",
        &["-DSHIKI_PARALLEL"],
        &[],
    );
}

/// Issue #617. Tokens of dead owners, with plain and atomic counts.
#[cfg(unix)]
#[test]
fn reuse_tokens_are_consumed_or_freed_once() {
    c_harness("tests/reuse.c", "reuse", &[], &[]);
    c_harness(
        "tests/reuse.c",
        "reuse-parallel",
        &["-DSHIKI_PARALLEL"],
        &[],
    );
    // As generated programs are built: no runtime assert is left.
    c_harness("tests/reuse.c", "reuse-ndebug", &["-O3", "-DNDEBUG"], &[]);
}

/// Issue #659. A child leaves only a container that nobody else can see.
#[cfg(unix)]
#[test]
fn children_move_out_of_unique_containers() {
    c_harness("tests/moves.c", "moves", &[], &[]);
    c_harness(
        "tests/moves.c",
        "moves-parallel",
        &["-DSHIKI_PARALLEL"],
        &[],
    );
    c_harness("tests/moves.c", "moves-ndebug", &["-O3", "-DNDEBUG"], &[]);
}

/// Only an owner whose other references are gone on every thread is reused.
#[cfg(unix)]
#[test]
fn reuse_tokens_under_thread_sanitizers() {
    if std::env::var_os("SHIKI_RT_SANITIZE").is_none_or(|v| v != "1") {
        return;
    }
    let common = ["-g", "-O1", "-DSHIKI_PARALLEL"];
    let asan = [
        &common[..],
        &["-fsanitize=address,undefined", "-fno-sanitize-recover=all"],
    ]
    .concat();
    let tsan = [&common[..], &["-fsanitize=thread"]].concat();
    c_harness("tests/reuse.c", "reuse-parallel-asan", &asan, &[]);
    let ndebug = [&asan[..], &["-DNDEBUG"]].concat();
    c_harness("tests/reuse.c", "reuse-ndebug-asan", &ndebug, &[]);
    c_harness(
        "tests/reuse.c",
        "reuse-parallel-tsan",
        &tsan,
        &[("TSAN_OPTIONS", "halt_on_error=1")],
    );
    c_harness("tests/hotpaths.c", "maps-parallel-asan", &asan, &[]);
    c_harness(
        "tests/hotpaths.c",
        "maps-parallel-tsan",
        &tsan,
        &[("TSAN_OPTIONS", "halt_on_error=1")],
    );
    c_harness("tests/moves.c", "moves-parallel-asan", &asan, &[]);
    c_harness(
        "tests/moves.c",
        "moves-parallel-tsan",
        &tsan,
        &[("TSAN_OPTIONS", "halt_on_error=1")],
    );
}

#[cfg(unix)]
#[test]
fn bigint_result_retention_and_v1_fallback() {
    for direct in [true, false] {
        let exe = std::path::Path::new(env!("OUT_DIR")).join(format!("bigint-{direct}"));
        let mut cmd = cc();
        if direct {
            cmd.args(["-DSHIKI_BIGINT_BINARY", "-DBIGINT_STUB"]);
        }
        let built = cmd
            .args([
                "-std=c99",
                "-I",
                env!("OUT_DIR"),
                "tests/bigint.c",
                "-lm",
                "-o",
            ])
            .arg(&exe)
            .output()
            .unwrap();
        assert!(built.status.success(), "{built:?}");
        let output = std::process::Command::new(exe)
            .env("ASAN_OPTIONS", "detect_leaks=1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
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
        "flat_probes",
        "host_ops",
        "tensor",
        "tree_keys",
        "fixed_objects",
        "reuse",
        "parallel",
        "tasks",
        "moves",
    ] {
        let exe = std::path::Path::new(env!("OUT_DIR")).join(format!("harness-{name}-sanitized"));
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
                "-I",
                "../shiki-host-providers/include",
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

#[cfg(unix)]
#[test]
fn typed_rows_and_remote_release() {
    let flags = ["-Wall", "-Wextra", "-Werror"];
    assert_eq!(
        c_harness("tests/abi_v4.c", "abi-v4", &flags, &[]),
        "abi v4 ok\n"
    );
}
