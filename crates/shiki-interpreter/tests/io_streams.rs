#![cfg(not(target_family = "wasm"))]
//! Reader / Writer streams, buffered file writers, UDP and glob (ADR 0082).
use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::load;
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, UdpSocket},
    path::Path,
    thread,
    time::Duration,
};

// `err_of` reads the message of a Result whose Ok side (a handle) has no `==`.
const PRELUDE: &str = "import std.io\nimport std.fs\nimport std.path\n\
fn err_of[T](r: Result[T, String]) -> String {\n  match r {\n    Ok(_) => \"ok\",\n    Err(e) => e,\n  }\n}\n";

fn program(source: &str) -> shiki_syntax::Program {
    load(&format!("{PRELUDE}{source}"), |_, _| {
        Err(std::io::ErrorKind::NotFound.into())
    })
    .unwrap()
}

// Run `body` inside an async function returning Result[Unit, String] and
// return everything it printed.
fn run(base: &Path, policy: Value, body: &str) -> String {
    let file = base.join("policy.json");
    fs::write(&file, policy.to_string()).unwrap();
    let policy = Policy::load(file.to_str().unwrap()).unwrap();
    let source = format!(
        r#"
async fn body() -> Result[Unit, String] effects {{ Async, FileSystem, Network, Console, Clock }} {{
  {body}
  Ok(())
}}
async fn main() effects {{ Async, FileSystem, Network, Console, Clock }} {{
  println(await body())
}}"#
    );
    let program = program(&source);
    let text = format!("{PRELUDE}{source}");
    let at =
        |d: &shiki_syntax::Diagnostic| format!("{d:?} at {:?}", text.get(d.span.start..d.span.end));
    let mut out = vec![];
    check(&program)
        .unwrap_or_else(|d| panic!("{}", at(&d)))
        .run_with(&mut out, &policy)
        .unwrap_or_else(|d| panic!("{}", at(&d)));
    String::from_utf8(out).unwrap()
}

fn check_error(source: &str) -> String {
    let program = program(source);
    match check(&program) {
        Ok(_) => "ok".into(),
        Err(d) => format!("{}: {}", d.code, d.message),
    }
}

#[test]
fn byte_buffers_are_fifo_readers_and_writers() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        dir.path(),
        json!({}),
        r#"
  let buf = (await io.from_text("one\r\ntwo\nthree"))?
  let alias = buf
  assert (await Io.read(buf, 2))? == Some([111, 110])
  assert (await Io.read_line(alias))? == Some("e")
  assert (await Io.read_until(buf, 10, 8))? == Some([116, 119, 111, 10])
  assert (await Io.contents(buf))? == [116, 104, 114, 101, 101]
  assert (await Io.read_line(buf))? == Some("three")
  assert (await Io.read_line(buf))? == None
  assert (await Io.read(buf, 1))? == None
  (await Io.write(buf, [0, 255]))?
  (await Io.write(buf, "é"))?
  assert (await io.read_to_end(buf, 100))? == [0, 255, 195, 169]
  assert (await Io.read(buf, 0)) == Err("expected a positive read size")
  assert (await Io.read_until(buf, 256, 4)) == Err("expected a delimiter byte of 0..255")
  assert (await Io.write(buf, [256])) == Err("byte outside 0..255")
  (await Io.write(buf, "abcdef"))?
  assert (await Io.read_until(buf, 10, 4)) == Err("delimiter not found within 4 bytes")
  assert (await Io.read(buf, 1)) == Err("stream closed")
  let lines = (await io.from_text("a\nb\nc\n"))?
  assert (await io.read_lines(lines, 2)) == Err("line limit exceeded")
  let bad = (await io.from_bytes([255, 10]))?
  assert (await Io.read_line(bad)) == Err("invalid UTF-8 line")
  let sink = (await io.buffer())?
  (await io.write_lines(sink, ["x", "y"]))?
  (await io.flush(sink))?
  assert (await io.contents_text(sink))? == "x\ny\n"
  (await io.close_writer(sink))?
  (await io.close_writer(sink))?
  assert (await Io.contents(sink)) == Err("stream closed")
"#,
    );
    assert_eq!(out, "Ok(())\n");
    let small = run(
        dir.path(),
        json!({"file_limit": 4}),
        r#"
  let buf = (await io.buffer())?
  (await Io.write(buf, "abc"))?
  assert (await Io.write(buf, "de")) == Err("buffer would exceed 4 bytes")
  assert (await Io.read_line(buf))? == Some("abc")
  (await Io.write(buf, "defg"))?
  // A read size above the cap reads up to the cap.
  assert (await Io.read(buf, 100))? == Some([100, 101, 102, 103])
  (await Io.write(buf, "defg"))?
  assert (await Io.read_until(buf, 10, 5)) == Err("expected a read size of 1..4")
  // Validation failed before the buffer was touched.
  assert (await Io.read_line(buf))? == Some("defg")
"#,
    );
    assert_eq!(small, "Ok(())\n");
}

