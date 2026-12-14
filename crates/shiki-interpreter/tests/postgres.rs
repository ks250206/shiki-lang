#![cfg(not(target_family = "wasm"))]
//! ADR 0102: the PostgreSQL driver against a loopback server that speaks
//! the v3 wire protocol. The server checks SCRAM-SHA-256 proofs with
//! aws-lc-rs, independently of the client's `sha2` implementation, keeps a
//! small table with transaction snapshots and records every SQL text and
//! connection it sees.
use aws_lc_rs::{digest, hmac, pbkdf2};
use base64::prelude::*;
use serde_json::{Value as Json, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::load;
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    num::NonZeroU32,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::{TlsAcceptor, rustls};

const PASSWORD: &str = "s3cret pass";
const ACCOUNT: &str =
    "SELECT id, name, balance, active, avatar, opened, note FROM accounts WHERE id = $1";
const LIST: &str =
    "SELECT id, name, balance, active, avatar, opened, note FROM accounts ORDER BY id";
const OPEN: &str = "INSERT INTO accounts VALUES ($1, $2, $3, $4, $5, $6, $7)";
const DEPOSIT: &str = "UPDATE accounts SET balance = balance + $1 WHERE id = $2";
const ECHO: &str = "SELECT $1::int8 AS i, $2::float8 AS f, $3::bool AS b, $4::text AS s, $5::bytea AS y, $6::timestamptz AS t, $7::text AS n";
const SLOW: &str = "SELECT pg_sleep(2) AS n";
const MISSING: &str = "SELECT nope FROM nowhere";
/// Answers with a command tag no data statement has, desynchronizing the
/// client mid-reply.
const EVIL: &str = "SELECT 'evil' AS n";
const ROW: [(&str, u32); 7] = [
    ("id", 20),
    ("name", 25),
    ("balance", 701),
    ("active", 16),
    ("avatar", 17),
    ("opened", 1184),
    ("note", 25),
];

#[derive(Clone, Copy, PartialEq)]
enum Auth {
    Trust,
    Cleartext,
    Md5,
    Scram,
    /// A server that does not know the password but claims success.
    ScramForged,
    /// A downgraded iteration count below RFC 7677's 4096.
    ScramWeak,
    /// SASLContinue again instead of SASLFinal.
    ScramRepeat,
    /// AuthenticationOk without SASLFinal.
    ScramSkipFinal,
}

#[derive(Clone)]
struct Account {
    name: String,
    balance: f64,
    active: bool,
    avatar: String,
    opened: String,
    note: Option<String>,
}

#[derive(Default)]
struct State {
    accounts: Mutex<BTreeMap<i64, Account>>,
    /// Authenticated sessions.
    connections: AtomicUsize,
    /// Every SQL text received by Parse or Query, in order.
    sql: Mutex<Vec<String>>,
    /// Statements that actually ran (Execute).
    executed: AtomicUsize,
    startup: Mutex<Vec<BTreeMap<String, String>>>,
    /// Bumping it makes every live connection close at its next message.
    generation: AtomicUsize,
    /// Held from BEGIN to its end, like the row locks of a real server.
    transaction: Arc<tokio::sync::Mutex<()>>,
    /// Report `default_transaction_read_only = off` whatever was asked.
    writable: AtomicBool,
}

struct Server {
    addr: SocketAddr,
    state: Arc<State>,
    ca: Option<Vec<u8>>,
}

impl Server {
    fn connections(&self) -> usize {
        self.state.connections.load(Ordering::SeqCst)
    }
    fn balances(&self) -> Vec<(i64, f64)> {
        let accounts = self.state.accounts.lock().unwrap();
        accounts.iter().map(|(id, a)| (*id, a.balance)).collect()
    }
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
    })
}

fn start(auth: Auth, tls: bool) -> Server {
    let (acceptor, ca) = if tls {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["db.test".into()]).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(
            rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
        )
        .unwrap();
        (
            Some(TlsAcceptor::from(Arc::new(config))),
            Some(cert.der().to_vec()),
        )
    } else {
        (None, None)
    };
    let state = Arc::new(State::default());
    let listener = runtime()
        .block_on(TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let shared = state.clone();
    runtime().spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let state = shared.clone();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let _ = session(socket, acceptor, auth, state).await;
            });
        }
    });
    Server { addr, state, ca }
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn put(out: &mut Vec<u8>, tag: u8, body: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&(body.len() as i32 + 4).to_be_bytes());
    out.extend_from_slice(body);
}

fn cstrs(parts: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(part.as_bytes());
        out.push(0);
    }
    out
}

fn error(out: &mut Vec<u8>, code: &str) {
    // Detail text a driver must not hand to the guest.
    let mut body = Vec::new();
    for (kind, text) in [
        (b'S', "ERROR"),
        (b'C', code),
        (
            b'M',
            "duplicate key value violates unique constraint \"accounts_pkey\"",
        ),
        (b'D', "Key (id)=(1) already exists."),
    ] {
        body.push(kind);
        body.extend_from_slice(text.as_bytes());
        body.push(0);
    }
    body.push(0);
    put(out, b'E', &body);
}

async fn read(io: &mut dyn Io) -> Res<(u8, Vec<u8>)> {
    let tag = io.read_u8().await?;
    let len = io.read_i32().await? as usize;
    let mut body = vec![0; len - 4];
    io.read_exact(&mut body).await?;
    Ok((tag, body))
}

