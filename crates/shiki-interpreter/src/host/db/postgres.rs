//! The PostgreSQL driver of ADR 0102: frontend/backend protocol 3.0 over
//! TCP, upgraded with `SSLRequest` and rustls, on the existing Tokio stack.
//!
//! - TLS is required unless the granted address is loopback. Cleartext
//!   passwords additionally need an explicit `"password"` method in `auth`.
//! - Authentication: SCRAM-SHA-256 (server signature verified), MD5 and
//!   cleartext, each only when the policy lists it. `AuthenticationOk`
//!   ends the exchange only after an allowed method completed, or with an
//!   explicit loopback-only, passwordless `"trust"`.
//! - Only policy statements run, through the extended query protocol:
//!   `Parse` + `Describe` first checks the parameter count and whether the
//!   statement returns rows, then `Bind` + `Execute` + `Sync` run it with
//!   text-format values. Transaction control is runtime-only simple queries.
//! - A bounded pool keeps idle connections, checks each with `Sync` before
//!   reuse and discards any connection left mid-protocol or mid-transaction.
use super::{Cell, Driver, Kind, Limits, Param, Reply, Session, approved, block_on, complete};
use crate::host::{
    Bound, Control, LIMIT, Result,
    network::{client_config, dns_name},
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufStream},
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore},
};
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

/// Upper bound of one backend message.
const MAX_MESSAGE: usize = 1 << 20;
const PROTOCOL: i32 = 196_608;
const SSL_REQUEST: i32 = 80_877_103;

#[derive(Deserialize, PartialEq)]
enum Method {
    #[serde(rename = "scram-sha-256")]
    Scram,
    #[serde(rename = "md5")]
    Md5,
    /// Cleartext; also requires TLS or a loopback address.
    #[serde(rename = "password")]
    Password,
    /// No authentication exchange at all; loopback without a password only.
    #[serde(rename = "trust")]
    Trust,
}

/// Where the authentication exchange stands. Each step moves forward once.
#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Start,
    /// A cleartext or MD5 password was sent; the server decides.
    Password,
    /// SASLInitialResponse sent; waiting for server-first-message.
    ScramFirst,
    /// client-final-message sent; waiting for server-final-message.
    ScramFinal,
    /// The server proved it knows the salted password.
    ScramVerified,
}

/// Backend messages allowed before authentication ends, notices included.
const MAX_AUTH_MESSAGES: usize = 16;

