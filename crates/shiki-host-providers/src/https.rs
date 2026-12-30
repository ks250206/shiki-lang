//! `Https`: the HTTP of `http.rs` over TLS, with HTTP/2 by ALPN.
use crate::{
    host::{
        LIMIT,
        network::{Target, policy},
    },
    http::{
        Answer, Body, Boxed, Client, Link, Secure, Sender, answer, body::Streams, get, listen,
        listen_with, outgoing, plain_connect, plain_get, plain_request, serve, target,
    },
    net::later,
    op::{Args, Error, Reply, Result, Work, entries},
    tls::{self, Endpoint, acceptor},
};
use hyper::{Request, client::conn::http2::SendRequest, server::conn::http2};
use hyper_util::rt::TokioIo;
use std::{net::SocketAddr, sync::Arc};
use tokio::{net::TcpStream, sync::watch, time::timeout};
use tokio_rustls::{TlsAcceptor, client::TlsStream};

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
    let protocols = if h2 { PROTOCOLS } else { &[] };
    let endpoint = Endpoint::granted(name, args.text(1)?, denied, protocols)?;
    let authority = match endpoint.address().port() {
        443 => name.to_owned(),
        port => format!("{name}:{port}"),
    };
    Ok((endpoint, authority))
}

const PROTOCOLS: &[&[u8]] = &[b"h2", b"http/1.1"];

async fn connect(endpoint: Endpoint, authority: String) -> Result<Client> {
    negotiated(endpoint.connect().await?, authority).await
}

async fn connect_host(op: &'static str, target: &Target) -> Result<Client> {
    let stream = tls::connect_host(op, target, PROTOCOLS).await?;
    negotiated(stream, target.authority()).await
}

async fn negotiated(stream: TlsStream<TcpStream>, authority: String) -> Result<Client> {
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

/// The requests that a server's choice of protocol leaves: HTTP/1.1 and
/// HTTP/2 name their target differently.
fn either(args: &Args<'_>, at: usize, authority: &str) -> Result<[Request<Body>; 2]> {
    Ok([
        outgoing(args, at, authority, false)?,
        outgoing(args, at, authority, true)?,
    ])
}

async fn exchange(client: Client, [one, two]: [Request<Body>; 2]) -> Result<Reply> {
    let h2 = client.protocol() == "HTTP/2";
    client.send(if h2 { two } else { one }).await
}

fn path(args: &Args<'_>, i: usize) -> Result<hyper::Uri> {
    let path = args.text(i)?;
    if !path.starts_with('/') || path.len() > LIMIT {
        return Err("invalid HTTPS path".into());
    }
    target(path)
}

// `Http.get`, `Http.request` and `Http.connect` use these entry points as
// well, with one argument less: their address may be a host name behind
// `https://` (ADR 0472). Only such a program links TLS for them.
entries! {
    shiki_host_v2_https_get => |args| {
        if !args.has(2) {
            let Some(host) = policy().https_target("Http.get", args.text(0)?) else {
                return plain_get(args);
            };
            let (host, path) = (host?, path(args, 1)?);
            return later(async move {
                let stream = tls::connect_host("Http.get", &host, &[]).await?;
                get(Box::new(stream), host.authority(), path).await
            });
        }
        let (endpoint, authority) = endpoint(args, "Https.get", false)?;
        let path = path(args, 2)?;
        later(async move { get(Box::new(endpoint.connect().await?), authority, path).await })
    };
    shiki_host_v2_https_request => |args| {
        if !args.has(5) {
            let Some(host) = policy().https_target("Http.request", args.text(0)?) else {
                return plain_request(args);
            };
            let host = host?;
            let requests = either(args, 1, &host.authority())?;
            return later(async move {
                exchange(connect_host("Http.request", &host).await?, requests).await
            });
        }
        let (endpoint, authority) = endpoint(args, "TLS connection", true)?;
        let requests = either(args, 2, &authority)?;
        later(async move { exchange(connect(endpoint, authority).await?, requests).await })
    };
    shiki_host_v2_https_connect => |args| {
        if !args.has(1) {
            let Some(host) = policy().https_target("Http.connect", args.text(0)?) else {
                return plain_connect(args);
            };
            let host = host?;
            return later(async move {
                Ok(Reply::handle(connect_host("Http.connect", &host).await?))
            });
        }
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