struct Fields<'a>(&'a [u8]);
impl<'a> Fields<'a> {
    fn cstr(&mut self) -> &'a str {
        let end = self.0.iter().position(|&b| b == 0).unwrap();
        let s = std::str::from_utf8(&self.0[..end]).unwrap();
        self.0 = &self.0[end + 1..];
        s
    }
    fn i16(&mut self) -> i16 {
        let v = i16::from_be_bytes(self.0[..2].try_into().unwrap());
        self.0 = &self.0[2..];
        v
    }
    fn i32(&mut self) -> i32 {
        let v = i32::from_be_bytes(self.0[..4].try_into().unwrap());
        self.0 = &self.0[4..];
        v
    }
    fn bytes(&mut self, n: usize) -> &'a [u8] {
        let v = &self.0[..n];
        self.0 = &self.0[n..];
        v
    }
}

fn hmac256(key: &[u8], data: &[u8]) -> Vec<u8> {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data)
        .as_ref()
        .to_vec()
}

async fn authenticate(io: &mut dyn Io, auth: Auth, user: &str, read_only: &str) -> Res<bool> {
    let mut out = Vec::new();
    match auth {
        Auth::Trust => {}
        Auth::Cleartext | Auth::Md5 => {
            if auth == Auth::Cleartext {
                put(&mut out, b'R', &3i32.to_be_bytes());
            } else {
                let mut body = 5i32.to_be_bytes().to_vec();
                body.extend_from_slice(&[1, 2, 3, 4]);
                put(&mut out, b'R', &body);
            }
            io.write_all(&out).await?;
            out.clear();
            let (_, body) = read(io).await?;
            let sent = Fields(&body).cstr().to_owned();
            // md5(md5(password || "app") hex || salt [1, 2, 3, 4]) for user "app".
            let expected = match auth {
                Auth::Cleartext => PASSWORD,
                _ if user == "app" => "md57e5732533fdc1399308b0df84b459ecb",
                _ => "",
            };
            if sent != expected {
                error(&mut out, "28P01");
                io.write_all(&out).await?;
                return Ok(false);
            }
        }
        Auth::Scram
        | Auth::ScramForged
        | Auth::ScramWeak
        | Auth::ScramRepeat
        | Auth::ScramSkipFinal => {
            let mut body = 10i32.to_be_bytes().to_vec();
            body.extend_from_slice(&cstrs(&["SCRAM-SHA-256", ""]));
            put(&mut out, b'R', &body);
            io.write_all(&out).await?;
            out.clear();
            let (_, body) = read(io).await?;
            let mut fields = Fields(&body);
            assert_eq!(fields.cstr(), "SCRAM-SHA-256");
            let len = fields.i32() as usize;
            let first = std::str::from_utf8(fields.bytes(len))?.to_owned();
            let bare = first.strip_prefix("n,,").expect("no channel binding");
            let client_nonce = bare.strip_prefix("n=,r=").expect("nonce");
            let nonce = format!("{client_nonce}srvNonce42");
            let salt = b"pepper and salt";
            let iterations = if auth == Auth::ScramWeak { 1024 } else { 4096 };
            let server_first = format!(
                "r={nonce},s={},i={iterations}",
                BASE64_STANDARD.encode(salt)
            );
            let mut body = 11i32.to_be_bytes().to_vec();
            body.extend_from_slice(server_first.as_bytes());
            put(&mut out, b'R', &body);
            io.write_all(&out).await?;
            out.clear();
            let (_, body) = read(io).await?;
            if auth == Auth::ScramRepeat {
                let mut body = 11i32.to_be_bytes().to_vec();
                body.extend_from_slice(server_first.as_bytes());
                put(&mut out, b'R', &body);
                io.write_all(&out).await?;
                let _ = read(io).await;
                return Ok(false);
            }
            let client_final = std::str::from_utf8(&body)?;
            let (without_proof, proof) = client_final.rsplit_once(",p=").unwrap();
            assert_eq!(without_proof, format!("c=biws,r={nonce}"));
            let mut salted = [0; 32];
            pbkdf2::derive(
                pbkdf2::PBKDF2_HMAC_SHA256,
                NonZeroU32::new(4096).unwrap(),
                salt,
                PASSWORD.as_bytes(),
                &mut salted,
            );
            let client_key = hmac256(&salted, b"Client Key");
            let stored_key = digest::digest(&digest::SHA256, &client_key);
            let message = format!("{bare},{server_first},{without_proof}");
            let signature = hmac256(stored_key.as_ref(), message.as_bytes());
            let proof = BASE64_STANDARD.decode(proof)?;
            let recovered: Vec<u8> = proof.iter().zip(&signature).map(|(a, b)| a ^ b).collect();
            if digest::digest(&digest::SHA256, &recovered).as_ref() != stored_key.as_ref() {
                error(&mut out, "28P01");
                io.write_all(&out).await?;
                return Ok(false);
            }
            let server_key = hmac256(&salted, b"Server Key");
            let mut verifier = hmac256(&server_key, message.as_bytes());
            if auth == Auth::ScramForged {
                verifier[0] ^= 1;
            }
            if auth != Auth::ScramSkipFinal {
                let mut body = 12i32.to_be_bytes().to_vec();
                body.extend_from_slice(
                    format!("v={}", BASE64_STANDARD.encode(verifier)).as_bytes(),
                );
                put(&mut out, b'R', &body);
            }
        }
    }
    put(&mut out, b'R', &0i32.to_be_bytes());
    for (name, value) in [
        ("client_encoding", "UTF8"),
        ("DateStyle", "ISO, YMD"),
        ("integer_datetimes", "on"),
        ("server_version", "17.0"),
        ("default_transaction_read_only", read_only),
    ] {
        put(&mut out, b'S', &cstrs(&[name, value]));
    }
    put(&mut out, b'K', &[0, 0, 0, 7, 0, 0, 0, 9]);
    put(&mut out, b'Z', b"I");
    io.write_all(&out).await?;
    Ok(true)
}

