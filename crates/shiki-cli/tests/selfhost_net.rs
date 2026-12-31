//! Issue #590. Stage 2 lowers `std.net`, `std.http`, `std.web`, `std.sql`,
//! `std.db` and the protocols of `protocols.rs` to the host provider archive for `--target native --pipeline core`
//! (ADR 0349). Every program must print what the reference interpreter prints
//! under the same policy and leave no task, handle, resource or operation.
#![cfg(not(target_family = "wasm"))]
#[path = "selfhost/stage1.rs"]
mod stage1;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(60);

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/native_net/",
            $name,
            ".shiki"
        ))
    };
}

// After the macro it uses.
#[path = "selfhost/protocols.rs"]
mod protocols;
#[path = "selfhost/streaming.rs"]
mod streaming;

fn compiler() -> &'static Path {
    static STAGE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &STAGE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("stage1.exe");
            stage1::build(&exe);
            (dir, exe)
        })
        .1
}

/// A program, built and run in a directory of its own.
struct Case {
    dir: tempfile::TempDir,
}

impl Case {
    fn new(source: &str, policy: &Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        fs::write(dir.path().join("policy.json"), policy.to_string()).unwrap();
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Built once: a second policy runs the same program.
    fn build(&self, exe: &str, cc: Option<&Path>) {
        if self.path(exe).exists() {
            return;
        }
        let mut cmd = Command::new(compiler());
        cmd.current_dir(&self.dir)
            .args(["build", "main.shiki", "--target", "native"])
            .args(["--pipeline", "core", "-o", exe])
            .env("SHIKI_PIPELINE_TRACE", self.path("trace.json"));
        if let Some(cc) = cc {
            cmd.arg("--cc").arg(cc);
        }
        let o = cmd.output().unwrap();
        assert!(o.status.success(), "{o:?}");
        let route = fs::read_to_string(self.path("trace.json")).unwrap();
        for key in ["\"frontend\":\"stage2\"", "\"actualRoute\":\"core\""] {
            assert!(route.contains(key), "{route}");
        }
    }

    fn native(&self, exe: &str, workers: usize, args: &[&str]) -> Command {
        let mut cmd = Command::new(self.path(exe));
        cmd.current_dir(&self.dir)
            .args(["--policy", "policy.json"])
            .args(args)
            .env("SHIKI_ASYNC_WORKERS", workers.to_string())
            .env("SHIKI_NATIVE_COUNTS", "1")
            .envs(protocols::CREDENTIALS)
            .env("ASAN_OPTIONS", "detect_leaks=1:abort_on_error=0")
            .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1");
        cmd
    }

    fn interpreter(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
        cmd.current_dir(&self.dir)
            .args(["run", "main.shiki", "--policy", "policy.json", "--"])
            .args(args)
            .envs(protocols::CREDENTIALS);
        finish(spawn(cmd))
    }

    /// The interpreter first, then the program.
    fn compare(&self, args: &[&str], reset: impl Fn()) -> String {
        reset();
        let expected = self.interpreter(args);
        self.expect(args, reset, &text(&expected.stdout), expected.status.code());
        text(&expected.stdout)
    }

    /// The program with one and several workers and, where the C compiler has
    /// them, under ASan and UBSan.
    fn expect(&self, args: &[&str], reset: impl Fn(), stdout: &str, status: Option<i32>) {
        self.build("app", None);
        let mut runs = vec![("app", 1), ("app", 4)];
        if let Some(cc) = sanitizer(self.dir.path()) {
            self.build("app-san", Some(&cc));
            runs.push(("app-san", 4));
        }
        for (exe, workers) in runs {
            reset();
            let o = finish(spawn(self.native(exe, workers, args)));
            let label = format!("{exe}, {workers} workers: {o:?}");
            assert_eq!(text(&o.stdout), stdout, "{label}");
            assert_eq!(o.status.code(), status, "{label}");
            balanced(&text(&o.stderr));
        }
    }
}

fn spawn(mut cmd: Command) -> Child {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

// A hang is a failure, not a stuck test run.
fn finish(mut child: Child) -> Output {
    fn drain(mut from: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut out = vec![];
            from.read_to_end(&mut out).unwrap();
            out
        })
    }
    let out = drain(child.stdout.take().unwrap());
    let err = drain(child.stderr.take().unwrap());
    let start = Instant::now();
    let mut stopped = false;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > LIMIT && !stopped {
            child.kill().unwrap();
            stopped = true;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let o = Output {
        status,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    };
    assert!(!stopped, "no end after {LIMIT:?}: {o:?}");
    o
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn count(stderr: &str, key: &str) -> Option<u64> {
    let (_, rest) = stderr.split_once(&format!("{key}="))?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

fn balanced(stderr: &str) {
    let [alloc, free, retain, release] =
        ["alloc_count", "free_count", "retain_count", "release_count"]
            .map(|k| count(stderr, k).unwrap_or_else(|| panic!("{k} in {stderr}")));
    assert_eq!(alloc, free, "{stderr}");
    assert_eq!(release, retain + alloc, "{stderr}");
    for key in ["live_resources", "live_operations"] {
        assert_eq!(count(stderr, key), Some(0), "{key}: {stderr}");
    }
    // A program that only uses a database has no executor.
    for key in ["live_tasks", "live_waiters", "live_handles", "live_timers"] {
        assert_eq!(count(stderr, key).unwrap_or(0), 0, "{key}: {stderr}");
    }
}

fn sanitizer(dir: &Path) -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let wrapper = dir.join("cc-san");
    fs::write(
        &wrapper,
        "#!/bin/sh\nexec cc -fsanitize=address,undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer \"$@\"\n",
    )
    .unwrap();
    #[cfg(unix)]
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

/// A free TCP address. The program binds it a moment later.
fn address() -> String {
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    free.local_addr().unwrap().to_string()
}

fn serve(handle: impl Fn(TcpStream) + Send + Sync + Clone + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let handle = handle.clone();
            std::thread::spawn(move || handle(stream));
        }
    });
    address
}

fn echo() -> String {
    serve(|mut s| {
        let mut buffer = [0; 4096];
        while let Ok(n @ 1..) = s.read(&mut buffer) {
            let _ = s.write_all(&buffer[..n]);
        }
    })
}

fn table(path: &Path, sql: &str) {
    let _ = fs::remove_file(path);
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch(sql)
        .unwrap();
}

const ADD: &str = "INSERT INTO item VALUES (?1,?2)";
const KEEP: &str = "UPDATE item SET id=id WHERE ?1=?2 AND ?3=?4 AND ?5=?6 AND ?7=?8 AND ?9=?10";
const BLOBS: &str = "SELECT (?1=?2)+(?3=?4)+(?5=?6)+(?7=?8)+(?9=?10) AS n";
const ITEMS: &str = "CREATE TABLE item(id INTEGER PRIMARY KEY, name TEXT NOT NULL)";

#[test]
fn databases_match_the_interpreter() {
    let case = Case::new(
        fixture!("database"),
        &json!({
            "sqlite": true,
            "database": {"path": "app.db", "transactions": {
                "add": [ADD, "SELECT count(*) AS n FROM item"],
                "all": ["SELECT id,name FROM item ORDER BY id"],
                "blobs": [KEEP, KEEP, KEEP, KEEP, KEEP, KEEP, KEEP, KEEP, BLOBS],
            }},
            "databases": {"app": {"driver": "sqlite", "path": "app.db", "statements": {
                "add": ADD,
                "one": "SELECT id,name FROM item WHERE id=?1",
            }}},
        }),
    );
    let out = case.compare(&[], || {
        table(&case.path("app.db"), ITEMS);
    });
    assert!(out.starts_with("42\n1 one Some(1.5) Some([0, 255]) x true\n"));
    assert_eq!(out.matches("permission denied").count(), 3, "{out}");
}

const PG_ONE: &str = "SELECT $1::int8 AS id, $2::text AS name, $3::float8 AS score";

