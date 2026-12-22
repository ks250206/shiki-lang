//! `Smtp`: submission to a server of the policy, with its credentials.
use super::network::{policy, smtp};
use crate::op::{Reply, Text, Work, document, entries};
use std::sync::OnceLock;

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Policy {
    smtp: Vec<smtp::Grant>,
}
static POLICY: OnceLock<Policy> = OnceLock::new();

entries! {
    shiki_host_v2_smtp_send => |args| {
        let own = |i| Ok::<_, super::Error>(args.text(i)?.to_owned());
        let (name, address, from, message) = (own(0)?, own(1)?, own(2)?, own(4)?);
        let recipients = args.texts(3)?.into_iter().map(str::to_owned);
        let recipients = recipients.collect::<Vec<_>>();
        // Every step has its own deadline: one that passes after the server
        // accepted the message must not report it as lost.
        Work::later(async move {
            let grants = &POLICY.get_or_init(Policy::default).smtp;
            let stop = || tokio::time::sleep(policy().timeout());
            let recipients = recipients.iter().map(String::as_str).collect::<Vec<_>>();
            let envelope = [&*name, &*address, &*from];
            let network = &policy().network;
            let reply = smtp::send(grants, network, &stop, envelope, &recipients, &message);
            Ok(Reply::text(&reply.await?))
        })
    };
}

/// # Safety
/// Both texts are readable until the call returns. `error` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_smtp_policy(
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