/// Result columns as (name, type OID).
type Columns = Vec<(&'static str, u32)>;

/// Parameter types and result columns of the statements this server knows.
fn describe(sql: &str) -> Option<(Vec<u32>, Columns)> {
    Some(match sql {
        ACCOUNT => (vec![20], ROW.to_vec()),
        EVIL => (vec![], vec![("n", 20)]),
        LIST => (vec![], ROW.to_vec()),
        OPEN => (vec![20, 25, 701, 16, 17, 1184, 25], vec![]),
        DEPOSIT => (vec![701, 20], vec![]),
        ECHO => (
            vec![20, 701, 16, 25, 17, 1184, 25],
            vec![
                ("i", 20),
                ("f", 701),
                ("b", 16),
                ("s", 25),
                ("y", 17),
                ("t", 1184),
                ("n", 25),
            ],
        ),
        SLOW => (vec![], vec![("n", 20)]),
        _ => return None,
    })
}

/// `2024-01-02T03:04:05.678Z` as PostgreSQL prints a timestamptz in UTC.
fn pg_time(iso: &str) -> String {
    iso.replace('T', " ").replace('Z', "+00")
}

fn row(id: i64, a: &Account) -> Vec<Option<String>> {
    vec![
        Some(id.to_string()),
        Some(a.name.clone()),
        Some(format!("{}", a.balance)),
        Some(if a.active { "t" } else { "f" }.into()),
        Some(a.avatar.clone()),
        Some(pg_time(&a.opened)),
        a.note.clone(),
    ]
}

type Rows = Vec<Vec<Option<String>>>;

fn run(state: &State, sql: &str, p: &[Option<String>]) -> Result<(Rows, String), &'static str> {
    let text = |i: usize| p[i].clone().unwrap();
    let mut accounts = state.accounts.lock().unwrap();
    Ok(match sql {
        ACCOUNT => {
            let id: i64 = text(0).parse().unwrap();
            let rows: Rows = accounts.get(&id).map(|a| row(id, a)).into_iter().collect();
            let tag = format!("SELECT {}", rows.len());
            (rows, tag)
        }
        LIST => {
            let rows: Rows = accounts.iter().map(|(id, a)| row(*id, a)).collect();
            let tag = format!("SELECT {}", rows.len());
            (rows, tag)
        }
        OPEN => {
            let id: i64 = text(0).parse().unwrap();
            if accounts.contains_key(&id) {
                return Err("23505");
            }
            let account = Account {
                name: text(1),
                balance: text(2).parse().unwrap(),
                active: text(3) == "t",
                avatar: text(4),
                opened: text(5),
                note: p[6].clone(),
            };
            assert!(account.avatar.starts_with("\\x"));
            accounts.insert(id, account);
            (vec![], "INSERT 0 1".into())
        }
        DEPOSIT => {
            let amount: f64 = text(0).parse().unwrap();
            let id: i64 = text(1).parse().unwrap();
            let n = match accounts.get_mut(&id) {
                Some(a) => {
                    a.balance += amount;
                    1
                }
                None => 0,
            };
            (vec![], format!("UPDATE {n}"))
        }
        ECHO => {
            let mut values = p.to_vec();
            values[5] = values[5].as_deref().map(pg_time);
            (vec![values], "SELECT 1".into())
        }
        SLOW => (vec![vec![Some("1".into())]], "SELECT 1".into()),
        EVIL => (vec![], "CREATE TABLE".into()),
        _ => unreachable!("described statement"),
    })
}