#[test]
fn buffered_file_writers_and_readers_follow_the_file_policy() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::create_dir(base.join("work")).unwrap();
    fs::write(base.join("work/in.txt"), "alpha\r\nbeta\ngamma").unwrap();
    fs::write(base.join("work/log.txt"), "start\n").unwrap();
    let out = run(
        base,
        json!({"files":{"root":"work","allow":["read","create","modify"]},"file_limit":64}),
        r#"
  let r = (await io.open_reader("in.txt"))?
  let alias = r
  assert (await Io.read_line(r))? == Some("alpha")
  assert (await Io.read(alias, 3))? == Some([98, 101, 116])
  assert (await io.read_to_end(r, 100))? == [97, 10, 103, 97, 109, 109, 97]
  assert (await Io.read(r, 4))? == None
  (await io.close_reader(r))?
  assert (await Io.read(alias, 4)) == Err("stream closed")
  let w = (await io.create_writer("out/rows.txt"))
  assert w.is_err()
  (await Fs.create_dir("out"))?
  let w = (await io.create_writer("out/rows.txt"))?
  defer { let _ = await Io.close(w) }
  (await io.write_line(w, "a,b"))?
  (await Io.write(w, [49, 44, 50, 10]))?
  // Buffered until flushed.
  assert (await Fs.read_text("out/rows.txt"))? == ""
  (await io.flush(w))?
  assert (await Fs.read_text("out/rows.txt"))? == "a,b\n1,2\n"
  (await Io.close(w))?
  (await Io.close(w))?
  assert (await Io.write(w, "x")) == Err("stream closed")
  assert (await Io.flush(w)) == Err("stream closed")
  assert (await io.create_writer("out/rows.txt")).is_err()
  let log = (await io.append_writer("log.txt"))?
  (await io.write(log, "more\n"))?
  (await Io.close(log))?
  assert (await Fs.read_text("log.txt"))? == "start\nmore\n"
  assert (await io.append_writer("missing.txt")).is_err()
  let big = (await io.create_writer("big.txt"))?
  (await Io.write(big, "0123456789012345678901234567890123456789"))?
  assert (await Io.write(big, "01234567890123456789012345")) == Err("file would exceed 64 bytes")
  (await Io.write(big, "0123456789"))?
  (await Io.close(big))?
  assert (await Fs.read_text("big.txt"))?.len() == 50
  let copied = (await io.create_writer("copy.txt"))?
  let source = (await io.open_reader("in.txt"))?
  assert (await io.copy(source, copied, 100))? == 17
  (await Io.close(copied))?
  assert (await Fs.read_text("copy.txt"))? == "alpha\r\nbeta\ngamma"
  let again = (await io.open_reader("in.txt"))?
  let sink = (await io.buffer())?
  assert (await io.copy(again, sink, 5)) == Err("copy limit exceeded")
"#,
    );
    assert_eq!(out, "Ok(())\n");
    // Writers are flushed when the block exits through defer, also on Err.
    let deferred = run(
        base,
        json!({"files":{"root":"work","allow":["read","create"]}}),
        r#"
  let result = await save()
  assert result == Err("stop")
  assert (await Fs.read_text("deferred.txt"))? == "kept\n"
  Ok(())
}
async fn save() -> Result[Unit, String] effects { Async, FileSystem } {
  let w = (await Fs.create_writer("deferred.txt"))?
  defer { let _ = await Io.close(w) }
  (await io.write_line(w, "kept"))?
  let stop: Result[Unit, String] = Err("stop")
  stop?
"#,
    );
    assert_eq!(deferred, "Ok(())\n");
    let denied = run(
        base,
        json!({"files":{"root":"work","allow":["read"]}}),
        r#"
  assert err_of(await Fs.create_writer("x.txt")) == "permission denied: Fs.create_writer"
  assert err_of(await Fs.append_writer("log.txt")) == "permission denied: Fs.append_writer"
  assert err_of(await Fs.open_reader("../in.txt")) == "expected a relative path inside the granted directory"
  assert err_of(await Fs.open_reader(".")) == "expected a regular file"
"#,
    );
    assert_eq!(denied, "Ok(())\n");
    let unreadable = run(
        base,
        json!({"files":{"root":"work","allow":["create"]}}),
        r#"
  assert err_of(await Fs.open_reader("in.txt")) == "permission denied: Fs.open_reader"
"#,
    );
    assert_eq!(unreadable, "Ok(())\n");
}