fn default_auth() -> Vec<Method> {
    vec![Method::Scram]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tls {
    /// The DNS name the server certificate must carry.
    name: String,
    /// A pinned CA certificate (DER). Without it, the Web PKI roots.
    #[serde(default)]
    ca_der: Option<Vec<u8>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Config {
    address: SocketAddr,
    user: String,
    database: String,
    #[serde(default)]
    password_env: Option<String>,
    #[serde(default)]
    password_file: Option<PathBuf>,
    #[serde(default)]
    tls: Option<Tls>,
    #[serde(default = "default_auth")]
    auth: Vec<Method>,
    #[serde(default)]
    max_connections: Bound<4, 64>,
    #[serde(default)]
    idle_timeout_ms: Bound<60_000, 3_600_000>,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    row_limit: Bound<1000, 100_000>,
    #[serde(default)]
    result_limit: Bound<LIMIT, 1_048_576>,
    #[serde(default)]
    pub(super) statements: BTreeMap<String, String>,
    /// Libraries whose statements the policy also approves (ADR 0474).
    #[serde(default)]
    pub(super) statements_from: Vec<String>,
    #[serde(skip)]
    pool: Arc<Pool>,
}

fn identifier(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256 && !s.contains('\0')
}

impl Config {
    pub(super) fn resolve(&mut self, base: &Path) -> Result<()> {
        complete(&self.statements_from)?;
        if let Some(path) = &mut self.password_file {
            *path = std::path::absolute(base.join(&*path))?;
        }
        self.check()
    }

    /// Also checked on each connection, for embedders that skip `Policy::load`.
    fn check(&self) -> Result<()> {
        if !identifier(&self.user) || !identifier(&self.database) || self.auth.is_empty() {
            return Err("invalid PostgreSQL user, database or auth methods".into());
        }
        if self.password_env.is_some() && self.password_file.is_some() {
            return Err("expected at most one of password_env and password_file".into());
        }
        if self.tls.is_none() && !self.address.ip().is_loopback() {
            return Err("tls: PostgreSQL beyond loopback requires tls in the policy".into());
        }
        // A configured password means the server must authenticate; trust
        // would let any server skip that.
        if self.allows(Method::Trust)
            && (!self.address.ip().is_loopback()
                || self.password_env.is_some()
                || self.password_file.is_some())
        {
            return Err("auth: trust is only for loopback databases without a password".into());
        }
        if let Some(tls) = &self.tls {
            dns_name(&tls.name)?;
        }
        Ok(())
    }

    fn password(&self) -> Result<Zeroizing<String>> {
        let secret = if let Some(var) = &self.password_env {
            if var.is_empty() || var.contains(['=', '\0']) {
                return Err("auth: invalid password_env".into());
            }
            Zeroizing::new(std::env::var(var).map_err(|_| "auth: missing password")?)
        } else if let Some(path) = &self.password_file {
            let bytes = Zeroizing::new(std::fs::read(path).map_err(|_| "auth: missing password")?);
            let text = std::str::from_utf8(&bytes).map_err(|_| "auth: invalid password")?;
            let line = text.strip_suffix('\n').unwrap_or(text);
            Zeroizing::new(line.strip_suffix('\r').unwrap_or(line).to_owned())
        } else {
            return Err("auth: the server requires a password the policy does not provide".into());
        };
        if secret.is_empty() || secret.len() > 1024 || secret.chars().any(char::is_control) {
            return Err("auth: invalid password".into());
        }
        Ok(secret)
    }

    fn allows(&self, method: Method) -> bool {
        self.auth.contains(&method)
    }

    async fn acquire(&self) -> Result<Lease> {
        let slots = self
            .pool
            .slots
            .get_or_init(|| Arc::new(Semaphore::new(self.max_connections.0)))
            .clone();
        let permit = slots.acquire_owned().await.map_err(|_| "pool: closed")?;
        let idle_limit = Duration::from_millis(self.idle_timeout_ms.0 as u64);
        loop {
            let candidate = self
                .pool
                .idle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop();
            let Some((mut conn, since)) = candidate else {
                break;
            };
            // Health check: an idle connection must answer Sync while idle.
            if since.elapsed() <= idle_limit && conn.sync().await.is_ok() && conn.status == b'I' {
                return Ok(Lease::new(conn, &self.pool, permit));
            }
        }
        let conn = connect(self).await?;
        Ok(Lease::new(conn, &self.pool, permit))
    }
}

#[derive(Default)]
pub(super) struct Pool {
    slots: OnceLock<Arc<Semaphore>>,
    idle: Mutex<Vec<(Conn, Instant)>>,
}

/// A connection and its pool slot. Dropping it returns a clean idle
/// connection to the pool and discards any other.
struct Lease {
    conn: Option<Conn>,
    pool: Arc<Pool>,
    _permit: OwnedSemaphorePermit,
}

impl Lease {
    fn new(conn: Conn, pool: &Arc<Pool>, permit: OwnedSemaphorePermit) -> Self {
        Self {
            conn: Some(conn),
            pool: pool.clone(),
            _permit: permit,
        }
    }

    fn conn(&mut self) -> &mut Conn {
        self.conn.as_mut().expect("leased connection")
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take()
            && !conn.broken
            && conn.status == b'I'
        {
            let mut idle = self.pool.idle.lock().unwrap_or_else(|e| e.into_inner());
            idle.push((conn, Instant::now()));
        }
    }
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

pub(super) struct Conn {
    io: BufStream<Box<dyn Io>>,
    /// The last ReadyForQuery status: idle, in a transaction or failed.
    status: u8,
    /// Set while a request is outstanding; a connection is reusable only
    /// after reading its final ReadyForQuery.
    broken: bool,
    /// The policy asked for read-only sessions.
    read_only: bool,
}

fn cstr(out: &mut Vec<u8>, s: &str) -> Result<()> {
    if s.contains('\0') {
        return Err("query: NUL in a protocol string".into());
    }
    out.extend_from_slice(s.as_bytes());
    out.push(0);
    Ok(())
}

/// Append one frontend message: tag, length including itself, body.
fn message(out: &mut Vec<u8>, tag: u8, body: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&(body.len() as i32 + 4).to_be_bytes());
    out.extend_from_slice(body);
}

struct Body<'a> {
    data: &'a [u8],
}

impl<'a> Body<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.data.len() < n {
            return Err("protocol: truncated backend message".into());
        }
        let (head, tail) = self.data.split_at(n);
        self.data = tail;
        Ok(head)
    }
    fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.take(2)?.try_into()?))
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into()?))
    }
    fn cstr(&mut self) -> Result<&'a str> {
        let end = self
            .data
            .iter()
            .position(|&b| b == 0)
            .ok_or("protocol: unterminated string")?;
        let s = std::str::from_utf8(&self.data[..end])?;
        self.data = &self.data[end + 1..];
        Ok(s)
    }
}