/// One session of a PostgreSQL server without a password. It answers the
/// statements of the fixture and reports transactions and lost connections.
fn postgres(mut s: TcpStream, log: &std::sync::mpsc::Sender<String>) -> std::io::Result<()> {
    fn put(out: &mut Vec<u8>, tag: u8, body: &[u8]) {
        out.push(tag);
        out.extend((body.len() as i32 + 4).to_be_bytes());
        out.extend(body);
    }
    fn body(s: &mut TcpStream) -> std::io::Result<Vec<u8>> {
        let mut len = [0; 4];
        s.read_exact(&mut len)?;
        let mut body = vec![0; i32::from_be_bytes(len) as usize - 4];
        s.read_exact(&mut body)?;
        Ok(body)
    }
    body(&mut s)?;
    let mut out = vec![];
    put(&mut out, b'R', &[0; 4]);
    put(&mut out, b'Z', b"I");
    s.write_all(&out)?;
    let (mut sql, mut values) = (String::new(), vec![]);
    let (mut open, mut failed) = (false, false);
    loop {
        let mut tag = [0];
        if s.read_exact(&mut tag).is_err() || tag == *b"X" {
            if open {
                log.send("lost".into()).unwrap();
            }
            return Ok(());
        }
        let body = body(&mut s)?;
        out.clear();
        match tag[0] {
            _ if failed && tag[0] != b'S' => {}
            b'P' => {
                sql = text(body[1..].split(|b| *b == 0).next().unwrap());
                put(&mut out, b'1', &[]);
            }
            b'D' => {
                let one = sql == PG_ONE;
                let types: &[i32] = if one { &[20, 25, 701] } else { &[20] };
                let mut about = (types.len() as i16).to_be_bytes().to_vec();
                about.extend(types.iter().flat_map(|t| t.to_be_bytes()));
                put(&mut out, b't', &about);
                if one {
                    let mut row = 3i16.to_be_bytes().to_vec();
                    for (name, oid) in ["id", "name", "score"].iter().zip(types) {
                        row.extend(name.as_bytes());
                        row.extend([0; 7]);
                        row.extend(oid.to_be_bytes());
                        row.extend([0, 8, 255, 255, 255, 255, 0, 0]);
                    }
                    put(&mut out, b'T', &row);
                } else {
                    put(&mut out, b'n', &[]);
                }
            }
            // Two names, one text format, then the values as a row holds them.
            b'B' => {
                values = body[6..body.len() - 4].to_vec();
                put(&mut out, b'2', &[]);
            }
            b'E' if sql == PG_ONE => {
                put(&mut out, b'D', &values);
                put(&mut out, b'C', b"SELECT 1\0");
            }
            b'E' if sql.starts_with("UPDATE") => {
                put(&mut out, b'E', b"SERROR\0C23505\0Mduplicate key 1\0\0");
                failed = true;
            }
            b'E' => {
                if sql.starts_with("DELETE") {
                    std::thread::sleep(Duration::from_secs(3));
                }
                put(&mut out, b'C', b"INSERT 0 1\0");
            }
            b'Q' => {
                let word = text(&body[..body.len() - 1]);
                open = word == "BEGIN";
                put(&mut out, b'C', &body);
                put(&mut out, b'Z', if open { b"T" } else { b"I" });
                log.send(word).unwrap();
            }
            b'S' => {
                failed = false;
                put(&mut out, b'Z', if open { b"T" } else { b"I" });
            }
            _ => {}
        }
        s.write_all(&out)?;
    }
}

#[test]
fn postgres_matches_the_interpreter() {
    let (log, seen) = std::sync::mpsc::channel();
    let at = serve(move |s| {
        let _ = postgres(s, &log);
    });
    let case = Case::new(
        fixture!("postgres"),
        &json!({"timeout_ms": 1000, "databases": {"pg": {
            "driver": "postgres", "address": at, "user": "app", "database": "app",
            "auth": ["trust"], "statements": {
                "one": PG_ONE,
                "add": "INSERT INTO item VALUES ($1)",
                "twice": "UPDATE item SET id = $1",
                "slow": "DELETE FROM item WHERE id = $1",
            },
        }}}),
    );
    // Before each run: what the one before it did to its transactions.
    let ends = std::cell::RefCell::new(vec![]);
    let note = || {
        std::thread::sleep(Duration::from_millis(100));
        ends.borrow_mut().push(seen.try_iter().collect::<Vec<_>>());
    };
    let out = case.compare(&[], note);
    assert!(
        out.starts_with("7 東京 Some(1.5)\n-8 true None\n1\nErr("),
        "{out}"
    );
    note();
    for run in &ends.borrow()[1..] {
        let [first, second, last] = [&run[..2], &run[2..4], &run[4..]];
        assert_eq!(
            (first, second),
            (
                &["BEGIN".into(), "COMMIT".into()][..],
                &["BEGIN".into(), "ROLLBACK".into()][..]
            )
        );
        assert!(
            last[0] == "BEGIN" && last.len() == 2 && last[1] != "COMMIT",
            "{last:?}"
        );
    }
}

/// A certificate for `localhost` on `at`, and clients that expect `names`.
fn certificate(case: &Case, policy: &mut Value, at: &str, names: &[&str]) {
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    fs::write(case.path("cert.der"), cert.der()).unwrap();
    fs::write(case.path("key.der"), signing_key.serialize_der()).unwrap();
    policy["tls"] = names
        .iter()
        .map(|name| json!({"address": at, "name": name, "ca_der": cert.der().as_ref()}))
        .collect();
    policy["tls_listen"] = json!([{"address": at, "certificate": "cert.der", "key": "key.der"}]);
}

#[test]
fn http_and_https_match_the_interpreter() {
    let at = address();
    let mut policy = json!({"clock": true, "network": [at], "listen": [at]});
    let case = Case::new(fixture!("http"), &policy);
    let plain = case.compare(&[&at, "http"], || {});
    assert!(plain.contains("201 Some(\"2\") POST /a 3\n"), "{plain}");

    certificate(&case, &mut policy, &at, &["localhost"]);
    fs::write(case.path("policy.json"), policy.to_string()).unwrap();
    for scheme in ["https", "http2"] {
        assert_eq!(case.compare(&[&at, scheme], || {}), plain);
    }
}

