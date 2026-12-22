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
        let grants = &POLICY.get_or_init(Policy::default).smtp;
        let envelope = [args.text(0)?, args.text(1)?, args.text(2)?];
        let (recipients, message) = (args.texts(3)?, args.text(4)?);
        let mail = smtp::authorize(grants, &policy().network, envelope, &recipients, message)?;
        // Every step has its own deadline: one that passes after the server
        // accepted the message must not report it as lost.
        Work::later(async move {
            let stop = || tokio::time::sleep(policy().timeout());
            Ok(Reply::text(&mail.send(&stop).await?))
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
