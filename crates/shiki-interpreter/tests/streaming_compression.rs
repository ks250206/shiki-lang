#![cfg(not(target_family = "wasm"))]
//! Streaming gzip, zstd, zlib, deflate, tar and zip (ADR 0382). Native Core
//! prints the same text for the shared fixture (`selfhost/streaming.rs`).
use super::support_extended::load_extended;
use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::Path,
};

const FIXTURE: &str = include_str!("../../shiki-cli/tests/fixtures/host/streaming.shiki");
const EXPECTED: &str = include_str!("../../shiki-cli/tests/fixtures/host/streaming.out");

fn run(base: &Path, mut policy: Value, source: &str) -> String {
    if policy.get("files").is_none() {
        policy["files"] = json!({"root": ".", "allow": ["read", "create", "modify"]});
    }
    let path = base.join("policy.json");
    fs::write(&path, policy.to_string()).unwrap();
    let policy = Policy::load(path.to_str().unwrap()).unwrap();
    let program = load_extended(source, |_| None).unwrap_or_else(|d| panic!("{d:?}\n{source}"));
    let mut out = vec![];
    check(&program)
        .unwrap_or_else(|d| panic!("{d:?}\n{source}"))
        .run_with(&mut out, &policy)
        .unwrap_or_else(|d| panic!("{d:?}\n{source}"));
    String::from_utf8(out).unwrap()
}

const IMPORTS: &str = "import std.archive as archive\nimport std.compress as compress\nimport std.io as io\nimport std.web as web\n";

fn body(effects: &str, body: &str) -> String {
    format!(
        "{IMPORTS}async fn body() -> Result[Unit, String] effects {{ {effects} }} {{\n{body}\n  Ok(())\n}}\n\
         async fn main() effects {{ {effects} }} {{ println(await body()) }}\n"
    )
}

#[test]
fn every_format_agrees_with_the_buffered_functions() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(run(dir.path(), json!({}), FIXTURE), EXPECTED);
}

/// Operations after the end of a stream, a wrapped stream in a mutex, and
/// archives that are damaged, misleading or as large as the writer makes them.
/// The second policy is smaller than the directory and an entry of the zip.
#[test]
fn hostile_and_large_archives_follow_the_limits() {
    let source = include_str!("../../shiki-cli/tests/fixtures/host/streaming_hostile.shiki");
    let expected = include_str!("../../shiki-cli/tests/fixtures/host/streaming_hostile.out");
    let dir = tempfile::tempdir().unwrap();
    for policy in [json!({}), json!({"file_limit": 4096})] {
        assert_eq!(
            run(dir.path(), policy.clone(), source),
            expected,
            "{policy}"
        );
    }
}

/// The result has the type of the handle inside, so the checker asks for the
/// same trait and effect as for a plain handle.
#[test]
fn a_wrapped_handle_keeps_its_trait_and_effect() {
    let rejected = |effects: &str, code: &str| {
        let source = format!(
            "{IMPORTS}async fn main() -> Result[Unit, String] effects {{ {effects} }} {{\n  {code}\n  Ok(())\n}}\n"
        );
        let program = load_extended(&source, |_| None).unwrap_or_else(|d| panic!("{d:?}"));
        match check(&program) {
            Ok(_) => "accepted".into(),
            Err(d) => format!("{}: {}", d.code, d.message),
        }
    };
    let helper = |handle: &str, code: &str| {
        let source = format!(
            "{IMPORTS}async fn f(h: {handle}) -> Result[Unit, String] effects {{ Async }} {{\n  {code}\n  Ok(())\n}}\n\
             async fn main() effects {{ Async }} {{ () }}\n"
        );
        let program = load_extended(&source, |_| None).unwrap_or_else(|d| panic!("{d:?}"));
        match check(&program) {
            Ok(_) => "accepted".into(),
            Err(d) => format!("{}: {}", d.code, d.message),
        }
    };
    for kind in ["gzip", "zstd", "zlib", "deflate"] {
        let reader = format!("let r = await compress.{kind}_reader(h, 10)?");
        let writer = format!("let w = await compress.{kind}_writer(h)?");
        for (handle, effect) in [
            ("FileReader", "FileSystem"),
            ("Stdin", "Console"),
            ("TcpStream", "Network"),
        ] {
            let out = helper(handle, &reader);
            assert!(out.starts_with("SHK-E001"), "{kind} {handle}: {out}");
            assert!(out.contains(effect), "{kind} {handle}: {out}");
        }
        for (handle, effect) in [
            ("FileWriter", "FileSystem"),
            ("Stdout", "Console"),
            ("Stderr", "Console"),
            ("TcpStream", "Network"),
        ] {
            let out = helper(handle, &writer);
            assert!(out.starts_with("SHK-E001"), "{kind} {handle}: {out}");
            assert!(out.contains(effect), "{kind} {handle}: {out}");
        }
        assert_eq!(helper("ByteBuffer", &reader), "accepted");
        assert_eq!(helper("ByteBuffer", &writer), "accepted");
        for (handle, code) in [("FileWriter", &reader), ("FileReader", &writer)] {
            let out = helper(handle, code);
            assert!(out.contains("does not implement"), "{kind} {handle}: {out}");
        }
    }
    // The limit of a decompressor has no default.
    let out = rejected(
        "Async",
        "let r = await compress.gzip_reader(await Io.buffer()?)?",
    );
    assert!(out.starts_with("SHK-T002"), "{out}");
    let limits = "archive.StreamLimits { max_entries: 1, max_entry_bytes: 1, max_total_bytes: 1 }";
    let out = rejected(
        "Async, FileSystem",
        &format!("let z = await archive.zip_reader(await Io.buffer()?, {limits})?"),
    );
    assert!(out.starts_with("SHK-T001"), "{out}");
    let out = helper(
        "FileReader",
        &format!("let t = await archive.tar_reader(h, {limits})?"),
    );
    assert!(out.contains("FileSystem"), "{out}");
}

