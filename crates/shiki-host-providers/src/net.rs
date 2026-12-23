//! The I/O runtime, the network grants and `Dns`.
use crate::{
    host::network::{POLICY, policy},
    op::{Args, ENTER, Reply, Result, Text, Work, document, entries},
};
use std::{future::Future, io, sync::OnceLock};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite},
    runtime::{Builder, Runtime},
    time::timeout,
};

/// Any byte stream: TCP, or TLS over it. Protocols see only this, so a
/// program without TLS links none.
pub trait Transport: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Transport for T {}

/// Watches sockets and timers, and drives HTTP connections. Everything else
/// runs on the thread of the calling task.
pub fn runtime() -> Result<&'static Runtime> {
    static RUNTIME: OnceLock<io::Result<Runtime>> = OnceLock::new();
    let runtime = RUNTIME
        .get_or_init(|| {
            Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("shiki-io")
                .enable_all()
                .build()
        })
        .as_ref()
        .map_err(|e| e.to_string())?;
    ENTER.get_or_init(|| || Box::new(self::runtime().map(Runtime::enter).ok()));
    Ok(runtime)
}

/// Host I/O ends with the policy's `timeout_ms`.
pub async fn limited<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(policy().timeout(), work)
        .await
        .unwrap_or_else(|_| Err("timeout or cancellation".into()))
}

pub fn later(work: impl Future<Output = Result<Reply>> + Send + 'static) -> Result<Work> {
    Work::later(limited(work))
}

/// Everything a peer sends until it closes, as text.
pub async fn read_text(reader: impl AsyncRead + Unpin, limit: usize) -> Result<String> {
    let mut bytes = Vec::new();
    let mut reader = reader.take(limit as u64 + 1);
    reader.read_to_end(&mut bytes).await?;
    if bytes.len() > limit {
        return Err(if limit == crate::host::LIMIT {
            "output exceeds 64 KiB".into()
        } else {
            format!("output exceeds {limit} bytes").into()
        });
    }
    Ok(String::from_utf8(bytes)?)
}

fn resolve(args: &Args<'_>) -> Result<Work> {
    let denied = || -> crate::op::Error { "permission denied: Dns.resolve".into() };
    let name = args.text(0)?.to_owned();
    let port = u16::try_from(args.number(1)?).map_err(|_| "invalid DNS port")?;
    let policy = policy();
    if !policy.dns.contains(&name) || port == 0 || !policy.network.iter().any(|a| a.port() == port)
    {
        return Err(denied());
    }
    let id = rustls_pki_types::ServerName::try_from(name.as_str());
    if !matches!(id, Ok(rustls_pki_types::ServerName::DnsName(_))) {
        return Err("expected a DNS name".into());
    }
    later(async move {
        // Resolving a name never authorizes an address: only the granted
        // ones are visible to the program.
        let mut addresses = Vec::new();
        for address in tokio::net::lookup_host((name.as_str(), port)).await? {
            if policy.network.contains(&address) && !addresses.contains(&address) {
                addresses.push(address);
            }
        }
        if addresses.is_empty() {
            return Err(denied());
        }
        let mut reply = Reply::unit();
        for address in addresses {
            reply.push(address.to_string().as_bytes());
        }
        Ok(reply)
    })
}

entries! {
    shiki_host_v2_dns_resolve => resolve;
}

/// # Safety
/// Both texts are readable until the call returns. `error` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_net_policy(json: Text, base: Text, error: *mut Text) -> u32 {
    // SAFETY: by this function's contract.
    unsafe {
        document(json, base, error, |policy, _| {
            POLICY.set(policy).map_err(|_| "policy already set".into())
        })
    }
}
