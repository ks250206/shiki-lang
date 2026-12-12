//! Host operations for the native interpreter. An effect annotation never grants access.
use crate::{codec::Shape, value::Value};
mod ai;
mod database;
mod files;
mod gc;
mod network;
mod structured;
mod sync;
mod web;
use files::Files;
use serde::Deserialize;
use shiki_syntax::{Fallible, Literal, Span};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const LIMIT: usize = 65536;
type Error = Box<dyn std::error::Error>;
type Result<T> = std::result::Result<T, Error>;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    read_root: Option<PathBuf>,
    create_root: Option<PathBuf>,
    #[serde(skip)]
    files: Files,
    #[serde(skip)]
    arguments: Vec<String>,
    environment: Vec<String>,
    random: bool,
    #[serde(skip)]
    input: Option<String>,
    #[serde(skip)]
    stderr: bool,
    network: Vec<SocketAddr>,
    dns: Vec<String>,
    listen: Vec<SocketAddr>,
    tls: Vec<network::Endpoint>,
    tls_listen: Vec<network::Identity>,
    ai: Option<Ai>,
    ai_embed: Option<Ai>,
    ai_rerank: Option<Ai>,
    ai_stream: Option<ai::Streaming>,
    ai_tools: Option<ai::Tools>,
    processes: Vec<Vec<String>>,
    sqlite: bool,
    database: Option<database::Database>,
    c_abs: bool,
    wit: Option<PathBuf>,
}

#[derive(Clone, Default)]
pub(super) struct Control {
    pub profile: Option<crate::eval::Profile>,
    pub debugger: Option<crate::eval::Debugger>,
    pub ready: Arc<tokio::sync::Notify>,
    pub groups: Vec<(Arc<OnceLock<Instant>>, usize)>,
    pub deadlines: Vec<Deadline>,
    pub cleaning: Option<Cleanup>,
}

// Cancellation belongs to the timeout or task group, not to any particular
// defer. Workers and host callbacks observe the same first cancellation.
#[derive(Clone)]
pub(super) struct Deadline {
    end: Instant,
    since: Arc<OnceLock<Instant>>,
}

impl Deadline {
    pub fn new(end: Instant) -> Self {
        Self {
            end,
            since: Default::default(),
        }
    }
}

#[derive(Clone)]
pub(super) struct Cleanup {
    outer_groups: usize,
    outer_deadlines: usize,
}

impl Control {
    /// Shield only scopes already active on entry. Nested cleanups share
    /// this boundary, and deadlines created inside it still interrupt.
    pub fn begin_cleanup(&mut self) -> bool {
        if self.cleaning.is_some() || self.deadlines.is_empty() && self.groups.is_empty() {
            return false;
        }
        self.cleaning = Some(Cleanup {
            outer_groups: self.groups.len(),
            outer_deadlines: self.deadlines.len(),
        });
        true
    }

