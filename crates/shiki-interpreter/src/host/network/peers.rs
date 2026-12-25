//! The clients each HTTP or TCP listener of a policy accepts. The native host
//! provider compiles this file too (ADR 0349).
use crate::host::Bound;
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

/// The networks of an `allow` list of the policy key `key`.
fn ranges(key: &str, allow: &[String]) -> std::result::Result<Arc<[ipnet::IpNet]>, String> {
    allow
        .iter()
        .map(|s| {
            let range = s
                .parse::<ipnet::IpNet>()
                .map_err(|_| format!("invalid {key} CIDR"))?;
            if range != range.trunc() {
                return Err(format!(
                    "{key} must use a network address without host bits"
                ));
            }
            Ok(range)
        })
        .collect()
}

impl TryFrom<Vec<ClientRule>> for HttpClients {
    type Error = String;

    fn try_from(rules: Vec<ClientRule>) -> std::result::Result<Self, Self::Error> {
        let mut grants = HashMap::new();
        for rule in rules {
            if rule.address.port() == 0 || rule.allow.is_empty() {
                return Err("http_clients requires a nonzero port and at least one CIDR".to_owned());
            }
            let ranges = ranges("http_clients", &rule.allow)?;
            if grants.insert(rule.address, ranges).is_some() {
                return Err("duplicate http_clients listener".to_owned());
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

/// Open TCP listeners of one policy.
pub(in crate::host) const TCP_LISTENERS: usize = 16;

/// The largest `Tcp.read_exact`. One message may exceed `receive_limit`,
/// which bounds a single read.
pub(in crate::host) const TCP_EXACT: usize = 16 * 1024 * 1024;

/// ADR 0377. The addresses `Tcp.listen` may bind. No key for HTTP, WebSocket
/// or outbound connections grants one of them, and these grant nothing else.
#[derive(Default, Deserialize)]
#[serde(try_from = "Vec<ListenRule>")]
pub(in crate::host) struct TcpListeners(HashMap<SocketAddr, ListenGrant>);

struct ListenGrant {
    allow: Option<Arc<[ipnet::IpNet]>>,
    connections: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListenRule {
    address: SocketAddr,
    #[serde(default)]
    allow: Option<Vec<String>>,
    #[serde(default)]
    max_connections: Bound<32, 1024>,
}

impl TryFrom<Vec<ListenRule>> for TcpListeners {
    type Error = String;

    fn try_from(rules: Vec<ListenRule>) -> std::result::Result<Self, String> {
        let mut grants = HashMap::new();
        for rule in rules {
            if rule.allow.as_ref().is_some_and(Vec::is_empty) {
                return Err("tcp_listen requires at least one CIDR in allow".into());
            }
            let allow = rule.allow.map(|allow| ranges("tcp_listen", &allow));
            let grant = ListenGrant {
                allow: allow.transpose()?,
                connections: rule.max_connections.0,
            };
            if grants.insert(rule.address, grant).is_some() {
                return Err("duplicate tcp_listen address".into());
            }
        }
        Ok(Self(grants))
    }
}

impl TcpListeners {
    /// Who may connect to `address` and how many streams may be open at once,
    /// or `None` without a grant. As for HTTP, an address other than loopback
    /// also needs the networks of its clients. Port 0 is a grant of its own:
    /// it permits the port that the system picks, not one that the program
    /// names.
    pub(in crate::host) fn grant(&self, address: SocketAddr) -> Option<(Peers, usize)> {
        let grant = self.0.get(&address)?;
        if grant.allow.is_none() && !address.ip().is_loopback() {
            return None;
        }
        Some((Peers(grant.allow.clone()), grant.connections))
    }
}
