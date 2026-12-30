//! The network grants of a policy.
#[path = "../../../shiki-interpreter/src/host/network/datagram.rs"]
mod datagram;
#[path = "../../../shiki-interpreter/src/host/network/https_hosts.rs"]
#[cfg_attr(not(feature = "https"), allow(dead_code))]
mod https_hosts;
#[path = "../../../shiki-interpreter/src/host/network/peers.rs"]
mod peers;
#[cfg(feature = "http3")]
#[path = "../../../shiki-interpreter/src/host/network/http3/quic.rs"]
pub(in crate::host) mod quic;
#[cfg(feature = "smtp")]
#[path = "../../../shiki-interpreter/src/host/network/smtp.rs"]
pub(in crate::host) mod smtp;
#[cfg(feature = "tls")]
#[path = "../../../shiki-interpreter/src/host/network/tls.rs"]
mod tls;

use super::{Bound, LIMIT, Result};
use datagram::Grants;
use https_hosts::HttpsHosts;
#[cfg(feature = "https")]
pub(crate) use https_hosts::Target;
pub(crate) use peers::Peers;
use peers::{HttpClients, TcpListeners};
use std::{net::SocketAddr, sync::OnceLock, time::Duration};
#[cfg(feature = "tls")]
pub(in crate::host) use tls::{Endpoint, client_config, dns_name};

pub(crate) const DATAGRAM: usize = datagram::DATAGRAM;
pub(crate) const TCP_LISTENERS: usize = peers::TCP_LISTENERS;
pub(crate) const TCP_EXACT: usize = peers::TCP_EXACT;

pub(crate) fn canonical(address: SocketAddr) -> SocketAddr {
    datagram::canonical(address)
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Policy {
    pub network: Vec<SocketAddr>,
    https_hosts: HttpsHosts,
    pub dns: Vec<String>,
    listen: Vec<SocketAddr>,
    http_clients: HttpClients,
    tcp_listen: TcpListeners,
    udp: Grants,
    timeout_ms: Bound<10_000, 600_000>,
    receive_limit: Bound<LIMIT, 524_288>,
    body_limit: Option<Bound<LIMIT, 1_048_576>>,
    stream_limit: Bound<{ 64 << 20 }, { 1 << 30 }>,
    idle_timeout_ms: Bound<30_000, 600_000>,
    http_max_connections: Bound<32, 1024>,
    http_max_h2_streams: Bound<16, 256>,
    http_max_handlers: Bound<32, 256>,
    http_response_timeout_ms: Option<Bound<10_000, 600_000>>,
}

pub(crate) static POLICY: OnceLock<Policy> = OnceLock::new();

/// The policy of this process. Without one, everything is denied.
pub(crate) fn policy() -> &'static Policy {
    POLICY.get_or_init(Policy::default)
}

impl Policy {
    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms.0 as u64)
    }
    pub fn receive_limit(&self) -> usize {
        self.receive_limit.0
    }
    /// The largest request body a client sends.
    pub fn send_limit(&self) -> usize {
        self.body_limit.as_ref().map_or(LIMIT, |b| b.0)
    }
    /// The largest request body a server reads.
    pub fn accept_limit(&self) -> usize {
        self.body_limit
            .as_ref()
            .map_or(self.receive_limit.0, |b| b.0)
    }
    /// The largest streamed HTTP body, and the longest wait for one step of it.
    #[cfg(feature = "http")]
    pub fn stream_limits(&self) -> (usize, usize) {
        (self.stream_limit.0, self.idle_timeout_ms.0)
    }
    /// Max concurrent TCP connections per HTTP/HTTPS server (ADR 0392).
    pub fn http_max_connections(&self) -> usize {
        self.http_max_connections.0
    }
    /// Max concurrent HTTP/2 streams per connection (ADR 0392).
    pub fn http_max_h2_streams(&self) -> usize {
        self.http_max_h2_streams.0
    }
    /// Max concurrent handler tasks per HTTP serving loop (ADR 0392).
    pub fn http_max_handlers(&self) -> usize {
        self.http_max_handlers.0
    }
    /// Max accept-to-respond deadline in ms (ADR 0392). Defaults to timeout_ms.
    pub fn http_response_timeout_ms(&self) -> usize {
        self.http_response_timeout_ms
            .as_ref()
            .map_or(self.timeout_ms.0, |b| b.0)
    }
    /// A destination that is granted by host name, or None for a numeric one.
    #[cfg(feature = "https")]
    pub fn https_target(&self, op: &str, address: &str) -> Option<Result<Target>> {
        self.https_hosts.target(op, address)
    }
    /// A granted destination, parsed from the program's text.
    pub fn target(&self, op: &str, address: &str) -> Result<SocketAddr> {
        let address = address.parse()?;
        if !self.network.contains(&address) {
            return Err(format!("permission denied: {op}").into());
        }
        Ok(address)
    }
    pub fn listens(&self, address: SocketAddr) -> bool {
        self.listen.contains(&address)
    }
    pub fn http_peers(&self, address: SocketAddr) -> Option<Peers> {
        self.http_clients.peers(&self.listen, address)
    }
    /// The clients and the open streams of an approved `Tcp.listen` address.
    pub fn tcp_listener(&self, address: SocketAddr) -> Option<(Peers, usize)> {
        self.tcp_listen.grant(address)
    }
    /// The peers of an approved UDP bind address.
    pub fn datagrams(&self, bind: SocketAddr) -> Option<Vec<SocketAddr>> {
        let mut grants = self.udp.0.iter();
        let grant = grants.find(|g| canonical(g.bind) == canonical(bind))?;
        Some(grant.peers.iter().copied().map(canonical).collect())
    }
}

#[cfg(feature = "tls")]
#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(crate) struct TlsPolicy {
    tls: Vec<tls::Endpoint>,
    tls_listen: Vec<tls::Identity>,
}

#[cfg(feature = "tls")]
impl TlsPolicy {
    pub fn resolve(&mut self, base: &std::path::Path) -> Result<()> {
        self.tls_listen.iter_mut().try_for_each(|i| i.resolve(base))
    }
    /// The verified client configuration of an endpoint, and its name.
    pub fn client(
        &self,
        name: &str,
        address: SocketAddr,
    ) -> Result<
        Option<(
            rustls_pki_types::ServerName<'static>,
            tokio_rustls::rustls::ClientConfig,
        )>,
    > {
        let mut endpoints = self.tls.iter();
        let Some(endpoint) = endpoints.find(|e| e.address == address && e.name == name) else {
            return Ok(None);
        };
        Ok(Some((dns_name(name)?, endpoint.config()?)))
    }
    /// The configuration for a host that `https_hosts` names, and its name.
    #[cfg(feature = "https")]
    pub fn host(
        &self,
        name: &str,
        address: SocketAddr,
    ) -> Result<(
        rustls_pki_types::ServerName<'static>,
        tokio_rustls::rustls::ClientConfig,
    )> {
        Ok((dns_name(name)?, tls::host_config(&self.tls, name, address)?))
    }
    pub fn server(
        &self,
        address: SocketAddr,
        h2: bool,
    ) -> Option<tokio_rustls::rustls::ServerConfig> {
        let mut identities = self.tls_listen.iter();
        identities
            .find(|id| id.address == address)?
            .server_config(h2)
    }
}