    pub fn cancelled(&self) -> bool {
        const GRACE: Duration = Duration::from_millis(250);
        self.deadlines.iter().enumerate().any(|(i, deadline)| {
            if Instant::now() < deadline.end {
                return false;
            }
            let since = deadline.since.get_or_init(Instant::now);
            self.cleaning
                .as_ref()
                .is_none_or(|c| i >= c.outer_deadlines)
                || since.elapsed() >= GRACE
        }) || self.groups.iter().enumerate().any(|(i, (stop, _))| {
            stop.get().is_some_and(|since| {
                self.cleaning.as_ref().is_none_or(|c| i >= c.outer_groups)
                    || since.elapsed() >= GRACE
            })
        })
    }
    async fn interrupt(&self) {
        let limit = tokio::time::Instant::now() + Duration::from_secs(10);
        while !self.cancelled() && tokio::time::Instant::now() < limit {
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
    }
}
pub(super) fn outcome(v: std::result::Result<Value, String>, span: Span) -> Fallible<Value> {
    match v {
        Ok(v) => Value::variant("Ok", vec![v], span),
        Err(msg) => Value::variant("Err", vec![string(msg)], span),
    }
}
fn string(s: String) -> Value {
    Value::Lit(Literal::String(s))
}
fn int(n: i64) -> Value {
    Value::Lit(Literal::Int(n))
}
fn text(v: &Value) -> &str {
    let Value::Lit(Literal::String(s)) = v else {
        unreachable!("checked String")
    };
    s
}
fn array(v: &Value) -> &[Value] {
    let Value::Array(v, _) = v else {
        unreachable!("checked array")
    };
    v
}
fn ints(v: &Value) -> Vec<i64> {
    array(v).iter().map(Value::integer).collect()
}

impl Policy {
    pub fn load(path: &str) -> std::result::Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let mut policy: Self = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let base = Path::new(path).parent().unwrap_or(Path::new("."));
        if let Some(db) = &mut policy.database {
            db.resolve(base).map_err(|e| e.to_string())?;
        }
        for identity in &mut policy.tls_listen {
            identity.resolve(base).map_err(|e| e.to_string())?;
        }
        policy.files = Files::open(
            base,
            policy.read_root.as_deref(),
            policy.create_root.as_deref(),
        )
        .map_err(|e| e.to_string())?;
        Ok(policy)
    }

    pub fn with_cli(
        mut self,
        args: Vec<String>,
        stdin: bool,
        stderr: bool,
    ) -> std::result::Result<Self, String> {
        self.arguments = args;
        if stdin {
            self.input =
                Some(files::read_text(std::io::stdin().lock()).map_err(|e| e.to_string())?);
        }
        self.stderr = stderr;
        Ok(self)
    }