#[test]
fn stream_effects_follow_the_handle_type() {
    assert_eq!(
        check_error(
            "async fn f(r: FileReader) -> Result[Option[String], String] effects { Async } {\n  await Io.read_line(r)\n}\nfn main() { () }"
        ),
        "SHK-E001: FileReader stream operations require the FileSystem effect"
    );
    // A generic helper only needs Async; its caller pays for the handle.
    assert_eq!(
        check_error(
            "async fn f(s: TcpStream) -> Result[Array[String], String] effects { Async } {\n  await io.read_lines(s, 4)\n}\nfn main() { () }"
        ),
        "SHK-E001: TcpStream stream operations require the Network effect"
    );
    assert_eq!(
        check_error(
            "async fn f(r: Stdin, w: FileWriter) -> Result[Int, String] effects { Async, Console } {\n  await io.copy(r, w, 10)\n}\nfn main() { () }"
        ),
        "SHK-E001: FileWriter stream operations require the FileSystem effect"
    );
    assert_eq!(
        check_error(
            "async fn f(b: ByteBuffer) -> Result[Int, String] effects { Async } {\n  await io.copy(b, b, 10)\n}\nfn main() { () }"
        ),
        "ok"
    );
    assert_eq!(
        check_error(
            "async fn f(w: Stdout) -> Result[Option[String], String] effects { Async, Console } {\n  await Io.read_line(w)\n}\nfn main() { () }"
        ),
        "SHK-T007: Stdout does not implement Reader"
    );
    assert_eq!(
        check_error(
            "async fn f[R: Reader](r: R) -> Result[Unit, String] effects { Async } {\n  await Io.write(r, \"x\")\n}\nfn main() { () }"
        ),
        "SHK-T007: R does not implement Writer"
    );
    assert_eq!(
        check_error(
            "async fn f(n: Int) -> Result[Unit, String] effects { Async } {\n  await Io.close(n)\n}\nfn main() { () }"
        ),
        "SHK-T007: Int does not implement Reader or Writer"
    );
    assert_eq!(
        check_error("struct X { a: Int }\nimpl Writer for X {}\nfn main() { () }"),
        "SHK-T007: Reader and Writer are implemented only by built-in stream handles"
    );
    assert_eq!(
        check_error("fn f[T: Reader](x: T) -> T { x }\nfn main() { let y = f(1) }"),
        "SHK-T007: Int does not implement Reader"
    );
    // A generic stream function as a value would carry only `Async` and
    // hide the handle's effect from the function that calls it.
    let value = "SHK-E001: generic Reader and Writer functions require direct calls; wrap one in a function that names the handle type and its effect";
    for (handle, effects, open, callback) in [
        (
            "FileReader",
            "FileSystem",
            "(await Fs.open_reader(\"x\"))?",
            "async fn(FileReader) -> Result[Option[String], String] effects { Async }",
        ),
        (
            "TcpStream",
            "Network",
            "(await Tcp.connect(\"127.0.0.1:1\"))?",
            "async fn(TcpStream) -> Result[Option[String], String] effects { Async }",
        ),
    ] {
        let source = format!(
            "async fn sneaky(f: {callback}, h: {handle}) -> Result[Option[String], String] effects {{ Async }} {{\n  await f(h)\n}}\n\
             async fn go() -> Result[Option[String], String] effects {{ Async, {effects} }} {{\n  let h = {open}\n  await sneaky(io.read_line, h)\n}}\n\
             fn main() {{ () }}"
        );
        assert_eq!(check_error(&source), value, "{handle}");
        // The host operation itself is not a value either.
        let direct = source.replace("sneaky(io.read_line, h)", "sneaky(Io.read_line, h)");
        assert_eq!(
            check_error(&direct),
            "SHK-E002: expected a named async callback",
            "{handle}"
        );
    }
    assert_eq!(
        check_error(
            "async fn sneaky(f: async fn(Stdout, String) -> Result[Unit, String] effects { Async }, w: Stdout) -> Result[Unit, String] effects { Async } {\n  await f(w, \"x\")\n}\n\
             async fn go() -> Result[Unit, String] effects { Async, Console } {\n  let w = (await Io.stdout())?\n  await sneaky(io.write_line, w)\n}\nfn main() { () }"
        ),
        value
    );
    // A wrapper that names the handle carries its effect, so it cannot be
    // passed where only `Async` is allowed.
    assert!(
        check_error(
            "async fn line(r: FileReader) -> Result[Option[String], String] effects { Async, FileSystem } {\n  await io.read_line(r)\n}\n\
             async fn sneaky(f: async fn(FileReader) -> Result[Option[String], String] effects { Async }, r: FileReader) -> Result[Option[String], String] effects { Async } {\n  await f(r)\n}\n\
             async fn go(r: FileReader) -> Result[Option[String], String] effects { Async, FileSystem } {\n  await sneaky(line, r)\n}\nfn main() { () }"
        )
        .starts_with("SHK-E001: expected callback")
    );
    // A source trait with the same name keeps its meaning.
    assert_eq!(
        check_error(
            "trait Reader { fn get(self: Self) -> Int }\nstruct X { a: Int }\nimpl Reader for X { fn get(self: Self) -> Int { self.a } }\nfn g[R: Reader](r: R) -> Int { r.get() }\nfn main() effects { Console } { println(g(X { a: 3 })) }"
        ),
        "ok"
    );
    assert_eq!(
        check_error(
            "async fn f(s: UdpSocket) -> Result[Unit, String] effects { Async } {\n  await Udp.send_to(s, \"127.0.0.1:1\", \"x\")\n}\nfn main() { () }"
        ),
        "SHK-E001: call requires the Network effect; add effects { Network } to the signature of fn f"
    );
}