#[test]
fn secure_sockets_and_streams_match_the_interpreter() {
    let (at, plain, echo) = (address(), address(), echo());
    let mut policy = json!({"clock": true, "network": [at, plain, echo], "listen": [at, plain]});
    let case = Case::new(fixture!("secure"), &policy);
    certificate(&case, &mut policy, &at, &["localhost", "elsewhere"]);
    fs::write(case.path("policy.json"), policy.to_string()).unwrap();
    let out = case.compare(&[&at, &plain, &echo], || {});
    assert!(
        out.contains(r#"["200 /put", "HTTP/1.1 200 OK true", "HTTP/2", "true"]"#),
        "{out}"
    );
    assert!(out.contains(r#"(Ok(7), Ok("Some(\"東京!\")"))"#), "{out}");
}

/// ADR 0383: bodies larger than any buffer limit, events that arrive before
/// the response ends, and every way a stream can fail.
#[test]
fn http_streams_match_the_interpreter() {
    let (plain, secure) = (address(), address());
    let both = json!([plain, secure]);
    let mut policy = json!({
        "clock": true, "read_root": ".", "file_limit": 4 << 20, "network": both, "listen": both,
    });
    let case = Case::new(fixture!("streaming"), &policy);
    certificate(&case, &mut policy, &secure, &["localhost"]);
    fs::write(case.path("policy.json"), policy.to_string()).unwrap();
    let data: Vec<u8> = (0..3 << 20).map(|i| (i % 251) as u8).collect();
    fs::write(case.path("data.bin"), data).unwrap();
    let out = case.compare(&[&plain, &secure, "data.bin"], || {});
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 13, "{out}");
    for (at, version) in [(0, "HTTP/1.1"), (6, "HTTP/2")] {
        let head = format!(r#"Ok(["{version}", "3145728", "text/plain", "200 received 3145728""#);
        assert!(lines[at].starts_with(&head), "{out}");
        assert!(lines[at + 1].ends_with(r#""end after 2"])"#), "{out}");
        assert_eq!(lines[at + 5], "Ok(())", "{out}");
    }
    // Both versions fail alike. Only HTTP/2 survives an unread body.
    assert_eq!(lines[1..3], lines[7..9], "{out}");
    assert!(
        lines[2].contains("200 7 0 then HTTP stream interrupted"),
        "{out}"
    );
    assert!(lines[3].contains(r#""connection closed""#), "{out}");
    assert!(lines[9].contains(r#""200""#), "{out}");
    assert_eq!(lines[12], r#"Ok(["false", "200 ab", "true"])"#);
}

/// Who completes a response, which deadline runs when, and what an event
/// source has delivered, alike over HTTP/1.1 and HTTP/2.
#[test]
fn http_stream_rules_match_the_interpreter() {
    let (plain, secure) = (address(), address());
    let both = json!([plain, secure]);
    let mut policy = json!({
        "clock": true, "network": both, "listen": both,
        "timeout_ms": 1500, "idle_timeout_ms": 10000,
    });
    let case = Case::new(fixture!("streaming_rules"), &policy);
    certificate(&case, &mut policy, &secure, &["localhost"]);
    fs::write(case.path("policy.json"), policy.to_string()).unwrap();
    let out = case.compare(&[&plain, &secure], || {});
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 7, "{out}");
    // Four tasks that wait at once all find an idle server, not an error.
    assert_eq!(
        lines[0],
        r#"Ok(["none", "none", "none", "none", "one", "one", "/a", "/b"])"#
    );
    assert_eq!(lines[1..4], lines[4..7], "{out}");
    assert_eq!(
        lines[1],
        r#"Ok(["7 then HTTP stream interrupted", "/abandoned true"])"#
    );
    let forgotten = "7 then HTTP stream interrupted, HTTP response was not completed";
    for path in ["/forgotten", "/kept"] {
        assert!(lines[2].contains(&format!("{path}: {forgotten}")), "{out}");
    }
    for ended in [
        "/aborted: 7 then HTTP stream interrupted, served",
        "/closed: 7 and the end, served",
    ] {
        assert!(lines[2].contains(ended), "{out}");
    }
    for part in [
        r#"Ok(["HTTP GET cannot stream a request body", "HTTP HEAD cannot stream a request body""#,
        r#""200 POST body", "200 PUT body", "200 PATCH body", "200 DELETE body", "200 OPTIONS body""#,
        r#""before ", "a after 1", "b after 2", "c after 2", "d after ""#,
        // A slow upload is answered. A handler that does nothing is not.
        r#""200 4", "200 4", "504 "])"#,
    ] {
        assert!(lines[3].contains(part), "{out}");
    }
}

/// ADR 0472. A policy grants HTTPS by hostname, without the address, and only
/// the granted name and port. `localhost` is internal, so `network` grants its
/// address; the `tls` entries stand for the private CA of the test.
#[test]
fn https_hosts_match_the_interpreter() {
    let (at, closed, wrong) = (address(), address(), address());
    let port = |at: &str| at.rsplit_once(':').unwrap().1.to_owned();
    let host = |at: &str| format!("localhost:{}", port(at));
    let mut policy = json!({
        "clock": true, "https_hosts": [host(&at), host(&wrong)],
        "network": [at, wrong], "listen": [at, wrong], "timeout_ms": 4000,
    });
    let case = Case::new(fixture!("https_hosts"), &policy);
    certificate(&case, &mut policy, &at, &["localhost"]);
    // The program trusts the issuer of this one too, but its name is another.
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["other.test".into()]).unwrap();
    fs::write(case.path("other.der"), cert.der()).unwrap();
    fs::write(case.path("other-key.der"), signing_key.serialize_der()).unwrap();
    for (field, entry) in [
        (
            "tls",
            json!({"address": wrong, "name": "localhost", "ca_der": cert.der().as_ref()}),
        ),
        (
            "tls_listen",
            json!({"address": wrong, "certificate": "other.der", "key": "other-key.der"}),
        ),
    ] {
        policy[field].as_array_mut().unwrap().push(entry);
    }
    let save = |policy: &Value| {
        fs::write(case.path("policy.json"), policy.to_string()).unwrap();
    };
    save(&policy);
    let args = [&*at, &host(&at), &host(&closed), &host(&wrong), &wrong];
    let out = case.compare(&args, || {});
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 23, "{out}");
    assert_eq!(
        lines[..14],
        [
            "Ok(\"GET /get 0\")",
            "200 POST /post 2",
            "200 GET /x 0",
            "HTTP/2",
            "200 GET /1 0",
            "200 GET /2 0",
            "PUT /up 8",
            "GET /down 0",
            "200 GET /plain 0",
            "200 GET /end 0",
            // No grant for the next hop, by name or by address.
            "permission denied: Dns.resolve",
            "refusing HTTPS to HTTP downgrade redirect",
            "Ok(())",
            // Another port of the same name.
            "permission denied: Http.request",
        ],
        "{out}"
    );
    assert_eq!(lines[14], "permission denied: Http.request", "{out}");
    for malformed in [15, 16, 18, 19] {
        assert_eq!(
            lines[malformed], "expected an HTTPS hostname[:port]",
            "{out}"
        );
    }
    // Another spelling of the scheme, and a socket, are numeric addresses.
    assert_eq!(lines[17], "invalid socket address syntax", "{out}");
    assert_eq!(
        lines[21], "Some(\"invalid socket address syntax\")",
        "{out}"
    );
    assert!(
        lines[20].contains("not valid for name \"localhost\""),
        "{out}"
    );

    // Without `network` the name leads only to internal addresses, and
    // without the private CA nobody vouches for the server.
    for (field, message) in [
        (
            "network",
            "'localhost' has no public address; grant an internal one with network",
        ),
        ("tls", "certificate"),
    ] {
        let mut policy = policy.clone();
        policy[field] = json!([]);
        save(&policy);
        let out = case.compare(&args, || {});
        assert!(
            out.starts_with("Err(\"") && out.contains(message),
            "{field}: {out}"
        );
    }
}

/// #1128. An upload with a declared length has no chunks, and a body that does
/// not match its length never reaches the server as a complete one.
#[test]
fn declared_upload_lengths_match_the_interpreter() {
    let (plain, secure) = (address(), address());
    let both = json!([plain, secure]);
    let mut policy = json!({"network": both, "listen": both, "stream_limit": 100});
    let case = Case::new(fixture!("upload_length"), &policy);
    certificate(&case, &mut policy, &secure, &["localhost"]);
    fs::write(case.path("policy.json"), policy.to_string()).unwrap();
    let out = case.compare(&[&plain, &secure], || {});
    let expected = |unsized_body: &str| {
        format!(
            "200 | {unsized_body} abcd\n\
             200 | 4 - abcd\n\
             200 | 4 - abcd\n\
             200 | 0 - \n\
             HTTP stream exceeds 4 bytes | 4 - HTTP stream interrupted\n\
             HTTP upload ended after 3 of 4 bytes | 4 - HTTP stream interrupted\n\
             HTTP upload ended after 3 of 4 bytes | 4 - HTTP stream interrupted\n\
             200 | 13 - from a reader\n\
             Some(\"HTTP upload ended after 0 of 1 bytes\")\n\
             expected an HTTP upload length of 0 or more\n\
             HTTP stream exceeds 100 bytes\n\
             HTTP stream exceeds 100 bytes\n\
             HTTP stream exceeds 3 bytes\n\
             expected an HTTP stream limit of 0..100\n\
             expected an HTTP stream limit of 0..100\n\
             reserved HTTP header\n\
             Some(\"StreamOptions.length applies to uploads only\")\n\
             Some(\"StreamOptions.length applies to uploads only\")\n\
             Ok(())\n"
        )
    };
    assert_eq!(out, expected("- chunked") + &expected("- -"));
}

#[test]
fn server_sent_events_match_the_interpreter() {
    let case = Case::new(fixture!("server_events"), &json!({}));
    let out = text(&case.interpreter(&[]).stdout);
    case.build("app", None);
    let o = finish(spawn(case.native("app", 1, &[])));
    assert_eq!(text(&o.stdout), out, "{o:?}");
    assert!(o.status.success(), "{o:?}");
    // The program holds no host, so it counts only its allocations.
    let counts = text(&o.stderr);
    let freed = count(&counts, "free_count");
    assert!(freed.is_some(), "{counts}");
    assert_eq!(count(&counts, "alloc_count"), freed, "{counts}");
    let mut lines = out.lines();
    assert_eq!(
        lines.next(),
        Some(
            r#"Ok(["tick|東京~second|1|None", "message|~ two|1|Some(250)", "message|🦀|2|None", "last 2 Some(250)"])"#
        ),
        "{out}"
    );
    assert_eq!(lines.next(), Some("true"), "{out}");
    // Every received byte counts, the line endings and comments too.
    assert_eq!(out.matches("event exceeds 13 bytes").count(), 2, "{out}");
    assert_eq!(out.matches("event exceeds 14 bytes").count(), 1, "{out}");
    let cuts = "(9, false, true)\n(10, false, true)\n(11, true, true)\n(12, true, true)\n";
    assert!(out.contains(cuts), "{out}");
    assert_eq!(
        out.matches("invalid UTF-8 in event stream").count(),
        2,
        "{out}"
    );
    let retries: Vec<&str> = lines.filter(|l| l.starts_with(r#"Ok(["last  "#)).collect();
    assert_eq!(
        retries[1..],
        [
            r#"Ok(["last  Some(1)"])"#,
            r#"Ok(["last  Some(7)"])"#,
            r#"Ok(["last  Some(9223372036854775807)"])"#,
            r#"Ok(["last  None"])"#,
            r#"Ok(["last  None"])"#,
            r#"Ok(["last  None"])"#,
            r#"Ok(["last  None"])"#,
        ],
        "{out}"
    );
}

#[test]
fn sockets_match_the_interpreter() {
    let echo = echo();
    let [one, two] = [(); 2].map(|()| {
        let free = UdpSocket::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().to_string()
    });
    let chat = address();
    let case = Case::new(
        fixture!("sockets"),
        &json!({
            "clock": true, "network": [echo, chat], "listen": [chat], "dns": ["localhost"],
            "udp": [{"bind": one, "peers": [two]}, {"bind": two, "peers": [one]}],
        }),
    );
    let out = case.compare(&[&echo, &chat, &one, &two], || {});
    assert!(out.contains("(Ok(\"text:12;binary:3;\"), Ok("), "{out}");
}

#[test]
fn standard_modules_match_the_interpreter() {
    let (echo, at) = (echo(), address());
    let case = Case::new(
        fixture!("modules"),
        &json!({
            "clock": true, "sqlite": true, "network": [echo, at], "listen": [at],
            "databases": {"app": {"driver": "sqlite", "path": "app.db", "statements": {
                "add": ADD,
                "one": "SELECT id,name FROM item WHERE id=?1",
            }}},
        }),
    );
    let out = case.compare(&[&echo, &at], || table(&case.path("app.db"), ITEMS));
    assert!(
        out.ends_with("Ok([2000, 2001, 2002, 2003, 2004])\n"),
        "{out}"
    );
}

#[test]
fn nothing_is_reached_without_a_grant() {
    // The peer reports every connection.
    let (seen, connections) = std::sync::mpsc::channel();
    let at = serve(move |_| seen.send(()).unwrap());
    let case = Case::new(fixture!("denied"), &json!({"clock": true}));
    let out = case.compare(&[&at], || {});
    assert_eq!(out.matches("permission denied").count(), 21, "{out}");
    assert!(connections.try_recv().is_err());
    // A grant for one operation is none for another.
    fs::write(
        case.path("policy.json"),
        json!({"listen": [at]}).to_string(),
    )
    .unwrap();
    let o = finish(spawn(case.native("app", 2, &[&at])));
    assert!(text(&o.stdout).contains("permission denied: Http.get"));
    assert!(connections.try_recv().is_err());
}

#[test]
fn an_invalid_policy_stops_the_program() {
    let case = Case::new(fixture!("denied"), &json!({}));
    case.build("app", None);
    for policy in [
        json!({"network": ["localhost:80"]}),
        json!({"network": "127.0.0.1:80"}),
        json!({"unknown": 1}),
        json!({"databases": {"app": {"driver": "other", "path": "x", "statements": {}}}}),
        json!({"tls_listen": [{"address": "127.0.0.1:1", "certificate": "no.der", "key": "no.der"}]}),
        json!({"body_limit": 0}),
        json!({"tcp_listen": ["127.0.0.1:1"]}),
        json!({"tcp_listen": [{"address": "127.0.0.1:1", "allow": []}]}),
        json!({"tcp_listen": [{"address": "127.0.0.1:1", "allow": ["10.0.0.1/8"]}]}),
        json!({"tcp_listen": [{"address": "127.0.0.1:1", "max_connections": 0}]}),
        json!({"tcp_listen": [{"address": "127.0.0.1:1"}, {"address": "127.0.0.1:1"}]}),
        json!({"stream_limit": 0}),
        json!({"stream_limit": (1 << 30) + 1}),
        json!({"idle_timeout_ms": 600_001}),
        json!({"http_max_connections": 0}),
        json!({"http_max_connections": 1025}),
        json!({"http_max_h2_streams": 0}),
        json!({"http_max_h2_streams": 257}),
        json!({"http_max_handlers": 0}),
        json!({"http_max_handlers": 257}),
        json!({"http_response_timeout_ms": 0}),
        json!({"http_response_timeout_ms": 600_001}),
    ] {
        fs::write(case.path("policy.json"), policy.to_string()).unwrap();
        let o = finish(spawn(case.native("app", 2, &["127.0.0.1:1"])));
        assert_eq!(o.status.code(), Some(2), "{policy}: {o:?}");
        assert!(o.stdout.is_empty(), "{policy}: {o:?}");
        assert!(text(&o.stderr).contains("error"), "{policy}: {o:?}");
    }
}

#[test]
fn faulty_peers_end_as_errors() {
    let silent = serve(|mut s| {
        let mut rest = vec![];
        let _ = s.read_to_end(&mut rest);
        std::thread::sleep(Duration::from_secs(2));
    });
    let broken = serve(|mut s| {
        let _ = s.read(&mut [0; 1024]);
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc");
    });
    let refused = address();
    let case = Case::new(
        fixture!("faults"),
        &json!({"clock": true, "timeout_ms": 200, "network": [silent, refused, broken]}),
    );
    let out = case.compare(&[&silent, &refused, &broken], || {});
    assert!(out.contains("Err(\"timeout or cancellation\")"), "{out}");
}

/// A cancelled wait ends before the cleanups of its task start operations of
/// their own. `net_tasks.c` in `shiki-rt` fixes the exact order of events.
#[test]
fn cleanups_of_a_cancelled_wait_run_their_own_operations() {
    let silent = serve(|mut s| {
        let _ = s.read_to_end(&mut vec![]);
    });
    // Keep data arriving during the 2–4 ms timeouts without letting 16
    // busy writers starve the client on small Windows runners.
    let chatty = serve(|mut s| {
        while s.write_all(b"tick").is_ok() {
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let at = address();
    let [quiet, ready, sender] = [(); 3].map(|()| {
        let free = UdpSocket::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().to_string()
    });
    let case = Case::new(
        fixture!("cleanups"),
        &json!({
            "clock": true, "sqlite": true, "network": [silent, chatty], "listen": [at],
            "udp": [
                {"bind": quiet, "peers": [sender]},
                {"bind": ready, "peers": [sender]},
                {"bind": sender, "peers": [ready]},
            ],
        }),
    );
    let out = case.compare(&[&silent, &chatty, &at, &quiet, &ready, &sender], || {});
    for line in [
        "close Ok(())\nrecv Err(\"stream closed\")\nErr(\"timeout\")\n",
        "server Ok(())\nErr(\"timeout\")\nserver Ok(())\n",
        "datagram Ok([104, 101, 108, 108, 111])\nquery Ok(42)\nclosed Ok(())\n",
        "failures 0\n",
    ] {
        assert!(out.contains(line), "{out}");
    }
}

// TCP servers (#686, ADR 0377) -----------------------------------------------

/// A Shiki server and a Shiki client exchange length-prefixed messages both
/// ways, one of them in fragments.
#[test]
fn tcp_servers_match_the_interpreter() {
    let [one, two] = [(); 2].map(|()| address());
    let case = Case::new(
        fixture!("server"),
        &json!({
            "clock": true, "network": [one, two],
            "tcp_listen": [{"address": one}, {"address": two}],
        }),
    );
    let out = case.compare(&[&one, &two], || {});
    assert!(out.starts_with("(Ok(5), Ok(5))\ntrue\n"), "{out}");
    assert!(
        out.contains("Err(\"unexpected end of stream: 3 of 4 bytes\")"),
        "{out}"
    );
    assert!(out.ends_with("Ok(\"done\")\n"), "{out}");
}

/// What a listener refuses, what ends its waits, and that nothing stays open.
#[test]
fn tcp_listeners_refuse_and_release_like_the_interpreter() {
    let [denied, http, one, single, foreign] = [(); 5].map(|()| address());
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let held = held.local_addr().map(|a| (held, a.to_string())).unwrap();
    let every = address().replace("127.0.0.1", "0.0.0.0");
    let case = Case::new(
        fixture!("refusals"),
        &json!({
            "clock": true, "timeout_ms": 300, "listen": [http],
            "network": [http, one, single, foreign],
            "tcp_listen": [
                {"address": denied},
                {"address": every},
                {"address": held.1},
                {"address": one},
                {"address": single, "max_connections": 1},
                {"address": foreign, "allow": ["192.0.2.0/24"]},
                {"address": "127.0.0.1:0"},
            ],
        }),
    );
    let args = [&denied, &http, &every, &held.1, &one, &single, &foreign];
    let out = case.compare(&args.map(String::as_str), || {});
    let refused = "Some(\"permission denied: Tcp.listen\")\n".repeat(3);
    assert!(out.contains(&refused), "{out}");
    for line in [
        // WSAEADDRINUSE is localized by Windows.
        if cfg!(windows) {
            "os error 10048"
        } else {
            "Address already in use"
        },
        "Some(\"permission denied: Tcp.connect\")\ntrue\n",
        "Some(\"timeout\")\n1 Some(\"the timer won\")\nSome(\"timeout or cancellation\")\n",
        "Err(\"unexpected end of stream: 3 of 8 bytes\")\nErr(\"stream closed\")\n",
        "Some(\"listener closed\") Some(\"listener closed\") Ok(())\n",
        "Some(\"TCP connection limit exceeded\")\ntrue\nSome(\"timeout\")\ntrue\n",
        "14 TCP listener limit exceeded\ntrue\n",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(out.ends_with("wrong 0\n"), "{out}");
}

/// Exact reads beside other tasks, the place of a stream that closes while it
/// is read, and a listener in a program with `Watch` and `Mutex`.
#[test]
fn tcp_exact_reads_match_the_interpreter_beside_other_tasks() {
    let at = address();
    let case = Case::new(
        fixture!("exact"),
        &json!({
            "clock": true, "network": [at], "receive_limit": 4,
            "tcp_listen": [{"address": at, "max_connections": 1}],
        }),
    );
    let out = case.compare(&[&at], || {});
    let full = "full Some(\"TCP connection limit exceeded\")\n";
    assert_eq!(
        out,
        [
            full,
            "Err(\"unexpected end of stream: 0 of 8 bytes\") None\n",
            full,
            "Ok([1, 2])\n",
            "Ok([1, 2, 3, 4, 5, 6, 7, 8]) Ok([])\n",
            "true\nOk([1, 2, 3, 4])\nErr(\"expected a read size of 1..4\")\n",
            "Ok([]) Ok([])\n",
            "Err(\"stream closed\") Err(\"expected a byte count of 0..16777216\")\n",
            "Ok(2)\nOk(0)\nOk(())\nSome(\"listener closed\")\nOk(Ok(Ok(())))\n",
        ]
        .concat()
    );
}

/// The peer never drains its receive buffer. Closing the local stream must
/// wake both outstanding operations, even on different Winsock aliases.
#[cfg(windows)]
#[test]
fn tcp_close_wakes_a_blocked_writer_and_reader() {
    let peer = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = peer.local_addr().unwrap().to_string();
    let case = Case::new(
        r#"async fn fill(s: TcpStream) -> Result[Unit, String] effects { Async, Network } {
  let block = Array.filled(32768, 42)
  loop { (await Tcp.write(s, block))? }
}
async fn close_later(s: TcpStream) -> Result[Unit, String] effects { Async, Clock, Network } {
  await Task.sleep(500)?
  await Tcp.close(s)
}
async fn main() -> Result[Unit, String] effects { Async, Clock, Console, Network } {
  let args = await Cli.args()?
  let s = await Tcp.connect(args[0])?
  let (sent, read, closed) = await Task.zip(fill(s), Tcp.read_exact(s, 1), close_later(s))
  println(format("{} {} {}", sent, read, closed))
  Ok(())
}"#,
        &json!({"clock": true, "timeout_ms": 6000, "network": [addr]}),
    );
    case.build("app", None);
    for workers in [0, 1, 4] {
        let start = Instant::now();
        let out = if workers == 0 {
            case.interpreter(&[&addr])
        } else {
            finish(spawn(case.native("app", workers, &[&addr])))
        };
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "{workers}: {out:?}"
        );
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            text(&out.stdout),
            "Err(\"stream closed\") Err(\"unexpected end of stream: 0 of 1 bytes\") Ok(())\n"
        );
        if workers != 0 {
            balanced(&text(&out.stderr));
        }
    }
}

/// `Tcp.close` takes a stream or a listener, whatever else a program uses.
#[test]
fn tcp_close_of_another_type_is_rejected() {
    let close = |setup: &str, value: &str| {
        format!(
            "async fn main() -> Result[Unit, String] effects {{ Async, Network }} {{\n  {setup}let l = await Tcp.listen(\"127.0.0.1:0\")?\n  (await Tcp.close(l))?\n  await Tcp.close({value})\n}}\n"
        )
    };
    for setup in ["", "let w = await Watch.new(1)?\n  "] {
        for (value, accepted) in [("1", false), ("l", true)] {
            let case = Case::new(&close(setup, value), &json!({}));
            for exe in [compiler(), Path::new(env!("CARGO_BIN_EXE_shiki"))] {
                let mut cmd = Command::new(exe);
                cmd.current_dir(&case.dir).args(["check", "main.shiki"]);
                let o = finish(spawn(cmd));
                let out = text(&o.stdout) + &text(&o.stderr);
                assert_eq!(o.status.success(), accepted, "{setup}{value}: {out}");
                assert_eq!(out.contains("SHK-T001"), !accepted, "{setup}{value}: {out}");
            }
        }
    }
}

/// The program binds port 0 and prints its port, as a server that another
/// process starts does. The client of the test sends one byte at a time.
#[test]
fn a_tcp_server_reports_the_port_that_the_system_chose() {
    let v6 = TcpListener::bind("[::1]:0").is_ok();
    let hosts: &[&str] = if v6 {
        &["127.0.0.1", "[::1]"]
    } else {
        &["127.0.0.1"]
    };
    let grants: Vec<_> = hosts
        .iter()
        .map(|host| json!({"address": format!("{host}:0")}))
        .collect();
    let case = Case::new(
        fixture!("chosen_port"),
        &json!({"clock": true, "tcp_listen": grants}),
    );
    case.build("app", None);
    for host in hosts {
        let listen = format!("{host}:0");
        let mut interpreter = Command::new(env!("CARGO_BIN_EXE_shiki"));
        interpreter.current_dir(&case.dir).args([
            "run",
            "main.shiki",
            "--policy",
            "policy.json",
            "--",
            &listen,
        ]);
        for mut cmd in [interpreter, case.native("app", 1, &[&listen])] {
            let native = cmd.get_program() == case.path("app");
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = cmd.spawn().unwrap();
            let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
            let mut port = String::new();
            std::io::BufRead::read_line(&mut out, &mut port).unwrap();
            let port: u16 = port.trim().parse().unwrap();
            assert_ne!(port, 0);
            let mut peer = TcpStream::connect(format!("{host}:{port}")).unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(20)))
                .unwrap();
            peer.set_nodelay(true).unwrap();
            for byte in [0, 0, 0, 3, 7, 8, 9] {
                peer.write_all(&[byte]).unwrap();
            }
            let mut reply = vec![];
            peer.read_to_end(&mut reply).unwrap();
            assert_eq!(reply, [0, 0, 0, 3, 9, 8, 7]);
            let mut rest = String::new();
            out.read_to_string(&mut rest).unwrap();
            assert_eq!(rest, "closed Ok(())\n");
            child.stdout = Some(out.into_inner());
            let o = finish(child);
            assert_eq!(o.status.code(), Some(0), "{o:?}");
            if native {
                balanced(&text(&o.stderr));
            }
        }
    }
}

// TechEmpower -------------------------------------------------------------

const FORTUNES: &[&str] = &[
    "fortune: No such file or directory",
    "A computer scientist is someone who fixes things that aren't broken.",
    "After enough decimal places, nobody gives a damn.",
    "A bad random number generator: 1, 1, 1, 1, 1, 4.33e+67, 1, 1, 1",
    "A computer program does what you tell it to do, not what you want it to do.",
    "Emacs is a nice operating system, but I prefer UNIX. — Tom Christaensen",
    "Any program that runs right is obsolete.",
    "A list is only as strong as its weakest link. — Donald Knuth",
    "Feature: A bug with seniority. &amp; {}",
    "Computers make very fast, very accurate mistakes.",
    "<script>alert(\"This should not be displayed in a browser alert box.\");</script>",
    "フレームワークのベンチマーク",
];

fn fortunes_page() -> String {
    let escape = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&#39;")
    };
    let mut rows = vec![(0, "Additional fortune added at request time.")];
    rows.extend(FORTUNES.iter().enumerate().map(|(i, m)| (i + 1, *m)));
    rows.sort_by_key(|row| row.1);
    let rows: String = rows
        .iter()
        .map(|(id, m)| format!("<tr><td>{id}</td><td>{}</td></tr>", escape(m)))
        .collect();
    format!(
        "<!DOCTYPE html><html><head><title>Fortunes</title></head><body><table><tr><th>id</th><th>message</th></tr>{rows}</table></body></html>"
    )
}

/// One HTTP/1.1 connection that is kept open.
struct Client(TcpStream);
impl Client {
    fn open(address: &str) -> Self {
        let start = Instant::now();
        let address = address.parse().unwrap();
        loop {
            // Winsock can retry a refused connection longer than the server's
            // entire accept deadline. Bound each attempt as well as the loop.
            match TcpStream::connect_timeout(&address, Duration::from_millis(100)) {
                Ok(s) => {
                    s.set_read_timeout(Some(LIMIT)).unwrap();
                    return Self(s);
                }
                Err(e) => assert!(start.elapsed() < LIMIT, "{e}"),
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn get(&mut self, path: &str) -> (u16, String, String) {
        write!(self.0, "GET {path} HTTP/1.1\r\nHost: test\r\n\r\n").unwrap();
        self.reply()
    }

    fn reply(&mut self) -> (u16, String, String) {
        let mut head = vec![];
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            self.0.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap().to_lowercase();
        let field = |name: &str| {
            head.lines()
                .find_map(|l| l.strip_prefix(&format!("{name}: ")))
                .unwrap_or_default()
                .to_owned()
        };
        let mut body = vec![0; field("content-length").parse().unwrap_or(0)];
        self.0.read_exact(&mut body).unwrap();
        assert_eq!(field("server"), "shiki", "{head}");
        let status = head[9..12].parse().unwrap();
        (
            status,
            field("content-type"),
            String::from_utf8(body).unwrap(),
        )
    }
}

#[test]
fn techempower_is_one_native_server() {
    let at = address();
    let case = Case::new(
        fixture!("techempower"),
        &json!({
            "listen": [at], "clock": true, "timeout_ms": 3000,
            "database": {"path": "techempower.sqlite3", "transactions": {
                "single_query": ["SELECT id, randomnumber FROM world WHERE id = ?1"],
                "fortunes": ["SELECT id, message FROM fortune"],
            }},
        }),
    );
    let seed = || {
        let mut sql = String::from(
            "CREATE TABLE world (id INTEGER PRIMARY KEY, randomnumber INTEGER NOT NULL);
             CREATE TABLE fortune (id INTEGER PRIMARY KEY, message TEXT NOT NULL);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<10000)
             INSERT INTO world SELECT i, i*7%10000+1 FROM n;",
        );
        for (i, m) in FORTUNES.iter().enumerate() {
            sql += &format!(
                "INSERT INTO fortune VALUES ({}, '{}');",
                i + 1,
                m.replace('\'', "''")
            );
        }
        table(&case.path("techempower.sqlite3"), &sql);
    };
    case.build("app", None);
    // Both request-only paths are reachable. Neither should link the peer
    // lookup, which remains available to public web.accept (server_ext).
    if let Some(table) = symbols(&case.path("app")) {
        assert!(table.contains("shiki_host_v2_http_accept"));
        assert!(!table.contains("shiki_host_v2_http_remote_addr"));
    }
    let mut binaries = vec!["app"];
    if let Some(cc) = sanitizer(case.dir.path()) {
        case.build("app-san", Some(&cc));
        binaries.push("app-san");
    }
    for exe in binaries {
        seed();
        // A finite budget shared by two lanes, on one kept connection.
        let concurrent = spawn(case.native(exe, 4, &["4", &at, "2"]));
        let mut kept = Client::open(&at);
        assert_eq!(kept.get("/missing").0, 404);
        assert_eq!(
            kept.get("/fortunes"),
            (200, "text/html; charset=utf-8".into(), fortunes_page())
        );
        assert_eq!(kept.get("/db").0, 200);
        assert_eq!(kept.get("/plaintext").2, "Hello, World!");
        let result = finish(concurrent);
        assert!(result.status.success(), "{result:?}");
        balanced(&text(&result.stderr));
        drop(kept);

        // 40 requests on kept connections, 20 beside the silent client, one
        // abandoned, three after the fault.
        let server = spawn(case.native(exe, 4, &["64", &at]));
        let mut one = Client::open(&at);
        assert_eq!(
            one.get("/plaintext"),
            (
                200,
                "text/plain; charset=utf-8".into(),
                "Hello, World!".into()
            )
        );
        assert_eq!(
            one.get("/json"),
            (
                200,
                "application/json".into(),
                "{\"message\":\"Hello, World!\"}".into()
            )
        );
        let (status, kind, page) = one.get("/fortunes");
        assert_eq!((status, kind.as_str()), (200, "text/html; charset=utf-8"));
        assert_eq!(page, fortunes_page());
        assert_eq!(one.get("/missing").0, 404);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let mut client = Client::open(&at);
                    for _ in 0..9 {
                        let (status, kind, body) = client.get("/db");
                        assert_eq!((status, kind.as_str()), (200, "application/json"));
                        let row: Value = serde_json::from_str(&body).unwrap();
                        let id = row["id"].as_i64().unwrap();
                        assert_eq!(
                            body,
                            format!("{{\"id\":{id},\"randomnumber\":{}}}", id * 7 % 10000 + 1)
                        );
                    }
                });
            }
        });
        // Half a request, then a disconnect; half a request, then silence.
        let mut gone = Client::open(&at);
        gone.0.write_all(b"GET /db HTT").unwrap();
        gone.0.shutdown(Shutdown::Both).unwrap();
        let mut slow = Client::open(&at);
        slow.0.write_all(b"GET /db HTT").unwrap();
        // The server ends that connection after `timeout_ms` and answers the
        // others meanwhile. (A limit below one second would end an idle server:
        // `accept` answers `None` only after a second.)
        let start = Instant::now();
        let silent = std::thread::spawn(move || {
            let _ = slow.0.read_to_end(&mut vec![]);
            start.elapsed()
        });
        let mut beside = Client::open(&at);
        for _ in 0..20 {
            assert_eq!(beside.get("/json").0, 200);
            std::thread::sleep(Duration::from_millis(250));
        }
        let silent = silent.join().unwrap();
        assert!(silent < Duration::from_secs(20), "{silent:?}");
        // A complete request whose client is gone. It counts as one if the
        // server took it before it saw the end of the connection.
        let mut left = Client::open(&at);
        left.0
            .write_all(b"GET /fortunes HTTP/1.1\r\nHost: t\r\n\r\n")
            .unwrap();
        drop(left);
        std::thread::sleep(Duration::from_millis(100));
        // The database fails; the server goes on.
        table(&case.path("techempower.sqlite3"), "CREATE TABLE other(x)");
        let mut last = Client::open(&at);
        assert_eq!(last.get("/fortunes").0, 500);
        assert_eq!(last.get("/plaintext").0, 200);
        assert_eq!(last.get("/json").0, 200);
        // Stands in for the abandoned request if that one did not count.
        let _ = last.0.write_all(b"GET /json HTTP/1.1\r\nHost: t\r\n\r\n");
        let o = finish(server);
        // `serve_async` ends with the first reply that it could not deliver.
        let errors = text(&o.stderr);
        assert!(
            o.status.success() || errors.ends_with(" error[SHK-R011]: HTTP exchange closed\n"),
            "{o:?}"
        );
        balanced(&errors);
    }
}

// Linking -----------------------------------------------------------------

fn symbols(exe: &Path) -> Option<String> {
    let o = Command::new("nm").arg(exe).output().ok()?;
    // GNU nm can exit successfully with no symbols for an MSVC PE image.
    (o.status.success() && !o.stdout.is_empty()).then(|| text(&o.stdout))
}

/// Entry points by their first word, and code that only one library has.
const ENTRIES: [&str; 16] = [
    "tcp_",
    "udp_",
    "dns_",
    "http_",
    "https_",
    "http2_",
    "http3_",
    "websocket_",
    "sql_",
    "db_",
    "event_",
    "smtp_",
    "serial_",
    "rpc_",
    "webrtc_",
    "ai_",
];
const HYPER: &str = "5hyper5proto2h14conn";
const TLS: &str = "6rustls6client";
const AWS: &str = "_EVP_";
const SQLITE: &str = "sqlite3_step";
const QUIC: &str = "2h36client";
const RTC: &str = "5str0m4sctp";
/// Not only the crate: a shared instance of a generic function ends with the
/// crate that made it.
const SERIAL: &str = "7serial211serial_port";
const LIBRARIES: [&str; 7] = [HYPER, TLS, AWS, SQLITE, QUIC, RTC, SERIAL];

/// A program carries only what it uses: the archive is linked for host
/// operations alone, and the linker drops its unused parts.
#[test]
#[cfg_attr(
    target_env = "msvc",
    ignore = "MSVC PE executables omit the COFF symbol table"
)]
fn binaries_hold_only_the_providers_they_use() {
    const HELLO: &str = "fn main() effects { Console } { println(\"Hello, World!\") }\n";
    const NUMERIC: &str = "fn main() effects { Console } {
  println((0..<1000).collect().par_map(fn(i: Int) { i * i }).len())
}\n";
    const HTTP: &str = "import std.http
import std.web
async fn handle(req: http.Request) -> Result[http.Response, String] effects { Async } { http.text(200, req.path) }
async fn main() -> Result[Unit, String] effects { Async, Network } {
  let server = await Http.listen(\"127.0.0.1:8080\")?
  await web.serve_async(server, handle, 0)
}\n";
    let one = |effects: &str, call: &str| {
        format!(
            "async fn main() effects {{ Async, Console, {effects} }} {{ println((await {call}).is_err()) }}\n"
        )
    };
    let at = "\"127.0.0.1:1\"";
    let http2 = one("Network", &format!("Http2.connect(\"localhost\", {at})"));
    let http3 = one(
        "Network",
        &format!("Http3.request(\"localhost\", {at}, \"GET\", \"/\", [], [])"),
    );
    let events = one("Database", "EventStore.append(\"s\", 0, \"1\")");
    let smtp = one(
        "Network",
        &format!("Smtp.send(\"mail.test\", {at}, \"a@b.c\", [\"d@e.f\"], \"x\")"),
    );
    let serial = one("Serial", "Serial.open(\"/dev/null\", 9600, 10)");
    let rpc = one("Network", &format!("Rpc.call_int({at}, \"f\", [1])"));
    let rtc = one(
        "Network",
        &format!("WebRtc.loopback({at}, \"127.0.0.1:2\", [\"x\"])"),
    );
    let ai = one("LLM, Network", "Ai.generate_int(\"x\")");
    let embed = one("LLM, Network", "Ai.embed(\"x\")");
    // name, source, entry points, libraries, stripped size limit in MiB
    type Row<'a> = (&'a str, &'a str, &'a [&'a str], &'a [&'a str], u64);
    let rows: [Row; 13] = [
        ("hello", HELLO, &[], &[], 1),
        ("numeric", NUMERIC, &[], &[], 1),
        ("http", HTTP, &["http_"], &[HYPER], 3),
        (
            "http and db",
            fixture!("techempower"),
            &["http_", "sql_"],
            &[HYPER, SQLITE],
            6,
        ),
        ("http2", &http2, &["http2_"], &[HYPER, TLS, AWS], 7),
        ("http3", &http3, &["http3_"], &[TLS, AWS, QUIC], 7),
        ("event store", &events, &["event_"], &[SQLITE], 5),
        ("smtp", &smtp, &["smtp_"], &[TLS, AWS], 6),
        ("serial", &serial, &["serial_"], &[SERIAL], 3),
        ("rpc", &rpc, &["rpc_"], &[HYPER], 4),
        ("webrtc", &rtc, &["webrtc_"], &[AWS, RTC], 8),
        ("ai", &ai, &["ai_"], &[HYPER, TLS, AWS], 7),
        // The services on this computer need no TLS.
        ("ai embed", &embed, &["ai_"], &[HYPER], 4),
    ];
    for (name, source, entries, libraries, limit) in rows {
        let case = Case::new(source, &json!({}));
        case.build("app", None);
        let app = case.path("app");
        let Some(table) = symbols(&app) else {
            return;
        };
        let linked = !entries.is_empty();
        assert_eq!(table.contains("shiki_host_v2_"), linked, "{name}");
        assert_eq!(table.contains("rust_"), linked, "{name}");
        for entry in ENTRIES {
            // A mangled name may hold the name of a folded entry point.
            let own = format!("shiki_host_v2_{entry}");
            assert_eq!(
                table
                    .split_whitespace()
                    .any(|name| name.trim_start_matches('_').starts_with(&own)),
                entries.contains(&entry),
                "{name}: {entry}"
            );
        }
        // An unused aws-lc object may leave its CPU detection and its cleanup.
        for library in LIBRARIES {
            assert_eq!(
                table.contains(library),
                libraries.contains(&library),
                "{name}: {library}"
            );
        }
        if !Command::new("strip")
            .arg(&app)
            .status()
            .is_ok_and(|s| s.success())
        {
            continue;
        }
        let size = fs::metadata(&app).unwrap().len();
        eprintln!("{name}: {size} bytes stripped");
        assert!(size < limit << 20, "{name}: {size}");
    }
}

fn serve_raw_http(
    handler: impl Fn(&str, &[(String, String)], &[u8]) -> Vec<u8> + Send + Sync + 'static,
) -> String {
    let handler = std::sync::Arc::new(handler);
    serve(move |mut stream| {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let head_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
        let mut lines = head.split("\r\n");
        let request_line = lines.next().unwrap_or("").to_owned();
        let mut headers = Vec::new();
        let mut content_len = 0usize;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let k_low = k.trim().to_ascii_lowercase();
                let v_trim = v.trim().to_owned();
                if k_low == "content-length" {
                    content_len = v_trim.parse().unwrap_or(0);
                }
                headers.push((k_low, v_trim));
            }
        }
        let mut body = buf[head_end + 4..].to_vec();
        while body.len() < content_len {
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => body.extend_from_slice(&tmp[..n]),
            }
        }
        body.truncate(content_len);
        let reply = handler(&request_line, &headers, &body);
        let _ = stream.write_all(&reply);
        let _ = stream.flush();
    })
}

fn spawn_tls_http_server(cert_der: Vec<u8>, key_der: Vec<u8>, plain_addr: String) -> String {
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let config = std::sync::Arc::new(
        tokio_rustls::rustls::ServerConfig::builder_with_provider(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert_der)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der)),
        )
        .unwrap(),
    );
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let config = config.clone();
            let plain_addr = plain_addr.clone();
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let Ok(conn) = tokio_rustls::rustls::ServerConnection::new(config) else {
                    return;
                };
                let mut tls = tokio_rustls::rustls::StreamOwned::new(conn, stream);
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let head_end = loop {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos;
                    }
                    match tls.read(&mut tmp) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let mut lines = head.split("\r\n");
                let req_line = lines.next().unwrap_or("");
                let target = req_line.split_whitespace().nth(1).unwrap_or("");
                let cookie = lines
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim().eq_ignore_ascii_case("cookie").then(|| v.trim())
                    })
                    .unwrap_or("none");
                let reply = match target {
                    "/downgrade" => format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{plain_addr}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                    "/login" => "HTTP/1.1 302 Found\r\nLocation: /me\r\nSet-Cookie: s=topsecret; Path=/; Secure; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                    "/me" => {
                        let body = format!("me:{cookie}");
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                };
                let _ = tls.write_all(reply.as_bytes());
                let _ = tls.flush();
            });
        }
    });
    addr
}