    pub(super) fn call(
        &self,
        ctrl: &Control,
        name: &str,
        args: &[Value],
        schema: Option<&Shape>,
    ) -> std::result::Result<Value, String> {
        self.invoke(ctrl, name, args, schema)
            .map_err(|e| e.to_string())
    }
    fn invoke(
        &self,
        ctrl: &Control,
        name: &str,
        a: &[Value],
        schema: Option<&Shape>,
    ) -> Result<Value> {
        let denied = || -> Error { format!("permission denied: {name}").into() };
        match name {
            "Http.request" | "Https.request" | "Http.connect" | "Https.connect"
            | "Http2.connect" | "Http.send" | "Http.protocol" | "Http.disconnect"
            | "Http.listen" | "Https.listen" | "Http.accept" | "Http.respond" | "Http.close" => {
                return self.web_call(ctrl, name, a);
            }
            _ if name.starts_with("Gc.") => return gc::call(name, a),
            "Ai.stream" | "Ai.next" | "Ai.cancel" => return self.stream_op(ctrl, name, a),
            "Clock.now_millis" => {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
                return Ok(int(now.as_millis().try_into()?));
            }
            "Clock.monotonic_nanos" => {
                static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
                let elapsed = START.get_or_init(Instant::now).elapsed();
                return Ok(int(elapsed.as_nanos().try_into()?));
            }
            "Env.get" => {
                let key = text(&a[0]);
                if !self.environment.iter().any(|name| name == key) {
                    return Err(denied());
                }
                // Never include values (even invalid Unicode) in diagnostics.
                if key.is_empty() || key.contains(['=', '\0']) {
                    return Err("invalid environment variable name".into());
                }
                return match std::env::var(key) {
                    Ok(s) if s.len() <= LIMIT => {
                        Value::variant("Some", vec![string(s)], Span::default())
                    }
                    Ok(_) => return Err("environment value exceeds 64 KiB".into()),
                    Err(std::env::VarError::NotPresent) => {
                        Value::variant("None", vec![], Span::default())
                    }
                    Err(_) => return Err("environment value is not UTF-8".into()),
                }
                .map_err(|d| d.message.into());
            }
            "Uuid.v4" => {
                if !self.random {
                    return Err(denied());
                }
                let mut random = [0; 16];
                getrandom::fill(&mut random).map_err(|_| "OS entropy unavailable")?;
                return Ok(string(
                    uuid::Builder::from_random_bytes(random)
                        .into_uuid()
                        .to_string(),
                ));
            }
            "Cli.args" => return files::strings(self.arguments.clone()),
            "Cli.stdin" => return self.input.clone().map(string).ok_or_else(denied),
            "Cli.stderr" => {
                use std::io::Write;
                if !self.stderr {
                    return Err(denied());
                }
                writeln!(std::io::stderr().lock(), "{}", text(&a[0]))?;
                return Ok(Value::Lit(Literal::Unit));
            }
            "Fs.read_bytes" | "Fs.write_bytes" | "Fs.read_text" | "Fs.write_text"
            | "Fs.create_dir" | "Fs.list" => {
                return self.files.call(name, a);
            }
            "Sql.transaction" => {
                return self.database.as_ref().ok_or_else(denied)?.run(
                    ctrl,
                    text(&a[0]),
                    array(&a[1]),
                    schema.expect("checked transaction result"),
                );
            }
            "Sql.query_int" | "Sql.query" => {
                if !self.sqlite {
                    return Err(denied());
                }
                return query(text(&a[0]), &ints(&a[1]), ctrl, schema);
            }
            "C.abs" => {
                if !self.c_abs {
                    return Err(denied());
                }
                let n = a[0].integer();
                if n == i64::MIN {
                    return Err("absolute value overflows Int".into());
                }
                unsafe extern "C" {
                    fn llabs(n: std::ffi::c_longlong) -> std::ffi::c_longlong;
                }
                // SAFETY: C long long is i64 here. The one undefined input is rejected above.
                return Ok(int(unsafe { llabs(n) }));
            }
            "Wit.apply" => {
                return apply(self.wit.as_deref().ok_or_else(denied)?, a[0].integer()).map(int);
            }
            _ => (),
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(self.execute(ctrl, name, a, schema))
    }

    async fn execute(
        &self,
        ctrl: &Control,
        name: &str,
        a: &[Value],
        schema: Option<&Shape>,
    ) -> Result<Value> {
        let denied = || -> Error { format!("permission denied: {name}").into() };
        if name == "Process.run" {
            let path = text(&a[0]);
            let args = array(&a[1]).iter().map(text).collect::<Vec<_>>();
            if !Path::new(path).is_absolute()
                || !self
                    .processes
                    .iter()
                    .any(|p| p.first().is_some_and(|x| x == path) && p[1..] == args)
            {
                return Err(denied());
            }
            return process(path, &args, ctrl).await.map(string);
        }
        tokio::select! {
            biased;
            _=ctrl.interrupt()=>Err("timeout or cancellation".into()),
            result=async {
                if matches!(name.split_once('.').map(|(p,_)|p), Some("Channel" | "Mutex" | "Semaphore" | "Atomic")) {
                    ctrl.resource(name,a).await
                } else {
                    self.exchange(name,a,schema).await
                }
            }=>result
        }
    }
    async fn exchange(&self, name: &str, a: &[Value], schema: Option<&Shape>) -> Result<Value> {
        let denied = || -> Error { format!("permission denied: {name}").into() };
        if matches!(
            name,
            "Https.get" | "Dns.resolve" | "Tcp.connect" | "Tcp.read" | "Tcp.write" | "Tcp.close"
        ) {
            return self.network_op(name, a).await;
        }
        if name == "Task.sleep" {
            let ms = u64::try_from(a[0].integer()).map_err(|_| "negative duration")?;
            if ms > 10000 {
                return Err("duration exceeds 10 seconds".into());
            }
            tokio::time::sleep(Duration::from_millis(ms)).await;
            return Ok(Value::Lit(Literal::Unit));
        }
        if matches!(name, "Ai.embed" | "Ai.rerank" | "Ai.tool") {
            return self.ai_request(name, a, schema).await;
        }
        if matches!(name, "Ai.generate_int" | "Ai.generate") {
            let ai = self.ai.as_ref().ok_or_else(denied)?;
            if !ai.address.ip().is_loopback() || !self.network.contains(&ai.address) {
                return Err(denied());
            }
            return ai.generate(text(&a[0]), schema).await;
        }
        let addr = text(&a[0]).parse::<SocketAddr>()?;
        if !self.network.contains(&addr) {
            return Err(denied());
        }
        let mut stream = TcpStream::connect(addr).await?;
        let s = text(&a[1]);
        if s.len() > LIMIT {
            return Err("input exceeds 64 KiB".into());
        }
        match name {
            "Tcp.exchange" => {
                stream.write_all(s.as_bytes()).await?;
                stream.shutdown().await?;
                read_text(stream).await.map(string)
            }
            "Http.get" => http(stream, addr, s, None).await.map(string),
            "Rpc.call_int" | "Rpc.call" => {
                let body =
                    serde_json::json!({"jsonrpc":"2.0","method":s,"params":ints(&a[2]),"id":1});
                let reply = http(stream, addr, "/", Some(body.to_string())).await?;
                structured::rpc(&reply, schema)
            }
            "WebSocket.exchange" => {
                use futures_util::{SinkExt, StreamExt};
                use tokio_tungstenite::{
                    client_async_with_config,
                    tungstenite::{Message, protocol::WebSocketConfig},
                };
                let data = text(&a[2]);
                if !s.starts_with('/') || data.len() > LIMIT {
                    return Err("invalid WS input".into());
                }
                let config = WebSocketConfig::default()
                    .max_message_size(Some(LIMIT))
                    .max_frame_size(Some(LIMIT));
                let (mut ws, _) =
                    client_async_with_config(format!("ws://{addr}{s}"), stream, Some(config))
                        .await?;
                ws.send(Message::text(data.to_owned())).await?;
                while let Some(msg) = ws.next().await {
                    match msg? {
                        Message::Text(v) => {
                            let _ = ws.close(None).await;
                            return Ok(string(v.to_string()));
                        }
                        Message::Ping(_) | Message::Pong(_) => continue,
                        _ => break,
                    }
                }
                Err("expected WebSocket text".into())
            }
            _ => unreachable!("checked task"),
        }
    }
}

async fn read_text(reader: impl tokio::io::AsyncRead + Unpin) -> Result<String> {
    let mut bytes = Vec::new();
    reader
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > LIMIT {
        return Err("output exceeds 64 KiB".into());
    }
    Ok(String::from_utf8(bytes)?)
}

async fn process(path: &str, args: &[&str], ctrl: &Control) -> Result<String> {
    let mut child = tokio::process::Command::new(path)
        .args(args)
        .env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().ok_or("stdout unavailable")?;
    let result = tokio::select! {
        biased;
        _=ctrl.interrupt()=>Err("timeout or cancellation".into()),
        v=async{
            let output=read_text(stdout).await?;
            if !child.wait().await?.success(){return Err("nonzero exit status".into())}
            Ok(output)
        }=>v
    };
    if result.is_err() {
        let _ = child.start_kill();
        child.wait().await?;
    }
    result
}

async fn http(
    stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    addr: impl std::fmt::Display,
    path: &str,
    post: Option<String>,
) -> Result<String> {
    use http_body_util::{BodyExt, Limited};
    let response = http_response(stream, addr, path, post, false).await?;
    let bytes = Limited::new(response.into_body(), LIMIT)
        .collect()
        .await
        .map_err(|_| "invalid or oversized HTTP body")?
        .to_bytes();
    Ok(String::from_utf8(bytes.to_vec())?)
}

async fn http_response(
    stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    addr: impl std::fmt::Display,
    path: &str,
    post: Option<String>,
    events: bool,
) -> Result<hyper::Response<hyper::body::Incoming>> {
    use http_body_util::Full;
    use hyper::{Request, body::Bytes, client::conn::http1};
    if !path.starts_with('/') {
        return Err("expected absolute path".into());
    }
    let (mut sender, conn) = http1::handshake(hyper_util::rt::TokioIo::new(stream)).await?;
    tokio::spawn(conn);
    let mut req = Request::builder()
        .uri(path)
        .header("host", addr.to_string());
    if events {
        req = req.header("accept", "text/event-stream");
    }
    if let Some(body) = &post {
        if body.len() > LIMIT {
            return Err("request exceeds 64 KiB".into());
        }
        req = req
            .method("POST")
            .header("content-type", "application/json");
    }
    let response = sender
        .send_request(req.body(Full::new(Bytes::from(post.unwrap_or_default())))?)
        .await?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()).into());
    }
    Ok(response)
}