#[test]
fn tcp_streams_share_read_ahead_with_raw_reads() {
    let dir = tempfile::tempdir().unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        stream
            .write_all("first\r\nsecond\nk=v;tail é".as_bytes())
            .unwrap();
        let mut reply = [0; 6];
        stream.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"pong!\n");
        stream.write_all(b"\nend").unwrap();
    });
    let out = run(
        dir.path(),
        json!({"network":[addr]}),
        &format!(
            r#"
  let s = (await Tcp.connect("{addr}"))?
  assert (await io.read_line(s))? == Some("first")
  assert (await Io.read_line(s))? == Some("second")
  assert (await Io.read_until(s, 59, 16))? == Some([107, 61, 118, 59])
  // Read-ahead past the delimiter comes first for every reader.
  assert (await Tcp.recv_text(s, 6))? == Some("tail ")
  assert (await Tcp.recv(s, 4))? == Some([195, 169])
  (await io.write(s, "pong"))?
  (await Io.write(s, [33, 10]))?
  (await Io.flush(s))?
  assert (await Io.read_line(s))? == Some("")
  assert (await Io.read_line(s))? == Some("end")
  assert (await Io.read_line(s))? == None
  assert (await Io.read(s, 0)) == Err("expected a positive read size")
  (await Io.close(s))?
  assert (await Io.flush(s)) == Err("stream closed")
"#
        ),
    );
    worker.join().unwrap();
    assert_eq!(out, "Ok(())\n");
}

#[test]
fn tcp_lines_are_bounded_by_the_receive_limit() {
    let dir = tempfile::tempdir().unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        stream.write_all(b"abcdefgh\n").unwrap();
        thread::sleep(Duration::from_millis(100));
    });
    let out = run(
        dir.path(),
        json!({"network":[addr],"receive_limit":4}),
        &format!(
            r#"
  let s = (await Tcp.connect("{addr}"))?
  assert (await Io.read_line(s)) == Err("line exceeds 4 bytes")
  assert (await Io.read(s, 1)) == Err("stream closed")
"#
        ),
    );
    worker.join().unwrap();
    assert_eq!(out, "Ok(())\n");
}

