//! `shiki notebook serve`, widgets, caching, policy, `.ipynb` export and
//! `shiki run` on notebooks (ADR 0101).
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const SHIKI: &str = env!("CARGO_BIN_EXE_shiki");

struct Server {
    child: Child,
    port: u16,
    token: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve(dir: &Path, file: &str, flags: &[&str]) -> Server {
    let mut child = Command::new(SHIKI)
        .current_dir(dir)
        .args(["notebook", "serve", file])
        .args(flags)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let url = line.trim();
    let rest = url.strip_prefix("http://127.0.0.1:").expect(url);
    let (port, token) = rest.split_once("/?token=").unwrap();
    assert_eq!(token.len(), 64);
    Server {
        child,
        port: port.parse().unwrap(),
        token: token.to_owned(),
    }
}

struct Response {
    status: u16,
    head: String,
    body: String,
}

impl Response {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("{}", self.body))
    }
}

fn raw(port: u16, request: &str) -> Response {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    Response {
        status: head[9..12].parse().unwrap(),
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

impl Server {
    fn request(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Response {
        let mut request = format!("{method} {path} HTTP/1.1\r\n");
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
            request += &format!("Host: 127.0.0.1:{}\r\n", self.port);
        }
        for (k, v) in headers {
            request += &format!("{k}: {v}\r\n");
        }
        request += &format!("Content-Length: {}\r\n\r\n{body}", body.len());
        raw(self.port, &request)
    }

    fn get(&self, path: &str) -> Response {
        self.request("GET", path, &[("X-Shiki-Token", &self.token)], "")
    }

    fn post(&self, path: &str, body: Value) -> Response {
        self.request(
            "POST",
            path,
            &[
                ("X-Shiki-Token", &self.token),
                ("Content-Type", "application/json"),
            ],
            &body.to_string(),
        )
    }

    fn ok(&self, path: &str, body: Value) -> Value {
        let r = self.post(path, body);
        assert_eq!(r.status, 200, "{}", r.body);
        r.json()
    }
}

fn cell<'a>(state: &'a Value, name: &str) -> &'a Value {
    state["cells"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no cell {name} in {state}"))
}

fn statuses(state: &Value) -> Vec<(String, String)> {
    state["cells"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap().to_owned(),
                c["status"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

const BOOK: &str = "//! # Demo\n//! Widgets *drive* cells.\n\nimport std.ui as ui\n\n// note kept with the cell\n/// The frequency.\nfn freq() -> Int { ui.slider(\"Frequency\", 1, 100, 10) }\n\nfn double() -> Int { freq() * 2 }\n\nfn label() -> String { ui.select(\"Unit\", [\"Hz\", \"kHz\"], \"Hz\") }\n\nfn unrelated() -> Int { 7 }\n";

#[test]
fn serve_edits_saves_and_reloads_external_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.shiki");
    fs::write(&path, BOOK).unwrap();
    let server = serve(dir.path(), "book.shiki", &[]);
    let state = server.get("/api/state").json();
    assert_eq!(state["source"], BOOK);
    assert_eq!(state["dirty"], false);
    let kinds: Vec<_> = state["segments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["markdown", "code", "cell", "cell", "cell", "cell"]);
    assert_eq!(
        state["segments"][0]["markdown"],
        "# Demo\nWidgets *drive* cells."
    );
    assert_eq!(state["segments"][2]["doc"], "The frequency.");
    assert_eq!(cell(&state, "double")["value"], "20");

    // Replace one cell: only it is recomputed.
    let state = server.ok(
        "/api/edit",
        json!({"op":"replace","index":3,"text":"fn double() -> Int { freq() * 3 }\n\n"}),
    );
    assert_eq!(cell(&state, "double")["value"], "30");
    assert_eq!(cell(&state, "double")["status"], "computed");
    assert_eq!(cell(&state, "unrelated")["status"], "cached");
    assert_eq!(state["dirty"], true);
    // Insert, move and delete keep every other byte.
    let state = server.ok(
        "/api/edit",
        json!({"op":"insert","index":6,"text":"fn added() -> Int { double() + 1 }"}),
    );
    assert_eq!(cell(&state, "added")["value"], "31");
    let state = server.ok("/api/edit", json!({"op":"move","from":6,"to":2}));
    assert_eq!(state["segments"][2]["name"], "added");
    let state = server.ok("/api/edit", json!({"op":"delete","index":6}));
    assert!(
        state["cells"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["name"] != "unrelated")
    );
    assert_eq!(
        server
            .post("/api/edit", json!({"op":"delete","index":99}))
            .status,
        400
    );
    // A syntax error keeps the working copy and the previous results.
    let broken = server.ok(
        "/api/edit",
        json!({"op":"replace","index":3,"text":"fn freq() -> Int { \n"}),
    );
    assert!(broken["error"].is_string());
    assert_eq!(cell(&broken, "double")["value"], "30");
    let fixed = server.ok(
        "/api/edit",
        json!({"op":"replace","index":3,"text":"// note kept with the cell\n/// The frequency.\nfn freq() -> Int { ui.slider(\"Frequency\", 1, 100, 10) }\n\n"}),
    );
    assert!(fixed["error"].is_null(), "{fixed}");

    let saved = server.ok("/api/save", json!({}));
    assert_eq!(saved["dirty"], false);
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(text, fixed["source"].as_str().unwrap());
    assert_eq!(
        text,
        "//! # Demo\n//! Widgets *drive* cells.\n\nimport std.ui as ui\n\nfn added() -> Int { double() + 1 }\n\n// note kept with the cell\n/// The frequency.\nfn freq() -> Int { ui.slider(\"Frequency\", 1, 100, 10) }\n\nfn double() -> Int { freq() * 3 }\n\nfn label() -> String { ui.select(\"Unit\", [\"Hz\", \"kHz\"], \"Hz\") }\n\n"
    );
    assert_eq!(server.get("/api/poll").json()["changed"], false);

    // An external edit without local changes reloads.
    fs::write(
        &path,
        "fn base() -> Int { 5 }\nfn twice() -> Int { base() * 2 }\n",
    )
    .unwrap();
    let polled = server.get("/api/poll").json();
    assert_eq!(polled["changed"], true);
    assert_eq!(cell(&polled, "twice")["value"], "10");
    assert_eq!(polled["conflict"], false);

    // With unsaved edits it is a conflict: saving needs force or a reload.
    server.ok(
        "/api/edit",
        json!({"op":"replace","index":0,"text":"fn base() -> Int { 6 }\n"}),
    );
    fs::write(
        &path,
        "fn base() -> Int { 9 }\nfn twice() -> Int { base() * 2 }\n",
    )
    .unwrap();
    let polled = server.get("/api/poll").json();
    assert_eq!(polled["conflict"], true);
    assert_eq!(cell(&polled, "twice")["value"], "12");
    assert_eq!(server.post("/api/save", json!({})).status, 409);
    let reloaded = server.ok("/api/reload", json!({}));
    assert_eq!(cell(&reloaded, "twice")["value"], "18");
    assert_eq!(reloaded["conflict"], false);
    assert_eq!(reloaded["dirty"], false);
}

#[test]
fn widgets_recompute_only_dependents_and_reuse_the_content_cache() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("book.shiki"), BOOK).unwrap();
    let server = serve(dir.path(), "book.shiki", &[]);
    let state = server.get("/api/state").json();
    let widget = &cell(&state, "freq")["widgets"][0];
    assert_eq!(
        (
            &widget["kind"],
            &widget["min"],
            &widget["max"],
            &widget["value"]
        ),
        (&json!("slider"), &json!(1.0), &json!(100.0), &json!(10))
    );
    assert_eq!(
        cell(&state, "label")["widgets"][0]["options"],
        json!(["Hz", "kHz"])
    );
    let misses = state["cache"]["misses"].as_u64().unwrap();

    let moved = server.ok(
        "/api/widget",
        json!({"cell":"freq","label":"Frequency","value":33}),
    );
    assert_eq!(cell(&moved, "freq")["value"], "33");
    assert_eq!(cell(&moved, "freq")["widgets"][0]["value"], 33);
    assert_eq!(cell(&moved, "double")["value"], "66");
    let mut s = statuses(&moved);
    s.sort();
    assert_eq!(
        s,
        [
            ("double".into(), "computed".into()),
            ("freq".into(), "computed".into()),
            ("label".into(), "cached".into()),
            ("unrelated".into(), "cached".into()),
        ]
    );
    assert_eq!(moved["cache"]["misses"].as_u64().unwrap(), misses + 2);

    // Back to the earlier value: every cell is a content-addressed hit.
    let back = server.ok(
        "/api/widget",
        json!({"cell":"freq","label":"Frequency","value":10}),
    );
    assert!(statuses(&back).iter().all(|(_, s)| s == "cached"), "{back}");
    assert_eq!(cell(&back, "double")["value"], "20");
    assert_eq!(back["cache"]["misses"], moved["cache"]["misses"]);
    assert!(back["cache"]["hits"].as_u64() > moved["cache"]["hits"].as_u64());

    let chosen = server.ok(
        "/api/widget",
        json!({"cell":"label","label":"Unit","value":"kHz"}),
    );
    assert_eq!(cell(&chosen, "label")["value"], "kHz");
    for bad in [
        json!({"cell":"freq","label":"Frequency","value":101}),
        json!({"cell":"freq","label":"Frequency","value":"12"}),
        json!({"cell":"label","label":"Unit","value":"MHz"}),
        json!({"cell":"freq","label":"Missing","value":3}),
    ] {
        assert_eq!(server.post("/api/widget", bad).status, 400);
    }
}

#[test]
fn serve_rejects_untrusted_requests_and_never_embeds_notebook_data() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("book.shiki"), BOOK).unwrap();
    let server = serve(dir.path(), "book.shiki", &[]);
    let port = server.port;
    let token = server.token.clone();
    assert_eq!(server.request("GET", "/api/state", &[], "").status, 403);
    let wrong = "0".repeat(64);
    assert_eq!(
        server
            .request("GET", "/api/state", &[("X-Shiki-Token", &wrong)], "")
            .status,
        403
    );
    let rebound = server.request(
        "GET",
        "/api/state",
        &[("Host", "attacker.example:80"), ("X-Shiki-Token", &token)],
        "",
    );
    assert_eq!(rebound.status, 421);
    let cross = server.request(
        "GET",
        "/api/state",
        &[
            ("Origin", "http://attacker.example"),
            ("X-Shiki-Token", &token),
        ],
        "",
    );
    assert_eq!(cross.status, 403);
    let form = server.request(
        "POST",
        "/api/save",
        &[
            ("X-Shiki-Token", &token),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        "a=b",
    );
    assert_eq!(form.status, 415);
    let same_origin = server.request(
        "GET",
        "/api/state",
        &[
            ("Origin", &format!("http://127.0.0.1:{port}")),
            ("X-Shiki-Token", &token),
        ],
        "",
    );
    assert_eq!(same_origin.status, 200);
    assert_eq!(server.request("GET", "/", &[], "").status, 403);
    assert_eq!(
        server
            .request("GET", &format!("/?token={wrong}"), &[], "")
            .status,
        403
    );
    let page = server.request("GET", &format!("/?token={token}"), &[], "");
    assert_eq!(page.status, 200);
    assert!(
        page.head
            .contains("Content-Security-Policy: default-src 'none'; script-src 'nonce-")
    );
    assert!(page.head.contains("Referrer-Policy: no-referrer"));
    assert!(page.head.contains("Cache-Control: no-store"));
    // The page fetches state through the token-checked API; no cell text,
    // value or file name is interpolated into its HTML.
    assert!(!page.body.contains("Frequency") && !page.body.contains("book.shiki"));
    assert_eq!(page.body.matches("<script").count(), 1);
    assert!(page.body.contains("renderMarkdown") && page.body.contains("startNotebook"));
    let oversized = server.request(
        "POST",
        "/api/run",
        &[
            ("X-Shiki-Token", &token),
            ("Content-Type", "application/json"),
            ("Content-Length", "999999999"),
        ],
        "",
    );
    assert!(
        matches!(oversized.status, 413 | 400),
        "{}",
        oversized.status
    );
    // Without the token a large body is refused before any of it is read.
    let started = Instant::now();
    let unauthenticated = raw(
        port,
        &format!(
            "POST /api/run HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 8000000\r\n\r\n"
        ),
    );
    assert_eq!(unauthenticated.status, 403);
    assert!(started.elapsed() < Duration::from_secs(5));
    // Ambiguous framing and repeated security headers are rejected.
    for (request, status) in [
        (
            format!(
                "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nHost: attacker.example\r\nX-Shiki-Token: {token}\r\n\r\n"
            ),
            400,
        ),
        (
            format!(
                "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Shiki-Token: {wrong}\r\nX-Shiki-Token: {token}\r\n\r\n"
            ),
            400,
        ),
        (
            format!(
                "POST /api/run HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Shiki-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nContent-Length: 40\r\n\r\n{{}}"
            ),
            400,
        ),
        (
            format!(
                "POST /api/run HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Shiki-Token: {token}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{{}}\r\n0\r\n\r\n"
            ),
            501,
        ),
        (
            format!(
                "POST /api/run HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Shiki-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: +2\r\n\r\n{{}}"
            ),
            400,
        ),
        (
            format!(
                "PUT /api/run HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Shiki-Token: {token}\r\n\r\n"
            ),
            405,
        ),
        (
            format!(
                "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Shiki-Token: {token}\r\nContent-Length: 2\r\n\r\n{{}}"
            ),
            400,
        ),
    ] {
        let reply = raw(port, &request);
        assert_eq!(reply.status, status, "{request}: {}", reply.body);
    }
    let ipv6 = server.request(
        "GET",
        "/api/state",
        &[
            ("Origin", &format!("http://[::1]:{port}")),
            ("X-Shiki-Token", &token),
        ],
        "",
    );
    assert_eq!(ipv6.status, 200);
    let padding = "a".repeat(20_000);
    let huge = server.request(
        "GET",
        "/api/state",
        &[("X-Pad", &padding), ("X-Shiki-Token", &token)],
        "",
    );
    assert_eq!(huge.status, 431);
}

#[test]
fn app_mode_hides_code_and_is_read_only_but_keeps_widgets() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.shiki");
    fs::write(&path, BOOK).unwrap();
    let server = serve(dir.path(), "book.shiki", &["--app"]);
    let state = server.get("/api/state").json();
    assert_eq!(state["app"], true);
    assert!(state.get("source").is_none());
    assert!(
        state["segments"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s.get("text").is_none())
    );
    for (route, body) in [
        ("/api/edit", json!({"op":"delete","index":0})),
        ("/api/save", json!({})),
        ("/api/approve", json!({"cell":"freq","approved":true})),
        ("/api/source", json!({"source":"fn x() -> Int { 1 }"})),
        ("/api/reload", json!({})),
    ] {
        assert_eq!(server.post(route, body).status, 403, "{route}");
    }
    // Viewers may rerun, but not force effects to repeat.
    assert_eq!(server.post("/api/run", json!({"force":true})).status, 403);
    server.ok("/api/run", json!({}));
    let moved = server.ok(
        "/api/widget",
        json!({"cell":"freq","label":"Frequency","value":50}),
    );
    assert_eq!(cell(&moved, "double")["value"], "100");
    assert_eq!(fs::read_to_string(&path).unwrap(), BOOK);
}

