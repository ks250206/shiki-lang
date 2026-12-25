//! `Https`: the HTTP of `http.rs` over TLS, with HTTP/2 by ALPN.
use crate::{
    host::{LIMIT, network::policy},
    http::{
        Answer, Body, Boxed, Client, Link, Secure, Sender, answer, body::Streams, get, listen,
        listen_with, outgoing, serve, target,
    },
    net::later,
    op::{Args, Error, Reply, Result, Work, entries},
    tls::{Endpoint, acceptor},
};
use hyper::{Request, client::conn::http2::SendRequest, server::conn::http2};
use hyper_util::rt::TokioIo;
use std::{net::SocketAddr, sync::Arc};
use tokio::{net::TcpStream, sync::watch, time::timeout};
use tokio_rustls::TlsAcceptor;

struct Two(SendRequest<Body>);

impl Sender for Two {
    fn protocol(&self) -> &'static str {
        "HTTP/2"
    }
    fn start(&self, request: Request<Body>) -> Boxed<'_, Result<Answer>> {
        Box::pin(async move {
            let mut stream = self.0.clone();
            stream.ready().await?;
            Ok(Box::pin(stream.send_request(request)) as Answer)
        })
    }
}

/// The endpoint and the authority of its requests.
fn endpoint(args: &Args<'_>, what: &'static str, h2: bool) -> Result<(Endpoint, String)> {
    let denied = || -> Error { format!("permission denied: {what}").into() };
    let name = args.text(0)?;
    let protocols: &[&[u8]] = if h2 { &[b"h2", b"http/1.1"] } else { &[] };
    let endpoint = Endpoint::granted(name, args.text(1)?, denied, protocols)?;
    let authority = match endpoint.address().port() {
        443 => name.to_owned(),
        port => format!("{name}:{port}"),
    };
    Ok((endpoint, authority))
}

async fn connect(endpoint: Endpoint, authority: String) -> Result<Client> {
    let stream = endpoint.connect().await?;
    if stream.get_ref().1.alpn_protocol() != Some(b"h2") {
        return Client::handshake(Box::new(stream), authority).await;
    }
    let (sender, connection) = hyper::client::conn::http2::Builder::new(Streams)
        .max_header_list_size(LIMIT as u32)
        .handshake(TokioIo::new(stream))
        .await?;
    let driver = tokio::spawn(connection).abort_handle();
    Ok(Client::new(Box::new(Two(sender)), driver, authority))
}

struct Tls(TlsAcceptor);

impl Secure for Tls {
    fn serve(
        &self,
        stream: TcpStream,
        peer: SocketAddr,
        link: Link,
        mut stop: watch::Receiver<bool>,
    ) -> Boxed<'_, ()> {
        Box::pin(async move {
            let accepted = timeout(policy().timeout(), self.0.accept(stream)).await;
            let Ok(Ok(stream)) = accepted else {
                return;
            };
            if stream.get_ref().1.alpn_protocol() != Some(b"h2") {
                return serve(Box::new(stream), peer, link, stop).await;
            }
            let h2_streams = link.limits.max_h2_streams() as u32;
            let service = hyper::service::service_fn(move |r| answer(r, peer, link.clone()));
            let connection = http2::Builder::new(Streams)
                .max_concurrent_streams(h2_streams)
                .max_header_list_size(LIMIT as u32)
                .serve_connection(TokioIo::new(stream), service);
            tokio::pin!(connection);
            tokio::select! {
                _ = &mut connection => {}
                _ = stop.changed() => {
                    connection.as_mut().graceful_shutdown();
                    let _ = connection.await;
                }
            }
        })
    }
}

fn listen_tls(args: &Args<'_>, op: &str) -> Result<Work> {
    let address = args.text(0)?.parse()?;
    let denied = || -> Error { format!("permission denied: {op}").into() };
    policy().http_peers(address).ok_or_else(denied)?;
    let tls = acceptor(address, true).ok_or("permission denied: TLS listener")?;
    listen(args, op, Some(Arc::new(Tls(tls))))
}

fn listen_tls_with(args: &Args<'_>, op: &str) -> Result<Work> {
    let address = args.text(0)?.parse()?;
    let denied = || -> Error { format!("permission denied: {op}").into() };
    policy().http_peers(address).ok_or_else(denied)?;
    let tls = acceptor(address, true).ok_or("permission denied: TLS listener")?;
    listen_with(args, op, Some(Arc::new(Tls(tls))))
}

entries! {
    shiki_host_v2_https_get => |args| {
        let (endpoint, authority) = endpoint(args, "Https.get", false)?;
        let path = args.text(2)?;
        if !path.starts_with('/') || path.len() > LIMIT {
            return Err("invalid HTTPS path".into());
        }
        let path = target(path)?;
        later(async move { get(Box::new(endpoint.connect().await?), authority, path).await })
    };
    shiki_host_v2_https_request => |args| {
        let (endpoint, authority) = endpoint(args, "TLS connection", true)?;
        // The server chooses the protocol, and the two name their target
        // differently.
        let one = outgoing(args, 2, &authority, false)?;
        let two = outgoing(args, 2, &authority, true)?;
        later(async move {
            let client = connect(endpoint, authority).await?;
            client.send(if client.protocol() == "HTTP/2" { two } else { one }).await
        })
    };
    shiki_host_v2_https_connect => |args| {
        let (endpoint, authority) = endpoint(args, "TLS connection", true)?;
        later(async move { Ok(Reply::handle(connect(endpoint, authority).await?)) })
    };
    shiki_host_v2_https_listen => |args| listen_tls(args, "Https.listen");
    shiki_host_v2_https_listen_with => |args| listen_tls_with(args, "Https.listen_with");
    shiki_host_v2_https_stream_listen => |args| listen_tls(args, "Https.stream_listen");
}

#[cfg(feature = "http2")]
entries! {
    shiki_host_v2_http2_connect => |args| {
        let (endpoint, authority) = endpoint(args, "TLS connection", true)?;
        later(async move {
            let client = connect(endpoint, authority).await?;
            if client.protocol() != "HTTP/2" {
                return Err("HTTP/2 not negotiated".into());
            }
            Ok(Reply::handle(client))
        })
    };
}