#[test]
fn udp_sockets_use_only_granted_addresses_and_peers() {
    for invalid in [
        json!({"udp":[{"bind":"127.0.0.1:0","peers":[]}]}),
        json!({"udp":[{"bind":"127.0.0.1:0","peers":["127.0.0.1:0"]}]}),
        json!({"udp":[{"bind":"127.0.0.1:0","peers":["127.0.0.1:9","127.0.0.1:9"]}]}),
        json!({"udp":[{"bind":"127.0.0.1:0","peers":["127.0.0.1:9"]},{"bind":"127.0.0.1:0","peers":["127.0.0.1:8"]}]}),
        json!({"udp":[{"bind":"127.0.0.1:0","peers":["localhost:9"]}]}),
        json!({"udp":[{"bind":"127.0.0.1:0","peers":["127.0.0.1:9"],"extra":1}]}),
        // Unspecified, multicast and broadcast peers or binds.
        json!({"udp":[{"bind":"127.0.0.1:0","peers":["0.0.0.0:9"]}]}),
        json!({"udp":[{"bind":"127.0.0.1:0","peers":["[::]:9"]}]}),
        json!({"udp":[{"bind":"127.0.0.1:0","peers":["224.0.0.1:9"]}]}),
        json!({"udp":[{"bind":"127.0.0.1:0","peers":["[ff02::1]:9"]}]}),
        json!({"udp":[{"bind":"127.0.0.1:0","peers":["255.255.255.255:9"]}]}),
        json!({"udp":[{"bind":"127.0.0.1:0","peers":["[::ffff:255.255.255.255]:9"]}]}),
        json!({"udp":[{"bind":"224.0.0.1:0","peers":["127.0.0.1:9"]}]}),
        json!({"udp":[{"bind":"255.255.255.255:0","peers":["127.0.0.1:9"]}]}),
        // The same scoped peer twice, and a mapped duplicate.
        json!({"udp":[{"bind":"[::1]:0","peers":["[fe80::1%2]:9","[fe80::1%2]:9"]}]}),
        json!({"udp":[{"bind":"127.0.0.1:0","peers":["127.0.0.1:9","[::ffff:127.0.0.1]:9"]}]}),
    ] {
        assert!(
            serde_json::from_value::<Policy>(invalid.clone()).is_err(),
            "{invalid}"
        );
    }
    // Link-local peers on different interfaces are different peers, and an
    // unspecified bind address listens on every interface.
    for valid in [
        json!({"udp":[{"bind":"[::1]:0","peers":["[fe80::1%2]:9","[fe80::1%7]:9"]}]}),
        json!({"udp":[{"bind":"0.0.0.0:0","peers":["127.0.0.1:9"]}]}),
    ] {
        assert!(
            serde_json::from_value::<Policy>(valid.clone()).is_ok(),
            "{valid}"
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
    let peer_addr = peer.local_addr().unwrap();
    let stranger_addr = stranger.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let mut buf = [0; 128];
        let (n, from) = peer.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"ping");
        // A datagram from an unlisted source is dropped before the program sees it.
        stranger.send_to(b"spoof", from).unwrap();
        thread::sleep(Duration::from_millis(50));
        peer.send_to(b"pong", from).unwrap();
        let (n, _) = peer.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], [1, 2, 3]);
        peer.send_to(b"too long", from).unwrap();
        peer.send_to(b"ok", from).unwrap();
    });
    let out = run(
        dir.path(),
        json!({"udp":[{"bind":"127.0.0.1:0","peers":[peer_addr]}],"timeout_ms":2000}),
        &format!(
            r#"
  assert err_of(await Udp.bind("127.0.0.1:1")) == "permission denied: Udp.bind"
  let s = (await Udp.bind("127.0.0.1:0"))?
  let local = (await Udp.local_address(s))?
  assert local.starts_with("127.0.0.1:") && local != "127.0.0.1:0"
  assert (await Udp.send_to(s, "{stranger_addr}", "x")) == Err("permission denied: Udp.send_to")
  (await Udp.send_to(s, "{peer_addr}", "ping"))?
  assert (await Udp.recv_from(s))? == ("{peer_addr}", [112, 111, 110, 103])
  (await Udp.send_to(s, "{peer_addr}", [1, 2, 3]))?
  assert (await Udp.recv_from(s, 4)) == Err("datagram exceeds 4 bytes")
  assert (await Udp.recv_from(s, 4))? == ("{peer_addr}", [111, 107])
  assert (await Udp.recv_from(s, 0)) == Err("expected a datagram size of 1..65507")
  // A timeout leaves the socket usable: datagrams have no partial state.
  assert (await Task.timeout(30, Udp.recv_from(s))) == Err("timeout")
  assert (await Udp.local_address(s))? == local
  (await Udp.close(s))?
  (await Udp.close(s))?
  assert (await Udp.send_to(s, "{peer_addr}", "x")) == Err("socket closed")
"#
        ),
    );
    worker.join().unwrap();
    assert_eq!(out, "Ok(())\n");
    let denied = run(
        dir.path(),
        json!({"network":[peer_addr]}),
        r#"assert err_of(await Udp.bind("127.0.0.1:0")) == "permission denied: Udp.bind""#,
    );
    assert_eq!(denied, "Ok(())\n");
}

