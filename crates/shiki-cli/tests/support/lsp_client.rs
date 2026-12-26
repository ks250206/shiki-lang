use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use url::Url;

const CLI: &str = env!("CARGO_BIN_EXE_shiki");
const WAIT: Duration = Duration::from_secs(15);

fn stage2() -> Option<PathBuf> {
    env::var_os("SHIKI_TEST_STAGE2")
        .or_else(|| env::var_os("SHIKI_STAGE2_BIN"))
        .map(PathBuf::from)
        .or_else(|| cfg!(shiki_embedded_stage2).then(|| PathBuf::from(CLI)))
        .map(|p| p.canonicalize().unwrap())
}

fn frame(msg: &Value) -> Vec<u8> {
    let body = msg.to_string();
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

fn read(input: &mut impl BufRead) -> Option<Value> {
    let mut line = String::new();
    if input.read_line(&mut line).unwrap() == 0 {
        return None;
    }
    let size = line
        .strip_prefix("Content-Length: ")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    input.read_line(&mut line).unwrap();
    let mut body = vec![0; size];
    input.read_exact(&mut body).unwrap();
    Some(serde_json::from_slice(&body).unwrap())
}

struct Client {
    child: Child,
    rx: mpsc::Receiver<Value>,
    dir: tempfile::TempDir,
    uri: String,
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Client {
    fn defaults(binary: &Path) -> Self {
        Self::configured(Some(binary), None, false)
    }
    fn configured(binary: Option<&Path>, settings: Option<(u64, u64)>, stage0: bool) -> Self {
        Self::initialize(binary, settings, stage0, |_| json!({}))
    }
    fn initialize(
        binary: Option<&Path>,
        settings: Option<(u64, u64)>,
        stage0: bool,
        params: impl FnOnce(&Path) -> Value,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let params = params(root);
        let mock = root.join(format!("mock{}", env::consts::EXE_SUFFIX));
        if binary.is_none() {
            assert!(
                Command::new("rustc")
                    .args(["--edition=2024", "tests/fixtures/lsp_worker.rs", "-o"])
                    .arg(&mock)
                    .status()
                    .unwrap()
                    .success()
            );
            // First launch of a freshly linked executable can be slow on
            // macOS. Exercise startup before the short fault-injection
            // deadlines, with EOF so the mock cannot record a request.
            #[cfg(target_os = "macos")]
            assert!(
                Command::new(&mock)
                    .args(["analysis", "--worker"])
                    .current_dir(root)
                    .env("SHIKI_STAGE2_OFFLINE", "1")
                    .env("SHIKI_NO_CACHE", "1")
                    .stdin(Stdio::null())
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let mut cmd = Command::new(CLI);
        cmd.args(["lsp", "--stdio"])
            .current_dir(root)
            .env_remove("SHIKI_FRONTEND")
            .env("SHIKI_STAGE2_BIN", binary.unwrap_or(&mock))
            .env_remove("SHIKI_LSP_DEBOUNCE_MS")
            .env_remove("SHIKI_LSP_CANCEL_MS")
            .env_remove("SHIKI_LSP_TIMEOUT_MS");
        if stage0 {
            cmd.args(["--frontend", "stage0"]);
        }
        if let Some((debounce, grace)) = settings {
            cmd.env("SHIKI_LSP_DEBOUNCE_MS", debounce.to_string())
                .env("SHIKI_LSP_CANCEL_MS", grace.to_string());
            if binary.is_none() {
                cmd.env("SHIKI_LSP_TIMEOUT_MS", "1200");
            }
        }
        let mut child = cmd
            .env("SHIKI_CACHE_DIR", root.join("cache"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let mut input = BufReader::new(child.stdout.take().unwrap());
        thread::spawn(move || {
            while let Some(msg) = read(&mut input) {
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
        let uri = Url::from_file_path(root.join("src/main.shiki"))
            .unwrap()
            .to_string();
        let mut client = Self {
            child,
            rx,
            dir,
            uri,
        };
        client.send(json!({"id":0,"method":"initialize","params":params}));
        assert_eq!(client.next()["id"], 0);
        client
    }

    fn send(&mut self, mut msg: Value) {
        msg["jsonrpc"] = json!("2.0");
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(&frame(&msg))
            .unwrap();
    }
    fn next(&self) -> Value {
        self.rx.recv_timeout(WAIT).expect("LSP reply")
    }
    fn open(&mut self, text: &str) {
        self.send(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":self.uri,"text":text,"version":1}}}));
    }
    fn change(&mut self, version: i64, text: &str) {
        self.send(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":self.uri,"version":version},"contentChanges":[{"text":text}]}}));
    }
    fn save(&mut self) {
        self.send(
            json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":self.uri}}}),
        );
    }
    fn request(&mut self, id: i64, method: &str, line: u32, character: u32) {
        self.send(json!({"id":id,"method":format!("textDocument/{method}"),"params":{"textDocument":{"uri":self.uri},"position":{"line":line,"character":character}}}));
    }
    fn report(&self, version: i64) -> Value {
        let msg = self.next();
        assert_eq!(msg["method"], "textDocument/publishDiagnostics", "{msg}");
        assert_eq!(msg["params"]["version"], version, "{msg}");
        msg["params"].clone()
    }
    fn finish(mut self) {
        self.send(json!({"method":"shutdown","id":99,"params":null}));
        let msg = self.next();
        assert_eq!(msg["id"], 99, "{msg}");
        self.send(json!({"method":"exit"}));
        self.child.stdin.take();
        let start = Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < WAIT);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(self.child.wait().unwrap().success());
    }
}

fn locked_project(root: &Path) -> PathBuf {
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("shiki.toml"),
        "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2026'\n",
    )
    .unwrap();
    fs::write(root.join("src/main.shiki"), "fn main() {}\n").unwrap();
    lock_project(root)
}

fn lock_project(root: &Path) -> PathBuf {
    assert!(
        Command::new(CLI)
            .current_dir(root)
            .arg("lock")
            .status()
            .unwrap()
            .success()
    );
    root.join("shiki.lock")
}
