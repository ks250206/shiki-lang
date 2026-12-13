//! Explicit DNS, authenticated HTTPS, stream I/O and single-request HTTP.
//! Resolving a name never authorizes an address. TLS connects to an exact
//! granted numeric address, with a separately granted certificate identity.
mod http3;
mod smtp;
mod tcp;
mod udp;

use super::{Control, Error, LIMIT, Policy, Result, Value, files, http, string, text};
use serde::Deserialize;
use shiki_syntax::Literal;
pub(super) use smtp::Grant as SmtpGrant;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::Read,
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
pub(super) use tcp::is_tls_op as is_tcp_tls_op;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{
    TlsAcceptor, TlsConnector,
    rustls::{
        ClientConfig, RootCertStore, ServerConfig,
        pki_types::{CertificateDer, ServerName},
    },
};
pub(super) use udp::Grants as UdpGrants;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Endpoint {
    address: SocketAddr,
    name: String,
    #[serde(default)]
    ca_der: Option<Vec<u8>>,
}

pub(super) fn dns_name(name: &str) -> Result<ServerName<'static>> {
    let id = ServerName::try_from(name.to_owned()).map_err(|_| "expected a DNS name")?;
    if !matches!(id, ServerName::DnsName(_)) {
        return Err("expected a DNS name".into());
    }
    Ok(id)
}

/// A verifying TLS client: one pinned CA certificate, or the Web PKI roots.
pub(super) fn client_config(ca_der: Option<&[u8]>) -> Result<ClientConfig> {
    let mut roots = RootCertStore::empty();
    if let Some(der) = ca_der {
        roots.add(CertificateDer::from(der.to_vec()))?;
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

impl Endpoint {
    fn config(&self) -> Result<ClientConfig> {
        client_config(self.ca_der.as_deref())
    }

    async fn get(&self, path: &str, limit: usize) -> Result<Value> {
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
        http(stream, host, path, None, limit).await.map(string)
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
                    .get(text(&args[2]), self.receive_limit.0)
                    .await
            }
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
        let peers = self
            .http_peers(addr)
            .ok_or("permission denied: Http.serve_once")?;
        let ctrl = Control {
            host_timeout: Some(self.timeout()),
            ..ctrl.clone()
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?
            .block_on(async {
                tokio::select! {
                    biased;
                    _=ctrl.interrupt()=>Err("timeout or cancellation".into()),
                    result=serve_once(addr,peers,handler,self.receive_limit.0)=>result.map_err(|e| e.to_string())
                }
            })
    }
}

async fn serve_once(
    addr: SocketAddr,
    peers: Peers,
    handler: impl FnMut(Vec<Value>) -> std::result::Result<String, ()>,
    limit: usize,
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
    if !peers.allows(peer.ip()) {
        return Err("permission denied: HTTP client".into());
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
        let Ok(body) = Limited::new(request.into_body(), limit).collect().await else {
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
        self.http_peers(addr).is_some()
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

    pub(super) async fn tls_connect_raw(
        &self,
        name: &str,
        addr: SocketAddr,
    ) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
        let endpoint = self
            .tls
            .iter()
            .find(|e| self.network.contains(&addr) && e.address == addr && e.name == name)
            .ok_or("permission denied: Tcp.connect_tls")?;
        let id = dns_name(name)?;
        let config = endpoint.config()?;
        let stream = TcpStream::connect(addr).await?;
        Ok(TlsConnector::from(Arc::new(config))
            .connect(id, stream)
            .await?)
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

// An inbound grant is scoped to exactly one HTTP listener. Neither another
// port nor a WebSocket or outbound connection inherits its permissions.
#[derive(Default, Deserialize)]
#[serde(try_from = "Vec<ClientRule>")]
pub(super) struct HttpClients(HashMap<SocketAddr, Arc<[ipnet::IpNet]>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientRule {
    address: SocketAddr,
    allow: Vec<String>,
}

impl TryFrom<Vec<ClientRule>> for HttpClients {
    type Error = &'static str;

    fn try_from(rules: Vec<ClientRule>) -> std::result::Result<Self, Self::Error> {
        let mut grants = HashMap::new();
        for rule in rules {
            if rule.address.port() == 0 || rule.allow.is_empty() {
                return Err("http_clients requires a nonzero port and at least one CIDR");
            }
            let ranges = rule
                .allow
                .iter()
                .map(|s| {
                    let range = s
                        .parse::<ipnet::IpNet>()
                        .map_err(|_| "invalid http_clients CIDR")?;
                    if range != range.trunc() {
                        return Err("http_clients must use a network address without host bits");
                    }
                    Ok(range)
                })
                .collect::<std::result::Result<Vec<_>, Self::Error>>()?;
            if grants.insert(rule.address, ranges.into()).is_some() {
                return Err("duplicate http_clients listener");
            }
        }
        Ok(Self(grants))
    }
}

pub(super) struct Peers(Option<Arc<[ipnet::IpNet]>>);

impl Peers {
    pub(super) fn allows(&self, peer: IpAddr) -> bool {
        // A dual-stack listener can see IPv4 clients as ::ffff:a.b.c.d.
        let peer = peer.to_canonical();
        match &self.0 {
            Some(ranges) => ranges.iter().any(|range| range.contains(&peer)),
            None => peer.is_loopback(),
        }
    }
}

impl Policy {
    pub(super) fn http_peers(&self, address: SocketAddr) -> Option<Peers> {
        if address.port() == 0 || !self.listen.contains(&address) {
            return None;
        }
        let ranges = self.http_clients.0.get(&address);
        if ranges.is_none() && !address.ip().is_loopback() {
            return None;
        }
        Some(Peers(ranges.cloned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_peers_match_ipv4_mapped_and_ipv6_addresses_without_crossing_families() {
        let local = "127.0.0.1:8080";
        let bind = "[::]:8080";
        let policy: Policy = serde_json::from_value(serde_json::json!({
            "listen":[local, bind],
            "http_clients":[{"address":bind,"allow":["192.0.2.0/24","2001:db8:abcd::/48"]}]
        }))
        .unwrap();
        let defaults = policy.http_peers(local.parse().unwrap()).unwrap();
        assert!(defaults.allows("127.0.0.2".parse().unwrap()));
        assert!(!defaults.allows("192.0.2.7".parse().unwrap()));
        let explicit = policy.http_peers(bind.parse().unwrap()).unwrap();
        for addr in ["192.0.2.7", "::ffff:192.0.2.7", "2001:db8:abcd:1::2"] {
            assert!(explicit.allows(addr.parse().unwrap()), "{addr}");
        }
        for addr in [
            "127.0.0.1",
            "::1",
            "::ffff:192.0.3.1",
            "192.0.3.7",
            "2001:db8:abce::1",
        ] {
            assert!(!explicit.allows(addr.parse().unwrap()), "{addr}");
        }
    }
}