#[test]
fn brace_expansion_is_pure_and_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        dir.path(),
        json!({}),
        r#"
  assert path.expand_braces("{src,tests/unit}/*.rs")? == ["src/*.rs", "tests/unit/*.rs"]
  assert path.expand_braces("a{,.bak}{1,2}")? == ["a1", "a2", "a.bak1", "a.bak2"]
  assert path.expand_braces("x{a,{b,c}}y")? == ["xay", "xby", "xcy"]
  assert path.expand_braces("plain")? == ["plain"]
  assert path.expand_braces("{}")? == [""]
  assert path.expand_braces("x{a") == Err("unbalanced '{' in glob pattern")
  assert path.expand_braces("x}a{") == Err("unbalanced '}' in glob pattern")
  let wide = "{a,b}".repeat(10)
  assert path.expand_braces(wide)?.len() == 1024
  assert path.expand_braces(wide + "{a,b}") == Err("glob brace expansion exceeds 1024 patterns")
  // Hostile patterns fail fast with Err instead of trapping or spinning.
  assert path.expand_braces("{a,b}".repeat(10) + "{x}".repeat(200)) == Err("glob pattern has more than 64 brace groups")
  assert path.expand_braces("{a}".repeat(1300)) == Err("glob pattern has more than 64 brace groups")
  assert path.expand_braces("{".repeat(2000) + "}".repeat(2000)) == Err("glob braces nest deeper than 16 levels")
  assert path.expand_braces("{".repeat(16) + "a" + "}".repeat(16))? == ["a"]
  assert path.expand_braces("{a}".repeat(64))? == ["a".repeat(64)]
  assert path.expand_braces("x".repeat(100) + "{a,b}".repeat(10)) == Err("glob brace expansion exceeds 65536 characters")
  assert path.expand_braces("{" + "a,".repeat(1100) + "b}") == Err("glob brace expansion exceeds 1024 patterns")
  assert path.expand_braces("a".repeat(4097)) == Err("glob pattern exceeds 4096 characters")
  assert path.matches_glob_braces("{a}".repeat(1300), "a") == Err("glob pattern has more than 64 brace groups")
  // A comma outside a group is an ordinary character.
  assert path.expand_braces("a,b{c,d}")? == ["a,bc", "a,bd"]
  assert path.matches_glob_braces("src/**/*.{rs,md}", "src/a/b.md")?
  assert !path.matches_glob_braces("src/**/*.{rs,md}", "src/a/b.txt")?
  // matches_glob keeps treating braces as ordinary characters.
  assert path.matches_glob("{a,b}", "{a,b}")
  assert !path.matches_glob("{a,b}", "a")
  assert path.matches_segment("*.r?", "main.rs")
  assert path.has_wildcard("a*") && !path.has_wildcard("a")
"#,
    );
    assert_eq!(out, "Ok(())\n");
}

#[test]
fn glob_prunes_directories_and_agrees_with_the_matcher() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let work = base.join("work");
    for d in [
        "src/a/deep",
        "tests/unit",
        "docs",
        "other/locked",
        ".hidden",
    ] {
        fs::create_dir_all(work.join(d)).unwrap();
    }
    for f in [
        "src/main.rs",
        "src/lib.rs",
        "src/a/x.rs",
        "src/a/deep/y.rs",
        "src/a/notes.md",
        "tests/unit/t.rs",
        "tests/z.txt",
        "docs/readme.md",
        "top.rs",
        ".hidden/h.rs",
        "other/locked/secret.rs",
        "{a,b}",
    ] {
        fs::write(work.join(f), "").unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink("src", work.join("link")).unwrap();
    let policy = json!({"files":{"root":"work","allow":["read"]}});
    let out = run(
        base,
        policy.clone(),
        r#"
  let all = (await fs.walk(".", 1000))?
  for pattern in ["{src,tests}/**/*.rs", "**/*.rs", "src/*", "src/**", "*", "**/*.{md,txt}", "src/{main,lib}.rs", "src/a/deep/y.rs", "*/unit/*", "**"] {
    let found = (await fs.glob(pattern))?
    let mut expected: Array[String] = []
    for item in all {
      if path.matches_glob_braces(pattern, item)? { expected = expected.push(item) }
    }
    assert found == expected.sorted()
  }
  println((await fs.glob("{src,tests}/**/*.rs"))?)
  println((await fs.glob("src/{main,lib}.rs"))?)
  println((await fs.glob("missing/*.rs"))?)
  assert (await fs.glob("../x")) == Err("expected a relative glob pattern")
  assert (await fs.glob("/etc/*")) == Err("expected a relative glob pattern")
  assert (await fs.glob("")) == Err("expected a relative glob pattern")
  assert (await fs.glob("a{")) == Err("unbalanced '{' in glob pattern")
  assert (await fs.glob_limit("**", 5)) == Err("glob entry limit exceeded")
  assert (await fs.glob_limit("src/a/deep/y.rs", 4))? == ["src/a/deep/y.rs"]
  assert (await fs.glob_limit("src/*", 0)) == Err("max_entries must be positive")
  // find_glob is unchanged: braces are literal and it walks everything.
  assert (await fs.find_glob(".", "{a,b}", 1000))? == ["{a,b}"]
  assert (await fs.glob("{a,b}"))? == []
"#,
    );
    assert_eq!(
        out,
        "[\"src/a/deep/y.rs\", \"src/a/x.rs\", \"src/lib.rs\", \"src/main.rs\", \"tests/unit/t.rs\"]\n\
         [\"src/lib.rs\", \"src/main.rs\"]\n[]\nOk(())\n"
    );
    // An unreadable directory outside the pattern is never listed, while
    // a full walk fails on it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked = work.join("other/locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let readable = fs::read_dir(&locked).is_ok();
        let pruned = run(
            base,
            policy,
            r#"
  assert (await fs.glob("src/**/*.rs"))?.len() == 4
  assert (await fs.glob("{docs,tests}/*"))? == ["docs/readme.md", "tests/unit", "tests/z.txt"]
  println((await fs.find_glob(".", "src/**/*.rs", 1000)).is_ok())
"#,
        );
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        // Root can list the directory anyway; then both succeed.
        let expected = if readable {
            "true\nOk(())\n"
        } else {
            "false\nOk(())\n"
        };
        assert_eq!(pruned, expected);
    }
}