/// Classify an ErrorResponse by its SQLSTATE. Server messages can carry
/// data values and schema details, so only the code reaches the guest.
fn server_error(body: &[u8]) -> String {
    let mut code = "XX000";
    let mut fields = Body { data: body };
    while let Ok(kind) = fields.take(1) {
        if kind[0] == 0 {
            break;
        }
        match fields.cstr() {
            Ok(value) if kind[0] == b'C' => code = value,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    if code.len() != 5 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        code = "XX000";
    }
    let kind = match &code[..2] {
        "23" => "constraint",
        "40" => "conflict",
        "28" => "auth",
        "08" => "connect",
        "25" => "transaction",
        "57" if code == "57014" => "timeout",
        _ => "query",
    };
    format!("{kind}: SQLSTATE {code}")
}

/// Statement tags the runtime accepts from policy statements.
fn data_command(tag: &str) -> bool {
    matches!(
        tag.split(' ').next(),
        Some("SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE")
    )
}

fn type_oid(param: &Param) -> u32 {
    match param {
        Param::Int(_) => 20,
        Param::Real(_) => 701,
        Param::Bool(_) => 16,
        Param::Bytes(_) => 17,
        Param::Time(_) => 1184,
        // Untyped text adapts to text, varchar, uuid, json and similar columns.
        Param::Text(_) | Param::Null => 0,
    }
}

fn cell(oid: u32, text: String) -> Result<Cell> {
    Ok(match oid {
        16 => Cell::Bool(match text.as_str() {
            "t" => true,
            "f" => false,
            _ => return Err("invalid boolean".into()),
        }),
        20 | 21 | 23 | 26 => Cell::Int(text.parse()?),
        700 | 701 => Cell::Real(text.parse()?),
        17 => Cell::Bytes(super::bytea(&text)?),
        1114 | 1184 => Cell::Time(super::parse_time(&text)?),
        18 | 19 | 25 | 114 | 142 | 1042 | 1043 | 1082 | 1083 | 1186 | 2950 | 3802 => {
            Cell::Text(text)
        }
        // numeric and other types: the declared field type parses the text.
        _ => Cell::Raw(text),
    })
}

async fn connect(cfg: &Config) -> Result<Conn> {
    cfg.check()?;
    let tcp = TcpStream::connect(cfg.address)
        .await
        .map_err(|_| "connect: cannot reach the PostgreSQL server")?;
    tcp.set_nodelay(true)?;
    let loopback = cfg.address.ip().is_loopback();
    let io: Box<dyn Io> = match &cfg.tls {
        Some(tls) => {
            let mut tcp = tcp;
            let mut request = 8i32.to_be_bytes().to_vec();
            request.extend_from_slice(&SSL_REQUEST.to_be_bytes());
            tcp.write_all(&request).await?;
            // Read exactly one byte, so no plaintext is buffered past it.
            if tcp.read_u8().await? != b'S' {
                return Err("tls: the server refused TLS".into());
            }
            let config = client_config(tls.ca_der.as_deref())?;
            let stream = TlsConnector::from(Arc::new(config))
                .connect(dns_name(&tls.name)?, tcp)
                .await
                .map_err(|_| "tls: handshake or certificate verification failed")?;
            Box::new(stream)
        }
        None if loopback => Box::new(tcp),
        None => return Err("tls: PostgreSQL beyond loopback requires tls".into()),
    };
    let mut conn = Conn {
        io: BufStream::new(io),
        status: 0,
        broken: true,
        read_only: cfg.read_only,
    };
    let mut startup = PROTOCOL.to_be_bytes().to_vec();
    let mut options = vec![
        ("user", cfg.user.as_str()),
        ("database", cfg.database.as_str()),
        ("application_name", "shiki"),
        ("client_encoding", "UTF8"),
        ("DateStyle", "ISO, YMD"),
        ("TimeZone", "UTC"),
        ("extra_float_digits", "3"),
        ("bytea_output", "hex"),
    ];
    if cfg.read_only {
        options.push(("default_transaction_read_only", "on"));
    }
    for (key, value) in options {
        cstr(&mut startup, key)?;
        cstr(&mut startup, value)?;
    }
    startup.push(0);
    let mut out = (startup.len() as i32 + 4).to_be_bytes().to_vec();
    out.extend_from_slice(&startup);
    conn.send(&out).await?;
    conn.authenticate(cfg, cfg.tls.is_some() || loopback)
        .await?;
    loop {
        let (tag, body) = conn.read().await?;
        match tag {
            b'S' => conn.parameter(&body)?,
            b'K' | b'N' => {}
            b'E' => return Err(server_error(&body).replace("query:", "connect:").into()),
            b'Z' => {
                conn.ready(&body)?;
                break;
            }
            _ => return Err("protocol: unexpected message after authentication".into()),
        }
    }
    if conn.status != b'I' {
        return Err("protocol: new connection is not idle".into());
    }
    conn.broken = false;
    Ok(conn)
}

impl Conn {
    async fn send(&mut self, bytes: &[u8]) -> Result<()> {
        let lost = |_| "connect: connection lost";
        self.io.write_all(bytes).await.map_err(lost)?;
        self.io.flush().await.map_err(lost)?;
        Ok(())
    }

    async fn read(&mut self) -> Result<(u8, Vec<u8>)> {
        let tag = self
            .io
            .read_u8()
            .await
            .map_err(|_| "connect: connection closed by the server")?;
        let lost = |_| "connect: connection lost";
        let len = self.io.read_i32().await.map_err(lost)?;
        let len = usize::try_from(len)
            .ok()
            .filter(|n| (4..=MAX_MESSAGE).contains(n))
            .ok_or("protocol: invalid backend message length")?;
        let mut body = vec![0; len - 4];
        self.io.read_exact(&mut body).await.map_err(lost)?;
        Ok((tag, body))
    }

    fn ready(&mut self, body: &[u8]) -> Result<()> {
        match body {
            [status @ (b'I' | b'T' | b'E')] => {
                self.status = *status;
                Ok(())
            }
            _ => Err("protocol: invalid ReadyForQuery".into()),
        }
    }

    /// Text values are only meaningful in UTF-8 with ISO dates.
    fn parameter(&mut self, body: &[u8]) -> Result<()> {
        let mut fields = Body { data: body };
        let (name, value) = (fields.cstr()?, fields.cstr()?);
        if name == "client_encoding" && value != "UTF8"
            || name == "DateStyle" && !value.starts_with("ISO")
            || name == "integer_datetimes" && value != "on"
            || name == "default_transaction_read_only" && self.read_only && value != "on"
        {
            return Err(format!("protocol: unsupported server setting {name}").into());
        }
        Ok(())
    }

    async fn authenticate(&mut self, cfg: &Config, protected: bool) -> Result<()> {
        let denied = || -> crate::host::Error {
            "auth: the server requested a method the policy does not allow".into()
        };
        let order =
            || -> crate::host::Error { "auth: authentication messages out of order".into() };
        let mut secret = None;
        let mut password = || -> Result<Zeroizing<String>> {
            if secret.is_none() {
                secret = Some(cfg.password()?);
            }
            Ok(secret.clone().expect("password"))
        };
        let mut scram: Option<super::auth::Scram> = None;
        let mut stage = Stage::Start;
        for _ in 0..MAX_AUTH_MESSAGES {
            let (tag, body) = self.read().await?;
            match tag {
                b'R' => {}
                b'E' => {
                    let error = server_error(&body);
                    return Err(match error.split_once(": ") {
                        Some(("auth", _)) | None => error,
                        Some((_, code)) => format!("connect: {code}"),
                    }
                    .into());
                }
                b'N' | b'v' => continue,
                _ => return Err("protocol: unexpected message during authentication".into()),
            }
            let mut fields = Body { data: &body };
            let mut reply = Zeroizing::new(Vec::new());
            let code = fields.i32()?;
            stage = match (code, stage) {
                (0, Stage::Password | Stage::ScramVerified) => return Ok(()),
                // A server that skips SASLFinal has not proven the password.
                (0, Stage::ScramFirst | Stage::ScramFinal) => {
                    return Err("auth: incomplete SCRAM exchange".into());
                }
                // No exchange at all: only an explicit loopback trust grant.
                (0, Stage::Start) if cfg.allows(Method::Trust) => return Ok(()),
                (0, Stage::Start) => {
                    return Err(
                        "auth: the server skipped the authentication the policy requires".into(),
                    );
                }
                (3, Stage::Start) => {
                    if !cfg.allows(Method::Password) || !protected {
                        return Err(denied());
                    }
                    cstr(&mut reply, &password()?)?;
                    Stage::Password
                }
                (5, Stage::Start) => {
                    if !cfg.allows(Method::Md5) {
                        return Err(denied());
                    }
                    let salt: [u8; 4] = fields.take(4)?.try_into()?;
                    cstr(
                        &mut reply,
                        &super::auth::md5_password(&cfg.user, &password()?, salt),
                    )?;
                    Stage::Password
                }
                (10, Stage::Start) => {
                    let mut offered = false;
                    while let Ok(name) = fields.cstr() {
                        if name.is_empty() {
                            break;
                        }
                        offered |= name == "SCRAM-SHA-256";
                    }
                    if !cfg.allows(Method::Scram) || !offered {
                        return Err(denied());
                    }
                    let mut nonce = [0; 18];
                    getrandom::fill(&mut nonce).map_err(|_| "auth: OS entropy unavailable")?;
                    let exchange = super::auth::Scram::new(&password()?, &nonce);
                    let first = exchange.client_first();
                    cstr(&mut reply, "SCRAM-SHA-256")?;
                    reply.extend_from_slice(&(first.len() as i32).to_be_bytes());
                    reply.extend_from_slice(first.as_bytes());
                    scram = Some(exchange);
                    Stage::ScramFirst
                }
                (11, Stage::ScramFirst) => {
                    let mut exchange = scram.take().ok_or_else(order)?;
                    let server_first = std::str::from_utf8(fields.data)?.to_owned();
                    // PBKDF2 may take a while: keep it off the shared async
                    // workers, so other connections and cancellation proceed.
                    let (exchange, last) = tokio::task::spawn_blocking(move || {
                        let last = exchange.client_final(&server_first);
                        (exchange, last)
                    })
                    .await
                    .map_err(|_| "auth: SCRAM computation failed")?;
                    let last = last.map_err(|e| format!("auth: {e}"))?;
                    reply.extend_from_slice(last.as_bytes());
                    scram = Some(exchange);
                    Stage::ScramFinal
                }
                (12, Stage::ScramFinal) => {
                    let exchange = scram.as_ref().ok_or_else(order)?;
                    exchange
                        .verify(std::str::from_utf8(fields.data)?)
                        .map_err(|e| format!("auth: {e}"))?;
                    stage = Stage::ScramVerified;
                    continue;
                }
                (3 | 5 | 10 | 11 | 12, _) => return Err(order()),
                _ => return Err(denied()),
            };
            let mut out = Zeroizing::new(Vec::new());
            message(&mut out, b'p', &reply);
            self.send(&out).await?;
        }
        Err("auth: too many authentication messages".into())
    }

    /// Send Sync and read through ReadyForQuery: ends a failed extended
    /// query and checks the health of an idle connection.
    async fn sync(&mut self) -> Result<()> {
        self.broken = true;
        let mut out = Vec::new();
        message(&mut out, b'S', &[]);
        self.send(&out).await?;
        loop {
            let (tag, body) = self.read().await?;
            match tag {
                b'Z' => {
                    self.ready(&body)?;
                    self.broken = false;
                    return Ok(());
                }
                b'S' => self.parameter(&body)?,
                b'E' | b'N' | b'1' | b'2' | b't' | b'T' | b'n' | b'3' => {}
                _ => return Err("protocol: unexpected message".into()),
            }
        }
    }

    /// Runtime-issued transaction control. Returns the command tag.
    async fn simple(&mut self, sql: &'static str) -> Result<String> {
        // Unread replies of an earlier request would answer this one.
        if self.broken {
            return Err("connect: connection lost".into());
        }
        self.broken = true;
        let mut body = Vec::new();
        cstr(&mut body, sql)?;
        let mut out = Vec::new();
        message(&mut out, b'Q', &body);
        self.send(&out).await?;
        let mut tag = String::new();
        let mut error = None;
        loop {
            let (kind, body) = self.read().await?;
            match kind {
                b'C' => tag = Body { data: &body }.cstr()?.to_owned(),
                b'E' => error = Some(server_error(&body)),
                b'S' => self.parameter(&body)?,
                b'N' | b'I' => {}
                b'Z' => {
                    self.ready(&body)?;
                    break;
                }
                _ => return Err("protocol: unexpected message".into()),
            }
        }
        self.broken = false;
        match error {
            Some(e) => Err(e.into()),
            None => Ok(tag),
        }
    }

    async fn run(
        &mut self,
        sql: &str,
        params: &[Param],
        kind: Kind,
        limits: Limits,
    ) -> Result<Reply> {
        if self.broken {
            return Err("connect: connection lost".into());
        }
        let values = params
            .iter()
            .map(super::param_text)
            .collect::<Result<Vec<_>>>()?;
        self.broken = true;
        // Parse and Describe first: nothing runs until the parameter count
        // and the kind of statement match the call.
        let mut body = Vec::new();
        cstr(&mut body, "")?;
        cstr(&mut body, sql)?;
        body.extend_from_slice(&(params.len() as i16).to_be_bytes());
        for param in params {
            body.extend_from_slice(&type_oid(param).to_be_bytes());
        }
        let mut out = Vec::new();
        message(&mut out, b'P', &body);
        message(&mut out, b'D', b"S\0");
        message(&mut out, b'H', &[]);
        self.send(&out).await?;
        let mut expected = None;
        let columns = loop {
            let (tag, body) = self.read().await?;
            let mut fields = Body { data: &body };
            match tag {
                b'1' | b'N' => {}
                b'S' => self.parameter(&body)?,
                b't' => {
                    let count = usize::try_from(fields.i16()?)
                        .map_err(|_| "protocol: negative parameter count")?;
                    expected = Some(count);
                }
                b'n' => break Vec::new(),
                b'T' => {
                    let count = usize::try_from(fields.i16()?)
                        .map_err(|_| "protocol: negative column count")?;
                    let mut columns = Vec::with_capacity(count);
                    for _ in 0..count {
                        let name = fields.cstr()?.to_owned();
                        fields.take(6)?;
                        let oid = fields.i32()? as u32;
                        fields.take(8)?;
                        columns.push((name, oid));
                    }
                    break columns;
                }
                b'E' => {
                    let error = server_error(&body);
                    self.sync().await?;
                    return Err(error.into());
                }
                _ => return Err("protocol: unexpected message".into()),
            }
        };
        let mismatch = if expected != Some(params.len()) {
            Some("query: expected positional parameters matching the statement")
        } else if kind == Kind::Query && columns.is_empty() {
            Some("query: statement returns no rows; use Db.execute")
        } else if kind == Kind::Execute && !columns.is_empty() {
            Some("query: statement returns rows; use Db.query")
        } else {
            None
        };
        if let Some(error) = mismatch {
            self.sync().await?;
            return Err(error.into());
        }
        let mut body = vec![0, 0];
        body.extend_from_slice(&[0, 1, 0, 0]);
        body.extend_from_slice(&(params.len() as i16).to_be_bytes());
        for value in &values {
            match value {
                Some(text) => {
                    body.extend_from_slice(&(text.len() as i32).to_be_bytes());
                    body.extend_from_slice(text.as_bytes());
                }
                None => body.extend_from_slice(&(-1i32).to_be_bytes()),
            }
        }
        body.extend_from_slice(&[0, 1, 0, 0]);
        let mut out = Vec::new();
        message(&mut out, b'B', &body);
        // One row past the limit tells an oversized result from a full one.
        let max_rows = if kind == Kind::Query {
            limits.rows as i32 + 1
        } else {
            0
        };
        let mut execute = vec![0];
        execute.extend_from_slice(&max_rows.to_be_bytes());
        message(&mut out, b'E', &execute);
        message(&mut out, b'S', &[]);
        self.send(&out).await?;
        let mut reply = Reply {
            columns: columns.iter().map(|(name, _)| name.clone()).collect(),
            ..Reply::default()
        };
        let mut used = 0;
        let mut error: Option<String> = None;
        loop {
            let (tag, body) = self.read().await?;
            let mut fields = Body { data: &body };
            match tag {
                b'2' | b'N' => {}
                b'S' => self.parameter(&body)?,
                b'D' if error.is_none() => {
                    if usize::try_from(fields.i16()?).ok() != Some(columns.len()) {
                        return Err("protocol: DataRow width mismatch".into());
                    }
                    let mut cells = Vec::with_capacity(columns.len());
                    for (name, oid) in &columns {
                        let len = fields.i32()?;
                        if len == -1 {
                            cells.push(Cell::Null);
                            continue;
                        }
                        if len < 0 {
                            return Err("protocol: invalid DataRow value length".into());
                        }
                        let text = String::from_utf8(fields.take(len as usize)?.to_vec())?;
                        match cell(*oid, text) {
                            Ok(c) => cells.push(c),
                            Err(e) => {
                                error = Some(format!("decode: column {name}: {e}"));
                                break;
                            }
                        }
                    }
                    if error.is_none()
                        && let Err(e) = reply.push(cells, limits, &mut used)
                    {
                        error = Some(e.to_string());
                    }
                }
                b'D' => {}
                b'C' => {
                    let tag = fields.cstr()?;
                    if !data_command(tag) {
                        // The session state may have changed; never reuse it.
                        return Err("protocol: unexpected command".into());
                    }
                    reply.affected = tag
                        .rsplit(' ')
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(0);
                }
                b's' => {
                    error.get_or_insert(format!("limit: more than {} rows", limits.rows));
                }
                b'I' => {
                    error.get_or_insert("query: empty statement".into());
                }
                b'E' => {
                    let e = server_error(&body);
                    error = Some(e);
                }
                b'Z' => {
                    self.ready(&body)?;
                    break;
                }
                _ => return Err("protocol: unexpected message".into()),
            }
        }
        self.broken = false;
        match error {
            Some(e) => Err(e.into()),
            None => Ok(reply),
        }
    }
}

impl Driver for Config {
    fn statements(&self) -> &BTreeMap<String, String> {
        &self.statements
    }

    fn limits(&self) -> Limits {
        Limits {
            rows: self.row_limit.0,
            bytes: self.result_limit.0,
        }
    }

    fn open(&self, ctrl: &Control, transaction: bool) -> Result<Box<dyn Session>> {
        let lease = block_on(ctrl, async {
            let mut lease = self.acquire().await?;
            if transaction {
                let begin = if self.read_only {
                    "BEGIN READ ONLY"
                } else {
                    "BEGIN"
                };
                lease.conn().simple(begin).await?;
                if lease.conn().status != b'T' {
                    lease.conn().broken = true;
                    return Err("transaction: BEGIN did not start a transaction".into());
                }
            }
            Ok(lease)
        })?;
        Ok(Box::new(Postgres {
            lease,
            open: transaction,
        }))
    }
}

struct Postgres {
    lease: Lease,
    open: bool,
}

impl Session for Postgres {
    fn run(
        &mut self,
        ctrl: &Control,
        sql: &str,
        params: &[Param],
        kind: Kind,
        limits: Limits,
    ) -> Result<Reply> {
        approved(sql)?;
        let open = self.open;
        let conn = self.lease.conn();
        block_on(ctrl, async {
            let reply = conn.run(sql, params, kind, limits).await;
            // Autocommit statements end idle; transactions stay in one.
            let expected = if open { b'T' } else { b'I' };
            if reply.is_ok() && conn.status != expected {
                conn.broken = true;
                return Err("protocol: unexpected transaction state".into());
            }
            reply
        })
    }

    fn finish(&mut self, ctrl: &Control, commit: bool) -> Result<()> {
        if !std::mem::take(&mut self.open) {
            return Err("transaction: already finished".into());
        }
        let conn = self.lease.conn();
        // A desynchronized connection is never reused: dropping the lease
        // closes it, and the server rolls the transaction back.
        if conn.broken {
            return if commit {
                Err("connect: connection lost; the transaction was not committed".into())
            } else {
                Ok(())
            };
        }
        let tag = block_on(
            ctrl,
            conn.simple(if commit { "COMMIT" } else { "ROLLBACK" }),
        )?;
        // COMMIT of a failed transaction reports ROLLBACK.
        if commit && tag != "COMMIT" {
            return Err("transaction: rolled back by the server".into());
        }
        Ok(())
    }
}
