//! `Http3`: one request over QUIC to an endpoint that `network`, `http3` and
//! `tls` all grant.
use super::network::{policy, quic};
use crate::{
    http::{message, received},
    net::later,
    op::{Text, document, entries},
    tls::Endpoint,
};
use std::{net::SocketAddr, sync::OnceLock};

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Policy {
    http3: Vec<SocketAddr>,
}
static POLICY: OnceLock<Policy> = OnceLock::new();

entries! {
    shiki_host_v2_http3_request => |args| {
        let denied = || -> super::Error { "permission denied: Http3.request".into() };
        let (name, address) = (args.text(0)?.to_owned(), args.text(1)?);
        let target = address.parse::<SocketAddr>()?;
        if !POLICY.get_or_init(Policy::default).http3.contains(&target) {
            return Err(denied());
        }
        let endpoint = Endpoint::granted(&name, address, denied, &[])?;
        let authority = quic::authority(&name, target)?;
        let request = message(args, 2, &authority, true)?;
        let config = endpoint.into_config();
        later(async move {
            let limit = policy().receive_limit();
            received(quic::request(&name, target, config, request, limit).await?)
        })
    };
}

/// # Safety
/// Both texts are readable until the call returns. `error` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_http3_policy(
    json: Text,
    base: Text,
    error: *mut Text,
) -> u32 {
    // SAFETY: by this function's contract.
    unsafe {
        document(json, base, error, |policy, _| {
            POLICY.set(policy).map_err(|_| "policy already set".into())
        })
    }
}