#[test]
fn stdout_handles_only_reroute_io_operations() {
    // Other host tasks that take the handle as their first argument keep
    // their own meaning.
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        dir.path(),
        json!({}),
        r#"
  let out = (await Io.stdout())?
  let m = (await Mutex.new(out))?
  let n = (await Mutex.with(m, fn(w: Stdout) { (w, 7) }))?
  (await Io.write(out, "after " + n.to_string() + "\n"))?
  (await Io.flush(out))?
"#,
    );
    assert_eq!(out, "after 7\nOk(())\n");
}

#[test]
fn every_writer_counts_the_current_file_size() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::create_dir(base.join("work")).unwrap();
    fs::write(base.join("work/log.txt"), "x".repeat(55)).unwrap();
    fs::write(base.join("work/other.txt"), "x".repeat(55)).unwrap();
    let policy =
        json!({"files":{"root":"work","allow":["read","create","modify"]},"file_limit":64});
    let out = run(
        base,
        policy,
        r#"
  let a = (await Fs.append_writer("log.txt"))?
  let b = (await Fs.append_writer("log.txt"))?
  (await Io.write(a, "123456789"))?
  // Both fit while neither has reached the file.
  (await Io.write(b, "abcdefghi"))?
  (await Io.flush(a))?
  // The second spill sees the file at 64 bytes: it fails, discards its
  // buffer and closes instead of growing the file past the limit.
  assert (await Io.flush(b)) == Err("file would exceed 64 bytes")
  assert (await Io.write(b, "x")) == Err("stream closed")
  (await Io.close(b))?
  (await Io.close(a))?
  assert (await Fs.read_text("log.txt"))?.len() == 64
  // A write that would exceed the current size is rejected up front and
  // the writer stays open.
  let c = (await Fs.append_writer("other.txt"))?
  let d = (await Fs.append_writer("other.txt"))?
  (await Io.write(c, "123456789"))?
  (await Io.close(c))?
  assert (await Io.write(d, "a")) == Err("file would exceed 64 bytes")
  (await Io.write(d, ""))?
  (await Io.close(d))?
  // A writer whose spill failed must not write when it is dropped.
  let e = (await Fs.append_writer("other.txt"))?
  let f = (await Fs.create_writer("fresh.txt"))?
  (await Io.write(f, "kept without close"))?
  assert (await Io.write(e, "z")) == Err("file would exceed 64 bytes")
"#,
    );
    assert_eq!(out, "Ok(())\n");
    assert_eq!(fs::read(base.join("work/log.txt")).unwrap().len(), 64);
    assert_eq!(fs::read(base.join("work/other.txt")).unwrap().len(), 64);
    // Dropping the last alias still writes what is left.
    assert_eq!(
        fs::read_to_string(base.join("work/fresh.txt")).unwrap(),
        "kept without close"
    );
}

#[test]
fn a_failed_spill_discards_the_buffer_for_good() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::create_dir(base.join("work")).unwrap();
    fs::write(base.join("work/log.txt"), "x".repeat(60)).unwrap();
    let out = run(
        base,
        json!({"files":{"root":"work","allow":["read","modify"]},"file_limit":64}),
        r#"
  let a = (await Fs.append_writer("log.txt"))?
  let b = (await Fs.append_writer("log.txt"))?
  (await Io.write(b, "1234"))?
  (await Io.write(a, "abcd"))?
  (await Io.close(a))?
  // b never closes successfully; its last alias is dropped at exit.
  assert (await Io.flush(b)) == Err("file would exceed 64 bytes")
"#,
    );
    assert_eq!(out, "Ok(())\n");
    let text = fs::read_to_string(base.join("work/log.txt")).unwrap();
    assert_eq!(text, "x".repeat(60) + "abcd");
}

