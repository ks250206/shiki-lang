//! Explicit DNS, authenticated HTTPS, stream I/O and single-request HTTP.
//! Resolving a name never authorizes an address. TLS connects to an exact
//! granted numeric address, with a separately granted certificate identity, or
//! to a host that `https_hosts` names (ADR 0472).
mod datagram;
mod http3;
mod https_hosts;
mod listener;
mod peers;
mod smtp;
mod tcp;
mod tls;
mod udp;

use super::{Control, Error, LIMIT, Policy, Result, Value, array, files, http, string, text};
pub(super) use datagram::{Grants as UdpGrants, canonical};
pub use https_hosts::https_key;
pub(super) use https_hosts::{HttpsHosts, Target};
pub(super) use peers::{HttpClients, Peers, TcpListeners};
use shiki_syntax::Literal;
pub(super) use smtp::Grant as SmtpGrant;
use std::{
    cell::{Cell, RefCell},
    net::SocketAddr,
    sync::Arc,
};
pub(super) use tcp::{finish_scan, is_tls_op as is_tcp_tls_op, prepare_send_bytes};
pub(super) use tls::{Endpoint, Identity, client_config, dns_name};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

impl Endpoint {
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
        let config = self
            .tls_listen
            .iter()
            .find(|id| id.address == addr)
            .and_then(|id| id.server_config(h2))
            .ok_or("missing TLS identity")?;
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

    /// Verified TLS to a host that `https_hosts` names.
    pub(super) async fn tls_connect_host(
        &self,
        op: &str,
        target: &Target,
        protocols: &[&[u8]],
    ) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
        let id = dns_name(&target.name)?;
        let (stream, address) = target.connect(op, &self.network, self.timeout()).await?;
        let mut config = tls::host_config(&self.tls, &target.name, address)?;
        config.alpn_protocols = protocols.iter().map(|p| p.to_vec()).collect();
        Ok(TlsConnector::from(Arc::new(config))
            .connect(id, stream)
            .await?)
    }

    pub(super) async fn https_host_get(&self, target: Target, path: &str) -> Result<Value> {
        if !path.starts_with('/') || path.len() > LIMIT {
            return Err("invalid HTTPS path".into());
        }
        let stream = self.tls_connect_host("Http.get", &target, &[]).await?;
        http(stream, target.authority(), path, None, self.receive_limit.0)
            .await
            .map(string)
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

impl Policy {
    pub(super) async fn smtp_send(&self, ctrl: &Control, a: &[Value]) -> Result<Value> {
        let recipients: Vec<&str> = array(&a[3]).iter().map(text).collect();
        let envelope = [text(&a[0]), text(&a[1]), text(&a[2])];
        let mail = smtp::authorize(
            &self.smtp,
            &self.network,
            envelope,
            &recipients,
            text(&a[4]),
        )?;
        let stop = || ctrl.interrupt();
        mail.send(&stop).await.map(string)
    }

    pub(super) fn http_peers(&self, address: SocketAddr) -> Option<Peers> {
        self.http_clients.peers(&self.listen, address)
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
