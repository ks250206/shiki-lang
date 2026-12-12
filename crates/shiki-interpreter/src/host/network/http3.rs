//! One HTTP/3 request per host invocation, without DNS or protocol fallback.
use super::{Error, Policy, Result, SocketAddr, Value, text};

#[cfg(feature = "http3")]
mod udp;

impl Policy {
    pub(in crate::host) async fn http3_request(&self, a: &[Value]) -> Result<Value> {
        let name = text(&a[0]);
        let address = text(&a[1]).parse::<SocketAddr>()?;
        let denied = || -> Error { "permission denied: Http3.request".into() };
        if !self.network.contains(&address) || !self.http3.contains(&address) {
            return Err(denied());
        }
        let endpoint = self
            .tls
            .iter()
            .find(|e| e.address == address && e.name == name)
            .ok_or_else(denied)?;
        #[cfg(feature = "http3")]
        return endpoint
            .request_h3(&a[2..], self.receive_limit.0, self.send_limit())
            .await;
        #[cfg(not(feature = "http3"))]
        {
            let _ = endpoint;
            Err("Http3.request requires the http3 build feature".into())
        }
    }
}

#[cfg(feature = "http3")]
impl super::Endpoint {
    async fn request_h3(&self, args: &[Value], limit: usize, send_limit: usize) -> Result<Value> {
        use crate::host::web;
        use quinn::{ClientConfig, TransportConfig, crypto::rustls::QuicClientConfig};
        use std::{sync::Arc, time::Duration};

        super::dns_name(&self.name)?;
        let ip = self.address.ip();
        if self.address.port() == 0
            || ip.is_unspecified()
            || ip.is_multicast()
            || ip.to_canonical() != ip
            || matches!(ip, std::net::IpAddr::V4(v) if v.is_broadcast())
        {
            return Err("expected a unicast HTTP/3 destination".into());
        }
        let authority = if self.address.port() == 443 {
            self.name.clone()
        } else {
            format!("{}:{}", self.name, self.address.port())
        };
        let request = web::limited_outgoing(&authority, args, Some("https"), send_limit)?;
        let mut tls = self.config()?;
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
        let endpoint = udp::client(self.address)?;
        let connection = endpoint
            .connect_with(config, self.address, &self.name)?
            .await?;
        let response = exchange(connection, request, limit).await;
        // Give QUIC a bounded chance to deliver CONNECTION_CLOSE. Cancellation
        // drops the entire per-call runtime, including its socket driver.
        endpoint.close(h3::error::Code::H3_NO_ERROR.value().try_into()?, b"");
        let _ = tokio::time::timeout(Duration::from_millis(10), endpoint.wait_idle()).await;
        web::response_value(response?)
    }
}

#[cfg(feature = "http3")]
async fn exchange(
    connection: quinn::Connection,
    request: hyper::Request<Vec<u8>>,
    limit: usize,
) -> Result<hyper::Response<Vec<u8>>> {
    use super::LIMIT;
    use hyper::{
        Method, Request,
        body::{Buf, Bytes},
    };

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
            stream.send_data(Bytes::from(body)).await?;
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

#[cfg(feature = "http3")]
fn validate_response(response: &hyper::Response<Vec<u8>>, head: bool) -> Result<()> {
    let status = response.status().as_u16();
    // web::response_value enforces final status and body rules shared by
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
