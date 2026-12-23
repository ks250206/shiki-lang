//! UDP grants of a policy (ADR 0082). The native host provider compiles this
//! file too (ADR 0349).
use serde::Deserialize;
use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr, SocketAddrV6},
};

/// The largest UDP payload over IPv4.
pub(in crate::host) const DATAGRAM: usize = 65_507;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Grant {
    pub(in crate::host) bind: SocketAddr,
    pub(in crate::host) peers: Vec<SocketAddr>,
}

#[derive(Default, Deserialize)]
#[serde(try_from = "Vec<Grant>")]
pub(in crate::host) struct Grants(pub(in crate::host) Vec<Grant>);

impl TryFrom<Vec<Grant>> for Grants {
    type Error = &'static str;

    fn try_from(grants: Vec<Grant>) -> std::result::Result<Self, Self::Error> {
        let mut binds = HashSet::new();
        for grant in &grants {
            let bind = canonical(grant.bind).ip();
            if bind.is_multicast() || broadcast(bind) {
                return Err("udp bind addresses cannot be multicast or broadcast");
            }
            if !binds.insert(canonical(grant.bind)) {
                return Err("duplicate udp bind address");
            }
            if grant.peers.is_empty() {
                return Err("udp grant requires at least one peer");
            }
            let mut peers = HashSet::new();
            for peer in &grant.peers {
                if peer.port() == 0 {
                    return Err("udp peers require a nonzero port");
                }
                // Broadcast and multicast stay disabled (ADR 0082), and an
                // unspecified address names no peer.
                let ip = canonical(*peer).ip();
                if ip.is_unspecified() || ip.is_multicast() || broadcast(ip) {
                    return Err("udp peers must be unicast addresses");
                }
                if !peers.insert(canonical(*peer)) {
                    return Err("duplicate udp peer");
                }
            }
        }
        Ok(Self(grants))
    }
}

// A dual-stack socket can see IPv4 peers as ::ffff:a.b.c.d. IPv6 keeps its
// scope: fe80::1%2 and fe80::1%7 are different peers. Flow labels are not
// part of a peer's identity.
pub(in crate::host) fn canonical(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(v4.into(), v6.port()),
            None => SocketAddrV6::new(*v6.ip(), v6.port(), 0, v6.scope_id()).into(),
        },
        v4 => v4,
    }
}

fn broadcast(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(v4) if v4.is_broadcast())
}
