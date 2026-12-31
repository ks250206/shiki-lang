//! `shiki notebook serve`: a local, token-protected notebook editor (ADR 0101).
//!
//! Connection threads only parse and authenticate HTTP. One worker thread
//! owns the notebook, so cell evaluation, edits and saves happen in order.
use super::document::{Part, Segment, segment, split};
use super::{cell, diagnostic, widget_input};
use crate::assist::Problem;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shiki_interpreter::{Notebook, NotebookOptions, Policy, Widget, WidgetInput};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

type Result<T, E = String> = std::result::Result<T, E>;

const SOURCE_LIMIT: usize = 4 << 20;
const BODY_LIMIT: usize = 8 << 20;
const HEADER_LIMIT: usize = 16 << 10;
const CONNECTIONS: usize = 32;
/// Wall-clock limit for reading a whole request, head and body together.
const REQUEST_TIME: Duration = Duration::from_secs(10);
const PLOT: &str = include_str!("../plot.mjs");
const UI: &str = include_str!("ui.mjs");
const PAGE: &str = include_str!("ui.html");

/// Options shared by `notebook serve` and the one-shot exports.
#[derive(Default)]
pub(crate) struct Settings {
    pub approved: BTreeSet<String>,
    pub modules: BTreeMap<String, String>,
    pub policy: Option<Policy>,
    /// SHA-256 of the policy file, so runs under another Policy are not reused.
    pub policy_fingerprint: Vec<u8>,
    pub timeout_ms: Option<u64>,
}

impl Settings {
    /// Consume one shared flag. Returns false for an unknown flag.
    pub fn flag<'a>(
        &mut self,
        flag: &str,
        value: &mut impl Iterator<Item = &'a str>,
    ) -> Result<bool, Problem> {
        let mut next = || {
            value
                .next()
                .ok_or_else(|| Problem::usage(format!("{flag} expects a value")))
        };
        match flag {
            "--approve" => {
                self.approved.insert(next()?.to_owned());
            }
            "--modules" if self.modules.is_empty() => {
                let text = fs::read_to_string(next()?).map_err(|e| e.to_string())?;
                self.modules = serde_json::from_str(&text).map_err(|_| "invalid modules")?;
            }
            "--policy" if self.policy.is_none() => {
                let path = next()?;
                let bytes = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
                let policy = shiki_compiler::library_sql::parse(path, &bytes)?;
                let mut fingerprint = Sha256::new_with_prefix(&bytes);
                // The SQL of a library can change without the file (ADR 0474).
                for (database, statements) in policy.database_statements() {
                    fingerprint.update(json!([database, statements]).to_string());
                }
                self.policy = Some(policy);
                self.policy_fingerprint = fingerprint.finalize().to_vec();
            }
            "--timeout-ms" if self.timeout_ms.is_none() => {
                let ms = next()?
                    .parse::<u64>()
                    .ok()
                    .filter(|ms| (1..=600_000).contains(ms))
                    .ok_or_else(|| Problem::usage("--timeout-ms expects 1 to 600000"))?;
                self.timeout_ms = Some(ms);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn options(&self, approved: BTreeSet<String>) -> NotebookOptions<'_> {
        NotebookOptions {
            modules: self.modules.clone(),
            approved,
            policy: self.policy.as_ref(),
            policy_fingerprint: self.policy_fingerprint.clone(),
            isolate_errors: true,
            timeout_ms: self.timeout_ms.unwrap_or(2000),
            ..Default::default()
        }
    }
}

/// Segment descriptions for renderers. Code is left out in app mode.
pub(crate) fn segments_json(segments: &[Segment], code: bool) -> Vec<Value> {
    segments
        .iter()
        .map(|s| {
            let mut row = match &s.part {
                Part::Cell(name) => json!({"kind":"cell","name":name,"doc":s.markdown()}),
                Part::Markdown => json!({"kind":"markdown","markdown":s.markdown()}),
                Part::Code => json!({"kind":"code"}),
            };
            if code {
                row["text"] = json!(s.text);
            }
            row
        })
        .collect()
}

fn revision(text: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(text))
}

