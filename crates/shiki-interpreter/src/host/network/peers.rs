//! The clients each HTTP listener of a policy accepts. The native host
//! provider compiles this file too (ADR 0349).
use serde::Deserialize;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

// An inbound grant is scoped to exactly one HTTP listener. Neither another
// port nor a WebSocket or outbound connection inherits its permissions.
#[derive(Default, Deserialize)]
#[serde(try_from = "Vec<ClientRule>")]
pub(in crate::host) struct HttpClients(HashMap<SocketAddr, Arc<[ipnet::IpNet]>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientRule {
    address: SocketAddr,
    allow: Vec<String>,
}

impl TryFrom<Vec<ClientRule>> for HttpClients {
    type Error = &'static str;

    fn try_from(rules: Vec<ClientRule>) -> std::result::Result<Self, Self::Error> {
        let mut grants = HashMap::new();
        for rule in rules {
            if rule.address.port() == 0 || rule.allow.is_empty() {
                return Err("http_clients requires a nonzero port and at least one CIDR");
            }
            let ranges = rule
                .allow
                .iter()
                .map(|s| {
                    let range = s
                        .parse::<ipnet::IpNet>()
                        .map_err(|_| "invalid http_clients CIDR")?;
                    if range != range.trunc() {
                        return Err("http_clients must use a network address without host bits");
                    }
                    Ok(range)
                })
                .collect::<std::result::Result<Vec<_>, Self::Error>>()?;
            if grants.insert(rule.address, ranges.into()).is_some() {
                return Err("duplicate http_clients listener");
            }
        }
        Ok(Self(grants))
    }
}

pub(crate) struct Peers(Option<Arc<[ipnet::IpNet]>>);

impl Peers {
    pub(crate) fn allows(&self, peer: IpAddr) -> bool {
        // A dual-stack listener can see IPv4 clients as ::ffff:a.b.c.d.
        let peer = peer.to_canonical();
        match &self.0 {
            Some(ranges) => ranges.iter().any(|range| range.contains(&peer)),
            None => peer.is_loopback(),
        }
    }
}

impl HttpClients {
    /// Who may connect to `address`, or `None` when `listen` does not grant
    /// it. Without a rule only loopback listeners and peers are allowed.
    pub(in crate::host) fn peers(
        &self,
        listen: &[SocketAddr],
        address: SocketAddr,
    ) -> Option<Peers> {
        if address.port() == 0 || !listen.contains(&address) {
            return None;
        }
        let ranges = self.0.get(&address);
        if ranges.is_none() && !address.ip().is_loopback() {
            return None;
        }
        Some(Peers(ranges.cloned()))
    }
}
