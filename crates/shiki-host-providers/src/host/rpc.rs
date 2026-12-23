//! `Rpc`: JSON-RPC 2.0 over HTTP. The program encodes the parameters and
//! decodes the result with the codecs of its types.
#[path = "../../../shiki-interpreter/src/host/rpc.rs"]
mod message;

use super::{Result, network::policy};
use crate::{
    http::Post,
    net::later,
    op::{Args, Reply, Work, entries},
};

/// Address, method, JSON parameters and the text of an encoding error, which
/// is reported once the call is known to be permitted.
fn call(
    args: &Args<'_>,
    op: &str,
    request: fn(&str, &str) -> Result<String>,
    read: fn(&str) -> Result<Reply>,
) -> Result<Work> {
    let target = policy().target(op, args.text(0)?)?;
    let error = args.text(3)?;
    if !error.is_empty() {
        return Err(error.into());
    }
    let body = request(args.text(1)?, args.text(2)?)?;
    let post = Post::new(target.to_string(), "/", body);
    later(async move { read(&post.text(target).await?) })
}

fn positional(method: &str, params: &str) -> Result<String> {
    message::positional_request(method, serde_json::from_str(params)?)
}

fn value(reply: &str) -> Result<Reply> {
    Ok(Reply::text(message::result(reply)?.get()))
}

entries! {
    shiki_host_v2_rpc_call_int => |args| call(args, "Rpc.call_int", positional, |reply| {
        Ok(Reply::number(message::integer(message::result(reply)?)?))
    });
    shiki_host_v2_rpc_call => |args| call(args, "Rpc.call", positional, value);
    shiki_host_v2_rpc_call_json => |args| call(args, "Rpc.call_json", |method, params| {
        message::typed_request(method, || Ok(params.into()))
    }, value);
}
