mod provider;
use provider::{abi::*, *};
use std::sync::{
    Barrier,
    atomic::{AtomicU64, Ordering::Relaxed},
};

static FREED: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn dispose(data: *mut u8, _: u64) {
    drop(unsafe { Box::from_raw(data) });
    FREED.fetch_add(1, Relaxed);
}

#[test]
fn one_terminal_owner_even_when_racing_teardown() {
    use std::thread;
    assert_eq!(shiki_host_v2_check_abi(ABI_VERSION), OK);
    for i in 1..=48 {
        let mut h = 0;
        assert_eq!(unsafe { shiki_host_v2_test_create(0, &mut h) }, OK);
        let mut b = Buffer {
            data: Box::into_raw(Box::new(42)),
            len: 1,
            release: Some(dispose),
        };
        let mut ticket = 0;
        assert_eq!(
            unsafe { shiki_host_v2_test_submit(h, &mut b, &mut ticket) },
            OK
        );
        assert!(b.data.is_null());
        let start = Barrier::new(2);
        let (complete, other) = thread::scope(|s| {
            let worker = s.spawn(|| {
                start.wait();
                shiki_host_v2_test_complete(h, ticket)
            });
            start.wait();
            let other = match i % 3 {
                0 => shiki_host_v2_cancel(h, ticket),
                1 => shiki_host_v2_close(h),
                _ => shiki_host_v2_release(h),
            };
            (worker.join().unwrap(), other)
        });
        match i % 3 {
            0 => assert!(matches!((complete, other), (OK, FINISHED) | (FINISHED, OK))),
            1 => assert!(matches!((complete, other), (OK | CLOSED, OK))),
            _ => assert!(matches!((complete, other), (OK | INVALID, OK))),
        }
        if i % 3 != 2 {
            assert_eq!(shiki_host_v2_release(h), OK);
        }
        let mut c = TestCounts::default();
        assert_eq!(unsafe { shiki_host_v2_test_counts(&mut c) }, OK);
        assert_eq!(
            [
                c.created,
                c.released,
                c.accepted,
                c.returned,
                FREED.load(Relaxed)
            ],
            [i; 5]
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn host_only_c99_client_and_layout() {
    use super::checked;
    use std::{fs, mem::offset_of, path::Path, process::Command};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join(format!("shiki-host-v2-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let lib = dir.join("libshiki_host_providers.a");
    let exe = dir.join("host");
    checked(
        Command::new("rustc")
            .args(["--edition=2024", "--crate-type=staticlib", "-O"])
            .arg(root.join("tests/host_v2/provider.rs"))
            .arg("-o")
            .arg(&lib),
    );
    let mut cc = Command::new("cc");
    cc.args(["-std=c99", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(root.join("include"))
        .arg(root.join("tests/host_v2/client.c"))
        .arg(&lib);
    if cfg!(target_os = "macos") {
        cc.arg("-Wl,-dead_strip");
    } else {
        cc.args(["-Wl,--gc-sections", "-ldl", "-lpthread", "-lm"]);
    }
    checked(cc.arg("-o").arg(&exe));
    let symbols = checked(Command::new("nm").arg(&exe));
    assert!(symbols.contains("shiki_host_v2_test_create"));
    assert!(!symbols.contains("shiki_provider_v1_"));
    let output = Command::new(&exe).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stderr,
        b"Host Provider ABI mismatch: expected 1, got 2\n"
    );
    let layout: Vec<usize> = String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect();
    let codes = [
        ABI_VERSION,
        OK,
        VERSION,
        ARGUMENT,
        INVALID,
        CLOSED,
        BUSY,
        FINISHED,
        DENIED,
        FAILED,
    ];
    let mut expected = vec![
        size_of::<Handle>(),
        size_of::<Buffer>(),
        align_of::<Buffer>(),
        offset_of!(Buffer, data),
        offset_of!(Buffer, len),
        offset_of!(Buffer, release),
        size_of::<TestCounts>(),
        align_of::<TestCounts>(),
        offset_of!(TestCounts, created),
        offset_of!(TestCounts, released),
        offset_of!(TestCounts, accepted),
        offset_of!(TestCounts, returned),
    ];
    expected.extend(codes.map(|x| x as usize));
    assert_eq!(layout, expected);
    fs::remove_dir_all(dir).unwrap();
}
