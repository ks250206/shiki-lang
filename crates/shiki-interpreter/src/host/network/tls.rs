//! TLS identities of a policy: verified endpoints and served certificates.
//! The native host provider compiles this file too (ADR 0349).
use crate::host::{LIMIT, Result};
use serde::Deserialize;
use std::{io::Read, net::SocketAddr};
use tokio_rustls::rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    pki_types::{CertificateDer, ServerName},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Endpoint {
    pub(in crate::host) address: SocketAddr,
    pub(in crate::host) name: String,
    #[serde(default)]
    pub(in crate::host) ca_der: Option<Vec<u8>>,
}

pub(in crate::host) fn dns_name(name: &str) -> Result<ServerName<'static>> {
    let id = ServerName::try_from(name.to_owned()).map_err(|_| "expected a DNS name")?;
    if !matches!(id, ServerName::DnsName(_)) {
        return Err("expected a DNS name".into());
    }
    Ok(id)
}

/// A verifying TLS client: one pinned CA certificate, or the Web PKI roots.
pub(in crate::host) fn client_config(ca_der: Option<&[u8]>) -> Result<ClientConfig> {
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
    pub(in crate::host) fn config(&self) -> Result<ClientConfig> {
        client_config(self.ca_der.as_deref())
    }
}

/// The verifying client for a host that `https_hosts` names. A `tls` entry for
/// the same name and address still decides which certificates count, so the CA
/// of an internal service, or a narrower one, also applies here (ADR 0472).
pub(in crate::host) fn host_config(
    tls: &[Endpoint],
    name: &str,
    address: SocketAddr,
) -> Result<ClientConfig> {
    let entry = tls
        .iter()
        .find(|e| super::canonical(e.address) == address && e.name.eq_ignore_ascii_case(name));
    client_config(entry.and_then(|e| e.ca_der.as_deref()))
}

// Certificate and PKCS#8 key files belong to the policy, never to the program.
// Resolve them once, relative to that same policy, before any listener starts.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Identity {
    pub(in crate::host) address: SocketAddr,
    certificate: std::path::PathBuf,
    key: std::path::PathBuf,
    #[serde(default)]
    intermediates: Vec<std::path::PathBuf>,
    #[serde(skip)]
    pub(in crate::host) config: Option<ServerConfig>,
}

impl Identity {
    pub(in crate::host) fn resolve(&mut self, base: &std::path::Path) -> Result<()> {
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

    pub(in crate::host) fn server_config(&self, h2: bool) -> Option<ServerConfig> {
        let mut config = self.config.clone()?;
        if h2 {
            config.alpn_protocols.push(b"h2".to_vec());
        }
        config.alpn_protocols.push(b"http/1.1".to_vec());
        Some(config)
    }
}