fn read_source(path: &Path) -> Result<String> {
    let file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut text = String::new();
    file.take(SOURCE_LIMIT as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if text.len() > SOURCE_LIMIT {
        return Err("notebook exceeds 4 MiB".into());
    }
    Ok(text)
}

/// Replace `path` with `text` without ever leaving a partly written file:
/// write a sibling temporary file, flush it to disk, then rename it over the
/// notebook. A symbolic link or other non-regular file is never replaced.
fn write_atomically(path: &Path, text: &str) -> Result<()> {
    let shown = |e: io::Error| format!("{}: {e}", path.display());
    let permissions = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => Some(meta.permissions()),
        Ok(_) => {
            return Err(format!(
                "{}: refusing to save over a symbolic link or non-regular file",
                path.display()
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(shown(e)),
    };
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let mut temp = tempfile::Builder::new()
        .prefix(".shiki-notebook-")
        .tempfile_in(dir)
        .map_err(shown)?;
    if let Some(permissions) = permissions {
        temp.as_file().set_permissions(permissions).map_err(shown)?;
    }
    temp.write_all(text.as_bytes()).map_err(shown)?;
    temp.as_file().sync_all().map_err(shown)?;
    temp.persist(path).map_err(|e| shown(e.error))?;
    // Make the rename itself durable.
    if let Ok(dir) = fs::File::open(dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Keep a blank line between a placed segment and the one after it.
fn separate(texts: &mut [String], index: usize) {
    if index + 1 < texts.len() && !texts[index].ends_with("\n\n") {
        texts[index].push('\n');
    }
}

struct Session {
    path: PathBuf,
    app: bool,
    settings: Settings,
    book: Notebook,
    /// The working copy; joined, it is the source shown in the browser.
    texts: Vec<String>,
    /// The file as last read or written by this session.
    disk: String,
    /// Newer file contents that arrived while the working copy had edits.
    external: Option<String>,
    approved: BTreeSet<String>,
    widgets: BTreeMap<String, BTreeMap<String, WidgetInput>>,
    specs: BTreeMap<(String, String), Widget>,
    cells: Vec<Value>,
    error: Option<String>,
    generation: u64,
}

struct Reply(u16, Value);

fn fail(code: u16, message: impl Into<String>) -> Reply {
    Reply(code, json!({"error": message.into()}))
}

impl Session {
    fn source(&self) -> String {
        self.texts.concat()
    }

    fn set_source(&mut self, text: String) {
        self.texts = match split(&text) {
            Ok(segments) => segments.into_iter().map(|s| s.text).collect(),
            Err(_) => vec![text],
        };
    }

    /// Re-split only a source that parses. While a cell is half-written
    /// (an unclosed brace, say) the boundaries stay where the user sees them.
    fn resegment(&mut self) {
        let text = self.source();
        if shiki_syntax::parse(&text).is_ok()
            && let Ok(segments) = split(&text)
        {
            self.texts = segments.into_iter().map(|s| s.text).collect();
        }
    }

    fn segments(&self) -> Vec<Segment> {
        self.texts.iter().map(|t| segment(t)).collect()
    }

    fn execute(&mut self, force: bool) {
        self.generation += 1;
        let source = self.source();
        if let Err(err) = super::guard_sources(&source, &self.settings.modules) {
            self.error = Some(err);
            return;
        }
        let names = self
            .segments()
            .into_iter()
            .filter_map(|s| match s.part {
                Part::Cell(name) => Some(name),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        self.widgets.retain(|cell, _| names.contains(cell));
        let approved = self
            .approved
            .intersection(&names)
            .cloned()
            .collect::<BTreeSet<_>>();
        let mut options = self.settings.options(approved);
        options.widgets = self.widgets.clone();
        options.reuse_effects = !force;
        match self.book.run(&source, options) {
            Ok(rows) => {
                self.specs = rows
                    .iter()
                    .flat_map(|c| {
                        c.widgets
                            .iter()
                            .map(|w| ((c.name.clone(), w.label.clone()), w.clone()))
                    })
                    .collect();
                self.cells = rows.iter().map(cell).collect();
                self.error = None;
            }
            Err(e) => self.error = Some(diagnostic(e)),
        }
    }

    fn state(&self) -> Value {
        let stats = self.book.cache_stats();
        let source = self.source();
        let mut state = json!({
            "schemaVersion": 1,
            "file": self.path.file_name().map(|n| n.to_string_lossy()),
            "app": self.app,
            "generation": self.generation,
            "revision": revision(&self.disk),
            "dirty": source != self.disk,
            "conflict": self.external.is_some(),
            "segments": segments_json(&self.segments(), !self.app),
            "cells": self.cells,
            "error": self.error,
            "approved": self.approved,
            "cache": {"hits": stats.hits, "misses": stats.misses,
                "entries": stats.entries, "bytes": stats.bytes},
        });
        if !self.app {
            state["source"] = json!(source);
        }
        state
    }

    fn poll(&mut self, unsaved: bool) -> Result<bool> {
        let text = read_source(&self.path)?;
        let known = self.external.as_ref().unwrap_or(&self.disk);
        if text == *known {
            return Ok(false);
        }
        if !unsaved && self.source() == self.disk {
            self.disk = text.clone();
            self.external = None;
            self.set_source(text);
            self.execute(false);
        } else {
            self.external = Some(text);
            self.generation += 1;
        }
        Ok(true)
    }

    fn edit(&mut self, body: &Value) -> Result<()> {
        let index = |key: &str, len: usize| {
            body[key]
                .as_u64()
                .map(|i| i as usize)
                .filter(|i| *i < len)
                .ok_or_else(|| format!("expected a segment index in {key}"))
        };
        let text = || {
            body["text"]
                .as_str()
                .filter(|t| t.len() <= SOURCE_LIMIT)
                .map(str::to_owned)
                .ok_or("expected text")
        };
        // Work on a copy so a rejected edit leaves the session untouched.
        let mut texts = self.texts.clone();
        // A moved or inserted segment must start on its own line.
        let terminate = |texts: &mut Vec<String>| {
            for t in texts.iter_mut() {
                if !t.is_empty() && !t.ends_with('\n') {
                    t.push('\n');
                }
            }
        };
        match body["op"].as_str() {
            Some("replace") => {
                let i = index("index", texts.len())?;
                texts[i] = text()?;
            }
            Some("insert") => {
                let i = body["index"]
                    .as_u64()
                    .map(|i| i as usize)
                    .filter(|i| *i <= texts.len())
                    .ok_or("expected an insertion index")?;
                let mut new = text()?;
                if !new.starts_with('\n') && i > 0 {
                    new.insert(0, '\n');
                }
                terminate(&mut texts);
                texts.insert(i, new);
                terminate(&mut texts);
                separate(&mut texts, i);
            }
            Some("delete") => {
                let i = index("index", texts.len())?;
                texts.remove(i);
            }
            Some("move") => {
                let from = index("from", texts.len())?;
                let to = index("to", texts.len())?;
                terminate(&mut texts);
                let item = texts.remove(from);
                texts.insert(to, item);
                separate(&mut texts, to);
            }
            _ => return Err("expected op replace, insert, delete or move".into()),
        }
        if texts.iter().map(String::len).sum::<usize>() > SOURCE_LIMIT {
            return Err("notebook exceeds 4 MiB".into());
        }
        self.texts = texts;
        self.resegment();
        Ok(())
    }

    fn save(&mut self, body: &Value) -> Reply {
        let conflict = || {
            fail(
                409,
                "the file changed on disk; reload it or save with force",
            )
        };
        if body["force"] != true {
            if self.external.is_some() {
                return conflict();
            }
            // The poll may not have seen a change made just now.
            match read_source(&self.path) {
                Ok(text) if text == self.disk => {}
                Ok(text) => {
                    self.external = Some(text);
                    self.generation += 1;
                    return conflict();
                }
                Err(_) => return conflict(),
            }
        }
        let text = self.source();
        if let Err(e) = write_atomically(&self.path, &text) {
            return fail(500, e);
        }
        self.disk = text;
        self.external = None;
        self.generation += 1;
        Reply(200, self.state())
    }

    fn handle(&mut self, method: &str, route: &str, body: &Value) -> Reply {
        let editing = matches!(
            route,
            "/api/edit" | "/api/save" | "/api/approve" | "/api/source" | "/api/reload"
        );
        if self.app && editing {
            return fail(403, "the notebook is served in read-only app mode");
        }
        match (method, route) {
            ("GET", "/api/state") => Reply(200, self.state()),
            ("GET", "/api/poll") => match self.poll(body["unsaved"] == true) {
                Ok(changed) => {
                    let mut state = if changed {
                        self.state()
                    } else {
                        json!({"generation": self.generation})
                    };
                    state["changed"] = json!(changed);
                    Reply(200, state)
                }
                Err(e) => fail(500, e),
            },
            ("POST", "/api/run") => {
                // A forced run repeats effects; an app viewer may not do that.
                if self.app && body["force"] == true {
                    return fail(403, "forced runs are not allowed in app mode");
                }
                self.execute(body["force"] == true);
                Reply(200, self.state())
            }
            ("POST", "/api/source") => match body["source"].as_str() {
                Some(text) if text.len() <= SOURCE_LIMIT => {
                    self.set_source(text.to_owned());
                    self.execute(false);
                    Reply(200, self.state())
                }
                _ => fail(400, "expected source up to 4 MiB"),
            },
            ("POST", "/api/edit") => match self.edit(body) {
                Ok(()) => {
                    self.execute(false);
                    Reply(200, self.state())
                }
                Err(e) => fail(400, e),
            },
            ("POST", "/api/widget") => {
                let (Some(name), Some(label)) = (body["cell"].as_str(), body["label"].as_str())
                else {
                    return fail(400, "expected cell and label");
                };
                let key = (name.to_owned(), label.to_owned());
                let Some(input) = self
                    .specs
                    .get(&key)
                    .and_then(|w| widget_input(w, &body["value"]))
                else {
                    return fail(400, "unknown widget or invalid value");
                };
                // A default is no binding, so its key matches a fresh run.
                let default = self.specs[&key].default == input;
                let bound = self.widgets.entry(key.0).or_default();
                if default {
                    bound.remove(&key.1);
                } else {
                    bound.insert(key.1, input);
                }
                self.execute(false);
                Reply(200, self.state())
            }
            ("POST", "/api/approve") => {
                let Some(name) = body["cell"].as_str() else {
                    return fail(400, "expected cell");
                };
                if body["approved"] == true {
                    self.approved.insert(name.to_owned());
                } else {
                    self.approved.remove(name);
                }
                self.execute(false);
                Reply(200, self.state())
            }
            ("POST", "/api/save") => self.save(body),
            ("POST", "/api/reload") => match read_source(&self.path) {
                Ok(text) => {
                    self.disk = text.clone();
                    self.external = None;
                    self.set_source(text);
                    self.execute(false);
                    Reply(200, self.state())
                }
                Err(e) => fail(500, e),
            },
            _ => fail(404, "not found"),
        }
    }
}

type Job = (String, String, Value, mpsc::Sender<Reply>);

fn token() -> Result<String> {
    use aws_lc_rs::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "no system randomness")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Compare secrets in constant time.
fn same(a: &str, b: &str) -> bool {
    aws_lc_rs::constant_time::verify_slices_are_equal(a.as_bytes(), b.as_bytes()).is_ok()
}

/// A request line and headers. The body is read only after they pass the
/// Host, Origin, token and content-type checks.
struct Head {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    length: usize,
}

/// Reads from a connection until one deadline for the whole request, so a
/// client trickling bytes cannot hold a connection open indefinitely.
struct Deadline<'a> {
    stream: &'a TcpStream,
    end: Instant,
}

impl Read for Deadline<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self
            .end
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "request deadline"))?;
        self.stream.set_read_timeout(Some(left))?;
        let mut stream = self.stream;
        stream.read(buf)
    }
}

type Reader<'a> = BufReader<io::Take<Deadline<'a>>>;
type Refusal = (u16, &'static str);

fn io_refusal(e: io::Error) -> Refusal {
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => (408, "request timeout"),
        _ => (400, "bad request"),
    }
}

/// Headers that must appear at most once; a second copy could make a proxy
/// or this server read a request differently from the browser.
const SINGLE: [&str; 6] = [
    "host",
    "origin",
    "content-length",
    "content-type",
    "x-shiki-token",
    "transfer-encoding",
];

fn read_head(reader: &mut Reader<'_>) -> std::result::Result<Head, Refusal> {
    let mut head = vec![];
    let mut used = 0;
    loop {
        let mut line = vec![];
        let n = reader
            .by_ref()
            .take((HEADER_LIMIT + 1 - used) as u64)
            .read_until(b'\n', &mut line)
            .map_err(io_refusal)?;
        used += n;
        if used > HEADER_LIMIT {
            return Err((431, "request header too large"));
        }
        if n == 0 || !line.ends_with(b"\n") {
            return Err((400, "incomplete request header"));
        }
        if line == b"\r\n" || line == b"\n" {
            break;
        }
        head.push(String::from_utf8(line).map_err(|_| (400, "bad request"))?);
    }
    let first = head.first().ok_or((400, "bad request"))?;
    let [method, target, version] = first.split_whitespace().collect::<Vec<_>>()[..] else {
        return Err((400, "bad request line"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err((400, "expected HTTP/1.x"));
    }
    let mut headers = BTreeMap::new();
    for line in &head[1..] {
        let (name, value) = line.split_once(':').ok_or((400, "malformed header"))?;
        if name.is_empty()
            || name
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return Err((400, "malformed header"));
        }
        let name = name.to_ascii_lowercase();
        if SINGLE.contains(&name.as_str()) && headers.contains_key(&name) {
            return Err((400, "duplicate header"));
        }
        headers.insert(name, value.trim().to_owned());
    }
    // Only Content-Length frames a body; chunked bodies are not accepted.
    if headers.contains_key("transfer-encoding") {
        return Err((501, "Transfer-Encoding is not supported"));
    }
    let length = match headers.get("content-length") {
        Some(n) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => n
            .parse::<usize>()
            .map_err(|_| (413, "request body too large"))?,
        Some(_) => return Err((400, "bad content length")),
        None => 0,
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let query = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    Ok(Head {
        method: method.to_owned(),
        path: path.to_owned(),
        query,
        headers,
        length,
    })
}

fn read_body(reader: &mut Reader<'_>, length: usize) -> std::result::Result<Vec<u8>, Refusal> {
    if length > BODY_LIMIT {
        return Err((413, "request body too large"));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).map_err(|e| match e.kind() {
        io::ErrorKind::UnexpectedEof => (400, "incomplete body"),
        _ => io_refusal(e),
    })?;
    Ok(body)
}

fn respond(mut stream: &TcpStream, code: u16, kind: &str, extra: &str, body: &[u8]) {
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        408 => "Request Timeout",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        421 => "Misdirected Request",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\n{extra}\r\n",
        body.len()
    );
    let _ = stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(body))
        .and_then(|_| stream.flush());
}

fn respond_json(stream: &TcpStream, reply: Reply) {
    respond(
        stream,
        reply.0,
        "application/json; charset=utf-8",
        "",
        reply.1.to_string().as_bytes(),
    );
}

struct Server {
    port: u16,
    token: String,
    app: bool,
    jobs: mpsc::Sender<Job>,
}

impl Server {
    /// Loopback names only: a rebound DNS name cannot reach the API.
    fn trusted_host(&self, host: Option<&String>) -> bool {
        let port = self.port;
        host.is_some_and(|h| {
            [
                format!("127.0.0.1:{port}"),
                format!("localhost:{port}"),
                format!("[::1]:{port}"),
            ]
            .iter()
            .any(|ok| h.eq_ignore_ascii_case(ok))
        })
    }

    fn trusted_origin(&self, origin: Option<&String>) -> bool {
        let port = self.port;
        origin.is_none_or(|o| {
            [
                format!("http://127.0.0.1:{port}"),
                format!("http://localhost:{port}"),
                format!("http://[::1]:{port}"),
            ]
            .iter()
            .any(|ok| o.eq_ignore_ascii_case(ok))
        })
    }

    /// The page and the nonce of its only script.
    fn page(&self) -> Result<(String, String)> {
        let nonce = token()?;
        let boot = format!(
            "{PLOT}\n{UI}\nstartNotebook(document.getElementById('book'), {{token: '{}', app: {}}})",
            self.token, self.app
        );
        let page = PAGE
            .replace("{{NONCE}}", &nonce)
            .replace("{{SCRIPT}}", &boot);
        Ok((page, nonce))
    }

    fn connection(&self, stream: TcpStream) {
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        let deadline = Deadline {
            stream: &stream,
            end: Instant::now() + REQUEST_TIME,
        };
        let mut reader = BufReader::new(deadline.take((HEADER_LIMIT + BODY_LIMIT) as u64));
        let head = match read_head(&mut reader) {
            Ok(head) => head,
            Err((code, message)) => return refuse(&stream, fail(code, message)),
        };
        // Everything below runs before a single body byte is read.
        if !self.trusted_host(head.headers.get("host")) {
            return refuse(&stream, fail(421, "unexpected Host header"));
        }
        if !self.trusted_origin(head.headers.get("origin")) {
            return refuse(&stream, fail(403, "cross-origin request"));
        }
        if head.method != "GET" && head.method != "POST" {
            return refuse(&stream, fail(405, "method not allowed"));
        }
        if head.method == "GET" && head.length > 0 {
            return refuse(&stream, fail(400, "unexpected request body"));
        }
        if head.path == "/" || head.path == "/index.html" {
            if head.method != "GET" {
                return refuse(&stream, fail(405, "method not allowed"));
            }
            if !head
                .query
                .get("token")
                .is_some_and(|t| same(t, &self.token))
            {
                return respond(
                    &stream,
                    403,
                    "text/plain; charset=utf-8",
                    "",
                    b"Open the URL printed by `shiki notebook serve`, including its token.\n",
                );
            }
            return match self.page() {
                Ok((page, nonce)) => {
                    let csp = format!(
                        "Content-Security-Policy: default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; img-src data: blob:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'self' vscode-webview:\r\n"
                    );
                    respond(
                        &stream,
                        200,
                        "text/html; charset=utf-8",
                        &csp,
                        page.as_bytes(),
                    )
                }
                Err(e) => respond_json(&stream, fail(500, e)),
            };
        }
        if !head.path.starts_with("/api/") {
            return refuse(&stream, fail(404, "not found"));
        }
        // A custom header cannot be sent cross-origin without a CORS
        // preflight, which this server never approves.
        if !head
            .headers
            .get("x-shiki-token")
            .is_some_and(|t| same(t, &self.token))
        {
            return refuse(&stream, fail(403, "missing or wrong X-Shiki-Token"));
        }
        let body = if head.method == "POST" {
            if !head
                .headers
                .get("content-type")
                .is_some_and(|t| t.starts_with("application/json"))
            {
                return refuse(&stream, fail(415, "expected application/json"));
            }
            let bytes = match read_body(&mut reader, head.length) {
                Ok(bytes) => bytes,
                Err((code, message)) => return refuse(&stream, fail(code, message)),
            };
            match serde_json::from_slice(&bytes) {
                Ok(v) => v,
                Err(_) => return respond_json(&stream, fail(400, "invalid JSON")),
            }
        } else if head
            .query
            .get("unsaved")
            .is_some_and(|v| v == "1" || v == "true")
        {
            json!({"unsaved": true})
        } else {
            Value::Null
        };
        let (tx, rx) = mpsc::channel();
        if self.jobs.send((head.method, head.path, body, tx)).is_err() {
            return respond_json(&stream, fail(503, "notebook worker stopped"));
        }
        match rx.recv() {
            Ok(reply) => respond_json(&stream, reply),
            Err(_) => respond_json(&stream, fail(503, "notebook worker stopped")),
        }
    }
}

/// Answer a request that will not be served, then close without reading its
/// body: a short, bounded drain only keeps the close from resetting the
/// connection before the client sees the reply.
fn refuse(stream: &TcpStream, reply: Reply) {
    respond_json(stream, reply);
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = io::copy(&mut stream.take(64 << 10), &mut io::sink());
}

/// Releases a connection slot however its thread ends.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// `shiki notebook serve FILE [--port N] [--app] [--policy FILE] [--approve NAME …]
/// [--modules FILE.json] [--timeout-ms N]`
pub(crate) fn command(args: &[&str]) -> Result<(), Problem> {
    let [file, flags @ ..] = args else {
        return Err(Problem::usage(
            "usage: shiki notebook serve FILE [--port N] [--app] [--policy FILE] [--approve NAME ...]",
        ));
    };
    if file.starts_with('-') {
        return Err(Problem::unexpected("notebook", file));
    }
    let mut settings = Settings::default();
    let (mut port, mut app) = (None, false);
    let mut rest = flags.iter().copied();
    while let Some(flag) = rest.next() {
        match flag {
            "--app" if !app => app = true,
            "--port" if port.is_none() => {
                port = Some(
                    rest.next()
                        .and_then(|p| p.parse::<u16>().ok())
                        .ok_or_else(|| Problem::usage("--port expects 0 to 65535"))?,
                )
            }
            _ if settings.flag(flag, &mut rest)? => {}
            _ => return Err(Problem::unexpected("notebook", flag)),
        }
    }
    // Saves go to the file the link pointed at when the server started.
    let path = fs::canonicalize(file).map_err(|e| format!("{file}: {e}"))?;
    let disk = read_source(&path)?;
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port.unwrap_or(0))))
        .map_err(|e| format!("cannot listen on 127.0.0.1: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let secret = token()?;
    let mut session = Session {
        path,
        app,
        approved: settings.approved.clone(),
        settings,
        book: Notebook::default(),
        texts: vec![],
        disk: disk.clone(),
        external: None,
        widgets: BTreeMap::new(),
        specs: BTreeMap::new(),
        cells: vec![],
        error: None,
        generation: 0,
    };
    session.set_source(disk);
    let (jobs, queue) = mpsc::channel::<Job>();
    // The Policy and interpreter values stay on this thread.
    thread::spawn(move || {
        session.execute(false);
        for (method, route, body, reply) in queue {
            let _ = reply.send(session.handle(&method, &route, &body));
        }
    });
    let server = Arc::new(Server {
        port,
        token: secret.clone(),
        app,
        jobs,
    });
    println!("http://127.0.0.1:{port}/?token={secret}");
    let _ = std::io::stdout().flush();
    eprintln!(
        "Serving {file}{} on 127.0.0.1 only. Press Ctrl+C to stop.",
        if app { " as a read-only app" } else { "" }
    );
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let busy = active.fetch_add(1, Ordering::AcqRel) >= CONNECTIONS;
        let slot = Slot(active.clone());
        if busy {
            // The accept loop must not wait long on a client that never reads.
            let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
            respond_json(&stream, fail(503, "too many connections"));
            continue;
        }
        let server = server.clone();
        // On a failed spawn the closure, and with it the slot, is dropped.
        let _ = thread::Builder::new().spawn(move || {
            let _slot = slot;
            server.connection(stream);
        });
    }
    Ok(())
}
