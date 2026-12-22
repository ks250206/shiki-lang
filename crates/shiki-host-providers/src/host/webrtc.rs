//! `WebRtc`: one DataChannel between two granted loopback addresses.
#[path = "../../../shiki-interpreter/src/host/webrtc/channel.rs"]
mod channel;
#[path = "../../../shiki-interpreter/src/host/webrtc/grant.rs"]
mod grant;

use super::Result;
use crate::{
    net::later,
    op::{Args, Reply, Text, Work, document, entries},
};
use std::{net::SocketAddr, sync::OnceLock};

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Policy {
    webrtc: Vec<[SocketAddr; 2]>,
}
static POLICY: OnceLock<Policy> = OnceLock::new();

fn exchange(args: &Args<'_>, op: &str, binary: bool) -> Result<Work> {
    let grants = &POLICY.get_or_init(Policy::default).webrtc;
    let pair = grant::granted(grants, op, args.text(0)?, args.text(1)?)?;
    let messages = args.list(2)?;
    channel::counted(messages.len())?;
    let mut total = 0;
    let frames = messages
        .iter()
        .map(|message| {
            channel::fits(message.len as usize, &mut total)?;
            let bytes = args.part(message).ok_or("WebRTC expects bytes in 0..255")?;
            if !binary {
                std::str::from_utf8(bytes)?;
            }
            Ok(bytes.to_vec())
        })
        .collect::<Result<Vec<_>>>()?;
    later(async move {
        let mut reply = Reply::unit();
        for frame in channel::exchange(pair, &frames, binary).await? {
            if !binary {
                std::str::from_utf8(&frame)?;
            }
            reply.push(&frame);
        }
        Ok(reply)
    })
}

entries! {
    shiki_host_v2_webrtc_loopback => |args| exchange(args, "WebRtc.loopback", false);
    shiki_host_v2_webrtc_loopback_bytes => |args| exchange(args, "WebRtc.loopback_bytes", true);
}

/// # Safety
/// Both texts are readable until the call returns. `error` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_webrtc_policy(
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
