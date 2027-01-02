//! The C driver of native builds when neither `CC` nor `--cc` names one.
#[cfg(target_os = "linux")]
use std::ffi::OsStr;
use std::{
    fs,
    io::{Read, Seek},
    process::{Command, Output, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

/// The name that Stage 2 gets for the default driver on Linux. Stage 2 asks
/// for it even if the command needs no C compiler, so the host selects the
/// real driver when Stage 2 runs this one. No `CC` or `--cc` has this name.
pub const DEFERRED: &str = "default C compiler";

/// The limit for everything that one probe runs. It only has to end a driver
/// that hangs. A probe takes a tenth of a second, but far longer on a loaded
/// machine with a cold disk, and a slow probe must not change the driver:
/// equal builds would then differ.
pub(crate) const PROBE_LIMIT: Duration = Duration::from_secs(30);

/// Clang on Windows and on a Linux host where it works, otherwise `cc`.
/// Clang copies the 48-byte values of the runtime better than GCC, which is
/// most visible in programs that keep many structs (#1243).
pub fn default_driver() -> &'static str {
    static DRIVER: OnceLock<&str> = OnceLock::new();
    DRIVER.get_or_init(|| {
        #[cfg(target_os = "linux")]
        let clang = clang_builds_for_host(None, PROBE_LIMIT).is_some();
        #[cfg(not(target_os = "linux"))]
        let clang = cfg!(windows);
        if clang { "clang" } else { "cc" }
    })
}

/// The headers and libraries that the runtime needs on Linux. The program
/// fails if its data model is not the one of this compiler.
#[cfg(target_os = "linux")]
const PROBE: &str = "#include <math.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
int main(int argc, char **argv) {
    (void)argv;
    return sizeof(void *) != POINTER || sizeof(long) != POINTER || floor(argc + 0.5) != argc;
}
";

/// Whether `clang` on `PATH` builds programs that run here. A cross SDK may
/// put its own Clang there, and a sysroot may have no loader, headers or
/// startup files. `-v` also reports the target and the GCC installation.
#[cfg(target_os = "linux")]
fn clang_builds_for_host(path: Option<&OsStr>, limit: Duration) -> Option<()> {
    let deadline = Instant::now() + limit;
    // Every return removes it.
    let dir = tempfile::tempdir().ok()?;
    let source = PROBE.replace("POINTER", &size_of::<usize>().to_string());
    fs::write(dir.path().join("probe.c"), source).ok()?;
    let mut clang = Command::new("clang");
    if let Some(path) = path {
        clang.env("PATH", path);
    }
    clang
        .current_dir(dir.path())
        .env("LC_ALL", "C")
        .args(["-v", "-std=c99", "probe.c", "-o", "probe"])
        .args(["-lm", "-ldl", "-lpthread"]);
    let output = bounded_output(&mut clang, deadline)?;
    if !output.status.success() || !reports_host(&String::from_utf8_lossy(&output.stderr)) {
        return None;
    }
    let mut program = Command::new(dir.path().join("probe"));
    let output = bounded_output(program.current_dir(dir.path()), deadline)?;
    output.status.success().then_some(())
}

#[cfg(target_os = "linux")]
fn reports_host(text: &str) -> bool {
    let value = |key| text.lines().find_map(|line| line.strip_prefix(key));
    value("Target: ").is_some_and(|triple| is_host(triple.trim()))
        && value("Selected GCC installation: ").is_some_and(|dir| !dir.trim().is_empty())
}

/// The vendor may differ, but the ABI must not: `gnux32`, `musl` and
/// `android21` are other ABIs than `gnu`.
#[cfg(target_os = "linux")]
fn is_host(triple: &str) -> bool {
    let abi = if cfg!(target_env = "musl") {
        "musl"
    } else {
        "gnu"
    };
    let parts: Vec<_> = triple.split('-').collect();
    parts.len() >= 3 && parts[0] == std::env::consts::ARCH && parts.ends_with(&["linux", abi])
}

/// Like `Command::output`, but `None` if the command does not start or is
/// still running at the deadline. The output goes to files, because a
/// process that the command leaves behind would keep a pipe open.
pub(crate) fn bounded_output(command: &mut Command, deadline: Instant) -> Option<Output> {
    let mut stdout = tempfile::tempfile().ok()?;
    let mut stderr = tempfile::tempfile().ok()?;
    command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().ok()?)
        .stderr(stderr.try_clone().ok()?);
    // A wrapper script has children of its own. Stop them together.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    let mut child = command.spawn().ok()?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(1));
            }
            _ => {
                #[cfg(unix)]
                // SAFETY: kill has no memory preconditions. The child is not
                // reaped yet, so its process group still has this number.
                unsafe {
                    libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let read = |file: &mut fs::File| {
        let mut bytes = vec![];
        file.rewind().ok()?;
        file.read_to_end(&mut bytes).ok()?;
        Some(bytes)
    };
    Some(Output {
        status,
        stdout: read(&mut stdout)?,
        stderr: read(&mut stderr)?,
    })
}

// They run a probe with the C library of the host, or compare with its ABI.
#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::*;

    const GCC: &str = "Selected GCC installation: /usr/lib/gcc/x/13\n";

    fn report(target: &str, gcc: &str) -> String {
        format!("clang version 18.1.3\nTarget: {target}\nThread model: posix\n{gcc}")
    }

    #[test]
    fn only_the_abi_of_the_host_is_accepted() {
        let arch = std::env::consts::ARCH;
        for host in ["pc-linux-gnu", "linux-gnu", "redhat-linux-gnu"] {
            assert!(reports_host(&report(&format!("{arch}-{host}"), GCC)));
        }
        for target in [
            "wasm32-unknown-wasi".into(),
            "other-pc-linux-gnu".into(),
            format!("{arch}-apple-darwin"),
            format!("{arch}-linux-musl"),
            format!("{arch}-pc-linux-musl"),
            format!("{arch}-linux-gnux32"),
            format!("{arch}-pc-linux-gnu_ilp32"),
            format!("{arch}-unknown-linux-x32"),
            format!("{arch}-unknown-linux-android21"),
            format!("{arch}-unknown-freebsd-gnu"),
            format!("{arch}-gnu"),
        ] {
            assert!(!reports_host(&report(&target, GCC)), "{target}");
        }
        assert!(!reports_host(&report(&format!("{arch}-pc-linux-gnu"), "")));
        assert!(!reports_host(""));
    }

    mod probe {
        use super::*;
        use std::{os::unix::fs::PermissionsExt, path::Path};

        // Tests share the machine, so only the timeout test uses less.
        const LONG: Duration = Duration::from_secs(60);

        fn install(dir: &Path, mode: u32, body: &str) {
            let clang = dir.join("clang");
            fs::write(&clang, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&clang, fs::Permissions::from_mode(mode)).unwrap();
        }

        /// A Clang that reports `target` and runs the real cc.
        fn working(target: &str, flags: &str) -> String {
            let path = std::env::var_os("PATH").unwrap();
            let cc = std::env::split_paths(&path)
                .map(|dir| dir.join("cc"))
                .find(|file| file.is_file())
                .unwrap();
            format!(
                "echo '{}' >&2\nPATH='{}' exec '{}' \"$@\" {flags}",
                report(target, GCC),
                path.display(),
                cc.display()
            )
        }

        #[test]
        fn requires_a_clang_that_builds_for_this_machine() {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let accepted = || clang_builds_for_host(Some(dir.as_os_str()), LONG).is_some();
            assert!(!accepted());
            let arch = std::env::consts::ARCH;
            let host = format!("{arch}-pc-linux-gnu");
            install(dir, 0o755, &working(&host, ""));
            assert!(accepted());
            install(dir, 0o644, &working(&host, ""));
            assert!(!accepted());
            for target in ["linux-musl", "linux-gnux32"] {
                install(dir, 0o755, &working(&format!("{arch}-{target}"), ""));
                assert!(!accepted(), "{target}");
            }
            let bad = [
                // No headers, no startup files or libc, and no loader.
                ("headers", "-nostdinc"),
                ("startup files", "-nostdlib"),
                ("loader", "-Wl,--dynamic-linker=/missing/ld.so"),
            ];
            for (missing, flags) in bad {
                install(dir, 0o755, &working(&host, flags));
                assert!(!accepted(), "{missing}");
            }
        }

        /// A busy CI machine needed more than the former limit of 3 seconds
        /// for some builds, which then took cc and differed from the others.
        #[test]
        fn waits_for_a_clang_on_a_busy_machine() {
            let tmp = tempfile::tempdir().unwrap();
            let host = format!("{}-pc-linux-gnu", std::env::consts::ARCH);
            let slow = format!("/bin/sleep 4\n{}", working(&host, ""));
            install(tmp.path(), 0o755, &slow);
            assert!(clang_builds_for_host(Some(tmp.path().as_os_str()), PROBE_LIMIT).is_some());
        }

        #[test]
        fn gives_up_on_a_hanging_clang() {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            // The background child keeps stderr open after its parent died.
            let pids = dir.join("pids");
            install(
                dir,
                0o755,
                &format!(
                    "/bin/sleep 60 &\necho $$ $! > '{}'\n/bin/sleep 60",
                    pids.display()
                ),
            );
            let start = Instant::now();
            let limit = Duration::from_secs(1);
            assert!(clang_builds_for_host(Some(dir.as_os_str()), limit).is_none());
            assert!(start.elapsed() < Duration::from_secs(20));
            // A killed process may stay a zombie until init reaps it.
            for pid in fs::read_to_string(pids).unwrap().split_whitespace() {
                let gone = || {
                    fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| {
                        stat.rsplit(") ").next().unwrap().starts_with('Z')
                    })
                };
                while !gone() {
                    assert!(start.elapsed() < Duration::from_secs(20), "{pid} survives");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }
}