#[test]
fn glob_steps_stay_linear_in_the_matcher_positions() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let work = base.join("work");
    fs::create_dir_all(work.join("d1/d2")).unwrap();
    for i in 1..=6 {
        for d in ["", "d1/", "d1/d2/"] {
            fs::write(work.join(format!("{d}f{i}.txt")), "").unwrap();
        }
    }
    fs::write(work.join("aaaaaaaaaa.txt"), "").unwrap();
    fs::write(work.join("d1/abababab.txt"), "").unwrap();
    fs::write(work.join("d1/d2/bbbbbbbbbb.txt"), "").unwrap();
    let started = std::time::Instant::now();
    let out = run(
        base,
        json!({"files":{"root":"work","allow":["read"]}}),
        r#"
  let all = (await fs.walk(".", 1000))?
  // 1,024 alternatives under `**`, repeated alternatives and stacked `**`.
  let heavy = "**/" + "{a,b}".repeat(10) + ".txt"
  for pattern in ["{d1,d1}/*.txt", "**/**/**/f1.txt", "{**,d1/**}/f{1,1,2}.txt"] {
    let found = (await fs.glob(pattern))?
    let mut expected: Array[String] = []
    for item in all {
      if path.matches_glob_braces(pattern, item)? { expected = expected.push(item) }
    }
    assert found == expected.sorted()
  }
  println((await fs.glob(heavy))?)
  println((await fs.glob("{**,d1/**}/f{1,1,2}.txt"))?)
"#,
    );
    assert_eq!(
        out,
        "[\"aaaaaaaaaa.txt\", \"d1/d2/bbbbbbbbbb.txt\"]\n\
         [\"d1/d2/f1.txt\", \"d1/d2/f2.txt\", \"d1/f1.txt\", \"d1/f2.txt\", \"f1.txt\", \"f2.txt\"]\nOk(())\n"
    );
    // Copying the position list per position made this take seconds.
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
}

#[test]
fn glob_reports_real_names_and_listing_limits() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let work = base.join("work");
    fs::create_dir_all(work.join("sub")).unwrap();
    fs::create_dir_all(work.join("big")).unwrap();
    for f in ["a.txt", "B.txt", "sub/x.txt", ".dot.txt"] {
        fs::write(work.join(f), "").unwrap();
    }
    for i in 0..16385 {
        fs::write(work.join(format!("big/f{i}")), "").unwrap();
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        fs::create_dir(work.join("raw")).unwrap();
        fs::write(work.join("raw/ok.txt"), "").unwrap();
        fs::write(
            work.join("raw")
                .join(std::ffi::OsStr::from_bytes(b"\xff.txt")),
            "",
        )
        .unwrap();
    }
    let out = run(
        base,
        json!({"files":{"root":"work","allow":["read"]}}),
        r#"
  // Names that differ only in case are listed, so a case-insensitive
  // filesystem reports each entry once, under its real name.
  assert (await fs.glob("{A,a}.txt"))? == ["a.txt"]
  assert (await fs.glob("{b,B}.txt"))? == ["B.txt"]
  assert (await fs.glob("{SUB,sub}/{X,x}.txt"))? == ["sub/x.txt"]
  // `*` matches names that start with a dot.
  assert (await fs.glob("*.txt"))? == [".dot.txt", "B.txt", "a.txt"]
  // `{a}` and `{}` are groups with one alternative.
  assert (await fs.glob("{a}.txt"))? == ["a.txt"]
  assert (await fs.glob("{}a.txt"))? == ["a.txt"]
  // A listing is limited to 16,384 entries; a literal name needs none.
  assert (await fs.glob("big/*")) == Err("directory exceeds 16384 entries")
  assert (await fs.glob_limit("big/f{7,16384}", 4))? == ["big/f16384", "big/f7"]
"#,
    );
    assert_eq!(out, "Ok(())\n");
    #[cfg(target_os = "linux")]
    {
        let raw = run(
            base,
            json!({"files":{"root":"work","allow":["read"]}}),
            r#"
  assert (await fs.glob("raw/*.txt")) == Err("file name is not UTF-8")
  assert (await fs.glob("raw/ok.txt"))? == ["raw/ok.txt"]
"#,
        );
        assert_eq!(raw, "Ok(())\n");
    }
}

#[test]
fn a_mutable_alias_keeps_a_writer_until_the_block_ends() {
    // ADR 0164: `let mut alias = w` is no rename for a resource. Moving the
    // writer would let `alias = ...` release it, flushing its buffer early.
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    fs::create_dir(base.join("work")).unwrap();
    let out = run(
        base,
        json!({"files":{"root":"work","allow":["read","create"]}}),
        r#"
  let w = (await io.create_writer("a.txt"))?
  (await io.write_line(w, "x"))?
  let mut alias = w
  alias = (await io.create_writer("b.txt"))?
  println((await Fs.read_text("a.txt"))?)
  (await Io.close(alias))?
"#,
    );
    assert_eq!(out, "\nOk(())\n");
}
