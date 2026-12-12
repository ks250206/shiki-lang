//! Explicit DNS, authenticated HTTPS, stream I/O and a single loopback request.
//! Resolving a name never authorizes an address. TLS connects to an exact
//! granted numeric address, with a separately granted certificate identity.
mod http3;

use super::{
    Control, Error, LIMIT, Policy, Result, Value, array, files, http, int, string, sync::handle,
    text,
};
use serde::Deserialize;
use shiki_syntax::{Literal, Span};
use std::{
    cell::{Cell, RefCell},
    io::{ErrorKind, Read, Write},
    net::{Shutdown, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{
    TlsAcceptor, TlsConnector,
    rustls::{
        ClientConfig, RootCertStore, ServerConfig,
        pki_types::{CertificateDer, ServerName},
    },
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Endpoint {
    address: SocketAddr,
    name: String,
    #[serde(default)]
    ca_der: Option<Vec<u8>>,
}

fn dns_name(name: &str) -> Result<ServerName<'static>> {
    let id = ServerName::try_from(name.to_owned()).map_err(|_| "expected a DNS name")?;
    if !matches!(id, ServerName::DnsName(_)) {
        return Err("expected a DNS name".into());
    }
    Ok(id)
}

impl Endpoint {
    fn config(&self) -> Result<ClientConfig> {
        let mut roots = RootCertStore::empty();
        if let Some(der) = &self.ca_der {
            roots.add(CertificateDer::from(der.clone()))?;
        } else {
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
        let config = ClientConfig::builder_with_provider(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        Ok(config)
    }

    async fn get(&self, path: &str) -> Result<Value> {
        let id = dns_name(&self.name)?;
        if !path.starts_with('/') || path.len() > LIMIT {
            return Err("invalid HTTPS path".into());
        }
        let config = self.config()?;
        let socket = TcpStream::connect(self.address).await?;
        let stream = TlsConnector::from(Arc::new(config))
            .connect(id, socket)
            .await?;
        let host = if self.address.port() == 443 {
            self.name.clone()
        } else {
            format!("{}:{}", self.name, self.address.port())
        };
        http(stream, host, path, None).await.map(string)
    }
}

// Store a nonblocking OS socket, independent of the short-lived reactor of
// any one task. Never hold the state lock across an await.
struct Stream(Mutex<Option<std::net::TcpStream>>);

impl Stream {
    async fn io(&self, op: &str, args: &[Value]) -> Result<Value> {
        let unit = Value::Lit(Literal::Unit);
        let mut socket = {
            let mut state = self.0.lock().unwrap();
            if op == "Tcp.close" {
                if let Some(s) = state.take() {
                    let _ = s.shutdown(Shutdown::Both);
                }
                return Ok(unit);
            }
            state.as_ref().ok_or("stream closed")?.try_clone()?
        };
        let pause = || tokio::time::sleep(Duration::from_millis(3));
        if op == "Tcp.read" {
            let n = usize::try_from(args[1].integer())
                .ok()
                .filter(|n| (1..=LIMIT).contains(n))
                .ok_or("expected a read size of 1..65536")?;
            let mut bytes = vec![0; n];
            loop {
                match socket.read(&mut bytes) {
                    Ok(n) => {
                        return Value::array(
                            bytes[..n].iter().map(|v| int(i64::from(*v))).collect(),
                            Span::default(),
                        )
                        .map_err(|d| d.message.into());
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => pause().await,
                    Err(e) => return Err(e.into()),
                }
            }
        }
        let values = array(&args[1]);
        if values.len() > LIMIT {
            return Err("write exceeds 64 KiB".into());
        }
        let bytes = values
            .iter()
            .map(|v| u8::try_from(v.integer()))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| "expected bytes in 0..255")?;
        let mut remaining = bytes.as_slice();
        while !remaining.is_empty() {
            match socket.write(remaining) {
                Ok(0) => return Err("stream closed".into()),
                Ok(n) => remaining = &remaining[n..],
                Err(e) if e.kind() == ErrorKind::WouldBlock => pause().await,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(unit)
    }
}

impl Policy {
    pub(super) async fn network_op(&self, op: &str, args: &[Value]) -> Result<Value> {
        let denied = || -> Error { format!("permission denied: {op}").into() };
        match op {
            "Dns.resolve" => {
                let name = text(&args[0]);
                let port = u16::try_from(args[1].integer()).map_err(|_| "invalid DNS port")?;
                if !self.dns.iter().any(|n| n == name)
                    || port == 0
                    || !self.network.iter().any(|a| a.port() == port)
                {
                    return Err(denied());
                }
                dns_name(name)?;
                let mut addresses = Vec::new();
                for addr in tokio::net::lookup_host((name, port)).await? {
                    if self.network.contains(&addr) && !addresses.contains(&addr) {
                        addresses.push(addr);
                    }
                }
                if addresses.is_empty() {
                    return Err(denied());
                }
                files::strings(addresses.iter().map(ToString::to_string).collect())
            }
            "Https.get" => {
                let name = text(&args[0]);
                let addr = text(&args[1]).parse::<SocketAddr>()?;
                if !self.network.contains(&addr) {
                    return Err(denied());
                }
                self.tls
                    .iter()
                    .find(|e| e.address == addr && e.name == name)
                    .ok_or_else(denied)?
                    .get(text(&args[2]))
                    .await
            }
            "Tcp.connect" => {
                let addr = text(&args[0]).parse::<SocketAddr>()?;
                if !self.network.contains(&addr) {
                    return Err(denied());
                }
                let stream = TcpStream::connect(addr).await?.into_std()?;
                Ok(Value::Handle(
                    "TcpStream",
                    Arc::new(Stream(Mutex::new(Some(stream)))),
                ))
            }
            "Tcp.read" | "Tcp.write" | "Tcp.close" => handle::<Stream>(&args[0]).io(op, args).await,
            _ => unreachable!("checked network operation"),
        }
    }

    pub(crate) fn serve(
        &self,
        ctrl: &Control,
        addr: &Value,
        handler: impl FnMut(Vec<Value>) -> std::result::Result<String, ()>,
    ) -> std::result::Result<Value, String> {
        let addr = text(addr)
            .parse::<SocketAddr>()
            .map_err(|e| e.to_string())?;
        if !addr.ip().is_loopback() || addr.port() == 0 || !self.listen.contains(&addr) {
            return Err("permission denied: Http.serve_once".into());
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?
            .block_on(async {
                tokio::select! {
                    biased;
                    _=ctrl.interrupt()=>Err("timeout or cancellation".into()),
                    result=serve_once(addr,handler)=>result.map_err(|e| e.to_string())
                }
            })
    }
}

async fn serve_once(
    addr: SocketAddr,
    handler: impl FnMut(Vec<Value>) -> std::result::Result<String, ()>,
) -> Result<Value> {
    use http_body_util::{BodyExt, Full, Limited};
    use hyper::{
        Method, Request, Response,
        body::{Bytes, Incoming},
        server::conn::http1,
        service::service_fn,
    };
    let listener = TcpListener::bind(addr).await?;
    let (socket, peer) = listener.accept().await?;
    drop(listener);
    if !peer.ip().is_loopback() {
        return Err("expected loopback peer".into());
    }
    let handler = RefCell::new(handler);
    let served = Cell::new(false);
    let service = service_fn(|request: Request<Incoming>| async {
        let reply = |status, body: String| {
            Response::builder()
                .status(status)
                .header("content-type", "text/plain; charset=utf-8")
                .body(Full::new(Bytes::from(body)))
        };
        if !matches!(*request.method(), Method::GET | Method::POST) {
            return reply(405, "unsupported method".into());
        }
        if request.uri().authority().is_some() || !request.uri().path().starts_with('/') {
            return reply(400, "expected an origin-form target".into());
        }
        let method = request.method().to_string();
        let path = request.uri().to_string();
        let Ok(body) = Limited::new(request.into_body(), LIMIT).collect().await else {
            return reply(413, "invalid or oversized body".into());
        };
        let Ok(body) = String::from_utf8(body.to_bytes().to_vec()) else {
            return reply(400, "expected UTF-8".into());
        };
        match handler.borrow_mut()(vec![string(method), string(path), string(body)]) {
            Ok(response) if response.len() <= LIMIT => {
                served.set(true);
                reply(200, response)
            }
            _ => reply(500, "handler failed".into()),
        }
    });
    http1::Builder::new()
        .keep_alive(false)
        .max_buf_size(LIMIT)
        .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
        .await?;
    if !served.get() {
        return Err("HTTP request rejected".into());
    }
    Ok(Value::Lit(Literal::Unit))
}

// Certificate and PKCS#8 key files belong to the policy, never to the program.
// Resolve them once, relative to that same policy, before any listener starts.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    address: SocketAddr,
    certificate: std::path::PathBuf,
    key: std::path::PathBuf,
    #[serde(default)]
    intermediates: Vec<std::path::PathBuf>,
    #[serde(skip)]
    config: Option<ServerConfig>,
}

impl Identity {
    pub(super) fn resolve(&mut self, base: &std::path::Path) -> Result<()> {
        use tokio_rustls::rustls::pki_types::PrivatePkcs8KeyDer;
        let read = |file: &std::path::PathBuf| -> Result<Vec<u8>> {
            let mut bytes = Vec::new();
            let input = std::fs::File::open(base.join(file))?;
            if !input.metadata()?.is_file() {
                return Err("expected a TLS identity file".into());
            }
            input.take((LIMIT + 1) as u64).read_to_end(&mut bytes)?;
            if bytes.is_empty() || bytes.len() > LIMIT {
                return Err("invalid TLS identity size".into());
            }
            Ok(bytes)
        };
        if self.intermediates.len() > 8 {
            return Err("TLS certificate chain too long".into());
        }
        let chain = std::iter::once(&self.certificate)
            .chain(&self.intermediates)
            .map(|p| read(p).map(CertificateDer::from))
            .collect::<Result<Vec<_>>>()?;
        let config = ServerConfig::builder_with_provider(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, PrivatePkcs8KeyDer::from(read(&self.key)?).into())?;
        self.config = Some(config);
        Ok(())
    }
}

impl Policy {
    pub(super) fn tls_listener_allowed(&self, addr: SocketAddr) -> bool {
        addr.ip().is_loopback()
            && addr.port() != 0
            && self.listen.contains(&addr)
            && self
                .tls_listen
                .iter()
                .any(|id| id.address == addr && id.config.is_some())
    }

    pub(super) fn tls_acceptor(&self, addr: SocketAddr, h2: bool) -> Result<TlsAcceptor> {
        if !self.tls_listener_allowed(addr) {
            return Err("permission denied: TLS listener".into());
        }
        let mut config = self
            .tls_listen
            .iter()
            .find(|id| id.address == addr)
            .and_then(|id| id.config.clone())
            .ok_or("missing TLS identity")?;
        if h2 {
            config.alpn_protocols.push(b"h2".to_vec());
        }
        config.alpn_protocols.push(b"http/1.1".to_vec());
        Ok(TlsAcceptor::from(Arc::new(config)))
    }

    pub(super) async fn tls_accept(
        &self,
        addr: SocketAddr,
        socket: TcpStream,
    ) -> Result<tokio_rustls::server::TlsStream<TcpStream>> {
        Ok(self.tls_acceptor(addr, false)?.accept(socket).await?)
    }

    pub(super) async fn tls_connect(
        &self,
        name: &str,
        addr: SocketAddr,
    ) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
        self.tls_connect_protocols(name, addr, false).await
    }

    pub(super) async fn tls_connect_protocols(
        &self,
        name: &str,
        addr: SocketAddr,
        h2: bool,
    ) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
        let endpoint = self
            .tls
            .iter()
            .find(|e| self.network.contains(&addr) && e.address == addr && e.name == name)
            .ok_or("permission denied: TLS connection")?;
        let id = dns_name(name)?;
        let mut config = endpoint.config()?;
        if h2 {
            config.alpn_protocols.push(b"h2".to_vec());
        }
        config.alpn_protocols.push(b"http/1.1".to_vec());
        let stream = TcpStream::connect(addr).await?;
        Ok(TlsConnector::from(Arc::new(config))
            .connect(id, stream)
            .await?)
    }
}
