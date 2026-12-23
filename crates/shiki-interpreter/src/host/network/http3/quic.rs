//! The HTTP/3 client over QUIC. The native host provider compiles this file
//! too (ADR 0349).
use crate::host::{LIMIT, Result};
use hyper::{
    Method, Request, Response,
    body::{Buf, Bytes},
};
use quinn::{ClientConfig, TransportConfig, crypto::rustls::QuicClientConfig};
use std::{net::SocketAddr, sync::Arc, time::Duration};

#[path = "udp.rs"]
mod udp;

/// The authority of requests to a granted endpoint.
pub(in crate::host) fn authority(name: &str, address: SocketAddr) -> Result<String> {
    crate::host::network::dns_name(name)?;
    let ip = address.ip();
    if address.port() == 0
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.to_canonical() != ip
        || matches!(ip, std::net::IpAddr::V4(v) if v.is_broadcast())
    {
        return Err("expected a unicast HTTP/3 destination".into());
    }
    Ok(if address.port() == 443 {
        name.to_owned()
    } else {
        format!("{name}:{}", address.port())
    })
}

pub(in crate::host) async fn request(
    name: &str,
    address: SocketAddr,
    mut tls: tokio_rustls::rustls::ClientConfig,
    request: Request<Bytes>,
    limit: usize,
) -> Result<Response<Vec<u8>>> {
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let mut transport = TransportConfig::default();
    // Only the client opens request streams. Allow the peer's control
    // and QPACK streams, with room for HTTP/3 extension streams.
    transport
        .max_concurrent_bidi_streams(0u32.into())
        .max_concurrent_uni_streams(8u32.into())
        .datagram_receive_buffer_size(None)
        .stream_receive_window((128 * 1024u32).into())
        .receive_window((256 * 1024u32).into())
        .send_window(256 * 1024);
    let mut config = ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    config.transport_config(Arc::new(transport));
    let client = udp::client(address)?;
    let endpoint = &client.endpoint;
    let connection = endpoint.connect_with(config, address, name)?.await?;
    let response = exchange(connection, request, limit).await;
    // Give QUIC a bounded chance to deliver CONNECTION_CLOSE. Cancellation
    // drops the client, which ends its drivers and closes its socket.
    endpoint.close(h3::error::Code::H3_NO_ERROR.value().try_into()?, b"");
    let _ = tokio::time::timeout(Duration::from_millis(10), endpoint.wait_idle()).await;
    response
}

async fn exchange(
    connection: quinn::Connection,
    request: Request<Bytes>,
    limit: usize,
) -> Result<Response<Vec<u8>>> {
    let handshake = connection
        .handshake_data()
        .and_then(|data| data.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
        .ok_or("missing QUIC handshake")?;
    if handshake.protocol.as_deref() != Some(b"h3") {
        return Err("peer did not negotiate HTTP/3".into());
    }

    let (mut driver, mut sender) = h3::client::builder()
        .max_field_section_size(LIMIT as u64)
        .max_buffered_extension_streams(0)
        .build::<_, _, Bytes>(h3_quinn::Connection::new(connection))
        .await?;
    let (parts, body) = request.into_parts();
    let head = parts.method == Method::HEAD;
    let transfer = async {
        let mut stream = sender.send_request(Request::from_parts(parts, ())).await?;
        if !body.is_empty() {
            stream.send_data(body).await?;
        }
        stream.finish().await?;
        let mut response = stream.recv_response().await?;
        for _ in 0..8 {
            if !response.status().is_informational() || response.status() == 101 {
                break;
            }
            response = stream.recv_response().await?;
        }
        if response.status().is_informational() {
            return Err("invalid HTTP/3 informational response sequence".into());
        }
        let mut data = Vec::new();
        while let Some(mut chunk) = stream.recv_data().await? {
            let n = chunk.remaining();
            if n > limit - data.len() {
                return Err("HTTP/3 body exceeds 64 KiB".into());
            }
            data.extend_from_slice(&chunk.copy_to_bytes(n));
        }
        if stream.recv_trailers().await?.is_some() {
            return Err("HTTP/3 trailers are unsupported".into());
        }
        let response = response.map(|()| data);
        validate_response(&response, head)?;
        Ok(response)
    };
    // Poll control streams alongside the transfer. No detached h3 task can
    // retain the connection after the transfer or a Task.timeout.
    tokio::select! {
        result = transfer => result,
        error = driver.wait_idle() => Err(error.into()),
    }
}

fn validate_response(response: &Response<Vec<u8>>, head: bool) -> Result<()> {
    let status = response.status().as_u16();
    // The caller enforces final status and body rules shared by
    // all HTTP versions. HEAD additionally depends on the request method.
    if head && !response.body().is_empty() {
        return Err("unexpected response body for HEAD".into());
    }
    let metadata_only = head || status == 304;
    let headers = response.headers();
    if headers.keys().any(|h| {
        matches!(
            h.as_str(),
            "connection"
                | "proxy-connection"
                | "keep-alive"
                | "transfer-encoding"
                | "upgrade"
                | "te"
        )
    }) {
        return Err("invalid HTTP/3 connection header".into());
    }
    let mut lengths = headers.get_all(hyper::header::CONTENT_LENGTH).iter();
    if let Some(length) = lengths.next() {
        let value = length.to_str()?;
        if status == 204
            || lengths.next().is_some()
            || value.is_empty()
            || !value.bytes().all(|b| b.is_ascii_digit())
            || (!metadata_only && value.parse::<usize>()? != response.body().len())
        {
            return Err("invalid HTTP/3 content-length".into());
        }
    }
    Ok(())
}