fn query(sql: &str, args: &[i64], control: &Control, schema: Option<&Shape>) -> Result<Value> {
    use rusqlite::{
        Connection,
        hooks::{AuthAction, AuthContext, Authorization},
        limits::Limit,
    };
    let mut db = Connection::open_in_memory()?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, LIMIT as i32)?;
    db.set_limit(Limit::SQLITE_LIMIT_SQL_LENGTH, LIMIT as i32)?;
    db.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Select | AuthAction::Read { .. } => Authorization::Allow,
        AuthAction::Function {
            function_name: "sum" | "min" | "max" | "count" | "abs",
        } => Authorization::Allow,
        _ => Authorization::Deny,
    }))?;
    let guard = control.clone();
    let mut remaining = 1000;
    db.progress_handler(
        1000,
        Some(move || {
            remaining -= 1;
            remaining <= 0 || guard.cancelled()
        }),
    )?;
    let mut stmt = db.prepare(sql)?;
    if !stmt.readonly() {
        return Err("expected a read-only query".into());
    }
    if let Some(shape) = schema {
        return structured::rows(&mut stmt, args, shape, control);
    }
    if stmt.column_count() != 1 {
        return Err("expected one read-only column".into());
    }
    let mut rows = stmt.query(rusqlite::params_from_iter(args))?;
    let n = rows.next()?.ok_or("missing row")?.get(0)?;
    if rows.next()?.is_some() {
        return Err("expected one row".into());
    }
    Ok(int(n))
}

