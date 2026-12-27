//! Streaming compression and archives (ADR 0382) on Native Core.
use super::*;

const LOCAL: &str = include_str!("../fixtures/host/streaming.shiki");

/// Runs `source` with each limit in the same directory, first in the
/// interpreter and then as a native program that has to release everything.
fn compare(source: &str, limits: &[Option<i64>], expected: &str) {
    let case = Case::new(source, &json!({}));
    let runs = |run: &mut dyn FnMut(usize)| {
        let _ = fs::remove_dir_all(case.path("files"));
        fs::create_dir(case.path("files")).unwrap();
        for (i, limit) in limits.iter().enumerate() {
            let mut policy =
                json!({"files": {"root": "files", "allow": ["read", "create", "modify"]}});
            if let Some(limit) = limit {
                policy["file_limit"] = (*limit).into();
            }
            fs::write(case.path("policy.json"), policy.to_string()).unwrap();
            run(i);
        }
    };
    let mut wanted = vec![];
    runs(&mut |_| wanted.push(text(&case.interpreter(&[]).stdout)));
    assert_eq!(wanted[0], expected.replace("\r\n", "\n"));
    case.build("app", None);
    runs(&mut |i| {
        let o = finish(spawn(case.native("app", 1, &[])));
        assert_eq!(text(&o.stdout), wanted[i], "{o:?}");
        assert!(o.status.success(), "{o:?}");
        let stderr = text(&o.stderr);
        for (made, gone) in [
            ("alloc_count", "free_count"),
            ("host_open_count", "host_drop_count"),
        ] {
            assert!(count(&stderr, made).is_some_and(|n| n > 0), "{stderr}");
            assert_eq!(count(&stderr, made), count(&stderr, gone), "{stderr}");
        }
    });
}

/// More than 16 MiB, every format, damaged input and unsafe paths. The
/// interpreter prints the same text (`streaming_compression.rs`).
#[test]
#[cfg_attr(windows, ignore = "requires native Fs.create_writer (#822)")]
fn streams_print_what_the_interpreter_prints() {
    let expected = include_str!("../fixtures/host/streaming.out");
    compare(LOCAL, &[None], expected);
}

/// Every piece and line follows the limit of one file operation.
#[test]
#[cfg_attr(
    windows,
    ignore = "requires native Fs.remove and Fs.write_bytes (#822)"
)]
fn a_small_file_limit_gives_the_same_results() {
    let source = include_str!("../fixtures/host/streaming_hostile.shiki");
    let expected = include_str!("../fixtures/host/streaming_hostile.out");
    compare(source, &[None, Some(4096)], expected);
}

/// The same limit, with lines and buffers that exceed it.
#[test]
#[cfg_attr(windows, ignore = "requires native Fs.create_writer (#822)")]
fn errors_of_a_small_file_limit_agree() {
    let case = Case::new(LOCAL, &json!({}));
    let policy = json!({"file_limit": 5000,
        "files": {"root": "files", "allow": ["read", "create", "modify"]}});
    fs::write(case.path("policy.json"), policy.to_string()).unwrap();
    fs::create_dir(case.path("files")).unwrap();
    let wanted = text(&case.interpreter(&[]).stdout);
    case.build("app", None);
    fs::remove_dir_all(case.path("files")).unwrap();
    fs::create_dir(case.path("files")).unwrap();
    let o = finish(spawn(case.native("app", 1, &[])));
    assert_eq!(text(&o.stdout), wanted, "{o:?}");
    assert!(o.status.success(), "{o:?}");
}

#[test]
fn compressed_sockets_match_the_interpreter() {
    let echo = echo();
    let silent = serve(|mut s| {
        let _ = s.read_to_end(&mut vec![]);
        std::thread::sleep(Duration::from_secs(2));
    });
    let case = Case::new(
        fixture!("compressed_sockets"),
        &json!({"clock": true, "timeout_ms": 1000, "network": [echo, silent]}),
    );
    let out = case.compare(&[&echo, &silent], || {});
    for line in [
        "Ok((25890, Some(\"line 2999\")))\n",
        "Err(\"operation unavailable on a wrapped stream\")\nErr(\"expected an HTTP stream\")\nErr(\"expected an HTTP stream\")\n",
        "Err(\"timeout or cancellation\")\nErr(\"stream closed\")\ntrue\n",
    ] {
        assert!(out.contains(line), "{out}");
    }
}

/// The resident memory of a program does not grow with the size of the data.
#[cfg(target_os = "macos")]
#[test]
fn memory_does_not_follow_the_size_of_the_stream() {
    let case = Case::new(
        r#"import std.compress as compress
import std.io as io
async fn main() -> Result[Unit, String] effects { Async, Console, FileSystem } {
  let size = (await Cli.args()?)[0].to_int().unwrap() * 1048576
  let f = await Fs.create_writer("data")?
  let w = await compress.zstd_writer(await compress.gzip_writer(f)?)?
  let block = ("x".repeat(1023) + "\n").repeat(64)
  for _ in 0..<size / 65536 { await Io.write(w, block)? }
  await Io.close(f)?
  let f = await Fs.create_writer("lines")?
  let w = await compress.gzip_writer(f)?
  for _ in 0..<size / 65536 { await Io.write(w, block)? }
  await compress.finish(w)?
  await Io.close(f)?
  let r = await compress.gzip_reader(await Fs.open_reader("lines")?, size)?
  let mut n = 0
  while let Some(line) = await io.read_line(r)? { n += line.len() }
  println(n)
  Ok(())
}"#,
        &json!({"files": {"root": ".", "allow": ["read", "create"]}}),
    );
    case.build("app", None);
    let peak = |mib: usize| {
        for name in ["data", "lines"] {
            let _ = fs::remove_file(case.path(name));
        }
        let o = Command::new("/usr/bin/time")
            .current_dir(&case.dir)
            .args(["-l", "./app", "--policy", "policy.json"])
            .arg(mib.to_string())
            .output()
            .unwrap();
        assert_eq!(text(&o.stdout), format!("{}\n", mib * 1024 * 1023), "{o:?}");
        let stderr = text(&o.stderr);
        let line = stderr
            .lines()
            .find(|l| l.contains("maximum resident set size"))
            .unwrap();
        line.split_whitespace()
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap()
    };
    let (small, large) = (peak(2), peak(32));
    assert!(large < small + 8 * 1024 * 1024, "{small} {large}");
}