async fn session(
    socket: TcpStream,
    tls: Option<TlsAcceptor>,
    auth: Auth,
    state: Arc<State>,
) -> Res<()> {
    let mut socket = socket;
    let len = socket.read_i32().await? as usize;
    let code = socket.read_i32().await?;
    let (mut io, body): (Box<dyn Io>, Vec<u8>) = if code == 80_877_103 {
        let mut io: Box<dyn Io> = match &tls {
            Some(acceptor) => {
                socket.write_all(b"S").await?;
                Box::new(acceptor.accept(socket).await?)
            }
            None => {
                socket.write_all(b"N").await?;
                Box::new(socket)
            }
        };
        let len = io.read_i32().await? as usize;
        let mut body = vec![0; len - 4];
        io.read_exact(&mut body).await?;
        (io, body)
    } else {
        let mut body = code.to_be_bytes().to_vec();
        body.resize(len - 4, 0);
        socket.read_exact(&mut body[4..]).await?;
        (Box::new(socket), body)
    };
    assert_eq!(&body[..4], &196_608i32.to_be_bytes());
    let mut fields = Fields(&body[4..]);
    let mut startup = BTreeMap::new();
    loop {
        let key = fields.cstr();
        if key.is_empty() {
            break;
        }
        startup.insert(key.to_owned(), fields.cstr().to_owned());
    }
    let user = startup.get("user").cloned().unwrap_or_default();
    let read_only = match startup.get("default_transaction_read_only") {
        Some(on) if !state.writable.load(Ordering::SeqCst) => on.clone(),
        _ => "off".to_owned(),
    };
    state.startup.lock().unwrap().push(startup);
    if !authenticate(&mut *io, auth, &user, &read_only).await? {
        return Ok(());
    }
    state.connections.fetch_add(1, Ordering::SeqCst);
    let generation = state.generation.load(Ordering::SeqCst);
    let mut out = Vec::new();
    let mut statement: Option<String> = None;
    let mut portal: Option<(String, Vec<Option<String>>)> = None;
    // Skip messages after an error until Sync.
    let mut skipping = false;
    let mut snapshot: Option<BTreeMap<i64, Account>> = None;
    let mut lock = None;
    let mut aborted = false;
    let result = async {
        loop {
            let (tag, body) = read(&mut *io).await?;
            if state.generation.load(Ordering::SeqCst) != generation {
                return Ok(());
            }
            let mut fields = Fields(&body);
            if skipping && tag != b'S' {
                continue;
            }
            match tag {
                b'P' => {
                    assert_eq!(fields.cstr(), "");
                    let sql = fields.cstr().to_owned();
                    state.sql.lock().unwrap().push(sql.clone());
                    let count = fields.i16();
                    let oids: Vec<u32> = (0..count).map(|_| fields.i32() as u32).collect();
                    match describe(&sql) {
                        // Missing or zero types are inferred, as in PostgreSQL;
                        // the client types every non-text parameter.
                        Some((expected, _))
                            if oids.len() <= expected.len()
                                && oids.iter().zip(&expected).all(|(a, b)| *a == 0 || a == b) =>
                        {
                            statement = Some(sql);
                            put(&mut out, b'1', &[]);
                        }
                        Some(_) => {
                            error(&mut out, "42P18");
                            skipping = true;
                        }
                        None => {
                            error(&mut out, "42P01");
                            skipping = true;
                        }
                    }
                }
                b'D' => {
                    let (params, columns) = describe(statement.as_deref().unwrap()).unwrap();
                    if fields.bytes(1) == b"S" {
                        let mut body = (params.len() as i16).to_be_bytes().to_vec();
                        for oid in params {
                            body.extend_from_slice(&oid.to_be_bytes());
                        }
                        put(&mut out, b't', &body);
                    }
                    if columns.is_empty() {
                        put(&mut out, b'n', &[]);
                    } else {
                        let mut body = (columns.len() as i16).to_be_bytes().to_vec();
                        for (name, oid) in columns {
                            body.extend_from_slice(&cstrs(&[name]));
                            body.extend_from_slice(&[0; 6]);
                            body.extend_from_slice(&oid.to_be_bytes());
                            body.extend_from_slice(&[0, 8, 255, 255, 255, 255, 0, 0]);
                        }
                        put(&mut out, b'T', &body);
                    }
                }
                b'B' => {
                    assert_eq!(fields.cstr(), "");
                    assert_eq!(fields.cstr(), "");
                    assert_eq!((fields.i16(), fields.i16()), (1, 0), "text parameters");
                    let count = fields.i16();
                    let params = (0..count)
                        .map(|_| match fields.i32() {
                            -1 => None,
                            n => {
                                Some(String::from_utf8(fields.bytes(n as usize).to_vec()).unwrap())
                            }
                        })
                        .collect();
                    assert_eq!((fields.i16(), fields.i16()), (1, 0), "text results");
                    portal = Some((statement.clone().unwrap(), params));
                    put(&mut out, b'2', &[]);
                }
                b'E' => {
                    assert_eq!(fields.cstr(), "");
                    let max = fields.i32();
                    let (sql, params) = portal.take().unwrap();
                    if sql == SLOW {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    state.executed.fetch_add(1, Ordering::SeqCst);
                    match run(&state, &sql, &params) {
                        Ok((rows, tag)) => {
                            let more = max > 0 && rows.len() > max as usize;
                            for cells in
                                rows.iter()
                                    .take(if max > 0 { max as usize } else { usize::MAX })
                            {
                                let mut body = (cells.len() as i16).to_be_bytes().to_vec();
                                for cell in cells {
                                    match cell {
                                        Some(text) => {
                                            body.extend_from_slice(
                                                &(text.len() as i32).to_be_bytes(),
                                            );
                                            body.extend_from_slice(text.as_bytes());
                                        }
                                        None => body.extend_from_slice(&(-1i32).to_be_bytes()),
                                    }
                                }
                                put(&mut out, b'D', &body);
                            }
                            if more {
                                put(&mut out, b's', &[]);
                            } else {
                                put(&mut out, b'C', &cstrs(&[&tag]));
                            }
                        }
                        Err(code) => {
                            error(&mut out, code);
                            skipping = true;
                            aborted |= snapshot.is_some();
                        }
                    }
                }
                b'H' => {}
                b'S' => {
                    skipping = false;
                    let status = match (&snapshot, aborted) {
                        (None, _) => b"I",
                        (Some(_), false) => b"T",
                        (Some(_), true) => b"E",
                    };
                    put(&mut out, b'Z', status);
                }
                b'Q' => {
                    let sql = fields.cstr().to_owned();
                    state.sql.lock().unwrap().push(sql.clone());
                    let tag = match sql.as_str() {
                        "BEGIN" | "BEGIN READ ONLY" => {
                            lock = Some(state.transaction.clone().lock_owned().await);
                            snapshot = Some(state.accounts.lock().unwrap().clone());
                            "BEGIN"
                        }
                        "COMMIT" | "ROLLBACK" => {
                            let saved = snapshot.take();
                            if sql == "ROLLBACK" || aborted {
                                *state.accounts.lock().unwrap() = saved.unwrap();
                            }
                            lock = None;
                            if aborted { "ROLLBACK" } else { sql.as_str() }
                        }
                        _ => unreachable!("runtime transaction control only: {sql}"),
                    };
                    let tag = tag.to_owned();
                    aborted = false;
                    put(&mut out, b'C', &cstrs(&[&tag]));
                    let status = if snapshot.is_some() { b"T" } else { b"I" };
                    put(&mut out, b'Z', status);
                }
                b'X' => return Ok(()),
                other => panic!("unexpected frontend message {}", other as char),
            }
            // Like PostgreSQL, flush an ErrorResponse at once, even when the
            // client waits on Flush, which is skipped until Sync.
            if matches!(tag, b'H' | b'S' | b'Q') || skipping {
                io.write_all(&out).await?;
                io.flush().await?;
                out.clear();
            }
        }
    }
    .await;
    // A connection that ends inside a transaction rolls it back.
    if let Some(saved) = snapshot {
        *state.accounts.lock().unwrap() = saved;
    }
    drop(lock);
    result
}

struct Setup {
    policy: Policy,
    _dir: tempfile::TempDir,
}

fn policy(server: &Server, grant: Json, root: Json) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("pg-password"), format!("{PASSWORD}\n")).unwrap();
    let mut base = json!({
        "driver": "postgres",
        "address": server.addr,
        "user": "app",
        "database": "ledger",
        "password_file": "pg-password",
        "statements": {
            "account": ACCOUNT, "list": LIST, "open": OPEN, "deposit": DEPOSIT,
            "echo": ECHO, "slow": SLOW, "missing": MISSING, "evil": EVIL
        }
    });
    if let Some(ca) = &server.ca {
        base["tls"] = json!({"name": "db.test", "ca_der": ca});
    }
    for (key, value) in grant.as_object().unwrap() {
        if value.is_null() {
            base.as_object_mut().unwrap().remove(key);
        } else {
            base[key] = value.clone();
        }
    }
    let mut all = json!({"databases": {"ledger": base}});
    for (key, value) in root.as_object().unwrap() {
        all[key] = value.clone();
    }
    let path = dir.path().join("policy.json");
    std::fs::write(&path, all.to_string()).unwrap();
    Setup {
        policy: Policy::load(path.to_str().unwrap()).unwrap(),
        _dir: dir,
    }
}