/// 24 MiB in one gzip member and as many small ones, within a small limit on
/// what one file operation may take.
#[test]
fn a_large_stream_needs_no_larger_file_limit() {
    let dir = tempfile::tempdir().unwrap();
    let line = [&b"x".repeat(4094)[..], b"y\n"].concat();
    let block = line.repeat(256);
    let gzip = |times: usize| {
        let mut out = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        for _ in 0..times {
            out.write_all(&block).unwrap();
        }
        out.finish().unwrap()
    };
    fs::write(dir.path().join("one.gz"), gzip(24)).unwrap();
    fs::write(dir.path().join("many.gz"), gzip(1).repeat(24)).unwrap();
    for name in ["one.gz", "many.gz"] {
        let out = run(
            dir.path(),
            json!({"file_limit": 8192}),
            &body(
                "Async, Console, FileSystem",
                &format!(
                    "  let r = await compress.gzip_reader(await Fs.open_reader(\"{name}\")?, 25165824)?
  let mut n = 0
  while let Some(line) = await io.read_line(r)? {{ n += 1 }}
  println(n)
  println(await io.copy(await compress.gzip_reader(await Fs.open_reader(\"{name}\")?, 25165824)?, await Io.buffer()?, 100))
  println(await io.copy(await compress.gzip_reader(await Fs.open_reader(\"{name}\")?, 5000)?, await Fs.create_writer(\"{name}.out\")?, 25165824))"
                ),
            ),
        );
        let lines: Vec<_> = out.lines().collect();
        assert_eq!(lines[0], "6144", "{out}");
        assert!(lines[1].starts_with("Err("), "{out}");
        assert_eq!(
            lines[2], "Err(\"decompressed data exceeds limit\")",
            "{out}"
        );
        assert_eq!(lines[3], "Ok(())", "{out}");
    }
}

#[test]
fn a_socket_carries_compressed_data_both_ways() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap().to_string();
    let peer = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // The first request is complete, the second one was given up.
        let mut request = vec![];
        flate2::bufread::GzDecoder::new(std::io::BufReader::new(&stream))
            .read_to_end(&mut request)
            .unwrap();
        let mut out = flate2::write::GzEncoder::new(&mut stream, flate2::Compression::default());
        out.write_all(&request.repeat(2)).unwrap();
        out.finish().unwrap();
        drop(stream);
        let (stream, _) = listener.accept().unwrap();
        let mut rest = vec![];
        let end = flate2::bufread::GzDecoder::new(std::io::BufReader::new(&stream))
            .read_to_end(&mut rest);
        (request, end.is_err())
    });
    let out = run(
        dir.path(),
        json!({"network": [at], "clock": true}),
        &body(
            "Async, Clock, Console, Network",
            &format!(
                "  let s = await Tcp.connect(\"{at}\")?
  let w = await compress.gzip_writer(s)?
  await io.write_lines(w, [\"one\", \"two\"])?
  await compress.finish(w)?
  println(await io.read_lines(await compress.gzip_reader(s, 16)?, 100))
  let s = await Tcp.connect(\"{at}\")?
  let w = await compress.gzip_writer(s)?
  await Io.write(w, \"half\")?
  await Io.flush(w)?
  println(await Io.close(w))
  await Io.close(s)?"
            ),
        ),
    );
    assert_eq!(
        out,
        "Ok([\"one\", \"two\", \"one\", \"two\"])\nErr(\"compressed stream closed before finish\")\nOk(())\n"
    );
    assert_eq!(peer.join().unwrap(), (b"one\ntwo\n".to_vec(), true));
}

#[test]
fn a_compressed_socket_rejects_tcp_read_exact_and_http_stream_ops() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap().to_string();
    let peer = std::thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
    });
    let out = run(
        dir.path(),
        json!({"network": [at], "clock": true}),
        &body(
            "Async, Clock, Console, Network",
            &format!(
                "  let s = await Tcp.connect(\"{at}\")?
  let r = await compress.gzip_reader(s, 64)?
  println(await Tcp.read_exact(r, 4))
  println(await web.finish_upload(r))
  println(await web.abort_stream(r))
  await Io.close(r)?
  await Io.close(s)?"
            ),
        ),
    );
    assert_eq!(
        out,
        "Err(\"operation unavailable on a wrapped stream\")\n\
         Err(\"expected an HTTP stream\")\n\
         Err(\"expected an HTTP stream\")\n\
         Ok(())\n"
    );
    peer.join().unwrap();
}
