//! Verified TLS over TCP: only endpoints and identities of the policy.
use crate::{
    host::network::{TlsPolicy, policy},
    net::later,
    op::{Error, Reply, Result, Text, document, entries},
    tcp::Stream,
};
use std::{
    net::SocketAddr,
    sync::{Arc, OnceLock},
};
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector, client, rustls::ClientConfig};

static POLICY: OnceLock<TlsPolicy> = OnceLock::new();

fn grants() -> &'static TlsPolicy {
    POLICY.get_or_init(TlsPolicy::default)
}

/// A granted endpoint that is not connected yet.
pub struct Endpoint {
    address: SocketAddr,
    name: rustls_pki_types::ServerName<'static>,
    config: ClientConfig,
}

impl Endpoint {
    /// The exact pair of a certificate name and a numeric address.
    pub fn granted(
        name: &str,
        address: &str,
        denied: impl Fn() -> Error,
        protocols: &[&[u8]],
    ) -> Result<Self> {
        let address = address.parse()?;
        if !policy().network.contains(&address) {
            return Err(denied());
        }
        let (name, mut config) = grants().client(name, address)?.ok_or_else(denied)?;
        config.alpn_protocols = protocols.iter().map(|p| p.to_vec()).collect();
        Ok(Self {
            address,
            name,
            config,
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// The verified configuration, for a transport other than TCP.
    #[cfg(feature = "http3")]
    pub fn into_config(self) -> ClientConfig {
        self.config
    }

    pub async fn connect(self) -> Result<client::TlsStream<TcpStream>> {
        let socket = TcpStream::connect(self.address).await?;
        let connector = TlsConnector::from(Arc::new(self.config));
        Ok(connector.connect(self.name, socket).await?)
    }
}

/// Verified TLS to a host that `https_hosts` names (ADR 0472).
#[cfg(feature = "https")]
pub async fn connect_host(
    op: &str,
    target: &crate::host::network::Target,
    protocols: &[&[u8]],
) -> Result<client::TlsStream<TcpStream>> {
    let policy = policy();
    let (socket, address) = target
        .connect(op, &policy.network, policy.timeout())
        .await?;
    let (name, mut config) = grants().host(&target.name, address)?;
    config.alpn_protocols = protocols.iter().map(|p| p.to_vec()).collect();
    let connector = TlsConnector::from(Arc::new(config));
    Ok(connector.connect(name, socket).await?)
}

/// The certificate of a listener, when `tls_listen` grants the address.
pub fn acceptor(address: SocketAddr, h2: bool) -> Option<TlsAcceptor> {
    let config = grants().server(address, h2)?;
    Some(TlsAcceptor::from(Arc::new(config)))
}

entries! {
    shiki_host_v2_tcp_connect_tls => |args| {
        let denied = || "permission denied: Tcp.connect_tls".into();
        let endpoint = Endpoint::granted(args.text(0)?, args.text(1)?, denied, &[])?;
        later(async move {
            Ok(Reply::handle(Stream::tls(Box::new(endpoint.connect().await?))))
        })
    };
}

/// # Safety
/// Both texts are readable until the call returns. `error` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_tls_policy(json: Text, base: Text, error: *mut Text) -> u32 {
    // SAFETY: by this function's contract.
    unsafe {
        document(json, base, error, |mut policy: TlsPolicy, base| {
            policy.resolve(base)?;
            POLICY.set(policy).map_err(|_| "policy already set".into())
        })
    }
}