const TYPES: &str = r#"
import std.time
struct Account { id: Int, name: String, balance: F64, active: Bool, avatar: Array[Int], opened: time.Timestamp, note: Option[String] }
struct Balance { id: Int, balance: F64 }
"#;

fn exec(src: &str, policy: &Policy) -> String {
    let source = format!("{TYPES}{src}");
    let program = load(&source, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = Vec::new();
    check(&program).unwrap().run_with(&mut out, policy).unwrap();
    String::from_utf8(out).unwrap()
}

const SEED: &str = r#"
async fn seed() -> Result[Unit, String] effects { Async, Database } {
  let at = time.from_millis(1704164645678)?
  let none: Option[String] = None
  let empty: Array[Int] = []
  (await Db.execute("ledger", "open", (1, "Ada 東", 12.5, true, [0, 255], at, none)))?
  (await Db.execute("ledger", "open", (2, "Bob", -0.25, false, empty, at, Some("vip"))))?
  Ok(())
}
"#;

#[test]
fn scram_over_tls_round_trips_typed_values_on_one_pooled_connection() {
    let server = start(Auth::Scram, true);
    let setup = policy(&server, json!({}), json!({}));
    let src = format!(
        r#"{SEED}
async fn main() effects {{ Async, Console, Database }} {{
  println(await seed())
  let one: Result[Array[Account], String] = await Db.query("ledger", "account", 1)
  println(one)
  let absent: Result[Array[Account], String] = await Db.query("ledger", "account", 3)
  println(absent)
  println(await Db.execute("ledger", "deposit", (7.5, 2)))
  let all: Result[Array[Balance], String] = await Db.query("ledger", "list", ())
  println(all)
}}"#
    );
    // Balance has fewer fields than the statement has columns.
    let out = exec(&src, &setup.policy);
    assert_eq!(
        out,
        "Ok(())\n\
         Ok([Account { active: true, avatar: [0, 255], balance: 12.5, id: 1, name: \"Ada 東\", note: None, opened: Timestamp { millis: 1704164645678 } }])\n\
         Ok([])\n\
         Ok(1)\n\
         Err(\"decode: unknown column name\")\n"
    );
    assert_eq!(server.balances(), [(1, 12.5), (2, 7.25)]);
    // Every statement above shared one authenticated connection.
    assert_eq!(server.connections(), 1);
    let startup = &server.state.startup.lock().unwrap()[0];
    for (key, value) in [
        ("user", "app"),
        ("database", "ledger"),
        ("client_encoding", "UTF8"),
        ("TimeZone", "UTC"),
        ("application_name", "shiki"),
    ] {
        assert_eq!(startup[key], value);
    }
    assert!(!startup.contains_key("default_transaction_read_only"));
    // A second program run reuses the idle connection after a Sync check.
    let echo = r#"
struct Echo { i: Int, f: F64, b: Bool, s: String, y: Array[Int], t: time.Timestamp, n: Option[String] }
async fn main() -> Result[Unit, String] effects { Async, Console, Database } {
  let at = time.from_millis(-1)?
  let none: Option[String] = None
  let rows: Array[Echo] = (await Db.query("ledger", "echo", (-9007199254740993, 0.1, true, "it's \"q\" 東", [1, 2, 3], at, none)))?
  println(rows)
  Ok(())
}"#;
    assert_eq!(
        exec(echo, &setup.policy),
        "[Echo { b: true, f: 0.1, i: -9007199254740993, n: None, s: \"it's \\\"q\\\" 東\", t: Timestamp { millis: -1 }, y: [1, 2, 3] }]\n"
    );
    assert_eq!(server.connections(), 1);
    // Only approved statements ever reach the server.
    let approved = [ACCOUNT, LIST, OPEN, DEPOSIT, ECHO];
    for sql in server.state.sql.lock().unwrap().iter() {
        assert!(approved.contains(&sql.as_str()), "{sql}");
    }
}

#[test]
fn transactions_commit_roll_back_and_end_with_their_handle() {
    let server = start(Auth::Scram, false);
    let setup = policy(&server, json!({"max_connections": 2}), json!({}));
    let src = format!(
        r#"{SEED}
async fn transfer(amount: F64, commit: Bool) -> Result[Int, String] effects {{ Async, Database }} {{
  let tx = (await Db.begin("ledger"))?
  let a = (await Db.execute_in(tx, "deposit", (-amount, 1)))?
  let b = (await Db.execute_in(tx, "deposit", (amount, 2)))?
  if commit {{
    (await Db.commit(tx))?
  }} else {{
    (await Db.rollback(tx))?
  }}
  Ok(a + b)
}}
async fn abandon() -> Result[Int, String] effects {{ Async, Database }} {{
  let tx: DbTransaction = (await Db.begin("ledger"))?
  await Db.execute_in(tx, "deposit", (1000.0, 1))
}}
async fn failing() -> Result[Unit, String] effects {{ Async, Console, Database }} {{
  let tx = (await Db.begin("ledger"))?
  println(await Db.execute_in(tx, "deposit", (1.0, 1)))
  let at = time.from_millis(0)?
  let none: Option[String] = None
  let empty: Array[Int] = []
  println(await Db.execute_in(tx, "open", (1, "dup", 0.0, true, empty, at, none)))
  println(await Db.execute_in(tx, "deposit", (1.0, 1)))
  println(await Db.commit(tx))
  Ok(())
}}
async fn main() effects {{ Async, Console, Database }} {{
  println(await seed())
  println(await transfer(5.0, true))
  println(await transfer(100.0, false))
  println(await abandon())
  println(await failing())
}}"#
    );
    assert_eq!(
        exec(&src, &setup.policy),
        "Ok(())\nOk(2)\nOk(2)\nOk(1)\nOk(1)\nErr(\"constraint: SQLSTATE 23505\")\n\
         Err(\"transaction: aborted by an earlier error\")\nErr(\"transaction: aborted by an earlier error\")\nOk(())\n"
    );
    // Only the committed transfer remains; the abandoned and failed ones
    // rolled back. Dropping the open handle discarded its connection.
    assert_eq!(server.balances(), [(1, 7.5), (2, 4.75)]);
    let sql = server.state.sql.lock().unwrap();
    assert_eq!(
        sql.iter()
            .filter(|s| ["BEGIN", "COMMIT", "ROLLBACK"].contains(&s.as_str()))
            .count(),
        4 + 3
    );
    assert!(server.connections() >= 2);
}

#[test]
fn a_bounded_pool_serializes_concurrent_transactions_on_one_connection() {
    let server = start(Auth::Scram, false);
    let setup = policy(&server, json!({"max_connections": 1}), json!({}));
    let src = format!(
        r#"{SEED}
async fn transfer(amount: F64) -> Result[Int, String] effects {{ Async, Clock, Database }} {{
  let tx = (await Db.begin("ledger"))?
  let a = (await Db.execute_in(tx, "deposit", (-amount, 1)))?
  (await Task.sleep(30))?
  let b = (await Db.execute_in(tx, "deposit", (amount, 2)))?
  (await Db.commit(tx))?
  Ok(a + b)
}}
async fn main() effects {{ Async, Console, Clock, Database }} {{
  println(await seed())
  println(await Task.join(transfer(1.0), transfer(2.0), transfer(3.0)))
}}"#
    );
    assert_eq!(exec(&src, &setup.policy), "Ok(())\n[Ok(2), Ok(2), Ok(2)]\n");
    assert_eq!(server.balances(), [(1, 6.5), (2, 5.75)]);
    assert_eq!(server.connections(), 1);
}

#[test]
fn authentication_methods_follow_the_policy() {
    let query = r#"
async fn main() effects { Async, Console, Database } {
  let rows: Result[Array[Account], String] = await Db.query("ledger", "account", 1)
  println(rows)
}"#;
    let ok = "Ok([])\n";
    for (auth, grant, expected) in [
        (Auth::Md5, json!({"auth": ["md5"]}), ok),
        (
            Auth::Md5,
            json!({}),
            "Err(\"auth: the server requested a method the policy does not allow\")\n",
        ),
        (Auth::Cleartext, json!({"auth": ["password"]}), ok),
        (
            Auth::Cleartext,
            json!({"auth": ["scram-sha-256", "md5"]}),
            "Err(\"auth: the server requested a method the policy does not allow\")\n",
        ),
        (
            Auth::Trust,
            json!({"password_file": null, "auth": ["trust"]}),
            ok,
        ),
        // AuthenticationOk without any exchange: a downgrade unless the
        // policy grants passwordless loopback trust.
        (
            Auth::Trust,
            json!({}),
            "Err(\"auth: the server skipped the authentication the policy requires\")\n",
        ),
        (
            Auth::Trust,
            json!({"password_file": null}),
            "Err(\"auth: the server skipped the authentication the policy requires\")\n",
        ),
        (
            Auth::Trust,
            json!({"auth": ["md5", "password"]}),
            "Err(\"auth: the server skipped the authentication the policy requires\")\n",
        ),
        (
            Auth::ScramSkipFinal,
            json!({}),
            "Err(\"auth: incomplete SCRAM exchange\")\n",
        ),
        (
            Auth::ScramWeak,
            json!({}),
            "Err(\"auth: unacceptable SCRAM parameters\")\n",
        ),
        (
            Auth::ScramRepeat,
            json!({}),
            "Err(\"auth: authentication messages out of order\")\n",
        ),
        (
            Auth::Scram,
            json!({"password_file": null}),
            "Err(\"auth: the server requires a password the policy does not provide\")\n",
        ),
        (
            Auth::ScramForged,
            json!({}),
            "Err(\"auth: SCRAM server signature mismatch\")\n",
        ),
        (
            Auth::Md5,
            json!({"auth": ["md5"], "user": "intruder"}),
            "Err(\"auth: SQLSTATE 28P01\")\n",
        ),
    ] {
        let server = start(auth, false);
        let setup = policy(&server, grant.clone(), json!({}));
        assert_eq!(exec(query, &setup.policy), expected, "{grant}");
    }
    // A wrong password fails the server's SCRAM proof check.
    let server = start(Auth::Scram, false);
    let setup = policy(&server, json!({}), json!({}));
    std::fs::write(setup._dir.path().join("pg-password"), "wrong").unwrap();
    assert_eq!(
        exec(query, &setup.policy),
        "Err(\"auth: SQLSTATE 28P01\")\n"
    );
    assert_eq!(server.connections(), 0);
}

#[test]
fn tls_and_policy_grants_are_enforced_before_any_statement() {
    let query = r#"
async fn main() effects { Async, Console, Database } {
  let rows: Result[Array[Account], String] = await Db.query("ledger", "account", 1)
  println(rows)
  let other: Result[Array[Account], String] = await Db.query("other", "account", 1)
  println(other)
  let raw: Result[Array[Account], String] = await Db.query("ledger", "SELECT id FROM accounts", ())
  println(raw)
}"#;
    let denied = "Err(\"permission denied: Db.query\")\n";
    // The server declines SSLRequest: never fall back to plaintext.
    let plain = start(Auth::Scram, false);
    let ca = start(Auth::Scram, true).ca;
    let setup = policy(
        &plain,
        json!({"tls": {"name": "db.test", "ca_der": ca}}),
        json!({}),
    );
    assert_eq!(
        exec(query, &setup.policy),
        format!("Err(\"tls: the server refused TLS\")\n{denied}{denied}")
    );
    // The certificate must match the granted name and CA.
    let secure = start(Auth::Scram, true);
    for tls in [
        json!({"name": "other.test", "ca_der": secure.ca}),
        json!({"name": "db.test", "ca_der": ca}),
        json!({"name": "db.test"}),
    ] {
        let setup = policy(&secure, json!({ "tls": tls }), json!({}));
        assert!(
            exec(query, &setup.policy)
                .starts_with("Err(\"tls: handshake or certificate verification failed\")\n"),
            "{tls}"
        );
    }
    assert_eq!(plain.connections() + secure.connections(), 0);
    assert!(plain.state.sql.lock().unwrap().is_empty());
    // Policy::load rejects plaintext beyond loopback and non-data statements.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("policy.json");
    for (grant, message) in [
        (
            json!({"driver": "postgres", "address": "192.0.2.1:5432", "user": "app", "database": "db", "statements": {}}),
            "requires tls",
        ),
        (
            json!({"driver": "postgres", "address": "127.0.0.1:5432", "user": "app", "database": "db", "statements": {"x": "BEGIN"}}),
            "invalid statement",
        ),
        (
            json!({"driver": "postgres", "address": "127.0.0.1:5432", "user": "app", "database": "db", "statements": {"x": "SELECT 1; COMMIT"}, "auth": ["kerberos"]}),
            "unknown variant",
        ),
        (
            json!({"driver": "postgres", "address": "127.0.0.1:5432", "user": "app", "database": "db", "statements": {}, "password_env": "A", "password_file": "b"}),
            "at most one",
        ),
        (
            json!({"driver": "mysql", "statements": {}}),
            "unknown variant",
        ),
        // PostgreSQL nests block comments: this SELECT is inside one.
        (
            json!({"driver": "postgres", "address": "127.0.0.1:5432", "user": "app", "database": "db", "statements": {"x": "/* /* */ SELECT */ DROP TABLE x"}}),
            "invalid statement",
        ),
        (
            json!({"driver": "postgres", "address": "127.0.0.1:5432", "user": "app", "database": "db", "statements": {}, "auth": ["trust"], "password_env": "A"}),
            "trust is only",
        ),
        (
            json!({"driver": "postgres", "address": "192.0.2.1:5432", "user": "app", "database": "db", "statements": {}, "auth": ["trust"], "tls": {"name": "db.test"}}),
            "trust is only",
        ),
    ] {
        std::fs::write(&path, json!({"databases": {"x": grant}}).to_string()).unwrap();
        let error = Policy::load(path.to_str().unwrap()).err().unwrap();
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn server_errors_are_classified_without_server_text_and_kinds_are_checked_first() {
    let server = start(Auth::Scram, false);
    let setup = policy(&server, json!({}), json!({}));
    let src = format!(
        r#"{SEED}
struct Wrong {{ id: Int, name: String, balance: Int, active: Bool, avatar: Array[Int], opened: time.Timestamp, note: Option[String] }}
async fn main() effects {{ Async, Console, Database }} {{
  println(await seed())
  println(await seed())
  let rows: Result[Array[Account], String] = await Db.query("ledger", "deposit", (1.0, 1))
  println(rows)
  println(await Db.execute("ledger", "list", ()))
  let few: Result[Array[Account], String] = await Db.query("ledger", "account", ())
  println(few)
  let missing: Result[Array[Account], String] = await Db.query("ledger", "missing", ())
  println(missing)
  let wrong: Result[Array[Wrong], String] = await Db.query("ledger", "list", ())
  println(wrong)
  let ok: Result[Array[Account], String] = await Db.query("ledger", "account", 2)
  println(ok)
}}"#
    );
    let out = exec(&src, &setup.policy);
    assert_eq!(
        out,
        "Ok(())\nErr(\"constraint: SQLSTATE 23505\")\n\
         Err(\"query: statement returns no rows; use Db.execute\")\n\
         Err(\"query: statement returns rows; use Db.query\")\n\
         Err(\"query: expected positional parameters matching the statement\")\n\
         Err(\"query: SQLSTATE 42P01\")\n\
         Err(\"decode: column balance: invalid SQL column type or value\")\n\
         Ok([Account { active: false, avatar: [], balance: -0.25, id: 2, name: \"Bob\", note: Some(\"vip\"), opened: Timestamp { millis: 1704164645678 } }])\n"
    );
    assert!(!out.contains("Key") && !out.contains("accounts_pkey"));
    // seed twice (2 + 1 statements reached Execute), the decode and the
    // final query ran; the kind and arity mismatches never executed.
    assert_eq!(server.state.executed.load(Ordering::SeqCst), 3 + 1 + 1);
    // One connection served all of it: errors ended with ReadyForQuery.
    assert_eq!(server.connections(), 1);
}

#[test]
fn row_limits_timeouts_and_dead_idle_connections() {
    let server = start(Auth::Scram, false);
    let setup = policy(&server, json!({"row_limit": 1}), json!({"timeout_ms": 400}));
    let src = format!(
        r#"{SEED}
struct N {{ n: Int }}
async fn main() effects {{ Async, Console, Database }} {{
  println(await seed())
  let all: Result[Array[Account], String] = await Db.query("ledger", "list", ())
  println(all)
  let slow: Result[Array[N], String] = await Db.query("ledger", "slow", ())
  println(slow)
  let one: Result[Array[Balance], String] = await Db.query("ledger", "list", ())
  println(one.is_err())
  println(await Db.execute("ledger", "deposit", (1.0, 1)))
}}"#
    );
    assert_eq!(
        exec(&src, &setup.policy),
        "Ok(())\nErr(\"limit: more than 1 rows\")\n\
         Err(\"timeout: database operation timed out or was cancelled\")\ntrue\nOk(1)\n"
    );
    // The timed-out connection was discarded and replaced.
    assert_eq!(server.connections(), 2);
    // The server drops every idle connection; the next call notices during
    // its Sync health check and reconnects instead of failing.
    server.state.generation.fetch_add(1, Ordering::SeqCst);
    let again = r#"
async fn main() effects { Async, Console, Database } {
  println(await Db.execute("ledger", "deposit", (1.0, 1)))
}"#;
    assert_eq!(exec(again, &setup.policy), "Ok(1)\n");
    assert_eq!(server.connections(), 3);
    assert_eq!(server.balances(), [(1, 14.5), (2, -0.25)]);
}

#[test]
fn read_only_databases_start_read_only_sessions() {
    let server = start(Auth::Scram, false);
    let setup = policy(&server, json!({"read_only": true}), json!({}));
    let src = r#"
async fn main() -> Result[Unit, String] effects { Async, Console, Database } {
  let tx = (await Db.begin("ledger"))?
  let rows: Array[Account] = (await Db.query_in(tx, "account", 1))?
  println(rows)
  (await Db.commit(tx))?
  println(await Db.commit(tx))
  Ok(())
}"#;
    assert_eq!(
        exec(src, &setup.policy),
        "[]\nErr(\"transaction: already finished\")\n"
    );
    let startup = &server.state.startup.lock().unwrap()[0];
    assert_eq!(startup["default_transaction_read_only"], "on");
    assert_eq!(startup["bytea_output"], "hex");
    assert!(
        server
            .state
            .sql
            .lock()
            .unwrap()
            .contains(&"BEGIN READ ONLY".to_owned())
    );
}

#[test]
fn a_server_ignoring_read_only_is_refused() {
    let server = start(Auth::Scram, false);
    server.state.writable.store(true, Ordering::SeqCst);
    let setup = policy(&server, json!({"read_only": true}), json!({}));
    let query = r#"
async fn main() effects { Async, Console, Database } {
  let rows: Result[Array[Account], String] = await Db.query("ledger", "account", 1)
  println(rows)
}"#;
    assert_eq!(
        exec(query, &setup.policy),
        "Err(\"protocol: unsupported server setting default_transaction_read_only\")\n"
    );
    // A writable grant accepts the same server.
    let setup = policy(&server, json!({}), json!({}));
    assert_eq!(exec(query, &setup.policy), "Ok([])\n");
}

#[test]
fn a_desynchronized_connection_is_dropped_without_further_commands() {
    let server = start(Auth::Scram, false);
    let setup = policy(&server, json!({"max_connections": 1}), json!({}));
    let src = format!(
        r#"{SEED}
struct N {{ n: Int }}
async fn evil() -> Result[Unit, String] effects {{ Async, Console, Database }} {{
  let tx = (await Db.begin("ledger"))?
  println(await Db.execute_in(tx, "deposit", (1.0, 1)))
  let rows: Result[Array[N], String] = await Db.query_in(tx, "evil", ())
  println(rows)
  println(await Db.rollback(tx))
  Ok(())
}}
async fn after() -> Result[Int, String] effects {{ Async, Database }} {{
  let tx = (await Db.begin("ledger"))?
  let n = (await Db.execute_in(tx, "deposit", (10.0, 1)))?
  (await Db.commit(tx))?
  Ok(n)
}}
async fn main() effects {{ Async, Console, Database }} {{
  println(await seed())
  println(await evil())
  println(await after())
}}"#
    );
    assert_eq!(
        exec(&src, &setup.policy),
        "Ok(())\nOk(1)\nErr(\"protocol: unexpected command\")\n\
         Err(\"transaction: aborted by an earlier error\")\nOk(())\nOk(1)\n"
    );
    // The client sent nothing after the unexpected reply: no ROLLBACK read
    // a stale ReadyForQuery, and the connection was closed, not pooled.
    let sql = server.state.sql.lock().unwrap().clone();
    let at = sql.iter().position(|s| s == EVIL).unwrap();
    assert_eq!(sql[at + 1], "BEGIN", "{sql:?}");
    assert!(!sql.contains(&"ROLLBACK".to_owned()), "{sql:?}");
    assert_eq!(server.connections(), 2);
    // The server rolled the abandoned deposit back on disconnect.
    assert_eq!(server.balances(), [(1, 22.5), (2, -0.25)]);
}
