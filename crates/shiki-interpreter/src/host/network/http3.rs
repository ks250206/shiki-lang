//! One HTTP/3 request per host invocation, without DNS or protocol fallback.
use super::{Error, Policy, Result, SocketAddr, Value, text};

#[cfg(feature = "http3")]
mod quic;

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
        {
            use crate::host::web;
            let authority = quic::authority(name, address)?;
            let limit = self.send_limit();
            let request = web::limited_outgoing(&authority, &a[2..], Some("https"), limit)?;
            let request = request.map(Into::into);
            let config = endpoint.config()?;
            let response = quic::request(name, address, config, request, self.receive_limit.0);
            web::response_value(response.await?)
        }
        #[cfg(not(feature = "http3"))]
        {
            let _ = endpoint;
            Err("Http3.request requires the http3 build feature".into())
        }
    }
}