#[test]
fn http_client_extensions_match_the_interpreter() {
    // RFC 1952 gzip of b"hello-gzip" (30 bytes) and b"Z" * 65536 (97 bytes).
    const HELLO_GZ: &[u8] = &[
        31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 203, 72, 205, 201, 201, 215, 77, 175, 202, 44, 0, 0,
        168, 174, 66, 39, 10, 0, 0, 0,
    ];
    const BOMB_GZ: &[u8] = &[
        31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 237, 193, 129, 0, 0, 0, 0, 128, 32, 207, 253, 65, 22,
        169, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 106, 142, 132, 137, 244, 0, 0, 1, 0,
    ];
    let hello_gz = HELLO_GZ.to_vec();
    let bomb_gz = BOMB_GZ.to_vec();

    let addr_b = serve_raw_http(|req_line, headers, body| {
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("");
        let host = headers
            .iter()
            .find(|(k, _)| k == "host")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        if target == "/big" {
            let big = "R".repeat(2048);
            return format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big}",
                big.len()
            )
            .into_bytes();
        }
        if target == "/echo" {
            let payload = format!("host={host} len={}", body.len());
            return format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            )
            .into_bytes();
        }
        let auth = headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let pauth = headers
            .iter()
            .find(|(k, _)| k == "proxy-authorization")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let cookie = headers
            .iter()
            .find(|(k, _)| k == "cookie")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let payload = format!(
            "{method} {target} host={host} auth={auth} pauth={pauth} cookie={cookie} body={}",
            String::from_utf8_lossy(body)
        );
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        )
        .into_bytes()
    });
    let port_b = addr_b.rsplit_once(':').unwrap().1.to_owned();

    let denied_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let denied_hits_c = denied_hits.clone();
    let addr_denied = serve_raw_http(move |_, _, _| {
        denied_hits_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nNOPE".to_vec()
    });

    let blocked_proxy_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let blocked_proxy_hits_c = blocked_proxy_hits.clone();
    let blocked_proxy = serve_raw_http(move |_, _, _| {
        blocked_proxy_hits_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nNOPE".to_vec()
    });

    let port_b_for_proxy = port_b.clone();
    let proxy_addr = serve_raw_http(move |req_line, headers, _| {
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("");
        let host = headers
            .iter()
            .find(|(k, _)| k == "host")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let cookie = headers
            .iter()
            .find(|(k, _)| k == "cookie")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        if target.ends_with("/redir-denied") {
            return format!(
                "HTTP/1.1 302 Found\r\nLocation: http://denied.invalid:{port_b_for_proxy}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .into_bytes();
        }
        if target.ends_with("/not-modified") {
            return b"HTTP/1.1 304 Not Modified\r\nContent-Length: 123\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\n".to_vec();
        }
        if target.ends_with("/te-stacked") {
            return b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n".to_vec();
        }
        let chunk = format!("{method} {target} host={host} cookie={cookie}");
        format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nSet-Cookie: px=1; Path=/\r\nConnection: close\r\n\r\n{:x}\r\n{chunk}\r\n0\r\n\r\n",
            chunk.len()
        )
        .into_bytes()
    });

    let addr_b_c = addr_b.clone();
    let addr_denied_c = addr_denied.clone();
    let port_b_for_a = port_b.clone();
    let addr_a = serve_raw_http(move |req_line, headers, body| {
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("");
        let auth = headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let cookie = headers
            .iter()
            .find(|(k, _)| k == "cookie")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        let ct = headers
            .iter()
            .find(|(k, _)| k == "content-type")
            .map(|(_, v)| v.as_str())
            .unwrap_or("none");
        match target {
            "/r302" => b"HTTP/1.1 302 Found\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/r301" => b"HTTP/1.1 301 Moved Permanently\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/r303" => b"HTTP/1.1 303 See Other\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/r307" => b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/r308" => b"HTTP/1.1 308 Permanent Redirect\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/cross" => format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{addr_b_c}/land\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ).into_bytes(),
            "/cross-dns" => format!(
                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port_b_for_a}/via-dns\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ).into_bytes(),
            "/to-denied" => format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{addr_denied_c}/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ).into_bytes(),
            "/to-denied-dns" => format!(
                "HTTP/1.1 302 Found\r\nLocation: http://denied.invalid:{port_b_for_a}/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ).into_bytes(),
            "/space-loc" => b"HTTP/1.1 302 Found\r\nLocation: /a b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/loop-a" => b"HTTP/1.1 302 Found\r\nLocation: /loop-b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/loop-b" => b"HTTP/1.1 302 Found\r\nLocation: /loop-a\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/chain-1" => b"HTTP/1.1 302 Found\r\nLocation: /chain-2\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/chain-2" => b"HTTP/1.1 302 Found\r\nLocation: /chain-3\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/chain-3" => b"HTTP/1.1 302 Found\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/gz" => {
                let mut r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    hello_gz.len()
                )
                .into_bytes();
                r.extend_from_slice(&hello_gz);
                r
            }
            "/bomb" => {
                let mut r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bomb_gz.len()
                )
                .into_bytes();
                r.extend_from_slice(&bomb_gz);
                r
            }
            _ => {
                let payload = format!(
                    "{method} {target} auth={auth} cookie={cookie} ct={ct} body={}",
                    String::from_utf8_lossy(body)
                );
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                )
                .into_bytes()
            }
        }
    });

    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let tls_addr = spawn_tls_http_server(
        cert.der().to_vec(),
        signing_key.serialize_der(),
        addr_b.clone(),
    );

    let policy = json!({
        "clock": true,
        "network": [&addr_a, &addr_b, &tls_addr, &proxy_addr],
        "dns": ["localhost"],
        "tls": [{"address": &tls_addr, "name": "localhost", "ca_der": cert.der().as_ref()}],
    });
    let case = Case::new(fixture!("http_client"), &policy);

    // Run both Interpreter AND Native Core with HTTP_PROXY/HTTPS_PROXY set in env
    // to prove env vars are NEVER implicitly read!
    let args = [
        addr_a.as_str(),
        addr_b.as_str(),
        addr_denied.as_str(),
        tls_addr.as_str(),
        proxy_addr.as_str(),
        blocked_proxy.as_str(),
        port_b.as_str(),
    ];
    let env_proxy = format!("http://{blocked_proxy}");
    let mut interp_cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    interp_cmd
        .current_dir(&case.dir)
        .args(["run", "main.shiki", "--policy", "policy.json", "--"])
        .args(args)
        .env("HTTP_PROXY", &env_proxy)
        .env("HTTPS_PROXY", &env_proxy)
        .env("http_proxy", &env_proxy)
        .env("https_proxy", &env_proxy);
    let expected = finish(spawn(interp_cmd));
    assert!(
        expected.status.success(),
        "interpreter failed: {expected:?}"
    );
    let expected_out = text(&expected.stdout);

    case.build("app", None);
    let mut runs = vec![("app", 1), ("app", 4)];
    if let Some(cc) = sanitizer(case.dir.path()) {
        case.build("app-san", Some(&cc));
        runs.push(("app-san", 4));
    }
    for (exe, workers) in runs {
        let mut cmd = case.native(exe, workers, &args);
        cmd.env("HTTP_PROXY", &env_proxy)
            .env("HTTPS_PROXY", &env_proxy)
            .env("http_proxy", &env_proxy)
            .env("https_proxy", &env_proxy);
        let o = finish(spawn(cmd));
        let label = format!("{exe}, {workers} workers: {o:?}");
        assert_eq!(text(&o.stdout), expected_out, "{label}");
        assert_eq!(o.status.code(), expected.status.code(), "{label}");
        balanced(&text(&o.stderr));
    }

    let cross_expected =
        format!("cross:GET /land host={addr_b} auth=none pauth=none cookie=none body=\n");
    let dns_expected = format!(
        "dns:GET /via-dns host=localhost:{port_b} auth=none pauth=none cookie=none body=\n"
    );
    let vhost_expected =
        format!("vhost:GET /app host=localhost:{port_b} auth=none pauth=none cookie=none body=\n");
    let proxy1_expected = format!(
        "proxy1:GET http://localhost:{port_b}/chunked host=localhost:{port_b} cookie=none\n"
    );
    let proxy2_expected = format!(
        "proxy2:GET http://localhost:{port_b}/chunked host=localhost:{port_b} cookie=px=1\n"
    );
    let direct_expected = format!(
        "direct_env_ignored:GET /direct host={addr_b} auth=none pauth=none cookie=none body=\n"
    );
    for line in [
        "default:302 0\n",
        "same:GET /done auth=Bearer tok cookie=k=1 ct=none body=\n",
        cross_expected.as_str(),
        dns_expected.as_str(),
        vhost_expected.as_str(),
        "301:GET /done auth=none cookie=none ct=none body=\n",
        "303:GET /done auth=none cookie=none ct=none body=\n",
        "307:POST /done auth=none cookie=none ct=text/plain; charset=utf-8 body=keep7\n",
        "308:POST /done auth=none cookie=none ct=text/plain; charset=utf-8 body=keep8\n",
        "denied_net:true\n",
        "denied_dns:true\n",
        "space_loc:true\n",
        "loop:Err(\"redirect loop detected\")\n",
        "max:Err(\"too many redirects\")\n",
        "downgrade:Err(\"refusing HTTPS to HTTP downgrade redirect\")\n",
        "tls_cookie:me:s=topsecret\n",
        "secure_http:None\n",
        "secure_https:Some(\"s=topsecret\")\n",
        "gz:hello-gzip ce=none\n",
        "bomb:Err(\"decompressed data exceeds limit\")\n",
        "jar_app:Some(\"a=1\")\n",
        "jar_app_tls:Some(\"a=1; seq=1\")\n",
        "jar_apple:None\n",
        "jar_expired:None\n",
        "bogus_date:true\n",
        "cookie_cap:Err(\"Cookie header exceeds 8192 bytes\")\n",
        proxy1_expected.as_str(),
        proxy2_expected.as_str(),
        "proxy_redir_denied:true\n",
        "proxy_304:304 0 123\n",
        "proxy_te_stacked:true\n",
        "proxy_https:Err(\"HTTPS via HTTP proxy (CONNECT tunnel) is not supported\")\n",
        "proxy_denied:Err(\"permission denied: Tcp.connect\")\n",
        direct_expected.as_str(),
    ] {
        assert!(
            expected_out.contains(line),
            "missing {line:?} in:\n{expected_out}"
        );
    }
    assert_eq!(denied_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(
        blocked_proxy_hits.load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    // Second policy run on the SAME compiled binary: non-default body_limit & receive_limit
    // must apply identically to hostname URLs (http://localhost:<port>) and numeric IP URLs!
    let limits_policy = json!({
        "network": [&addr_b],
        "dns": ["localhost"],
        "body_limit": 1024,
        "receive_limit": 1024,
    });
    fs::write(case.path("policy.json"), limits_policy.to_string()).unwrap();
    let limits_args = [
        addr_a.as_str(),
        addr_b.as_str(),
        addr_denied.as_str(),
        tls_addr.as_str(),
        proxy_addr.as_str(),
        blocked_proxy.as_str(),
        port_b.as_str(),
        "limits",
    ];
    let limits_out = case.compare(&limits_args, || {});
    assert_eq!(
        limits_out,
        format!(
            "limits_small:host=localhost:{port_b} len=512\nlimits_post_eq:true true\nlimits_recv_eq:true true\n"
        )
    );
}

/// Issue #763 / ADR 0392: Same-port HTTP->WebSocket upgrade (plain + TLS),
/// HTTP/2 upgrade refusal, remote_addr, configurable connection / H2 stream /
/// handler limits, and configurable accept->respond response timeout on
/// Interpreter and Native Core (`--pipeline core`).
#[test]
fn http_server_extensions_match_the_interpreter() {
    let (plain, secure) = (address(), address());
    let both = json!([plain, secure]);
    let mut policy = json!({
        "clock": true,
        "network": both,
        "listen": both,
        "http_max_connections": 4,
        "http_max_h2_streams": 4,
        "http_max_handlers": 4,
        "http_response_timeout_ms": 2500
    });
    let case = Case::new(fixture!("server_ext"), &policy);
    certificate(&case, &mut policy, &secure, &["localhost"]);
    fs::write(case.path("policy.json"), policy.to_string()).unwrap();

    let out = case.compare(&["main", &plain, &secure], || {});
    assert_eq!(
        out,
        "peer_ok ws_ok\ntls_h2_ws_ok\nlimits_timeout_ok\nlisten_with_queue_ok\n"
    );

    // Second policy run on the SAME compiled native binary:
    // extended http_response_timeout_ms (3000) > timeout_ms (400).
    let ext_addr = address();
    let ext_policy = json!({
        "clock": true,
        "listen": [&ext_addr],
        "timeout_ms": 400,
        "http_response_timeout_ms": 3000
    });
    fs::write(case.path("policy.json"), ext_policy.to_string()).unwrap();
    let run_extended = |run_cmd: &mut dyn FnMut() -> Output| {
        let raw_addr = ext_addr.clone();
        let peer = std::thread::spawn(move || {
            let mut s = Client::open(&raw_addr).0;
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            s.write_all(b"GET /ext HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .unwrap();
            let mut resp = String::new();
            let _ = s.read_to_string(&mut resp);
            resp
        });
        let output = run_cmd();
        let resp = peer.join().unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp:?}");
        assert!(resp.ends_with("extended-ok"), "{resp:?}");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(text(&output.stdout), "extended_ok\n");
    };
    run_extended(&mut || case.interpreter(&["extended", &ext_addr]));
    run_extended(&mut || finish(spawn(case.native("app", 2, &["extended", &ext_addr]))));

    // Third policy run on the SAME compiled native binary:
    // non-power-of-two http_max_handlers=40 genuinely runs >=36 concurrent handlers (>32).
    let hi_addr = address();
    let hi_policy = json!({
        "clock": true,
        "listen": [&hi_addr],
        "http_max_connections": 64,
        "http_max_handlers": 40
    });
    fs::write(case.path("policy.json"), hi_policy.to_string()).unwrap();
    let run_handlers40 = |run_cmd: &mut dyn FnMut() -> Output| {
        let burst_addr = hi_addr.clone();
        let burst = std::thread::spawn(move || {
            drop(Client::open(&burst_addr));
            let mut handles = Vec::new();
            for i in 0..40 {
                let target = burst_addr.clone();
                handles.push(std::thread::spawn(move || {
                    let mut s = TcpStream::connect(&target).unwrap();
                    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
                    let req = format!(
                        "GET /hold/{i} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
                    );
                    s.write_all(req.as_bytes()).unwrap();
                    let mut resp = String::new();
                    let _ = s.read_to_string(&mut resp);
                    resp.starts_with("HTTP/1.1 200 OK")
                }));
            }
            handles.into_iter().all(|h| h.join().unwrap())
        });
        let output = run_cmd();
        assert!(burst.join().unwrap());
        assert!(output.status.success(), "{output:?}");
        assert_eq!(text(&output.stdout), "handlers_40_ok\n");
    };
    run_handlers40(&mut || case.interpreter(&["handlers40", &hi_addr]));
    run_handlers40(&mut || finish(spawn(case.native("app", 4, &["handlers40", &hi_addr]))));
}