#[test]
fn effectful_cells_need_approval_and_the_policy() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("data")).unwrap();
    fs::write(dir.path().join("data/in.txt"), "hello file\n").unwrap();
    fs::write(dir.path().join("secret.txt"), "secret\n").unwrap();
    fs::write(dir.path().join("policy.json"), r#"{"read_root":"data"}"#).unwrap();
    let book = "async fn text() -> String effects { Async, FileSystem } {\n  match await Fs.read_text(\"in.txt\") {\n    Ok(t) => t,\n    Err(e) => \"denied: \" + e,\n  }\n}\n\nasync fn size() -> Int effects { Async, FileSystem } { (await text()).len() }\n\nasync fn twice() -> Int effects { Async } { 2 * 21 }\n";
    fs::write(dir.path().join("book.shiki"), book).unwrap();
    let run = |flags: &[&str]| {
        let out = Command::new(SHIKI)
            .current_dir(dir.path())
            .args(["notebook", "book.shiki"])
            .args(flags)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let unapproved = run(&[]);
    assert_eq!(cell(&unapproved, "text")["status"], "approval_required");
    assert_eq!(cell(&unapproved, "size")["status"], "blocked");
    // An Async-only cell has no host access: no approval, cached as pure.
    assert_eq!(cell(&unapproved, "twice")["value"], "42");
    assert_eq!(cell(&unapproved, "twice")["requiresApproval"], false);
    let denied = run(&["--approve", "text"]);
    assert_eq!(
        cell(&denied, "text")["value"],
        "denied: permission denied: Fs.read_text"
    );
    let granted = run(&[
        "--approve",
        "text",
        "--approve",
        "size",
        "--policy",
        "policy.json",
    ]);
    assert_eq!(cell(&granted, "text")["value"], "hello file\n");
    assert_eq!(cell(&granted, "size")["value"], "11");

    // The policy root still bounds an approved cell.
    let escape = book.replace("\"in.txt\"", "\"../secret.txt\"");
    fs::write(dir.path().join("book.shiki"), &escape).unwrap();
    let escaped = run(&["--approve", "text", "--policy", "policy.json"]);
    assert!(
        cell(&escaped, "text")["value"]
            .as_str()
            .unwrap()
            .starts_with("denied")
    );
    fs::write(dir.path().join("book.shiki"), book).unwrap();

    // The server applies the same rules; the page can approve per session.
    let server = serve(dir.path(), "book.shiki", &["--policy", "policy.json"]);
    let state = server.get("/api/state").json();
    assert_eq!(cell(&state, "text")["status"], "approval_required");
    let approved = server.ok("/api/approve", json!({"cell":"text","approved":true}));
    assert_eq!(cell(&approved, "text")["value"], "hello file\n");
    assert_eq!(approved["approved"], json!(["text"]));
    assert!(
        !fs::read_to_string(dir.path().join("book.shiki"))
            .unwrap()
            .contains("approve")
    );
}

#[test]
fn ipynb_export_is_valid_nbformat_4() {
    let dir = tempfile::tempdir().unwrap();
    let book = format!(
        "{BOOK}\nfn table() -> String {{ ui.table([\"a\", \"<b>\"], [[\"1\", \"<script>x</script>\"]]).unwrap_or(\"\") }}\n\nfn picture() -> String {{ ui.svg(\"<svg xmlns='http://www.w3.org/2000/svg'/>\").unwrap_or(\"\") }}\n\nfn note() -> String {{ ui.markdown(\"**bold**\").unwrap_or(\"\") }}\n\nfn show() effects {{ Console }} {{ println(double()) }}\n\nfn broken() -> Int {{ [1][3] }}\n"
    );
    fs::write(dir.path().join("book.shiki"), &book).unwrap();
    let out = Command::new(SHIKI)
        .current_dir(dir.path())
        .args([
            "notebook",
            "book.shiki",
            "--ipynb",
            "--approve",
            "show",
            "-o",
            "book.ipynb",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let nb: Value =
        serde_json::from_str(&fs::read_to_string(dir.path().join("book.ipynb")).unwrap()).unwrap();
    // The required structure of the nbformat 4.5 schema.
    assert_eq!(nb["nbformat"], 4);
    assert_eq!(nb["nbformat_minor"], 5);
    assert_eq!(nb["metadata"]["kernelspec"]["name"], "shiki");
    assert_eq!(nb["metadata"]["language_info"]["name"], "shiki");
    let cells = nb["cells"].as_array().unwrap();
    let mut ids = std::collections::BTreeSet::new();
    let text = |v: &Value| -> String {
        match v {
            Value::String(s) => s.clone(),
            Value::Array(lines) => lines.iter().map(|l| l.as_str().unwrap()).collect(),
            _ => panic!("multiline text expected: {v}"),
        }
    };
    for c in cells {
        let id = c["id"].as_str().unwrap();
        assert!(
            (1..=64).contains(&id.len())
                && id
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || "-_".contains(ch))
        );
        assert!(ids.insert(id.to_owned()), "duplicate id {id}");
        assert!(c["metadata"].is_object());
        text(&c["source"]);
        match c["cell_type"].as_str().unwrap() {
            "markdown" => assert_eq!(c.as_object().unwrap().len(), 4),
            "code" => {
                assert!(c["execution_count"].is_null() || c["execution_count"].is_u64());
                for o in c["outputs"].as_array().unwrap() {
                    match o["output_type"].as_str().unwrap() {
                        "stream" => {
                            assert_eq!(o["name"], "stdout");
                            text(&o["text"]);
                        }
                        "execute_result" => {
                            assert_eq!(o["execution_count"], c["execution_count"]);
                            assert!(o["metadata"].is_object());
                            text(&o["data"]["text/plain"]);
                        }
                        "error" => {
                            assert!(o["ename"].is_string() && o["evalue"].is_string());
                            assert!(o["traceback"].is_array());
                        }
                        other => panic!("unexpected output {other}"),
                    }
                }
            }
            other => panic!("unexpected cell type {other}"),
        }
    }
    let code = |name: &str| {
        cells
            .iter()
            .find(|c| c["metadata"]["shiki"]["name"] == name)
            .unwrap()
    };
    assert_eq!(text(&cells[0]["source"]), "# Demo\nWidgets *drive* cells.");
    assert!(
        cells
            .iter()
            .any(|c| c["cell_type"] == "markdown" && text(&c["source"]) == "The frequency.")
    );
    // Documentation moves to the Markdown cell; plain comments stay in code.
    assert_eq!(
        text(&code("freq")["source"]),
        "// note kept with the cell\nfn freq() -> Int { ui.slider(\"Frequency\", 1, 100, 10) }"
    );
    assert_eq!(
        text(&code("double")["outputs"][0]["data"]["text/plain"]),
        "20"
    );
    let html = text(&code("table")["outputs"][0]["data"]["text/html"]);
    assert!(html.contains("<th>&lt;b&gt;</th>") && html.contains("&lt;script&gt;x&lt;/script&gt;"));
    assert!(!html.contains("<script>"));
    assert!(code("picture")["outputs"][0]["data"]["image/svg+xml"].is_array());
    assert_eq!(
        text(&code("note")["outputs"][0]["data"]["text/markdown"]),
        "**bold**"
    );
    assert_eq!(text(&code("show")["outputs"][0]["text"]), "20\n");
    assert_eq!(code("broken")["outputs"][0]["output_type"], "error");
    assert_eq!(code("broken")["metadata"]["shiki"]["status"], "error");
}

#[test]
fn html_export_and_renderer_do_not_interpret_markup() {
    let dir = tempfile::tempdir().unwrap();
    let book = "//! # Title <script>alert(1)</script>\n//! [x](javascript:alert(1)) <img src=x onerror=alert(1)>\n\nimport std.ui as ui\n\n/// <iframe src=x></iframe>\nfn evil() -> String { \"</script><img src=x onerror=alert(1)>\" }\n\nfn table() -> String { ui.table([\"<b>\"], [[\"<img src=x>\"]]).unwrap_or(\"\") }\n";
    fs::write(dir.path().join("book.shiki"), book).unwrap();
    let out = Command::new(SHIKI)
        .current_dir(dir.path())
        .args(["notebook", "book.shiki", "--html"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let html = String::from_utf8(out.stdout).unwrap();
    assert_eq!(html.matches("</script>").count(), 1);
    for markup in ["<img", "<iframe", "<script>alert"] {
        assert!(!html.contains(markup), "{markup}");
    }
    assert!(html.contains("renderNotebook") && html.contains("renderBook"));
    assert!(html.contains(r#"<meta name="referrer" content="no-referrer">"#));

    // Run the shipped renderer against a recording DOM when Node is present.
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("node not found; skipping the DOM renderer check");
        return;
    }
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/src/");
    let script = format!(
        "{}\n{}\n{}",
        fs::read_to_string(format!("{root}plot.mjs")).unwrap(),
        fs::read_to_string(format!("{root}notebook/ui.mjs")).unwrap(),
        r##"
const made = []
class El {
  constructor(tag) { this.tag = tag; this.kids = []; this.style = {}; this.attrs = {}; made.push(this) }
  append(...xs) { this.kids.push(...xs) }
  replaceChildren() { this.kids = [] }
  setAttribute(k, v) { this.attrs[k] = String(v) }
  set textContent(t) { this.kids = [{text: String(t)}] }
  get textContent() { return this.kids.map(k => k.text ?? k.textContent).join('') }
}
globalThis.document = {
  createElement: t => new El(t),
  createElementNS: (_, t) => new El(t),
  createTextNode: t => ({text: String(t)}),
}
const box = new El('div')
renderMarkdown(box, "# T <script>alert(1)</script>\n\n[x](javascript:alert(1)) [ok](https://example.com) <img src=x onerror=alert(1)>\n\n```\n<script>\n```\n- **b** _i_ `c`")
renderValue(box, '<svg onload="alert(1)"><script>alert(1)</script></svg>')
renderValue(box, JSON.stringify({shiki_table: 1, columns: ['<b>'], rows: [['<img src=x onerror=alert(1)>']]}))
renderValue(box, 'data:image/png;base64,AAAA')
renderValue(box, 'data:text/html;base64,AAAA')
const deep = new El('div')
renderMarkdown(deep, '>'.repeat(5000) + ' deep')
const quotes = made.filter(e => e.tag === 'blockquote').length
console.log(JSON.stringify({
  quotes,
  tags: [...new Set(made.map(e => e.tag))].sort(),
  hrefs: made.filter(e => e.tag === 'a').map(e => e.href),
  images: made.filter(e => e.tag === 'img').map(e => e.src.slice(0, 26)),
  text: box.textContent,
}))
"##
    );
    let file = dir.path().join("check.mjs");
    fs::write(&file, script).unwrap();
    let out = Command::new("node").arg(&file).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let tags: Vec<_> = report["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap())
        .collect();
    for forbidden in ["script", "iframe", "svg", "object", "embed", "style"] {
        assert!(!tags.contains(&forbidden), "{forbidden} in {tags:?}");
    }
    assert_eq!(report["hrefs"], json!(["https://example.com"]));
    assert_eq!(
        report["images"],
        json!(["data:image/svg+xml;charset", "data:image/png;base64,AAAA"])
    );
    let text = report["text"].as_str().unwrap();
    assert!(
        text.contains("<script>alert(1)</script>") && text.contains("<img src=x onerror=alert(1)>")
    );
    assert!(text.contains("data:text/html;base64,AAAA"));
    // Deeply nested quotes stop nesting instead of recursing per `>`.
    assert_eq!(report["quotes"], 8);
}

#[test]
fn notebooks_accept_4096_cells_and_reject_one_more() {
    let chain = |n: usize| {
        let mut src = String::from("fn c0() -> Int { 0 }\n");
        for i in 1..n {
            src += &format!("fn c{i}() -> Int {{ c{}() + 1 }}\n", i - 1);
        }
        src
    };
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("big.shiki"), chain(4096)).unwrap();
    let start = Instant::now();
    let out = Command::new(SHIKI)
        .current_dir(dir.path())
        .args(["notebook", "big.shiki"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["cells"].as_array().unwrap().len(), 4096);
    assert_eq!(cell(&report, "c4095")["value"], "4095");
    assert!(start.elapsed() < Duration::from_secs(60));
    fs::write(dir.path().join("big.shiki"), chain(4097)).unwrap();
    let out = Command::new(SHIKI)
        .current_dir(dir.path())
        .args(["notebook", "big.shiki"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("up to 4096 function cells"));
}

#[test]
fn notebooks_run_as_scripts_with_widget_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let book = format!("{BOOK}\nfn show() effects {{ Console }} {{ println(double()) }}\n");
    fs::write(dir.path().join("book.shiki"), book).unwrap();
    let out = Command::new(SHIKI)
        .current_dir(dir.path())
        .args(["run", "book.shiki"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "20\n");
    // A notebook with main runs main, as before.
    fs::write(
        dir.path().join("main.shiki"),
        format!("{BOOK}\nfn main() effects {{ Console }} {{ println(label()) }}\n"),
    )
    .unwrap();
    let out = Command::new(SHIKI)
        .current_dir(dir.path())
        .args(["run", "main.shiki"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "Hz\n");
    let run = |file: &str, text: &str| {
        fs::write(dir.path().join(file), text).unwrap();
        Command::new(SHIKI)
            .current_dir(dir.path())
            .args(["run", file])
            .output()
            .unwrap()
    };
    // Files that do not mark themselves as notebooks still report the
    // missing main instead of running their functions.
    for (file, text) in [
        ("lib.shiki", "fn f(x: Int) -> Int { x }\n"),
        (
            "script.shiki",
            "fn setup() effects { Console } { println(\"ran\") }\n",
        ),
        (
            "module.shiki",
            "module tool\n//! # Not a notebook\nimport std.ui as ui\nfn knob() -> Int { ui.slider(\"k\", 0, 9, 1) }\n",
        ),
    ] {
        let out = run(file, text);
        assert!(!out.status.success(), "{file}");
        assert!(out.stdout.is_empty(), "{file}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("SHK-N001"),
            "{file}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    // Every function in the file is a cell, even two on one line.
    let out = run(
        "line.shiki",
        "//! # Two cells\nfn a() effects { Console } { println(\"a\") } fn b() effects { Console } { println(\"b\") }\n",
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "a\nb\n");
    // A failing cell fails the run.
    let out = run(
        "fail.shiki",
        "//! # Fails\nfn bad() -> Int { [1][5] }\nfn after() -> Int { bad() + 1 }\n",
    );
    assert!(!out.status.success());
}

#[test]
fn save_refuses_unseen_disk_changes_and_never_writes_through_links() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.shiki");
    fs::write(&path, BOOK).unwrap();
    let server = serve(dir.path(), "book.shiki", &[]);
    server.ok(
        "/api/edit",
        json!({"op":"replace","index":5,"text":"fn unrelated() -> Int { 8 }\n"}),
    );
    // Changed on disk after the last poll: the save must not overwrite it.
    let theirs = format!("{BOOK}fn theirs() -> Int {{ 1 }}\n");
    fs::write(&path, &theirs).unwrap();
    let refused = server.post("/api/save", json!({}));
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert_eq!(fs::read_to_string(&path).unwrap(), theirs);
    assert_eq!(server.get("/api/state").json()["conflict"], true);
    // Forcing replaces the file in one step and keeps its permissions.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    }
    let saved = server.ok("/api/save", json!({"force": true}));
    assert_eq!(saved["dirty"], false);
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("fn unrelated() -> Int { 8 }") && !text.contains("theirs"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n != "book.shiki")
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    // A link swapped in for the notebook is never written through.
    #[cfg(unix)]
    {
        let target = dir.path().join("elsewhere.txt");
        fs::write(&target, "keep me").unwrap();
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        server.ok(
            "/api/edit",
            json!({"op":"replace","index":5,"text":"fn unrelated() -> Int { 9 }\n"}),
        );
        let linked = server.post("/api/save", json!({"force": true}));
        assert_eq!(linked.status, 500, "{}", linked.body);
        assert_eq!(fs::read_to_string(&target).unwrap(), "keep me");
        assert!(
            fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
}

#[test]
fn rejected_edits_leave_the_working_copy_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("book.shiki"), BOOK).unwrap();
    let server = serve(dir.path(), "book.shiki", &[]);
    let before = server.get("/api/state").json();
    // Each piece fits, but together they exceed the 4 MiB notebook limit.
    let big = format!("// {}\n", "x".repeat((4 << 20) - 4));
    for op in [
        json!({"op":"insert","index":1,"text":big}),
        json!({"op":"replace","index":1,"text":big}),
    ] {
        let r = server.post("/api/edit", op);
        assert_eq!(r.status, 400, "{}", r.body);
    }
    let after = server.get("/api/state").json();
    assert_eq!(after["source"], before["source"]);
    assert_eq!(after["segments"], before["segments"]);
    assert_eq!(after["dirty"], false);
}

#[test]
fn forced_runs_replace_the_remembered_effect_run() {
    let dir = tempfile::tempdir().unwrap();
    let book = "import std.time as time\n\nasync fn t() -> Int effects { Async, Clock } {\n  (await time.monotonic_nanos()).unwrap_or(0)\n}\n\nfn other() -> Int { 1 }\n";
    fs::write(dir.path().join("book.shiki"), book).unwrap();
    let server = serve(dir.path(), "book.shiki", &["--approve", "t"]);
    let first = cell(&server.get("/api/state").json(), "t")["value"].clone();
    let again = server.ok("/api/run", json!({}));
    assert_eq!(cell(&again, "t")["status"], "cached");
    assert_eq!(cell(&again, "t")["value"], first);
    let forced = server.ok("/api/run", json!({"force": true}));
    assert_eq!(cell(&forced, "t")["status"], "computed");
    let value = cell(&forced, "t")["value"].clone();
    assert_ne!(value, first);
    // An unrelated edit reuses the forced run, not the one before it.
    let edited = server.ok(
        "/api/edit",
        json!({"op":"replace","index":2,"text":"fn other() -> Int { 2 }\n"}),
    );
    assert_eq!(cell(&edited, "t")["status"], "cached");
    assert_eq!(cell(&edited, "t")["value"], value);
}

#[test]
fn widgets_with_invalid_bounds_get_no_control() {
    let dir = tempfile::tempdir().unwrap();
    let book = "import std.ui as ui\nfn a() -> Int { ui.slider(\"s\", 10, 1, 5) }\nfn b() -> F64 { ui.range(\"r\", 0.0, 1.0, 0.0, 0.5) }\nfn c() -> F64 { ui.range(\"n\", 0.0 / 0.0, 1.0, 0.1, 0.5) }\nfn d() -> Int { ui.slider(\"ok\", -9223372036854775807, 9223372036854775807, 3) }\n";
    fs::write(dir.path().join("book.shiki"), book).unwrap();
    let server = serve(dir.path(), "book.shiki", &[]);
    let state = server.get("/api/state").json();
    for name in ["a", "b", "c"] {
        assert_eq!(cell(&state, name)["status"], "computed", "{name}");
        assert!(cell(&state, name).get("widgets").is_none(), "{name}");
    }
    assert_eq!(cell(&state, "a")["value"], "5");
    let r = server.post("/api/widget", json!({"cell":"a","label":"s","value":7}));
    assert_eq!(r.status, 400);
    // Wide Int bounds are compared exactly, not through F64.
    let moved = server.ok(
        "/api/widget",
        json!({"cell":"d","label":"ok","value":9223372036854775807i64}),
    );
    assert_eq!(cell(&moved, "d")["value"], "9223372036854775807");
}

#[test]
fn top_level_const_changes_invalidate_cached_cells() {
    let dir = tempfile::tempdir().unwrap();
    let book = "const Limit: Int = 1\n\nfn answer() -> Int {\n  Limit\n}\n";
    fs::write(dir.path().join("book.shiki"), book).unwrap();
    let server = serve(dir.path(), "book.shiki", &[]);
    let initial = server.get("/api/state").json();
    assert_eq!(cell(&initial, "answer")["status"], "computed");
    assert_eq!(cell(&initial, "answer")["value"], "1");

    // Changing only the top-level const initializer must miss the cache and recompute `answer`.
    let updated = server.ok(
        "/api/edit",
        json!({"op":"replace","index":0,"text":"const Limit: Int = 2\n\n"}),
    );
    assert_eq!(cell(&updated, "answer")["status"], "computed");
    assert_eq!(cell(&updated, "answer")["value"], "2");
}

#[test]
fn poll_with_unsaved_client_drafts_flags_conflict_without_reloading() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.shiki");
    fs::write(&path, "fn a() -> Int { 1 }\n").unwrap();
    let server = serve(dir.path(), "book.shiki", &[]);
    let initial = server.get("/api/state").json();
    assert_eq!(cell(&initial, "a")["value"], "1");

    // External edit on disk while the browser holds an unsubmitted textarea draft.
    fs::write(&path, "fn a() -> Int { 99 }\n").unwrap();
    let polled = server.get("/api/poll?unsaved=1").json();
    assert_eq!(polled["changed"], true);
    assert_eq!(polled["conflict"], true);
    assert_eq!(cell(&polled, "a")["value"], "1");
    assert_eq!(polled["source"], "fn a() -> Int { 1 }\n");

    // Reloading explicitly picks up the disk version and clears the conflict.
    let reloaded = server.ok("/api/reload", json!({}));
    assert_eq!(reloaded["conflict"], false);
    assert_eq!(cell(&reloaded, "a")["value"], "99");
}

#[test]
fn ui_preserves_unsubmitted_editor_drafts_across_external_poll() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("node not found; skipping the notebook UI draft check");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/src/");
    let script = format!(
        "{}\n{}\n{}",
        fs::read_to_string(format!("{root}plot.mjs")).unwrap(),
        fs::read_to_string(format!("{root}notebook/ui.mjs")).unwrap(),
        r##"
class El {
  constructor(tag) {
    this.tag = tag; this.kids = []; this.style = {}; this.attrs = {};
    this.dataset = {}; this.classList = { add() {} }; this.hidden = false;
    this.selectionStart = 0; this.selectionEnd = 0;
  }
  append(...xs) { this.kids.push(...xs) }
  replaceChildren() { this.kids = [] }
  setAttribute(k, v) { this.attrs[k] = String(v) }
  focus() { globalThis.document.activeElement = this }
  setSelectionRange(a, b) { this.selectionStart = a; this.selectionEnd = b }
  set textContent(t) { this.kids = [{text: String(t)}] }
  get textContent() { return this.kids.map(k => k.text ?? k.textContent).join('') }
  findAll(pred, out = []) {
    if (pred(this)) out.push(this)
    for (const k of this.kids) if (k instanceof El) k.findAll(pred, out)
    return out
  }
}
globalThis.document = {
  title: '', activeElement: null,
  createElement: t => new El(t),
  createElementNS: (_, t) => new El(t),
  createTextNode: t => ({text: String(t)}),
}
globalThis.history = { replaceState() {} }
globalThis.location = { pathname: '/' }
globalThis.addEventListener = () => {}
let pollFn = null
globalThis.setInterval = fn => { pollFn = fn; return 1 }

const calls = []
const baseState = {
  file: 'book.shiki', dirty: false, conflict: false, error: null,
  cache: {hits: 0, misses: 1}, approved: [],
  segments: [
    {kind: 'cell', name: 'a', text: 'fn a() -> Int { 1 }\n'},
    {kind: 'cell', name: 'b', text: 'fn b() -> Int { 2 }\n'},
  ],
  cells: [
    {name: 'a', status: 'computed', value: '1'},
    {name: 'b', status: 'computed', value: '2'},
  ],
}
let pollResponse = {changed: false}
globalThis.fetch = async (path, opts) => {
  calls.push({method: opts.method, path})
  if (path === '/api/state') return {ok: true, json: async () => structuredClone(baseState)}
  if (path.startsWith('/api/poll')) return {ok: true, json: async () => structuredClone(pollResponse)}
  if (path === '/api/reload') {
    const reloaded = structuredClone(baseState)
    reloaded.segments[0].text = 'fn a() -> Int { 77 }\n'
    return {ok: true, json: async () => reloaded}
  }
  return {ok: true, json: async () => structuredClone(baseState)}
}

const root = new El('div')
startNotebook(root, {token: 'tok', app: false})
await new Promise(r => setTimeout(r, 10))

// User types into cell `a` without triggering `change`.
let areas = root.findAll(e => e.tag === 'textarea')
areas[0].focus()
areas[0].value = 'fn a() -> Int { 42 }\n'
areas[0].setSelectionRange(16, 18)

// Simulate an in-flight poll that returns updated segments from disk (including cell `a` changed).
pollResponse = structuredClone(baseState)
pollResponse.changed = true
pollResponse.segments[0].text = 'fn a() -> Int { 77 }\n'
pollResponse.segments[1].text = 'fn b() -> Int { 88 }\n'
await pollFn()

areas = root.findAll(e => e.tag === 'textarea')
const banners = root.findAll(e => e.className === 'nb-banner')
const reloadBtn = root.findAll(e => e.tag === 'button' && e.textContent === 'Reload from disk')[0]
const kept = {
  pollPath: calls[calls.length - 1].path,
  aValue: areas[0].value,
  bValue: areas[1].value,
  focusedIndex: document.activeElement?.dataset?.index,
  selection: [areas[0].selectionStart, areas[0].selectionEnd],
  conflictVisible: !banners[1].hidden,
}

// Explicit Reload from disk discards the draft.
reloadBtn.onclick()
await new Promise(r => setTimeout(r, 10))
areas = root.findAll(e => e.tag === 'textarea')
kept.afterReload = areas[0].value
console.log(JSON.stringify(kept))
"##
    );
    let file = dir.path().join("drafts.mjs");
    fs::write(&file, script).unwrap();
    let out = Command::new("node").arg(&file).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["pollPath"], "/api/poll?unsaved=1");
    assert_eq!(report["aValue"], "fn a() -> Int { 42 }\n");
    assert_eq!(report["bValue"], "fn b() -> Int { 88 }\n");
    assert_eq!(report["focusedIndex"], "0");
    assert_eq!(report["selection"], json!([16, 18]));
    assert_eq!(report["conflictVisible"], true);
    assert_eq!(report["afterReload"], "fn a() -> Int { 77 }\n");
}