// The flat canonical ABI for the single WIT scalar signature is (i64) -> i64.
fn apply(path: &Path, input: i64) -> Result<i64> {
    use wasmi::{Config, Engine, Linker, Module, Store, StoreLimitsBuilder};
    let mut config = Config::default();
    config.consume_fuel(true);
    let engine = Engine::new(&config);
    let bytes = std::fs::read(path)?;
    if bytes.len() > 1024 * 1024 {
        return Err("module exceeds 1 MiB".into());
    }
    let module = Module::new(&engine, &bytes)?;
    let mut store = Store::new(
        &engine,
        StoreLimitsBuilder::new()
            .memory_size(1 << 20)
            .table_elements(4096)
            .build(),
    );
    store.limiter(|s| s);
    store.set_fuel(100000)?;
    let instance = Linker::new(&engine)
        .instantiate(&mut store, &module)?
        .ensure_no_start(&mut store)?;
    let f = instance.get_typed_func::<i64, i64>(&store, "apply")?;
    Ok(f.call(&mut store, input)?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ai {
    address: SocketAddr,
    model: String,
}
impl Ai {
    async fn generate(&self, prompt: &str, schema: Option<&Shape>) -> Result<Value> {
        // The provider is an explicitly configured local service. No environment keys,
        // project files or tools are forwarded. Untrusted replies are data only.
        let shape = schema.unwrap_or(&Shape::Int);
        let request = serde_json::json!({
            "model":self.model, "temperature":0, "max_tokens":if schema.is_some() { 1024 } else { 64 },
            "messages":[{"role":"user","content":prompt}],
            "response_format":{"type":"json_schema","json_schema":{
                "name":if schema.is_some() { "shiki_answer" } else { "integer_answer" },"strict":true,
                "schema":{"type":"object","properties":{"value":structured::json_schema(shape)},
                          "required":["value"],"additionalProperties":false}
            }}
        });
        let stream = TcpStream::connect(self.address).await?;
        let response = http(
            stream,
            self.address,
            "/v1/chat/completions",
            Some(request.to_string()),
        )
        .await?;
        structured::ai(&response, shape)
    }
}
